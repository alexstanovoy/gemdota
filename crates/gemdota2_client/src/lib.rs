//! Pure-CPU, `wgpu`-free Dota 2 client presentation pipeline shared identically by
//! native Vulkan, browser WebGPU, headless servers/tests, and deterministic capture.
//!
//! Emits canonical `gemdota2_draw::DrawFrame` without any GPU, windowing, OS audio-device, or
//! browser DOM dependencies, and with feature `snapshot` its deterministic `FrameDigest`.
include!("../../../tools/product_guard.rs");

pub mod alt_overlay;
pub mod audio;
pub mod cast;
pub mod combat_floaters;
pub mod effects;
mod expression;
mod face;
mod films;
pub mod fog;
pub mod forms;
pub mod hud;
pub mod hydrate;
pub mod input;
pub mod menu;
pub mod overlay_pages;
pub(crate) mod plan;
mod portrait_effects;
mod refusal;
mod stats;
pub mod transition;
pub mod trees;
pub mod view;
pub mod world_overlay;

pub use gemdota2_audio::AudioGains;
pub use input::{HostEvent, Modifiers, TransportStatus};
pub use menu::{
    DashboardView, HostCommand, LocalRecording, LocalRecordings, MAX_HOST_COMMANDS,
    MenuCapabilities, PresentModeSetting, Search,
    accounts::{Accounts, MAX_KEPT_BYTES, ServiceType},
    avatar::{Avatar, MAX_PICTURE_BYTES},
    profile::AccountRequest,
};
pub use transition::{PendingTransitionTarget, ScreenReadiness, TransitionState};

use dotaoss_proto::{
    Aim, ClientMsg, EntityId, EventKind, Inflictor, SeatKey, ServerMsg, SlotId, Target,
    UpgradeKind, Vec2,
};
use gemdota2_anim::{
    Age, AnimIntent, Animator, BoneMatrices, DrawKey as AnimDrawKey, InstanceId as AnimInstanceId,
    MatchId as AnimMatchId, OccurrenceId as AnimOccurrenceId, Perspective as AnimPerspective,
    Phase as AnimPhase, Rate as AnimRate, Selection, SequenceGraph, SequenceId, Slot as AnimSlot,
    Timing as AnimTiming,
};
use gemdota2_assets::{
    Appearance, AssetState, Assets, BootDescriptor, Census, Completion, CursorImage, CursorKind,
    Epoch as AssetEpoch, Link, MAX_CURSOR_SIDE, Model, Pack, ParticleSet, Request, SceneCamera,
    Texture, appearance::Portrait as CookedPortrait, texture::Packing,
};
use gemdota2_audio::{
    DeviceSupervisor, Epoch as AudioEpoch, Media, Perspective as AudioPerspective, Point, Routing,
};
#[cfg(feature = "snapshot")]
use gemdota2_draw::FrameDigest;
use gemdota2_draw::{
    ActorDraw, BackdropLayer, Bone, DrawError, DrawFrame, DrawKey, DrawPass, Instance,
    OverlayFrame, OverlayPageId, OwnedPage, ParticleFrame, ParticleScenePass, PortraitBackground,
    ResidencyKey, Sample, ScenePanelPass, Transform as DrawTransform, overlay::Publication,
};
use gemdota2_engine::api::{
    Action, AllyClick, AppError, AssetEvent, Camera, CameraRig, CastSlot, Chord, Control,
    CourierCommand, DOUBLE_PRESS_NANOS, FrameHeader, Gesture, GroupAct, Hotkey, Hover, Input,
    InputError, InputRouter, Instant, KeyError, KeyRoute, Keys, MatchHud, MatchSnapshot,
    PaintRegion, PanoramaError, Phase, PickError, Picker, PointerError, PointerInput,
    SelectionScreen, Soundtrack, Speed, TerrainGrid, Tick, TickContext, TickRate, WHEEL_DOWN,
    WHEEL_UP, WorldError, WorldFrame,
};
use gemdota2_feed::{Fault, HeldSeat, Match, MatchError};
use gemdota2_gpu_types::{GameTime, InstanceKey, Transform as BracketTransform};
use gemdota2_particles::{
    Action as FxAction, ControlPoints, CpIndex, CpuParticleSim, Cue as FxCue,
    EffectId as FxEffectId, Playing, Quat as FxQuat, Start as FxStart, Vec3 as FxVec3,
    bridge::SystemDefinition, gpu::State as FxGpuState,
};
use gemdota2_ui::{Pointer, Viewport, menu::LoadingProgress};
use glam::Mat4;
use portrait_effects::PortraitEffects;
use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

pub const PRODUCT_SAFE: bool = gemdota2_engine::api::PRODUCT_SAFE && gemdota2_draw::PRODUCT_SAFE;

/// How wide and high a cursor is in the pixels of a usual display.
const CURSOR_SIDE: f64 = 32.0;

/// Diagnostic summary of subsystems hydrated from the mounted pack.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MountStats {
    pub has_pack: bool,
    pub census: Census,
    pub has_keys: bool,
    pub has_world: bool,
    pub has_terrain_grid: bool,
    pub actor_count: usize,
    pub has_hud: bool,
    pub has_menu: bool,
    pub has_audio: bool,
    pub particle_defs: usize,
    pub active_particles: usize,
    pub errors: hydrate::HydrationErrors,
}

