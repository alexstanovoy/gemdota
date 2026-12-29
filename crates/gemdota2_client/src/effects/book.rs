//! Which systems each fact of a match starts, by the ids that facts have.

use crate::hydrate::{self, Hydrated, ParticleTree};
use dotaoss_core::Dec;
use dotaoss_proto::{AbilityId, EffectId, Inflictor, ItemId, UnitTemplateId, UnitView};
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

/// The ability or item of a name. Names prefixed with `item_` resolve against items first so
/// active items never collide with legacy or retired ability keys of the same name.
fn act(name: &str) -> Option<Inflictor> {
    let item = || dotaoss_core::item_by_key(name).map(Inflictor::Item);
    let ability = || AbilityId::from_key(name).map(Inflictor::Ability);
    if name.starts_with("item_") {
        item().or_else(ability)
    } else {
        ability().or_else(item)
    }
}

/// A system and what starts it.
#[derive(Debug)]
pub(super) struct Entry {
    pub cue: Cue,
    pub tree: ParticleTree,
    /// The ability or item whose values its control points are made of.
    pub of: Option<Inflictor>,
    /// Tells it from every other in pack order.
    pub number: u64,
    /// Stable causal identity independent of unrelated rows in the binding table.
    pub seed_key: u64,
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
    /// Stable causal seed key for each binding of the descriptor.
    seed_keys: Vec<u64>,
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

    #[cfg(test)]
    pub(super) fn insert_test_entry(&mut self, on: Trigger, subject: Subject, entry: Arc<Entry>) {
        self.entries.entry((on, subject)).or_default().push(entry);
    }

    #[cfg(test)]
    pub(super) fn insert_test_binding(
        &mut self,
        number: u64,
        ability: &str,
        cue: Cue,
        tree: ParticleTree,
    ) -> Option<Subject> {
        let of = (!ability.is_empty()).then(|| act(ability)).flatten();
        let subject = Subject::named(cue.on, &cue.subject)?;
        let fact = (cue.on, subject);
        let entry = Arc::new(Entry {
            cue,
            tree,
            of,
            number,
            seed_key: number.wrapping_mul(0x9E37_79B9_7F4A_7C15),
        });
        self.entries.entry(fact).or_default().push(entry);
        Some(subject)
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
        wanted: impl Fn(Option<Inflictor>, Trigger, &str) -> bool,
    ) -> impl Iterator<Item = &ParticleTree> {
        let entries = self.entries.values().flatten();
        let entries =
            entries.filter(move |entry| wanted(entry.of, entry.cue.on, &entry.cue.subject));
        entries.map(|entry| &entry.tree)
    }

