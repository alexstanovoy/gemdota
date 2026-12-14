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
    Request, Texture,
};
use gemdota2_audio::{
    DeviceSupervisor, Epoch as AudioEpoch, Media, Perspective as AudioPerspective, Routing,
};
use gemdota2_client::{
    cast::{HERO_MODEL_POOL_CAPACITY, UNIT_MODEL_POOL_CAPACITY},
    overlay_pages::OverlayPageSource,
};
use gemdota2_draw::{
    Bone, MAX_PARTICLE_DRAWS, OverlayPageId, PORTABLE_MAX_BUFFER_BYTES, ResidencyKey, SpriteDraw,
};
use gemdota2_engine::api::{
    AllyClick, CameraRig, FrameHeader, Gesture, Hover, Input, Instant, Keys, MatchHud,
    MatchSnapshot, PaintRegion, Phase, SelectionScreen, Soundtrack, TerrainGrid,
};
use gemdota2_feed::{Match, MatchError};
use gemdota2_gpu_types::InstanceKey;
use gemdota2_render::{
    Batching, Body, Config, Delta, Epoch, FrameStats, Instance, ModelId, OffscreenParticleScene,
    OffscreenPlan, OffscreenScenePanel, Overlay, Page, PageId, PreparedWorld, Projection,
    RenderDevice, Renderer, Scene, Transform as GpuTransform, Upload, WorldInstance,
    from_wgpu_format, texture_page,
};
use gemdota2_ui::Pointer;
use std::{collections::BTreeMap, sync::Arc};

pub const PRODUCT_SAFE: bool = gemdota2_client::PRODUCT_SAFE && gemdota2_render::PRODUCT_SAFE;

