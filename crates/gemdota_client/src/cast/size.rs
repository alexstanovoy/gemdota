//! How large a body is drawn while modifiers make it larger or smaller, and the words by which they
//! have it move.
use dotaoss_proto::{
    AbilityId, CooldownView, EffectId, EffectView, EntityId, Inflictor, ItemId, UnitTemplateId,
    UnitView,
};
use gemdota_assets::{BodyChange, MatchDescriptor};
use gemdota_engine::api::{EffectChange, WorldFrame};
use std::collections::BTreeMap;

/// How long the game takes to bring a body to another size, unless a modifier says otherwise.
const MILLIS: u32 = 2_500;
/// One part of a size among ten thousand.
const WHOLE_BP: f32 = 10_000.0;
/// However many modifiers make a body smaller, there is something of it to be seen.
const LEAST: f32 = 0.1;

/// What one modifier does to a body.
#[derive(Clone, Debug)]
struct Change {
    source: Option<Inflictor>,
    size_bp: i64,
    size_bp_per_stack: i64,
    micros: i64,
    /// For how many seconds it does all of that before it fades.
    full: Option<f32>,
    takes_scepter: bool,
    word: Option<String>,
}

impl Change {
    fn read(row: &BodyChange) -> Self {
        let source = row.source.as_deref().and_then(|name| {
            let ability = AbilityId::from_key(name).map(Inflictor::Ability);
            ability.or_else(|| ItemId::from_key(name).map(Inflictor::Item))
        });
        Self {
            source,
            size_bp: row.size_bp.into(),
            size_bp_per_stack: row.size_bp_per_stack.into(),
            micros: i64::from(row.millis.unwrap_or(MILLIS)) * 1_000,
            full: row.full_millis.map(|millis| millis as f32 / 1_000.0),
            takes_scepter: row.takes_scepter,
            word: row.word.clone(),
        }
    }

    /// How much larger a body is with so many stacks of it, or without it.
    fn share(&self, stacks: Option<u32>) -> i64 {
        stacks.map_or(0, |stacks| {
            let more = self.size_bp_per_stack.saturating_mul(stacks.into());
            self.size_bp.saturating_add(more)
        })
    }
}

/// What every modifier does to bodies.
#[derive(Clone, Debug, Default)]
pub(super) struct BodyChanges {
    by_effect: BTreeMap<EffectId, Vec<Change>>,
    /// How many times as large as usual a unit gets at the most.
    limits: BTreeMap<UnitTemplateId, f32>,
}

/// How the effects on each unit have just changed and when, the oldest first.
pub(super) type Changed = BTreeMap<EntityId, Vec<(EffectChange, i64)>>;

/// A body, and what there is to know of its size.
pub(super) struct Body<'a> {
    pub template: Option<UnitTemplateId>,
    pub effects: &'a [EffectView],
    pub changed: &'a [(EffectChange, i64)],
    /// How many times as large as the unit its form is, which is no matter of these.
    pub form: f32,
    /// The time of the game, and how many seconds have gone since that at which the effects were told.
    pub now: i64,
    pub since_told: f32,
    pub ticks_per_second: f32,
    pub has_scepter: &'a dyn Fn(EntityId) -> bool,
}

impl BodyChanges {
    pub fn read(desc: &MatchDescriptor) -> Self {
        let mut all = Self::default();
        for row in &desc.body_changes {
            if let Some(effect) = EffectId::from_key(&row.modifier) {
                all.by_effect
                    .entry(effect)
                    .or_default()
                    .push(Change::read(row));
            }
        }
        for row in &desc.body_limits {
            if let Some(unit) = UnitTemplateId::from_key(&row.unit) {
                all.limits.insert(unit, row.most.q16() as f32 / 65536.0);
            }
        }
        all
    }

    pub fn is_empty(&self) -> bool {
        self.by_effect.is_empty()
    }

    /// What this effect does, as whatever has put it on does it.
    fn of(&self, effect: EffectId, by: Option<Inflictor>) -> Option<&Change> {
        let changes = self.by_effect.get(&effect)?;
        let own = changes
            .iter()
            .find(|change| change.source.is_some() && change.source == by);
        own.or_else(|| changes.iter().find(|change| change.source.is_none()))
    }

