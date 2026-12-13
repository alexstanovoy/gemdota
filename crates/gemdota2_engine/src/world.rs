//! A live history for one point of view. The session admits records and the
//! engine keeps their presentation horizon, including the older discrete state.
mod courier;
pub use courier::CourierCommand;
mod cast;
pub use cast::{CastCommit, Windup};
mod occurrence;
mod scene;
use crate::api::{Control, Instant, Live, Playback, StreamTime, Tick, TickRate, TimingError};
use alloc::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    sync::Arc,
};
use bota_proto::{EntityId, EventKind, Team, UnitView, WorldView};
use gemdota2_gpu_types::{FrameHeader, InstanceKey, Transform};
pub use occurrence::{ActiveEffect, EffectStream, Occurrence, ability_key};
use scene::Scope;
pub use scene::{SceneBatch, SceneReader};

/// Viewer authority for a live match or replay stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Perspective {
    Team(Team),
    Spectator,
}

impl Perspective {
    #[must_use]
    pub const fn viewer(self) -> Option<Team> {
        match self {
            Self::Team(team) => Some(team),
            Self::Spectator => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorldError {
    WrongViewer,
    OutOfOrder,
    Limit,
    Timing(TimingError),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GameTime(i64);
impl GameTime {
    pub fn micros(self) -> i64 {
        self.0
    }
}

/// One delivery edge. An event in a skipped prefix deliberately has no view.
pub struct TickContext<'a> {
    rate: TickRate,
    scope: Scope,
    game_tick: Option<i64>,
    tick: Tick,
    view: Option<&'a WorldView>,
    events: &'a [EventKind],
}

impl<'a> TickContext<'a> {
    pub fn game_tick(&self) -> Option<i64> {
        self.game_tick
    }
    pub fn tick(&self) -> Tick {
        self.tick
    }
    pub fn view(&self) -> Option<&'a WorldView> {
        self.view
    }
    pub fn facts(&self) -> impl Iterator<Item = Fact<'a>> {
        let tick = self.tick;
        let scope = self.scope;
        let at = self
            .game_tick
            .map(|n| GameTime((n * 1_000_000).div_euclid(i64::from(self.rate.hz()))));
        self.events
            .iter()
            .enumerate()
            .map(move |(ordinal, event)| Fact {
                at,
                scope,
                tick,
                ordinal: ordinal as u32,
                event,
            })
    }
}

pub struct Fact<'a> {
    at: Option<GameTime>,
    scope: Scope,
    tick: Tick,
    ordinal: u32,
    event: &'a EventKind,
}
impl<'a> Fact<'a> {
    pub fn tick(&self) -> Tick {
        self.tick
    }
    pub fn ordinal(&self) -> u32 {
        self.ordinal
    }
    pub fn event(&self) -> &'a EventKind {
        self.event
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScanState {
    pub charges: u8,
    pub available: bool,
}

struct Record {
    scan: Option<ScanState>,
    playout: Option<crate::api::PlayoutMap>,
    sequence: u64,
    view: Arc<WorldView>,
    jumps: BTreeSet<EntityId>,
}

enum Playout {
    Live(Live),
    Replay(Playback),
}

pub struct World {
    scope: Scope,
    rate: TickRate,
    pregame: u32,
    playout: Playout,
    records: VecDeque<Record>,
    visible_since: BTreeMap<EntityId, u32>,
}

impl World {
    pub fn new(rate: TickRate, viewer: Team, pregame: u32) -> Self {
        Self::live(0, rate, viewer, pregame)
    }

    pub(crate) fn live(match_id: u64, rate: TickRate, viewer: Team, pregame: u32) -> Self {
        // Three seconds of catch-up, maximum delay and one second of late input.
        let history = usize::from(rate.hz()) * 5 + 2;
        Self {
            scope: Scope {
                viewer: Some(viewer),
                match_id,
                epoch: 0,
            },
            rate,
            pregame,
            playout: Playout::Live(Live::new(rate)),
            records: VecDeque::with_capacity(history),
            visible_since: BTreeMap::new(),
        }
    }

    /// Construct a replay world driven by recorded `Playback` controls instead of live jitter.
    pub fn replay(
        match_id: u64,
        rate: TickRate,
        perspective: Perspective,
        pregame: u32,
        at: Instant,
        start_tick: Tick,
    ) -> Self {
        let history = usize::from(rate.hz()) * 4 + 8;
        Self {
            scope: Scope {
                viewer: perspective.viewer(),
                match_id,
                epoch: 0,
            },
            rate,
            pregame,
            playout: Playout::Replay(Playback::new(rate, at, start_tick)),
            records: VecDeque::with_capacity(history),
            visible_since: BTreeMap::new(),
        }
    }

