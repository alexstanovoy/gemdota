//! Pure-CPU, `wgpu`-free Dota 2 client presentation pipeline shared identically by
//! native Vulkan, browser WebGPU, headless servers/tests, and deterministic capture.
//!
//! Emits canonical `gemdota2_draw::DrawFrame` and deterministic `FrameDigest` without
//! any GPU, windowing, OS audio-device, or browser DOM dependencies.
include!("../../../tools/product_guard.rs");

pub mod audio;
pub mod cast;
pub mod effects;
pub mod fog;
pub mod hud;
pub mod hydrate;
pub mod input;
pub mod menu;
pub mod overlay_pages;
pub mod view;

pub use gemdota2_audio::AudioGains;
pub use input::{HostEvent, Modifiers, TransportStatus};
pub use menu::{
    DashboardView, HostCommand, LocalRecording, MAX_HOST_COMMANDS, MenuCapabilities,
    PresentModeSetting,
};

use dotaoss_proto::{ClientMsg, EntityId, SeatKey, ServerMsg, SlotId, Vec2};
use gemdota2_assets::{
    Census, Completion, Descriptor, Epoch as AssetEpoch, Link, Pack, Request, Texture,
};
use gemdota2_audio::{
    DeviceSupervisor, Epoch as AudioEpoch, Media, Perspective as AudioPerspective, Point, Routing,
};
use gemdota2_draw::{
    Bone, DrawError, DrawFrame, FrameDigest, GameMicros, OverlayFrame, OverlayPageId, OwnedPage,
    ParticleFrame, ParticleScenePass, ResidencyKey, Sample, ScenePanelPass, overlay::Publication,
};
use gemdota2_engine::api::{
    AllyClick, AppError, AssetEvent, Camera, CameraRig, Chord, Control, FrameHeader, Gesture,
    Hover, Input, InputRouter, Instant, KeyRoute, Keys, MatchHud, MatchSnapshot, PaintRegion,
    Phase, PointerInput, SceneReader, SelectionScreen, Soundtrack, TerrainGrid, Tick, TickContext,
    WorldError, WorldFrame,
};
use gemdota2_feed::{Fault, Match, MatchError};
use gemdota2_ui::{Pointer, Viewport};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

pub const PRODUCT_SAFE: bool = gemdota2_engine::api::PRODUCT_SAFE && gemdota2_draw::PRODUCT_SAFE;

const EDGE_PAN_MARGIN_PX: u32 = 24;
/// Stock `#PopupManager` translucent dark backdrop scrim composited between the blurred
/// base surface (`Dashboard`/`Selection`/`Hud`) and an open modal such as Settings.
const MODAL_SCRIM_RGBA: [u8; 4] = [6, 6, 6, 168];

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

#[derive(Debug)]
pub enum ClientError {
    Match(MatchError),
    App(AppError<Fault>),
    World(WorldError),
    Draw(DrawError),
    Assets(gemdota2_assets::Error),
    Audio(String),
    Ui(String),
}

impl std::fmt::Display for ClientError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Match(e) => write!(f, "match: {e}"),
            Self::App(e) => write!(f, "app: {e:?}"),
            Self::World(e) => write!(f, "world: {e:?}"),
            Self::Draw(e) => write!(f, "draw: {e}"),
            Self::Assets(e) => write!(f, "assets: {e}"),
            Self::Audio(e) => write!(f, "audio: {e}"),
            Self::Ui(e) => write!(f, "ui: {e}"),
        }
    }
}

impl std::error::Error for ClientError {}

impl From<MatchError> for ClientError {
    fn from(e: MatchError) -> Self {
        Self::Match(e)
    }
}

impl From<DrawError> for ClientError {
    fn from(e: DrawError) -> Self {
        Self::Draw(e)
    }
}

impl From<gemdota2_assets::Error> for ClientError {
    fn from(e: gemdota2_assets::Error) -> Self {
        Self::Assets(e)
    }
}

/// Complete output of one pure-CPU client presentation frame:
/// canonical `DrawFrame` + deterministic `FrameDigest` plus incremental upload deltas.
pub struct PreparedFrame {
    pub draw: DrawFrame,
    pub digest: FrameDigest,
    pub cut: FrameHeader,
    pub phase: Phase,
    pub fog_patch: Option<fog::FogPatch>,
    pub ui_ready: bool,
    pub camera: Camera,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum ActiveSurface {
    #[default]
    None,
    Dashboard,
    Settings,
    ModalOverDashboard,
    ModalOverSelection,
    ModalOverHud,
    Selection,
    Hud,
}

impl ActiveSurface {
    const fn is_composed_modal(self) -> bool {
        matches!(
            self,
            Self::ModalOverDashboard | Self::ModalOverSelection | Self::ModalOverHud
        )
    }
}

/// Pure-CPU Dota 2 client coordinator owning match session, input routing, camera,
/// pack hydration, animation rigs/poses, particle sims, FoW grid, Panorama HUD, and audio.
pub struct Client {
    session: Match,
    camera: CameraRig,
    terrain: TerrainGrid,
    router: InputRouter,
    keymap_template: Option<String>,
    custom_keys: bool,
    custom_terrain: bool,
    hud: hud::HudStage,
    menu: menu::MenuStage,
    modal_surface: Option<hud::UiSurface>,
    last_active_surface: ActiveSurface,
    cast: cast::Cast,
    effects: effects::EffectStage,
    fog: fog::FogGrid,
    scene_reader: SceneReader,
    audio: audio::AudioStage,
    hydration_cache: Option<Arc<hydrate::HydrationCache>>,
    hydrated: hydrate::Hydrated,
    overlay_pages: overlay_pages::OverlayPageRegistry,
    viewport: [u32; 2],
    cursor: [u32; 2],
    pan_keys: [bool; 4],
    ally_click: AllyClick,
    last_epoch: Option<u64>,
    initial_camera_framed: bool,
    scene_revision: u64,
    last_digest: Option<FrameDigest>,
    input_errors: u64,
    pending_scrub_seek: Option<(Instant, Tick)>,
    last_at: Instant,
    settings_requested: bool,
}

impl Client {
    #[must_use]
    pub fn new(session: Match, at: Instant, viewport: [u32; 2]) -> Self {
        let clamped = [viewport[0].max(1), viewport[1].max(1)];
        Self {
            session,
            camera: CameraRig::new(at, Vec2::ZERO),
            terrain: TerrainGrid::default(),
            router: InputRouter::new(Keys::default()),
            keymap_template: None,
            custom_keys: false,
            custom_terrain: false,
            hud: hud::HudStage::default(),
            menu: menu::MenuStage::default(),
            modal_surface: None,
            last_active_surface: ActiveSurface::None,
            cast: cast::Cast::default(),
            effects: effects::EffectStage::default(),
            fog: fog::FogGrid::new(fog::FOG_GRID_SIZE),
            scene_reader: SceneReader::default(),
            audio: audio::AudioStage::silent(at),
            hydration_cache: None,
            hydrated: hydrate::Hydrated::default(),
            overlay_pages: overlay_pages::OverlayPageRegistry::new(),
            viewport: clamped,
            cursor: [clamped[0] / 2, clamped[1] / 2],
            pan_keys: [false; 4],
            ally_click: AllyClick::Follow,
            last_epoch: None,
            initial_camera_framed: false,
            scene_revision: 1,
            last_digest: None,
            input_errors: 0,
            pending_scrub_seek: None,
            last_at: at,
            settings_requested: false,
        }
    }

