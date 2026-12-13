//! `.brp` replay feed driven by `gemdota2_engine::api::Playback` controls.
//! Works identically on native and wasm32 without floating-point arithmetic or wall clocks.
use bota_proto::{EventKind, MatchInfo, ReplayRecord, ServerMsg, WorldView};
use bota_replay::{
    project::TeamProjector,
    reader::{ReplayPlayer, scan_keyframes},
};
use gemdota2_engine::api::{
    Control, Instant, Perspective, SceneBatch, SceneReader, Tick, TickContext, TickRate, World,
    WorldError, WorldFrame,
};
use std::{io::Cursor, sync::Arc, time::Duration};

const MAX_POLLS_PER_ADVANCE: usize = 8192;
const LOOKAHEAD_TICKS: u32 = 2;

#[derive(Debug)]
pub enum ReplayError {
    Io(String),
    NoMatchStart,
    NoOpeningSnapshot,
    World(WorldError),
}

impl std::fmt::Display for ReplayError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(msg) => write!(f, "replay I/O: {msg}"),
            Self::NoMatchStart => f.write_str("replay missing MatchStart record"),
            Self::NoOpeningSnapshot => f.write_str("replay missing opening snapshot"),
            Self::World(err) => write!(f, "replay world error: {err:?}"),
        }
    }
}

impl std::error::Error for ReplayError {}

impl From<WorldError> for ReplayError {
    fn from(error: WorldError) -> Self {
        Self::World(error)
    }
}

struct StreamState {
    player: ReplayPlayer,
    projector: Option<TeamProjector>,
    started: bool,
    cursor_tick: u32,
    pending_view: Option<WorldView>,
    match_info: Option<MatchInfo>,
    finished: bool,
}

impl StreamState {
    fn open(
        bytes: &Arc<[u8]>,
        offset: Option<u64>,
        perspective: Perspective,
    ) -> Result<Self, ReplayError> {
        let mut player = match offset {
            Some(off) if off > 0 => ReplayPlayer::from_keyframe(Cursor::new(bytes.clone()), off)
                .map_err(|e| ReplayError::Io(e.to_string()))?,
            _ => {
                let mut p = ReplayPlayer::from_reader(Cursor::new(bytes.clone()));
                p.require_current_wire()
                    .map_err(|e| ReplayError::Io(e.to_string()))?;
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
            started: false,
            cursor_tick: 0,
            pending_view: None,
            match_info: None,
            finished: false,
        })
    }

    fn drain_until(
        &mut self,
        target_tick: u32,
        mut on_tick_record: impl FnMut(WorldView, Vec<EventKind>) -> Result<(), ReplayError>,
    ) -> Result<(), ReplayError> {
        if self.finished {
            return Ok(());
        }
        if self.started && target_tick > self.cursor_tick {
            self.player
                .advance_ticks(f64::from(target_tick - self.cursor_tick));
            self.cursor_tick = target_tick;
        }
        let mut messages = Vec::new();
        for _ in 0..MAX_POLLS_PER_ADVANCE {
            let records = self.player.poll_played(Duration::ZERO);
            if let Some(err) = self.player.error() {
                return Err(ReplayError::Io(err.to_string()));
            }
            let empty = records.is_empty();
            let mut just_started = false;
            for record in records {
                if !self.started
                    && let ReplayRecord::Msg(ServerMsg::Snapshot { view }) = &record
                {
                    self.started = true;
                    self.cursor_tick = view.tick;
                    just_started = true;
                }
                messages.clear();
                if let Some(projector) = &mut self.projector {
                    projector.project_record_into(&record, &mut messages);
                } else {
                    match record {
                        ReplayRecord::Msg(msg) => messages.push(msg),
                        ReplayRecord::Heard(heard) => messages.push(ServerMsg::Heard(heard)),
                        _ => {}
                    }
                }
                for msg in messages.drain(..) {
                    self.handle_message(msg, &mut on_tick_record)?;
                }
            }
            if just_started && target_tick > self.cursor_tick {
                self.player
                    .advance_ticks(f64::from(target_tick - self.cursor_tick));
                self.cursor_tick = target_tick;
                continue;
            }
            if self.player.finished() {
                if let Some(projector) = &mut self.projector {
                    messages.clear();
                    projector.drain_buffered_orders(&mut messages);
                }
                if let Some(view) = self.pending_view.take() {
                    on_tick_record(view, Vec::new())?;
                }
                self.finished = true;
                break;
            }
            if empty {
                break;
            }
        }
        Ok(())
    }

