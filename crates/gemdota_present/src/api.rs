//! Thin host-facing facade re-exported for `gemdota_native` and `gemdota_web`.
//! Hosts import strictly from `gemdota_present::api` instead of reaching into
//! `engine`, `feed`, `render`, `ui`, `audio`, `anim`, or `particles`.

pub use crate::{
    AudioGains, Client, ClientError, DEFAULT_SHADER_PRECOMPILE_BATCH, DashboardView, DrawFrame,
    FrameDigest, HostCommand, HostEvent, LocalRecording, LocalRecordings, MenuCapabilities,
    Modifiers, MountStats, OwnedPage, PRODUCT_SAFE, PageFormat, PresentError, PresentModeSetting,
    Presenter, ScreenReadiness, TransitionState, TransportStatus, feed_all_shards,
    gpu::{self, GpuContext, GpuError, SurfaceState},
    present_mode_from_wgpu, present_mode_to_wgpu,
};

#[cfg(feature = "snapshot")]
pub use crate::capture::{
    self, CaptureSession, CaptureSpec, FrameCapture, execute_capture, execute_capture_cached,
};

pub use dotaoss_proto::{HeroId, Role, SeatKey, SlotId, Team, WEBSOCKET_IDLE_CLOSE};
pub use gemdota_assets::{CursorImage, CursorKind};

pub use gemdota_engine::api::{
    AllyClick, Clock, Control, Gesture, HostTime, Input, Instant, Keys, Perspective, Phase, Speed,
    Tick,
};

#[cfg(feature = "snapshot")]
pub use gemdota_engine::api::Manual;

pub use gemdota_client::{
    BUILD_FINGERPRINT, MAX_KEPT_BYTES, MAX_PICTURE_BYTES, MAX_SESSIONS_BYTES, PLAIN_SERVER,
    account_service_descriptor, plain_server, resolve_hero_name,
};
pub use gemdota_coordinator::{
    AccountRules, AvatarBytes, Command as CoordinatorCommand, Connector, Coordinator, Descriptor,
    Dial, Features, GameAddress, GameEndpoint, GameTransport, LinkEnd, LinkId, Me, Offer,
    RequestId, Secret, TextRule, Unavailable, is_loopback_address,
};
pub use gemdota_feed::{
    Farewell, FarewellStep, HeldSeat, LocalConfig, MAX_RECORDING_BYTES, Match, MatchError,
    RECORDING_HEADER_LEN, RecordingCompatibility, Redials, check_recording_size,
    inspect_recording_preamble,
};
pub use gemdota_render::{Batching, RenderDevice, ShaderWarmProgress};
pub use gemdota_ui::{
    LocalMoment, Pointer,
    menu::{MAX_RECORDINGS, MenuPage, ProfileTab, QueueCard},
};

pub mod audio {
    pub use gemdota_audio::{
        DeviceReader, DeviceSupervisor, Outlet, SAMPLE_RATE, device::OutputFault,
    };
}
