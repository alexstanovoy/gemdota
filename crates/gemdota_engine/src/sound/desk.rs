//! The cooked bindings joined to the simulator's registries. Joined once at load, so a fact is
//! looked up by number and never by the spelling of a name.
use crate::values::Growth;
use alloc::{collections::BTreeMap, vec::Vec};
use dotaoss_core::{AbilityData, AbilityValue};
use dotaoss_proto::{AbilityId, EffectId, EffectView, Inflictor, ItemId, ProjectileView};
use gemdota_audio::{
    Bindings, Catalog, Error, HookId, Hooks, Origin, RegistryHooks, Sequel, Trigger,
};

pub(super) struct Desk {
    pub hooks: Hooks,
    abilities: RegistryHooks<AbilityId>,
    items: RegistryHooks<ItemId>,
    /// The role that each effect with a sound raises, by its stock modifier.
    effects: BTreeMap<EffectId, Trigger>,
    /// The same for what is heard once, as an effect is put on or as it goes away.
    turns: BTreeMap<EffectId, Turns>,
    sequels: BTreeMap<AbilityId, Vec<Later>>,
}

/// The roles that an effect raises once each.
#[derive(Clone, Copy)]
pub(super) struct Turns {
    pub applied: Option<Trigger>,
    pub removed: Option<Trigger>,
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

    fn int(self, growth: &Growth, level: Option<u8>) -> i64 {
        match self {
            Self::Whole(number) => i64::from(number),
            Self::Value(value) => i64::from(growth.eval_value(value, level).trunc()),
        }
    }

    fn milliseconds(self, growth: &Growth, level: Option<u8>) -> i64 {
        match self {
            Self::Whole(seconds) => i64::from(seconds) * 1000,
            Self::Value(value) => i64::from(growth.eval_value(value, level).secs().0),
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
    pub fn waits(&self, growth: &Growth, level: Option<u8>) -> impl Iterator<Item = i64> + use<> {
        let first = self.wait.milliseconds(growth, level);
        let [every, count] = self.again.map_or([0, 1], |[every, count]| {
            [every.milliseconds(growth, level), count.int(growth, level)]
        });
        (0..count.min(MAX_BEATS)).map(move |beat| first + beat * every)
    }

    /// For how many milliseconds it stays where it was aimed, how far it goes on from there, and
    /// how far in a second, in map units. None for what does not go on.
    pub fn way(&self, growth: &Growth, level: Option<u8>) -> Option<[i64; 3]> {
        let [distance, speed] = self.way?.map(|amount| amount.int(growth, level));
        Some([self.wait.milliseconds(growth, level), distance, speed])
    }

    /// Whether it stays on its caster or where it was aimed.
    pub fn stays(&self) -> bool {
        self.way.is_none()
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
        let effects = || dotaoss_core::EFFECTS.iter().filter(|def| !def.retired);
        let turns = effects().map(|def| {
            let [applied, removed] = hooks.turns(def.key);
            (def.id, Turns { applied, removed })
        });
        let turns = turns.filter(|(_, turns)| turns.applied.or(turns.removed).is_some());
        let turns = turns.collect();
        let effects = effects().filter_map(|def| Some((def.id, hooks.result(def.key)?)));
        Ok(Self {
            effects: effects.collect(),
            turns,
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

    /// What an effect raises as it is put on and as it goes away. None for one that is heard at
    /// neither.
    pub fn turns(&self, effect: EffectId) -> Option<Turns> {
        self.turns.get(&effect).copied()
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
