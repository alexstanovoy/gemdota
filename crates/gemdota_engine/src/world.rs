//! A live history for one point of view. The session admits records and the
//! engine keeps their presentation horizon, including the older discrete state.
mod courier;
mod latch;
pub use courier::CourierCommand;
pub use latch::LatchedRun;
mod cast;
pub use cast::{CastCommit, Windup};
mod moments;
use moments::Moments;
pub use moments::{EffectChange, Moment};
mod occurrence;
mod orbs;
pub(crate) use orbs::Orbs;
mod sights;
use sights::Sights;
pub use sights::is_point_only_act;
mod scene;
use crate::api::{
    Control, Instant, Live, Perspectives, Playback, PlaybackStatus, Start, TerrainGrid, Tick,
    TickRate, Timeline, TimingError,
};
use crate::app::OrderRules;
use crate::playout::TickSpan;
use crate::squad::{BodyKind, Own};
use alloc::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    sync::Arc,
    vec::Vec,
};
use dotaoss_proto::{
    AbilityId, EffectId, EntityId, EventKind, Fixed, SlotId, Team, UnitView, Vec2, WorldView,
};
use gemdota_assets::{PlacedUnit, UnitCombatMeta};
use gemdota_gpu_types::{FrameHeader, InstanceKey, Transform};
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

    #[must_use]
    pub const fn from_viewer(viewer: Option<Team>) -> Self {
        match viewer {
            Some(team) => Self::Team(team),
            None => Self::Spectator,
        }
    }

    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Spectator => "spectator",
            Self::Team(Team::Radiant) => "radiant",
            Self::Team(Team::Dire) => "dire",
            Self::Team(_) => "team",
        }
    }
}

impl core::str::FromStr for Perspective {
    type Err = &'static str;

