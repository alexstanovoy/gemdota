//! The cooked bindings joined to the simulator's registries. Joined once at load, so a fact is
//! looked up by number and never by the spelling of a name.
use alloc::{collections::BTreeMap, vec::Vec};
use dotaoss_core::{AbilityData, AbilityValue, Dec};
use dotaoss_proto::{
    AbilityId, EffectId, EffectView, EntityId, Inflictor, ItemId, ProjectileView, Talents,
    UnitView, WorldView,
};
use gemdota_audio::{
    Bindings, Catalog, Error, HookId, Hooks, Origin, RegistryHooks, Sequel, Trigger,
};

pub(super) struct Desk {
    pub hooks: Hooks,
    abilities: RegistryHooks<AbilityId>,
    items: RegistryHooks<ItemId>,
    /// The role that each effect with a sound raises, by its stock modifier.
    effects: BTreeMap<EffectId, Trigger>,
    sequels: BTreeMap<AbilityId, Vec<Later>>,
}

/// How often at most one cast may sound again.
const MAX_BEATS: i64 = 16;

/// A number of a sequel: one that its row has, or a value of the ability.
#[derive(Clone, Copy)]
enum Amount {
    Whole(u16),
    Value(&'static AbilityValue),
}

impl Amount {
    fn of(ability: &AbilityData, part: &str) -> Option<Self> {
        let whole = part.parse().ok().map(Self::Whole);
        whole.or_else(|| Some(Self::Value(ability.find(part)?)))
    }

    fn int(self, rank: &Rank<'_>) -> i64 {
        match self {
            Self::Whole(number) => i64::from(number),
            Self::Value(value) => i64::from(rank.value(value).int()),
        }
    }

    fn milliseconds(self, rank: &Rank<'_>) -> i64 {
        match self {
            Self::Whole(seconds) => i64::from(seconds) * 1000,
            Self::Value(value) => i64::from(rank.value(value).secs().0),
        }
    }
}

/// What an ability does later, once it is cast.
#[derive(Clone, Copy)]
pub(super) struct Later {
    pub hook: HookId,
    wait: Amount,
    /// How long it is from one time to the next, and how many there are.
    again: Option<[Amount; 2]>,
    /// How far it then goes, and how fast.
    way: Option<[Amount; 2]>,
}

impl Later {
    fn of(ability: &str, hook: HookId, sequel: Sequel<'_>) -> Option<Self> {
        let data = dotaoss_core::ability_data(ability)?;
        let amount = |part| Amount::of(data, part);
        Some(match sequel {
            Sequel::After { wait, again } => Self {
                hook,
                wait: amount(wait)?,
                again: match again {
                    Some([every, count]) => Some([amount(every)?, amount(count)?]),
                    None => None,
                },
                way: None,
            },
            Sequel::Rolls {
                wait,
                distance,
                speed,
            } => Self {
                hook,
                wait: amount(wait)?,
                again: None,
                way: Some([amount(distance)?, amount(speed)?]),
            },
        })
    }

    /// Whether it comes again and again.
    pub fn repeats(&self) -> bool {
        self.again.is_some()
    }

    /// In how many milliseconds it comes, each time it does.
    pub fn waits(&self, rank: &Rank<'_>) -> impl Iterator<Item = i64> + use<> {
        let first = self.wait.milliseconds(rank);
        let [every, count] = self.again.map_or([0, 1], |[every, count]| {
            [every.milliseconds(rank), count.int(rank)]
        });
        (0..count.min(MAX_BEATS)).map(move |beat| first + beat * every)
    }

    /// For how many milliseconds it stays where it was aimed, how far it goes on from there, and
    /// how far in a second, in map units. None for what does not go on.
    pub fn way(&self, rank: &Rank<'_>) -> Option<[i64; 3]> {
        let [distance, speed] = self.way?.map(|amount| amount.int(rank));
        Some([self.wait.milliseconds(rank), distance, speed])
    }

    /// Whether it stays on its caster or where it was aimed.
    pub fn stays(&self) -> bool {
        self.way.is_none()
    }
}

/// What the values of one cast grow with: its level, the orbs of its caster and the talents that has
/// learned. The other side is told of none, and is given the first level.
pub(super) struct Rank<'a> {
    caster: Option<&'a UnitView>,
    level: Option<u8>,
    talents: Talents,
}