#[derive(Debug, thiserror::Error)]
pub enum ClientError {
    #[error("match: {0}")]
    Match(#[from] MatchError),
    #[error("app: {0:?}")]
    App(AppError<Fault>),
    #[error("world: {0:?}")]
    World(WorldError),
    #[error("draw: {0}")]
    Draw(#[from] DrawError),
    #[error("assets: {0}")]
    Assets(#[from] gemdota2_assets::Error),
    #[error("audio: {0:?}")]
    Audio(gemdota2_audio::Error),
    #[error("audio mix: {0:?}")]
    AudioMix(gemdota2_audio::PullError),
    #[error("panorama: {0:?}")]
    Panorama(#[from] PanoramaError),
    #[error("ui: {0:?}")]
    Ui(#[from] gemdota2_ui::Error),
    #[error("keys: {0:?}")]
    Keys(KeyError),
    #[error("pick: {0:?}")]
    Pick(PickError),
    #[error("pointer: {0:?}")]
    Pointer(PointerError),
    #[error("pack mount did not activate residency")]
    PackResidencyInactive,
    #[error("mounted pack does not include map {0:?}")]
    MissingMap(dotaoss_proto::MapId),
}

impl From<gemdota2_audio::Error> for ClientError {
    fn from(e: gemdota2_audio::Error) -> Self {
        Self::Audio(e)
    }
}

impl From<gemdota2_audio::PullError> for ClientError {
    fn from(e: gemdota2_audio::PullError) -> Self {
        Self::AudioMix(e)
    }
}

impl From<KeyError> for ClientError {
    fn from(e: KeyError) -> Self {
        Self::Keys(e)
    }
}

impl From<PickError> for ClientError {
    fn from(e: PickError) -> Self {
        Self::Pick(e)
    }
}

impl From<PointerError> for ClientError {
    fn from(e: PointerError) -> Self {
        Self::Pointer(e)
    }
}

/// Complete output of one pure-CPU client presentation frame: canonical `DrawFrame` plus incremental
/// upload deltas, and with feature `snapshot` the deterministic `FrameDigest` of the frame.
pub struct PreparedFrame {
    pub draw: DrawFrame,
    /// Identifies `draw` for captures and tests. A player has no use for it, and hashing a frame
    /// takes longer than most stages that make one.
    #[cfg(feature = "snapshot")]
    pub digest: FrameDigest,
    pub cut: FrameHeader,
    pub phase: Phase,
    pub fog_patch: Option<fog::FogPatch>,
    pub ui_ready: bool,
    pub overlay_atlas_fresh_baseline: bool,
    pub world_overlay_ready: bool,
    pub camera: Camera,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum ActiveSurface {
    #[default]
    None,
    BootLoading,
    Dashboard,
    Settings,
    ModalOverDashboard,
    ModalOverSelection,
    ModalOverHud,
    Selection,
    Hud,
}

/// Offscreen portrait actor instance generation tag (distinct from live match entities).
const PORTRAIT_INSTANCE_GENERATION: u32 = 1;

/// What a key that selects was pressed for, which a second press looks at.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SelectKey {
    Unit(EntityId),
    Group(u8),
}

/// Persistent per-panel GPU `Animator` for an isolated `<DOTAPortrait>` / `<DOTAScenePanel>` actor.
/// One bone-merged wearable attached to an isolated offscreen portrait or showcase rig.
#[derive(Clone, PartialEq, Eq)]
pub struct PortraitWearableMerge {
    pub part: u32,
    pub bone_merge: Vec<Option<u16>>,
    pub bind_deltas: Vec<Option<cast::BoneBindDelta>>,
}

pub struct PortraitAnim {
    pub instance_key: InstanceKey,
    pub model: Link<Model>,
    pub sequence: SequenceId,
    pub program_revision: u64,
    pub animator: Animator<'static>,
    pub wearables: Vec<PortraitWearableMerge>,
    /// What follows the entrance that is still played, and when.
    next: Option<(SequenceId, GameTime)>,
    /// What the face does by itself, and since when.
    scene: Option<gemdota2_anim::face::Scene>,
    began: GameTime,
}

impl PortraitAnim {
    fn new(
        graph: &Arc<SequenceGraph>,
        request: &PortraitRigRequest<'_>,
        sequence: SequenceId,
        entrance: Option<SequenceId>,
        revision: u64,
    ) -> Option<Self> {
        let mut portrait = Self {
            instance_key: request.instance_key,
            model: request.appearance.base.model,
            sequence,
            program_revision: revision,
            animator: Animator::new_shared(Arc::clone(graph)),
            wearables: Vec::new(),
            next: None,
            scene: request.appearance.expression.as_ref().and_then(face::scene),
            began: request.anim_time,
        };
        let at = request.anim_time;
        portrait.play(request.panel_id, entrance.unwrap_or(sequence), at)?;
        if entrance.is_some() {
            let length = portrait.animator.current(AnimSlot::Base)?.duration;
            let end = GameTime(at.0.saturating_add(i64::from(length.0)));
            portrait.next = Some((sequence, end));
        }
        Some(portrait)
    }

    /// The scene the face plays by itself, and how far it is.
    fn scene(&self, now: GameTime) -> Option<(&gemdota2_anim::face::Scene, f32)> {
        let shown = now.0.saturating_sub(self.began.0).max(0);
        let scene = self.scene.as_ref()?;
        Some((scene, (shown as f64 / 1e6) as f32))
    }

    /// What the body does now: its entrance, or the pose of the panel.
    #[must_use]
    pub fn playing(&self) -> Option<SequenceId> {
        let segment = self.animator.current(AnimSlot::Base)?;
        Some(segment.sequence)
    }

    fn play(&mut self, panel: u32, sequence: SequenceId, at: GameTime) -> Option<()> {
        let key = AnimDrawKey {
            match_id: AnimMatchId(0),
            perspective: AnimPerspective(0),
            instance: AnimInstanceId(u64::from(panel)),
            occurrence: AnimOccurrenceId(1),
            role: 0,
            path: 0,
            ordinal: 0,
        };
        let intent = AnimIntent {
            selection: Selection::Named(sequence),
            phase: AnimPhase::Rest,
            key,
            timing: AnimTiming {
                at,
                age: Age::ZERO,
                rate: AnimRate::NORMAL,
            },
        };
        self.animator.start(AnimSlot::Base, intent).ok().map(drop)
    }

    /// Goes over from the entrance to the pose of the panel once it is through.
    fn advance(&mut self, panel: u32, now: GameTime) {
        let Some((sequence, at)) = self.next.filter(|(_, at)| *at <= now) else {
            return;
        };
        // Nothing hears the marks of a portrait, but they must be passed in order.
        while let Some(due) = self.animator.next_marker().filter(|due| due.at < at) {
            if self.animator.fire(due).is_none() {
                break;
            }
        }
        self.next = None;
        if self.play(panel, sequence, at).is_some() {
            self.program_revision = self.program_revision.wrapping_add(1);
        }
    }
}

/// Resolve a hero key, short slug, or numeric ID against `dotaoss_core::HEROES`
/// with zero per-hero hardcoding.
#[must_use]
pub fn resolve_hero_name(input: &str) -> Option<dotaoss_proto::HeroId> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(raw) = trimmed.parse::<u16>() {
        return dotaoss_core::hero_def(dotaoss_proto::HeroId(raw)).map(|d| d.id);
    }
    let norm = trimmed.to_ascii_lowercase().replace([' ', '-'], "_");
    dotaoss_core::HEROES
        .iter()
        .find(|def| {
            def.key.eq_ignore_ascii_case(&norm)
                || def
                    .key
                    .rsplit_once("_hero_")
                    .is_some_and(|(_, slug)| slug.eq_ignore_ascii_case(&norm))
        })
        .map(|def| def.id)
}

/// Where the unit is that the camera stays over when it follows one: that whose portrait is held,
/// else the hero that is played or watched.
fn subject(
    frame: &WorldFrame<'_>,
    watched: Option<SlotId>,
    held: Option<EntityId>,
) -> Option<Vec2> {
    let held = held.and_then(|id| frame.unit(id));
    held.map(|unit| unit.position())
        .or_else(|| Some(frame.hero(watched?)?.position()))
}

#[derive(Clone, Copy, Debug)]
struct MarqueeDrag {
    start: [u32; 2],
    current: [u32; 2],
    active: bool,
    /// The unit under the press, which a click selects wherever the mouse is let go.
    pressed: Option<EntityId>,
}

/// Pure-CPU Dota 2 client coordinator owning match session, input routing, camera,
/// pack hydration, animation rigs/poses, particle sims, FoW grid, Panorama HUD, and audio.
pub struct Client {
    /// Whether the end of this match is written down.
    is_end_noted: bool,
    session: Match,
    camera: CameraRig,
    terrain: TerrainGrid,
    router: InputRouter,
    keymap_template: Option<String>,
    custom_keys: bool,
    custom_terrain: bool,
    hud: hud::HudStage,
    world_overlay: world_overlay::WorldOverlayStage,
    menu: menu::MenuStage,
    modal_surface: Option<hud::UiSurface>,
    last_active_surface: ActiveSurface,
    last_ready_surface: ActiveSurface,
    cast: cast::Cast,
    effects: effects::EffectStage,
    trees: trees::Trees,
    alt_overlay: alt_overlay::AltOverlay,
    fog: fog::FogGrid,
    audio: audio::AudioStage,
    hydration_cache: Option<Arc<hydrate::HydrationCache>>,
    hydrated: hydrate::Hydrated,
    overlay_pages: overlay_pages::OverlayPageRegistry,
    films: films::Films,
    requested_templates: BTreeSet<String>,
    requested_heroes: BTreeSet<dotaoss_proto::HeroId>,
    requested_abilities: BTreeSet<dotaoss_proto::AbilityId>,
    requested_items: BTreeSet<dotaoss_proto::ItemId>,
    requested_templates_rev: u64,
    active_match_plan: BTreeSet<String>,
    unplanned_reactive_templates: u64,
    /// Another match is to come, for which what only earlier ones had is still held.
    is_turnover_due: bool,
    shard_plan_cache: RefCell<Option<(plan::ShardPlanKey, plan::CachedShardPlan)>>,
    portrait_graphs: BTreeMap<Link<Model>, Option<Arc<SequenceGraph>>>,
    /// The portraits that show an illusion, and which.
    illusion_portraits: BTreeMap<InstanceKey, EntityId>,
    /// Live world actor keys that currently have `StatusFlags::INVISIBLE`.
    invisible_units: BTreeSet<InstanceKey>,
    /// Last alive animation timestamp per portrait panel, used to freeze dead portraits.
    portrait_alive_times: BTreeMap<u32, GameTime>,
    /// Frozen animation timestamp locked when the inspected portrait unit dies.
    portrait_frozen_times: BTreeMap<u32, GameTime>,
    portrait_animators: BTreeMap<u32, PortraitAnim>,
    faces: face::Faces,
    ui_particle_defs: BTreeMap<Link<ParticleSet>, Option<Arc<SystemDefinition>>>,
    ui_particle_sims: BTreeMap<UiEmitterKey, UiEmitter>,
    portrait_effects: PortraitEffects,
    viewport: [u32; 2],
    cursor: [u32; 2],
    pointer_in_world: bool,
    /// What the cursor tells while it is over the world.
    world_cursor: CursorKind,
    hovered_unit: Option<EntityId>,
    /// The unit the camera stays over while its portrait is held.
    held_portrait: Option<EntityId>,
    marquee: Option<MarqueeDrag>,
    floaters: combat_floaters::CombatFloaters,
    last_select_key_tap: Option<(SelectKey, Instant)>,
    unit_combat_meta: BTreeMap<String, gemdota2_assets::UnitCombatMeta>,
    pan_keys: [bool; 4],
    ally_click: AllyClick,
    last_epoch: Option<u64>,
    /// The last frame was advanced and has not sounded yet.
    unsounded: bool,
    last_mounted_pack_graph: Option<[u8; 32]>,
    active_map_id: Option<dotaoss_proto::MapId>,
    loaded_hud_map_id: Option<dotaoss_proto::MapId>,
    /// Whether the picture of the minimap is the one that looks like the ground.
    minimap_is_realistic: bool,
    loaded_terrain_map_id: Option<dotaoss_proto::MapId>,
    pending_transition: Option<transition::PendingLocalMatch>,
    transition_committed: bool,
    gpu_upload_barrier: bool,
    live_match_gpu_ready: bool,
    boot_error: Option<String>,
    boot_error_from_loader: bool,
    failed_boot_ordinals: BTreeSet<usize>,
    last_load_error: Option<String>,
    load_error_from_loader: bool,
    failed_load_ordinals: BTreeSet<usize>,
    menu_idle_frames: u32,
    cpu_residency_budget: u64,
    pending_evictions: Vec<gemdota2_assets::BucketId>,
    readmitted: BTreeSet<gemdota2_assets::BucketId>,
    pending_cache_drops: Vec<gemdota2_assets::BucketId>,
    /// The scene and the menu that were last looked through for letters without a font.
    last_glyph_check: (u64, Option<u64>),
    initial_camera_framed: bool,
    ctrl_held: bool,
    /// The key that selects the player's hero while it is down, and since when.
    held_hero_key: Option<(Chord, Instant)>,
    /// Whether the player's hero was dead in the last frame.
    hero_was_dead: bool,
    /// The match whose courier was told whether to deliver by itself, and what it was told.
    told_courier: Option<(u64, bool)>,
    scene_revision: u64,
    #[cfg(feature = "snapshot")]
    last_digest: Option<FrameDigest>,
    #[cfg(feature = "snapshot")]
    ordered: Vec<String>,
    input_errors: u64,
    /// What the last order that cast something cast it from.
    asked: Option<CastSlot>,
    pending_scrub_seek: Option<(Instant, Tick)>,
    last_at: Instant,
    settings_requested: bool,
    /// When the player was last told that the connection is being made again.
    link_told: Option<Instant>,
    /// How many sessions there have been before this one. Each counts its epochs from the beginning.
    sessions_before: u64,
    shader_warm_progress: Option<(u32, u32)>,
    overlay_atlas_generation: u64,
    overlay_glyph_side: u32,
}

impl Client {
    #[must_use]
    pub fn new(session: Match, at: Instant, viewport: [u32; 2]) -> Self {
        let clamped = [viewport[0].max(1), viewport[1].max(1)];
        Self {
            is_end_noted: false,
            session,
            camera: CameraRig::new(at, Vec2::ZERO),
            terrain: TerrainGrid::default(),
            router: InputRouter::new(Keys::default()),
            keymap_template: None,
            custom_keys: false,
            custom_terrain: false,
            hud: hud::HudStage::default(),
            world_overlay: world_overlay::WorldOverlayStage::default(),
            menu: menu::MenuStage::default(),
            modal_surface: None,
            last_active_surface: ActiveSurface::None,
            last_ready_surface: ActiveSurface::None,
            cast: cast::Cast::default(),
            effects: effects::EffectStage::default(),
            trees: trees::Trees::default(),
            alt_overlay: alt_overlay::AltOverlay::default(),
            fog: fog::FogGrid::new(fog::FOG_GRID_SIZE),
            audio: audio::AudioStage::silent(at),
            hydration_cache: None,
            hydrated: hydrate::Hydrated::default(),
            overlay_pages: overlay_pages::OverlayPageRegistry::new(),
            films: films::Films::default(),
            requested_templates: BTreeSet::new(),
            requested_heroes: BTreeSet::new(),
            requested_abilities: BTreeSet::new(),
            requested_items: BTreeSet::new(),
            requested_templates_rev: 0,
            active_match_plan: BTreeSet::new(),
            unplanned_reactive_templates: 0,
            is_turnover_due: false,
            shard_plan_cache: RefCell::new(None),
            portrait_graphs: BTreeMap::new(),
            illusion_portraits: BTreeMap::new(),
            invisible_units: BTreeSet::new(),
            portrait_alive_times: BTreeMap::new(),
            portrait_frozen_times: BTreeMap::new(),
            portrait_animators: BTreeMap::new(),
            faces: face::Faces::default(),
            ui_particle_defs: BTreeMap::new(),
            ui_particle_sims: BTreeMap::new(),
            portrait_effects: PortraitEffects::default(),
            viewport: clamped,
            cursor: [clamped[0] / 2, clamped[1] / 2],
            pointer_in_world: false,
            world_cursor: CursorKind::Default,
            hovered_unit: None,
            held_portrait: None,
            marquee: None,
            floaters: combat_floaters::CombatFloaters::default(),
            last_select_key_tap: None,
            unit_combat_meta: BTreeMap::new(),
            pan_keys: [false; 4],
            ally_click: AllyClick::Follow,
            last_epoch: None,
            unsounded: false,
            last_mounted_pack_graph: None,
            active_map_id: None,
            loaded_hud_map_id: None,
            minimap_is_realistic: false,
            loaded_terrain_map_id: None,
            pending_transition: None,
            transition_committed: false,
            gpu_upload_barrier: false,
            live_match_gpu_ready: false,
            boot_error: None,
            boot_error_from_loader: false,
            failed_boot_ordinals: BTreeSet::new(),
            last_load_error: None,
            load_error_from_loader: false,
            failed_load_ordinals: BTreeSet::new(),
            menu_idle_frames: 0,
            cpu_residency_budget: 256 << 20,
            pending_evictions: Vec::new(),
            readmitted: BTreeSet::new(),
            pending_cache_drops: Vec::new(),
            last_glyph_check: (0, None),
            initial_camera_framed: false,
            ctrl_held: false,
            held_hero_key: None,
            hero_was_dead: false,
            told_courier: None,
            scene_revision: 1,
            #[cfg(feature = "snapshot")]
            last_digest: None,
            #[cfg(feature = "snapshot")]
            ordered: Vec::new(),
            input_errors: 0,
            asked: None,
            pending_scrub_seek: None,
            last_at: at,
            settings_requested: false,
            link_told: None,
            sessions_before: 0,
            shader_warm_progress: None,
            overlay_atlas_generation: 0,
            overlay_glyph_side: hud::glyph_atlas_side_for_viewport(clamped),
        }
    }

    /// Update boot-time shader precompilation progress `(compiled, total)` driven by `Presenter`.
    /// While `total > 0 && compiled < total`, `screen_ready()` stays `Loading`, interactive input
    /// is blocked, and `#BootLoadingOverlay` renders live progress for Menu, Match, and Replay boots.
    pub fn set_shader_warm_progress(&mut self, compiled: u32, total: u32) {
        let next = Some((compiled, total));
        let overlay = (total > 0 && compiled < total).then_some((compiled, total));
        let menu_changed = self.menu.set_shader_loading(overlay);
        if overlay.is_some() && !self.menu.has_boot_loading() {
            self.hydrated.boot_loading_attempt_version = None;
            if self.shaders_ready() {
                // A newly attached GPU starts over after the previous one dropped the screen.
                self.hydrated.boot_loading_hydrated = false;
            }
        }
        if self.shader_warm_progress != next || menu_changed {
            self.shader_warm_progress = next;
            self.bump_scene_revision();
        }
    }

    /// Current boot-time shader precompilation progress `(compiled, total)`, if a GPU is attached.
    #[must_use]
    pub fn shader_warm_progress(&self) -> Option<(u32, u32)> {
        self.shader_warm_progress
    }

    /// Whether boot-time shader precompilation has completed (or no GPU device is attached).
    #[must_use]
    pub fn shaders_ready(&self) -> bool {
        self.shader_warm_progress
            .is_none_or(|(compiled, total)| total == 0 || compiled >= total)
    }

    /// Whether the boot-time shader compilation screen is currently blocking normal rendering.
    #[must_use]
    pub fn boot_shader_loading_active(&self) -> bool {
        self.boot_error.is_none() && !self.shaders_ready()
    }

    /// Attach a shared immutable `HydrationCache` keyed by `Pack::graph()`.
    pub fn set_hydration_cache(&mut self, cache: Arc<hydrate::HydrationCache>) {
        self.hydrated.shared_cache = Some(Arc::clone(&cache));
        self.hydration_cache = Some(cache);
    }

    pub(crate) fn bump_scene_revision(&mut self) {
        self.scene_revision = self.scene_revision.wrapping_add(1).max(1);
    }

    /// Run `f` against `self.session` with shared tick observers (`Cast`, `EffectStage`,
    /// `AudioStage`) wired cleanly without duplicating split-borrow plumbing.
    pub(crate) fn observe_session<R>(
        &mut self,
        f: impl FnOnce(&mut Match, &mut dyn FnMut(TickContext<'_>)) -> R,
    ) -> R {
        let seat = self.session.app().authority().seat;
        self.observe_session_from(seat, f)
    }

    /// The same for a call that itself takes the viewer to another seat.
    pub(crate) fn observe_session_from<R>(
        &mut self,
        seat: Option<SlotId>,
        f: impl FnOnce(&mut Match, &mut dyn FnMut(TickContext<'_>)) -> R,
    ) -> R {
        self.audio.seat = seat;
        let audience = combat_floaters::Audience {
            hitter: seat,
            earner: seat.or(self.session.app().viewpoint().focus),
            damage: self.menu.shows_damage_numbers(),
        };
        let hitters = audience
            .earner
            .map_or(effects::Hitters::All, effects::Hitters::One);
        let floaters = &mut self.floaters;
        let audio = &mut self.audio;
        let effects = &mut self.effects;
        let cast = &mut self.cast;
        let trees = &mut self.trees;
        let terrain = &self.terrain;
        let requested_items = &mut self.requested_items;
        let requested_abilities = &mut self.requested_abilities;
        let mut requested_changed = false;
        let mut on_tick = |ctx: TickContext<'_>| {
            for fact in ctx.facts() {
                match fact.event() {
                    EventKind::ItemUsed { item, .. } => {
                        requested_changed |= requested_items.insert(*item);
                    }
                    EventKind::AbilityCast { ability, .. } => {
                        requested_changed |= requested_abilities.insert(*ability);
                    }
                    _ => {}
                }
            }
            cast.observe_tick(&ctx);
            trees.observe_tick(&ctx);
            effects.observe_tick(terrain, &ctx);
            effects.observe_last_hits(terrain, &ctx, hitters, |unit| cast.fallen(unit));
            audio.observe_tick(terrain, &ctx);
            floaters.observe(&ctx, audience);
        };
        let out = f(&mut self.session, &mut on_tick);
        if requested_changed {
            self.requested_templates_rev = self.requested_templates_rev.wrapping_add(1);
        }
        out
    }

    /// Mount a validated Pack v13 manifest into `ClientApp`'s single `Resources` residency owner.
    /// Returns the allocated `AssetEpoch`. `BootDescriptor` and `MatchDescriptor` hydrate
    /// automatically when their `boot` and `match_core` buckets publish.
    pub fn mount_pack(&mut self, at: Instant, pack: Arc<Pack>) -> Result<AssetEpoch, ClientError> {
        let next_graph = pack.graph();
        let same_pack = self.last_mounted_pack_graph == Some(next_graph);
        self.observe_session(|session, obs| {
            session.asset_with(at, AssetEvent::Mount { pack }, obs)
        })?;
        self.unit_combat_meta.clear();
        self.last_mounted_pack_graph = Some(next_graph);
        if same_pack {
            // Same pack graph remounted (e.g. Menu -> Local Replay): preserve mounted UI,
            // `OverlayPageRegistry` slots, pre-warmed rigs, and `last_ready_surface` so the live
            // Dashboard stays held with zero overlay desync and zero HUD/Dashboard re-parse.
            self.audio.clear();
            self.reset_session_state(at, false);
            self.is_turnover_due = true;
            self.pending_transition = None;
            self.transition_committed = false;
            self.live_match_gpu_ready = false;
            self.failed_boot_ordinals.clear();
            self.failed_load_ordinals.clear();
            self.hydrated.last_residency_version = 0;
            self.hydrated.hud_attempt_version = None;
            self.hydrated.world_bars_attempt_version = None;
            self.hydrated.boot_loading_attempt_version = None;
            self.hydrated.dashboard_attempt_version = None;
            self.hydrated.settings_attempt_version = None;
            self.hydrated.selection_attempt_version = None;
            self.invalidate_shard_plan_cache();
            self.bump_scene_revision();
        } else {
            self.reset_session_state(at, true);
        }
        let epoch = self
            .session
            .app()
            .assets()
            .ok_or(ClientError::PackResidencyInactive)?
            .epoch();
        Ok(epoch)
    }

    /// Nothing that is under way goes on in the next match. That one may have the same units and the
    /// same epoch, so nothing else tells what is of which.
    pub(crate) fn leave_match(&mut self) {
        self.sessions_before += 1;
        self.audio.clear();
        self.effects.leave_match();
    }

    /// Let go of all that is of the session that is left.
    fn forget_session(&mut self, at: Instant) {
        self.leave_match();
        self.last_epoch = None;
        self.initial_camera_framed = false;
        self.pending_transition = None;
        self.transition_committed = false;
        self.live_match_gpu_ready = false;
        self.faces = face::Faces::default();
        self.reset_session_state(at, false);
        self.hud.reset_match_state();
        self.cast.reset_match_entities();
        self.is_turnover_due = true;
        self.clear_requested_templates();
        self.invalidate_shard_plan_cache();
    }

    /// Which of all sessions the match on the screen is of. Nothing without one.
    #[must_use]
    pub fn shown_session(&self) -> Option<u64> {
        let has_match = self.session.app().latest_tick().is_some();
        has_match.then_some(self.sessions_before)
    }

    /// Unified per-match / per-pack reset helper shared across `mount_pack`, `launch_local`,
    /// `reset_network`, and `open_recording`.
    pub(crate) fn reset_session_state(&mut self, at: Instant, reset_hydrated: bool) {
        self.router.cancel();
        self.floaters.clear();
        self.trees.forget_falls();
        self.menu.clear_searching();
        self.menu.set_dashboard_over_match(false);
        self.modal_surface = None;
        self.last_active_surface = ActiveSurface::None;
        self.settings_requested = false;
        self.pointer_in_world = false;
        self.hovered_unit = None;
        self.marquee = None;
        self.held_portrait = None;
        self.camera.set_follow(at, false, None);
        self.last_select_key_tap = None;
        self.asked = None;
        self.pending_scrub_seek = None;
        self.link_told = None;
        self.last_at = at;
        self.fog.invalidate();
        if reset_hydrated {
            self.audio.unmount();
            self.hydrated = hydrate::Hydrated {
                shared_cache: self.hydration_cache.clone(),
                ..hydrate::Hydrated::default()
            };
            self.loaded_hud_map_id = None;
            self.loaded_terrain_map_id = None;
            self.pending_transition = None;
            self.transition_committed = false;
            self.boot_error = None;
            self.boot_error_from_loader = false;
            self.failed_boot_ordinals.clear();
            self.last_load_error = None;
            self.load_error_from_loader = false;
            self.failed_load_ordinals.clear();
            self.last_ready_surface = ActiveSurface::None;
            self.live_match_gpu_ready = false;
            self.menu_idle_frames = 0;
            self.active_match_plan.clear();
            self.overlay_pages.reset();
            self.clear_requested_templates();
            self.portrait_graphs.clear();
            self.portrait_animators.clear();
            self.faces = face::Faces::default();
            self.ui_particle_defs.clear();
            self.ui_particle_sims.clear();
            self.portrait_effects = PortraitEffects::default();
            self.cast.reset();
            self.effects.reset_compiled();
            self.hud.clear();
            self.world_overlay.clear();
            self.menu.clear();
            if !self.custom_terrain {
                self.terrain = TerrainGrid::default();
                self.effects.set_terrain(&self.terrain);
                self.camera.reset_height();
            }
            self.bump_scene_revision();
        }
    }

    /// Publish one verified decoded shard completion into `ClientApp`'s causally ordered queue.
    /// Stale completions are ignored without error.
    pub fn on_pack_ready(
        &mut self,
        at: Instant,
        completion: Completion,
    ) -> Result<(), ClientError> {
        let ordinal = completion.request().ordinal();
        let before = self.session.app().residency_version();
        self.observe_session(|session, obs| {
            session.asset_with(at, AssetEvent::Ready(completion), obs)
        })?;
        if self.session.app().residency_version() != before {
            self.bump_scene_revision();
            // Only auto-clear errors that `on_pack_failed` itself recorded once every
            // failed bucket recovers to `Ready`; NEVER erase permanent hydration errors
            // (PanoramaShared / missing boot manifest / Dashboard mount) or match-launch aborts.
            self.failed_boot_ordinals.remove(&ordinal);
            self.failed_load_ordinals.remove(&ordinal);
            if self.boot_error_from_loader && self.failed_boot_ordinals.is_empty() {
                self.boot_error = None;
                self.boot_error_from_loader = false;
            }
            if self.load_error_from_loader && self.failed_load_ordinals.is_empty() {
                self.last_load_error = None;
                self.load_error_from_loader = false;
            }
        }
        Ok(())
    }

    /// Mark one shard request as failed or rejected in `ClientApp`'s causally ordered queue.
    /// If a `Blocking` shard for an active local-match transition fails, aborts the transition
    /// cleanly with a visible error rather than committing a broken screen.
    pub fn on_pack_failed(
        &mut self,
        at: Instant,
        request: Request,
        rejected: bool,
    ) -> Result<(), ClientError> {
        let abort_blocking = self.pending_transition.is_some() && self.is_blocking_shard(request);
        let is_blocking = abort_blocking || self.is_blocking_shard(request);
        let before = self.session.app().residency_version();
        let event = if rejected {
            AssetEvent::Rejected(request)
        } else {
            AssetEvent::FetchFailed(request)
        };
        self.observe_session(|session, obs| session.asset_with(at, event, obs))?;
        if self.session.app().residency_version() != before {
            self.bump_scene_revision();
        }
        if abort_blocking {
            let kind = if rejected { "rejected" } else { "failed" };
            self.abort_pending_transition(format!(
                "Asset shard {} {kind}; match launch aborted",
                request.ordinal()
            ));
        } else if is_blocking {
            let kind = if rejected { "rejected" } else { "failed" };
            let msg = format!("Asset load error: Asset shard {} {kind}", request.ordinal());
            self.last_load_error = Some(msg.clone());
            self.load_error_from_loader = true;
            self.failed_load_ordinals.insert(request.ordinal());
            // Promote a rejected or retry-exhausted blocking bucket to full-screen
            // `boot_error` ONLY during true cold boot (`!self.menu.has_dashboard()`); once the
            // Dashboard is already live, post-boot Settings/scene/particle failures stay in
            // non-blocking `last_load_error` so the working Dashboard is never covered.
            if self.menu.shows_dashboard(self.phase())
                && !self.menu.has_dashboard()
                && (self.boot_error.is_none() || self.boot_error_from_loader)
            {
                self.boot_error = Some(msg.clone());
                self.boot_error_from_loader = true;
                self.failed_boot_ordinals.insert(request.ordinal());
                self.menu.report_host_error(msg);
            }
        }
        Ok(())
    }

    /// Current asset residency summary for the mounted pack.
    #[must_use]
    pub fn last_instant(&self) -> Instant {
        self.last_at
    }

    #[must_use]
    pub fn pack_census(&self) -> Option<Census> {
        self.session
            .app()
            .assets()
            .map(gemdota2_assets::Assets::census)
    }

    /// Drain evicted [`gemdota2_assets::BucketId`]s so native/web hosts reset them in `Loader`
    /// via `Loader::mark_evicted` before the next `sync_wants`.
    pub fn take_evicted_buckets(&mut self) -> Vec<gemdota2_assets::BucketId> {
        std::mem::take(&mut self.pending_evictions)
    }

    /// Drain bucket IDs whose CPU GPU/rig blobs were released so native hosts can also drop
    /// their decoded-cache copy and return the freed `AlignedBuf` RAM immediately.
    pub fn take_released_blob_buckets(&mut self) -> Vec<gemdota2_assets::BucketId> {
        std::mem::take(&mut self.pending_cache_drops)
    }

    /// Iterate every [`gemdota2_assets::SourceModel`] link whose [`SequenceGraph`] is already
    /// hydrated and cached in CPU memory (safe for per-entry CPU source blob release).
    pub fn cached_sequence_graph_sources(
        &self,
    ) -> impl Iterator<Item = gemdota2_assets::Link<gemdota2_assets::SourceModel>> + '_ {
        self.hydrated
            .sequence_graphs
            .iter()
            .filter_map(|(&link, graph)| graph.is_some().then_some(link))
    }

    /// Count of hydrated `SequenceGraph`s (used as a cheap steady-frame watermark).
    #[must_use]
    pub fn cached_sequence_graph_count(&self) -> usize {
        self.hydrated.sequence_graphs.len()
    }

    /// Release GPU/rig bulk payloads strictly for individual consumed pack entry slots whose
    /// GPU upload or rig decode has completed, capping retained-payload arena repacking to
    /// `max_repack_bytes` per call so multi-bucket compaction spreads smoothly across steady
    /// frames. Returns freed CPU RAM bytes.
    pub fn release_consumed_blobs(
        &mut self,
        at: Instant,
        consumed_slots: Vec<usize>,
        touched_buckets: Vec<gemdota2_assets::BucketId>,
        max_repack_bytes: usize,
    ) -> u64 {
        let has_pending_repacks = self
            .session
            .app()
            .assets()
            .is_some_and(gemdota2_assets::Assets::has_pending_repacks);
        if consumed_slots.is_empty() && !has_pending_repacks {
            return 0;
        }
        let before = self
            .session
            .app()
            .assets()
            .map_or(0, |a| a.census().resident_bytes);
        if self
            .observe_session(|session, obs| {
                session.asset_with(
                    at,
                    AssetEvent::ReleaseBlobs {
                        slots: consumed_slots,
                        max_repack_bytes,
                    },
                    obs,
                )
            })
            .is_ok()
        {
            self.pending_cache_drops.extend(touched_buckets);
        }
        let after = self
            .session
            .app()
            .assets()
            .map_or(0, |a| a.census().resident_bytes);
        before.saturating_sub(after)
    }

    /// Advance the deterministic LRU clock on currently active buckets.
    pub fn touch_buckets(&mut self, at: Instant, buckets: Vec<gemdota2_assets::BucketId>) {
        if buckets.is_empty() {
            return;
        }
        drop(self.observe_session(|session, obs| {
            session.asset_with(at, AssetEvent::TouchBuckets(buckets), obs)
        }));
    }

    /// Evict specific buckets back to `Pending` and enqueue them for `Loader::mark_evicted`.
    pub fn evict_buckets(
        &mut self,
        at: Instant,
        buckets: Vec<gemdota2_assets::BucketId>,
    ) -> Vec<gemdota2_assets::BucketId> {
        if buckets.is_empty() {
            return Vec::new();
        }
        let before = self.session.app().residency_version();
        let evicted = buckets.clone();
        if self
            .observe_session(|session, obs| {
                session.asset_with(at, AssetEvent::EvictBuckets(buckets), obs)
            })
            .is_ok()
        {
            self.pending_evictions.extend(evicted.iter().copied());
            self.pending_cache_drops.extend(evicted.iter().copied());
            if self.session.app().residency_version() != before {
                if let (Some(pack), Some(assets)) =
                    (self.session.app().pack(), self.session.app().assets())
                {
                    let before_ptex = self.hydrated.particle_textures.len();
                    self.hydrated.particle_textures.retain(|&link| {
                        pack.key(link).is_some_and(|k| {
                            !matches!(assets.get(k), gemdota2_assets::AssetState::Pending)
                        })
                    });
                    if self.hydrated.particle_textures.len() != before_ptex {
                        self.hydrated.compiled_fx_rev = 0;
                        self.hydrated.particles_hydrated = false;
                    }
                }
                self.invalidate_shard_plan_cache();
                self.bump_scene_revision();
            }
            evicted
        } else {
            Vec::new()
        }
    }

    /// Compute the pinned bucket set that must never be LRU-evicted while active (Boot, Menu,
    /// Settings, HudIcons, active Dashboard scenes, plus active/pending match buckets).
    #[must_use]
    pub fn pinned_buckets(&self) -> BTreeSet<gemdota2_assets::BucketId> {
        let mut pinned = BTreeSet::new();
        let Some(pack) = self.session.app().pack() else {
            return pinned;
        };
        let mut seeds = Vec::new();
        seeds.extend_from_slice(pack.plan_buckets(gemdota2_assets::Screen::Boot));
        seeds.extend_from_slice(pack.plan_buckets(gemdota2_assets::Screen::Menu));
        seeds.extend_from_slice(pack.plan_buckets(gemdota2_assets::Screen::Settings));
        seeds.extend_from_slice(pack.plan_buckets(gemdota2_assets::Screen::HudIcons));
        for scene in &self.hydrated.needed_scene_worlds {
            seeds.extend_from_slice(pack.scene_buckets(scene));
        }
        let in_match = matches!(
            self.phase(),
            Phase::Starting | Phase::Playing | Phase::Ended(_)
        );
        if in_match || self.pending_transition.is_some() {
            seeds.extend_from_slice(pack.plan_buckets(gemdota2_assets::Screen::MatchCore));
            if let Some(map) = self.target_match_map_id() {
                seeds.extend_from_slice(pack.map_buckets(map.0));
            }
            let (heroes, _) = self.active_heroes_and_abilities();
            for hero in heroes {
                seeds.extend_from_slice(pack.hero_buckets(hero.0));
            }
        }
        for req in pack.expand_bucket_requests(&seeds, AssetEpoch::new(1)) {
            pinned.insert(req.bucket());
        }
        pinned
    }

    /// Evict least-recently-used unpinned buckets until `census.resident_bytes` fits within
    /// `cpu_residency_budget`. Returns the evicted [`gemdota2_assets::BucketId`]s.
    pub fn enforce_residency_budget(&mut self, at: Instant) -> Vec<gemdota2_assets::BucketId> {
        let pinned = self.pinned_buckets();
        let to_evict = match self.session.app().assets() {
            Some(assets) => assets.plan_lru_evictions(&pinned, self.cpu_residency_budget),
            None => Vec::new(),
        };
        self.evict_buckets(at, to_evict)
    }

    /// Evict blob-released match/map/unit/hero buckets when leaving a match or switching maps
    /// so re-entry cleanly streams fresh CPU vertex/texture/rig blobs with zero pop-in.
    /// Evict `Ready` buckets whose CPU GPU/rig blobs were already released (`include_all = true`
    /// on GPU device loss so UI/Menu/Scene buckets re-upload cleanly; `false` on match leave so
    /// persistent GPU-resident Menu/Scene assets stay hot).
    pub fn evict_blob_released_buckets(
        &mut self,
        at: Instant,
        include_all: bool,
    ) -> Vec<gemdota2_assets::BucketId> {
        let to_evict = {
            let app = self.session.app();
            let (Some(pack), Some(assets)) = (app.pack(), app.assets()) else {
                return Vec::new();
            };
            pack.buckets()
                .iter()
                .enumerate()
                .filter_map(|(i, spec)| {
                    let bid = gemdota2_assets::BucketId(i as u16);
                    let eligible = include_all
                        || matches!(
                            spec.role,
                            gemdota2_assets::BucketRole::MatchCore
                                | gemdota2_assets::BucketRole::MapCommon
                                | gemdota2_assets::BucketRole::MapDemo
                                | gemdota2_assets::BucketRole::MapDota
                                | gemdota2_assets::BucketRole::UnitsCommon
                                | gemdota2_assets::BucketRole::UnitsLane
                                | gemdota2_assets::BucketRole::UnitsNeutrals
                                | gemdota2_assets::BucketRole::UnitsRoshan
                                | gemdota2_assets::BucketRole::UnitsExtras
                                | gemdota2_assets::BucketRole::Hero
                                | gemdota2_assets::BucketRole::HeroShared
                                | gemdota2_assets::BucketRole::Item
                        );
                    (eligible && assets.is_bucket_blob_released(bid)).then_some(bid)
                })
                .collect()
        };
        self.evict_buckets(at, to_evict)
    }

    /// Load again all that only the lost GPU held. The screen is not ready until it is back, for
    /// it shows pictures that earlier screens had asked for.
    pub fn readmit_released_buckets(&mut self, at: Instant) {
        let evicted = self.evict_blob_released_buckets(at, true);
        self.readmitted.extend(evicted);
        self.invalidate_shard_plan_cache();
    }

    /// Whether the screen can be drawn on the GPU that took the place of a lost one.
    pub fn readmission_done(&mut self) -> bool {
        if self.readmitted.is_empty() {
            return true;
        }
        if !self.is_screen_ready() {
            return false;
        }
        self.readmitted.clear();
        self.invalidate_shard_plan_cache();
        true
    }

    #[must_use]
    pub fn is_live_match_gpu_ready(&self) -> bool {
        self.live_match_gpu_ready
    }

    pub(crate) fn invalidate_shard_plan_cache(&self) {
        *self.shard_plan_cache.borrow_mut() = None;
    }

    fn clear_requested_templates(&mut self) {
        if !self.requested_templates.is_empty()
            || !self.requested_heroes.is_empty()
            || !self.requested_abilities.is_empty()
            || !self.requested_items.is_empty()
        {
            self.requested_templates.clear();
            self.requested_heroes.clear();
            self.requested_abilities.clear();
            self.requested_items.clear();
            self.requested_templates_rev = self.requested_templates_rev.wrapping_add(1);
        }
        self.active_match_plan.clear();
        self.invalidate_shard_plan_cache();
    }

    fn active_heroes_and_abilities(
        &self,
    ) -> (
        BTreeSet<dotaoss_proto::HeroId>,
        BTreeSet<dotaoss_proto::AbilityId>,
    ) {
        let mut heroes = self.requested_heroes.clone();
        if let Some(pending) = &self.pending_transition {
            for hero in pending.cfg.all_heroes() {
                heroes.insert(hero);
            }
        }
        for seat in self.session.app().lobby().seats {
            if let Some(hero) = seat.hero {
                heroes.insert(hero);
            }
        }
        let mut abilities = self.requested_abilities.clone();
        for &hero in &heroes {
            if let Some(def) = dotaoss_core::hero_def(hero) {
                for &ab in def.abilities {
                    abilities.insert(ab);
                }
                if let Some(innate) = def.innate {
                    abilities.insert(innate);
                }
            }
        }
        (heroes, abilities)
    }

    fn needed_template_names(&self) -> BTreeSet<String> {
        let mut names = self.requested_templates.clone();
        if let Some(pending) = &self.pending_transition {
            for name in &pending.planned_templates {
                names.insert(name.clone());
            }
        }
        for seat in self.session.app().lobby().seats {
            if let Some(hero) = seat.hero
                && let Some(def) = dotaoss_core::hero_def(hero)
            {
                names.insert(def.key.to_owned());
            }
        }
        names
    }

    fn shard_plan_key(&self) -> Option<plan::ShardPlanKey> {
        let app = self.session.app();
        let (Some(pack), Some(assets)) = (app.pack(), app.assets()) else {
            return None;
        };
        let mut lobby_hash = 0xcbf2_9ce4_8422_2325_u64;
        for seat in app.lobby().seats {
            let raw = seat.hero.map_or(u16::MAX, |h| h.0);
            lobby_hash ^= u64::from(raw);
            lobby_hash = lobby_hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
        Some(plan::ShardPlanKey {
            pack_graph: pack.graph(),
            epoch: assets.epoch(),
            phase: app.phase(),
            active_map_id: self.active_map_id,
            pending_map_id: self.pending_transition.as_ref().map(|p| p.cfg.map),
            pending_hero: self.pending_transition.as_ref().map(|p| p.cfg.hero()),
            showcase_hero: self.menu.selected_hero_id(),
            requested_templates_rev: self.requested_templates_rev,
            lobby_heroes_hash: lobby_hash,
            hud_links_rev: self.hydrated.hud_links_rev,
            has_boot_descriptor: app.boot_descriptor().is_some(),
            has_match_descriptor: app.match_descriptor().is_some(),
            compiled_audio_ready: self.hydrated.compiled_audio.is_some(),
            fallback_fonts_requested: self.hydrated.fallback_fonts_requested,
            audio_needed_hash: self.audio.needed_clips_fingerprint(),
            audio_library_rev: self.audio.library.revision(),
            menu_dashboard_mounted: self.menu.has_dashboard(),
            settings_open: self.menu.shows_settings() || self.settings_requested,
            menu_idle_tier: if self.menu_idle_frames >= 30 {
                2
            } else if self.menu_idle_frames >= 10 {
                1
            } else {
                0
            },
            films: self.films.awaited().to_vec(),
        })
    }

    /// Lightweight fingerprint capturing every state bit that could change desired pack jobs
    /// (`O(active_clips log active_clips)`, zero BLAKE3/JSON work) so web/native hosts skip
    /// `desired_pack_jobs` + JSON serialization on idle frames.
    #[must_use]
    pub fn pack_work_signature(&self) -> u64 {
        let app = self.session.app();
        let Some(key) = self.shard_plan_key() else {
            return 0;
        };
        let mut h = 0xcbf2_9ce4_8422_2325_u64;
        let mix = |h: &mut u64, v: u64| {
            *h ^= v;
            *h = h.wrapping_mul(0x0000_0100_0000_01b3);
        };
        mix(&mut h, app.residency_version());
        mix(&mut h, app.sounds_version());
        mix(&mut h, key.epoch.raw());
        mix(
            &mut h,
            u64::from(matches!(key.phase, Phase::Offline))
                | (u64::from(matches!(key.phase, Phase::Selecting)) << 1)
                | (u64::from(matches!(key.phase, Phase::Starting | Phase::Playing)) << 2)
                | (u64::from(matches!(key.phase, Phase::Ended(_))) << 3),
        );
        mix(
            &mut h,
            u64::from(key.active_map_id.map_or(u16::MAX, |m| m.0)),
        );
        mix(
            &mut h,
            u64::from(key.pending_map_id.map_or(u16::MAX, |m| m.0)),
        );
        mix(
            &mut h,
            u64::from(key.pending_hero.map_or(u16::MAX, |x| x.0)),
        );
        mix(
            &mut h,
            u64::from(key.showcase_hero.map_or(u16::MAX, |x| x.0)),
        );
        mix(&mut h, key.requested_templates_rev);
        mix(&mut h, key.lobby_heroes_hash);
        mix(&mut h, key.hud_links_rev);
        mix(&mut h, key.audio_needed_hash);
        mix(&mut h, key.audio_library_rev);
        for film in &key.films {
            let [low, high] = [0, 8].map(|at| {
                let mut half = [0; 8];
                half.copy_from_slice(&film.digest()[at..at + 8]);
                u64::from_le_bytes(half)
            });
            mix(&mut h, low ^ high);
        }
        mix(
            &mut h,
            u64::from(key.has_boot_descriptor)
                | (u64::from(key.has_match_descriptor) << 1)
                | (u64::from(key.compiled_audio_ready) << 2)
                | (u64::from(key.fallback_fonts_requested) << 3)
                | (u64::from(key.menu_dashboard_mounted) << 4)
                | (u64::from(key.settings_open) << 5)
                | (u64::from(key.menu_idle_tier) << 6),
        );
        h.max(1)
    }

    /// Borrow the cached bucket plan in-place without cloning `Vec<Request>` on cache hits.
    fn with_shard_plan<R>(&self, f: impl FnOnce(&plan::CachedShardPlan) -> R) -> Option<R> {
        let key = self.shard_plan_key()?;
        {
            let borrow = self.shard_plan_cache.borrow();
            if let Some((cached_key, cached_plan)) = borrow.as_ref()
                && *cached_key == key
            {
                return Some(f(cached_plan));
            }
        }
        let app = self.session.app();
        let (Some(pack), Some(assets)) = (app.pack(), app.assets()) else {
            return None;
        };
        let (active_heroes, _) = self.active_heroes_and_abilities();
        let needed_templates = self.needed_template_names();
        let mut audio_clips = self.audio.needed_clip_paths();
        audio_clips.sort_unstable();
        audio_clips.dedup();
        let effects = app.match_descriptor().map(|desc| &desc.ability_particles);
        let is_held = |name: &str| {
            let item = dotaoss_core::item_by_key(name);
            item.is_some_and(|item| self.requested_items.contains(&item))
        };
        let item_effects = effects.into_iter().flatten();
        let item_effects = item_effects.filter(|binding| is_held(&binding.ability));
        let item_effects: Vec<_> = item_effects.map(|binding| binding.set).collect();
        let built = plan::build_shard_plan(&plan::PlanInputs {
            pack,
            epoch: assets.epoch(),
            boot_desc: app.boot_descriptor(),
            phase: key.phase,
            target_map: self.target_match_map_id(),
            preparing_match: self.pending_transition.is_some(),
            hydrated: &self.hydrated,
            active_heroes: &active_heroes,
            needed_templates: &needed_templates,
            audio_needed_clips: &audio_clips,
            item_effects: &item_effects,
            sounds: self.audio.library.wanted(),
            menu_dashboard_mounted: key.menu_dashboard_mounted,
            settings_open: key.settings_open,
            menu_idle_tier: key.menu_idle_tier,
            showcase_hero: key.showcase_hero,
            readmitted: &self.readmitted,
            films: &key.films,
        });
        let result = f(&built);
        *self.shard_plan_cache.borrow_mut() = Some((key, built));
        Some(result)
    }

    fn is_blocking_shard(&self, request: Request) -> bool {
        self.with_shard_plan(|p| p.contains_blocking_ordinal(request.ordinal()))
            .unwrap_or(false)
    }

    pub(crate) fn permanently_failed_blocking_shard(&self) -> Option<Request> {
        let assets = self.session.app().assets()?;
        self.with_shard_plan(|p| p.first_rejected_blocking(assets))
            .flatten()
    }

    /// Deduplicated unresolved `Blocking` shard requests driven strictly by current phase, active UI,
    /// active/pending match world, and planned/observed hero & unit templates.
    #[must_use]
    pub fn desired_shard_requests(&self) -> Vec<Request> {
        let Some(assets) = self.session.app().assets() else {
            return Vec::new();
        };
        self.with_shard_plan(|p| p.pending_blocking(assets))
            .unwrap_or_default()
    }

    /// Deduplicated unresolved `(blocking, prefetch)` shard requests so native and web hosts can
    /// schedule critical-path shards at `Priority::Blocking` and upcoming screens at
    /// `Priority::Prefetch`.
    #[must_use]
    pub fn desired_shard_requests_prioritized(&self) -> (Vec<Request>, Vec<Request>) {
        let Some(assets) = self.session.app().assets() else {
            return (Vec::new(), Vec::new());
        };
        self.with_shard_plan(|p| (p.pending_blocking(assets), p.pending_prefetch(assets)))
            .unwrap_or_default()
    }

    pub(crate) fn desired_shard_progress(&self) -> (u32, u32) {
        let Some(assets) = self.session.app().assets() else {
            return (0, 0);
        };
        self.with_shard_plan(|p| p.blocking_progress(assets))
            .unwrap_or((0, 0))
    }

    pub(crate) fn all_unready_blocking_failed(&self) -> bool {
        let Some(assets) = self.session.app().assets() else {
            return false;
        };
        self.with_shard_plan(|p| p.all_unready_blocking_failed(assets))
            .unwrap_or(false)
    }

    #[must_use]
    pub fn has_settings_mounted(&self) -> bool {
        self.menu.has_settings()
    }

    #[must_use]
    pub fn has_hud_mounted(&self) -> bool {
        self.hud.is_mounted()
    }

    fn hydration_errors(&self) -> hydrate::HydrationErrors {
        self.hydrated.total_errors()
    }

    /// Diagnostic snapshot of mounted subsystems (world, terrain, actors, HUD, audio, particles).
    #[must_use]
    pub fn mount_stats(&self) -> MountStats {
        let errors = self.hydration_errors();
        let app = self.session.app();
        let (Some(pack), Some(assets)) = (app.pack(), app.assets()) else {
            return MountStats {
                has_keys: self.custom_keys || self.hydrated.keys_hydrated,
                has_hud: self.hud.is_mounted(),
                has_menu: self.menu.has_any(),
                has_audio: self.audio.soundtrack.is_some(),
                has_terrain_grid: !matches!(self.terrain, TerrainGrid::Flat(_)),
                errors,
                ..MountStats::default()
            };
        };
        MountStats {
            has_pack: true,
            census: assets.census(),
            has_keys: self.custom_keys || self.hydrated.keys_hydrated,
            has_world: hydrate::ready_world(
                pack,
                assets,
                app.boot_descriptor(),
                self.active_map_id,
            )
            .is_some(),
            has_terrain_grid: !matches!(self.terrain, TerrainGrid::Flat(_)),
            actor_count: self.cast.rig_count(),
            has_hud: self.hud.is_mounted(),
            has_menu: self.menu.has_any(),
            has_audio: self.audio.soundtrack.is_some(),
            particle_defs: self.effects.def_count(),
            active_particles: self.effects.active_particle_count(),
            errors,
        }
    }

    /// Unified read-only match snapshot at `at`.
    #[must_use]
    pub fn match_snapshot(&self, at: Instant) -> MatchSnapshot<'_> {
        self.session.snapshot(at)
    }

    /// Current transportable playback status (or `None` when the timeline has no playback controls).
    #[must_use]
    pub fn transport_status(&self, at: Instant) -> Option<TransportStatus> {
        let snap = self.session.snapshot(at);
        let pb = snap.playback?;
        let frame = snap.frame?;
        Some(TransportStatus {
            tick: frame.header().tick,
            first_tick: pb.first_tick.index(),
            last_keyframe_tick: pb.last_keyframe.index(),
            rate_hz: frame.rate().per_second(),
            game_micros: frame.game_time().micros(),
            paused: pb.paused,
            speed_quarters: pb.speed.quarters(),
            perspective: snap.viewpoint.perspective,
            focus_seat: snap.viewpoint.focus,
            selected_unit: snap.selected_unit,
            finished: pb.finished,
        })
    }

    /// Hydrate keys, terrain, active Panorama screens, audio, and particles from newly-ready pack
    /// shards, and commit any prepared local-match transition when no GPU barrier is active.
    pub fn hydrate_pack(&mut self, at: Instant) {
        self.hydrate_pack_inner(at);
        if !self.gpu_upload_barrier && self.try_commit_pending_transition(at, true).is_err() {
            self.input_errors = self.input_errors.saturating_add(1);
        }
    }

    pub(crate) fn hydrate_pack_inner(&mut self, at: Instant) {
        self.last_at = at;
        let phase = self.phase();
        let in_match = matches!(phase, Phase::Starting | Phase::Playing | Phase::Ended(_));
        let blocking_shards_resolved = self.desired_shard_requests().is_empty();
        let (hud_buckets_ready, match_core_ready, settings_buckets_ready) = self
            .session
            .app()
            .pack()
            .zip(self.session.app().assets())
            .map_or((false, false, false), |(pack, assets)| {
                let hud_ok = pack
                    .plan_buckets(gemdota2_assets::Screen::HudIcons)
                    .iter()
                    .all(|&b| assets.is_bucket_ready(b));
                let mc_ok = assets.match_descriptor(pack).is_some();
                let settings_ok = pack
                    .plan_buckets(gemdota2_assets::Screen::Settings)
                    .iter()
                    .all(|&b| assets.is_bucket_ready(b));
                (hud_ok, mc_ok, settings_ok)
            });
        let preparing_hud_ready = self.pending_transition.is_some()
            && (blocking_shards_resolved || (hud_buckets_ready && match_core_ready));
        let preparing_fx_ready =
            self.pending_transition.is_some() && (blocking_shards_resolved || match_core_ready);
        let hydrate_map = self.target_match_map_id();
        if let Some(target_map) = hydrate_map
            && self
                .loaded_hud_map_id
                .is_some_and(|loaded| loaded != target_map)
        {
            self.reset_map_bound_hydration();
        }

        // Pre-mount PopupSettingsReborn hidden on an idle Menu frame once Dashboard is live
        // AND Screen::Settings prefetch buckets are already resident (single normal mount path,
        // zero blocking pending_ui_textures promotion, zero missing images on first Settings open).
        let idle_premount_settings = self.menu_idle_frames >= 3
            && self.menu.has_dashboard()
            && self.pending_transition.is_none()
            && blocking_shards_resolved
            && settings_buckets_ready;
        let want_settings = self.settings_requested
            || self.menu.shows_settings()
            || self.menu.settings_needs_remount()
            || idle_premount_settings;
        let want_hud = in_match || preparing_hud_ready;
        let want_selection = phase == Phase::Selecting;
        let want_dashboard = self.menu.shows_dashboard(phase);
        let want_fx = in_match || preparing_fx_ready;
        let want_fallback_fonts =
            self.hydrated.fallback_fonts_requested && !self.hydrated.fallback_fonts_applied;

        let (active_heroes, active_abilities) = if want_fx {
            self.active_heroes_and_abilities()
        } else {
            (BTreeSet::new(), BTreeSet::new())
        };
        let fx_rev = {
            let mut h = blake3::Hasher::new();
            h.update(&self.requested_templates_rev.to_le_bytes());
            h.update(&self.cast.rigs_built().to_le_bytes());
            for &hero in &active_heroes {
                h.update(&hero.0.to_le_bytes());
            }
            for &ab in &active_abilities {
                h.update(&ab.0.to_le_bytes());
            }
            u64::from_le_bytes(h.finalize().as_bytes()[..8].try_into().expect("8 bytes")).max(1)
        };

        let app = self.session.app();
        let (Some(pack), Some(assets)) = (app.pack(), app.assets()) else {
            return;
        };
        let version = app.residency_version();
        let need_hud = want_hud
            && !self.hydrated.hud_hydrated
            && !self.hydrated.hud_failed
            && !self.hud.is_mounted()
            && self.hydrated.hud_attempt_version != Some(version);
        let need_world_overlay = want_hud
            && !self.world_overlay.is_mounted()
            && self.hydrated.world_bars_attempt_version != Some(version);
        let need_boot_loading = (!self.shaders_ready() || self.is_match_first_to_show())
            && !self.hydrated.boot_loading_hydrated
            && !self.menu.has_boot_loading()
            && self.hydrated.boot_loading_attempt_version != Some(version);
        let need_dashboard = want_dashboard
            && !self.hydrated.dashboard_hydrated
            && !self.menu.has_dashboard()
            && self.hydrated.dashboard_attempt_version != Some(version);
        let need_settings = want_settings
            && ((!self.hydrated.settings_hydrated && !self.menu.has_settings())
                || self.menu.settings_needs_remount())
            && (self.menu.settings_needs_remount()
                || self.hydrated.settings_attempt_version != Some(version));
        let need_selection = want_selection
            && !self.hydrated.selection_hydrated
            && !self.menu.has_selection()
            && self.hydrated.selection_attempt_version != Some(version);
        let need_compiled_audio = !self.hydrated.compiled_audio_attempted;
        let need_soundtrack = !self.hydrated.audio_hydrated && self.audio.soundtrack.is_none();
        let need_fx = want_fx
            && (!self.hydrated.particles_hydrated
                || self.hydrated.compiled_fx_rev != fx_rev
                || self.hydrated.last_residency_version != version);
        let is_realistic = self.menu.settings().minimap().is_realistic;
        let need_minimap_swap = self.hud.is_mounted()
            && (hydrate_map.is_some_and(|m| self.loaded_hud_map_id != Some(m))
                || self.minimap_is_realistic != is_realistic);
        let need_terrain = !self.custom_terrain
            && !self.hydrated.terrain_failed
            && (!self.hydrated.terrain_hydrated
                || hydrate_map.is_some_and(|m| self.loaded_terrain_map_id != Some(m)));
        let all_hydrated = (self.hydrated.keys_hydrated || self.hydrated.keys_failed)
            && !need_terrain
            && !need_hud
            && !need_minimap_swap
            && !need_world_overlay
            && !need_boot_loading
            && !need_dashboard
            && !need_settings
            && !need_selection
            && !need_compiled_audio
            && !need_soundtrack
            && !need_fx
            && !want_fallback_fonts;
        if all_hydrated && self.hydrated.last_residency_version == version {
            return;
        }
        let desc = app.boot_descriptor();
        let match_desc = app.match_descriptor();

        // Hydrate combat metadata dynamically as soon as `match_core` publishes `MatchDescriptor`.
        if self.unit_combat_meta.is_empty()
            && let Some(md) = match_desc
            && !md.unit_combat_meta.is_empty()
        {
            self.unit_combat_meta = md
                .unit_combat_meta
                .iter()
                .map(|m| (m.name.clone(), m.clone()))
                .collect();
        }
        if let Some(desc) = match_desc {
            self.cast.learn_forms(desc);
        }

        // 0. DefaultKeymap from cooked Descriptor (unless the host installed custom Keys).
        if !self.hydrated.keys_hydrated
            && !self.hydrated.keys_failed
            && !self.custom_keys
            && let Some(desc) = desc
        {
            if desc.default_keymap.templates.is_empty() {
                self.hydrated.keys_hydrated = true;
            } else {
                match Keys::from_keymap(&desc.default_keymap, self.keymap_template.as_deref()) {
                    Ok(keys) => {
                        self.router = InputRouter::new(keys.with_playback_defaults());
                        self.hydrated.keys_hydrated = true;
                    }
                    Err(_) => {
                        self.hydrated.errors.keymap = self.hydrated.errors.keymap.saturating_add(1);
                        self.hydrated.keys_failed = true;
                    }
                }
            }
        }

        // 1. Cooked HeightField + MapFrame camera bounds from World / Descriptor.
        if need_terrain {
            let map =
                hydrate_map.or_else(|| desc.map(|desc| dotaoss_proto::MapId(desc.primary_map_id)));
            if let Some(map) = map
                && let Some(world) = hydrate::ready_world(pack, assets, desc, hydrate_map)
            {
                self.trees.join(map, world);
                self.effects.set_ambient(world);
                self.alt_overlay.set_camps(&world.camps);
                // The effects its trees fall with are to be compiled as well.
                self.hydrated.compiled_fx_rev = 0;
            }
            if let Some(frame) = hydrate::ready_map_frame(pack, assets, desc, hydrate_map) {
                self.camera.set_map_frame(frame);
            }
            if let Some(hf) = hydrate::ready_heightfield(pack, assets, desc, hydrate_map) {
                match TerrainGrid::from_heightfield(hf) {
                    Ok(grid) => {
                        self.terrain = grid;
                        self.effects.set_terrain(&self.terrain);
                        self.camera.reset_height();
                        self.hydrated.terrain_hydrated = true;
                        self.loaded_terrain_map_id = hydrate_map
                            .or_else(|| desc.map(|d| dotaoss_proto::MapId(d.primary_map_id)));
                    }
                    Err(_) => {
                        self.hydrated.errors.terrain =
                            self.hydrated.errors.terrain.saturating_add(1);
                        self.hydrated.terrain_failed = true;
                    }
                }
            } else if hydrate::ready_world(pack, assets, desc, hydrate_map).is_some() {
                self.hydrated.terrain_hydrated = true;
                self.loaded_terrain_map_id =
                    hydrate_map.or_else(|| desc.map(|d| dotaoss_proto::MapId(d.primary_map_id)));
            }
        }

        // 2. Stock Panorama screens mounted on demand for the active phase/modal.
        let mut hud_mounted = false;
        let need_any_menu = need_boot_loading || need_dashboard || need_settings || need_selection;
        let panorama_shared = if (need_hud
            || need_world_overlay
            || need_any_menu
            || want_fallback_fonts)
            && let Some(desc) = desc
        {
            match hydrate::resolve_panorama_shared(&mut self.hydrated, pack, assets, desc) {
                Some(Ok(shared)) => Some(shared),
                Some(Err(local_errors)) => {
                    self.hydrated.errors.merge(local_errors);
                    if need_hud {
                        if local_errors.total() > 0 {
                            self.hydrated.hud_failed = true;
                        } else if blocking_shards_resolved {
                            self.hydrated.hud_hydrated = true;
                        }
                    }
                    // Plan-local terminality: once all blocking plan shards are resolved,
                    // a PanoramaShared failure is terminal and surfaces an explicit error.
                    if blocking_shards_resolved {
                        if need_dashboard {
                            self.hydrated.dashboard_hydrated = true;
                            self.boot_error_from_loader = false;
                            self.failed_boot_ordinals.clear();
                            if self.boot_error.is_none() {
                                let msg = "Asset load error: Failed to initialize stock Panorama UI resources"
                                        .to_owned();
                                self.boot_error = Some(msg.clone());
                                self.menu.report_host_error(msg);
                            }
                        }
                        if need_settings {
                            self.hydrated.settings_hydrated = true;
                        }
                        if need_selection {
                            self.hydrated.selection_hydrated = true;
                        }
                    }
                    None
                }
                None => None,
            }
        } else {
            if blocking_shards_resolved
                && desc.is_none()
                && pack
                    .boot_descriptor_key()
                    .is_some_and(|k| matches!(assets.get(k), AssetState::Missing(_)))
            {
                if need_hud {
                    self.hydrated.hud_failed = true;
                }
                if need_dashboard {
                    self.hydrated.dashboard_hydrated = true;
                    self.boot_error_from_loader = false;
                    self.failed_boot_ordinals.clear();
                    if self.boot_error.is_none() {
                        let msg = "Asset load error: Failed to load boot manifest data from pack"
                            .to_owned();
                        self.boot_error = Some(msg.clone());
                        self.menu.report_host_error(msg);
                    }
                }
                if need_settings {
                    self.hydrated.settings_hydrated = true;
                }
                if need_selection {
                    self.hydrated.selection_hydrated = true;
                }
            }
            None
        };

        // 2a. Append deferred `vgui/*` fallback fonts only after a mounted UI reports missing glyphs.
        let mut fonts_upgraded = false;
        let panorama_shared = if want_fallback_fonts
            && let Some(desc) = desc
            && let Some(shared) = panorama_shared
        {
            if shared.fallback_fonts_loaded {
                self.hydrated.fallback_fonts_applied = true;
                Some(shared)
            } else if let Some(upgraded) = hydrate::append_fallback_fonts(
                pack,
                assets,
                desc,
                &shared,
                &mut self.hydrated.errors,
            ) {
                self.hydrated.panorama_shared = Some(Arc::clone(&upgraded));
                self.hydrated.fallback_fonts_applied = true;
                if self.hud.set_fonts(Arc::clone(&upgraded.fonts)).is_err()
                    || self
                        .world_overlay
                        .set_fonts(Arc::clone(&upgraded.fonts))
                        .is_err()
                    || self.menu.set_fonts(Arc::clone(&upgraded.fonts)).is_err()
                {
                    self.hydrated.errors.font = self.hydrated.errors.font.saturating_add(1);
                }
                self.modal_surface = None;
                fonts_upgraded = true;
                Some(upgraded)
            } else {
                Some(shared)
            }
        } else {
            panorama_shared
        };

        let drain_pending_ui =
            |shared: &hydrate::PanoramaShared, hydrated: &mut hydrate::Hydrated| -> bool {
                let mut added = false;
                for link in shared.take_pending_textures() {
                    if pack
                        .key(link)
                        .is_some_and(|key| matches!(assets.get(key), AssetState::Pending))
                    {
                        added |= hydrated.pending_ui_textures.insert(link);
                    }
                }
                if added {
                    hydrated.bump_hud_links_rev();
                }
                added
            };

        if need_hud
            && let Some(desc) = desc
            && let Some(match_desc) = match_desc
            && let Some(shared) = &panorama_shared
        {
            let before_errors = self.hydrated.errors.total();
            let hud_heroes: Vec<dotaoss_proto::HeroId> = self
                .pending_transition
                .as_ref()
                .map(|p| p.cfg.all_heroes())
                .unwrap_or_else(|| self.requested_heroes.iter().copied().collect());
            if let Some(built) = hydrate::build_hud_with_shared(
                pack,
                assets,
                desc,
                match_desc,
                shared,
                hydrate::HudBuildContext {
                    active_map: hydrate_map,
                    heroes: &hud_heroes,
                    viewport: self.viewport,
                    at,
                },
                &mut self.hydrated.errors,
            ) {
                self.hydrated.hud_image_links.extend(built.image_links);
                let _ = hydrate::collect_ui_scene_refs(
                    built.hud.ui(),
                    &mut self.hydrated.hud_scene_worlds,
                    &mut self.hydrated.hud_ui_particles,
                );
                let (texture_regions, regions) = hydrate::register_overlay_textures(
                    &mut self.overlay_pages,
                    pack,
                    assets,
                    &built.texture_links,
                    &self.hydrated.hud_image_links,
                );
                let mut initial_pages: Vec<usize> = Vec::new();
                for key in &built.initial_stock_keys {
                    if let Some(reg) = regions.get(key) {
                        initial_pages.push(reg.page as usize);
                    }
                }
                for &idx in &built.initial_texture_indices {
                    if let Some(Some(reg)) = texture_regions.get(idx) {
                        initial_pages.push(reg.page as usize);
                    }
                }
                initial_pages.sort_unstable();
                initial_pages.dedup();
                self.hydrated.hud_initial_overlay_pages = initial_pages;
                self.hydrated.hud_texture_links = built.texture_links;
                self.hydrated.bump_hud_links_rev();
                if self
                    .hud
                    .mount(built.hud, Vec::new(), regions.clone())
                    .is_ok()
                {
                    if let Some((_, surface)) = &mut self.hud.hud {
                        surface.texture_links = self.hydrated.hud_texture_links.clone();
                        surface.texture_regions = texture_regions;
                        surface.regions = regions;
                    }
                    self.hydrated.hud_hydrated = true;
                    self.hydrated.hud_images_all_resolved = false;
                    let _ = drain_pending_ui(shared, &mut self.hydrated);
                    if built.minimap_ready
                        && let Some(m) =
                            hydrate_map.or(Some(dotaoss_proto::MapId(desc.primary_map_id)))
                    {
                        self.loaded_hud_map_id = Some(m);
                        self.minimap_is_realistic = false;
                    }
                    hud_mounted = true;
                } else {
                    self.hydrated.errors.hud_layout =
                        self.hydrated.errors.hud_layout.saturating_add(1);
                    self.hydrated.hud_failed = true;
                }
            } else {
                let newly_pending = drain_pending_ui(shared, &mut self.hydrated);
                if self.hydrated.errors.total() > before_errors {
                    self.hydrated.hud_failed = true;
                } else if !newly_pending && blocking_shards_resolved {
                    self.hydrated.hud_hydrated = true;
                } else {
                    self.hydrated.hud_attempt_version = Some(version);
                }
            }
        }
        // Art that may land after the HUD: the active map's minimap and the Hero Demo icons.
        let late_minimap = if self.hud.is_mounted()
            && let Some(desc) = desc
            && let Some(target_map) =
                hydrate_map.or(Some(dotaoss_proto::MapId(desc.primary_map_id)))
            && (self.loaded_hud_map_id != Some(target_map)
                || is_realistic != self.minimap_is_realistic)
        {
            hydrate::resolve_map_minimap(
                pack,
                assets,
                desc,
                match_desc,
                (Some(target_map), is_realistic),
                &mut self.hydrated.hud_texture_links,
            )
            .map(|(minimap, map_bounds)| (target_map, minimap, map_bounds))
        } else {
            None
        };
        let late_hero_demo = if self
            .hud
            .match_hud()
            .is_some_and(|match_hud| !match_hud.has_hero_demo_addon())
            && let Some(addon) = match_desc.and_then(|match_core| match_core.hero_demo.as_ref())
        {
            hydrate::resolve_hero_demo_art(
                pack,
                assets,
                addon,
                &mut self.hydrated.hud_texture_links,
            )
        } else {
            None
        };
        if late_minimap.is_some() || late_hero_demo.is_some() {
            let (texture_regions, regions) = hydrate::register_overlay_textures(
                &mut self.overlay_pages,
                pack,
                assets,
                &self.hydrated.hud_texture_links,
                &self.hydrated.hud_image_links,
            );
            let late_images = late_minimap
                .iter()
                .filter_map(|(_, minimap, _)| minimap.as_ref())
                .chain(late_hero_demo.iter().flat_map(|art| art.images()));
            for image in late_images {
                if let gemdota2_ui::ImageSource::Texture(tid) = image.source()
                    && let Some(idx) = (tid.get() as usize).checked_sub(1)
                    && let Some(Some(reg)) = texture_regions.get(idx)
                {
                    let page = reg.page as usize;
                    if let Err(pos) = self.hydrated.hud_initial_overlay_pages.binary_search(&page) {
                        self.hydrated.hud_initial_overlay_pages.insert(pos, page);
                    }
                }
            }
            self.hydrated.bump_hud_links_rev();
            if let Some((match_hud, surface)) = &mut self.hud.hud {
                if let Some((target_map, minimap, map_bounds)) = late_minimap {
                    match_hud.set_minimap(minimap, map_bounds);
                    self.loaded_hud_map_id = Some(target_map);
                    self.minimap_is_realistic = is_realistic;
                }
                if let Some(art) = late_hero_demo {
                    match_hud.set_hero_demo_addon(art);
                }
                surface.texture_links = self.hydrated.hud_texture_links.clone();
                surface.texture_regions = texture_regions;
                surface.regions = regions;
            }
            if self.hud.invalidate().is_err() {
                self.hydrated.errors.hud_layout = self.hydrated.errors.hud_layout.saturating_add(1);
            }
            hud_mounted = true;
        }
        if need_world_overlay
            && let Some(desc) = desc
            && let Some(match_desc) = match_desc
            && let Some(shared) = &panorama_shared
        {
            match hydrate::build_world_bars_with_shared(
                pack,
                assets,
                desc,
                match_desc,
                shared,
                self.viewport,
                at,
            ) {
                Some(Some(built)) => {
                    self.hydrated
                        .hud_image_links
                        .extend(built.image_links.clone());
                    self.hydrated.bump_hud_links_rev();
                    let (texture_regions, regions) = hydrate::register_overlay_textures(
                        &mut self.overlay_pages,
                        pack,
                        assets,
                        &built.texture_links,
                        &built.image_links,
                    );
                    if self
                        .world_overlay
                        .mount(
                            built.bars,
                            built.art,
                            built.texture_links,
                            texture_regions,
                            regions,
                        )
                        .is_err()
                    {
                        self.hydrated.errors.hud_layout =
                            self.hydrated.errors.hud_layout.saturating_add(1);
                    }
                }
                _ => {
                    self.hydrated.world_bars_attempt_version = Some(version);
                }
            }
        }

        // 2b. Stock Panorama Menu screens (mounted on demand: Dashboard, Settings, SelectionScreen).
        let mut menu_mounted = false;
        let mut menu_regions_updated = false;
        if need_any_menu
            && let Some(desc) = desc
            && let Some(shared) = &panorama_shared
        {
            let caps = self.menu.capabilities().clone();
            if need_boot_loading {
                match hydrate::build_boot_loading_with_shared(
                    pack,
                    assets,
                    shared,
                    self.viewport,
                    at,
                    &mut self.hydrated.errors,
                ) {
                    Some(Some(built)) => {
                        self.hydrated.hud_image_links.extend(built.image_links);
                        self.hydrated.bump_hud_links_rev();
                        let (_, regions) = hydrate::register_overlay_textures(
                            &mut self.overlay_pages,
                            pack,
                            assets,
                            &[],
                            &self.hydrated.hud_image_links,
                        );
                        if self
                            .menu
                            .mount_boot_loading(built.boot_loading, regions)
                            .is_ok()
                        {
                            menu_mounted = true;
                            menu_regions_updated = true;
                        } else {
                            self.hydrated.errors.menu_layout =
                                self.hydrated.errors.menu_layout.saturating_add(1);
                        }
                        self.hydrated.boot_loading_hydrated = true;
                    }
                    Some(None) => {
                        let newly_pending = drain_pending_ui(shared, &mut self.hydrated);
                        if !newly_pending && blocking_shards_resolved {
                            self.hydrated.boot_loading_hydrated = true;
                        } else {
                            self.hydrated.boot_loading_attempt_version = Some(version);
                        }
                    }
                    None => {
                        let _ = drain_pending_ui(shared, &mut self.hydrated);
                        self.hydrated.boot_loading_attempt_version = Some(version);
                    }
                }
            }
            if need_dashboard {
                match hydrate::build_dashboard_with_shared(
                    pack,
                    assets,
                    desc,
                    shared,
                    hydrate::MenuBuildOptions {
                        viewport: self.viewport,
                        at,
                        can_quit: caps.can_quit,
                    },
                    &mut self.hydrated.errors,
                ) {
                    Some(Some(built)) => {
                        self.hydrated.hud_image_links.extend(built.image_links);
                        let _ = hydrate::collect_ui_scene_refs(
                            &built.dashboard.ui,
                            &mut self.hydrated.needed_scene_worlds,
                            &mut self.hydrated.needed_ui_particles,
                        );
                        let dash_tex_links = built.texture_links;
                        if self.hydrated.menu_texture_links.is_empty() {
                            self.hydrated.menu_texture_links = dash_tex_links.clone();
                        }
                        self.hydrated.bump_hud_links_rev();
                        let (dash_tex_regions, regions) = hydrate::register_overlay_textures(
                            &mut self.overlay_pages,
                            pack,
                            assets,
                            &dash_tex_links,
                            &self.hydrated.hud_image_links,
                        );
                        self.menu.set_locale(built.locale);
                        if self
                            .menu
                            .mount_dashboard(
                                built.dashboard,
                                dash_tex_links,
                                dash_tex_regions,
                                regions,
                            )
                            .is_ok()
                        {
                            menu_mounted = true;
                            menu_regions_updated = true;
                        } else {
                            self.hydrated.errors.menu_layout =
                                self.hydrated.errors.menu_layout.saturating_add(1);
                        }
                        self.hydrated.dashboard_hydrated = true;
                    }
                    Some(None) => {
                        let newly_pending = drain_pending_ui(shared, &mut self.hydrated);
                        if !newly_pending && blocking_shards_resolved {
                            self.hydrated.dashboard_hydrated = true;
                            let msg =
                                "Asset load error: Failed to mount stock Dashboard UI from pack"
                                    .to_owned();
                            self.boot_error = Some(msg.clone());
                            self.boot_error_from_loader = false;
                            self.failed_boot_ordinals.clear();
                            self.menu.report_host_error(msg);
                        } else {
                            self.hydrated.dashboard_attempt_version = Some(version);
                        }
                    }
                    None => {
                        let _ = drain_pending_ui(shared, &mut self.hydrated);
                        self.hydrated.dashboard_attempt_version = Some(version);
                    }
                }
            }
            if need_settings {
                match hydrate::build_settings_with_shared(
                    pack,
                    assets,
                    shared,
                    self.viewport,
                    at,
                    |k| menu::accept_setting_key(k, &caps),
                    &mut self.hydrated.errors,
                ) {
                    Some(Some(built)) => {
                        self.hydrated.hud_image_links.extend(built.image_links);
                        let _ = hydrate::collect_ui_scene_refs(
                            &built.settings.ui,
                            &mut self.hydrated.needed_scene_worlds,
                            &mut self.hydrated.needed_ui_particles,
                        );
                        self.hydrated.bump_hud_links_rev();
                        let (menu_tex_regions, regions) = hydrate::register_overlay_textures(
                            &mut self.overlay_pages,
                            pack,
                            assets,
                            &self.hydrated.menu_texture_links,
                            &self.hydrated.hud_image_links,
                        );
                        self.menu.set_locale(built.locale);
                        if self
                            .menu
                            .mount_settings(
                                built.settings,
                                self.hydrated.menu_texture_links.clone(),
                                menu_tex_regions,
                                regions,
                            )
                            .is_ok()
                        {
                            if self
                                .menu
                                .sync_settings_values(&self.camera, &self.audio, self.router.keys())
                                .is_err()
                            {
                                self.hydrated.errors.menu_layout =
                                    self.hydrated.errors.menu_layout.saturating_add(1);
                            }
                            if self.settings_requested {
                                self.menu.open_settings(true);
                            }
                            menu_mounted = true;
                            menu_regions_updated = true;
                        } else {
                            self.hydrated.errors.menu_layout =
                                self.hydrated.errors.menu_layout.saturating_add(1);
                        }
                        self.hydrated.settings_hydrated = true;
                    }
                    Some(None) => {
                        let newly_pending = drain_pending_ui(shared, &mut self.hydrated);
                        if !newly_pending && blocking_shards_resolved {
                            self.hydrated.settings_hydrated = true;
                        } else {
                            self.hydrated.settings_attempt_version = Some(version);
                        }
                    }
                    None => {
                        let _ = drain_pending_ui(shared, &mut self.hydrated);
                        self.hydrated.settings_attempt_version = Some(version);
                    }
                }
            }
            if need_selection {
                match hydrate::build_selection_with_shared(
                    pack,
                    assets,
                    hydrate::PackDescriptors {
                        boot: desc,
                        match_desc,
                    },
                    shared,
                    self.viewport,
                    at,
                    &mut self.hydrated.errors,
                ) {
                    Some(Some(built)) => {
                        self.hydrated.hud_image_links.extend(built.image_links);
                        let _ = hydrate::collect_ui_scene_refs(
                            built.selection.ui(),
                            &mut self.hydrated.needed_scene_worlds,
                            &mut self.hydrated.needed_ui_particles,
                        );
                        self.hydrated.menu_texture_links = built.texture_links;
                        self.hydrated.bump_hud_links_rev();
                        let (menu_tex_regions, regions) = hydrate::register_overlay_textures(
                            &mut self.overlay_pages,
                            pack,
                            assets,
                            &self.hydrated.menu_texture_links,
                            &self.hydrated.hud_image_links,
                        );
                        self.menu.set_locale(built.locale);
                        if self
                            .menu
                            .mount_selection_with_textures(
                                built.selection,
                                self.hydrated.menu_texture_links.clone(),
                                menu_tex_regions,
                                regions,
                            )
                            .is_ok()
                        {
                            menu_mounted = true;
                            menu_regions_updated = true;
                        } else {
                            self.hydrated.errors.menu_layout =
                                self.hydrated.errors.menu_layout.saturating_add(1);
                        }
                        self.hydrated.selection_hydrated = true;
                    }
                    Some(None) => {
                        let newly_pending = drain_pending_ui(shared, &mut self.hydrated);
                        if !newly_pending && blocking_shards_resolved {
                            self.hydrated.selection_hydrated = true;
                        } else {
                            self.hydrated.selection_attempt_version = Some(version);
                        }
                    }
                    None => {
                        let _ = drain_pending_ui(shared, &mut self.hydrated);
                        self.hydrated.selection_attempt_version = Some(version);
                    }
                }
            }
            if menu_regions_updated && self.hud.is_mounted() {
                let (hud_tex_regions, regions) = hydrate::register_overlay_textures(
                    &mut self.overlay_pages,
                    pack,
                    assets,
                    &self.hydrated.hud_texture_links,
                    &self.hydrated.hud_image_links,
                );
                if self.hud.set_regions(hud_tex_regions, regions).is_err() {
                    self.hydrated.errors.hud_layout =
                        self.hydrated.errors.hud_layout.saturating_add(1);
                }
            }
        }
        self.hydrated.await_ui_textures(pack, assets);

        // 3. Scoped particle definitions (ONLY active/planned heroes' abilities + planned/observed
        //    unit projectiles + selection rings, never all 715 heroes in 1-hero Demo or Menu).
        let mut particles_changed = false;
        if need_fx && let Some(match_desc) = match_desc {
            let before_tex = self.hydrated.particle_textures.len();
            let before_models = self.hydrated.particle_models.clone();
            let needed_templates_owned = self.needed_template_names();
            let needed_templates: BTreeSet<&str> =
                needed_templates_owned.iter().map(String::as_str).collect();
            let attached = self.cast.attached_particles(&self.unit_combat_meta);
            let attached: BTreeSet<&str> = attached.collect();
            let saw_pending = self.effects.hydrate_scoped(
                pack,
                assets,
                match_desc,
                effects::EffectHydrationScope {
                    abilities: Some(&active_abilities),
                    items: Some(&self.requested_items),
                    units: Some(&needed_templates),
                    attached: Some(&attached),
                    trees: Some(&self.trees),
                },
                &mut self.hydrated,
            );
            if !saw_pending {
                self.hydrated.compiled_fx_rev = fx_rev;
                if blocking_shards_resolved {
                    self.hydrated.particles_hydrated = true;
                }
            }
            particles_changed = self.hydrated.particle_textures.len() != before_tex
                || self.hydrated.particle_models != before_models;
        }

        // 4. Audio: decode `CompiledAudio` (`Catalog` + `Bindings`) as soon as `SoundBank` is
        //    `Ready`, and mount `Soundtrack` immediately without ever waiting on `SourceSound`
        //    clips (clips decode lazily on demand). The menus have a score too, so it does not
        //    wait for a match either: the first tick of one starts it over at that match's rate.
        let mut mounted_audio = None;
        if let Some(desc) = desc {
            let compiled_audio =
                hydrate::resolve_compiled_audio(&mut self.hydrated, pack, assets, desc);
            if !self.hydrated.audio_hydrated
                && self.audio.soundtrack.is_none()
                && let Some(compiled_opt) = compiled_audio
            {
                if let Some(compiled) = compiled_opt {
                    let snap = self.session.snapshot(at);
                    let perspective = snap.viewpoint.perspective;
                    let seat = snap.authority.seat;
                    let match_id = snap.match_id;
                    let game_tick = snap.frame.as_ref().map_or(0, WorldFrame::game_tick);
                    let world_epoch = snap.frame.as_ref().map(|f| f.header().epoch);
                    let (audio_view, seed, _) = audio::audio_identity(perspective, seat, match_id);
                    let mut audio_epoch = self.audio.next_epoch(world_epoch.unwrap_or(0));
                    if let Some((routing, media, mut track)) = hydrate::instantiate_audio(
                        &compiled,
                        hydrate::AudioInit {
                            rate: app.rate().unwrap_or(TickRate::DOTA),
                            epoch: audio_epoch,
                            perspective: audio_view,
                            seed,
                            game_tick,
                        },
                    ) {
                        if self.audio.horizon.0 > 0 {
                            audio_epoch = self.audio.next_epoch(world_epoch.unwrap_or(0));
                            if track
                                .reset(
                                    audio_epoch,
                                    audio_view,
                                    seed,
                                    self.audio.horizon,
                                    game_tick,
                                    gemdota2_audio::End::Reset,
                                )
                                .is_err()
                            {
                                self.audio.reproject_errors =
                                    self.audio.reproject_errors.saturating_add(1);
                            }
                        }
                        if let Some(pb) = snap.playback {
                            let speed = (!pb.paused).then_some(pb.speed);
                            if track.speed(speed).is_err() {
                                self.audio.speed_errors = self.audio.speed_errors.saturating_add(1);
                            }
                        }
                        mounted_audio =
                            Some((routing, media, track, audio_epoch, world_epoch, seat));
                    }
                }
                self.hydrated.audio_hydrated = true;
            }
        }
        // 5. Propagate newly resident pack textures and image display dimensions to every mounted
        //    UI surface whenever late pack shards advance residency_version.
        let mut ui_sizes_updated = false;
        if self.hydrated.last_residency_version != version {
            let shared_ref = self.hydrated.panorama_shared.as_deref();
            if !hud_mounted && self.hud.is_mounted() && !self.hydrated.hud_images_all_resolved {
                let sizes_changed = self.hud.hud.as_mut().is_some_and(|(hud, _)| {
                    hydrate::register_ui_stock_image_sizes(pack, assets, hud.ui_mut(), shared_ref)
                });
                let before_pages = self.overlay_pages.len();
                let (texture_regions, regions) = hydrate::register_overlay_textures(
                    &mut self.overlay_pages,
                    pack,
                    assets,
                    &self.hydrated.hud_texture_links,
                    &self.hydrated.hud_image_links,
                );
                let any_pending_hud_link = self
                    .hydrated
                    .hud_texture_links
                    .iter()
                    .chain(self.hydrated.hud_image_links.values())
                    .any(|&link| {
                        pack.key(link)
                            .is_some_and(|k| matches!(assets.get(k), AssetState::Pending))
                    });
                self.hydrated.hud_images_all_resolved = !any_pending_hud_link;
                let regions_grew = self.overlay_pages.len() != before_pages
                    || self.hud.hud.as_ref().is_some_and(|(_, surf)| {
                        surf.texture_regions != texture_regions
                            || regions.keys().any(|k| !surf.regions.contains_key(k))
                    });
                if sizes_changed || regions_grew {
                    match self.hud.set_regions(texture_regions, regions) {
                        Ok(()) => ui_sizes_updated = true,
                        Err(_) => {
                            self.hydrated.errors.hud_layout =
                                self.hydrated.errors.hud_layout.saturating_add(1);
                        }
                    }
                }
            }
            let menu_sizes_changed = matches!(
                self.menu.sync_stock_image_sizes(pack, assets, shared_ref),
                Ok(true)
            );
            if self.menu.has_dashboard()
                && !self.menu.dashboard_abilities_populated()
                && let Some(md) = match_desc
                && let Some(shared_ref) = shared_ref
                && let Some(existing_links) = self.menu.dashboard_texture_links()
            {
                let mut dash_links = existing_links.to_vec();
                if let Some(ability_icons) = hydrate::resolve_dashboard_ability_icons(
                    pack,
                    assets,
                    md,
                    shared_ref,
                    &mut dash_links,
                ) {
                    let dash_regions: Vec<Option<PaintRegion>> = dash_links
                        .iter()
                        .map(|&l| self.overlay_pages.register_pack_texture(pack, assets, l))
                        .collect();
                    if self
                        .menu
                        .set_dashboard_ability_icons(ability_icons, dash_links, dash_regions)
                        .is_ok()
                    {
                        ui_sizes_updated = true;
                    }
                }
            }
            if !menu_mounted
                && (self.menu.has_dashboard()
                    || self.menu.has_selection()
                    || self.menu.has_settings())
            {
                let before_pages = self.overlay_pages.len();
                let (_, regions) = hydrate::register_overlay_textures(
                    &mut self.overlay_pages,
                    pack,
                    assets,
                    &[],
                    &self.hydrated.hud_image_links,
                );
                if menu_sizes_changed || self.overlay_pages.len() != before_pages {
                    let overlay_pages = &mut self.overlay_pages;
                    match self.menu.refresh_surface_regions(
                        |links| {
                            links
                                .iter()
                                .map(|&l| overlay_pages.register_pack_texture(pack, assets, l))
                                .collect()
                        },
                        &regions,
                    ) {
                        Ok(()) => ui_sizes_updated = true,
                        Err(_) => {
                            self.hydrated.errors.hud_layout =
                                self.hydrated.errors.hud_layout.saturating_add(1);
                        }
                    }
                }
            } else if menu_sizes_changed {
                ui_sizes_updated = true;
            }
            if ui_sizes_updated {
                self.modal_surface = None;
            }
        }
        self.hydrated.last_residency_version = version;
        self.check_missing_glyphs();
        if hud_mounted || menu_mounted || particles_changed || ui_sizes_updated || fonts_upgraded {
            self.bump_scene_revision();
        }
        if let Some((routing, media, track, audio_epoch, world_epoch, seat)) = mounted_audio {
            self.audio.install(audio::AudioInstall {
                now: at,
                routing,
                media,
                soundtrack: track,
                epoch: audio_epoch,
                world_epoch,
                seat,
            });
        }
    }

    fn check_missing_glyphs(&mut self) {
        let shown = (self.scene_revision, self.menu.bound_revision());
        if self.hydrated.fallback_fonts_requested || self.last_glyph_check == shown {
            return;
        }
        self.last_glyph_check = shown;
        if self.menu.has_missing_glyphs()
            || self.hud.has_missing_glyphs()
            || self.world_overlay.has_missing_glyphs()
        {
            self.hydrated.fallback_fonts_requested = true;
        }
    }

    /// Non-destructively resize CPU viewport targets and UI layouts in place.
    pub fn resize(&mut self, size: [u32; 2]) {
        let clamped = [size[0].max(1), size[1].max(1)];
        if self.viewport == clamped {
            return;
        }
        self.viewport = clamped;
        self.cursor = [
            self.cursor[0].min(clamped[0].saturating_sub(1)),
            self.cursor[1].min(clamped[1].saturating_sub(1)),
        ];
        if let Some(vp) = Viewport::new(clamped[0] as i32, clamped[1] as i32) {
            self.hud.resize(vp);
            self.world_overlay.resize(clamped);
            self.menu.resize(vp);
        }
    }

    #[must_use]
    pub fn viewport(&self) -> [u32; 2] {
        self.viewport
    }

    #[must_use]
    pub fn scene_revision(&self) -> u64 {
        self.scene_revision
    }

    #[cfg(feature = "snapshot")]
    #[must_use]
    pub fn last_frame_digest(&self) -> Option<FrameDigest> {
        self.last_digest
    }

    #[must_use]
    pub fn has_overlay(&self) -> bool {
        self.hud.is_mounted() || self.menu.has_any()
    }

    #[must_use]
    pub fn has_world_overlay(&self) -> bool {
        self.world_overlay.is_mounted()
    }

    #[must_use]
    pub fn world_overlay(&self) -> &world_overlay::WorldOverlayStage {
        &self.world_overlay
    }

    #[must_use]
    pub fn floaters(&self) -> &combat_floaters::CombatFloaters {
        &self.floaters
    }

    /// The pixel that shows the point `above` the ground at `spot`, in world units.
    #[cfg(feature = "snapshot")]
    #[must_use]
    pub fn pixel_of(&self, at: Instant, spot: Vec2, above: i64) -> Option<[u32; 2]> {
        let snap = self.session.snapshot(at);
        let hero = snap.frame.as_ref()?.hero(snap.authority.seat?);
        let hero = hero.map(|hero| hero.position());
        let camera = self
            .camera
            .camera(at, self.viewport, &self.terrain, hero)
            .ok()?;
        let ground = i64::from(self.terrain.height_at(spot).raw);
        let point = [
            i64::from(spot.x.raw),
            i64::from(spot.y.raw),
            ground + (above << 16),
        ];
        let ([x, y], _) = camera.project_screen_q6(point)?;
        let pixel = [u32::try_from(x / 64).ok()?, u32::try_from(y / 64).ok()?];
        (pixel[0] < self.viewport[0] && pixel[1] < self.viewport[1]).then_some(pixel)
    }

    /// Show a ladder as if a service had told of it.
    #[cfg(feature = "snapshot")]
    pub fn list_ladder(&mut self, rows: Vec<gemdota2_ui::menu::LadderRow>) {
        self.menu.list_ladder(rows);
    }

    /// Show lobbies as if a service had told of them.
    #[cfg(feature = "snapshot")]
    pub fn list_lobbies(&mut self, rows: Vec<gemdota2_ui::menu::LobbyRow>) {
        self.menu.list_lobbies(rows);
    }

    /// Set a setting by its stock name, as its checkbox does.
    #[cfg(feature = "snapshot")]
    pub fn set_setting(&mut self, name: &str, on: bool) {
        self.menu.set_setting(name, on);
    }

    /// Choose one of the values of a setting by its stock name, as its row of buttons does.
    #[cfg(feature = "snapshot")]
    pub fn choose_setting(&mut self, name: &str, value: &str) {
        self.menu.choose_setting(name, value);
    }

    #[must_use]
    pub fn world_overlay_publication(&self) -> Option<&Publication> {
        self.world_overlay.publication()
    }

    #[must_use]
    pub fn unit_combat_meta(&self) -> &BTreeMap<String, gemdota2_assets::UnitCombatMeta> {
        &self.unit_combat_meta
    }

    #[must_use]
    pub fn overlay_page_entries(&self) -> &[overlay_pages::OverlayPageSource] {
        self.overlay_pages.entries()
    }

    #[must_use]
    pub fn overlay_page_generation(&self) -> u64 {
        self.overlay_pages.generation()
    }

    /// Monotonic generation bumped whenever the active primary overlay `UiSurface` resets its
    /// glyph atlas shelf packer (surface switch, font upgrade, or invalidation) so the GPU clears
    /// stale glyph gutters before applying the new surface's tight `Delta::Atlas` patches.
    #[must_use]
    pub fn overlay_atlas_generation(&self) -> u64 {
        self.overlay_atlas_generation
    }

    /// Current R8 glyph atlas side length (`1024` <= 1920 px, `2048` > 1920 px, growing up to
    /// `4096` on overflow) required by the active primary overlay `UiSurface`.
    #[must_use]
    pub fn overlay_glyph_atlas_side(&self) -> u32 {
        self.overlay_glyph_side
    }

    /// Current R8 glyph atlas side length required by the world-space underlay `UiSurface`.
    #[must_use]
    pub fn world_overlay_glyph_atlas_side(&self) -> u32 {
        self.world_overlay
            .glyph_atlas_side()
            .unwrap_or_else(|| hud::glyph_atlas_side_for_viewport(self.viewport))
    }

    /// Active primary overlay glyph atlas telemetry `(stats, overflow_retries)`.
    #[must_use]
    pub fn active_glyph_atlas_stats(&self) -> Option<(gemdota2_engine::api::GlyphAtlasStats, u64)> {
        match self.last_active_surface {
            ActiveSurface::BootLoading => self
                .menu
                .surface_glyph_atlas_stats(menu::MenuSurfaceKind::BootLoading),
            ActiveSurface::ModalOverDashboard
            | ActiveSurface::ModalOverSelection
            | ActiveSurface::ModalOverHud => self
                .modal_surface
                .as_ref()
                .map(|s| (s.glyph_atlas_stats(), s.glyph_atlas_overflows())),
            ActiveSurface::Settings => self
                .menu
                .surface_glyph_atlas_stats(menu::MenuSurfaceKind::Settings),
            ActiveSurface::Selection => self
                .menu
                .surface_glyph_atlas_stats(menu::MenuSurfaceKind::Selection),
            ActiveSurface::Dashboard => self
                .menu
                .surface_glyph_atlas_stats(menu::MenuSurfaceKind::Dashboard),
            ActiveSurface::Hud => self.hud.glyph_atlas_stats(),
            ActiveSurface::None => None,
        }
    }

    #[must_use]
    pub fn overlay_page_keys(&self) -> &[ResidencyKey] {
        self.overlay_pages.keys()
    }

    /// Append a host- or menu-supplied image page into the unified append-only overlay registry.
    pub fn register_overlay_page(&mut self, page: OwnedPage) -> OverlayPageId {
        self.overlay_pages.register_owned_page(page)
    }

    /// Intern a resident pack texture into the unified append-only overlay registry (usable by menus or HUD).
    pub fn register_overlay_pack_texture(&mut self, link: Link<Texture>) -> Option<PaintRegion> {
        let app = self.session.app();
        let (pack, assets) = (app.pack()?, app.assets()?);
        self.overlay_pages.register_pack_texture(pack, assets, link)
    }

    #[must_use]
    pub fn particle_texture_links(&self) -> &BTreeSet<Link<Texture>> {
        &self.hydrated.particle_textures
    }

    /// The pictures that status effects paint bodies with, whose data must stay.
    #[must_use]
    pub fn status_pictures(&self) -> &BTreeSet<Link<Texture>> {
        &self.hydrated.status_pictures
    }

    /// Every loaded model the match's compiled effects may draw.
    #[must_use]
    pub fn particle_models(&self) -> &BTreeSet<hydrate::ParticleModel> {
        &self.hydrated.particle_models
    }

    /// A model, once it is loaded.
    #[must_use]
    pub fn model(&self, link: Link<Model>) -> Option<&Model> {
        let app = self.session.app();
        match app.assets()?.get(app.pack()?.key(link)?) {
            AssetState::Ready(model) => Some(model),
            _ => None,
        }
    }

    /// The skin matrices of a model a particle draws, at the moment of its animation the particle
    /// shows. None for a model that is never animated.
    #[must_use]
    pub fn particle_pose(&self, model: &Model, playing: Option<Playing>) -> Option<Vec<Bone>> {
        let graphs = &self.hydrated.sequence_graphs;
        let graph = graphs.get(&model.source?)?.as_ref()?;
        let posed = playing.and_then(|playing| {
            let (sequence, _) = graph.sequences().nth(playing.sequence as usize)?;
            let elapsed = Age::from_micros((f64::from(playing.seconds) * 1e6) as u64)?;
            graph.pose(sequence, elapsed, playing.looping)
        });
        let bones = posed.unwrap_or_else(|| BoneMatrices::new(graph));
        let palette = bones.palette().iter().map(Mat4::to_cols_array_2d);
        palette.map(|bone| Bone::from_columns(bone).ok()).collect()
    }

    #[must_use]
    pub fn active_publication(&self, phase: Phase) -> Option<&Publication> {
        match self.last_active_surface {
            ActiveSurface::BootLoading => self
                .menu
                .surface_publication(menu::MenuSurfaceKind::BootLoading),
            ActiveSurface::ModalOverDashboard
            | ActiveSurface::ModalOverSelection
            | ActiveSurface::ModalOverHud => self.modal_surface.as_ref().map(|s| &s.publication),
            ActiveSurface::Settings => self
                .menu
                .surface_publication(menu::MenuSurfaceKind::Settings),
            ActiveSurface::Selection => self
                .menu
                .surface_publication(menu::MenuSurfaceKind::Selection),
            ActiveSurface::Dashboard => self
                .menu
                .surface_publication(menu::MenuSurfaceKind::Dashboard),
            ActiveSurface::Hud => self.hud.publication(),
            ActiveSurface::None => self
                .menu
                .publication(phase)
                .or_else(|| self.hud.publication()),
        }
    }

    fn active_surface_fresh_atlas_baseline(&self, surface: ActiveSurface) -> bool {
        match surface {
            ActiveSurface::BootLoading => self
                .menu
                .surface_fresh_atlas_baseline(menu::MenuSurfaceKind::BootLoading),
            ActiveSurface::ModalOverDashboard
            | ActiveSurface::ModalOverSelection
            | ActiveSurface::ModalOverHud => self
                .modal_surface
                .as_ref()
                .is_some_and(hud::UiSurface::last_refresh_was_fresh_baseline),
            ActiveSurface::Settings => self
                .menu
                .surface_fresh_atlas_baseline(menu::MenuSurfaceKind::Settings),
            ActiveSurface::Selection => self
                .menu
                .surface_fresh_atlas_baseline(menu::MenuSurfaceKind::Selection),
            ActiveSurface::Dashboard => self
                .menu
                .surface_fresh_atlas_baseline(menu::MenuSurfaceKind::Dashboard),
            ActiveSurface::Hud => self.hud.last_refresh_was_fresh_baseline(),
            ActiveSurface::None => false,
        }
    }

    fn active_surface_glyph_atlas_side(&self, surface: ActiveSurface) -> u32 {
        let fallback = hud::glyph_atlas_side_for_viewport(self.viewport);
        match surface {
            ActiveSurface::BootLoading => self
                .menu
                .surface_glyph_atlas_side(menu::MenuSurfaceKind::BootLoading)
                .unwrap_or(fallback),
            ActiveSurface::ModalOverDashboard
            | ActiveSurface::ModalOverSelection
            | ActiveSurface::ModalOverHud => self
                .modal_surface
                .as_ref()
                .map_or(fallback, hud::UiSurface::glyph_atlas_side),
            ActiveSurface::Settings => self
                .menu
                .surface_glyph_atlas_side(menu::MenuSurfaceKind::Settings)
                .unwrap_or(fallback),
            ActiveSurface::Selection => self
                .menu
                .surface_glyph_atlas_side(menu::MenuSurfaceKind::Selection)
                .unwrap_or(fallback),
            ActiveSurface::Dashboard => self
                .menu
                .surface_glyph_atlas_side(menu::MenuSurfaceKind::Dashboard)
                .unwrap_or(fallback),
            ActiveSurface::Hud => self.hud.glyph_atlas_side().unwrap_or(fallback),
            ActiveSurface::None => fallback,
        }
    }

    /// Boot shader loading screen, mounted only while shaders compile.
    #[must_use]
    pub fn boot_loading_ui(&self) -> Option<&gemdota2_ui::Ui> {
        self.menu.boot_loading_ui()
    }

    #[must_use]
    pub fn dashboard_ui(&self) -> Option<&gemdota2_ui::Ui> {
        self.menu.dashboard_ui()
    }

    #[must_use]
    pub fn active_ui(&self) -> Option<&gemdota2_ui::Ui> {
        if self.is_on_loading_screen()
            && let Some(ui) = self.menu.boot_loading_ui()
        {
            return Some(ui);
        }
        let phase = self.phase();
        if let Some(ui) = self.menu.active_ui(phase) {
            return Some(ui);
        }
        if matches!(phase, Phase::Starting | Phase::Playing | Phase::Ended(_))
            && self.holding_live_match_surface()
        {
            return self.held_menu_ui();
        }
        if phase == Phase::Selecting {
            return self.held_menu_ui();
        }
        self.hud.ui()
    }

    #[must_use]
    pub fn is_presenting_match_hud(&self) -> bool {
        matches!(
            self.last_active_surface,
            ActiveSurface::Hud | ActiveSurface::ModalOverHud
        )
    }

    /// Whether the match waits for all that is in it, and what was shown before stays.
    #[must_use]
    pub fn holding_live_match_surface(&self) -> bool {
        let is_on_its_way = self.gpu_upload_barrier && !self.live_match_gpu_ready;
        match self.last_ready_surface {
            ActiveSurface::Dashboard
            | ActiveSurface::ModalOverDashboard
            | ActiveSurface::Selection
            | ActiveSurface::ModalOverSelection => !self.hud.is_mounted() || is_on_its_way,
            ActiveSurface::None => is_on_its_way,
            _ => false,
        }
    }

    /// Whether a match is on its way that the client was started with, so that no menu is there to
    /// stay until all of it has come.
    fn is_match_first_to_show(&self) -> bool {
        matches!(
            self.phase(),
            Phase::Starting | Phase::Playing | Phase::Ended(_)
        ) && self.last_ready_surface == ActiveSurface::None
            && self.holding_live_match_surface()
    }

    fn is_on_loading_screen(&self) -> bool {
        self.menu.has_boot_loading()
            && (self.boot_shader_loading_active() || self.is_match_first_to_show())
    }

    fn held_menu_ui(&self) -> Option<&gemdota2_ui::Ui> {
        match self.last_ready_surface {
            ActiveSurface::Selection | ActiveSurface::ModalOverSelection => self
                .menu
                .selection_ui()
                .or_else(|| self.menu.dashboard_ui()),
            ActiveSurface::Dashboard | ActiveSurface::ModalOverDashboard => {
                self.menu.dashboard_ui()
            }
            _ => self
                .menu
                .dashboard_ui()
                .or_else(|| self.menu.selection_ui()),
        }
    }

    /// Underlying base UI behind an open modal overlay (Dashboard, SelectionScreen, or MatchHud).
    #[must_use]
    pub fn base_ui(&self) -> Option<&gemdota2_ui::Ui> {
        if !self.menu.settings_open() {
            return None;
        }
        let phase = self.phase();
        self.menu.base_ui(phase).or_else(|| self.hud.ui())
    }

    /// A closed window which still fades over the active screen.
    #[must_use]
    pub fn fading_ui(&self) -> Option<&gemdota2_ui::Ui> {
        self.menu.fading_ui()
    }

    #[must_use]
    pub fn active_texture_links(&self) -> &[Link<Texture>] {
        let phase = self.phase();
        if self.menu.active_ui(phase).is_some() {
            self.menu.active_texture_links(phase)
        } else {
            self.hud_texture_links()
        }
    }

    #[must_use]
    pub fn active_image_paths(&self) -> &[String] {
        let phase = self.phase();
        if self.menu.active_ui(phase).is_some() {
            &[]
        } else {
            self.hud_image_paths()
        }
    }

    pub fn set_menu_capabilities(&mut self, caps: MenuCapabilities) {
        self.menu.set_capabilities(caps);
    }

    #[must_use]
    pub fn menu_capabilities(&self) -> &MenuCapabilities {
        self.menu.capabilities()
    }

    pub fn set_present_mode_setting(&mut self, mode: PresentModeSetting) -> bool {
        self.menu.set_present_mode(mode)
    }

    #[must_use]
    pub fn present_mode_setting(&self) -> PresentModeSetting {
        self.menu.present_mode()
    }

    pub fn set_connect_target(&mut self, address: String, name: String) {
        self.menu.set_connect_target(&address, &name);
    }

    pub fn set_local_recordings(&mut self, recordings: impl Into<LocalRecordings>) {
        self.menu.set_local_recordings(recordings);
    }

    pub fn set_recording_perspective(&mut self, perspective: gemdota2_engine::api::Perspective) {
        self.menu.set_recording_perspective(perspective);
    }

    #[must_use]
    pub fn recording_perspective(&self) -> gemdota2_engine::api::Perspective {
        self.menu.recording_perspective()
    }

    /// Whether a recording may take the place of what is on. A match goes on until its player leaves
    /// it, and the menu says so, or the HUD while there is one.
    pub fn admits_recording(&mut self) -> bool {
        let is_free = match self.phase() {
            Phase::Offline => self.menu.held_seat().is_none(),
            Phase::Ended(_) => true,
            _ => self.session.is_recording(),
        };
        if !is_free {
            self.report_host_error("Cannot open recording: leave the match first".to_owned());
            self.notify(self.last_at, "DotaOSS_Recording_LeaveMatchFirst");
        }
        is_free
    }

    pub fn set_dashboard_view(&mut self, view: DashboardView) {
        self.menu.set_dashboard_view(view);
    }

    pub fn report_connection_error(&mut self, reason: String) {
        self.menu.report_connection_error(reason);
    }

    pub fn report_host_error(&mut self, reason: String) {
        self.menu.report_host_error(reason);
    }

    #[must_use]
    pub fn active_map_id(&self) -> Option<dotaoss_proto::MapId> {
        self.active_map_id
    }

    #[must_use]
    pub(crate) fn pack_supports_map(&self, map: dotaoss_proto::MapId) -> bool {
        let app = self.session.app();
        if let Some(pack) = app.pack()
            && !pack.maps().is_empty()
        {
            return pack.has_map(map.0);
        }
        app.boot_descriptor()
            .is_none_or(|d| d.maps.is_empty() || d.has_map(map.0))
    }

    fn reset_map_bound_hydration(&mut self) {
        self.hydrated.terrain_failed = false;
        self.hydrated.hud_failed = false;
        self.hydrated.hud_attempt_version = None;
        self.hydrated.world_bars_attempt_version = None;
        if !self.custom_terrain && self.hydrated.terrain_hydrated {
            self.terrain = TerrainGrid::default();
            self.effects.set_terrain(&self.terrain);
            self.camera.reset_height();
            self.hydrated.terrain_hydrated = false;
        }
        // Keep an already-mounted `MatchHud` alive across map switches (`Demo` <-> `Practice`)
        // and swap only its minimap + spatial bounds in place on `hydrate_pack_inner`.
        self.loaded_hud_map_id = None;
        self.loaded_terrain_map_id = None;
        self.fog.invalidate();
        self.bump_scene_revision();
    }

    pub(crate) fn set_active_map(&mut self, map: Option<dotaoss_proto::MapId>) {
        if self.active_map_id == map {
            return;
        }
        self.active_map_id = map;
        // Preserve mounted `MatchHud` and `TerrainGrid` across Demo/Match -> Menu transitions
        // (`map == None`); only tear down and rehydrate when entering a DIFFERENT concrete map.
        if let Some(next_map) = map
            && self
                .loaded_hud_map_id
                .is_some_and(|loaded| loaded != next_map)
        {
            self.reset_map_bound_hydration();
        }
    }

    /// Currently hovered world unit (updated on pointer events and re-picked each presented frame).
    #[must_use]
    pub fn hovered_unit(&self) -> Option<EntityId> {
        self.hovered_unit
    }

    /// Whether the in-match Dashboard overlay (`RETURN TO GAME` / `DISCONNECT`) is currently open
    /// over a live match (`Phase::Starting | Phase::Playing`).
    #[must_use]
    pub fn is_dashboard_over_match(&self) -> bool {
        self.menu.dashboard_over_match()
    }

    /// Open the in-match Dashboard overlay (`RETURN TO GAME` / `DISCONNECT`) without sending
    /// `ClientMsg::LeaveGame` so an accidental click on `#DashboardButton` cannot forfeit a match.
    pub fn open_dashboard_over_match(&mut self, at: Instant) {
        if matches!(self.phase(), Phase::Starting | Phase::Playing) {
            self.let_go_of_match(at);
            self.menu.set_dashboard_over_match(true);
            if !self.menu.has_dashboard() {
                self.hydrate_pack(at);
            }
            if self
                .menu
                .bind_dashboard_for_frame(at, self.phase(), self.session.app().lobby())
                .is_err()
            {
                self.input_errors = self.input_errors.saturating_add(1);
            }
            if self.menu.invalidate_dashboard().is_err() {
                self.input_errors = self.input_errors.saturating_add(1);
            }
        } else {
            self.leave_to_dashboard(at);
        }
    }

    /// Go back to the menu. A match on a server goes on without its player, who can come back to it:
    /// only `Input::Leave` gives a seat up for good, and a server takes nobody back after it.
    pub fn leave_to_dashboard(&mut self, at: Instant) {
        self.camera.clear_edge_pan(at);
        self.marquee = None;
        self.menu.set_dashboard_over_match(false);
        if self.session.is_network() && self.phase() != Phase::Offline {
            self.menu.hang_up();
        }
        self.reset_network(at);
    }

    /// The seat in a match on a server that the player can come back to.
    #[must_use]
    pub fn held_seat(&self) -> Option<&HeldSeat> {
        self.menu.held_seat()
    }

    /// Go on with the services and the profiles that were kept, unless the text is damaged.
    pub fn restore_accounts(&mut self, text: &str) -> bool {
        self.menu.restore_accounts(text)
    }

    #[must_use]
    pub fn accounts(&self) -> &Accounts {
        self.menu.accounts()
    }

    /// What is looked for on the service now.
    #[must_use]
    pub fn search(&self) -> Option<Search> {
        self.menu.search()
    }

    /// Whether the player is choosing an avatar.
    #[must_use]
    pub fn wants_avatar(&self) -> bool {
        self.menu.wants_avatar()
    }

    /// Take the picture that the player chose for an avatar.
    pub fn on_avatar_chosen(&mut self, bytes: &[u8]) {
        self.menu.on_avatar_chosen(bytes);
    }

    /// Tell the player that this host cannot reach the service that was asked for something.
    pub fn on_service_unreachable(&mut self) {
        self.menu.on_service_unreachable();
    }

    /// How the host reads its local time.
    pub fn set_local_clock(&mut self, clock: fn() -> gemdota2_ui::LocalMoment) {
        self.menu.set_local_clock(clock);
    }

    pub fn restore_seat(&mut self, seat: HeldSeat) {
        self.menu.restore_seat(seat);
    }

    /// The host has lost the connection and is making it again. The match stays on the screen, and
    /// the player is told.
    pub fn on_link_lost(&mut self, at: Instant) {
        if !self.session.on_link_lost() {
            return;
        }
        self.let_go_of_match(at);
        self.router.cancel();
        self.menu.set_notice_of(refusal::RECONNECTING);
        self.tell_of_link(at);
    }

    #[must_use]
    pub fn is_link_lost(&self) -> bool {
        self.session.app().is_link_lost()
    }

    /// The line of the HUD fades after a while, so it is told anew for as long as it is true.
    fn tell_of_link(&mut self, at: Instant) {
        const AGAIN_NANOS: u64 = 2_000_000_000;
        if !self.is_link_lost() {
            if self.link_told.take().is_some() {
                self.menu.clear_notice();
            }
            return;
        }
        let is_due = |told| at.since(told).is_ok_and(|age| age.nanos() >= AGAIN_NANOS);
        if self.link_told.is_none_or(is_due) {
            self.link_told = Some(at);
            self.notify(at, refusal::RECONNECTING);
        }
    }

    /// Go on with what is on over another connection, for a host that has to greet the server again.
    pub fn dial_again(&mut self, at: Instant) -> Result<(), ClientError> {
        Ok(self.session.dial_again(at)?)
    }

    /// Let go of what the pointer holds in the match, for a screen that opens over it and has the
    /// pointer from now on.
    fn let_go_of_match(&mut self, at: Instant) {
        if self.on_pointer_lost(at, Pointer::Mouse).is_err() {
            self.input_errors = self.input_errors.saturating_add(1);
        }
    }

    fn open_settings_over_hud(&mut self, at: Instant) {
        self.let_go_of_match(at);
        self.settings_requested = true;
        if !self.menu.has_settings() || self.menu.settings_needs_remount() {
            self.hydrate_pack(at);
        }
        if self.menu.has_settings() {
            if self
                .menu
                .sync_settings_values(&self.camera, &self.audio, self.router.keys())
                .is_err()
            {
                self.input_errors = self.input_errors.saturating_add(1);
            }
            self.menu.open_settings(true);
        }
    }

    /// Reset the active network session back to a fresh `Phase::Offline` state while
    /// preserving mounted pack assets and hydrated menu/HUD UI.
    pub fn reset_network(&mut self, at: Instant) {
        self.session.reset_network();
        self.forget_session(at);
        self.set_active_map(None);
        let _ = self.enforce_residency_budget(at);
    }

    /// Record an unexpected host transport close (EOF/drop) so the UI enters `Phase::Disconnected`
    /// and displays the Reconnect / Abandon dock. Whoever no server has answered yet is back at the
    /// menu instead, which offers the way back to a seat if there is one.
    pub fn on_transport_closed(&mut self, reason: Option<String>) {
        if self.phase() == Phase::Connecting {
            self.reset_network(self.last_at);
            if let Some(reason) = reason {
                self.menu.report_connection_error(reason);
            }
            return;
        }
        self.session.mark_disconnected();
        self.router.cancel();
        self.floaters.clear();
        self.link_told = None;
        // The server hangs up at the end of a match, which is no news to anybody.
        let is_over = matches!(self.phase(), Phase::Ended(_));
        self.menu.on_transport_closed(reason.filter(|_| !is_over));
    }

    #[must_use]
    pub fn menu_status_message(&self) -> Option<&str> {
        self.menu.status_message()
    }

    #[must_use]
    pub fn is_menu_searching(&self) -> bool {
        self.menu.is_searching()
    }

    /// Replace the live match session with an opened `.drp` recording via the single
    /// `Match::recording` path, preserving host capabilities, viewport, and local recordings list.
    pub fn open_recording(
        &mut self,
        at: Instant,
        bytes: Vec<u8>,
        perspective: gemdota2_engine::api::Perspective,
    ) -> Result<(), ClientError> {
        let session = match Match::recording(bytes, at, perspective) {
            Ok(s) => s,
            Err(err) => {
                self.menu
                    .report_host_error(format!("Cannot open recording: {err}"));
                return Err(err.into());
            }
        };
        self.install_recording_session(at, session);
        Ok(())
    }

    /// Install an already-parsed `Match::recording` session decoded off the event thread.
    /// Preserves hydrated UI, `OverlayPageRegistry`, and `last_ready_surface` so same-pack
    /// `Menu -> Replay` holds the live Dashboard cleanly until the replay is 100% ready.
    pub fn install_recording_session(&mut self, at: Instant, session: Match) {
        self.session = session;
        self.active_map_id = None;
        self.active_match_plan.clear();
        self.forget_session(at);
        self.bump_scene_revision();
    }

    pub fn set_display_fullscreen(&mut self, fullscreen: bool) {
        self.menu.set_display_fullscreen(fullscreen);
        if self.menu.settings_open()
            && self
                .menu
                .sync_settings_values(&self.camera, &self.audio, self.router.keys())
                .is_err()
        {
            self.input_errors = self.input_errors.saturating_add(1);
        }
    }

    pub fn set_dashboard_popup_blur(&mut self, blurred: bool) -> Result<(), ClientError> {
        self.menu.set_dashboard_popup_blur(blurred)
    }

    #[must_use]
    pub fn dashboard_view(&self) -> DashboardView {
        self.menu.dashboard_view()
    }

    #[must_use]
    pub fn menu_active_hero_filters(&self) -> &[gemdota2_ui::menu::HeroFilter] {
        self.menu.active_dashboard_hero_filters()
    }

    #[must_use]
    pub fn selected_dashboard_hero_id(&self) -> Option<dotaoss_proto::HeroId> {
        self.menu.selected_hero_id()
    }

    pub fn open_settings(&mut self, open: bool) {
        self.settings_requested = open;
        if open && (!self.menu.has_settings() || self.menu.settings_needs_remount()) {
            self.hydrate_pack_inner(self.last_at);
        }
        self.menu.open_settings(open);
        if self.menu.settings_open()
            && self
                .menu
                .sync_settings_values(&self.camera, &self.audio, self.router.keys())
                .is_err()
        {
            self.input_errors = self.input_errors.saturating_add(1);
        }
    }

    #[must_use]
    pub fn settings_open(&self) -> bool {
        self.menu.settings_open()
    }

    /// The settings that the window has for the player to change.
    #[must_use]
    pub fn shown_settings(&self) -> Vec<gemdota2_ui::menu::Field> {
        self.menu.shown_settings()
    }

    /// Count stock images in the mounted `PopupSettingsReborn` draw list whose pack assets are
    /// still `Pending` (or `>= 1` if Settings is not yet mounted while a pack is mounted).
    #[must_use]
    pub fn settings_pending_images(&self) -> usize {
        let Some((pack, assets)) = self.session.app().pack().zip(self.session.app().assets())
        else {
            return 0;
        };
        let Some(ui) = self.menu.settings_ui() else {
            return pack
                .plan_buckets(gemdota2_assets::Screen::Settings)
                .iter()
                .filter(|&&bid| !assets.is_bucket_ready(bid))
                .count()
                .max(1);
        };
        let list = ui.draw_list();
        hydrate::count_pending_stock_images(pack, assets, &list, None)
    }

    /// Toggle the in-match Shop overlay and bind its catalog/offers immediately, returning whether
    /// the Shop is now open.
    pub fn toggle_shop(&mut self, at: Instant) -> Result<bool, ClientError> {
        let settings = self.menu.settings();
        if let Some(hud) = self.hud.match_hud_mut() {
            hud.toggle_shop()?;
            hud.set_shop_search_focused(settings.on("dota_shop_search_autofocus"));
        }
        let snap = self.session.snapshot(at);
        self.hud.bind_snapshot(self.session.app(), &snap)?;
        Ok(self.shop_open())
    }

    #[must_use]
    pub fn shop_open(&self) -> bool {
        self.hud
            .match_hud()
            .is_some_and(gemdota2_engine::api::MatchHud::shop_open)
    }

    pub fn select_settings_section(&mut self, section_id: &str) -> Result<bool, ClientError> {
        if !self.menu.has_settings() || self.menu.settings_needs_remount() {
            let prev = self.settings_requested;
            self.settings_requested = true;
            self.hydrate_pack(self.last_at);
            self.settings_requested = prev || self.menu.settings_open();
        }
        self.menu.select_settings_section(section_id)
    }

    pub fn reset_hotkeys(&mut self) -> Result<(), ClientError> {
        self.router.keys_mut().reset_defaults();
        self.menu
            .sync_settings_values(&self.camera, &self.audio, self.router.keys())
    }

    #[must_use]
    pub fn audio_gains(&self) -> AudioGains {
        self.audio.gains()
    }

    pub fn set_audio_gains(&mut self, gains: AudioGains) {
        self.audio.set_gains(gains);
        if self
            .menu
            .sync_settings_values(&self.camera, &self.audio, self.router.keys())
            .is_err()
        {
            self.input_errors = self.input_errors.saturating_add(1);
        }
    }

    pub fn drain_host_commands(&mut self) -> Vec<HostCommand> {
        self.menu
            .tell_cursor(self.cursor_kind(), !self.cursor_images().is_empty());
        self.menu.drain_commands()
    }

    fn cursor_images(&self) -> &[CursorImage] {
        let descriptor = self.session.app().boot_descriptor();
        descriptor.map_or(&[], |descriptor| &descriptor.cursors)
    }

    /// The cursor for where the pointer is: that of a menu, of the HUD, or of what lies under it.
    fn cursor_kind(&self) -> CursorKind {
        let menu = self.menu.active_ui(self.phase());
        let hud = self.hud.match_hud();
        let ui = menu.or(hud.map(gemdota2_engine::api::MatchHud::ui));
        if ui.is_some_and(gemdota2_ui::Ui::is_dragged) {
            CursorKind::HandClosed
        } else if ui.is_some_and(gemdota2_ui::Ui::hovers_text_entry) {
            CursorKind::Text
        } else if menu.is_some() || !matches!(self.phase(), Phase::Playing | Phase::Ended(_)) {
            CursorKind::Dashboard
        } else if self.pointer_in_world && self.marquee.is_none() {
            self.world_cursor
        } else {
            let shop = hud.and_then(gemdota2_engine::api::MatchHud::shop_cursor);
            shop.unwrap_or(CursorKind::Default)
        }
    }

    /// How many pixels wide and high a cursor is: as many as the settings want, or else as the display
    /// does, which has so many of them for each of a usual one.
    #[must_use]
    pub fn cursor_side(&self, density: f64) -> u16 {
        let wanted = self.menu.cursor_scale();
        let scale = wanted.map_or(density, |thousandths| f64::from(thousandths) / 1000.0);
        let side = (CURSOR_SIDE * scale).round();
        side.clamp(1.0, f64::from(MAX_CURSOR_SIDE)) as u16
    }

    /// The picture of a cursor with so many pixels a side. There is none until the pack is there.
    #[must_use]
    pub fn cursor_image(&self, kind: CursorKind, side: u16) -> Option<CursorImage> {
        CursorImage::sized(self.cursor_images(), kind, side)
    }

    #[must_use]
    pub fn keys(&self) -> &Keys {
        self.router.keys()
    }

    pub fn keys_mut(&mut self) -> &mut Keys {
        self.router.keys_mut()
    }

    #[must_use]
    pub fn cast(&self) -> &cast::Cast {
        &self.cast
    }

    #[must_use]
    pub fn scores_open(&self) -> bool {
        self.hud.scores_open()
    }

    #[must_use]
    pub fn active_effect_count(&self) -> usize {
        self.effects.active_effect_count()
    }

    #[must_use]
    pub fn active_projectile_effect_count(&self) -> usize {
        self.effects.active_projectile_effect_count()
    }

    #[must_use]
    pub fn active_selection_effect_count(&self) -> usize {
        self.effects.active_selection_effect_count()
    }

    #[must_use]
    pub fn selection_particle_def_count(&self) -> usize {
        self.effects.selection_def_count()
    }

    #[must_use]
    pub fn audio_perspective(&self) -> Option<AudioPerspective> {
        self.audio.soundtrack.as_ref().map(Soundtrack::perspective)
    }

    #[must_use]
    pub fn audio_epoch(&self) -> Option<AudioEpoch> {
        self.audio.soundtrack.as_ref().map(Soundtrack::epoch)
    }

    #[must_use]
    pub fn audio_pending_commands(&self) -> usize {
        self.audio
            .soundtrack
            .as_ref()
            .map_or(0, |t| t.commands().len())
    }

    #[must_use]
    pub fn audio_frames_produced(&self) -> u64 {
        self.audio.frames_produced
    }

    #[must_use]
    pub fn audio_commands_drained(&self) -> u64 {
        self.audio.commands_drained
    }

    #[must_use]
    pub fn audio_commit_errors(&self) -> u64 {
        self.audio.commit_errors
    }

    #[must_use]
    pub fn audio_counts(&self) -> gemdota2_audio::Counts {
        self.audio
            .soundtrack
            .as_ref()
            .map_or_else(gemdota2_audio::Counts::default, Soundtrack::counts)
    }

    #[must_use]
    pub fn audio_waiting_clips(&self) -> usize {
        self.audio
            .soundtrack
            .as_ref()
            .map_or(0, Soundtrack::waiting_count)
    }

    #[must_use]
    pub fn audio_errors(&self) -> u64 {
        self.audio.reproject_errors
            + self.audio.project_errors
            + self.audio.commit_errors
            + self.audio.speed_errors
            + self.audio.clip_decode_errors
    }

    /// Hold `mask` in the place of every face that speaks, whether its model has room for it.
    #[cfg(any(test, feature = "snapshot"))]
    pub fn mask_faces(&mut self, mask: Option<Vec<gemdota2_draw::FaceOffset>>) {
        self.faces.mask = mask;
    }

    /// Have faces do nothing by themselves from now on, neither blink nor smile.
    #[cfg(feature = "snapshot")]
    pub fn still_faces(&mut self) {
        self.faces.are_still = true;
    }

    /// Draw bodies in panels without their smoke and fire, to see where the bodies themselves end.
    #[cfg(feature = "snapshot")]
    pub fn bare_portraits(&mut self) {
        self.portrait_effects.are_off = true;
    }

    /// Every sound the mixer started since the last call. The first call begins to listen.
    #[cfg(any(test, feature = "snapshot"))]
    pub fn take_sounded(&mut self) -> Vec<audio::Sounded> {
        self.audio.sounded.replace(Vec::new()).unwrap_or_default()
    }

    /// Every input that was taken since the last call, as it is written for debugging, and of a long
    /// time without a call the first of them.
    #[cfg(feature = "snapshot")]
    pub fn take_ordered(&mut self) -> Vec<String> {
        std::mem::take(&mut self.ordered)
    }

    /// The path of every clip that is decoded, none for one whose number means nothing any more.
    #[cfg(any(test, feature = "snapshot"))]
    pub fn decoded_sounds(&self) -> impl Iterator<Item = Option<&str>> {
        self.audio.decoded()
    }

    /// Every sound the mixer turned down or could not play in full since the last call, once
    /// [`Self::take_sounded`] has begun to listen.
    #[cfg(any(test, feature = "snapshot"))]
    pub fn take_unheard(&mut self) -> Vec<audio::Unheard> {
        std::mem::take(&mut self.audio.unheard)
    }

    #[must_use]
    pub fn input_errors(&self) -> u64 {
        self.input_errors
    }

    #[must_use]
    pub fn clamped_frames(&self) -> u64 {
        self.hud.clamped_frames()
            + self.world_overlay.clamped_frames()
            + self.menu.clamped_frames()
            + self.modal_surface.as_ref().map_or(0, |s| s.clamped_frames)
    }

    #[must_use]
    pub fn complex_clips(&self) -> u32 {
        self.active_publication(self.phase())
            .map_or(0, |p| p.complex_clips)
    }

    #[must_use]
    pub fn complex_clip_fallbacks(&self) -> u64 {
        self.hud.complex_clip_fallbacks()
            + self.menu.complex_clip_fallbacks()
            + self
                .modal_surface
                .as_ref()
                .map_or(0, |s| s.complex_clip_fallbacks)
    }

    #[must_use]
    pub fn rejoin_key(&self) -> Option<SeatKey> {
        self.session.app().session().rejoin_key()
    }

    fn flush_pending_scrub_seek(&mut self, at: Instant) -> Result<(), ClientError> {
        if let Some((seek_at, tick)) = self.pending_scrub_seek.take() {
            let stamp = if at.nanos() >= seek_at.nanos() {
                at
            } else {
                seek_at
            };
            self.input(stamp, Input::Transport(Control::Seek(tick)))?;
        }
        Ok(())
    }

    #[must_use]
    pub fn actor_rig_count(&self) -> usize {
        self.cast.rig_count()
    }

    #[must_use]
    pub fn actor_pose_count(&self) -> usize {
        self.cast.pose_count()
    }

    #[cfg(any(test, feature = "snapshot"))]
    #[must_use]
    pub fn actor_pose_palette(&self, id: EntityId) -> Option<Vec<Bone>> {
        self.cast.pose_palette(id)
    }

    /// Iterate all currently staged live actors with their persistent GPU `Animator<'static>`.
    pub fn live_animated_actors(&self) -> impl Iterator<Item = cast::LiveAnimatedActor<'_>> {
        self.cast.animated_actors()
    }

    /// Iterate all currently active isolated `<DOTAPortrait>` / `<DOTAScenePanel>` GPU animators.
    pub fn portrait_animators(&self) -> impl Iterator<Item = &PortraitAnim> {
        self.portrait_animators.values()
    }

    /// The illusion that a portrait shows, if it shows one.
    pub fn illusion_in_portrait(&self, portrait: InstanceKey) -> Option<EntityId> {
        self.illusion_portraits.get(&portrait).copied()
    }

    /// Whether a world unit actor is currently invisible (`StatusFlags::INVISIBLE`).
    pub fn unit_is_invisible(&self, key: InstanceKey) -> bool {
        self.invisible_units.contains(&key)
    }

    /// Iterate all currently active live GPU-evaluated spell/projectile effects.
    pub fn live_effects(&self) -> impl Iterator<Item = &effects::LiveEffect> {
        self.effects.live_effects()
    }

    /// Drain queued GPU particle lifecycle actions (`EndCap`, `Release`) for effects started
    /// at or before `game_micros`.
    pub fn take_effect_actions_at(&mut self, game_micros: i64) -> Vec<FxCue> {
        self.effects.take_pending_actions_at(game_micros)
    }

    #[must_use]
    pub fn evicted_effects(&self) -> u64 {
        self.effects.evicted_effects()
    }

    /// Retire effects whose GPU `Evaluator` lifecycle has reached `Phase::Dead`.
    pub fn retire_finished_effects(&mut self, finished: &[FxEffectId]) {
        self.effects.retire_effects(finished);
    }

    #[must_use]
    pub fn camera(&self) -> &CameraRig {
        &self.camera
    }

    pub fn camera_mut(&mut self) -> &mut CameraRig {
        &mut self.camera
    }

    #[must_use]
    pub fn terrain(&self) -> &TerrainGrid {
        &self.terrain
    }

    pub fn mount_terrain(&mut self, terrain: TerrainGrid) {
        self.custom_terrain = true;
        self.terrain = terrain;
        self.effects.set_terrain(&self.terrain);
        self.camera.reset_height();
    }

    pub fn mount_keys(&mut self, keys: Keys) {
        self.custom_keys = true;
        self.router = InputRouter::new(keys.with_playback_defaults());
    }

    /// Select a named keymap preset from the mounted pack's cooked `DefaultKeymap`
    /// (for example `"ARROW"` or `"WASD"`).
    pub fn select_keymap(&mut self, template: &str) -> Result<(), ClientError> {
        self.keymap_template = Some(template.to_owned());
        self.custom_keys = false;
        if let Some(desc) = self.session.app().boot_descriptor()
            && !desc.default_keymap.templates.is_empty()
        {
            let keys = Keys::from_keymap(&desc.default_keymap, Some(template))?;
            self.router = InputRouter::new(keys.with_playback_defaults());
            self.hydrated.keys_hydrated = true;
        }
        Ok(())
    }

    pub fn set_ally_click(&mut self, policy: AllyClick) {
        self.ally_click = policy;
    }

    pub fn mount_overlay_pages(&mut self, pages: Vec<OwnedPage>) -> Vec<OverlayPageId> {
        pages
            .into_iter()
            .map(|page| self.overlay_pages.register_owned_page(page))
            .collect()
    }

    pub fn mount_hud(
        &mut self,
        hud: MatchHud,
        image_paths: Vec<String>,
        regions: BTreeMap<String, PaintRegion>,
    ) -> Result<(), ClientError> {
        self.hud.mount(hud, image_paths, regions)?;
        self.bump_scene_revision();
        Ok(())
    }

    #[must_use]
    pub fn hud_ui(&self) -> Option<&gemdota2_ui::Ui> {
        self.hud.ui()
    }

    #[must_use]
    pub fn match_hud(&self) -> Option<&MatchHud> {
        self.hud.match_hud()
    }

    #[must_use]
    pub fn match_hud_mut(&mut self) -> Option<&mut MatchHud> {
        self.hud.match_hud_mut()
    }

    #[must_use]
    pub fn hud_texture_links(&self) -> &[Link<Texture>] {
        self.hud
            .hud
            .as_ref()
            .map_or(&[], |(_, s)| s.texture_links.as_slice())
    }

    #[must_use]
    pub fn hud_initial_overlay_pages(&self) -> &[usize] {
        &self.hydrated.hud_initial_overlay_pages
    }

    #[must_use]
    pub fn hud_image_paths(&self) -> &[String] {
        self.hud
            .hud
            .as_ref()
            .map_or(&[], |(_, s)| s.paths.as_slice())
    }

    pub fn mount_dashboard(
        &mut self,
        dash: gemdota2_ui::menu::Dashboard,
        regions: BTreeMap<String, PaintRegion>,
    ) -> Result<(), ClientError> {
        self.menu
            .mount_dashboard(dash, Vec::new(), Vec::new(), regions)?;
        self.bump_scene_revision();
        Ok(())
    }

    pub fn mount_selection(
        &mut self,
        screen: SelectionScreen,
        regions: BTreeMap<String, PaintRegion>,
    ) -> Result<(), ClientError> {
        self.menu.mount_selection(screen, regions)?;
        self.bump_scene_revision();
        Ok(())
    }

    pub fn mount_audio(&mut self, routing: Arc<Routing>, media: Media, soundtrack: Soundtrack) {
        let epoch = soundtrack.epoch();
        self.audio.epoch_gen = self.audio.epoch_gen.max(epoch.playout);
        let seat = self.session.app().authority().seat;
        self.audio.install(audio::AudioInstall {
            now: self.last_at,
            routing,
            media,
            soundtrack,
            epoch,
            world_epoch: None,
            seat,
        });
    }

    /// Keep a device going through the frame that begins now, however long it takes.
    pub fn forecast_audio(&mut self) -> Result<(), ClientError> {
        self.audio.forecast()
    }

    pub fn supervisor_mut(&mut self) -> &mut DeviceSupervisor {
        &mut self.audio.supervisor
    }

    #[must_use]
    pub fn session(&self) -> &Match {
        &self.session
    }

    pub fn session_mut(&mut self) -> &mut Match {
        &mut self.session
    }

    #[must_use]
    pub fn phase(&self) -> Phase {
        self.session.app().phase()
    }

    fn sync_epoch_and_audio(&mut self, at: Instant) -> Result<(), ClientError> {
        let snap = self.session.snapshot(at);
        self.audio.seat = snap.authority.seat;
        if let Some(frame) = &snap.frame {
            let epoch = frame.header().epoch;
            self.effects.enter_epoch(epoch);
            if self.last_epoch.is_some_and(|prev| prev != epoch) {
                self.trees.forget_falls();
                self.fog.invalidate();
            }
            self.last_epoch = Some(epoch);
            self.audio.reproject_if_needed(audio::Cut {
                world_epoch: epoch,
                perspective: snap.viewpoint.perspective,
                seat: snap.authority.seat,
                match_id: snap.match_id,
                rate: frame.rate(),
                game_tick: frame.game_tick(),
            });
        }
        // A server's pause stops the game time heard just as a local one does.
        let paused = snap.pause.is_some() || snap.playback.is_some_and(|pb| pb.paused);
        let speed = snap.playback.map_or(Speed::Normal, |pb| pb.speed);
        let speed = (!paused).then_some(speed);
        if let Some(track) = &mut self.audio.soundtrack
            && self.audio.last_speed != Some(speed)
        {
            track.speed(speed)?;
            self.audio.last_speed = Some(speed);
        }
        Ok(())
    }

    pub fn input(&mut self, at: Instant, input: Input) -> Result<(), ClientError> {
        match &input {
            Input::Select(_, id) => self.effects.queue_selection_flash(*id),
            Input::SelectGroup(_, ids) => {
                for &id in ids {
                    self.effects.queue_selection_flash(id);
                }
            }
            Input::Leave => self.floaters.clear(),
            _ => {}
        }
        let spoken = self.spoken(at, &input);
        let order = match &input {
            Input::Play(_, action) | Input::PlayByAll(_, action) | Input::QueueOrder(_, action) => {
                Some(action.slot())
            }
            _ => None,
        };
        let order_target = match &input {
            Input::Play(_, action) | Input::PlayByAll(_, action) | Input::QueueOrder(_, action) => {
                match action {
                    Action::Attack(Target::Unit(id) | Target::VectorUnit { unit: id, .. }) => {
                        Some((*id, true))
                    }
                    Action::Follow(id)
                    | Action::Cast(_, Target::Unit(id) | Target::VectorUnit { unit: id, .. })
                    | Action::Use(_, Target::Unit(id) | Target::VectorUnit { unit: id, .. })
                    | Action::Put(_, Target::Unit(id) | Target::VectorUnit { unit: id, .. }) => {
                        Some((*id, false))
                    }
                    _ => None,
                }
            }
            _ => None,
        };
        if let Some(Some(slot)) = order {
            self.asked = Some(slot);
        }
        #[cfg(feature = "snapshot")]
        let asked = format!("{input:?}");
        let given = self.observe_session(|session, obs| session.input_with(at, input, obs));
        if given.is_ok()
            && let Some((id, is_attack)) = order_target
        {
            if is_attack {
                self.effects.queue_attack_order_flash(id);
            } else {
                self.effects.queue_selection_flash(id);
            }
        }
        #[cfg(feature = "snapshot")]
        if given.is_ok() && self.ordered.len() < 256 {
            self.ordered.push(asked);
        }
        match (&given, spoken) {
            (Ok(()), Some(spoken)) => self.audio.answer(&spoken),
            (Err(error), _) => self.deny(at, order.flatten(), error),
            _ => {}
        }
        given?;
        self.sync_epoch_and_audio(at)
    }

    /// What the player asks for with a key or the pointer. One that is turned down was told to them,
    /// and is no fault that the host has to hear of.
    fn ask(&mut self, at: Instant, input: Input) -> Result<(), ClientError> {
        match self.input(at, input) {
            Err(ClientError::Match(error)) if error.is_denial() => Ok(()),
            asked => asked,
        }
    }

    pub fn asset_event(&mut self, at: Instant, event: AssetEvent) -> Result<(), ClientError> {
        self.observe_session(|session, obs| session.asset_with(at, event, obs))?;
        self.bump_scene_revision();
        Ok(())
    }

    pub fn on_server_frame(&mut self, at: Instant, frame: &[u8]) -> Result<(), ClientError> {
        let heard = self.observe_session(|session, obs| session.receive_frame(at, frame, obs));
        self.on_heard(at, heard)
    }

    pub fn on_server_msg(&mut self, at: Instant, msg: ServerMsg) -> Result<(), ClientError> {
        let heard = self.observe_session(|session, obs| session.receive_msg(at, msg, obs));
        self.on_heard(at, heard)
    }

    /// Whatever the server says can change whether there is a seat to come back to.
    fn on_heard(&mut self, at: Instant, heard: Result<(), MatchError>) -> Result<(), ClientError> {
        match heard {
            Ok(()) => {
                if let Some(key) = self.session.running_seat() {
                    self.menu.hold_seat(key);
                } else if self.session.is_network() && matches!(self.phase(), Phase::Ended(_)) {
                    self.menu.let_go_of_seat(self.rejoin_key());
                }
                self.tell_of_link(at);
                self.sync_epoch_and_audio(at)
            }
            // The host asks again.
            Err(MatchError::SeatHeld) => Err(MatchError::SeatHeld.into()),
            Err(err) => {
                let mut reason = err.to_string();
                if err.is_turned_away() {
                    // Another server than that of the seat says nothing of it.
                    if self.menu.let_go_of_seat(self.rejoin_key()).is_some() {
                        "the match is over, or your seat in it was given up"
                            .clone_into(&mut reason);
                    }
                    self.reset_network(at);
                }
                self.menu.report_connection_error(reason);
                Err(err.into())
            }
        }
    }

    pub fn next_outgoing_frame(&mut self) -> Result<Option<Vec<u8>>, MatchError> {
        self.session.next_outgoing_frame()
    }

    pub fn send_all<E>(&mut self, write: impl FnMut(&ClientMsg) -> Result<(), E>) -> Result<(), E> {
        self.session.send_all(write)
    }

    /// Center the camera on the focused or owned hero (falling back to the first visible hero).
    pub fn center_on_hero(&mut self, at: Instant) {
        let snap = self.session.snapshot(at);
        let hero_pos = snap.frame.as_ref().and_then(|frame| {
            snap.viewpoint
                .focus
                .or(snap.authority.seat)
                .and_then(|s| frame.hero(s))
                .or_else(|| frame.players().iter().find_map(|p| frame.hero(p.slot)))
                .map(|h| h.position())
        });
        if let Some(pos) = hero_pos {
            self.camera.center_on(at, pos);
            self.initial_camera_framed = true;
        }
    }

    /// Go to the selected unit and stay over it until its portrait is let go.
    fn hold_portrait(&mut self, at: Instant, held: bool) {
        let snap = self.session.snapshot(at);
        let unit = if held {
            snap.selected_unit
        } else {
            self.held_portrait
        };
        let place = (snap.frame.as_ref()).and_then(|frame| Some(frame.unit(unit?)?.position()));
        self.held_portrait = unit.filter(|_| held && place.is_some());
        if !held && !self.camera.following() {
            // It was moved by hand since, and stays there.
            return;
        }
        let Some(place) = place else {
            self.camera.set_follow(at, false, None);
            return;
        };
        self.focus_point(at, place);
        self.camera.set_follow(at, held, Some(place));
    }

    /// Center the camera on an explicit world coordinate and disable initial auto-framing.
    pub fn focus_point(&mut self, at: Instant, pos: Vec2) {
        self.camera.center_on(at, pos);
        self.initial_camera_framed = true;
    }

    /// Clone the displayed `WorldView` at `at` for structured capture inspection.
    #[cfg(feature = "snapshot")]
    #[must_use]
    pub fn world_view(&self, at: Instant) -> Option<dotaoss_proto::WorldView> {
        self.session
            .snapshot(at)
            .frame
            .map(|f| f.snapshot().clone())
    }

    pub fn on_wheel(&mut self, at: Instant, steps: i32) {
        if self.wheel(at, steps).is_err() {
            self.input_errors = self.input_errors.saturating_add(1);
        }
    }

    fn wheel(&mut self, at: Instant, steps: i32) -> Result<(), ClientError> {
        if self.menu.settings_open() {
            if !self.menu.on_settings_wheel(steps)? {
                self.turn_wheel(at, steps)?;
            }
            return Ok(());
        }
        let phase = self.phase();
        // No world is behind the menu whose camera it could move.
        let is_in_menu = self.menu.shows_dashboard(phase) || phase == Phase::Selecting;
        let menu = is_in_menu.then(|| self.menu.active_ui_mut(phase)).flatten();
        if let Some(ui) = menu {
            ui.wheel(steps);
            return Ok(());
        }
        let hud = self.hud.match_hud_mut();
        if !hud.is_some_and(|hud| hud.ui_mut().wheel(steps)) {
            self.turn_wheel(at, steps)?;
        }
        Ok(())
    }

    /// The wheel is a key of its own for each way that it turns, and does what that is bound to.
    fn turn_wheel(&mut self, at: Instant, steps: i32) -> Result<(), ClientError> {
        let code = if steps > 0 { WHEEL_UP } else { WHEEL_DOWN };
        let chord = Chord::from_w3c_code(code, false, false, false);
        let bound = chord.and_then(|chord| self.router.keys().lookup(chord));
        // Several notches at once are one movement, whatever is held with it.
        if let Some(Hotkey::Zoom { is_nearer }) = bound
            && !self.menu.settings_open()
        {
            let far = steps.saturating_abs();
            self.camera.zoom(if is_nearer { far } else { -far });
            return Ok(());
        }
        let modifiers = Modifiers {
            ctrl: self.ctrl_held,
            alt: self.alt_overlay.is_held(),
            shift: false,
        };
        for down in [true, false] {
            self.on_key(at, code, modifiers, down, false)?;
        }
        Ok(())
    }

    pub fn on_pointer_lost(&mut self, at: Instant, source: Pointer) -> Result<(), ClientError> {
        self.flush_pending_scrub_seek(at)?;
        self.camera.clear_edge_pan(at);
        self.pointer_in_world = false;
        self.hovered_unit = None;
        self.marquee = None;
        if let Some((hud, _)) = &mut self.hud.hud {
            self.router.pointer_lost(hud, at, source)?;
        }
        if self.held_portrait.is_some() {
            self.hold_portrait(at, false);
        }
        Ok(())
    }

    /// Lets go of what is held: a window out of focus is not told that Alt or Ctrl went up.
    pub fn on_focus_lost(&mut self, at: Instant) -> Result<(), ClientError> {
        self.alt_overlay.hold(false);
        self.ctrl_held = false;
        self.let_go_of_hero(at);
        if let Some((hud, _)) = &mut self.hud.hud {
            hud.set_alt_held(false);
            hud.set_ctrl_held(false);
            hud.set_learn_held(false);
        }
        self.on_pointer_lost(at, Pointer::Mouse)
    }

    /// Route one platform-neutral host event through the unified input pipeline.
    pub fn on_event(
        &mut self,
        at: Instant,
        event: HostEvent<'_>,
    ) -> Result<Option<Hover>, ClientError> {
        match event {
            HostEvent::Key {
                code,
                modifiers,
                down,
                repeat,
            } => {
                self.on_key(at, code, modifiers, down, repeat)?;
                Ok(None)
            }
            HostEvent::Pointer {
                source,
                gesture,
                pixel,
                shift,
            } => self.on_pointer(at, source, gesture, pixel, shift),
            HostEvent::PointerLost { source } => {
                self.on_pointer_lost(at, source)?;
                Ok(None)
            }
            HostEvent::FocusLost => {
                self.on_focus_lost(at)?;
                Ok(None)
            }
            HostEvent::Wheel { steps } => {
                self.wheel(at, steps)?;
                Ok(None)
            }
            HostEvent::Resize { size } => {
                self.resize(size);
                Ok(None)
            }
        }
    }

    /// The second press of a key that selects looks at what is in hand then. A group without anyone in it
    /// selects nothing, so its key looks at what was in hand before.
    fn look_at_selected(&mut self, at: Instant, key: SelectKey) {
        let last = self.last_select_key_tap.replace((key, at));
        let is_double = last.is_some_and(|(last, since)| {
            last == key && at.nanos().saturating_sub(since.nanos()) <= DOUBLE_PRESS_NANOS
        });
        if !is_double {
            return;
        }
        let snap = self.session.snapshot(at);
        let frame = snap.frame.as_ref();
        let hero = snap.authority.seat.and_then(|seat| frame?.hero(seat));
        let selected = match key {
            SelectKey::Unit(id) => Some(id),
            SelectKey::Group(_) => snap.selected_unit,
        };
        let unit = selected.and_then(|id| frame?.unit(id));
        if let Some(place) = unit.or(hero).map(|unit| unit.position()) {
            self.camera.center_on(at, place);
        }
    }

    /// While the key of the hero is held, the camera goes with it, if the settings say so.
    fn follow_held_hero(&mut self, at: Instant) {
        /// A press that is over sooner only selects.
        const HELD_AFTER_NANOS: u64 = 250_000_000;
        let is_held = self
            .held_hero_key
            .is_some_and(|(_, since)| at.nanos().saturating_sub(since.nanos()) >= HELD_AFTER_NANOS);
        if is_held && self.camera.hold_select_to_follow() && !self.camera.following() {
            self.camera.set_follow(at, true, None);
        }
    }

    fn let_go_of_hero(&mut self, at: Instant) {
        if self.held_hero_key.take().is_some() && self.camera.following() {
            let snap = self.session.snapshot(at);
            let hero = snap
                .frame
                .as_ref()
                .and_then(|frame| subject(frame, snap.authority.seat, None));
            self.camera.set_follow(at, false, hero);
        }
    }

    /// Route a physical W3C `KeyboardEvent.code` edge through ONE unified `Keys` / `InputRouter` path.
    /// Returns `true` when the key was consumed by the client (allowing browser hosts to call
    /// `event.preventDefault()` on bound keys like `Tab`, `F1`, and `F2`).
    pub fn on_key(
        &mut self,
        at: Instant,
        code: &str,
        modifiers: Modifiers,
        down: bool,
        repeat: bool,
    ) -> Result<bool, ClientError> {
        // Told of first, whoever takes the key: Alt must not stay held behind a menu.
        let is_alt = matches!(code, "AltLeft" | "AltRight");
        let alt_now = if is_alt { down } else { modifiers.alt };
        let is_ctrl = matches!(code, "ControlLeft" | "ControlRight");
        let learn_now = if is_ctrl { down } else { modifiers.ctrl };
        self.alt_overlay.hold(alt_now);
        self.ctrl_held = learn_now;
        if !down
            && self
                .held_hero_key
                .is_some_and(|(key, _)| key.is_of_code(code))
        {
            self.let_go_of_hero(at);
        }
        if self.boot_shader_loading_active() {
            return Ok(true);
        }
        if down {
            self.flush_pending_scrub_seek(at)?;
        }
        if self.menu.settings_open() && down && repeat && code == "Escape" {
            return Ok(true);
        }
        if self.menu.on_settings_key(
            code,
            modifiers,
            down,
            self.router.keys_mut(),
            &self.camera,
            &self.audio,
        )? {
            self.settings_requested = self.menu.settings_open();
            return Ok(true);
        }
        let asked_server = self.menu.asks_typed_server(self.phase());
        if self
            .menu
            .on_dashboard_key(self.phase(), code, modifiers, down)
        {
            if asked_server && !self.menu.asks_typed_server(self.phase()) {
                self.reset_network(at);
            }
            return Ok(true);
        }
        if self.menu.dashboard_over_match()
            && matches!(self.phase(), Phase::Starting | Phase::Playing)
        {
            if down && !repeat && code == "Escape" {
                self.menu.set_dashboard_over_match(false);
            }
            return Ok(true);
        }
        if self.phase() == Phase::Selecting
            && let Some(sel) = self.menu.selection_mut()
        {
            if !down {
                return Ok(true);
            }
            if sel.chat_focused() {
                let submitted = match code {
                    "Escape" => {
                        sel.clear_chat_draft();
                        sel.focus_chat(false);
                        None
                    }
                    "Enter" | "NumpadEnter" => sel.submit_chat(),
                    "Backspace" => {
                        sel.backspace_chat();
                        None
                    }
                    _ => {
                        if let Some(ch) = w3c_printable_char(code, modifiers) {
                            sel.push_chat_char(ch);
                        }
                        None
                    }
                };
                if let Some(cmd) = submitted {
                    self.ask(at, cmd)?;
                }
            } else {
                match code {
                    "Enter" | "NumpadEnter" => sel.focus_chat(true),
                    "Escape" => sel.clear_search(),
                    "Backspace" => sel.backspace_search(),
                    _ => {
                        if let Some(ch) = w3c_printable_char(code, modifiers) {
                            sel.push_search_char(ch);
                        }
                    }
                }
            }
            return Ok(true);
        }
        // While holding the previous Hero Pick / Dashboard surface during live match or
        // replay preparation, swallow match hotkeys so hidden orders cannot be issued.
        if self.holding_live_match_surface() {
            return Ok(false);
        }
        if let Some(hud) = self.hud.match_hud_mut() {
            hud.set_alt_held(alt_now);
            hud.set_ctrl_held(learn_now);
            hud.set_learn_held(learn_now);
            let escapes = down && code == "Escape";
            if escapes && (hud.close_menus() || hud.escape_hero_demo_picker()) {
                let snap = self.session.snapshot(at);
                self.hud.bind_snapshot(self.session.app(), &snap)?;
                return Ok(true);
            }
        }
        // Intercept text typing when interactive Chat or Shop Search is focused.
        if let Some(hud) = self.hud.match_hud_mut() {
            if hud.chat_active() {
                if !down {
                    return Ok(true);
                }
                let submitted = match code {
                    "Escape" => {
                        hud.close_chat();
                        None
                    }
                    "Enter" | "NumpadEnter" => hud.submit_chat(),
                    "Backspace" => {
                        hud.chat_backspace();
                        None
                    }
                    _ => {
                        if let Some(ch) = w3c_printable_char(code, modifiers) {
                            hud.chat_push_char(ch);
                        }
                        None
                    }
                };
                if let Some(cmd) = submitted {
                    self.ask(at, cmd)?;
                }
                let snap = self.session.snapshot(at);
                self.hud.bind_snapshot(self.session.app(), &snap)?;
                return Ok(true);
            }
            if hud.hero_demo_search_focused() {
                if !down {
                    return Ok(true);
                }
                match code {
                    "Enter" | "NumpadEnter" => {
                        hud.set_hero_demo_search_focused(false);
                    }
                    "Backspace" => {
                        hud.hero_demo_search_backspace()?;
                    }
                    _ => {
                        if let Some(ch) = w3c_printable_char(code, modifiers) {
                            hud.hero_demo_search_push_char(ch)?;
                        }
                    }
                }
                let snap = self.session.snapshot(at);
                self.hud.bind_snapshot(self.session.app(), &snap)?;
                return Ok(true);
            }
            if hud.shop_search_focused() {
                if !down {
                    return Ok(true);
                }
                match code {
                    "Escape" => {
                        hud.set_shop_search_focused(false);
                        hud.close_shop();
                    }
                    "Enter" | "NumpadEnter" => {
                        hud.set_shop_search_focused(false);
                    }
                    "Backspace" => {
                        hud.shop_search_backspace()?;
                    }
                    _ => {
                        if let Some(ch) = w3c_printable_char(code, modifiers) {
                            hud.shop_search_push_char(ch)?;
                        }
                    }
                }
                let snap = self.session.snapshot(at);
                self.hud.bind_snapshot(self.session.app(), &snap)?;
                return Ok(true);
            }
        }

        // The open talent tree of a player has keys of its own, which come before what they do without it.
        if down
            && let Some(hud) = self.hud.match_hud().filter(|hud| hud.takes_talent_keys())
            && let Some(chord) =
                Chord::from_w3c_code(code, modifiers.alt, modifiers.ctrl, modifiers.shift)
            && let Some(pick) = self.router.keys().lookup_talent(chord)
        {
            let learned = hud.learn_talent_input(pick).filter(|_| !repeat);
            if let Some(command) = learned {
                self.ask(at, command)?;
            }
            return Ok(true);
        }

        let had_pending = self.router.has_pending_or_learn();
        let (auth, route) = {
            let snap = self.session.snapshot(at);
            let auth = snap.authority;
            if let Some(slot) = input::pan_key_slot(code, modifiers, auth, self.router.keys()) {
                self.pan_keys[slot] = down;
                self.initial_camera_framed = true;
                let dx = i8::from(self.pan_keys[1]) - i8::from(self.pan_keys[0]);
                let dy = i8::from(self.pan_keys[2]) - i8::from(self.pan_keys[3]);
                self.camera.set_key_pan(at, [dx, dy]);
                return Ok(true);
            }

            let Some(chord) =
                Chord::from_w3c_code(code, modifiers.alt, modifiers.ctrl, modifiers.shift)
            else {
                return Ok(false);
            };
            if !down {
                let bound = self.router.keys().lookup(chord).is_some()
                    || self.router.keys().lookup_playback(chord).is_some();
                match self.router.key_up(chord) {
                    KeyRoute::Scoreboard(show) => self.hud.show_scores(show),
                    KeyRoute::Quick(_) => {
                        self.quick_cast(at)?;
                        return Ok(true);
                    }
                    _ => {}
                }
                if self.router.keys().lookup(chord)
                    == Some(gemdota2_engine::api::Hotkey::SelectHero)
                    && self.camera.following()
                {
                    let hero_pos = auth
                        .seat
                        .and_then(|s| snap.frame.as_ref().and_then(|f| f.hero(s)))
                        .map(|h| h.position());
                    self.camera.set_follow(at, false, hero_pos);
                }
                return Ok(bound);
            }
            self.router
                .set_preferences(self.menu.settings().cast_preferences());
            let route = match self.router.press_snapshot(chord, repeat, &snap) {
                Ok(route) => route,
                Err(_) => {
                    self.input_errors = self.input_errors.saturating_add(1);
                    KeyRoute::Ignored
                }
            };
            (auth, route)
        };

        let consumed = !matches!(route, KeyRoute::Ignored);
        match route {
            KeyRoute::Scoreboard(show) => self.hud.show_scores(show),
            KeyRoute::ShopToggle => {
                let _ = self.toggle_shop(at)?;
            }
            KeyRoute::PurchaseQuickbuy => {
                let cmd = self
                    .hud
                    .match_hud()
                    .and_then(gemdota2_engine::api::MatchHud::buy_quickbuy_input);
                if let Some(cmd) = cmd {
                    self.ask(at, cmd)?;
                }
            }
            KeyRoute::PurchaseSticky => {
                let cmd = self
                    .hud
                    .match_hud()
                    .and_then(gemdota2_engine::api::MatchHud::buy_sticky_input);
                if let Some(cmd) = cmd {
                    self.ask(at, cmd)?;
                }
            }
            KeyRoute::TalentTree => {
                if let Some(hud) = self.hud.match_hud_mut() {
                    let open = !hud.talents_open();
                    hud.set_talents_open(open);
                }
                let snap = self.session.snapshot(at);
                self.hud.bind_snapshot(self.session.app(), &snap)?;
            }
            KeyRoute::Chat(audience) if auth.seek.is_none() => {
                if let Some(hud) = self.hud.match_hud_mut() {
                    hud.open_chat(audience);
                }
                let snap = self.session.snapshot(at);
                self.hud.bind_snapshot(self.session.app(), &snap)?;
            }
            KeyRoute::Cancelled => {
                let mut closed_overlay = had_pending;
                if self.hud.scores_open() {
                    self.hud.show_scores(false);
                    closed_overlay = true;
                }
                if let Some(hud) = self.hud.match_hud_mut() {
                    if hud.chat_active() || hud.shop_open() || hud.talents_open() {
                        closed_overlay = true;
                    }
                    hud.close_chat();
                    hud.close_shop();
                    hud.set_talents_open(false);
                }
                if !closed_overlay && matches!(self.phase(), Phase::Playing | Phase::Ended(_)) {
                    self.open_settings_over_hud(at);
                } else {
                    let snap = self.session.snapshot(at);
                    self.hud.bind_snapshot(self.session.app(), &snap)?;
                }
            }
            KeyRoute::LeaveMatch => self.open_dashboard_over_match(at),
            KeyRoute::Disconnect => self.leave_to_dashboard(at),
            KeyRoute::OpenSettings => self.open_settings_over_hud(at),
            KeyRoute::ToggleScoreboard => {
                let open = !self.hud.scores_open();
                self.hud.show_scores(open);
                let snap = self.session.snapshot(at);
                self.hud.bind_snapshot(self.session.app(), &snap)?;
            }
            KeyRoute::CenterHero => self.center_on_hero(at),
            KeyRoute::Zoom { is_nearer } => self.camera.zoom(if is_nearer { 1 } else { -1 }),
            KeyRoute::FocusWorld(pos) => self.focus_point(at, pos),
            KeyRoute::Issue(input) => {
                let recenter_focus = matches!(input, Input::Focus(Some(_)));
                let chord =
                    Chord::from_w3c_code(code, modifiers.alt, modifiers.ctrl, modifiers.shift);
                let is_of_hero =
                    |chord: &Chord| self.router.keys().lookup(*chord) == Some(Hotkey::SelectHero);
                if let Some(chord) = chord.filter(is_of_hero) {
                    self.held_hero_key = Some((chord, at));
                }
                let key = match input {
                    Input::Select(_, id) => Some(SelectKey::Unit(id)),
                    Input::Group {
                        number,
                        act: GroupAct::Select,
                    } => Some(SelectKey::Group(number)),
                    _ => None,
                };
                self.ask(at, input)?;
                if let Some(key) = key {
                    self.look_at_selected(at, key);
                }
                if recenter_focus {
                    self.center_on_hero(at);
                }
            }
            KeyRoute::IssueBatch(inputs) => {
                for input in inputs {
                    self.ask(at, input)?;
                }
            }
            // The key that is still held ends the drag when it comes up.
            KeyRoute::Quick(Aim::Vector) if auth.seat.is_some() => {
                if let Err(error) = self.at_cursor(at, InputRouter::begin_drag) {
                    self.miss(at, error);
                }
            }
            KeyRoute::Quick(_) if auth.seat.is_some() => self.quick_cast(at)?,
            KeyRoute::Refused(slot, reason) => self.refuse(at, slot, reason),
            KeyRoute::ChooseUpgrade(upgrade) => self.choose_upgrade(at, upgrade)?,
            KeyRoute::Quick(_)
            | KeyRoute::Ignored
            | KeyRoute::Consumed
            | KeyRoute::Chat(_)
            | KeyRoute::Learn
            | KeyRoute::Aim(_)
            | KeyRoute::MinimapPing(_)
            | KeyRoute::Portrait { .. }
            | KeyRoute::HudStateChanged => {}
        }
        Ok(consumed)
    }

    /// Open the window in which the hero chooses what this upgrade does.
    fn choose_upgrade(&mut self, at: Instant, upgrade: UpgradeKind) -> Result<(), ClientError> {
        if let Some(hud) = self.hud.match_hud_mut() {
            hud.choose_upgrade(upgrade);
        }
        let snap = self.session.snapshot(at);
        self.hud.bind_snapshot(self.session.app(), &snap)?;
        Ok(())
    }

    /// Cast what is aimed at the cursor.
    fn quick_cast(&mut self, at: Instant) -> Result<(), ClientError> {
        match self.at_cursor(at, InputRouter::release) {
            Ok(Some(cast)) => self.ask(at, cast),
            Ok(None) => Ok(()),
            Err(error) => {
                self.miss(at, error);
                Ok(())
            }
        }
    }

    /// Do something with what is under the cursor. Without a match there is nothing.
    fn at_cursor<T: Default>(
        &mut self,
        at: Instant,
        act: impl FnOnce(&mut InputRouter, &Picker<'_, '_>) -> Result<T, InputError>,
    ) -> Result<T, InputError> {
        let snap = self.session.snapshot(at);
        let (Some(seat), Some(frame)) = (snap.authority.seat, snap.frame) else {
            return Ok(T::default());
        };
        let hero_pos = subject(&frame, Some(seat), self.held_portrait);
        let camera = self
            .camera
            .camera(at, self.viewport, &self.terrain, hero_pos);
        let Some((cam, depth)) = camera.ok().and_then(|cam| {
            let depth = self.terrain.ray_depth(&cam, self.cursor).ok()?;
            Some((cam, depth))
        }) else {
            return Err(InputError::InvalidTarget);
        };
        let Ok(mut picker) = frame.picker(&cam, self.cursor, depth) else {
            return Err(InputError::InvalidTarget);
        };
        picker.set_active_unit(snap.selected_unit);
        self.cast
            .consider_posed_units(&mut picker, &frame, &self.terrain, &self.unit_combat_meta);
        act(&mut self.router, &picker)
    }

    /// Whether native hosts should confine the OS cursor inside the active match viewport
    /// (`CursorGrabMode::Confined`): true strictly during live, modal-free gameplay.
    #[must_use]
    pub fn wants_cursor_confine(&self) -> bool {
        let phase = self.phase();
        matches!(phase, Phase::Playing | Phase::Ended(_))
            && self.shaders_ready()
            && !self.menu.settings_open()
            && !self.settings_requested
            && !self.menu.shows_dashboard(phase)
            && !self.holding_live_match_surface()
            && self.session.app().pause().is_none()
    }

    /// Route physical pointer input through ONE mode-blind SelectionScreen or MatchHud + posed Picker path.
    pub fn on_pointer(
        &mut self,
        at: Instant,
        source: Pointer,
        gesture: Gesture,
        pixel: [u32; 2],
        shift: bool,
    ) -> Result<Option<Hover>, ClientError> {
        self.cursor = [
            pixel[0].min(self.viewport[0].saturating_sub(1)),
            pixel[1].min(self.viewport[1].saturating_sub(1)),
        ];
        if self.boot_shader_loading_active() {
            self.camera.clear_edge_pan(at);
            return Ok(None);
        }
        if self.menu.settings_open() {
            self.camera.clear_edge_pan(at);
            self.menu.on_settings_pointer(
                at,
                menu::SettingsPointer {
                    source,
                    gesture,
                    cursor: self.cursor,
                },
                &mut self.camera,
                &mut self.audio,
                self.router.keys_mut(),
            )?;
            self.settings_requested = self.menu.settings_open();
            return Ok(None);
        }
        let phase = self.phase();
        if phase == Phase::Selecting {
            self.camera.clear_edge_pan(at);
            let submitted = self.menu.pointer_selection(
                at,
                self.session.app().lobby(),
                source,
                gesture,
                self.cursor,
            )?;
            if self.menu.take_pending_settings_open() {
                self.open_settings(true);
            } else if self.menu.settings_open() {
                self.settings_requested = true;
            }
            if let Some(input) = submitted {
                self.ask(at, input)?;
            }
            return Ok(None);
        }
        if self.menu.shows_dashboard(phase) {
            self.camera.clear_edge_pan(at);
            let outcome =
                self.menu
                    .on_dashboard_pointer(at, phase, source, gesture, self.cursor)?;
            if self.menu.settings_open() {
                self.settings_requested = true;
            }
            let match_locked = self.menu.dashboard_over_match()
                && matches!(self.phase(), Phase::Starting | Phase::Playing);
            match outcome {
                menu::DashboardOutcome::None => {}
                menu::DashboardOutcome::OpenSettings => {
                    if !self.menu.settings_open() {
                        self.open_settings(true);
                    }
                }
                menu::DashboardOutcome::ReturnToGame => {
                    self.menu.set_dashboard_over_match(false);
                }
                menu::DashboardOutcome::ResetOffline if !match_locked => {
                    self.reset_network(at);
                }
                menu::DashboardOutcome::ResetAndConnect { name, role } if !match_locked => {
                    if self.phase() != Phase::Offline {
                        self.reset_network(at);
                    }
                    self.input(at, Input::Connect { name, role })?;
                }
                menu::DashboardOutcome::Rejoin(seat) if !match_locked => {
                    self.reset_network(at);
                    self.session.rejoin(at, &seat)?;
                }
                menu::DashboardOutcome::LaunchDemo { hero, map } if !match_locked => {
                    self.launch_demo_on(at, hero, menu::lobby::map_of(map))?;
                }
                menu::DashboardOutcome::HostLobby(settings) if !match_locked => {
                    self.reset_network(at);
                    let name = self.menu.player_name().to_owned();
                    self.session.host_lobby(settings, name, at)?;
                }
                menu::DashboardOutcome::ChangeLobby(settings) => {
                    self.session.change_lobby(settings, at)?;
                }
                menu::DashboardOutcome::TakeSeat(seat) => self.session.take_seat(seat, at)?,
                menu::DashboardOutcome::SwapTeams => self.session.swap_teams(at)?,
                menu::DashboardOutcome::StartLobby => self.session.start_lobby(at)?,
                menu::DashboardOutcome::LeaveAndDisconnect => {
                    if matches!(self.phase(), Phase::Starting | Phase::Playing) {
                        self.leave_to_dashboard(at);
                    } else {
                        self.ask(at, Input::Leave)?;
                    }
                }
                menu::DashboardOutcome::ResetOffline
                | menu::DashboardOutcome::ResetAndConnect { .. }
                | menu::DashboardOutcome::Rejoin(_)
                | menu::DashboardOutcome::LaunchDemo { .. }
                | menu::DashboardOutcome::HostLobby(_) => {}
            }
            return Ok(None);
        }
        if !matches!(phase, Phase::Playing | Phase::Ended(_)) || self.holding_live_match_surface() {
            self.camera.clear_edge_pan(at);
            return Ok(None);
        }
        let gesture = match gesture {
            Gesture::Context(_) => Gesture::Context(self.ally_click),
            other => other,
        };

        let mut follow_focus: Option<SlotId> = None;
        let mut missed = None;
        self.router
            .set_preferences(self.menu.settings().cast_preferences());
        let outcome = {
            let snap = self.session.snapshot(at);
            let Some(frame) = &snap.frame else {
                return Ok(None);
            };
            let watched = snap.viewpoint.focus.or(snap.authority.seat);
            let hero_pos = subject(frame, watched, self.held_portrait);
            self.camera.update_height(at, &self.terrain, hero_pos);
            let Ok(cam) = self
                .camera
                .camera(at, self.viewport, &self.terrain, hero_pos)
            else {
                return Ok(None);
            };
            let Ok(depth) = self.terrain.ray_depth(&cam, self.cursor) else {
                return Ok(None);
            };
            let Ok(mut picker) = frame.picker(&cam, self.cursor, depth) else {
                return Ok(None);
            };
            picker.set_active_unit(snap.selected_unit);
            self.cast.consider_posed_units(
                &mut picker,
                frame,
                &self.terrain,
                &self.unit_combat_meta,
            );

            let router_busy = self.router.has_pending_or_learn();
            let raw_outcome = if let Some((hud, _)) = &mut self.hud.hud {
                if hud.displayed_stamp() != Some(frame.presented())
                    || hud.ui().paint_order().is_empty()
                {
                    hud::bind_hud_snapshot(hud, self.session.app(), &snap)?;
                }
                match self.router.pointer(
                    hud,
                    PointerInput {
                        at,
                        source,
                        gesture,
                        shift,
                    },
                    &picker,
                ) {
                    Ok((hover, route)) => {
                        if let KeyRoute::Issue(Input::Select(_, id)) = route
                            && snap.authority.seat.is_none()
                        {
                            follow_focus = frame
                                .players()
                                .iter()
                                .find(|p| {
                                    frame.hero(p.slot).is_some_and(|h| h.observation().id == id)
                                })
                                .map(|p| p.slot);
                        }
                        if !matches!(route, KeyRoute::Issue(_)) {
                            hud::bind_hud_snapshot(hud, self.session.app(), &snap)?;
                        }
                        Some((hover, route))
                    }
                    Err(error) => {
                        self.input_errors = self.input_errors.saturating_add(1);
                        if let PointerError::Order(error) = error {
                            missed = Some(error);
                        }
                        None
                    }
                }
            } else {
                let route = match gesture {
                    Gesture::Context(allies) => snap
                        .authority
                        .seat
                        .and_then(|seat| picker.context(seat, allies).ok())
                        .map(|cmd| KeyRoute::Issue(if shift { cmd.with_shift() } else { cmd }))
                        .unwrap_or(KeyRoute::Ignored),
                    Gesture::Up => {
                        if let Some(hit) = picker.hit() {
                            if snap.authority.seat.is_none() {
                                follow_focus = frame
                                    .players()
                                    .iter()
                                    .find(|p| {
                                        frame
                                            .hero(p.slot)
                                            .is_some_and(|h| h.observation().id == hit.id())
                                    })
                                    .map(|p| p.slot);
                            }
                            KeyRoute::Issue(if shift {
                                hit.toggle_select()
                            } else {
                                hit.select()
                            })
                        } else {
                            KeyRoute::Ignored
                        }
                    }
                    _ => KeyRoute::Ignored,
                };
                Some((
                    Some(picker.hit().map_or(Hover::Ground, |h| Hover::Unit(h.id()))),
                    route,
                ))
            };

            match raw_outcome {
                Some((hover, mut route)) => {
                    self.pointer_in_world = matches!(hover, Some(Hover::Unit(_) | Hover::Ground));
                    self.world_cursor = self.router.cursor(&picker);
                    self.hovered_unit = match hover {
                        Some(Hover::Unit(id)) => Some(id),
                        _ => None,
                    };
                    match gesture {
                        Gesture::Down => {
                            if !router_busy
                                && !matches!(hover, Some(Hover::Panel(_)))
                                && snap.authority.seat.is_some()
                            {
                                self.marquee = Some(MarqueeDrag {
                                    start: self.cursor,
                                    current: self.cursor,
                                    active: false,
                                    pressed: self.hovered_unit,
                                });
                            } else {
                                self.marquee = None;
                            }
                        }
                        Gesture::Move => {
                            if let Some(drag) = &mut self.marquee {
                                drag.current = self.cursor;
                                if drag.start[0].abs_diff(drag.current[0]) >= 6
                                    || drag.start[1].abs_diff(drag.current[1]) >= 6
                                {
                                    drag.active = true;
                                }
                            }
                        }
                        Gesture::Up => {
                            // A cast or an order that was called up since the press has it.
                            if let Some(drag) = self.marquee.take()
                                && !router_busy
                                && let Some(seat) = snap.authority.seat
                            {
                                let boxed = if drag.active {
                                    world_overlay::collect_marquee_units(
                                        frame,
                                        &cam,
                                        &self.terrain,
                                        &self.unit_combat_meta,
                                        seat,
                                        drag.start,
                                        drag.current,
                                    )
                                } else {
                                    world_overlay::Boxed::Nothing
                                };
                                let pressed = drag.pressed.filter(|&id| frame.unit(id).is_some());
                                let look_at = |id| {
                                    let stamp = frame.presented();
                                    KeyRoute::Issue(if shift {
                                        Input::ToggleSelect(stamp, id)
                                    } else {
                                        Input::Select(stamp, id)
                                    })
                                };
                                match (boxed, pressed) {
                                    (world_overlay::Boxed::Own(mut ids), _) => {
                                        if shift {
                                            let kept = snap.selected_units.iter().copied();
                                            ids.extend(kept.filter(|&id| {
                                                frame.unit(id).is_some_and(|unit| {
                                                    let unit = unit.observation();
                                                    frame.unit_controllable_by(unit, seat)
                                                })
                                            }));
                                        }
                                        let stamp = frame.presented();
                                        route = KeyRoute::Issue(Input::SelectGroup(stamp, ids));
                                    }
                                    (_, Some(id)) | (world_overlay::Boxed::Other(id), None) => {
                                        route = look_at(id);
                                    }
                                    (world_overlay::Boxed::Nothing, None) => {}
                                }
                            }
                        }
                        Gesture::Context(_) => {
                            self.marquee = None;
                        }
                    }
                    Some((hover, route))
                }
                None => {
                    self.marquee = None;
                    None
                }
            }
        };

        let dragging_hud = self
            .hud
            .hud
            .as_ref()
            .is_some_and(|(hud, _)| hud.is_dragging_control());
        let dragging_marquee = self.marquee.is_some();
        if matches!(gesture, Gesture::Move) {
            // In Dota 2, screen-edge panning works across the full match viewport perimeter
            // even while paused or where the border overlaps passive HUD panels (top bar,
            // minimap, action bar), and is suppressed only while dragging a marquee/minimap/
            // scrollbar/scrubber or when a menu/settings overlay is open.
            if dragging_hud || dragging_marquee {
                self.camera.clear_edge_pan(at);
            } else {
                self.camera.set_edge_pan(
                    at,
                    self.cursor,
                    self.viewport,
                    gemdota2_assets::dota_7029_constants::edge_pan_margin_px(self.viewport),
                );
            }
        } else if matches!(gesture, Gesture::Down) && (dragging_hud || dragging_marquee) {
            self.camera.clear_edge_pan(at);
        }
        if let Some(error) = missed {
            self.miss(at, error);
        }
        if let Some((hover, route)) = outcome {
            match route {
                KeyRoute::Refused(slot, reason) => {
                    self.refuse(at, slot, reason);
                    return Ok(hover);
                }
                KeyRoute::ChooseUpgrade(upgrade) => {
                    self.choose_upgrade(at, upgrade)?;
                    return Ok(hover);
                }
                KeyRoute::Issue(input) => {
                    if matches!(gesture, Gesture::Move)
                        && let Input::Transport(Control::Seek(tick)) = input
                    {
                        self.pending_scrub_seek = Some((at, tick));
                        return Ok(hover);
                    }
                    if matches!(input, Input::Transport(Control::Seek(_))) {
                        self.pending_scrub_seek = None;
                    } else {
                        self.flush_pending_scrub_seek(at)?;
                    }
                    let input = self.given_to_all(input);
                    let recenter_focus = matches!(input, Input::Focus(Some(_)));
                    self.ask(at, input)?;
                    if let Some(slot) = follow_focus {
                        self.ask(at, Input::Focus(Some(slot)))?;
                    }
                    if recenter_focus {
                        self.center_on_hero(at);
                    }
                    let next_snap = self.session.snapshot(at);
                    self.hud.bind_snapshot(self.session.app(), &next_snap)?;
                    return Ok(hover);
                }
                KeyRoute::IssueBatch(inputs) => {
                    self.flush_pending_scrub_seek(at)?;
                    for input in inputs {
                        self.ask(at, input)?;
                    }
                    let next_snap = self.session.snapshot(at);
                    self.hud.bind_snapshot(self.session.app(), &next_snap)?;
                    return Ok(hover);
                }
                KeyRoute::Portrait { held } => {
                    self.flush_pending_scrub_seek(at)?;
                    self.hold_portrait(at, held);
                    return Ok(hover);
                }
                KeyRoute::FocusWorld(pos) => {
                    if !matches!(gesture, Gesture::Move) {
                        self.flush_pending_scrub_seek(at)?;
                    }
                    self.focus_point(at, pos);
                    return Ok(hover);
                }
                KeyRoute::LeaveMatch => {
                    if !matches!(gesture, Gesture::Move) {
                        self.flush_pending_scrub_seek(at)?;
                    }
                    self.open_dashboard_over_match(at);
                    return Ok(hover);
                }
                KeyRoute::Disconnect => {
                    self.leave_to_dashboard(at);
                    return Ok(hover);
                }
                KeyRoute::OpenSettings => {
                    if !matches!(gesture, Gesture::Move) {
                        self.flush_pending_scrub_seek(at)?;
                    }
                    self.open_settings_over_hud(at);
                    return Ok(hover);
                }
                KeyRoute::ToggleScoreboard => {
                    if !matches!(gesture, Gesture::Move) {
                        self.flush_pending_scrub_seek(at)?;
                    }
                    let open = !self.hud.scores_open();
                    self.hud.show_scores(open);
                    let next_snap = self.session.snapshot(at);
                    self.hud.bind_snapshot(self.session.app(), &next_snap)?;
                    return Ok(hover);
                }
                KeyRoute::MinimapPing(_) | KeyRoute::HudStateChanged => {
                    if let KeyRoute::MinimapPing(spot) = route {
                        self.ping(at, spot);
                    }
                    if !matches!(gesture, Gesture::Move) {
                        self.flush_pending_scrub_seek(at)?;
                    }
                    let next_snap = self.session.snapshot(at);
                    self.hud.bind_snapshot(self.session.app(), &next_snap)?;
                    return Ok(hover);
                }
                _ => {
                    if !matches!(gesture, Gesture::Move) {
                        self.flush_pending_scrub_seek(at)?;
                    }
                    return Ok(hover);
                }
            }
        }
        if !matches!(gesture, Gesture::Move) {
            self.flush_pending_scrub_seek(at)?;
        }
        Ok(None)
    }

    /// An order for whatever is in hand, or for all of the player's units while CTRL is down and the
    /// settings say so.
    fn given_to_all(&self, input: Input) -> Input {
        let is_for_all = self.ctrl_held && self.menu.settings().on("dota_player_multipler_orders");
        match input {
            Input::Play(stamp, action) if is_for_all => Input::PlayByAll(stamp, action),
            input => input,
        }
    }

    /// What the settings do to a match by themselves.
    fn follow_settings(&mut self, at: Instant) -> Result<(), ClientError> {
        let rules = self.menu.settings().order_rules();
        if self.session.app().rules() != rules {
            self.input(at, Input::Rules(rules))?;
        }
        let snap = self.session.snapshot(at);
        let (Some(seat), Some(frame)) = (snap.authority.seat, &snap.frame) else {
            self.hero_was_dead = false;
            return Ok(());
        };
        let mut players = frame.players().iter();
        let own = players.find(|player| player.slot == seat);
        let is_dead = own.is_some_and(|player| !player.respawn_left.is_zero());
        let stands_up = std::mem::replace(&mut self.hero_was_dead, is_dead) && !is_dead;
        let hero = frame.hero(seat).map(|hero| hero.position());
        let place = hero.filter(|_| stands_up);
        // It is told once, and is the player's to switch until the setting changes. A match that is over takes
        // no orders.
        let told = CourierCommand::AutoDeliver;
        let wanted = (
            snap.match_id,
            self.menu.settings().on("dota_courier_autodeliver"),
        );
        let courier = frame
            .courier(seat)
            .filter(|_| self.phase() == Phase::Playing && self.told_courier != Some(wanted));
        let state = courier.and_then(|courier| told.is_on(courier.observation()));
        let stamp = frame.presented();
        if let Some(place) = place
            && self.menu.settings().on("dota_reset_camera_on_spawn")
        {
            self.camera.center_on(at, place);
        }
        if let Some(is_on) = state {
            self.told_courier = Some(wanted);
            if is_on != wanted.1 {
                self.input(at, Input::Courier(stamp, told))?;
            }
        }
        Ok(())
    }

    fn update_audio_listener(&mut self, at: Instant) {
        let snap = self.session.snapshot(at);
        if !self.initial_camera_framed
            && let Some(frame) = &snap.frame
            && let Some(pos) = snap
                .viewpoint
                .focus
                .or(snap.authority.seat)
                .and_then(|s| frame.hero(s))
                .or_else(|| frame.players().iter().find_map(|p| frame.hero(p.slot)))
                .map(|h| h.position())
        {
            self.camera.center_on(at, pos);
            self.initial_camera_framed = true;
        }
        let hero_pos = snap.frame.as_ref().and_then(|frame| {
            let watched = snap.viewpoint.focus.or(snap.authority.seat);
            subject(frame, watched, self.held_portrait)
        });
        self.camera.update_height(at, &self.terrain, hero_pos);
        let focus = self.camera.focus_point(at, &self.terrain, hero_pos);
        let point = Point(focus.raw().map(|v| ((v * 1000) >> 16) as i32));
        if let Some(listener) = gemdota2_audio::Listener::new(point, [1, 0, 0]) {
            self.audio.listener = listener;
        }
    }

    /// Advance hydration, match timeline, tick observers (audio + effects), and audio horizon.
    pub fn advance_frame(&mut self, at: Instant) -> Result<(), ClientError> {
        let _span = tracing::trace_span!("replay").entered();
        // A frame that drew nothing still sounds, so music plays on behind a loading screen.
        if std::mem::replace(&mut self.unsounded, true) {
            self.sound_frame(at)?;
        }
        self.audio.begin_frame(at)?;
        self.flush_pending_scrub_seek(at)?;
        self.tell_of_link(at);
        let observed_map = self.session.snapshot(at).frame.as_ref().map(|f| f.map_id());
        if observed_map.is_some() && observed_map != self.active_map_id {
            self.set_active_map(observed_map);
        }
        if self.phase() == Phase::Offline
            && self.menu.has_dashboard()
            && self.pending_transition.is_none()
            && self.desired_shard_requests().is_empty()
        {
            self.menu_idle_frames = self.menu_idle_frames.saturating_add(1);
        } else {
            self.menu_idle_frames = 0;
        }
        self.hydrate_pack_inner(at);
        if !self.gpu_upload_barrier {
            let _ = self.try_commit_pending_transition(at, true)?;
        }
        self.follow_settings(at)?;
        self.follow_held_hero(at);
        self.update_audio_listener(at);
        if self.audio.soundtrack.is_some() && self.audio.world_epoch.is_none() {
            self.sync_epoch_and_audio(at)?;
        }

        self.observe_session(|session, obs| session.advance(at, obs))?;
        if let Some(drafted) = self.session.take_drafted()
            && let Err(error) = self.launch_local(at, drafted)
        {
            self.reset_network(at);
            self.menu.report_host_error(error.to_string());
        }
        let maps = menu::lobby::MAPS.map(|map| self.pack_supports_map(map));
        self.menu.set_lobbies(self.session.hosted_lobby(), maps);
        self.menu.set_demo_maps(maps);
        self.follow_end(at);
        if self.router.aims()
            && let Some(frame) = &self.session.snapshot(at).frame
        {
            self.router.keep_up(frame);
        }

        self.update_audio_listener(at);
        self.sync_epoch_and_audio(at)?;
        // Sound that was started over in this frame counts from here on.
        self.audio.advance_horizon(at);
        Ok(())
    }

    /// Synchronize visible CPU actor rigs and HUD stock image links prior to GPU scene staging.
    /// Returns `Ok(None)` when a seekable timeline has not yet produced a displayed frame.
    pub fn sync_scene_state(&mut self, at: Instant) -> Result<Option<FrameHeader>, ClientError> {
        let _span = tracing::trace_span!("scene").entered();
        let mut revision_bumped = false;
        let mut templates_changed = false;
        let cut = {
            let snap = self.session.snapshot(at);
            if snap.frame.is_none()
                && snap.authority.seek.is_some()
                && !self.holding_live_match_surface()
            {
                return Ok(None);
            }
            if let Some(frame) = &snap.frame {
                let mut changed = false;
                for unit in frame.units() {
                    let obs = unit.observation();
                    if let Some(key) = obs.template.and_then(|t| t.key())
                        && self.requested_templates.insert(key.to_owned())
                    {
                        changed = true;
                        if !self.active_match_plan.is_empty()
                            && !self.active_match_plan.contains(key)
                            && self.session.app().pack().is_none_or(|p| {
                                !p.unit_buckets(gemdota2_assets::TemplateId::named(key))
                                    .is_empty()
                            })
                        {
                            self.unplanned_reactive_templates =
                                self.unplanned_reactive_templates.saturating_add(1);
                        }
                    }
                    if let Some(hero) = obs.hero {
                        changed |= self.requested_heroes.insert(hero);
                        if let Some(def) = dotaoss_core::hero_def(hero) {
                            changed |= self.requested_templates.insert(def.key.to_owned());
                        }
                    }
                    for ab in obs.abilities.iter().chain(&obs.hidden_abilities) {
                        changed |= self.requested_abilities.insert(ab.id);
                    }
                    for item in obs.items.iter().flatten().chain(obs.town_portal.as_ref()) {
                        changed |= self.requested_items.insert(item.id);
                    }
                    if let Some(neutral) = &obs.neutral {
                        changed |= self.requested_items.insert(neutral.artifact);
                    }
                    for effect in &obs.effects {
                        match effect.inflictor {
                            Some(Inflictor::Ability(id)) => {
                                changed |= self.requested_abilities.insert(id);
                            }
                            Some(Inflictor::Item(id)) => {
                                changed |= self.requested_items.insert(id);
                            }
                            _ => {}
                        }
                    }
                }
                for player in frame.players() {
                    if let Some(stash) = &player.stash {
                        for item in stash.iter().flatten() {
                            changed |= self.requested_items.insert(item.id);
                        }
                    }
                    if let Some(kit) = &player.kit {
                        for ab in &kit.abilities {
                            changed |= self.requested_abilities.insert(ab.id);
                        }
                        for item in kit.items.iter().flatten().chain(kit.town_portal.as_ref()) {
                            changed |= self.requested_items.insert(item.id);
                        }
                        if let Some(neutral) = &kit.neutral {
                            changed |= self.requested_items.insert(neutral.artifact);
                        }
                    }
                    if player.scepter_active == Some(true)
                        || player.upgrades.is_some_and(|u| u.scepter_blessing)
                    {
                        changed |= self.requested_items.insert(dotaoss_core::SCEPTER_ITEM);
                    }
                }
                if changed {
                    self.requested_templates_rev = self.requested_templates_rev.wrapping_add(1);
                    templates_changed = true;
                }
                let app = self.session.app();
                if self.cast.sync_rigs(&mut self.hydrated, app, frame) {
                    revision_bumped = true;
                }
            }
            let app = self.session.app();
            if snap.phase == Phase::Selecting
                && let Some(hero) = self.menu.selection_mut().and_then(|s| s.inspected())
                && let Some(def) = dotaoss_core::hero_def(hero)
                && self.requested_templates.insert(def.key.to_owned())
            {
                self.requested_templates_rev = self.requested_templates_rev.wrapping_add(1);
            }
            if let (Some(pack), Some(assets)) = (app.pack(), app.assets()) {
                let shared_ref = self.hydrated.panorama_shared.as_deref();
                let mut menu_links_added = false;
                let mut scene_refs_added = false;
                if let Some(ui) = self.menu.active_ui_mut(snap.phase) {
                    scene_refs_added |= hydrate::collect_ui_scene_refs(
                        ui,
                        &mut self.hydrated.needed_scene_worlds,
                        &mut self.hydrated.needed_ui_particles,
                    );
                    menu_links_added |= hydrate::collect_stock_image_links_for_ui(
                        pack,
                        assets,
                        ui,
                        &mut self.hydrated.hud_image_links,
                        shared_ref,
                    );
                }
                if self.menu.settings_open()
                    && let Some(base_ui) = self.menu.base_ui_mut(snap.phase)
                {
                    scene_refs_added |= hydrate::collect_ui_scene_refs(
                        base_ui,
                        &mut self.hydrated.needed_scene_worlds,
                        &mut self.hydrated.needed_ui_particles,
                    );
                    menu_links_added |= hydrate::collect_stock_image_links_for_ui(
                        pack,
                        assets,
                        base_ui,
                        &mut self.hydrated.hud_image_links,
                        shared_ref,
                    );
                }
                self.hydrated.await_ui_textures(pack, assets);
                if scene_refs_added && !menu_links_added {
                    self.hydrated.bump_hud_links_rev();
                }
                if menu_links_added {
                    self.hydrated.bump_hud_links_rev();
                    let (_, regions) = hydrate::register_overlay_textures(
                        &mut self.overlay_pages,
                        pack,
                        assets,
                        &[],
                        &self.hydrated.hud_image_links,
                    );
                    let overlay_pages = &mut self.overlay_pages;
                    self.menu.refresh_surface_regions(
                        |links| {
                            links
                                .iter()
                                .map(|&l| overlay_pages.register_pack_texture(pack, assets, l))
                                .collect()
                        },
                        &regions,
                    )?;
                    self.modal_surface = None;
                }
            }
            let holding_live_match = self.holding_live_match_surface();
            // A HUD that is already on screen is bound once a frame, by `build_draw_frame`.
            let hud_on_screen = matches!(
                self.last_active_surface,
                ActiveSurface::Hud | ActiveSurface::ModalOverHud
            );
            if snap.phase != Phase::Selecting
                && snap.frame.is_some()
                && !holding_live_match
                && !hud_on_screen
                && self.hud.bind_snapshot(app, &snap)?
            {
                register_hud_dynamic_stock_images(
                    app.pack(),
                    app.assets(),
                    &mut self.hydrated,
                    &mut self.overlay_pages,
                    &mut self.hud,
                    &mut self.modal_surface,
                )?;
                if let Some((match_hud, _)) = &self.hud.hud
                    && hydrate::collect_ui_scene_refs(
                        match_hud.ui(),
                        &mut self.hydrated.hud_scene_worlds,
                        &mut self.hydrated.hud_ui_particles,
                    )
                {
                    self.hydrated.bump_hud_links_rev();
                }
            }
            snap.frame.as_ref().map_or(
                FrameHeader {
                    epoch: 0,
                    sequence: 0,
                    tick: 0,
                    fraction: 0,
                },
                WorldFrame::header,
            )
        };
        if templates_changed {
            self.hydrate_pack_inner(at);
        }
        if revision_bumped {
            self.bump_scene_revision();
        }
        Ok(Some(cut))
    }

    /// Mark the CPU FoW grid dirty so the next frame uploads a full fog baseline patch.
    pub fn invalidate_fog(&mut self) {
        self.fog.invalidate();
    }

    /// Invalidate incremental GPU delta trackers (FoW dirty rect and retained UI surface)
    /// right after a GPU scene rebuild so the next frame uploads full baseline state.
    pub fn reset_incremental_gpu_state(&mut self) -> Result<(), ClientError> {
        self.fog.invalidate();
        self.reset_ui_surfaces()?;
        self.ui_particle_sims.clear();
        self.portrait_effects.keep(|_| false);
        Ok(())
    }

    /// Lay out the glyphs of every screen again, to be uploaded with the next frame.
    pub fn reset_ui_surfaces(&mut self) -> Result<(), ClientError> {
        self.hud.invalidate()?;
        self.world_overlay.reset_incremental()?;
        self.menu.invalidate()?;
        self.modal_surface = None;
        Ok(())
    }

    /// Evaluate all CPU presentation stages for `at`, returning canonical `DrawFrame` and
    /// incremental FoW/UI deltas, and with feature `snapshot` the deterministic `FrameDigest`.
    pub fn build_draw_frame(&mut self, at: Instant) -> Result<Option<PreparedFrame>, ClientError> {
        let snap = self.session.snapshot(at);
        let phase = snap.phase;
        if snap.frame.is_none()
            && snap.authority.seek.is_some()
            && !self.holding_live_match_surface()
        {
            return Ok(None);
        }

        let (cut, game_micros, hero_pos) = match &snap.frame {
            Some(frame) => {
                self.effects.retire_before(frame.game_time());
                let watched = snap.viewpoint.focus.or(snap.authority.seat);
                let hero = subject(frame, watched, self.held_portrait);
                (frame.header(), frame.game_time().micros(), hero)
            }
            None => (
                FrameHeader {
                    epoch: 0,
                    sequence: 0,
                    tick: 0,
                    fraction: 0,
                },
                (at.nanos() / 1_000).min(i64::MAX as u64) as i64,
                None,
            ),
        };

        self.camera.update_height(at, &self.terrain, hero_pos);
        let focus = self.camera.focus_point(at, &self.terrain, hero_pos);
        let camera = self
            .camera
            .camera(at, self.viewport, &self.terrain, hero_pos)?;
        let viewer_team = match snap.viewpoint.perspective {
            gemdota2_engine::api::Perspective::Team(t) => Some(t),
            gemdota2_engine::api::Perspective::Spectator => snap.frame.as_ref().and_then(|frame| {
                snap.authority
                    .seat
                    .and_then(|s| frame.players().iter().find(|p| p.slot == s))
                    .map(|p| p.team)
            }),
        };
        let active_marquee = self
            .marquee
            .filter(|d| d.active)
            .map(|d| [d.start, d.current]);

        let sample = Sample::from_q16(cut.fraction);
        let inspected_seat = snap.frame.as_ref().and_then(|frame| {
            snap.viewpoint
                .focus
                .or(snap.authority.seat)
                .or_else(|| frame.players().first().map(|p| p.slot))
        });
        let inspected_match_unit = snap.frame.as_ref().and_then(|frame| {
            let unit = snap
                .selected_unit
                .and_then(|id| frame.units().find(|u| u.observation().id == id))
                .or_else(|| inspected_seat.and_then(|seat| frame.hero(seat)))?;
            Some(unit.observation())
        });
        let inspected_dead_player = snap.frame.as_ref().and_then(|frame| {
            if inspected_match_unit.is_some() {
                return None;
            }
            let seat = inspected_seat?;
            frame
                .players()
                .iter()
                .find(|p| p.slot == seat && !p.respawn_left.is_zero())
        });
        let inspected_match_unit_dead =
            inspected_match_unit.map_or_else(|| inspected_dead_player.is_some(), |obs| obs.hp <= 0);
        // What it has been turned into, as soon as that is here.
        let inspected_form = snap
            .frame
            .as_ref()
            .zip(inspected_match_unit)
            .and_then(|(frame, unit)| self.cast.form_of(unit, frame));
        let inspected_match_unit_name: Option<String> = inspected_match_unit
            .and_then(|obs| {
                let players = snap.frame.as_ref().map_or(&[][..], |f| f.players());
                cast::displayed_template_of(obs, players)
                    .and_then(|t| t.key())
                    .or_else(|| obs.hero.and_then(dotaoss_core::hero_def).map(|d| d.key))
                    .map(str::to_owned)
            })
            .or_else(|| {
                inspected_dead_player
                    .and_then(|p| dotaoss_core::hero_def(p.hero))
                    .map(|d| d.key.to_owned())
            });
        let inspected_pick_hero_name: Option<String> = if phase == Phase::Selecting {
            self.menu
                .selection_mut()
                .and_then(|s| s.inspected())
                .and_then(dotaoss_core::hero_def)
                .map(|d| d.key.to_owned())
        } else {
            None
        };
        let has_portrait_target = {
            let app = self.session.app();
            match (
                app.pack(),
                app.assets(),
                inspected_match_unit_name.as_deref(),
            ) {
                (Some(pack), Some(assets), Some(name)) => {
                    resolve_appearance(pack, assets, app.boot_descriptor(), name).is_some()
                }
                _ => false,
            }
        };
        let offscreen_avail = hud::OffscreenAvailability {
            blur: true,
            scene_panel: has_portrait_target || phase != Phase::Playing,
            particle_scene: true,
        };

        let held_surface = match self.last_ready_surface {
            ActiveSurface::Selection | ActiveSurface::ModalOverSelection
                if self.menu.has_selection() =>
            {
                ActiveSurface::Selection
            }
            ActiveSurface::Dashboard | ActiveSurface::ModalOverDashboard
                if self.menu.has_dashboard() =>
            {
                ActiveSurface::Dashboard
            }
            _ if self.menu.has_dashboard() => ActiveSurface::Dashboard,
            _ if self.menu.has_selection() => ActiveSurface::Selection,
            _ => ActiveSurface::None,
        };
        let modal_surface = if !self.menu.shows_settings() {
            None
        } else if phase == Phase::Selecting && self.menu.has_selection() {
            Some(ActiveSurface::ModalOverSelection)
        } else if self.menu.shows_dashboard(phase) && self.menu.has_dashboard() {
            Some(ActiveSurface::ModalOverDashboard)
        } else if snap.frame.is_some()
            && self.hud.is_mounted()
            && !self.holding_live_match_surface()
        {
            Some(ActiveSurface::ModalOverHud)
        } else {
            None
        };
        let target_surface = if self.is_on_loading_screen() {
            if !self.boot_shader_loading_active() {
                let (loaded, total) = self.desired_shard_progress();
                self.menu
                    .show_loading(LoadingProgress::Files(loaded, total))?;
            }
            ActiveSurface::BootLoading
        } else if let Some(modal) = modal_surface {
            modal
        } else if self.menu.settings_open() {
            ActiveSurface::Settings
        } else if phase == Phase::Selecting {
            if self.menu.has_selection() {
                ActiveSurface::Selection
            } else {
                held_surface
            }
        } else if self.menu.shows_dashboard(phase) && self.menu.has_dashboard() {
            ActiveSurface::Dashboard
        } else if matches!(phase, Phase::Starting | Phase::Playing | Phase::Ended(_))
            && self.holding_live_match_surface()
        {
            held_surface
        } else if snap.frame.is_some() && self.hud.is_mounted() {
            ActiveSurface::Hud
        } else {
            ActiveSurface::None
        };
        if target_surface != self.last_active_surface {
            self.modal_surface = None;
            match target_surface {
                ActiveSurface::BootLoading => self.menu.invalidate_boot_loading()?,
                ActiveSurface::Dashboard => self.menu.invalidate_dashboard()?,
                ActiveSurface::Settings => self.menu.invalidate_settings()?,
                ActiveSurface::Selection => self.menu.invalidate_selection()?,
                ActiveSurface::Hud => self.hud.invalidate()?,
                ActiveSurface::ModalOverDashboard
                | ActiveSurface::ModalOverSelection
                | ActiveSurface::ModalOverHud
                | ActiveSurface::None => {}
            }
            self.last_active_surface = target_surface;
        }
        if matches!(
            target_surface,
            ActiveSurface::Dashboard | ActiveSurface::Selection | ActiveSurface::Hud
        ) {
            self.last_ready_surface = target_surface;
            self.menu.drop_loading();
        }

        let map_frame = {
            let app = self.session.app();
            app.pack().zip(app.assets()).and_then(|(pack, assets)| {
                hydrate::ready_map_frame(pack, assets, app.boot_descriptor(), self.active_map_id)
            })
        };
        let fog_bounds_opt = map_frame.map(gemdota2_assets::MapFrame::fog_bounds_f32);
        let fog_span = tracing::trace_span!("fog").entered();
        let fog_patch = self.fog.update(snap.frame.as_ref(), fog_bounds_opt);
        let minimap_fog =
            map_frame.and_then(|mf| self.fog.minimap_fog(mf.minimap_bounds, mf.fog_bounds_f32()));
        self.hud.set_minimap_fog(minimap_fog);
        drop(fog_span);

        if phase == Phase::Selecting {
            self.menu.sync_selection_chat(snap.chat)?;
        }
        if matches!(
            target_surface,
            ActiveSurface::Hud | ActiveSurface::ModalOverHud
        ) {
            let _span = tracing::trace_span!("hud_bind").entered();
            let frustum = self.project_minimap_frustum(at, hero_pos);
            self.hud.set_minimap_frustum(frustum);
            if let Some(hud) = self.hud.match_hud_mut() {
                hud.set_keys(self.router.keys());
                hud.set_pending_slot(self.router.pending_slot());
                let settings = self.menu.settings();
                hud.set_hero_marks(settings.hero_marks());
                hud.set_colorblind(settings.on("dota_hud_colorblind"));
                let minimap = settings.minimap();
                hud.flip(minimap.on_right);
                hud.set_minimap_looks(minimap.is_large, minimap.has_picture, minimap.deaf_for);
            }
            let app = self.session.app();
            if self.hud.bind_snapshot(app, &snap)? {
                // The HUD itself links its new images as it paints.
                if target_surface == ActiveSurface::ModalOverHud {
                    register_hud_dynamic_stock_images(
                        app.pack(),
                        app.assets(),
                        &mut self.hydrated,
                        &mut self.overlay_pages,
                        &mut self.hud,
                        &mut self.modal_surface,
                    )?;
                }
                if let Some((match_hud, _)) = &self.hud.hud
                    && hydrate::collect_ui_scene_refs(
                        match_hud.ui(),
                        &mut self.hydrated.hud_scene_worlds,
                        &mut self.hydrated.hud_ui_particles,
                    )
                {
                    self.hydrated.bump_hud_links_rev();
                }
            }
        }
        let menu_bound = match target_surface {
            ActiveSurface::BootLoading => self.menu.bind_surface_for_frame(
                menu::MenuSurfaceKind::BootLoading,
                at,
                phase,
                snap.lobby,
            )?,
            ActiveSurface::Settings => self.menu.bind_surface_for_frame(
                menu::MenuSurfaceKind::Settings,
                at,
                phase,
                snap.lobby,
            )?,
            ActiveSurface::Selection => self.menu.bind_surface_for_frame(
                menu::MenuSurfaceKind::Selection,
                at,
                phase,
                snap.lobby,
            )?,
            ActiveSurface::Dashboard => self.menu.bind_surface_for_frame(
                menu::MenuSurfaceKind::Dashboard,
                at,
                phase,
                snap.lobby,
            )?,
            ActiveSurface::ModalOverDashboard => {
                let base = self.menu.bind_surface_for_frame(
                    menu::MenuSurfaceKind::Dashboard,
                    at,
                    phase,
                    snap.lobby,
                )?;
                let modal = self.menu.bind_surface_for_frame(
                    menu::MenuSurfaceKind::Settings,
                    at,
                    phase,
                    snap.lobby,
                )?;
                base && modal
            }
            ActiveSurface::ModalOverSelection => {
                let base = self.menu.bind_surface_for_frame(
                    menu::MenuSurfaceKind::Selection,
                    at,
                    phase,
                    snap.lobby,
                )?;
                let modal = self.menu.bind_surface_for_frame(
                    menu::MenuSurfaceKind::Settings,
                    at,
                    phase,
                    snap.lobby,
                )?;
                base && modal
            }
            ActiveSurface::ModalOverHud => self.menu.bind_surface_for_frame(
                menu::MenuSurfaceKind::Settings,
                at,
                phase,
                snap.lobby,
            )?,
            ActiveSurface::Hud | ActiveSurface::None => false,
        };
        if menu_bound {
            let app = self.session.app();
            if let (Some(pack), Some(assets)) = (app.pack(), app.assets()) {
                let shared_ref = self.hydrated.panorama_shared.as_deref();
                let mut menu_links_added = false;
                let mut scene_refs_added = false;
                if let Some(ui) = self.menu.active_ui_mut(phase) {
                    scene_refs_added |= hydrate::collect_ui_scene_refs(
                        ui,
                        &mut self.hydrated.needed_scene_worlds,
                        &mut self.hydrated.needed_ui_particles,
                    );
                    menu_links_added |= hydrate::collect_stock_image_links_for_ui(
                        pack,
                        assets,
                        ui,
                        &mut self.hydrated.hud_image_links,
                        shared_ref,
                    );
                }
                if self.menu.settings_open()
                    && let Some(base_ui) = self.menu.base_ui_mut(phase)
                {
                    scene_refs_added |= hydrate::collect_ui_scene_refs(
                        base_ui,
                        &mut self.hydrated.needed_scene_worlds,
                        &mut self.hydrated.needed_ui_particles,
                    );
                    menu_links_added |= hydrate::collect_stock_image_links_for_ui(
                        pack,
                        assets,
                        base_ui,
                        &mut self.hydrated.hud_image_links,
                        shared_ref,
                    );
                }
                self.hydrated.await_ui_textures(pack, assets);
                if scene_refs_added && !menu_links_added {
                    self.hydrated.bump_hud_links_rev();
                }
                if menu_links_added {
                    self.hydrated.bump_hud_links_rev();
                    let (_, regions) = hydrate::register_overlay_textures(
                        &mut self.overlay_pages,
                        pack,
                        assets,
                        &[],
                        &self.hydrated.hud_image_links,
                    );
                    let overlay_pages = &mut self.overlay_pages;
                    self.menu.refresh_surface_regions(
                        |links| {
                            links
                                .iter()
                                .map(|&l| overlay_pages.register_pack_texture(pack, assets, l))
                                .collect()
                        },
                        &regions,
                    )?;
                    self.modal_surface = None;
                }
            }
        }
        let page_keys = self.overlay_pages.keys();
        let (ui_ready, mut overlay, detected_offscreen) = match target_surface {
            ActiveSurface::BootLoading
            | ActiveSurface::Settings
            | ActiveSurface::Selection
            | ActiveSurface::Dashboard => {
                let kind = match target_surface {
                    ActiveSurface::BootLoading => menu::MenuSurfaceKind::BootLoading,
                    ActiveSurface::Settings => menu::MenuSurfaceKind::Settings,
                    ActiveSurface::Selection => menu::MenuSurfaceKind::Selection,
                    ActiveSurface::Dashboard => menu::MenuSurfaceKind::Dashboard,
                    _ => unreachable!(),
                };
                if !menu_bound {
                    (
                        false,
                        OverlayFrame::default(),
                        hud::DetectedOffscreen::default(),
                    )
                } else {
                    match self
                        .menu
                        .refresh_bound_surface(kind, page_keys, offscreen_avail)?
                    {
                        Some((frame, detected)) => (true, frame, detected),
                        None => (
                            false,
                            OverlayFrame::default(),
                            hud::DetectedOffscreen::default(),
                        ),
                    }
                }
            }
            ActiveSurface::ModalOverDashboard
            | ActiveSurface::ModalOverSelection
            | ActiveSurface::ModalOverHud => {
                let (base_list, paths, tex_links, tex_regions, mut regions) = match target_surface {
                    ActiveSurface::ModalOverDashboard => {
                        let Some((ui, surf)) =
                            self.menu.bind_dashboard_for_frame(at, phase, snap.lobby)?
                        else {
                            return Ok(None);
                        };
                        (
                            ui.draw_list(),
                            surf.paths.clone(),
                            surf.texture_links.clone(),
                            surf.texture_regions.clone(),
                            surf.regions.clone(),
                        )
                    }
                    ActiveSurface::ModalOverSelection => {
                        let Some((ui, surf)) =
                            self.menu.bind_selection_for_frame(at, snap.lobby)?
                        else {
                            return Ok(None);
                        };
                        (
                            ui.draw_list(),
                            surf.paths.clone(),
                            surf.texture_links.clone(),
                            surf.texture_regions.clone(),
                            surf.regions.clone(),
                        )
                    }
                    ActiveSurface::ModalOverHud => {
                        let Some((hud, surf)) = &self.hud.hud else {
                            return Ok(None);
                        };
                        (
                            hud.ui().draw_list(),
                            surf.paths.clone(),
                            surf.texture_links.clone(),
                            surf.texture_regions.clone(),
                            surf.regions.clone(),
                        )
                    }
                    _ => unreachable!(),
                };
                if let Some(settings_regions) = self.menu.settings_regions() {
                    regions.extend(settings_regions.clone());
                }
                if let Some(settings_ui) = self.menu.present_settings(at)? {
                    let modal_list = settings_ui.draw_list();
                    let composed =
                        gemdota2_ui::draw::DrawList::composite_over(&base_list, &modal_list);
                    let (surface, detected) = match &mut self.modal_surface {
                        Some(s) => {
                            s.paths = paths;
                            s.texture_links = tex_links;
                            s.texture_regions = tex_regions;
                            s.regions = regions;
                            let detected =
                                s.refresh_draw_list_with_offscreen(composed, offscreen_avail)?;
                            (s, detected)
                        }
                        slot @ None => {
                            let mut s = hud::UiSurface::from_draw_list(composed, paths, regions)?;
                            s.texture_links = tex_links;
                            s.texture_regions = tex_regions;
                            let detected = s.refresh_current_with_offscreen(offscreen_avail)?;
                            (slot.insert(s), detected)
                        }
                    };
                    (true, surface.overlay_frame(page_keys), detected)
                } else {
                    (
                        false,
                        OverlayFrame::default(),
                        hud::DetectedOffscreen::default(),
                    )
                }
            }
            ActiveSurface::Hud => {
                let _span = tracing::trace_span!("hud_paint").entered();
                let app = self.session.app();
                let (hydrated, overlay_pages) = (&mut self.hydrated, &mut self.overlay_pages);
                let detected = self.hud.refresh_surface(offscreen_avail, |hud, new| {
                    link_hud_images(
                        app.pack(),
                        app.assets(),
                        hydrated,
                        overlay_pages,
                        hud,
                        new.iter(),
                    )
                })?;
                let frame = self.hud.overlay_frame(self.overlay_pages.keys());
                match frame.zip(detected) {
                    Some((frame, detected)) => (true, frame, detected),
                    None => (
                        false,
                        OverlayFrame::default(),
                        hud::DetectedOffscreen::default(),
                    ),
                }
            }
            ActiveSurface::None => (
                false,
                OverlayFrame::default(),
                hud::DetectedOffscreen::default(),
            ),
        };
        // Bump `overlay_atlas_generation` IF AND ONLY IF the actually published surface just
        // emitted a fresh `Panorama::new` baseline (including the `(0, 0) = 255` solid texel and
        // all active glyphs), so hidden-surface invalidations (e.g. minimap swap during Waiting)
        // never wipe the live held surface's glyph atlas.
        let overlay_atlas_fresh_baseline =
            ui_ready && self.active_surface_fresh_atlas_baseline(target_surface);
        if ui_ready {
            self.overlay_glyph_side = self.active_surface_glyph_atlas_side(target_surface);
        }
        if overlay_atlas_fresh_baseline {
            self.overlay_atlas_generation = self.overlay_atlas_generation.wrapping_add(1);
        }
        let mut active_portrait_panels = BTreeSet::new();
        self.illusion_portraits.clear();
        self.invisible_units.clear();
        if let Some(frame) = snap.frame.as_ref() {
            for unit in frame.units() {
                let obs = unit.observation();
                // Wards, traps, mines, and data-listed solid-form modifiers stay visually opaque
                // to allies/spectators in Dota 7029 even while `StatusFlags::INVISIBLE` hides them
                // from enemies; other invisible heroes, creeps, summons, and couriers render
                // translucent via `Finish::Invisible`.
                let opaque_invis = opaque_invis_effects();
                let keeps_opaque_form = obs
                    .effects
                    .iter()
                    .any(|effect| opaque_invis.binary_search(&effect.id).is_ok());
                if (obs.statuses.bits & dotaoss_proto::StatusFlags::INVISIBLE) != 0
                    && !keeps_opaque_form
                    && !matches!(
                        obs.kind,
                        dotaoss_proto::UnitKind::Ward
                            | dotaoss_proto::UnitKind::WardSentry
                            | dotaoss_proto::UnitKind::WardCombat
                    )
                {
                    self.invisible_units.insert(InstanceKey {
                        slot: obs.id.index(),
                        generation: obs.id.generation(),
                    });
                }
            }
        }
        if ui_ready {
            let _span = tracing::trace_span!("portraits").entered();
            let app = self.session.app();
            let (pack_opt, assets_opt, desc_opt) =
                (app.pack(), app.assets(), app.boot_descriptor());
            let default_portrait = desc_opt.and_then(|d| d.default_portrait.as_ref());
            let hud = self.hud.match_hud();
            let in_strip = hud.into_iter().flat_map(|hud| hud.units_in_strip());
            let in_strip: BTreeMap<_, _> =
                in_strip.map(|(panel, unit)| (panel.slot(), unit)).collect();
            let anim_time = GameTime(game_micros);
            const PRE_HORN_BIAS_MICROS: i64 = 3_600_000_000;
            let ui_fx_micros = if snap.frame.is_some() {
                game_micros.saturating_add(PRE_HORN_BIAS_MICROS).max(0)
            } else {
                (at.nanos() / 1_000).min(i64::MAX as u64) as i64
            };
            overlay.offscreen.blur = detected_offscreen.blur;
            overlay.offscreen.scene_atlas_size = detected_offscreen.scene_atlas_size;
            self.films
                .set_still(menu::avatar::SHEET, self.menu.avatars());
            self.films.set_still(
                gemdota2_ui::hud::MINIMAP_FOG_LIVE,
                self.fog.minimap_picture(),
            );
            overlay.offscreen.films = self.films.show(
                &detected_offscreen.films,
                at.nanos() / 1000,
                desc_opt,
                pack_opt.zip(assets_opt),
            );
            for panel in detected_offscreen.scene_panels {
                let scene_key = scene_panel_residency_key(
                    b"offscreen.scene_panel.",
                    panel.doc_id,
                    panel.panel_id,
                    &panel.kind,
                    &panel.attrs,
                );
                if let Some(unit_attr) = panel.attrs.unit.as_deref()
                    && !unit_attr.is_empty()
                    && self.requested_templates.insert(unit_attr.to_owned())
                {
                    self.requested_templates_rev = self.requested_templates_rev.wrapping_add(1);
                }
                if let Some(map_raw) = panel.attrs.map.as_deref() {
                    let norm_map = gemdota2_assets::descriptor::normalize_scene_map_name(map_raw);
                    let matched_world = norm_map.as_deref().and_then(|norm| {
                        desc_opt.and_then(|d| {
                            d.scene_worlds
                                .iter()
                                .find(|sw| sw.name.eq_ignore_ascii_case(norm))
                        })
                    });
                    let cam = matched_world.and_then(|scene| named_camera(scene, &panel.attrs));
                    let opaque_bg = matched_world.is_some();
                    let (sview, clear_color) = view::scene_panel_view(
                        &panel.attrs,
                        cam,
                        default_portrait,
                        sample,
                        panel.aspect,
                        opaque_bg,
                    );
                    let world_link = matched_world.map(|sw| sw.world);
                    let world_key = world_link.map(ResidencyKey::from_link);
                    overlay.offscreen.scene_panels.push(ScenePanelPass {
                        panel_id: panel.panel_id,
                        target_page: OverlayPageId::SCENE_PORTRAIT,
                        atlas_rect: panel.atlas_rect,
                        actor_key: None,
                        model_key: None,
                        scene_key,
                        view: sview,
                        clear_color,
                        smooth_edges: true,
                        background: None,
                        actors: Vec::new(),
                        effect: ParticleFrame::default(),
                        world_link,
                        world_key,
                    });
                    continue;
                }
                let unit_target = panel
                    .attrs
                    .unit
                    .as_deref()
                    .filter(|s| !s.is_empty())
                    .or_else(|| {
                        if panel.kind == "DOTAPortrait" || phase == Phase::Playing {
                            inspected_match_unit_name.as_deref()
                        } else if phase == Phase::Selecting {
                            inspected_pick_hero_name.as_deref()
                        } else {
                            None
                        }
                    });
                let is_inspected = unit_target.is_some()
                    && unit_target == inspected_match_unit_name.as_deref()
                    && panel.kind == "DOTAPortrait";
                let form = inspected_form.filter(|_| is_inspected);
                if let Some(target_name) = unit_target
                    && let (Some(pack), Some(assets)) = (pack_opt, assets_opt)
                    && let own = resolve_appearance(pack, assets, desc_opt, target_name)
                    && let form = form.and_then(|form| {
                        Some((form, drawable_form(pack, assets, form.appearance)?))
                    })
                    && let Some(appearance) = match form {
                        Some((form, looks)) if !form.shows_own_face => Some(looks),
                        _ => own,
                    }
                {
                    let has_pedestal = panel.kind == "DOTALargeModelLoadout";
                    let loadout = (has_pedestal || panel.attrs.full_body)
                        .then(|| {
                            let hero_id = dotaoss_core::HEROES
                                .iter()
                                .find(|h| h.key == target_name)
                                .map(|h| h.id.0)?;
                            desc_opt?
                                .hero_art
                                .binary_search_by_key(&hero_id, |entry| entry.hero_id)
                                .ok()
                                .and_then(|idx| desc_opt?.hero_art[idx].loadout.as_ref())
                        })
                        .flatten();
                    let of_form = form.and_then(|(_, looks)| looks.portrait.as_ref());
                    let portrait = loadout
                        .map(|l| &l.portrait)
                        .or(of_form)
                        .or(appearance.portrait.as_ref())
                        .or(default_portrait);
                    let isolated_key = InstanceKey {
                        slot: panel.panel_id,
                        generation: PORTRAIT_INSTANCE_GENERATION,
                    };
                    let shown = match &*panel.kind {
                        "DOTAPortrait" if is_inspected => inspected_match_unit.map(|unit| unit.id),
                        "DOTAMultiUnitFrame" => in_strip.get(&panel.panel_id).copied(),
                        _ => None,
                    };
                    let shown = shown.zip(snap.frame.as_ref());
                    let shown = shown.and_then(|(id, frame)| frame.unit(id));
                    if let Some(unit) = shown.map(|unit| unit.observation())
                        && unit.is_illusion
                    {
                        self.illusion_portraits.insert(isolated_key, unit.id);
                    }
                    let activity = portrait.map_or("", |p| p.activity.as_str());
                    let fallback_activity =
                        portrait.map_or("", |portrait| portrait.fallback_activity.as_str());
                    let [pitch, yaw, roll] = loadout.map_or([0.0; 3], |l| {
                        view::preset_turn(l.hero_rotation, has_pedestal)
                    });
                    let yaw = yaw + panel.attrs.yaw_q6 as f32 / 64.0;
                    let hero_rotation = view::portrait_hero_rotation_quat([pitch, yaw, roll]);
                    let hero_scale = loadout.map_or(1.0, |l| l.hero_scale.q16() as f32 / 65536.0);
                    let portrait_dead = is_inspected && inspected_match_unit_dead;
                    let portrait_anim_time = if portrait_dead {
                        *self
                            .portrait_frozen_times
                            .entry(panel.panel_id)
                            .or_insert_with(|| {
                                self.portrait_alive_times
                                    .get(&panel.panel_id)
                                    .copied()
                                    .unwrap_or(GameTime(0))
                            })
                    } else {
                        self.portrait_frozen_times.remove(&panel.panel_id);
                        self.portrait_alive_times.insert(panel.panel_id, anim_time);
                        anim_time
                    };
                    let mut isolated_actors = stage_isolated_portrait_actors(
                        &mut self.hydrated,
                        pack,
                        assets,
                        PortraitRigRequest {
                            panel_id: panel.panel_id,
                            appearance,
                            instance_key: isolated_key,
                            preferred_activity: activity,
                            fallback_activity,
                            pose: portrait.and_then(|portrait| portrait.pose.as_deref()),
                            hero_rotation,
                            hero_scale,
                            anim_time: portrait_anim_time,
                            plays_entrance: has_pedestal,
                        },
                        &mut self.portrait_graphs,
                        &mut self.portrait_animators,
                    );
                    if has_pedestal && let Some(bg_model) = loadout.and_then(|l| l.background_model)
                    {
                        append_portrait_background_model(
                            pack,
                            assets,
                            isolated_key,
                            bg_model,
                            &mut isolated_actors,
                        );
                    }
                    // The HUD has one square picture of a unit and shows a part of it.
                    let part = match &*panel.kind {
                        "DOTAPortrait" => Some(view::hud_portrait_window()),
                        "DOTAMultiUnitFrame" => Some(view::strip_portrait_window()),
                        _ => None,
                    };
                    let window = part.unwrap_or([[1.0; 2], [0.0; 2]]);
                    let seconds = portrait_anim_time.0 as f64 / 1_000_000.0;
                    let mut background = portrait.and_then(|p| {
                        resolve_portrait_background(pack, assets, p, window, seconds)
                    });
                    let opaque_bg = background.is_some();
                    let (mut pview, clear_color) = if let Some(p) = portrait {
                        if let Some(part) = part {
                            view::square_portrait_view(p, part, sample, opaque_bg)
                        } else {
                            view::portrait_view(p, &panel.attrs, sample, panel.aspect, opaque_bg)
                        }
                    } else {
                        view::scene_panel_view(
                            &panel.attrs,
                            None,
                            default_portrait,
                            sample,
                            panel.aspect,
                            opaque_bg,
                        )
                    };
                    if portrait_dead {
                        // Build 7029 dims dead 3D portraits before Panorama applies `.UnitDead`
                        // (`brightness: 2; saturation: .5; wash-color: #5Bddcc`) and `#DeathGradient`.
                        const DEAD_PORTRAIT_EXPOSURE: f32 = 0.23;
                        pview.exposure *= DEAD_PORTRAIT_EXPOSURE;
                        if let Some(bg) = &mut background {
                            bg.intensity *= DEAD_PORTRAIT_EXPOSURE;
                        }
                    }
                    if !isolated_actors.is_empty() {
                        active_portrait_panels.insert(panel.panel_id);
                    }
                    let mut effect = ParticleFrame::default();
                    let own = portrait.and_then(|portrait| portrait.effect.as_ref());
                    let own = own.map(|system| portrait_effects::Plays {
                        system,
                        anchors: None,
                    });
                    let worn = appearance.worn_effects.iter().map(|worn| {
                        let anchors = worn.points.iter().filter_map(hydrate::Anchor::cooked);
                        portrait_effects::Plays {
                            system: &worn.system,
                            anchors: Some(anchors.collect()),
                        }
                    });
                    if !portrait_dead
                        && let Some(anim) = self.portrait_animators.get(&panel.panel_id)
                    {
                        let body = portrait_effects::Body {
                            panel: panel.panel_id,
                            anim,
                            place: Mat4::from_scale_rotation_translation(
                                glam::Vec3::splat(hero_scale),
                                glam::Quat::from_array(hero_rotation),
                                glam::Vec3::ZERO,
                            ),
                            at: portrait_anim_time,
                        };
                        let known = (pack, assets);
                        let hydrated = &mut self.hydrated;
                        let effects = &mut self.portrait_effects;
                        let plays: Vec<_> = own.into_iter().chain(worn).collect();
                        effect = effects.play(known, hydrated, &plays, &body, ui_fx_micros);
                    }
                    overlay.offscreen.scene_panels.push(ScenePanelPass {
                        panel_id: panel.panel_id,
                        target_page: OverlayPageId::SCENE_PORTRAIT,
                        atlas_rect: panel.atlas_rect,
                        actor_key: Some(isolated_key),
                        model_key: Some(ResidencyKey::from_link(appearance.base.model)),
                        scene_key,
                        view: pview,
                        clear_color,
                        // The portrait of the HUD has hard edges in the game, and so has the strip.
                        smooth_edges: part.is_none(),
                        background,
                        actors: isolated_actors,
                        effect,
                        world_link: None,
                        world_key: None,
                    });
                } else {
                    let (sview, clear_color) = view::scene_panel_view(
                        &panel.attrs,
                        None,
                        default_portrait,
                        sample,
                        panel.aspect,
                        false,
                    );
                    overlay.offscreen.scene_panels.push(ScenePanelPass {
                        panel_id: panel.panel_id,
                        target_page: OverlayPageId::SCENE_PORTRAIT,
                        atlas_rect: panel.atlas_rect,
                        actor_key: None,
                        model_key: None,
                        scene_key,
                        view: sview,
                        clear_color,
                        smooth_edges: true,
                        background: None,
                        actors: Vec::new(),
                        effect: ParticleFrame::default(),
                        world_link: None,
                        world_key: None,
                    });
                }
            }
            let mut active_ui_fx = BTreeSet::new();
            let mut ui_particle_draws_dropped = 0u64;
            let before_ui_ptex = self.hydrated.particle_textures.len();
            for ps in detected_offscreen.particle_scenes {
                let scene_key = scene_panel_residency_key(
                    b"offscreen.particle_scene.",
                    ps.doc_id,
                    ps.panel_id,
                    ps.particle.as_deref().unwrap_or(""),
                    &ps.attrs,
                );
                let (cam, particles) = if let (Some(pack), Some(assets), Some(desc)) =
                    (pack_opt, assets_opt, desc_opt)
                {
                    let mut fx_state = UiParticleEvalState {
                        defs: &mut self.ui_particle_defs,
                        sims: &mut self.ui_particle_sims,
                        hydrated: &mut self.hydrated,
                        active_keys: &mut active_ui_fx,
                        draws_dropped: &mut ui_particle_draws_dropped,
                    };
                    let query = UiParticleQuery {
                        panel_id: ps.panel_id,
                        particle_attr: ps.particle.as_deref(),
                        attrs: &ps.attrs,
                        now_micros: ui_fx_micros,
                    };
                    evaluate_ui_particle_scene(pack, assets, desc, query, &mut fx_state)
                } else {
                    (None, ParticleFrame::default())
                };
                overlay.offscreen.particle_scenes.push(ParticleScenePass {
                    panel_id: ps.panel_id,
                    target_page: OverlayPageId::SCENE_PARTICLE,
                    atlas_rect: ps.atlas_rect,
                    scene_key,
                    view: view::particle_scene_view(
                        &ps.attrs,
                        cam,
                        default_portrait,
                        sample,
                        ps.aspect,
                    ),
                    clear_color: [0.0, 0.0, 0.0, 0.0],
                    particles,
                });
            }
            self.ui_particle_sims
                .retain(|key, _| active_ui_fx.contains(key));
            if self.hydrated.particle_textures.len() != before_ui_ptex {
                self.scene_revision = self.scene_revision.wrapping_add(1).max(1);
            }
            if ui_particle_draws_dropped > 0 {
                self.effects.record_draws_dropped(ui_particle_draws_dropped);
            }
        }
        self.portrait_animators
            .retain(|id, _| active_portrait_panels.contains(id));
        self.portrait_alive_times
            .retain(|id, _| active_portrait_panels.contains(id));
        self.portrait_frozen_times
            .retain(|id, _| active_portrait_panels.contains(id));
        let effects = &mut self.portrait_effects;
        effects.keep(|panel| active_portrait_panels.contains(&panel));
        let dropped = std::mem::take(&mut effects.draws_dropped);
        self.effects.record_draws_dropped(dropped);

        let app = self.session.app();
        let sim_offset_q16 = map_frame.map_or([0, 0], gemdota2_assets::MapFrame::sim_offset_q16);
        let suppress_world =
            self.holding_live_match_surface() || target_surface == ActiveSurface::BootLoading;
        let world_key = if suppress_world {
            None
        } else {
            app.pack()
                .zip(app.assets())
                .and_then(|(pack, assets)| {
                    hydrate::ready_world_link(
                        pack,
                        assets,
                        app.boot_descriptor(),
                        self.active_map_id,
                    )
                })
                .map(ResidencyKey::from_link)
        };

        let mut actors = match &snap.frame {
            Some(frame) if !suppress_world => {
                let _span = tracing::trace_span!("actors").entered();
                let audio = &mut self.audio;
                let reached = &mut |marker: cast::ReachedMarker<'_>| audio.reach(&marker);
                self.cast
                    .stage_actors(frame, &self.terrain, &self.unit_combat_meta, reached)
            }
            _ => Vec::new(),
        };
        let faces_span = tracing::trace_span!("faces").entered();
        let track = self.audio.soundtrack.as_ref();
        let voice = |speaker| track.map(|track| face::Voice { track, speaker });
        let anim_time = GameTime::from_micros(game_micros);
        let has_face = |actor: &ActorDraw| {
            let face = self.hydrated.faces.get(&actor.model);
            face.filter(|face| !face.is_empty()).cloned()
        };
        for actor in &mut actors {
            let Some(face) = has_face(actor) else {
                continue;
            };
            let InstanceKey { slot, generation } = actor.draw_key.instance_key;
            let unit = EntityId::new(slot, generation);
            let body = self.cast.animator(unit);
            let state = body.and_then(|body| body.state(anim_time));
            let mover = face::Mover {
                body: state,
                // Build 7029 plays the scenes of faces on portraits alone.
                scene: None,
                voice: voice(unit),
            };
            self.faces.hold(&face, mover, actor);
        }
        let shown = inspected_match_unit.map(|unit| unit.id);
        for panel in &mut overlay.offscreen.scene_panels {
            let Some(portrait) = self.portrait_animators.get(&panel.panel_id) else {
                continue;
            };
            for actor in &mut panel.actors {
                if let Some(face) = has_face(actor) {
                    let mover = face::Mover {
                        body: portrait.animator.state(anim_time),
                        scene: portrait.scene(anim_time),
                        voice: shown.and_then(voice),
                    };
                    self.faces.hold(&face, mover, actor);
                }
            }
        }
        drop(faces_span);
        let mut cast_aims = Vec::new();
        if target_surface == ActiveSurface::Hud
            && self.pointer_in_world
            && self.marquee.is_none()
            && let Some(frame) = snap.frame.as_ref()
            && let Ok(depth) = self.terrain.ray_depth(&camera, self.cursor)
            && let Ok(mut picker) = frame.picker(&camera, self.cursor, depth)
        {
            picker.set_active_unit(snap.selected_unit);
            self.cast.consider_posed_units(
                &mut picker,
                frame,
                &self.terrain,
                &self.unit_combat_meta,
            );
            self.hovered_unit = self.router.hovered_unit(&picker);
            self.world_cursor = self.router.cursor(&picker);
            cast_aims = self.router.cast_aims(&picker);
        } else if target_surface != ActiveSurface::Hud {
            self.hovered_unit = None;
        }
        let (world_overlay_ready, world_overlay) = if matches!(
            target_surface,
            ActiveSurface::Hud | ActiveSurface::ModalOverHud
        ) && self.world_overlay.is_mounted()
            && let Some(frame) = snap.frame.as_ref()
        {
            let _span = tracing::trace_span!("unit_plates").entered();
            let page_keys = self.overlay_pages.keys();
            self.floaters.advance(&combat_floaters::Stage {
                frame,
                camera: &camera,
                terrain: &self.terrain,
                viewport: self.viewport,
                combat_meta: &self.unit_combat_meta,
            });
            self.world_overlay.show_floaters(self.floaters.shown())?;
            let is_colorblind = self.menu.settings().on("dota_hud_colorblind");
            self.world_overlay.set_colorblind(is_colorblind)?;
            let wo = self.world_overlay.refresh(
                &world_overlay::WorldOverlayContext {
                    frame,
                    camera: &camera,
                    terrain: &self.terrain,
                    viewport: self.viewport,
                    viewer_team,
                    seat: snap.authority.seat,
                    hovered_unit: self.hovered_unit,
                    active_unit: snap.selected_unit,
                    marquee: active_marquee,
                    combat_meta: &self.unit_combat_meta,
                },
                page_keys,
                at,
            )?;
            (true, wo)
        } else {
            (false, OverlayFrame::default())
        };
        let effects_span = tracing::trace_span!("effects").entered();
        let cues = self.cast.take_windup_cues();
        let poses = cast::ActorPoses::new(&self.cast, GameTime::from_micros(game_micros));
        let shown_match = snap.frame.as_ref().filter(|_| !suppress_world);
        let forest = shown_match.map(|frame| self.trees.forest(frame, &self.terrain));
        let markers = shown_match.filter(|_| target_surface == ActiveSurface::Hud);
        let looked_at = self.camera.focus_at(at);
        let markers = markers.map(|frame| {
            let overlay = &self.alt_overlay;
            let settings = self.menu.settings();
            let shown = alt_overlay::Shown {
                tower_ranges: settings.on("dota_alt_shows_tower_attack_range"),
                camps: settings.on("dota_alt_shows_neutral_spawn_boxes"),
            };
            overlay.markers(frame, &self.terrain, viewer_team, looked_at, shown)
        });
        let markers = markers.unwrap_or_default();
        let particles = self.effects.sync_frame(effects::EffectSyncContext {
            frame: if suppress_world {
                None
            } else {
                snap.frame.as_ref()
            },
            terrain: &self.terrain,
            game_micros,
            selection: effects::SelectionRingInputs {
                seat: snap.authority.seat,
                viewer_team,
                primary_unit: snap.selected_unit,
                selected_units: snap.selected_units,
                hovered_unit: self.hovered_unit,
                combat_meta: &self.unit_combat_meta,
            },
            cast_range: snap
                .frame
                .as_ref()
                .and_then(|frame| self.router.marked_reach(frame))
                .map(|(unit, range)| effects::CastRange { unit, range }),
            cast_aims,
            poses: &poses,
            cues,
            markers,
            view: effects::MapView {
                focus: looked_at,
                fog: &self.fog,
                bounds: fog_bounds_opt,
            },
            falls: self.trees.take_falls(),
            pings: self.audio.take_pings(),
        });

        drop(effects_span);

        let fog_size = self.fog.dimensions();
        let fog_visibility = self.fog.texels().to_vec();

        let lighting = app.pack().zip(app.assets()).and_then(|(pack, assets)| {
            hydrate::ready_lighting(pack, assets, app.boot_descriptor(), self.active_map_id)
        });
        let lighting_origin =
            map_frame.map_or([0.0, 0.0], gemdota2_assets::MapFrame::sim_offset_f32);
        let mut render_view = view::camera_view(
            &camera,
            focus,
            snap.frame.as_ref(),
            lighting,
            lighting_origin,
            sample,
            fog_bounds_opt.unwrap_or([0.0, 0.0, 1.0, 1.0]),
        );
        let ready_world = app.pack().zip(app.assets()).and_then(|(pack, assets)| {
            hydrate::ready_world(pack, assets, app.boot_descriptor(), self.active_map_id)
        });
        if let (Some(env), Some(world)) = (render_view.environment.as_mut(), ready_world) {
            env.water_z = world.water_z.unwrap_or(0.0);
            env.sky_yaw_rad = world.sky_yaw_deg.to_radians();
        }
        let point_lights = ready_world.map_or_else(Vec::new, |world| {
            view::select_visible_point_lights(&camera, &world.point_lights, lighting_origin)
        });

        let draw = DrawFrame {
            viewport: self.viewport,
            game_time: GameTime::from_micros(game_micros),
            view: render_view,
            world_key,
            sim_offset_q16,
            forest: forest.unwrap_or_default(),
            point_lights,
            actors,
            fog_size,
            fog_visibility,
            particles,
            world_overlay,
            overlay,
        };
        #[cfg(feature = "snapshot")]
        let digest = draw.digest()?;
        #[cfg(feature = "snapshot")]
        {
            self.last_digest = Some(digest);
        }
        self.check_missing_glyphs();
        let sound_span = tracing::trace_span!("sound").entered();
        self.sound_frame(at)?;
        drop(sound_span);

        Ok(Some(PreparedFrame {
            draw,
            #[cfg(feature = "snapshot")]
            digest,
            cut,
            phase,
            fog_patch,
            ui_ready,
            overlay_atlas_fresh_baseline,
            world_overlay_ready,
            camera,
        }))
    }

    /// Run one full pure-CPU presentation frame (advance + rig/HUD sync + `DrawFrame`, and with
    /// feature `snapshot` its `FrameDigest`) with zero GPU dependency.
    pub fn prepare_frame(&mut self, at: Instant) -> Result<Option<PreparedFrame>, ClientError> {
        self.advance_frame(at)?;
        if self.sync_scene_state(at)?.is_none() {
            return Ok(None);
        }
        self.build_draw_frame(at)
    }

    /// Advance match state, retire expired effects, project audio emitters, and pump audio blocks
    /// without building a full `DrawFrame` or requiring a GPU target.
    pub fn step_headless(&mut self, at: Instant) -> Result<(), ClientError> {
        self.advance_frame(at)?;
        if let Some(frame) = &self.session.snapshot(at).frame {
            self.effects.retire_before(frame.game_time());
        }
        self.sound_frame(at)
    }

    fn project_minimap_frustum(
        &self,
        at: Instant,
        hero_pos: Option<Vec2>,
    ) -> Option<[[gemdota2_ui::Ratio; 2]; 4]> {
        let app = self.session.app();
        let [min_x, min_y, span_x, span_y] = app
            .pack()
            .zip(app.assets())
            .and_then(|(pack, assets)| {
                hydrate::ready_map_frame(pack, assets, app.boot_descriptor(), self.active_map_id)
            })
            .map(|f| f.minimap_bounds)?;
        if span_x <= 0 || span_y <= 0 || self.viewport[0] < 2 || self.viewport[1] < 2 {
            return None;
        }
        let cam = self
            .camera
            .camera(at, self.viewport, &self.terrain, hero_pos)
            .ok()?;
        let (w, h) = (self.viewport[0] - 1, self.viewport[1] - 1);
        let corners = [[0, 0], [w, 0], [w, h], [0, h]];
        let span_x_i64 = i64::from(span_x);
        let span_y_i64 = i64::from(span_y);
        let mut out = [[gemdota2_ui::Ratio::ZERO; 2]; 4];
        for (idx, px) in corners.into_iter().enumerate() {
            let depth = self.terrain.ray_depth(&cam, px).ok()?;
            let xyz = cam.world_point_at(px, depth).ok()?;
            let wx = xyz[0] >> 16;
            let wy = xyz[1] >> 16;
            let nx = (wx - i64::from(min_x)).clamp(0, span_x_i64) as u32;
            let ny = (i64::from(min_y) + span_y_i64 - wy).clamp(0, span_y_i64) as u32;
            out[idx] = [
                gemdota2_ui::Ratio::fraction(nx, span_x_i64 as u32)?,
                gemdota2_ui::Ratio::fraction(ny, span_y_i64 as u32)?,
            ];
        }
        Some(out)
    }
}

pub(crate) fn w3c_printable_char(code: &str, modifiers: Modifiers) -> Option<char> {
    if modifiers.ctrl || modifiers.alt {
        return None;
    }
    if let Some(letter) = code.strip_prefix("Key")
        && letter.len() == 1
    {
        let ch = letter.chars().next()?;
        return Some(if modifiers.shift {
            ch.to_ascii_uppercase()
        } else {
            ch.to_ascii_lowercase()
        });
    }
    if let Some(digit) = code.strip_prefix("Digit")
        && digit.len() == 1
    {
        let ch = digit.chars().next()?;
        if !modifiers.shift {
            return Some(ch);
        }
        return Some(match ch {
            '1' => '!',
            '2' => '@',
            '3' => '#',
            '4' => '$',
            '5' => '%',
            '6' => '^',
            '7' => '&',
            '8' => '*',
            '9' => '(',
            '0' => ')',
            _ => return None,
        });
    }
    Some(match (code, modifiers.shift) {
        ("Space", _) => ' ',
        ("Minus", false) => '-',
        ("Minus", true) => '_',
        ("Equal", false) => '=',
        ("Equal", true) => '+',
        ("Comma", false) => ',',
        ("Period", false) => '.',
        ("Slash", false) => '/',
        ("Slash", true) => '?',
        ("Semicolon", false) => ';',
        ("Semicolon", true) => ':',
        ("Quote", false) => '\'',
        ("Quote", true) => '"',
        _ => return None,
    })
}

fn scene_panel_residency_key(
    tag: &[u8],
    doc_id: u32,
    panel_id: u32,
    primary: &str,
    attrs: &gemdota2_ui::draw::ScenePanelAttrs,
) -> ResidencyKey {
    let mut h = blake3::Hasher::new();
    h.update(tag);
    h.update(&doc_id.to_le_bytes());
    h.update(&panel_id.to_le_bytes());
    h.update(&(primary.len() as u64).to_le_bytes());
    h.update(primary.as_bytes());
    if let Some(u) = &attrs.unit {
        h.update(&[1]);
        h.update(&(u.len() as u64).to_le_bytes());
        h.update(u.as_bytes());
    } else {
        h.update(&[0]);
    }
    if let Some(m) = &attrs.map {
        h.update(&[1]);
        h.update(&(m.len() as u64).to_le_bytes());
        h.update(m.as_bytes());
    } else {
        h.update(&[0]);
    }
    if let Some(o) = attrs.camera_origin_q6 {
        h.update(&[1]);
        for c in o {
            h.update(&c.to_le_bytes());
        }
    } else {
        h.update(&[0]);
    }
    if let Some(l) = attrs.look_at_q6 {
        h.update(&[1]);
        for c in l {
            h.update(&c.to_le_bytes());
        }
    } else {
        h.update(&[0]);
    }
    if let Some(f) = attrs.fov_q6 {
        h.update(&[1]);
        h.update(&f.to_le_bytes());
    } else {
        h.update(&[0]);
    }
    let sq = match attrs.square_pixels {
        None => 0_u8,
        Some(false) => 1_u8,
        Some(true) => 2_u8,
    };
    h.update(&[sq, u8::from(attrs.particle_only), u8::from(attrs.full_body)]);
    ResidencyKey(*h.finalize().as_bytes())
}

/// The looks of a form, once its model can be drawn.
fn drawable_form<'a>(
    pack: &'a Pack,
    assets: &'a Assets,
    form: Link<Appearance>,
) -> Option<&'a Appearance> {
    let AssetState::Ready(form) = assets.get(pack.key(form)?) else {
        return None;
    };
    let AssetState::Ready(_) = assets.get(pack.key(form.base.model)?) else {
        return None;
    };
    Some(form)
}

fn resolve_appearance<'a>(
    pack: &'a Pack,
    assets: &'a gemdota2_assets::Assets,
    desc: Option<&'a BootDescriptor>,
    name: &str,
) -> Option<&'a Appearance> {
    if let Some(desc) = desc
        && let Ok(idx) = desc
            .appearances
            .binary_search_by(|b| b.name.as_str().cmp(name))
        && let Some(key) = pack.key(desc.appearances[idx].appearance)
        && let AssetState::Ready(app) = assets.get(key)
    {
        return Some(app);
    }
    let target_id = gemdota2_assets::TemplateId::named(name);
    for key in pack.keys::<Appearance>() {
        if let AssetState::Ready(app) = assets.get(key)
            && app.template == target_id
        {
            return Some(app);
        }
    }
    None
}

/// What is behind a portrait, of which the panel shows `window`: `ui.vfx` draws one texture, and
/// `ui_twotexture.vfx` multiplies it by a second one, which may lie differently and move.
fn resolve_portrait_background(
    pack: &Pack,
    assets: &Assets,
    portrait: &CookedPortrait,
    window: [[f32; 2]; 2],
    seconds: f64,
) -> Option<PortraitBackground> {
    let bg = portrait.background.as_ref()?;
    let AssetState::Ready(material) = assets.get(pack.key(bg.material)?) else {
        return None;
    };
    let layer = |texture, [scale, offset]: [[f32; 2]; 2]| {
        let AssetState::Ready(cooked) = assets.get(pack.key(texture)?) else {
            return None;
        };
        Some(BackdropLayer {
            texture,
            texture_key: ResidencyKey::from_link(texture),
            ycocg: matches!(cooked.packing(), Packing::YCoCg),
            scale,
            offset,
        })
    };
    let second = match material.texture("g_tColor2") {
        Some(texture) => {
            let vector = |name, or| expression::pair_at(material, name, seconds).unwrap_or([or; 2]);
            let place = [
                vector("g_vTexCoord2Scale", 1.0),
                vector("g_vTexCoord2Offset", 0.0),
            ];
            Some(layer(texture, place)?)
        }
        None => None,
    };
    Some(PortraitBackground {
        layer: layer(material.texture("g_tColor")?, window)?,
        second,
        tints: bg.tints,
        intensity: material.scalar("g_flIntensity").unwrap_or(1.0).max(0.0),
    })
}

/// Bounding-sphere radius (world units) for isolated offscreen portrait and pedestal actors.
const PORTRAIT_ACTOR_BOUNDS_RADIUS: u16 = 256;

/// What a portrait does with this activity modifier on, if its body has a sequence for just that.
fn pick_posed(
    graph: &SequenceGraph,
    activities: [&str; 2],
    pose: &str,
) -> Option<gemdota2_anim::SequenceId> {
    let pose = graph.modifier(pose)?;
    let mut variants = activities.into_iter().flat_map(|name| {
        let activity = graph.activity(name);
        let variants = activity.and_then(|activity| graph.variants(activity));
        variants.unwrap_or_default()
    });
    let posed = variants.find(|variant| *variant.required == [pose])?;
    Some(posed.sequence)
}

/// Select the best full-body animation sequence for an isolated portrait or hero showcase rig,
/// preferring unconditional default-skin variants across `[preferred, fallback]` before gated ones,
/// and what its model does at rest when it has neither activity.
#[must_use]
pub fn pick_portrait_activity(
    graph: &SequenceGraph,
    preferred: &str,
    fallback: &str,
) -> Option<gemdota2_anim::SequenceId> {
    let is_full_body = |v: &gemdota2_anim::Variant| -> bool {
        v.weight > 0
            && graph.sequence(v.sequence).is_some_and(|seq| {
                !seq.bind_pose
                    && !seq.flags.delta
                    && seq.mask.is_none_or(|m| {
                        graph.mask(m).is_some_and(|bm| {
                            bm.weights.iter().all(|w| *w != gemdota2_anim::Weight::ZERO)
                        })
                    })
            })
    };
    // Pass 1: prefer an unconditional full-body default-skin variant (`required.is_empty()`) across
    // all candidate activities so Arcana/Persona-gated clips and facial/delta overlays never hijack
    // default hero poses when a clean full-body `ACT_DOTA_LOADOUT` or `ACT_DOTA_IDLE` exists.
    for name in [preferred, fallback] {
        if name.is_empty() {
            continue;
        }
        if let Some(act) = graph.activity(name)
            && let Some(variants) = graph.variants(act)
            && let Some(first) = variants
                .iter()
                .find(|v| v.required.is_empty() && is_full_body(v))
        {
            return Some(first.sequence);
        }
    }
    // Pass 2: accept a full-body modifier-gated variant if no unconditional full-body clip existed.
    for name in [preferred, fallback] {
        if name.is_empty() {
            continue;
        }
        if let Some(act) = graph.activity(name)
            && let Some(variants) = graph.variants(act)
            && let Some(first) = variants.iter().find(|v| is_full_body(v))
        {
            return Some(first.sequence);
        }
    }
    // Pass 3: fall back to any non-zero-weight variant.
    for name in [preferred, fallback] {
        if name.is_empty() {
            continue;
        }
        if let Some(act) = graph.activity(name)
            && let Some(variants) = graph.variants(act)
            && let Some(first) = variants.iter().find(|v| v.weight > 0)
        {
            return Some(first.sequence);
        }
    }
    // Towers and barracks have no pose for their portraits and stand in them as they do on the map.
    let at_rest = graph
        .activity(gemdota2_assets::dota_7029_constants::OBJECTIVE_ACTIVITY)
        .and_then(|activity| graph.variants(activity)?.first());
    let first = || graph.sequences().next().map(|(seq, _)| seq);
    at_rest.map(|variant| variant.sequence).or_else(first)
}

struct PortraitRigRequest<'a> {
    panel_id: u32,
    appearance: &'a Appearance,
    instance_key: InstanceKey,
    preferred_activity: &'a str,
    fallback_activity: &'a str,
    pose: Option<&'a str>,
    hero_rotation: [f32; 4],
    hero_scale: f32,
    anim_time: GameTime,
    /// Whether a hero who appears here comes in as on spawning.
    plays_entrance: bool,
}