    /// Attach a shared immutable `HydrationCache` keyed by `Pack::graph()`.
    pub fn set_hydration_cache(&mut self, cache: Arc<hydrate::HydrationCache>) {
        self.hydrated.shared_cache = Some(Arc::clone(&cache));
        self.hydration_cache = Some(cache);
    }

    fn bump_scene_revision(&mut self) {
        self.scene_revision = self.scene_revision.wrapping_add(1).max(1);
    }

    /// Mount a validated asset pack (and optional `Descriptor`) into `ClientApp`'s
    /// single `Resources` residency owner. Returns the allocated `AssetEpoch`.
    pub fn mount_pack(
        &mut self,
        at: Instant,
        pack: Arc<Pack>,
        descriptor: Option<Descriptor>,
    ) -> Result<AssetEpoch, ClientError> {
        self.audio.seat = self.session.app().authority().seat;
        let audio = &mut self.audio;
        let effects = &mut self.effects;
        let terrain = &self.terrain;
        self.session.asset_with(
            at,
            AssetEvent::Mount {
                pack,
                descriptor: descriptor.map(Box::new),
            },
            |ctx| {
                observe_tick(audio, effects, terrain, &ctx);
            },
        )?;
        self.hydrated = hydrate::Hydrated {
            shared_cache: self.hydration_cache.clone(),
            ..hydrate::Hydrated::default()
        };
        self.overlay_pages.reset();
        self.cast.reset();
        self.effects.reset_compiled();
        self.hud.clear();
        self.menu.clear();
        self.modal_surface = None;
        self.last_active_surface = ActiveSurface::None;
        self.settings_requested = false;
        self.last_at = at;
        self.audio.clear();
        if !self.custom_terrain {
            self.terrain = TerrainGrid::default();
        }
        self.fog.invalidate();
        self.bump_scene_revision();
        let epoch = self
            .session
            .app()
            .assets()
            .ok_or_else(|| ClientError::Ui("pack mount did not activate residency".into()))?
            .epoch();
        Ok(epoch)
    }

    /// Publish one verified decoded shard completion into `ClientApp`'s causally ordered queue.
    /// Stale completions are ignored without error.
    pub fn on_pack_ready(
        &mut self,
        at: Instant,
        completion: Completion,
    ) -> Result<(), ClientError> {
        let before = self.session.app().residency_version();
        self.audio.seat = self.session.app().authority().seat;
        let audio = &mut self.audio;
        let effects = &mut self.effects;
        let terrain = &self.terrain;
        self.session
            .asset_with(at, AssetEvent::Ready(completion), |ctx| {
                observe_tick(audio, effects, terrain, &ctx);
            })?;
        if self.session.app().residency_version() != before {
            self.bump_scene_revision();
        }
        Ok(())
    }

    /// Mark one shard request as failed or rejected in `ClientApp`'s causally ordered queue.
    pub fn on_pack_failed(
        &mut self,
        at: Instant,
        request: Request,
        rejected: bool,
    ) -> Result<(), ClientError> {
        self.audio.seat = self.session.app().authority().seat;
        let audio = &mut self.audio;
        let effects = &mut self.effects;
        let terrain = &self.terrain;
        let event = if rejected {
            AssetEvent::Rejected(request)
        } else {
            AssetEvent::FetchFailed(request)
        };
        self.session.asset_with(at, event, |ctx| {
            observe_tick(audio, effects, terrain, &ctx);
        })?;
        Ok(())
    }

    /// Current asset residency summary for the mounted pack.
    #[must_use]
    pub fn pack_census(&self) -> Option<Census> {
        self.session
            .app()
            .assets()
            .map(gemdota2_assets::Assets::census)
    }

    /// Diagnostic snapshot of mounted subsystems (world, terrain, actors, HUD, audio, particles).
    #[must_use]
    pub fn mount_stats(&self) -> MountStats {
        let app = self.session.app();
        let (Some(pack), Some(assets)) = (app.pack(), app.assets()) else {
            return MountStats {
                has_keys: self.custom_keys || self.hydrated.keys_hydrated,
                has_hud: self.hud.is_mounted(),
                has_menu: self.menu.has_any(),
                has_audio: self.audio.soundtrack.is_some(),
                has_terrain_grid: !matches!(self.terrain, TerrainGrid::Flat(_)),
                errors: self.hydrated.errors,
                ..MountStats::default()
            };
        };
        MountStats {
            has_pack: true,
            census: assets.census(),
            has_keys: self.custom_keys || self.hydrated.keys_hydrated,
            has_world: hydrate::ready_world(pack, assets, app.descriptor()).is_some(),
            has_terrain_grid: !matches!(self.terrain, TerrainGrid::Flat(_)),
            actor_count: self.cast.rig_count(),
            has_hud: self.hud.is_mounted(),
            has_menu: self.menu.has_any(),
            has_audio: self.audio.soundtrack.is_some(),
            particle_defs: self.effects.def_count(),
            active_particles: self.effects.active_particle_count(),
            errors: self.hydrated.errors,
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
            rate_hz: frame.rate().hz(),
            game_micros: frame.game_time().micros(),
            paused: pb.paused,
            speed_quarters: pb.speed.quarters(),
            perspective: snap.viewpoint.perspective,
            focus_seat: snap.viewpoint.focus,
            selected_unit: snap.selected_unit,
            finished: pb.finished,
        })
    }

