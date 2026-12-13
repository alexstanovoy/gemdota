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