/// Stage an isolated portrait rig at origin `(0, 0, 0)`, `facing = 0`, `scale = 1.0`,
/// driven by a persistent GPU `Animator` playing the cooked `portraits.txt` /
/// `portraits_full_body_loadout.txt` activity, including all default bone-merged wearables.
fn stage_isolated_portrait_actors(
    hydrated: &mut hydrate::Hydrated,
    pack: &Pack,
    assets: &Assets,
    req: PortraitRigRequest<'_>,
    graph_cache: &mut BTreeMap<Link<Model>, Option<Arc<SequenceGraph>>>,
    animators: &mut BTreeMap<u32, PortraitAnim>,
) -> Vec<ActorDraw> {
    let PortraitRigRequest {
        panel_id,
        appearance,
        instance_key,
        preferred_activity,
        fallback_activity,
        pose,
        hero_rotation,
        hero_scale,
        anim_time,
        plays_entrance,
    } = req;
    let base_link = appearance.base.model;
    let Some(model_key) = pack.key(base_link) else {
        return Vec::new();
    };
    let AssetState::Ready(model) = assets.get(model_key) else {
        return Vec::new();
    };
    hydrate::learn_face(hydrated, base_link, model);
    let bone_count = u16::try_from(model.bones.len()).unwrap_or(u16::MAX);
    let graph = if let Some(cached) = graph_cache.get(&base_link) {
        cached.clone()
    } else {
        let resolved = hydrate::sequence_graph(hydrated, pack, assets, model);
        if resolved.is_some() || assets.is_closure_resolved(pack, model_key) {
            graph_cache.insert(base_link, resolved.clone());
        }
        resolved
    };

    let mut base_digest = ResidencyKey::from_link(base_link);
    let mut wearable_merges: Vec<(PortraitWearableMerge, ResidencyKey)> = Vec::new();
    let mut part_idx = 1_u32;
    for equip in &appearance.equipment {
        for part in equip.wearable.iter().chain(&equip.additional) {
            let resolved = if let Some(w_model) =
                pack.key(part.model).and_then(|k| match assets.get(k) {
                    AssetState::Ready(m) => Some(m),
                    _ => None,
                }) {
                hydrate::learn_face(hydrated, part.model, w_model);
                cast::resolve_wearable_bone_merge(&model.bones, &w_model.bones, &part.bone_merge)
            } else {
                let bone_merge = part.bone_merge.clone();
                let bind_deltas = vec![None; bone_merge.len()];
                cast::ResolvedWearableMerge {
                    bone_merge,
                    bind_deltas,
                }
            };
            let merge_digest = cast::bone_merge_digest(&resolved.bone_merge, &resolved.bind_deltas);
            wearable_merges.push((
                PortraitWearableMerge {
                    part: part_idx,
                    bone_merge: resolved.bone_merge,
                    bind_deltas: resolved.bind_deltas,
                },
                merge_digest,
            ));
            part_idx += 1;
        }
    }

    if let Some(graph) = &graph
        && let Some(seq) = pose
            .and_then(|pose| pick_posed(graph, [preferred_activity, fallback_activity], pose))
            .or_else(|| pick_portrait_activity(graph, preferred_activity, fallback_activity))
    {
        let needs_init = animators.get(&panel_id).is_none_or(|existing| {
            existing.model != base_link
                || existing.sequence != seq
                || existing.instance_key != instance_key
                || anim_time < existing.animator.latest_time()
        });
        if needs_init {
            let entrance = plays_entrance
                .then(|| graph.activity(gemdota2_assets::dota_7029_constants::ENTRANCE_ACTIVITY))
                .flatten()
                .and_then(|_| {
                    pick_portrait_activity(
                        graph,
                        gemdota2_assets::dota_7029_constants::ENTRANCE_ACTIVITY,
                        "",
                    )
                });
            let revision = animators
                .get(&panel_id)
                .map_or(1, |previous| previous.program_revision.wrapping_add(1));
            if let Some(mut portrait) = PortraitAnim::new(graph, &req, seq, entrance, revision) {
                portrait.wearables = wearable_merges.iter().map(|(w, _)| w.clone()).collect();
                animators.insert(panel_id, portrait);
            }
        } else if let Some(existing) = animators.get_mut(&panel_id) {
            let new_wearables: Vec<PortraitWearableMerge> =
                wearable_merges.iter().map(|(w, _)| w.clone()).collect();
            if existing.wearables != new_wearables {
                existing.wearables = new_wearables;
                existing.program_revision = existing.program_revision.wrapping_add(1);
            }
            existing.advance(panel_id, anim_time);
        }
        if let Some(entry) = animators.get(&panel_id) {
            base_digest = cast::animator_digest(base_link, bone_count, &entry.animator, anim_time);
        }
    } else {
        animators.remove(&panel_id);
    }

    let origin_pose = BracketTransform {
        xy: [0, 0],
        facing: 0,
    };
    let xform = DrawTransform {
        rotation: hero_rotation,
        scale: hero_scale,
        ..DrawTransform::IDENTITY
    };
    let instance = Instance {
        from: xform,
        to: xform,
        radius: PORTRAIT_ACTOR_BOUNDS_RADIUS,
        tint: [1.0; 4],
        cut: None,
    };
    let is_hero = appearance.hero.is_some();
    let mut actors = Vec::new();
    actors.push(ActorDraw {
        draw_key: DrawKey {
            pass: DrawPass::Opaque,
            variant: appearance.base.skin,
            material_key: ResidencyKey::ZERO,
            mesh_key: ResidencyKey::from_link(base_link),
            instance_key,
            part: 0,
        },
        model: base_link,
        skin: appearance.base.skin,
        is_hero,
        offscreen: true,
        bracket: [origin_pose, origin_pose],
        instance,
        bone_count,
        anim_digest: base_digest,
        face: Vec::new(),
    });
    let mut merge_iter = wearable_merges.into_iter();
    for equip in &appearance.equipment {
        for part in equip.wearable.iter().chain(&equip.additional) {
            let Some((w, merge_digest)) = merge_iter.next() else {
                break;
            };
            let w_bones = u16::try_from(w.bone_merge.len()).unwrap_or(u16::MAX);
            let w_digest = cast::wearable_anim_digest(base_digest, part.model, merge_digest);
            actors.push(ActorDraw {
                draw_key: DrawKey {
                    pass: DrawPass::Opaque,
                    variant: part.skin,
                    material_key: ResidencyKey::ZERO,
                    mesh_key: ResidencyKey::from_link(part.model),
                    instance_key,
                    part: w.part,
                },
                model: part.model,
                skin: part.skin,
                is_hero,
                offscreen: true,
                bracket: [origin_pose, origin_pose],
                instance,
                bone_count: w_bones,
                anim_digest: w_digest,
                face: Vec::new(),
            });
        }
    }
    actors
}

