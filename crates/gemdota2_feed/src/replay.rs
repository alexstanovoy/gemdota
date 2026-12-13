//! `.drp` replay reader driving `ClientApp<Session>` via integer `ReplayPlayer::read_through(u32)`.
//! Zero floating-point arithmetic, zero clocks, and full message fidelity (`MatchOver`, `MatchAborted`,
//! `Heard`, `SeatIdentity`, `PauseChanged`, `WorkshopCastability`, and `ScanState`).
use crate::{MatchError, Session};
use dotaoss_proto::{EventKind, ReplayRecord, ServerMsg, WorkshopCastabilityView, WorldView};
use dotaoss_replay::{
    project::TeamProjector,
    reader::{ReplayPlayer, ReplayStatus, scan_keyframes},
};
use gemdota2_engine::api::{
    ClientApp, Instant, Perspective, Reposition, Tick, TickContext, Timeline,
};
use std::{io::Cursor, sync::Arc};

const MAX_POLLS_PER_ADVANCE: usize = 8192;
const LOOKAHEAD_TICKS: u32 = 2;

struct PendingTick {
    view: WorldView,
    workshops: Vec<WorkshopCastabilityView>,
    events: Vec<EventKind>,
    trailing: Vec<ServerMsg>,
}

struct StreamState {
    player: ReplayPlayer,
    projector: Option<TeamProjector>,
    pending: Option<PendingTick>,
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
        let mut player = match offset {
            Some(off) if off > 0 => ReplayPlayer::from_keyframe(Cursor::new(bytes.clone()), off)
                .map_err(|e| MatchError::Io(e.to_string()))?,
            _ => {
                let mut p = ReplayPlayer::from_reader(Cursor::new(bytes.clone()));
                p.require_current_wire()
                    .map_err(|e| MatchError::Io(e.to_string()))?;
                p
            }
        };
        player.paused = false;
        let projector = match perspective {
            Perspective::Team(team) => Some(TeamProjector::new(team)),
            Perspective::Spectator => None,
        };
        Ok(Self {
            player,
            projector,
            pending: None,
            deferred_end: None,
            last_tick: 0,
            eof_reached: false,
        })
    }

    fn flush_pending(
        &mut self,
        emit: &mut impl FnMut(ServerMsg) -> Result<(), MatchError>,
    ) -> Result<(), MatchError> {
        let Some(tick) = self.pending.take() else {
            return Ok(());
        };
        let tick_index = tick.view.tick;
        emit(ServerMsg::Snapshot { view: tick.view })?;
        for obs in tick.workshops {
            emit(ServerMsg::WorkshopCastability(obs))?;
        }
        emit(ServerMsg::Events {
            tick: tick_index,
            events: tick.events,
        })?;
        for msg in tick.trailing {
            emit(msg)?;
        }
        Ok(())
    }

    fn handle_message(
        &mut self,
        msg: ServerMsg,
        emit: &mut impl FnMut(ServerMsg) -> Result<(), MatchError>,
    ) -> Result<(), MatchError> {
        match msg {
            ServerMsg::MatchStart { .. } => {
                self.flush_pending(emit)?;
                emit(msg)?;
            }
            ServerMsg::SeatIdentity(_) => {
                // Deliver seat identities ahead of queued chat so roster names resolve immediately.
                emit(msg)?;
            }
            ServerMsg::Snapshot { mut view } => {
                if self.projector.is_none() {
                    view.viewer = None;
                }
                if view.tick > self.last_tick {
                    self.last_tick = view.tick;
                }
                self.flush_pending(emit)?;
                self.pending = Some(PendingTick {
                    view,
                    workshops: Vec::new(),
                    events: Vec::new(),
                    trailing: Vec::new(),
                });
            }
            ServerMsg::WorkshopCastability(obs) => {
                if let Some(pending) = &mut self.pending {
                    if obs.tick == pending.view.tick {
                        pending.workshops.push(obs);
                    }
                } else {
                    emit(ServerMsg::WorkshopCastability(obs))?;
                }
            }
            ServerMsg::Events { tick, events } => {
                if let Some(pending) = &mut self.pending
                    && pending.view.tick == tick
                {
                    pending.events.extend(events);
                }
            }
            ServerMsg::MatchOver { ref stats, .. } => {
                let end_tick = stats.duration.max(self.last_tick);
                self.flush_pending(emit)?;
                self.deferred_end = Some((end_tick, msg));
            }
            ServerMsg::MatchAborted { ref stats, .. } => {
                let end_tick = stats
                    .as_ref()
                    .map_or(self.last_tick, |s| s.duration)
                    .max(self.last_tick);
                self.flush_pending(emit)?;
                self.deferred_end = Some((end_tick, msg));
            }
            other => {
                if let Some(pending) = &mut self.pending {
                    pending.trailing.push(other);
                } else {
                    emit(other)?;
                }
            }
        }
        Ok(())
    }

    fn drain_through(
        &mut self,
        read_tick: u32,
        horizon_tick: u32,
        mut emit: impl FnMut(ServerMsg) -> Result<(), MatchError>,
    ) -> Result<bool, MatchError> {
        if !self.eof_reached {
            let mut messages = Vec::new();
            for _ in 0..MAX_POLLS_PER_ADVANCE {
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
                        self.handle_message(msg, &mut emit)?;
                    }
                }
                if self.player.finished() {
                    if let Some(projector) = &mut self.projector {
                        messages.clear();
                        projector.drain_buffered_orders(&mut messages);
                        for msg in messages.drain(..) {
                            self.handle_message(msg, &mut emit)?;
                        }
                    }
                    self.flush_pending(&mut emit)?;
                    self.eof_reached = true;
                    break;
                }
                if empty && self.player.status() != ReplayStatus::CatchingUp {
                    break;
                }
            }
            self.flush_pending(&mut emit)?;
        }
        if let Some((end_tick, _)) = &self.deferred_end
            && (horizon_tick >= *end_tick || (self.eof_reached && horizon_tick >= self.last_tick))
            && let Some((_, end_msg)) = self.deferred_end.take()
        {
            emit(end_msg)?;
        }
        Ok(self.eof_reached && self.deferred_end.is_none() && horizon_tick >= self.last_tick)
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
            first: Tick::from_record(first_tick),
            last: Tick::from_record(last_keyframe),
        };
        let mut app = ClientApp::new(Session::watching(timeline, perspective));
        let mut recording = Self {
            stream: StreamState::open(&bytes, None, perspective)?,
            bytes,
            keyframes,
        };
        let goal = first_tick.saturating_add(LOOKAHEAD_TICKS);
        let finished = recording.stream.drain_through(goal, first_tick, |msg| {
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
        let read_tick = horizon_tick.saturating_add(LOOKAHEAD_TICKS);
        let finished = self.stream.drain_through(read_tick, horizon_tick, |msg| {
            feed_message(app, at, msg, on_tick)
        })?;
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
        let goal = target_tick.saturating_add(LOOKAHEAD_TICKS);
        let finished = self.stream.drain_through(goal, target_tick, |msg| {
            feed_message(app, at, msg, &mut |ctx| {
                if ctx.tick().index() >= target_tick {
                    on_tick(ctx);
                }
            })
        })?;
        if finished {
            app.mark_recorded_finished();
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
    player
        .require_current_wire()
        .map_err(|e| MatchError::Io(e.to_string()))?;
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
                ReplayRecord::Msg(ServerMsg::Snapshot { view }) => {
                    if !saw_start {
                        return Err(MatchError::NoMatchStart);
                    }
                    return Ok(view.tick);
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
    scan_keyframes(&mut cursor).map_err(|e| MatchError::Io(e.to_string()))
}
