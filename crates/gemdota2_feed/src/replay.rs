//! `.drp` replay reader driving `ClientApp<Session>` via integer `ReplayPlayer::read_through(u32)`.
//! Zero floating-point arithmetic, zero clocks, and full message fidelity (`MatchOver`, `MatchAborted`,
//! `Heard`, `SeatIdentity`, `WorkshopCastability`, and `ScanView`).
use crate::{MatchError, Session};
use dotaoss_core::projection::SideProjector;
use dotaoss_proto::{ReplayRecord, ServerMsg};
use dotaoss_replay::reader::{ReplayPlayer, ReplayStatus, scan_keyframes};
use gemdota2_engine::api::{
    ClientApp, Instant, Perspective, Reposition, Switches, Tick, TickContext, Timeline,
};
use std::{
    io::{Cursor, ErrorKind},
    sync::Arc,
};

const MAX_POLLS_PER_ADVANCE: usize = 8192;
const LOOKAHEAD_TICKS: u32 = 2;
/// How far past the horizon the next snapshot is looked for. A recording may keep only some ticks.
const MAX_STRIDE_TICKS: u32 = 64;
/// How many keyframes a seek goes back for what only the ticks before it tell: twenty minutes.
const MAX_RECALLED: usize = 40;

struct StreamState {
    player: ReplayPlayer,
    projector: Option<SideProjector>,
    deferred_end: Option<(u32, ServerMsg)>,
    last_tick: u32,
    eof_reached: bool,
}

impl StreamState {
    fn open(
        bytes: &Arc<[u8]>,
        offset: Option<u64>,
        perspective: Perspective,
    ) -> Result<Self, MatchError> {
        let player = match offset {
            Some(off) if off > 0 => ReplayPlayer::from_keyframe(Cursor::new(bytes.clone()), off)
                .map_err(|e| MatchError::Io(e.to_string()))?,
            _ => ReplayPlayer::from_reader(Cursor::new(bytes.clone())),
        };
        let projector = match perspective {
            Perspective::Team(team) => Some(SideProjector::for_replay(team)),
            Perspective::Spectator => None,
        };
        Ok(Self {
            player,
            projector,
            deferred_end: None,
            last_tick: 0,
            eof_reached: false,
        })
    }

    fn handle_message(
        &mut self,
        msg: ServerMsg,
        emit: &mut impl FnMut(ServerMsg) -> Result<(), MatchError>,
    ) -> Result<(), MatchError> {
        match msg {
            ServerMsg::Spectate(mut rec) => {
                if self.projector.is_none() {
                    rec.view.viewer = None;
                }
                self.last_tick = self.last_tick.max(rec.tick.index());
                emit(ServerMsg::Spectate(rec))?;
            }
            ServerMsg::Tick(rec) => {
                self.last_tick = self.last_tick.max(rec.tick.index());
                emit(ServerMsg::Tick(rec))?;
            }
            ServerMsg::MatchOver { ref stats, .. } => {
                let end_tick = stats.duration.count().max(self.last_tick);
                self.deferred_end = Some((end_tick, msg));
            }
            ServerMsg::MatchAborted { ref stats, .. } => {
                let end_tick = stats
                    .as_ref()
                    .map_or(self.last_tick, |s| s.duration.count())
                    .max(self.last_tick);
                self.deferred_end = Some((end_tick, msg));
            }
            other => {
                emit(other)?;
            }
        }
        Ok(())
    }

    /// Reads on until there is a snapshot past the horizon for the frames before it to move on to.
    fn drain_through(
        &mut self,
        horizon_tick: u32,
        mut emit: impl FnMut(ServerMsg) -> Result<(), MatchError>,
    ) -> Result<bool, MatchError> {
        for ahead in (LOOKAHEAD_TICKS..=MAX_STRIDE_TICKS).step_by(LOOKAHEAD_TICKS as usize) {
            self.read_through(horizon_tick.saturating_add(ahead), &mut emit)?;
            if self.eof_reached || self.last_tick > horizon_tick {
                break;
            }
        }
        if let Some((end_tick, _)) = &self.deferred_end
            && (horizon_tick >= *end_tick || (self.eof_reached && horizon_tick >= self.last_tick))
            && let Some((_, end_msg)) = self.deferred_end.take()
        {
            emit(end_msg)?;
        }
        Ok(self.eof_reached && self.deferred_end.is_none() && horizon_tick >= self.last_tick)
    }