    fn from_str(name: &str) -> Result<Self, Self::Err> {
        if name.eq_ignore_ascii_case("radiant") {
            Ok(Self::Team(Team::Radiant))
        } else if name.eq_ignore_ascii_case("dire") {
            Ok(Self::Team(Team::Dire))
        } else if name.eq_ignore_ascii_case("spectator") {
            Ok(Self::Spectator)
        } else {
            Err("perspective must be radiant, dire, or spectator")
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

pub use gemdota_gpu_types::GameTime;

/// One delivery edge. An event in a skipped prefix deliberately has no view.
pub struct TickContext<'a> {
    rate: TickRate,
    pregame: u32,
    preset: dotaoss_proto::RulePreset,
    scope: Scope,
    game_tick: Option<i64>,
    tick: Tick,
    view: Option<&'a WorldView>,
    events: &'a [EventKind],
    placed: &'a [PlacedUnit],
    visual_lifts: &'a [(EffectId, i32, LiftProfile)],
    unit_lifts: &'a UnitLifts,
}

impl<'a> TickContext<'a> {
    /// Have the units its map has `placed` stand as the map has them.
    pub(crate) fn placed_by_map(self, placed: &'a [PlacedUnit]) -> Self {
        Self { placed, ..self }
    }
    /// How high `unit` stands on this tick, as [`UnitSample::ground`] has it on a frame.
    pub fn ground(&self, unit: &UnitView, terrain: &TerrainGrid) -> Fixed {
        standing_height(placed_as(self.placed, unit), unit.pos, terrain)
    }
    /// Full visual world Z of `unit` on this tick: ground plus airborne/perch/flight lift.
    pub fn elevation(&self, unit: &UnitView, terrain: &TerrainGrid) -> Fixed {
        Fixed {
            raw: self.ground(unit, terrain).raw.saturating_add(
                unit_visual_lift_in(unit, self.rate, self.visual_lifts, Some(self.unit_lifts)).raw,
            ),
        }
    }
    pub fn rate(&self) -> TickRate {
        self.rate
    }
    pub fn pregame(&self) -> u32 {
        self.pregame
    }
    pub fn is_hero_demo(&self) -> bool {
        self.preset == dotaoss_proto::RulePreset::HeroDemo
    }
    pub fn epoch(&self) -> u64 {
        self.scope.epoch
    }
    pub fn match_id(&self) -> u64 {
        self.scope.match_id
    }
    pub fn perspective(&self) -> Perspective {
        Perspective::from_viewer(self.scope.viewer)
    }
    pub fn game_tick(&self) -> Option<i64> {
        self.game_tick
    }
    pub fn game_time(&self) -> Option<GameTime> {
        self.game_tick
            .map(|n| GameTime((n * 1_000_000).div_euclid(i64::from(self.rate.per_second()))))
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
            .map(|n| GameTime((n * 1_000_000).div_euclid(i64::from(self.rate.per_second()))));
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
    /// Absent for a fact of a skipped tick, whose game time was not told.
    pub fn game_time(&self) -> Option<GameTime> {
        self.at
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

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BossFalls {
    /// `(game_tick_of_last_fall, total_falls)` for Roshan.
    pub roshan: Option<(u32, u32)>,
    /// Whether the viewer has known Roshan to be alive since he last fell.
    pub is_roshan_back: bool,
    /// `game_tick_of_last_fall` for Tormentor.
    pub tormentor: Option<u32>,
}

impl BossFalls {
    /// Every view tells of all that befell Roshan up to then, also to who was not there. The Tormentor
    /// is told of by the event of a fall alone.
    fn read(&mut self, _map: dotaoss_proto::MapId, view: &WorldView) {
        if let Some(lair) = view
            .lairs
            .iter()
            .find(|lair| lair.objective == dotaoss_proto::ObjectiveKind::Roshan)
        {
            let known = lair.alive_known_by;
            self.roshan = lair.fell_at.map(|fell| (fell.index(), lair.falls));
            self.is_roshan_back = view
                .viewer
                .map_or(known.radiant || known.dire, |team| known.by(team));
        }
        if let Some(lair) = view
            .lairs
            .iter()
            .find(|lair| lair.objective == dotaoss_proto::ObjectiveKind::Tormentor)
        {
            self.tormentor = lair.fell_at.map(dotaoss_proto::Tick::index);
        }
    }

    fn record(&mut self, tick: u32, events: &[EventKind]) {
        for event in events {
            if let EventKind::BossFell { objective, .. } = event {
                match objective {
                    dotaoss_proto::ObjectiveKind::Roshan => {
                        let count = self.roshan.map_or(0, |(_, n)| n).saturating_add(1);
                        self.roshan = Some((tick, count));
                        self.is_roshan_back = false;
                    }
                    dotaoss_proto::ObjectiveKind::Tormentor => {
                        self.tormentor = Some(tick);
                    }
                    _ => {}
                }
            }
        }
    }
}

/// Short-window cast record retained in `World` across both live play and replay seeks so
/// instant (`0s`) and fast-cast animations stay deterministic when seeking directly past the cast tick.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RecentCast {
    pub ability: AbilityId,
    pub level: u32,
    pub start_tick: i64,
    pub start_us: i64,
    pub cast_us: i64,
    pub cast_pos: Vec2,
}

#[derive(Clone, Debug, Default)]
struct RecentCasts {
    active: BTreeMap<EntityId, RecentCast>,
    windups: BTreeMap<EntityId, (AbilityId, i64, i64)>,
}

const RECENT_CAST_WINDOW_US: i64 = 2_000_000;
const MAX_RECENT_CASTS: usize = 512;

impl RecentCasts {
    fn is_changed_by(&self, view: &WorldView, events: &[EventKind]) -> bool {
        if !self.active.is_empty() || !self.windups.is_empty() {
            return true;
        }
        if events
            .iter()
            .any(|e| matches!(e, EventKind::AbilityCast { .. }))
        {
            return true;
        }
        view.units.iter().any(|u| {
            u.action.is_some_and(|a| {
                a.phase == dotaoss_proto::ActionPhase::CastPoint
                    && matches!(a.inflictor, Some(dotaoss_proto::Inflictor::Ability(_)))
            })
        })
    }

    fn record(
        &mut self,
        view: &WorldView,
        events: &[EventKind],
        signed_game_tick: i64,
        now_us: i64,
        rate: TickRate,
    ) {
        self.active.retain(|_, rc| {
            now_us >= rc.cast_us && now_us.saturating_sub(rc.cast_us) <= RECENT_CAST_WINDOW_US
        });
        self.windups.retain(|_, &mut (_, _, started_us)| {
            now_us >= started_us && now_us.saturating_sub(started_us) <= RECENT_CAST_WINDOW_US
        });

        let beats_per_tick = dotaoss_proto::Beat::PER_TICK.max(1);

        for unit in &view.units {
            let act = unit.action;
            if let Some(act) = act
                && act.phase == dotaoss_proto::ActionPhase::CastPoint
                && let Some(dotaoss_proto::Inflictor::Ability(ab)) = act.inflictor
            {
                let elapsed_beats = act.phase_zero.until(view.tick);
                let elapsed_ticks = elapsed_beats / beats_per_tick;
                let start_tick =
                    signed_game_tick.saturating_sub(i64::try_from(elapsed_ticks).unwrap_or(0));
                let start_us = TickSpan::default().micros_after(start_tick, rate);
                let replace = self
                    .windups
                    .get(&unit.id)
                    .is_none_or(|&(prev_ab, prev_tick, _)| {
                        prev_ab != ab || start_tick.saturating_sub(prev_tick) > 3
                    });
                if replace {
                    if self.windups.len() >= MAX_RECENT_CASTS
                        && !self.windups.contains_key(&unit.id)
                    {
                        self.windups.pop_first();
                    }
                    self.windups.insert(unit.id, (ab, start_tick, start_us));
                }
            }
            if let Some(&rc) = self.active.get(&unit.id) {
                let interrupted = unit.hp <= 0
                    || unit.pos != rc.cast_pos
                    || act.is_some_and(|a| {
                        matches!(
                            a.phase,
                            dotaoss_proto::ActionPhase::AttackWindup
                                | dotaoss_proto::ActionPhase::AttackBackswing
                                | dotaoss_proto::ActionPhase::Channel
                        ) || (a.phase == dotaoss_proto::ActionPhase::CastPoint
                            && a.inflictor != Some(dotaoss_proto::Inflictor::Ability(rc.ability)))
                    });
                if interrupted {
                    self.active.remove(&unit.id);
                }
            }
        }

        for event in events {
            if let EventKind::AbilityCast {
                caster,
                ability,
                level,
                ..
            } = *event
            {
                let (start_tick, start_us) = self
                    .windups
                    .remove(&caster)
                    .filter(|&(ab, _, _)| ab == ability)
                    .map_or((signed_game_tick, now_us), |(_, tick, us)| (tick, us));
                let cast_pos = view.unit(caster).map_or(Vec2::from_ints(0, 0), |u| u.pos);
                if !self.active.contains_key(&caster) && self.active.len() >= MAX_RECENT_CASTS {
                    self.active.pop_first();
                }
                self.active.insert(
                    caster,
                    RecentCast {
                        ability,
                        level: u32::from(level.unwrap_or(1)).max(1),
                        start_tick,
                        start_us,
                        cast_us: now_us,
                        cast_pos,
                    },
                );
            }
        }
    }
}

struct Record {
    scan: Option<ScanState>,
    radars: Vec<dotaoss_proto::RadarView>,
    bosses: BossFalls,
    orbs: Arc<Orbs>,
    sights: Arc<Sights>,
    recent_casts: Arc<RecentCasts>,
    unit_lifts: Arc<UnitLifts>,
    moments: Moments,
    playout: Option<crate::api::PlayoutMap>,
    sequence: u64,
    view: Arc<WorldView>,
    jumps: BTreeSet<EntityId>,
}

enum Playout {
    Arrival(Live),
    Recorded {
        playback: Playback,
        first: Tick,
        last: Tick,
        finished: bool,
    },
}

pub struct World {
    scope: Scope,
    map: dotaoss_proto::MapId,
    preset: dotaoss_proto::RulePreset,
    objectives: dotaoss_proto::ObjectiveSet,
    rate: TickRate,
    pregame: u32,
    bosses: BossFalls,
    orbs: Arc<Orbs>,
    sights: Arc<Sights>,
    recent_casts: Arc<RecentCasts>,
    unit_lifts: Arc<UnitLifts>,
    moments: Moments,
    visual_lifts: Arc<[(EffectId, i32, LiftProfile)]>,
    latches: Arc<latch::LatchTable>,
    playout: Playout,
    records: VecDeque<Record>,
    visible_since: BTreeMap<EntityId, u32>,
    /// The server goes on on another connection. What was last seen stands until it tells the next.
    is_resuming: bool,
}

impl World {
    pub(crate) fn start(start: &Start, at: Instant) -> Self {
        let (playout, history) = match start.timeline {
            Timeline::Arrival => (
                // Three seconds of catch-up, maximum delay and one second of late input.
                Playout::Arrival(Live::new(start.rate)),
                usize::from(start.rate.per_second()) * 5 + 2,
            ),
            Timeline::Recorded { first, last } => (
                Playout::Recorded {
                    playback: Playback::new(start.rate, at, first),
                    first,
                    last: last.max(first),
                    finished: false,
                },
                usize::from(start.rate.per_second()) * 4 + 8,
            ),
        };
        Self {
            scope: Scope {
                viewer: start.perspective.viewer(),
                match_id: start.match_id,
                epoch: 0,
            },
            map: start.map,
            preset: start.preset,
            objectives: start.objectives,
            rate: start.rate,
            pregame: start.pregame,
            bosses: BossFalls::default(),
            orbs: Arc::default(),
            sights: Arc::default(),
            recent_casts: Arc::default(),
            unit_lifts: Arc::default(),
            moments: Moments::default(),
            visual_lifts: parse_visual_lifts().into(),
            latches: Arc::new(latch::LatchTable::parse()),
            playout,
            records: VecDeque::with_capacity(history),
            visible_since: BTreeMap::new(),
            is_resuming: false,
        }
    }

    pub(crate) fn match_id(&self) -> u64 {
        self.scope.match_id
    }

    pub fn rate(&self) -> TickRate {
        self.rate
    }

    pub fn perspective(&self) -> Perspective {
        Perspective::from_viewer(self.scope.viewer)
    }

    pub fn epoch(&self) -> u64 {
        self.scope.epoch
    }

    pub fn map_id(&self) -> dotaoss_proto::MapId {
        self.map
    }

    pub(crate) fn playback_status(&self) -> Option<PlaybackStatus> {
        match &self.playout {
            Playout::Arrival(_) => None,
            Playout::Recorded {
                playback,
                first,
                last,
                finished,
            } => Some(PlaybackStatus {
                first_tick: *first,
                last_keyframe: *last,
                paused: playback.paused(),
                speed: playback.speed(),
                finished: *finished,
            }),
        }
    }

    pub(crate) fn mark_recorded_finished(&mut self) {
        if let Playout::Recorded { finished, .. } = &mut self.playout {
            *finished = true;
        }
    }

    pub(crate) fn horizon(&self, at: Instant) -> Result<Option<Tick>, WorldError> {
        match &self.playout {
            Playout::Arrival(_) => Ok(None),
            Playout::Recorded { playback, .. } => Ok(Some(
                playback.sample(at).map_err(WorldError::Timing)?.tick(),
            )),
        }
    }

    pub(crate) fn hero_entity(&self, seat: SlotId) -> Option<EntityId> {
        own_hero_entity(&self.records.back()?.view, seat)
    }

    pub(crate) fn slot_for_team(&self, team: Team, preferred: Option<SlotId>) -> Option<SlotId> {
        let latest = &self.records.back()?.view;
        if let Some(slot) = preferred
            && latest.player(slot).is_some_and(|p| p.team == team)
        {
            return Some(slot);
        }
        latest
            .players
            .iter()
            .find(|p| p.team == team)
            .map(|p| p.slot)
    }

    fn reset(&mut self) -> Result<(), WorldError> {
        self.scope.epoch = self.scope.epoch.checked_add(1).ok_or(WorldError::Limit)?;
        self.records.clear();
        self.visible_since.clear();
        self.recent_casts = Arc::default();
        self.moments = Moments::default();
        self.unit_lifts = Arc::default();
        Ok(())
    }

    pub(crate) fn pause(&mut self, tick: Tick) -> Result<(), WorldError> {
        match &mut self.playout {
            Playout::Arrival(live) => live.pause(tick).map_err(WorldError::Timing),
            Playout::Recorded { .. } => Ok(()),
        }
    }

    pub(crate) fn reconnect(&mut self) {
        self.is_resuming = true;
    }

    /// The match went on from where it was last seen, so that nothing has to start over.
    pub(crate) fn go_on(&mut self) {
        self.is_resuming = false;
    }

    /// Start over at the first tick of another connection. Nobody tells of the ticks before it, so what
    /// can have changed in them unseen is known no more.
    fn resume(&mut self) -> Result<(), WorldError> {
        self.is_resuming = false;
        self.orbs = Arc::default();
        self.sights = Arc::default();
        self.reset()?;
        if let Playout::Arrival(live) = &mut self.playout {
            live.reconnect();
        }
        Ok(())
    }

    /// Record a recorded-timeline playback control. Seeking bumps the epoch and clears cached records.
    pub(crate) fn control(&mut self, at: Instant, control: Control) -> Result<bool, WorldError> {
        let Playout::Recorded {
            playback, finished, ..
        } = &mut self.playout
        else {
            return Err(WorldError::Timing(TimingError::NoBaseline));
        };
        playback.record(at, control).map_err(WorldError::Timing)?;
        if matches!(control, Control::Seek(_)) {
            *finished = false;
            self.bosses = BossFalls::default();
            self.orbs = Arc::default();
            self.sights = Arc::default();
            self.reset()?;
            return Ok(true);
        }
        Ok(false)
    }

    /// Switch recorded perspective atomically, bumping epoch and discarding prior team history.
    pub(crate) fn set_perspective(&mut self, perspective: Perspective) -> Result<(), WorldError> {
        let Playout::Recorded { finished, .. } = &mut self.playout else {
            return Err(WorldError::WrongViewer);
        };
        *finished = false;
        // What flies has another number for each side, so all of it would seem to have landed.
        self.sights = Arc::default();
        self.scope.viewer = perspective.viewer();
        self.reset()
    }

    fn validate_bounds_and_order(
        &self,
        view: &WorldView,
        events: &[EventKind],
    ) -> Result<(), WorldError> {
        use dotaoss_proto::limits;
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

    pub(crate) fn ingest(
        &mut self,
        at: Instant,
        view: Arc<WorldView>,
        events: &[EventKind],
        scan: Option<ScanState>,
        allowed_perspectives: Perspectives,
        on_tick: impl FnMut(TickContext<'_>),
    ) -> Result<(), WorldError> {
        if self.is_resuming {
            self.resume()?;
        }
        let viewer_changed = view.viewer != self.scope.viewer;
        match &self.playout {
            Playout::Arrival(_) => {
                if viewer_changed {
                    if !allowed_perspectives.contains(Perspective::from_viewer(view.viewer)) {
                        return Err(WorldError::WrongViewer);
                    }
                    self.scope.epoch.checked_add(1).ok_or(WorldError::Limit)?;
                }
            }
            Playout::Recorded { .. } => {
                if viewer_changed {
                    return Err(WorldError::WrongViewer);
                }
            }
        }
        self.validate_bounds_and_order(&view, events)?;
        let tick = view.tick;
        let (reset, mapping) = match &mut self.playout {
            Playout::Arrival(live) => {
                let reset = live.arrive(at, tick).map_err(WorldError::Timing)?;
                let mapping = Some(live.mapping().map_err(WorldError::Timing)?);
                (reset, mapping)
            }
            Playout::Recorded { .. } => (false, None),
        };
        if viewer_changed || reset {
            self.scope.viewer = view.viewer;
            self.reset()?;
        }
        self.commit_record(tick, view, events, scan, mapping, on_tick);
        Ok(())
    }

    fn record_knowledge(&mut self, view: &WorldView, events: &[EventKind]) {
        if self.orbs.is_changed_by(view, events) {
            Arc::make_mut(&mut self.orbs).record(view, events);
        }
        if self.sights.is_changed_by(view, events) {
            Arc::make_mut(&mut self.sights).record(view, self.pregame, events, self.rate);
        }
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
        let pregame = dotaoss_proto::Ticks::new(self.pregame);
        for skipped in &view.skipped_ticks {
            let skipped_game_tick = skipped.tick.index().min(view.game_tick(pregame).index());
            self.bosses.record(skipped_game_tick, &skipped.events);
            self.record_knowledge(&view, &skipped.events);
            on_tick(TickContext {
                rate: self.rate,
                pregame: self.pregame,
                preset: self.preset,
                scope: self.scope,
                game_tick: None,
                tick: skipped.tick,
                view: None,
                events: &skipped.events,
                placed: &[],
                visual_lifts: &self.visual_lifts,
                unit_lifts: &self.unit_lifts,
            });
        }
        let signed_game_tick = i64::from(view.game_tick(pregame).index()) - i64::from(self.pregame);
        let now_us = TickSpan::default().micros_after(signed_game_tick, self.rate);
        if self.recent_casts.is_changed_by(&view, events) {
            Arc::make_mut(&mut self.recent_casts).record(
                &view,
                events,
                signed_game_tick,
                now_us,
                self.rate,
            );
        }
        if self.unit_lifts.is_changed_by(&view, &self.visual_lifts) {
            let prev_view = self.records.back().map(|r| &*r.view);
            let step_ticks = prev_view
                .and_then(|p| view.tick.since(p.tick))
                .map_or(1, dotaoss_proto::Ticks::count)
                .clamp(1, 60);
            let respawned: BTreeSet<EntityId> = view
                .skipped_ticks
                .iter()
                .flat_map(|t| &t.events)
                .chain(events)
                .filter_map(|event| match event {
                    EventKind::UnitRespawned { unit, .. } => Some(*unit),
                    _ => None,
                })
                .collect();
            Arc::make_mut(&mut self.unit_lifts).record(
                &view,
                prev_view,
                &respawned,
                step_ticks,
                self.rate,
                &self.visual_lifts,
            );
        }
        let before = self.records.back().map(|record| &*record.view);
        self.moments
            .record(before, &view, events, now_us, self.rate);
        self.moments.follow(&view, |unit| {
            self.unit_lifts.is_all_up(unit, &self.visual_lifts)
        });
        self.bosses.record(view.game_tick(pregame).index(), events);
        self.bosses.read(self.map, &view);
        self.record_knowledge(&view, events);
        on_tick(TickContext {
            rate: self.rate,
            pregame: self.pregame,
            preset: self.preset,
            scope: self.scope,
            game_tick: Some(signed_game_tick),
            tick,
            view: Some(&view),
            events,
            placed: &[],
            visual_lifts: &self.visual_lifts,
            unit_lifts: &self.unit_lifts,
        });

        // Revoke immediately. A reappearing handle cannot resurrect a hidden sample.
        self.visible_since.retain(|id, _| {
            view.unit(*id).is_some()
                || view.runes.iter().any(|rune| rune.id == *id)
                || view.loot.iter().any(|item| item.id == *id)
        });
        for unit in &view.units {
            self.visible_since
                .entry(unit.id)
                .or_insert(view.tick.index());
        }
        for rune in &view.runes {
            self.visible_since
                .entry(rune.id)
                .or_insert(view.tick.index());
        }
        for item in &view.loot {
            self.visible_since
                .entry(item.id)
                .or_insert(view.tick.index());
        }
        let skipped = view.skipped_ticks.iter().flat_map(|tick| &tick.events);
        let jumps = skipped
            .chain(events)
            .filter_map(|event| match event {
                EventKind::PositionDiscontinuity { entity: put, .. }
                | EventKind::UnitRespawned { unit: put, .. } => Some(*put),
                _ => None,
            })
            .collect();
        let mut radars = Vec::new();
        for scan_view in &view.scans {
            radars.extend_from_slice(&scan_view.radars);
        }
        let sequence = self.records.back().map_or(0, |r| r.sequence + 1);
        if self.records.len() == self.records.capacity() {
            self.records.pop_front();
        }
        self.records.push_back(Record {
            scan,
            radars,
            bosses: self.bosses,
            orbs: Arc::clone(&self.orbs),
            sights: Arc::clone(&self.sights),
            recent_casts: Arc::clone(&self.recent_casts),
            unit_lifts: Arc::clone(&self.unit_lifts),
            moments: self.moments.clone(),
            playout,
            sequence,
            view,
            jumps,
        });
    }

    pub fn sample(&self, at: Instant) -> Result<WorldFrame<'_>, WorldError> {
        let (available, last, time) = match &self.playout {
            Playout::Arrival(_) => {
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
            Playout::Recorded { playback, .. } => {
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
            .partition_point(|record| record.view.tick <= time.tick())
            .min(available)
            .saturating_sub(1);
        let earlier = self
            .records
            .get(index)
            .ok_or(WorldError::Timing(TimingError::NoBaseline))?;
        let view = &earlier.view;
        let next = self.records.get(index + 1);
        let next = next.filter(|next| index < last && goes_on(view, &next.view));
        let (elapsed, fraction) = next.map_or((TickSpan::default(), 0), |next| {
            let elapsed = time.since(view.tick);
            (elapsed, elapsed.share_of(ticks_between(view, &next.view)))
        });
        let game_tick = i64::from(
            view.game_tick(dotaoss_proto::Ticks::new(self.pregame))
                .index(),
        ) - i64::from(self.pregame);
        let header = FrameHeader {
            epoch: self.scope.epoch,
            sequence: earlier.sequence,
            tick: view.tick.index(),
            fraction,
        };
        Ok(WorldFrame {
            scan: earlier.scan,
            radars: &earlier.radars,
            map: self.map,
            preset: self.preset,
            objectives: self.objectives,
            bosses: earlier.bosses,
            orbs: &earlier.orbs,
            sights: &earlier.sights,
            recent_casts: &earlier.recent_casts,
            unit_lifts: &earlier.unit_lifts,
            moments: &earlier.moments,
            visual_lifts: &self.visual_lifts,
            latches: &self.latches,
            rate: self.rate,
            pregame: self.pregame,
            scope: self.scope,
            header,
            elapsed,
            game_time: GameTime(elapsed.micros_after(game_tick, self.rate)),
            earlier: view,
            next,
            visible_since: &self.visible_since,
            placed: &[],
        })
    }
}

fn ticks_between(earlier: &WorldView, later: &WorldView) -> u32 {
    let since = later.tick.since(earlier.tick);
    since.map_or(0, dotaoss_proto::Ticks::count)
}

/// Whether the match ran without a stop from one snapshot to a later one. A recording may keep only
/// some of the ticks, and a slow link gets only some of them.
fn goes_on(earlier: &WorldView, later: &WorldView) -> bool {
    let played = later.clock.game.checked_sub(earlier.clock.game);
    earlier.pause.is_none()
        && !earlier.clock.paused
        && played == i32::try_from(ticks_between(earlier, later)).ok()
}

/// This borrow never exposes a complete historical view to the renderer.
pub struct WorldFrame<'a> {
    scan: Option<ScanState>,
    radars: &'a [dotaoss_proto::RadarView],
    map: dotaoss_proto::MapId,
    preset: dotaoss_proto::RulePreset,
    objectives: dotaoss_proto::ObjectiveSet,
    bosses: BossFalls,
    orbs: &'a Orbs,
    sights: &'a Sights,
    recent_casts: &'a RecentCasts,
    unit_lifts: &'a UnitLifts,
    moments: &'a Moments,
    visual_lifts: &'a [(EffectId, i32, LiftProfile)],
    latches: &'a latch::LatchTable,
    rate: TickRate,
    pregame: u32,
    scope: Scope,
    header: FrameHeader,
    /// How long ago `earlier` was.
    elapsed: TickSpan,
    game_time: GameTime,
    earlier: &'a WorldView,
    next: Option<&'a Record>,
    visible_since: &'a BTreeMap<EntityId, u32>,
    placed: &'a [PlacedUnit],
}

impl<'a> WorldFrame<'a> {
    /// Show the units its map has `placed` as the map does. Of most of them the simulation tells
    /// where they stand, but not which way they face.
    pub(crate) fn placed_by_map(self, placed: &'a [PlacedUnit]) -> Self {
        Self { placed, ..self }
    }
    pub fn rate(&self) -> TickRate {
        self.rate
    }
    pub fn map_id(&self) -> dotaoss_proto::MapId {
        self.map
    }
    pub fn preset(&self) -> dotaoss_proto::RulePreset {
        self.preset
    }
    pub fn is_hero_demo(&self) -> bool {
        self.preset == dotaoss_proto::RulePreset::HeroDemo
    }
    pub fn cheats(&self) -> Option<dotaoss_proto::CheatSwitches> {
        self.earlier.cheats
    }
    pub fn objectives(&self) -> dotaoss_proto::ObjectiveSet {
        self.objectives
    }
    pub fn pregame_ticks(&self) -> u32 {
        self.pregame
    }
    pub fn boss_falls(&self) -> BossFalls {
        self.bosses
    }
    pub(crate) fn orbs(&self) -> &Orbs {
        self.orbs
    }
    pub fn raw_game_tick(&self) -> u32 {
        self.earlier
            .game_tick(dotaoss_proto::Ticks::new(self.pregame))
            .index()
    }
    pub fn day_tick(&self) -> u32 {
        self.earlier.day_tick().index()
    }
    pub(crate) fn shop_view(&self) -> &WorldView {
        self.earlier
    }
    pub fn players(&self) -> &[dotaoss_proto::PlayerView] {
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
    pub fn radars(&self) -> &[dotaoss_proto::RadarView] {
        self.radars
    }
    /// The ground that abilities cover.
    pub fn ground_zones(&self) -> &'a [dotaoss_proto::GroundZoneView] {
        &self.earlier.ground_zones
    }
    /// What ties one unit to another or to a missile it let go, such as the chain of a hook.
    pub fn tethers(&self) -> &'a [dotaoss_proto::TetherView] {
        &self.earlier.tethers
    }
    pub fn glyph(&self) -> Option<dotaoss_proto::GlyphView> {
        let team = self.scope.viewer?;
        self.glyph_for(team)
    }
    pub fn glyph_for(&self, team: Team) -> Option<dotaoss_proto::GlyphView> {
        self.earlier.glyphs.iter().find(|g| g.team == team).copied()
    }
    pub fn night(&self) -> bool {
        self.time_of_day().0
    }

    /// Current day/night state and remaining ticks until the next natural turn
    /// (`None` when a temporary day/night override is active).
    pub fn time_of_day(&self) -> (bool, Option<u32>) {
        match self.earlier.clock.light {
            Some(dotaoss_proto::TimeOfDayOverride::Night) => (true, None),
            Some(dotaoss_proto::TimeOfDayOverride::Day) => (false, None),
            None => {
                let tod = dotaoss_core::time_of_day(
                    self.earlier.day_tick().index(),
                    dotaoss_core::rules::Schedule::of(self.pregame),
                );
                (tod.night, Some(tod.ticks_left))
            }
        }
    }

    /// Whether global all-vision is active for this frame (e.g. demo or cheat switch).
    pub fn all_vision(&self) -> bool {
        self.earlier.cheats.is_some_and(|cheats| cheats.all_vision)
    }

    /// Indices into the map's rooted tree list that are currently felled in this view.
    pub fn felled_trees(&self) -> &'a [u32] {
        &self.earlier.felled_trees
    }

    /// Temporary planted trees currently standing in this view.
    pub fn planted_trees(&self) -> &'a [dotaoss_proto::PlantedTreeView] {
        &self.earlier.planted_trees
    }

    /// Visible ground runes currently lying on the map.
    pub fn runes(&self) -> &'a [dotaoss_proto::RuneView] {
        &self.earlier.runes
    }

    /// Visible dropped items currently lying on the ground.
    pub fn loot(&self) -> &'a [dotaoss_proto::LootView] {
        &self.earlier.loot
    }

    /// Lotus Pools and how many Healing Lotuses each currently holds.
    pub fn pools(&self) -> &'a [dotaoss_proto::PoolView] {
        &self.earlier.pools
    }

    /// Disclosed in-flight spell and attack projectiles for this sampled frame.
    pub fn projectiles(&self) -> &'a [dotaoss_proto::ProjectileView] {
        &self.earlier.projectiles
    }

    /// Next authoritative tick position and elapsed tick count `(next_pos, dt_ticks)` for
    /// projectile `id`, deriving velocity solely from the tick bracket (frame-cadence independent).
    pub fn projectile_next(&self, id: EntityId) -> Option<(dotaoss_proto::Vec2, u32)> {
        let next = &self.next?.view;
        let proj = next.projectiles.iter().find(|p| p.id == id)?;
        Some((proj.pos, ticks_between(self.earlier, next)))
    }

