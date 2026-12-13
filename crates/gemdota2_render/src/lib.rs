//! The presentation side of the scene boundary. A host supplies the device, target,
//! sampled time and an ordered stream of facts already projected to one viewer.

#[cfg(all(
    gemdota_product,
    any(
        feature = "snapshot",
        feature = "fixture",
        feature = "deterministic-render"
    )
))]
compile_error!("product builds cannot enable renderer verification features");

pub const PRODUCT_SAFE: bool = !cfg!(any(
    feature = "snapshot",
    feature = "fixture",
    feature = "deterministic-render"
));
mod projection;
pub use projection::{Body, Projection};
mod upload;
pub use upload::{Upload, UploadedWorld, WorldInstance, WorldUploadStats};
mod animation;
mod cull;
mod geometry;
pub mod material;
mod gpu {
    include!(concat!(env!("OUT_DIR"), "/bindings.rs"));
}
mod overlay;
pub mod panorama;
pub mod particles;
mod pipeline;
mod renderer;
#[cfg(feature = "snapshot")]
pub mod snapshot;
mod state;
mod texture;
mod timer;

pub use renderer::Renderer;
pub use texture::Tier;
pub use timer::Timing;
mod input;
pub use input::*;

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    #[error("game time bracket must increase")]
    Time,
    #[error("animation program rejected: {0:?}")]
    Animation(gemdota2_anim::gpu::Error),
    #[error("wrong viewer epoch, expected {expected:?}, received {actual:?}")]
    Epoch { expected: Epoch, actual: Epoch },
    #[error("scene sequence gap, expected {expected}, received {actual}")]
    Sequence { expected: u64, actual: u64 },
    #[error("invalid or stale instance {0:?}")]
    Instance(InstanceId),
    #[error("invalid scene field: {0}")]
    Invalid(&'static str),
    #[error("render limit exceeded: {0}")]
    Limit(&'static str),
    #[error("invalid texture page {0:?}: {1}")]
    Page(PageId, &'static str),
    #[error("invalid overlay texture page {0:?}: {1}")]
    OverlayPage(OverlayPageId, &'static str),
    #[error("no supported block compression tier")]
    Compression,
    #[cfg(feature = "snapshot")]
    #[error("readback failed: {0}")]
    Readback(&'static str),
}
