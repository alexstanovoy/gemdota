//! Thin GPU presentation adapter driving `gemdota2_render::Renderer` from the
//! pure-CPU `gemdota2_client::Client` (`DrawFrame` + `FrameDigest`).
//!
//! Shared identically by `gemdota2_native`, `gemdota2_web`, and deterministic capture.
include!("../../../tools/product_guard.rs");

pub mod api;
#[cfg(feature = "snapshot")]
pub mod capture;
pub mod gpu;

pub use gemdota2_client::{
    AudioGains, Client, ClientError, DashboardView, HostCommand, HostEvent, LocalRecording,
    MenuCapabilities, Modifiers, MountStats, PreparedFrame, PresentModeSetting, TransportStatus,
    feed_all_shards, fog, view,
};
pub use gemdota2_draw::{DrawFrame, FrameDigest, OwnedPage, PageFormat};

use gemdota2_assets::{
    AssetState, Assets, Census, Completion, Descriptor, Epoch as AssetEpoch, Link, Model, Pack,
    Request, Texture, World,
};
use gemdota2_audio::{
    DeviceSupervisor, Epoch as AudioEpoch, Media, Perspective as AudioPerspective, Routing,
};
use gemdota2_client::{
    cast::{HERO_MODEL_POOL_CAPACITY, UNIT_MODEL_POOL_CAPACITY},
    overlay_pages::OverlayPageSource,
};
use gemdota2_draw::{
    Bone, MAX_PARTICLE_DRAWS, OVERLAY_STATIC_PAGE_BASE, OffscreenPasses, OverlayPageId,
    PORTABLE_MAX_BUFFER_BYTES, ResidencyKey, SpriteDraw,
};
use gemdota2_engine::api::{
    AllyClick, CameraRig, FrameHeader, Gesture, Hover, Input, Instant, Keys, MatchHud,
    MatchSnapshot, PaintRegion, Phase, SelectionScreen, Soundtrack, TerrainGrid,
};
use gemdota2_feed::{Match, MatchError};
use gemdota2_gpu_types::InstanceKey;
use gemdota2_render::{
    Animator, Batching, Body, Config, Delta, Epoch, FrameStats, Instance, InstanceId,
    LiveDispatchOutcome, LiveEffectInput, LiveParticleEngine, LiveSystemSprite, MAX_ANIM_BONES,
    ModelId, OffscreenParticleBatch, OffscreenParticleScene, OffscreenPlan, OffscreenPortraitBg,
    OffscreenScenePanel, Page, PageId, PreparedWorld, Projection, RenderDevice, Renderer, Scene,
    Transform as GpuTransform, Upload, WearableMerge, WorldInstance, WorldUploadStats,
    from_wgpu_format, texture_page,
};
use gemdota2_ui::Pointer;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

pub const PRODUCT_SAFE: bool = gemdota2_client::PRODUCT_SAFE && gemdota2_render::PRODUCT_SAFE;

const WORLD_PROP_KEY: InstanceKey = InstanceKey {
    slot: u32::MAX - 1,
    generation: 0,
};
const WORLD_INSTANCE_KEY: InstanceKey = InstanceKey {
    slot: u32::MAX,
    generation: 0,
};
/// Default GPU payload budget per active `Renderer`.
const DEFAULT_GPU_MAX_BYTES: u64 = 1024 << 20;
/// Maximum host staging bytes per incremental `Upload` batch.
const UPLOAD_STAGING_BYTES: usize = 768 << 20;
/// Shared static identity bone palette passed only when spawning a new animated body.
static IDENTITY_PALETTE: [Bone; MAX_ANIM_BONES] = [Bone::IDENTITY; MAX_ANIM_BONES];
/// Draw-bucket allocation reserved for static/instanced world geometry (leaves 2048 buckets
/// inside `MAX_DRAWS = 4096` for actors, wearables, isolated portraits, and scene panels).
const WORLD_BUCKET_BUDGET: usize = 2048;
/// Portable vertex/index buffer budget reserved for the main match map world (leaves 48 MiB
/// inside `PORTABLE_MAX_BUFFER_BYTES = 256 MiB` for heroes, creeps, wearables, and scene panels
/// independent of shard arrival order).
const WORLD_MAX_BUFFER_BYTES: u64 = PORTABLE_MAX_BUFFER_BYTES - (48 << 20);
/// Draw-bucket allocation reserved per standalone `<DOTAScenePanel map="...">` background world.
const SCENE_WORLD_BUCKET_BUDGET: usize = 256;
/// Portable vertex/index buffer budget per standalone `<DOTAScenePanel map="...">` background world.
const SCENE_WORLD_MAX_BUFFER_BYTES: u64 = 16 << 20;

/// Extra slots reserved per GPU actor model pool so isolated offscreen portraits
/// never contend with live match hero clones or illusions.
const PORTRAIT_POOL_RESERVE: usize = 2;
/// Offscreen `<DOTAScenePanel map="...">` background-world instance generation tag.
const SCENE_WORLD_INSTANCE_GENERATION: u32 = 2;

/// Deterministic GPU actor pool capacity derived strictly from hero vs unit template class
/// (reserving `PORTRAIT_POOL_RESERVE` slots for isolated offscreen portraits).
const fn actor_pool_capacity(is_hero: bool) -> usize {
    if is_hero {
        HERO_MODEL_POOL_CAPACITY + PORTRAIT_POOL_RESERVE
    } else {
        UNIT_MODEL_POOL_CAPACITY + PORTRAIT_POOL_RESERVE
    }
}

const fn is_recoverable_residency_error(err: &gemdota2_render::Error) -> bool {
    matches!(
        err,
        gemdota2_render::Error::Limit(_) | gemdota2_render::Error::Invalid(_)
    )
}

#[derive(Debug)]
pub enum PresentError {
    Client(ClientError),
    Render(gemdota2_render::Error),
    Capture(String),
}

impl std::fmt::Display for PresentError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Client(e) => write!(f, "{e}"),
            Self::Render(e) => write!(f, "render: {e}"),
            Self::Capture(e) => write!(f, "capture: {e}"),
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