    fn handle_message(
        &mut self,
        msg: ServerMsg,
        on_tick_record: &mut impl FnMut(WorldView, Vec<EventKind>) -> Result<(), ReplayError>,
    ) -> Result<(), ReplayError> {
        match msg {
            ServerMsg::MatchStart { info } => {
                self.match_info = Some(info);
            }
            ServerMsg::Snapshot { mut view } => {
                if self.projector.is_none() {
                    view.viewer = None;
                }
                let tick = view.tick;
                if tick > self.cursor_tick {
                    self.cursor_tick = tick;
                }
                if let Some(prev) = self.pending_view.replace(view) {
                    on_tick_record(prev, Vec::new())?;
                }
            }
            ServerMsg::Events { tick, events } => {
                if let Some(prev) = self.pending_view.take() {
                    if prev.tick == tick {
                        on_tick_record(prev, events)?;
                    } else {
                        on_tick_record(prev, Vec::new())?;
                    }
                }
            }
            _ => {}
        }
        Ok(())
    }
}

/// Complete replay playback controller over a `.brp` byte buffer.
pub struct ReplayFeed {
    bytes: Arc<[u8]>,
    keyframes: Vec<(u32, u64)>,
    perspective: Perspective,
    stream: StreamState,
    world: World,
    match_info: MatchInfo,
    first_tick: u32,
}

impl ReplayFeed {
    /// Open a `.brp` replay at `at` in `perspective` (`Radiant`, `Dire`, or `Spectator`).
    pub fn open(
        bytes: Vec<u8>,
        at: Instant,
        perspective: Perspective,
    ) -> Result<Self, ReplayError> {
        let bytes: Arc<[u8]> = bytes.into();
        let keyframes = collect_keyframes(&bytes)?;
        let mut stream = StreamState::open(&bytes, None, perspective)?;
        let mut opening: Option<(WorldView, Vec<EventKind>)> = None;
        for _ in 0..64 {
            stream.drain_until(0, |view, events| {
                if opening.is_none() {
                    opening = Some((view, events));
                }
                Ok(())
            })?;
            if opening.is_some() || stream.finished {
                break;
            }
        }
        if opening.is_none()
            && let Some(view) = stream.pending_view.take()
        {
            opening = Some((view, Vec::new()));
        }
        let info = stream.match_info.clone().ok_or(ReplayError::NoMatchStart)?;
        let (first_view, first_events) = opening.ok_or(ReplayError::NoOpeningSnapshot)?;
        let rate =
            TickRate::announced(&info).map_err(|e| ReplayError::World(WorldError::Timing(e)))?;
        let first_tick = first_view.tick;
        let mut world = World::replay(
            info.match_id,
            rate,
            perspective,
            info.rules.pregame_ticks,
            at,
            Tick::from_record(first_tick),
        );
        world.ingest_replay(Arc::new(first_view), &first_events, None, |_| {})?;
        let mut feed = Self {
            bytes,
            keyframes,
            perspective,
            stream,
            world,
            match_info: info,
            first_tick,
        };
        feed.fill_to(first_tick.saturating_add(LOOKAHEAD_TICKS), |_| {})?;
        Ok(feed)
    }

    pub fn world(&self) -> &World {
        &self.world
    }

    pub fn perspective(&self) -> Perspective {
        self.perspective
    }

    pub fn first_tick(&self) -> Tick {
        Tick::from_record(self.first_tick)
    }

    pub fn match_info(&self) -> &MatchInfo {
        &self.match_info
    }

    pub fn last_keyframe_tick(&self) -> Tick {
        Tick::from_record(
            self.keyframes
                .last()
                .map_or(self.first_tick, |&(tick, _)| tick)
                .max(self.first_tick),
        )
    }

    pub fn keyframes(&self) -> &[(u32, u64)] {
        &self.keyframes
    }

    pub fn finished(&self) -> bool {
        self.stream.finished
    }

