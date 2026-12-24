//! Which systems each fact of a match starts, by the ids that facts have.

use crate::hydrate::{self, Hydrated, ParticleTree};
use dotaoss_core::Dec;
use dotaoss_proto::{AbilityId, EffectId, Inflictor, ItemId, UnitTemplateId};
use gemdota2_assets::{
    Assets, Cue, MatchDescriptor, Pack, ParticleBinding, Source, Trigger, Who, texture::Class,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, OnceLock},
};

/// What a fact is about.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Subject {
    Ability(AbilityId),
    Item(ItemId),
    Effect(EffectId),
    Unit(UnitTemplateId),
}

impl Subject {
    /// None for a map rule, which has no systems.
    pub fn of(inflictor: Inflictor) -> Option<Self> {
        match inflictor {
            Inflictor::Ability(ability) => Some(Self::Ability(ability)),
            Inflictor::Item(item) => Some(Self::Item(item)),
            Inflictor::MapRule(_) => None,
        }
    }

    fn named(on: Trigger, name: &str) -> Option<Self> {
        static EFFECTS: OnceLock<BTreeMap<&str, EffectId>> = OnceLock::new();
        let effects = || {
            let known = dotaoss_core::EFFECTS.iter().filter(|def| !def.retired);
            known.map(|def| (def.key, def.id)).collect()
        };
        match on {
            Trigger::Effect | Trigger::EffectEnd => {
                let effect = EFFECTS.get_or_init(effects).get(name)?;
                Some(Self::Effect(*effect))
            }
            Trigger::Unit => UnitTemplateId::of_key(name).map(Self::Unit),
            _ => Self::of(act(name)?),
        }
    }
}

/// The ability or item of a name.
fn act(name: &str) -> Option<Inflictor> {
    let item = || dotaoss_core::item_by_key(name).map(Inflictor::Item);
    AbilityId::from_key(name)
        .map(Inflictor::Ability)
        .or_else(item)
}

/// A system and what starts it.
#[derive(Debug)]
pub(super) struct Entry {
    pub cue: Cue,
    pub tree: ParticleTree,
    /// The ability or item whose values its control points are made of.
    pub of: Option<Inflictor>,
    /// Tells it from every other.
    pub number: u64,
}

impl Entry {
    /// Whether an ability of a level has it. One nobody tells the level of has that of the first.
    pub fn is_at(&self, level: Option<u8>) -> bool {
        let level = level.unwrap_or(1).max(1);
        self.cue.level.is_none_or(|own| own == level)
    }

    /// Whether any of its points is on them.
    pub fn names(&self, who: Who) -> bool {
        let mut points = self.cue.points.iter();
        points.any(|point| matches!(&point.source, Source::Place(place) if place.who == who))
    }

    /// How far above the ground a missile of it sets out.
    pub fn lift(&self) -> f32 {
        let start = self.cue.points.iter().find(|point| point.index == 0);
        match start.map(|point| &point.source) {
            Some(Source::Place(place)) => place.lift,
            _ => 0.0,
        }
    }
}

/// What each fact starts.
pub(super) type Entries = BTreeMap<(Trigger, Subject), Vec<Arc<Entry>>>;

#[derive(Default)]
pub(super) struct Book {
    entries: Entries,
    /// What came in since somebody last asked.
    arrived: Entries,
    /// What each binding of the descriptor is of.
    acts: Vec<Option<Inflictor>>,
    /// Bindings of the descriptor, by their place in it, that are in `entries` or never will be.
    read: BTreeSet<usize>,
    trees: BTreeMap<String, ParticleTree>,
}