pub(crate) struct GpuScene {
    epoch: u64,
    size: [u32; 2],
    renderer: Renderer,
    projection: Projection,
    pack_graph: Option<[u8; 32]>,
    last_synced_revision: u64,
    last_synced_assets: usize,
    world_admitted: bool,
    failed_world: bool,
    last_world_stats: Option<WorldUploadStats>,
    world_model: Option<ModelId>,
    world_instances: Vec<WorldInstance>,
    actor_models: BTreeMap<(Link<Model>, u16), ModelId>,
    failed_actors: BTreeSet<(Link<Model>, u16)>,
    actor_pool_caps: BTreeMap<ModelId, usize>,
    scene_worlds: BTreeMap<Link<World>, (Option<ModelId>, Vec<WorldInstance>)>,
    failed_scene_worlds: BTreeSet<Link<World>>,
    portrait_bg_pages: BTreeMap<Link<Texture>, PageId>,
    failed_portrait_bgs: BTreeSet<Link<Texture>>,
    particle_pages: BTreeMap<Link<Texture>, PageId>,
    failed_particles: BTreeSet<Link<Texture>>,
    live_particles: LiveParticleEngine,
    had_live_particles: bool,
    last_anim_program_key: Option<ResidencyKey>,
    last_failed_anim_key: Option<ResidencyKey>,
    has_overlay: bool,
    #[cfg(feature = "snapshot")]
    base_overlay_pages: usize,
    uploaded_overlay_pages: usize,
    #[cfg(feature = "snapshot")]
    signature: Option<capture::SceneSignature>,
    #[cfg(feature = "snapshot")]
    initial_overlay_fallbacks: u64,
    #[cfg(feature = "snapshot")]
    initial_particle_failures: u64,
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
        self.gpu = Some(GpuTarget {
            render_device,
            format: page_format,
            size: clamped,
            batching,
        });
        self.scene = None;
        Ok(())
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

    pub fn mount_pack(
        &mut self,
        at: Instant,
        pack: Arc<Pack>,
        descriptor: Option<Descriptor>,
    ) -> Result<AssetEpoch, PresentError> {
        Ok(self.client.mount_pack(at, pack, descriptor)?)
    }

