//! Soundevent evaluation and sample-stamped stereo output.

/// Stereo frames per second before device conversion.
pub const SAMPLE_RATE: u32 = 48_000;

mod error;
pub use error::{AudioError, Room};

mod time;
pub use time::{AudioTime, Clock, Rate, Sample, Time};

mod clip;
mod criteria;
pub mod qoa;
mod stream;
pub use clip::{Clip, Media};
pub use criteria::{Criterion, Stated, criteria};
pub use stream::{Footprint, MAX_STREAMS};

mod command;
pub use command::*;
mod mix;
pub use mix::{AudioGains, BusCategory, GroupId, Meters, MixId, Mixer, PullError, Routing};

/// Physical voices after authored limits and repeat blocking.
pub const MAX_VOICES: usize = 64;
#[cfg(feature = "cook")]
mod cook;
mod stack;
#[cfg(feature = "cook")]
pub use cook::{Cooker, Npc};
pub use stack::{Catalog, Control, Track};

mod draw;
pub use draw::Seed;
mod space;
pub use space::{Audience, Cue, Emitter, Listener, Perspective, Request, View};

mod engine;
pub use engine::{
    Ambience, Announcement, AudioEngine, Building, Counts, Credit, Decision, Error, Face,
    KillCredit, KillSummary, Lane, MapAmbience, Participant, Receipt, Scape, Side, Talker,
    VoiceEvent, Zone,
};

mod dialogue;
pub use dialogue::{Book, CONCEPTS, Candidate, Cast, Choice, Query, Reply, Speaker};
mod voice;
pub use voice::{ANNOUNCER, VOICE_BANK_SHAPE, VOICE_BANK_VERSION, VoiceBank};

mod face;
pub use face::{Channel, Flex, Phonemes};

mod sequel;
pub use sequel::Sequel;

mod bindings;
pub use bindings::{
    Binding, Bindings, Definition, Evidence, HookId, Hooks, Inventory, Missing, Origin, Origins,
    OutcomeId, RegistryHooks, Trigger, marker_name,
};

mod bank;
pub use bank::{SOUND_BANK_SHAPE, SOUND_BANK_VERSION, SoundBank};

pub mod device;
pub use device::{DeviceMetrics, DeviceReader, DeviceSupervisor, Outlet, Produced};
mod panorama;

pub(crate) fn asset(path: &str) -> Result<String, AudioError> {
    if path.is_empty()
        || path.len() > 1024
        || path.contains(['\\', ':', '\0'])
        || path.split('/').any(|v| matches!(v, "" | "." | ".."))
    {
        return Err(AudioError::InvalidAssetName {
            path: path.to_owned(),
        });
    }
    Ok(if path.ends_with("_c") {
        path.to_owned()
    } else {
        format!("{path}_c")
    })
}
