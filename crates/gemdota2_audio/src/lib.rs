//! Soundevent evaluation and sample-stamped stereo output.

/// Stereo frames per second before device conversion.
pub const SAMPLE_RATE: u32 = 48_000;

mod time;
pub use time::{Clock, GameTime, Rate, Sample, Time};

mod clip;
pub use clip::Clip;