    pub fn sample(&self, at: Instant) -> Result<WorldFrame<'_>, WorldError> {
        self.world.sample(at)
    }

    pub fn next_scene<'a>(&self, reader: &'a mut SceneReader) -> Option<SceneBatch<'a>> {
        reader.next(&self.world)
    }

    /// Advance the replay stream to supply the bracketing cuts needed at `at`.
    pub fn advance(
        &mut self,
        at: Instant,
        on_tick: impl FnMut(TickContext<'_>),
    ) -> Result<(), ReplayError> {
        let wanted = self
            .world
            .playback_time(at)?
            .tick()
            .index()
            .saturating_add(LOOKAHEAD_TICKS);
        self.fill_to(wanted, on_tick)
    }

    /// Apply a replay playback control (`Pause`, `Resume`, `Rate`, or `Seek`).
    pub fn control(
        &mut self,
        at: Instant,
        control: Control,
        mut on_tick: impl FnMut(TickContext<'_>),
    ) -> Result<(), ReplayError> {
        if !matches!(control, Control::Seek(_)) {
            self.advance(at, &mut on_tick)?;
        }
        let reset = self.world.control(at, control)?;
        if reset && let Control::Seek(target) = control {
            self.reposition(target.index(), &mut on_tick)?;
        }
        Ok(())
    }

    /// Switch replay perspective (`Radiant`, `Dire`, or `Spectator`) at `at`
    /// without leaking fogged units, gold, or entity handles across views.
    pub fn set_perspective(
        &mut self,
        at: Instant,
        perspective: Perspective,
        mut on_tick: impl FnMut(TickContext<'_>),
    ) -> Result<(), ReplayError> {
        if perspective == self.perspective {
            return Ok(());
        }
        let target = self.world.playback_time(at)?.tick().index();
        self.perspective = perspective;
        self.world.set_perspective(perspective)?;
        self.reposition(target, &mut on_tick)
    }

    fn fill_to(
        &mut self,
        target_tick: u32,
        mut on_tick: impl FnMut(TickContext<'_>),
    ) -> Result<(), ReplayError> {
        let world = &mut self.world;
        self.stream.drain_until(target_tick, |view, events| {
            let latest = world.latest_tick().map(Tick::index);
            if latest.is_some_and(|n| view.tick <= n) {
                return Ok(());
            }
            world.ingest_replay(Arc::new(view), &events, None, &mut on_tick)?;
            Ok(())
        })
    }

    fn reposition(
        &mut self,
        target_tick: u32,
        on_tick: &mut impl FnMut(TickContext<'_>),
    ) -> Result<(), ReplayError> {
        let keyframe = self
            .keyframes
            .iter()
            .copied()
            .filter(|&(tick, _)| tick <= target_tick)
            .max_by_key(|&(tick, _)| tick)
            .map(|(_, offset)| offset);
        self.stream = StreamState::open(&self.bytes, keyframe, self.perspective)?;
        let world = &mut self.world;
        let goal = target_tick.saturating_add(LOOKAHEAD_TICKS);
        let mut last_before: Option<(WorldView, Vec<EventKind>)> = None;
        let mut ingested = false;
        self.stream.drain_until(goal, |view, events| {
            if view.tick < target_tick {
                last_before = Some((view, events));
                return Ok(());
            }
            if !ingested
                && view.tick > target_tick
                && let Some((prev_view, prev_events)) = last_before.take()
            {
                world.ingest_replay(Arc::new(prev_view), &prev_events, None, &mut *on_tick)?;
                ingested = true;
            }
            world.ingest_replay(Arc::new(view), &events, None, &mut *on_tick)?;
            ingested = true;
            Ok(())
        })?;
        if !ingested && let Some((prev_view, prev_events)) = last_before.take() {
            world.ingest_replay(Arc::new(prev_view), &prev_events, None, &mut *on_tick)?;
        }
        Ok(())
    }
}

fn collect_keyframes(bytes: &Arc<[u8]>) -> Result<Vec<(u32, u64)>, ReplayError> {
    let mut cursor = Cursor::new(bytes.clone());
    scan_keyframes(&mut cursor).map_err(|e| ReplayError::Io(e.to_string()))
}
