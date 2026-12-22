#[cfg(feature = "cook")]
mod support;

#[cfg(feature = "cook")]
#[path = "audio/ambient.rs"]
mod ambient;
#[cfg(feature = "cook")]
#[path = "audio/bindings.rs"]
mod bindings;
#[cfg(feature = "cook")]
#[path = "audio/catalog.rs"]
mod catalog;
#[path = "audio/clock.rs"]
mod clock;
#[cfg(feature = "cook")]
#[path = "audio/content.rs"]
mod content;
#[path = "audio/coverage.rs"]
mod coverage;
#[cfg(feature = "cook")]
#[path = "audio/dialogue.rs"]
mod dialogue;
#[cfg(feature = "cook")]
#[path = "audio/engine.rs"]
mod engine;
#[cfg(feature = "cook")]
#[path = "audio/envelope.rs"]
mod envelope;
#[cfg(feature = "cook")]
#[path = "audio/high_use.rs"]
mod high_use;
#[path = "audio/media.rs"]
mod media;
#[cfg(feature = "cook")]
#[path = "audio/music.rs"]
mod music;
#[cfg(feature = "cook")]
#[path = "audio/operators.rs"]
mod operators;
#[cfg(feature = "cook")]
#[path = "audio/routing.rs"]
mod routing;
#[cfg(feature = "cook")]
#[path = "audio/stream.rs"]
mod stream;
#[cfg(feature = "cook")]
#[path = "audio/voice.rs"]
mod voice;
#[cfg(feature = "cook")]
#[path = "audio/voice_bank.rs"]
mod voice_bank;
