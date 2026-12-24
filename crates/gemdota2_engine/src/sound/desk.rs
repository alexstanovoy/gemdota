//! The cooked bindings joined to the simulator's registries. Joined once at load, so a fact is
//! looked up by number and never by the spelling of a name.
use alloc::collections::BTreeMap;
use dotaoss_proto::{AbilityId, EffectId, EffectView, Inflictor, ItemId, ProjectileView};
use gemdota2_audio::{Bindings, Catalog, Error, HookId, Hooks, RegistryHooks, Trigger};

pub(super) struct Desk {
    pub hooks: Hooks,
    abilities: RegistryHooks<AbilityId>,
    items: RegistryHooks<ItemId>,
    /// The role that each effect with a sound raises, by its stock modifier.
    effects: BTreeMap<EffectId, Trigger>,
}

impl Desk {
    /// Every role the cook kept.
    pub fn new(bindings: &Bindings, catalog: &Catalog) -> Result<Self, Error> {
        let hooks = bindings.bind(catalog)?;
        let abilities = dotaoss_core::ABILITIES
            .iter()
            .filter(|def| !def.retired && !def.key.is_empty())
            .map(|def| (def.id, def.key));
        let items = dotaoss_core::ITEMS
            .iter()
            .filter(|def| !def.retired && !def.key.is_empty())
            .map(|def| (def.id, def.key));
        let effects = dotaoss_core::EFFECTS.iter().filter(|def| !def.retired);
        let effects = effects.filter_map(|def| Some((def.id, hooks.result(def.key)?)));
        Ok(Self {
            effects: effects.collect(),
            abilities: hooks.registry(abilities)?,
            items: hooks.registry(items)?,
            hooks,
        })
    }

    pub fn ability(&self, id: AbilityId, role: Trigger) -> Option<HookId> {
        self.abilities.hook(&id, role)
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

    /// What is heard for as long as this very effect lasts.
    pub fn effect(&self, effect: &EffectView) -> Option<HookId> {
        self.inflictor(effect.inflictor?, *self.effects.get(&effect.id)?)
    }

    /// What is heard for as long as this missile flies.
    pub fn flight(&self, missile: &ProjectileView) -> Option<HookId> {
        self.inflictor(missile.inflictor?, Trigger::ZoneStart)
    }
}