    pub fn rate(&self) -> TickRate {
        self.rate
    }

    pub fn perspective(&self) -> Perspective {
        match self.scope.viewer {
            Some(team) => Perspective::Team(team),
            None => Perspective::Spectator,
        }
    }

    pub fn epoch(&self) -> u64 {
        self.scope.epoch
    }

    fn reset(&mut self) -> Result<(), WorldError> {
        self.scope.epoch = self.scope.epoch.checked_add(1).ok_or(WorldError::Limit)?;
        self.records.clear();
        self.visible_since.clear();
        Ok(())
    }

    pub(crate) fn pause(&mut self, tick: Tick) -> Result<(), WorldError> {
        match &mut self.playout {
            Playout::Live(live) => live.pause(tick).map_err(WorldError::Timing),
            Playout::Replay(_) => Err(WorldError::Timing(TimingError::NoBaseline)),
        }
    }

    pub fn reconnect(&mut self) -> Result<(), WorldError> {
        self.reset()?;
        if let Playout::Live(live) = &mut self.playout {
            live.reconnect();
        }
        Ok(())
    }

    /// Record a replay playback control. Seeking bumps the epoch and clears cached records.
    pub fn control(&mut self, at: Instant, control: Control) -> Result<bool, WorldError> {
        let Playout::Replay(playback) = &mut self.playout else {
            return Err(WorldError::Timing(TimingError::NoBaseline));
        };
        playback.record(at, control).map_err(WorldError::Timing)?;
        if matches!(control, Control::Seek(_)) {
            self.reset()?;
            return Ok(true);
        }
        Ok(false)
    }

    /// Switch replay perspective atomically, bumping epoch and discarding prior team history.
    pub fn set_perspective(&mut self, perspective: Perspective) -> Result<(), WorldError> {
        if !matches!(self.playout, Playout::Replay(_)) {
            return Err(WorldError::WrongViewer);
        }
        self.scope.viewer = perspective.viewer();
        self.reset()
    }

    /// Query the replay clock's target stream position at `at`.
    pub fn playback_time(&self, at: Instant) -> Result<StreamTime, WorldError> {
        match &self.playout {
            Playout::Replay(playback) => playback.sample(at).map_err(WorldError::Timing),
            Playout::Live(live) => live.sample(at).map_err(WorldError::Timing),
        }
    }

    fn validate(&self, view: &WorldView, events: &[EventKind]) -> Result<(), WorldError> {
        use bota_proto::limits;
        if view.viewer != self.scope.viewer {
            return Err(WorldError::WrongViewer);
        }
        if view.skipped_ticks.len() > limits::MAX_SKIPPED_TICKS
            || events.len() > limits::MAX_EVENTS_PER_BATCH
            || view.units.len() > limits::MAX_VIEW_UNITS
        {
            return Err(WorldError::Limit);
        }
        let mut previous = self.records.back().map(|last| last.view.tick);
        let mut remaining = limits::MAX_EVENTS_PER_BATCH;
        for skipped in &view.skipped_ticks {
            remaining = remaining
                .checked_sub(skipped.events.len())
                .ok_or(WorldError::Limit)?;
            if previous.is_some_and(|n| skipped.tick <= n) {
                return Err(WorldError::OutOfOrder);
            }
            previous = Some(skipped.tick);
        }
        if previous.is_some_and(|n| view.tick <= n) {
            return Err(WorldError::OutOfOrder);
        }
        Ok(())
    }

