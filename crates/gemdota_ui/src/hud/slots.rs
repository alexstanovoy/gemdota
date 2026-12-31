use super::{AbilityId, ItemId};
use crate::{
    ActionId, Document, Error, Image, PanelId, Ratio, Stock, Ui, UiText,
    stock::{element, root, widget},
};

/// The visible timer and its authored radial fill are supplied together.
/// No comparison with earlier observations is used to detect a cast.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cooldown {
    pub remaining_micros: u32,
    pub duration_micros: u32,
}

impl Cooldown {
    /// The part of it that is over.
    fn elapsed(self) -> Ratio {
        let left = self.remaining_micros.min(self.duration_micros);
        Ratio::fraction(self.duration_micros - left, self.duration_micros).unwrap_or_default()
    }
}

const MAX_LEVEL_PIPS: usize = 7;

/// What a right click on an ability switches.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Automatic {
    /// Whether it is cast by itself.
    Cast,
    /// Which of its two ways it is cast in.
    Alternate,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Slot<T> {
    pub content: Option<T>,
    pub icon: Option<Image>,
    pub action: Option<ActionId>,
    pub enabled: bool,
    pub passive: bool,
    pub learned: bool,
    pub level: u8,
    pub max_level: u8,
    pub can_level_up: bool,
    pub learn_action: Option<ActionId>,
    pub insufficient_mana: bool,
    pub mana_cost: u16,
    pub cooldown: Option<Cooldown>,
    pub charges: Option<u16>,
    /// How many there are of what the item holds beside what it uses next.
    pub other_charges: Option<u16>,
    /// Until the next charge comes back, for what gets them back by itself. Nothing remains once it
    /// has them all.
    pub recharge: Option<Cooldown>,
    pub hotkey: Option<UiText>,
    pub selected: bool,
    /// What can be switched about how it is cast, and whether it is on.
    pub automatic: Option<(Automatic, bool)>,
    /// Whether an item waits to be used for good.
    pub waits_for_use: bool,
    /// An item that has just left the backpack, and does nothing for as long as its `cooldown` runs.
    pub muted: bool,
    /// An item in the backpack, which does nothing there.
    pub inactive: bool,
    /// What shows the card of the spells that the ability mixes.
    pub spell_card: Option<ActionId>,
}

impl<T> Default for Slot<T> {
    fn default() -> Self {
        Self {
            content: None,
            icon: None,
            action: None,
            enabled: false,
            passive: false,
            learned: false,
            level: 0,
            max_level: 0,
            can_level_up: false,
            learn_action: None,
            insufficient_mana: false,
            mana_cost: 0,
            cooldown: None,
            charges: None,
            other_charges: None,
            recharge: None,
            hotkey: None,
            selected: false,
            automatic: None,
            waits_for_use: false,
            muted: false,
            inactive: false,
            spell_card: None,
        }
    }
}

pub type AbilitySlot = Slot<AbilityId>;
pub type ItemSlot = Slot<ItemId>;

/// The order is the two main rows followed by the backpack. Dedicated
/// teleport and neutral slots use their own XML hosts.
#[derive(Default, Clone, Debug, PartialEq, Eq)]
pub struct Inventory {
    pub items: [ItemSlot; 9],
    pub stash: [ItemSlot; 6],
    pub teleport: ItemSlot,
    pub neutral: ItemSlot,
}

pub(super) fn compose(
    stock: &mut Stock<'_>,
    doc: &mut Document,
    slots: usize,
) -> Result<(), Error> {
    let mut bar = stock.layout("DOTAAbilityList")?;
    for n in 0..slots {
        root(&mut bar)?
            .children
            .push(widget("DOTAAbilityPanel", format!("Ability{n}")));
    }
    doc.register(bar)?;
    let mut inventory = stock.layout("DOTAInventory")?;
    for (n, host) in [
        "inventory_list",
        "inventory_list2",
        "inventory_backpack_list",
    ]
    .into_iter()
    .enumerate()
    {
        let row = element(root(&mut inventory)?, host)?;
        for j in 0..3 {
            let mut item = widget("DOTAAbilityPanel", format!("inventory_slot_{}", 3 * n + j));
            item.classes.push("InventoryItem".into());
            if n == 2 {
                item.classes.push("BackpackSlot".into());
            }
            row.children.push(item);
        }
    }
    doc.register(inventory)?;
    for name in ["inventory_tpscroll_slot", "inventory_neutral_slot"] {
        element(root(&mut doc.layout)?, name)?
            .classes
            .push("InventoryItem".into());
    }
    let mut ability_panel = stock.layout("DOTAAbilityPanel")?;
    if let Some(auto_cast) = ability_panel
        .snippets
        .iter()
        .find(|s| s.name == "AutoCastingContents")
        .map(|s| s.panel.clone())
        && let Ok(container) = element(root(&mut ability_panel)?, "AutoCastingContainer")
        && container.children.is_empty()
    {
        container.children.extend(auto_cast.children);
    }
    let make_pips = || -> Vec<heatel::panorama::Panel> {
        (0..MAX_LEVEL_PIPS)
            .map(|i| {
                let mut pip = widget("Panel", format!("Level{i}"));
                pip.classes.push("LevelPanel".into());
                pip
            })
            .collect()
    };
    if let Ok(container) = element(root(&mut ability_panel)?, "AbilityLevelContainer") {
        if container.children.is_empty() {
            container.children.extend(make_pips());
        }
    } else if let Ok(parent) = element(root(&mut ability_panel)?, "ButtonAndLevel") {
        let mut container = widget("Panel", "AbilityLevelContainer".into());
        container.children.extend(make_pips());
        parent.children.push(container);
    }
    doc.register(ability_panel)
}