    fn read_through(
        &mut self,
        read_tick: u32,
        emit: &mut impl FnMut(ServerMsg) -> Result<(), MatchError>,
    ) -> Result<(), MatchError> {
        let mut messages = Vec::new();
        for _ in 0..MAX_POLLS_PER_ADVANCE {
            if self.eof_reached {
                break;
            }
            let records = self.player.read_through(read_tick);
            if let Some(err) = self.player.error() {
                return Err(MatchError::Io(err.to_string()));
            }
            let empty = records.is_empty();
            for record in records {
                messages.clear();
                if let Some(projector) = &mut self.projector {
                    projector.project_record_into(&record, &mut messages);
                } else {
                    match record {
                        ReplayRecord::Msg(msg) => messages.push(msg),
                        ReplayRecord::Heard(heard) => messages.push(ServerMsg::Heard(heard)),
                        ReplayRecord::Orders { tick, orders } => {
                            messages.push(ServerMsg::Orders { tick, orders });
                        }
                        _ => {}
                    }
                }
                for msg in messages.drain(..) {
                    self.handle_message(msg, emit)?;
                }
            }
            if self.player.finished() {
                if let Some(projector) = &mut self.projector {
                    messages.clear();
                    projector.drain_buffered_orders(&mut messages);
                    for msg in messages.drain(..) {
                        self.handle_message(msg, emit)?;
                    }
                }
                self.eof_reached = true;
            } else if empty && self.player.status() != ReplayStatus::CatchingUp {
                break;
            }
        }
        Ok(())
    }
}

pub(crate) struct Recording {
    bytes: Arc<[u8]>,
    keyframes: Vec<(u32, u64)>,
    stream: StreamState,
}

impl Recording {
    pub(crate) fn open(
        bytes: Vec<u8>,
        at: Instant,
        perspective: Perspective,
    ) -> Result<(ClientApp<Session>, Self), MatchError> {
        let bytes: Arc<[u8]> = bytes.into();
        let keyframes = collect_keyframes(&bytes)?;
        let first_tick = probe_first_tick(&bytes)?;
        let last_keyframe = keyframes
            .last()
            .map_or(first_tick, |&(tick, _)| tick)
            .max(first_tick);
        let timeline = Timeline::Recorded {
            first: Tick::new(first_tick),
            last: Tick::new(last_keyframe),
        };
        let mut app = ClientApp::new(Session::watching(timeline, perspective));
        let mut recording = Self {
            stream: StreamState::open(&bytes, None, perspective)?,
            bytes,
            keyframes,
        };
        let finished = recording.stream.drain_through(first_tick, |msg| {
            feed_message(&mut app, at, msg, &mut |_| {})
        })?;
        if finished {
            app.mark_recorded_finished();
        }
        if app.latest_tick().is_none() {
            return Err(MatchError::NoOpeningSnapshot);
        }
        Ok((app, recording))
    }

