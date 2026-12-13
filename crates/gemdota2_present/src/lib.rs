//! Platform-independent match & replay presentation coordinator shared by
//! `gemdota2_native` and `gemdota2_web`. Owns zero OS window, socket, clock,
//! or audio device dependencies; hosts supply timestamps, transport bytes,
//! surface targets, and device output readers.
mod actors;
#[cfg(feature = "snapshot")]
pub mod capture;
pub mod fog;
mod pack;
pub mod view;

use actors::{ActorEntry, DEFAULT_OVERLAY_CAPACITY, GLYPH_ATLAS_SIDE, UiStage, UiSurface};
use bota_proto::{ClientMsg, EntityId, Fixed, ServerMsg, SlotId, Team, UnitTemplateId, Vec2};
use gemdota2_assets::{
    Census, Completion, Descriptor, Epoch as AssetEpoch, Link, Pack, Request, Texture,
};
use gemdota2_audio::{
    Audience as AudioAudience, DeviceSupervisor, Emitter, Media, Mixer, Point, Routing,
    SAMPLE_RATE, Sample as AudioSample, View as AudioView,
};
use gemdota2_engine::api::{
    AllyClick, AppError, AssetEvent, CameraRig, Chord, ClockPort, Control, EffectStream,
    FrameHeader, Gesture, Hover, Input, InputRouter, Instant, KeyRoute, Keys, MatchHud,
    PaintRegion, Perspective, Phase, PointerInput, SceneReader, SelectionAction, SelectionScreen,
    Soundtrack, Speed, TerrainGrid, Tick, TickContext, WorldError, WorldFrame,
};
use gemdota2_feed::{Fault, ReplayError, ReplayFeed, Wire, WireError};
use gemdota2_gpu_types::InstanceKey;
use gemdota2_render::{
    Batching, Body, Config, Delta, Epoch, FrameStats, GameMicros, Instance, ModelId, Overlay, Page,
    PageId, Projection, Renderer, Scene, Transform as GpuTransform, Upload, WorldInstance,
};
use gemdota2_ui::{Pointer, PointerEvent};
use pack::{
    MountedPack, ParticleStage, bind_hud_regions, bind_particle_pages, build_audio_from_pack,
    build_hud_from_pack, collect_stock_image_links, extract_terrain_grid,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

pub use pack::MountStats;

const EDGE_PAN_MARGIN_PX: u32 = 24;
const UNMOUNTED_FOG_BOUNDS: [f32; 4] = [0.0, 0.0, 1.0, 1.0];
const WORLD_OFFSET_Q16: i32 = pack::WORLD_OFFSET << 16;
const WORLD_OFFSET_F32: f32 = pack::WORLD_OFFSET as f32;
const WORLD_PROP_KEY: InstanceKey = InstanceKey {
    slot: u32::MAX - 1,
    generation: 0,
};
const WORLD_INSTANCE_KEY: InstanceKey = InstanceKey {
    slot: u32::MAX,
    generation: 0,
};
const SPEED_STEPS: [Speed; 6] = [
    Speed::Quarter,
    Speed::Half,
    Speed::Normal,
    Speed::Double,
    Speed::Four,
    Speed::Eight,
];

/// Snapshot of replay transport state for native window titlebars and web UI controls.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReplayStatus {
    pub tick: u32,
    pub first_tick: u32,
    pub last_keyframe_tick: u32,
    pub rate_hz: u16,
    pub game_micros: i64,
    pub paused: bool,
    pub speed_quarters: u8,
    pub perspective: Perspective,
    pub focus_seat: Option<SlotId>,
    pub selected_unit: Option<EntityId>,
    pub finished: bool,
}

#[derive(Debug)]
pub enum PresentError {
    Wire(WireError),
    Replay(ReplayError),
    App(AppError<Fault>),
    World(WorldError),
    Render(gemdota2_render::Error),
    Assets(gemdota2_assets::Error),
    Ui(String),
}

impl std::fmt::Display for PresentError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Wire(e) => write!(f, "wire: {e:?}"),
            Self::Replay(e) => write!(f, "replay: {e}"),
            Self::App(e) => write!(f, "app: {e:?}"),
            Self::World(e) => write!(f, "world: {e:?}"),
            Self::Render(e) => write!(f, "render: {e}"),
            Self::Assets(e) => write!(f, "assets: {e}"),
            Self::Ui(e) => write!(f, "ui: {e}"),
        }
    }
}

impl std::error::Error for PresentError {}

impl From<WireError> for PresentError {
    fn from(e: WireError) -> Self {
        Self::Wire(e)
    }
}

impl From<ReplayError> for PresentError {
    fn from(e: ReplayError) -> Self {
        Self::Replay(e)
    }
}

impl From<gemdota2_render::Error> for PresentError {
    fn from(e: gemdota2_render::Error) -> Self {
        Self::Render(e)
    }
}

impl From<gemdota2_assets::Error> for PresentError {
    fn from(e: gemdota2_assets::Error) -> Self {
        Self::Assets(e)
    }
}

/// Live server feed or local/memory `.brp` replay feed.
pub enum SessionMode<P> {
    Live(Box<Wire<P>>),
    Replay(Box<ReplayFeed>),
}

struct GpuTarget {
    device: wgpu::Device,
    queue: wgpu::Queue,
    format: wgpu::TextureFormat,
    size: [u32; 2],
    batching: Batching,
}

struct GpuScene {
    epoch: u64,
    size: [u32; 2],
    renderer: Renderer,
    projection: Projection,
    world_model: Option<ModelId>,
    world_instances: Vec<WorldInstance>,
    actors: BTreeMap<UnitTemplateId, ActorEntry>,
    attempted_templates: BTreeSet<UnitTemplateId>,
    particle_pages: BTreeMap<Link<Texture>, (PageId, [f32; 4])>,
    has_overlay: bool,
    fog: fog::FogGrid,
}

struct AudioStage {
    supervisor: DeviceSupervisor,
    media: Media,
    soundtrack: Option<Soundtrack>,
    horizon: AudioSample,
}

impl AudioStage {
    fn silent() -> Self {
        let mixer = Mixer::new(
            Arc::new(Routing::default()),
            gemdota2_audio::Epoch::default(),
            AudioSample(0),
        );
        let supervisor = DeviceSupervisor::new(mixer, 4096).expect("valid audio ring capacity");
        Self {
            supervisor,
            media: Media::new(16 << 20),
            soundtrack: None,
            horizon: AudioSample(0),
        }
    }
}

/// Unified client presentation loop shared identically by native and browser hosts.
pub struct Presenter<P> {
    session: SessionMode<P>,
    camera: CameraRig,
    terrain: TerrainGrid,
    router: InputRouter,
    ui: UiStage,
    effects: EffectStream,
    particles: ParticleStage,
    scene_reader: SceneReader,
    audio: AudioStage,
    pack: Option<MountedPack>,
    asset_epoch: u64,
    gpu: Option<GpuTarget>,
    scene: Option<GpuScene>,
    extra_pages: Vec<OwnedPage>,
    viewport: [u32; 2],
    cursor: [u32; 2],
    pan_keys: [bool; 4],
    ally_click: AllyClick,
    replay_paused: bool,
    replay_speed_index: usize,
    replay_focus_seat: Option<SlotId>,
    replay_selected_unit: Option<EntityId>,
    initial_camera_framed: bool,
    scene_dirty: bool,
    last_audio_at: Option<Instant>,
    #[cfg(feature = "snapshot")]
    last_capture: Option<capture::LastPresent>,
}

