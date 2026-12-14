//! Cooked Panorama-enabling HUD metadata: shop catalog, HUD art index,
//! default keymap templates, and ability/item KV special values.
use crate::{
    Error, Link, Result, Texture,
    wire::{tags, wire},
};

const MAX_SHOP_CATEGORIES: usize = 64;
const MAX_SHOP_ITEMS: usize = 256;
const MAX_ART_ENTRIES: usize = 4096;
const MAX_KEYMAP_TEMPLATES: usize = 64;
const MAX_KEYMAP_BINDINGS: usize = 1024;
const MAX_ABILITY_SPECIALS: usize = 8192;
const MAX_SPECIAL_VALUES: usize = 256;
const MAX_SPECIAL_LEVELS: usize = 32;

tags! {
    pub enum ShopTab {
        Basic = 0,
        Upgrades = 1,
        Secret = 2,
        Side = 3,
        Other = 4,
    }
}

/// One ordered item entry inside a shop category column.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShopItem {
    /// Raw `dotaoss_proto::ItemId.0` value.
    pub item_id: u16,
    /// Dota script item key (e.g. `"item_tango"`, `"item_sheepstick"`).
    pub key: String,
    /// Whether the item requires the Secret Shop (`SecretShop` in `items.txt`).
    pub secret_shop: bool,
}
wire!(ShopItem {
    item_id,
    key,
    secret_shop
});

/// One ordered category column from `scripts/shops.txt`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShopCategory {
    /// Subshop category key (`consumables`, `weapons`, `secretshop`, ...).
    pub name: String,
    pub tab: ShopTab,
    pub items: Vec<ShopItem>,
}
wire!(ShopCategory { name, tab, items });

/// Cooked Dota shop layout from `scripts/shops.txt` and `scripts/npc/items.txt`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ShopCatalog {
    pub categories: Vec<ShopCategory>,
}
wire!(ShopCatalog { categories });

impl ShopCatalog {
    pub(crate) fn validate(&self) -> Result<()> {
        if self.categories.len() > MAX_SHOP_CATEGORIES {
            return Err(Error::Limit("shop categories"));
        }
        for category in &self.categories {
            if category.name.is_empty() {
                return Err(Error::Invalid("shop category name"));
            }
            if category.items.len() > MAX_SHOP_ITEMS {
                return Err(Error::Limit("shop category items"));
            }
            for item in &category.items {
                if item.key.is_empty() {
                    return Err(Error::Invalid("shop item key"));
                }
            }
        }
        Ok(())
    }
}

/// Cooked HUD portrait/icon texture links for one hero (`dotaoss_proto::HeroId.0`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HeroArt {
    pub hero_id: u16,
    pub portrait: Option<Link<Texture>>,
    pub selection_portrait: Option<Link<Texture>>,
    pub minimap_icon: Option<Link<Texture>>,
}
wire!(HeroArt {
    hero_id,
    portrait,
    selection_portrait,
    minimap_icon
});

/// Cooked HUD texture link keyed by raw `u16` registry ID (`AbilityId.0` or `ItemId.0`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IconArt {
    pub id: u16,
    pub texture: Link<Texture>,
}
wire!(IconArt { id, texture });

/// Cooked stock Dota minimap marker textures (`materials/vgui/hud/minimap_*`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MinimapArt {
    pub tower: Option<Link<Texture>>,
    pub barracks: Option<Link<Texture>>,
    pub ancient: Option<Link<Texture>>,
    pub building: Option<Link<Texture>>,
    pub ward_obs: Option<Link<Texture>>,
    pub ward_sentry: Option<Link<Texture>>,
    pub courier: Option<Link<Texture>>,
    pub rune: Option<Link<Texture>>,
    pub ping: Option<Link<Texture>>,
}
wire!(MinimapArt {
    tower,
    barracks,
    ancient,
    building,
    ward_obs,
    ward_sentry,
    courier,
    rune,
    ping
});

/// Cooked HUD art index mapping hero/ability/item registry IDs and the minimap overview
/// directly to their `Link<Texture>` handles.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HudArt {
    pub minimap: Option<Link<Texture>>,
    pub minimap_art: MinimapArt,
    pub heroes: Vec<HeroArt>,
    pub abilities: Vec<IconArt>,
    pub items: Vec<IconArt>,
}
wire!(HudArt {
    minimap,
    minimap_art,
    heroes,
    abilities,
    items
});

impl HudArt {
    pub(crate) fn validate(&self) -> Result<()> {
        if self.heroes.len() > MAX_ART_ENTRIES
            || self.abilities.len() > MAX_ART_ENTRIES
            || self.items.len() > MAX_ART_ENTRIES
        {
            return Err(Error::Limit("hud art table"));
        }
        if !self.heroes.windows(2).all(|w| w[0].hero_id < w[1].hero_id)
            || !self.abilities.windows(2).all(|w| w[0].id < w[1].id)
            || !self.items.windows(2).all(|w| w[0].id < w[1].id)
        {
            return Err(Error::Invalid("hud art order"));
        }
        Ok(())
    }
}

