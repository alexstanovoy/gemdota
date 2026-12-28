//! Thin GPU presentation adapter driving `gemdota2_render::Renderer` from the
//! pure-CPU `gemdota2_client::Client` (`DrawFrame`, and its `FrameDigest` with feature `snapshot`).
//!
//! Shared identically by `gemdota2_native`, `gemdota2_web`, and deterministic capture.
include!("../../../tools/product_guard.rs");

pub mod api;
mod blobs;
#[cfg(feature = "snapshot")]
pub mod capture;
pub mod gpu;
mod refusals;

pub use gemdota2_client::{
    AudioGains, Client, ClientError, DashboardView, HostCommand, HostEvent, LocalRecording,
    LocalRecordings, MenuCapabilities, Modifiers, MountStats, PreparedFrame, PresentModeSetting,
    ScreenReadiness, TransitionState, TransportStatus, feed_all_shards, fog, view,
};
pub use gemdota2_draw::{DrawFrame, FrameDigest, OwnedPage, PageFormat};

use gemdota2_assets::{
    AssetState, Assets, BootDescriptor, BucketId, Census, Completion, CursorImage, CursorKind,
    Epoch as AssetEpoch, Kind, Link, Material, Model, Pack, Request, Texture, World,
};
use gemdota2_audio::{
    DeviceSupervisor, Epoch as AudioEpoch, Media, Perspective as AudioPerspective, Routing,
};
use gemdota2_client::{
    cast::{HERO_MODEL_POOL_CAPACITY, UNIT_MODEL_POOL_CAPACITY},
    effects::LiveEffect,
    hydrate::{SystemPaint, mesh_groups},
    overlay_pages::OverlayPageSource,
};
use gemdota2_draw::{
    ActorDraw, BackdropLayer, Bone, DrawKey, Forest, Instance, MAX_PARTICLE_DRAWS,
    OVERLAY_STATIC_PAGE_BASE, OffscreenPasses, OverlayPageId, PortraitBackground, ResidencyKey,
    SpriteDraw, TextureLayer, Transform as DrawTransform,
};
use gemdota2_engine::api::{
    AllyClick, CameraRig, Control, Duration, FrameHeader, GameTime, Gesture, Hover, Input,
    InstanceKey, Instant, Keys, MatchHud, MatchSnapshot, PaintRegion, Phase, SelectionScreen,
    Soundtrack, TerrainGrid, Tick, Transform,
};
use gemdota2_feed::{HeldSeat, Match, MatchError};
use gemdota2_render::{
    Animator, Batching, Body, Config, Delta, Dress, Epoch, ForestSlots, FrameStats, Identity,
    InstanceId, Kept, LiveDispatchOutcome, LiveEffectInput, LiveModel, LiveParticleEngine,
    LiveSystemSprite, MAX_ANIM_BONES, MAX_STATUS_LOOKS, ModelId, OffscreenBackdropLayer,
    OffscreenParticleBatch, OffscreenParticleScene, OffscreenPlan, OffscreenPortraitBg,
    OffscreenScenePanel, Page, PageId, ParticleCue, ParticleEffectId, Projection, RefusedPose,
    RenderDevice, Renderer, ResidencyBudget, Scene, ShaderWarmProgress, SheetFrame, SheetSequence,
    StaticWorldHandle, StatusDetail, StatusDraw, StatusLook, StatusPicture, TexturePageMeta,
    Upload, WearableMerge, WorldAdmissionSpec, WorldUploadBudget, WorldUploadCursor,
    WorldUploadStats, from_wgpu_format, pack_texture_residency_key, status_page, texture_page,
    texture_page_meta,
};
use gemdota2_ui::Pointer;
use refusals::{MORE_ROOM, Refusals};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

pub const PRODUCT_SAFE: bool = gemdota2_client::PRODUCT_SAFE && gemdota2_render::PRODUCT_SAFE;

/// Default GPU payload budget per active `Renderer`. A recorded match of ten heroes, 55 minutes
/// long, takes 1.3 GiB of it at the largest screens, and others may have more in them.
const DEFAULT_GPU_MAX_BYTES: u64 = 2048 << 20;
/// How long to go on before another look for what may be let go of, where there is still no room.
const SWEEP_PAUSE: Duration = Duration::from_nanos(1_000_000_000);
/// Maximum host staging bytes per incremental `Upload` batch.
const UPLOAD_STAGING_BYTES: usize = 768 << 20;
/// Shared static identity bone palette passed only when spawning a new animated body.
static IDENTITY_PALETTE: [Bone; MAX_ANIM_BONES] = [Bone::IDENTITY; MAX_ANIM_BONES];

/// Boot shader steps compiled per host tick until the loading screen shows, and in its first full
/// frame. Later frames compile more or fewer, depending on how long the last one took.
pub const DEFAULT_SHADER_PRECOMPILE_BATCH: usize = 4;
/// Longest frame that still lets the loading screen move, at 20 frames per second.
const SMOOTH_LOADING_FRAME: Duration = Duration::from_nanos(50_000_000);

/// Extra slots reserved per GPU actor model pool so isolated offscreen portraits
/// never contend with live match hero clones or illusions.
const PORTRAIT_POOL_RESERVE: usize = 2;

/// Deterministic GPU actor pool capacity derived strictly from hero vs unit template class
/// (reserving `PORTRAIT_POOL_RESERVE` slots for isolated offscreen portraits).
const fn actor_pool_capacity(is_hero: bool) -> usize {
    if is_hero {
        HERO_MODEL_POOL_CAPACITY + PORTRAIT_POOL_RESERVE
    } else {
        UNIT_MODEL_POOL_CAPACITY + PORTRAIT_POOL_RESERVE
    }
}

/// Instances of one model all particles share.
const PARTICLE_MODEL_POOL_CAPACITY: usize = 32;

/// The instance generation of the models particles draw, which no unit's slot ever reaches.
const PARTICLE_INSTANCE_GENERATION: u32 = u32::MAX;

/// The parts of a model one pool of particles draws.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct ParticleModelKey {
    link: Link<Model>,
    /// What all of it is drawn with instead of its own materials.
    material: Option<Link<Material>>,
    skin: u16,
    /// The mesh groups shown.
    mask: u64,
    /// It is under what effects lay on the ground.
    is_laid: bool,
    /// One can see through it.
    is_faint: bool,
}

impl ParticleModelKey {
    fn identity(self, graph: [u8; 32]) -> Identity {
        let mut buf = [0u8; 43];
        buf[..16].copy_from_slice(&self.link.digest());
        buf[16..18].copy_from_slice(&self.skin.to_le_bytes());
        buf[18..26].copy_from_slice(&self.mask.to_le_bytes());
        buf[26] = u8::from(self.is_laid) | u8::from(self.is_faint) << 1;
        let Some(material) = self.material else {
            return Identity::in_pack(b"particle.model.", graph, &buf[..27]);
        };
        buf[27..].copy_from_slice(&material.digest());
        Identity::in_pack(b"particle.model.", graph, &buf)
    }
}

/// The instances of a model particles draw.
struct ParticleModelPool {
    model: ModelId,
    bones: usize,
    /// How far the shown meshes extend from the model's origin.
    reach: f32,
    /// Axis-aligned bounding-box center of the shown meshes in model space (for `m_bCenterOffset`).
    center: [f32; 3],
    /// All parts of the model use additive `hero.vfx` materials.
    is_all_light: bool,
    /// The token of the variable that tells how opaque a part of it has to be to be there. Particles
    /// wear their models away by that.
    cut: Option<u32>,
}

/// Unique renderer key for a live procedural `C_OP_RenderBlobs` emitter.
type BlobKey = (ParticleEffectId, u32, u32);

/// A resident procedural metaball mesh admitted for one `(effect, system, renderer)`.
#[derive(Clone, Copy, Debug)]
struct BlobPool {
    model: ModelId,
    identity: Identity,
    material: Link<Material>,
    sig: u64,
    origin: [i32; 3],
    reach: f32,
    tint: [f32; 4],
}

/// A model a particle of the last dispatch draws, on the GPU or not yet.
struct DrawnModel {
    live: LiveModel,
    key: ParticleModelKey,
    /// None where it has no animation.
    pose: Option<Vec<Bone>>,
}

/// A model to upload as a pool of `capacity` instances.
#[derive(Clone, Copy)]
struct ModelPoolSpec {
    identity: Identity,
    link: Link<Model>,
    /// What all of it is drawn with instead of its own materials.
    material: Option<Link<Material>>,
    /// One can see through it.
    is_faint: bool,
    skin: u16,
    /// The mesh groups shown. None shows the model's usual ones.
    mask: Option<u64>,
    capacity: usize,
}

/// What came of asking for a model on the GPU.
enum ModelAdmission {
    /// Its data is still on the way.
    Pending,
    /// There was no more room than this.
    Refused(u64),
    /// No room would help it.
    Broken,
    /// It has nothing to draw, as what only marks a place does.
    Empty,
    Resident(ModelId),
}

impl ModelAdmission {
    /// What an `err` in the way of a model means, with this much room.
    const fn refused_by(err: &gemdota2_render::Error, room: u64) -> Self {
        match err {
            gemdota2_render::Error::Limit(_) | gemdota2_render::Error::DrawBudget(_) => {
                Self::Refused(room)
            }
            _ => Self::Broken,
        }
    }
}

/// Tells of each unit that stands still because its pose was refused, once for as long as it does.
fn warn_of_refused_poses(refused: &[RefusedPose], known: &mut Vec<RefusedPose>) {
    for pose in refused.iter().filter(|pose| !known.contains(pose)) {
        tracing::warn!(
            instance = ?pose.instance,
            error = %pose.error,
            "a unit is drawn without its animation"
        );
    }
    known.clear();
    known.extend_from_slice(refused);
}

const fn is_recoverable_residency_error(err: &gemdota2_render::Error) -> bool {
    matches!(
        err,
        gemdota2_render::Error::Limit(_)
            | gemdota2_render::Error::Invalid(_)
            | gemdota2_render::Error::DrawBudget(_)
    )
}

#[derive(Debug)]
pub enum PresentError {
    Client(ClientError),
    Render(gemdota2_render::Error),
    Capture(String),
    /// There is no match to watch a player of.
    NoMatch,
}

impl PresentError {
    /// Whether the server has yet to let go of the connection that broke, so that the seat is to be
    /// asked for again.
    #[must_use]
    pub fn is_seat_held(&self) -> bool {
        matches!(self, Self::Client(ClientError::Match(MatchError::SeatHeld)))
    }
}

impl std::fmt::Display for PresentError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Client(e) => write!(f, "{e}"),
            Self::Render(e) => write!(f, "render: {e}"),
            Self::Capture(e) => write!(f, "capture: {e}"),
            Self::NoMatch => f.write_str("watch_player: no active match"),
        }
    }
}

impl std::error::Error for PresentError {}

impl From<ClientError> for PresentError {
    fn from(e: ClientError) -> Self {
        Self::Client(e)
    }
}

impl From<MatchError> for PresentError {
    fn from(e: MatchError) -> Self {
        Self::Client(ClientError::Match(e))
    }
}

impl From<gemdota2_assets::Error> for PresentError {
    fn from(e: gemdota2_assets::Error) -> Self {
        Self::Client(ClientError::Assets(e))
    }
}

impl From<gemdota2_render::Error> for PresentError {
    fn from(e: gemdota2_render::Error) -> Self {
        Self::Render(e)
    }
}

struct GpuTarget {
    render_device: RenderDevice,
    format: PageFormat,
    size: [u32; 2],
    batching: Batching,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct BlobReleaseWatermark {
    world_admitted: bool,
    resident_pages: usize,
    particle_pages: usize,
    uploaded_overlays: usize,
    actor_models: usize,
    cached_graphs: usize,
    pending_match_overlays: usize,
    ready_match_buckets: usize,
}

fn key_of(unit: dotaoss_proto::EntityId) -> InstanceKey {
    InstanceKey {
        slot: unit.index(),
        generation: unit.generation(),
    }
}

/// How a body is painted by the particle of a status effect, but for the pictures.
fn status_draw(look: &StatusLook) -> StatusDraw {
    const DETAIL_MODES: [StatusDetail; 6] = [
        StatusDetail::None,
        StatusDetail::Add,
        StatusDetail::AddSelfIllum,
        StatusDetail::Mod2x,
        StatusDetail::Multiply,
        StatusDetail::Crossfade,
    ];
    let mode = DETAIL_MODES.get(look.detail_mode as usize);
    StatusDraw {
        warp: None,
        warp_weight: look.warp_weight,
        detail: None,
        detail_mode: mode.copied().unwrap_or_default(),
        detail_weight: look.detail_weight,
        detail_scale: look.detail_scale,
        detail_turn: look.detail_turn.max(0.0).to_radians(),
        rim: look.rim.to_array(),
        rim_scale: look.rim_scale,
        specular: look.specular.to_array(),
        specular_scale: look.specular_scale,
        specular_exponent: look.specular_exponent,
        ambient: look.ambient,
        environment: look.environment,
        least_specular: look.least_specular,
        least_exponent: look.least_exponent,
        least_metal: look.least_metal,
        least_self_illum: look.least_self_illum,
        least_diffuse_warp: look.least_diffuse_warp,
        least_untinted: look.least_untinted,
    }
}

/// A body, the status effect that paints it, and how.
type Paint<'a> = (InstanceKey, &'a str, SystemPaint, StatusDraw);

pub(crate) struct GpuScene {
    epoch: u64,
    last_sequence: Option<u64>,
    /// Of which session the match was that was drawn last.
    last_session: Option<u64>,
    size: [u32; 2],
    renderer: Renderer,
    projection: Projection,
    pack_graph: Option<[u8; 32]>,
    last_synced_revision: u64,
    last_synced_assets: usize,
    world_admitted: bool,
    admitted_world_link: Option<Link<World>>,
    admitted_world_groups: Vec<ResidencyKey>,
    forest: ForestSlots,
    /// Warned of once.
    has_too_many_trees: bool,
    world_upload_cursor: Option<WorldUploadCursor>,
    refused_world: Refusals<()>,
    last_world_stats: Option<WorldUploadStats>,
    actor_models: BTreeMap<(Link<Model>, u16), ModelId>,
    refused_actors: Refusals<(Link<Model>, u16)>,
    actor_pool_caps: BTreeMap<ModelId, usize>,
    particle_models: BTreeMap<ParticleModelKey, ParticleModelPool>,
    refused_particle_models: Refusals<ParticleModelKey>,
    blob_models: BTreeMap<BlobKey, BlobPool>,
    refused_blobs: Refusals<BlobKey>,
    drawn_blobs: Vec<BlobKey>,
    scene_worlds: BTreeMap<Link<World>, StaticWorldHandle>,
    refused_scene_worlds: Refusals<Link<World>>,
    portrait_bg_pages: BTreeMap<Link<Texture>, PageId>,
    refused_backdrops: Refusals<Link<Texture>>,
    particle_pages: BTreeMap<Link<Texture>, PageId>,
    refused_particles: Refusals<Link<Texture>>,
    live_particles: LiveParticleEngine,
    drawn_models: Vec<DrawnModel>,
    /// The skins that particles picked of models without them, for each to be told of once.
    missing_skins: BTreeSet<(Link<Model>, u32)>,
    had_live_particles: bool,
    /// What a dispatch there was no room for should have told its effects.
    untold: Vec<ParticleCue>,
    /// The last frame had no room for the effects of the match.
    lacks_room_for_effects: bool,
    /// The instances whose faces are moved by what they say.
    speaking: Vec<InstanceId>,
    last_anim_program_key: Option<ResidencyKey>,
    /// The program that could not be installed last, and the room there was then.
    last_failed_anim_key: Option<(ResidencyKey, u64)>,
    /// The units the pose program leaves out, which have been told of.
    refused_poses: Vec<RefusedPose>,
    has_overlay: bool,
    has_underlay: bool,
    overlay_page_generation: u64,
    overlay_atlas_generation: u64,
    overlay_glyph_side: u32,
    underlay_glyph_side: u32,
    #[cfg(feature = "snapshot")]
    base_overlay_pages: usize,
    uploaded_overlay_slots: BTreeSet<usize>,
    /// Slots drawn as nothing because the file of their picture is still loading.
    awaited_overlay_slots: BTreeSet<usize>,
    /// Slots drawn as nothing because their picture could not be taken in.
    refused_overlay_slots: Refusals<usize>,
    material_texture_slots: Option<([u8; 32], BTreeSet<usize>)>,
    /// What the panels of the last frame were drawn with, backdrops and particles.
    panel_textures: BTreeSet<Link<Texture>>,
    last_release_watermark: Option<BlobReleaseWatermark>,
    #[cfg(feature = "snapshot")]
    signature: Option<capture::SceneSignature>,
    #[cfg(feature = "snapshot")]
    initial_overlay_fallbacks: u64,
    #[cfg(feature = "snapshot")]
    initial_particle_failures: u64,
}

struct PreparedRender {
    at: Instant,
    prepared: gemdota2_client::PreparedFrame,
    dispatch_outcome: LiveDispatchOutcome,
    #[cfg(feature = "snapshot")]
    offscreen_flags: (bool, bool),
}

/// Thin GPU presenter wrapping pure-CPU `gemdota2_client::Client` and driving `Renderer`.
pub struct Presenter {
    client: Client,
    gpu: Option<GpuTarget>,
    gpu_max_bytes: u64,
    scene: Option<GpuScene>,
    scene_rebuilds: u64,
    scene_rebases: u64,
    overlay_upload_fallbacks: u64,
    particle_upload_failures: u64,
    residency_failures: u64,
    live_particle_spawn_failures: u64,
    live_particle_dropped_spans: u64,
    live_particle_global_wipes: u64,
    anim_program_rebuilds: u64,
    actors_capped: u64,
    faces_refused: u64,
    last_logged_unplanned_templates: u64,
    match_steady_frames: u32,
    /// When all that nothing needs was let go of last, and the failures there had been by then.
    swept_at: Option<Instant>,
    failures_before_sweep: u64,
    incremental_shader_precompile: bool,
    shader_precompile_batch: usize,
    shader_precompiled_at: Option<Instant>,
    shader_precompile_auto: bool,
    post_boot_compile_keys: Vec<String>,
    #[cfg(feature = "snapshot")]
    capture_pool: Option<capture::SharedScenePool>,
    #[cfg(feature = "snapshot")]
    last_capture: Option<capture::LastPresent>,
}

impl Presenter {
    #[must_use]
    pub fn new(session: Match, at: Instant, viewport: [u32; 2]) -> Self {
        Self::from_client(Client::new(session, at, viewport))
    }

    #[must_use]
    pub fn from_client(client: Client) -> Self {
        Self {
            client,
            gpu: None,
            gpu_max_bytes: DEFAULT_GPU_MAX_BYTES,
            scene: None,
            scene_rebuilds: 0,
            scene_rebases: 0,
            overlay_upload_fallbacks: 0,
            particle_upload_failures: 0,
            residency_failures: 0,
            live_particle_spawn_failures: 0,
            live_particle_dropped_spans: 0,
            live_particle_global_wipes: 0,
            anim_program_rebuilds: 0,
            actors_capped: 0,
            faces_refused: 0,
            last_logged_unplanned_templates: 0,
            match_steady_frames: 0,
            swept_at: None,
            failures_before_sweep: 0,
            incremental_shader_precompile: false,
            shader_precompile_batch: DEFAULT_SHADER_PRECOMPILE_BATCH,
            shader_precompiled_at: None,
            shader_precompile_auto: true,
            post_boot_compile_keys: Vec::new(),
            #[cfg(feature = "snapshot")]
            capture_pool: None,
            #[cfg(feature = "snapshot")]
            last_capture: None,
        }
    }

    #[must_use]
    pub fn client(&self) -> &Client {
        &self.client
    }

    pub fn client_mut(&mut self) -> &mut Client {
        &mut self.client
    }

    #[must_use]
    pub fn into_client(self) -> Client {
        self.client
    }

    pub fn set_hydration_cache(&mut self, cache: Arc<gemdota2_client::hydrate::HydrationCache>) {
        self.client.set_hydration_cache(cache);
    }

    /// Enable incremental per-frame boot shader precompilation on subsequent `attach_gpu` /
    /// `attach_render_device` calls so interactive hosts render live `#BootLoadingOverlay`
    /// progress across frames instead of compiling all pipelines synchronously on attach.
    pub fn set_incremental_shader_precompile(&mut self, enabled: bool) {
        self.incremental_shader_precompile = enabled;
    }

    pub fn attach_gpu(
        &mut self,
        device: wgpu::Device,
        queue: wgpu::Queue,
        format: wgpu::TextureFormat,
        size: [u32; 2],
        batching: Batching,
    ) -> Result<(), PresentError> {
        let rd = RenderDevice::new(device, queue);
        self.attach_render_device(rd, format, size, batching)
    }

    /// Attach a shared `RenderDevice` (reusing compiled shaders, layouts, samplers,
    /// pipelines, and immutable GPU texture views) for presentation.
    pub fn attach_render_device(
        &mut self,
        render_device: RenderDevice,
        format: wgpu::TextureFormat,
        size: [u32; 2],
        batching: Batching,
    ) -> Result<(), PresentError> {
        let clamped = [size[0].max(1), size[1].max(1)];
        let page_format = from_wgpu_format(format)?;
        self.client.resize(clamped);
        let replacing_gpu = self.gpu.is_some();
        let warm = if self.incremental_shader_precompile {
            render_device.precompile_progress()
        } else {
            render_device.precompile_all(page_format)
        };
        self.gpu = Some(GpuTarget {
            render_device,
            format: page_format,
            size: clamped,
            batching,
        });
        self.scene = None;
        self.match_steady_frames = 0;
        self.shader_precompile_batch = DEFAULT_SHADER_PRECOMPILE_BATCH;
        self.shader_precompiled_at = None;
        self.shader_precompile_auto = true;
        self.client.set_gpu_upload_barrier(true);
        self.client
            .set_shader_warm_progress(warm.compiled, warm.total);
        if replacing_gpu {
            let at = self.client.last_instant();
            self.client.readmit_released_buckets(at);
        }
        Ok(())
    }

    /// Current boot-time shader precompilation progress `(compiled, total)`, if a GPU is attached.
    #[must_use]
    pub fn shader_warm_progress(&self) -> Option<ShaderWarmProgress> {
        self.client
            .shader_warm_progress()
            .map(|(compiled, total)| ShaderWarmProgress { compiled, total })
    }

    /// Whether boot-time shader precompilation has completed (or no GPU is attached).
    #[must_use]
    pub fn shaders_ready(&self) -> bool {
        self.client.shaders_ready()
    }

    /// Diagnostic labels of any pipelines lazily compiled after boot precompilation completed.
    #[must_use]
    pub fn post_boot_compile_keys(&self) -> &[String] {
        &self.post_boot_compile_keys
    }

    /// Compile up to `max_steps` boot shader/pipeline steps immediately and sync progress to UI.
    pub fn precompile_shaders_step(&mut self, max_steps: usize) -> ShaderWarmProgress {
        let Some(gpu) = &self.gpu else {
            return ShaderWarmProgress::default();
        };
        let progress = gpu.render_device.precompile_step(gpu.format, max_steps);
        self.client
            .set_shader_warm_progress(progress.compiled, progress.total);
        progress
    }

    /// Compile all remaining boot shader/pipeline steps immediately and mark shaders ready.
    pub fn precompile_all_shaders(&mut self) -> ShaderWarmProgress {
        let Some(gpu) = &self.gpu else {
            return ShaderWarmProgress::default();
        };
        let progress = gpu.render_device.precompile_all(gpu.format);
        self.shader_precompile_auto = true;
        self.client
            .set_shader_warm_progress(progress.compiled, progress.total);
        progress
    }

    #[cfg(feature = "snapshot")]
    pub(crate) fn set_shader_warm_progress_for_capture(&mut self, compiled: u32, total: u32) {
        if let Some(gpu) = &self.gpu {
            // Ensure overlay + composite pipelines exist so the loading overlay renders cleanly.
            let _ = gpu.render_device.precompile_step(gpu.format, 2);
        }
        self.shader_precompile_auto = false;
        self.client.set_shader_warm_progress(compiled, total);
    }