    /// Where a missile of this frame is on its way to its next place. None if that is not known.
    pub fn projectile_between(&self, missile: &dotaoss_proto::ProjectileView) -> Option<Vec2> {
        let (next, ticks) = self.projectile_next(missile.id)?;
        let whole = i64::from(ticks.max(1)) << 16;
        let elapsed = i64::from(self.since_snapshot_q16()).min(whole);
        let along = |from: Fixed, to: Fixed| {
            let way = i64::from(to.raw) - i64::from(from.raw);
            Fixed {
                raw: (i64::from(from.raw) + way * elapsed / whole) as i32,
            }
        };
        Some(Vec2 {
            x: along(missile.pos.x, next.x),
            y: along(missile.pos.y, next.y),
        })
    }

    /// How many ticks apart the snapshots are that this frame is between, or one if none follows.
    pub fn snapshot_ticks(&self) -> u32 {
        self.next
            .map_or(1, |next| ticks_between(self.earlier, &next.view))
    }

    /// How many ticks ago the snapshot was that this frame moves on from, in Q16.16.
    pub fn since_snapshot_q16(&self) -> u32 {
        self.elapsed.ticks_q16()
    }

    /// When the snapshot was that this frame moves on from.
    pub fn snapshot_time(&self) -> GameTime {
        GameTime(TickSpan::default().micros_after(self.game_tick(), self.rate))
    }

    #[cfg(feature = "snapshot")]
    pub fn snapshot(&self) -> &'a WorldView {
        self.earlier
    }

    /// Whether `seat` is authorized to control `unit` on this frame under `dotaoss_core::admission`.
    #[must_use]
    pub fn unit_controllable_by(&self, unit: &dotaoss_proto::UnitView, seat: SlotId) -> bool {
        unit_controllable_by(self.earlier, self.map_id(), unit, seat)
    }

    pub fn header(&self) -> FrameHeader {
        self.header
    }
    pub fn game_tick(&self) -> i64 {
        i64::from(self.earlier.clock.game)
    }
    pub fn game_time(&self) -> GameTime {
        self.game_time
    }

    /// Recent short-window cast for `id` (rebuilt identically on both live play and replay seeks).
    #[must_use]
    pub fn recent_cast(&self, id: EntityId) -> Option<RecentCast> {
        self.recent_casts.active.get(&id).copied()
    }

    /// What has just happened to `id` and when in the time of the game, the oldest first.
    pub fn moments(&self, id: EntityId) -> impl Iterator<Item = (Moment, i64)> + 'a {
        self.moments.of(id)
    }

    /// How the effects on units have just changed and when in the time of the game, the oldest first.
    pub fn effect_changes(&self) -> impl Iterator<Item = (EntityId, EffectChange, i64)> + 'a {
        self.moments.changes()
    }

    /// Where `id` has been since it was held up all the way over the ground.
    pub fn way(&self, id: EntityId) -> &'a [Transform] {
        self.moments.way(id)
    }

    pub fn unit(&self, id: EntityId) -> Option<UnitSample<'a>> {
        self.sample(self.earlier.unit(id)?)
    }

    /// Progression and bonus state of `id` on this frame for unified ability-value evaluation.
    #[must_use]
    pub fn growth(&self, id: EntityId) -> crate::values::Growth {
        crate::values::Growth::of(self.earlier, id)
    }

    /// Progression and known 1-based rank of the `team` unit holding `ability` on this frame,
    /// preferring a unit whose rank is disclosed when several teammates hold the ability.
    #[must_use]
    pub fn caster_in(&self, team: Team, ability: AbilityId) -> (crate::values::Growth, Option<u8>) {
        crate::values::Growth::caster_in(self.earlier, team, ability)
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
        let next = self.next.filter(|r| !r.jumps.contains(&unit.id));
        let next = next.and_then(|r| Some((&*r.view, r.view.unit(unit.id)?, &*r.unit_lifts)));
        let (after, end, after_lifts) = next.unwrap_or((self.earlier, unit, self.unit_lifts));
        let placed = placed_as(self.placed, unit);
        let pregame = dotaoss_proto::Ticks::new(self.pregame);
        let earlier_gt = self.earlier.game_tick(pregame).index();
        let after_gt = after.game_tick(pregame).index();
        let transform = |view: &WorldView, unit: &UnitView, game_tick: u32| {
            let own = scene::transform(unit);
            if let Some(hold) = latch::held(self.latches, view, unit) {
                return Transform {
                    xy: [hold.place.x.raw, hold.place.y.raw],
                    facing: hold.facing.brads,
                };
            }
            let base_facing = placed.map_or(own.facing, |placed| placed.facing);
            let facing = if let Some(elapsed) = cyclone_elapsed_ticks(unit) {
                base_facing.wrapping_add(cyclone_spin_brads(elapsed, self.rate))
            } else if is_cycloned(unit) {
                base_facing.wrapping_add(cyclone_spin_brads(game_tick, self.rate))
            } else {
                base_facing
            };
            Transform { facing, ..own }
        };
        Some(UnitSample {
            unit,
            start: transform(self.earlier, unit, earlier_gt),
            finish: transform(after, end, after_gt),
            start_lift: unit_visual_lift_in(
                unit,
                self.rate,
                self.visual_lifts,
                Some(self.unit_lifts),
            ),
            finish_lift: unit_visual_lift_in(end, self.rate, self.visual_lifts, Some(after_lifts)),
            fraction: self.header.fraction,
            placed,
            latched_run: latch::held(self.latches, self.earlier, unit).and_then(|hold| hold.run),
        })
    }
}

/// How a map has `placed` the unit that stands there, to the whole unit.
fn placed_as<'a>(placed: &'a [PlacedUnit], unit: &UnitView) -> Option<&'a PlacedUnit> {
    let [x, y] = [unit.pos.x.raw >> 16, unit.pos.y.raw >> 16];
    let first = placed.partition_point(|placed| placed.at[0] < x - 1);
    let abreast = placed[first..].iter();
    let abreast = abreast.take_while(|placed| placed.at[0] <= x + 1);
    let mut near = abreast.filter(|placed| placed.at[1].abs_diff(y) <= 1);
    let name = || unit.template?.key();
    near.find(|placed| name() == Some(placed.name.as_str()))
}

pub struct UnitSample<'a> {
    unit: &'a UnitView,
    start: Transform,
    finish: Transform,
    start_lift: Fixed,
    finish_lift: Fixed,
    fraction: u16,
    placed: Option<&'a PlacedUnit>,
    latched_run: Option<LatchedRun>,
}

impl<'a> UnitSample<'a> {
    /// What its map says of it, if the map has placed it.
    pub fn placed(&self) -> Option<&'a PlacedUnit> {
        self.placed
    }
    /// How it runs on the spot, while it holds on to another unit and its model has a sequence for
    /// that.
    pub fn latched_run(&self) -> Option<LatchedRun> {
        self.latched_run
    }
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
    /// Where it is drawn, seen from above.
    pub fn position(&self) -> Vec2 {
        let [x, y] = self.transform().xy.map(|raw| Fixed { raw });
        Vec2 { x, y }
    }
    /// Sub-tick interpolated visual lift above terrain (0 on ground; respects `jumps`).
    pub fn lift(&self) -> Fixed {
        let distance = i64::from(self.finish_lift.raw) - i64::from(self.start_lift.raw);
        let raw = i64::from(self.start_lift.raw) + ((distance * i64::from(self.fraction)) >> 16);
        Fixed {
            raw: raw.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32,
        }
    }
    /// How high its ground stands beneath it (shadows, selection rings, ground decals).
    pub fn ground(&self, terrain: &TerrainGrid) -> Fixed {
        standing_height(self.placed, self.position(), terrain)
    }
    /// Full visual world Z: terrain height plus interpolated airborne/perch/flight lift.
    pub fn elevation(&self, terrain: &TerrainGrid) -> Fixed {
        Fixed {
            raw: self.ground(terrain).raw.saturating_add(self.lift().raw),
        }
    }
    /// Start and finish visual world Z across this snapshot bracket for GPU sub-tick interpolation.
    pub fn elevation_bracket(&self, terrain: &TerrainGrid) -> [Fixed; 2] {
        let at = |xy: [i32; 2], lift: Fixed| {
            let pos = Vec2 {
                x: Fixed { raw: xy[0] },
                y: Fixed { raw: xy[1] },
            };
            Fixed {
                raw: standing_height(self.placed, pos, terrain)
                    .raw
                    .saturating_add(lift.raw),
            }
        };
        [
            at(self.start.xy, self.start_lift),
            at(self.finish.xy, self.finish_lift),
        ]
    }
}

/// Visual height deltas above ground (world units) and ramp speeds (u/s) for sustained airborne
/// effects where the server keeps origin Z on terrain (tree perch and visual flying-height buffs).
const VISUAL_LIFT_TABLE: &str = include_str!("../data/visual_lift.tsv");

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LiftProfile {
    Instant,
    Ramp(i32),
    ParabolicArc,
}

fn parse_visual_lifts() -> Vec<(EffectId, i32, LiftProfile)> {
    parse_visual_lifts_from(VISUAL_LIFT_TABLE).expect("valid visual_lift.tsv")
}

fn parse_visual_lifts_from(
    text: &str,
) -> core::result::Result<Vec<(EffectId, i32, LiftProfile)>, gemdota_assets::tsv::TsvError> {
    use gemdota_assets::tsv::TsvError;
    let mut out = Vec::new();
    for row in gemdota_assets::tsv::rows(text) {
        let [key, height_raw, profile_raw] = row
            .exact::<3>()
            .ok_or_else(|| TsvError::new("visual_lift.tsv", row.line, "expected 3 columns"))?;
        let key = key.trim();
        let effect = EffectId::from_key(key).ok_or_else(|| {
            TsvError::new(
                "visual_lift.tsv",
                row.line,
                alloc::format!("unknown effect {key:?}"),
            )
        })?;
        let height = height_raw.trim().parse::<i32>().map_err(|_| {
            TsvError::new(
                "visual_lift.tsv",
                row.line,
                alloc::format!("invalid lift height {height_raw:?}"),
            )
        })?;
        let profile = match profile_raw.trim() {
            "arc" => LiftProfile::ParabolicArc,
            "-" | "0" => LiftProfile::Instant,
            raw => {
                let speed = raw.parse::<i32>().ok().filter(|&v| v > 0).ok_or_else(|| {
                    TsvError::new(
                        "visual_lift.tsv",
                        row.line,
                        alloc::format!("invalid lift profile {raw:?}"),
                    )
                })?;
                LiftProfile::Ramp(speed)
            }
        };
        out.push((effect, height, profile));
    }
    Ok(out)
}

fn effect_visual_lift(
    effect: &dotaoss_proto::EffectView,
    rate: TickRate,
    table: &[(EffectId, i32, LiftProfile)],
) -> Fixed {
    let Some(&(_, units, profile)) = table.iter().find(|&&(id, _, _)| id == effect.id) else {
        return Fixed::ZERO;
    };
    let full = Fixed::from_int(units);
    let Some(time) = effect.time else {
        return match profile {
            LiftProfile::ParabolicArc => Fixed::ZERO,
            LiftProfile::Instant | LiftProfile::Ramp(_) => full,
        };
    };
    let (left, total) = (time.left, time.total);
    let total_ticks = total.count();
    let left_ticks = left.count().min(total_ticks);
    let elapsed = total_ticks.saturating_sub(left_ticks);
    match profile {
        LiftProfile::Instant => full,
        LiftProfile::Ramp(speed) => {
            let edge_ticks = elapsed.min(left_ticks);
            let hz = i64::from(rate.per_second()).max(1);
            let ramped_raw = (i64::from(edge_ticks) * i64::from(speed) * (1 << 16)) / hz;
            Fixed {
                raw: ramped_raw.clamp(0, i64::from(full.raw)) as i32,
            }
        }
        LiftProfile::ParabolicArc => {
            if total_ticks == 0 {
                return Fixed::ZERO;
            }
            let denom = i64::from(total_ticks) * i64::from(total_ticks);
            let arc_raw =
                (4 * i64::from(full.raw) * i64::from(elapsed) * i64::from(left_ticks)) / denom;
            Fixed {
                raw: arc_raw.clamp(0, i64::from(full.raw)) as i32,
            }
        }
    }
}

/// Per-unit rate-limited lift state for `LiftProfile::Ramp` flying buffs, snapshotted on each
/// `Record` so recasts keep their current elevation and untimed toggles (e.g. Scepter Arctic Burn)
/// ramp smoothly in both directions instead of snapping in a single tick.
#[derive(Clone, Debug, Default)]
struct UnitLifts {
    entries: BTreeMap<EntityId, (Fixed, i32)>,
}

fn ramp_target(unit: &UnitView, table: &[(EffectId, i32, LiftProfile)]) -> Option<(Fixed, i32)> {
    let mut best: Option<(i32, i32)> = None;
    for effect in &unit.effects {
        if let Some(&(_, units, LiftProfile::Ramp(speed))) =
            table.iter().find(|&&(id, _, _)| id == effect.id)
        {
            best = Some(match best {
                Some((cur_h, cur_s)) if cur_h > units => (cur_h, cur_s),
                Some((cur_h, cur_s)) if cur_h == units => (cur_h, cur_s.max(speed)),
                _ => (units, speed),
            });
        }
    }
    best.map(|(units, speed)| (Fixed::from_int(units), speed))
}

impl UnitLifts {
    fn height(&self, id: EntityId) -> Option<Fixed> {
        self.entries.get(&id).map(|&(h, _)| h)
    }

    fn is_all_up(&self, unit: &UnitView, table: &[(EffectId, i32, LiftProfile)]) -> bool {
        ramp_target(unit, table).is_some_and(|(full, _)| self.height(unit.id) == Some(full))
    }

    fn is_changed_by(&self, view: &WorldView, table: &[(EffectId, i32, LiftProfile)]) -> bool {
        !self.entries.is_empty()
            || view
                .units
                .iter()
                .any(|unit| ramp_target(unit, table).is_some())
    }

    fn record(
        &mut self,
        view: &WorldView,
        prev_view: Option<&WorldView>,
        respawned: &BTreeSet<EntityId>,
        step_ticks: u32,
        rate: TickRate,
        table: &[(EffectId, i32, LiftProfile)],
    ) {
        self.entries.retain(|id, _| view.unit(*id).is_some());
        let hz = i64::from(rate.per_second()).max(1);
        for unit in &view.units {
            if unit.hp <= 0 || respawned.contains(&unit.id) {
                self.entries.remove(&unit.id);
                continue;
            }
            let target = ramp_target(unit, table);
            let prev_entry = self.entries.get(&unit.id).copied();
            let prev_unit = prev_view.and_then(|p| p.unit(unit.id));
            let Some(prev_unit) = prev_unit else {
                // Newly visible unit (first tick or emerging from fog): initialize from its
                // active ramp effect's elapsed duration so mid-buff units appear already elevated.
                if let Some((_, speed)) = target {
                    let initial = unit
                        .effects
                        .iter()
                        .filter_map(|effect| {
                            let &(_, units, LiftProfile::Ramp(s)) =
                                table.iter().find(|&&(id, _, _)| id == effect.id)?
                            else {
                                return None;
                            };
                            let full = Fixed::from_int(units);
                            let Some(time) = effect.time else {
                                return Some(full);
                            };
                            let (left, total) = (time.left, time.total);
                            let elapsed = total
                                .count()
                                .saturating_sub(left.count().min(total.count()));
                            let raw = (i64::from(elapsed) * i64::from(s) * (1 << 16)) / hz;
                            Some(Fixed {
                                raw: raw.clamp(0, i64::from(full.raw)) as i32,
                            })
                        })
                        .fold(Fixed::ZERO, Fixed::max);
                    self.entries.insert(unit.id, (initial, speed));
                } else {
                    self.entries.remove(&unit.id);
                }
                continue;
            };

            let (cur_h, speed) = match prev_entry {
                Some((h, prev_speed)) => (h, target.map_or(prev_speed, |(_, s)| s)),
                None => {
                    let Some((target_h, s)) = target else {
                        continue;
                    };
                    // Seed from previous forced elevation when landing directly onto a perched/flying
                    // buff (e.g. Tree Dance leap landing on a tree) so elevation never dips to 0.
                    let prev_forced = prev_unit
                        .forced
                        .map_or(Fixed::ZERO, |f| f.height.max(Fixed::ZERO));
                    let seed = Fixed {
                        raw: prev_forced.raw.min(target_h.raw),
                    };
                    (seed, s)
                }
            };
            let target_h = target.map_or(Fixed::ZERO, |(h, _)| h);
            let max_step = (i64::from(step_ticks) * i64::from(speed.max(1)) * (1 << 16)) / hz;
            let next_raw = if cur_h.raw < target_h.raw {
                i64::from(cur_h.raw)
                    .saturating_add(max_step)
                    .min(i64::from(target_h.raw))
            } else if cur_h.raw > target_h.raw {
                i64::from(cur_h.raw)
                    .saturating_sub(max_step)
                    .max(i64::from(target_h.raw))
            } else {
                i64::from(cur_h.raw)
            };
            let next_h = Fixed {
                raw: next_raw.clamp(0, i64::from(i32::MAX)) as i32,
            };
            if next_h == Fixed::ZERO && target.is_none() {
                self.entries.remove(&unit.id);
            } else {
                self.entries.insert(unit.id, (next_h, speed));
            }
        }
    }
}

