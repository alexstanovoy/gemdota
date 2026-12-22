//! The cooked bindings joined to the simulator's registries. Joined once at load, so a fact is
//! looked up by number and never by the spelling of a name.
use dotaoss_proto::{AbilityId, Inflictor, ItemId};
use gemdota2_audio::{Bindings, Catalog, Error, HookId, Hooks, RegistryHooks, Trigger};

pub(super) struct Desk {
    pub hooks: Hooks,
    abilities: RegistryHooks<AbilityId>,
    items: RegistryHooks<ItemId>,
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
        Ok(Self {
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
}