/// Host-supplied extra texture page (e.g. rasterized UI gradients or stock icons).
pub struct OwnedPage {
    pub size: [u32; 2],
    pub display: [u32; 2],
    pub layers: u32,
    pub mips: u32,
    pub format: wgpu::TextureFormat,
    pub data: Vec<u8>,
}

impl<P: ClockPort> Presenter<P> {
    pub fn live(wire: Wire<P>, at: Instant, viewport: [u32; 2]) -> Self {
        Self::new(SessionMode::Live(Box::new(wire)), at, viewport)
    }

    pub fn replay(feed: ReplayFeed, at: Instant, viewport: [u32; 2]) -> Self {
        Self::new(SessionMode::Replay(Box::new(feed)), at, viewport)
    }

    fn new(session: SessionMode<P>, at: Instant, viewport: [u32; 2]) -> Self {
        let default_keys = Keys::import(
            br#""DOTAKeys" { "Templates" { "DEFAULT" { "Keys" { } } } }"#,
            "DEFAULT",
        )
        .expect("empty keymap");
        Self {
            session,
            camera: CameraRig::new(at, Vec2::ZERO),
            terrain: TerrainGrid::default(),
            router: InputRouter::new(default_keys),
            ui: UiStage::default(),
            effects: EffectStream::default(),
            particles: ParticleStage::default(),
            scene_reader: SceneReader::default(),
            audio: AudioStage::silent(),
            pack: None,
            asset_epoch: 0,
            gpu: None,
            scene: None,
            extra_pages: Vec::new(),
            viewport: [viewport[0].max(1), viewport[1].max(1)],
            cursor: [viewport[0] / 2, viewport[1] / 2],
            pan_keys: [false; 4],
            ally_click: AllyClick::Follow,
            replay_paused: false,
            replay_speed_index: 2,
            replay_focus_seat: None,
            replay_selected_unit: None,
            initial_camera_framed: false,
            scene_dirty: true,
            last_audio_at: Some(at),
            #[cfg(feature = "snapshot")]
            last_capture: None,
        }
    }

    /// Mount a validated asset pack (and optional `Descriptor`) for both Live and Replay modes.
    /// Returns the fresh `AssetEpoch` to pass to `Pack::requests` / `Pack::closure`.
    pub fn mount_pack(
        &mut self,
        pack: Arc<Pack>,
        descriptor: Option<Descriptor>,
    ) -> Result<AssetEpoch, PresentError> {
        self.asset_epoch = self.asset_epoch.saturating_add(1);
        let epoch = AssetEpoch::new(self.asset_epoch);
        if let SessionMode::Live(wire) = &mut self.session {
            let _ = wire.asset(AssetEvent::Mount(pack.clone()));
        }
        self.pack = Some(MountedPack::new(pack, descriptor, epoch));
        self.particles = ParticleStage::default();
        self.scene = None;
        self.scene_dirty = true;
        Ok(epoch)
    }

    /// Publish one verified decoded shard completion into the mounted pack.
    /// Stale completions are ignored without error.
    pub fn on_pack_ready(&mut self, completion: Completion) -> Result<(), PresentError> {
        let Some(mounted) = &mut self.pack else {
            return Ok(());
        };
        match mounted.publish(completion) {
            Ok(()) => {
                self.scene_dirty = true;
                Ok(())
            }
            Err(gemdota2_assets::Error::Stale) => Ok(()),
            Err(err) => Err(PresentError::Assets(err)),
        }
    }

    /// Mark one shard request as failed or rejected in the mounted pack (missing draws as nothing).
    pub fn on_pack_failed(&mut self, request: Request, rejected: bool) -> Result<(), PresentError> {
        let Some(mounted) = &mut self.pack else {
            return Ok(());
        };
        match mounted.failed(request, rejected) {
            Ok(()) | Err(gemdota2_assets::Error::Stale) => Ok(()),
            Err(err) => Err(PresentError::Assets(err)),
        }
    }

    /// Current asset residency summary for the mounted pack.
    #[must_use]
    pub fn pack_census(&self) -> Option<Census> {
        self.pack.as_ref().map(|p| p.assets.census())
    }

    /// Diagnostic snapshot of mounted subsystems (world, terrain, actors, HUD, audio, particles).
    #[must_use]
    pub fn mount_stats(&self) -> MountStats {
        let Some(mounted) = &self.pack else {
            return MountStats {
                has_hud: self.ui.hud.is_some(),
                has_audio: self.audio.soundtrack.is_some(),
                has_terrain_grid: !matches!(self.terrain, TerrainGrid::Flat(_)),
                ..MountStats::default()
            };
        };
        MountStats {
            has_pack: true,
            census: mounted.assets.census(),
            has_world: self
                .scene
                .as_ref()
                .is_some_and(|s| s.world_model.is_some() || !s.world_instances.is_empty())
                || mounted.world().is_some(),
            has_terrain_grid: !matches!(self.terrain, TerrainGrid::Flat(_)),
            actor_count: self.scene.as_ref().map_or(0, |s| s.actors.len()),
            has_hud: self.ui.hud.is_some(),
            has_audio: self.audio.soundtrack.is_some(),
            particle_defs: self.particles.def_count(),
            active_particles: self.particles.active_count(),
        }
    }

    /// Current replay transport status (or `None` in Live mode).
    #[must_use]
    pub fn replay_status(&self, at: Instant) -> Option<ReplayStatus> {
        let SessionMode::Replay(feed) = &self.session else {
            return None;
        };
        let frame = feed.sample(at).ok()?;
        Some(ReplayStatus {
            tick: frame.header().tick,
            first_tick: feed.first_tick().index(),
            last_keyframe_tick: feed.last_keyframe_tick().index(),
            rate_hz: frame.rate().hz(),
            game_micros: frame.game_time().micros(),
            paused: self.replay_paused,
            speed_quarters: speed_quarters(SPEED_STEPS[self.replay_speed_index]),
            perspective: feed.perspective(),
            focus_seat: self.replay_focus_seat,
            selected_unit: self.replay_selected_unit,
            finished: feed.finished(),
        })
    }

