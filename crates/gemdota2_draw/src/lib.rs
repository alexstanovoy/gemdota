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

/// Hard per-chunk GPU geometry buffer ceiling (64 MiB): strictly below both
/// WebGPU core `maxStorageBufferBindingSize` (128 MiB) and `maxBufferSize` (256 MiB).
pub const MAX_GEOMETRY_CHUNK_BYTES: u64 = 64 << 20;

/// Portable WebGPU core buffer-size ceiling (256 MiB) used for device-independent
/// scene staging so Native and Web admit identical world content.
pub const PORTABLE_MAX_BUFFER_BYTES: u64 = 256 << 20;

/// Reserved dynamic offscreen overlay slots (`OverlayPageId(1..OVERLAY_STATIC_PAGE_BASE)`)
/// for offscreen blur passes, `<DOTAScenePanel>` render targets and films.
pub const OVERLAY_DYNAMIC_SLOT_COUNT: u32 = 5;

/// Live dynamic film slots (`OverlayPageId::FILMS`): outside a match both serve hero films
/// (hovered and selected); during a match one holds the minimap Fog of War overlay while the other
/// serves a hero tooltip film.
pub const MAX_FILMS: usize = OverlayPageId::FILMS.len();

/// First static (pack/owned) overlay page ID (`0` = glyph atlas, then the dynamic slots).
pub const OVERLAY_STATIC_PAGE_BASE: u32 = 1 + OVERLAY_DYNAMIC_SLOT_COUNT;

/// Dedicated 3D surface draw-bucket ceiling (shadow + opaque + water + transparent).
pub const MAX_SURFACE_BUCKETS: usize = 4096;

/// Dedicated Panorama overlay draw-run budget, independent of 3D world and particle draws.
pub const MAX_OVERLAY_DRAWS: usize = 1024;

/// Dedicated particle sprite draw-call budget, independent of 3D world and overlay draws. A missile
/// takes up to 19, so a fight of both teams, their creeps and two towers fits twice over.
pub const MAX_PARTICLE_DRAWS: usize = 512;

/// Most straight pieces the curve between two rope particles is cut into.
pub const MAX_ROPE_PIECES: u8 = 32;

pub use gemdota2_gpu_types::GameTime;
pub use gemdota2_gpu_types::overlay::{
    BLUR_ATLAS_SIZE, BLUR_GUTTER, BLUR_MAX_ATLAS_SIZE, MAX_BLUR_CLIPS, MAX_BLUR_GRADIENTS,
    MAX_BLUR_QUADS, MAX_BLUR_REGIONS, MAX_COMPLEX_CLIPS, MAX_PARTICLE_SCENES, MAX_SCENE_PANELS,
    SCENE_PANEL_ATLAS_SIZE, SCENE_PANEL_GUTTER, SCENE_PANEL_MAX_ATLAS_SIDE,
    SCENE_PANEL_MAX_CELL_SIDE, SCENE_PANEL_MAX_SIDE, blur_atlas, blur_atlas_cell,
    scene_panel_atlas_cell,
};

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
    #[error("draw budget exceeded: {0}")]
    DrawBudget(&'static str),
}
