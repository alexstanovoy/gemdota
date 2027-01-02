//! What one tick tells of what units have done and of what is on them.
use super::{CHANGE_KEPT_MICROS, Changed, EffectChange, Entry, Log, Moment};
use alloc::{collections::BTreeSet, vec::Vec};
use dotaoss_proto::{
    ActionPhase, Beat, CooldownView, EffectView, EntityId, EventKind, Inflictor, TickRate,
    UnitActionView, UnitView, WorldView,
};

/// What a tick adds to the log.
#[derive(Default)]
pub(super) struct News {
    pub acts: Vec<Entry>,
    pub changes: Vec<Changed>,
    /// Who comes into view of whom the log still tells how their effects have changed. What came over
    /// them out of sight is not known, so that goes, and what they wear now tells since when.
    pub arrived: Vec<EntityId>,
}

/// The tick at `now`, and the log as it was before it.
struct Tick<'a> {
    log: &'a Log,
    events: &'a [EventKind],
    now: i64,
    rate: TickRate,
}

impl News {
    /// What the tick that shows the second view tells, after the one that showed the first.
    pub fn read(
        log: &Log,
        (before, view): (Option<&WorldView>, &WorldView),
        events: &[EventKind],
        now: i64,
        rate: TickRate,
    ) -> Self {
        let tick = Tick {
            log,
            events,
            now,
            rate,
        };
        let mut news = Self::default();
        for event in events {
            news.hear(&tick, (before, view), event);
        }
        for unit in &view.units {
            let last = before.and_then(|before| before.unit(unit.id));
            news.follow_effects(&tick, last, unit);
        }
        let Some(before) = before else {
            return news;
        };
        news.mourn(&tick, before, view);
        for unit in &view.units {
            match before.unit(unit.id) {
                Some(last) => news.compare(&tick, last, unit),
                None => news.welcome(&tick, unit),
            }
        }
        news
    }

    pub fn is_empty(&self) -> bool {
        self.acts.is_empty() && self.changes.is_empty() && self.arrived.is_empty()
    }

    fn put(&mut self, unit: EntityId, moment: Moment, now: i64) {
        self.acts.push(Entry {
            unit,
            moment,
            at: now,
            told: now,
        });
    }

    fn change(&mut self, unit: EntityId, change: Option<EffectChange>, at: i64) {
        let told = change.map(|change| Changed { unit, change, at });
        self.changes.extend(told);
    }

    /// Whether this was cast on this tick or just before it.
    fn has_cast(&self, tick: &Tick<'_>, by: Inflictor) -> bool {
        let cast = Moment::Cast(by);
        let kept = tick.log.acts.iter().filter(|entry| entry.is_kept(tick.now));
        kept.chain(&self.acts).any(|entry| entry.moment == cast)
    }

    fn hear(
        &mut self,
        tick: &Tick<'_>,
        (before, view): (Option<&WorldView>, &WorldView),
        event: &EventKind,
    ) {
        if let Some((unit, inflictor)) = took_effect(event) {
            let last = before.and_then(|before| before.unit(unit)?.action);
            let began = last.and_then(|last| wound_up(last, inflictor, view, tick.rate));
            self.acts.extend(began.map(|began| Entry {
                unit,
                moment: Moment::WoundUp(inflictor),
                at: tick.now.saturating_sub(began),
                told: tick.now,
            }));
            self.put(unit, Moment::Cast(inflictor), tick.now);
        }
        if let EventKind::PositionDiscontinuity {
            entity,
            inflictor: Some(by),
            ..
        } = *event
        {
            self.put(entity, Moment::Arrived(by), tick.now);
        }
    }

