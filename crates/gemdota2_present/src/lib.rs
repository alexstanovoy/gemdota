//! Platform-independent match presentation coordinator shared by
//! `gemdota2_native` and `gemdota2_web`. Owns zero OS window, socket, clock,
//! or audio device dependencies; hosts supply timestamps, transport bytes,
//! surface targets, and device output readers.
include!("../../../tools/product_guard.rs");

mod actors;
pub mod api;
#[cfg(feature = "snapshot")]
pub mod capture;
pub mod fog;
pub mod gpu;
mod pack;
pub mod view;

use actors::{ActorPose, ActorRig, DEFAULT_OVERLAY_CAPACITY, GLYPH_ATLAS_SIDE, UiStage, UiSurface};
use bota_proto::{ClientMsg, EntityId, Fixed, ServerMsg, SlotId, Team, UnitTemplateId, Vec2};
use gemdota2_assets::{
    Census, Completion, Descriptor, Epoch as AssetEpoch, Link, Pack, Request, Texture,
};
use gemdota2_audio::{
    Audience as AudioAudience, DeviceSupervisor, Emitter, End as AudioEnd, Epoch as AudioEpoch,
    Listener as AudioListener, Media, Mixer, Perspective as AudioPerspective, Point, Routing,
    SAMPLE_RATE, Sample as AudioSample, Seed, View as AudioView,
};
use gemdota2_engine::api::{
    AllyClick, AppError, AssetEvent, CameraRig, Chord, ClientApp, EffectStream, FrameHeader,
    Gesture, Hover, Input, InputRouter, Instant, KeyRoute, Keys, MatchHud, MatchSnapshot,
    PaintRegion, Perspective, Phase, PointerInput, SceneReader, SelectionAction, SelectionScreen,
    Soundtrack, Speed, TerrainGrid, TickContext, WorldError, WorldFrame,
};
use gemdota2_feed::{Fault, Match, MatchError, Session};
use gemdota2_gpu_types::InstanceKey;
use gemdota2_render::{
    Batching, Body, Config, Delta, Epoch, FrameStats, GameMicros, Instance, ModelId, Overlay, Page,
    PageId, Projection, Renderer, Scene, Transform as GpuTransform, Upload, WorldInstance,
};
use gemdota2_ui::{Pointer, PointerEvent};
use pack::{
    AudioInit, Hydrated, ParticleStage, bind_hud_regions, bind_hud_texture_regions,
    bind_particle_pages, build_audio_from_pack, build_hud_from_pack, collect_stock_image_links,
    ready_heightfield, ready_lighting, ready_map_frame, ready_water_flow, ready_world,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

pub use pack::MountStats;

pub const PRODUCT_SAFE: bool = gemdota2_engine::api::PRODUCT_SAFE && gemdota2_render::PRODUCT_SAFE;

const EDGE_PAN_MARGIN_PX: u32 = 24;
const WORLD_PROP_KEY: InstanceKey = InstanceKey {
    slot: u32::MAX - 1,
    generation: 0,
};
const WORLD_INSTANCE_KEY: InstanceKey = InstanceKey {
    slot: u32::MAX,
    generation: 0,
};
/// Bounded audio blocks mixed per `present()` call (16 * 512 = 8192 frames ~ 170 ms at 48 kHz).
const MAX_AUDIO_BLOCKS_PER_FRAME: usize = 16;
const AUDIO_BLOCK_FRAMES: u64 = 512;

/// Modifier keys held during a physical keyboard edge.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Modifiers {
    pub alt: bool,
    pub ctrl: bool,
    pub shift: bool,
}

/// Platform-neutral host input event using W3C `KeyboardEvent.code` strings.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HostEvent<'a> {
    Key {
        code: &'a str,
        modifiers: Modifiers,
        down: bool,
    },
    Pointer {
        source: Pointer,
        gesture: Gesture,
        pixel: [u32; 2],
        shift: bool,
    },
    PointerLost {
        source: Pointer,
    },
    Wheel {
        steps: i32,
    },
    Resize {
        size: [u32; 2],
    },
}

/// Snapshot of transportable playback state for native window titlebars and web UI controls.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TransportStatus {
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

impl TransportStatus {
    /// Formatted window title describing clock, speed, transport state, and viewpoint.
    #[must_use]
    pub fn title(&self) -> String {
        let secs = self.game_micros / 1_000_000;
        let sign = if secs < 0 { "-" } else { "" };
        let abs = secs.unsigned_abs();
        let speed = Speed::from_quarters(self.speed_quarters)
            .unwrap_or(Speed::Normal)
            .label();
        let state = if self.finished {
            "END"
        } else if self.paused {
            "PAUSED"
        } else {
            "PLAY"
        };
        let side = match self.perspective {
            Perspective::Spectator => "Spectator",
            Perspective::Team(Team::Radiant) => "Radiant",
            Perspective::Team(Team::Dire) => "Dire",
            Perspective::Team(_) => "Team",
        };
        format!(
            "DotaOSS | {sign}{:02}:{:02} | {speed} {state} | {side}",
            abs / 60,
            abs % 60
        )
    }

    /// Compact JSON representation for browser control overlays.
    #[must_use]
    pub fn to_json(&self) -> String {
        let side = self.perspective.as_str();
        format!(
            "{{\"tick\":{},\"first_tick\":{},\"last_keyframe_tick\":{},\"rate_hz\":{},\"game_micros\":{},\"paused\":{},\"speed_quarters\":{},\"perspective\":\"{side}\",\"finished\":{}}}",
            self.tick,
            self.first_tick,
            self.last_keyframe_tick,
            self.rate_hz,
            self.game_micros,
            self.paused,
            self.speed_quarters,
            self.finished,
        )
    }
}

#[derive(Debug)]
pub enum PresentError {
    Match(MatchError),
    App(AppError<Fault>),
    World(WorldError),
    Render(gemdota2_render::Error),
    Assets(gemdota2_assets::Error),
    Audio(String),
    Ui(String),
}

impl std::fmt::Display for PresentError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Match(e) => write!(f, "match: {e}"),
            Self::App(e) => write!(f, "app: {e:?}"),
            Self::World(e) => write!(f, "world: {e:?}"),
            Self::Render(e) => write!(f, "render: {e}"),
            Self::Assets(e) => write!(f, "assets: {e}"),
            Self::Audio(e) => write!(f, "audio: {e}"),
            Self::Ui(e) => write!(f, "ui: {e}"),
        }
    }
}

impl std::error::Error for PresentError {}

