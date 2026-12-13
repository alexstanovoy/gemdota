//! Platform-independent match & replay presentation coordinator shared by
//! `gemdota2_native` and `gemdota2_web`. Owns zero OS window, socket, clock,
//! or audio device dependencies; hosts supply timestamps, transport bytes,
//! surface targets, and device output readers.
mod actors;
pub mod view;

use actors::{ActorEntry, DEFAULT_OVERLAY_CAPACITY, GLYPH_ATLAS_SIDE, UiStage, UiSurface};
use bota_proto::{ClientMsg, Fixed, ServerMsg, SlotId, Team, UnitTemplateId, Vec2};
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
use gemdota2_render::{
    Batching, Body, Config, Delta, Epoch, FrameStats, GameMicros, Instance, Overlay, Page, PageId,
    Projection, Renderer, Scene, Transform as GpuTransform, Upload,
};
use gemdota2_ui::{Pointer, PointerEvent};
use std::{collections::BTreeMap, sync::Arc};

const EDGE_PAN_MARGIN_PX: u32 = 24;
const SPEED_STEPS: [Speed; 6] = [
    Speed::Quarter,
    Speed::Half,
    Speed::Normal,
    Speed::Double,
    Speed::Four,
    Speed::Eight,
];

#[derive(Debug)]
pub enum PresentError {
    Wire(WireError),
    Replay(ReplayError),
    App(AppError<Fault>),
    World(WorldError),
    Render(gemdota2_render::Error),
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
    actors: BTreeMap<UnitTemplateId, ActorEntry>,
    has_overlay: bool,
    fog_initialized: bool,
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
    scene_reader: SceneReader,
    audio: AudioStage,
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
    scene_dirty: bool,
    last_audio_at: Option<Instant>,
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
            scene_reader: SceneReader::default(),
            audio: AudioStage::silent(),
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
            scene_dirty: true,
            last_audio_at: Some(at),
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
        let terrain = &self.terrain;
        wire.frame_with(frame, |ctx| {
            observe_tick(audio, terrain, &ctx);
        })?;
        Ok(())
    }

    pub fn on_server_msg(&mut self, msg: ServerMsg) -> Result<(), PresentError> {
        let SessionMode::Live(wire) = &mut self.session else {
            return Ok(());
        };
        let audio = &mut self.audio;
        let terrain = &self.terrain;
        wire.receive_with(msg, |ctx| {
            observe_tick(audio, terrain, &ctx);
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
        let terrain = &self.terrain;
        feed.control(at, control, |ctx| {
            observe_tick(audio, terrain, &ctx);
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
        let terrain = &self.terrain;
        feed.set_perspective(at, perspective, |ctx| {
            observe_tick(audio, terrain, &ctx);
        })?;
        self.effects.clear();
        self.scene_reader.invalidate();
        self.scene_dirty = true;
        Ok(())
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
        // Directional arrow camera pan (works in both Live and Replay).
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

        if matches!(self.session, SessionMode::Replay(_)) {
            if down {
                self.handle_replay_key(at, key_name, ctrl)?;
            }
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

    fn handle_replay_key(
        &mut self,
        at: Instant,
        key: &str,
        ctrl: bool,
    ) -> Result<(), PresentError> {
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
            "LEFT" | "LEFTARROW" if ctrl => {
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
            "RIGHT" | "RIGHTARROW" if ctrl => {
                if let SessionMode::Replay(feed) = &self.session
                    && let Ok(frame) = feed.sample(at)
                {
                    let step = u32::from(frame.rate().hz()) * 5;
                    let target = frame.header().tick.saturating_add(step);
                    self.replay_control(at, Control::Seek(Tick::from_record(target)))?;
                }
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
        if matches!(gesture, Gesture::Move) {
            self.camera
                .set_edge_pan(at, self.cursor, self.viewport, EDGE_PAN_MARGIN_PX);
        }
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
                        Ok((hover, route)) => Some((hover, route)),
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
            SessionMode::Replay(_) => None,
        };
        if let Some((hover, KeyRoute::Issue(input))) = outcome {
            self.input(input)?;
            return Ok(hover);
        }
        Ok(outcome.and_then(|(hover, _)| hover))
    }

    /// Advance replay/audio, synchronize scene & HUD quads, and render one frame into `output`.
    pub fn present(
        &mut self,
        at: Instant,
        output: &wgpu::TextureView,
    ) -> Result<Option<FrameStats>, PresentError> {
        if let SessionMode::Replay(feed) = &mut self.session {
            let audio = &mut self.audio;
            let terrain = &self.terrain;
            feed.advance(at, |ctx| {
                observe_tick(audio, terrain, &ctx);
            })?;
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
        let (cut, game_micros, has_frame, hero_pos, night_flag) = match &self.session {
            SessionMode::Live(wire) => match wire.app().sample(at) {
                Ok(frame) => {
                    let seat = wire.app().lobby().slot;
                    let hero = seat.and_then(|s| frame.hero(s).map(|h| h.observation().pos));
                    (
                        frame.header(),
                        frame.game_time().micros(),
                        true,
                        hero,
                        frame.night(),
                    )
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
                    false,
                ),
            },
            SessionMode::Replay(feed) => match feed.sample(at) {
                Ok(frame) => {
                    let hero = self
                        .replay_focus_seat
                        .and_then(|s| frame.hero(s).map(|h| h.observation().pos));
                    (
                        frame.header(),
                        frame.game_time().micros(),
                        true,
                        hero,
                        frame.night(),
                    )
                }
                Err(_) => return Ok(None),
            },
        };
        let _ = night_flag;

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

        let scene = self.scene.as_mut().expect("scene rebuilt above");
        let mut bodies = Vec::new();
        let mut palettes = Vec::new();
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
                    palettes.push((
                        unit.key(),
                        actor.model_id,
                        unit.bracket(),
                        Instance {
                            from: transform,
                            to: transform,
                            radius: 256,
                            tint: [1.0; 4],
                        },
                        actor.palette.clone(),
                    ));
                }
            }
        }
        palettes.sort_by_key(|(key, ..)| *key);
        for (key, model, bracket, instance, palette) in &palettes {
            bodies.push(Body {
                key: *key,
                part: 0,
                model: *model,
                bracket: *bracket,
                instance: *instance,
                palette,
            });
        }

        let mut deltas = Vec::new();
        let initial_fog = (!scene.fog_initialized).then_some(Delta::Fog {
            origin: [0, 0],
            size: [1, 1],
            visibility: &[255],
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
        let extra = initial_fog
            .into_iter()
            .chain(ui_pub.into_iter().flat_map(|p| p.changes()));
        let renderer = &mut scene.renderer;
        let sample = scene
            .projection
            .publish_with(cut, &bodies, extra, &mut deltas, |batch| {
                renderer.apply(batch)
            })?;
        scene.fog_initialized = true;

        let camera = self
            .camera
            .camera(at, self.viewport, &self.terrain, hero_pos)
            .map_err(|e| PresentError::Ui(format!("camera: {e:?}")))?;
        let render_view = match &self.session {
            SessionMode::Live(wire) => {
                let f = wire.app().sample(at).ok();
                view::camera_view(&camera, f.as_ref(), sample)
            }
            SessionMode::Replay(feed) => {
                let f = feed.sample(at).ok();
                view::camera_view(&camera, f.as_ref(), sample)
            }
        };
        let stats = scene
            .renderer
            .draw_at(render_view, GameMicros::new(game_micros), output)?;
        Ok(Some(stats))
    }

    fn rebuild_scene(&mut self, at: Instant, cut: FrameHeader) -> Result<(), PresentError> {
        let Some(gpu) = &self.gpu else {
            return Ok(());
        };
        let config = Config {
            size: gpu.size,
            format: gpu.format,
            shadow_size: 1024,
            batching: gpu.batching,
            timestamps: false,
            max_bytes: 512 << 20,
        };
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
        // Build resident actor pools when a pack and frame are available.
        let built = match &self.session {
            SessionMode::Live(wire)
                if wire.app().pack().is_some()
                    && wire.app().assets().is_some()
                    && wire.app().sample(at).is_ok() =>
            {
                let pack = wire.app().pack().expect("checked");
                let assets = wire.app().assets().expect("checked");
                let frame = wire.app().sample(at).expect("checked");
                let mut upload = Upload::new(pack, assets, 256 << 20);
                let actors = actors::build_actors(&mut upload, wire.app(), &frame);
                let base_pages = upload.page_count();
                let overlay = has_overlay.then(|| Overlay {
                    atlas: PageId::new(base_pages + extra.len() as u32 - 1),
                    capacity: DEFAULT_OVERLAY_CAPACITY,
                });
                let (renderer, projection) =
                    upload.scene_with_overlay(cut, [1, 1], &extra, overlay, |scene| {
                        Ok::<_, gemdota2_render::Error>((
                            Renderer::new(&gpu.device, &gpu.queue, config, scene)?,
                            Projection::new(scene, &gpu.device.limits())?,
                        ))
                    })?;
                (renderer, projection, actors)
            }
            _ => {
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
                    fog_size: [1, 1],
                    overlay,
                };
                let renderer = Renderer::new(&gpu.device, &gpu.queue, config, &scene)?;
                let projection = Projection::new(&scene, &gpu.device.limits())?;
                (renderer, projection, BTreeMap::new())
            }
        };
        let (renderer, projection, actors) = built;
        if let Some((hud, surface)) = &mut self.ui.hud {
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
            actors,
            has_overlay,
            fog_initialized: false,
        });
        Ok(())
    }
}

fn observe_tick(audio: &mut AudioStage, terrain: &TerrainGrid, ctx: &TickContext<'_>) {
    if let Some(track) = &mut audio.soundtrack {
        let _ = track.commits(ctx, AudioAudience::Player(0), 0, |pos| {
            Some(terrain.height_at(pos))
        });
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