    /// Only called after validation and completion by the seat adapter.
    pub fn ingest(
        &mut self,
        at: Instant,
        view: Arc<WorldView>,
        events: &[EventKind],
        on_tick: impl FnMut(TickContext<'_>),
    ) -> Result<(), WorldError> {
        self.ingest_seat(at, view, events, None, on_tick)
    }

    /// Ingest one projected replay tick into a replay world without live jitter estimation.
    pub fn ingest_replay(
        &mut self,
        view: Arc<WorldView>,
        events: &[EventKind],
        scan: Option<ScanState>,
        on_tick: impl FnMut(TickContext<'_>),
    ) -> Result<(), WorldError> {
        if !matches!(self.playout, Playout::Replay(_)) {
            return Err(WorldError::WrongViewer);
        }
        self.validate(&view, events)?;
        let tick = Tick::from_record(view.tick);
        self.commit_record(tick, view, events, scan, None, on_tick);
        Ok(())
    }

    pub(crate) fn ingest_seat(
        &mut self,
        at: Instant,
        view: Arc<WorldView>,
        events: &[EventKind],
        scan: Option<ScanState>,
        on_tick: impl FnMut(TickContext<'_>),
    ) -> Result<(), WorldError> {
        self.validate(&view, events)?;
        let tick = Tick::from_record(view.tick);
        let reset = match &mut self.playout {
            Playout::Live(live) => live.arrive(at, tick).map_err(WorldError::Timing)?,
            Playout::Replay(_) => return Err(WorldError::WrongViewer),
        };
        if reset {
            self.reset()?;
        }
        let mapping = match &self.playout {
            Playout::Live(live) => Some(live.mapping().map_err(WorldError::Timing)?),
            Playout::Replay(_) => None,
        };
        self.commit_record(tick, view, events, scan, mapping, on_tick);
        Ok(())
    }

    fn commit_record(
        &mut self,
        tick: Tick,
        view: Arc<WorldView>,
        events: &[EventKind],
        scan: Option<ScanState>,
        playout: Option<crate::api::PlayoutMap>,
        mut on_tick: impl FnMut(TickContext<'_>),
    ) {
        for skipped in &view.skipped_ticks {
            on_tick(TickContext {
                rate: self.rate,
                scope: self.scope,
                game_tick: None,
                tick: Tick::from_record(skipped.tick),
                view: None,
                events: &skipped.events,
            });
        }
        on_tick(TickContext {
            rate: self.rate,
            scope: self.scope,
            game_tick: Some(i64::from(view.game_tick()) - i64::from(self.pregame)),
            tick,
            view: Some(&view),
            events,
        });

        // Revoke immediately. A reappearing handle cannot resurrect a hidden sample.
        self.visible_since.retain(|id, _| view.unit(*id).is_some());
        for unit in &view.units {
            self.visible_since.entry(unit.id).or_insert(view.tick);
        }
        let jumps = events
            .iter()
            .filter_map(|event| match event {
                EventKind::PositionDiscontinuity { entity, .. } => Some(*entity),
                _ => None,
            })
            .collect();
        let sequence = self.records.back().map_or(0, |r| r.sequence + 1);
        if self.records.len() == self.records.capacity() {
            self.records.pop_front();
        }
        self.records.push_back(Record {
            scan,
            playout,
            sequence,
            view,
            jumps,
        });
    }

    pub fn sample(&self, at: Instant) -> Result<WorldFrame<'_>, WorldError> {
        let (available, last, time) = match &self.playout {
            Playout::Live(_) => {
                // Input may arrive after a later receipt. Historical authorization
                // still intersects current visibility, but its time map cannot change.
                let available = self
                    .records
                    .partition_point(|r| r.playout.is_some_and(|p| p.received() <= at));
                let Some(last) = available.checked_sub(1) else {
                    return Err(WorldError::Timing(TimingError::NoBaseline));
                };
                let time = self.records[last]
                    .playout
                    .expect("live records carry playout map")
                    .sample(at)
                    .map_err(WorldError::Timing)?;
                (available, last, time)
            }
            Playout::Replay(playback) => {
                let time = playback.sample(at).map_err(WorldError::Timing)?;
                let available = self.records.len();
                let Some(last) = available.checked_sub(1) else {
                    return Err(WorldError::Timing(TimingError::NoBaseline));
                };
                (available, last, time)
            }
        };
        let index = self
            .records
            .partition_point(|record| record.view.tick <= time.tick().index())
            .min(available)
            .saturating_sub(1);
        let earlier = self
            .records
            .get(index)
            .ok_or(WorldError::Timing(TimingError::NoBaseline))?;
        let view = &earlier.view;
        let next = self.records.get(index + 1).filter(|next| {
            index < last
                && view.tick == time.tick().index()
                && view.tick.checked_add(1) == Some(next.view.tick)
                && view.game_tick().checked_add(1) == Some(next.view.game_tick())
                && view.pause.is_none()
        });
        let fraction = if next.is_some() { time.fraction() } else { 0 };
        let game_ticks = i64::from(view.game_tick()) - i64::from(self.pregame);
        let phase = if next.is_some() { time.phase() } else { 0 };
        let micros =
            (game_ticks * 1_000_000_000 + phase).div_euclid(i64::from(self.rate.hz()) * 1000);
        let header = FrameHeader {
            epoch: self.scope.epoch,
            sequence: earlier.sequence,
            tick: view.tick,
            fraction,
        };
        Ok(WorldFrame {
            scan: earlier.scan,
            rate: self.rate,
            pregame: self.pregame,
            scope: self.scope,
            header,
            game_time: GameTime(micros),
            earlier: view,
            next,
            visible_since: &self.visible_since,
        })
    }
}

/// This borrow never exposes a complete historical view to the renderer.
pub struct WorldFrame<'a> {
    scan: Option<ScanState>,
    rate: TickRate,
    pregame: u32,
    scope: Scope,
    header: FrameHeader,
    game_time: GameTime,
    earlier: &'a WorldView,
    next: Option<&'a Record>,
    visible_since: &'a BTreeMap<EntityId, u32>,
}

impl<'a> WorldFrame<'a> {
    pub fn rate(&self) -> TickRate {
        self.rate
    }
    pub(crate) fn shop_view(&self) -> &WorldView {
        self.earlier
    }
    pub fn players(&self) -> &[bota_proto::PlayerView] {
        &self.earlier.players
    }
    pub fn perspective(&self) -> Perspective {
        match self.scope.viewer {
            Some(team) => Perspective::Team(team),
            None => Perspective::Spectator,
        }
    }
    pub fn scan(&self) -> Option<ScanState> {
        self.scan
    }
    pub fn glyph(&self) -> Option<bota_proto::GlyphView> {
        let team = self.scope.viewer?;
        self.glyph_for(team)
    }
    pub fn glyph_for(&self, team: Team) -> Option<bota_proto::GlyphView> {
        self.earlier.glyphs.iter().find(|g| g.team == team).copied()
    }
    pub fn night(&self) -> bool {
        self.time_of_day().0
    }

    /// Current day/night state and remaining ticks until the next natural turn
    /// (`None` when a temporary day/night override is active).
    pub fn time_of_day(&self) -> (bool, Option<u32>) {
        match self.earlier.time_of_day_override {
            Some(bota_proto::TimeOfDayOverride::Night) => (true, None),
            Some(bota_proto::TimeOfDayOverride::Day) => (false, None),
            None => {
                let tod = bota_core::time_of_day(
                    self.earlier.day_tick(),
                    bota_core::rules::Schedule::of(self.pregame),
                );
                (tod.night, Some(tod.ticks_left))
            }
        }
    }

    /// Whether global all-vision is active for this frame (e.g. demo or cheat switch).
    pub fn all_vision(&self) -> bool {
        self.earlier.cheats.is_some_and(|cheats| cheats.all_vision)
    }

    #[cfg(feature = "snapshot")]
    pub fn snapshot(&self) -> &'a WorldView {
        self.earlier
    }

    pub fn header(&self) -> FrameHeader {
        self.header
    }
    pub fn game_time(&self) -> GameTime {
        self.game_time
    }

    pub fn unit(&self, id: EntityId) -> Option<UnitSample<'a>> {
        self.sample(self.earlier.unit(id)?)
    }

