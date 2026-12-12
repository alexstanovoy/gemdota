//! Soundevent evaluation and sample-stamped stereo output.

/// Stereo frames per second before device conversion.
pub const SAMPLE_RATE: u32 = 48_000;

mod time;
pub use time::{Clock, GameTime, Rate, Sample, Time};

mod clip;
pub use clip::{Clip, Media};

mod command;
pub use command::*;
mod mix;
pub use mix::{GroupId, Meters, MixId, Mixer, PullError, Routing};

/// Physical voices after authored limits and repeat blocking.
pub const MAX_VOICES: usize = 64;
mod cook;
mod stack;
pub use cook::{Cooker, Npc};
pub use stack::{Catalog, Track};