    /// Adds the bindings `wanted` picks, and tells whether some still wait for their assets.
    pub fn read(
        &mut self,
        pack: &Pack,
        assets: &Assets,
        desc: &MatchDescriptor,
        wanted: impl Fn(Option<Inflictor>, Trigger, &str) -> bool,
        hydrated: &mut Hydrated,
    ) -> bool {
        let bindings = &desc.ability_particles;
        if self.acts.len() != bindings.len() {
            self.acts = bindings
                .iter()
                .map(|binding| act(&binding.ability))
                .collect();
            self.seed_keys = causal_seed_keys(bindings);
        }
        let mut waits = false;
        for (number, binding) in bindings.iter().enumerate() {
            let of = self.acts[number];
            if self.read.contains(&number) || !wanted(of, binding.cue.on, &binding.cue.subject) {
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
                    seed_key: self.seed_keys[number],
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

/// Learned ability ranks carried on a unit's ability bar, used to resolve script values
/// whose [`LevelKey`] indexes a sibling ability rather than the cast ability's own rank.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct AbilityLevels {
    entries: [Option<(AbilityId, u8)>; 16],
    len: u8,
}

impl AbilityLevels {
    pub fn of_unit(unit: Option<&UnitView>) -> Self {
        let mut out = Self::default();
        let Some(unit) = unit else {
            return out;
        };
        for held in &unit.abilities {
            let Some(level) = held.level else {
                continue;
            };
            let idx = usize::from(out.len);
            if idx >= out.entries.len() {
                break;
            }
            out.entries[idx] = Some((held.id, level));
            out.len += 1;
        }
        out
    }

    pub fn level_of(self, ability: AbilityId) -> Option<u8> {
        self.entries[..usize::from(self.len)]
            .iter()
            .flatten()
            .find(|(id, _)| *id == ability)
            .map(|&(_, level)| level)
    }

    #[cfg(test)]
    pub fn from_pairs(pairs: &[(AbilityId, u8)]) -> Self {
        let mut out = Self::default();
        for &(id, level) in pairs.iter().take(out.entries.len()) {
            let idx = usize::from(out.len);
            out.entries[idx] = Some((id, level));
            out.len += 1;
        }
        out
    }
}

/// The value `name` of an ability or item at a level, which counts from one.
/// Values whose [`LevelKey`] references a sibling ability read that ability's rank from `levels`.
pub(super) fn value(
    of: Inflictor,
    name: &str,
    level: Option<u8>,
    levels: AbilityLevels,
) -> Option<f32> {
    let pick_at = |lv: Option<u8>, len: usize| {
        let last = len.checked_sub(1)?;
        Some(usize::from(lv.unwrap_or(1).max(1) - 1).min(last))
    };
    let pick = |values: &[Dec], lv: Option<u8>| values.get(pick_at(lv, values.len())?).copied();
    let time = |values: &[dotaoss_core::Ms]| {
        let time = values.get(pick_at(level, values.len())?)?;
        Some(time.0 as f32 / 1000.0)
    };
    let number = |dec: Dec| dec.0 as f32 / 1000.0;
    match of {
        Inflictor::Ability(ability) => {
            let data = dotaoss_core::ability_data(ability.key()?)?;
            match name {
                "AbilityCastRange" => {
                    let range = data.cast_range;
                    let range = range.get(pick_at(level, range.len())?)?;
                    Some(*range as f32)
                }
                "AbilityCastPoint" => time(data.cast_point),
                "AbilityChannelTime" => time(data.channel),
                _ => {
                    let val = data.find(name)?;
                    let keyed = dotaoss_core::heroes::invoker::orb_of(val.level_key)
                        .and_then(|id| levels.level_of(id));
                    pick(val.levels, keyed.or(level)).map(number)
                }
            }
        }
        Inflictor::Item(item) => {
            let item = dotaoss_core::item_def(item)?;
            pick(item.value(name)?, level).map(number)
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

/// Stable causal seed keys for `bindings`, derived solely from each binding's causal identity
/// `(trigger, subject, ability, path, level, bearers, duplicate ordinal within that tuple)` so
/// inserting, deleting, or reordering unrelated rows never shifts any untouched binding's RNG seed.
fn causal_seed_keys(bindings: &[ParticleBinding]) -> Vec<u64> {
    #[derive(Eq, Ord, PartialEq, PartialOrd)]
    struct Key<'a> {
        on: u8,
        subject: &'a str,
        ability: &'a str,
        path: &'a str,
        level: Option<u8>,
        bearers: u8,
    }
    let mut seen: BTreeMap<Key<'_>, u32> = BTreeMap::new();
    bindings
        .iter()
        .map(|binding| {
            let key_id = Key {
                on: binding.cue.on as u8,
                subject: binding.cue.subject.as_str(),
                ability: binding.ability.as_str(),
                path: binding.path.as_str(),
                level: binding.cue.level,
                bearers: binding.cue.bearers as u8,
            };
            let ordinal = seen.entry(key_id).or_insert(0);
            let key = causal_seed_key(binding, *ordinal);
            *ordinal = ordinal.saturating_add(1);
            key
        })
        .collect()
}

fn causal_seed_key(binding: &ParticleBinding, dup_ordinal: u32) -> u64 {
    let mut hasher = blake3::Hasher::new();
    let feed = |hasher: &mut blake3::Hasher, text: &str| {
        hasher.update(&(text.len() as u32).to_le_bytes());
        hasher.update(text.as_bytes());
    };
    hasher.update(&[binding.cue.on as u8]);
    feed(&mut hasher, &binding.cue.subject);
    feed(&mut hasher, &binding.ability);
    feed(&mut hasher, &binding.path);
    hasher.update(&[binding.cue.level.unwrap_or(0), binding.cue.bearers as u8]);
    hasher.update(&dup_ordinal.to_le_bytes());
    let hash = hasher.finalize();
    let low = hash.as_bytes()[..8].try_into();
    u64::from_le_bytes(low.expect("eight bytes"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use gemdota2_assets::{Bearers, Until};

    fn binding(on: Trigger, subject: &str, ability: &str, path: &str) -> ParticleBinding {
        ParticleBinding {
            ability: ability.to_owned(),
            path: path.to_owned(),
            set: gemdota2_assets::Link::particle(path, Class::Hero).expect("link"),
            cue: Cue {
                on,
                subject: subject.to_owned(),
                level: None,
                bearers: Bearers::All,
                delay: None,
                until: Until::Itself,
                is_cut: false,
                points: Vec::new(),
                caught: Vec::new(),
                repeat: None,
                spread: None,
                fan_out: None,
            },
        }
    }

    #[test]
    fn orb_keyed_ability_values_read_matching_orb_rank() {
        let meteor = Inflictor::Ability(AbilityId::from_key("invoker_chaos_meteor").unwrap());
        let ice_wall = Inflictor::Ability(AbilityId::from_key("invoker_ice_wall").unwrap());
        let quas = AbilityId::from_key("invoker_quas").unwrap();
        let wex = AbilityId::from_key("invoker_wex").unwrap();
        let exort = AbilityId::from_key("invoker_exort").unwrap();
        let levels_of =
            |q: u8, w: u8, e: u8| AbilityLevels::from_pairs(&[(quas, q), (wex, w), (exort, e)]);
        // Wex rank 1 -> 465, rank 7 -> 1410.
        assert_eq!(
            value(meteor, "travel_distance", Some(1), levels_of(1, 1, 1)),
            Some(465.0)
        );
        assert_eq!(
            value(meteor, "travel_distance", Some(1), levels_of(1, 7, 1)),
            Some(1410.0)
        );
        // Quas rank 1 -> 3s, rank 7 -> 9s.
        assert_eq!(
            value(ice_wall, "duration", Some(1), levels_of(1, 1, 1)),
            Some(3.0)
        );
        assert_eq!(
            value(ice_wall, "duration", Some(1), levels_of(7, 1, 1)),
            Some(9.0)
        );
    }

    #[test]
    fn causal_seed_key_is_invariant_to_inserting_removing_or_reordering_unrelated_rows() {
        let target = binding(
            Trigger::Cast,
            "subject_alpha",
            "ability_alpha",
            "particles/test/alpha.vpcf",
        );
        let extra_a = binding(
            Trigger::Cast,
            "subject_beta",
            "ability_beta",
            "particles/test/beta.vpcf",
        );
        let extra_b = binding(
            Trigger::Effect,
            "effect_gamma",
            "ability_gamma",
            "particles/test/gamma.vpcf",
        );

        let alone = causal_seed_keys(std::slice::from_ref(&target))[0];
        let after_insert = causal_seed_keys(&[extra_a.clone(), extra_b.clone(), target.clone()])[2];
        let after_reorder = causal_seed_keys(&[extra_b, target.clone(), extra_a])[1];

        assert_eq!(alone, after_insert);
        assert_eq!(alone, after_reorder);
    }

    #[test]
    fn duplicate_bindings_for_same_tuple_receive_distinct_causal_seed_keys() {
        let first = binding(
            Trigger::Cast,
            "subject_delta",
            "ability_delta",
            "particles/test/delta.vpcf",
        );
        let second = first.clone();
        let keys = causal_seed_keys(&[first, second]);
        assert_ne!(keys[0], keys[1]);
    }

    #[test]
    fn item_prefixed_names_resolve_as_items_even_when_an_ability_shares_the_key() {
        let mut collisions = 0usize;
        for def in dotaoss_core::ITEMS {
            if def.key.starts_with("item_") && AbilityId::from_key(def.key).is_some() {
                collisions += 1;
                assert_eq!(
                    act(def.key),
                    Some(Inflictor::Item(def.id)),
                    "{} must resolve to Inflictor::Item before AbilityId",
                    def.key
                );
                assert_eq!(
                    Subject::named(Trigger::Cast, def.key),
                    Some(Subject::Item(def.id)),
                    "{} cast cue must bind to Subject::Item",
                    def.key
                );
            }
        }
        assert!(
            collisions >= 5,
            "expected colliding item_/ability keys in the registry, found {collisions}"
        );
    }
}