    /// Hydrate terrain, HUD, audio, and particles from any newly-ready mounted pack shards.
    pub fn hydrate_pack(&mut self, at: Instant) {
        let Some(mounted) = &mut self.pack else {
            return;
        };
        // 1. TerrainGrid + camera bounds from cooked World asset.
        if !mounted.terrain_hydrated
            && let Some(world) = mounted.world()
        {
            let bounds = mounted.descriptor.as_ref().and_then(|d| d.fog_bounds);
            if let Some((grid, min_xy, max_xy)) =
                extract_terrain_grid(&mounted.pack, &mounted.assets, world, bounds)
            {
                self.terrain = grid;
                self.camera.set_bounds(min_xy, max_xy);
                mounted.terrain_hydrated = true;
            }
        }

        // 2. Stock Panorama HUD from cooked layouts/CSS/fonts/locales/icons.
        if !mounted.hud_hydrated
            && self.ui.hud.is_none()
            && let Some(desc) = &mounted.descriptor
            && let Some(built) =
                build_hud_from_pack(&mounted.pack, &mounted.assets, desc, self.viewport, at)
        {
            mounted.hud_paths = built.paths.clone();
            mounted.hud_image_links = built.image_links;
            if let Ok(surface) = UiSurface::new(built.hud.ui(), built.paths, BTreeMap::new()) {
                self.ui.hud = Some((built.hud, surface));
                mounted.hud_hydrated = true;
                self.scene_dirty = true;
            }
        }

        // 3. Particle definitions from cooked ParticleSets.
        if !mounted.particles_hydrated
            && let Some(desc) = &mounted.descriptor
        {
            let before_tex = mounted.particle_textures.len();
            self.particles.hydrate(
                &mounted.pack,
                &mounted.assets,
                desc,
                &mut mounted.particle_textures,
            );
            if mounted.assets.census().pending == 0
                || self.particles.def_count() >= desc.ability_particles.len()
            {
                mounted.particles_hydrated = true;
            }
            if mounted.particle_textures.len() != before_tex {
                self.scene_dirty = true;
            }
        }

        // 4. Audio (Routing + Catalog + Media + Soundtrack) from cooked sound assets.
        let mut mounted_audio = None;
        if !mounted.audio_hydrated
            && self.audio.soundtrack.is_none()
            && let Some(desc) = &mounted.descriptor
        {
            let session_meta = match &self.session {
                SessionMode::Replay(feed) => {
                    let info = feed.match_info();
                    feed.sample(at)
                        .ok()
                        .map(|f| (f.rate(), feed.perspective(), info.match_id))
                }
                SessionMode::Live(wire) => wire
                    .app()
                    .rate()
                    .map(|r| (r, Perspective::Team(Team::Radiant), 0)),
            };
            if let Some((rate, perspective, match_id)) = session_meta {
                if let Some((routing, media, mut track)) = build_audio_from_pack(
                    &mounted.pack,
                    &mounted.assets,
                    desc,
                    rate,
                    perspective,
                    match_id,
                ) {
                    if self.replay_paused {
                        let _ = track.speed(None);
                    } else {
                        let _ = track.speed(Some(SPEED_STEPS[self.replay_speed_index]));
                    }
                    mounted_audio = Some((routing, media, track));
                    mounted.audio_hydrated = true;
                } else if mounted.assets.census().pending == 0 {
                    mounted.audio_hydrated = true;
                }
            }
        }
        if let Some((routing, media, track)) = mounted_audio {
            self.mount_audio(routing, media, track);
        }
    }

    pub fn attach_gpu(
        &mut self,
        device: wgpu::Device,
        queue: wgpu::Queue,
        format: wgpu::TextureFormat,
        size: [u32; 2],
        batching: Batching,
    ) {
        self.viewport = [size[0].max(1), size[1].max(1)];
        self.gpu = Some(GpuTarget {
            device,
            queue,
            format,
            size: self.viewport,
            batching,
        });
        self.scene = None;
        self.scene_dirty = true;
    }

    pub fn resize(&mut self, size: [u32; 2]) {
        let clamped = [size[0].max(1), size[1].max(1)];
        if self.viewport != clamped {
            self.viewport = clamped;
            if let Some(gpu) = &mut self.gpu {
                gpu.size = clamped;
            }
            if let Some(mounted) = &mut self.pack
                && mounted.hud_hydrated
            {
                mounted.hud_hydrated = false;
                self.ui.hud = None;
            }
            self.scene = None;
            self.scene_dirty = true;
        }
    }

    pub fn viewport(&self) -> [u32; 2] {
        self.viewport
    }

    pub fn camera(&self) -> &CameraRig {
        &self.camera
    }

    pub fn camera_mut(&mut self) -> &mut CameraRig {
        &mut self.camera
    }

    pub fn terrain(&self) -> &TerrainGrid {
        &self.terrain
    }

    pub fn mount_terrain(&mut self, terrain: TerrainGrid) {
        self.terrain = terrain;
    }

    pub fn mount_keys(&mut self, keys: Keys) {
        self.router = InputRouter::new(keys);
    }

    pub fn set_ally_click(&mut self, policy: AllyClick) {
        self.ally_click = policy;
    }

    pub fn mount_overlay_pages(&mut self, pages: Vec<OwnedPage>) {
        self.extra_pages = pages;
        self.scene = None;
        self.scene_dirty = true;
    }

    pub fn mount_hud(
        &mut self,
        hud: MatchHud,
        image_paths: Vec<String>,
        regions: BTreeMap<String, PaintRegion>,
    ) -> Result<(), PresentError> {
        let surface = UiSurface::new(hud.ui(), image_paths, regions).map_err(PresentError::Ui)?;
        self.ui.hud = Some((hud, surface));
        self.scene_dirty = true;
        Ok(())
    }

    pub fn hud_ui(&self) -> Option<&gemdota2_ui::Ui> {
        self.ui.hud.as_ref().map(|(hud, _)| hud.ui())
    }

    pub fn mount_selection(
        &mut self,
        screen: SelectionScreen,
        regions: BTreeMap<String, PaintRegion>,
    ) -> Result<(), PresentError> {
        let surface = UiSurface::new(screen.ui(), Vec::new(), regions).map_err(PresentError::Ui)?;
        self.ui.selection = Some((screen, surface));
        self.scene_dirty = true;
        Ok(())
    }

    pub fn mount_audio(&mut self, routing: Arc<Routing>, media: Media, soundtrack: Soundtrack) {
        let mixer = Mixer::new(routing, gemdota2_audio::Epoch::default(), AudioSample(0));
        self.audio.supervisor.reanchor(mixer);
        self.audio.media = media;
        self.audio.soundtrack = Some(soundtrack);
        self.audio.horizon = AudioSample(0);
    }

    pub fn supervisor_mut(&mut self) -> &mut DeviceSupervisor {
        &mut self.audio.supervisor
    }

    pub fn session(&self) -> &SessionMode<P> {
        &self.session
    }

    pub fn session_mut(&mut self) -> &mut SessionMode<P> {
        &mut self.session
    }

    pub fn phase(&self) -> Phase {
        match &self.session {
            SessionMode::Live(wire) => wire.app().phase(),
            SessionMode::Replay(_) => Phase::Playing,
        }
    }

    pub fn wire_clock_mut(&mut self) -> Option<&mut P> {
        match &mut self.session {
            SessionMode::Live(wire) => Some(wire.clock_mut()),
            SessionMode::Replay(_) => None,
        }
    }

    pub fn input(&mut self, input: Input) -> Result<(), PresentError> {
        if let SessionMode::Live(wire) = &mut self.session {
            wire.input(input)?;
        }
        Ok(())
    }

    pub fn asset_event(&mut self, event: AssetEvent) -> Result<(), PresentError> {
        if let SessionMode::Live(wire) = &mut self.session {
            wire.asset(event)?;
        }
        self.scene_dirty = true;
        Ok(())
    }

    pub fn on_server_frame(&mut self, frame: &[u8]) -> Result<(), PresentError> {
        let SessionMode::Live(wire) = &mut self.session else {
            return Ok(());
        };
        let audio = &mut self.audio;
        let effects = &mut self.effects;
        let particles = &mut self.particles;
        let terrain = &self.terrain;
        wire.frame_with(frame, |ctx| {
            observe_tick(audio, effects, particles, terrain, &ctx);
        })?;
        Ok(())
    }

    pub fn on_server_msg(&mut self, msg: ServerMsg) -> Result<(), PresentError> {
        let SessionMode::Live(wire) = &mut self.session else {
            return Ok(());
        };
        let audio = &mut self.audio;
        let effects = &mut self.effects;
        let particles = &mut self.particles;
        let terrain = &self.terrain;
        wire.receive_with(msg, |ctx| {
            observe_tick(audio, effects, particles, terrain, &ctx);
        })?;
        Ok(())
    }

    pub fn next_outgoing_frame(&mut self) -> Result<Option<Vec<u8>>, WireError> {
        match &mut self.session {
            SessionMode::Live(wire) => wire.next_frame(),
            SessionMode::Replay(_) => Ok(None),
        }
    }

    pub fn send_all<E>(&mut self, write: impl FnMut(&ClientMsg) -> Result<(), E>) -> Result<(), E> {
        match &mut self.session {
            SessionMode::Live(wire) => wire.send_all(write),
            SessionMode::Replay(_) => Ok(()),
        }
    }