    fn step_boot_shader_precompile(&mut self, at: Instant) {
        if !self.shader_precompile_auto
            || self.client.shaders_ready()
            || self.client.boot_error().is_some()
        {
            return;
        }
        let Some(gpu) = &self.gpu else {
            return;
        };
        let cur = gpu.render_device.precompile_progress();
        // On frame 1 (0 compiled), compile only Overlay + Composite (2 steps) so the loading
        // screen paints immediately without stalling.
        let slice = if cur.compiled == 0 {
            2
        } else {
            if let Some(last) = self.shader_precompiled_at {
                let frame = at.since(last).unwrap_or(SMOOTH_LOADING_FRAME);
                self.shader_precompile_batch =
                    next_shader_batch(self.shader_precompile_batch, frame);
            }
            self.shader_precompiled_at = Some(at);
            self.shader_precompile_batch
        };
        let next = gpu.render_device.precompile_step(gpu.format, slice);
        self.client
            .set_shader_warm_progress(next.compiled, next.total);
    }

    #[cfg(feature = "snapshot")]
    pub(crate) fn set_capture_pool(&mut self, pool: Option<capture::SharedScenePool>) {
        self.capture_pool = pool;
    }

    #[cfg(feature = "snapshot")]
    pub(crate) fn return_cached_scene(&mut self) {
        if let Some(pool) = &self.capture_pool
            && let Some(scene) = self.scene.take()
            && let Some(sig) = scene.signature.clone()
        {
            pool.with_mut(|guard| guard.put_scene(sig, scene));
        }
    }

    // --- Narrow explicit host-safe forwarding methods (no Deref to Client) ---

    #[must_use]
    pub fn phase(&self) -> Phase {
        self.client.phase()
    }

    #[must_use]
    pub fn viewport(&self) -> [u32; 2] {
        self.client.viewport()
    }

    #[must_use]
    pub fn session(&self) -> &Match {
        self.client.session()
    }