    /// Hydrate keys, terrain, active Panorama screens, audio, and particles from newly-ready pack shards.
    pub fn hydrate_pack(&mut self, at: Instant) {
        self.last_at = at;
        let phase = self.phase();
        let want_settings = self.settings_requested
            || self.menu.settings_open()
            || self.menu.settings_needs_remount();
        let want_hud = matches!(phase, Phase::Starting | Phase::Playing | Phase::Ended(_));
        let want_selection = phase == Phase::Selecting;
        let want_dashboard = matches!(
            phase,
            Phase::Offline | Phase::Connecting | Phase::Lobby | Phase::Disconnected
        );

        let app = self.session.app();
        let (Some(pack), Some(assets)) = (app.pack(), app.assets()) else {
            return;
        };
        let version = app.residency_version();
        let need_hud = want_hud
            && !self.hydrated.hud_hydrated
            && !self.hydrated.hud_failed
            && !self.hud.is_mounted();
        let need_dashboard =
            want_dashboard && !self.hydrated.dashboard_hydrated && !self.menu.has_dashboard();
        let need_settings = want_settings
            && (!self.hydrated.settings_hydrated
                || !self.menu.has_settings()
                || self.menu.settings_needs_remount());
        let need_selection =
            want_selection && !self.hydrated.selection_hydrated && !self.menu.has_selection();
        let all_hydrated = (self.hydrated.keys_hydrated || self.hydrated.keys_failed)
            && (self.hydrated.terrain_hydrated || self.hydrated.terrain_failed)
            && !need_hud
            && !need_dashboard
            && !need_settings
            && !need_selection
            && self.hydrated.particles_hydrated
            && self.hydrated.audio_hydrated;
        if all_hydrated && self.hydrated.last_residency_version == version {
            return;
        }
        let desc = app.descriptor();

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
        if !self.hydrated.terrain_hydrated && !self.hydrated.terrain_failed && !self.custom_terrain
        {
            if let Some(frame) = hydrate::ready_map_frame(pack, assets, desc) {
                self.camera.set_map_frame(frame);
            }
            if let Some(hf) = hydrate::ready_heightfield(pack, assets, desc) {
                match TerrainGrid::from_heightfield(hf) {
                    Ok(grid) => {
                        self.terrain = grid;
                        self.hydrated.terrain_hydrated = true;
                    }
                    Err(_) => {
                        self.hydrated.errors.terrain =
                            self.hydrated.errors.terrain.saturating_add(1);
                        self.hydrated.terrain_failed = true;
                    }
                }
            } else if hydrate::ready_world(pack, assets, desc).is_some() {
                self.hydrated.terrain_hydrated = true;
            }
        }

        // 2. Stock Panorama screens mounted on demand for the active phase/modal.
        let mut hud_mounted = false;
        let need_any_menu = need_dashboard || need_settings || need_selection;
        let panorama_shared = if (need_hud || need_any_menu)
            && let Some(desc) = desc
        {
            match hydrate::resolve_panorama_shared(&mut self.hydrated, pack, assets, desc) {
                Some(Ok(shared)) => Some(shared),
                Some(Err(local_errors)) => {
                    if need_hud {
                        self.hydrated.errors.merge(local_errors);
                        if local_errors.total() > 0 {
                            self.hydrated.hud_failed = true;
                        } else if assets.census().pending == 0 {
                            self.hydrated.hud_hydrated = true;
                        }
                    }
                    if assets.census().pending == 0 {
                        if need_dashboard {
                            self.hydrated.dashboard_hydrated = true;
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
            None
        };
        if need_hud
            && let Some(desc) = desc
            && let Some(shared) = &panorama_shared
        {
            let before_errors = self.hydrated.errors.total();
            if let Some(built) = hydrate::build_hud_with_shared(
                pack,
                assets,
                desc,
                shared,
                self.viewport,
                at,
                &mut self.hydrated.errors,
            ) {
                self.hydrated.hud_image_links.extend(built.image_links);
                let (texture_regions, regions) = hydrate::register_overlay_textures(
                    &mut self.overlay_pages,
                    pack,
                    assets,
                    &built.texture_links,
                    &self.hydrated.hud_image_links,
                );
                self.hydrated.hud_texture_links = built.texture_links;
                if self
                    .hud
                    .mount(built.hud, Vec::new(), regions.clone())
                    .is_ok()
                {
                    if let Some((_, surface)) = &mut self.hud.hud {
                        surface.texture_links = self.hydrated.hud_texture_links.clone();
                        surface.texture_regions = texture_regions;
                    }
                    self.hydrated.hud_hydrated = true;
                    hud_mounted = true;
                } else {
                    self.hydrated.errors.hud_layout =
                        self.hydrated.errors.hud_layout.saturating_add(1);
                    self.hydrated.hud_failed = true;
                }
            } else if self.hydrated.errors.total() > before_errors {
                self.hydrated.hud_failed = true;
            } else if assets.census().pending == 0 {
                self.hydrated.hud_hydrated = true;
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
                        if self.hydrated.menu_texture_links.is_empty() {
                            self.hydrated.menu_texture_links = built.texture_links;
                        }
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
                            .mount_dashboard(
                                built.dashboard,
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
                        self.hydrated.dashboard_hydrated = true;
                    }
                    Some(None) if assets.census().pending == 0 => {
                        self.hydrated.dashboard_hydrated = true;
                    }
                    Some(None) | None => {}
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
                    Some(None) if assets.census().pending == 0 => {
                        self.hydrated.settings_hydrated = true;
                    }
                    Some(None) | None => {}
                }
            }
            if need_selection {
                match hydrate::build_selection_with_shared(
                    pack,
                    assets,
                    desc,
                    shared,
                    self.viewport,
                    at,
                    &mut self.hydrated.errors,
                ) {
                    Some(Some(built)) => {
                        self.hydrated.hud_image_links.extend(built.image_links);
                        self.hydrated.menu_texture_links = built.texture_links;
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
                    Some(None) if assets.census().pending == 0 => {
                        self.hydrated.selection_hydrated = true;
                    }
                    Some(None) | None => {}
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

        // 3. Particle definitions from cooked ParticleSets.
        let mut particles_changed = false;
        if !self.hydrated.particles_hydrated
            && let Some(desc) = desc
        {
            let before_tex = self.hydrated.particle_textures.len();
            let cache_ref = self.hydrated.shared_cache.as_deref();
            let saw_pending = self.effects.hydrate(
                pack,
                assets,
                desc,
                cache_ref,
                &mut self.hydrated.particle_textures,
            );
            if !saw_pending && assets.census().pending == 0 {
                self.hydrated.particles_hydrated = true;
            }
            particles_changed = self.hydrated.particle_textures.len() != before_tex;
        }

        // 4. Audio (Routing + Catalog + Media + Soundtrack) initialized from real authority/viewpoint.
        let mut mounted_audio = None;
        if !self.hydrated.audio_hydrated
            && self.audio.soundtrack.is_none()
            && assets.census().pending == 0
            && let Some(desc) = desc
            && let Some(rate) = app.rate()
        {
            let snap = self.session.snapshot(at);
            let perspective = snap.viewpoint.perspective;
            let seat = snap.authority.seat;
            let match_id = snap.match_id;
            let game_tick = snap.frame.as_ref().map_or(0, WorldFrame::game_tick);
            let world_epoch = snap.frame.as_ref().map(|f| f.header().epoch);
            let (audio_view, seed, _) = audio::audio_identity(perspective, seat, match_id);
            let audio_epoch = self.audio.next_epoch(world_epoch.unwrap_or(0));
            let cache_ref = self.hydrated.shared_cache.as_deref();
            if let Some((routing, media, mut track)) = hydrate::build_audio_cached(
                pack,
                assets,
                desc,
                hydrate::AudioInit {
                    rate,
                    epoch: audio_epoch,
                    perspective: audio_view,
                    seed,
                    game_tick,
                },
                cache_ref,
                &mut self.hydrated.errors,
            ) {
                if let Some(pb) = snap.playback {
                    let speed = (!pb.paused).then_some(pb.speed);
                    if track.speed(speed).is_err() {
                        self.audio.speed_errors = self.audio.speed_errors.saturating_add(1);
                    }
                }
                mounted_audio = Some((routing, media, track, audio_epoch, world_epoch, seat));
                self.hydrated.audio_hydrated = true;
            } else {
                self.hydrated.audio_hydrated = true;
            }
        }
        // 5. Propagate newly resident pack image display dimensions to every mounted UI surface
        //    whenever late pack shards advance residency_version.
        let mut ui_sizes_updated = false;
        if self.hydrated.last_residency_version != version {
            let shared_ref = self.hydrated.panorama_shared.as_deref();
            if !hud_mounted
                && let Some((hud, surface)) = &mut self.hud.hud
                && hydrate::register_ui_stock_image_sizes(pack, assets, hud.ui_mut(), shared_ref)
                && surface.invalidate(hud.ui()).is_ok()
            {
                ui_sizes_updated = true;
            }
            if let Ok(true) = self.menu.sync_stock_image_sizes(pack, assets, shared_ref) {
                ui_sizes_updated = true;
            }
            if ui_sizes_updated {
                self.modal_surface = None;
            }
        }
        self.hydrated.last_residency_version = version;
        if hud_mounted || menu_mounted || particles_changed || ui_sizes_updated {
            self.bump_scene_revision();
        }
        if let Some((routing, media, track, audio_epoch, world_epoch, seat)) = mounted_audio {
            self.audio
                .install(routing, media, track, audio_epoch, world_epoch, seat);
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

    #[must_use]
    pub fn last_frame_digest(&self) -> Option<FrameDigest> {
        self.last_digest
    }

    #[must_use]
    pub fn has_overlay(&self) -> bool {
        self.hud.is_mounted() || self.menu.has_any()
    }

    #[must_use]
    pub fn overlay_page_entries(&self) -> &[overlay_pages::OverlayPageSource] {
        self.overlay_pages.entries()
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

    #[must_use]
    pub fn active_publication(&self, phase: Phase) -> Option<&Publication> {
        if self.last_active_surface.is_composed_modal()
            && let Some(surface) = &self.modal_surface
        {
            return Some(&surface.publication);
        }
        if let Some(pub_ref) = self.menu.publication(phase) {
            return Some(pub_ref);
        }
        self.hud.publication()
    }

    #[must_use]
    pub fn active_ui(&self) -> Option<&gemdota2_ui::Ui> {
        let phase = self.phase();
        self.menu.active_ui(phase).or_else(|| self.hud.ui())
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
        self.menu.set_connect_target(address, name);
    }

    pub fn set_local_recordings(&mut self, items: Vec<LocalRecording>) {
        self.menu.set_local_recordings(items);
    }

    pub fn set_recording_perspective(&mut self, perspective: gemdota2_engine::api::Perspective) {
        self.menu.set_recording_perspective(perspective);
    }

    pub fn set_dashboard_view(&mut self, view: DashboardView) {
        self.menu.set_dashboard_view(view);
    }

    pub fn report_connection_error(&mut self, reason: String) {
        self.menu.report_connection_error(reason);
    }

    /// Reset the active network session back to a fresh `Phase::Offline` state while
    /// preserving mounted pack assets and hydrated menu UI.
    pub fn reset_network(&mut self, at: Instant) {
        self.session.reset_network();
        self.router.cancel();
        self.menu.clear_searching();
        self.modal_surface = None;
        self.last_active_surface = ActiveSurface::None;
        self.last_epoch = None;
        self.initial_camera_framed = false;
        self.last_at = at;
        self.audio.clear();
        self.fog.invalidate();
    }

    /// Record an unexpected host transport close (EOF/drop) so the UI enters `Phase::Disconnected`
    /// and displays the Reconnect / Abandon dock.
    pub fn on_transport_closed(&mut self, reason: Option<String>) {
        self.session.mark_disconnected();
        self.router.cancel();
        self.menu.on_transport_closed(reason);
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
                self.menu.report_connection_error(err.to_string());
                return Err(err.into());
            }
        };
        self.session = session;
        self.router.cancel();
        self.hydrated = hydrate::Hydrated {
            shared_cache: self.hydration_cache.clone(),
            ..hydrate::Hydrated::default()
        };
        self.overlay_pages.reset();
        self.cast.reset();
        self.effects.reset_compiled();
        self.hud.clear();
        self.menu.clear();
        self.modal_surface = None;
        self.last_active_surface = ActiveSurface::None;
        self.settings_requested = false;
        self.last_epoch = None;
        self.initial_camera_framed = false;
        self.last_at = at;
        self.audio.clear();
        if !self.custom_terrain {
            self.terrain = TerrainGrid::default();
        }
        self.fog.invalidate();
        self.bump_scene_revision();
        Ok(())
    }

    pub fn set_dashboard_popup_blur(&mut self, blurred: bool) -> Result<(), ClientError> {
        self.menu.set_dashboard_popup_blur(blurred)
    }

    #[must_use]
    pub fn dashboard_view(&self) -> DashboardView {
        self.menu.dashboard_view()
    }

    pub fn open_settings(&mut self, open: bool) {
        self.settings_requested = open;
        if open && (!self.menu.has_settings() || self.menu.settings_needs_remount()) {
            self.hydrate_pack(self.last_at);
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
        self.menu.drain_commands()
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
    pub fn audio_errors(&self) -> u64 {
        self.audio.reproject_errors
            + self.audio.project_errors
            + self.audio.commit_errors
            + self.audio.speed_errors
    }

    #[must_use]
    pub fn input_errors(&self) -> u64 {
        self.input_errors
    }

    #[must_use]
    pub fn clamped_frames(&self) -> u64 {
        self.hud.clamped_frames()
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

    #[must_use]
    pub fn actor_pose_palette(&self, id: EntityId) -> Option<&[Bone]> {
        self.cast.pose_palette(id)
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
        if let Some(desc) = self.session.app().descriptor()
            && !desc.default_keymap.templates.is_empty()
        {
            let keys = Keys::from_keymap(&desc.default_keymap, Some(template))
                .map_err(|e| ClientError::Ui(format!("keymap {template}: {e:?}")))?;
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
        self.audio
            .install(routing, media, soundtrack, epoch, None, seat);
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
        let perspective = snap.viewpoint.perspective;
        let seat = snap.authority.seat;
        let match_id = snap.match_id;
        let frame_info = snap
            .frame
            .as_ref()
            .map(|f| (f.header().epoch, f.game_tick()));
        let playback = snap.playback;
        self.audio.seat = seat;

        if let Some((epoch, game_tick)) = frame_info {
            if self.last_epoch.is_some_and(|prev| prev != epoch) {
                self.effects.clear_active();
                self.scene_reader.invalidate();
                self.fog.invalidate();
            }
            self.last_epoch = Some(epoch);
            self.audio
                .reproject_if_needed(epoch, perspective, seat, match_id, game_tick)?;
        }
        if let (Some(pb), Some(track)) = (playback, &mut self.audio.soundtrack) {
            let speed = (!pb.paused).then_some(pb.speed);
            if self.audio.last_speed != Some(speed) {
                track
                    .speed(speed)
                    .map_err(|e| ClientError::Audio(format!("speed: {e:?}")))?;
                self.audio.last_speed = Some(speed);
            }
        }
        Ok(())
    }

    pub fn input(&mut self, at: Instant, input: Input) -> Result<(), ClientError> {
        self.audio.seat = self.session.app().authority().seat;
        let audio = &mut self.audio;
        let effects = &mut self.effects;
        let terrain = &self.terrain;
        self.session.input_with(at, input, |ctx| {
            observe_tick(audio, effects, terrain, &ctx);
        })?;
        self.sync_epoch_and_audio(at)
    }

    pub fn asset_event(&mut self, at: Instant, event: AssetEvent) -> Result<(), ClientError> {
        self.audio.seat = self.session.app().authority().seat;
        let audio = &mut self.audio;
        let effects = &mut self.effects;
        let terrain = &self.terrain;
        self.session.asset_with(at, event, |ctx| {
            observe_tick(audio, effects, terrain, &ctx);
        })?;
        self.bump_scene_revision();
        Ok(())
    }

    pub fn on_server_frame(&mut self, at: Instant, frame: &[u8]) -> Result<(), ClientError> {
        self.audio.seat = self.session.app().authority().seat;
        let audio = &mut self.audio;
        let effects = &mut self.effects;
        let terrain = &self.terrain;
        if let Err(err) = self.session.receive_frame(at, frame, |ctx| {
            observe_tick(audio, effects, terrain, &ctx);
        }) {
            self.menu.report_connection_error(err.to_string());
            return Err(err.into());
        }
        self.sync_epoch_and_audio(at)
    }

    pub fn on_server_msg(&mut self, at: Instant, msg: ServerMsg) -> Result<(), ClientError> {
        self.audio.seat = self.session.app().authority().seat;
        let audio = &mut self.audio;
        let effects = &mut self.effects;
        let terrain = &self.terrain;
        if let Err(err) = self.session.receive_msg(at, msg, |ctx| {
            observe_tick(audio, effects, terrain, &ctx);
        }) {
            self.menu.report_connection_error(err.to_string());
            return Err(err.into());
        }
        self.sync_epoch_and_audio(at)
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
                .map(|h| h.observation().pos)
        });
        if let Some(pos) = hero_pos {
            self.camera.center_on(at, pos);
            self.initial_camera_framed = true;
        }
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

    pub fn on_wheel(&mut self, _at: Instant, steps: i32) {
        if self.menu.settings_open() {
            let res = self.menu.on_settings_wheel(steps);
            debug_assert!(res.is_ok(), "settings scroll failed: {res:?}");
            return;
        }
        self.camera.zoom(steps);
    }

    pub fn on_pointer_lost(&mut self, at: Instant, source: Pointer) -> Result<(), ClientError> {
        self.flush_pending_scrub_seek(at)?;
        self.camera.clear_edge_pan(at);
        if let Some((hud, _)) = &mut self.hud.hud {
            self.router
                .pointer_lost(hud, at, source)
                .map_err(|e| ClientError::Ui(format!("pointer lost: {e:?}")))?;
        }
        Ok(())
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
            } => {
                self.on_key(at, code, modifiers, down)?;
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
            HostEvent::Wheel { steps } => {
                self.on_wheel(at, steps);
                Ok(None)
            }
            HostEvent::Resize { size } => {
                self.resize(size);
                Ok(None)
            }
        }
    }

    /// Route a physical W3C `KeyboardEvent.code` edge through ONE unified `Keys` / `InputRouter` path.
    pub fn on_key(
        &mut self,
        at: Instant,
        code: &str,
        modifiers: Modifiers,
        down: bool,
    ) -> Result<(), ClientError> {
        if down {
            self.flush_pending_scrub_seek(at)?;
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
            return Ok(());
        }
        if self
            .menu
            .on_dashboard_key(self.phase(), code, modifiers, down)
        {
            return Ok(());
        }
        if self.phase() == Phase::Selecting
            && let Some(sel) = self.menu.selection_mut()
        {
            if !down {
                return Ok(());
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
                    self.input(at, cmd)?;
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
            return Ok(());
        }
        let alt_now = if matches!(code, "AltLeft" | "AltRight") {
            down
        } else {
            modifiers.alt
        };
        if let Some(hud) = self.hud.match_hud_mut() {
            hud.set_alt_held(alt_now);
        }
        // Intercept text typing when interactive Chat or Shop Search is focused.
        if let Some(hud) = self.hud.match_hud_mut() {
            if hud.chat_active() {
                if !down {
                    return Ok(());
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
                    self.input(at, cmd)?;
                }
                let snap = self.session.snapshot(at);
                self.hud.bind_snapshot(self.session.app(), &snap)?;
                return Ok(());
            }
            if hud.shop_search_focused() {
                if !down {
                    return Ok(());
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
                        hud.shop_search_backspace()
                            .map_err(|e| ClientError::Ui(format!("shop search: {e:?}")))?;
                    }
                    _ => {
                        if let Some(ch) = w3c_printable_char(code, modifiers) {
                            hud.shop_search_push_char(ch)
                                .map_err(|e| ClientError::Ui(format!("shop search: {e:?}")))?;
                        }
                    }
                }
                let snap = self.session.snapshot(at);
                self.hud.bind_snapshot(self.session.app(), &snap)?;
                return Ok(());
            }
        }

        let (auth, hero_pos, route) = {
            let snap = self.session.snapshot(at);
            let auth = snap.authority;
            if let Some(slot) = input::pan_key_slot(code, modifiers, auth) {
                self.pan_keys[slot] = down;
                self.initial_camera_framed = true;
                let dx = i8::from(self.pan_keys[1]) - i8::from(self.pan_keys[0]);
                let dy = i8::from(self.pan_keys[2]) - i8::from(self.pan_keys[3]);
                self.camera.set_key_pan(at, [dx, dy]);
                return Ok(());
            }

            let Some(chord) =
                Chord::from_w3c_code(code, modifiers.alt, modifiers.ctrl, modifiers.shift)
            else {
                return Ok(());
            };
            if !down {
                if let KeyRoute::Scoreboard(show) = self.router.key_up(chord) {
                    self.hud.show_scores(show);
                }
                if self.router.keys().lookup(chord)
                    == Some(gemdota2_engine::api::Hotkey::SelectHero)
                    && self.camera.following()
                {
                    let hero_pos = auth
                        .seat
                        .and_then(|s| snap.frame.as_ref().and_then(|f| f.hero(s)))
                        .map(|h| h.observation().pos);
                    self.camera.set_follow(at, false, hero_pos);
                }
                return Ok(());
            }
            let hero_pos = auth
                .seat
                .and_then(|s| snap.frame.as_ref().and_then(|f| f.hero(s)))
                .map(|h| h.observation().pos);
            let route = match self.router.press_snapshot(chord, &snap) {
                Ok(route) => route,
                Err(_) => {
                    self.input_errors = self.input_errors.saturating_add(1);
                    KeyRoute::Ignored
                }
            };
            (auth, hero_pos, route)
        };

        match route {
            KeyRoute::Scoreboard(show) => self.hud.show_scores(show),
            KeyRoute::ShopToggle => {
                if let Some(hud) = self.hud.match_hud_mut() {
                    hud.toggle_shop()
                        .map_err(|e| ClientError::Ui(format!("shop toggle: {e:?}")))?;
                }
                let snap = self.session.snapshot(at);
                self.hud.bind_snapshot(self.session.app(), &snap)?;
            }
            KeyRoute::PurchaseQuickbuy => {
                let cmd = self
                    .hud
                    .match_hud()
                    .and_then(gemdota2_engine::api::MatchHud::buy_quickbuy_input);
                if let Some(cmd) = cmd {
                    self.input(at, cmd)?;
                }
            }
            KeyRoute::PurchaseSticky => {
                let cmd = self
                    .hud
                    .match_hud()
                    .and_then(gemdota2_engine::api::MatchHud::buy_sticky_input);
                if let Some(cmd) = cmd {
                    self.input(at, cmd)?;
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
                if let Some(hud) = self.hud.match_hud_mut() {
                    hud.close_chat();
                    hud.close_shop();
                    hud.set_talents_open(false);
                }
                let snap = self.session.snapshot(at);
                self.hud.bind_snapshot(self.session.app(), &snap)?;
            }
            KeyRoute::CenterHero => self.center_on_hero(at),
            KeyRoute::FocusWorld(pos) => self.focus_point(at, pos),
            KeyRoute::Issue(input) => {
                let recenter_focus = matches!(input, Input::Focus(Some(_)));
                if let Input::Select(_, _) = input
                    && let Some(pos) = hero_pos
                {
                    self.camera.center_on(at, pos);
                    if self.camera.hold_select_to_follow() {
                        self.camera.set_follow(at, true, Some(pos));
                    }
                }
                self.input(at, input)?;
                if recenter_focus {
                    self.center_on_hero(at);
                }
            }
            KeyRoute::Quick(_) if auth.seat.is_some() => {
                if let Some(cmd) = self.resolve_quick_cast(at) {
                    self.input(at, cmd)?;
                }
            }
            KeyRoute::Quick(_)
            | KeyRoute::Ignored
            | KeyRoute::Chat(_)
            | KeyRoute::Learn
            | KeyRoute::Aim(_)
            | KeyRoute::MinimapPing(_)
            | KeyRoute::HudStateChanged => {}
        }
        Ok(())
    }

    fn resolve_quick_cast(&mut self, at: Instant) -> Option<Input> {
        let snap = self.session.snapshot(at);
        let seat = snap.authority.seat?;
        let frame = snap.frame?;
        let hero_pos = frame.hero(seat).map(|h| h.observation().pos);
        let cam = self
            .camera
            .camera(at, self.viewport, &self.terrain, hero_pos)
            .ok()?;
        let depth = self.terrain.ray_depth(&cam, self.cursor).ok()?;
        let mut picker = frame.picker(&cam, self.cursor, depth).ok()?;
        self.cast
            .consider_posed_units(&mut picker, &frame, &self.terrain);
        self.router.release(&picker).ok().flatten()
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
        if self.menu.settings_open() {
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
            if matches!(gesture, Gesture::Up)
                && (!self.menu.has_settings() || self.menu.settings_needs_remount())
            {
                self.settings_requested = true;
                self.hydrate_pack(at);
                self.settings_requested = false;
                self.menu.open_settings(false);
            }
            let submitted = self.menu.pointer_selection(
                at,
                self.session.app().lobby(),
                source,
                gesture,
                self.cursor,
            )?;
            if self.menu.settings_open() {
                self.settings_requested = true;
            }
            if let Some(input) = submitted {
                self.input(at, input)?;
            }
            return Ok(None);
        }
        if matches!(
            phase,
            Phase::Offline | Phase::Connecting | Phase::Lobby | Phase::Disconnected
        ) {
            if matches!(gesture, Gesture::Up)
                && (!self.menu.has_settings() || self.menu.settings_needs_remount())
            {
                self.settings_requested = true;
                self.hydrate_pack(at);
                self.settings_requested = false;
                self.menu.open_settings(false);
            }
            let outcome =
                self.menu
                    .on_dashboard_pointer(at, phase, source, gesture, self.cursor)?;
            if self.menu.settings_open() {
                self.settings_requested = true;
            }
            match outcome {
                menu::DashboardOutcome::None => {}
                menu::DashboardOutcome::ResetOffline => {
                    self.reset_network(at);
                }
                menu::DashboardOutcome::ResetAndConnect { name, role } => {
                    if self.phase() != Phase::Offline {
                        self.reset_network(at);
                    }
                    self.input(at, Input::Connect { name, role })?;
                }
                menu::DashboardOutcome::LeaveAndDisconnect => {
                    self.input(at, Input::Leave)?;
                }
            }
            return Ok(None);
        }
        if phase != Phase::Playing {
            return Ok(None);
        }
        let gesture = match gesture {
            Gesture::Context(_) => Gesture::Context(self.ally_click),
            other => other,
        };

        let mut follow_focus: Option<SlotId> = None;
        let outcome = {
            let snap = self.session.snapshot(at);
            let Some(frame) = &snap.frame else {
                return Ok(None);
            };
            let hero_pos = snap
                .viewpoint
                .focus
                .or(snap.authority.seat)
                .and_then(|s| frame.hero(s))
                .map(|h| h.observation().pos);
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
            self.cast
                .consider_posed_units(&mut picker, frame, &self.terrain);

            if let Some((hud, _)) = &mut self.hud.hud {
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
                    Err(_) => {
                        self.input_errors = self.input_errors.saturating_add(1);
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
                            KeyRoute::Issue(hit.select())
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
            }
        };

        if matches!(gesture, Gesture::Move) {
            let over_hud = outcome
                .as_ref()
                .is_some_and(|(hover, _)| matches!(hover, Some(Hover::Panel(_))));
            if over_hud {
                self.camera.clear_edge_pan(at);
            } else {
                self.camera
                    .set_edge_pan(at, self.cursor, self.viewport, EDGE_PAN_MARGIN_PX);
            }
        }
        if let Some((hover, route)) = outcome {
            match route {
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
                    let recenter_focus = matches!(input, Input::Focus(Some(_)));
                    self.input(at, input)?;
                    if let Some(slot) = follow_focus {
                        self.input(at, Input::Focus(Some(slot)))?;
                    }
                    if recenter_focus {
                        self.center_on_hero(at);
                    }
                    let next_snap = self.session.snapshot(at);
                    self.hud.bind_snapshot(self.session.app(), &next_snap)?;
                    return Ok(hover);
                }
                KeyRoute::FocusWorld(pos) => {
                    if !matches!(gesture, Gesture::Move) {
                        self.flush_pending_scrub_seek(at)?;
                    }
                    self.focus_point(at, pos);
                    return Ok(hover);
                }
                KeyRoute::MinimapPing(_) | KeyRoute::HudStateChanged => {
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
                .map(|h| h.observation().pos)
        {
            self.camera.center_on(at, pos);
            self.initial_camera_framed = true;
        }
        let hero_pos = snap.frame.as_ref().and_then(|frame| {
            snap.viewpoint
                .focus
                .or(snap.authority.seat)
                .and_then(|s| frame.hero(s).map(|h| h.observation().pos))
        });
        let focus = self.camera.focus_point(at, &self.terrain, hero_pos);
        let point = Point(focus.raw().map(|v| ((v * 1000) >> 16) as i32));
        if let Some(listener) = gemdota2_audio::Listener::new(point, [1, 0, 0]) {
            self.audio.listener = listener;
        }
    }

    /// Advance hydration, match timeline, tick observers (audio + effects), and audio horizon.
    pub fn advance_frame(&mut self, at: Instant) -> Result<(), ClientError> {
        self.flush_pending_scrub_seek(at)?;
        self.hydrate_pack(at);
        self.update_audio_listener(at);
        if self.audio.soundtrack.is_some() && self.audio.world_epoch.is_none() {
            self.sync_epoch_and_audio(at)?;
        }

        self.audio.seat = self.session.app().authority().seat;
        {
            let audio = &mut self.audio;
            let effects = &mut self.effects;
            let terrain = &self.terrain;
            self.session.advance(at, |ctx| {
                observe_tick(audio, effects, terrain, &ctx);
            })?;
        }

        self.update_audio_listener(at);
        self.audio.advance_horizon(at);
        self.sync_epoch_and_audio(at)
    }

    /// Synchronize visible CPU actor rigs and HUD stock image links prior to GPU scene staging.
    /// Returns `Ok(None)` when a seekable timeline has not yet produced a displayed frame.
    pub fn sync_scene_state(&mut self, at: Instant) -> Result<Option<FrameHeader>, ClientError> {
        let mut revision_bumped = false;
        let cut = {
            let snap = self.session.snapshot(at);
            if snap.frame.is_none() && snap.authority.seek.is_some() {
                return Ok(None);
            }
            let app = self.session.app();
            if let Some(frame) = &snap.frame
                && self.cast.sync_rigs(&mut self.hydrated, app, frame)
            {
                revision_bumped = true;
            }
            if let (Some(pack), Some(assets)) = (app.pack(), app.assets()) {
                let shared_ref = self.hydrated.panorama_shared.as_deref();
                let mut menu_links_added = false;
                if let Some(ui) = self.menu.active_ui_mut(snap.phase) {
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
                    menu_links_added |= hydrate::collect_stock_image_links_for_ui(
                        pack,
                        assets,
                        base_ui,
                        &mut self.hydrated.hud_image_links,
                        shared_ref,
                    );
                }
                if menu_links_added {
                    let (menu_tex_regions, regions) = hydrate::register_overlay_textures(
                        &mut self.overlay_pages,
                        pack,
                        assets,
                        &self.hydrated.menu_texture_links,
                        &self.hydrated.hud_image_links,
                    );
                    self.menu.set_regions(&menu_tex_regions, &regions)?;
                    self.modal_surface = None;
                }
            }
            if snap.phase != Phase::Selecting
                && snap.frame.is_some()
                && self.hud.bind_snapshot(app, &snap)?
                && self.hydrated.hud_hydrated
                && let (Some(pack), Some(assets)) = (app.pack(), app.assets())
                && let Some((hud, _)) = &mut self.hud.hud
            {
                let shared_ref = self.hydrated.panorama_shared.as_deref();
                let list = hud.ui().draw_list();
                if hydrate::collect_stock_image_links(
                    pack,
                    assets,
                    &list,
                    &mut self.hydrated.hud_image_links,
                    Some(hud.ui_mut()),
                    shared_ref,
                ) {
                    let (texture_regions, regions) = hydrate::register_overlay_textures(
                        &mut self.overlay_pages,
                        pack,
                        assets,
                        &self.hydrated.hud_texture_links,
                        &self.hydrated.hud_image_links,
                    );
                    self.hud.set_regions(texture_regions, regions)?;
                    self.modal_surface = None;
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
        self.hud.invalidate()?;
        self.menu.invalidate()?;
        self.modal_surface = None;
        Ok(())
    }

    /// Evaluate all CPU presentation stages for `at`, returning canonical `DrawFrame`,
    /// deterministic `FrameDigest`, and incremental FoW/UI deltas.
    pub fn build_draw_frame(
        &mut self,
        at: Instant,
        bind_hud: bool,
    ) -> Result<Option<PreparedFrame>, ClientError> {
        let snap = self.session.snapshot(at);
        let phase = snap.phase;
        if snap.frame.is_none() && snap.authority.seek.is_some() {
            return Ok(None);
        }

        let (cut, game_micros, hero_pos) = match &snap.frame {
            Some(frame) => {
                self.effects.retire_before(frame.game_time());
                let hero = snap
                    .viewpoint
                    .focus
                    .or(snap.authority.seat)
                    .and_then(|s| frame.hero(s).map(|h| h.observation().pos));
                (frame.header(), frame.game_time().micros(), hero)
            }
            None => (
                FrameHeader {
                    epoch: 0,
                    sequence: 0,
                    tick: 0,
                    fraction: 0,
                },
                0,
                None,
            ),
        };

        let sample = Sample::from_q16(cut.fraction);
        let inspected_seat = snap.frame.as_ref().and_then(|frame| {
            snap.viewpoint
                .focus
                .or(snap.authority.seat)
                .or_else(|| frame.players().first().map(|p| p.slot))
        });
        let portrait_actor = snap.frame.as_ref().and_then(|frame| {
            self.cast
                .portrait_target(frame, inspected_seat, &self.terrain)
        });
        let offscreen_avail = hud::OffscreenAvailability {
            blur: true,
            scene_panel: portrait_actor.is_some() || phase != Phase::Playing,
            particle_scene: true,
        };

        let target_surface = if self.menu.settings_open() {
            if phase == Phase::Selecting && self.menu.has_selection() {
                ActiveSurface::ModalOverSelection
            } else if matches!(
                phase,
                Phase::Offline | Phase::Connecting | Phase::Lobby | Phase::Disconnected
            ) && self.menu.has_dashboard()
            {
                ActiveSurface::ModalOverDashboard
            } else if snap.frame.is_some() && self.hud.is_mounted() {
                ActiveSurface::ModalOverHud
            } else {
                ActiveSurface::Settings
            }
        } else if phase == Phase::Selecting && self.menu.has_selection() {
            ActiveSurface::Selection
        } else if matches!(
            phase,
            Phase::Offline | Phase::Connecting | Phase::Lobby | Phase::Disconnected
        ) && self.menu.has_dashboard()
        {
            ActiveSurface::Dashboard
        } else if snap.frame.is_some() && self.hud.is_mounted() {
            ActiveSurface::Hud
        } else {
            ActiveSurface::None
        };
        if target_surface != self.last_active_surface {
            self.modal_surface = None;
            match target_surface {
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

        if phase == Phase::Selecting {
            self.menu.sync_selection_chat(snap.chat)?;
        }
        let page_keys = self.overlay_pages.keys();
        let (ui_ready, mut overlay, detected_offscreen) = match target_surface {
            ActiveSurface::Settings | ActiveSurface::Selection | ActiveSurface::Dashboard => {
                match self.menu.bind_and_refresh_active(
                    at,
                    phase,
                    snap.lobby,
                    page_keys,
                    offscreen_avail,
                )? {
                    Some((frame, detected)) => (true, frame, detected),
                    None => (
                        false,
                        OverlayFrame::default(),
                        hud::DetectedOffscreen::default(),
                    ),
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
                        let frustum = self.project_minimap_frustum(at, hero_pos);
                        self.hud.set_minimap_frustum(frustum);
                        if let Some(hud) = self.hud.match_hud_mut() {
                            hud.set_keys(self.router.keys());
                        }
                        if bind_hud {
                            self.hud.bind_snapshot(self.session.app(), &snap)?;
                        }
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
                    let composed = gemdota2_ui::draw::DrawList::composite_over(
                        &base_list,
                        &modal_list,
                        Some(MODAL_SCRIM_RGBA),
                    );
                    let surface = match &mut self.modal_surface {
                        Some(s) => {
                            s.paths = paths;
                            s.texture_links = tex_links;
                            s.texture_regions = tex_regions;
                            s.regions = regions;
                            s
                        }
                        slot @ None => {
                            let mut s = hud::UiSurface::from_draw_list(
                                gemdota2_ui::draw::DrawList::composite_over(
                                    &base_list,
                                    &modal_list,
                                    Some(MODAL_SCRIM_RGBA),
                                ),
                                paths,
                                regions,
                            )
                            .map_err(ClientError::Ui)?;
                            s.texture_links = tex_links;
                            s.texture_regions = tex_regions;
                            slot.insert(s)
                        }
                    };
                    let detected = surface
                        .refresh_draw_list_with_offscreen(composed, offscreen_avail)
                        .map_err(ClientError::Ui)?;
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
                let frustum = self.project_minimap_frustum(at, hero_pos);
                self.hud.set_minimap_frustum(frustum);
                if let Some(hud) = self.hud.match_hud_mut() {
                    hud.set_keys(self.router.keys());
                }
                let refreshed = if bind_hud {
                    self.hud.bind_and_refresh(
                        self.session.app(),
                        &snap,
                        page_keys,
                        offscreen_avail,
                    )?
                } else {
                    self.hud.refresh_surface(page_keys, offscreen_avail)?
                };
                match refreshed {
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
        if ui_ready {
            overlay.offscreen.blur = detected_offscreen.blur;
            for panel in detected_offscreen.scene_panels {
                let scene_key = scene_panel_residency_key(
                    b"offscreen.scene_panel.",
                    panel.doc_id,
                    panel.panel_id,
                    &panel.kind,
                    &panel.attrs,
                );
                let is_live_portrait = panel.attrs.map.is_none()
                    && (panel.kind == "DOTAPortrait"
                        || panel.attrs.unit.is_some()
                        || phase == Phase::Playing);
                if is_live_portrait && let Some(actor) = portrait_actor {
                    let (pview, clear_color) =
                        view::portrait_view(&actor, &panel.attrs, sample, panel.aspect);
                    overlay.offscreen.scene_panels.push(ScenePanelPass {
                        panel_id: panel.panel_id,
                        target_page: OverlayPageId::SCENE_PORTRAIT,
                        atlas_rect: panel.atlas_rect,
                        actor_key: Some(actor.actor_key),
                        model_key: Some(actor.model_key),
                        scene_key,
                        view: pview,
                        clear_color,
                    });
                } else {
                    // Non-world `<DOTAScenePanel>` (`map=`/`unit=` menu & pregame backdrops) pack
                    // their bounded offscreen atlas slot and camera view now; standalone preview
                    // actors/maps outside live world entities arrive in Phase C1 `Resident`.
                    let opaque_bg = phase != Phase::Playing;
                    let (sview, clear_color) =
                        view::scene_panel_view(&panel.attrs, sample, panel.aspect, opaque_bg);
                    overlay.offscreen.scene_panels.push(ScenePanelPass {
                        panel_id: panel.panel_id,
                        target_page: OverlayPageId::SCENE_PORTRAIT,
                        atlas_rect: panel.atlas_rect,
                        actor_key: None,
                        model_key: None,
                        scene_key,
                        view: sview,
                        clear_color,
                    });
                }
            }
            for ps in detected_offscreen.particle_scenes {
                // `<DOTAParticleScenePanel>` offscreen pass and camera view are wired; standalone
                // preview particle systems outside world entities arrive in Phase C1 `Resident`.
                let scene_key = scene_panel_residency_key(
                    b"offscreen.particle_scene.",
                    ps.doc_id,
                    ps.panel_id,
                    ps.particle.as_deref().unwrap_or(""),
                    &ps.attrs,
                );
                overlay.offscreen.particle_scenes.push(ParticleScenePass {
                    panel_id: ps.panel_id,
                    target_page: OverlayPageId::SCENE_PARTICLE,
                    atlas_rect: ps.atlas_rect,
                    scene_key,
                    view: view::particle_scene_view(&ps.attrs, sample, ps.aspect),
                    clear_color: [0.0, 0.0, 0.0, 0.0],
                    particles: ParticleFrame::default(),
                });
            }
        }

        if let Some(frame) = &snap.frame {
            self.audio.project_frame(frame, &self.terrain)?;
            self.audio.pump()?;
        }

        let app = self.session.app();
        let map_frame = app
            .pack()
            .zip(app.assets())
            .and_then(|(pack, assets)| hydrate::ready_map_frame(pack, assets, app.descriptor()));
        let sim_offset_q16 = map_frame.map_or([0, 0], gemdota2_assets::MapFrame::sim_offset_q16);
        let world_key = app
            .pack()
            .zip(app.assets())
            .and_then(|(pack, assets)| hydrate::ready_world_link(pack, assets, app.descriptor()))
            .map(ResidencyKey::from_link);

        let actors = match &snap.frame {
            Some(frame) => self.cast.stage_actors(frame, &self.terrain),
            None => Vec::new(),
        };
        let particles = self.effects.collect(
            game_micros,
            app.pack(),
            app.assets(),
            &self.hydrated.particle_textures,
        );

        let fog_bounds_opt = map_frame.map(gemdota2_assets::MapFrame::fog_bounds_f32);
        let fog_patch = self.fog.update(snap.frame.as_ref(), fog_bounds_opt);
        let fog_size = self.fog.dimensions();
        let fog_visibility = self.fog.texels().to_vec();

        let focus = self.camera.focus_point(at, &self.terrain, hero_pos);
        let lighting = app
            .pack()
            .zip(app.assets())
            .and_then(|(pack, assets)| hydrate::ready_lighting(pack, assets, app.descriptor()));
        let camera = self
            .camera
            .camera(at, self.viewport, &self.terrain, hero_pos)
            .map_err(|e| ClientError::Ui(format!("camera: {e:?}")))?;
        let lighting_origin =
            map_frame.map_or([0.0, 0.0], gemdota2_assets::MapFrame::sim_offset_f32);
        let render_view = view::camera_view(
            &camera,
            focus,
            snap.frame.as_ref(),
            lighting,
            lighting_origin,
            sample,
            fog_bounds_opt.unwrap_or([0.0, 0.0, 1.0, 1.0]),
        );

        let draw = DrawFrame {
            viewport: self.viewport,
            game_micros: GameMicros::new(game_micros),
            view: render_view,
            world_key,
            sim_offset_q16,
            actors,
            fog_size,
            fog_visibility,
            particles,
            overlay,
        };
        let digest = draw.digest()?;
        self.last_digest = Some(digest);

        Ok(Some(PreparedFrame {
            draw,
            digest,
            cut,
            phase,
            fog_patch,
            ui_ready,
            camera,
        }))
    }

    /// Run one full pure-CPU presentation frame (advance + rig/HUD sync + `DrawFrame` + `FrameDigest`)
    /// with zero GPU dependency.
    pub fn prepare_frame(&mut self, at: Instant) -> Result<Option<PreparedFrame>, ClientError> {
        self.advance_frame(at)?;
        if self.sync_scene_state(at)?.is_none() {
            return Ok(None);
        }
        self.build_draw_frame(at, false)
    }

    /// Advance match state, retire expired effects, project audio emitters, and pump audio blocks
    /// without building a full `DrawFrame` or requiring a GPU target.
    pub fn step_headless(&mut self, at: Instant) -> Result<(), ClientError> {
        self.advance_frame(at)?;
        let snap = self.session.snapshot(at);
        if let Some(frame) = &snap.frame {
            self.effects.retire_before(frame.game_time());
            self.audio.project_frame(frame, &self.terrain)?;
            self.audio.pump()?;
        }
        Ok(())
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
            .and_then(|(pack, assets)| hydrate::ready_map_frame(pack, assets, app.descriptor()))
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
    h.update(&[sq, u8::from(attrs.particle_only)]);
    ResidencyKey(*h.finalize().as_bytes())
}

fn observe_tick(
    audio: &mut audio::AudioStage,
    effects: &mut effects::EffectStage,
    terrain: &TerrainGrid,
    ctx: &TickContext<'_>,
) {
    effects.observe_tick(terrain, ctx);
    audio.observe_tick(terrain, ctx);
}

/// Read a `Pack` + `Descriptor` into a `Client` (or `Presenter`) from an already-decoded shard source.
pub fn feed_all_shards(
    client: &mut Client,
    at: Instant,
    pack: Arc<Pack>,
    descriptor: Option<Descriptor>,
    mut load_shard: impl FnMut(&Pack, Request) -> Result<Completion, gemdota2_assets::Error>,
) -> Result<AssetEpoch, ClientError> {
    let epoch = client.mount_pack(at, pack.clone(), descriptor)?;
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