fn unit_visual_lift_in(
    unit: &UnitView,
    rate: TickRate,
    table: &[(EffectId, i32, LiftProfile)],
    unit_lifts: Option<&UnitLifts>,
) -> Fixed {
    let forced = unit
        .forced
        .map_or(Fixed::ZERO, |forced| forced.height.max(Fixed::ZERO));
    let effect = if let Some(lifts) = unit_lifts {
        let ramp = lifts.height(unit.id).unwrap_or(Fixed::ZERO);
        unit.effects
            .iter()
            .filter_map(|effect| {
                let &(_, _, profile) = table.iter().find(|&&(id, _, _)| id == effect.id)?;
                if matches!(profile, LiftProfile::Ramp(_)) {
                    None
                } else {
                    Some(effect_visual_lift(effect, rate, table))
                }
            })
            .fold(ramp, Fixed::max)
    } else {
        unit.effects
            .iter()
            .map(|effect| effect_visual_lift(effect, rate, table))
            .fold(Fixed::ZERO, Fixed::max)
    };
    forced.max(effect)
}

/// Total visual Z lift above standing ground for a unit snapshot at `rate`.
#[cfg(test)]
#[must_use]
pub fn unit_visual_lift(unit: &UnitView, rate: TickRate) -> Fixed {
    let table = parse_visual_lifts();
    unit_visual_lift_in(unit, rate, &table, None)
}

/// True when `unit` carries a cyclone lift modifier (Eul's, Wind Waker, Invoker Tornado, etc.).
#[must_use]
pub fn is_cycloned(unit: &UnitView) -> bool {
    unit.effects
        .iter()
        .any(|effect| dotaoss_core::lifts_as_cyclone(effect.id))
}

/// Whether `inflictor` is an ability that carries `Behavior::ATTACK`.
#[must_use]
pub fn is_attack_ability(inflictor: dotaoss_proto::Inflictor) -> bool {
    matches!(
        inflictor,
        dotaoss_proto::Inflictor::Ability(id)
            if dotaoss_core::ability_def(id)
                .is_some_and(|def| def.behavior.has(dotaoss_core::Behavior::ATTACK))
    )
}

/// Whether a homing projectile with `inflictor` can represent a unit attack (plain/replay
/// `None` or an attack-modifier orb ability).
#[must_use]
pub fn is_attack_projectile(inflictor: Option<dotaoss_proto::Inflictor>) -> bool {
    inflictor.is_none_or(is_attack_ability)
}

/// Whether an `ATTACK`-behavior ability also spawns its own non-attack missile, derived from its
/// script `AbilityValues` (a dedicated `projectile_speed` for secondary heal missiles or a
/// `shard_burst_radius` for secondary burst missiles). Other `ATTACK` abilities that launch
/// missiles without `AttackLaunched` (such as Aghanim's Shard bounced glaives) remain attack
/// projectiles.
#[must_use]
pub fn has_non_attack_missile(inflictor: dotaoss_proto::Inflictor) -> bool {
    let dotaoss_proto::Inflictor::Ability(id) = inflictor else {
        return false;
    };
    if !is_attack_ability(inflictor) {
        return false;
    }
    id.key()
        .and_then(dotaoss_core::ability_data)
        .is_some_and(|data| {
            data.values
                .iter()
                .any(|v| matches!(v.name, "projectile_speed" | "shard_burst_radius"))
        })
}

/// Whether a hero strikes with no missile, so no projectile launched on the tick of its swing
/// is that swing.
fn swings_by_hand(ctx: &TickContext<'_>, attacker: EntityId) -> bool {
    let unit = ctx.view().and_then(|view| view.unit(attacker));
    let hero = unit
        .and_then(|unit| unit.hero)
        .and_then(dotaoss_core::hero_def);
    hero.is_some_and(|hero| hero.unit.projectile_speed.is_none())
}

/// Attackers whose `AttackLaunched` on `ctx` is not already accounted for by a plain
/// (`inflictor: None`) missile launched from the same source to the same target on that tick.
#[must_use]
pub fn orb_launch_attackers(ctx: &TickContext<'_>) -> BTreeSet<EntityId> {
    let mut plain = BTreeSet::new();
    for fact in ctx.facts() {
        if let EventKind::ProjectileLaunched {
            source: Some(source),
            target,
            inflictor: None,
            ..
        } = fact.event()
        {
            plain.insert((**source, target.as_deref().copied()));
        }
    }
    let mut attackers = BTreeSet::new();
    for fact in ctx.facts() {
        if let EventKind::AttackLaunched { attacker, target } = fact.event()
            && !plain.contains(&(*attacker, *target))
            && !swings_by_hand(ctx, *attacker)
        {
            attackers.insert(*attacker);
        }
    }
    attackers
}

/// Elapsed ticks since `unit`'s cyclone modifier started, so yaw spin starts smoothly from the
/// unit's facing at lift-off rather than jumping to an arbitrary angle from the absolute tick.
fn cyclone_elapsed_ticks(unit: &UnitView) -> Option<u32> {
    unit.effects.iter().find_map(|effect| {
        if !dotaoss_core::lifts_as_cyclone(effect.id) {
            return None;
        }
        let time = effect.time?;
        let left = time.left.count();
        let total = time.total.count();
        Some(total.saturating_sub(left))
    })
}

/// Continuous deterministic yaw spin for cycloned units (~720 deg/s = 2 rev/s).
fn cyclone_spin_brads(elapsed_ticks: u32, rate: TickRate) -> u16 {
    let hz = u64::from(rate.per_second()).max(1);
    ((u64::from(elapsed_ticks) * 2 * 65_536) / hz) as u16
}

/// How high a unit at `position` stands: where its map has `placed` it, or on the ground.
fn standing_height(placed: Option<&PlacedUnit>, position: Vec2, terrain: &TerrainGrid) -> Fixed {
    placed.map_or_else(
        || terrain.height_at(position),
        |placed| Fixed { raw: placed.z },
    )
}

use crate::input::{Action, InputError, Presented, RoutedOrder};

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
        self.sample(only_body(self.earlier, slot)?)
    }

    /// The player seat whose hero body `unit` matches in this frame.
    #[must_use]
    pub fn seat_of(&self, unit: &UnitView) -> Option<&dotaoss_proto::PlayerView> {
        seat_of(self.earlier, unit)
    }

    /// Every visible hero body belonging to `seat` in this frame.
    pub fn bodies_of(&self, seat: SlotId) -> impl Iterator<Item = UnitSample<'_>> {
        bodies_of(self.earlier, seat).filter_map(|unit| self.sample(unit))
    }

    /// Living entity ID of `seat`'s own hero in this frame, sharing the same rule as
    /// `World::hero_entity` so HUD enablement and engine cheat routing never diverge.
    #[must_use]
    pub fn own_hero_entity(&self, seat: SlotId) -> Option<EntityId> {
        own_hero_entity(self.earlier, seat)
    }
}

impl World {
    /// The player seat whose hero body `unit` matches in `view`.
    #[must_use]
    pub fn seat_of<'a>(
        view: &'a WorldView,
        unit: &UnitView,
    ) -> Option<&'a dotaoss_proto::PlayerView> {
        seat_of(view, unit)
    }

    /// Every visible hero body belonging to `seat` in `view`.
    pub fn bodies_of(view: &WorldView, seat: SlotId) -> impl Iterator<Item = &UnitView> {
        bodies_of(view, seat)
    }

    pub(crate) fn settlement(
        &self,
        slot: SlotId,
        connection: Option<dotaoss_proto::PlayerId>,
    ) -> Option<dotaoss_proto::OrderSettlement> {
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
        self.records.back().map(|record| record.view.tick)
    }

    pub(crate) fn latest_view(&self) -> Option<&WorldView> {
        self.records.back().map(|record| &*record.view)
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
                .is_none_or(|r| r.view.tick.index() != stamp.tick)
        {
            return Err(InputError::StaleFrame);
        }
        Ok(index)
    }

    pub fn still_visible(&self, id: EntityId) -> bool {
        self.visible_since.contains_key(&id)
    }

    pub fn is_unit_controllable(&self, id: EntityId, seat: SlotId) -> bool {
        let Some(latest) = self.records.back() else {
            return false;
        };
        latest
            .view
            .unit(id)
            .is_some_and(|u| unit_controllable_by(&latest.view, self.map, u, seat))
    }

    /// Every unit that obeys `seat` or will when it lives again, by its id.
    pub(crate) fn own_units<'a>(
        &self,
        seat: SlotId,
        scripts: &'a [UnitCombatMeta],
    ) -> Vec<Own<'a>> {
        let Some(view) = self.records.back().map(|record| &record.view) else {
            return Vec::new();
        };
        let Some(player) = view.player(seat) else {
            return Vec::new();
        };
        let hero = player.unit;
        let player_team = player.team;
        let Some(facts) = facts_of(view, self.map, seat) else {
            return Vec::new();
        };
        let own = view.units.iter().filter(|unit| facts.controls(unit));
        let own = own.map(|unit| {
            let template = unit.template.and_then(|template| template.key());
            let script = template.and_then(|key| {
                let at = scripts.binary_search_by(|script| script.name.as_str().cmp(key));
                at.ok().map(|at| &scripts[at])
            });
            let is_owned = unit.team == player_team && unit.owner == Some(seat);
            // A hero's second body, or a companion that the game counts as a hero and gives a bag.
            let is_companion = script.is_some_and(|row| row.considered_hero && row.has_inventory);
            let is_body = is_owned && ((unit.hero.is_some() && !unit.is_illusion) || is_companion);
            Own {
                id: unit.id,
                kind: script.and_then(|row| row.selection_group.as_deref()),
                is_owned,
                is_own_hero: Some(unit.id) == hero,
                is_alive: unit.hp > 0,
                is_courier: unit.kind == dotaoss_proto::UnitKind::Courier,
                is_left_out: script.is_some_and(|row| row.stays_out_of_selection),
                body: is_body.then_some(BodyKind {
                    hero: unit.hero,
                    template: unit.template,
                }),
            }
        });
        let mut own: Vec<_> = own.collect();
        own.sort_by_key(|unit| (!unit.is_own_hero, unit.id));
        own
    }

    /// Whether an order is kept from a unit by what the player set.
    pub(crate) fn is_held_back(&self, id: EntityId, action: Action, rules: OrderRules) -> bool {
        let latest = self.records.back();
        let unit = latest.and_then(|record| record.view.unit(id));
        unit.is_some_and(|unit| rules.hold_back(action, unit))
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
        if purchase.seat != seat || quote(purchase.item).display_cost() != purchase.cost {
            return Err(InputError::ChangedBinding);
        }
        Ok(RoutedOrder {
            seen: purchase.shown.tick,
            order: dotaoss_proto::RecordedOrder::unit(
                None,
                dotaoss_proto::Order::Buy {
                    item: purchase.item,
                },
                dotaoss_proto::QueueMode::Now,
            ),
        })
    }

    pub fn route(
        &self,
        stamp: Presented,
        slot: SlotId,
        action: Action,
    ) -> Result<RoutedOrder, InputError> {
        self.route_for(stamp, slot, None, action)
    }

    pub fn route_for(
        &self,
        stamp: Presented,
        slot: SlotId,
        explicit_unit: Option<EntityId>,
        action: Action,
    ) -> Result<RoutedOrder, InputError> {
        let index = self.displayed(stamp)?;
        let observed = &self.records[index].view;
        let latest = &self.records.back().ok_or(InputError::StaleFrame)?.view;
        if matches!(
            action,
            Action::Glyph | Action::Scan(_) | Action::DropFromStash(_)
        ) {
            if [observed, latest].iter().any(|v| {
                v.player(slot)
                    .is_none_or(|p| Some(p.team) != self.scope.viewer)
            }) {
                return Err(InputError::ChangedBinding);
            }
            return Ok(RoutedOrder {
                seen: stamp.tick,
                order: action.recorded(None, dotaoss_proto::QueueMode::Now)?,
            });
        }
        if action == Action::Buyback {
            let quote = |view: &WorldView| crate::input::BuybackQuote::read(view.player(slot)?);
            let shown = quote(observed).ok_or(InputError::ChangedBinding)?;
            if quote(latest) != Some(shown) {
                return Err(InputError::ChangedBinding);
            }
            return Ok(RoutedOrder {
                seen: stamp.tick,
                order: action.recorded(None, dotaoss_proto::QueueMode::Now)?,
            });
        }
        if matches!(action, Action::Cheat(_) | Action::UnitCheat { .. }) {
            if observed.cheats.is_none() || latest.cheats.is_none() {
                return Err(InputError::Unauthorized);
            }
            if explicit_unit.is_none()
                && (matches!(action, Action::Cheat(_))
                    || observed.player(slot).and_then(|p| p.unit).is_none())
            {
                return Ok(RoutedOrder {
                    seen: stamp.tick,
                    order: action.recorded(None, dotaoss_proto::QueueMode::Now)?,
                });
            }
        }
        let own_hero = observed.player(slot).and_then(|p| p.unit);
        let latest_hero = latest.player(slot).and_then(|p| p.unit);
        let (actor, wire_unit) = match explicit_unit {
            Some(id) => {
                self.confirm_target(stamp, id)?;
                let obs_unit = observed.unit(id).ok_or(InputError::ChangedBinding)?;
                let lat_unit = latest.unit(id).ok_or(InputError::ChangedBinding)?;
                if !unit_controllable_by(observed, self.map, obs_unit, slot)
                    || !unit_controllable_by(latest, self.map, lat_unit, slot)
                {
                    return Err(InputError::ChangedBinding);
                }
                let wire = if Some(id) == own_hero && Some(id) == latest_hero {
                    None
                } else {
                    Some(id)
                };
                (id, wire)
            }
            None => {
                let hero = own_hero.ok_or(InputError::NoHero)?;
                self.confirm_target(stamp, hero)?;
                if latest_hero != Some(hero) {
                    return Err(InputError::ChangedBinding);
                }
                (hero, None)
            }
        };
        if let Some(id) = action.target() {
            self.confirm_target(stamp, id)?;
        }

        if let Some(index) = action.slot() {
            let binding =
                |view: &WorldView| crate::input::Binding::at(view, view.unit(actor)?, slot, index);
            let displayed = binding(observed).ok_or(InputError::InvalidSlot)?;
            if binding(latest) != Some(displayed) {
                return Err(InputError::ChangedBinding);
            }
        }
        Ok(RoutedOrder {
            seen: stamp.tick,
            order: action.recorded(wire_unit, dotaoss_proto::QueueMode::Now)?,
        })
    }
}

/// The player seat whose hero body `unit` matches in `view`.
///
/// Reads `unit.owner` and compares `unit.hero` against the seat's hero. When `PlayerView.unit`
/// is disclosed (own team or spectator), requires that handle so illusions or extra hero bodies
/// are never confused with the seat's main hero; when `PlayerView.unit` is withheld (enemies),
/// matches any visible non-illusion hero body owned by that seat.
#[must_use]
pub(crate) fn seat_of<'a>(
    view: &'a WorldView,
    unit: &UnitView,
) -> Option<&'a dotaoss_proto::PlayerView> {
    if unit.is_illusion {
        return None;
    }
    if let Some(slot) = unit.owner {
        let player = view.player(slot)?;
        if player.unit == Some(unit.id) {
            return Some(player);
        }
        return (player.unit.is_none()
            && player.respawn_left.is_zero()
            && unit.hero == Some(player.hero)
            && unit.team == player.team)
            .then_some(player);
    }
    view.players
        .iter()
        .find(|player| player.unit == Some(unit.id))
}