    #[must_use]
    pub fn match_snapshot(&self, at: Instant) -> MatchSnapshot<'_> {
        self.client.match_snapshot(at)
    }

    #[must_use]
    pub fn transport_status(&self, at: Instant) -> Option<TransportStatus> {
        self.client.transport_status(at)
    }

    pub fn input(&mut self, at: Instant, input: Input) -> Result<(), PresentError> {
        Ok(self.client.input(at, input)?)
    }

    pub fn on_server_frame(&mut self, at: Instant, frame: &[u8]) -> Result<(), PresentError> {
        Ok(self.client.on_server_frame(at, frame)?)
    }

    pub fn on_server_msg(
        &mut self,
        at: Instant,
        msg: dotaoss_proto::ServerMsg,
    ) -> Result<(), PresentError> {
        Ok(self.client.on_server_msg(at, msg)?)
    }

    pub fn next_outgoing_frame(&mut self) -> Result<Option<Vec<u8>>, MatchError> {
        self.client.next_outgoing_frame()
    }

    pub fn send_all<E>(
        &mut self,
        write: impl FnMut(&dotaoss_proto::ClientMsg) -> Result<(), E>,
    ) -> Result<(), E> {
        self.client.send_all(write)
    }

    pub fn mount_pack(&mut self, at: Instant, pack: Arc<Pack>) -> Result<AssetEpoch, PresentError> {
        Ok(self.client.mount_pack(at, pack)?)
    }

    pub fn feed_all_shards(
        &mut self,
        at: Instant,
        pack: Arc<Pack>,
        load_shard: impl FnMut(&Pack, Request) -> Result<Completion, gemdota2_assets::Error>,
    ) -> Result<AssetEpoch, PresentError> {
        Ok(feed_all_shards(&mut self.client, at, pack, load_shard)?)
    }

    pub fn on_pack_ready(
        &mut self,
        at: Instant,
        completion: Completion,
    ) -> Result<(), PresentError> {
        Ok(self.client.on_pack_ready(at, completion)?)
    }

    pub fn on_pack_failed(
        &mut self,
        at: Instant,
        request: Request,
        rejected: bool,
    ) -> Result<(), PresentError> {
        Ok(self.client.on_pack_failed(at, request, rejected)?)
    }

    pub fn hydrate_pack(&mut self, at: Instant) {
        self.client.hydrate_pack(at);
    }

    /// Pending pack shard requests required by the current phase, UI, audio, active map, and
    /// observed/inspected hero/unit templates (on-demand residency).
    #[must_use]
    pub fn desired_shard_requests(&self) -> Vec<Request> {
        self.client.desired_shard_requests()
    }

    /// Pending `(blocking, prefetch)` shard requests for prioritized host scheduling.
    #[must_use]
    pub fn desired_shard_requests_prioritized(&self) -> (Vec<Request>, Vec<Request>) {
        self.client.desired_shard_requests_prioritized()
    }

    /// Lightweight fingerprint for hosts to skip polling desired pack jobs on idle frames.
    #[must_use]
    pub fn pack_work_signature(&self) -> u64 {
        self.client.pack_work_signature()
    }

    /// Drain evicted bucket IDs so hosts reset them in `Loader::mark_evicted`.
    pub fn take_evicted_buckets(&mut self) -> Vec<gemdota2_assets::BucketId> {
        self.client.take_evicted_buckets()
    }

    /// Drain bucket IDs whose CPU blobs were released so native hosts drop cached copies.
    pub fn take_released_blob_buckets(&mut self) -> Vec<gemdota2_assets::BucketId> {
        self.client.take_released_blob_buckets()
    }

    #[must_use]
    pub fn transition_state(&self) -> TransitionState {
        self.client.transition_state()
    }

    #[must_use]
    pub fn screen_ready(&self) -> ScreenReadiness {
        self.client.screen_ready()
    }

    #[must_use]
    pub fn is_screen_ready(&self) -> bool {
        self.client.is_screen_ready()
    }

    #[must_use]
    pub fn wants_cursor_confine(&self) -> bool {
        self.client.wants_cursor_confine()
    }

    #[must_use]
    pub fn boot_error(&self) -> Option<&str> {
        self.client.boot_error()
    }

    #[must_use]
    pub fn last_load_error(&self) -> Option<&str> {
        self.client.last_load_error()
    }

    #[must_use]
    pub fn unplanned_reactive_templates(&self) -> u64 {
        self.client.unplanned_reactive_templates()
    }

    #[must_use]
    pub fn world_group_count(&self) -> usize {
        self.scene
            .as_ref()
            .map_or(0, |s| s.renderer.world_group_count())
    }

    /// Install a `Match::recording` session parsed off the event thread.
    pub fn install_recording_session(&mut self, at: Instant, session: Match) {
        self.client.install_recording_session(at, session);
    }

    #[must_use]
    pub fn has_settings_mounted(&self) -> bool {
        self.client.has_settings_mounted()
    }

    #[must_use]
    pub fn has_hud_mounted(&self) -> bool {
        self.client.has_hud_mounted()
    }

    #[must_use]
    pub fn pack_census(&self) -> Option<Census> {
        self.client.pack_census()
    }

    #[must_use]
    pub fn mount_stats(&self) -> MountStats {
        self.client.mount_stats()
    }

    pub fn select_keymap(&mut self, template: &str) -> Result<(), PresentError> {
        Ok(self.client.select_keymap(template)?)
    }

    pub fn mount_keys(&mut self, keys: Keys) {
        self.client.mount_keys(keys);
    }

    pub fn mount_terrain(&mut self, terrain: TerrainGrid) {
        self.client.mount_terrain(terrain);
    }

    pub fn set_ally_click(&mut self, policy: AllyClick) {
        self.client.set_ally_click(policy);
    }

    pub fn center_on_hero(&mut self, at: Instant) {
        self.client.center_on_hero(at);
    }

    pub fn focus_point(&mut self, at: Instant, pos: dotaoss_proto::Vec2) {
        self.client.focus_point(at, pos);
    }

    /// Jump a recording to `second` of its match and keep the camera on the hero of `seat`,
    /// like a spectator who seeks there and follows that player.
    pub fn watch_player(
        &mut self,
        at: Instant,
        seat: dotaoss_proto::SlotId,
        second: u32,
    ) -> Result<(), PresentError> {
        let app = self.client.session().app();
        let rate = app.rate().ok_or(PresentError::NoMatch)?;
        let tick = Tick::new(second.saturating_mul(u32::from(rate.per_second())));
        self.input(at, Input::Transport(Control::Seek(tick)))?;
        self.input(at, Input::Focus(Some(seat)))?;
        self.camera_mut().set_follow(at, true, None);
        Ok(())
    }

    pub fn on_wheel(&mut self, at: Instant, steps: i32) {
        self.client.on_wheel(at, steps);
    }

    pub fn on_pointer(
        &mut self,
        at: Instant,
        source: Pointer,
        gesture: Gesture,
        pixel: [u32; 2],
        shift: bool,
    ) -> Result<Option<Hover>, PresentError> {
        Ok(self.client.on_pointer(at, source, gesture, pixel, shift)?)
    }

    pub fn on_key(
        &mut self,
        at: Instant,
        code: &str,
        modifiers: Modifiers,
        down: bool,
        repeat: bool,
    ) -> Result<bool, PresentError> {
        Ok(self.client.on_key(at, code, modifiers, down, repeat)?)
    }

    #[must_use]
    pub fn camera(&self) -> &CameraRig {
        self.client.camera()
    }

    pub fn camera_mut(&mut self) -> &mut CameraRig {
        self.client.camera_mut()
    }

    /// Keep the sound device going through the frame that begins now, however long it takes.
    pub fn forecast_audio(&mut self) -> Result<(), PresentError> {
        Ok(self.client.forecast_audio()?)
    }

    pub fn supervisor_mut(&mut self) -> &mut DeviceSupervisor {
        self.client.supervisor_mut()
    }

    pub fn mount_audio(&mut self, routing: Arc<Routing>, media: Media, soundtrack: Soundtrack) {
        self.client.mount_audio(routing, media, soundtrack);
    }

    #[must_use]
    pub fn audio_perspective(&self) -> Option<AudioPerspective> {
        self.client.audio_perspective()
    }

    #[must_use]
    pub fn audio_epoch(&self) -> Option<AudioEpoch> {
        self.client.audio_epoch()
    }

    #[must_use]
    pub fn audio_pending_commands(&self) -> usize {
        self.client.audio_pending_commands()
    }

    #[must_use]
    pub fn audio_frames_produced(&self) -> u64 {
        self.client.audio_frames_produced()
    }

    #[must_use]
    pub fn audio_commands_drained(&self) -> u64 {
        self.client.audio_commands_drained()
    }

    #[must_use]
    pub fn audio_commit_errors(&self) -> u64 {
        self.client.audio_commit_errors()
    }

    #[must_use]
    pub fn audio_counts(&self) -> gemdota2_audio::Counts {
        self.client.audio_counts()
    }

    #[must_use]
    pub fn audio_waiting_clips(&self) -> usize {
        self.client.audio_waiting_clips()
    }

    #[must_use]
    pub fn audio_errors(&self) -> u64 {
        self.client.audio_errors()
    }

    pub fn mount_hud(
        &mut self,
        hud: MatchHud,
        image_paths: Vec<String>,
        regions: BTreeMap<String, PaintRegion>,
    ) -> Result<(), PresentError> {
        Ok(self.client.mount_hud(hud, image_paths, regions)?)
    }

    pub fn mount_selection(
        &mut self,
        screen: SelectionScreen,
        regions: BTreeMap<String, PaintRegion>,
    ) -> Result<(), PresentError> {
        Ok(self.client.mount_selection(screen, regions)?)
    }

    pub fn register_overlay_page(&mut self, page: OwnedPage) -> OverlayPageId {
        self.client.register_overlay_page(page)
    }

    pub fn mount_overlay_pages(&mut self, pages: Vec<OwnedPage>) -> Vec<OverlayPageId> {
        self.client.mount_overlay_pages(pages)
    }

    #[must_use]
    pub fn hud_ui(&self) -> Option<&gemdota2_ui::Ui> {
        self.client.hud_ui()
    }

    #[must_use]
    pub fn active_ui(&self) -> Option<&gemdota2_ui::Ui> {
        self.client.active_ui()
    }

    #[must_use]
    pub fn is_presenting_match_hud(&self) -> bool {
        self.client.is_presenting_match_hud()
    }

    #[must_use]
    pub fn base_ui(&self) -> Option<&gemdota2_ui::Ui> {
        self.client.base_ui()
    }

    #[must_use]
    pub fn fading_ui(&self) -> Option<&gemdota2_ui::Ui> {
        self.client.fading_ui()
    }

    #[must_use]
    pub fn active_texture_links(&self) -> &[Link<Texture>] {
        self.client.active_texture_links()
    }

    #[must_use]
    pub fn active_image_paths(&self) -> &[String] {
        self.client.active_image_paths()
    }

    #[must_use]
    pub fn hud_texture_links(&self) -> &[Link<Texture>] {
        self.client.hud_texture_links()
    }

    #[must_use]
    pub fn world_overlay_quad_count(&self) -> usize {
        self.client
            .world_overlay_publication()
            .map_or(0, |p| p.length as usize)
    }

    #[must_use]
    pub fn active_selection_effect_count(&self) -> usize {
        self.client.active_selection_effect_count()
    }

    #[must_use]
    pub fn active_projectile_effect_count(&self) -> usize {
        self.client.active_projectile_effect_count()
    }

    #[must_use]
    pub fn hud_image_paths(&self) -> &[String] {
        self.client.hud_image_paths()
    }

    pub fn set_menu_capabilities(&mut self, caps: MenuCapabilities) {
        self.client.set_menu_capabilities(caps);
    }

    pub fn set_supported_present_modes(&mut self, can_quit: bool, modes: &[wgpu::PresentMode]) {
        let supported_present_modes = modes
            .iter()
            .filter_map(|&m| present_mode_from_wgpu(m))
            .collect();
        let prev = self.client.menu_capabilities().clone();
        self.client.set_menu_capabilities(MenuCapabilities {
            can_quit,
            can_open_local_recordings: prev.can_open_local_recordings,
            local_server_address: prev.local_server_address,
            supported_present_modes,
        });
    }

    pub fn set_present_mode_setting(&mut self, mode: PresentModeSetting) -> bool {
        self.client.set_present_mode_setting(mode)
    }

    #[must_use]
    pub fn present_mode_setting(&self) -> PresentModeSetting {
        self.client.present_mode_setting()
    }

    pub fn set_connect_target(&mut self, address: String, name: String) {
        self.client.set_connect_target(address, name);
    }

    pub fn set_local_recordings(&mut self, recordings: impl Into<LocalRecordings>) {
        self.client.set_local_recordings(recordings);
    }

    pub fn set_recording_perspective(&mut self, perspective: gemdota2_engine::api::Perspective) {
        self.client.set_recording_perspective(perspective);
    }

    pub fn set_dashboard_view(&mut self, view: DashboardView) {
        self.client.set_dashboard_view(view);
    }

    /// Whether a recording may take the place of what is on. If not, the menu or the HUD tells why.
    pub fn admits_recording(&mut self) -> bool {
        self.client.admits_recording()
    }

    /// Through whose eyes the menu opens recordings.
    #[must_use]
    pub fn recording_perspective(&self) -> gemdota2_engine::api::Perspective {
        self.client.recording_perspective()
    }

    pub fn report_connection_error(&mut self, reason: String) {
        self.client.report_connection_error(reason);
    }

    pub fn report_host_error(&mut self, reason: String) {
        self.client.report_host_error(reason);
    }

    pub fn reset_network(&mut self, at: Instant) {
        self.client.reset_network(at);
    }

    pub fn launch_demo(
        &mut self,
        at: Instant,
        hero: dotaoss_proto::HeroId,
    ) -> Result<(), PresentError> {
        Ok(self.client.launch_demo(at, hero)?)
    }

    pub fn launch_practice(
        &mut self,
        at: Instant,
        hero: dotaoss_proto::HeroId,
    ) -> Result<(), PresentError> {
        Ok(self.client.launch_practice(at, hero)?)
    }

    pub fn launch_all_pick_5v5(
        &mut self,
        at: Instant,
        heroes: [dotaoss_proto::HeroId; 10],
    ) -> Result<(), PresentError> {
        Ok(self.client.launch_all_pick_5v5(at, heroes)?)
    }

    pub fn on_transport_closed(&mut self, reason: Option<String>) {
        self.client.on_transport_closed(reason);
    }

    pub fn on_link_lost(&mut self, at: Instant) {
        self.client.on_link_lost(at);
    }

    #[must_use]
    pub fn is_link_lost(&self) -> bool {
        self.client.is_link_lost()
    }

    pub fn dial_again(&mut self, at: Instant) -> Result<(), PresentError> {
        Ok(self.client.dial_again(at)?)
    }

    /// Go on with the services and the profiles that were kept, unless the text is damaged.
    pub fn restore_accounts(&mut self, text: &str) -> bool {
        self.client.restore_accounts(text)
    }

    /// Whether the player is choosing an avatar.
    #[must_use]
    pub fn wants_avatar(&self) -> bool {
        self.client.wants_avatar()
    }

    /// Take the picture that the player chose for an avatar.
    pub fn on_avatar_chosen(&mut self, bytes: &[u8]) {
        self.client.on_avatar_chosen(bytes);
    }

    /// Tell the player that this host cannot reach the service that was asked for something.
    pub fn on_service_unreachable(&mut self) {
        self.client.on_service_unreachable();
    }

    /// How the host reads its local time.
    pub fn set_local_clock(&mut self, clock: fn() -> gemdota2_ui::LocalMoment) {
        self.client.set_local_clock(clock);
    }

    pub fn restore_seat(&mut self, seat: HeldSeat) {
        self.client.restore_seat(seat);
    }

    pub fn open_recording(
        &mut self,
        at: Instant,
        bytes: Vec<u8>,
        perspective: gemdota2_engine::api::Perspective,
    ) -> Result<(), PresentError> {
        Ok(self.client.open_recording(at, bytes, perspective)?)
    }

    pub fn set_dashboard_popup_blur(&mut self, blurred: bool) -> Result<(), PresentError> {
        Ok(self.client.set_dashboard_popup_blur(blurred)?)
    }

    pub fn open_settings(&mut self, open: bool) {
        self.client.open_settings(open);
    }

    #[must_use]
    pub fn settings_open(&self) -> bool {
        self.client.settings_open()
    }

    #[must_use]
    pub fn settings_pending_images(&self) -> usize {
        self.client.settings_pending_images()
    }

    pub fn toggle_shop(&mut self, at: Instant) -> Result<bool, PresentError> {
        Ok(self.client.toggle_shop(at)?)
    }

    #[must_use]
    pub fn shop_open(&self) -> bool {
        self.client.shop_open()
    }

    pub fn select_settings_section(&mut self, section_id: &str) -> Result<bool, PresentError> {
        Ok(self.client.select_settings_section(section_id)?)
    }

    pub fn reset_hotkeys(&mut self) -> Result<(), PresentError> {
        Ok(self.client.reset_hotkeys()?)
    }

    #[must_use]
    pub fn audio_gains(&self) -> AudioGains {
        self.client.audio_gains()
    }

    pub fn set_audio_gains(&mut self, gains: AudioGains) {
        self.client.set_audio_gains(gains);
    }

    pub fn drain_host_commands(&mut self) -> Vec<HostCommand> {
        self.client.drain_host_commands()
    }

    /// How many pixels wide and high a cursor is on a display that has `density` of them for each of
    /// a usual one.
    #[must_use]
    pub fn cursor_side(&self, density: f64) -> u16 {
        self.client.cursor_side(density)
    }

    /// The picture of a cursor that the host was told to show, with so many pixels a side.
    #[must_use]
    pub fn cursor_image(&self, kind: CursorKind, side: u16) -> Option<CursorImage> {
        self.client.cursor_image(kind, side)
    }

    #[must_use]
    pub fn scores_open(&self) -> bool {
        self.client.scores_open()
    }

    #[must_use]
    pub fn actor_rig_count(&self) -> usize {
        self.client.actor_rig_count()
    }

    #[must_use]
    pub fn actor_pose_count(&self) -> usize {
        self.client.actor_pose_count()
    }

    #[must_use]
    pub fn has_gpu_actor_model(
        &self,
        model: gemdota2_assets::Link<gemdota2_assets::Model>,
        skin: u16,
    ) -> bool {
        self.scene
            .as_ref()
            .is_some_and(|scene| scene.actor_models.contains_key(&(model, skin)))
    }

    #[must_use]
    pub fn live_particle_spawn_failures(&self) -> u64 {
        self.live_particle_spawn_failures
    }

    #[must_use]
    pub fn live_particle_dropped_spans(&self) -> u64 {
        self.live_particle_dropped_spans
    }

    #[must_use]
    pub fn live_particle_global_wipes(&self) -> u64 {
        self.live_particle_global_wipes
    }

    #[must_use]
    pub fn gpu_resident_bytes(&self) -> u64 {
        self.scene
            .as_ref()
            .map_or(0, |s| s.renderer.resident_bytes())
    }

    #[must_use]
    pub fn gpu_resident_remaining_bytes(&self) -> u64 {
        self.scene.as_ref().map_or(self.gpu_max_bytes, |s| {
            s.renderer.resident_remaining_bytes()
        })
    }

    #[must_use]
    pub fn gpu_vertex_used_bytes(&self) -> u64 {
        self.scene
            .as_ref()
            .map_or(0, |s| s.renderer.vertex_used_bytes())
    }

    #[must_use]
    pub fn gpu_index_used_bytes(&self) -> u64 {
        self.scene
            .as_ref()
            .map_or(0, |s| s.renderer.index_used_bytes())
    }

    #[must_use]
    pub fn gpu_world_vertex_used_bytes(&self) -> u64 {
        self.scene
            .as_ref()
            .map_or(0, |s| s.renderer.world_vertex_used_bytes())
    }

    #[must_use]
    pub fn gpu_world_index_used_bytes(&self) -> u64 {
        self.scene
            .as_ref()
            .map_or(0, |s| s.renderer.world_index_used_bytes())
    }

    #[must_use]
    pub fn gpu_slot_count(&self) -> u32 {
        self.scene.as_ref().map_or(0, |s| s.renderer.slot_count())
    }

    #[must_use]
    pub fn gpu_actor_slot_count(&self) -> u32 {
        self.scene
            .as_ref()
            .map_or(0, |s| s.renderer.actor_slot_count())
    }

    #[must_use]
    pub fn gpu_skinned_vertex_used_bytes(&self) -> u64 {
        self.scene
            .as_ref()
            .map_or(0, |s| s.renderer.skinned_vertex_used_bytes())
    }

    #[must_use]
    pub fn gpu_vertex_remaining_bytes(&self) -> u64 {
        self.scene
            .as_ref()
            .map_or(gemdota2_draw::PORTABLE_MAX_BUFFER_BYTES, |s| {
                s.renderer.vertex_remaining_bytes()
            })
    }

    #[must_use]
    pub fn gpu_max_buffer_bytes(&self) -> u64 {
        self.scene.as_ref().map_or(0, |s| {
            s.renderer
                .max_buffer_bytes()
                .max(s.live_particles.max_buffer_bytes())
        })
    }

    #[must_use]
    pub fn gpu_max_storage_binding_bytes(&self) -> u64 {
        self.scene.as_ref().map_or(0, |s| {
            s.renderer
                .max_storage_binding_bytes()
                .max(s.live_particles.max_buffer_bytes())
        })
    }

    #[must_use]
    pub fn particle_eval_pipeline_compiles(&self) -> u64 {
        self.gpu
            .as_ref()
            .map_or(0, |g| g.render_device.particle_eval_pipeline_compiles())
    }

    #[must_use]
    pub fn pipeline_compiles(&self) -> u64 {
        self.gpu
            .as_ref()
            .map_or(0, |g| g.render_device.pipeline_compiles())
    }

    #[must_use]
    pub fn anim_program_rebuild_count(&self) -> u64 {
        self.anim_program_rebuilds
    }

    #[cfg(feature = "snapshot")]
    #[must_use]
    pub fn actor_pose_palette(&self, id: dotaoss_proto::EntityId) -> Option<Vec<Bone>> {
        self.client.actor_pose_palette(id)
    }

    #[cfg(feature = "snapshot")]
    #[must_use]
    pub fn drawn_instance_slot(&self, key: gemdota2_engine::api::InstanceKey) -> Option<u32> {
        let scene = self.scene.as_ref()?;
        let id = scene.projection.instance_id_for_part(false, key, 0)?;
        scene.renderer.instance_slot(id)
    }

    /// The status effects that the bodies of units are painted by.
    #[cfg(feature = "snapshot")]
    #[must_use]
    pub fn paints(&self) -> BTreeMap<InstanceKey, &str> {
        let paints = self.scene.iter();
        let paints = paints.flat_map(|scene| scene.find_paints(&self.client));
        paints.map(|(unit, effect, ..)| (unit, effect)).collect()
    }

    #[cfg(feature = "snapshot")]
    #[must_use]
    pub fn last_frame_digest(&self) -> Option<FrameDigest> {
        self.client.last_frame_digest()
    }

    pub fn step_headless(&mut self, at: Instant) -> Result<(), PresentError> {
        Ok(self.client.step_headless(at)?)
    }

    #[cfg(feature = "snapshot")]
    #[must_use]
    pub fn world_view(&self, at: Instant) -> Option<dotaoss_proto::WorldView> {
        self.client.world_view(at)
    }

    /// Non-destructively resize viewport targets and UI layouts in place without
    /// rebuilding the 3D scene or re-hydrating Panorama.
    pub fn resize(&mut self, size: [u32; 2]) -> Result<(), PresentError> {
        let clamped = [size[0].max(1), size[1].max(1)];
        self.client.resize(clamped);
        if let Some(gpu) = &mut self.gpu {
            gpu.size = clamped;
        }
        if let Some(scene) = &mut self.scene
            && scene.size != clamped
        {
            scene.renderer.resize(clamped)?;
            scene.size = clamped;
        }
        Ok(())
    }

    pub fn set_display_fullscreen(&mut self, fullscreen: bool) {
        self.client.set_display_fullscreen(fullscreen);
    }

    /// Route one platform-neutral host event, intercepting `Resize` for in-place GPU target resize.
    pub fn on_event(
        &mut self,
        at: Instant,
        event: HostEvent<'_>,
    ) -> Result<Option<Hover>, PresentError> {
        if let HostEvent::Resize { size } = event {
            self.resize(size)?;
            return Ok(None);
        }
        Ok(self.client.on_event(at, event)?)
    }

    /// How many bytes the world, models and pictures may take on the GPU from now on.
    pub fn set_gpu_max_bytes(&mut self, max_bytes: u64) {
        self.gpu_max_bytes = max_bytes;
        if let Some(scene) = &mut self.scene {
            scene.renderer.set_max_bytes(max_bytes);
        }
    }

    #[must_use]
    pub fn scene_rebuild_count(&self) -> u64 {
        self.scene_rebuilds
    }

    #[must_use]
    pub fn resident_model_count(&self) -> usize {
        self.scene
            .as_ref()
            .map_or(0, |s| s.renderer.resident_model_count())
    }

    #[must_use]
    pub fn resident_blob_count(&self) -> usize {
        self.scene.as_ref().map_or(0, |s| s.blob_models.len())
    }

    #[must_use]
    pub fn available_budget(&self) -> Option<ResidencyBudget> {
        self.scene.as_ref().map(|s| s.renderer.available_budget())
    }

    #[must_use]
    pub fn residency_failures(&self) -> u64 {
        self.residency_failures
    }

    #[must_use]
    pub fn last_world_upload_stats(&self) -> Option<WorldUploadStats> {
        self.scene.as_ref().and_then(|s| s.last_world_stats)
    }

    #[must_use]
    pub fn scene_rebase_count(&self) -> u64 {
        self.scene_rebases
    }

    #[must_use]
    pub fn overlay_upload_fallbacks(&self) -> u64 {
        self.overlay_upload_fallbacks
    }

    #[must_use]
    pub fn clamped_frames(&self) -> u64 {
        self.client.clamped_frames()
    }

    #[must_use]
    pub fn complex_clips(&self) -> u32 {
        self.client.complex_clips()
    }

    #[must_use]
    pub fn complex_clip_fallbacks(&self) -> u64 {
        self.client.complex_clip_fallbacks()
    }

    #[must_use]
    pub fn active_glyph_atlas_stats(&self) -> Option<(gemdota2_engine::api::GlyphAtlasStats, u64)> {
        self.client.active_glyph_atlas_stats()
    }

    #[must_use]
    pub fn rejoin_key(&self) -> Option<dotaoss_proto::SeatKey> {
        self.client.rejoin_key()
    }

    #[must_use]
    pub fn particle_upload_failures(&self) -> u64 {
        self.particle_upload_failures
    }

    #[must_use]
    pub fn actors_capped(&self) -> u64 {
        self.actors_capped
    }

    /// How many times a face did not fit the model on screen and was left at rest.
    #[must_use]
    pub fn faces_refused(&self) -> u64 {
        self.faces_refused
    }

    /// The units that stand still now because their poses were refused.
    #[must_use]
    pub fn refused_poses(&self) -> &[RefusedPose] {
        let scene = self.scene.as_ref();
        scene.map_or(&[], |scene| scene.refused_poses.as_slice())
    }

    /// Whether the body of a unit is drawn at all, and whether its animations move it.
    #[cfg(feature = "snapshot")]
    #[must_use]
    pub fn body_of(&self, unit: InstanceKey) -> [bool; 2] {
        let scene = self.scene.as_ref();
        let body = scene.and_then(|scene| {
            let id = scene.projection.instance_id_for_part(false, unit, 0)?;
            Some((scene, id))
        });
        body.map_or([false; 2], |(scene, id)| {
            [true, scene.renderer.is_animated(id)]
        })
    }

    /// The trees of the world as it is drawn now.
    #[must_use]
    pub fn shown_forest(&self) -> Option<&Forest> {
        self.scene.as_ref().map(|scene| scene.forest.shown())
    }

    /// How many drawn bodies, wearables and portraits have their faces moved by a line.
    #[must_use]
    pub fn speaking(&self) -> usize {
        self.scene.as_ref().map_or(0, |scene| scene.speaking.len())
    }

    #[must_use]
    pub fn particle_pipeline_compiles(&self) -> u64 {
        self.scene
            .as_ref()
            .map_or(0, |s| s.renderer.particle_pipeline_compiles())
    }

    #[must_use]
    pub fn overlay_page_count(&self) -> usize {
        self.scene
            .as_ref()
            .map_or(0, |s| s.renderer.overlay_page_count())
    }

    #[must_use]
    pub fn world_page_count(&self) -> usize {
        self.scene
            .as_ref()
            .map_or(0, |s| s.renderer.world_page_count())
    }

    /// How many of them hold a picture that effects draw.
    #[cfg(feature = "snapshot")]
    #[must_use]
    pub fn effect_page_count(&self) -> usize {
        self.scene.as_ref().map_or(0, |s| s.particle_pages.len())
    }

    /// Read back GPU pixels, depth, draws, palettes, and particles for the last rendered frame.
    #[cfg(feature = "snapshot")]
    pub async fn snapshot(
        &self,
        output: &wgpu::Texture,
    ) -> Result<gemdota2_render::snapshot::Snapshot, PresentError> {
        let scene = self
            .scene
            .as_ref()
            .ok_or_else(|| PresentError::Capture("no active GPU scene".into()))?;
        scene
            .renderer
            .snapshot(output)
            .await
            .map_err(PresentError::Render)
    }

    /// Metadata recorded during the most recent `present()` call.
    #[cfg(feature = "snapshot")]
    #[must_use]
    pub fn last_capture_meta(&self) -> Option<&capture::LastPresent> {
        self.last_capture.as_ref()
    }

    /// Run the pure-CPU prefix of `present` (`advance_frame` + `sync_scene_state`).
    #[cfg(feature = "snapshot")]
    pub fn prepare_cpu_frame(&mut self, at: Instant) -> Result<Option<FrameHeader>, PresentError> {
        self.client.advance_frame(at)?;
        Ok(self.client.sync_scene_state(at)?)
    }

    /// Advance the pure-CPU client, rebuild GPU residency only when `scene_revision` or `epoch`
    /// changes, consume the canonical `DrawFrame`, and render one frame into `output`.
    pub fn present(
        &mut self,
        at: Instant,
        output: &wgpu::TextureView,
    ) -> Result<Option<FrameStats>, PresentError> {
        self.step_boot_shader_precompile(at);
        self.client.advance_frame(at)?;
        if self.gpu.is_none() {
            if self.client.sync_scene_state(at)?.is_some() {
                let _ = self.client.build_draw_frame(at)?;
            }
            return Ok(None);
        }

        let Some(cut) = self.client.sync_scene_state(at)? else {
            return Ok(None);
        };
        self.present_with_cut(at, cut, output)
    }

    /// Advance and prepare the entire frame BEFORE acquiring a swapchain texture from `surface`,
    /// so empty, idle, or errored frames never acquire or present a swapchain image on Vulkan or WebGPU.
    pub fn present_to_surface(
        &mut self,
        at: Instant,
        surface: &gpu::SurfaceState<'_>,
    ) -> Result<bool, PresentError> {
        self.step_boot_shader_precompile(at);
        self.client.advance_frame(at)?;
        if self.gpu.is_none() {
            if self.client.sync_scene_state(at)?.is_some() {
                let _ = self.client.build_draw_frame(at)?;
            }
            return Ok(false);
        }
        let Some(cut) = self.client.sync_scene_state(at)? else {
            return Ok(false);
        };
        let Some(ready) = self.prepare_cut_for_render(at, cut)? else {
            return Ok(false);
        };
        let mut rendered_stats = None;
        let presented = surface.present_with(|view| {
            let stats = self.finish_prepared_render(&ready, view)?;
            rendered_stats = Some(stats);
            Ok::<bool, PresentError>(true)
        })?;
        if let Some(stats) = rendered_stats {
            self.finalize_after_render(ready, stats);
        }
        Ok(presented)
    }

    fn build_initial_scene(&mut self, cut: FrameHeader) -> Result<GpuScene, PresentError> {
        let gpu = self
            .gpu
            .as_ref()
            .ok_or_else(|| PresentError::Capture("missing GPU target".into()))?;
        #[cfg(feature = "snapshot")]
        let cached_sig = if let Some(pool) = &self.capture_pool {
            let sig = capture::SceneSignature::from_client(gpu.format, gpu.batching, &self.client);
            if let Some(mut cached) = pool.with_mut(|g| g.take_scene(&sig)).flatten() {
                cached.renderer.reset_for_capture(
                    Epoch::new(cut.epoch),
                    cut.sequence,
                    gpu.size,
                    cached.base_overlay_pages,
                )?;
                cached
                    .projection
                    .rebase(Epoch::new(cut.epoch), cut.sequence);
                cached.epoch = cut.epoch;
                cached.last_sequence = None;
                cached.size = gpu.size;
                cached.live_particles.reset();
                cached.untold.clear();
                cached.had_live_particles = false;
                cached.last_anim_program_key = None;
                cached.last_failed_anim_key = None;
                cached
                    .uploaded_overlay_slots
                    .retain(|&idx| idx < cached.base_overlay_pages);
                cached.last_synced_revision = self.client.scene_revision();
                cached.last_synced_assets = self
                    .client
                    .session()
                    .app()
                    .assets()
                    .map_or(0, |a| a.census().ready + a.census().missing);
                self.overlay_upload_fallbacks = self
                    .overlay_upload_fallbacks
                    .saturating_add(cached.initial_overlay_fallbacks);
                self.particle_upload_failures = self
                    .particle_upload_failures
                    .saturating_add(cached.initial_particle_failures);
                return Ok(cached);
            }
            Some(sig)
        } else {
            None
        };

        let mut built = GpuScene::init(gpu, cut, self.gpu_max_bytes)?;
        let mut init_overlay_fallbacks = 0u64;
        let mut init_particle_failures = 0u64;
        let mut counters = ResidencyCounters {
            overlay_upload_fallbacks: &mut init_overlay_fallbacks,
            particle_upload_failures: &mut init_particle_failures,
            residency_failures: &mut self.residency_failures,
        };
        let mut init_budget = TransitionBudget::UNBOUNDED;
        let _ = built.sync_residency(&self.client, &mut init_budget, &mut counters)?;
        self.overlay_upload_fallbacks = self
            .overlay_upload_fallbacks
            .saturating_add(init_overlay_fallbacks);
        self.particle_upload_failures = self
            .particle_upload_failures
            .saturating_add(init_particle_failures);
        #[cfg(feature = "snapshot")]
        if let Some(sig) = cached_sig {
            built.signature = Some(sig);
            built.base_overlay_pages = OVERLAY_STATIC_PAGE_BASE as usize;
            built.initial_overlay_fallbacks = init_overlay_fallbacks;
            built.initial_particle_failures = init_particle_failures;
        }
        Ok(built)
    }

    pub(crate) fn present_with_cut(
        &mut self,
        at: Instant,
        cut: FrameHeader,
        output: &wgpu::TextureView,
    ) -> Result<Option<FrameStats>, PresentError> {
        let Some(ready) = self.prepare_cut_for_render(at, cut)? else {
            return Ok(None);
        };
        let stats = self.finish_prepared_render(&ready, output)?;
        self.finalize_after_render(ready, stats);
        Ok(Some(stats))
    }

    fn prepare_cut_for_render(
        &mut self,
        at: Instant,
        cut: FrameHeader,
    ) -> Result<Option<PreparedRender>, PresentError> {
        let gpu_size = self
            .gpu
            .as_ref()
            .ok_or_else(|| PresentError::Capture("missing GPU target".into()))?
            .size;

        // The new device has none of what only the lost one held: the screen stays as it was last
        // seen until that is loaded again.
        if !self.client.boot_shader_loading_active() && !self.client.readmission_done() {
            return Ok(None);
        }

        // Rebuild `GpuScene` ONLY when switching to a different pack graph; map switches,
        // retargets, and aborted uploads reclaim static world groups in place so `Renderer`,
        // overlay pages, glyph atlas, and offscreen menu worlds stay resident.
        let current_pack_graph = self.client.session().app().pack().map(Pack::graph);
        let in_match = matches!(
            self.client.phase(),
            Phase::Starting | Phase::Playing | Phase::Ended(_)
        );
        let pending_transition = self.client.pending_transition_target();
        let target_match_world = if in_match || pending_transition.is_some() {
            self.client
                .session()
                .app()
                .boot_descriptor()
                .and_then(|d| {
                    gemdota2_client::hydrate::active_map_assets(
                        Some(d),
                        self.client.target_match_map_id(),
                    )
                })
                .map(|m| m.world)
        } else {
            None
        };
        if let Some(scene) = &self.scene {
            let pack_changed = matches!(
                (scene.pack_graph, current_pack_graph),
                (Some(prev), Some(curr)) if prev != curr
            );
            if pack_changed {
                self.scene = None;
            }
        }

        let holding_live_match =
            in_match && pending_transition.is_none() && self.client.holding_live_match_surface();
        let live_rigs_done = if holding_live_match {
            self.client.prewarm_live_match_rigs(2)
        } else {
            true
        };
        let mut reset_client_gpu_state = false;
        let mut frame_budget = if let Some(target) = pending_transition {
            if target.shards_ready {
                TransitionBudget::TRANSITION_FINISH
            } else {
                TransitionBudget::TRANSITION_STEP
            }
        } else if holding_live_match {
            TransitionBudget::TRANSITION_STEP
        } else {
            TransitionBudget::UNBOUNDED
        };

        if self.scene.is_none() {
            let built = self.build_initial_scene(cut)?;
            self.scene = Some(built);
            self.scene_rebuilds = self.scene_rebuilds.saturating_add(1);
            reset_client_gpu_state = true;
        } else if let Some(scene) = &mut self.scene {
            // Another session may have a match with the same epoch, and begin where the last one ended.
            let left = scene.last_session.take();
            let has_left = left.is_some() && left != self.client.shown_session();
            let needs_rebase = scene.epoch != cut.epoch
                || has_left
                || scene.last_sequence.is_some_and(|last| cut.sequence < last);
            if needs_rebase {
                scene.renderer.rebase(Epoch::new(cut.epoch), cut.sequence);
                scene.projection.rebase(Epoch::new(cut.epoch), cut.sequence);
                scene.epoch = cut.epoch;
                scene.last_sequence = None;
                scene.live_particles.reset();
                scene.drawn_blobs.clear();
                scene.untold.clear();
                scene.had_live_particles = false;
                scene.last_anim_program_key = None;
                scene.last_failed_anim_key = None;
                self.scene_rebases = self.scene_rebases.saturating_add(1);
                self.client.invalidate_fog();
            }
            if scene.size != gpu_size {
                scene.renderer.resize(gpu_size)?;
                scene.size = gpu_size;
            }
            // Reclaim stale/partial main world in place when switching maps, retargeting mid-upload,
            // or cancelling a pending transition.
            let admitted_mismatch = scene.world_admitted
                && target_match_world.is_some()
                && scene.admitted_world_link != target_match_world;
            let cursor_mismatch = scene.world_upload_cursor.as_ref().is_some_and(|cursor| {
                cursor.target_link() != target_match_world
                    || (pending_transition.is_none() && !in_match)
            });
            let mut released_world = false;
            if admitted_mismatch || cursor_mismatch {
                let released = scene.release_main_world()?;
                released_world = released;
                #[cfg(feature = "snapshot")]
                if released {
                    scene.signature = None;
                }
            }
            if released_world {
                let _ = self.client.evict_blob_released_buckets(at, false);
                let _ = self.client.enforce_residency_budget(at);
            }
            self.make_room(at)?;
            let mut counters = ResidencyCounters {
                overlay_upload_fallbacks: &mut self.overlay_upload_fallbacks,
                particle_upload_failures: &mut self.particle_upload_failures,
                residency_failures: &mut self.residency_failures,
            };
            let scene = self.scene.as_mut().expect("it was there before");
            let outcome = scene.sync_residency(&self.client, &mut frame_budget, &mut counters)?;
            if outcome.overlay_enabled {
                reset_client_gpu_state = true;
            }
            #[cfg(feature = "snapshot")]
            if outcome.mutated_3d {
                scene.signature = None;
            }
        }
        // Enable bounded chunked GPU uploads for any future transitions while a live GPU scene
        // is active, keeping the previous screen interactive and smooth.
        self.client.set_gpu_upload_barrier(true);

        // Pipelined GPU staging during pending local-match transitions:
        // start pre-warming rigs, overlay pages, actor models, world chunks, and particles as
        // soon as each closure arrives, sharing one per-frame `TransitionBudget`.
        // Boot-time precompilation already warms 100% of render & compute pipelines before
        // Main Menu entry, so transitions incur zero lazy shader compile stalls.
        if let Some(target) = self.client.pending_transition_target() {
            let rigs_done = self.client.prewarm_transition_rigs(64);
            self.make_room(at)?;
            let mut counters = ResidencyCounters {
                overlay_upload_fallbacks: &mut self.overlay_upload_fallbacks,
                particle_upload_failures: &mut self.particle_upload_failures,
                residency_failures: &mut self.residency_failures,
            };
            let (gpu_done, world_failed) = {
                let scene = self.scene.as_mut().expect("scene built above");
                let (done, overlay_enabled, mutated_3d) = scene.admit_transition_gpu_step(
                    &self.client,
                    target.map_id,
                    &mut frame_budget,
                    &mut counters,
                )?;
                if overlay_enabled {
                    reset_client_gpu_state = true;
                }
                #[cfg(feature = "snapshot")]
                if mutated_3d {
                    scene.signature = None;
                }
                #[cfg(not(feature = "snapshot"))]
                let _ = mutated_3d;
                (done, scene.is_world_refused())
            };
            if world_failed {
                // Whatever else is there may be let go of for it. Once nothing is, that was all.
                if self.let_go(at)? < MORE_ROOM {
                    let scene = self.scene.as_mut().expect("scene built above");
                    let _ = scene.release_main_world()?;
                    self.client
                        .abort_pending_transition("Target map exceeded GPU residency budget");
                }
            } else if target.shards_ready
                && rigs_done
                && gpu_done
                && self.client.try_commit_pending_transition(at, true)?
            {
                let _ = self.client.sync_scene_state(at)?;
                let mut counters = ResidencyCounters {
                    overlay_upload_fallbacks: &mut self.overlay_upload_fallbacks,
                    particle_upload_failures: &mut self.particle_upload_failures,
                    residency_failures: &mut self.residency_failures,
                };
                let mut commit_budget = TransitionBudget::UNBOUNDED;
                let scene = self.scene.as_mut().expect("scene built above");
                let outcome =
                    scene.sync_residency(&self.client, &mut commit_budget, &mut counters)?;
                if outcome.overlay_enabled {
                    reset_client_gpu_state = true;
                }
                #[cfg(feature = "snapshot")]
                if outcome.mutated_3d {
                    scene.signature = None;
                }
            }
        } else if in_match {
            // Live server-driven / replay GPU readiness gate: hold previous surface
            // until a world frame exists, all blocking match shards are resolved, and world +
            // overlays + hydrated actors are GPU-resident.
            let scene = self.scene.as_ref().expect("scene built above");
            let has_frame = self.client.session().snapshot(at).frame.is_some();
            let shards_ready = self.client.live_match_shards_ready();
            // A pack without an interface has none to wait for once all of it has come.
            let overlays_ready = !self.client.has_overlay()
                || scene.overlay_page_generation == self.client.overlay_page_generation();
            let world_ready =
                scene.world_admitted || scene.is_world_refused() || target_match_world.is_none();
            let mut actors_ready = true;
            for (_tpl, rig) in self.client.cast().every_rig() {
                if !scene.actor_models.contains_key(&(rig.model, rig.skin))
                    && !scene.has_failed(rig.model, rig.skin)
                {
                    actors_ready = false;
                    break;
                }
            }
            self.client.set_live_match_gpu_ready(
                has_frame
                    && live_rigs_done
                    && shards_ready
                    && overlays_ready
                    && world_ready
                    && actors_ready
                    // One that is on the screen already goes on while more effects arrive.
                    && (!self.client.holding_live_match_surface()
                        || scene.has_pages_of_effects(&self.client)),
            );
        }
        let unplanned = self.client.unplanned_reactive_templates();
        if unplanned > self.last_logged_unplanned_templates {
            tracing::warn!(
                unplanned,
                delta = unplanned - self.last_logged_unplanned_templates,
                "unplanned reactive unit templates streamed after match commit"
            );
            self.last_logged_unplanned_templates = unplanned;
        }
        if reset_client_gpu_state {
            self.client.reset_incremental_gpu_state()?;
        }

        let Some(prepared) = self.client.build_draw_frame(at)? else {
            return Ok(None);
        };
        let scene = self.scene.as_mut().expect("scene rebuilt above");
        // Sparsely upload ONLY the static overlay pages actually referenced by this frame's
        // drawn quads/masks/blur regions (avoiding ~1,400 eager GPU texture & bind-group creates
        // for off-screen heroes, abilities, and closed shop items while keeping 0 pop-in).
        if scene.has_overlay {
            scene.sync_overlay_generation(&self.client);
            let mut needed_pages: Vec<usize> = Vec::new();
            let base = OVERLAY_STATIC_PAGE_BASE as usize;
            for q in prepared
                .draw
                .overlay
                .quads
                .iter()
                .chain(prepared.draw.world_overlay.quads.iter())
                .chain(
                    prepared
                        .draw
                        .overlay
                        .offscreen
                        .blur
                        .iter()
                        .flat_map(|b| b.quads.iter()),
                )
            {
                for p in [q.page, q.opacity_mask.map(|m| m.page)]
                    .into_iter()
                    .flatten()
                {
                    let idx = p.get() as usize;
                    if idx >= base && !scene.is_slot_settled(idx) {
                        needed_pages.push(idx);
                    }
                }
            }
            if !needed_pages.is_empty() {
                needed_pages.sort_unstable();
                needed_pages.dedup();
                let app = self.client.session().app();
                let mut counters = ResidencyCounters {
                    overlay_upload_fallbacks: &mut self.overlay_upload_fallbacks,
                    particle_upload_failures: &mut self.particle_upload_failures,
                    residency_failures: &mut self.residency_failures,
                };
                scene.upload_overlay_slots(
                    &self.client,
                    app.pack(),
                    app.assets(),
                    &needed_pages,
                    &mut counters,
                )?;
            }
        }
        let offscreen_mutated_buckets = scene.admit_offscreen_resources(
            &self.client,
            &prepared.draw.overlay.offscreen,
            &mut self.particle_upload_failures,
            &mut self.residency_failures,
        )?;
        #[cfg(feature = "snapshot")]
        if offscreen_mutated_buckets {
            scene.signature = None;
        }
        #[cfg(not(feature = "snapshot"))]
        let _ = offscreen_mutated_buckets;

        // The models particles draw are placed with the rest of the frame's bodies.
        let dispatch_outcome = scene.dispatch_particles(
            &mut self.client,
            &self.gpu.as_ref().expect("gpu attached above").render_device,
            prepared.draw.game_time,
            &mut self.residency_failures,
        )?;
        if dispatch_outcome.dropped_spans > 0 && self.live_particle_dropped_spans == 0 {
            tracing::warn!(
                dropped = dispatch_outcome.dropped_spans,
                most = MAX_PARTICLE_DRAWS,
                "more particle draws than a frame has room for, the last are left out"
            );
        }
        if dispatch_outcome.spawn_failures > 0 && self.live_particle_spawn_failures == 0 {
            tracing::warn!(
                left_out = dispatch_outcome.spawn_failures,
                "more effects than there is room for, the last are left out"
            );
        }
        self.live_particle_spawn_failures = self
            .live_particle_spawn_failures
            .saturating_add(dispatch_outcome.spawn_failures);
        self.live_particle_dropped_spans = self
            .live_particle_dropped_spans
            .saturating_add(dispatch_outcome.dropped_spans);
        self.live_particle_global_wipes = self
            .live_particle_global_wipes
            .saturating_add(dispatch_outcome.global_wipes);

        let looks = scene.show_paints(&self.client)?;

        let offscreen = &prepared.draw.overlay.offscreen;
        let offscreen_actor_count: usize = offscreen
            .scene_panels
            .iter()
            .map(|sp| sp.actors.len())
            .sum();

        let mut bodies: Vec<Body<'_>> =
            Vec::with_capacity(prepared.draw.actors.len() + offscreen_actor_count);
        let mut used_per_model: BTreeMap<ModelId, usize> = BTreeMap::new();
        let push_actor = |bodies: &mut Vec<Body<'_>>,
                          actor: &ActorDraw,
                          model: ModelId,
                          offscreen_flag: bool,
                          projection: &Projection| {
            let already_live = projection.has_live_part(
                offscreen_flag,
                actor.draw_key.instance_key,
                actor.draw_key.part,
                model,
            );
            let bone_count = usize::from(actor.bone_count);
            if bone_count > MAX_ANIM_BONES {
                return;
            }
            let palette = if already_live || bone_count == 0 {
                &[][..]
            } else {
                &IDENTITY_PALETTE[..bone_count]
            };
            // An illusion is as blue in its portrait as on the map. Nothing else that paints a body
            // does so there.
            let key = actor.draw_key.instance_key;
            let painted = if offscreen_flag {
                self.client.illusion_in_portrait(key).map(key_of)
            } else {
                Some(key)
            };
            // Invisible world actors render translucent with shadow suppression, while 3D HUD
            // portraits stay opaque (matching live Dota).
            let style = if !offscreen_flag && self.client.unit_is_invisible(key) {
                gemdota2_render::Style {
                    finish: gemdota2_render::Finish::Invisible,
                    tint: [0.95, 0.99, 1.0, 1.0],
                    opacity: 0.14,
                    rim: 0.95,
                    exponent: 2.8,
                    outline: [0.0; 4],
                }
            } else {
                gemdota2_render::Style::default()
            };
            bodies.push(Body {
                key,
                part: actor.draw_key.part,
                model,
                offscreen: offscreen_flag,
                bracket: actor.bracket,
                instance: actor.instance,
                palette,
                look: painted.and_then(|key| looks.get(&key)).copied(),
                style,
            });
        };
        for actor in &prepared.draw.actors {
            let Some(&model) = scene.actor_models.get(&(actor.model, actor.skin)) else {
                continue;
            };
            let live_cap = scene
                .actor_pool_caps
                .get(&model)
                .copied()
                .unwrap_or(0)
                .saturating_sub(PORTRAIT_POOL_RESERVE);
            let count = used_per_model.entry(model).or_insert(0);
            if *count >= live_cap {
                self.actors_capped = self.actors_capped.saturating_add(1);
                continue;
            }
            *count += 1;
            push_actor(
                &mut bodies,
                actor,
                model,
                actor.offscreen,
                &scene.projection,
            );
        }

        // Stage isolated offscreen portrait actors (`<DOTAScenePanel map="...">` worlds are
        // resident directly in static GPU slots with zero per-frame staging).
        for sp in &offscreen.scene_panels {
            for actor in &sp.actors {
                let Some(&model) = scene.actor_models.get(&(actor.model, actor.skin)) else {
                    continue;
                };
                let cap = scene.actor_pool_caps.get(&model).copied().unwrap_or(0);
                let count = used_per_model.entry(model).or_insert(0);
                if *count >= cap {
                    continue;
                }
                *count += 1;
                push_actor(&mut bodies, actor, model, true, &scene.projection);
            }
        }
        bodies.extend(particle_bodies(
            &scene.drawn_models,
            &scene.particle_models,
            &scene.projection,
            &mut used_per_model,
        ));
        bodies.extend(blob_bodies(
            &scene.drawn_blobs,
            &scene.blob_models,
            &mut used_per_model,
        ));
        bodies.sort_by_key(|body| (body.offscreen, body.key, body.part));
        bodies.dedup_by_key(|body| (body.offscreen, body.key, body.part));

        let publish_span = tracing::trace_span!("publish").entered();
        if scene.world_admitted {
            let forest = &prepared.draw.forest;
            let left_out = scene.renderer.show_forest(&mut scene.forest, forest);
            if left_out > 0 && !std::mem::replace(&mut scene.has_too_many_trees, true) {
                tracing::warn!(left_out, "more planted trees than there is room for");
            }
        }
        let mut deltas = Vec::new();
        let fog_delta = prepared.fog_patch.as_ref().map(|patch| Delta::Fog {
            origin: patch.origin,
            size: patch.size,
            visibility: &patch.bytes,
        });
        let ui_pub = (prepared.ui_ready && scene.has_overlay)
            .then(|| self.client.active_publication(prepared.phase))
            .flatten();
        let atlas_gen = self.client.overlay_atlas_generation();
        let desired_glyph_side = self.client.overlay_glyph_atlas_side();
        if scene.has_overlay && scene.overlay_glyph_side != desired_glyph_side {
            scene
                .renderer
                .resize_overlay_glyph_atlas(desired_glyph_side)?;
            scene.overlay_glyph_side = desired_glyph_side;
            scene.overlay_atlas_generation = atlas_gen;
        } else if scene.has_overlay && scene.overlay_atlas_generation != atlas_gen {
            debug_assert!(
                prepared.overlay_atlas_fresh_baseline
                    && ui_pub.is_some_and(|p| p
                        .changes()
                        .any(|d| matches!(d, Delta::Atlas { origin: [0, 0], .. }))),
                "overlay glyph atlas clear requires the published surface to emit a fresh Panorama baseline"
            );
            scene.renderer.clear_overlay_glyph_atlas();
            scene.overlay_atlas_generation = atlas_gen;
        }
        let extra = fog_delta
            .into_iter()
            .chain(ui_pub.into_iter().flat_map(|p| p.changes()));
        let renderer = &mut scene.renderer;
        let _sample =
            scene
                .projection
                .publish_with(prepared.cut, &bodies, extra, &mut deltas, |batch| {
                    renderer.apply(batch)
                })?;
        scene.reap_ended_blobs(&self.client)?;
        if scene.has_underlay {
            let desired_underlay_side = self.client.world_overlay_glyph_atlas_side();
            if scene.underlay_glyph_side != desired_underlay_side {
                scene
                    .renderer
                    .resize_underlay_glyph_atlas(desired_underlay_side)?;
                scene.underlay_glyph_side = desired_underlay_side;
            }
            if prepared.world_overlay_ready
                && let Some(pub_ref) = self.client.world_overlay_publication()
            {
                scene.renderer.apply_underlay(pub_ref.changes())?;
                scene.renderer.set_underlay_visible(true);
            } else {
                scene.renderer.set_underlay_visible(false);
            }
        }

        drop(publish_span);
        let animation_span = tracing::trace_span!("animation").entered();
        // Synchronize GPU animation + wearable bone-merge compute program across all
        // live world actors and isolated offscreen portrait actors.
        let anim_time = prepared.draw.game_time;
        let mut animated_actors: Vec<(InstanceId, &Animator<'static>)> = Vec::new();
        let mut actor_revisions: Vec<u64> = Vec::new();
        let mut wearable_merges: Vec<WearableMerge<'_>> = Vec::new();
        for live in self.client.live_animated_actors() {
            let bones = live.animator.graph().bind_pose().len();
            if bones == 0 || live.animator.latest_time() > anim_time {
                continue;
            }
            let Some(base_id) = scene
                .projection
                .instance_id_for_part(false, live.instance_key, 0)
            else {
                continue;
            };
            animated_actors.push((base_id, live.animator));
            actor_revisions.push(live.program_revision);
            for &(part, wear_idx) in live.staged_wearables {
                if let Some(w_id) =
                    scene
                        .projection
                        .instance_id_for_part(false, live.instance_key, part)
                    && let Some(w_spec) = live.rig.wearables.get(wear_idx)
                {
                    wearable_merges.push(WearableMerge {
                        wearable: w_id,
                        parent: base_id,
                        bone_merge: &w_spec.bone_merge,
                        bind_deltas: &w_spec.bind_deltas,
                    });
                }
            }
        }
        for portrait in self.client.portrait_animators() {
            let bones = portrait.animator.graph().bind_pose().len();
            if bones == 0 || portrait.animator.latest_time() > anim_time {
                continue;
            }
            let Some(base_id) =
                scene
                    .projection
                    .instance_id_for_part(true, portrait.instance_key, 0)
            else {
                continue;
            };
            animated_actors.push((base_id, &portrait.animator));
            actor_revisions.push(portrait.program_revision);
            for w in &portrait.wearables {
                if let Some(w_id) =
                    scene
                        .projection
                        .instance_id_for_part(true, portrait.instance_key, w.part)
                {
                    wearable_merges.push(WearableMerge {
                        wearable: w_id,
                        parent: base_id,
                        bone_merge: &w.bone_merge,
                        bind_deltas: &w.bind_deltas,
                    });
                }
            }
        }
        if animated_actors.is_empty() {
            if scene.renderer.has_animation() {
                scene
                    .renderer
                    .set_animation(Epoch::new(prepared.cut.epoch), anim_time, &[])?;
            }
            scene.last_anim_program_key = None;
            scene.last_failed_anim_key = None;
        } else {
            let anim_key =
                animation_program_key(&animated_actors, &actor_revisions, &wearable_merges);
            let room = scene.renderer.resident_remaining_bytes();
            let needs_rebuild = (scene.last_anim_program_key != Some(anim_key)
                || !scene.renderer.animation_accepts(anim_time))
                && !scene
                    .last_failed_anim_key
                    .is_some_and(|(key, was)| key == anim_key && room <= was);
            if needs_rebuild {
                self.anim_program_rebuilds = self.anim_program_rebuilds.saturating_add(1);
                match scene.renderer.set_animation_with_wearables(
                    Epoch::new(prepared.cut.epoch),
                    anim_time,
                    &animated_actors,
                    &wearable_merges,
                ) {
                    Ok(()) => {
                        scene.last_anim_program_key = Some(anim_key);
                        scene.last_failed_anim_key = None;
                        let refused = scene.renderer.refused_poses();
                        warn_of_refused_poses(refused, &mut scene.refused_poses);
                    }
                    Err(err) if is_recoverable_residency_error(&err) => {
                        self.residency_failures = self.residency_failures.saturating_add(1);
                        scene.last_anim_program_key = None;
                        if scene.last_failed_anim_key.is_none() {
                            tracing::warn!(error = %err, room, "nobody moves for want of room");
                        }
                        scene.last_failed_anim_key = Some((anim_key, room));
                    }
                    Err(err) => return Err(err.into()),
                }
            }
        }

        let portraits = offscreen
            .scene_panels
            .iter()
            .flat_map(|panel| &panel.actors);
        let refused = scene.move_faces(prepared.draw.actors.iter().chain(portraits))?;
        self.faces_refused = self.faces_refused.saturating_add(refused);

        drop(animation_span);
        let _particles_span = tracing::trace_span!("particles").entered();
        let (plan, offscreen_backgrounds, offscreen_particles) =
            build_offscreen_plan(self.client.boot_shader_loading_active(), offscreen, scene);
        #[cfg(feature = "snapshot")]
        let offscreen_flags = (plan.blur.is_some(), !plan.scene_panels.is_empty());
        scene.renderer.set_offscreen(plan);
        let films = &prepared.draw.overlay.offscreen.films;
        scene.renderer.set_films(films)?;
        scene
            .renderer
            .set_offscreen_backgrounds(offscreen_backgrounds);
        scene.renderer.set_offscreen_particles(offscreen_particles);

        // The particles' own lights compete with the map's for the frame's few.
        let map_lights = prepared.draw.point_lights.iter();
        let lights = map_lights.chain(scene.live_particles.lights()).copied();
        scene
            .renderer
            .set_point_lights(&view::strongest_point_lights(&prepared.camera, lights))?;
        Ok(Some(PreparedRender {
            at,
            prepared,
            dispatch_outcome,
            #[cfg(feature = "snapshot")]
            offscreen_flags,
        }))
    }

    fn finish_prepared_render(
        &mut self,
        ready: &PreparedRender,
        output: &wgpu::TextureView,
    ) -> Result<FrameStats, PresentError> {
        let _span = tracing::trace_span!("encode").entered();
        let scene = self.scene.as_mut().expect("scene prepared above");
        let epoch = Epoch::new(ready.prepared.cut.epoch);
        let drops_before = scene.renderer.particle_budget_drops();
        let stats = if ready.dispatch_outcome.has_drawable
            && let Some(live_frame) = scene.live_particles.live_frame(epoch)
        {
            scene.had_live_particles = true;
            scene.renderer.draw_evaluated(
                ready.prepared.draw.view,
                ready.prepared.draw.game_time,
                output,
                live_frame,
            )?
        } else {
            if scene.had_live_particles {
                scene.renderer.clear_particles(epoch)?;
                scene.had_live_particles = false;
            }
            scene.renderer.draw_at(
                ready.prepared.draw.view,
                ready.prepared.draw.game_time,
                output,
            )?
        };
        let new_drops = scene
            .renderer
            .particle_budget_drops()
            .saturating_sub(drops_before);
        if new_drops > 0 {
            self.particle_upload_failures = self.particle_upload_failures.saturating_add(new_drops);
        }
        Ok(stats)
    }

    fn finalize_after_render(&mut self, ready: PreparedRender, stats: FrameStats) {
        if let Some(gpu) = &self.gpu {
            for key in gpu.render_device.drain_post_boot_compiles() {
                tracing::debug!(pipeline = %key, "post-boot pipeline compile");
                if self.post_boot_compile_keys.len() < 32 {
                    self.post_boot_compile_keys.push(key);
                }
            }
        }
        if let Some(scene) = &mut self.scene {
            scene.last_sequence = Some(ready.prepared.cut.sequence);
            scene.last_session = self.client.shown_session();
        }
        if !ready.dispatch_outcome.finished.is_empty() {
            self.client
                .retire_finished_effects(&ready.dispatch_outcome.finished);
        }
        // Release GPU/rig bulk CPU arenas strictly AFTER build_draw_frame, overlay uploads,
        // offscreen admission, and rendering have completed, keeping deferred
        // UnitsNeutrals / UnitsExtras buckets intact until their rigs spawn.
        let in_match = matches!(
            self.client.phase(),
            Phase::Starting | Phase::Playing | Phase::Ended(_)
        );
        let scene_ready_for_release = self.scene.as_ref().is_some_and(|s| {
            s.world_admitted
                && s.world_upload_cursor.is_none()
                && (!s.has_overlay
                    || s.overlay_page_generation == self.client.overlay_page_generation())
                && self
                    .client
                    .particle_texture_links()
                    .iter()
                    .all(|link| s.is_page_settled(*link))
        });
        let match_steady_ready = in_match
            && self.client.pending_transition_target().is_none()
            && self.client.is_live_match_gpu_ready()
            && scene_ready_for_release;
        if match_steady_ready {
            self.match_steady_frames = self.match_steady_frames.saturating_add(1);
        } else {
            self.match_steady_frames = 0;
        }
        // Defer per-entry consumed blob release past the transition commit frame
        // (`match_steady_frames >= 4`, ~66 ms into steady gameplay) so commit latency stays flat.
        // Only individual entries whose GPU upload or rig/graph decode has ACTUALLY completed are
        // released; unconsumed entries (hero summons, neutral shared textures, upgraded creeps,
        // alternate forms) remain intact in a repacked compact arena until they spawn and upload.
        if self.match_steady_frames >= 4 {
            self.release_consumed_match_blobs(ready.at);
        }
        #[cfg(feature = "snapshot")]
        {
            self.last_capture = Some(capture::LastPresent::from_present(
                &ready.prepared,
                self.client.camera(),
                stats,
                ready.offscreen_flags,
            ));
        }
        #[cfg(not(feature = "snapshot"))]
        let _ = stats;
    }

    /// Let go of what only earlier matches had once the next one is known, and of what is not on the
    /// screen when there was no room for something.
    fn make_room(&mut self, at: Instant) -> Result<(), PresentError> {
        let is_short = self.residency_failures > self.failures_before_sweep;
        let was_just_done = self
            .swept_at
            .and_then(|then| at.since(then).ok())
            .is_some_and(|since| since < SWEEP_PAUSE);
        if self.client.turn_over(at) {
            if let Some(scene) = &mut self.scene {
                scene.forget_refusals();
            }
        } else if !is_short || was_just_done {
            return Ok(());
        }
        self.let_go(at).map(|_| ())
    }

    /// Let go of all on the GPU that neither the screen nor the match needs. Returns how many bytes
    /// that were.
    fn let_go(&mut self, at: Instant) -> Result<u64, PresentError> {
        self.swept_at = Some(at);
        self.failures_before_sweep = self.residency_failures;
        let Some(scene) = &mut self.scene else {
            return Ok(0);
        };
        let (bytes, lost) = scene.let_go(&self.client)?;
        tracing::debug!(bytes, buckets = lost.len(), "let go of what nothing needs");
        let _ = self.client.evict_buckets(at, lost);
        Ok(bytes)
    }

    fn drain_deferred_match_overlays(&mut self) -> usize {
        use gemdota2_assets::BucketRole;

        let Some(scene) = self.scene.as_mut().filter(|s| s.has_overlay) else {
            return 0;
        };
        let app = self.client.session().app();
        let (Some(pack), Some(assets)) = (app.pack(), app.assets()) else {
            return 0;
        };
        let mut flush_slots: Vec<usize> = Vec::new();
        let mut pending = 0usize;
        let base = OVERLAY_STATIC_PAGE_BASE as usize;
        for (idx, entry) in self
            .client
            .overlay_page_entries()
            .iter()
            .enumerate()
            .skip(base)
        {
            if scene.is_slot_settled(idx) {
                continue;
            }
            if let OverlayPageSource::Pack(link) = entry
                && let Some(slot) = pack.lookup(link.id())
                && let Some(bid) = pack.entry_bucket(slot)
                && assets.is_bucket_ready(bid)
                && pack.buckets().get(bid.index()).is_some_and(|b| {
                    matches!(
                        b.role,
                        BucketRole::Menu | BucketRole::Scene | BucketRole::MatchCore
                    )
                })
            {
                if flush_slots.len() < 64 {
                    flush_slots.push(idx);
                } else {
                    pending += 1;
                }
            }
        }
        if !flush_slots.is_empty() {
            let mut counters = ResidencyCounters {
                overlay_upload_fallbacks: &mut self.overlay_upload_fallbacks,
                particle_upload_failures: &mut self.particle_upload_failures,
                residency_failures: &mut self.residency_failures,
            };
            drop(scene.upload_overlay_slots(
                &self.client,
                Some(pack),
                Some(assets),
                &flush_slots,
                &mut counters,
            ));
        }
        pending
    }

    fn collect_consumed_texture_slots(
        client: &Client,
        scene: &GpuScene,
        (pack, assets): (&Pack, &Assets),
        ready_match_buckets: &[gemdota2_assets::BucketId],
        mat_tex_slots: &BTreeSet<usize>,
        newly_consumed: &mut BTreeSet<usize>,
    ) {
        use gemdota2_assets::Kind;

        let graph = pack.graph();
        let mut pending_overlay_tex: BTreeSet<Link<Texture>> = BTreeSet::new();
        let mut uploaded_overlay_tex: BTreeSet<Link<Texture>> = BTreeSet::new();
        for (idx, entry) in client.overlay_page_entries().iter().enumerate() {
            if let OverlayPageSource::Pack(link) = entry {
                if scene.uploaded_overlay_slots.contains(&idx) {
                    uploaded_overlay_tex.insert(*link);
                } else {
                    pending_overlay_tex.insert(*link);
                }
            }
        }
        let mut pending_particle_tex: BTreeSet<Link<Texture>> = BTreeSet::new();
        for &link in client.particle_texture_links() {
            if !scene.is_page_settled(link) {
                pending_particle_tex.insert(link);
            }
        }
        for &bid in ready_match_buckets {
            let spec = &pack.buckets()[bid.index()];
            for slot in spec.slot_start as usize..spec.slot_end as usize {
                if !assets.has_blob(slot) {
                    continue;
                }
                let Some(id) = pack.entry_id(slot) else {
                    continue;
                };
                if id.kind() != Kind::Texture {
                    continue;
                }
                let link = Link::<Texture>::from_digest(id.digest());
                if pending_overlay_tex.contains(&link)
                    || pending_particle_tex.contains(&link)
                    || client.status_pictures().contains(&link)
                {
                    continue;
                }
                let gpu_ready = if mat_tex_slots.contains(&slot) {
                    scene.renderer.has_pack_texture_resident(graph, link)
                } else {
                    scene.renderer.has_pack_texture_resident(graph, link)
                        || scene.renderer.has_pack_env_or_sky_resident(graph, link)
                        || scene.particle_pages.contains_key(&link)
                        || scene.portrait_bg_pages.contains_key(&link)
                        || uploaded_overlay_tex.contains(&link)
                };
                if gpu_ready {
                    newly_consumed.insert(slot);
                }
            }
        }
    }

    fn collect_consumed_model_slots(
        client: &Client,
        scene: &GpuScene,
        (pack, assets): (&Pack, &Assets),
        ready_match_set: &BTreeSet<gemdota2_assets::BucketId>,
        newly_consumed: &mut BTreeSet<usize>,
    ) {
        use gemdota2_assets::Kind;

        let app = client.session().app();
        let built_rigs: BTreeMap<_, _> = client.cast().ordered_rigs().collect();
        let mut unbuilt_model_slots: BTreeSet<usize> = BTreeSet::new();
        if let Some(desc) = app.boot_descriptor() {
            for entry in &desc.appearances {
                let rig = dotaoss_proto::UnitTemplateId::of_key(&entry.name)
                    .and_then(|tpl| built_rigs.get(&tpl).copied());
                if let Some(rig) = rig {
                    if !scene.actor_models.contains_key(&(rig.model, rig.skin))
                        && let Some(mslot) = pack.lookup(rig.model.id())
                    {
                        unbuilt_model_slots.insert(mslot);
                    }
                    for w in &rig.wearables {
                        if !scene.actor_models.contains_key(&(w.model, w.skin))
                            && let Some(mslot) = pack.lookup(w.model.id())
                        {
                            unbuilt_model_slots.insert(mslot);
                        }
                    }
                }
                // Protect every Model referenced by unbuilt appearances or alternate visual forms
                // (`Appearance::changes`) not yet admitted to `actor_models`.
                if let Some(app_slot) = pack.lookup(entry.appearance.id()) {
                    for &r in pack.entry_refs(app_slot).unwrap_or(&[]) {
                        if r.kind() == Kind::Model
                            && let Some(mslot) = pack.lookup(r)
                        {
                            let mlink = Link::<Model>::from_digest(r.digest());
                            let admitted = rig.is_some()
                                && scene.actor_models.keys().any(|&(m, _)| m == mlink);
                            if !admitted {
                                unbuilt_model_slots.insert(mslot);
                            }
                        }
                    }
                }
            }
        }
        // A form may be of a model that others have, and be asked for by any unit at any time.
        let forms = client.cast().forms().all().filter_map(|form| {
            let AssetState::Ready(form) = app.assets()?.get(pack.key(form.appearance)?) else {
                return None;
            };
            pack.lookup(form.base.model.id())
        });
        unbuilt_model_slots.extend(forms);
        // A particle may ask for a skin of its model at any time.
        let particle_models = client.particle_models().iter();
        unbuilt_model_slots.extend(particle_models.filter_map(|m| pack.lookup(m.link.id())));
        for &(model_link, _) in scene.actor_models.keys() {
            if let Some(slot) = pack.lookup(model_link.id())
                && !unbuilt_model_slots.contains(&slot)
                && assets.has_blob(slot)
                && let Some(bid) = pack.entry_bucket(slot)
                && ready_match_set.contains(&bid)
            {
                newly_consumed.insert(slot);
            }
        }
    }

    fn collect_consumed_match_slots(
        &mut self,
        pending_match_overlays: usize,
    ) -> Option<(Vec<usize>, Vec<gemdota2_assets::BucketId>, bool)> {
        use gemdota2_assets::{BucketId, BucketRole, Kind};

        let is_release_role = |role: BucketRole| {
            matches!(
                role,
                BucketRole::Menu
                    | BucketRole::Scene
                    | BucketRole::HudIcons
                    | BucketRole::Settings
                    | BucketRole::MatchCore
                    | BucketRole::MapCommon
                    | BucketRole::MapDemo
                    | BucketRole::MapDota
                    | BucketRole::UnitsCommon
                    | BucketRole::UnitsRoshan
                    | BucketRole::UnitsLane
                    | BucketRole::UnitsNeutrals
                    | BucketRole::UnitsExtras
                    | BucketRole::Hero
                    | BucketRole::HeroShared
                    | BucketRole::Item
            )
        };

        let scene = self.scene.as_mut()?;
        let app = self.client.session().app();
        let (pack, assets) = (app.pack()?, app.assets()?);
        let has_pending_repacks = assets.has_pending_repacks();
        let graph = pack.graph();
        let ready_match_buckets: Vec<BucketId> = pack
            .buckets()
            .iter()
            .enumerate()
            .filter_map(|(i, spec)| {
                let bid = BucketId(i as u16);
                (is_release_role(spec.role) && assets.is_bucket_ready(bid)).then_some(bid)
            })
            .collect();
        let watermark = BlobReleaseWatermark {
            world_admitted: scene.world_admitted,
            resident_pages: scene.renderer.resident_page_count(),
            particle_pages: scene.particle_pages.len(),
            uploaded_overlays: scene.uploaded_overlay_slots.len(),
            actor_models: scene.actor_models.len(),
            cached_graphs: self.client.cached_sequence_graph_count(),
            pending_match_overlays,
            ready_match_buckets: ready_match_buckets.len(),
        };
        if scene.last_release_watermark == Some(watermark) {
            return has_pending_repacks.then(|| (Vec::new(), Vec::new(), true));
        }
        scene.last_release_watermark = Some(watermark);

        // Cache every Texture slot referenced by any 3D Material once per pack graph.
        if scene
            .material_texture_slots
            .as_ref()
            .is_none_or(|(g, _)| *g != graph)
        {
            let mut set = BTreeSet::new();
            for slot in 0..pack.entry_count() {
                if pack
                    .entry_id(slot)
                    .is_some_and(|id| id.kind() == Kind::Material)
                {
                    for &r in pack.entry_refs(slot).unwrap_or(&[]) {
                        if r.kind() == Kind::Texture
                            && let Some(tslot) = pack.lookup(r)
                        {
                            set.insert(tslot);
                        }
                    }
                }
            }
            scene.material_texture_slots = Some((graph, set));
        }
        let mat_tex_slots = &scene
            .material_texture_slots
            .as_ref()
            .expect("material_texture_slots initialized")
            .1;
        let ready_match_set: BTreeSet<BucketId> = ready_match_buckets.iter().copied().collect();
        let mut newly_consumed: BTreeSet<usize> = BTreeSet::new();
        let try_mark = |slot: usize, out: &mut BTreeSet<usize>| {
            if assets.has_blob(slot)
                && let Some(bid) = pack.entry_bucket(slot)
                && ready_match_set.contains(&bid)
            {
                out.insert(slot);
            }
        };

        // (a) WorldChunks & prop parts of admitted Worlds.
        for slot in scene.world_part_slots(pack, assets) {
            try_mark(slot, &mut newly_consumed);
        }

        // (b) GPU-resident Textures not pending in overlay/particle queues.
        Self::collect_consumed_texture_slots(
            &self.client,
            scene,
            (pack, assets),
            &ready_match_buckets,
            mat_tex_slots,
            &mut newly_consumed,
        );

        // (c) SourceModels whose SequenceGraph is already cached.
        for source_link in self.client.cached_sequence_graph_sources() {
            if let Some(slot) = pack.lookup(source_link.id()) {
                try_mark(slot, &mut newly_consumed);
            }
        }

        // (d) Admitted Models not referenced by any unbuilt appearance/form.
        Self::collect_consumed_model_slots(
            &self.client,
            scene,
            (pack, assets),
            &ready_match_set,
            &mut newly_consumed,
        );

        if newly_consumed.is_empty() && !has_pending_repacks {
            return None;
        }
        let touched: Vec<BucketId> = newly_consumed
            .iter()
            .filter_map(|&slot| pack.entry_bucket(slot))
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        Some((
            newly_consumed.into_iter().collect::<Vec<_>>(),
            touched,
            has_pending_repacks,
        ))
    }

    fn release_consumed_match_blobs(&mut self, at: Instant) {
        const MAX_BLOB_REPACK_BYTES_PER_FRAME: usize = 16 << 20;

        let pending_match_overlays = self.drain_deferred_match_overlays();
        let Some((consumed_slots, touched_buckets, has_pending_repacks)) =
            self.collect_consumed_match_slots(pending_match_overlays)
        else {
            return;
        };
        if !consumed_slots.is_empty() || has_pending_repacks {
            let _ = self.client.release_consumed_blobs(
                at,
                consumed_slots,
                touched_buckets,
                MAX_BLOB_REPACK_BYTES_PER_FRAME,
            );
        }
    }
}