impl From<MatchError> for PresentError {
    fn from(e: MatchError) -> Self {
        Self::Match(e)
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
    rigs: BTreeMap<UnitTemplateId, ActorRig>,
    poses: BTreeMap<EntityId, ActorPose>,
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
    committed: AudioSample,
    epoch_gen: u64,
    world_epoch: Option<u64>,
    seat: Option<SlotId>,
    last_speed: Option<Option<Speed>>,
    listener: AudioListener,
    frames_produced: u64,
    commands_drained: u64,
}

impl AudioStage {
    fn silent() -> Self {
        let mixer = Mixer::new(
            Arc::new(Routing::default()),
            AudioEpoch::default(),
            AudioSample(0),
        );
        let supervisor = DeviceSupervisor::new(mixer, 4096).expect("valid audio ring capacity");
        Self {
            supervisor,
            media: Media::new(16 << 20),
            soundtrack: None,
            horizon: AudioSample(0),
            committed: AudioSample(0),
            epoch_gen: 0,
            world_epoch: None,
            seat: None,
            last_speed: None,
            listener: AudioListener::default(),
            frames_produced: 0,
            commands_drained: 0,
        }
    }

    fn next_epoch(&mut self, world_epoch: u64) -> AudioEpoch {
        self.epoch_gen = self.epoch_gen.saturating_add(1);
        AudioEpoch {
            feed: world_epoch,
            playout: self.epoch_gen,
        }
    }

    fn reproject_if_needed(
        &mut self,
        world_epoch: u64,
        perspective: Perspective,
        seat: Option<SlotId>,
        match_id: u64,
        game_tick: i64,
    ) -> Result<(), PresentError> {
        let (audio_perspective, seed, _) = audio_identity(perspective, seat, match_id);
        let needs_reset = self.soundtrack.as_ref().is_some_and(|track| {
            self.world_epoch != Some(world_epoch) || track.perspective() != audio_perspective
        });
        if !needs_reset {
            self.seat = seat;
            return Ok(());
        }
        let next_epoch = self.next_epoch(world_epoch);
        let at = self.horizon;
        let routing = {
            let track = self
                .soundtrack
                .as_mut()
                .expect("checked soundtrack present");
            track
                .reset(
                    next_epoch,
                    audio_perspective,
                    seed,
                    at,
                    game_tick,
                    AudioEnd::Reset,
                )
                .map_err(|e| PresentError::Audio(format!("reset: {e:?}")))?;
            track.routing().clone()
        };
        let mixer = Mixer::new(routing, next_epoch, at);
        self.supervisor.reanchor(mixer);
        self.committed = at;
        self.world_epoch = Some(world_epoch);
        self.seat = seat;
        self.last_speed = None;
        Ok(())
    }

    fn pump(&mut self) -> Result<(), PresentError> {
        let Some(track) = &mut self.soundtrack else {
            return Ok(());
        };
        let written = self.supervisor.metrics().written.0;
        let cap = written.saturating_add(MAX_AUDIO_BLOCKS_PER_FRAME as u64 * AUDIO_BLOCK_FRAMES);
        let target = AudioSample(self.horizon.0.min(cap).max(self.committed.0));
        if target > self.committed {
            track
                .commit_until(target, &self.media)
                .map_err(|e| PresentError::Audio(format!("commit: {e:?}")))?;
            self.committed = target;
        }
        for _ in 0..MAX_AUDIO_BLOCKS_PER_FRAME {
            let produced = self
                .supervisor
                .produce(&self.media, track.commands(), target)
                .map_err(|e| PresentError::Audio(format!("produce: {e:?}")))?;
            if produced.consumed > 0 {
                track.drain_consumed(produced.consumed);
                self.commands_drained = self
                    .commands_drained
                    .saturating_add(produced.consumed as u64);
            }
            self.frames_produced = self.frames_produced.saturating_add(produced.frames as u64);
            if produced.frames == 0 {
                break;
            }
        }
        Ok(())
    }
}

fn audio_identity(
    perspective: Perspective,
    seat: Option<SlotId>,
    match_id: u64,
) -> (AudioPerspective, Seed, AudioAudience) {
    match (perspective, seat) {
        (Perspective::Team(team), Some(slot)) => {
            let team_id = u16::from(team == Team::Dire);
            (
                AudioPerspective::Player {
                    seat: u16::from(slot.0),
                    team: team_id,
                },
                Seed {
                    match_id,
                    perspective: u64::from(slot.0),
                },
                AudioAudience::Player(u16::from(slot.0)),
            )
        }
        (Perspective::Team(team), None) => {
            let team_id = u16::from(team == Team::Dire);
            (
                AudioPerspective::Player {
                    seat: u16::MAX,
                    team: team_id,
                },
                Seed {
                    match_id,
                    perspective: 100 + u64::from(team_id),
                },
                AudioAudience::Team(team_id),
            )
        }
        (Perspective::Spectator, _) => (
            AudioPerspective::Spectator,
            Seed {
                match_id,
                perspective: 200,
            },
            AudioAudience::Spectators,
        ),
    }
}

/// Unified client presentation loop shared identically by native and browser hosts.
pub struct Presenter {
    session: Match,
    camera: CameraRig,
    terrain: TerrainGrid,
    router: InputRouter,
    keymap_template: Option<String>,
    custom_keys: bool,
    ui: UiStage,
    effects: EffectStream,
    particles: ParticleStage,
    scene_reader: SceneReader,
    audio: AudioStage,
    hydrated: Hydrated,
    gpu: Option<GpuTarget>,
    scene: Option<GpuScene>,
    scene_rebuilds: u64,
    extra_pages: Vec<OwnedPage>,
    viewport: [u32; 2],
    cursor: [u32; 2],
    pan_keys: [bool; 4],
    ally_click: AllyClick,
    last_epoch: Option<u64>,
    initial_camera_framed: bool,
    scene_dirty: bool,
    last_audio_at: Option<Instant>,
    #[cfg(feature = "snapshot")]
    last_capture: Option<capture::LastPresent>,
}

/// Host-supplied extra overlay texture page (e.g. rasterized UI gradients or stock icons).
pub struct OwnedPage {
    pub size: [u32; 2],
    pub display: [u32; 2],
    pub layers: u32,
    pub mips: u32,
    pub format: wgpu::TextureFormat,
    pub data: Vec<u8>,
}

impl Presenter {
    pub fn new(session: Match, at: Instant, viewport: [u32; 2]) -> Self {
        Self {
            session,
            camera: CameraRig::new(at, Vec2::ZERO),
            terrain: TerrainGrid::default(),
            router: InputRouter::new(Keys::default()),
            keymap_template: None,
            custom_keys: false,
            ui: UiStage::default(),
            effects: EffectStream::default(),
            particles: ParticleStage::default(),
            scene_reader: SceneReader::default(),
            audio: AudioStage::silent(),
            hydrated: Hydrated::default(),
            gpu: None,
            scene: None,
            scene_rebuilds: 0,
            extra_pages: Vec::new(),
            viewport: [viewport[0].max(1), viewport[1].max(1)],
            cursor: [viewport[0] / 2, viewport[1] / 2],
            pan_keys: [false; 4],
            ally_click: AllyClick::Follow,
            last_epoch: None,
            initial_camera_framed: false,
            scene_dirty: true,
            last_audio_at: Some(at),
            #[cfg(feature = "snapshot")]
            last_capture: None,
        }
    }