    pub(crate) fn advance_to(
        &mut self,
        app: &mut ClientApp<Session>,
        at: Instant,
        horizon_tick: u32,
        on_tick: &mut impl FnMut(TickContext<'_>),
    ) -> Result<(), MatchError> {
        let finished = self
            .stream
            .drain_through(horizon_tick, |msg| feed_message(app, at, msg, on_tick))?;
        if finished {
            app.mark_recorded_finished();
        }
        Ok(())
    }

    pub(crate) fn reposition(
        &mut self,
        app: &mut ClientApp<Session>,
        at: Instant,
        reposition: Reposition,
        on_tick: &mut impl FnMut(TickContext<'_>),
    ) -> Result<(), MatchError> {
        let target_tick = reposition.tick.index();
        let keyframe = self
            .keyframes
            .iter()
            .copied()
            .filter(|&(tick, _)| tick <= target_tick)
            .max_by_key(|&(tick, _)| tick)
            .map(|(_, offset)| offset);
        self.stream = StreamState::open(&self.bytes, keyframe, reposition.perspective)?;
        let finished = self.stream.drain_through(target_tick, |msg| {
            feed_message(app, at, msg, &mut |ctx| {
                if ctx.tick().index() >= target_tick {
                    on_tick(ctx);
                }
            })
        })?;
        self.recall_switches(app, target_tick, reposition.perspective)?;
        if finished {
            app.mark_recorded_finished();
        }
        Ok(())
    }

    /// Reads back from the keyframe of a seek, one after another, until it is settled which items are
    /// switched on. Where nobody has one, or where their auras tell, nothing is read.
    fn recall_switches(
        &self,
        app: &mut ClientApp<Session>,
        target_tick: u32,
        perspective: Perspective,
    ) -> Result<(), MatchError> {
        let before = self.keyframes.iter().rev();
        let mut before = before.filter(|&&(tick, _)| tick <= target_tick);
        let Some(&(mut end, _)) = before.next() else {
            return Ok(());
        };
        let starts = before.map(|&(tick, offset)| (tick, Some(offset)));
        for (tick, offset) in starts.chain([(0, None)]).take(MAX_RECALLED) {
            if !app.switches().is_some_and(Switches::is_open) {
                break;
            }
            let mut last = None;
            let mut told = Switches::default();
            let mut stream = StreamState::open(&self.bytes, offset, perspective)?;
            stream.read_through(end, &mut |msg| {
                let (view, events) = match msg {
                    ServerMsg::Spectate(rec) => (rec.view, rec.events),
                    ServerMsg::Tick(rec) => (rec.view, rec.events),
                    _ => return Ok(()),
                };
                let since = view.skipped_ticks.iter().flat_map(|tick| &tick.events);
                told = told.read(last.as_ref(), &view, since.chain(&events));
                last = Some(view);
                Ok(())
            })?;
            app.settle_switches(&told);
            end = tick;
        }
        Ok(())
    }
}

fn feed_message(
    app: &mut ClientApp<Session>,
    at: Instant,
    msg: ServerMsg,
    on_tick: &mut impl FnMut(TickContext<'_>),
) -> Result<(), MatchError> {
    app.push_server(at, msg)?;
    app.advance_to(at, on_tick)?;
    Ok(())
}

fn probe_first_tick(bytes: &Arc<[u8]>) -> Result<u32, MatchError> {
    let mut player = ReplayPlayer::from_reader(Cursor::new(bytes.clone()));
    let mut saw_start = false;
    for _ in 0..MAX_POLLS_PER_ADVANCE {
        let records = player.read_through(u32::MAX);
        if let Some(err) = player.error() {
            return Err(MatchError::Io(err.to_string()));
        }
        let empty = records.is_empty();
        for record in records {
            match record {
                ReplayRecord::Msg(ServerMsg::MatchStart { .. }) => saw_start = true,
                ReplayRecord::Msg(ServerMsg::Spectate(rec)) => {
                    if !saw_start {
                        return Err(MatchError::NoMatchStart);
                    }
                    return Ok(rec.tick.index());
                }
                ReplayRecord::Msg(ServerMsg::Tick(rec)) => {
                    if !saw_start {
                        return Err(MatchError::NoMatchStart);
                    }
                    return Ok(rec.tick.index());
                }
                _ => {}
            }
        }
        if player.finished() || (empty && player.status() != ReplayStatus::CatchingUp) {
            break;
        }
    }
    if !saw_start {
        Err(MatchError::NoMatchStart)
    } else {
        Err(MatchError::NoOpeningSnapshot)
    }
}

fn collect_keyframes(bytes: &Arc<[u8]>) -> Result<Vec<(u32, u64)>, MatchError> {
    let mut cursor = Cursor::new(bytes.clone());
    scan_keyframes(&mut cursor).map_err(|error| match error.kind() {
        ErrorKind::UnexpectedEof => MatchError::RecordingCutShort,
        _ => MatchError::Io(error.to_string()),
    })
}