/// Every visible hero body belonging to `seat` in `view`.
///
/// When `PlayerView.unit` is disclosed, yields at most that single hero body. When
/// `PlayerView.unit` is withheld (enemies), yields every visible non-illusion hero body owned by
/// `seat` matching its hero — which may be zero, one, or several when illusions are present.
pub(crate) fn bodies_of(view: &WorldView, seat: SlotId) -> impl Iterator<Item = &UnitView> {
    let player = view.player(seat);
    view.units.iter().filter(move |unit| {
        let Some(player) = player else {
            return false;
        };
        if let Some(id) = player.unit {
            return unit.id == id;
        }
        player.respawn_left.is_zero()
            && !unit.is_illusion
            && unit.owner == Some(seat)
            && unit.hero == Some(player.hero)
            && unit.team == player.team
    })
}

/// The unique visible hero body of `seat` in `view`, or `None` when none or more than one body
/// matches (such as an enemy hero alongside indistinguishable illusions).
#[must_use]
pub(crate) fn only_body(view: &WorldView, seat: SlotId) -> Option<&UnitView> {
    let mut bodies = bodies_of(view, seat);
    let body = bodies.next()?;
    bodies.next().is_none().then_some(body)
}

pub(crate) fn own_hero_entity(view: &WorldView, seat: SlotId) -> Option<EntityId> {
    let id = view.player(seat)?.unit?;
    view.units.iter().any(|u| u.id == id).then_some(id)
}

/// Whether `seat` is authorized to issue gameplay orders to `unit` under `dotaoss_core::admission`
/// control rules (delegating directly to `Facts::controls`, including team and cheats checks).
#[must_use]
pub fn unit_controllable_by(
    view: &WorldView,
    map_id: dotaoss_proto::MapId,
    unit: &dotaoss_proto::UnitView,
    seat: SlotId,
) -> bool {
    if unit.hp <= 0 {
        return false;
    }
    facts_of(view, map_id, seat).is_some_and(|facts| facts.controls(unit))
}

/// What says whose orders a unit takes.
fn facts_of(
    view: &WorldView,
    map_id: dotaoss_proto::MapId,
    seat: SlotId,
) -> Option<dotaoss_core::admission::Facts<'_>> {
    Some(dotaoss_core::admission::Facts::new(
        view,
        view.player(seat)?,
        dotaoss_core::map_of(map_id),
        dotaoss_core::rules_for_rate(
            map_id,
            dotaoss_proto::RulePreset::Default,
            dotaoss_proto::TickRate::DOTA,
        ),
        dotaoss_core::Catalogue::FULL,
        view.cheats.is_some(),
    ))
}

/// One authorized circular (optionally cone-restricted) vision source in fixed-point world coordinates.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SightCircle {
    pub pos: dotaoss_proto::Vec2,
    pub radius: dotaoss_proto::Fixed,
    pub flying: bool,
    pub cone: Option<dotaoss_core::SightCone>,
}

/// Collect sight circles authorized for `perspective` from `frame` directly from each
/// living unit's `vision_radius` (with `pit_vision` and personal `SightCone`) and
/// `vision_grant` (unrestricted), from the marks a side has on others and from its spells.
/// `Perspective::Team(team)` collects only that team's sight; `Perspective::Spectator` (`Fog: Both Teams`)
/// collects the union `Radiant ∪ Dire` so areas seen by neither team remain fogged.
/// Shared by both 3D world Fog-of-War rasterization and the Minimap FoW overlay.
#[must_use]
pub fn collect_perspective_sight(
    frame: &WorldFrame<'_>,
    perspective: Perspective,
) -> Vec<SightCircle> {
    let map = dotaoss_core::map_of(frame.map_id());
    let include_team = |team: Team| match perspective {
        Perspective::Team(p) => team == p,
        Perspective::Spectator => matches!(team, Team::Radiant | Team::Dire),
    };
    let mut out = Vec::new();
    for unit in frame.units() {
        let obs = unit.observation();
        if obs.hp <= 0 {
            continue;
        }
        if include_team(obs.team)
            && let Some(raw_radius) = obs.own.as_ref().map(|own| own.vision_radius)
        {
            let pit_blind = dotaoss_core::unit_definition(
                map,
                dotaoss_core::UnitIdentity {
                    kind: obs.kind,
                    hero: obs.hero,
                    neutral: obs.neutral_creep,
                    team: obs.team,
                    pos: obs.pos,
                },
            )
            .is_some_and(|def| def.pit_blind);
            let radius = dotaoss_core::pit_vision(raw_radius, pit_blind, obs.pos, map.boss_zones);
            if radius > dotaoss_proto::Fixed::ZERO {
                out.push(SightCircle {
                    pos: obs.pos,
                    radius,
                    flying: obs.statuses.bits & dotaoss_proto::StatusFlags::FLYING_VISION != 0,
                    cone: dotaoss_core::SightCone::from_unit(obs),
                });
            }
        }
        if let Some((grant_team, radius)) = obs.vision_grant
            && include_team(grant_team)
            && radius > dotaoss_proto::Fixed::ZERO
        {
            out.push(SightCircle {
                pos: obs.pos,
                radius,
                flying: false,
                cone: None,
            });
        }
        let marks = obs.effects.iter().filter_map(|mark| {
            let side = frame.unit(mark.caster?)?.observation().team;
            let radius = dotaoss_core::effect_def(mark.id)?.caster_vision;
            let shows = radius > 0 && side != obs.team && include_team(side);
            shows.then(|| dotaoss_proto::Fixed::from_int(i32::from(radius)))
        });
        out.extend(marks.map(|radius| SightCircle {
            pos: obs.pos,
            radius,
            flying: true,
            cone: None,
        }));
    }
    out.extend(frame.sights.circles(frame.earlier, include_team));
    out
}

#[cfg(all(test, feature = "snapshot"))]
mod tests {
    use super::*;
    use crate::clock::{Clock, Manual};
    use alloc::{string::String, vec};
    use dotaoss_proto::SkippedTick;

    pub(super) fn at_ms(ms: u64) -> Instant {
        Clock::new(Manual {
            nanos: ms * 1_000_000,
        })
        .now()
        .unwrap()
    }

    /// A hero of Radiant with these abilities.
    fn orb_bearer(id: EntityId, abilities: &[dotaoss_proto::AbilityId]) -> UnitView {
        let abilities = abilities.iter().map(|&id| test_ability(id, 1)).collect();
        let kind = dotaoss_proto::UnitKind::Hero;
        test_unit(
            id,
            kind,
            Team::Radiant,
            None,
            SlotId::of::<0>(),
            abilities,
            vec![],
        )
    }

    fn orb_cast(caster: EntityId, ability: dotaoss_proto::AbilityId) -> EventKind {
        EventKind::AbilityCast {
            caster,
            ability,
            point: None,
            aim_end: None,
            target: None,
            facing: None,
            level: None,
            audience: None,
        }
    }

    /// What `viewer` knows of the orbs around a hero of Radiant after each tick, of which each has the
    /// keys that the hero presses, or nothing while the hero is out of sight.
    fn orbs_known_to(viewer: Team, ticks: &[Option<&str>]) -> Vec<String> {
        use dotaoss_core::heroes::invoker::ORBS;
        const KEYS: &str = "QWE";
        let mut orbs = Orbs::default();
        let hero = EntityId::new(1, 1);
        let unit = orb_bearer(hero, &ORBS);
        let after = ticks.iter().map(|keys| {
            let is_told = viewer == Team::Radiant || keys.is_some();
            let player = test_player(
                SlotId::of::<0>(),
                Team::Radiant,
                dotaoss_core::HEROES[0].id,
                is_told.then_some(hero),
            );
            let view = WorldView {
                viewer: Some(viewer),
                units: keys.map(|_| unit.clone()).into_iter().collect(),
                players: vec![player],
                ..WorldView::default()
            };
            let casts = keys.unwrap_or_default().chars();
            let casts = casts.map(|key| orb_cast(hero, ORBS[KEYS.find(key).unwrap()]));
            orbs.record(&view, &casts.collect::<Vec<_>>());
            let around = orbs.around(hero).iter();
            let key = |orb| KEYS.as_bytes()[ORBS.iter().position(|other| other == orb).unwrap()];
            around.map(|orb| char::from(key(orb))).collect()
        });
        after.collect()
    }

    #[test]
    fn a_fourth_orb_takes_the_place_of_the_oldest() {
        let known = orbs_known_to(Team::Radiant, &[Some("Q"), Some("QE"), Some("W")]);
        assert_eq!(known, ["Q", "QQE", "QEW"]);
    }

    #[test]
    fn the_orbs_of_an_enemy_are_not_known_once_it_was_out_of_sight() {
        let known = orbs_known_to(Team::Dire, &[Some("QQQ"), None, Some(""), Some("W")]);
        assert_eq!(known, ["QQQ", "", "", "W"]);
    }

    #[test]
    fn a_side_knows_the_orbs_of_its_own_hero_when_it_is_not_there() {
        let known = orbs_known_to(Team::Radiant, &[Some("QQQ"), None, Some("")]);
        assert_eq!(known, ["QQQ"; 3]);
    }

    /// As with a Morphling that is itself again after it was Invoker.
    #[test]
    fn a_hero_that_loses_the_three_abilities_loses_its_orbs() {
        use dotaoss_core::heroes::invoker::ORBS;
        let hero = EntityId::new(1, 1);
        let view = |abilities: &[_]| WorldView {
            viewer: Some(Team::Radiant),
            units: vec![orb_bearer(hero, abilities)],
            ..WorldView::default()
        };
        let mut orbs = Orbs::default();
        orbs.record(&view(&ORBS), &[orb_cast(hero, ORBS[0])]);
        assert_eq!(orbs.around(hero), [ORBS[0]]);
        let itself = view(&[]);
        assert!(orbs.is_changed_by(&itself, &[]));
        orbs.record(&itself, &[]);
        assert!(orbs.around(hero).is_empty());
    }

    #[test]
    fn those_that_left_the_world_leave_room_for_the_orbs_of_others() {
        use dotaoss_core::heroes::invoker::ORBS;
        let mut orbs = Orbs::default();
        for index in 1..=100 {
            let hero = EntityId::new(index, 1);
            let view = WorldView {
                viewer: Some(Team::Radiant),
                units: vec![orb_bearer(hero, &ORBS)],
                ..WorldView::default()
            };
            orbs.record(&view, &[orb_cast(hero, ORBS[0])]);
            assert_eq!(orbs.around(hero), [ORBS[0]], "bearer {index}");
        }
    }

    #[test]
    fn a_unit_is_the_one_its_map_has_placed_where_it_stands() {
        use dotaoss_proto::{UnitKind, UnitTemplateId, Vec2};
        let [middle, top] =
            [1, 0].map(|lane| dotaoss_core::tower_key(Team::Radiant, lane, 1).unwrap());
        let placed = [(90, 0), (100, 1), (100, 2), (110, 3)].map(|(x, facing)| PlacedUnit {
            name: if facing == 2 { middle } else { top }.into(),
            at: [x, 200],
            z: 0,
            facing,
            colour: [255; 3],
        });
        let facing = |name, x, y| {
            let id = EntityId::new(1, 1);
            let mut unit = test_unit(
                id,
                UnitKind::Tower,
                Team::Radiant,
                None,
                SlotId::of::<0>(),
                Vec::new(),
                Vec::new(),
            );
            unit.template = UnitTemplateId::of_key(name);
            unit.pos = Vec2::from_ints(x, y);
            placed_as(&placed, &unit).map(|placed| placed.facing)
        };
        assert_eq!(facing(middle, 100, 200), Some(2));
        assert_eq!(
            facing(middle, 101, 199),
            Some(2),
            "rounded the other way by the simulation"
        );
        assert_eq!(facing(top, 100, 200), Some(1));
        assert_eq!(facing(middle, 110, 200), None, "another unit's place");
        assert_eq!(facing(middle, 102, 200), None, "elsewhere");
    }

    #[test]
    fn a_unit_stands_as_high_as_its_map_has_it_and_any_other_on_the_ground_where_it_is_drawn() {
        use dotaoss_proto::UnitKind;
        // It rises by one a unit to the east.
        let heights = [0, 64 << 16].repeat(2);
        let (origin, cell) = (Vec2::from_ints(0, 0), Fixed::from_int(64));
        let slope = TerrainGrid::from_heights(origin, cell, [2, 2], heights).unwrap();
        let mut unit = test_unit(
            EntityId::new(1, 1),
            UnitKind::Tower,
            Team::Radiant,
            None,
            SlotId::of::<0>(),
            Vec::new(),
            Vec::new(),
        );
        unit.pos = Vec2::from_ints(10, 0);
        let placed = PlacedUnit {
            name: "tower".into(),
            at: [10, 0],
            z: 40 << 16,
            facing: 0,
            colour: [255; 3],
        };
        let start = scene::transform(&unit);
        let half_way = |placed| UnitSample {
            unit: &unit,
            start,
            finish: Transform {
                xy: [20 << 16, 0],
                ..start
            },
            start_lift: Fixed::ZERO,
            finish_lift: Fixed::ZERO,
            fraction: 1 << 15,
            placed,
            latched_run: None,
        };
        assert_eq!(half_way(None).position(), Vec2::from_ints(15, 0));
        assert_eq!(half_way(None).ground(&slope), Fixed::from_int(15));
        assert_eq!(half_way(Some(&placed)).ground(&slope), Fixed::from_int(40));
        assert_eq!(half_way(None).elevation(&slope), Fixed::from_int(15));

        let lifted = UnitSample {
            start_lift: Fixed::from_int(100),
            finish_lift: Fixed::from_int(300),
            ..half_way(None)
        };
        assert_eq!(lifted.lift(), Fixed::from_int(200));
        assert_eq!(lifted.ground(&slope), Fixed::from_int(15));
        assert_eq!(lifted.elevation(&slope), Fixed::from_int(215));
        assert_eq!(
            lifted.elevation_bracket(&slope),
            [Fixed::from_int(110), Fixed::from_int(320)]
        );
    }