pub const fn present_mode_from_wgpu(mode: wgpu::PresentMode) -> Option<PresentModeSetting> {
    match mode {
        wgpu::PresentMode::Fifo | wgpu::PresentMode::AutoVsync => Some(PresentModeSetting::Fifo),
        wgpu::PresentMode::FifoRelaxed => Some(PresentModeSetting::FifoRelaxed),
        wgpu::PresentMode::Mailbox => Some(PresentModeSetting::Mailbox),
        wgpu::PresentMode::Immediate | wgpu::PresentMode::AutoNoVsync => {
            Some(PresentModeSetting::Immediate)
        }
    }
}

pub const fn present_mode_to_wgpu(mode: PresentModeSetting) -> wgpu::PresentMode {
    match mode {
        PresentModeSetting::Fifo => wgpu::PresentMode::Fifo,
        PresentModeSetting::FifoRelaxed => wgpu::PresentMode::FifoRelaxed,
        PresentModeSetting::Mailbox => wgpu::PresentMode::Mailbox,
        PresentModeSetting::Immediate => wgpu::PresentMode::Immediate,
    }
}

/// The bodies of the procedural metaball meshes the last dispatch's `C_OP_RenderBlobs` draw.
fn blob_bodies<'a>(
    drawn: &[BlobKey],
    pools: &BTreeMap<BlobKey, BlobPool>,
    used_per_model: &mut BTreeMap<ModelId, usize>,
) -> Vec<Body<'a>> {
    drawn
        .iter()
        .filter_map(|blob_key| {
            let pool = pools.get(blob_key)?;
            let used = used_per_model.entry(pool.model).or_insert(0);
            if *used >= 1 {
                return None;
            }
            *used += 1;
            let key = InstanceKey {
                slot: pool.model.get(),
                generation: PARTICLE_INSTANCE_GENERATION - 1,
            };
            let at = DrawTransform {
                origin: pool.origin,
                ..DrawTransform::IDENTITY
            };
            let place = Transform {
                xy: [pool.origin[0], pool.origin[1]],
                facing: 0,
            };
            Some(Body {
                key,
                part: 0,
                model: pool.model,
                offscreen: false,
                bracket: [place; 2],
                instance: Instance {
                    from: at,
                    to: at,
                    radius: pool.reach.ceil() as u16,
                    tint: pool.tint,
                    cut: None,
                },
                palette: &[],
                look: None,
                style: Default::default(),
            })
        })
        .collect()
}