struct Cell<T> {
    host: PanelId,
    /// The button and the tab over it, which have the tooltip. The tabs beside them, as that of the
    /// card of spells, have none in the stock layout.
    told: PanelId,
    button: PanelId,
    icon: PanelId,
    sweep: PanelId,
    /// The green ring around the number of charges, which closes as the next one comes back.
    charge_ring: PanelId,
    level_up_tab: Option<PanelId>,
    level_up_light: Option<PanelId>,
    level_pips: Vec<PanelId>,
    auto_casting: Option<PanelId>,
    spell_card: PanelId,
    item: bool,
    external: Option<PanelId>,
    last: Option<Slot<T>>,
}

impl<T: Clone + Eq> Cell<T> {
    fn new(ui: &Ui, host: PanelId, item: bool) -> Result<Self, Error> {
        let level_up_tab = (!item)
            .then(|| ui.resolve(host, "LevelUpTab").ok())
            .flatten();
        let level_up_light = (!item)
            .then(|| ui.resolve(host, "LevelUpLight").ok())
            .flatten();
        let level_pips = if item {
            Vec::new()
        } else {
            (0..MAX_LEVEL_PIPS)
                .filter_map(|i| ui.resolve(host, &format!("Level{i}")).ok())
                .collect()
        };
        Ok(Self {
            host,
            told: ui.resolve(host, "ButtonAndLevel")?,
            button: ui.resolve(host, "AbilityButton")?,
            icon: ui.resolve(host, if item { "ItemImage" } else { "AbilityImage" })?,
            sweep: ui.resolve(host, "CooldownOverlay")?,
            charge_ring: ui.resolve(
                host,
                if item {
                    "ItemChargesBorder"
                } else {
                    "AbilityChargesBorder"
                },
            )?,
            level_up_tab,
            level_up_light,
            level_pips,
            auto_casting: ui.resolve(host, "AutoCasting").ok(),
            spell_card: ui.resolve(host, "InvokerSpellCardButton")?,
            item,
            external: None,
            last: None,
        })
    }

