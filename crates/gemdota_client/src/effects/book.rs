//! Which systems each fact of a match starts, by the ids that facts have.

use crate::hydrate::{self, Hydrated, ParticleTree};
use dotaoss_proto::{AbilityId, EffectId, Fixed, Inflictor, ItemId, UnitTemplateId};
use gemdota_assets::{
    Assets, Cue, MatchDescriptor, Pack, ParticleBinding, Source, Trigger, Who, texture::Class,
};
use gemdota_engine::api::Growth;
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
        let unit = || UnitTemplateId::of_key(name).map(Self::Unit);
        let effect = || {
            let effect = EFFECTS.get_or_init(effects).get(name);
            effect.map(|effect| Self::Effect(*effect))
        };
        let act = || act(name).and_then(Self::of);
        match on {
            Trigger::Unit | Trigger::Death | Trigger::Spawn | Trigger::Bonus => unit(),
            Trigger::Proc => act().or_else(unit),
            _ => effect().or_else(act),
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

/// The unit that a row is about, or whose own it says that it is.
fn unit_of(owner: &str, cue: &Cue) -> Option<UnitTemplateId> {
    UnitTemplateId::of_key(owner).or_else(|| UnitTemplateId::of_key(&cue.subject))
}

/// A system and what starts it.
#[derive(Debug)]
pub(super) struct Entry {
    pub cue: Cue,
    pub tree: ParticleTree,
    /// The ability or item whose values its control points are made of.
    pub of: Option<Inflictor>,
    /// The unit that alone sets it off.
    pub unit: Option<UnitTemplateId>,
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

    /// Whether the ability has now what the system is only there for.
    pub fn is_given(&self, level: Option<u8>, growth: Growth) -> bool {
        let Some(given) = &self.cue.given else {
            return true;
        };
        let found = self.of.and_then(|of| value(of, &given.name, level, growth));
        found.is_some_and(|value| value > 0.0) == given.is_had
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
    /// What each binding of the descriptor is of, and which unit alone sets it off.
    owners: Vec<(Option<Inflictor>, Option<UnitTemplateId>)>,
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
        let unit = unit_of(ability, &cue);
        let entry = Arc::new(Entry {
            cue,
            tree,
            of,
            unit,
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
        wanted: impl Fn(Option<Inflictor>, Option<UnitTemplateId>) -> bool,
    ) -> impl Iterator<Item = &ParticleTree> {
        let entries = self.entries.values().flatten();
        let entries = entries.filter(move |entry| wanted(entry.of, entry.unit));
        entries.map(|entry| &entry.tree)
    }

    /// Adds the bindings `wanted` picks, and tells whether some still wait for their assets.
    pub fn read(
        &mut self,
        pack: &Pack,
        assets: &Assets,
        desc: &MatchDescriptor,
        wanted: impl Fn(Option<Inflictor>, Option<UnitTemplateId>) -> bool,
        hydrated: &mut Hydrated,
    ) -> bool {
        let bindings = &desc.ability_particles;
        if self.owners.len() != bindings.len() {
            let owners = bindings.iter().map(|binding| {
                let ParticleBinding { ability, cue, .. } = binding;
                (act(ability), unit_of(ability, cue))
            });
            self.owners = owners.collect();
            self.seed_keys = causal_seed_keys(bindings);
        }
        let mut waits = false;
        for (number, binding) in bindings.iter().enumerate() {
            let (of, unit) = self.owners[number];
            if self.read.contains(&number) || !wanted(of, unit) {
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
                    unit,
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

/// The value `name` of an ability or item at 1-based `level`, evaluated via [`Growth`].
pub(super) fn value(of: Inflictor, name: &str, level: Option<u8>, growth: Growth) -> Option<f32> {
    let dec = growth.value(of, name, level)?;
    Some(dec.0 as f32 / 1_000.0)
}

/// The world-space width `name` of an ability or item at 1-based `level`, widened by
/// [`Growth::width`] when the script marks the value as an area.
pub(super) fn width(of: Inflictor, name: &str, level: Option<u8>, growth: Growth) -> Option<f32> {
    if Growth::is_area(of, name) {
        growth.width(of, name, level).map(Fixed::to_f32)
    } else {
        value(of, name, level, growth)
    }
}

/// Whether a value is a width that grows with what widens areas.
pub(super) fn is_area(of: Inflictor, name: &str) -> bool {
    Growth::is_area(of, name)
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
    use gemdota_assets::{Bearers, Until};

    fn binding(on: Trigger, subject: &str, ability: &str, path: &str) -> ParticleBinding {
        ParticleBinding {
            ability: ability.to_owned(),
            path: path.to_owned(),
            set: gemdota_assets::Link::particle(path, Class::Hero).expect("link"),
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
                sector: None,
                given: None,
            },
        }
    }

    #[test]
    fn orb_keyed_ability_values_read_matching_orb_rank() {
        let meteor = Inflictor::Ability(AbilityId::from_key("invoker_chaos_meteor").unwrap());
        let ice_wall = Inflictor::Ability(AbilityId::from_key("invoker_ice_wall").unwrap());
        let [quas, wex, exort] = dotaoss_core::heroes::invoker::ORBS;
        let growth_of = |q: u8, w: u8, e: u8| Growth {
            orbs: [Some((quas, q)), Some((wex, w)), Some((exort, e))],
            ..Growth::default()
        };
        // Wex rank 1 -> 465, rank 7 -> 1410.
        assert_eq!(
            value(meteor, "travel_distance", Some(1), growth_of(1, 1, 1)),
            Some(465.0)
        );
        assert_eq!(
            value(meteor, "travel_distance", Some(1), growth_of(1, 7, 1)),
            Some(1410.0)
        );
        // Quas rank 1 -> 3s, rank 7 -> 9s.
        assert_eq!(
            value(ice_wall, "duration", Some(1), growth_of(1, 1, 1)),
            Some(3.0)
        );
        assert_eq!(
            value(ice_wall, "duration", Some(1), growth_of(7, 1, 1)),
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

    #[test]
    fn growth_updates_talent_scepter_shard_and_aoe_fx_values() {
        let axe = dotaoss_core::HEROES
            .iter()
            .find(|h| h.key.ends_with("_axe"))
            .expect("axe")
            .id;
        let call = Inflictor::Ability(AbilityId::from_key("axe_berserkers_call").expect("call"));
        let base_axe = Growth::of_hero(axe);
        assert_eq!(value(call, "radius", Some(4), base_axe), Some(315.0));
        assert_eq!(width(call, "radius", Some(4), base_axe), Some(315.0));

        let talented_axe = Growth {
            learned_talents: dotaoss_proto::Talents { bits: 1 << 7 },
            ..base_axe
        };
        assert_eq!(value(call, "radius", Some(4), talented_axe), Some(385.0));
        assert_eq!(width(call, "radius", Some(4), talented_axe), Some(385.0));

        let widened_axe = Growth {
            aoe: dotaoss_core::AoeBonus {
                units: 75,
                fraction: Fixed::ZERO,
                pct: 0,
            },
            ..talented_axe
        };
        assert_eq!(width(call, "radius", Some(4), widened_axe), Some(460.0));

        let pudge = dotaoss_core::HEROES
            .iter()
            .find(|h| h.key.ends_with("_pudge"))
            .expect("pudge")
            .id;
        let rot = Inflictor::Ability(AbilityId::from_key("pudge_rot").expect("rot"));
        let base_pudge = Growth::of_hero(pudge);
        let scepter_pudge = Growth {
            has_scepter: true,
            ..base_pudge
        };
        assert_eq!(value(rot, "rot_radius", Some(4), base_pudge), Some(250.0));
        assert_eq!(
            value(rot, "rot_radius", Some(4), scepter_pudge),
            Some(450.0)
        );

        let lc = dotaoss_core::HEROES
            .iter()
            .find(|h| h.key.ends_with("_legion_commander"))
            .expect("legion commander")
            .id;
        let odds = Inflictor::Ability(
            AbilityId::from_key("legion_commander_overwhelming_odds").expect("odds"),
        );
        let base_lc = Growth::of_hero(lc);
        let shard_lc = Growth {
            has_shard: true,
            ..base_lc
        };
        assert_eq!(width(odds, "radius", Some(4), base_lc), Some(600.0));
        assert_eq!(width(odds, "radius", Some(4), shard_lc), Some(700.0));

        // Item AoE widening: Gem, Smoke of Deceit, and Starforge widen; Roshan's Banner does not.
        let item = |key: &str| Inflictor::Item(dotaoss_core::item_by_key(key).expect(key));
        let aoe_bonus = Growth {
            aoe: dotaoss_core::AoeBonus {
                units: 60,
                fraction: Fixed::ZERO,
                pct: 0,
            },
            ..Growth::default()
        };
        let gem = item("item_gem");
        let smoke = item("item_smoke_of_deceit");
        let starforge = item("item_starforge");
        let banner = item("item_roshans_banner");
        assert!(is_area(gem, "active_radius"));
        assert!(is_area(smoke, "application_radius"));
        assert!(is_area(starforge, "impact_radius"));
        assert!(!is_area(banner, "radius"));
        assert_eq!(
            width(gem, "active_radius", Some(1), Growth::default()),
            Some(300.0)
        );
        assert_eq!(width(gem, "active_radius", Some(1), aoe_bonus), Some(360.0));
        assert_eq!(
            width(smoke, "application_radius", Some(1), aoe_bonus),
            Some(1260.0)
        );
        assert_eq!(
            width(starforge, "impact_radius", Some(1), aoe_bonus),
            Some(460.0)
        );
        assert_eq!(width(banner, "radius", Some(1), aoe_bonus), Some(600.0));
    }
}