/// Append a hero's cooked `PortraitBackgroundModel` pedestal at model origin `(0, 0, 0)`.
fn append_portrait_background_model(
    pack: &Pack,
    assets: &Assets,
    instance_key: InstanceKey,
    model_link: Link<Model>,
    actors: &mut Vec<ActorDraw>,
) {
    let Some(model_key) = pack.key(model_link) else {
        return;
    };
    let AssetState::Ready(model) = assets.get(model_key) else {
        return;
    };
    let origin_pose = BracketTransform {
        xy: [0, 0],
        facing: 0,
    };
    let part = u32::try_from(actors.len()).unwrap_or(u32::MAX);
    let bone_count = u16::try_from(model.bones.len()).unwrap_or(0);
    actors.push(ActorDraw {
        draw_key: DrawKey {
            pass: DrawPass::Opaque,
            variant: 0,
            material_key: ResidencyKey::ZERO,
            mesh_key: ResidencyKey::from_link(model_link),
            instance_key,
            part,
        },
        model: model_link,
        skin: 0,
        is_hero: false,
        offscreen: true,
        bracket: [origin_pose, origin_pose],
        instance: Instance {
            from: DrawTransform::IDENTITY,
            to: DrawTransform::IDENTITY,
            radius: PORTRAIT_ACTOR_BOUNDS_RADIUS,
            tint: [1.0; 4],
            cut: None,
        },
        bone_count,
        anim_digest: ResidencyKey::from_link(model_link),
        face: Vec::new(),
    });
}

