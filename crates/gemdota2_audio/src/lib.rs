//! Soundevent evaluation and sample-stamped stereo output.

/// Stereo frames per second before device conversion.
pub const SAMPLE_RATE: u32 = 48_000;

mod time;
pub use time::{Clock, GameTime, Rate, Sample, Time};

mod clip;
mod stream;
pub use clip::{Clip, Media};

mod command;
pub use command::*;
mod mix;
pub use mix::{AudioGains, BusCategory, GroupId, Meters, MixId, Mixer, PullError, Routing};

/// Physical voices after authored limits and repeat blocking.
pub const MAX_VOICES: usize = 64;
mod cook;
mod stack;
pub use cook::{Cooker, Npc};
pub use stack::{Catalog, Control, Track};

mod draw;
pub use draw::Seed;
mod space;
pub use space::{Audience, Cue, Emitter, Listener, Perspective, Request, View};

mod engine;
pub use engine::{
    Ambience, Announcement, AudioEngine, Building, Counts, Credit, Decision, Error, Face,
    KillCredit, KillSummary, Lane, Participant, Receipt, Scape, Side, Talker, VoiceEvent,
};

mod dialogue;
pub use dialogue::{Book, Choice, Query, Reply, Speaker};

mod face;
pub use face::{Channel, Flex, Phonemes};

mod bindings;
pub use bindings::{
    Binding, Bindings, Definition, Evidence, HookId, Hooks, Inventory, Missing, Origin, Origins,
    OutcomeId, RegistryHooks, Trigger,
};

mod bank;
pub use bank::{SOUND_BANK_VERSION, SoundBank};

pub mod device;
pub use device::{DeviceMetrics, DeviceReader, DeviceSupervisor, Produced};
mod panorama;