/// One resolved hotkey binding from `cfg/dotakeys.lst` (direct or dependency-derived).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeyBinding {
    /// Canonical uppercase chord string (e.g. `"Q"`, `"ALT+Q"`, `"SHIFT+ENTER"`).
    pub chord: String,
    /// Dota binder action name (e.g. `"AbilityPrimary1"`, `"HeroAttack"`).
    pub action: String,
}
wire!(KeyBinding { chord, action });

/// One named keymap preset from `cfg/dotakeys.lst` (e.g. `"ARROW"`, `"WASD"`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeymapTemplate {
    pub name: String,
    pub bindings: Vec<KeyBinding>,
}
wire!(KeymapTemplate { name, bindings });

/// Cooked keymap templates parsed from `cfg/dotakeys.lst`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DefaultKeymap {
    /// Default template name when present (e.g. `"ARROW"`).
    pub default_template: String,
    pub templates: Vec<KeymapTemplate>,
}
wire!(DefaultKeymap {
    default_template,
    templates
});

impl DefaultKeymap {
    #[must_use]
    pub fn template(&self, name: &str) -> Option<&KeymapTemplate> {
        self.templates.iter().find(|t| t.name == name)
    }

    pub(crate) fn validate(&self) -> Result<()> {
        if self.templates.len() > MAX_KEYMAP_TEMPLATES {
            return Err(Error::Limit("keymap templates"));
        }
        if !self.templates.is_empty() && self.default_template.is_empty() {
            return Err(Error::Invalid("default keymap template"));
        }
        for template in &self.templates {
            if template.name.is_empty() {
                return Err(Error::Invalid("keymap template name"));
            }
            if template.bindings.len() > MAX_KEYMAP_BINDINGS {
                return Err(Error::Limit("keymap bindings"));
            }
            for binding in &template.bindings {
                if binding.chord.is_empty() || binding.action.is_empty() {
                    return Err(Error::Invalid("keymap binding"));
                }
            }
        }
        Ok(())
    }
}

/// One cooked KV special value for an ability or item (e.g. `tooltip_channel_time = ["3"]`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SpecialValue {
    /// Lowercased KV variable name matching `%name%` placeholders case-insensitively.
    pub name: String,
    /// Per-level formatted decimal strings (1 entry when constant across levels).
    pub levels: Vec<String>,
}
wire!(SpecialValue { name, levels });

/// All cooked KV special values for one ability or item script key.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AbilitySpecialEntry {
    /// Lowercased ability/item script key (e.g. `"item_tpscroll"`, `"axe_berserkers_call"`).
    pub key: String,
    /// Sorted by `name`.
    pub values: Vec<SpecialValue>,
}
wire!(AbilitySpecialEntry { key, values });

/// Cooked ability and item KV special value table sorted by `key` for binary search.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AbilitySpecials {
    pub entries: Vec<AbilitySpecialEntry>,
}
wire!(AbilitySpecials { entries });

impl AbilitySpecials {
    #[must_use]
    pub fn get(&self, ability_or_item_key: &str) -> Option<&[SpecialValue]> {
        let key = ability_or_item_key.to_ascii_lowercase();
        let idx = self
            .entries
            .binary_search_by(|entry| entry.key.as_str().cmp(key.as_str()))
            .ok()?;
        Some(&self.entries[idx].values)
    }

    #[must_use]
    pub fn value(&self, ability_or_item_key: &str, var: &str) -> Option<&[String]> {
        let values = self.get(ability_or_item_key)?;
        let var = var.to_ascii_lowercase();
        let idx = values
            .binary_search_by(|item| item.name.as_str().cmp(var.as_str()))
            .ok()?;
        Some(&values[idx].levels)
    }

    pub(crate) fn validate(&self) -> Result<()> {
        if self.entries.len() > MAX_ABILITY_SPECIALS {
            return Err(Error::Limit("ability specials"));
        }
        if !self.entries.windows(2).all(|w| w[0].key < w[1].key) {
            return Err(Error::Invalid("ability specials order"));
        }
        for entry in &self.entries {
            if entry.key.is_empty() {
                return Err(Error::Invalid("ability special key"));
            }
            if entry.values.len() > MAX_SPECIAL_VALUES {
                return Err(Error::Limit("ability special values"));
            }
            if !entry.values.windows(2).all(|w| w[0].name < w[1].name) {
                return Err(Error::Invalid("ability special values order"));
            }
            for val in &entry.values {
                if val.name.is_empty() || val.levels.is_empty() {
                    return Err(Error::Invalid("ability special value"));
                }
                if val.levels.len() > MAX_SPECIAL_LEVELS {
                    return Err(Error::Limit("ability special levels"));
                }
            }
        }
        Ok(())
    }
}