/// The panel, the system, and which emitter of the scene it is.
type UiEmitterKey = (u32, Link<ParticleSet>, u32);

/// A particle system that plays in a panel.
struct UiEmitter {
    sim: CpuParticleSim,
    points: ControlPoints,
    /// It was told to stop, and is there until the last of its particles is gone.
    is_ending: bool,
}

/// An emitter of the scene of a panel.
struct SceneEmitter<'a> {
    index: u32,
    path: &'a str,
    set: Link<ParticleSet>,
    origin: [f32; 3],
    is_playing: bool,
}

struct UiParticleEvalState<'a> {
    defs: &'a mut BTreeMap<Link<ParticleSet>, Option<Arc<SystemDefinition>>>,
    sims: &'a mut BTreeMap<UiEmitterKey, UiEmitter>,
    hydrated: &'a mut hydrate::Hydrated,
    active_keys: &'a mut BTreeSet<UiEmitterKey>,
    draws_dropped: &'a mut u64,
}

fn compile_ui_particle_def(
    pack: &Pack,
    assets: &Assets,
    path: &str,
    set: Link<ParticleSet>,
    state: &mut UiParticleEvalState<'_>,
) -> Option<Arc<SystemDefinition>> {
    if let Some(cached) = state.defs.get(&set) {
        return cached.clone();
    }
    let (tree, pending) = hydrate::compile_particle_set(
        pack,
        assets,
        path,
        gemdota2_assets::texture::Class::Hero,
        set,
        state.hydrated,
    );
    if pending {
        return None;
    }
    let def = tree.map(|tree| {
        state.hydrated.keep_for_interface(&tree);
        tree.definition
    });
    state.defs.insert(set, def.clone());
    def
}

