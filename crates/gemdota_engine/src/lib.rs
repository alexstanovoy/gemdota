#![deny(clippy::float_arithmetic)]
#![no_std]

include!("../../../tools/product_guard.rs");

extern crate alloc;
mod app;
mod assets;
mod camera;
mod clock;
mod earnings;
mod facts;
mod glyph;
mod input;
mod keys;
mod picking;
mod playout;
mod queue;
mod router;
mod selection;
mod sight;
mod sound;
mod squad;
mod ui;
mod upgrade;
mod values;
mod world;

pub mod api {
    pub use super::app::{
        AegisFate, AppError, Authority, ClientApp, DraftAction, Egress, Input, KillParty,
        KillPartyKind, KillRecord, LobbyView, MatchSnapshot, News, NewsRecord, OrderRules, Outcome,
        PauseRight, Perspectives, Phase, PlaybackStatus, Reposition, RuneFate, SessionPort, Start,
        Transmission, Update, Viewpoint,
    };
    pub use super::assets::{AssetError, AssetEvent, ResidentAppearance};
    pub use super::camera::{CameraRig, TerrainGrid};
    pub use super::earnings::{Payee, gold_earned};
    pub use super::facts::CueSubject;
    pub use super::glyph::{GlyphAtlas, GlyphError};
    pub use super::input::{Action, CastSlot, InputError, Presented, RoutedOrder};
    pub use super::keys::{
        AbilityKeybind, Chord, Hotkey, KeyError, Keys, PlaybackKey, TalentPick, WHEEL_DOWN,
        WHEEL_UP, action_hotkey,
    };
    pub use super::picking::{
        AllyClick, Camera, PickError, PickMesh, Picked, PickedPickup, Picker, PickupKind,
        WorldPoint,
    };
    pub use super::playout::{
        Control, Live, Playback, PlayoutMap, Speed, StreamTime, Tick, TickRate, Timeline,
        TimingError,
    };
    pub use super::queue::{Event, Queue, QueueError, Source};
    pub use super::router::{
        AimShape, CastAim, CastPreferences, Gesture, Hover, InputRouter, KeyRoute, OnAlly,
        PointerError, PointerInput,
    };
    pub use super::selection::{
        HeroMeta, SelectionAction, SelectionScreen, compute_hero_inspect_stats,
    };
    pub use super::sight::SightEvaluator;
    pub use super::sound::{
        Marker, Order as VoiceOrder, Soundtrack, Stage as SoundStage, UnitSpeech,
    };
    pub use super::squad::{DOUBLE_PRESS_NANOS, GROUPS, GroupAct, Squad, SquadRules};
    pub use super::ui::{
        AbilityPress, BuffIcons, ChatLine, DemoContext, DemoHostCommand, Gift, HeroBonusContext,
        HeroDemoArt, HeroMark, HeroMarks, HudPress, ItemFaces, MatchHud, MinimapIcons, Purchase,
        PurchaseAvailability, Quote, QuoteParts, ResolvedDemoEvent, StatParts, Unready,
        ability_specials_from_core, hero_ability_tooltip, item_specials_from_core, placeholder,
        talent_specials_from_core, told_by_badge, upgrade_specials_from_core,
    };
    #[cfg(any(test, feature = "snapshot"))]
    pub use super::ui::{
        EffectAuditEntry, TooltipAuditEntry, all_effect_audit_entries, all_tooltip_audit_entries,
    };
    pub use super::values::Growth;
    pub use super::world::{
        ActiveEffect, CastCommit, CourierCommand, EffectChange, EffectStream, Fact, GameTime,
        LatchedRun, Moment, Occurrence, Perspective, RecentCast, ScanState, SceneBatch,
        SceneReader, SightCircle, TickContext, UnitSample, Windup, World, WorldError, WorldFrame,
        ability_key, collect_perspective_sight, has_non_attack_missile, is_attack_ability,
        is_attack_projectile, is_cycloned, is_point_only_act, orb_launch_attackers,
        unit_controllable_by,
    };
    pub use dotaoss_core::ShopAccess;
    pub const PRODUCT_SAFE: bool =
        !cfg!(any(feature = "deterministic-render", feature = "snapshot"));
    #[cfg(feature = "snapshot")]
    pub use super::clock::Manual;
    pub use super::clock::{Clock, ClockError, ClockPort, Duration, HostTime, Instant};
    pub use gemdota_gpu_types::{
        FrameHeader, Instance, InstanceKey, SceneChange, TemplateId, Transform,
        overlay::{OverlayClip, OverlayMask, OverlayQuad, OverlayRange, PaintRegion, PaintSource},
    };
    pub use gemdota_ui::draw::{GlyphAtlasStats, OverlayCut, Panorama, PanoramaError};
}