    pub fn units(&self) -> impl Iterator<Item = UnitSample<'a>> {
        self.earlier
            .units
            .iter()
            .filter_map(|unit| self.sample(unit))
    }

    fn sample(&self, unit: &'a UnitView) -> Option<UnitSample<'a>> {
        if *self.visible_since.get(&unit.id)? > self.header.tick {
            return None;
        }
        let end = self
            .next
            .filter(|r| !r.jumps.contains(&unit.id))
            .and_then(|r| r.view.unit(unit.id))
            .unwrap_or(unit);
        let start = scene::transform(unit);
        let finish = scene::transform(end);
        Some(UnitSample {
            unit,
            start,
            finish,
            fraction: self.header.fraction,
        })
    }
}

pub struct UnitSample<'a> {
    unit: &'a UnitView,
    start: Transform,
    finish: Transform,
    fraction: u16,
}

impl<'a> UnitSample<'a> {
    pub fn key(&self) -> InstanceKey {
        scene::key(self.unit.id)
    }
    pub fn observation(&self) -> &'a UnitView {
        self.unit
    }
    pub fn bracket(&self) -> [Transform; 2] {
        [self.start, self.finish]
    }
    pub fn transform(&self) -> Transform {
        self.start.interpolate(self.finish, self.fraction)
    }
}

use crate::input::{Action, InputError, Presented, RoutedOrder};
use bota_proto::SlotId;

impl WorldFrame<'_> {
    pub fn presented(&self) -> Presented {
        Presented {
            match_id: self.scope.match_id,
            viewer: self.scope.viewer,
            epoch: self.header.epoch,
            sequence: self.header.sequence,
            tick: self.header.tick,
            fraction: self.header.fraction,
        }
    }

    pub fn hero(&self, slot: SlotId) -> Option<UnitSample<'_>> {
        self.unit(self.earlier.player(slot)?.unit?)
    }
}