/// The bodies of the models the last dispatch's particles draw.
fn particle_bodies<'a>(
    drawn: &'a [DrawnModel],
    pools: &BTreeMap<ParticleModelKey, ParticleModelPool>,
    projection: &Projection,
    used_per_model: &mut BTreeMap<ModelId, usize>,
) -> Vec<Body<'a>> {
    let bodies = drawn.iter().enumerate().filter_map(|(index, drawn)| {
        let pool = pools.get(&drawn.key)?;
        let used = used_per_model.entry(pool.model).or_insert(0);
        if *used >= PARTICLE_MODEL_POOL_CAPACITY || pool.bones > MAX_ANIM_BONES {
            return None;
        }
        *used += 1;
        let key = InstanceKey {
            slot: index as u32,
            generation: PARTICLE_INSTANCE_GENERATION,
        };
        // An instance keeps the bones it was given last.
        let palette = match &drawn.pose {
            Some(pose) if pose.len() == pool.bones => pose.as_slice(),
            _ if projection.has_live_part(false, key, 0, pool.model) => &[],
            _ => &IDENTITY_PALETTE[..pool.bones],
        };
        Some(particle_body(&drawn.live, key, pool, palette))
    });
    bodies.collect()
}

fn rotate_by_quat(q: [f32; 4], v: [f32; 3]) -> [f32; 3] {
    let [qx, qy, qz, qw] = q;
    let [vx, vy, vz] = v;
    let tx = 2.0 * (qy * vz - qz * vy);
    let ty = 2.0 * (qz * vx - qx * vz);
    let tz = 2.0 * (qx * vy - qy * vx);
    [
        vx + qw * tx + (qy * tz - qz * ty),
        vy + qw * ty + (qz * tx - qx * tz),
        vz + qw * tz + (qx * ty - qy * tx),
    ]
}

/// A particle's model where and as it is this instant, with the bones to give the instance.
fn particle_body<'a>(
    drawn: &LiveModel,
    key: InstanceKey,
    pool: &ParticleModelPool,
    palette: &'a [Bone],
) -> Body<'a> {
    let mut position = drawn.position;
    if drawn.center_offset {
        let scaled = pool.center.map(|c| c * drawn.scale);
        let shift = rotate_by_quat(drawn.rotation, scaled);
        for axis in 0..3 {
            position[axis] -= shift[axis];
        }
    }
    let origin = position.map(|v| (v * 65536.0) as i32);
    let at = DrawTransform {
        origin,
        rotation: drawn.rotation,
        scale: drawn.scale,
        ..DrawTransform::IDENTITY
    };
    let place = Transform {
        xy: [origin[0], origin[1]],
        facing: 0,
    };
    Body {
        key,
        part: 0,
        model: pool.model,
        offscreen: false,
        bracket: [place; 2],
        instance: Instance {
            from: at,
            to: at,
            radius: (pool.reach * drawn.scale).ceil() as u16,
            tint: match drawn.tint {
                [r, g, b, _] if pool.is_all_light && (!drawn.is_laid || !drawn.uses_alpha) => {
                    [r, g, b, 1.0]
                }
                tint => tint,
            },
            cut: pool.cut.and_then(|cut| drawn.variables.get(cut)),
        },
        palette,
        look: None,
        style: Default::default(),
    }
}

/// The materials of all that a pool shows. None for one that is not there.
fn materials_shown<'a>(
    pack: &'a Pack,
    assets: &'a Assets,
    model: &'a Model,
    key: &ParticleModelKey,
) -> Vec<Option<&'a Material>> {
    let ready = |link: Link<Material>| match pack.key(link).map(|key| assets.get(key)) {
        Some(AssetState::Ready(material)) => Some(material),
        _ => None,
    };
    if let Some(cover) = key.material {
        return vec![ready(cover)];
    }
    let shown = model.levels().next().into_iter();
    let shown = shown.flat_map(|lod| model.visible(lod, key.mask));
    let parts = shown.flat_map(|mesh| &mesh.primitives);
    let own = parts.map(|part| model.material(part, usize::from(key.skin)));
    own.map(|link| link.and_then(ready)).collect()
}

/// The token of the variable a material cuts what it covers by.
fn cut_by(material: &Material) -> Option<u32> {
    let is_cut = material.flag("F_ALPHA_TEST") == Some(true);
    material
        .variable("g_flAlphaTestReference")
        .filter(|_| is_cut)
}

/// Whether a material only adds light to the picture. In the pass that build 7029 draws the models of
/// the scene in, `hero.vfx` takes no opacity for that.
fn only_adds_light(material: &Material) -> bool {
    material.shader == "hero.vfx" && material.int("F_ADDITIVE_BLEND") == Some(1)
}

/// Whether a material shows only what is behind it, bent. Cards are drawn with such, models not yet.
fn only_bends_the_view(material: &Material) -> bool {
    material.shader == "refract.vfx"
}

/// The distance from a model's origin to the farthest vertex of the meshes `mask` shows.
fn model_bounds(model: &Model, mask: u64) -> (f32, [f32; 3]) {
    let mut farthest = 0.0_f32;
    let mut min = [f32::INFINITY; 3];
    let mut max = [f32::NEG_INFINITY; 3];
    let mut any = false;
    for p in model
        .levels()
        .next()
        .into_iter()
        .flat_map(|lod| model.visible(lod, mask))
        .flat_map(|mesh| &mesh.buffers)
        .flat_map(|buffer| (0..buffer.positions.len()).filter_map(|i| buffer.positions.get(i)))
    {
        any = true;
        let coords = p.map(|v| v as f32 / 65536.0);
        let sq = coords[0] * coords[0] + coords[1] * coords[1] + coords[2] * coords[2];
        farthest = farthest.max(sq);
        for axis in 0..3 {
            min[axis] = min[axis].min(coords[axis]);
            max[axis] = max[axis].max(coords[axis]);
        }
    }
    let center = if any {
        [
            0.5 * (min[0] + max[0]),
            0.5 * (min[1] + max[1]),
            0.5 * (min[2] + max[2]),
        ]
    } else {
        [0.0; 3]
    };
    (farthest.sqrt(), center)
}

fn actor_model_identity(graph: [u8; 32], link: Link<Model>, skin: u16) -> Identity {
    let mut buf = [0u8; 18];
    buf[..16].copy_from_slice(&link.digest());
    buf[16..].copy_from_slice(&skin.to_le_bytes());
    Identity::in_pack(b"actor.model.", graph, &buf)
}

fn placeholder_overlay_page() -> Page<'static> {
    Page {
        size: [1, 1],
        display: [1, 1],
        layers: 1,
        mips: 1,
        format: PageFormat::Rgba8UnormSrgb,
        data: &[0; 4],
    }
}

fn stage_overlay_page<'a>(
    source: &'a OverlayPageSource,
    entry_key: Option<ResidencyKey>,
    pack: Option<&Pack>,
    assets: Option<&'a Assets>,
    fallbacks: &mut u64,
) -> (Page<'a>, Option<ResidencyKey>) {
    match source {
        OverlayPageSource::GlyphAtlas | OverlayPageSource::Dynamic(_) => {
            (placeholder_overlay_page(), None)
        }
        OverlayPageSource::Owned(page) => (page.as_page(), entry_key),
        OverlayPageSource::Pack(link) => {
            if let (Some(pack), Some(assets)) = (pack, assets)
                && let Ok(page) = texture_page(pack, assets, *link)
            {
                return (page, Some(pack_texture_residency_key(pack.graph(), *link)));
            }
            *fallbacks = fallbacks.saturating_add(1);
            (placeholder_overlay_page(), None)
        }
    }
}

struct ResidencyCounters<'a> {
    overlay_upload_fallbacks: &'a mut u64,
    particle_upload_failures: &'a mut u64,
    residency_failures: &'a mut u64,
}

struct SyncOutcome {
    overlay_enabled: bool,
    mutated_3d: bool,
}

/// Shared per-frame GPU admission budget governing overlay pages, actor models, particles,
/// and world chunks during screen transitions so interactive frames stay bounded.
#[derive(Clone, Copy, Debug)]
struct TransitionBudget {
    remaining_bytes: u64,
    remaining_items: usize,
}

impl TransitionBudget {
    const UNBOUNDED: Self = Self {
        remaining_bytes: u64::MAX,
        remaining_items: usize::MAX,
    };

    const TRANSITION_STEP: Self = Self {
        remaining_bytes: 96 << 20,
        remaining_items: 2048,
    };

    const TRANSITION_FINISH: Self = Self {
        remaining_bytes: 160 << 20,
        remaining_items: 4096,
    };

    fn exhausted(&self) -> bool {
        self.remaining_items == 0 || self.remaining_bytes == 0
    }

    fn charge(&mut self, bytes: u64, items: usize) {
        if self.remaining_bytes != u64::MAX {
            self.remaining_bytes = self.remaining_bytes.saturating_sub(bytes);
        }
        if self.remaining_items != usize::MAX {
            self.remaining_items = self.remaining_items.saturating_sub(items);
        }
    }

    fn world_budget(&self) -> WorldUploadBudget {
        if self.remaining_bytes == u64::MAX && self.remaining_items == usize::MAX {
            WorldUploadBudget::UNBOUNDED
        } else {
            WorldUploadBudget {
                max_bytes: self.remaining_bytes.max(1),
                max_items: self.remaining_items.max(1),
            }
        }
    }
}

impl GpuScene {
    /// Allocate an empty persistent `Renderer` and `Projection` on `gpu.render_device`.
    /// All 3D worlds, actors, textures, and overlay surfaces admit incrementally afterwards
    /// without ever rebuilding pipelines or destroying GPU state mid-match.
    fn init(gpu: &GpuTarget, cut: FrameHeader, max_bytes: u64) -> Result<Self, PresentError> {
        let config = Config {
            size: gpu.size,
            format: gpu.format,
            shadow_size: 2048,
            batching: gpu.batching,
            timestamps: false,
            max_bytes,
        };
        let fog_size = [fog::FOG_GRID_SIZE; 2];
        let renderer = Renderer::empty(
            &gpu.render_device,
            config,
            Epoch::new(cut.epoch),
            cut.sequence,
            fog_size,
        )?;
        let empty_scene = Scene {
            epoch: Epoch::new(cut.epoch),
            first_sequence: cut.sequence,
            pages: &[],
            materials: &[],
            models: &[],
            fog_size,
            overlay: None,
        };
        let projection = Projection::new(&empty_scene, &gpu::limits())?;
        Ok(Self {
            epoch: cut.epoch,
            last_sequence: None,
            last_session: None,
            size: gpu.size,
            renderer,
            projection,
            pack_graph: None,
            last_synced_revision: u64::MAX,
            last_synced_assets: usize::MAX,
            world_admitted: false,
            admitted_world_link: None,
            admitted_world_groups: Vec::new(),
            forest: ForestSlots::default(),
            has_too_many_trees: false,
            world_upload_cursor: None,
            refused_world: Refusals::default(),
            last_world_stats: None,
            actor_models: BTreeMap::new(),
            refused_actors: Refusals::default(),
            actor_pool_caps: BTreeMap::new(),
            particle_models: BTreeMap::new(),
            refused_particle_models: Refusals::default(),
            blob_models: BTreeMap::new(),
            refused_blobs: Refusals::default(),
            drawn_blobs: Vec::new(),
            drawn_models: Vec::new(),
            missing_skins: BTreeSet::new(),
            scene_worlds: BTreeMap::new(),
            refused_scene_worlds: Refusals::default(),
            portrait_bg_pages: BTreeMap::new(),
            refused_backdrops: Refusals::default(),
            particle_pages: BTreeMap::new(),
            refused_particles: Refusals::default(),
            live_particles: LiveParticleEngine::default(),
            had_live_particles: false,
            untold: Vec::new(),
            lacks_room_for_effects: false,
            speaking: Vec::new(),
            last_anim_program_key: None,
            last_failed_anim_key: None,
            refused_poses: Vec::new(),
            has_overlay: false,
            has_underlay: false,
            overlay_page_generation: 0,
            overlay_atlas_generation: 0,
            overlay_glyph_side: 0,
            underlay_glyph_side: 0,
            #[cfg(feature = "snapshot")]
            base_overlay_pages: 0,
            uploaded_overlay_slots: BTreeSet::new(),
            awaited_overlay_slots: BTreeSet::new(),
            refused_overlay_slots: Refusals::default(),
            material_texture_slots: None,
            panel_textures: BTreeSet::new(),
            last_release_watermark: None,
            #[cfg(feature = "snapshot")]
            signature: None,
            #[cfg(feature = "snapshot")]
            initial_overlay_fallbacks: 0,
            #[cfg(feature = "snapshot")]
            initial_particle_failures: 0,
        })
    }

    /// How many bytes more the GPU has room for.
    fn room(&self) -> u64 {
        self.renderer.available_budget().remaining_payload_bytes
    }

    /// Whether a model could not be taken in, and could not now.
    fn has_failed(&self, link: Link<Model>, skin: u16) -> bool {
        self.refused_actors.stands(&(link, skin), self.room())
    }

    /// Whether something of the match that there was no room for may fit now.
    fn is_another_try_due(&self) -> bool {
        let room = self.room();
        self.refused_actors.any_is_due(room)
            || self.refused_particle_models.any_is_due(room)
            || self.refused_blobs.any_is_due(room)
            || self.refused_particles.any_is_due(room)
    }

    fn is_world_refused(&self) -> bool {
        self.refused_world.stands(&(), self.room())
    }

    /// Whether all has been done for a picture of the interface that can be done now.
    fn is_slot_settled(&self, slot: usize) -> bool {
        self.uploaded_overlay_slots.contains(&slot)
            || self.refused_overlay_slots.stands(&slot, self.room())
    }

    /// Whether all has been done for a picture that effects draw with that can be done now.
    fn is_page_settled(&self, link: Link<Texture>) -> bool {
        self.particle_pages.contains_key(&link) || self.refused_particles.stands(&link, self.room())
    }

    fn is_particle_model_settled(&self, key: &ParticleModelKey) -> bool {
        self.particle_models.contains_key(key)
            || self.refused_particle_models.stands(key, self.room())
    }

    fn admit_actor_model(
        &mut self,
        pack: &Pack,
        assets: &Assets,
        link: Link<Model>,
        skin: u16,
        is_hero: bool,
        residency_failures: &mut u64,
    ) -> Result<bool, PresentError> {
        let map_key = (link, skin);
        if self.actor_models.contains_key(&map_key) || self.has_failed(link, skin) {
            return Ok(false);
        }
        let capacity = actor_pool_capacity(is_hero);
        let spec = ModelPoolSpec {
            identity: actor_model_identity(pack.graph(), link, skin),
            link,
            material: None,
            is_faint: false,
            skin,
            mask: None,
            capacity,
        };
        match self.admit_model(pack, assets, spec, residency_failures)? {
            ModelAdmission::Pending => Ok(false),
            ModelAdmission::Refused(room) => {
                if self.refused_actors.refuse(map_key, room) {
                    let model = link;
                    tracing::warn!(
                        ?model,
                        skin,
                        room,
                        "no room for a model, its units stay unseen"
                    );
                }
                Ok(false)
            }
            ModelAdmission::Broken => {
                self.refused_actors.give_up(map_key);
                tracing::warn!(model = ?link, skin, "a model is broken, its units stay unseen");
                Ok(false)
            }
            ModelAdmission::Empty => {
                self.refused_actors.give_up(map_key);
                Ok(false)
            }
            ModelAdmission::Resident(resident_id) => {
                self.refused_actors.forget(&map_key);
                self.actor_models.insert(map_key, resident_id);
                self.actor_pool_caps.insert(resident_id, capacity);
                Ok(true)
            }
        }
    }