    #[test]
    fn unit_visual_lift_and_cyclone_spin_cover_forced_perch_and_flight() {
        use dotaoss_proto::{EffectView, ForcedPhase, ForcedView, Ticks, UnitKind};
        let rate = TickRate::new(30).unwrap();
        let mut unit = test_unit(
            EntityId::new(1, 1),
            UnitKind::Hero,
            Team::Radiant,
            None,
            SlotId::of::<0>(),
            Vec::new(),
            Vec::new(),
        );
        assert_eq!(unit_visual_lift(&unit, rate), Fixed::ZERO);

        let table = parse_visual_lifts();
        let &(perch_id, perch_h, _) = table
            .iter()
            .find(|(_, h, p)| {
                *h == dotaoss_core::MONKEY_KING_LEAP_HEIGHT && matches!(p, LiftProfile::Ramp(_))
            })
            .expect("perch lift row");
        let &(ramp_id, ramp_h, _) = table
            .iter()
            .find(|(_, h, p)| *h == 100 && matches!(p, LiftProfile::Ramp(_)))
            .expect("ramp lift row");
        let &(arc_id, arc_h, _) = table
            .iter()
            .find(|(_, _, p)| matches!(p, LiftProfile::ParabolicArc))
            .expect("arc lift row");

        unit.forced = Some(ForcedView {
            phase: ForcedPhase::Airborne,
            height: Fixed::from_int(520),
            inflictor: None,
        });
        assert_eq!(unit_visual_lift(&unit, rate), Fixed::from_int(520));

        unit.forced = None;
        unit.effects.push(EffectView {
            key: 0,
            id: perch_id,
            caster: Some(unit.id),
            inflictor: None,
            stacks: None,
            time: None,
            effective_controls: 0,
        });
        assert_eq!(unit_visual_lift(&unit, rate), Fixed::from_int(perch_h));

        // Forced height takes max with effect lift without double-stacking.
        unit.forced = Some(ForcedView {
            phase: ForcedPhase::Airborne,
            height: Fixed::from_int(100),
            inflictor: None,
        });
        assert_eq!(unit_visual_lift(&unit, rate), Fixed::from_int(perch_h));

        // Timed flying buffs ramp smoothly (~0.3s at zchangespeed=350 u/s for Lina's 100u).
        unit.forced = None;
        unit.effects.clear();
        unit.effects.push(EffectView {
            key: 0,
            id: ramp_id,
            caster: Some(unit.id),
            inflictor: None,
            stacks: None,
            time: Some(dotaoss_proto::CooldownView {
                left: Ticks::new(240),
                total: Ticks::new(240),
            }),
            effective_controls: 0,
        });
        let lift_t0 = unit_visual_lift(&unit, rate);
        unit.effects[0].time.as_mut().unwrap().left = Ticks::new(236); // 4 ticks (~0.13s) elapsed
        let lift_mid = unit_visual_lift(&unit, rate);
        unit.effects[0].time.as_mut().unwrap().left = Ticks::new(220); // 20 ticks (>0.3s) elapsed
        let lift_full = unit_visual_lift(&unit, rate);
        assert_eq!(lift_t0, Fixed::ZERO);
        assert!(lift_mid > Fixed::ZERO && lift_mid < Fixed::from_int(ramp_h));
        assert_eq!(lift_full, Fixed::from_int(ramp_h));

        // Parabolic arc leaps peak at midpoint and touch down cleanly at endpoints.
        unit.effects[0].id = arc_id;
        unit.effects[0].time = Some(dotaoss_proto::CooldownView {
            left: Ticks::new(20),
            total: Ticks::new(20),
        });
        assert_eq!(unit_visual_lift(&unit, rate), Fixed::ZERO);
        unit.effects[0].time.as_mut().unwrap().left = Ticks::new(10);
        assert_eq!(unit_visual_lift(&unit, rate), Fixed::from_int(arc_h));
        unit.effects[0].time.as_mut().unwrap().left = Ticks::new(0);
        assert_eq!(unit_visual_lift(&unit, rate), Fixed::ZERO);

        // Cyclone spin is anchored to cyclone elapsed time (0 offset at lift-off) and spins 2 rev/s.
        let cyc_id = (0..dotaoss_core::EFFECTS.len())
            .map(|i| EffectId(i as u16))
            .find(|&id| dotaoss_core::lifts_as_cyclone(id))
            .expect("cyclone effect");
        unit.effects.clear();
        unit.effects.push(EffectView {
            key: 0,
            id: cyc_id,
            caster: Some(unit.id),
            inflictor: None,
            stacks: None,
            time: Some(dotaoss_proto::CooldownView {
                left: Ticks::new(75),
                total: Ticks::new(75),
            }),
            effective_controls: 0,
        });
        assert!(is_cycloned(&unit));
        assert_eq!(cyclone_elapsed_ticks(&unit), Some(0));
        let spin0 = cyclone_spin_brads(cyclone_elapsed_ticks(&unit).unwrap(), rate);
        assert_eq!(spin0, 0);
        let spin1 = cyclone_spin_brads(1, rate);
        let spin15 = cyclone_spin_brads(15, rate);
        assert!(spin1.wrapping_sub(spin0) as i16 > 4000);
        // Half a second at 2 rev/s is one full revolution (wraps cleanly back to 0).
        assert_eq!(spin15, 0);
    }

    #[test]
    fn flying_buff_recast_preserves_height_and_untimed_flight_toggles_ramp_smoothly() {
        use dotaoss_proto::{EffectView, Ticks, UnitKind};
        let hz = 30_u16;
        let rate = TickRate::new(hz).unwrap();
        let table = parse_visual_lifts();
        // Look up Flame Cloak (100u), Dark Ascension (75u), Jetpack (250u), Arctic Burn (128u)
        // directly from the data table without hardcoding modifier keys.
        let find_ramp = |height: i32| {
            table
                .iter()
                .find(|&&(_, h, p)| h == height && matches!(p, LiftProfile::Ramp(_)))
                .copied()
                .unwrap_or_else(|| panic!("missing ramp row with height {height}"))
        };
        let timed_buffs = [find_ramp(100), find_ramp(75), find_ramp(250)];
        let (arctic_id, arctic_h, _) = find_ramp(128);

        let make_world = || {
            let start = Start {
                match_id: 42,
                map: dotaoss_core::DOTA_ID,
                preset: dotaoss_proto::RulePreset::Default,
                objectives: dotaoss_proto::ObjectiveSet::ALL,
                rate,
                perspective: Perspective::Spectator,
                pregame: 0,
                timeline: Timeline::Recorded {
                    first: Tick::new(1),
                    last: Tick::new(200),
                },
            };
            World::start(&start, at_ms(0))
        };
        let hero_id = EntityId::new(1, 1);
        let push_lift = |world: &mut World, tick: u32, effects: Vec<EffectView>| -> Fixed {
            let mut unit = test_unit(
                hero_id,
                UnitKind::Hero,
                Team::Radiant,
                None,
                SlotId::of::<0>(),
                Vec::new(),
                Vec::new(),
            );
            unit.effects = effects;
            let view = Arc::new(WorldView {
                tick: Tick::new(tick),
                clock: dotaoss_proto::MatchClock {
                    game: tick as i32,
                    day: Ticks::new(tick),
                    ..dotaoss_proto::MatchClock::default()
                },
                units: vec![unit],
                ..WorldView::default()
            });
            world
                .ingest(at_ms(0), view, &[], None, Perspectives::ALL, |_| {})
                .unwrap();
            let ms = u64::from(tick.saturating_sub(1)) * 1000 / u64::from(hz);
            world
                .sample(at_ms(ms))
                .unwrap()
                .unit(hero_id)
                .unwrap()
                .lift()
        };

        // 1. Timed flying buffs (Flame Cloak 100u, Dark Ascension 75u, Jetpack 250u):
        //    - Ramp up smoothly from 0 on initial cast.
        //    - Mid-ramp recast continues rising from current height (never drops).
        //    - Full-height recast preserves full elevation (never drops to ~3u).
        //    - Buff expiry ramps back down smoothly to 0.
        for (effect_id, full_h, _) in timed_buffs {
            let mut world = make_world();
            assert_eq!(push_lift(&mut world, 1, vec![]), Fixed::ZERO);

            let timed = |left: u32, total: u32| {
                vec![EffectView {
                    key: 0,
                    id: effect_id,
                    caster: Some(hero_id),
                    inflictor: None,
                    stacks: None,
                    time: Some(dotaoss_proto::CooldownView {
                        left: Ticks::new(left),
                        total: Ticks::new(total),
                    }),
                    effective_controls: 0,
                }]
            };

            let mut prev = Fixed::ZERO;
            // Tick 2..=4: smooth initial rise.
            for t in 2..=4_u32 {
                let lift = push_lift(&mut world, t, timed(200 - (t - 2), 200));
                assert!(
                    lift > prev && lift < Fixed::from_int(full_h),
                    "initial rise tick {t} for {full_h}u: prev={prev:?} lift={lift:?}"
                );
                prev = lift;
            }
            // Tick 5: mid-ramp recast resets ticks_left = ticks_total; must keep rising!
            let mid_recast = push_lift(&mut world, 5, timed(200, 200));
            assert!(
                mid_recast > prev,
                "mid-ramp recast dropped height for {full_h}u: prev={prev:?} mid_recast={mid_recast:?}"
            );

            // Reach full height.
            for t in 6..=24_u32 {
                let _ = push_lift(&mut world, t, timed(200 - (t - 5), 200));
            }
            let before_recast = push_lift(&mut world, 25, timed(180, 200));
            assert_eq!(before_recast, Fixed::from_int(full_h));

            // Tick 26: recast while already at full height -> must stay at full height!
            let on_recast = push_lift(&mut world, 26, timed(200, 200));
            assert_eq!(
                on_recast,
                Fixed::from_int(full_h),
                "recasting active {full_h}u flying buff must not drop hero to the ground"
            );

            // Tick 27: buff expires -> descends smoothly rather than snapping straight to 0.
            let after_end_1 = push_lift(&mut world, 27, vec![]);
            assert!(
                after_end_1 > Fixed::ZERO && after_end_1 < Fixed::from_int(full_h),
                "expiry should ramp down smoothly for {full_h}u: got {after_end_1:?}"
            );
            let mut landed = after_end_1;
            for t in 28..=50_u32 {
                landed = push_lift(&mut world, t, vec![]);
            }
            assert_eq!(landed, Fixed::ZERO);
        }

        // 2. Untimed flying toggle (Arctic Burn Scepter: ticks_left = None, ticks_total = None):
        //    ramps smoothly up from 0 -> 128 on toggle ON and smoothly down 128 -> 0 on toggle OFF.
        let mut world = make_world();
        assert_eq!(push_lift(&mut world, 1, vec![]), Fixed::ZERO);
        let untimed = || {
            vec![EffectView {
                key: 0,
                id: arctic_id,
                caster: Some(hero_id),
                inflictor: None,
                stacks: None,
                time: None,
                effective_controls: 0,
            }]
        };
        let on_t1 = push_lift(&mut world, 2, untimed());
        let on_t2 = push_lift(&mut world, 3, untimed());
        assert!(
            on_t1 > Fixed::ZERO && on_t1 < on_t2 && on_t2 < Fixed::from_int(arctic_h),
            "Arctic Burn Scepter toggle ON must ramp smoothly: t1={on_t1:?} t2={on_t2:?}"
        );
        let mut full = on_t2;
        for t in 4..=20_u32 {
            full = push_lift(&mut world, t, untimed());
        }
        assert_eq!(full, Fixed::from_int(arctic_h));

        let off_t1 = push_lift(&mut world, 21, vec![]);
        let off_t2 = push_lift(&mut world, 22, vec![]);
        assert!(
            off_t1 < Fixed::from_int(arctic_h) && off_t2 < off_t1 && off_t2 > Fixed::ZERO,
            "Arctic Burn Scepter toggle OFF must ramp down smoothly: t1={off_t1:?} t2={off_t2:?}"
        );
        let mut ground = off_t2;
        for t in 23..=40_u32 {
            ground = push_lift(&mut world, t, vec![]);
        }
        assert_eq!(ground, Fixed::ZERO);
    }

    /// A match at 30 ticks a second that went from a snapshot of tick 10, where a unit stands at 0, to
    /// one of tick 14, where it stands at 400.
    pub(super) fn four_ticks_apart(change: impl FnOnce(&mut WorldView, &mut WorldView)) -> World {
        let start = Start {
            match_id: 1,
            map: dotaoss_core::DOTA_ID,
            preset: dotaoss_proto::RulePreset::Default,
            objectives: dotaoss_proto::ObjectiveSet::ALL,
            rate: TickRate::new(30).unwrap(),
            perspective: Perspective::Spectator,
            pregame: 0,
            timeline: Timeline::Recorded {
                first: Tick::new(10),
                last: Tick::new(14),
            },
        };
        let view = |tick, x| {
            let kind = dotaoss_proto::UnitKind::Hero;
            let id = EntityId::new(1, 1);
            let mut unit = test_unit(
                id,
                kind,
                Team::Radiant,
                None,
                SlotId::of::<0>(),
                vec![],
                vec![],
            );
            unit.pos = Vec2::from_ints(x, 0);
            WorldView {
                tick: Tick::new(tick),
                clock: dotaoss_proto::MatchClock {
                    game: tick as i32,
                    day: dotaoss_proto::Ticks::new(tick),
                    ..dotaoss_proto::MatchClock::default()
                },
                units: vec![unit],
                ..WorldView::default()
            }
        };
        let [mut earlier, mut later] = [view(10, 0), view(14, 400)];
        change(&mut earlier, &mut later);
        let mut world = World::start(&start, at_ms(0));
        for view in [earlier, later] {
            let view = Arc::new(view);
            world
                .ingest(at_ms(0), view, &[], None, Perspectives::ALL, |_| {})
                .unwrap();
        }
        world
    }

    /// Where the unit is after each of the four ticks, and the microseconds the match is at.
    fn after_each_tick(world: &World) -> [(i32, i64); 4] {
        core::array::from_fn(|ticks| {
            let ms = (ticks as u64 * 1000).div_ceil(30);
            let frame = world.sample(at_ms(ms)).unwrap();
            let unit = frame.units().next().expect("the unit is there");
            (unit.position().x.raw >> 16, frame.game_time().micros())
        })
    }

    #[test]
    fn a_unit_goes_evenly_from_one_snapshot_to_the_next_however_many_ticks_apart_they_are() {
        let world = four_ticks_apart(|_, _| {});
        let on_the_way = after_each_tick(&world);
        assert_eq!(on_the_way.map(|(x, _)| x), [0, 101, 200, 300]);
        assert_eq!(
            on_the_way.map(|(_, micros)| micros - 333_333),
            [0, 34_000, 67_000, 100_000]
        );
        let frame = world.sample(at_ms(67)).unwrap();
        assert_eq!(frame.snapshot_ticks(), 4);
        assert_eq!(frame.since_snapshot_q16(), (201 << 16) / 100);
        assert_eq!(frame.snapshot_time().micros(), 333_333);
    }

    #[test]
    fn a_unit_put_somewhere_on_a_tick_without_a_snapshot_does_not_go_there_step_by_step() {
        let world = four_ticks_apart(|earlier, later| {
            let entity = earlier.units[0].id;
            let put = EventKind::PositionDiscontinuity {
                entity,
                from: Some(Vec2::ZERO),
                to: Some(Vec2::from_ints(400, 0)),
                cause: dotaoss_proto::RelocationCause::Blink,
                inflictor: None,
            };
            later.skipped_ticks.push(SkippedTick {
                tick: Tick::new(12),
                events: vec![put],
            });
        });
        assert_eq!(after_each_tick(&world).map(|(x, _)| x), [0; 4]);
    }

    #[test]
    fn a_unit_that_died_and_stood_up_elsewhere_between_two_snapshots_does_not_slide_there() {
        let far = Vec2::from_ints(12_000, 0);
        let world = four_ticks_apart(|_, later| {
            later.units[0].pos = far;
            let stood_up = EventKind::UnitRespawned {
                unit: later.units[0].id,
                at: far,
                facing: dotaoss_proto::Angle::default(),
                audience: None,
            };
            later.skipped_ticks.push(SkippedTick {
                tick: Tick::new(13),
                events: vec![stood_up],
            });
        });
        assert_eq!(after_each_tick(&world).map(|(x, _)| x), [0; 4]);
    }

    #[test]
    fn nothing_moves_between_two_snapshots_with_a_pause_or_a_turn_of_the_game_clock_in_between() {
        use dotaoss_proto::{PauseView, Ticks};
        let paused = four_ticks_apart(|earlier, _| {
            earlier.pause = Some(PauseView {
                paused_by: None,
                resume_countdown: Ticks::ZERO,
                unpause_lock: Ticks::ZERO,
            });
            earlier.clock.paused = true;
        });
        assert_eq!(after_each_tick(&paused), [(0, 333_333); 4]);
        let turned = four_ticks_apart(|_, later| {
            later.clock.game += 900;
        });
        assert_eq!(after_each_tick(&turned), [(0, 333_333); 4]);
    }

    #[test]
    fn rejected_ingest_preserves_prior_world_transactionally() {
        let start = Start {
            match_id: 1,
            map: dotaoss_core::DOTA_ID,
            preset: dotaoss_proto::RulePreset::Default,
            objectives: dotaoss_proto::ObjectiveSet::ALL,
            rate: TickRate::new(20).unwrap(),
            perspective: Perspective::Team(Team::Radiant),
            pregame: 100,
            timeline: Timeline::Arrival,
        };
        let mut world = World::start(&start, at_ms(0));
        let allowed = Perspectives::RADIANT;
        let v5 = WorldView {
            tick: Tick::new(5),
            viewer: Some(Team::Radiant),
            ..WorldView::default()
        };
        world
            .ingest(at_ms(0), Arc::new(v5), &[], None, allowed, |_| {})
            .unwrap();
        let v6_spec = WorldView {
            tick: Tick::new(6),
            viewer: None,
            ..WorldView::default()
        };
        assert_eq!(
            world.ingest(at_ms(50), Arc::new(v6_spec), &[], None, allowed, |_| {}),
            Err(WorldError::WrongViewer)
        );
        let mut v7_bad = WorldView {
            tick: Tick::new(7),
            viewer: Some(Team::Radiant),
            ..WorldView::default()
        };
        v7_bad.skipped_ticks.push(SkippedTick {
            tick: Tick::new(5),
            events: vec![],
        });
        assert_eq!(
            world.ingest(at_ms(100), Arc::new(v7_bad), &[], None, allowed, |_| {}),
            Err(WorldError::OutOfOrder)
        );
        assert_eq!(world.sample(at_ms(100)).unwrap().header().tick, 5);
    }