impl World {
    pub(crate) fn settlement(
        &self,
        slot: SlotId,
        connection: Option<bota_proto::PlayerId>,
    ) -> Option<bota_proto::OrderSettlement> {
        self.records
            .back()?
            .view
            .order_delays
            .iter()
            .find(|d| d.slot == slot)?
            .settled
            .filter(|s| s.connection == connection)
    }
    pub fn latest_tick(&self) -> Option<Tick> {
        self.records
            .back()
            .map(|record| Tick::from_record(record.view.tick))
    }

    fn displayed(&self, stamp: Presented) -> Result<usize, InputError> {
        let first = self.records.front().ok_or(InputError::StaleFrame)?;
        let index = stamp
            .sequence
            .checked_sub(first.sequence)
            .and_then(|n| usize::try_from(n).ok())
            .ok_or(InputError::StaleFrame)?;
        if stamp.match_id != self.scope.match_id
            || stamp.viewer != self.scope.viewer
            || stamp.epoch != self.scope.epoch
            || self
                .records
                .get(index)
                .is_none_or(|r| r.view.tick != stamp.tick)
        {
            return Err(InputError::StaleFrame);
        }
        Ok(index)
    }

    pub fn still_visible(&self, id: EntityId) -> bool {
        self.visible_since.contains_key(&id)
    }

    pub fn confirm_target(&self, stamp: Presented, id: EntityId) -> Result<(), InputError> {
        self.displayed(stamp)?;
        if self
            .visible_since
            .get(&id)
            .is_none_or(|since| *since > stamp.tick)
        {
            return Err(InputError::Hidden);
        }
        Ok(())
    }

    pub(crate) fn purchase(
        &self,
        purchase: crate::api::Purchase,
        seat: SlotId,
        session: &impl crate::api::SessionPort,
    ) -> Result<RoutedOrder, InputError> {
        self.displayed(purchase.shown)?;
        let latest = &self.records.back().ok_or(InputError::StaleFrame)?.view;
        let quote = session
            .quotes(latest, seat)
            .ok_or(InputError::ChangedBinding)?;
        if purchase.seat != seat || quote(purchase.item).cost != purchase.cost {
            return Err(InputError::ChangedBinding);
        }
        Ok(RoutedOrder {
            unit: None,
            seen: purchase.shown.tick,
            queued: false,
            order: bota_proto::Order::Buy {
                item: purchase.item,
            },
        })
    }

    pub fn route(
        &self,
        stamp: Presented,
        slot: SlotId,
        action: Action,
    ) -> Result<RoutedOrder, InputError> {
        let index = self.displayed(stamp)?;
        let observed = &self.records[index].view;
        let latest = &self.records.back().ok_or(InputError::StaleFrame)?.view;
        if matches!(action, Action::Glyph | Action::Scan(_)) {
            if [observed, latest].iter().any(|v| {
                v.player(slot)
                    .is_none_or(|p| Some(p.team) != self.scope.viewer)
            }) {
                return Err(InputError::ChangedBinding);
            }
            return Ok(RoutedOrder {
                unit: None,
                seen: stamp.tick,
                queued: false,
                order: action.order(),
            });
        }
        if action == Action::Buyback {
            let quote = |view: &WorldView| crate::input::BuybackQuote::read(view.player(slot)?);
            let shown = quote(observed).ok_or(InputError::ChangedBinding)?;
            if quote(latest) != Some(shown) {
                return Err(InputError::ChangedBinding);
            }
            return Ok(RoutedOrder {
                unit: None,
                seen: stamp.tick,
                queued: false,
                order: action.order(),
            });
        }
        let hero = observed
            .player(slot)
            .and_then(|p| p.unit)
            .ok_or(InputError::NoHero)?;
        self.confirm_target(stamp, hero)?;
        if let Some(id) = action.target() {
            self.confirm_target(stamp, id)?;
        }

        let ability = match action {
            Action::Learn(s) | Action::Cast(s, _) | Action::ToggleAuto(s) => Some(s),
            _ => None,
        };
        if latest.player(slot).and_then(|p| p.unit) != Some(hero) {
            return Err(InputError::ChangedBinding);
        }
        if let Some(index) = ability {
            let binding =
                |view: &WorldView| crate::input::Binding::at(view.unit(hero)?, slot, index);
            let displayed = binding(observed).ok_or(InputError::InvalidSlot)?;
            if binding(latest) != Some(displayed) {
                return Err(InputError::ChangedBinding);
            }
        }
        Ok(RoutedOrder {
            unit: None,
            seen: stamp.tick,
            queued: false,
            order: action.order(),
        })
    }
}
