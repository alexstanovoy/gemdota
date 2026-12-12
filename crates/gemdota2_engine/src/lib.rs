#![deny(clippy::float_arithmetic)]
#![no_std]

#[cfg(all(
    gemdota_product,
    any(feature = "snapshot", feature = "deterministic-render")
))]
compile_error!("DotaOSS product cannot contain test features");

extern crate alloc;
mod app;
mod clock;
mod input;
mod playout;
mod queue;
mod sound;
mod world;

pub mod api {
    pub use super::app::{
        AppError, ClientApp, Input, LobbyView, Phase, SessionPort, Transmission, Update,
    };
    pub use super::input::{Action, InputError, Presented, RoutedOrder};
    pub use super::playout::{
        Control, Live, Playback, Speed, StreamTime, Tick, TickRate, TimingError,
    };
    pub use super::queue::{Event, Queue, QueueError, Source};
    pub use super::sound::{Marker, Soundtrack};
    pub use super::world::{
        Fact, GameTime, SceneBatch, SceneReader, TickContext, UnitSample, World, WorldError,
        WorldFrame,
    };
    pub const PRODUCT_SAFE: bool =
        !cfg!(any(feature = "deterministic-render", feature = "snapshot"));
    pub use super::clock::{Clock, ClockError, ClockPort, Duration, Instant};
    pub use gemdota2_gpu_types::{
        FrameHeader, Instance, InstanceKey, SceneChange, TemplateId, Transform,
    };
}