    /// Mount a validated asset pack (and optional `Descriptor`) into `ClientApp`'s
    /// single `Resources` residency owner. Returns the allocated `AssetEpoch`.
    pub fn mount_pack(
        &mut self,
        at: Instant,
        pack: Arc<Pack>,
        descriptor: Option<Descriptor>,
    ) -> Result<AssetEpoch, PresentError> {
        self.audio.seat = self.session.app().authority().seat;
        let audio = &mut self.audio;
        let effects = &mut self.effects;
        let particles = &mut self.particles;
        let terrain = &self.terrain;
        self.session.asset_with(
            at,
            AssetEvent::Mount {
                pack,
                descriptor: descriptor.map(Box::new),
            },
            |ctx| {
                observe_tick(audio, effects, particles, terrain, &ctx);
            },
        )?;
        self.hydrated = Hydrated::default();
        self.particles = ParticleStage::default();
        self.scene = None;
        self.scene_dirty = true;
        let epoch = self
            .session
            .app()
            .assets()
            .ok_or_else(|| PresentError::Ui("pack mount did not activate residency".into()))?
            .epoch();
        Ok(epoch)
    }

    /// Publish one verified decoded shard completion into `ClientApp`'s causally ordered queue.
    /// Stale completions are ignored without error.
    pub fn on_pack_ready(
        &mut self,
        at: Instant,
        completion: Completion,
    ) -> Result<(), PresentError> {
        let before = self.session.app().residency_version();
        self.audio.seat = self.session.app().authority().seat;
        let audio = &mut self.audio;
        let effects = &mut self.effects;
        let particles = &mut self.particles;
        let terrain = &self.terrain;
        self.session
            .asset_with(at, AssetEvent::Ready(completion), |ctx| {
                observe_tick(audio, effects, particles, terrain, &ctx);
            })?;
        if self.session.app().residency_version() != before {
            self.scene_dirty = true;
        }
        Ok(())
    }