impl Book {
    pub fn of(&self, on: Trigger, subject: Subject) -> &[Arc<Entry>] {
        self.entries.get(&(on, subject)).map_or(&[], Vec::as_slice)
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// What came in since the last time. The parts of a pack arrive one by one, so a fact may be
    /// known before all that it starts is.
    pub fn take_arrived(&mut self) -> Entries {
        std::mem::take(&mut self.arrived)
    }

    pub fn has_arrived(&self) -> bool {
        !self.arrived.is_empty()
    }

    /// How many systems of abilities it has.
    pub fn abilities(&self) -> usize {
        let entries = self.entries.values().flatten();
        let ability = |entry: &&Arc<Entry>| matches!(entry.of, Some(Inflictor::Ability(_)));
        entries.filter(ability).count()
    }

    /// The systems of what `wanted` picks.
    pub fn trees(
        &self,
        wanted: impl Fn(Option<Inflictor>) -> bool,
    ) -> impl Iterator<Item = &ParticleTree> {
        let entries = self.entries.values().flatten();
        let entries = entries.filter(move |entry| wanted(entry.of));
        entries.map(|entry| &entry.tree)
    }

    /// Adds the bindings `wanted` picks, and tells whether some still wait for their assets.
    pub fn read(
        &mut self,
        pack: &Pack,
        assets: &Assets,
        desc: &MatchDescriptor,
        wanted: impl Fn(Option<Inflictor>) -> bool,
        hydrated: &mut Hydrated,
    ) -> bool {
        let bindings = &desc.ability_particles;
        if self.acts.len() != bindings.len() {
            self.acts = bindings
                .iter()
                .map(|binding| act(&binding.ability))
                .collect();
        }
        let mut waits = false;
        for (number, binding) in bindings.iter().enumerate() {
            let of = self.acts[number];
            if self.read.contains(&number) || !wanted(of) {
                continue;
            }
            let (tree, pending) = self.tree(pack, assets, binding, hydrated);
            if pending {
                waits = true;
                continue;
            }
            self.read.insert(number);
            let subject = Subject::named(binding.cue.on, &binding.cue.subject);
            if let (Some(tree), Some(subject)) = (tree, subject) {
                let entry = Arc::new(Entry {
                    cue: binding.cue.clone(),
                    tree,
                    of,
                    number: number as u64,
                });
                let fact = (binding.cue.on, subject);
                self.arrived
                    .entry(fact)
                    .or_default()
                    .push(Arc::clone(&entry));
                // In the order of the pack, whichever came in first.
                let entries = self.entries.entry(fact).or_default();
                let place = entries.partition_point(|known| known.number < entry.number);
                entries.insert(place, entry);
            }
        }
        waits
    }

    /// The system of a binding, which others may share.
    fn tree(
        &mut self,
        pack: &Pack,
        assets: &Assets,
        binding: &ParticleBinding,
        hydrated: &mut Hydrated,
    ) -> (Option<ParticleTree>, bool) {
        if let Some(tree) = self.trees.get(&binding.path) {
            return (Some(tree.clone()), false);
        }
        let ParticleBinding { path, set, .. } = binding;
        let class = Class::Hero;
        let (tree, pending) =
            hydrate::compile_particle_set(pack, assets, path, class, *set, hydrated);
        if let Some(tree) = &tree {
            self.trees.insert(path.clone(), tree.clone());
        }
        (tree, pending)
    }
}

/// The value `name` of an ability or item at a level, which counts from one.
pub(super) fn value(of: Inflictor, name: &str, level: Option<u8>) -> Option<f32> {
    let at = |last: usize| usize::from(level.unwrap_or(1).max(1) - 1).min(last);
    let pick = |levels: &[Dec]| levels.get(at(levels.len().checked_sub(1)?)).copied();
    let time = |levels: &[dotaoss_core::Ms]| {
        let time = levels.get(at(levels.len().checked_sub(1)?))?;
        Some(time.0 as f32 / 1000.0)
    };
    let number = |dec: Dec| dec.0 as f32 / 1000.0;
    match of {
        Inflictor::Ability(ability) => {
            let data = dotaoss_core::ability_data(ability.key()?)?;
            match name {
                "AbilityCastRange" => {
                    let range = data.cast_range;
                    let range = range.get(at(range.len().checked_sub(1)?))?;
                    Some(*range as f32)
                }
                "AbilityCastPoint" => time(data.cast_point),
                "AbilityChannelTime" => time(data.channel),
                _ => pick(data.find(name)?.levels).map(number),
            }
        }
        Inflictor::Item(item) => {
            let item = dotaoss_core::item_def(item)?;
            pick(item.value(name)?).map(number)
        }
        Inflictor::MapRule(_) => None,
    }
}

/// Whether a value is a width that grows with what widens areas.
pub(super) fn is_area(of: Inflictor, name: &str) -> bool {
    let Inflictor::Ability(ability) = of else {
        return false;
    };
    let data = ability.key().and_then(dotaoss_core::ability_data);
    data.and_then(|data| data.find(name))
        .is_some_and(|value| value.aoe)
}