fn spawn_ui_particle_sim(
    def: Arc<SystemDefinition>,
    origin: [f32; 3],
    panel_id: u32,
    idx: u32,
    start_micros: i64,
) -> UiEmitter {
    let mut pts = ControlPoints::default();
    pts.set_transform(
        CpIndex::ORIGIN,
        FxVec3::new(origin[0], origin[1], origin[2]),
        FxQuat::IDENTITY,
    );
    pts.complete();
    let fx_id = FxEffectId::new(((u64::from(panel_id) + 1) << 32) | (u64::from(idx) + 1))
        .expect("non-zero ui effect id");
    let start = FxStart {
        at: GameTime::from_micros(start_micros),
        id: fx_id,
        variation: fx_id.get(),
        held: true,
    };
    UiEmitter {
        sim: CpuParticleSim::new(def, start, &pts),
        points: pts,
        is_ending: false,
    }
}

struct UiParticleQuery<'a> {
    panel_id: u32,
    particle_attr: Option<&'a str>,
    attrs: &'a gemdota2_ui::draw::ScenePanelAttrs,
    now_micros: i64,
}

/// The camera a panel asks for, or the first of its map.
fn named_camera<'a>(
    scene: &'a gemdota2_assets::SceneWorldEntry,
    attrs: &gemdota2_ui::draw::ScenePanelAttrs,
) -> Option<&'a SceneCamera> {
    let wanted = attrs.camera_name.as_deref();
    let mut cameras = scene.cameras.iter();
    let named = cameras
        .find(|camera| wanted.is_some_and(|wanted| camera.name.eq_ignore_ascii_case(wanted)));
    named.or_else(|| scene.cameras.first())
}