    fn admit_model(
        &mut self,
        pack: &Pack,
        assets: &Assets,
        spec: ModelPoolSpec,
        residency_failures: &mut u64,
    ) -> Result<ModelAdmission, PresentError> {
        let Some(asset_key) = pack.key(spec.link) else {
            return Ok(ModelAdmission::Pending);
        };
        let AssetState::Ready(model) = assets.get(asset_key) else {
            return Ok(ModelAdmission::Pending);
        };
        let is_dressed = spec.material.is_none_or(|link| {
            let key = pack.key(link);
            key.is_some_and(|key| assets.is_closure_resolved(pack, key))
        });
        if !is_dressed || !assets.is_closure_resolved(pack, asset_key) {
            return Ok(ModelAdmission::Pending);
        }
        let Some(lod) = model.levels().next() else {
            return Ok(ModelAdmission::Pending);
        };
        let mask = spec.mask.unwrap_or(model.default_mask);
        if model
            .visible(lod, mask)
            .all(|mesh| mesh.primitives.is_empty())
        {
            return Ok(ModelAdmission::Empty);
        }
        let avail = self.renderer.available_budget();
        let staging_bytes = UPLOAD_STAGING_BYTES.min(avail.remaining_payload_bytes as usize);
        let mut upload = Upload::new(pack, assets, staging_bytes);
        if avail.remaining_buckets == 0 || staging_bytes == 0 {
            *residency_failures = residency_failures.saturating_add(1);
            return Ok(ModelAdmission::Refused(avail.remaining_payload_bytes));
        }
        let staged = upload.model_for_renderer(
            &self.renderer,
            model,
            lod,
            mask,
            Dress {
                skin: usize::from(spec.skin),
                material: spec.material,
                is_faint: spec.is_faint,
            },
            spec.capacity as u32,
        );
        if let Err(err) = staged {
            *residency_failures = residency_failures.saturating_add(1);
            return Ok(ModelAdmission::refused_by(
                &err,
                avail.remaining_payload_bytes,
            ));
        }
        match upload.admit_into(
            &mut self.renderer,
            &mut self.projection,
            &gpu::limits(),
            &[spec.identity],
        ) {
            Ok(mapped) => Ok(mapped
                .first()
                .map_or(ModelAdmission::Pending, |&id| ModelAdmission::Resident(id))),
            Err(err) if is_recoverable_residency_error(&err) => {
                *residency_failures = residency_failures.saturating_add(1);
                Ok(ModelAdmission::refused_by(&err, self.room()))
            }
            Err(err) => Err(err.into()),
        }
    }