    pub fn feed_all_shards(
        &mut self,
        at: Instant,
        pack: Arc<Pack>,
        descriptor: Option<Descriptor>,
        load_shard: impl FnMut(&Pack, Request) -> Result<Completion, gemdota2_assets::Error>,
    ) -> Result<AssetEpoch, PresentError> {
        Ok(feed_all_shards(
            &mut self.client,
            at,
            pack,
            descriptor,
            load_shard,
        )?)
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

    /// Pull and hydrate only the shards currently needed by `desired_shard_requests`, repeating
    /// across dependency waves (UI -> layouts/images/scene worlds -> active hero models) without
    /// eagerly loading every hero in the pack.
    pub fn feed_needed_shards(
        &mut self,
        at: Instant,
        pack: &Pack,
        mut load_shard: impl FnMut(&Pack, Request) -> Result<Completion, gemdota2_assets::Error>,
    ) -> Result<usize, PresentError> {
        let mut loaded = 0usize;
        for _ in 0..4 {
            let reqs = self.client.desired_shard_requests();
            if reqs.is_empty() {
                break;
            }
            for req in reqs {
                match load_shard(pack, req) {
                    Ok(completion) => {
                        self.client.on_pack_ready(at, completion)?;
                        loaded += 1;
                    }
                    Err(_) => {
                        self.client.on_pack_failed(at, req, false)?;
                    }
                }
            }
            self.client.hydrate_pack(at);
        }
        Ok(loaded)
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

    pub fn on_wheel(&mut self, at: Instant, steps: i32) {
        self.client.on_wheel(at, steps);
    }

    pub fn on_pointer_lost(&mut self, at: Instant, source: Pointer) -> Result<(), PresentError> {
        Ok(self.client.on_pointer_lost(at, source)?)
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
    ) -> Result<(), PresentError> {
        Ok(self.client.on_key(at, code, modifiers, down)?)
    }

    #[must_use]
    pub fn camera(&self) -> &CameraRig {
        self.client.camera()
    }

    pub fn camera_mut(&mut self) -> &mut CameraRig {
        self.client.camera_mut()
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
    pub fn base_ui(&self) -> Option<&gemdota2_ui::Ui> {
        self.client.base_ui()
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
            can_open_local_recordings: can_quit,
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

    pub fn set_local_recordings(&mut self, items: Vec<LocalRecording>) {
        self.client.set_local_recordings(items);
    }

    pub fn set_recording_perspective(&mut self, perspective: gemdota2_engine::api::Perspective) {
        self.client.set_recording_perspective(perspective);
    }

    pub fn set_dashboard_view(&mut self, view: DashboardView) {
        self.client.set_dashboard_view(view);
    }

    pub fn report_connection_error(&mut self, reason: String) {
        self.client.report_connection_error(reason);
    }

    pub fn reset_network(&mut self, at: Instant) {
        self.client.reset_network(at);
    }

    pub fn on_transport_closed(&mut self, reason: Option<String>) {
        self.client.on_transport_closed(reason);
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

    /// Configure the GPU residency byte ceiling applied to newly initialized `Renderer`s.
    pub fn set_gpu_max_bytes(&mut self, max_bytes: u64) {
        self.gpu_max_bytes = max_bytes;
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
        self.client.advance_frame(at)?;
        if self.gpu.is_none() {
            if self.client.sync_scene_state(at)?.is_some() {
                let _ = self.client.build_draw_frame(at, false)?;
            }
            return Ok(None);
        }

        let Some(cut) = self.client.sync_scene_state(at)? else {
            return Ok(None);
        };
        self.present_with_cut(at, cut, output)
    }

    fn build_initial_scene(&mut self, cut: FrameHeader) -> Result<GpuScene, PresentError> {
        let gpu = self
            .gpu
            .as_ref()
            .ok_or_else(|| PresentError::Capture("missing GPU target".into()))?;
        #[cfg(feature = "snapshot")]
        let (cached_sig, prepared_world) = if let Some(pool) = &self.capture_pool {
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
                cached.size = gpu.size;
                cached.live_particles.reset();
                cached.had_live_particles = false;
                cached.last_anim_program_key = None;
                cached.last_failed_anim_key = None;
                cached.uploaded_overlay_pages = cached.base_overlay_pages;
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
            (Some(sig), get_or_build_prepared_world(pool, &self.client))
        } else {
            (None, None)
        };
        #[cfg(not(feature = "snapshot"))]
        let prepared_world: Option<Arc<PreparedWorld>> = None;

        let mut built = GpuScene::init(gpu, cut, self.gpu_max_bytes)?;
        let mut init_overlay_fallbacks = 0u64;
        let mut init_particle_failures = 0u64;
        let mut counters = ResidencyCounters {
            overlay_upload_fallbacks: &mut init_overlay_fallbacks,
            particle_upload_failures: &mut init_particle_failures,
            residency_failures: &mut self.residency_failures,
        };
        let _ = built.sync_residency(&self.client, prepared_world.as_deref(), &mut counters)?;
        self.overlay_upload_fallbacks = self
            .overlay_upload_fallbacks
            .saturating_add(init_overlay_fallbacks);
        self.particle_upload_failures = self
            .particle_upload_failures
            .saturating_add(init_particle_failures);
        #[cfg(feature = "snapshot")]
        if let Some(sig) = cached_sig {
            built.signature = Some(sig);
            built.base_overlay_pages = built.uploaded_overlay_pages;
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
        let (gpu_size, render_device) = {
            let gpu = self
                .gpu
                .as_ref()
                .ok_or_else(|| PresentError::Capture("missing GPU target".into()))?;
            (gpu.size, gpu.render_device.clone())
        };

        // Release stale GPU arenas when switching packs or entering a match from menu scene worlds.
        let current_pack_graph = self.client.session().app().pack().map(Pack::graph);
        let current_phase = self.client.phase();
        if let Some(scene) = &self.scene {
            let pack_changed = matches!(
                (scene.pack_graph, current_pack_graph),
                (Some(prev), Some(curr)) if prev != curr
            );
            let entering_match_with_menu_worlds =
                matches!(current_phase, Phase::Starting | Phase::Playing)
                    && !scene.world_admitted
                    && !scene.scene_worlds.is_empty();
            if pack_changed || entering_match_with_menu_worlds {
                self.scene = None;
            }
        }

        let mut reset_client_gpu_state = false;
        if self.scene.is_none() {
            let built = self.build_initial_scene(cut)?;
            self.scene = Some(built);
            self.scene_rebuilds = self.scene_rebuilds.saturating_add(1);
            reset_client_gpu_state = true;
        } else if let Some(scene) = &mut self.scene {
            if scene.epoch != cut.epoch {
                scene.renderer.rebase(Epoch::new(cut.epoch), cut.sequence);
                scene.projection.rebase(Epoch::new(cut.epoch), cut.sequence);
                scene.epoch = cut.epoch;
                scene.live_particles.reset();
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
            #[cfg(feature = "snapshot")]
            let prepared_world = self
                .capture_pool
                .as_ref()
                .filter(|_| !scene.world_admitted && !scene.failed_world)
                .and_then(|pool| get_or_build_prepared_world(pool, &self.client));
            #[cfg(not(feature = "snapshot"))]
            let prepared_world: Option<Arc<PreparedWorld>> = None;
            let mut counters = ResidencyCounters {
                overlay_upload_fallbacks: &mut self.overlay_upload_fallbacks,
                particle_upload_failures: &mut self.particle_upload_failures,
                residency_failures: &mut self.residency_failures,
            };
            let outcome =
                scene.sync_residency(&self.client, prepared_world.as_deref(), &mut counters)?;
            if outcome.overlay_enabled {
                reset_client_gpu_state = true;
            }
            #[cfg(feature = "snapshot")]
            if outcome.mutated_3d {
                scene.signature = None;
            }
        }
        if reset_client_gpu_state {
            self.client.reset_incremental_gpu_state()?;
        }

        let Some(prepared) = self.client.build_draw_frame(at, false)? else {
            return Ok(None);
        };
        let scene = self.scene.as_mut().expect("scene rebuilt above");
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

        let sim_offset_q16 = prepared.draw.sim_offset_q16;
        let offscreen = &prepared.draw.overlay.offscreen;
        let offscreen_actor_count: usize = offscreen
            .scene_panels
            .iter()
            .map(|sp| sp.actors.len())
            .sum();

        let mut bodies: Vec<Body<'_>> = Vec::with_capacity(
            usize::from(scene.world_model.is_some())
                + scene.world_instances.len()
                + prepared.draw.actors.len()
                + offscreen_actor_count
                + offscreen.scene_panels.len() * 8,
        );
        if let Some(world_model) = scene.world_model {
            let offset_pose = gemdota2_gpu_types::Transform {
                xy: sim_offset_q16,
                facing: 0,
            };
            let mut transform = GpuTransform::IDENTITY;
            transform.origin = [sim_offset_q16[0], sim_offset_q16[1], 0];
            bodies.push(Body {
                key: WORLD_INSTANCE_KEY,
                part: 0,
                model: world_model,
                offscreen: false,
                bracket: [offset_pose, offset_pose],
                instance: Instance {
                    from: transform,
                    to: transform,
                    radius: 32767,
                    tint: [1.0; 4],
                },
                palette: &[],
            });
        }
        for (idx, inst) in scene.world_instances.iter().enumerate() {
            let mut transform = inst.transform;
            transform.origin[0] = transform.origin[0].saturating_add(sim_offset_q16[0]);
            transform.origin[1] = transform.origin[1].saturating_add(sim_offset_q16[1]);
            let pose = gemdota2_gpu_types::Transform {
                xy: [transform.origin[0], transform.origin[1]],
                facing: 0,
            };
            bodies.push(Body {
                key: WORLD_PROP_KEY,
                part: idx as u32,
                model: inst.model,
                offscreen: false,
                bracket: [pose, pose],
                instance: Instance {
                    from: transform,
                    to: transform,
                    radius: inst.radius,
                    tint: inst.tint,
                },
                palette: &[],
            });
        }
        let mut used_per_model: BTreeMap<ModelId, usize> = BTreeMap::new();
        let push_actor = |bodies: &mut Vec<Body<'_>>,
                          actor: &gemdota2_draw::ActorDraw,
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
            bodies.push(Body {
                key: actor.draw_key.instance_key,
                part: actor.draw_key.part,
                model,
                offscreen: offscreen_flag,
                bracket: actor.bracket,
                instance: actor.instance,
                palette,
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

        // Stage isolated offscreen portrait actors and `<DOTAScenePanel map="...">` background worlds.
        let mut panel_world_keys: Vec<Option<InstanceKey>> =
            Vec::with_capacity(offscreen.scene_panels.len());
        let mut staged_scene_worlds: BTreeMap<Link<World>, InstanceKey> = BTreeMap::new();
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
            let world_key = if let Some(wlink) = sp.world_link {
                if let Some(&existing) = staged_scene_worlds.get(&wlink) {
                    Some(existing)
                } else if let Some((static_model, instances)) = scene.scene_worlds.get(&wlink) {
                    let wkey = InstanceKey {
                        slot: sp.panel_id,
                        generation: SCENE_WORLD_INSTANCE_GENERATION,
                    };
                    staged_scene_worlds.insert(wlink, wkey);
                    let mut part = 0u32;
                    if let Some(model) = *static_model {
                        let identity_pose = gemdota2_gpu_types::Transform {
                            xy: [0, 0],
                            facing: 0,
                        };
                        bodies.push(Body {
                            key: wkey,
                            part,
                            model,
                            offscreen: true,
                            bracket: [identity_pose, identity_pose],
                            instance: Instance {
                                from: GpuTransform::IDENTITY,
                                to: GpuTransform::IDENTITY,
                                radius: 32767,
                                tint: [1.0; 4],
                            },
                            palette: &[],
                        });
                        part = part.saturating_add(1);
                    }
                    for inst in instances {
                        let pose = gemdota2_gpu_types::Transform {
                            xy: [inst.transform.origin[0], inst.transform.origin[1]],
                            facing: 0,
                        };
                        bodies.push(Body {
                            key: wkey,
                            part,
                            model: inst.model,
                            offscreen: true,
                            bracket: [pose, pose],
                            instance: Instance {
                                from: inst.transform,
                                to: inst.transform,
                                radius: inst.radius,
                                tint: inst.tint,
                            },
                            palette: &[],
                        });
                        part = part.saturating_add(1);
                    }
                    Some(wkey)
                } else {
                    None
                }
            } else {
                None
            };
            panel_world_keys.push(world_key);
        }
        bodies.sort_by_key(|body| (body.offscreen, body.key, body.part));
        bodies.dedup_by_key(|body| (body.offscreen, body.key, body.part));

        let mut deltas = Vec::new();
        let fog_delta = prepared.fog_patch.as_ref().map(|patch| Delta::Fog {
            origin: patch.origin,
            size: patch.size,
            visibility: &patch.bytes,
        });
        let ui_pub = (prepared.ui_ready && scene.has_overlay)
            .then(|| self.client.active_publication(prepared.phase))
            .flatten();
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

        // Synchronize GPU animation + wearable bone-merge compute program across all
        // live world actors and isolated offscreen portrait actors.
        let anim_time = prepared.draw.game_micros;
        let mut animated_actors: Vec<(InstanceId, &Animator<'static>)> = Vec::new();
        let mut actor_revisions: Vec<u64> = Vec::new();
        let mut wearable_merges: Vec<WearableMerge<'_>> = Vec::new();
        for live in self.client.live_animated_actors() {
            let bones = live.animator.graph().bind_pose().len();
            if bones == 0 || live.animator.latest_time().0 > anim_time.get() {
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
                    });
                }
            }
        }
        for portrait in self.client.portrait_animators() {
            let bones = portrait.animator.graph().bind_pose().len();
            if bones == 0 || portrait.animator.latest_time().0 > anim_time.get() {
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
            for (part, merge) in &portrait.wearables {
                if let Some(w_id) =
                    scene
                        .projection
                        .instance_id_for_part(true, portrait.instance_key, *part)
                {
                    wearable_merges.push(WearableMerge {
                        wearable: w_id,
                        parent: base_id,
                        bone_merge: merge,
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
            let needs_rebuild = (scene.last_anim_program_key != Some(anim_key)
                || !scene.renderer.animation_accepts(anim_time))
                && scene.last_failed_anim_key != Some(anim_key);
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
                    }
                    Err(err) if is_recoverable_residency_error(&err) => {
                        self.residency_failures = self.residency_failures.saturating_add(1);
                        scene.last_anim_program_key = None;
                        scene.last_failed_anim_key = Some(anim_key);
                    }
                    Err(err) => return Err(err.into()),
                }
            }
        }

        let mut offscreen_backgrounds = Vec::with_capacity(offscreen.scene_panels.len());
        let plan = OffscreenPlan {
            blur: offscreen.blur.clone(),
            scene_panels: offscreen
                .scene_panels
                .iter()
                .zip(panel_world_keys)
                .map(|(sp, world_key)| {
                    // Always run each scene panel even when it has zero instances yet
                    // (map background / streaming / pool cap) so its atlas cell clears cleanly.
                    let mut instances = sp
                        .actor_key
                        .map(|key| scene.projection.instance_ids_for_key(key, true))
                        .unwrap_or_default();
                    if let Some(wkey) = world_key {
                        instances.extend(scene.projection.instance_ids_for_key(wkey, true));
                    }
                    let bg = sp.background.as_ref().and_then(|bg| {
                        scene
                            .portrait_bg_pages
                            .get(&bg.texture)
                            .copied()
                            .map(|page| OffscreenPortraitBg {
                                page,
                                tints: bg.tints,
                                ycocg: bg.ycocg,
                            })
                    });
                    offscreen_backgrounds.push(bg);
                    OffscreenScenePanel {
                        atlas_rect: sp.atlas_rect,
                        view: sp.view,
                        instances,
                        clear_color: sp.clear_color,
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
        let offscreen_particles: Vec<OffscreenParticleBatch> = offscreen
            .particle_scenes
            .iter()
            .map(|ps| {
                let mut rows = Vec::with_capacity(ps.particles.rows.len());
                let mut draws =
                    Vec::with_capacity(ps.particles.draws.len().min(MAX_PARTICLE_DRAWS));
                let mut cursor = 0usize;
                for draw in &ps.particles.draws {
                    let end = cursor.saturating_add(draw.count as usize);
                    if draws.len() < MAX_PARTICLE_DRAWS
                        && let Some(&page) = scene.particle_pages.get(&draw.texture)
                        && end <= ps.particles.rows.len()
                    {
                        rows.extend_from_slice(&ps.particles.rows[cursor..end]);
                        draws.push(SpriteDraw {
                            page,
                            count: draw.count,
                            blend: draw.blend,
                            orientation: draw.orientation,
                            uv: draw.uv,
                        });
                    }
                    cursor = end;
                }
                OffscreenParticleBatch { rows, draws }
            })
            .collect();
        #[cfg(feature = "snapshot")]
        let offscreen_flags = (plan.blur.is_some(), !plan.scene_panels.is_empty());
        scene.renderer.set_offscreen(plan);
        scene
            .renderer
            .set_offscreen_backgrounds(offscreen_backgrounds);
        scene.renderer.set_offscreen_particles(offscreen_particles);

        // Dispatch live GPU particle Evaluator and render through `Renderer::draw_evaluated`
        // ONLY for effects whose start timestamp has been reached (`start.at <= now`).
        let now_micros = prepared.draw.game_micros.get();
        let actions = self.client.take_effect_actions_at(now_micros);
        let started_effects: Vec<_> = self
            .client
            .live_effects()
            .filter(|effect| effect.start.at.micros() <= now_micros)
            .collect();
        let resolved_sprites: Vec<Vec<Option<LiveSystemSprite>>> = started_effects
            .iter()
            .map(|effect| {
                effect
                    .sprites
                    .iter()
                    .map(|opt| {
                        opt.and_then(|spec| {
                            scene
                                .particle_pages
                                .get(&spec.texture)
                                .copied()
                                .map(|page| LiveSystemSprite {
                                    page,
                                    blend: spec.blend,
                                    orientation: spec.orientation,
                                    uv: spec.uv,
                                })
                        })
                    })
                    .collect()
            })
            .collect();
        let live_inputs: Vec<LiveEffectInput<'_>> = started_effects
            .iter()
            .zip(&resolved_sprites)
            .map(|(effect, sprites)| LiveEffectInput {
                start: effect.start,
                definition: Arc::clone(&effect.definition),
                points: &effect.points,
                sprites,
            })
            .collect();
        let eval_bytes = scene.live_particles.storage_bytes();
        let draw_copy_bytes = scene.renderer.particle_draw_bytes();
        let free_for_live = scene.renderer.max_bytes().saturating_sub(
            scene
                .renderer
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
        let dispatch_outcome = match scene.live_particles.dispatch(
            &render_device,
            prepared.draw.game_micros,
            &live_inputs,
            &actions,
            eval_headroom,
        ) {
            Ok(outcome) => outcome,
            Err(err) if is_recoverable_residency_error(&err) => {
                self.residency_failures = self.residency_failures.saturating_add(1);
                LiveDispatchOutcome::default()
            }
            Err(err) => return Err(err.into()),
        };
        if let Err(err) = scene
            .renderer
            .set_external_particle_bytes(scene.live_particles.storage_bytes())
        {
            if is_recoverable_residency_error(&err) {
                self.residency_failures = self.residency_failures.saturating_add(1);
            } else {
                return Err(err.into());
            }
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
        let epoch = Epoch::new(prepared.cut.epoch);
        let drops_before = scene.renderer.particle_budget_drops();
        let stats = if dispatch_outcome.has_drawable
            && let Some(live_frame) = scene.live_particles.live_frame(epoch)
        {
            scene.had_live_particles = true;
            scene.renderer.draw_evaluated(
                prepared.draw.view,
                prepared.draw.game_micros,
                output,
                live_frame,
            )?
        } else {
            if scene.had_live_particles {
                scene.renderer.clear_particles(epoch)?;
                scene.had_live_particles = false;
            }
            scene
                .renderer
                .draw_at(prepared.draw.view, prepared.draw.game_micros, output)?
        };
        let new_drops = scene
            .renderer
            .particle_budget_drops()
            .saturating_sub(drops_before);
        if new_drops > 0 {
            self.particle_upload_failures = self.particle_upload_failures.saturating_add(new_drops);
        }
        if !dispatch_outcome.finished.is_empty() {
            self.client
                .retire_finished_effects(&dispatch_outcome.finished);
        }
        #[cfg(feature = "snapshot")]
        {
            self.last_capture = Some(capture::LastPresent::from_present(
                &prepared,
                self.client.camera(),
                stats,
                offscreen_flags,
            ));
        }
        Ok(Some(stats))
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

fn actor_model_key(graph: [u8; 32], link: Link<Model>, skin: u16) -> ResidencyKey {
    let mut buf = [0u8; 50];
    buf[..32].copy_from_slice(&graph);
    buf[32..48].copy_from_slice(&link.digest());
    buf[48..50].copy_from_slice(&skin.to_le_bytes());
    ResidencyKey::from_tagged(b"actor.model.", &buf)
}

fn world_pool_key(
    tag: &[u8],
    graph: [u8; 32],
    world: Option<Link<World>>,
    pool_index: usize,
) -> ResidencyKey {
    let mut buf = [0u8; 56];
    buf[..32].copy_from_slice(&graph);
    if let Some(link) = world {
        buf[32..48].copy_from_slice(&link.digest());
    }
    buf[48..56].copy_from_slice(&(pool_index as u64).to_le_bytes());
    ResidencyKey::from_tagged(tag, &buf)
}

fn placeholder_overlay_page() -> OwnedPage {
    OwnedPage {
        size: [1, 1],
        display: [1, 1],
        layers: 1,
        mips: 1,
        format: PageFormat::Rgba8UnormSrgb,
        data: vec![0, 0, 0, 0],
    }
}

fn pack_texture_cache_key(graph: [u8; 32], link: Link<Texture>) -> ResidencyKey {
    let mut buf = [0u8; 48];
    buf[..32].copy_from_slice(&graph);
    buf[32..].copy_from_slice(&link.digest());
    ResidencyKey::from_tagged(b"render.pack_tex.", &buf)
}

fn stage_overlay_page(
    source: &OverlayPageSource,
    entry_key: Option<ResidencyKey>,
    pack: Option<&Pack>,
    assets: Option<&Assets>,
    fallbacks: &mut u64,
) -> (OwnedPage, Option<ResidencyKey>) {
    match source {
        OverlayPageSource::GlyphAtlas | OverlayPageSource::Dynamic(_) => {
            (placeholder_overlay_page(), None)
        }
        OverlayPageSource::Owned(page) => (page.clone(), entry_key),
        OverlayPageSource::Pack(link) => {
            if let (Some(pack), Some(assets)) = (pack, assets)
                && let Ok(page) = texture_page(pack, assets, *link)
            {
                return (page, Some(pack_texture_cache_key(pack.graph(), *link)));
            }
            *fallbacks = fallbacks.saturating_add(1);
            (placeholder_overlay_page(), None)
        }
    }
}

#[cfg(feature = "snapshot")]
fn get_or_build_prepared_world(
    pool: &capture::SharedScenePool,
    client: &Client,
) -> Option<Arc<PreparedWorld>> {
    let app = client.session().app();
    let (pack, assets) = (app.pack()?, app.assets()?);
    let desc = app.descriptor();
    let world = gemdota2_client::hydrate::ready_world(pack, assets, desc)?;
    let water_flow = gemdota2_client::hydrate::ready_water_flow(pack, assets, desc);
    let key = (
        pack.graph(),
        assets.census().ready,
        desc.and_then(|d| d.map_world),
        water_flow,
    );
    if let Some(cached) = pool.with(|guard| guard.get_prepared_world(&key)).flatten() {
        return Some(cached);
    }
    let prepared = Arc::new(PreparedWorld::build(
        pack,
        assets,
        world,
        water_flow,
        WORLD_BUCKET_BUDGET,
        WORLD_MAX_BUFFER_BYTES,
        UPLOAD_STAGING_BYTES,
    ));
    pool.with_mut(|guard| guard.put_prepared_world(key, Arc::clone(&prepared)));
    Some(prepared)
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
            size: gpu.size,
            renderer,
            projection,
            pack_graph: None,
            last_synced_revision: u64::MAX,
            last_synced_assets: usize::MAX,
            world_admitted: false,
            failed_world: false,
            last_world_stats: None,
            world_model: None,
            world_instances: Vec::new(),
            actor_models: BTreeMap::new(),
            failed_actors: BTreeSet::new(),
            actor_pool_caps: BTreeMap::new(),
            scene_worlds: BTreeMap::new(),
            failed_scene_worlds: BTreeSet::new(),
            portrait_bg_pages: BTreeMap::new(),
            failed_portrait_bgs: BTreeSet::new(),
            particle_pages: BTreeMap::new(),
            failed_particles: BTreeSet::new(),
            live_particles: LiveParticleEngine::default(),
            had_live_particles: false,
            last_anim_program_key: None,
            last_failed_anim_key: None,
            has_overlay: false,
            #[cfg(feature = "snapshot")]
            base_overlay_pages: 0,
            uploaded_overlay_pages: 0,
            #[cfg(feature = "snapshot")]
            signature: None,
            #[cfg(feature = "snapshot")]
            initial_overlay_fallbacks: 0,
            #[cfg(feature = "snapshot")]
            initial_particle_failures: 0,
        })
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
        if self.actor_models.contains_key(&map_key) || self.failed_actors.contains(&map_key) {
            return Ok(false);
        }
        let Some(asset_key) = pack.key(link) else {
            return Ok(false);
        };
        let AssetState::Ready(model) = assets.get(asset_key) else {
            return Ok(false);
        };
        if !assets.is_closure_resolved(pack, asset_key) {
            return Ok(false);
        }
        let Some(lod) = model.levels().next() else {
            return Ok(false);
        };
        let avail = self.renderer.available_budget();
        let staging_bytes = UPLOAD_STAGING_BYTES.min(avail.remaining_payload_bytes as usize);
        if avail.remaining_buckets == 0 || staging_bytes == 0 {
            self.failed_actors.insert(map_key);
            *residency_failures = residency_failures.saturating_add(1);
            return Ok(false);
        }
        let capacity = actor_pool_capacity(is_hero);
        let mut upload = Upload::new(pack, assets, staging_bytes);
        if upload
            .model(
                model,
                lod,
                model.default_mask,
                usize::from(skin),
                capacity as u32,
            )
            .is_err()
        {
            self.failed_actors.insert(map_key);
            *residency_failures = residency_failures.saturating_add(1);
            return Ok(false);
        }
        let rkey = actor_model_key(pack.graph(), link, skin);
        match upload.admit_into(
            &mut self.renderer,
            &mut self.projection,
            &gpu::limits(),
            &[rkey],
        ) {
            Ok(mapped) => {
                if let Some(&resident_id) = mapped.first() {
                    self.actor_models.insert(map_key, resident_id);
                    self.actor_pool_caps.insert(resident_id, capacity);
                    return Ok(true);
                }
                Ok(false)
            }
            Err(err) if is_recoverable_residency_error(&err) => {
                self.failed_actors.insert(map_key);
                *residency_failures = residency_failures.saturating_add(1);
                Ok(false)
            }
            Err(err) => Err(err.into()),
        }
    }

    /// Incrementally admit newly-ready overlay surfaces, world geometry, actor rigs, and
    /// particle textures into `Resident`, then flush via `Renderer::prepare`.
    fn sync_residency(
        &mut self,
        client: &Client,
        prepared_world: Option<&PreparedWorld>,
        counters: &mut ResidencyCounters<'_>,
    ) -> Result<SyncOutcome, PresentError> {
        let mut outcome = SyncOutcome {
            overlay_enabled: false,
            mutated_3d: false,
        };
        let app = client.session().app();
        let (pack_opt, assets_opt) = (app.pack(), app.assets());

        // 1. Enable overlay in place once HUD/Menu mounts.
        if client.has_overlay() && !self.has_overlay {
            let glyph_side = gemdota2_client::hud::GLYPH_ATLAS_SIDE;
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
            self.uploaded_overlay_pages = OVERLAY_STATIC_PAGE_BASE as usize;
            outcome.overlay_enabled = true;
        }

        // 2. Append any newly registered static/owned overlay pages.
        if self.has_overlay {
            let entries = client.overlay_page_entries();
            if entries.len() > self.uploaded_overlay_pages {
                let keys = client.overlay_page_keys();
                for (idx, entry) in entries.iter().enumerate().skip(self.uploaded_overlay_pages) {
                    let (owned, cache_key) = stage_overlay_page(
                        entry,
                        keys.get(idx).copied(),
                        pack_opt,
                        assets_opt,
                        counters.overlay_upload_fallbacks,
                    );
                    let added = match self
                        .renderer
                        .add_overlay_page_cached(cache_key, &owned.as_page())
                    {
                        Ok(id) => id,
                        Err(err) if is_recoverable_residency_error(&err) => {
                            *counters.overlay_upload_fallbacks =
                                counters.overlay_upload_fallbacks.saturating_add(1);
                            *counters.residency_failures =
                                counters.residency_failures.saturating_add(1);
                            self.renderer.add_overlay_page_placeholder()?
                        }
                        Err(err) => return Err(err.into()),
                    };
                    debug_assert_eq!(added.get() as usize, self.uploaded_overlay_pages);
                    self.uploaded_overlay_pages += 1;
                }
            }
        }

        let (Some(pack), Some(assets)) = (pack_opt, assets_opt) else {
            return Ok(outcome);
        };
        let graph = pack.graph();
        let revision = client.scene_revision();
        let assets_resolved = assets.census().ready + assets.census().missing;
        if self.pack_graph == Some(graph)
            && self.last_synced_revision == revision
            && self.last_synced_assets == assets_resolved
        {
            return Ok(outcome);
        }
        self.pack_graph = Some(graph);

        let desc = app.descriptor();

        // 3. Admit newly-ready actor & wearable models whose closures are resolved.
        for (_tpl, rig) in client.cast().ordered_rigs() {
            if self.admit_actor_model(
                pack,
                assets,
                rig.model,
                rig.skin,
                rig.is_hero,
                counters.residency_failures,
            )? {
                outcome.mutated_3d = true;
            }
            if rig.is_hero && self.actor_models.contains_key(&(rig.model, rig.skin)) {
                for w in &rig.wearables {
                    if self.admit_actor_model(
                        pack,
                        assets,
                        w.model,
                        w.skin,
                        true,
                        counters.residency_failures,
                    )? {
                        outcome.mutated_3d = true;
                    }
                }
            }
        }

        // 4. Admit the main map world once its dependency closure + water flow are resolved,
        //    budgeted strictly against actual remaining `Resident` capacity.
        if !self.world_admitted && !self.failed_world {
            let desc_world = desc.and_then(|d| d.map_world);
            let world_key = if let Some(d) = desc {
                d.map_world.and_then(|link| pack.key(link))
            } else {
                pack.keys::<World>().next()
            };
            let flow_resolved = desc
                .and_then(|d| d.water_flow)
                .and_then(|link| pack.key(link))
                .is_none_or(|key| !matches!(assets.get(key), AssetState::Pending));
            if let Some(wkey) = world_key
                && let AssetState::Ready(world) = assets.get(wkey)
                && flow_resolved
                && assets.is_closure_resolved(pack, wkey)
            {
                let avail = self.renderer.available_budget();
                let bucket_budget = WORLD_BUCKET_BUDGET.min(avail.remaining_buckets);
                let buffer_budget = WORLD_MAX_BUFFER_BYTES
                    .min(avail.remaining_vertex_bytes)
                    .min(avail.remaining_index_bytes);
                let staging_bytes =
                    UPLOAD_STAGING_BYTES.min(avail.remaining_payload_bytes as usize);
                if bucket_budget == 0 || buffer_budget == 0 || staging_bytes == 0 {
                    self.failed_world = true;
                    *counters.residency_failures = counters.residency_failures.saturating_add(1);
                } else {
                    let mut upload = Upload::new(pack, assets, staging_bytes);
                    if let Some(flow) =
                        gemdota2_client::hydrate::ready_water_flow(pack, assets, desc)
                    {
                        upload = upload.with_water_flow(flow);
                    }
                    let use_prepared = prepared_world.filter(|_| {
                        bucket_budget == WORLD_BUCKET_BUDGET
                            && buffer_budget == WORLD_MAX_BUFFER_BYTES
                    });
                    let staged = if let Some(prepared) = use_prepared {
                        upload.world_scene_prepared(prepared, world, bucket_budget, buffer_budget)
                    } else {
                        upload.world_scene(world, bucket_budget, buffer_budget)
                    };
                    match staged {
                        Ok(mut uploaded) => {
                            let model_keys: Vec<ResidencyKey> = (0..upload.pool_count())
                                .map(|idx| world_pool_key(b"world.pool.", graph, desc_world, idx))
                                .collect();
                            match upload.admit_into(
                                &mut self.renderer,
                                &mut self.projection,
                                &gpu::limits(),
                                &model_keys,
                            ) {
                                Ok(model_map) => {
                                    self.world_model = uploaded
                                        .static_model
                                        .map(|id| model_map[id.get() as usize]);
                                    for inst in &mut uploaded.instances {
                                        inst.model = model_map[inst.model.get() as usize];
                                    }
                                    self.world_instances = uploaded.instances;
                                    self.last_world_stats = Some(uploaded.stats);
                                    self.world_admitted = true;
                                    outcome.mutated_3d = true;
                                }
                                Err(err) if is_recoverable_residency_error(&err) => {
                                    self.failed_world = true;
                                    *counters.residency_failures =
                                        counters.residency_failures.saturating_add(1);
                                }
                                Err(err) => return Err(err.into()),
                            }
                        }
                        Err(err) if is_recoverable_residency_error(&err) => {
                            self.failed_world = true;
                            *counters.residency_failures =
                                counters.residency_failures.saturating_add(1);
                        }
                        Err(err) => return Err(err.into()),
                    }
                }
            }
        }

        // 5. Admit newly-ready particle sprite textures.
        for &link in client.particle_texture_links() {
            if self.admit_particle_texture(
                pack,
                assets,
                graph,
                link,
                counters.particle_upload_failures,
                counters.residency_failures,
            )? {
                outcome.mutated_3d = true;
            }
        }

        self.renderer.prepare()?;
        self.last_synced_revision = revision;
        self.last_synced_assets = assets_resolved;
        Ok(outcome)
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
        if self.particle_pages.contains_key(&link) || self.failed_particles.contains(&link) {
            return Ok(false);
        }
        let Some(key) = pack.key(link) else {
            self.failed_particles.insert(link);
            *particle_upload_failures = particle_upload_failures.saturating_add(1);
            return Ok(false);
        };
        match assets.get(key) {
            AssetState::Pending => Ok(false),
            AssetState::Missing(_) => {
                self.failed_particles.insert(link);
                *particle_upload_failures = particle_upload_failures.saturating_add(1);
                Ok(false)
            }
            AssetState::Ready(_) => match texture_page(pack, assets, link) {
                Ok(owned) => {
                    let rkey = pack_texture_cache_key(graph, link);
                    match self.renderer.admit_page(rkey, Some(rkey), &owned.as_page()) {
                        Ok(page) => {
                            self.particle_pages.insert(link, page);
                            Ok(true)
                        }
                        Err(err) if is_recoverable_residency_error(&err) => {
                            self.failed_particles.insert(link);
                            *particle_upload_failures = particle_upload_failures.saturating_add(1);
                            *residency_failures = residency_failures.saturating_add(1);
                            Ok(false)
                        }
                        Err(err) => Err(err.into()),
                    }
                }
                Err(_) => {
                    self.failed_particles.insert(link);
                    *particle_upload_failures = particle_upload_failures.saturating_add(1);
                    Ok(false)
                }
            },
        }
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
                && !self.failed_scene_worlds.contains(&wlink)
                && let Some(wkey) = pack.key(wlink)
                && let AssetState::Ready(world) = assets.get(wkey)
                && assets.is_closure_resolved(pack, wkey)
            {
                let avail = self.renderer.available_budget();
                let bucket_budget = SCENE_WORLD_BUCKET_BUDGET.min(avail.remaining_buckets);
                let buffer_budget = SCENE_WORLD_MAX_BUFFER_BYTES
                    .min(avail.remaining_vertex_bytes)
                    .min(avail.remaining_index_bytes);
                let staging_bytes =
                    UPLOAD_STAGING_BYTES.min(avail.remaining_payload_bytes as usize);
                if bucket_budget == 0 || buffer_budget == 0 || staging_bytes == 0 {
                    self.failed_scene_worlds.insert(wlink);
                    *residency_failures = residency_failures.saturating_add(1);
                } else {
                    let mut upload = Upload::new(pack, assets, staging_bytes);
                    match upload.world_scene(world, bucket_budget, buffer_budget) {
                        Ok(mut uploaded) => {
                            let model_keys: Vec<ResidencyKey> = (0..upload.pool_count())
                                .map(|idx| {
                                    world_pool_key(b"scene_world.pool.", graph, Some(wlink), idx)
                                })
                                .collect();
                            match upload.admit_into(
                                &mut self.renderer,
                                &mut self.projection,
                                &gpu::limits(),
                                &model_keys,
                            ) {
                                Ok(model_map) => {
                                    let static_model = uploaded
                                        .static_model
                                        .map(|id| model_map[id.get() as usize]);
                                    for inst in &mut uploaded.instances {
                                        inst.model = model_map[inst.model.get() as usize];
                                    }
                                    self.scene_worlds
                                        .insert(wlink, (static_model, uploaded.instances));
                                    mutated_buckets = true;
                                    admitted_any = true;
                                }
                                Err(err) if is_recoverable_residency_error(&err) => {
                                    self.failed_scene_worlds.insert(wlink);
                                    *residency_failures = residency_failures.saturating_add(1);
                                }
                                Err(err) => return Err(err.into()),
                            }
                        }
                        Err(err) if is_recoverable_residency_error(&err) => {
                            self.failed_scene_worlds.insert(wlink);
                            *residency_failures = residency_failures.saturating_add(1);
                        }
                        Err(err) => return Err(err.into()),
                    }
                }
            }
            if let Some(bg) = &sp.background
                && !self.portrait_bg_pages.contains_key(&bg.texture)
                && !self.failed_portrait_bgs.contains(&bg.texture)
            {
                if let Some(key) = pack.key(bg.texture) {
                    match assets.get(key) {
                        AssetState::Pending => {}
                        AssetState::Missing(_) => {
                            self.failed_portrait_bgs.insert(bg.texture);
                        }
                        AssetState::Ready(_) => match texture_page(pack, assets, bg.texture) {
                            Ok(owned) => {
                                let rkey = pack_texture_cache_key(graph, bg.texture);
                                match self.renderer.admit_page(rkey, Some(rkey), &owned.as_page()) {
                                    Ok(page) => {
                                        self.portrait_bg_pages.insert(bg.texture, page);
                                        admitted_any = true;
                                    }
                                    Err(err) if is_recoverable_residency_error(&err) => {
                                        self.failed_portrait_bgs.insert(bg.texture);
                                        *residency_failures = residency_failures.saturating_add(1);
                                    }
                                    Err(err) => return Err(err.into()),
                                }
                            }
                            Err(_) => {
                                self.failed_portrait_bgs.insert(bg.texture);
                            }
                        },
                    }
                } else {
                    self.failed_portrait_bgs.insert(bg.texture);
                }
            }
        }

        for ps in &offscreen.particle_scenes {
            for draw in &ps.particles.draws {
                if self.admit_particle_texture(
                    pack,
                    assets,
                    graph,
                    draw.texture,
                    particle_upload_failures,
                    residency_failures,
                )? {
                    admitted_any = true;
                }
            }
        }

        if admitted_any {
            self.renderer.prepare()?;
        }
        Ok(mutated_buckets)
    }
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
    }
    ResidencyKey(*h.finalize().as_bytes())
}