    fn bind(&mut self, ui: &mut Ui, value: &Slot<T>) -> Result<(), Error> {
        if self.last.as_ref() == Some(value) {
            return Ok(());
        }
        let id = self.host;
        let cooldown = value.cooldown.filter(|c| c.remaining_micros > 0);
        let present = value.content.is_some();
        let show_level_up = !self.item && present && value.can_level_up;
        ui.bind_action(self.button, value.action.filter(|_| present))?;
        ui.set_enabled(self.button, present && value.enabled)?;
        ui.set_selected(self.host, present && value.selected)?;
        ui.set_selected(self.button, present && value.selected)?;
        ui.toggle(id, "is_active", present && value.selected)?;
        ui.bind_image(self.icon, value.icon.clone())?;
        ui.set_visible(self.icon, present)?;
        // The styles know an empty slot for items by the same class as an ability not learned yet.
        ui.toggle(id, "no_level", !value.learned)?;
        ui.toggle(id, "is_passive", value.passive)?;
        ui.toggle(id, "could_level_up", show_level_up)?;
        ui.toggle(id, "show_level_up_tab", show_level_up)?;
        // In Dota 2, `show_level_up_frame` is reserved for Hero Guide recommendations; unlearned
        // skills stay desaturated greyscale beneath the golden `+` `#LevelUpTab`.
        ui.toggle(id, "show_level_up_frame", false)?;
        if let Some(tab) = self.level_up_tab {
            ui.set_visible(tab, show_level_up)?;
            ui.bind_action(tab, value.learn_action.filter(|_| show_level_up))?;
            if self.last.is_none() {
                ui.cancel_motion(tab)?;
            }
        }
        if let Some(light) = self.level_up_light
            && self.last.is_none()
        {
            ui.cancel_motion(light)?;
        }
        if !self.item {
            for max_lvl in [0u8, 5, 6, 7, 8, 9, 10, 11] {
                if let Ok(cls) = ui.class(&format!("AbilityMaxLevel{max_lvl}")) {
                    ui.set_class(id, &cls, present && value.max_level == max_lvl)?;
                }
            }
            for (idx, &pip) in self.level_pips.iter().enumerate() {
                let shown = present && idx < usize::from(value.max_level);
                ui.set_visible(pip, shown)?;
                ui.toggle(pip, "active_level", shown && idx < usize::from(value.level))?;
                ui.toggle(
                    pip,
                    "next_level",
                    shown && show_level_up && idx == usize::from(value.level),
                )?;
            }
        }
        let is_on = |kind| value.automatic == Some((kind, true));
        let automatic = value
            .automatic
            .is_some_and(|(kind, _)| kind == Automatic::Cast);
        ui.toggle(id, "auto_castable", automatic)?;
        ui.toggle(id, "auto_cast_enabled", is_on(Automatic::Cast))?;
        if let Some(auto_casting) = self.auto_casting {
            ui.set_visible(
                auto_casting,
                !self.item && present && is_on(Automatic::Cast),
            )?;
        }
        ui.toggle(id, "alt_cast_enabled", is_on(Automatic::Alternate))?;
        ui.toggle(id, "activate_to_use", present && value.waits_for_use)?;
        let card = value.spell_card.filter(|_| present);
        ui.toggle(self.spell_card, "Hidden", card.is_none())?;
        ui.bind_action(self.spell_card, card)?;
        ui.toggle(id, "insufficient_mana", value.insufficient_mana)?;
        ui.toggle(id, "in_cooldown", cooldown.is_some())?;
        if self.item {
            ui.toggle(id, "muted", value.muted)?;
            ui.toggle(id, "ability_muted", value.muted)?;
            ui.toggle(id, "inactive_item", value.inactive)?;
        }
        ui.toggle(id, "no_mana_cost", value.mana_cost == 0)?;
        ui.toggle(id, "no_health_cost", true)?;
        ui.toggle(id, "no_gold_cost", true)?;
        ui.toggle(
            id,
            if self.item {
                "show_item_charges"
            } else {
                "show_ability_charges"
            },
            value.charges.is_some(),
        )?;
        ui.toggle(
            id,
            "show_item_charges_border",
            self.item && value.charges.is_some() && value.recharge.is_some(),
        )?;
        ui.set_progress(self.charge_ring, value.recharge.map(Cooldown::elapsed))?;
        ui.toggle(id, "show_item_alt_charges", value.other_charges.is_some())?;
        let other_charges = i32::from(value.other_charges.unwrap_or(0));
        ui.number(id, "item_alt_charge_count", other_charges)?;
        ui.number(id, "mana_cost", i32::from(value.mana_cost))?;
        let seconds = cooldown.map_or(0, |c| c.remaining_micros.div_ceil(1_000_000));
        ui.number(id, "cooldown_timer", seconds as i32)?;
        ui.set_progress(
            self.sweep,
            cooldown.and_then(|c| Ratio::fraction(c.remaining_micros, c.duration_micros)),
        )?;
        ui.number(
            id,
            if self.item {
                "item_charge_count"
            } else {
                "ability_charge_count"
            },
            i32::from(value.charges.unwrap_or(0)),
        )?;
        let key_host = if let Some(parent) = self.external {
            ui.toggle(parent, "is_passive", !present || value.passive)?;
            ui.toggle(parent, "is_active", present && value.selected)?;
            ui.toggle(parent, "no_charges", value.charges.is_none())?;
            ui.number(
                parent,
                "charge_count",
                i32::from(value.charges.unwrap_or(0)),
            )?;
            let holder = ui
                .descendants(parent)?
                .iter()
                .find(|p| {
                    p.parent == Some(parent)
                        && p.name
                            .as_deref()
                            .is_some_and(|s| s.ends_with("_HotkeyContainer"))
                })
                .ok_or_else(|| Error::MissingPanel("HotkeyContainer".into()))?
                .id;
            ui.set_visible(ui.resolve(id, "HotkeyContainer")?, false)?;
            holder
        } else {
            ui.resolve(id, "HotkeyContainer")?
        };
        ui.toggle(id, "no_hotkey", value.hotkey.is_none())?;
        ui.set_visible(key_host, value.hotkey.is_some())?;
        if let Some(key) = &value.hotkey {
            ui.string(key_host, "hotkey", key.clone())?;
        }
        self.last = Some(value.clone());
        Ok(())
    }
}