    /// Move the face of every actor that speaks, and rest those that have stopped. Returns how many
    /// did not fit their model. Those rest as well, for a frame is worth more than a face.
    fn move_faces<'a>(
        &mut self,
        actors: impl Iterator<Item = &'a ActorDraw>,
    ) -> Result<u64, PresentError> {
        let before = std::mem::take(&mut self.speaking);
        let mut refused = 0;
        for actor in actors.filter(|actor| !actor.face.is_empty()) {
            let DrawKey {
                instance_key, part, ..
            } = actor.draw_key;
            let instance =
                self.projection
                    .instance_id_for_part(actor.offscreen, instance_key, part);
            if let Some(id) = instance {
                match self.renderer.set_face(id, &actor.face) {
                    Ok(()) => self.speaking.push(id),
                    Err(gemdota2_render::Error::Invalid(_)) => refused += 1,
                    Err(error) => return Err(error.into()),
                }
            }
        }
        for id in before {
            if !self.speaking.contains(&id) {
                match self.renderer.set_face(id, &[]) {
                    // Whoever left takes its face along.
                    Ok(()) | Err(gemdota2_render::Error::Instance(_)) => {}
                    Err(error) => return Err(error.into()),
                }
            }
        }
        Ok(refused)
    }

    /// Go without the world of the match for now, and leave no part of it on the GPU.
    fn refuse_world(&mut self) -> Result<(), PresentError> {
        let _ = self.release_main_world()?;
        self.refused_world.refuse((), self.room());
        Ok(())
    }

    /// Release all resident and partially-uploaded main-world static groups and environment
    /// textures in place without destroying `Renderer`, overlay pages, or offscreen menu worlds.
    fn release_main_world(&mut self) -> Result<bool, PresentError> {
        let mut groups = std::mem::take(&mut self.admitted_world_groups);
        if let Some(cursor) = self.world_upload_cursor.take() {
            groups.extend_from_slice(cursor.admitted_groups());
        }
        let had_any = !groups.is_empty() || self.world_admitted;
        if !groups.is_empty() {
            let _ = self.renderer.release_world_groups(&groups);
        }
        if had_any {
            self.renderer.clear_main_world_env()?;
            self.renderer.prepare()?;
        }
        self.world_admitted = false;
        self.forest = ForestSlots::default();
        self.admitted_world_link = None;
        self.refused_world.forget_all();
        self.last_world_stats = None;
        self.last_release_watermark = None;
        Ok(had_any)
    }

    /// The entries that the worlds on the GPU are made of.
    fn world_part_slots(&self, pack: &Pack, assets: &Assets) -> BTreeSet<usize> {
        let of_match = self.world_admitted.then_some(self.admitted_world_link);
        let links = of_match.flatten().into_iter();
        let mut slots = BTreeSet::new();
        for link in links.chain(self.scene_worlds.keys().copied()) {
            if let Some(key) = pack.key(link)
                && let AssetState::Ready(world) = assets.get(key)
            {
                let chunks = world.chunks.iter().map(|chunk| chunk.id());
                let parts = world.instanced_parts().map(|part| part.id());
                slots.extend(chunks.chain(parts).filter_map(|id| pack.lookup(id)));
            }
        }
        slots
    }

    /// Everything is worth another try, for much has changed.
    fn forget_refusals(&mut self) {
        self.refused_world.forget_all();
        self.refused_actors.forget_all();
        self.refused_particle_models.forget_all();
        self.refused_blobs.forget_all();
        self.refused_scene_worlds.forget_all();
        self.refused_backdrops.forget_all();
        self.refused_particles.forget_all();
        self.refused_overlay_slots.forget_all();
    }

    /// What the match or the screen needs of all that is on the GPU. What is on the screen as a body
    /// stays by itself.
    fn find_kept(&self, client: &Client, pack: &Pack, assets: &Assets) -> Kept {
        let mut kept = Kept::default();
        // What the screen may ask for again at any time stays where it could not be read again.
        let pinned_slots = pinned_released_slots(&client.pinned_buckets(), assets);
        let is_pinned = |id| {
            pack.lookup(id)
                .is_some_and(|slot| pinned_slots.contains(&slot))
        };
        let bodies = client.cast().every_rig().flat_map(|(_, rig)| {
            let worn = rig.wearables.iter().map(|worn| (worn.model, worn.skin));
            worn.chain([(rig.model, rig.skin)])
        });
        let bodies = bodies.filter_map(|body| self.actor_models.get(&body));
        kept.models.extend(bodies);
        let actors = self.actor_models.iter();
        let actors = actors.filter(|((link, _), _)| is_pinned(link.id()));
        kept.models.extend(actors.map(|(_, model)| *model));
        let of_match: BTreeSet<_> = client.particle_models().iter().map(|m| m.link).collect();
        let drawn: BTreeSet<_> = self.drawn_models.iter().map(|drawn| drawn.key).collect();
        let pools = self.particle_models.iter().filter(|(key, _)| {
            of_match.contains(&key.link) || drawn.contains(key) || is_pinned(key.link.id())
        });
        kept.models.extend(pools.map(|(_, pool)| pool.model));
        kept.models.extend(
            self.drawn_blobs
                .iter()
                .filter_map(|key| self.blob_models.get(key).map(|pool| pool.model)),
        );

        let effects = client.particle_texture_links();
        let pages = self.particle_pages.iter().chain(&self.portrait_bg_pages);
        let pages = pages.filter(|(link, _)| {
            effects.contains(link) || self.panel_textures.contains(link) || is_pinned(link.id())
        });
        kept.pages.extend(pages.map(|(_, page)| *page));
        // The interface finds its pictures by the same keys.
        let pictures = uploaded_pictures(client, &self.uploaded_overlay_slots);
        let pictures = pictures.map(|link| pack_texture_residency_key(pack.graph(), link));
        let pages = pictures.filter_map(|key| self.renderer.resident_page_id(key));
        kept.pages.extend(pages);
        kept
    }

    /// Let go of all that nothing needs. Returns how many bytes that were, and the buckets that have to
    /// be loaded again before what went with them can come back.
    fn let_go(&mut self, client: &Client) -> Result<(u64, Vec<BucketId>), PresentError> {
        let app = client.session().app();
        let (Some(pack), Some(assets)) = (app.pack(), app.assets()) else {
            return Ok((0, Vec::new()));
        };
        let kept = self.find_kept(client, pack, assets);
        let bytes = self.renderer.release_unused(&mut self.projection, &kept);
        let mut gone = BTreeSet::new();
        let renderer = &self.renderer;
        self.actor_models.retain(|&(link, _), model| {
            let stays = renderer.is_model_resident(*model);
            if !stays {
                gone.insert(link);
            }
            stays
        });
        self.actor_pool_caps
            .retain(|&model, _| renderer.is_model_resident(model));
        self.particle_models.retain(|key, pool| {
            let stays = renderer.is_model_resident(pool.model);
            if !stays {
                gone.insert(key.link);
            }
            stays
        });
        self.blob_models
            .retain(|_, pool| renderer.is_model_resident(pool.model));
        for pages in [&mut self.particle_pages, &mut self.portrait_bg_pages] {
            pages.retain(|&link, page| {
                let key = pack_texture_residency_key(pack.graph(), link);
                renderer.resident_page_id(key) == Some(*page)
            });
        }
        self.last_release_watermark = None;
        self.last_synced_revision = u64::MAX;
        // Another model may have the numbers of one that the poses were computed for.
        self.last_anim_program_key = None;
        self.last_failed_anim_key = None;
        #[cfg(feature = "snapshot")]
        {
            self.signature = None;
        }
        self.renderer.prepare()?;
        let lost = self.find_lost_buckets(client, pack, assets, &gone);
        Ok((bytes, lost))
    }

    /// The buckets holding any released CPU copy of an entry that is no longer resident on the GPU
    /// (including buckets whose entry still has an intact copy in another bucket, because a later
    /// eviction of that other bucket could fall back to the released copy). `gone` are the models
    /// that were let go of in one shape at least.
    fn find_lost_buckets(
        &self,
        client: &Client,
        pack: &Pack,
        assets: &Assets,
        gone: &BTreeSet<Link<Model>>,
    ) -> Vec<BucketId> {
        let graph = pack.graph();
        let of_worlds = self.world_part_slots(pack, assets);
        let pictures: BTreeSet<_> =
            uploaded_pictures(client, &self.uploaded_overlay_slots).collect();
        let actors = self.actor_models.keys().map(|&(link, _)| link);
        let of_effects = self.particle_models.keys().map(|key| key.link);
        let models: BTreeSet<_> = actors.chain(of_effects).collect();
        let is_held = |slot: usize| {
            let Some(id) = pack.entry_id(slot) else {
                return true;
            };
            match id.kind() {
                Kind::Texture => {
                    let link = Link::<Texture>::from_digest(id.digest());
                    self.renderer.has_pack_texture_resident(graph, link)
                        || self.renderer.has_pack_env_or_sky_resident(graph, link)
                        || pictures.contains(&link)
                }
                Kind::Model => {
                    let link = Link::<Model>::from_digest(id.digest());
                    of_worlds.contains(&slot) || models.contains(&link) && !gone.contains(&link)
                }
                Kind::WorldChunk => of_worlds.contains(&slot),
                // Rigs keep the clips they have read.
                _ => true,
            }
        };
        lost_buckets_from_released(pack, assets, is_held)
    }

    /// Enable primary overlay and world-bar underlay surfaces once mounted.
    fn ensure_overlay_surfaces(&mut self, client: &Client) -> Result<bool, PresentError> {
        let mut enabled = false;
        if client.has_overlay() && !self.has_overlay {
            let glyph_side = client.overlay_glyph_atlas_side();
            let glyph_bytes = vec![0u8; (glyph_side * glyph_side) as usize];
            let glyph_atlas = Page {
                size: [glyph_side; 2],
                display: [glyph_side; 2],
                layers: 1,
                mips: 1,
                format: PageFormat::R8Unorm,
                data: &glyph_bytes,
            };
            self.renderer
                .ensure_overlay(&glyph_atlas, gemdota2_client::hud::DEFAULT_OVERLAY_CAPACITY)?;
            self.has_overlay = true;
            self.overlay_glyph_side = glyph_side;
            self.uploaded_overlay_slots.clear();
            self.awaited_overlay_slots.clear();
            self.refused_overlay_slots.forget_all();
            self.overlay_page_generation = client.overlay_page_generation();
            self.overlay_atlas_generation = client.overlay_atlas_generation();
            enabled = true;
        }
        if client.has_world_overlay() && !self.has_underlay {
            let glyph_side = client.world_overlay_glyph_atlas_side();
            let glyph_bytes = vec![0u8; (glyph_side * glyph_side) as usize];
            let glyph_atlas = Page {
                size: [glyph_side; 2],
                display: [glyph_side; 2],
                layers: 1,
                mips: 1,
                format: PageFormat::R8Unorm,
                data: &glyph_bytes,
            };
            self.renderer.ensure_underlay(&glyph_atlas, 4096)?;
            self.has_underlay = true;
            self.underlay_glyph_side = glyph_side;
            enabled = true;
        }
        Ok(enabled)
    }

    /// Single unified world-admission path shared by one-shot and chunked transitions.
    /// Returns `(world_done, mutated_3d)`.
    fn admit_target_world(
        &mut self,
        pack: &Pack,
        assets: &Assets,
        desc: Option<&BootDescriptor>,
        target_map: Option<dotaoss_proto::MapId>,
        budget: &mut TransitionBudget,
        counters: &mut ResidencyCounters<'_>,
    ) -> Result<(bool, bool), PresentError> {
        if self.is_world_refused() {
            return Ok((false, false));
        }
        let map_assets = gemdota2_client::hydrate::active_map_assets(desc, target_map);
        let desc_world = map_assets.as_ref().map(|m| m.world);
        if self.world_admitted && self.admitted_world_link == desc_world {
            return Ok((true, false));
        }
        let world_key = if desc.is_some() {
            desc_world.and_then(|link| pack.key(link))
        } else {
            pack.keys::<World>().next()
        };
        let flow_resolved = map_assets
            .as_ref()
            .and_then(|m| m.water_flow)
            .and_then(|link| pack.key(link))
            .is_none_or(|key| !matches!(assets.get(key), AssetState::Pending));
        let Some(wkey) = world_key else {
            return Ok((true, false));
        };
        let AssetState::Ready(world) = assets.get(wkey) else {
            return Ok((false, false));
        };
        if !flow_resolved || !assets.is_closure_resolved(pack, wkey) {
            return Ok((false, false));
        }
        if budget.exhausted() {
            return Ok((false, false));
        }
        let avail = self.renderer.available_budget();
        let staging_bytes = UPLOAD_STAGING_BYTES.min(avail.remaining_payload_bytes as usize);
        if avail.remaining_buckets == 0 || staging_bytes == 0 {
            tracing::warn!(
                remaining_buckets = avail.remaining_buckets,
                remaining_payload_bytes = avail.remaining_payload_bytes,
                "world admission skipped due to exhausted GPU budget"
            );
            self.refuse_world()?;
            *counters.residency_failures = counters.residency_failures.saturating_add(1);
            return Ok((false, true));
        }
        if self
            .world_upload_cursor
            .as_ref()
            .is_some_and(|cursor| cursor.target_link() != desc_world)
        {
            let _ = self.release_main_world()?;
        }
        let cursor = self
            .world_upload_cursor
            .get_or_insert_with(|| WorldUploadCursor::new(world, desc_world));
        let mut upload = Upload::new(pack, assets, staging_bytes);
        if let Some(flow) =
            gemdota2_client::hydrate::ready_water_flow(pack, assets, desc, target_map)
        {
            upload = upload.with_water_flow(flow);
        }
        let sim_offset_q16 = world
            .map_frame
            .or_else(|| map_assets.as_ref().and_then(|m| m.map_frame))
            .map_or([0, 0], gemdota2_assets::MapFrame::sim_offset_q16);
        let world_budget = budget.world_budget();
        match upload.admit_world_step(
            &mut self.renderer,
            world,
            WorldAdmissionSpec {
                world_tag: b"world.chunk.",
                world_link: desc_world,
                sim_offset_q16,
                offscreen: false,
            },
            cursor,
            world_budget,
        ) {
            Ok(Some(handle)) => {
                budget.charge(cursor.last_step_bytes(), 1);
                self.last_world_stats = Some(handle.stats);
                self.world_admitted = true;
                self.admitted_world_link = desc_world;
                self.admitted_world_groups = handle.group_keys;
                self.forest = handle.forest;
                self.world_upload_cursor = None;
                Ok((true, true))
            }
            Ok(None) => {
                budget.charge(cursor.last_step_bytes(), 1);
                Ok((false, true))
            }
            Err(err) if is_recoverable_residency_error(&err) => {
                tracing::warn!(error = %err, "world admission failed; releasing partial world");
                self.refuse_world()?;
                *counters.residency_failures = counters.residency_failures.saturating_add(1);
                Ok((false, true))
            }
            Err(err) => Err(err.into()),
        }
    }

    /// Incrementally admit newly-ready overlay surfaces, world geometry, actor rigs, and
    /// particle textures into `Resident`, then flush via `Renderer::prepare`.
    fn sync_residency(
        &mut self,
        client: &Client,
        budget: &mut TransitionBudget,
        counters: &mut ResidencyCounters<'_>,
    ) -> Result<SyncOutcome, PresentError> {
        let mut outcome = SyncOutcome {
            overlay_enabled: self.ensure_overlay_surfaces(client)?,
            mutated_3d: false,
        };
        let app = client.session().app();
        let (pack_opt, assets_opt) = (app.pack(), app.assets());

        // 2. Sync overlay page generation; upload any manually added `OverlayPageSource::Owned`
        // pages eagerly while keeping `OverlayPageSource::Pack` stock images sparse on-demand.
        if self.has_overlay {
            self.sync_overlay_generation(client);
            let base = OVERLAY_STATIC_PAGE_BASE as usize;
            let owned_slots: Vec<usize> = client
                .overlay_page_entries()
                .iter()
                .enumerate()
                .skip(base)
                .filter(|(idx, entry)| {
                    matches!(entry, OverlayPageSource::Owned(_)) && !self.is_slot_settled(*idx)
                })
                .map(|(idx, _)| idx)
                .collect();
            if !owned_slots.is_empty() {
                self.upload_overlay_slots(client, pack_opt, assets_opt, &owned_slots, counters)?;
            }
        }

        let (Some(pack), Some(assets)) = (pack_opt, assets_opt) else {
            return Ok(outcome);
        };
        let graph = pack.graph();
        let revision = client.scene_revision();
        let assets_resolved = assets.census().ready + assets.census().missing;
        let active_match_phase = matches!(
            client.phase(),
            Phase::Starting | Phase::Playing | Phase::Ended(_)
        );
        let needs_main_world = !self.world_admitted
            && !self.is_world_refused()
            && (active_match_phase || pack.boot_descriptor_key().is_none());
        if client.pending_transition_target().is_none()
            && self.world_upload_cursor.is_none()
            && !needs_main_world
            && !self.is_another_try_due()
            && !client.holding_live_match_surface()
            && !self.renderer.needs_prepare()
            && self.pack_graph == Some(graph)
            && self.last_synced_revision == revision
            && self.last_synced_assets == assets_resolved
        {
            return Ok(outcome);
        }
        self.pack_graph = Some(graph);
        let desc = app.boot_descriptor();

        // While a local-match transition is Waiting, `admit_transition_gpu_step` drives all 3D
        // staging under the shared per-frame `budget`.
        if client.pending_transition_target().is_some() {
            return Ok(outcome);
        }

        let room = self.room();
        let due_actors = self.refused_actors.due(room);
        let due_particle_models = self.refused_particle_models.due(room);
        let due_particles = self.refused_particles.due(room);

        // 3. Admit newly-ready actor & wearable models whose closures are resolved.
        for (_tpl, rig) in client.cast().every_rig() {
            if budget.exhausted() {
                break;
            }
            let before_bytes = self.renderer.resident_bytes();
            if self.admit_actor_model(
                pack,
                assets,
                rig.model,
                rig.skin,
                rig.is_hero,
                counters.residency_failures,
            )? {
                outcome.mutated_3d = true;
                let delta = self.renderer.resident_bytes().saturating_sub(before_bytes);
                budget.charge(delta.max(1), 1);
            }
            if rig.is_hero && self.actor_models.contains_key(&(rig.model, rig.skin)) {
                for w in &rig.wearables {
                    if budget.exhausted() {
                        break;
                    }
                    let before_w = self.renderer.resident_bytes();
                    if self.admit_actor_model(
                        pack,
                        assets,
                        w.model,
                        w.skin,
                        true,
                        counters.residency_failures,
                    )? {
                        outcome.mutated_3d = true;
                        let delta = self.renderer.resident_bytes().saturating_sub(before_w);
                        budget.charge(delta.max(1), 1);
                    }
                }
            }
        }

        // 4. Admit the main map world once in a match (or for descriptorless packs) via the single
        //    unified `admit_target_world` helper.
        let active_match_phase = matches!(
            client.phase(),
            Phase::Starting | Phase::Playing | Phase::Ended(_)
        );
        if !self.world_admitted
            && !self.is_world_refused()
            && (active_match_phase || desc.is_none())
        {
            let (_done, world_mutated) = self.admit_target_world(
                pack,
                assets,
                desc,
                client.active_map_id(),
                budget,
                counters,
            )?;
            outcome.mutated_3d |= world_mutated;
        }

        let (_, admitted) =
            self.admit_particle_models(client, pack, assets, budget, counters.residency_failures)?;
        outcome.mutated_3d |= admitted;

        // 5. Admit newly-ready particle sprite textures (bounded by `budget` while holding).
        for &link in client.particle_texture_links() {
            if self.is_page_settled(link) {
                continue;
            }
            if budget.exhausted() {
                break;
            }
            let before_bytes = self.renderer.resident_bytes();
            if self.admit_particle_texture(
                pack,
                assets,
                graph,
                link,
                counters.particle_upload_failures,
                counters.residency_failures,
            )? {
                outcome.mutated_3d = true;
                let delta = self.renderer.resident_bytes().saturating_sub(before_bytes);
                budget.charge(delta.max(1), 1);
            }
        }
        if !budget.exhausted() {
            self.refused_actors.forget_unasked(due_actors);
            self.refused_particle_models
                .forget_unasked(due_particle_models);
            self.refused_particles.forget_unasked(due_particles);
        }

        self.renderer.prepare()?;
        // What the budget of this frame left out is for the next one.
        if self.has_pages_of_effects(client) {
            self.last_synced_revision = revision;
            self.last_synced_assets = assets_resolved;
        }
        Ok(outcome)
    }

    /// Whether every loaded picture the match's effects draw with is on the GPU, as far as there is
    /// room for it.
    fn has_pages_of_effects(&self, client: &Client) -> bool {
        let mut links = client.particle_texture_links().iter();
        links.all(|link| self.is_page_settled(*link))
    }

    fn sync_overlay_generation(&mut self, client: &Client) {
        let generation = client.overlay_page_generation();
        if self.overlay_page_generation != generation {
            self.renderer.reset_overlay_static_pages();
            self.uploaded_overlay_slots.clear();
            self.awaited_overlay_slots.clear();
            self.refused_overlay_slots.forget_all();
            self.overlay_page_generation = generation;
        }
    }

    fn upload_overlay_slots(
        &mut self,
        client: &Client,
        pack_opt: Option<&Pack>,
        assets_opt: Option<&Assets>,
        slots: &[usize],
        counters: &mut ResidencyCounters<'_>,
    ) -> Result<(), PresentError> {
        self.sync_overlay_generation(client);
        let entries = client.overlay_page_entries();
        let keys = client.overlay_page_keys();
        for &idx in slots {
            if idx < OVERLAY_STATIC_PAGE_BASE as usize
                || idx >= entries.len()
                || self.is_slot_settled(idx)
            {
                continue;
            }
            let entry = &entries[idx];
            if let (OverlayPageSource::Pack(link), Some(pack), Some(assets)) =
                (entry, pack_opt, assets_opt)
                && pack
                    .key(*link)
                    .is_some_and(|key| matches!(assets.get(key), AssetState::Pending))
            {
                // Nothing stands in for it under its own key, and the slot is asked for again.
                if self.awaited_overlay_slots.insert(idx) {
                    self.renderer.set_overlay_page_placeholder_at(idx)?;
                }
                continue;
            }
            self.awaited_overlay_slots.remove(&idx);
            let (cache_key, meta) = match entry {
                OverlayPageSource::Pack(link) => {
                    pack_opt
                        .zip(assets_opt)
                        .map_or((None, None), |(pack, assets)| {
                            (
                                Some(pack_texture_residency_key(pack.graph(), *link)),
                                texture_page_meta(pack, assets, *link).ok(),
                            )
                        })
                }
                OverlayPageSource::Owned(page) => (
                    keys.get(idx).copied(),
                    Some(TexturePageMeta {
                        size: page.size,
                        display: page.display,
                        layers: page.layers,
                        mips: page.mips,
                        format: page.format,
                    }),
                ),
                OverlayPageSource::GlyphAtlas | OverlayPageSource::Dynamic(_) => (None, None),
            };
            let fallbacks = &mut *counters.overlay_upload_fallbacks;
            match self
                .renderer
                .set_overlay_page_cached_lazy(idx, cache_key, meta, || {
                    let (page, _) = stage_overlay_page(
                        entry,
                        keys.get(idx).copied(),
                        pack_opt,
                        assets_opt,
                        fallbacks,
                    );
                    page
                }) {
                Ok(_) => {}
                Err(err) if is_recoverable_residency_error(&err) => {
                    *counters.overlay_upload_fallbacks =
                        counters.overlay_upload_fallbacks.saturating_add(1);
                    *counters.residency_failures = counters.residency_failures.saturating_add(1);
                    self.renderer.set_overlay_page_placeholder_at(idx)?;
                    self.refused_overlay_slots.refuse(idx, self.room());
                    continue;
                }
                Err(err) => return Err(err.into()),
            }
            self.uploaded_overlay_slots.insert(idx);
        }
        Ok(())
    }

    /// Execute one bounded pipelined GPU staging step for a pending local-match transition
    /// sharing one `TransitionBudget` across pre-admitted actor models, world chunks, and
    /// particle textures. Returns `(all_done, overlay_enabled, mutated_3d)`.
    fn admit_transition_gpu_step(
        &mut self,
        client: &Client,
        target_map: dotaoss_proto::MapId,
        budget: &mut TransitionBudget,
        counters: &mut ResidencyCounters<'_>,
    ) -> Result<(bool, bool, bool), PresentError> {
        let overlay_enabled = self.ensure_overlay_surfaces(client)?;
        let mut mutated_3d = false;
        let app = client.session().app();
        let (pack_opt, assets_opt) = (app.pack(), app.assets());
        if self.has_overlay {
            self.sync_overlay_generation(client);
            let initial_hud_pages = client.hud_initial_overlay_pages();
            if !initial_hud_pages.is_empty() {
                self.upload_overlay_slots(
                    client,
                    pack_opt,
                    assets_opt,
                    initial_hud_pages,
                    counters,
                )?;
            }
        }
        let overlays_done = true;

        let (Some(pack), Some(assets)) = (pack_opt, assets_opt) else {
            return Ok((overlays_done, overlay_enabled, mutated_3d));
        };
        let graph = pack.graph();
        self.pack_graph = Some(graph);
        let desc = app.boot_descriptor();

        // 1. Pre-admit planned actor & wearable models FIRST (bounded to <= 32 MiB so world
        //    staging is never starved, while keeping actor slots below tail-allocated world slots
        //    so `release_main_world()` reclaims 100% of world slot ranges with zero slot holes).
        let mut actors_done = true;
        let actor_cap = budget.remaining_bytes.min(32 << 20);
        let mut actor_used_bytes = 0_u64;
        for (tpl, rig) in client.cast().every_rig() {
            if !client.is_template_planned_for_pending(tpl) {
                continue;
            }
            let needs_base = !self.actor_models.contains_key(&(rig.model, rig.skin))
                && !self.has_failed(rig.model, rig.skin);
            if needs_base {
                if budget.exhausted() || actor_used_bytes >= actor_cap {
                    actors_done = false;
                    break;
                }
                let before_bytes = self.renderer.resident_bytes();
                if self.admit_actor_model(
                    pack,
                    assets,
                    rig.model,
                    rig.skin,
                    rig.is_hero,
                    counters.residency_failures,
                )? {
                    mutated_3d = true;
                    let delta = self
                        .renderer
                        .resident_bytes()
                        .saturating_sub(before_bytes)
                        .max(1);
                    actor_used_bytes = actor_used_bytes.saturating_add(delta);
                    budget.charge(delta, 1);
                } else if !self.has_failed(rig.model, rig.skin) {
                    actors_done = false;
                }
            }
            if rig.is_hero && self.actor_models.contains_key(&(rig.model, rig.skin)) {
                for w in &rig.wearables {
                    let needs_w = !self.actor_models.contains_key(&(w.model, w.skin))
                        && !self.has_failed(w.model, w.skin);
                    if !needs_w {
                        continue;
                    }
                    if budget.exhausted() || actor_used_bytes >= actor_cap {
                        actors_done = false;
                        break;
                    }
                    let before_bytes = self.renderer.resident_bytes();
                    if self.admit_actor_model(
                        pack,
                        assets,
                        w.model,
                        w.skin,
                        true,
                        counters.residency_failures,
                    )? {
                        mutated_3d = true;
                        let delta = self
                            .renderer
                            .resident_bytes()
                            .saturating_sub(before_bytes)
                            .max(1);
                        actor_used_bytes = actor_used_bytes.saturating_add(delta);
                        budget.charge(delta, 1);
                    } else if !self.has_failed(w.model, w.skin) {
                        actors_done = false;
                    }
                }
            }
        }

        let (models_done, admitted) =
            self.admit_particle_models(client, pack, assets, budget, counters.residency_failures)?;
        mutated_3d |= admitted;

        // 2. Bounded chunked world admission SECOND (at the tail of `slots`) + one-shot
        //    geometry flush when the full world completes.
        let was_world_admitted = self.world_admitted;
        let (world_done, world_mutated) =
            self.admit_target_world(pack, assets, desc, Some(target_map), budget, counters)?;
        mutated_3d |= world_mutated;
        if !was_world_admitted && self.world_admitted {
            self.renderer.flush_completed_world();
        }

        // 3. Bounded particle sprite texture admission within the same frame budget.
        let mut particles_done = true;
        for &link in client.particle_texture_links() {
            if self.is_page_settled(link) {
                continue;
            }
            if budget.exhausted() {
                particles_done = false;
                break;
            }
            let before_bytes = self.renderer.resident_bytes();
            if self.admit_particle_texture(
                pack,
                assets,
                graph,
                link,
                counters.particle_upload_failures,
                counters.residency_failures,
            )? {
                mutated_3d = true;
                let delta = self.renderer.resident_bytes().saturating_sub(before_bytes);
                budget.charge(delta.max(1), 1);
            } else if !self.is_page_settled(link) {
                particles_done = false;
            }
        }

        let all_done = overlays_done
            && actors_done
            && models_done
            && world_done
            && particles_done
            && !self.is_world_refused();
        if mutated_3d {
            if all_done {
                self.renderer.prepare()?;
            } else {
                self.renderer.sync_slots()?;
            }
        }
        Ok((all_done, overlay_enabled, mutated_3d))
    }

    /// Evaluate at `time` the live effects that have started by then, on the GPU where
    /// `Renderer::draw_evaluated` reads them.
    fn dispatch_particles(
        &mut self,
        client: &mut Client,
        render_device: &RenderDevice,
        time: GameTime,
        residency_failures: &mut u64,
    ) -> Result<LiveDispatchOutcome, PresentError> {
        let mut actions = std::mem::take(&mut self.untold);
        actions.extend(client.take_effect_actions_at(time.micros()));
        let effects = client.live_effects();
        let started: Vec<_> = effects
            .filter(|effect| effect.start.at.micros() <= time.micros())
            .map(|effect| (effect, self.resident_sprites(effect)))
            .collect();
        let inputs: Vec<LiveEffectInput<'_>> = started
            .iter()
            .map(|(effect, sprites)| LiveEffectInput {
                start: effect.start,
                definition: Arc::clone(&effect.tree.definition),
                launch: effect.launch.as_deref(),
                points: &effect.points,
                sprites,
                is_let_go: effect.is_let_go(),
            })
            .collect();
        let eval_bytes = self.live_particles.storage_bytes();
        let draw_copy_bytes = self.renderer.particle_draw_bytes();
        let free_for_live = self.renderer.max_bytes().saturating_sub(
            self.renderer
                .resident_bytes()
                .saturating_sub(eval_bytes)
                .saturating_sub(draw_copy_bytes),
        );
        // Reserve 25% of live particle headroom for `copy_live` draw buffers (never below
        // already-allocated evaluator bytes) so evaluator growth cannot starve draw copies.
        let copy_reserve = (free_for_live / 4)
            .max(draw_copy_bytes)
            .min(free_for_live.saturating_sub(eval_bytes));
        let eval_headroom = free_for_live.saturating_sub(copy_reserve);
        let outcome = match self.live_particles.dispatch(
            render_device,
            time,
            &inputs,
            &actions,
            eval_headroom,
        ) {
            Ok(outcome) => {
                self.lacks_room_for_effects = false;
                outcome
            }
            Err(err) if is_recoverable_residency_error(&err) => {
                // It may stay so for many frames, and is one failure.
                if !std::mem::replace(&mut self.lacks_room_for_effects, true) {
                    *residency_failures = residency_failures.saturating_add(1);
                }
                actions.retain(|cue| inputs.iter().any(|input| input.start.id == cue.effect));
                self.untold = actions;
                LiveDispatchOutcome::default()
            }
            Err(err) => return Err(err.into()),
        };
        if let Err(err) = self
            .renderer
            .set_external_particle_bytes(self.live_particles.storage_bytes())
        {
            if is_recoverable_residency_error(&err) {
                *residency_failures = residency_failures.saturating_add(1);
            } else {
                return Err(err.into());
            }
        }
        self.drawn_models = self.find_drawn_models(client);
        let admitted_models = self.admit_drawn_models(client, residency_failures)?;
        let admitted_blobs = self.sync_drawn_blobs(client, residency_failures)?;
        let admitted = admitted_models || admitted_blobs;
        #[cfg(feature = "snapshot")]
        if admitted {
            self.signature = None;
        }
        #[cfg(not(feature = "snapshot"))]
        let _ = admitted;
        Ok(outcome)
    }

    /// The sprites of an effect whose textures are on the GPU, with their pages filled in.
    fn resident_sprites(&self, effect: &LiveEffect) -> Vec<LiveSystemSprite> {
        let sprites = effect.tree.sprites.iter();
        let resident = sprites.filter_map(|sprite| {
            let draw = self.on_pages(sprite.texture, sprite.layer, sprite.draw)?;
            Some(LiveSystemSprite {
                system: sprite.system,
                renderer: sprite.renderer,
                draw: SpriteDraw {
                    // What marks a unit shows also where nothing else is seen.
                    ignore_fow: effect.is_selection() || effect.is_marker(),
                    ..draw
                },
            })
        });
        resident.collect()
    }

    /// `draw` with the pages of its textures filled in, or None while the first is not on the
    /// GPU. It goes without the second until that is.
    fn on_pages(
        &self,
        texture: Link<Texture>,
        layer: Option<Link<Texture>>,
        draw: SpriteDraw,
    ) -> Option<SpriteDraw> {
        let page = |link| self.particle_pages.get(&link).copied();
        let mut draw = SpriteDraw {
            page: page(texture)?,
            ..draw
        };
        let over = draw.look.layer.zip(layer.and_then(page));
        draw.look.layer = over.map(|(layer, page)| TextureLayer { page, ..layer });
        Some(draw)
    }

    /// The loaded model each particle of the last dispatch draws. One that picked parts which are
    /// empty draws none.
    fn find_drawn_models(&self, client: &Client) -> Vec<DrawnModel> {
        let live = self.live_particles.models().iter();
        let drawn = live.filter_map(|live| {
            let mut effects = client.live_effects();
            let effect = effects.find(|effect| effect.start.id == live.key.effect)?;
            let mut models = effect.tree.models.iter();
            let slots = (live.asset, live.material);
            let (_, listed) = models.find(|(own, _)| *own == slots)?;
            let model = client.model(listed.link)?;
            Some(DrawnModel {
                live: *live,
                key: ParticleModelKey {
                    link: listed.link,
                    material: listed.material,
                    skin: model.picked_skin(live.skin),
                    mask: mesh_groups(model, live.parts)?,
                    is_laid: live.is_laid,
                    is_faint: live.is_faint,
                },
                pose: client.particle_pose(model, live.playing),
            })
        });
        drawn.collect()
    }

    /// Has the bodies of units painted as the status effects of the last dispatch paint them. Returns
    /// the number of the look of each unit that has one.
    fn show_paints(&mut self, client: &Client) -> Result<BTreeMap<InstanceKey, u16>, PresentError> {
        let app = client.session().app();
        let (Some(pack), Some(assets)) = (app.pack(), app.assets()) else {
            return Ok(BTreeMap::new());
        };
        let mut looks = Vec::new();
        let mut numbers = BTreeMap::new();
        for (bearer, _, paint, mut draw) in self.find_paints(client) {
            let pictures = [
                (StatusPicture::Warp, paint.warp, &mut draw.warp),
                (StatusPicture::Detail, paint.detail, &mut draw.detail),
            ];
            for (of, link, shown) in pictures {
                if let Some(link) = link {
                    *shown = self.admit_status_picture(pack, assets, of, link)?;
                }
            }
            numbers.insert(bearer, looks.len() as u16);
            looks.push(draw);
        }
        self.renderer.set_status_looks(&looks);
        Ok(numbers)
    }

    /// What paints each unit, without its pictures: the effect, and how. Of all that does only the
    /// foremost shows.
    fn find_paints<'a>(&self, client: &'a Client) -> Vec<Paint<'a>> {
        type Foremost<'a> = ((bool, bool, i64), &'a str, SystemPaint, StatusDraw);
        let mut foremost: BTreeMap<InstanceKey, Foremost<'_>> = BTreeMap::new();
        for live in self.live_particles.paints() {
            let mut effects = client.live_effects();
            let effect = effects.find(|effect| effect.start.id == live.key.effect);
            let Some((effect, (bearer, rank))) = effect.and_then(|one| Some((one, one.worn_by()?)))
            else {
                continue;
            };
            let place = (live.key.system, live.key.renderer);
            let mut paints = effect.tree.paints.iter();
            let paint = paints.find(|paint| (paint.system, paint.renderer) == place);
            let Some(paint) = paint else {
                continue;
            };
            let draw = status_draw(&live.look);
            let key = key_of(bearer);
            if foremost
                .get(&key)
                .is_none_or(|(before, ..)| *before <= rank)
            {
                foremost.insert(key, (rank, &effect.tree.definition.path, *paint, draw));
            }
        }
        let shown = foremost.into_iter().take(MAX_STATUS_LOOKS);
        let shown = shown.map(|(key, (_, effect, paint, draw))| (key, effect, paint, draw));
        shown.collect()
    }

    /// The key of a picture of a status effect, once it is on the GPU.
    fn admit_status_picture(
        &mut self,
        pack: &Pack,
        assets: &Assets,
        of: StatusPicture,
        link: Link<Texture>,
    ) -> Result<Option<ResidencyKey>, PresentError> {
        let key = pack_texture_residency_key(pack.graph(), link);
        if self.renderer.has_status_picture(of, key) {
            return Ok(Some(key));
        }
        // One that is still on its way is asked for again in the next frame.
        let Ok((page, is_packed)) = status_page(pack, assets, link) else {
            return Ok(None);
        };
        let page = (&page, is_packed);
        let is_there = self.renderer.admit_status_picture(of, key, page)?;
        Ok(is_there.then_some(key))
    }

    /// Triangulate and admit or update at most one resident GPU mesh per live
    /// `(effect, system, renderer)` `C_OP_RenderBlobs` emitter.
    fn sync_drawn_blobs(
        &mut self,
        client: &Client,
        residency_failures: &mut u64,
    ) -> Result<bool, PresentError> {
        self.drawn_blobs.clear();
        let blobs = self.live_particles.blobs();
        if blobs.is_empty() {
            return Ok(false);
        }
        let app = client.session().app();
        let (Some(pack), Some(assets)) = (app.pack(), app.assets()) else {
            return Ok(false);
        };
        let mut wanted: Vec<(BlobKey, u64, Link<Material>, usize)> = Vec::new();
        for (idx, blob) in blobs.iter().enumerate() {
            let Some(effect) = client
                .live_effects()
                .find(|effect| effect.start.id == blob.effect)
            else {
                continue;
            };
            let Some(&(_, mat_link)) = effect
                .tree
                .blob_materials
                .iter()
                .find(|(slot, _)| *slot == blob.material)
            else {
                continue;
            };
            let key = (blob.effect, blob.system, blob.renderer);
            let sig = blobs::signature(mat_link, blob);
            wanted.push((key, sig, mat_link, idx));
        }
        let mut mutated = false;
        for (key, sig, mat_link, idx) in wanted {
            let room = self.room();
            if let Some(&existing) = self.blob_models.get(&key) {
                if existing.material != mat_link {
                    // Omit for this frame so `reap_ended_blobs` releases the old material pool.
                    continue;
                }
                if existing.sig == sig {
                    self.drawn_blobs.push(key);
                    continue;
                }
                if self.refused_blobs.stands(&key, room) {
                    self.drawn_blobs.push(key);
                    continue;
                }
                let Some(mesh) = blobs::build_mesh(&self.live_particles.blobs()[idx]) else {
                    continue;
                };
                match self.renderer.update_model_mesh(
                    existing.identity.key,
                    &mesh.vertices,
                    &mesh.indices,
                ) {
                    Ok(()) => {
                        if let Some(pool) = self.blob_models.get_mut(&key) {
                            pool.sig = sig;
                            pool.origin = mesh.origin;
                            pool.reach = mesh.reach;
                            pool.tint = mesh.tint;
                        }
                        self.refused_blobs.forget(&key);
                        self.drawn_blobs.push(key);
                        mutated = true;
                    }
                    Err(err) if is_recoverable_residency_error(&err) => {
                        if self.refused_blobs.refuse(key, room) {
                            *residency_failures = residency_failures.saturating_add(1);
                        }
                        self.drawn_blobs.push(key);
                    }
                    Err(err) => return Err(err.into()),
                }
                continue;
            }
            if self.refused_blobs.stands(&key, room) {
                continue;
            }
            let Some(mat_key) = pack.key(mat_link) else {
                continue;
            };
            if !assets.is_closure_resolved(pack, mat_key) {
                continue;
            }
            let Some(mesh) = blobs::build_mesh(&self.live_particles.blobs()[idx]) else {
                continue;
            };
            let avail = self.renderer.available_budget();
            let staging_bytes = UPLOAD_STAGING_BYTES.min(avail.remaining_payload_bytes as usize);
            if avail.remaining_buckets == 0 || staging_bytes == 0 {
                if self.refused_blobs.refuse(key, room) {
                    *residency_failures = residency_failures.saturating_add(1);
                }
                continue;
            }
            let mut upload = Upload::new(pack, assets, staging_bytes);
            if let Err(err) = upload.mesh_for_renderer(
                &self.renderer,
                mesh.vertices,
                mesh.indices,
                mat_link,
                true,
                1,
            ) {
                if is_recoverable_residency_error(&err) {
                    if self.refused_blobs.refuse(key, room) {
                        *residency_failures = residency_failures.saturating_add(1);
                    }
                } else {
                    self.refused_blobs.give_up(key);
                }
                continue;
            }
            let mut id_bytes = [0u8; 16];
            id_bytes[..8].copy_from_slice(&key.0.get().to_le_bytes());
            id_bytes[8..12].copy_from_slice(&key.1.to_le_bytes());
            id_bytes[12..16].copy_from_slice(&key.2.to_le_bytes());
            let identity = Identity::in_pack(b"particle.blob.", pack.graph(), &id_bytes);
            match upload.admit_into(
                &mut self.renderer,
                &mut self.projection,
                &gpu::limits(),
                &[identity],
            ) {
                Ok(mapped) => {
                    if let Some(&model) = mapped.first() {
                        self.renderer.hide_from_mirror(identity.key);
                        self.blob_models.insert(
                            key,
                            BlobPool {
                                model,
                                identity,
                                material: mat_link,
                                sig,
                                origin: mesh.origin,
                                reach: mesh.reach,
                                tint: mesh.tint,
                            },
                        );
                        self.refused_blobs.forget(&key);
                        self.drawn_blobs.push(key);
                        mutated = true;
                    }
                }
                Err(err) if is_recoverable_residency_error(&err) => {
                    if self.refused_blobs.refuse(key, room) {
                        *residency_failures = residency_failures.saturating_add(1);
                    }
                }
                Err(err) => return Err(err.into()),
            }
        }
        if mutated {
            self.renderer.prepare()?;
        }
        Ok(mutated)
    }

    /// Release resident blob pools that are no longer drawn (after `publish_with` has despawned
    /// their instances), keeping GPU geometry and draw buckets strictly bounded to live blobs.
    fn reap_ended_blobs(&mut self, client: &Client) -> Result<(), PresentError> {
        let live: BTreeSet<ParticleEffectId> = client
            .live_effects()
            .map(|effect| effect.start.id)
            .collect();
        self.refused_blobs.retain(|key| live.contains(&key.0));
        if self.blob_models.is_empty() {
            return Ok(());
        }
        let drawn: BTreeSet<BlobKey> = self.drawn_blobs.iter().copied().collect();
        let dead: Vec<(BlobKey, ModelId)> = self
            .blob_models
            .iter()
            .filter(|(key, _)| !drawn.contains(key))
            .map(|(&key, pool)| (key, pool.model))
            .collect();
        if dead.is_empty() {
            return Ok(());
        }
        let models: Vec<ModelId> = dead.iter().map(|&(_, id)| id).collect();
        let _ = self.renderer.release_models(&mut self.projection, &models);
        for (key, model) in dead {
            if !self.renderer.is_model_resident(model) {
                self.blob_models.remove(&key);
                self.refused_blobs.forget(&key);
            }
        }
        #[cfg(feature = "snapshot")]
        {
            self.signature = None;
        }
        self.renderer.prepare()?;
        Ok(())
    }

    /// Admit what the last dispatch draws and nothing announced, such as a skin a particle picks.
    fn admit_drawn_models(
        &mut self,
        client: &Client,
        residency_failures: &mut u64,
    ) -> Result<bool, PresentError> {
        let app = client.session().app();
        let (Some(pack), Some(assets)) = (app.pack(), app.assets()) else {
            return Ok(false);
        };
        for drawn in &self.drawn_models {
            let (model, skin) = (drawn.key.link, drawn.live.skin);
            let is_missing = u32::from(drawn.key.skin) != skin;
            if is_missing && self.missing_skins.insert((model, skin)) {
                tracing::debug!(
                    ?model,
                    skin,
                    "a particle picks a skin its model does not have"
                );
            }
        }
        let wanted: BTreeSet<_> = self.drawn_models.iter().map(|drawn| drawn.key).collect();
        let mut admitted = false;
        for key in wanted {
            admitted |= self.admit_particle_model(pack, assets, key, residency_failures)?;
        }
        if admitted {
            self.renderer.prepare()?;
        }
        Ok(admitted)
    }

    /// Admit the models the match's effects may draw as far as `budget` goes. The first flag is
    /// false while any is left to do, the second true when one was added.
    fn admit_particle_models(
        &mut self,
        client: &Client,
        pack: &Pack,
        assets: &Assets,
        budget: &mut TransitionBudget,
        residency_failures: &mut u64,
    ) -> Result<(bool, bool), PresentError> {
        let (mut done, mut mutated) = (true, false);
        for wanted in client.particle_models() {
            let link = wanted.link;
            let Some(model) = client.model(link) else {
                continue;
            };
            for mask in wanted.masks(model) {
                let key = ParticleModelKey {
                    link,
                    material: wanted.material,
                    skin: 0,
                    mask,
                    is_laid: wanted.is_laid,
                    is_faint: false,
                };
                if self.is_particle_model_settled(&key) {
                    continue;
                }
                if budget.exhausted() {
                    return Ok((false, mutated));
                }
                let before_bytes = self.renderer.resident_bytes();
                if self.admit_particle_model(pack, assets, key, residency_failures)? {
                    mutated = true;
                    let delta = self.renderer.resident_bytes().saturating_sub(before_bytes);
                    budget.charge(delta.max(1), 1);
                } else if !self.is_particle_model_settled(&key) {
                    done = false;
                }
            }
        }
        Ok((done, mutated))
    }

    fn admit_particle_model(
        &mut self,
        pack: &Pack,
        assets: &Assets,
        key: ParticleModelKey,
        residency_failures: &mut u64,
    ) -> Result<bool, PresentError> {
        if self.is_particle_model_settled(&key) {
            return Ok(false);
        }
        let Some(AssetState::Ready(model)) = pack.key(key.link).map(|key| assets.get(key)) else {
            return Ok(false);
        };
        let materials = materials_shown(pack, assets, model, &key);
        if materials
            .iter()
            .flatten()
            .any(|own| only_bends_the_view(own))
        {
            self.refused_particle_models.give_up(key);
            return Ok(false);
        }
        let spec = ModelPoolSpec {
            identity: key.identity(pack.graph()),
            link: key.link,
            material: key.material,
            is_faint: key.is_faint,
            skin: key.skin,
            mask: Some(key.mask),
            capacity: PARTICLE_MODEL_POOL_CAPACITY,
        };
        match self.admit_model(pack, assets, spec, residency_failures)? {
            ModelAdmission::Pending => Ok(false),
            ModelAdmission::Refused(room) => {
                if self.refused_particle_models.refuse(key, room) {
                    let model = key.link;
                    tracing::warn!(?model, room, "no room for a model that effects draw");
                }
                Ok(false)
            }
            ModelAdmission::Broken => {
                self.refused_particle_models.give_up(key);
                tracing::warn!(model = ?key.link, "a model that effects draw is broken");
                Ok(false)
            }
            ModelAdmission::Empty => {
                self.refused_particle_models.give_up(key);
                Ok(false)
            }
            ModelAdmission::Resident(resident) => {
                // Build 7029's water mirrors nothing that particles draw.
                self.renderer.hide_from_mirror(spec.identity.key);
                if key.is_laid {
                    self.renderer.lay_under_decals(spec.identity.key);
                }
                let mut each = materials.iter();
                let is_all_light = each.all(|own| own.is_some_and(only_adds_light));
                let (reach, center) = model_bounds(model, key.mask);
                let pool = ParticleModelPool {
                    model: resident,
                    bones: model.bones.len(),
                    reach,
                    center,
                    is_all_light,
                    cut: materials.into_iter().flatten().find_map(cut_by),
                };
                self.refused_particle_models.forget(&key);
                self.particle_models.insert(key, pool);
                Ok(true)
            }
        }
    }

    fn admit_particle_texture(
        &mut self,
        pack: &Pack,
        assets: &Assets,
        graph: [u8; 32],
        link: Link<Texture>,
        particle_upload_failures: &mut u64,
        residency_failures: &mut u64,
    ) -> Result<bool, PresentError> {
        if self.is_page_settled(link) {
            return Ok(false);
        }
        let Some(key) = pack.key(link) else {
            self.refused_particles.give_up(link);
            *particle_upload_failures = particle_upload_failures.saturating_add(1);
            return Ok(false);
        };
        match assets.get(key) {
            AssetState::Pending => Ok(false),
            AssetState::Missing(_) => {
                self.refused_particles.give_up(link);
                *particle_upload_failures = particle_upload_failures.saturating_add(1);
                Ok(false)
            }
            AssetState::Ready(tex) => {
                let sheet: Vec<SheetSequence> = tex
                    .sequences()
                    .iter()
                    .map(|sequence| {
                        let cells = sequence.frames.iter().filter_map(|f| f.images.first());
                        let mut frames: Vec<_> = cells
                            .map(|image| SheetFrame {
                                cell: image.uncropped,
                                crop: image.cropped,
                            })
                            .collect();
                        if frames.is_empty() {
                            frames.push(SheetFrame::whole([0.0, 0.0, 1.0, 1.0]));
                        }
                        SheetSequence {
                            clamp: sequence.clamp,
                            frames,
                        }
                    })
                    .collect();
                let rkey = pack_texture_residency_key(graph, link);
                let page = if let Some(page) = self.renderer.resident_page_id(rkey) {
                    page
                } else {
                    match texture_page(pack, assets, link) {
                        Ok(page) => match self.renderer.admit_page(rkey, Some(rkey), &page) {
                            Ok(page) => page,
                            Err(err) if is_recoverable_residency_error(&err) => {
                                self.refused_particles.refuse(link, self.room());
                                *particle_upload_failures =
                                    particle_upload_failures.saturating_add(1);
                                *residency_failures = residency_failures.saturating_add(1);
                                return Ok(false);
                            }
                            Err(err) => return Err(err.into()),
                        },
                        Err(_) => {
                            self.refused_particles.give_up(link);
                            *particle_upload_failures = particle_upload_failures.saturating_add(1);
                            return Ok(false);
                        }
                    }
                };
                if !sheet.is_empty()
                    && let Err(err) = self.renderer.set_page_sheet(page, &sheet)
                {
                    if is_recoverable_residency_error(&err) {
                        *residency_failures = residency_failures.saturating_add(1);
                    } else {
                        return Err(err.into());
                    }
                }
                self.refused_particles.forget(&link);
                self.particle_pages.insert(link, page);
                Ok(true)
            }
        }
    }

    /// Puts a texture of a backdrop on a page of its own. Returns whether it was not on one before.
    fn admit_backdrop(
        &mut self,
        pack: &Pack,
        assets: &Assets,
        texture: Link<Texture>,
        residency_failures: &mut u64,
    ) -> Result<bool, PresentError> {
        if self.portrait_bg_pages.contains_key(&texture)
            || self.refused_backdrops.stands(&texture, self.room())
        {
            return Ok(false);
        }
        let state = pack.key(texture).map(|key| assets.get(key));
        if matches!(state, Some(AssetState::Pending)) {
            return Ok(false);
        }
        let key = pack_texture_residency_key(pack.graph(), texture);
        let resident = self.renderer.resident_page_id(key);
        let page = match (state, resident) {
            (Some(AssetState::Ready(_)), None) => match texture_page(pack, assets, texture) {
                Ok(page) => match self.renderer.admit_page(key, Some(key), &page) {
                    Ok(page) => Some(page),
                    Err(err) if is_recoverable_residency_error(&err) => {
                        *residency_failures = residency_failures.saturating_add(1);
                        self.refused_backdrops.refuse(texture, self.room());
                        return Ok(false);
                    }
                    Err(err) => return Err(err.into()),
                },
                Err(_) => None,
            },
            (Some(AssetState::Ready(_)), resident) => resident,
            _ => None,
        };
        let Some(page) = page else {
            self.refused_backdrops.give_up(texture);
            return Ok(false);
        };
        self.portrait_bg_pages.insert(texture, page);
        Ok(true)
    }

    /// Incrementally admit isolated portrait actors, `<DOTAScenePanel map="...">` worlds,
    /// `PortraitBackgroundTexture` pages, and `<DOTAParticleScenePanel>` sprite textures.
    /// Returns `true` if any new 3D draw buckets (models or scene worlds) were added.
    fn admit_offscreen_resources(
        &mut self,
        client: &Client,
        offscreen: &OffscreenPasses,
        particle_upload_failures: &mut u64,
        residency_failures: &mut u64,
    ) -> Result<bool, PresentError> {
        let app = client.session().app();
        let (Some(pack), Some(assets)) = (app.pack(), app.assets()) else {
            return Ok(false);
        };
        let graph = pack.graph();
        let mut mutated_buckets = false;
        let mut admitted_any = false;

        self.panel_textures = offscreen_textures(offscreen).collect();
        for sp in &offscreen.scene_panels {
            for actor in &sp.actors {
                if self.admit_actor_model(
                    pack,
                    assets,
                    actor.model,
                    actor.skin,
                    actor.is_hero,
                    residency_failures,
                )? {
                    mutated_buckets = true;
                    admitted_any = true;
                }
            }
            if let Some(wlink) = sp.world_link
                && !self.scene_worlds.contains_key(&wlink)
                && !self.refused_scene_worlds.stands(&wlink, self.room())
                && let Some(wkey) = pack.key(wlink)
                && let AssetState::Ready(world) = assets.get(wkey)
                && assets.is_closure_resolved(pack, wkey)
            {
                let avail = self.renderer.available_budget();
                let staging_bytes =
                    UPLOAD_STAGING_BYTES.min(avail.remaining_payload_bytes as usize);
                if avail.remaining_buckets == 0 || staging_bytes == 0 {
                    self.refused_scene_worlds.refuse(wlink, self.room());
                    *residency_failures = residency_failures.saturating_add(1);
                } else {
                    let mut upload = Upload::new(pack, assets, staging_bytes);
                    match upload.admit_world(
                        &mut self.renderer,
                        world,
                        b"scene_world.chunk.",
                        Some(wlink),
                        [0, 0],
                        true,
                    ) {
                        Ok(handle) => {
                            self.scene_worlds.insert(wlink, handle);
                            mutated_buckets = true;
                            admitted_any = true;
                        }
                        Err(err) if is_recoverable_residency_error(&err) => {
                            self.refused_scene_worlds.refuse(wlink, self.room());
                            *residency_failures = residency_failures.saturating_add(1);
                        }
                        Err(err) => return Err(err.into()),
                    }
                }
            }
            for layer in sp.background.iter().flat_map(PortraitBackground::layers) {
                admitted_any |=
                    self.admit_backdrop(pack, assets, layer.texture, residency_failures)?;
            }
        }

        for texture in particle_textures_of(offscreen) {
            admitted_any |= self.admit_particle_texture(
                pack,
                assets,
                graph,
                texture,
                particle_upload_failures,
                residency_failures,
            )?;
        }

        if admitted_any {
            self.renderer.prepare()?;
        }
        Ok(mutated_buckets)
    }
}