/// The emitters of a scene. Some play by themselves, and others while its panel has them started.
fn scene_emitters<'a>(
    scene: &'a gemdota2_assets::SceneWorldEntry,
    attrs: &gemdota2_ui::draw::ScenePanelAttrs,
) -> impl Iterator<Item = SceneEmitter<'a>> {
    let is_started = |name: &str| {
        let mut started = attrs.started.iter();
        started.any(|entity| entity.eq_ignore_ascii_case(name))
    };
    let emitters = scene.particles.iter().zip(0..);
    emitters.map(move |(emitter, index)| SceneEmitter {
        index,
        path: &emitter.path,
        set: emitter.set,
        origin: emitter.origin,
        is_playing: emitter.active || is_started(&emitter.name),
    })
}

fn evaluate_ui_particle_scene<'a>(
    pack: &Pack,
    assets: &Assets,
    desc: &'a BootDescriptor,
    query: UiParticleQuery<'_>,
    state: &mut UiParticleEvalState<'_>,
) -> (Option<&'a SceneCamera>, ParticleFrame) {
    const UI_FX_PREWARM_MICROS: i64 = 1_500_000;
    let named_scene = |name: &str| {
        let name = gemdota2_assets::descriptor::normalize_scene_map_name(name)?;
        let mut scenes = desc.scene_worlds.iter();
        scenes.find(|scene| scene.name.eq_ignore_ascii_case(&name))
    };
    let effect = query.particle_attr.and_then(|path| {
        let path = gemdota2_assets::descriptor::normalize_ui_particle_path(path)?;
        let mut effects = desc.ui_particles.iter();
        effects.find(|effect| effect.path.eq_ignore_ascii_case(&path))
    });
    let mut cam: Option<&'a SceneCamera> = None;
    let mut emitters: Vec<SceneEmitter<'_>> = Vec::new();
    emitters.extend(effect.map(|effect| SceneEmitter {
        index: 0,
        path: &effect.path,
        set: effect.set,
        origin: [0.0; 3],
        is_playing: true,
    }));
    // The attribute of an effect may name a scene as well.
    let names = [query.particle_attr, query.attrs.map.as_deref()];
    for scene in names.into_iter().flatten().filter_map(named_scene) {
        if !emitters.is_empty() {
            break;
        }
        cam = named_camera(scene, query.attrs);
        emitters.extend(scene_emitters(scene, query.attrs));
    }
    if emitters.is_empty() {
        return (cam, ParticleFrame::default());
    }

    let seed_micros = query.now_micros.max(0);
    let target_micros = seed_micros.saturating_add(UI_FX_PREWARM_MICROS);
    let target_time = GameTime::from_micros(target_micros);
    let mut rows = Vec::new();
    let mut draws = Vec::new();
    let mut gpu_state = FxGpuState::default();
    let mut birth_index: Vec<(u64, usize)> = Vec::new();

    for emitter in emitters {
        let SceneEmitter { index, set, .. } = emitter;
        let key = (query.panel_id, set, index);
        if !emitter.is_playing && !state.sims.contains_key(&key) {
            continue;
        }
        let Some(def) = compile_ui_particle_def(pack, assets, emitter.path, set, state) else {
            continue;
        };
        let spawn = || {
            let def = Arc::clone(&def);
            spawn_ui_particle_sim(def, emitter.origin, query.panel_id, index, seed_micros)
        };
        let played = state.sims.entry(key).or_insert_with(spawn);
        if emitter.is_playing && played.is_ending {
            *played = spawn();
        }
        let UiEmitter { sim, points, .. } = &mut *played;
        if sim.advance(target_time, points).is_err() {
            // Large time gap (>4096 substeps) or backward seek: re-seed cleanly at current time.
            *played = spawn();
            let UiEmitter { sim, points, .. } = &mut *played;
            if sim.advance(target_time, points).is_err() {
                continue;
            }
        }
        if !emitter.is_playing && !played.is_ending {
            played.is_ending = true;
            for action in [FxAction::EndCap, FxAction::Release] {
                played.sim.apply(action);
            }
        }
        let sim = &played.sim;
        if sim.metrics().live == 0 {
            if emitter.is_playing {
                state.active_keys.insert(key);
            }
            continue;
        }
        state.active_keys.insert(key);
        effects::render_sim_into(
            sim,
            &state.hydrated.particle_textures,
            &mut effects::ParticleRenderSink {
                state: &mut gpu_state,
                birth_index: &mut birth_index,
                rows: &mut rows,
                draws: &mut draws,
                draws_dropped: state.draws_dropped,
            },
        );
    }
    (
        cam,
        ParticleFrame {
            rows,
            draws,
            live_effects_digest: ResidencyKey::ZERO,
        },
    )
}