    pub fn replay_control(&mut self, at: Instant, control: Control) -> Result<(), PresentError> {
        let SessionMode::Replay(feed) = &mut self.session else {
            return Ok(());
        };
        let audio = &mut self.audio;
        let effects = &mut self.effects;
        let particles = &mut self.particles;
        let terrain = &self.terrain;
        feed.control(at, control, |ctx| {
            observe_tick(audio, effects, particles, terrain, &ctx);
        })?;
        match control {
            Control::Pause => {
                self.replay_paused = true;
                if let Some(track) = &mut self.audio.soundtrack {
                    let _ = track.speed(None);
                }
            }
            Control::Resume => {
                self.replay_paused = false;
                if let Some(track) = &mut self.audio.soundtrack {
                    let _ = track.speed(Some(SPEED_STEPS[self.replay_speed_index]));
                }
            }
            Control::Rate(speed) => {
                if let Some(idx) = SPEED_STEPS.iter().position(|&s| s == speed) {
                    self.replay_speed_index = idx;
                }
                if !self.replay_paused
                    && let Some(track) = &mut self.audio.soundtrack
                {
                    let _ = track.speed(Some(speed));
                }
            }
            Control::Seek(_) => {
                self.effects.clear();
                self.particles.clear_active();
                self.scene_reader.invalidate();
                self.scene_dirty = true;
            }
        }
        Ok(())
    }

    pub fn replay_perspective(
        &mut self,
        at: Instant,
        perspective: Perspective,
    ) -> Result<(), PresentError> {
        let SessionMode::Replay(feed) = &mut self.session else {
            return Ok(());
        };
        let audio = &mut self.audio;
        let effects = &mut self.effects;
        let particles = &mut self.particles;
        let terrain = &self.terrain;
        feed.set_perspective(at, perspective, |ctx| {
            observe_tick(audio, effects, particles, terrain, &ctx);
        })?;
        self.effects.clear();
        self.particles.clear_active();
        self.replay_selected_unit = None;
        self.scene_reader.invalidate();
        self.scene_dirty = true;
        Ok(())
    }