    fn follow_effects(&mut self, tick: &Tick<'_>, last: Option<&UnitView>, unit: &UnitView) {
        let second = i64::from(tick.rate.per_second()).max(1);
        let began = |time: CooldownView| {
            let gone = time.total.count().saturating_sub(time.left.count());
            tick.now
                .saturating_sub(i64::from(gone) * 1_000_000 / second)
        };
        if last.is_none() && tick.log.changes.iter().any(|told| told.unit == unit.id) {
            self.arrived.push(unit.id);
        }
        let had = last.map_or(&[][..], |last| &last.effects);
        for worn in had {
            let still = unit.effects.iter().find(|still| same_effect(still, worn));
            self.change(unit.id, EffectChange::between(Some(worn), still), tick.now);
        }
        for worn in &unit.effects {
            if had.iter().any(|had| same_effect(had, worn)) {
                continue;
            }
            // Of one on a unit that has just come into view its own clock tells since when. One
            // without a clock is new if it follows a cast, as what an illusion is born with.
            let follows_cast = || worn.inflictor.is_some_and(|by| self.has_cast(tick, by));
            let at = match worn.time.map(began) {
                Some(at) if last.is_none() => at,
                _ if last.is_some() || follows_cast() => tick.now,
                _ => continue,
            };
            if tick.now.saturating_sub(at) <= CHANGE_KEPT_MICROS {
                self.change(unit.id, EffectChange::between(None, Some(worn)), at);
            }
        }
    }

    /// Who dies is out of the view at once, and all that was on them is gone.
    fn mourn(&mut self, tick: &Tick<'_>, before: &WorldView, view: &WorldView) {
        let skipped = view.skipped_ticks.iter().flat_map(|tick| &tick.events);
        let fallen = skipped.chain(tick.events).filter_map(|event| match event {
            EventKind::Died { unit, .. } => Some(*unit),
            _ => None,
        });
        let fallen: BTreeSet<_> = fallen.filter(|&unit| view.unit(unit).is_none()).collect();
        for last in fallen.into_iter().filter_map(|unit| before.unit(unit)) {
            for worn in &last.effects {
                self.change(last.id, EffectChange::between(Some(worn), None), tick.now);
            }
        }
    }

    fn compare(&mut self, tick: &Tick<'_>, last: &UnitView, unit: &UnitView) {
        for worn in &last.effects {
            if !unit.effects.iter().any(|still| still.id == worn.id) {
                self.put(unit.id, Moment::Lost(worn.id), tick.now);
            }
        }
        for worn in unit.effects.iter().filter(|worn| worn.time.is_none()) {
            if !last.effects.iter().any(|had| same_effect(had, worn)) {
                self.put(unit.id, Moment::Gained(worn.id), tick.now);
            }
        }
        let was = last.action.map(|action| (action.phase, action.inflictor));
        let is = unit.action.map(|action| (action.phase, action.inflictor));
        if let Some((phase, Some(inflictor))) = was.filter(|_| was != is) {
            let mut told = tick.events.iter().filter_map(took_effect);
            let has_cast = told.any(|cast| cast == (unit.id, inflictor));
            match phase {
                ActionPhase::CastPoint if has_cast => {}
                ActionPhase::CastPoint => self.put(unit.id, Moment::BrokeOff(inflictor), tick.now),
                ActionPhase::Channel => self.put(unit.id, Moment::Channelled(inflictor), tick.now),
                _ => {}
            }
        }
        let carried_by = |unit: &UnitView| unit.forced.and_then(|forced| forced.inflictor);
        if let Some(inflictor) = carried_by(last)
            && carried_by(unit) != Some(inflictor)
        {
            self.put(unit.id, Moment::Arrived(inflictor), tick.now);
        }
    }

    /// One that comes out of the fog was there before, with all that is on it. Only what is new
    /// follows a cast.
    fn welcome(&mut self, tick: &Tick<'_>, unit: &UnitView) {
        let summoned = unit.summoned_by.map(|by| (by, Moment::Summoned(by)));
        let untimed = unit.effects.iter().filter(|worn| worn.time.is_none());
        let gained = untimed.filter_map(|worn| Some((worn.inflictor?, Moment::Gained(worn.id))));
        let new = summoned.into_iter().chain(gained);
        let new: Vec<_> = new.filter(|&(by, _)| self.has_cast(tick, by)).collect();
        for (_, moment) in new {
            self.put(unit.id, moment, tick.now);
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

/// Whether two effect views identify the same instance on a unit: `key` is unique per `EffectId`.
fn same_effect(a: &EffectView, b: &EffectView) -> bool {
    (a.id, a.key) == (b.id, b.key)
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