const WORLD_PROP_KEY: InstanceKey = InstanceKey {
    slot: u32::MAX - 1,
    generation: 0,
};
const WORLD_INSTANCE_KEY: InstanceKey = InstanceKey {
    slot: u32::MAX,
    generation: 0,
};
const ACTOR_BUCKET_BUDGET: usize = 84;
const RESERVED_BUCKET_HEADROOM: usize = 36;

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
    revision: u64,
    epoch: u64,
    size: [u32; 2],
    renderer: Renderer,
    projection: Projection,
    world_model: Option<ModelId>,
    world_instances: Vec<WorldInstance>,
    actor_models: BTreeMap<(Link<Model>, u16), ModelId>,
    actor_pool_caps: BTreeMap<ModelId, usize>,
    particle_pages: BTreeMap<Link<Texture>, PageId>,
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
    scene: Option<GpuScene>,
    scene_rebuilds: u64,
    scene_rebases: u64,
    overlay_upload_fallbacks: u64,
    particle_upload_failures: u64,
    particle_draws_dropped: u64,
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
            scene: None,
            scene_rebuilds: 0,
            scene_rebases: 0,
            overlay_upload_fallbacks: 0,
            particle_upload_failures: 0,
            particle_draws_dropped: 0,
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
    pub fn actor_pose_palette(&self, id: dotaoss_proto::EntityId) -> Option<&[Bone]> {
        self.client.actor_pose_palette(id)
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

    #[must_use]
    pub fn scene_rebuild_count(&self) -> u64 {
        self.scene_rebuilds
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

    pub(crate) fn present_with_cut(
        &mut self,
        at: Instant,
        cut: FrameHeader,
        output: &wgpu::TextureView,
    ) -> Result<Option<FrameStats>, PresentError> {
        let revision = self.client.scene_revision();
        let gpu = self
            .gpu
            .as_ref()
            .ok_or_else(|| PresentError::Capture("missing GPU target".into()))?;

        let need_rebuild = self.scene.as_ref().is_none_or(|s| s.revision != revision);
        if need_rebuild {
            #[cfg(feature = "snapshot")]
            let reused = if let Some(pool) = &self.capture_pool {
                if let Some(prev) = self.scene.take()
                    && let Some(prev_sig) = prev.signature.clone()
                {
                    pool.with_mut(|guard| guard.put_scene(prev_sig, prev));
                }
                let sig =
                    capture::SceneSignature::from_client(gpu.format, gpu.batching, &self.client);
                let hit = pool.with_mut(|g| g.take_scene(&sig)).flatten();
                if let Some(mut cached) = hit {
                    cached.renderer.reset_for_capture(
                        Epoch::new(cut.epoch),
                        cut.sequence,
                        gpu.size,
                        cached.base_overlay_pages,
                    )?;
                    cached
                        .projection
                        .rebase(Epoch::new(cut.epoch), cut.sequence);
                    cached.revision = revision;
                    cached.epoch = cut.epoch;
                    cached.size = gpu.size;
                    cached.uploaded_overlay_pages = cached.base_overlay_pages;
                    self.overlay_upload_fallbacks = self
                        .overlay_upload_fallbacks
                        .saturating_add(cached.initial_overlay_fallbacks);
                    self.particle_upload_failures = self
                        .particle_upload_failures
                        .saturating_add(cached.initial_particle_failures);
                    Some((cached, sig))
                } else {
                    let prepared_world = get_or_build_prepared_world(pool, &self.client);
                    let mut initial_fallbacks = 0u64;
                    let mut initial_failures = 0u64;
                    let mut built = rebuild_gpu_scene(
                        gpu,
                        &self.client,
                        cut,
                        revision,
                        prepared_world.as_deref(),
                        &mut initial_fallbacks,
                        &mut initial_failures,
                    )?;
                    built.signature = Some(sig.clone());
                    built.initial_overlay_fallbacks = initial_fallbacks;
                    built.initial_particle_failures = initial_failures;
                    self.overlay_upload_fallbacks = self
                        .overlay_upload_fallbacks
                        .saturating_add(initial_fallbacks);
                    self.particle_upload_failures = self
                        .particle_upload_failures
                        .saturating_add(initial_failures);
                    Some((built, sig))
                }
            } else {
                None
            };
            #[cfg(feature = "snapshot")]
            let built = if let Some((scene, _)) = reused {
                scene
            } else {
                rebuild_gpu_scene(
                    gpu,
                    &self.client,
                    cut,
                    revision,
                    None,
                    &mut self.overlay_upload_fallbacks,
                    &mut self.particle_upload_failures,
                )?
            };
            #[cfg(not(feature = "snapshot"))]
            let built = rebuild_gpu_scene(
                gpu,
                &self.client,
                cut,
                revision,
                None,
                &mut self.overlay_upload_fallbacks,
                &mut self.particle_upload_failures,
            )?;
            self.scene = Some(built);
            self.scene_rebuilds = self.scene_rebuilds.saturating_add(1);
            self.client.reset_incremental_gpu_state()?;
        } else if let Some(scene) = &mut self.scene {
            if scene.epoch != cut.epoch {
                scene.renderer.rebase(Epoch::new(cut.epoch), cut.sequence);
                scene.projection.rebase(Epoch::new(cut.epoch), cut.sequence);
                scene.epoch = cut.epoch;
                self.scene_rebases = self.scene_rebases.saturating_add(1);
                self.client.invalidate_fog();
            }
            if scene.size != gpu.size {
                scene.renderer.resize(gpu.size)?;
                scene.size = gpu.size;
            }
            if scene.has_overlay {
                let entries = self.client.overlay_page_entries();
                if entries.len() > scene.uploaded_overlay_pages {
                    let keys = self.client.overlay_page_keys();
                    let app = self.client.session().app();
                    let (pack, assets) = (app.pack(), app.assets());
                    for (idx, entry) in entries
                        .iter()
                        .enumerate()
                        .skip(scene.uploaded_overlay_pages)
                    {
                        let (owned, cache_key) = stage_overlay_page(
                            entry,
                            keys.get(idx).copied(),
                            pack,
                            assets,
                            &mut self.overlay_upload_fallbacks,
                        );
                        let added = scene
                            .renderer
                            .add_overlay_page_cached(cache_key, &owned.as_page())?;
                        debug_assert_eq!(added.get() as usize, scene.uploaded_overlay_pages);
                        scene.uploaded_overlay_pages += 1;
                    }
                }
            }
        }

        let Some(prepared) = self.client.build_draw_frame(at, false)? else {
            return Ok(None);
        };
        let scene = self.scene.as_mut().expect("scene rebuilt above");
        let sim_offset_q16 = prepared.draw.sim_offset_q16;

        let mut bodies: Vec<Body<'_>> = Vec::with_capacity(
            usize::from(scene.world_model.is_some())
                + scene.world_instances.len()
                + prepared.draw.actors.len(),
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
        for actor in &prepared.draw.actors {
            let Some(&model) = scene.actor_models.get(&(actor.model, actor.skin)) else {
                continue;
            };
            let cap = scene.actor_pool_caps.get(&model).copied().unwrap_or(0);
            let count = used_per_model.entry(model).or_insert(0);
            if *count >= cap {
                self.actors_capped = self.actors_capped.saturating_add(1);
                continue;
            }
            *count += 1;
            bodies.push(Body {
                key: actor.draw_key.instance_key,
                part: actor.draw_key.part,
                model,
                bracket: actor.bracket,
                instance: actor.instance,
                palette: &actor.palette,
            });
        }
        bodies.sort_by_key(|body| (body.key, body.part));

        if !scene.particle_pages.is_empty() {
            let mut rows = Vec::with_capacity(prepared.draw.particles.rows.len());
            let mut draws =
                Vec::with_capacity(prepared.draw.particles.draws.len().min(MAX_PARTICLE_DRAWS));
            let mut cursor = 0usize;
            for draw in &prepared.draw.particles.draws {
                let end = cursor.saturating_add(draw.count as usize);
                if draws.len() >= MAX_PARTICLE_DRAWS {
                    self.particle_draws_dropped = self.particle_draws_dropped.saturating_add(1);
                } else if let Some(&page) = scene.particle_pages.get(&draw.texture)
                    && end <= prepared.draw.particles.rows.len()
                {
                    rows.extend_from_slice(&prepared.draw.particles.rows[cursor..end]);
                    draws.push(SpriteDraw {
                        page,
                        count: draw.count,
                        blend: draw.blend,
                        uv: draw.uv,
                    });
                }
                cursor = end;
            }
            scene
                .renderer
                .set_particle_rows(Epoch::new(prepared.cut.epoch), &rows, &draws)?;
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

        let offscreen = &prepared.draw.overlay.offscreen;
        let plan = OffscreenPlan {
            blur: offscreen.blur.clone(),
            scene_panels: offscreen
                .scene_panels
                .iter()
                .map(|sp| {
                    // Always run each scene panel even when it has zero instances yet
                    // (map background / streaming / pool cap) so its atlas cell clears cleanly.
                    let instances = sp
                        .actor_key
                        .map(|key| scene.projection.instance_ids_for_key(key))
                        .unwrap_or_default();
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
        #[cfg(feature = "snapshot")]
        let offscreen_flags = (plan.blur.is_some(), !plan.scene_panels.is_empty());
        scene.renderer.set_offscreen(plan);

        let stats =
            scene
                .renderer
                .draw_at(prepared.draw.view, prepared.draw.game_micros, output)?;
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

fn upload_actor_model<'a>(
    upload: &mut Upload<'a>,
    pack: &'a Pack,
    assets: &'a Assets,
    link: Link<Model>,
    skin: u16,
    capacity: u32,
) -> Option<ModelId> {
    let key = pack.key(link)?;
    let AssetState::Ready(model) = assets.get(key) else {
        return None;
    };
    let lod = model.levels().next()?;
    upload
        .model(model, lod, model.default_mask, usize::from(skin), capacity)
        .ok()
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
    let world_budget =
        Upload::max_draws().saturating_sub(ACTOR_BUCKET_BUDGET + RESERVED_BUCKET_HEADROOM);
    let prepared = Arc::new(PreparedWorld::build(
        pack,
        assets,
        world,
        water_flow,
        world_budget,
        PORTABLE_MAX_BUFFER_BYTES,
        768 << 20,
    ));
    pool.with_mut(|guard| guard.put_prepared_world(key, Arc::clone(&prepared)));
    Some(prepared)
}

fn rebuild_gpu_scene(
    gpu: &GpuTarget,
    client: &Client,
    cut: FrameHeader,
    revision: u64,
    prepared_world: Option<&PreparedWorld>,
    overlay_upload_fallbacks: &mut u64,
    particle_upload_failures: &mut u64,
) -> Result<GpuScene, PresentError> {
    let config = Config {
        size: gpu.size,
        format: gpu.format,
        shadow_size: 2048,
        batching: gpu.batching,
        timestamps: false,
        max_bytes: 1024 << 20,
    };
    let fog_size = [fog::FOG_GRID_SIZE; 2];
    let has_overlay = client.has_overlay();
    let glyph_side = gemdota2_client::hud::GLYPH_ATLAS_SIDE;
    let glyph_bytes = if has_overlay {
        vec![0u8; (glyph_side * glyph_side) as usize]
    } else {
        Vec::new()
    };
    let glyph_atlas = Page {
        size: [glyph_side; 2],
        display: [glyph_side; 2],
        layers: 1,
        mips: 1,
        format: PageFormat::R8Unorm,
        data: &glyph_bytes,
    };
    let app = client.session().app();
    let (pack_opt, assets_opt) = (app.pack(), app.assets());
    let mut staged_overlay: Vec<OwnedPage> = Vec::new();
    let mut overlay_cache_keys: Vec<Option<ResidencyKey>> = Vec::new();
    if has_overlay {
        let entries = client.overlay_page_entries();
        let keys = client.overlay_page_keys();
        staged_overlay.reserve(entries.len().saturating_sub(1));
        overlay_cache_keys.reserve(entries.len());
        overlay_cache_keys.push(None); // Slot 0: mutable glyph atlas
        for (idx, entry) in entries.iter().enumerate().skip(1) {
            let (page, cache_key) = stage_overlay_page(
                entry,
                keys.get(idx).copied(),
                pack_opt,
                assets_opt,
                overlay_upload_fallbacks,
            );
            staged_overlay.push(page);
            overlay_cache_keys.push(cache_key);
        }
    }
    let extra: Vec<Page<'_>> = staged_overlay.iter().map(OwnedPage::as_page).collect();
    let uploaded_overlay_pages = if has_overlay { 1 + extra.len() } else { 0 };
    let overlay_cap = gemdota2_client::hud::DEFAULT_OVERLAY_CAPACITY;
    let limits = gpu::limits();

    let (
        renderer,
        projection,
        world_model,
        world_instances,
        actor_models,
        actor_pool_caps,
        particle_pages,
    ) = if let (Some(pack), Some(assets)) = (pack_opt, assets_opt) {
        let desc = app.descriptor();
        let mut upload = Upload::new(pack, assets, 768 << 20);
        if let Some(flow) = gemdota2_client::hydrate::ready_water_flow(pack, assets, desc) {
            upload = upload.with_water_flow(flow);
        }

        let mut actor_models: BTreeMap<(Link<Model>, u16), ModelId> = BTreeMap::new();
        let mut actor_pool_caps: BTreeMap<ModelId, usize> = BTreeMap::new();
        for (_tpl, rig) in client.cast().ordered_rigs() {
            if upload.bucket_count() >= ACTOR_BUCKET_BUDGET {
                break;
            }
            let capacity = if rig.is_hero {
                HERO_MODEL_POOL_CAPACITY
            } else {
                UNIT_MODEL_POOL_CAPACITY
            };
            let base_key = (rig.model, rig.skin);
            if !actor_models.contains_key(&base_key)
                && let Some(id) = upload_actor_model(
                    &mut upload,
                    pack,
                    assets,
                    rig.model,
                    rig.skin,
                    capacity as u32,
                )
            {
                actor_models.insert(base_key, id);
                actor_pool_caps.insert(id, capacity);
            }
            if rig.is_hero && actor_models.contains_key(&base_key) {
                for w in &rig.wearables {
                    if upload.bucket_count() + 4 >= ACTOR_BUCKET_BUDGET {
                        break;
                    }
                    let w_key = (w.model, w.skin);
                    if !actor_models.contains_key(&w_key)
                        && let Some(id) = upload_actor_model(
                            &mut upload,
                            pack,
                            assets,
                            w.model,
                            w.skin,
                            capacity as u32,
                        )
                    {
                        actor_models.insert(w_key, id);
                        actor_pool_caps.insert(id, capacity);
                    }
                }
            }
        }

        // Fixed deterministic world budget independent of how many unit templates have been seen.
        let world_budget =
            Upload::max_draws().saturating_sub(ACTOR_BUCKET_BUDGET + RESERVED_BUCKET_HEADROOM);
        let (world_model, world_instances) =
            if let Some(world) = gemdota2_client::hydrate::ready_world(pack, assets, desc) {
                let uploaded = if let Some(prepared) = prepared_world {
                    upload.world_scene_prepared(
                        prepared,
                        world,
                        world_budget,
                        PORTABLE_MAX_BUFFER_BYTES,
                    )?
                } else {
                    upload.world_scene(world, world_budget, PORTABLE_MAX_BUFFER_BYTES)?
                };
                (uploaded.static_model, uploaded.instances)
            } else {
                (None, Vec::new())
            };

        let mut particle_pages = BTreeMap::new();
        for &link in client.particle_texture_links() {
            match upload.image(link) {
                Ok((image, _)) => {
                    particle_pages.insert(link, image.page);
                }
                Err(_) => {
                    *particle_upload_failures = particle_upload_failures.saturating_add(1);
                }
            }
        }

        let page_keys = upload.page_keys();
        let overlay_atlas = has_overlay.then_some((glyph_atlas, overlay_cap));
        let (renderer, projection) =
            upload.scene_with_overlay(cut, fog_size, overlay_atlas, &extra, |scene| {
                Ok::<_, gemdota2_render::Error>((
                    Renderer::with_device_cached(
                        &gpu.render_device,
                        config,
                        scene,
                        &page_keys,
                        &overlay_cache_keys,
                    )?,
                    Projection::new(scene, &limits)?,
                ))
            })?;
        (
            renderer,
            projection,
            world_model,
            world_instances,
            actor_models,
            actor_pool_caps,
            particle_pages,
        )
    } else {
        let mut overlay_pages = Vec::new();
        let overlay = has_overlay.then(|| {
            overlay_pages.push(glyph_atlas);
            overlay_pages.extend_from_slice(&extra);
            Overlay {
                pages: &overlay_pages,
                capacity: overlay_cap,
            }
        });
        let scene = Scene {
            epoch: Epoch::new(cut.epoch),
            first_sequence: cut.sequence,
            pages: &[],
            materials: &[],
            models: &[],
            fog_size,
            overlay,
        };
        let renderer = Renderer::with_device_cached(
            &gpu.render_device,
            config,
            &scene,
            &[],
            &overlay_cache_keys,
        )?;
        let projection = Projection::new(&scene, &limits)?;
        (
            renderer,
            projection,
            None,
            Vec::new(),
            BTreeMap::new(),
            BTreeMap::new(),
            BTreeMap::new(),
        )
    };

    Ok(GpuScene {
        revision,
        epoch: cut.epoch,
        size: gpu.size,
        renderer,
        projection,
        world_model,
        world_instances,
        actor_models,
        actor_pool_caps,
        particle_pages,
        has_overlay,
        #[cfg(feature = "snapshot")]
        base_overlay_pages: uploaded_overlay_pages,
        uploaded_overlay_pages,
        #[cfg(feature = "snapshot")]
        signature: None,
        #[cfg(feature = "snapshot")]
        initial_overlay_fallbacks: 0,
        #[cfg(feature = "snapshot")]
        initial_particle_failures: 0,
    })
}