impl<'a> Rank<'a> {
    pub fn of(view: &'a WorldView, caster: EntityId, level: Option<u8>) -> Self {
        let caster = view.unit(caster);
        let seat = caster.and_then(|unit| unit.owner);
        let told = view.talents.iter().find(|told| Some(told.slot) == seat);
        Self {
            caster,
            level,
            talents: told.map(|told| told.learned).unwrap_or_default(),
        }
    }

    fn value(&self, value: &AbilityValue) -> Dec {
        let held = |orb| {
            let mut abilities = self.caster?.abilities.iter();
            abilities.find(|held| held.id == orb)?.level
        };
        let level = dotaoss_core::heroes::invoker::orb_of(value.level_key);
        let level = level.map_or(self.level, held);
        let level = usize::from(level.unwrap_or(1).max(1) - 1);
        let hero = self.caster.and_then(|unit| unit.hero);
        value.talented(level, |talent| {
            hero.is_some_and(|hero| dotaoss_core::has_talent_key_of(hero, self.talents, talent))
        })
    }
}

impl Desk {
    /// Every role the cook kept.
    pub fn new(bindings: &Bindings, catalog: &Catalog) -> Result<Self, Error> {
        let hooks = bindings.bind(catalog)?;
        let abilities = dotaoss_core::ABILITIES
            .iter()
            .filter(|def| !def.retired && !def.key.is_empty())
            .map(|def| (def.id, def.key));
        let sequels = hooks.sequels().flat_map(|(sequel, role)| {
            let live = dotaoss_core::ABILITIES.iter().filter(|def| !def.retired);
            let hooks = &hooks;
            live.filter_map(move |def| {
                let hook = hooks.lookup(role, def.key)?;
                Some((def.id, Later::of(def.key, hook, sequel)?))
            })
        });
        let mut later: BTreeMap<AbilityId, Vec<Later>> = BTreeMap::new();
        for (ability, sequel) in sequels {
            later.entry(ability).or_default().push(sequel);
        }
        let items = dotaoss_core::ITEMS
            .iter()
            .filter(|def| !def.retired && !def.key.is_empty())
            .map(|def| (def.id, def.key));
        let effects = dotaoss_core::EFFECTS.iter().filter(|def| !def.retired);
        let effects = effects.filter_map(|def| Some((def.id, hooks.result(def.key)?)));
        Ok(Self {
            effects: effects.collect(),
            sequels: later,
            abilities: hooks.registry(abilities)?,
            items: hooks.registry(items)?,
            hooks,
        })
    }

    pub fn ability(&self, id: AbilityId, role: Trigger) -> Option<HookId> {
        self.abilities.hook(&id, role)
    }

    /// What the cast of an ability brings about later.
    pub fn sequels(&self, id: AbilityId) -> &[Later] {
        self.sequels.get(&id).map_or(&[], Vec::as_slice)
    }

    /// What is heard on the ground where a spell strikes some time after its cast.
    pub fn blast(&self, id: AbilityId) -> Option<&Later> {
        let mut blasts = self.sequels(id).iter().filter(|later| later.stays());
        blasts.find(|later| self.hooks.is_heard_at(later.hook, Origin::Point))
    }

    pub fn item(&self, id: ItemId, role: Trigger) -> Option<HookId> {
        self.items.hook(&id, role)
    }

    pub fn inflictor(&self, inflictor: Inflictor, role: Trigger) -> Option<HookId> {
        match inflictor {
            Inflictor::Ability(id) => self.ability(id, role),
            Inflictor::Item(id) => self.item(id, role),
            Inflictor::MapRule(_) => None,
        }
    }

    /// Whether this ability's lasting loop is driven by a cast-time `rolls:` course rather than
    /// a projected ground zone or projectile.
    fn has_rolling_course(&self, id: AbilityId) -> bool {
        self.sequels(id).iter().any(|later| !later.stays())
    }

    /// What is heard for as long as this ground zone stands.
    pub fn zone(&self, id: AbilityId) -> Option<HookId> {
        (!self.has_rolling_course(id))
            .then(|| self.ability(id, Trigger::ZoneStart))
            .flatten()
    }

    /// What is heard for as long as this very effect lasts.
    pub fn effect(&self, effect: &EffectView) -> Option<HookId> {
        self.inflictor(effect.inflictor?, *self.effects.get(&effect.id)?)
    }

    /// What is heard for as long as this missile flies.
    pub fn flight(&self, missile: &ProjectileView) -> Option<HookId> {
        let inflictor = missile.inflictor?;
        if matches!(inflictor, Inflictor::Ability(id) if self.has_rolling_course(id)) {
            return None;
        }
        self.inflictor(inflictor, Trigger::ZoneStart)
    }
}
