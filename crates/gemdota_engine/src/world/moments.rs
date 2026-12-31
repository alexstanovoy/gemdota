//! What units have just done and what has just come over them, kept for as long as their bodies show
//! it. A jump in a recording takes in what led up to the tick it goes to, so whoever looks at a moment
//! from there sees the same as who has watched it come.
use alloc::{collections::BTreeMap, vec::Vec};
use dotaoss_proto::{
    ActionPhase, Beat, CooldownView, EffectId, EffectView, EntityId, EventKind, Inflictor,
    TickRate, UnitActionView, UnitView, WorldView,
};
use gemdota_gpu_types::Transform;

/// How long one is kept, in microseconds: no longer than what a jump takes in.
const KEPT_MICROS: i64 = 2_000_000;
/// More than a fight of ten heroes with their summons gives in that time. The oldest give way.
const MAX_MOMENTS: usize = 1_024;

/// What has just happened to a unit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Moment {
    /// Its spell or its item took effect.
    Cast(Inflictor),
    /// It wound up for this, which then took effect. When is the start of that.
    WoundUp(Inflictor),
    /// It gave up winding up for this.
    BrokeOff(Inflictor),
    /// It is done channelling this.
    Channelled(Inflictor),
    /// It is where this has carried or sent it.
    Arrived(Inflictor),
    /// It was brought into being by this.
    Summoned(Inflictor),
    /// This has come over it, and has no clock to tell since when.
    Gained(EffectId),
    /// This has left it.
    Lost(EffectId),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Entry {
    unit: EntityId,
    moment: Moment,
    at: i64,
    /// When it was told.
    told: i64,
}

/// For how long a change of an effect is kept, in microseconds. A body takes half of that to its new
/// size, and sets out from the size at which another change had it.
const CHANGE_KEPT_MICROS: i64 = 5_000_000;
/// More than a fight of ten heroes with their summons gives in that time. The oldest give way.
const MAX_CHANGES: usize = 4_096;

/// How an effect on a unit has changed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EffectChange {
    pub effect: EffectId,
    pub inflictor: Option<Inflictor>,
    pub caster: Option<EntityId>,
    /// How many were held before it and after it, zero for what is not counted. None for one that was
    /// not on the unit.
    pub before: Option<u32>,
    pub after: Option<u32>,
}

impl EffectChange {
    fn between(before: Option<&EffectView>, after: Option<&EffectView>) -> Option<Self> {
        let known = after.or(before)?;
        let held = |worn: Option<&EffectView>| worn.map(|worn| worn.stacks.unwrap_or(0));
        let (before, after) = (held(before), held(after));
        (before != after).then_some(Self {
            effect: known.id,
            inflictor: known.inflictor,
            caster: known.caster,
            before,
            after,
        })
    }
}

#[derive(Clone, Copy, Debug)]
struct Changed {
    unit: EntityId,
    change: EffectChange,
    at: i64,
}

/// A ball rolls for twenty seconds at the most, and all else that is held up may stay there.
const MAX_WAY: usize = 1_024;

/// The first two in the order they came in.
#[derive(Clone, Debug, Default)]
pub(crate) struct Moments {
    acts: Vec<Entry>,
    changes: Vec<Changed>,
    /// Where each unit that is held up over the ground has been since it was all the way up.
    ways: BTreeMap<EntityId, Vec<Transform>>,
}