    /// Mark one shard request as failed or rejected in `ClientApp`'s causally ordered queue.
    pub fn on_pack_failed(
        &mut self,
        at: Instant,
        request: Request,
        rejected: bool,
    ) -> Result<(), PresentError> {
        self.audio.seat = self.session.app().authority().seat;
        let audio = &mut self.audio;
        let effects = &mut self.effects;
        let particles = &mut self.particles;
        let terrain = &self.terrain;
        let event = if rejected {
            AssetEvent::Rejected(request)
        } else {
            AssetEvent::FetchFailed(request)
        };
        self.session.asset_with(at, event, |ctx| {
            observe_tick(audio, effects, particles, terrain, &ctx);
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
                has_hud: self.ui.hud.is_some(),
                has_audio: self.audio.soundtrack.is_some(),
                has_terrain_grid: !matches!(self.terrain, TerrainGrid::Flat(_)),
                ..MountStats::default()
            };
        };
        MountStats {
            has_pack: true,
            census: assets.census(),
            has_world: self
                .scene
                .as_ref()
                .is_some_and(|s| s.world_model.is_some() || !s.world_instances.is_empty())
                || ready_world(pack, assets, app.descriptor()).is_some(),
            has_terrain_grid: !matches!(self.terrain, TerrainGrid::Flat(_)),
            actor_count: self.scene.as_ref().map_or(0, |s| s.rigs.len()),
            has_hud: self.ui.hud.is_some(),
            has_audio: self.audio.soundtrack.is_some(),
            particle_defs: self.particles.def_count(),
            active_particles: self.particles.active_count(),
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

    /// Hydrate terrain, HUD, audio, and particles from any newly-ready resident pack shards.
    pub fn hydrate_pack(&mut self, at: Instant) {
        let app = self.session.app();
        let (Some(pack), Some(assets)) = (app.pack(), app.assets()) else {
            return;
        };
        let version = app.residency_version();
        let all_hydrated = self.hydrated.keys_hydrated
            && self.hydrated.terrain_hydrated
            && self.hydrated.hud_hydrated
            && self.hydrated.particles_hydrated
            && self.hydrated.audio_hydrated;
        if all_hydrated && self.hydrated.last_residency_version == version {
            return;
        }
        let desc = app.descriptor();

        // 0. DefaultKeymap from cooked Descriptor (unless the host installed custom Keys).
        if !self.hydrated.keys_hydrated && !self.custom_keys {
            if let Some(desc) = desc
                && !desc.default_keymap.templates.is_empty()
                && let Ok(keys) =
                    Keys::from_keymap(&desc.default_keymap, self.keymap_template.as_deref())
            {
                self.router = InputRouter::new(keys.with_playback_defaults());
                self.hydrated.keys_hydrated = true;
            } else if desc.is_some() {
                self.hydrated.keys_hydrated = true;
            }
        }

        // 1. Cooked HeightField + MapFrame camera bounds from World / Descriptor.
        if !self.hydrated.terrain_hydrated {
            if let Some(frame) = ready_map_frame(pack, assets, desc) {
                self.camera.set_map_frame(frame);
            }
            if let Some(hf) = ready_heightfield(pack, assets, desc)
                && let Ok(grid) = TerrainGrid::from_heightfield(hf)
            {
                self.terrain = grid;
                self.hydrated.terrain_hydrated = true;
            } else if ready_world(pack, assets, desc).is_some() {
                self.hydrated.terrain_hydrated = true;
            }
        }

        // 2. Stock Panorama HUD from cooked layouts/CSS/fonts/locales/ShopCatalog/HudArt.
        if !self.hydrated.hud_hydrated
            && self.ui.hud.is_none()
            && let Some(desc) = desc
            && let Some(built) = build_hud_from_pack(pack, assets, desc, self.viewport, at)
        {
            self.hydrated.hud_texture_links = built.texture_links;
            self.hydrated.hud_image_links = built.image_links;
            if let Ok(surface) = UiSurface::new(built.hud.ui(), Vec::new(), BTreeMap::new()) {
                self.ui.hud = Some((built.hud, surface));
                self.hydrated.hud_hydrated = true;
                self.scene_dirty = true;
            }
        }

        // 3. Particle definitions from cooked ParticleSets.
        if !self.hydrated.particles_hydrated
            && let Some(desc) = desc
        {
            let before_tex = self.hydrated.particle_textures.len();
            self.particles
                .hydrate(pack, assets, desc, &mut self.hydrated.particle_textures);
            if assets.census().pending == 0
                || self.particles.def_count() >= desc.ability_particles.len()
            {
                self.hydrated.particles_hydrated = true;
            }
            if self.hydrated.particle_textures.len() != before_tex {
                self.scene_dirty = true;
            }
        }

        // 4. Audio (Routing + Catalog + Media + Soundtrack) initialized from real authority/viewpoint.
        let mut mounted_audio = None;
        if !self.hydrated.audio_hydrated
            && self.audio.soundtrack.is_none()
            && let Some(desc) = desc
            && let Some(rate) = app.rate()
        {
            let snap = self.session.snapshot(at);
            let perspective = snap.viewpoint.perspective;
            let seat = snap.authority.seat;
            let match_id = snap.match_id;
            let game_tick = snap.frame.as_ref().map_or(0, WorldFrame::game_tick);
            let world_epoch = snap.frame.as_ref().map(|f| f.header().epoch);
            let (audio_view, seed, _) = audio_identity(perspective, seat, match_id);
            let audio_epoch = self.audio.next_epoch(world_epoch.unwrap_or(0));
            if let Some((routing, media, mut track)) = build_audio_from_pack(
                pack,
                assets,
                desc,
                AudioInit {
                    rate,
                    epoch: audio_epoch,
                    perspective: audio_view,
                    seed,
                    game_tick,
                },
            ) {
                if let Some(pb) = snap.playback {
                    let speed = (!pb.paused).then_some(pb.speed);
                    if track.speed(speed).is_err() {
                        // Rate clamped or unavailable during initial hydration.
                    }
                }
                mounted_audio = Some((routing, media, track, audio_epoch, world_epoch, seat));
                self.hydrated.audio_hydrated = true;
            } else if assets.census().pending == 0 {
                self.hydrated.audio_hydrated = true;
            }
        }
        self.hydrated.last_residency_version = version;
        if let Some((routing, media, track, audio_epoch, world_epoch, seat)) = mounted_audio {
            self.install_audio(routing, media, track, audio_epoch, world_epoch, seat);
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

    /// Non-destructively resize viewport targets and UI layouts in place without
    /// wiping `MatchHud`, re-hydrating Panorama, or rebuilding the 3D scene.
    pub fn resize(&mut self, size: [u32; 2]) -> Result<(), PresentError> {
        let clamped = [size[0].max(1), size[1].max(1)];
        if self.viewport == clamped {
            return Ok(());
        }
        self.viewport = clamped;
        self.cursor = [
            self.cursor[0].min(clamped[0].saturating_sub(1)),
            self.cursor[1].min(clamped[1].saturating_sub(1)),
        ];
        if let Some(gpu) = &mut self.gpu {
            gpu.size = clamped;
        }
        if let Some(vp) = gemdota2_ui::Viewport::new(clamped[0] as i32, clamped[1] as i32) {
            if let Some((hud, _)) = &mut self.ui.hud {
                hud.resize(vp);
            }
            if let Some((screen, _)) = &mut self.ui.selection {
                screen.resize(vp);
            }
        }
        if let Some(scene) = &mut self.scene {
            scene.renderer.resize(clamped)?;
            scene.size = clamped;
        }
        Ok(())
    }

    #[must_use]
    pub fn viewport(&self) -> [u32; 2] {
        self.viewport
    }

    #[must_use]
    pub fn scene_rebuild_count(&self) -> u64 {
        self.scene_rebuilds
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

    #[must_use]
    pub fn scores_open(&self) -> bool {
        self.ui.hud.as_ref().is_some_and(|(h, _)| h.scores_open())
    }

    #[must_use]
    pub fn active_effect_count(&self) -> usize {
        self.effects.active().len()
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
    pub fn actor_rig_count(&self) -> usize {
        self.scene.as_ref().map_or(0, |s| s.rigs.len())
    }

    #[must_use]
    pub fn actor_pose_count(&self) -> usize {
        self.scene.as_ref().map_or(0, |s| s.poses.len())
    }

    #[must_use]
    pub fn actor_pose_palette(&self, id: EntityId) -> Option<&[gemdota2_render::Bone]> {
        self.scene
            .as_ref()?
            .poses
            .get(&id)
            .map(|p| p.palette.as_slice())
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
        self.custom_keys = true;
        self.router = InputRouter::new(keys.with_playback_defaults());
    }

    /// Select a named keymap preset from the mounted pack's cooked `DefaultKeymap`
    /// (for example `"ARROW"` or `"WASD"`). If called before a pack is mounted,
    /// the preset name is applied automatically when the pack hydrates.
    pub fn select_keymap(&mut self, template: &str) -> Result<(), PresentError> {
        self.keymap_template = Some(template.to_owned());
        self.custom_keys = false;
        if let Some(desc) = self.session.app().descriptor()
            && !desc.default_keymap.templates.is_empty()
        {
            let keys = Keys::from_keymap(&desc.default_keymap, Some(template))
                .map_err(|e| PresentError::Ui(format!("keymap {template}: {e:?}")))?;
            self.router = InputRouter::new(keys.with_playback_defaults());
            self.hydrated.keys_hydrated = true;
        }
        Ok(())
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
        let epoch = soundtrack.epoch();
        self.audio.epoch_gen = self.audio.epoch_gen.max(epoch.playout);
        let seat = self.session.app().authority().seat;
        self.install_audio(routing, media, soundtrack, epoch, None, seat);
    }

    fn install_audio(
        &mut self,
        routing: Arc<Routing>,
        media: Media,
        soundtrack: Soundtrack,
        epoch: AudioEpoch,
        world_epoch: Option<u64>,
        seat: Option<SlotId>,
    ) {
        let at = self.audio.horizon;
        let mixer = Mixer::new(routing, epoch, at);
        self.audio.supervisor.reanchor(mixer);
        self.audio.media = media;
        self.audio.soundtrack = Some(soundtrack);
        self.audio.committed = at;
        self.audio.world_epoch = world_epoch;
        self.audio.seat = seat;
        self.audio.last_speed = None;
    }

    pub fn supervisor_mut(&mut self) -> &mut DeviceSupervisor {
        &mut self.audio.supervisor
    }

    pub fn session(&self) -> &Match {
        &self.session
    }

    pub fn session_mut(&mut self) -> &mut Match {
        &mut self.session
    }

    pub fn phase(&self) -> Phase {
        self.session.app().phase()
    }

    fn sync_epoch_and_audio(&mut self, at: Instant) -> Result<(), PresentError> {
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
                self.effects.clear();
                self.particles.clear_active();
                self.scene_reader.invalidate();
                self.scene_dirty = true;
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
                    .map_err(|e| PresentError::Audio(format!("speed: {e:?}")))?;
                self.audio.last_speed = Some(speed);
            }
        }
        Ok(())
    }

    pub fn input(&mut self, at: Instant, input: Input) -> Result<(), PresentError> {
        self.audio.seat = self.session.app().authority().seat;
        let audio = &mut self.audio;
        let effects = &mut self.effects;
        let particles = &mut self.particles;
        let terrain = &self.terrain;
        self.session.input_with(at, input, |ctx| {
            observe_tick(audio, effects, particles, terrain, &ctx);
        })?;
        self.sync_epoch_and_audio(at)
    }

    pub fn asset_event(&mut self, at: Instant, event: AssetEvent) -> Result<(), PresentError> {
        self.audio.seat = self.session.app().authority().seat;
        let audio = &mut self.audio;
        let effects = &mut self.effects;
        let particles = &mut self.particles;
        let terrain = &self.terrain;
        self.session.asset_with(at, event, |ctx| {
            observe_tick(audio, effects, particles, terrain, &ctx);
        })?;
        self.scene_dirty = true;
        Ok(())
    }

    pub fn on_server_frame(&mut self, at: Instant, frame: &[u8]) -> Result<(), PresentError> {
        self.audio.seat = self.session.app().authority().seat;
        let audio = &mut self.audio;
        let effects = &mut self.effects;
        let particles = &mut self.particles;
        let terrain = &self.terrain;
        self.session.receive_frame(at, frame, |ctx| {
            observe_tick(audio, effects, particles, terrain, &ctx);
        })?;
        self.sync_epoch_and_audio(at)
    }

    pub fn on_server_msg(&mut self, at: Instant, msg: ServerMsg) -> Result<(), PresentError> {
        self.audio.seat = self.session.app().authority().seat;
        let audio = &mut self.audio;
        let effects = &mut self.effects;
        let particles = &mut self.particles;
        let terrain = &self.terrain;
        self.session.receive_msg(at, msg, |ctx| {
            observe_tick(audio, effects, particles, terrain, &ctx);
        })?;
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
        self.session
            .snapshot(at)
            .frame
            .map(|f| f.snapshot().clone())
    }

    pub fn on_wheel(&mut self, _at: Instant, steps: i32) {
        self.camera.zoom(steps);
    }

    pub fn on_pointer_lost(&mut self, at: Instant, source: Pointer) -> Result<(), PresentError> {
        self.camera.clear_edge_pan(at);
        if let Some((hud, _)) = &mut self.ui.hud {
            self.router
                .pointer_lost(hud, at, source)
                .map_err(|e| PresentError::Ui(format!("pointer lost: {e:?}")))?;
        }
        Ok(())
    }

    /// Route one platform-neutral host event through the unified input pipeline.
    pub fn on_event(
        &mut self,
        at: Instant,
        event: HostEvent<'_>,
    ) -> Result<Option<Hover>, PresentError> {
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
                self.resize(size)?;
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
    ) -> Result<(), PresentError> {
        let (auth, hero_pos, route) = {
            let snap = self.session.snapshot(at);
            let auth = snap.authority;
            let pan_slot = if !modifiers.ctrl && !modifiers.alt {
                if auth.seat.is_none() {
                    match code {
                        "KeyA" => Some(0),
                        "KeyD" => Some(1),
                        "KeyW" | "ArrowUp" => Some(2),
                        "KeyS" | "ArrowDown" => Some(3),
                        "ArrowLeft" if auth.seek.is_none() => Some(0),
                        "ArrowRight" if auth.seek.is_none() => Some(1),
                        _ => None,
                    }
                } else {
                    match code {
                        "ArrowLeft" => Some(0),
                        "ArrowRight" => Some(1),
                        "ArrowUp" => Some(2),
                        "ArrowDown" => Some(3),
                        _ => None,
                    }
                }
            } else {
                None
            };
            if let Some(slot) = pan_slot {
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
                if let KeyRoute::Scoreboard(show) = self.router.key_up(chord)
                    && let Some((hud, _)) = &mut self.ui.hud
                {
                    hud.show_scores(show);
                }
                return Ok(());
            }
            let hero_pos = auth
                .seat
                .and_then(|s| snap.frame.as_ref().and_then(|f| f.hero(s)))
                .map(|h| h.observation().pos);
            let route = match self.router.press_snapshot(chord, &snap) {
                Ok(route) => route,
                Err(_) => KeyRoute::Ignored,
            };
            (auth, hero_pos, route)
        };

        match route {
            KeyRoute::Scoreboard(show) => {
                if let Some((hud, _)) = &mut self.ui.hud {
                    hud.show_scores(show);
                }
            }
            KeyRoute::CenterHero => self.center_on_hero(at),
            KeyRoute::Issue(input) => {
                let recenter_focus = matches!(input, Input::Focus(Some(_)));
                if let Input::Select(_, _) = input
                    && let Some(pos) = hero_pos
                {
                    self.camera.center_on(at, pos);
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
            | KeyRoute::Cancelled
            | KeyRoute::Chat(_)
            | KeyRoute::Learn
            | KeyRoute::Aim(_) => {}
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
        consider_posed_units(&mut picker, &frame, &self.terrain, self.scene.as_mut());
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
    ) -> Result<Option<Hover>, PresentError> {
        self.cursor = [
            pixel[0].min(self.viewport[0].saturating_sub(1)),
            pixel[1].min(self.viewport[1].saturating_sub(1)),
        ];
        let phase = self.phase();
        if phase == Phase::Selecting {
            let submitted = if let Some((screen, _)) = &mut self.ui.selection {
                let pt = screen
                    .ui()
                    .viewport()
                    .point(self.cursor[0] as i32, self.cursor[1] as i32);
                let event = match gesture {
                    Gesture::Down => PointerEvent::Down(pt),
                    Gesture::Up => PointerEvent::Up(pt),
                    Gesture::Move | Gesture::Context(_) => PointerEvent::Move(pt),
                };
                match screen.pointer(at, self.session.app().lobby(), source, event) {
                    Ok(Some(SelectionAction::Submit(input))) => Some(input),
                    _ => None,
                }
            } else {
                None
            };
            if let Some(input) = submitted {
                self.input(at, input)?;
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
            consider_posed_units(&mut picker, frame, &self.terrain, self.scene.as_mut());

            if let Some((hud, _)) = &mut self.ui.hud {
                if hud.displayed_stamp() != Some(frame.presented())
                    || hud.ui().paint_order().is_empty()
                {
                    bind_hud_snapshot(hud, self.session.app(), &snap)?;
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
                            bind_hud_snapshot(hud, self.session.app(), &snap)?;
                        }
                        Some((hover, route))
                    }
                    Err(_) => None,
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
        if let Some((hover, KeyRoute::Issue(input))) = outcome {
            let recenter_focus = matches!(input, Input::Focus(Some(_)));
            self.input(at, input)?;
            if let Some(slot) = follow_focus {
                self.input(at, Input::Focus(Some(slot)))?;
            }
            if recenter_focus {
                self.center_on_hero(at);
            }
            if let Some((hud, _)) = &mut self.ui.hud {
                let next_snap = self.session.snapshot(at);
                bind_hud_snapshot(hud, self.session.app(), &next_snap)?;
            }
            return Ok(hover);
        }
        Ok(outcome.and_then(|(hover, _)| hover))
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
        if let Some(listener) = AudioListener::new(point, [1, 0, 0]) {
            self.audio.listener = listener;
        }
    }

    fn advance_frame(&mut self, at: Instant) -> Result<(), PresentError> {
        self.hydrate_pack(at);
        self.update_audio_listener(at);
        // Anchor newly mounted audio at the current horizon before advancing wall time.
        if self.audio.soundtrack.is_some() && self.audio.world_epoch.is_none() {
            self.sync_epoch_and_audio(at)?;
        }

        self.audio.seat = self.session.app().authority().seat;
        {
            let audio = &mut self.audio;
            let effects = &mut self.effects;
            let particles = &mut self.particles;
            let terrain = &self.terrain;
            self.session.advance(at, |ctx| {
                observe_tick(audio, effects, particles, terrain, &ctx);
            })?;
        }

        self.update_audio_listener(at);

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

        self.sync_epoch_and_audio(at)
    }

    /// Advance match state, retire expired effects, project audio emitters, and pump audio blocks
    /// without requiring a GPU target.
    pub fn step_headless(&mut self, at: Instant) -> Result<(), PresentError> {
        self.advance_frame(at)?;
        let snap = self.session.snapshot(at);
        if let Some(frame) = &snap.frame {
            let _retired = self.effects.retire_before(frame.game_time());
            project_audio_frame(&mut self.audio, frame, &self.terrain)?;
            self.audio.pump()?;
        }
        Ok(())
    }

    /// Advance match/audio, hydrate pack subsystems, synchronize scene & HUD quads,
    /// and render one frame into `output`. Samples `MatchSnapshot` once per frame.
    pub fn present(
        &mut self,
        at: Instant,
        output: &wgpu::TextureView,
    ) -> Result<Option<FrameStats>, PresentError> {
        self.advance_frame(at)?;

        let Some(gpu) = &self.gpu else {
            // Even headless without GPU attached, keep audio pumped when mounted.
            let snap = self.session.snapshot(at);
            if let Some(frame) = &snap.frame {
                let _retired = self.effects.retire_before(frame.game_time());
                project_audio_frame(&mut self.audio, frame, &self.terrain)?;
                self.audio.pump()?;
            }
            return Ok(None);
        };

        // Sample the match state ONCE for all presentation stages in this frame.
        let snap = self.session.snapshot(at);
        let phase = snap.phase;
        if snap.frame.is_none() && snap.authority.seek.is_some() {
            return Ok(None);
        }

        // Auto-frame the camera on the first visible hero when a recorded timeline starts.
        if !self.initial_camera_framed
            && snap.authority.seek.is_some()
            && let Some(frame) = &snap.frame
            && let Some(pos) = snap
                .viewpoint
                .focus
                .and_then(|s| frame.hero(s))
                .or_else(|| frame.players().iter().find_map(|p| frame.hero(p.slot)))
                .map(|h| h.observation().pos)
        {
            self.camera.center_on(at, pos);
            self.initial_camera_framed = true;
        }

        let (cut, game_micros, hero_pos) = match &snap.frame {
            Some(frame) => {
                let _retired = self.effects.retire_before(frame.game_time());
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

        // Trigger a clean rebuild if a newly visible unit template became ready in the pack.
        if let (Some(frame), Some(scene)) = (&snap.frame, &self.scene) {
            let app = self.session.app();
            let has_new_template = frame.units().any(|u| {
                u.observation().template.is_some_and(|tpl| {
                    !scene.attempted_templates.contains(&tpl)
                        && tpl
                            .key()
                            .is_some_and(|k| app.appearance_by_name(k).is_some())
                })
            });
            if has_new_template {
                self.scene_dirty = true;
            }
        }

        // Rebuild GPU scene only on first draw, epoch change, or new pack/asset residency.
        // Viewport resize updates targets in place via `Presenter::resize`.
        let need_rebuild = self.scene_dirty
            || self
                .scene
                .as_ref()
                .is_none_or(|s| s.epoch != cut.epoch || s.size != gpu.size);
        if need_rebuild {
            self.scene = Some(rebuild_gpu_scene(
                gpu,
                &mut self.hydrated,
                &mut self.ui,
                &self.extra_pages,
                self.session.app(),
                snap.frame.as_ref(),
                cut,
            )?);
            self.scene_rebuilds = self.scene_rebuilds.saturating_add(1);
            self.scene_dirty = false;
        }

        // Bind active UI document and refresh retained Panorama quads/masks/clips.
        let mut ui_ready = false;
        if phase == Phase::Selecting {
            if let Some((screen, surface)) = &mut self.ui.selection {
                screen
                    .bind(at, snap.lobby)
                    .map_err(|e| PresentError::Ui(format!("selection bind: {e:?}")))?;
                surface.refresh(screen.ui()).map_err(PresentError::Ui)?;
                ui_ready = true;
            }
        } else if snap.frame.is_some()
            && let Some((hud, surface)) = &mut self.ui.hud
        {
            bind_hud_snapshot(hud, self.session.app(), &snap)?;
            surface.refresh(hud.ui()).map_err(PresentError::Ui)?;
            ui_ready = true;
        }

        // Update audio emitter grants strictly from visible units, commit, and mix multi-block.
        if let Some(frame) = &snap.frame {
            project_audio_frame(&mut self.audio, frame, &self.terrain)?;
            self.audio.pump()?;
        }

        struct StagedUnit {
            entity: EntityId,
            key: InstanceKey,
            template: UnitTemplateId,
            bracket: [gemdota2_gpu_types::Transform; 2],
            instance: Instance,
        }

        let map_frame = {
            let app = self.session.app();
            app.pack()
                .zip(app.assets())
                .and_then(|(pack, assets)| ready_map_frame(pack, assets, app.descriptor()))
        };
        let sim_offset_q16 = map_frame.map_or([0, 0], gemdota2_assets::MapFrame::sim_offset_q16);

        let scene = self.scene.as_mut().expect("scene rebuilt above");
        let mut staged_units: Vec<StagedUnit> = Vec::new();
        if let Some(frame) = &snap.frame {
            let mut active_entities = BTreeSet::new();
            for unit in frame.units() {
                let obs = unit.observation();
                let Some(template) = obs.template else {
                    continue;
                };
                let Some(rig) = scene.rigs.get(&template) else {
                    continue;
                };
                active_entities.insert(obs.id);
                let pose = scene
                    .poses
                    .entry(obs.id)
                    .or_insert_with(|| ActorPose::new(template, rig));
                if pose.template != template {
                    *pose = ActorPose::new(template, rig);
                }
                pose.evaluate(rig, &unit, frame);
                pose.update_palette(rig);
                let z = actors::height_q16(self.terrain.height_at(obs.pos));
                let mut transform = GpuTransform::IDENTITY;
                transform.origin[2] = z;
                transform.scale = rig.scale;
                let instance = Instance {
                    from: transform,
                    to: transform,
                    radius: 256,
                    tint: [1.0; 4],
                };
                staged_units.push(StagedUnit {
                    entity: obs.id,
                    key: unit.key(),
                    template,
                    bracket: unit.bracket(),
                    instance,
                });
            }
            scene.poses.retain(|id, _| active_entities.contains(id));
        }

        let mut bodies: Vec<Body<'_>> = Vec::with_capacity(
            usize::from(scene.world_model.is_some())
                + scene.world_instances.len()
                + staged_units.len() * 2,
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
        for unit in &staged_units {
            let rig = &scene.rigs[&unit.template];
            let pose = &scene.poses[&unit.entity];
            bodies.push(Body {
                key: unit.key,
                part: 0,
                model: rig.model_id,
                bracket: unit.bracket,
                instance: unit.instance,
                palette: &pose.palette,
            });
            for (idx, (wearable, palette)) in rig
                .wearables
                .iter()
                .zip(&pose.wearable_palettes)
                .enumerate()
            {
                bodies.push(Body {
                    key: unit.key,
                    part: (idx + 1) as u32,
                    model: wearable.model_id,
                    bracket: unit.bracket,
                    instance: unit.instance,
                    palette,
                });
            }
        }
        bodies.sort_by_key(|body| (body.key, body.part));

        // Update live CPU-evaluated particles if any are active.
        if !scene.particle_pages.is_empty() {
            let (rows, draws) = self.particles.collect(game_micros, &scene.particle_pages);
            scene
                .renderer
                .set_particles(Epoch::new(cut.epoch), &rows, &draws)?;
        }

        let app = self.session.app();
        let fog_bounds_opt = map_frame.map(gemdota2_assets::MapFrame::fog_bounds_f32);
        let fog_patch = scene.fog.update(snap.frame.as_ref(), fog_bounds_opt);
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
        let lighting = app
            .pack()
            .zip(app.assets())
            .and_then(|(pack, assets)| ready_lighting(pack, assets, app.descriptor()));
        let camera = self
            .camera
            .camera(at, self.viewport, &self.terrain, hero_pos)
            .map_err(|e| PresentError::Ui(format!("camera: {e:?}")))?;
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
}

fn bind_hud_snapshot(
    hud: &mut MatchHud,
    app: &ClientApp<Session>,
    snap: &MatchSnapshot<'_>,
) -> Result<(), PresentError> {
    let quotes = app.quotes_for(snap);
    hud.bind(snap, quotes)
        .map(|_| ())
        .map_err(|e| PresentError::Ui(format!("hud bind: {e:?}")))
}

fn project_audio_frame(
    audio: &mut AudioStage,
    frame: &WorldFrame<'_>,
    terrain: &TerrainGrid,
) -> Result<(), PresentError> {
    let Some(track) = &mut audio.soundtrack else {
        return Ok(());
    };
    let mut grant = AudioView {
        listener: audio.listener,
        ..AudioView::default()
    };
    for unit in frame.units() {
        let obs = unit.observation();
        let z = terrain.height_at(obs.pos);
        let pos = [obs.pos.x, obs.pos.y, z].map(|v| ((i64::from(v.raw) * 1000) >> 16) as i32);
        grant.emitters.insert(
            Soundtrack::emitter(obs.id, 0),
            Emitter {
                point: Point(pos),
                ..Emitter::default()
            },
        );
    }
    track
        .project(grant)
        .map_err(|e| PresentError::Audio(format!("project: {e:?}")))
}

fn rebuild_gpu_scene(
    gpu: &GpuTarget,
    hydrated: &mut Hydrated,
    ui: &mut UiStage,
    extra_pages: &[OwnedPage],
    app: &ClientApp<Session>,
    frame: Option<&WorldFrame<'_>>,
    cut: FrameHeader,
) -> Result<GpuScene, PresentError> {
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
    let has_overlay = ui.hud.is_some() || ui.selection.is_some();
    let glyph_bytes = if has_overlay {
        vec![0u8; (GLYPH_ATLAS_SIDE * GLYPH_ATLAS_SIDE) as usize]
    } else {
        Vec::new()
    };
    let glyph_atlas = Page {
        size: [GLYPH_ATLAS_SIDE; 2],
        display: [GLYPH_ATLAS_SIDE; 2],
        layers: 1,
        mips: 1,
        format: wgpu::TextureFormat::R8Unorm,
        data: &glyph_bytes,
    };
    let extra: Vec<Page<'_>> = extra_pages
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

    let mut new_hud_texture_regions: Option<Vec<Option<PaintRegion>>> = None;
    let mut new_hud_regions: Option<BTreeMap<String, PaintRegion>> = None;
    let mut attempted_templates = BTreeSet::new();

    let (renderer, projection, world_model, world_instances, rigs, particle_pages) =
        if let (Some(pack), Some(assets)) = (app.pack(), app.assets()) {
            let desc = app.descriptor();
            if let Some((hud, _)) = &mut ui.hud {
                let list = hud.ui().draw_list();
                collect_stock_image_links(
                    pack,
                    assets,
                    &list,
                    &mut hydrated.hud_image_links,
                    Some(hud),
                );
            }
            let mut upload = Upload::new(pack, assets, 768 << 20);
            if let Some(flow) = ready_water_flow(pack, assets, desc) {
                upload = upload.with_water_flow(flow);
            }
            let reserved_headroom = 72;
            let actor_budget = 84;
            let rigs = if let Some(frame) = frame {
                for u in frame.units() {
                    if let Some(tpl) = u.observation().template {
                        attempted_templates.insert(tpl);
                    }
                }
                actors::build_actor_rigs(&mut upload, app, frame, actor_budget)
            } else {
                BTreeMap::new()
            };

            let world_budget =
                Upload::max_draws().saturating_sub(upload.bucket_count() + reserved_headroom);
            let (world_model, world_instances) = if let Some(world) =
                ready_world(pack, assets, desc)
            {
                let uploaded =
                    upload.world_scene(world, world_budget, gpu.device.limits().max_buffer_size)?;
                (uploaded.static_model, uploaded.instances)
            } else {
                (None, Vec::new())
            };

            if !hydrated.hud_texture_links.is_empty() {
                new_hud_texture_regions = Some(bind_hud_texture_regions(
                    &mut upload,
                    &hydrated.hud_texture_links,
                ));
            }
            if !hydrated.hud_image_links.is_empty() {
                new_hud_regions = Some(bind_hud_regions(&mut upload, &hydrated.hud_image_links));
            }
            let particle_pages =
                bind_particle_pages(&mut upload, pack, assets, &hydrated.particle_textures);

            let overlay_atlas = has_overlay.then_some((glyph_atlas, DEFAULT_OVERLAY_CAPACITY));
            let (renderer, projection) =
                upload.scene_with_overlay(cut, fog_size, overlay_atlas, &extra, |scene| {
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
                rigs,
                particle_pages,
            )
        } else {
            let mut overlay_pages = Vec::new();
            let overlay = has_overlay.then(|| {
                overlay_pages.push(glyph_atlas);
                overlay_pages.extend_from_slice(&extra);
                Overlay {
                    pages: &overlay_pages,
                    capacity: DEFAULT_OVERLAY_CAPACITY,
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

    if let Some((hud, surface)) = &mut ui.hud {
        if let Some(tex_regions) = new_hud_texture_regions {
            surface.texture_regions = tex_regions;
        }
        if let Some(regions) = new_hud_regions {
            surface.regions.extend(regions);
        }
        surface.invalidate(hud.ui()).map_err(PresentError::Ui)?;
    }
    if let Some((screen, surface)) = &mut ui.selection {
        surface.invalidate(screen.ui()).map_err(PresentError::Ui)?;
    }
    Ok(GpuScene {
        epoch: cut.epoch,
        size: gpu.size,
        renderer,
        projection,
        world_model,
        world_instances,
        rigs,
        poses: BTreeMap::new(),
        attempted_templates,
        particle_pages,
        has_overlay,
        fog: fog_grid,
    })
}

fn observe_tick(
    audio: &mut AudioStage,
    effects: &mut EffectStream,
    particles: &mut ParticleStage,
    terrain: &TerrainGrid,
    ctx: &TickContext<'_>,
) {
    if let Some(game_time) = ctx.game_time() {
        let _retired = effects.retire_before(game_time);
    }
    if audio.soundtrack.is_some() {
        let game_tick = ctx.game_tick().unwrap_or(0);
        if audio
            .reproject_if_needed(
                ctx.epoch(),
                ctx.perspective(),
                audio.seat,
                ctx.match_id(),
                game_tick,
            )
            .is_ok()
            && let (Some(view), Some(track)) = (ctx.view(), &mut audio.soundtrack)
        {
            let mut grant = AudioView {
                listener: audio.listener,
                ..AudioView::default()
            };
            for unit in &view.units {
                let z = terrain.height_at(unit.pos);
                let pos =
                    [unit.pos.x, unit.pos.y, z].map(|v| ((i64::from(v.raw) * 1000) >> 16) as i32);
                grant.emitters.insert(
                    Soundtrack::emitter(unit.id, 0),
                    Emitter {
                        point: Point(pos),
                        ..Emitter::default()
                    },
                );
            }
            if track.project(grant).is_ok() {
                let (_, _, audience) =
                    audio_identity(ctx.perspective(), audio.seat, ctx.match_id());
                if track
                    .commits(ctx, audience, 0, |pos| Some(terrain.height_at(pos)))
                    .is_err()
                {
                    // Ignore per-tick audio commit saturation rather than halting sim ingest.
                }
            }
        }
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
    let rigs = &mut scene.rigs;
    let poses = &mut scene.poses;
    for unit in frame.units() {
        let obs = unit.observation();
        let Some(template) = obs.template else {
            continue;
        };
        let Some(rig) = rigs.get_mut(&template) else {
            continue;
        };
        let pose_entry = poses
            .entry(obs.id)
            .or_insert_with(|| ActorPose::new(template, rig));
        if pose_entry.template != template {
            *pose_entry = ActorPose::new(template, rig);
        }
        let local_pose = pose_entry.evaluate(rig, &unit, frame);
        if let Some(mesh) = &mut rig.pick_mesh {
            let z: Fixed = terrain.height_at(obs.pos);
            if picker.consider(obs.id, mesh, local_pose, z, 0).is_err() {
                // Skip unit if its posed pick mesh cannot be sampled on this frame.
            }
        }
    }
}

/// Helper to read a `Pack` + `Descriptor` into a `Presenter` from an already-decoded shard source.
pub fn feed_all_shards(
    presenter: &mut Presenter,
    at: Instant,
    pack: Arc<Pack>,
    descriptor: Option<Descriptor>,
    mut load_shard: impl FnMut(&Pack, Request) -> Result<Completion, gemdota2_assets::Error>,
) -> Result<AssetEpoch, PresentError> {
    let epoch = presenter.mount_pack(at, pack.clone(), descriptor)?;
    let requests: Vec<Request> = pack.requests(epoch).collect();
    for request in requests {
        match load_shard(&pack, request) {
            Ok(completion) => presenter.on_pack_ready(at, completion)?,
            Err(_) => presenter.on_pack_failed(at, request, false)?,
        }
    }
    Ok(epoch)
}
