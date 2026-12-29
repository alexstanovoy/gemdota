#![forbid(unsafe_code)]
//! The films that Panorama plays: WebM files of one VP8 track without sound. The decoder gives the
//! very pixels that RFC 6386 prescribes, so a film looks the same on every host.
mod bits;
mod film;
mod filter;
mod frame;
mod header;
mod modes;
mod predict;
mod residual;
mod tables;
#[cfg(test)]
mod tests;
mod vp8;
mod webm;

pub use film::{Film, Player};
pub use frame::Frame;
pub use vp8::Decoder;

/// Longest side of a film, most frames in it, and most of them decoded in one go. A malformed file
/// costs no more than these. The films of the game have sides of 256.
pub const MAX_SIDE: usize = 512;
pub const MAX_FRAMES: usize = 4096;
pub const MAX_STEPS: usize = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    #[error("the WebM file ends within {0}")]
    Cut(&'static str),
    #[error("the WebM file has {0}")]
    Container(&'static str),
    #[error("the VP8 frame has {0}")]
    Frame(&'static str),
    #[error("the film exceeds the limit of {0}")]
    Limit(&'static str),
}