    #[test]
    fn live_spectator_viewer_transition_updates_scope_and_bumps_epoch() {
        let start = Start {
            match_id: 7,
            map: dotaoss_core::DOTA_ID,
            preset: dotaoss_proto::RulePreset::Default,
            objectives: dotaoss_proto::ObjectiveSet::ALL,
            rate: TickRate::new(20).unwrap(),
            perspective: Perspective::Spectator,
            pregame: 0,
            timeline: Timeline::Arrival,
        };
        let mut world = World::start(&start, at_ms(0));
        let v1 = WorldView {
            tick: Tick::new(1),
            viewer: None,
            ..WorldView::default()
        };
        world
            .ingest(at_ms(0), Arc::new(v1), &[], None, Perspectives::ALL, |_| {})
            .unwrap();
        assert_eq!(world.perspective(), Perspective::Spectator);
        assert_eq!(world.epoch(), 0);
        let v2 = WorldView {
            tick: Tick::new(2),
            viewer: Some(Team::Dire),
            ..WorldView::default()
        };
        world
            .ingest(
                at_ms(50),
                Arc::new(v2),
                &[],
                None,
                Perspectives::ALL,
                |_| {},
            )
            .unwrap();
        assert_eq!(world.perspective(), Perspective::Team(Team::Dire));
        assert_eq!(world.epoch(), 1);
        assert_eq!(world.sample(at_ms(50)).unwrap().header().epoch, 1);
    }

    /// He can have taken others meanwhile, and nobody tells of those.
    #[test]
    fn the_orbs_that_a_hero_had_are_not_known_after_another_connection_came_in_between() {
        use dotaoss_core::heroes::invoker::ORBS;
        let start = Start {
            match_id: 1,
            map: dotaoss_core::DOTA_ID,
            preset: dotaoss_proto::RulePreset::Default,
            objectives: dotaoss_proto::ObjectiveSet::ALL,
            rate: TickRate::new(30).unwrap(),
            perspective: Perspective::Team(Team::Radiant),
            pregame: 0,
            timeline: Timeline::Arrival,
        };
        let hero = EntityId::new(1, 1);
        let mut world = World::start(&start, at_ms(0));
        let tell = |world: &mut World, tick, orbs: &[dotaoss_proto::AbilityId]| {
            let view = WorldView {
                tick: Tick::new(tick),
                viewer: Some(Team::Radiant),
                units: vec![orb_bearer(hero, &ORBS)],
                ..WorldView::default()
            };
            let casts: Vec<_> = orbs.iter().map(|&orb| orb_cast(hero, orb)).collect();
            let at = at_ms(u64::from(tick) * 40);
            let view = Arc::new(view);
            let told = world.ingest(at, view, &casts, None, Perspectives::RADIANT, |_| {});
            told.unwrap();
            world.orbs.around(hero).to_vec()
        };
        assert_eq!(tell(&mut world, 1, &ORBS), ORBS);
        world.reconnect();
        world.go_on();
        assert_eq!(tell(&mut world, 2, &[]), ORBS, "nothing was missed");
        world.reconnect();
        assert_eq!(world.orbs.around(hero), ORBS, "what was last seen stands");
        assert_eq!(tell(&mut world, 9, &[]), []);
        assert_eq!(tell(&mut world, 10, &ORBS[..1]), ORBS[..1]);
    }

    #[test]
    fn courier_lookup_works_in_spectator_and_team_perspectives() {
        use dotaoss_proto::{HeroId, UnitKind};
        let courier_id = EntityId::new(42, 1);
        let make_view = |viewer: Option<Team>| WorldView {
            tick: Tick::new(10),
            viewer,
            players: vec![test_player(
                SlotId::of::<0>(),
                Team::Radiant,
                HeroId(0),
                None,
            )],
            units: vec![test_unit(
                courier_id,
                UnitKind::Courier,
                Team::Radiant,
                None,
                SlotId::of::<0>(),
                vec![],
                vec![],
            )],
            ..WorldView::default()
        };
        for (perspective, allowed, viewer) in [
            (
                Perspective::Team(Team::Radiant),
                Perspectives::RADIANT,
                Some(Team::Radiant),
            ),
            (Perspective::Spectator, Perspectives::ALL, None),
        ] {
            let start = Start {
                match_id: 9,
                map: dotaoss_core::DOTA_ID,
                preset: dotaoss_proto::RulePreset::Default,
                objectives: dotaoss_proto::ObjectiveSet::ALL,
                rate: TickRate::new(20).unwrap(),
                perspective,
                pregame: 0,
                timeline: Timeline::Arrival,
            };
            let mut world = World::start(&start, at_ms(0));
            world
                .ingest(
                    at_ms(0),
                    Arc::new(make_view(viewer)),
                    &[],
                    None,
                    allowed,
                    |_| {},
                )
                .unwrap();
            let frame = world.sample(at_ms(0)).unwrap();
            let courier = frame
                .courier(SlotId::of::<0>())
                .expect("courier must resolve in both Radiant and Spectator views");
            assert_eq!(courier.observation().id, courier_id);
        }
    }

    #[test]
    fn an_unseen_tormentor_is_marked_grey_until_it_comes_and_red_like_roshan_from_then_on() {
        let start = Start {
            match_id: 11,
            map: dotaoss_core::DOTA_ID,
            preset: dotaoss_proto::RulePreset::Default,
            objectives: dotaoss_proto::ObjectiveSet::ALL,
            rate: TickRate::DOTA,
            perspective: Perspective::Spectator,
            pregame: 0,
            timeline: Timeline::Arrival,
        };
        let mut world = World::start(&start, at_ms(0));
        let mut marks = |seconds: u32| {
            let ms = u64::from(seconds) * 1000;
            let tick = seconds * u32::from(TickRate::DOTA.per_second());
            let view = WorldView {
                tick: Tick::new(tick),
                clock: dotaoss_proto::MatchClock {
                    game: tick as i32,
                    day: dotaoss_proto::Ticks::new(tick),
                    ..dotaoss_proto::MatchClock::default()
                },
                viewer: None,
                ..WorldView::default()
            };
            let view = Arc::new(view);
            let all = Perspectives::ALL;
            world
                .ingest(at_ms(ms), view, &[], None, all, |_| {})
                .unwrap();
            let frame = world.sample(at_ms(ms + 1_000)).unwrap();
            let bosses = crate::ui::minimap::unseen_bosses(&frame).into_iter();
            bosses
                .map(|(kind, _, tint)| (kind, tint))
                .collect::<Vec<_>>()
        };
        let [red, grey] = gemdota_assets::constants::MINIMAP_BOSS_RGBA;
        assert_ne!(red, grey);
        let of = |tint| {
            use dotaoss_proto::UnitKind;
            [(UnitKind::Roshan, red), (UnitKind::Tormentor, tint)]
        };
        let comes = dotaoss_core::TORMENTOR_SPAWN.millis() / 1000;
        assert_eq!(marks(comes - 5), of(grey));
        assert_eq!(marks(comes + 5), of(red));
    }

    #[test]
    fn boss_timers_track_roshan_lair_and_tormentor_transitions() {
        use dotaoss_proto::ObjectiveKind;
        use gemdota_ui::hud::{RoshanStatus, TormentorSide, TormentorStatus};

        let hz = 20u16;
        let rate = TickRate::new(hz).unwrap();
        let pregame = 60 * u32::from(hz);
        let start = Start {
            match_id: 11,
            map: dotaoss_core::DOTA_ID,
            preset: dotaoss_proto::RulePreset::Default,
            objectives: dotaoss_proto::ObjectiveSet::ALL,
            rate,
            perspective: Perspective::Spectator,
            pregame,
            timeline: Timeline::Arrival,
        };
        let mut world = World::start(&start, at_ms(0));
        let push = |world: &mut World, tick: u32, events: &[EventKind]| {
            let ms = u64::from(tick) * 1000 / u64::from(hz);
            let view = WorldView {
                tick: Tick::new(tick),
                clock: dotaoss_proto::MatchClock {
                    game: tick as i32 - pregame as i32,
                    day: dotaoss_proto::Ticks::new(tick),
                    ..dotaoss_proto::MatchClock::default()
                },
                viewer: None,
                ..WorldView::default()
            };
            world
                .ingest(
                    at_ms(ms),
                    Arc::new(view),
                    events,
                    None,
                    Perspectives::ALL,
                    |_| {},
                )
                .unwrap();
            let frame = world.sample(at_ms(ms + 1_000)).unwrap();
            crate::ui::controls::compute_boss_timers(&frame)
        };

        // Pre-15:00 game clock (daytime): Roshan Alive, Tormentor NotSpawned on day side.
        let t_early = pregame + 120 * u32::from(hz);
        let b0 = push(&mut world, t_early, &[]);
        assert_eq!(b0.roshan.unwrap().status, RoshanStatus::Alive);
        let t0 = b0.tormentor.unwrap();
        assert_eq!(t0.status, TormentorStatus::NotSpawned);
        assert!(matches!(
            t0.side,
            Some(TormentorSide::Top | TormentorSide::Bottom)
        ));

        // Roshan falls -> transitions BaseTimer -> VariableTimer -> Alive per ROSHAN_LAIR bounds.
        let [base_s, late_s] = dotaoss_core::ROSHAN_LAIR.respawn_bounds(1);
        let fall_tick = t_early + 10;
        let b1 = push(
            &mut world,
            fall_tick,
            &[EventKind::BossFell {
                objective: ObjectiveKind::Roshan,
                team: Some(Team::Radiant),
                killer: None,
            }],
        );
        assert_eq!(b1.roshan.unwrap().status, RoshanStatus::BaseTimer);
        assert!(b1.roshan.unwrap().exact_seconds.is_some());

        let mid_var = fall_tick + (base_s + 30) * u32::from(hz);
        let b2 = push(&mut world, mid_var, &[]);
        assert_eq!(b2.roshan.unwrap().status, RoshanStatus::VariableTimer);

        let after_late = fall_tick + (late_s + 5) * u32::from(hz);
        let b3 = push(&mut world, after_late, &[]);
        assert_eq!(b3.roshan.unwrap().status, RoshanStatus::Alive);

        // Post-15:00: Tormentor is Alive; after falling, Respawning until TORMENTOR_RESPAWN elapses.
        let spawn_ticks =
            ((u64::from(dotaoss_core::TORMENTOR_SPAWN.millis()) * u64::from(hz)) / 1000) as u32;
        let t_post = (pregame + spawn_ticks + 100).max(after_late + 10);
        let b4 = push(&mut world, t_post, &[]);
        assert_eq!(b4.tormentor.unwrap().status, TormentorStatus::Alive);

        let b5 = push(
            &mut world,
            t_post + 20,
            &[EventKind::BossFell {
                objective: ObjectiveKind::Tormentor,
                team: Some(Team::Dire),
                killer: None,
            }],
        );
        assert_eq!(b5.tormentor.unwrap().status, TormentorStatus::Respawning);

        // Hero Demo shows both Roshan and Tormentor HUD widgets right of the minimap (Tormentor starts NotSpawned).
        let demo_start = Start {
            map: dotaoss_core::DEMO_ID,
            ..start
        };
        let mut demo_world = World::start(&demo_start, at_ms(0));
        let b_demo = push(&mut demo_world, 10, &[]);
        assert!(b_demo.roshan.is_some());
        assert_eq!(
            b_demo.tormentor.expect("demo tormentor timer").status,
            TormentorStatus::NotSpawned
        );
    }

    /// Whoever was not there when Roshan fell is told of it by every view.
    #[test]
    fn whoever_comes_back_knows_when_roshan_fell_and_whether_he_is_back() {
        use dotaoss_proto::{LairView, SeenBy, UnitKind};
        use gemdota_ui::hud::RoshanStatus::{Alive, BaseTimer, VariableTimer};
        let hz = 30;
        let [base, late] = dotaoss_core::ROSHAN_LAIR.respawn_bounds(2);
        let viewer = Some(Team::Radiant);
        let start = Start {
            match_id: 13,
            map: dotaoss_core::DOTA_ID,
            preset: dotaoss_proto::RulePreset::Default,
            objectives: dotaoss_proto::ObjectiveSet::ALL,
            rate: TickRate::new(30).unwrap(),
            perspective: Perspective::Team(Team::Radiant),
            pregame: 0,
            timeline: Timeline::Arrival,
        };
        let fell = 1_000 * hz;
        let tell = |world: &mut World, seconds: u32, fell_at: Option<u32>, radiant: bool| {
            let tick = fell + seconds * hz;
            let lair = LairView {
                objective: dotaoss_proto::ObjectiveKind::Roshan,
                lair: 0,
                fell_at: fell_at.map(Tick::new),
                alive_known_by: SeenBy {
                    radiant,
                    dire: false,
                },
                falls: 2,
                predicted_respawn_at: None,
            };
            let view = WorldView {
                tick: Tick::new(tick),
                clock: dotaoss_proto::MatchClock {
                    game: tick as i32,
                    day: dotaoss_proto::Ticks::new(tick),
                    ..dotaoss_proto::MatchClock::default()
                },
                viewer,
                lairs: vec![lair],
                ..WorldView::default()
            };
            let at = at_ms(u64::from(tick) * 1_000 / u64::from(hz));
            let told = world.ingest(at, Arc::new(view), &[], None, Perspectives::RADIANT, |_| {});
            told.unwrap();
            let frame = world
                .sample(at_ms(u64::from(tick) * 1_000 / u64::from(hz) + 1_000))
                .unwrap();
            let timer = crate::ui::controls::compute_boss_timers(&frame).roshan;
            let marks = crate::ui::minimap::unseen_bosses(&frame);
            let is_marked = marks.iter().any(|(kind, ..)| *kind == UnitKind::Roshan);
            let timer = timer.unwrap();
            (timer.status, timer.seconds.map(u32::from), is_marked)
        };
        // As another process, which has seen nothing.
        let mut world = World::start(&start, at_ms(0));
        let first = tell(&mut world, 10, Some(fell), false);
        assert_eq!(first, (BaseTimer, Some(base - 10), false));
        // The same client after a gap in which he fell.
        let mut world = World::start(&start, at_ms(0));
        assert_eq!(tell(&mut world, 0, None, true), (Alive, None, true));
        world.reconnect();
        let after = tell(&mut world, 10, Some(fell), false);
        assert_eq!(after, (BaseTimer, Some(base - 10), false));
        let later = tell(&mut world, base + 5, Some(fell), false);
        assert_eq!(later, (VariableTimer, Some(late - base - 5), false));
        // Somebody of the side has seen him since, and does not any more.
        let seen = tell(&mut world, base + 6, Some(fell), true);
        assert_eq!(seen, (Alive, None, true));
    }

    fn test_player(
        slot: SlotId,
        team: Team,
        hero: dotaoss_proto::HeroId,
        unit: Option<EntityId>,
    ) -> dotaoss_proto::PlayerView {
        dotaoss_proto::PlayerView {
            slot,
            team,
            hero,
            unit,
            level: 6,
            kills: 1,
            deaths: 0,
            assists: 0,
            respawn_left: dotaoss_proto::Ticks::ZERO,
            seen_at: None,
            bought_back_at: None,
            abandoned: false,
            connected: true,
            own: Some(dotaoss_proto::OwnPlayerView {
                xp: 2000,
                gold: 2500,
                buyback: dotaoss_proto::BuybackView {
                    ready_at: Tick::ZERO,
                    respawn_penalty: dotaoss_proto::Ticks::ZERO,
                },
                ..dotaoss_proto::OwnPlayerView::default()
            }),
        }
    }

