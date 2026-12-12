//! A live history for one point of view. The session admits records and the
//! engine keeps their presentation horizon, including the older discrete state.
use crate::api::{Instant, Live, Tick, TickRate, TimingError};
use alloc::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    sync::Arc,
};
use bota_proto::{EntityId, EventKind, Team, UnitView, WorldView};
use gemdota2_gpu_types::{FrameHeader, InstanceKey, Transform};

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
    tick: Tick,
    view: Option<&'a WorldView>,
    events: &'a [EventKind],
}

impl<'a> TickContext<'a> {
    pub fn tick(&self) -> Tick {
        self.tick
    }
    pub fn view(&self) -> Option<&'a WorldView> {
        self.view
    }
    pub fn facts(&self) -> impl Iterator<Item = Fact<'a>> {
        let tick = self.tick;
        self.events
            .iter()
            .enumerate()
            .map(move |(ordinal, event)| Fact {
                tick,
                ordinal: ordinal as u32,
                event,
            })
    }
}

pub struct Fact<'a> {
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

struct Record {
    sequence: u64,
    view: Arc<WorldView>,
    jumps: BTreeSet<EntityId>,
}

pub struct World {
    viewer: Team,
    rate: TickRate,
    pregame: u32,
    playout: Live,
    epoch: u64,
    records: VecDeque<Record>,
    visible_since: BTreeMap<EntityId, u32>,
}

impl World {
    pub fn new(rate: TickRate, viewer: Team, pregame: u32) -> Self {
        // Three seconds of catch-up, maximum delay and one second of late input.
        let history = usize::from(rate.hz()) * 5 + 2;
        Self {
            viewer,
            rate,
            pregame,
            playout: Live::new(rate),
            epoch: 0,
            records: VecDeque::with_capacity(history),
            visible_since: BTreeMap::new(),
        }
    }

    pub fn rate(&self) -> TickRate {
        self.rate
    }

    fn reset(&mut self) -> Result<(), WorldError> {
        self.epoch = self.epoch.checked_add(1).ok_or(WorldError::Limit)?;
        self.records.clear();
        self.visible_since.clear();
        Ok(())
    }

    pub fn reconnect(&mut self) -> Result<(), WorldError> {
        self.reset()?;
        self.playout.reconnect();
        Ok(())
    }

    fn validate(&self, view: &WorldView, events: &[EventKind]) -> Result<(), WorldError> {
        use bota_proto::limits;
        if view.viewer != Some(self.viewer) {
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
        mut on_tick: impl FnMut(TickContext<'_>),
    ) -> Result<(), WorldError> {
        self.validate(&view, events)?;
        let tick = Tick::from_record(view.tick);
        if self.playout.arrive(at, tick).map_err(WorldError::Timing)? {
            self.reset()?;
        }
        for skipped in &view.skipped_ticks {
            on_tick(TickContext {
                tick: Tick::from_record(skipped.tick),
                view: None,
                events: &skipped.events,
            });
        }
        on_tick(TickContext {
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
            sequence,
            view,
            jumps,
        });
        Ok(())
    }

    pub fn sample(&self, at: Instant) -> Result<WorldFrame<'_>, WorldError> {
        let time = self.playout.sample(at).map_err(WorldError::Timing)?;
        let index = self
            .records
            .partition_point(|record| record.view.tick <= time.tick().index())
            .saturating_sub(1);
        let earlier = self
            .records
            .get(index)
            .ok_or(WorldError::Timing(TimingError::NoBaseline))?;
        let view = &earlier.view;
        let next = self.records.get(index + 1).filter(|next| {
            view.tick == time.tick().index()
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
            epoch: self.epoch,
            sequence: earlier.sequence,
            tick: view.tick,
            fraction,
        };
        Ok(WorldFrame {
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
    header: FrameHeader,
    game_time: GameTime,
    earlier: &'a WorldView,
    next: Option<&'a Record>,
    visible_since: &'a BTreeMap<EntityId, u32>,
}

impl<'a> WorldFrame<'a> {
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
        let start = Transform {
            xy: [unit.pos.x.raw, unit.pos.y.raw],
            facing: unit.facing.brads,
        };
        let finish = Transform {
            xy: [end.pos.x.raw, end.pos.y.raw],
            facing: end.facing.brads,
        };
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
        InstanceKey {
            slot: self.unit.id.idx,
            generation: self.unit.id.generation,
        }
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
            epoch: self.header.epoch,
            sequence: self.header.sequence,
            tick: self.header.tick,
        }
    }

    pub fn hero(&self, slot: SlotId) -> Option<UnitSample<'_>> {
        self.unit(self.earlier.player(slot)?.unit?)
    }
}

impl World {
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
        if stamp.epoch != self.epoch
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

    pub fn route(
        &self,
        stamp: Presented,
        slot: SlotId,
        action: Action,
    ) -> Result<RoutedOrder, InputError> {
        let index = self.displayed(stamp)?;
        let observed = &self.records[index].view;
        let hero = observed
            .player(slot)
            .and_then(|p| p.unit)
            .ok_or(InputError::NoHero)?;
        self.confirm_target(stamp, hero)?;
        if let Some(id) = action.target() {
            self.confirm_target(stamp, id)?;
        }

        let ability = match action {
            Action::Learn(s) | Action::Cast(s, _) => Some(usize::from(s.0)),
            _ => None,
        };
        let binding = |view: &WorldView| {
            view.unit(hero)
                .and_then(|unit| unit.abilities.get(ability?))
                .map(|a| a.id)
        };
        let expected = binding(observed);
        if ability.is_some() && expected.is_none() {
            return Err(InputError::InvalidSlot);
        }
        // Until the wire carries a revision, check every retained binding. Even
        // A -> B -> A is a new binding. A skipped record cannot certify one.
        for record in self.records.range(index + 1..) {
            if record.view.player(slot).and_then(|p| p.unit) != Some(hero)
                || (ability.is_some()
                    && (!record.view.skipped_ticks.is_empty() || binding(&record.view) != expected))
            {
                return Err(InputError::ChangedBinding);
            }
        }
        Ok(RoutedOrder {
            seen: stamp.tick,
            order: action.order(),
        })
    }
}