pub(super) struct Slots {
    hud_elements: PanelId,
    abilities: Vec<Cell<AbilityId>>,
    items: Vec<Cell<ItemId>>,
    stash: Vec<Cell<ItemId>>,
    count: Option<usize>,
}

impl Slots {
    pub fn new(ui: &Ui, capacity: usize) -> Result<Self, Error> {
        let hud_elements = ui.named("HUDElements").unwrap_or_else(|_| ui.root());
        let bar = ui.named("abilities")?;
        let mut abilities = Vec::new();
        for n in 0..capacity {
            abilities.push(Cell::new(
                ui,
                ui.resolve(bar, &format!("Ability{n}"))?,
                false,
            )?);
        }
        let mut items = Vec::new();
        for n in 0..9 {
            items.push(Cell::new(
                ui,
                ui.named(&format!("inventory_slot_{n}"))?,
                true,
            )?);
        }
        for name in ["inventory_tpscroll_slot", "inventory_neutral_slot"] {
            let mut cell = Cell::new(ui, ui.named(name)?, true)?;
            cell.external = ui.panel(cell.host)?.parent;
            items.push(cell);
        }
        let mut stash = Vec::new();
        for n in 0..6 {
            stash.push(Cell::new(ui, ui.named(&format!("stash_slot_{n}"))?, true)?);
        }
        Ok(Self {
            hud_elements,
            abilities,
            items,
            stash,
            count: None,
        })
    }

    pub fn bind(
        &mut self,
        ui: &mut Ui,
        abilities: &[AbilitySlot],
        inventory: &Inventory,
    ) -> Result<(), Error> {
        if abilities.len() > self.abilities.len() {
            return Err(Error::Limit("visible ability slots"));
        }
        if self.count != Some(abilities.len()) {
            for (n, cell) in self.abilities.iter().enumerate() {
                ui.set_visible(cell.host, n < abilities.len())?;
            }
            let scope = self.hud_elements;
            let n = abilities.len();
            ui.toggle(scope, "FiveAbilities", n == 5)?;
            ui.toggle(scope, "SixAbilities", n >= 6)?;
            ui.toggle(scope, "SevenAbilities", n >= 7)?;
            ui.toggle(scope, "EightAbilities", n >= 8)?;
            ui.toggle(scope, "NineAbilities", n >= 9)?;
            self.count = Some(n);
        }
        for (cell, fact) in self.abilities.iter_mut().zip(abilities) {
            cell.bind(ui, fact)?;
        }
        // Stock Dota 2 class on `#HUDElements` shifts `#buffs`/`#debuffs` above the `+` tabs.
        ui.toggle(
            self.hud_elements,
            "HasAbilityToSpend",
            abilities.iter().any(|a| a.can_level_up),
        )?;
        for (cell, fact) in self.items.iter_mut().zip(
            inventory
                .items
                .iter()
                .chain([&inventory.teleport, &inventory.neutral]),
        ) {
            cell.bind(ui, fact)?;
        }
        for (cell, fact) in self.stash.iter_mut().zip(&inventory.stash) {
            cell.bind(ui, fact)?;
        }
        Ok(())
    }

    /// The panels of the inventory, the backpack and the stash, as their slots are numbered.
    pub fn held_item_hosts(&self) -> impl Iterator<Item = PanelId> + '_ {
        let bag = self.items.iter().take(9);
        bag.chain(&self.stash).map(|cell| cell.host)
    }

    pub fn buttons(&self) -> impl Iterator<Item = PanelId> + '_ {
        self.abilities.iter().map(|c| c.button)
    }

    /// The part of each slot that has the tooltip of its ability.
    pub fn told_parts(&self) -> impl Iterator<Item = PanelId> + '_ {
        self.abilities.iter().map(|c| c.told)
    }

    pub fn level_up_tabs(&self) -> impl Iterator<Item = Option<PanelId>> + '_ {
        self.abilities.iter().map(|c| c.level_up_tab)
    }

    pub fn item_buttons(&self) -> impl Iterator<Item = PanelId> + '_ {
        self.items.iter().map(|c| c.button)
    }

    pub fn item_hosts(&self) -> impl Iterator<Item = PanelId> + '_ {
        self.items.iter().map(|c| c.host)
    }
}