/// Read a Pack v13 `Pack` into a `Client` (or `Presenter`) from an already-decoded bundle source.
pub fn feed_all_shards(
    client: &mut Client,
    at: Instant,
    pack: Arc<Pack>,
    mut load_shard: impl FnMut(&Pack, Request) -> Result<Completion, gemdota2_assets::Error>,
) -> Result<AssetEpoch, ClientError> {
    let epoch = client.mount_pack(at, pack.clone())?;
    let requests: Vec<Request> = pack.requests(epoch).collect();
    for request in requests {
        match load_shard(&pack, request) {
            Ok(completion) => client.on_pack_ready(at, completion)?,
            Err(err) => {
                let rejected = !matches!(err, gemdota2_assets::Error::Io(_));
                client.on_pack_failed(at, request, rejected)?;
            }
        }
    }
    Ok(epoch)
}

fn register_hud_dynamic_stock_images(
    pack: Option<&Pack>,
    assets: Option<&Assets>,
    hydrated: &mut hydrate::Hydrated,
    overlay_pages: &mut overlay_pages::OverlayPageRegistry,
    hud: &mut hud::HudStage,
    modal_surface: &mut Option<hud::UiSurface>,
) -> Result<(), ClientError> {
    let Some(match_hud) = hud.match_hud_mut() else {
        return Ok(());
    };
    let list = match_hud.ui().draw_list();
    let images = hydrate::stock_images(&list);
    let linked = link_hud_images(pack, assets, hydrated, overlay_pages, match_hud, images);
    if let hud::ImageLinks::Changed(texture_regions, regions) = linked {
        hud.set_regions(texture_regions, regions)?;
        *modal_surface = None;
    }
    Ok(())
}

/// Give `images` a page and a region each, once all of them have loaded.
fn link_hud_images<'a>(
    pack: Option<&Pack>,
    assets: Option<&Assets>,
    hydrated: &mut hydrate::Hydrated,
    overlay_pages: &mut overlay_pages::OverlayPageRegistry,
    match_hud: &mut gemdota2_engine::api::MatchHud,
    images: impl Iterator<Item = &'a Arc<str>> + Clone,
) -> hud::ImageLinks {
    let Some((pack, assets)) = pack.zip(assets).filter(|_| hydrated.hud_hydrated) else {
        return hud::ImageLinks::Loading;
    };
    let changed = hydrate::collect_image_links(
        pack,
        assets,
        images,
        &mut hydrated.hud_image_links,
        Some(match_hud.ui_mut()),
        hydrated.panorama_shared.as_deref(),
    );
    match changed {
        None => return hud::ImageLinks::Loading,
        Some(false) => return hud::ImageLinks::Unchanged,
        Some(true) => hydrated.bump_hud_links_rev(),
    }
    let (texture_regions, regions) = hydrate::register_overlay_textures(
        overlay_pages,
        pack,
        assets,
        &hydrated.hud_texture_links,
        &hydrated.hud_image_links,
    );
    hud::ImageLinks::Changed(texture_regions, regions)
}

const OPAQUE_INVIS_7029: &str = include_str!("../data/opaque_invis_7029.tsv");

fn opaque_invis_effects() -> &'static [dotaoss_proto::EffectId] {
    static TABLE: std::sync::OnceLock<Vec<dotaoss_proto::EffectId>> = std::sync::OnceLock::new();
    TABLE.get_or_init(|| {
        let mut effects: Vec<_> = OPAQUE_INVIS_7029
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty() && !line.starts_with('#'))
            .filter_map(dotaoss_proto::EffectId::from_key)
            .collect();
        effects.sort_unstable();
        effects.dedup();
        effects
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::any::TypeId;

    #[test]
    fn opaque_invis_table_resolves_every_row() {
        let rows: Vec<_> = OPAQUE_INVIS_7029
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty() && !line.starts_with('#'))
            .collect();
        assert!(!rows.is_empty());
        assert_eq!(opaque_invis_effects().len(), rows.len());
    }

    #[test]
    fn unified_time_types_share_single_canonical_definitions() {
        assert_eq!(
            TypeId::of::<gemdota2_engine::api::Tick>(),
            TypeId::of::<dotaoss_proto::Tick>()
        );
        assert_eq!(
            TypeId::of::<gemdota2_engine::api::TickRate>(),
            TypeId::of::<dotaoss_proto::TickRate>()
        );
        assert_eq!(
            TypeId::of::<gemdota2_engine::api::GameTime>(),
            TypeId::of::<gemdota2_gpu_types::GameTime>()
        );
        assert_eq!(
            TypeId::of::<gemdota2_anim::GameTime>(),
            TypeId::of::<gemdota2_gpu_types::GameTime>()
        );
        assert_eq!(
            TypeId::of::<gemdota2_particles::GameTime>(),
            TypeId::of::<gemdota2_gpu_types::GameTime>()
        );
        assert_ne!(
            TypeId::of::<gemdota2_audio::AudioTime>(),
            TypeId::of::<gemdota2_gpu_types::GameTime>()
        );
    }

    #[test]
    fn typed_errors_format_specific_messages() {
        let anim_err = gemdota2_anim::DecodeError::AmbiguousAbility {
            name: "test_ability".to_owned(),
        };
        assert_eq!(
            anim_err.to_string(),
            "ambiguous ability declaration for test_ability"
        );

        let audio_err = gemdota2_audio::AudioError::UnsupportedBankVersion {
            version: 7,
            expected: gemdota2_audio::SOUND_BANK_VERSION,
        };
        assert!(
            audio_err
                .to_string()
                .contains("unsupported sound bank version 7")
        );

        let clip_err = hydrate::AudioClipError::MissingAsset {
            path: "sounds/test.vsnd_c".to_owned(),
        };
        assert_eq!(
            clip_err.to_string(),
            "missing sound asset sounds/test.vsnd_c"
        );
    }
}