    pub(super) fn test_unit(
        id: EntityId,
        kind: dotaoss_proto::UnitKind,
        team: Team,
        hero: Option<dotaoss_proto::HeroId>,
        owner: SlotId,
        abilities: Vec<dotaoss_proto::AbilityView>,
        items: Vec<Option<dotaoss_proto::ItemView>>,
    ) -> dotaoss_proto::UnitView {
        use dotaoss_proto::{ActivityView, Angle, Attributes, Fixed, StatusFlags, Vec2};
        dotaoss_proto::UnitView {
            id,
            kind,
            team,
            pos: Vec2::ZERO,
            facing: Angle::default(),
            hp: 700,
            max_hp: 1000,
            mana: 250,
            max_mana: 400,
            move_speed: Fixed::ZERO,
            attack_damage: 60,
            attack_range: Fixed::ZERO,
            attack_time: dotaoss_proto::GameSpan::ZERO,
            attack_point: dotaoss_proto::GameSpan::ZERO,
            attack_speed: Fixed::from_int(100),
            armor: Fixed::ZERO,
            magic_resist: Fixed::ZERO,
            collision: Fixed::ZERO,
            bound: Fixed::ZERO,
            statuses: StatusFlags::default(),
            attributes: Attributes::ZERO,
            primary: None,
            hero,
            owner: Some(owner),
            level: 6,
            abilities,
            items,
            effects: Vec::new(),
            attack_damage_min: 55,
            attack_damage_max: 65,
            hp_regen: Fixed::ZERO,
            mana_regen: Fixed::ZERO,
            town_portal: None,
            neutral_creep: None,
            status_resist: Fixed::ZERO,
            evasion: Fixed::ZERO,
            seen_by: None,
            hit_health: None,
            vision_grant: None,
            gathering: None,
            lit_for: None,
            forced: None,
            creep_tier: None,
            action: None,
            neutral: None,
            is_illusion: false,
            barriers: Vec::new(),
            activity: ActivityView::default(),
            summoned_by: None,
            host: None,
            template: None,
            objective_ready: None,
            look: 0,
            upgrades: dotaoss_proto::UnitUpgrades::default(),
            own: None,
        }
    }

    fn test_ability(id: dotaoss_proto::AbilityId, level: u8) -> dotaoss_proto::AbilityView {
        dotaoss_proto::AbilityView {
            id,
            level: Some(level),
            max_level: 3,
            aim: dotaoss_proto::Aim::Own,
            passive: false,
            on: false,
            own: Some(dotaoss_proto::OwnAbilityView {
                mana_cost: 100,
                range: Some(400),
                enabled: true,
                ..dotaoss_proto::OwnAbilityView::default()
            }),
        }
    }

    #[test]
    fn roshan_pit_and_aegis_holder_follow_dotaoss_schedule() {
        use dotaoss_proto::{ItemId, ItemView};
        use gemdota_ui::hud::{RoshanPit, RoshanStatus};

        let hz = 30u32;
        let rate = TickRate::new(30).unwrap();
        let pregame = 90 * hz;
        let start = Start {
            match_id: 12,
            map: dotaoss_core::DOTA_ID,
            preset: dotaoss_proto::RulePreset::Default,
            objectives: dotaoss_proto::ObjectiveSet::ALL,
            rate,
            perspective: Perspective::Spectator,
            pregame,
            timeline: Timeline::Arrival,
        };
        let mut world = World::start(&start, at_ms(0));
        let mut push = |tick: u32, units: Vec<dotaoss_proto::UnitView>| {
            let ms = u64::from(tick) * 1000 / u64::from(hz);
            let view = WorldView {
                tick: Tick::new(tick),
                clock: dotaoss_proto::MatchClock {
                    game: tick as i32 - pregame as i32,
                    day: dotaoss_proto::Ticks::new(tick),
                    ..dotaoss_proto::MatchClock::default()
                },
                viewer: None,
                units,
                ..WorldView::default()
            };
            world
                .ingest(
                    at_ms(ms),
                    Arc::new(view),
                    &[],
                    None,
                    Perspectives::ALL,
                    |_| {},
                )
                .unwrap();
            let frame = world.sample(at_ms(ms + 1_000)).unwrap();
            crate::ui::controls::compute_boss_timers(&frame)
                .roshan
                .expect("Roshan timer on standard map")
        };

        // Day before 15:00 (2:00): top-left pit.
        let r_early_day = push(pregame + 2 * 60 * hz, vec![]);
        assert_eq!(r_early_day.pit, RoshanPit::Top);
        assert_eq!(r_early_day.aegis_holder, None);

        // Night before 15:00 (7:00): still top-left pit until 15:00.
        let r_early_night = push(pregame + 7 * 60 * hz, vec![]);
        assert_eq!(r_early_night.pit, RoshanPit::Top);

        // Night after 15:00 (16:00): bottom-right pit.
        let r_late_night = push(pregame + 16 * 60 * hz, vec![]);
        assert_eq!(r_late_night.pit, RoshanPit::Bottom);

        // Day after 15:00 (21:00): back to top-left pit, plus Aegis holder binding.
        let holder_def = &dotaoss_core::HEROES[0];
        let aegis = ItemView {
            id: ItemId::AEGIS,
            charges: None,
            mode: None,
            aim: None,
            owner: SlotId::of::<0>(),
            dispenser: None,
            rune: None,
            expires_in: Some(dotaoss_proto::Ticks::new(300 * hz)),
            level: 1,
            on: None,
            own: Some(dotaoss_proto::OwnItemView::default()),
        };
        let carrier = test_unit(
            EntityId::new(1, 1),
            dotaoss_proto::UnitKind::Hero,
            Team::Radiant,
            Some(holder_def.id),
            SlotId::of::<0>(),
            vec![],
            vec![Some(aegis)],
        );
        let r_late_day = push(pregame + 21 * 60 * hz, vec![carrier]);
        assert_eq!(r_late_day.pit, RoshanPit::Top);
        assert_eq!(r_late_day.status, RoshanStatus::AegisHeld);
        assert_eq!(r_late_day.aegis_holder, Some(holder_def.key));
    }

    #[test]
    fn topbar_scoreboard_fow_hides_enemy_stats_for_team_and_exposes_for_spectator() {
        use gemdota_ui::hud::UltStatus;

        let mut with_ult = dotaoss_core::HEROES.iter().filter_map(|h| {
            let ult = h
                .abilities
                .iter()
                .copied()
                .find(|&id| dotaoss_core::ability_def(id).is_some_and(|d| d.ultimate))?;
            Some((h, ult))
        });
        let (rad_def, rad_ult) = with_ult.next().expect("first hero with ultimate");
        let (dire_def, dire_ult) = with_ult.next().expect("second hero with ultimate");

        let rad_id = EntityId::new(1, 1);
        let dire_id = EntityId::new(2, 1);
        let make_view = |viewer: Option<Team>| WorldView {
            tick: Tick::new(120),
            viewer,
            players: vec![
                test_player(SlotId::of::<0>(), Team::Radiant, rad_def.id, Some(rad_id)),
                test_player(SlotId::of::<1>(), Team::Dire, dire_def.id, Some(dire_id)),
            ],
            units: vec![
                test_unit(
                    rad_id,
                    dotaoss_proto::UnitKind::Hero,
                    Team::Radiant,
                    Some(rad_def.id),
                    SlotId::of::<0>(),
                    vec![test_ability(rad_ult, 1)],
                    vec![],
                ),
                test_unit(
                    dire_id,
                    dotaoss_proto::UnitKind::Hero,
                    Team::Dire,
                    Some(dire_def.id),
                    SlotId::of::<1>(),
                    vec![test_ability(dire_ult, 1)],
                    vec![],
                ),
            ],
            ..WorldView::default()
        };

        // Team perspective: Radiant ally populated; Dire enemy completely stripped regardless of raw fields.
        let rad_start = Start {
            match_id: 13,
            map: dotaoss_core::DOTA_ID,
            preset: dotaoss_proto::RulePreset::Default,
            objectives: dotaoss_proto::ObjectiveSet::ALL,
            rate: TickRate::new(30).unwrap(),
            perspective: Perspective::Team(Team::Radiant),
            pregame: 0,
            timeline: Timeline::Arrival,
        };
        let mut rad_world = World::start(&rad_start, at_ms(0));
        rad_world
            .ingest(
                at_ms(0),
                Arc::new(make_view(Some(Team::Radiant))),
                &[],
                None,
                Perspectives::RADIANT,
                |_| {},
            )
            .unwrap();
        let rad_top = crate::ui::scoreboard(&rad_world.sample(at_ms(0)).unwrap()).unwrap();
        assert!(!rad_top.radiant[0].enemy);
        assert!(rad_top.radiant[0].health.is_some());
        assert!(rad_top.radiant[0].mana.is_some());
        assert_eq!(rad_top.radiant[0].ult, UltStatus::Ready);
        assert!(rad_top.radiant[0].buyback_ready);

        assert!(rad_top.dire[0].enemy);
        assert_eq!(rad_top.dire[0].health, None);
        assert_eq!(rad_top.dire[0].mana, None);
        assert_eq!(rad_top.dire[0].ult, UltStatus::Unlearned);
        assert!(!rad_top.dire[0].buyback_ready);

        // Spectator perspective: both sides populated.
        let spec_start = Start {
            perspective: Perspective::Spectator,
            ..rad_start
        };
        let mut spec_world = World::start(&spec_start, at_ms(0));
        spec_world
            .ingest(
                at_ms(0),
                Arc::new(make_view(None)),
                &[],
                None,
                Perspectives::ALL,
                |_| {},
            )
            .unwrap();
        let spec_top = crate::ui::scoreboard(&spec_world.sample(at_ms(0)).unwrap()).unwrap();
        for slot in [&spec_top.radiant[0], &spec_top.dire[0]] {
            assert!(!slot.enemy);
            assert!(slot.health.is_some());
            assert!(slot.mana.is_some());
            assert_eq!(slot.ult, UltStatus::Ready);
            assert!(slot.buyback_ready);
        }
    }

    #[test]
    fn ultimate_lookup_uses_ultimate_flag_only_without_positional_fallback() {
        let (basic, ult) =
            dotaoss_core::HEROES
                .iter()
                .find_map(|h| {
                    let basic =
                        h.abilities.iter().copied().find(|&id| {
                            dotaoss_core::ability_def(id).is_some_and(|d| !d.ultimate)
                        })?;
                    let ult =
                        h.abilities.iter().copied().find(|&id| {
                            dotaoss_core::ability_def(id).is_some_and(|d| d.ultimate)
                        })?;
                    Some((basic, ult))
                })
                .expect("hero with basic and ultimate abilities");
        assert_eq!(crate::ui::ultimate(&[test_ability(basic, 2)]), None);
        let mixed = [test_ability(ult, 1), test_ability(basic, 4)];
        assert_eq!(crate::ui::ultimate(&mixed).map(|a| a.id), Some(ult));
    }

    #[test]
    fn visual_lift_table_errors_with_file_and_line_on_malformed_rows() {
        let sample_key = gemdota_assets::tsv::rows(VISUAL_LIFT_TABLE)
            .next()
            .expect("visual lift row")
            .cols[0];
        let bad_height = alloc::format!("# comment\n{sample_key}\tbad\tarc\n");
        let err =
            parse_visual_lifts_from(&bad_height).expect_err("non-numeric lift height must error");
        assert_eq!(err.file, "visual_lift.tsv");
        assert_eq!(err.line, 2);
        assert!(
            alloc::format!("{err}").contains("visual_lift.tsv:2:"),
            "{err}"
        );

        let bad_profile_input = alloc::format!("{sample_key}\t187\tbad_profile\n");
        let bad_profile = parse_visual_lifts_from(&bad_profile_input)
            .expect_err("unknown lift profile must error");
        assert_eq!(bad_profile.line, 1);
    }

    #[test]
    fn seat_of_and_bodies_of_match_enemy_by_owner_and_reject_ambiguous_or_non_hero_bodies() {
        let rad_slot = SlotId::of::<0>();
        let dire_slot = SlotId::of::<1>();
        let rad_hero = dotaoss_core::HEROES[0].id;
        let dire_hero = dotaoss_core::HEROES[1].id;
        let other_hero = dotaoss_core::HEROES[2].id;

        let own_real_id = EntityId::new(10, 1);
        let own_ill_id = EntityId::new(11, 1);
        let enemy_a_id = EntityId::new(20, 1);
        let enemy_b_id = EntityId::new(21, 1);
        let enemy_summon_id = EntityId::new(22, 1);
        let enemy_wrong_hero_id = EntityId::new(23, 1);

        let own_real = test_unit(
            own_real_id,
            dotaoss_proto::UnitKind::Hero,
            Team::Radiant,
            Some(rad_hero),
            rad_slot,
            vec![],
            vec![],
        );
        let mut own_ill = test_unit(
            own_ill_id,
            dotaoss_proto::UnitKind::Hero,
            Team::Radiant,
            Some(rad_hero),
            rad_slot,
            vec![],
            vec![],
        );
        own_ill.is_illusion = true;

        let enemy_a = test_unit(
            enemy_a_id,
            dotaoss_proto::UnitKind::Hero,
            Team::Dire,
            Some(dire_hero),
            dire_slot,
            vec![],
            vec![],
        );
        let enemy_b = test_unit(
            enemy_b_id,
            dotaoss_proto::UnitKind::Hero,
            Team::Dire,
            Some(dire_hero),
            dire_slot,
            vec![],
            vec![],
        );
        let enemy_summon = test_unit(
            enemy_summon_id,
            dotaoss_proto::UnitKind::Summon,
            Team::Dire,
            None,
            dire_slot,
            vec![],
            vec![],
        );
        let enemy_wrong_hero = test_unit(
            enemy_wrong_hero_id,
            dotaoss_proto::UnitKind::Hero,
            Team::Dire,
            Some(other_hero),
            dire_slot,
            vec![],
            vec![],
        );

        let players = vec![
            test_player(rad_slot, Team::Radiant, rad_hero, Some(own_real_id)),
            test_player(dire_slot, Team::Dire, dire_hero, None),
        ];

        // Single visible enemy hero alongside its summon and a mismatched hero under the same owner.
        let single_view = WorldView {
            viewer: Some(Team::Radiant),
            players: players.clone(),
            units: vec![
                own_real.clone(),
                own_ill.clone(),
                enemy_a.clone(),
                enemy_summon.clone(),
                enemy_wrong_hero.clone(),
            ],
            ..WorldView::default()
        };
        assert_eq!(
            seat_of(&single_view, &own_real).map(|p| p.slot),
            Some(rad_slot)
        );
        assert_eq!(seat_of(&single_view, &own_ill), None);
        assert_eq!(
            seat_of(&single_view, &enemy_a).map(|p| p.slot),
            Some(dire_slot)
        );
        assert_eq!(seat_of(&single_view, &enemy_summon), None);
        assert_eq!(seat_of(&single_view, &enemy_wrong_hero), None);
        assert_eq!(
            bodies_of(&single_view, rad_slot)
                .map(|u| u.id)
                .collect::<Vec<_>>(),
            vec![own_real_id]
        );
        assert_eq!(
            bodies_of(&single_view, dire_slot)
                .map(|u| u.id)
                .collect::<Vec<_>>(),
            vec![enemy_a_id]
        );
        assert_eq!(
            only_body(&single_view, dire_slot).map(|u| u.id),
            Some(enemy_a_id)
        );

        // Enemy with two indistinguishable hero bodies: bodies_of yields both, only_body takes none.
        let multi_view = WorldView {
            viewer: Some(Team::Radiant),
            players,
            units: vec![own_real, own_ill, enemy_a, enemy_b],
            ..WorldView::default()
        };
        assert_eq!(
            bodies_of(&multi_view, dire_slot)
                .map(|u| u.id)
                .collect::<Vec<_>>(),
            vec![enemy_a_id, enemy_b_id]
        );
        assert_eq!(only_body(&multi_view, dire_slot), None);
        assert_eq!(
            only_body(&multi_view, rad_slot).map(|u| u.id),
            Some(own_real_id)
        );

        // Dead enemy hero with a lingering illusion body: respawn_left > 0 proves no living hero body exists.
        let mut dead_dire = test_player(dire_slot, Team::Dire, dire_hero, None);
        dead_dire.respawn_left = dotaoss_proto::Ticks::new(300);
        let dead_view = WorldView {
            viewer: Some(Team::Radiant),
            players: vec![
                test_player(rad_slot, Team::Radiant, rad_hero, Some(own_real_id)),
                dead_dire,
            ],
            units: vec![test_unit(
                enemy_a_id,
                dotaoss_proto::UnitKind::Hero,
                Team::Dire,
                Some(dire_hero),
                dire_slot,
                vec![],
                vec![],
            )],
            ..WorldView::default()
        };
        assert_eq!(seat_of(&dead_view, &dead_view.units[0]), None);
        assert_eq!(bodies_of(&dead_view, dire_slot).count(), 0);
        assert_eq!(only_body(&dead_view, dire_slot), None);
    }
}
