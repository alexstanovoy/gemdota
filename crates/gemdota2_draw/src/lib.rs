//! Pure CPU→GPU frame and draw boundary shared across `gemdota2_client`,
//! `gemdota2_render`, `gemdota2_present`, and `gemdota2_testkit`.
//!
//! Strictly `wgpu`-free, `heatel`-free, and engine/feed-independent.
include!("../../../tools/product_guard.rs");

pub const PRODUCT_SAFE: bool = !cfg!(any(
    feature = "snapshot",
    feature = "fixture",
    feature = "deterministic-render"
));

/// Portable WebGPU core buffer-size ceiling (256 MiB) used for device-independent
/// scene staging so Native and Web admit identical world content.
pub const PORTABLE_MAX_BUFFER_BYTES: u64 = 256 << 20;

/// Reserved dynamic offscreen overlay slots (`OverlayPageId(1..OVERLAY_STATIC_PAGE_BASE)`)
/// for Phase B1 offscreen blur passes and `<DOTAScenePanel>` render targets.
pub const OVERLAY_DYNAMIC_SLOT_COUNT: u32 = 4;

/// First static (pack/owned) overlay page ID (`0` = glyph atlas, `1..5` = dynamic slots).
pub const OVERLAY_STATIC_PAGE_BASE: u32 = 1 + OVERLAY_DYNAMIC_SLOT_COUNT;

/// Dedicated Panorama overlay draw-run budget, independent of 3D world and particle draws.
pub const MAX_OVERLAY_DRAWS: usize = 1024;

/// Dedicated particle sprite draw-call budget, independent of 3D world and overlay draws.
pub const MAX_PARTICLE_DRAWS: usize = 128;

/// Fixed bounded offscreen atlas size for per-panel layer `blur: gaussian(...)` passes.
pub const BLUR_ATLAS_SIZE: [u32; 2] = [1024, 1024];

/// Maximum distinct blurred panels packed into the offscreen blur atlas in one frame.
pub const MAX_BLUR_REGIONS: usize = 16;

/// Maximum source quads across all active per-panel blur layers in one frame.
pub const MAX_BLUR_QUADS: usize = 512;

pub mod digest;
pub mod overlay;
mod types;

pub use digest::*;
pub use types::*;

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum DrawError {
    #[error("game time bracket must increase")]
    Time,
    #[error("invalid draw field: {0}")]
    Invalid(&'static str),
    #[error("NaN float in draw frame field: {0}")]
    NaN(&'static str),
    #[error("non-finite float in draw frame field: {0}")]
    NonFinite(&'static str),
}
