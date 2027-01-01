#![cfg(not(target_arch = "wasm32"))]
#![deny(clippy::float_arithmetic)]
#![forbid(unsafe_code)]
//! Native, offline transformations of installed Dota 2 data into runtime packs.

mod ambient;
mod audio;
mod bodies;
mod cache;
mod camps;
mod catalog;
mod cc;
mod chunks;
pub mod closure;
pub mod codec;
mod cosmetics;
mod coverage;
mod cues;
mod cursors;
mod deform;
mod expression;
mod fields;
mod forms;
mod gestures;
mod grass;
mod heightfield;
mod hero_demo;
mod hud;
mod install;
mod item_faces;
mod materials;
mod math;
mod mesh;
mod models;
pub mod pack_cache;
mod panorama;
mod parallel;
mod particle;
pub mod partition;
mod pings;
mod plan;
mod random;
mod scoped;
mod sound;
mod standing;
mod textures;
mod vertex;
mod world;
mod worn;

pub use cache::{
    cook_abi_hex, cook_abi_key, cook_cache_key, cook_cache_key_hex, cook_cache_key_with,
};
pub use catalog::{Catalog, UnitTemplate};
pub use closure::PanoramaClosure;
pub use cosmetics::Cosmetics;
pub use coverage::{
    Coverage, ParticleCoverage, ParticleCoverageRow, ParticleStatus, ParticleSupport,
};
pub use hud::{cook_keymap, cook_shop_catalog};
pub use install::{Install, install_digest, mount_digest};
pub use models::model;
pub use parallel::{store_pack, store_pack_with_encoder};
pub use partition::{BucketStats, PartitionAudit, audit_partition};
pub use plan::{Audit, Cooked, EncodeOptions, Plan};
pub use scoped::{
    CookOptions, CookReport, HeroKit, HeroSelection, MapChoice, ReplaySummary, all_hero_kits,
    cook_pack, count_appearances, inspect_replay, options_from_replay,
};
pub use textures::texture;

/// BLAKE3 fingerprint of the cooker sources, direct path dependencies, and toolchain.
pub const COOK_FINGERPRINT: [u8; 32] = *include_bytes!(concat!(env!("OUT_DIR"), "/identity"));

#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    #[error(transparent)]
    Assets(#[from] gemdota_assets::Error),
    #[error("asset I/O: {0}")]
    Io(#[from] std::io::Error),
    #[error("installed resource: {0}")]
    Source(#[from] heatel::Error),
    #[error("animations: {0}")]
    Animation(#[from] gemdota_anim::DecodeError),
    #[error("audio: {0}")]
    Audio(#[from] gemdota_audio::AudioError),
    #[error("import of {path} failed: {source}")]
    Import { path: String, source: Box<Error> },
    #[error("unclassified Panorama tag {tag:?} in {origin}")]
    UnclassifiedTag { tag: String, origin: String },
    #[error("missing required Panorama asset {path:?} referenced by {origin}")]
    MissingPanorama { path: String, origin: String },
    #[error("assets that the pack needs and the install lacks: {count}, first of them {first:?}")]
    Incomplete { count: usize, first: Vec<String> },
    #[error("unreadable row of the effects table: {row}")]
    Cue { row: String },
    #[error(
        "{system} of {subject} ends after a measured time, though the match tells of {modifier}. \
         It is to end with that"
    )]
    CueTime {
        subject: String,
        system: String,
        modifier: String,
    },
    #[error(
        "{system} of {subject} waits for a channel that may be broken off. A channel starts it"
    )]
    CueChannel { subject: String, system: String },
    #[error("{system} of {subject} is told {value}, which {subject} has no value for")]
    CueValue {
        subject: String,
        system: String,
        value: String,
    },
    #[error(
        "{system} of {subject} flies as fast as control point {point} says, which is not given"
    )]
    CueVelocity {
        subject: String,
        system: String,
        point: u8,
    },
    #[error(
        "{node} of {system} ({subject}) lays a path to control point {point}, which is not given"
    )]
    CuePathPoint {
        subject: String,
        system: String,
        node: String,
        point: u8,
    },
    #[error(
        "{system} of {unit} is already supplied by its default wearable; remove the duplicate unit row from effects.tsv"
    )]
    CueDuplicateWearable { unit: String, system: String },
    #[error("replay stream: {0}")]
    Replay(String),
    #[error("pack cache: {0}")]
    PackCache(String),
    #[error("duplicate asset or completion")]
    Duplicate,
    #[error("unresolved dependency")]
    Dependency,
    #[error("invalid {0}")]
    Invalid(&'static str),
    #[error("exceeded {0} limit")]
    Limit(&'static str),
}

pub type Result<T> = std::result::Result<T, Error>;