    /// Center the camera on the focused replay hero (or first visible hero).
    pub fn center_on_hero(&mut self, at: Instant) {
        let hero_pos = match &self.session {
            SessionMode::Live(wire) => wire.app().lobby().slot.and_then(|s| {
                wire.app()
                    .sample(at)
                    .ok()
                    .and_then(|f| f.hero(s).map(|h| h.observation().pos))
            }),
            SessionMode::Replay(feed) => feed.sample(at).ok().and_then(|frame| {
                let target = self
                    .replay_focus_seat
                    .and_then(|s| frame.hero(s))
                    .or_else(|| frame.players().iter().find_map(|p| frame.hero(p.slot)));
                target.map(|h| h.observation().pos)
            }),
        };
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

    /// Set the replay spectator focus seat without altering camera framing immediately.
    pub fn set_replay_focus_seat(&mut self, seat: Option<SlotId>) {
        self.replay_focus_seat = seat;
    }

    /// Currently focused replay hero seat, if any.
    #[must_use]
    pub fn replay_focus_seat(&self) -> Option<SlotId> {
        self.replay_focus_seat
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
            .ok_or_else(|| PresentError::Ui("no active GPU scene".into()))?;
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

    /// Clone the displayed `WorldView` at `at` for structured capture inspection.
    #[cfg(feature = "snapshot")]
    #[must_use]
    pub fn world_view(&self, at: Instant) -> Option<bota_proto::WorldView> {
        match &self.session {
            SessionMode::Live(wire) => wire.app().sample(at).ok().map(|f| f.snapshot().clone()),
            SessionMode::Replay(feed) => feed.sample(at).ok().map(|f| f.snapshot().clone()),
        }
    }

    pub fn on_wheel(&mut self, _at: Instant, steps: i32) {
        self.camera.zoom(steps);
    }

    pub fn on_pointer_lost(&mut self, at: Instant, source: Pointer) {
        self.camera.clear_edge_pan(at);
        if let Some((hud, _)) = &mut self.ui.hud {
            let _ = self.router.pointer_lost(hud, at, source);
        }
    }

    /// Route physical keyboard edges (camera pan, replay transport, and live gameplay hotkeys).
    pub fn on_key(
        &mut self,
        at: Instant,
        key_name: &str,
        alt: bool,
        ctrl: bool,
        shift: bool,
        down: bool,
    ) -> Result<(), PresentError> {
        if matches!(self.session, SessionMode::Replay(_)) {
            let replay_pan = match key_name {
                "A" => Some(0),
                "D" => Some(1),
                "W" | "UP" | "UPARROW" => Some(2),
                "S" | "DOWN" | "DOWNARROW" => Some(3),
                _ => None,
            };
            if let Some(slot) = replay_pan
                && !ctrl
                && !alt
            {
                self.pan_keys[slot] = down;
                self.initial_camera_framed = true;
                let dx = i8::from(self.pan_keys[1]) - i8::from(self.pan_keys[0]);
                let dy = i8::from(self.pan_keys[2]) - i8::from(self.pan_keys[3]);
                self.camera.set_key_pan(at, [dx, dy]);
                return Ok(());
            }
            if down {
                self.handle_replay_key(at, key_name)?;
            }
            return Ok(());
        }

        // Directional arrow camera pan in Live mode.
        let pan_slot = match key_name {
            "LEFT" | "LEFTARROW" => Some(0),
            "RIGHT" | "RIGHTARROW" => Some(1),
            "UP" | "UPARROW" => Some(2),
            "DOWN" | "DOWNARROW" => Some(3),
            _ => None,
        };
        if let Some(slot) = pan_slot
            && !ctrl
            && !alt
        {
            self.pan_keys[slot] = down;
            let dx = i8::from(self.pan_keys[1]) - i8::from(self.pan_keys[0]);
            let dy = i8::from(self.pan_keys[2]) - i8::from(self.pan_keys[3]);
            self.camera.set_key_pan(at, [dx, dy]);
            return Ok(());
        }

        let chord_text = format_chord(key_name, alt, ctrl, shift);
        let Ok(chord) = chord_text.parse::<Chord>() else {
            return Ok(());
        };
        if !down {
            if let KeyRoute::Scoreboard(show) = self.router.key_up(chord)
                && let Some((hud, _)) = &mut self.ui.hud
            {
                hud.show_scores(show);
            }
            return Ok(());
        }
        let Some((route, hero_pos)) = self.route_live_key(at, chord) else {
            return Ok(());
        };
        match route {
            KeyRoute::Scoreboard(show) => {
                if let Some((hud, _)) = &mut self.ui.hud {
                    hud.show_scores(show);
                }
            }
            KeyRoute::Issue(input) => {
                if let Input::Select(_, _) = input
                    && let Some(pos) = hero_pos
                {
                    self.camera.center_on(at, pos);
                }
                self.input(input)?;
            }
            KeyRoute::Quick(_) => {
                if let Some(cmd) = self.resolve_quick_cast(at) {
                    self.input(cmd)?;
                }
            }
            KeyRoute::Ignored
            | KeyRoute::Cancelled
            | KeyRoute::Chat(_)
            | KeyRoute::Learn
            | KeyRoute::Aim(_) => {}
        }
        Ok(())
    }

    fn handle_replay_key(&mut self, at: Instant, key: &str) -> Result<(), PresentError> {
        match key {
            "SPACE" => {
                let ctl = if self.replay_paused {
                    Control::Resume
                } else {
                    Control::Pause
                };
                self.replay_control(at, ctl)?;
            }
            "[" | "MINUS" => {
                let next = self.replay_speed_index.saturating_sub(1);
                self.replay_control(at, Control::Rate(SPEED_STEPS[next]))?;
            }
            "]" | "EQUALS" => {
                let next = (self.replay_speed_index + 1).min(SPEED_STEPS.len() - 1);
                self.replay_control(at, Control::Rate(SPEED_STEPS[next]))?;
            }
            "F1" => self.replay_perspective(at, Perspective::Team(Team::Radiant))?,
            "F2" => self.replay_perspective(at, Perspective::Team(Team::Dire))?,
            "F3" => self.replay_perspective(at, Perspective::Spectator)?,
            "HOME" => self.center_on_hero(at),
            "LEFT" | "LEFTARROW" => {
                if let SessionMode::Replay(feed) = &self.session
                    && let Ok(frame) = feed.sample(at)
                {
                    let step = u32::from(frame.rate().hz()) * 5;
                    let target = frame
                        .header()
                        .tick
                        .saturating_sub(step)
                        .max(feed.first_tick().index());
                    self.replay_control(at, Control::Seek(Tick::from_record(target)))?;
                }
            }
            "RIGHT" | "RIGHTARROW" => {
                if let SessionMode::Replay(feed) = &self.session
                    && let Ok(frame) = feed.sample(at)
                {
                    let step = u32::from(frame.rate().hz()) * 5;
                    let target = frame.header().tick.saturating_add(step);
                    self.replay_control(at, Control::Seek(Tick::from_record(target)))?;
                }
            }
            "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "0" => {
                let idx = match key {
                    "0" => 9,
                    d => d.as_bytes()[0].saturating_sub(b'1'),
                };
                self.replay_focus_seat = Some(SlotId(idx));
                self.center_on_hero(at);
            }
            _ => {}
        }
        Ok(())
    }

    fn route_live_key(&mut self, at: Instant, chord: Chord) -> Option<(KeyRoute, Option<Vec2>)> {
        let SessionMode::Live(wire) = &self.session else {
            return None;
        };
        let seat = wire.app().lobby().slot?;
        let frame = wire.app().sample(at).ok()?;
        let hero_pos = frame.hero(seat).map(|h| h.observation().pos);
        let route = self.router.press(chord, &frame, seat).ok()?;
        Some((route, hero_pos))
    }

    fn resolve_quick_cast(&mut self, at: Instant) -> Option<Input> {
        let SessionMode::Live(wire) = &self.session else {
            return None;
        };
        let seat = wire.app().lobby().slot?;
        let frame = wire.app().sample(at).ok()?;
        let hero_pos = frame.hero(seat).map(|h| h.observation().pos);
        let cam = self
            .camera
            .camera(at, self.viewport, &self.terrain, hero_pos)
            .ok()?;
        let depth = self.terrain.ray_depth(&cam, self.cursor).ok()?;
        let mut picker = frame.picker(&cam, self.cursor, depth).ok()?;
        consider_posed_units(&mut picker, &frame, &self.terrain, self.scene.as_mut());
        self.router.release(&picker).ok().flatten()
    }

    /// Route physical pointer input through edge-pan, SelectionScreen, or MatchHud + posed Picker.
    pub fn on_pointer(
        &mut self,
        at: Instant,
        source: Pointer,
        gesture: Gesture,
        pixel: [u32; 2],
        shift: bool,
    ) -> Result<Option<Hover>, PresentError> {
        self.cursor = [
            pixel[0].min(self.viewport[0].saturating_sub(1)),
            pixel[1].min(self.viewport[1].saturating_sub(1)),
        ];
        let phase = self.phase();
        if phase == Phase::Selecting {
            if let (SessionMode::Live(wire), Some((screen, _))) =
                (&mut self.session, &mut self.ui.selection)
            {
                let event = match gesture {
                    Gesture::Down => PointerEvent::Down(
                        screen
                            .ui()
                            .viewport()
                            .point(self.cursor[0] as i32, self.cursor[1] as i32),
                    ),
                    Gesture::Up => PointerEvent::Up(
                        screen
                            .ui()
                            .viewport()
                            .point(self.cursor[0] as i32, self.cursor[1] as i32),
                    ),
                    Gesture::Move | Gesture::Context(_) => PointerEvent::Move(
                        screen
                            .ui()
                            .viewport()
                            .point(self.cursor[0] as i32, self.cursor[1] as i32),
                    ),
                };
                if let Ok(Some(SelectionAction::Submit(input))) =
                    screen.pointer(at, wire.app().lobby(), source, event)
                {
                    wire.input(input)?;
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
        let mut recenter_replay = false;
        let outcome = match &self.session {
            SessionMode::Live(wire) => {
                let seat = wire.app().lobby().slot;
                let frame = match wire.app().sample(at) {
                    Ok(frame) => frame,
                    Err(_) => return Ok(None),
                };
                let hero_pos = seat.and_then(|s| frame.hero(s).map(|h| h.observation().pos));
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
                consider_posed_units(&mut picker, &frame, &self.terrain, self.scene.as_mut());
                if let Some((hud, _)) = &mut self.ui.hud {
                    let _ = hud.bind(at, wire.app());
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
                            let _ = hud.bind(at, wire.app());
                            Some((hover, route))
                        }
                        Err(_) => None,
                    }
                } else {
                    let route = match gesture {
                        Gesture::Context(allies) => seat
                            .and_then(|s| picker.context(s, allies).ok())
                            .map(|cmd| KeyRoute::Issue(if shift { cmd.with_shift() } else { cmd }))
                            .unwrap_or(KeyRoute::Ignored),
                        Gesture::Up => picker
                            .hit()
                            .map_or(KeyRoute::Ignored, |h| KeyRoute::Issue(h.select())),
                        _ => KeyRoute::Ignored,
                    };
                    Some((
                        Some(picker.hit().map_or(Hover::Ground, |h| Hover::Unit(h.id()))),
                        route,
                    ))
                }
            }
            SessionMode::Replay(feed) => {
                let Ok(frame) = feed.sample(at) else {
                    return Ok(None);
                };
                let mut hud_hit: Option<Hover> = None;
                if let Some((hud, _)) = &mut self.ui.hud {
                    if hud.ui().paint_order().is_empty() {
                        let _ = hud.bind_spectator(at, &frame, self.replay_focus_seat);
                    }
                    let pt = hud
                        .ui()
                        .viewport()
                        .point(self.cursor[0] as i32, self.cursor[1] as i32);
                    let event = match gesture {
                        Gesture::Down => PointerEvent::Down(pt),
                        Gesture::Up => PointerEvent::Up(pt),
                        Gesture::Move | Gesture::Context(_) => PointerEvent::Move(pt),
                    };
                    if let Ok((hovered, clicked_seat)) =
                        hud.pointer_spectator(at, source, event, &frame)
                    {
                        if let Some(seat) = clicked_seat {
                            self.replay_focus_seat = Some(seat);
                            recenter_replay = true;
                        }
                        let _ = hud.bind_spectator(at, &frame, self.replay_focus_seat);
                        if let Some(panel) = hovered {
                            hud_hit = Some(Hover::Panel(panel));
                        }
                    }
                }
                if let Some(hover) = hud_hit {
                    Some((Some(hover), KeyRoute::Ignored))
                } else {
                    let hero_pos = self
                        .replay_focus_seat
                        .and_then(|s| frame.hero(s).map(|h| h.observation().pos));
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
                    consider_posed_units(&mut picker, &frame, &self.terrain, self.scene.as_mut());
                    let hit_id = picker.hit().map(|h| h.id());
                    if matches!(gesture, Gesture::Up) {
                        self.replay_selected_unit = hit_id;
                        if let Some(id) = hit_id
                            && let Some(player) = frame.players().iter().find(|p| {
                                frame.hero(p.slot).is_some_and(|h| h.observation().id == id)
                            })
                        {
                            self.replay_focus_seat = Some(player.slot);
                        }
                    }
                    let hover = hit_id.map_or(Hover::Ground, Hover::Unit);
                    Some((Some(hover), KeyRoute::Ignored))
                }
            }
        };
        if recenter_replay {
            self.center_on_hero(at);
        }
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
        if let Some((hover, KeyRoute::Issue(input))) = outcome {
            self.input(input)?;
            return Ok(hover);
        }
        Ok(outcome.and_then(|(hover, _)| hover))
    }

    /// Advance replay/audio, hydrate pack subsystems, synchronize scene & HUD quads,
    /// and render one frame into `output`.
    pub fn present(
        &mut self,
        at: Instant,
        output: &wgpu::TextureView,
    ) -> Result<Option<FrameStats>, PresentError> {
        self.hydrate_pack(at);

        if let SessionMode::Replay(feed) = &mut self.session {
            let audio = &mut self.audio;
            let effects = &mut self.effects;
            let particles = &mut self.particles;
            let terrain = &self.terrain;
            feed.advance(at, |ctx| {
                observe_tick(audio, effects, particles, terrain, &ctx);
            })?;
        }

        // Auto-frame the camera on the first visible hero when a replay starts.
        if !self.initial_camera_framed && matches!(self.session, SessionMode::Replay(_)) {
            self.center_on_hero(at);
        }

        // Advance audio horizon deterministically from monotonic host elapsed time.
        if let Some(prev) = self.last_audio_at {
            if let Ok(elapsed) = at.since(prev) {
                let delta_frames =
                    (u128::from(elapsed.nanos()) * u128::from(SAMPLE_RATE) / 1_000_000_000) as u64;
                if delta_frames > 0 {
                    self.audio.horizon =
                        AudioSample(self.audio.horizon.0.saturating_add(delta_frames));
                    self.last_audio_at = Some(at);
                }
            }
        } else {
            self.last_audio_at = Some(at);
        }

        let Some(gpu) = &self.gpu else {
            return Ok(None);
        };
        let phase = self.phase();
        let (cut, game_micros, has_frame, hero_pos) = match &self.session {
            SessionMode::Live(wire) => match wire.app().sample(at) {
                Ok(frame) => {
                    let seat = wire.app().lobby().slot;
                    let hero = seat.and_then(|s| frame.hero(s).map(|h| h.observation().pos));
                    (frame.header(), frame.game_time().micros(), true, hero)
                }
                Err(_) => (
                    FrameHeader {
                        epoch: 0,
                        sequence: 0,
                        tick: 0,
                        fraction: 0,
                    },
                    0,
                    false,
                    None,
                ),
            },
            SessionMode::Replay(feed) => match feed.sample(at) {
                Ok(frame) => {
                    let hero = self
                        .replay_focus_seat
                        .and_then(|s| frame.hero(s).map(|h| h.observation().pos));
                    (frame.header(), frame.game_time().micros(), true, hero)
                }
                Err(_) => return Ok(None),
            },
        };

        // Trigger a clean rebuild if a newly visible unit template became ready in the pack.
        if has_frame && let (Some(scene), Some(mounted)) = (&self.scene, &self.pack) {
            let has_new_template = match &self.session {
                SessionMode::Live(wire) => wire.app().sample(at).ok(),
                SessionMode::Replay(feed) => feed.sample(at).ok(),
            }
            .is_some_and(|frame| {
                frame.units().any(|u| {
                    u.observation().template.is_some_and(|tpl| {
                        !scene.attempted_templates.contains(&tpl)
                            && tpl
                                .key()
                                .is_some_and(|k| mounted.appearance_for(k).is_some())
                    })
                })
            });
            if has_new_template {
                self.scene_dirty = true;
            }
        }

        // Rebuild GPU scene on first draw, viewport change, epoch change, or new mount.
        let need_rebuild = self.scene_dirty
            || self
                .scene
                .as_ref()
                .is_none_or(|s| s.epoch != cut.epoch || s.size != gpu.size);
        if need_rebuild {
            self.rebuild_scene(at, cut)?;
            self.scene_dirty = false;
        }

        // Bind active UI document and refresh retained Panorama quads/masks/clips.
        let mut ui_ready = false;
        if phase == Phase::Selecting {
            if let (SessionMode::Live(wire), Some((screen, surface))) =
                (&self.session, &mut self.ui.selection)
                && screen.bind(at, wire.app().lobby()).is_ok()
                && surface.refresh(screen.ui()).is_ok()
            {
                ui_ready = true;
            }
        } else if has_frame && let Some((hud, surface)) = &mut self.ui.hud {
            let bound = match &self.session {
                SessionMode::Live(wire) => hud.bind(at, wire.app()).is_ok(),
                SessionMode::Replay(feed) => feed
                    .sample(at)
                    .ok()
                    .is_some_and(|f| hud.bind_spectator(at, &f, self.replay_focus_seat).is_ok()),
            };
            if bound && surface.refresh(hud.ui()).is_ok() {
                ui_ready = true;
            }
        }

        // Update audio emitter grants strictly from visible units, revoking concealed units.
        if has_frame && let Some(track) = &mut self.audio.soundtrack {
            let mut grant = AudioView::default();
            let sample_frame = match &self.session {
                SessionMode::Live(wire) => wire.app().sample(at).ok(),
                SessionMode::Replay(feed) => feed.sample(at).ok(),
            };
            if let Some(frame) = sample_frame {
                for unit in frame.units() {
                    let obs = unit.observation();
                    let z = self.terrain.height_at(obs.pos);
                    let pos =
                        [obs.pos.x, obs.pos.y, z].map(|v| ((i64::from(v.raw) * 1000) >> 16) as i32);
                    grant.emitters.insert(
                        Soundtrack::emitter(obs.id, 0),
                        Emitter {
                            point: Point(pos),
                            ..Emitter::default()
                        },
                    );
                }
            }
            let _ = track.project(grant);
            let _ = track.commit_until(self.audio.horizon, &self.audio.media);
            let _ = self.audio.supervisor.produce(
                &self.audio.media,
                track.commands(),
                self.audio.horizon,
            );
        }

        struct StagedBody {
            key: InstanceKey,
            part: u32,
            model: ModelId,
            bracket: [gemdota2_gpu_types::Transform; 2],
            instance: Instance,
            palette: Vec<gemdota2_render::Bone>,
        }

        let scene = self.scene.as_mut().expect("scene rebuilt above");
        let mut staged: Vec<StagedBody> = Vec::new();
        if let Some(world_model) = scene.world_model {
            let offset_pose = gemdota2_gpu_types::Transform {
                xy: [WORLD_OFFSET_Q16, WORLD_OFFSET_Q16],
                facing: 0,
            };
            let mut transform = GpuTransform::IDENTITY;
            transform.origin = [WORLD_OFFSET_Q16, WORLD_OFFSET_Q16, 0];
            staged.push(StagedBody {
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
                palette: Vec::new(),
            });
        }
        for (idx, inst) in scene.world_instances.iter().enumerate() {
            let mut transform = inst.transform;
            transform.origin[0] = transform.origin[0].saturating_add(WORLD_OFFSET_Q16);
            transform.origin[1] = transform.origin[1].saturating_add(WORLD_OFFSET_Q16);
            let pose = gemdota2_gpu_types::Transform {
                xy: [transform.origin[0], transform.origin[1]],
                facing: 0,
            };
            staged.push(StagedBody {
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
                palette: Vec::new(),
            });
        }
        if has_frame {
            let frame_opt = match &self.session {
                SessionMode::Live(wire) => wire.app().sample(at).ok(),
                SessionMode::Replay(feed) => feed.sample(at).ok(),
            };
            if let Some(frame) = frame_opt {
                for unit in frame.units() {
                    let Some(template) = unit.observation().template else {
                        continue;
                    };
                    let Some(actor) = scene.actors.get_mut(&template) else {
                        continue;
                    };
                    actor.evaluate_pose(&unit, &frame);
                    actor.update_palette();
                    let z = actors::height_q16(self.terrain.height_at(unit.observation().pos));
                    let mut transform = GpuTransform::IDENTITY;
                    transform.origin[2] = z;
                    transform.scale = actor.scale;
                    let instance = Instance {
                        from: transform,
                        to: transform,
                        radius: 256,
                        tint: [1.0; 4],
                    };
                    staged.push(StagedBody {
                        key: unit.key(),
                        part: 0,
                        model: actor.model_id,
                        bracket: unit.bracket(),
                        instance,
                        palette: actor.palette.clone(),
                    });
                    for (idx, wearable) in actor.wearables.iter().enumerate() {
                        staged.push(StagedBody {
                            key: unit.key(),
                            part: (idx + 1) as u32,
                            model: wearable.model_id,
                            bracket: unit.bracket(),
                            instance,
                            palette: wearable.palette.clone(),
                        });
                    }
                }
            }
        }
        staged.sort_by_key(|body| (body.key, body.part));
        let mut bodies = Vec::with_capacity(staged.len());
        for body in &staged {
            bodies.push(Body {
                key: body.key,
                part: body.part,
                model: body.model,
                bracket: body.bracket,
                instance: body.instance,
                palette: &body.palette,
            });
        }

        // Update live CPU-evaluated particles if any are active.
        if !scene.particle_pages.is_empty() {
            let (rows, draws) = self.particles.collect(game_micros, &scene.particle_pages);
            let _ = scene
                .renderer
                .set_particles(Epoch::new(cut.epoch), &rows, &draws);
        }

        let fog_bounds = self
            .pack
            .as_ref()
            .and_then(MountedPack::fog_bounds)
            .unwrap_or(UNMOUNTED_FOG_BOUNDS);
        let fog_patch = if has_frame {
            match &self.session {
                SessionMode::Live(wire) => {
                    let f = wire.app().sample(at).ok();
                    scene.fog.update(f.as_ref(), fog_bounds)
                }
                SessionMode::Replay(feed) => {
                    let f = feed.sample(at).ok();
                    scene.fog.update(f.as_ref(), fog_bounds)
                }
            }
        } else {
            scene.fog.update(None, fog_bounds)
        };
        let mut deltas = Vec::new();
        let fog_delta = fog_patch.as_ref().map(|patch| Delta::Fog {
            origin: patch.origin,
            size: patch.size,
            visibility: &patch.bytes,
        });
        let ui_pub = if ui_ready && scene.has_overlay {
            if phase == Phase::Selecting {
                self.ui.selection.as_ref().map(|(_, s)| &s.publication)
            } else {
                self.ui.hud.as_ref().map(|(_, s)| &s.publication)
            }
        } else {
            None
        };
        let extra = fog_delta
            .into_iter()
            .chain(ui_pub.into_iter().flat_map(|p| p.changes()));
        let renderer = &mut scene.renderer;
        let sample = scene
            .projection
            .publish_with(cut, &bodies, extra, &mut deltas, |batch| {
                renderer.apply(batch)
            })?;

        let focus = self.camera.focus_point(at, &self.terrain, hero_pos);
        let lighting = self.pack.as_ref().and_then(MountedPack::lighting);
        let camera = self
            .camera
            .camera(at, self.viewport, &self.terrain, hero_pos)
            .map_err(|e| PresentError::Ui(format!("camera: {e:?}")))?;
        let lighting_origin = [WORLD_OFFSET_F32, WORLD_OFFSET_F32];
        let render_view = match &self.session {
            SessionMode::Live(wire) => {
                let f = wire.app().sample(at).ok();
                view::camera_view(
                    &camera,
                    focus,
                    f.as_ref(),
                    lighting,
                    lighting_origin,
                    sample,
                    fog_bounds,
                )
            }
            SessionMode::Replay(feed) => {
                let f = feed.sample(at).ok();
                view::camera_view(
                    &camera,
                    focus,
                    f.as_ref(),
                    lighting,
                    lighting_origin,
                    sample,
                    fog_bounds,
                )
            }
        };
        let stats = scene
            .renderer
            .draw_at(render_view, GameMicros::new(game_micros), output)?;
        #[cfg(feature = "snapshot")]
        {
            self.last_capture = Some(capture::LastPresent::from_present(
                &camera,
                &self.camera,
                render_view,
                stats,
                cut,
                game_micros,
            ));
        }
        Ok(Some(stats))
    }

    fn rebuild_scene(&mut self, at: Instant, cut: FrameHeader) -> Result<(), PresentError> {
        let Some(gpu) = &self.gpu else {
            return Ok(());
        };
        let config = Config {
            size: gpu.size,
            format: gpu.format,
            shadow_size: 2048,
            batching: gpu.batching,
            timestamps: false,
            max_bytes: 1024 << 20,
        };
        let fog_grid = fog::FogGrid::new(fog::FOG_GRID_SIZE);
        let fog_size = fog_grid.dimensions();
        let has_overlay = self.ui.hud.is_some() || self.ui.selection.is_some();
        let glyph_bytes = if has_overlay {
            vec![0u8; (GLYPH_ATLAS_SIDE * GLYPH_ATLAS_SIDE) as usize]
        } else {
            Vec::new()
        };
        let mut extra: Vec<Page<'_>> = self
            .extra_pages
            .iter()
            .map(|p| Page {
                size: p.size,
                display: p.display,
                layers: p.layers,
                mips: p.mips,
                format: p.format,
                data: &p.data,
            })
            .collect();
        if has_overlay {
            extra.push(Page {
                size: [GLYPH_ATLAS_SIDE; 2],
                display: [GLYPH_ATLAS_SIDE; 2],
                layers: 1,
                mips: 1,
                format: wgpu::TextureFormat::R8Unorm,
                data: &glyph_bytes,
            });
        }

        let mut new_hud_regions: Option<BTreeMap<String, PaintRegion>> = None;
        let mut attempted_templates = BTreeSet::new();

        // Preferred unified path: Presenter's MountedPack (Live AND Replay).
        let (renderer, projection, world_model, world_instances, actors, particle_pages) =
            if let Some(mounted) = &mut self.pack {
                if let Some((hud, _)) = &mut self.ui.hud {
                    let list = hud.ui().draw_list();
                    collect_stock_image_links(
                        &mounted.pack,
                        &mounted.assets,
                        &list,
                        &mut mounted.hud_image_links,
                        Some(hud),
                    );
                }
                let mut upload = Upload::new(&mounted.pack, &mounted.assets, 768 << 20);
                if let Some(flow) = mounted.water_flow() {
                    upload = upload.with_water_flow(flow);
                }
                let reserved_headroom = 72;
                let actor_budget = 84;
                let frame_opt = match &self.session {
                    SessionMode::Live(wire) => wire.app().sample(at).ok(),
                    SessionMode::Replay(feed) => feed.sample(at).ok(),
                };
                let actors = if let Some(frame) = &frame_opt {
                    for u in frame.units() {
                        if let Some(tpl) = u.observation().template {
                            attempted_templates.insert(tpl);
                        }
                    }
                    actors::build_actors_from_pack(&mut upload, mounted, frame, actor_budget)
                } else {
                    BTreeMap::new()
                };

                let world_budget =
                    Upload::max_draws().saturating_sub(upload.bucket_count() + reserved_headroom);
                let (world_model, world_instances) = if let Some(world) = mounted.world() {
                    let uploaded = upload.world_scene(
                        world,
                        world_budget,
                        gpu.device.limits().max_buffer_size,
                    )?;
                    (uploaded.static_model, uploaded.instances)
                } else {
                    (None, Vec::new())
                };

                if !mounted.hud_image_links.is_empty() {
                    new_hud_regions = Some(bind_hud_regions(&mut upload, &mounted.hud_image_links));
                }
                let particle_pages = bind_particle_pages(
                    &mut upload,
                    &mounted.pack,
                    &mounted.assets,
                    &mounted.particle_textures,
                );

                let base_pages = upload.page_count();
                let overlay = has_overlay.then(|| Overlay {
                    atlas: PageId::new(base_pages + extra.len() as u32 - 1),
                    capacity: DEFAULT_OVERLAY_CAPACITY,
                });
                let (renderer, projection) =
                    upload.scene_with_overlay(cut, fog_size, &extra, overlay, |scene| {
                        Ok::<_, gemdota2_render::Error>((
                            Renderer::new(&gpu.device, &gpu.queue, config, scene)?,
                            Projection::new(scene, &gpu.device.limits())?,
                        ))
                    })?;
                (
                    renderer,
                    projection,
                    world_model,
                    world_instances,
                    actors,
                    particle_pages,
                )
            } else if let SessionMode::Live(wire) = &self.session
                && wire.app().pack().is_some()
                && wire.app().assets().is_some()
                && wire.app().sample(at).is_ok()
            {
                let pack = wire.app().pack().expect("checked");
                let assets = wire.app().assets().expect("checked");
                let frame = wire.app().sample(at).expect("checked");
                let mut upload = Upload::new(pack, assets, 256 << 20);
                let actors = actors::build_actors_from_app(
                    &mut upload,
                    wire.app(),
                    &frame,
                    Upload::max_draws().saturating_sub(32),
                );
                let base_pages = upload.page_count();
                let overlay = has_overlay.then(|| Overlay {
                    atlas: PageId::new(base_pages + extra.len() as u32 - 1),
                    capacity: DEFAULT_OVERLAY_CAPACITY,
                });
                let (renderer, projection) =
                    upload.scene_with_overlay(cut, fog_size, &extra, overlay, |scene| {
                        Ok::<_, gemdota2_render::Error>((
                            Renderer::new(&gpu.device, &gpu.queue, config, scene)?,
                            Projection::new(scene, &gpu.device.limits())?,
                        ))
                    })?;
                (
                    renderer,
                    projection,
                    None,
                    Vec::new(),
                    actors,
                    BTreeMap::new(),
                )
            } else {
                let overlay = has_overlay.then(|| Overlay {
                    atlas: PageId::new(extra.len() as u32 - 1),
                    capacity: DEFAULT_OVERLAY_CAPACITY,
                });
                let scene = Scene {
                    epoch: Epoch::new(cut.epoch),
                    first_sequence: cut.sequence,
                    pages: &extra,
                    materials: &[],
                    models: &[],
                    fog_size,
                    overlay,
                };
                let renderer = Renderer::new(&gpu.device, &gpu.queue, config, &scene)?;
                let projection = Projection::new(&scene, &gpu.device.limits())?;
                (
                    renderer,
                    projection,
                    None,
                    Vec::new(),
                    BTreeMap::new(),
                    BTreeMap::new(),
                )
            };

        if let Some((hud, surface)) = &mut self.ui.hud {
            if let Some(regions) = new_hud_regions {
                surface.regions.extend(regions);
            }
            surface.invalidate(hud.ui()).map_err(PresentError::Ui)?;
        }
        if let Some((screen, surface)) = &mut self.ui.selection {
            surface.invalidate(screen.ui()).map_err(PresentError::Ui)?;
        }
        self.scene = Some(GpuScene {
            epoch: cut.epoch,
            size: gpu.size,
            renderer,
            projection,
            world_model,
            world_instances,
            actors,
            attempted_templates,
            particle_pages,
            has_overlay,
            fog: fog_grid,
        });
        Ok(())
    }
}

fn observe_tick(
    audio: &mut AudioStage,
    effects: &mut EffectStream,
    particles: &mut ParticleStage,
    terrain: &TerrainGrid,
    ctx: &TickContext<'_>,
) {
    if let Some(track) = &mut audio.soundtrack {
        let _ = track.commits(ctx, AudioAudience::Player(0), 0, |pos| {
            Some(terrain.height_at(pos))
        });
    }
    if particles.def_count() > 0 {
        for cast in ctx.casts() {
            let Some(view) = ctx.view() else {
                continue;
            };
            let Some(unit) = view.unit(cast.caster()) else {
                continue;
            };
            if let Ok(Some(start)) =
                effects.begin(cast.fact(), cast.caster(), 1, Some(4_000_000), true)
            {
                let z = terrain.height_at(unit.pos);
                let origin = [
                    unit.pos.x.raw as f32 / 65536.0,
                    unit.pos.y.raw as f32 / 65536.0,
                    z.raw as f32 / 65536.0,
                ];
                particles.spawn_ability(cast.ability(), start, origin);
            }
        }
    }
}

fn consider_posed_units(
    picker: &mut gemdota2_engine::api::Picker<'_, '_>,
    frame: &WorldFrame<'_>,
    terrain: &TerrainGrid,
    scene: Option<&mut GpuScene>,
) {
    let Some(scene) = scene else {
        return;
    };
    for unit in frame.units() {
        let obs = unit.observation();
        let Some(template) = obs.template else {
            continue;
        };
        let Some(actor) = scene.actors.get_mut(&template) else {
            continue;
        };
        let pose = actor.evaluate_pose(&unit, frame).to_vec();
        if let Some(mesh) = &mut actor.pick_mesh {
            let z: Fixed = terrain.height_at(obs.pos);
            let _ = picker.consider(obs.id, mesh, &pose, z, 0);
        }
    }
}

fn speed_quarters(speed: Speed) -> u8 {
    match speed {
        Speed::Quarter => 1,
        Speed::Half => 2,
        Speed::Normal => 4,
        Speed::Double => 8,
        Speed::Four => 16,
        Speed::Eight => 32,
    }
}

fn format_chord(key: &str, alt: bool, ctrl: bool, shift: bool) -> String {
    let mut out = String::new();
    if ctrl {
        out.push_str("CTRL+");
    }
    if alt {
        out.push_str("ALT+");
    }
    if shift {
        out.push_str("SHIFT+");
    }
    out.push_str(key);
    out
}

/// Helper to read a `Pack` + `Descriptor` into a `Presenter` from an already-decoded shard source.
pub fn feed_all_shards<P: ClockPort>(
    presenter: &mut Presenter<P>,
    pack: Arc<Pack>,
    descriptor: Option<Descriptor>,
    mut load_shard: impl FnMut(&Pack, Request) -> Result<Completion, gemdota2_assets::Error>,
) -> Result<AssetEpoch, PresentError> {
    let epoch = presenter.mount_pack(pack.clone(), descriptor)?;
    let requests: Vec<Request> = pack.requests(epoch).collect();
    for request in requests {
        match load_shard(&pack, request) {
            Ok(completion) => presenter.on_pack_ready(completion)?,
            Err(_) => presenter.on_pack_failed(request, false)?,
        }
    }
    Ok(epoch)
}
