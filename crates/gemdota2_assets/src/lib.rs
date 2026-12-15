#![deny(clippy::float_arithmetic)]
//! Immutable, typed assets for the native and browser clients.
//! Only the native `cook` feature reads the player's mounted installation.
#![forbid(unsafe_code)]
pub mod appearance;
mod assets;
#[cfg(all(feature = "cache", not(target_arch = "wasm32")))]
mod cache;
#[cfg(all(feature = "cook", not(target_arch = "wasm32")))]
pub mod cook;
pub mod deform;
pub mod descriptor;
pub mod dota_7029_constants;
pub mod hud;
pub mod material;
pub mod model;
mod pack;
mod particle;
mod schema;
mod template;
pub mod texture;
pub mod web;
pub mod world;
pub use world::World;
mod wire;

pub use appearance::{
    AnimBindings, Appearance, AttackAnimData, CastAnimData, ModifierTier, Selection,
};
pub use assets::{AssetKey, AssetState, Assets, Census, Completion, Epoch, MissingReason};
#[cfg(all(feature = "cache", not(target_arch = "wasm32")))]
pub use cache::Cache;
pub use descriptor::{
    AbilityFxParams, AppearanceBinding, DESCRIPTOR_VERSION, Descriptor, HeroScriptMeta, MapAssets,
    NamedParticle, NamedPath, ParticleBinding, SceneCamera, SceneParticleEmitter, SceneWorldEntry,
    UnitCombatMeta,
};
pub use hud::{
    AbilitySpecialEntry, AbilitySpecials, DefaultKeymap, HeroArt, HudArt, IconArt, KeyBinding,
    KeymapTemplate, MinimapArt, ShopCatalog, ShopCategory, ShopItem, ShopTab, SpecialValue,
};
pub use material::Material;
pub use model::Model;
pub use pack::{Encoded, Identity, Pack, Request, VERSION as PACK_VERSION, Writer};
pub use particle::ParticleSet;
pub use schema::{
    Asset, Compression, Kind, Link, SoundBank, SourceMap, SourceModel, SourcePanorama,
    SourceParticle, SourceSnapshot, SourceSound, Target, Tier,
};
pub use template::{HeroId, Placement, Scale, TemplateId};
pub use texture::Texture;
pub use world::{
    COLOR_LUT_BYTES, COLOR_LUT_SIZE, FowBlocker, HeightField, LightZone, MAX_WORLD_CHUNK_BYTES,
    MapFrame, PointLight, StaticPropGroup, StaticPropInstance, StaticVertex, TerrainVertex,
    WorldChunk, WorldChunkVertices, WorldCookStats, WorldLighting, ZoneShade,
};

/// BLAKE3 fingerprint of the cooker sources, dependency closure and toolchain.
pub const COOKER: [u8; 32] = *include_bytes!(concat!(env!("OUT_DIR"), "/identity"));
/// Canonical alias for the cooker source/toolchain BLAKE3 fingerprint used in pack cache keys.
pub const COOK_FINGERPRINT: [u8; 32] = COOKER;

#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    #[error("pack schema {0}, expected {version}", version = pack::VERSION)]
    Version(u16),
    #[error(
        "descriptor schema {0}, expected {version}",
        version = descriptor::DESCRIPTOR_VERSION
    )]
    DescriptorVersion(u16),
    #[error("pack identity {found}, expected {expected}")]
    Identity {
        found: Box<Identity>,
        expected: Box<Identity>,
    },
    #[error("duplicate asset or completion")]
    Duplicate,
    #[error("stale epoch or graph")]
    Stale,
    #[error("unresolved dependency")]
    Dependency,
    #[error("asset I/O: {0}")]
    Io(#[from] std::io::Error),
    #[cfg(all(feature = "cook", not(target_arch = "wasm32")))]
    #[error("installed resource: {0}")]
    Source(#[from] heatel::Error),
    #[error("import of {path} failed: {source}")]
    Import { path: String, source: Box<Error> },
    #[error("unclassified Panorama tag {tag:?} in {origin}")]
    UnclassifiedTag { tag: String, origin: String },
    #[error("missing required Panorama asset {path:?} referenced by {origin}")]
    MissingPanorama { path: String, origin: String },
    #[error("replay stream: {0}")]
    Replay(String),
    #[error("invalid {0}")]
    Invalid(&'static str),
    #[error("exceeded {0} limit")]
    Limit(&'static str),
}

impl From<gemdota2_wire::WireError> for Error {
    fn from(err: gemdota2_wire::WireError) -> Self {
        match err {
            gemdota2_wire::WireError::Invalid(s) => Self::Invalid(s),
            gemdota2_wire::WireError::Limit(s) => Self::Limit(s),
        }
    }
}

pub type Result<T> = std::result::Result<T, Error>;
