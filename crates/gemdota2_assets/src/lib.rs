#![deny(clippy::float_arithmetic)]
//! Immutable, typed assets for the native and browser clients.
//! Only the native `cook` feature reads the player's mounted installation.
#![forbid(unsafe_code)]
pub mod appearance;
mod assets;
#[cfg(all(feature = "cache", not(target_arch = "wasm32")))]
mod cache;
#[cfg(all(feature = "cache", not(target_arch = "wasm32")))]
pub use cache::Cache;
pub mod deform;
pub use appearance::{Appearance, Selection};
pub mod material;
pub mod model;
mod pack;
mod schema;
mod template;
pub use template::{HeroId, Placement, Scale, TemplateId};
pub mod texture;
pub use material::Material;
pub use model::Model;
mod wire;
pub use assets::{AssetKey, AssetState, Assets, Census, Completion, Epoch, MissingReason};
pub use pack::{Encoded, Identity, Pack, Request, Writer};
pub use schema::{
    Asset, Compression, Kind, Link, SourceModel, SourcePanorama, SourceParticle, SourceSound, Tier,
};
pub use texture::Texture;

#[cfg(all(feature = "cook", not(target_arch = "wasm32")))]
pub mod cook;

/// BLAKE3 fingerprint of the cooker sources, dependency closure and toolchain.
pub const COOKER: [u8; 32] = *include_bytes!(concat!(env!("OUT_DIR"), "/identity"));

#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    #[error("pack schema {0}, expected {version}", version = pack::VERSION)]
    Version(u16),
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
    #[error("invalid {0}")]
    Invalid(&'static str),
    #[error("exceeded {0} limit")]
    Limit(&'static str),
}

pub type Result<T> = std::result::Result<T, Error>;