/// The pictures of the pack that the interface has on the GPU.
fn uploaded_pictures<'a>(
    client: &'a Client,
    uploaded: &'a BTreeSet<usize>,
) -> impl Iterator<Item = Link<Texture>> + 'a {
    let entries = client.overlay_page_entries();
    let uploaded = uploaded.iter().filter_map(|&slot| entries.get(slot));
    uploaded.filter_map(|entry| match entry {
        OverlayPageSource::Pack(link) => Some(*link),
        _ => None,
    })
}

/// What the particles of the panels are drawn with.
fn particle_textures_of(offscreen: &OffscreenPasses) -> impl Iterator<Item = Link<Texture>> {
    let on_bodies = offscreen.scene_panels.iter().map(|panel| &panel.effect);
    let alone = offscreen.particle_scenes.iter();
    let particles = on_bodies.chain(alone.map(|scene| &scene.particles));
    particles.flat_map(|particles| particles.draws.iter().map(|draw| draw.texture))
}

/// Everything that the panels are drawn with, but for the bodies in them.
fn offscreen_textures(offscreen: &OffscreenPasses) -> impl Iterator<Item = Link<Texture>> {
    let panels = offscreen.scene_panels.iter();
    let backdrops = panels.flat_map(|panel| panel.background.iter());
    let backdrops = backdrops.flat_map(PortraitBackground::layers);
    let backdrops = backdrops.map(|layer| layer.texture);
    backdrops.chain(particle_textures_of(offscreen))
}

/// Revision-based streaming key for the GPU animation program: intentionally omits
/// `Animator::latest_time()` so firing animation markers never triggers GPU program rebuilds.
fn animation_program_key(
    actors: &[(InstanceId, &Animator<'static>)],
    revisions: &[u64],
    wearables: &[WearableMerge<'_>],
) -> ResidencyKey {
    let mut h = blake3::Hasher::new();
    h.update(b"gemdota2.anim_program.v2");
    h.update(&(actors.len() as u64).to_le_bytes());
    for (&(id, animator), &rev) in actors.iter().zip(revisions) {
        h.update(&id.model.get().to_le_bytes());
        h.update(&id.slot.to_le_bytes());
        h.update(&id.generation.to_le_bytes());
        h.update(&rev.to_le_bytes());
        h.update(&animator.generation().to_le_bytes());
        match animator.suspended_at() {
            Some(at) => {
                h.update(&[1]);
                h.update(&at.0.to_le_bytes());
            }
            None => {
                h.update(&[0]);
            }
        }
        let drivers = animator.drivers().values();
        h.update(&(drivers.len() as u32).to_le_bytes());
        for val in drivers {
            h.update(&val.0.to_le_bytes());
        }
    }
    h.update(&(wearables.len() as u64).to_le_bytes());
    for link in wearables {
        h.update(&link.wearable.model.get().to_le_bytes());
        h.update(&link.wearable.slot.to_le_bytes());
        h.update(&link.wearable.generation.to_le_bytes());
        h.update(&link.parent.model.get().to_le_bytes());
        h.update(&link.parent.slot.to_le_bytes());
        h.update(&link.parent.generation.to_le_bytes());
        h.update(&(link.bone_merge.len() as u32).to_le_bytes());
        for entry in link.bone_merge {
            h.update(&entry.map_or(u32::MAX, u32::from).to_le_bytes());
        }
        h.update(&(link.bind_deltas.len() as u32).to_le_bytes());
        for delta in link.bind_deltas {
            match delta {
                Some(rows) => {
                    h.update(&[1]);
                    for row in rows {
                        for &v in row {
                            h.update(&v.to_le_bytes());
                        }
                    }
                }
                None => {
                    h.update(&[0]);
                }
            }
        }
    }
    ResidencyKey(*h.finalize().as_bytes())
}

/// Shader steps for the next loading frame, given how long the frame that compiled `batch` took.
/// A display shows whole frames only, so many small slices mostly wait for the next refresh.
fn next_shader_batch(batch: usize, frame: Duration) -> usize {
    if frame <= SMOOTH_LOADING_FRAME {
        batch.saturating_mul(2)
    } else {
        (batch / 2).max(DEFAULT_SHADER_PRECOMPILE_BATCH)
    }
}

/// What of a frame's effects can be drawn from the pages that are here.
fn offscreen_batch(
    particles: &gemdota2_draw::ParticleFrame,
    scene: &GpuScene,
) -> OffscreenParticleBatch {
    let mut rows = Vec::with_capacity(particles.rows.len());
    let mut draws = Vec::with_capacity(particles.draws.len().min(MAX_PARTICLE_DRAWS));
    let mut cursor = 0usize;
    for draw in &particles.draws {
        let end = cursor.saturating_add(draw.draw.count as usize);
        if draws.len() < MAX_PARTICLE_DRAWS
            && let Some(sprite) = scene.on_pages(draw.texture, draw.layer, draw.draw)
            && let Some(drawn) = particles.rows.get(cursor..end)
        {
            rows.extend_from_slice(drawn);
            draws.push(sprite);
        }
        cursor = end;
    }
    OffscreenParticleBatch { rows, draws }
}

fn build_offscreen_plan(
    boot_occluded: bool,
    offscreen: &gemdota2_draw::OffscreenPasses,
    scene: &GpuScene,
) -> (
    OffscreenPlan,
    Vec<Option<OffscreenPortraitBg>>,
    Vec<OffscreenParticleBatch>,
) {
    if boot_occluded {
        return (OffscreenPlan::default(), Vec::new(), Vec::new());
    }
    let mut offscreen_backgrounds = Vec::with_capacity(offscreen.scene_panels.len());
    let plan = OffscreenPlan {
        blur: offscreen.blur.clone(),
        scene_atlas_size: offscreen.scene_atlas_size,
        scene_panels: offscreen
            .scene_panels
            .iter()
            .map(|sp| {
                // Always run each scene panel even when it has zero instances yet
                // (map background / streaming / pool cap) so its atlas cell clears cleanly.
                let instances = sp
                    .actor_key
                    .map(|key| scene.projection.instance_ids_for_key(key, true))
                    .unwrap_or_default();
                let static_slot_ranges = sp
                    .world_link
                    .and_then(|wlink| scene.scene_worlds.get(&wlink))
                    .map(|handle| handle.slot_ranges().to_vec())
                    .unwrap_or_default();
                let layer = |layer: &BackdropLayer| {
                    let page = *scene.portrait_bg_pages.get(&layer.texture)?;
                    Some(OffscreenBackdropLayer {
                        page,
                        ycocg: layer.ycocg,
                        scale: layer.scale,
                        offset: layer.offset,
                    })
                };
                let bg = sp.background.as_ref().and_then(|bg| {
                    let second = match &bg.second {
                        Some(second) => Some(layer(second)?),
                        None => None,
                    };
                    Some(OffscreenPortraitBg {
                        layer: layer(&bg.layer)?,
                        second,
                        tints: bg.tints,
                        intensity: bg.intensity,
                    })
                });
                offscreen_backgrounds.push(bg);
                OffscreenScenePanel {
                    atlas_rect: sp.atlas_rect,
                    view: sp.view,
                    instances,
                    static_slot_ranges,
                    clear_color: sp.clear_color,
                    smooth_edges: sp.smooth_edges,
                    effect: offscreen_batch(&sp.effect, scene),
                }
            })
            .collect(),
        particle_scenes: offscreen
            .particle_scenes
            .iter()
            .map(|ps| OffscreenParticleScene {
                atlas_rect: ps.atlas_rect,
                view: ps.view,
                clear_color: ps.clear_color,
            })
            .collect(),
    };
    let scenes = offscreen.particle_scenes.iter();
    let offscreen_particles = scenes
        .map(|ps| offscreen_batch(&ps.particles, scene))
        .collect();
    (plan, offscreen_backgrounds, offscreen_particles)
}

/// Entry slots whose CPU copy stored inside any pinned bucket has been released (covering both
/// primary slots and `extra_slots` duplicates so GPU reclamation keeps them resident and avoids
/// evicting and reloading the pinned bucket in a loop).
fn pinned_released_slots(pinned: &BTreeSet<BucketId>, assets: &Assets) -> BTreeSet<usize> {
    pinned
        .iter()
        .flat_map(|&bucket| assets.released_slots_in_bucket(bucket))
        .collect()
}

/// Every bucket holding a released CPU copy (primary or `extra_slots`) of an entry not held on
/// the GPU.
fn lost_buckets_from_released(
    pack: &Pack,
    assets: &Assets,
    is_held: impl Fn(usize) -> bool,
) -> Vec<BucketId> {
    (0..pack.bucket_count())
        .map(|index| BucketId(index as u16))
        .filter(|&bucket| {
            assets
                .released_slots_in_bucket(bucket)
                .any(|slot| !is_held(slot))
        })
        .collect()
}

#[cfg(all(test, feature = "snapshot"))]
mod tests {
    use super::*;
    use gemdota2_assets::{
        BucketRole, BucketSpec, Codec, Identity as PackIdentity, PartitionLayout, Screen,
        ScreenPlan, TextureParts, Tier, Writer,
        texture::{Format, Packing},
    };
    use gemdota2_engine::api::Manual;

    fn synthetic_bc3_texture(seed: u8) -> Texture {
        let data = vec![seed; 64 * 16];
        Texture::new(TextureParts {
            format: Format::Bc3,
            packing: Packing::Plain,
            srgb: true,
            extent: [32, 32],
            display: [32, 32],
            layers: 1,
            cube: false,
            volume: false,
            levels: vec![data],
            sequences: Vec::new(),
        })
        .expect("valid synthetic texture")
    }

    #[test]
    fn find_kept_and_find_lost_buckets_cover_released_extra_slots() {
        let id = PackIdentity::new([1; 32], [2; 32], [3; 32], Tier::Bc);
        let mut writer = Writer::new(id, 4 << 20).expect("writer");
        let shared_tex = Link::<Texture>::from_digest([10; 16]);
        let scene_tex = Link::<Texture>::from_digest([11; 16]);
        writer
            .insert(shared_tex, &synthetic_bc3_texture(1))
            .expect("insert shared_tex");
        writer
            .insert(scene_tex, &synthetic_bc3_texture(2))
            .expect("insert scene_tex");

        // Bucket 0 (`match_core`) is the primary owner of `shared_tex` and is NOT pinned on Menu.
        // Bucket 1 (`scene_a`) is pinned by `Screen::Menu` and duplicates `shared_tex` via
        // `extra_slots`.
        let layout = PartitionLayout {
            buckets: vec![
                BucketSpec {
                    name: "match_core".into(),
                    role: BucketRole::MatchCore,
                    primary: vec![shared_tex.id()],
                    extra: Vec::new(),
                    deps: Vec::new(),
                },
                BucketSpec {
                    name: "scene_a".into(),
                    role: BucketRole::Scene,
                    primary: vec![scene_tex.id()],
                    extra: vec![shared_tex.id()],
                    deps: Vec::new(),
                },
            ],
            plans: vec![ScreenPlan {
                screen: Screen::Menu,
                buckets: vec![BucketId(1)],
            }],
            maps: Vec::new(),
            heroes: Vec::new(),
            units: Vec::new(),
            scenes: Vec::new(),
            ui_particles: Vec::new(),
            boot_descriptor: None,
            match_descriptor: None,
        };
        let encoded = writer
            .finish_partitioned(layout, |raw| Ok((Codec::Raw, raw.to_vec())))
            .expect("encode store");
        let pack = Arc::new(
            Pack::open_manifest(&encoded.manifest, Some(encoded.root_b3), Some(id))
                .expect("open pack"),
        );

        let at = Manual::instant(1_000_000_000);
        let mut client = Client::new(Match::network(), at, [1280, 720]);
        let epoch = client.mount_pack(at, Arc::clone(&pack)).expect("mount");
        let reqs: Vec<_> = pack.requests(epoch).collect();
        let shared_slot = pack.lookup(shared_tex.id()).expect("shared slot");
        assert_eq!(
            pack.entry_bucket(shared_slot),
            Some(BucketId(0)),
            "shared_tex primary bucket must be unpinned match_core"
        );

        // Publish pinned `scene_a` (BucketId(1)) and release its CPU copy of `shared_tex`.
        let scene_comp = pack
            .decode(reqs[1], &encoded.bundles[1].bytes)
            .expect("decode scene_a");
        client
            .on_pack_ready(at, scene_comp)
            .expect("publish scene_a");
        let _ = client.release_consumed_blobs(at, vec![shared_slot], Vec::new(), usize::MAX);

        let pinned = client.pinned_buckets();
        assert!(pinned.contains(&BucketId(1)), "scene_a must be pinned");
        assert!(
            !pinned.contains(&BucketId(0)),
            "match_core must remain unpinned on menu"
        );

        let assets = client.session().app().assets().expect("assets");
        let kept_slots = pinned_released_slots(&pinned, assets);
        assert!(
            kept_slots.contains(&shared_slot),
            "find_kept must preserve released extra_slots entries belonging to a pinned bucket"
        );
        assert!(
            lost_buckets_from_released(&pack, assets, |slot| kept_slots.contains(&slot)).is_empty(),
            "pinned scene_a must not be marked lost while its extra_slots entry stays kept on GPU"
        );
        assert_eq!(
            lost_buckets_from_released(&pack, assets, |_| false),
            vec![BucketId(1)],
            "find_lost_buckets must report scene_a when its released extra_slots entry leaves GPU"
        );

        // Even after publishing an intact copy in `match_core` (so `is_blob_released(shared_slot)`
        // becomes false), `scene_a` still owns a released copy and must be reported lost if GPU
        // drops the texture so a later `match_core` eviction cannot fall back to a released copy.
        let core_comp = pack
            .decode(reqs[0], &encoded.bundles[0].bytes)
            .expect("decode match_core");
        client
            .on_pack_ready(at, core_comp)
            .expect("publish match_core");
        let assets = client.session().app().assets().expect("assets");
        assert!(!assets.is_blob_released(shared_slot));
        assert_eq!(
            lost_buckets_from_released(&pack, assets, |_| false),
            vec![BucketId(1)],
            "find_lost_buckets must still flag scene_a even when another bucket has an intact copy"
        );
    }
}