    /// What the first word is to a model that it knows of those that the effects on `unit` say.
    pub fn word<M>(&self, unit: &UnitView, known: impl Fn(&str) -> Option<M>) -> Option<M> {
        unit.effects.iter().find_map(|worn| {
            let change = self.of(worn.id, worn.inflictor)?;
            known(change.word.as_deref()?)
        })
    }

    /// What has just changed on units that is a matter of size.
    pub fn changed(&self, frame: &WorldFrame<'_>) -> Changed {
        let mut changed = Changed::new();
        for (unit, change, at) in frame.effect_changes() {
            if self.by_effect.contains_key(&change.effect) {
                changed.entry(unit).or_default().push((change, at));
            }
        }
        changed
    }

    /// How many times as large as usual a body is. This follows from what is on it now and what has
    /// just changed, and from nothing that was drawn before, for it to be right after a jump.
    pub fn size(&self, body: &Body<'_>) -> f32 {
        let most = body.template.and_then(|unit| self.limits.get(&unit));
        let target = |size_bp: i64| {
            let size = 1.0 + size_bp as f32 / WHOLE_BP / body.form;
            let size = most.map_or(size, |most| size.min(most / body.form));
            size.max(LEAST)
        };
        let is_so = |change: &&Change, caster: Option<EntityId>| {
            !change.takes_scepter || caster.is_some_and(body.has_scepter)
        };
        let worn = body.effects.iter().filter_map(|worn| {
            let change = self.of(worn.id, worn.inflictor);
            let change = change.filter(|change| is_so(change, worn.caster))?;
            let share = change.share(Some(worn.stacks.unwrap_or(0)));
            Some(body.left_of(share, change, (worn.time, body.since_told)))
        });
        let now: i64 = worn.sum();
        let mut steps: Vec<_> = body
            .changed
            .iter()
            .filter_map(|&(told, at)| {
                let change = self.of(told.effect, told.inflictor);
                let change = change.filter(|change| is_so(change, told.caster))?;
                let mut had = change.share(told.before);
                if told.after.is_none() {
                    had = body.left_of(had, change, (told.time, 0.0));
                }
                Some((at, change.share(told.after) - had, change.micros))
            })
            .collect();
        steps.sort_by_key(|&(at, ..)| at);
        let all: i64 = steps.iter().map(|&(_, by, _)| by).sum();
        let mut reached = now - all;
        let mut size = BodySize::settled(target(reached));
        for together in steps.chunk_by(|one, other| one.0 == other.0) {
            reached += together.iter().map(|&(_, by, _)| by).sum::<i64>();
            let micros = together.iter().map(|&(.., micros)| micros).min();
            size.aim(target(reached), micros.unwrap_or(0), together[0].0);
        }
        size.at(body.now)
    }
}

impl Body<'_> {
    /// How much is left of its `share` if a change fades: all of it at first, and nothing at its end.
    /// So it is by its clock and by how many seconds have gone since that was told.
    fn left_of(
        &self,
        share: i64,
        change: &Change,
        (time, since_told): (Option<CooldownView>, f32),
    ) -> i64 {
        let (Some(full), Some(time)) = (change.full, time) else {
            return share;
        };
        let [left, total] = [time.left, time.total]
            .map(|ticks| ticks.count() as f32 / self.ticks_per_second.max(1.0));
        let fades_for = (total - full).max(f32::EPSILON);
        (share as f32 * ((left - since_told) / fades_for).clamp(0.0, 1.0)) as i64
    }
}

/// The size of a body on its way from one to another.
#[derive(Clone, Copy, Debug, PartialEq)]
struct BodySize {
    from: f32,
    to: f32,
    since: i64,
    micros: i64,
}

impl BodySize {
    const fn settled(size: f32) -> Self {
        Self {
            from: size,
            to: size,
            since: 0,
            micros: 0,
        }
    }

    /// How many times as large as usual the body is at a time. It changes the fastest at first.
    fn at(self, now: i64) -> f32 {
        if self.micros <= 0 {
            return self.to;
        }
        let gone = now.saturating_sub(self.since) as f32 / self.micros as f32;
        let gone = gone.clamp(0.0, 1.0);
        self.from + (self.to - self.from) * 3.0 * gone / (1.0 + 2.0 * gone)
    }

    /// Have it come to another size from the one that is seen at this time.
    fn aim(&mut self, to: f32, micros: i64, now: i64) {
        if to != self.to {
            *self = Self {
                from: self.at(now),
                to,
                since: now,
                micros,
            };
        }
    }
}

#[cfg(test)]
mod tests;
