//! Native, offline transformations of installed data.
mod buffers;
mod cache;
mod catalog;
mod cc;
mod chunks;
pub mod closure;
mod cosmetics;
mod coverage;
mod deform;
mod fields;
mod heightfield;
mod hud;
mod install;
mod materials;
mod math;
mod mesh;
mod models;
mod panorama;
mod particle;
mod plan;
mod scoped;
mod sound;
mod textures;
mod vertex;
mod world;

pub use cache::{cook_cache_key, cook_cache_key_hex, cook_cache_key_with};
pub use catalog::{Catalog, UnitTemplate};
pub use closure::PanoramaClosure;
pub use cosmetics::Cosmetics;
pub use coverage::Coverage;
pub use hud::{
    cook_ability_specials, cook_ability_specials_and_fx, cook_keymap, cook_shop_catalog,
};
pub use install::{Install, install_digest, mount_digest};
pub use models::model;
pub use plan::{Audit, Cooked, Plan};
pub use scoped::{
    CookOptions, CookReport, HeroKit, HeroSelection, MapChoice, ReplaySummary,
    ability_specific_words, all_hero_kits, cook_pack, count_appearances, inspect_replay,
    options_from_replay,
};
pub use textures::texture;
