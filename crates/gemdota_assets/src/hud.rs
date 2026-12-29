//! Cooked Panorama-enabling HUD metadata: shop catalog, HUD art index,
//! and default keymap templates.
use crate::{
    Error, Link, Result, SourcePanorama, Texture,
    wire::{tags, wire},
};

const MAX_SHOP_CATEGORIES: usize = 64;
const MAX_SHOP_ITEMS: usize = 256;
const MAX_KEYMAP_TEMPLATES: usize = 64;
const MAX_KEYMAP_BINDINGS: usize = 1024;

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
    /// The number the game itself has for the item, in `npc_ability_ids.txt`. The game lists by it
    /// what an item goes into.
    pub game_number: u32,
}
wire!(ShopItem {
    item_id,
    key,
    secret_shop,
    game_number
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
    pub fn validate(&self) -> Result<()> {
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

/// Cooked HUD portrait/icon texture links, film and full-body loadout framing for one hero
/// (`dotaoss_proto::HeroId.0`).
#[derive(Clone, Debug, PartialEq)]
pub struct HeroArt {
    pub hero_id: u16,
    pub portrait: Option<Link<Texture>>,
    pub selection_portrait: Option<Link<Texture>>,
    pub minimap_icon: Option<Link<Texture>>,
    /// What `<DOTAHeroMovie>` plays, in a bucket of its own that is fetched when it is shown.
    pub film: Option<Link<SourcePanorama>>,
    pub loadout: Option<crate::appearance::LoadoutPortrait>,
}
wire!(HeroArt {
    hero_id,
    portrait,
    selection_portrait,
    minimap_icon,
    film,
    loadout
});

/// Where the icon of an ability is by its name.
#[must_use]
pub fn ability_icon_path(ability: &str) -> String {
    format!("panorama/images/spellicons/{ability}_png.vtex_c")
}

/// What the picture of a unit is called after: its name without the number of its level.
#[must_use]
pub fn unit_picture_name(unit: &str) -> &str {
    let is_digit = |c: char| c.is_ascii_digit();
    unit.trim_end_matches(is_digit).trim_end_matches('_')
}

/// Cooked HUD texture link keyed by raw `u16` registry ID (`AbilityId.0` or `ItemId.0`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IconArt {
    pub id: u16,
    pub texture: Link<Texture>,
}
wire!(IconArt { id, texture });

// What makes an item look different from how the shop shows it.
tags! {
    pub enum ItemFace {
        SwitchedOn = 1,
        Strength = 2,
        Agility = 3,
        Intelligence = 4,
        Sentries = 5,
        Cooling = 6,
        Empty = 7,
        OneCharge = 8,
        TwoCharges = 9,
        WaterRune = 10,
        BountyRune = 11,
        HasteRune = 12,
        DamageRune = 13,
        ArcaneRune = 14,
        RegenerationRune = 15,
        IllusionRune = 16,
        InvisibilityRune = 17,
        ShieldRune = 18,
        AgilityForColorblind = 19,
    }
}

/// The icon of an item while it is in a state of its own.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ItemFaceArt {
    pub id: u16,
    pub face: ItemFace,
    pub texture: Link<Texture>,
}
wire!(ItemFaceArt { id, face, texture });

/// One icon of the minimap, by its name in `scripts/mod_textures.txt`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MinimapIcon {
    pub name: String,
    /// Left, top, width and height on the sheet, in its pixels.
    pub region: [u16; 4],
}
wire!(MinimapIcon { name, region });

/// The sheet with the icons of the minimap (`materials/vgui/hud/minimap_sheet.vmat`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MinimapArt {
    pub sheet: Option<Link<Texture>>,
    pub icons: Vec<MinimapIcon>,
    /// What lies over the part of the map that the camera shows.
    pub camera: Option<Link<Texture>>,
}
wire!(MinimapArt {
    sheet,
    icons,
    camera
});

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

    pub fn validate(&self) -> Result<()> {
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