impl Moments {
    /// What has just happened to `unit` and when, the oldest first.
    pub fn of(&self, unit: EntityId) -> impl Iterator<Item = (Moment, i64)> + '_ {
        let own = self.acts.iter().filter(move |entry| entry.unit == unit);
        own.map(|entry| (entry.moment, entry.at))
    }

    /// How the effects on units have just changed and when, the oldest first.
    pub fn changes(&self) -> impl Iterator<Item = (EntityId, EffectChange, i64)> + '_ {
        let told = self.changes.iter();
        told.map(|told| (told.unit, told.change, told.at))
    }

    /// Where `unit` has been since it was held up all the way over the ground.
    pub fn way(&self, unit: EntityId) -> &[Transform] {
        self.ways.get(&unit).map_or(&[], Vec::as_slice)
    }

    /// Take in where the units are that `is_up` finds held up all the way.
    pub fn follow(&mut self, view: &WorldView, is_up: impl Fn(&UnitView) -> bool) {
        let mut ways = BTreeMap::new();
        for unit in view.units.iter().filter(|unit| is_up(unit)) {
            let mut way = self.ways.remove(&unit.id).unwrap_or_default();
            let xy = [unit.pos.x.raw, unit.pos.y.raw];
            if way.last().is_none_or(|last| last.xy != xy) {
                if way.len() == MAX_WAY {
                    way.drain(..MAX_WAY / 2);
                }
                way.push(Transform {
                    xy,
                    facing: unit.facing.brads,
                });
            }
            ways.insert(unit.id, way);
        }
        self.ways = ways;
    }

    /// Take in the tick at `now` that shows `view`, after the one that showed `before`.
    pub fn record(
        &mut self,
        before: Option<&WorldView>,
        view: &WorldView,
        events: &[EventKind],
        now: i64,
        rate: TickRate,
    ) {
        self.acts
            .retain(|entry| (0..=KEPT_MICROS).contains(&now.saturating_sub(entry.told)));
        self.changes
            .retain(|told| (0..=CHANGE_KEPT_MICROS).contains(&now.saturating_sub(told.at)));
        for event in events {
            if let Some((unit, inflictor)) = took_effect(event) {
                let last = before.and_then(|before| before.unit(unit)?.action);
                if let Some(began) = last.and_then(|last| wound_up(last, inflictor, view, rate)) {
                    let at = now.saturating_sub(began);
                    self.keep(Entry {
                        unit,
                        moment: Moment::WoundUp(inflictor),
                        at,
                        told: now,
                    });
                }
                self.put(unit, Moment::Cast(inflictor), now);
            }
            if let EventKind::PositionDiscontinuity {
                entity,
                inflictor: Some(by),
                ..
            } = *event
            {
                self.put(entity, Moment::Arrived(by), now);
            }
        }
        self.follow_effects(before, view, now, rate);
        let Some(before) = before else {
            return;
        };
        for unit in &view.units {
            match before.unit(unit.id) {
                Some(last) => self.compare(last, unit, events, now),
                None => self.welcome(unit, now),
            }
        }
    }

    fn put(&mut self, unit: EntityId, moment: Moment, now: i64) {
        self.keep(Entry {
            unit,
            moment,
            at: now,
            told: now,
        });
    }

    fn keep(&mut self, entry: Entry) {
        if self.acts.len() == MAX_MOMENTS {
            self.acts.remove(0);
        }
        self.acts.push(entry);
    }

    fn follow_effects(
        &mut self,
        before: Option<&WorldView>,
        view: &WorldView,
        now: i64,
        rate: TickRate,
    ) {
        let second = i64::from(rate.per_second()).max(1);
        let began = |time: CooldownView| {
            let gone = time.total.count().saturating_sub(time.left.count());
            now.saturating_sub(i64::from(gone) * 1_000_000 / second)
        };
        let casts = self.acts.iter().filter_map(|entry| match entry.moment {
            Moment::Cast(by) => Some(by),
            _ => None,
        });
        let casts: Vec<_> = casts.collect();
        for unit in &view.units {
            let last = before.and_then(|before| before.unit(unit.id));
            let had = last.map_or(&[][..], |last| &last.effects);
            for worn in had {
                let still = unit.effects.iter().find(|still| still.key == worn.key);
                let change = EffectChange::between(Some(worn), still);
                self.change(unit.id, change, now);
            }
            for worn in &unit.effects {
                if had.iter().any(|had| had.key == worn.key) {
                    continue;
                }
                // Of one on a unit that has just come into view its own clock tells since when. One
                // without a clock is new if it follows a cast, as what an illusion is born with.
                let is_new = last.is_some() || worn.inflictor.is_some_and(|by| casts.contains(&by));
                let at = match worn.time.map(began) {
                    Some(at) if last.is_none() => at,
                    _ if is_new => now,
                    _ => continue,
                };
                if now.saturating_sub(at) <= CHANGE_KEPT_MICROS {
                    self.change(unit.id, EffectChange::between(None, Some(worn)), at);
                }
            }
        }
    }

    fn change(&mut self, unit: EntityId, change: Option<EffectChange>, at: i64) {
        let Some(change) = change else {
            return;
        };
        if self.changes.len() == MAX_CHANGES {
            self.changes.remove(0);
        }
        self.changes.push(Changed { unit, change, at });
    }

    fn compare(&mut self, last: &UnitView, unit: &UnitView, events: &[EventKind], now: i64) {
        for worn in &last.effects {
            if !unit.effects.iter().any(|still| still.id == worn.id) {
                self.put(unit.id, Moment::Lost(worn.id), now);
            }
        }
        for worn in unit.effects.iter().filter(|worn| worn.time.is_none()) {
            if !last.effects.iter().any(|had| had.key == worn.key) {
                self.put(unit.id, Moment::Gained(worn.id), now);
            }
        }
        let was = last.action.map(|action| (action.phase, action.inflictor));
        let is = unit.action.map(|action| (action.phase, action.inflictor));
        if let Some((phase, Some(inflictor))) = was.filter(|_| was != is) {
            let has_cast = events
                .iter()
                .any(|event| took_effect(event) == Some((unit.id, inflictor)));
            match phase {
                ActionPhase::CastPoint if has_cast => {}
                ActionPhase::CastPoint => self.put(unit.id, Moment::BrokeOff(inflictor), now),
                ActionPhase::Channel => self.put(unit.id, Moment::Channelled(inflictor), now),
                _ => {}
            }
        }
        let carried_by = |unit: &UnitView| unit.forced.and_then(|forced| forced.inflictor);
        if let Some(inflictor) = carried_by(last)
            && carried_by(unit) != Some(inflictor)
        {
            self.put(unit.id, Moment::Arrived(inflictor), now);
        }
    }

    /// One that comes out of the fog was there before, with all that is on it. Only what is new
    /// follows a cast.
    fn welcome(&mut self, unit: &UnitView, now: i64) {
        let summoned = unit.summoned_by.map(|by| (by, Moment::Summoned(by)));
        let untimed = unit.effects.iter().filter(|worn| worn.time.is_none());
        let gained = untimed.filter_map(|worn| Some((worn.inflictor?, Moment::Gained(worn.id))));
        let has_cast = |by| {
            let cast = Moment::Cast(by);
            self.acts.iter().any(|entry| entry.moment == cast)
        };
        let new = summoned.into_iter().chain(gained);
        let new: Vec<_> = new.filter(|&(by, _)| has_cast(by)).collect();
        for (_, moment) in new {
            self.put(unit.id, moment, now);
        }
    }
}

/// How long ago the windup for `inflictor` began that `last` was, in microseconds.
fn wound_up(
    last: UnitActionView,
    inflictor: Inflictor,
    view: &WorldView,
    rate: TickRate,
) -> Option<i64> {
    let is_it = last.phase == ActionPhase::CastPoint && last.inflictor == Some(inflictor);
    let beats = Beat::PER_TICK * u64::from(rate.per_second());
    let gone = u128::from(last.phase_zero.until(view.tick)) * 1_000_000 / u128::from(beats.max(1));
    is_it.then_some(i64::try_from(gone).ok()?)
}

fn took_effect(event: &EventKind) -> Option<(EntityId, Inflictor)> {
    match *event {
        EventKind::AbilityCast {
            caster, ability, ..
        } => Some((caster, Inflictor::Ability(ability))),
        EventKind::ItemUsed {
            caster: Some(caster),
            item,
            ..
        } => Some((caster, Inflictor::Item(item))),
        _ => None,
    }
}

#[cfg(all(test, feature = "snapshot"))]
mod tests;
