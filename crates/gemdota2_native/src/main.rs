include!("../../../tools/product_guard.rs");

use dotaoss_client::{DEFAULT_IO_TIMEOUT, Link, Net, Redial, Transport};
use gemdota2_assets::Priority;
use gemdota2_native::{
    NativeDevice,
    loader::{NativePackLoader, ShardResult},
};
use gemdota2_present::api::{
    AllyClick, Batching, Clock, Gesture, HeroId, HostCommand, HostEvent, HostTime, Input,
    Instant as EngineInstant, LocalRecording, Match, MenuCapabilities, Modifiers, PRODUCT_SAFE,
    Perspective, Pointer, Presenter, RecordingCompatibility, Role,
    gpu::{self, SurfaceState},
    inspect_recording_preamble, present_mode_from_wgpu, present_mode_to_wgpu, resolve_hero_name,
};
use std::{
    fs::{self, File},
    io::{self, Read},
    path::{Path, PathBuf},
    sync::Arc,
    time::Instant,
};
use winit::{
    application::ApplicationHandler,
    dpi::PhysicalSize,
    event::{ElementState, MouseButton, MouseScrollDelta, WindowEvent},
    event_loop::{ActiveEventLoop, EventLoop},
    keyboard::{ModifiersState, PhysicalKey},
    window::{Fullscreen, Window, WindowId},
};

const INITIAL_SIZE: [u32; 2] = [1280, 720];
const MAX_SCANNED_RECORDINGS: usize = 64;
const MAX_RECORDING_BYTES: u64 = 256 << 20;

#[expect(clippy::disallowed_methods, reason = "native monotonic clock port")]
fn stamp(origin: Instant) -> HostTime {
    HostTime::measured(origin.elapsed())
}

fn engine_now(origin: Instant, clock: &mut Clock<HostTime>) -> EngineInstant {
    *clock.port_mut() = stamp(origin);
    clock.now().expect("monotonic host clock")
}

enum Launch {
    Probe {
        address: String,
        name: String,
    },
    Live {
        address: String,
        name: String,
        keymap: Option<String>,
        pack: Option<String>,
        recordings_dir: Option<PathBuf>,
        local_server: Option<String>,
        windowed: bool,
    },
    Recording {
        path: String,
        perspective: Perspective,
        keymap: Option<String>,
        pack: Option<String>,
        recordings_dir: Option<PathBuf>,
        server: Option<String>,
        local_server: Option<String>,
        windowed: bool,
    },
    Demo {
        hero: Option<String>,
        keymap: Option<String>,
        pack: Option<String>,
        recordings_dir: Option<PathBuf>,
        server: Option<String>,
        local_server: Option<String>,
        windowed: bool,
    },
    Menu {
        keymap: Option<String>,
        pack: Option<String>,
        recordings_dir: Option<PathBuf>,
        server: Option<String>,
        local_server: Option<String>,
        windowed: bool,
    },
}

const USAGE: &str = "usage: gemdota2_native [--probe] ADDRESS NAME [--pack DIR] [--keymap TEMPLATE] [--replays-dir DIR] [--server ADDR] [--local-server ADDR] [--windowed|--fullscreen] | --demo [--hero NAME] [--pack DIR] [--keymap TEMPLATE] [--windowed|--fullscreen] | --replay FILE [--pack DIR] [--keymap TEMPLATE] [--perspective radiant|dire|spectator] [--windowed|--fullscreen] | --pack DIR [--keymap TEMPLATE] [--replays-dir DIR] [--server ADDR] [--local-server ADDR] [--windowed|--fullscreen]";

fn parse_args() -> io::Result<Launch> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut i = 0;
    let mut probe = false;
    let mut demo = false;
    let mut hero: Option<String> = None;
    let mut windowed = false;
    let mut recording: Option<String> = None;
    let mut pack: Option<String> = None;
    let mut recordings_dir: Option<PathBuf> = None;
    let mut server: Option<String> = None;
    let mut local_server: Option<String> = None;
    let mut perspective = Perspective::Spectator;
    let mut keymap: Option<String> = None;
    let mut positional: Vec<String> = Vec::new();
    while i < args.len() {
        match args[i].as_str() {
            "--probe" => {
                probe = true;
                i += 1;
            }
            "--demo" => {
                demo = true;
                i += 1;
            }
            "--hero" if i + 1 < args.len() => {
                hero = Some(args[i + 1].clone());
                i += 2;
            }
            "--windowed" => {
                windowed = true;
                i += 1;
            }
            "--fullscreen" => {
                windowed = false;
                i += 1;
            }
            "--replay" if i + 1 < args.len() => {
                recording = Some(args[i + 1].clone());
                i += 2;
            }
            "--replays-dir" if i + 1 < args.len() => {
                recordings_dir = Some(PathBuf::from(&args[i + 1]));
                i += 2;
            }
            "--server" if i + 1 < args.len() => {
                server = Some(args[i + 1].clone());
                i += 2;
            }
            "--local-server" if i + 1 < args.len() => {
                local_server = Some(args[i + 1].clone());
                i += 2;
            }
            "--pack" if i + 1 < args.len() => {
                pack = Some(args[i + 1].clone());
                i += 2;
            }
            "--perspective" if i + 1 < args.len() => {
                perspective = args[i + 1].parse().map_err(io::Error::other)?;
                i += 2;
            }
            "--keymap" if i + 1 < args.len() => {
                keymap = Some(args[i + 1].clone());
                i += 2;
            }
            other if other.starts_with("--") => return Err(io::Error::other(USAGE)),
            _ => {
                positional.push(args[i].clone());
                i += 1;
            }
        }
    }
    if demo {
        if probe || recording.is_some() || !positional.is_empty() {
            return Err(io::Error::other(USAGE));
        }
        return Ok(Launch::Demo {
            hero,
            keymap,
            pack,
            recordings_dir,
            server,
            local_server,
            windowed,
        });
    }
    if hero.is_some() {
        return Err(io::Error::other(USAGE));
    }
    if let Some(path) = recording {
        if probe || !positional.is_empty() {
            return Err(io::Error::other(USAGE));
        }
        return Ok(Launch::Recording {
            path,
            perspective,
            keymap,
            pack,
            recordings_dir,
            server,
            local_server,
            windowed,
        });
    }
    if positional.is_empty() && !probe && pack.is_some() {
        return Ok(Launch::Menu {
            keymap,
            pack,
            recordings_dir,
            server,
            local_server,
            windowed,
        });
    }
    if positional.len() != 2 {
        return Err(io::Error::other(USAGE));
    }
    let address = positional.remove(0);
    let name = positional.remove(0);
    if probe {
        if keymap.is_some()
            || pack.is_some()
            || recordings_dir.is_some()
            || server.is_some()
            || local_server.is_some()
        {
            return Err(io::Error::other(USAGE));
        }
        return Ok(Launch::Probe { address, name });
    }
    Ok(Launch::Live {
        address,
        name,
        keymap,
        pack,
        recordings_dir,
        local_server,
        windowed,
    })
}

fn scan_recordings_dir(dir: &Path) -> Vec<LocalRecording> {
    let entries = match fs::read_dir(dir) {
        Ok(rd) => rd,
        Err(err) => {
            tracing::warn!(dir = %dir.display(), error = %err, "scan recordings dir failed");
            return Vec::new();
        }
    };
    let mut paths: Vec<(std::time::SystemTime, PathBuf)> = entries
        .filter_map(|e| e.ok().map(|entry| entry.path()))
        .filter(|p| {
            p.is_file()
                && p.extension()
                    .and_then(|ext| ext.to_str())
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("drp"))
        })
        .map(|p| {
            let mtime = fs::metadata(&p)
                .and_then(|m| m.modified())
                .unwrap_or(std::time::UNIX_EPOCH);
            (mtime, p)
        })
        .collect();
    paths.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    paths.truncate(MAX_SCANNED_RECORDINGS);
    let mut out = Vec::with_capacity(paths.len());
    for (_, path) in paths {
        let label = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("recording.drp")
            .to_owned();
        let mut head = [0_u8; 40];
        let compat = match File::open(&path).and_then(|mut f| f.read_exact(&mut head)) {
            Ok(()) => inspect_recording_preamble(&head),
            Err(_) => RecordingCompatibility::InvalidHeader,
        };
        let (compatible, status_note) = match compat {
            RecordingCompatibility::Compatible => (true, None),
            RecordingCompatibility::DifferentBuild => {
                (false, Some("Recorded with a different build".to_owned()))
            }
            RecordingCompatibility::InvalidHeader => {
                (false, Some("Invalid recording header".to_owned()))
            }
        };
        out.push(LocalRecording {
            label,
            path: path.to_string_lossy().into_owned(),
            players: 0,
            capacity: 10,
            compatible,
            status_note,
        });
    }
    out
}

fn run_probe(origin: Instant, address: &str, name: String) -> io::Result<()> {
    let mut link = Link::connect(address, DEFAULT_IO_TIMEOUT)?.with_redial(Redial::OFF);
    let mut clock = Clock::new(stamp(origin));
    let mut session = Match::network();
    let error = |cause| io::Error::other(format!("lobby connection failed: {cause:?}"));
    let at = engine_now(origin, &mut clock);
    session
        .input(
            at,
            Input::Connect {
                name,
                role: Role::Player,
            },
        )
        .map_err(error)?;
    session.send_all(|msg| link.send(msg))?;
    for _ in 0..dotaoss_client::MAX_MESSAGES_BEFORE_MATCH_START {
        let message = link
            .recv()?
            .ok_or_else(|| io::Error::other("server closed before lobby"))?;
        let at = engine_now(origin, &mut clock);
        session.receive_msg(at, message, |_| {}).map_err(error)?;
        session.send_all(|msg| link.send(msg))?;
        let lobby = session.app().lobby();
        if !lobby.seats.is_empty() {
            println!(
                "DotaOSS {:?} seated at {:?} of {}",
                session.app().phase(),
                lobby.slot,
                lobby.seats.len()
            );
            return Ok(());
        }
    }
    Err(io::Error::other("lobby message limit exceeded"))
}

struct WindowHost {
    origin: Instant,
    clock: Clock<HostTime>,
    presenter: Presenter,
    net: Option<Net>,
    audio: Option<NativeDevice>,
    window: Option<Arc<Window>>,
    surface: Option<SurfaceState<'static>>,
    modifiers: ModifiersState,
    cursor: [u32; 2],
    pack_dir: Option<String>,
    pack_loader: Option<NativePackLoader>,
    has_presented_ready: bool,
    recordings_dir: Option<PathBuf>,
    local_server: Option<String>,
    fullscreen: bool,
}

impl WindowHost {
    fn now(&mut self) -> EngineInstant {
        engine_now(self.origin, &mut self.clock)
    }

    fn sync_net(&mut self) {
        let (messages, closed, mismatch) = match &mut self.net {
            Some(net) => {
                let messages = net.poll();
                let closed = net.is_closed();
                let mismatch = closed.then(|| net.build_mismatch()).flatten();
                (messages, closed, mismatch)
            }
            None => return,
        };
        let mut disconnect = false;
        for msg in messages {
            let at = self.now();
            if let Err(err) = self.presenter.on_server_msg(at, msg) {
                tracing::error!(error = %err, "server message error");
                disconnect = true;
                break;
            }
        }
        if disconnect {
            self.net = None;
            return;
        }
        if closed {
            self.net = None;
            let reason = mismatch.map_or_else(
                || Some("Connection closed by server".to_owned()),
                |err| Some(format!("Server build mismatch: {err}")),
            );
            self.presenter.on_transport_closed(reason);
            return;
        }
        self.flush_net();
    }

    fn pump_pack_loader(&mut self) {
        let Some(loader) = &mut self.pack_loader else {
            return;
        };
        let completed = loader.drain();
        let any_completed = !completed.is_empty();
        for item in completed {
            let at = engine_now(self.origin, &mut self.clock);
            match item {
                ShardResult::Ready(completion) => {
                    if let Err(err) = self.presenter.on_pack_ready(at, completion) {
                        tracing::warn!(error = %err, "pack shard completion error");
                    }
                }
                ShardResult::Failed { request, rejected } => {
                    if let Err(err) = self.presenter.on_pack_failed(at, request, rejected) {
                        tracing::warn!(error = %err, "pack shard failure error");
                    }
                }
            }
        }
        if any_completed || !self.has_presented_ready {
            let at = engine_now(self.origin, &mut self.clock);
            self.presenter.hydrate_pack(at);
        }
        let reqs = self.presenter.desired_shard_requests();
        if !reqs.is_empty()
            && let Some(loader) = &mut self.pack_loader
        {
            loader.submit(Priority::Blocking, &reqs);
        }
    }

    fn flush_net(&mut self) {
        if let Some(net) = &mut self.net
            && let Err(err) = self.presenter.send_all(|msg| net.send(msg))
        {
            tracing::warn!(error = %err, "network send error");
        }
    }

    fn connect_to_server(&mut self, address: &str, name: String, role: Role) {
        self.net = None;
        let at = self.now();
        match Net::connect_with(address, Redial::OFF) {
            Ok(net) => {
                self.net = Some(net);
                if self.presenter.phase() != gemdota2_present::api::Phase::Connecting {
                    if self.presenter.phase() != gemdota2_present::api::Phase::Offline {
                        self.presenter.reset_network(at);
                    }
                    if let Err(err) = self.presenter.input(at, Input::Connect { name, role }) {
                        tracing::error!(address, error = %err, "connect error");
                        self.net = None;
                        self.presenter.reset_network(at);
                        self.presenter
                            .report_connection_error(format!("connect to {address} failed: {err}"));
                        return;
                    }
                }
                self.flush_net();
            }
            Err(err) => {
                tracing::error!(address, error = %err, "connect failed");
                self.presenter.reset_network(at);
                self.presenter
                    .report_connection_error(format!("connect to {address} failed: {err}"));
            }
        }
    }

    fn disconnect_from_server(&mut self) {
        self.flush_net();
        self.net = None;
        let at = self.now();
        if self.presenter.phase() != gemdota2_present::api::Phase::Offline {
            self.presenter.reset_network(at);
        }
    }

    fn refresh_recordings(&mut self) {
        let scan_dir = self.recordings_dir.clone().or_else(|| {
            let fallback = PathBuf::from("replays");
            fallback.is_dir().then_some(fallback)
        });
        if let Some(dir) = scan_dir {
            self.presenter
                .set_local_recordings(scan_recordings_dir(&dir));
        }
    }

    fn open_recording_file(&mut self, path: &str, perspective: Perspective) {
        let meta = match fs::metadata(path) {
            Ok(m) => m,
            Err(err) => {
                tracing::warn!(path, error = %err, "open recording metadata failed");
                self.presenter
                    .report_connection_error(format!("cannot read {path}: {err}"));
                return;
            }
        };
        if meta.len() > MAX_RECORDING_BYTES {
            self.presenter.report_connection_error(format!(
                "recording {path} exceeds {} MiB limit",
                MAX_RECORDING_BYTES >> 20
            ));
            return;
        }
        let bytes = match fs::read(path) {
            Ok(b) => b,
            Err(err) => {
                tracing::warn!(path, error = %err, "read recording failed");
                self.presenter
                    .report_connection_error(format!("cannot read {path}: {err}"));
                return;
            }
        };
        let at = self.now();
        if let Err(err) = self.presenter.open_recording(at, bytes, perspective) {
            tracing::error!(path, error = %err, "open recording failed");
            return;
        }
        self.net = None;
        if let Some(dir) = self.pack_dir.clone() {
            match mount_pack_dir(&mut self.presenter, &dir, at) {
                Ok(loader) => {
                    self.pack_loader = Some(loader);
                    self.has_presented_ready = false;
                }
                Err(err) => {
                    tracing::warn!(dir, error = %err, "remount pack after opening recording failed")
                }
            }
        }
    }

    fn process_host_commands(&mut self, event_loop: &ActiveEventLoop) {
        let cmds = self.presenter.drain_host_commands();
        for cmd in cmds {
            match cmd {
                HostCommand::SetPresentMode(mode) => {
                    if let Some(surface) = &mut self.surface {
                        let applied = surface.set_present_mode(present_mode_to_wgpu(mode));
                        if !applied {
                            tracing::warn!(?mode, "unsupported present mode");
                        }
                    }
                }
                HostCommand::SetFullscreen(on) => {
                    self.fullscreen = on;
                    if let Some(window) = &self.window {
                        window.set_fullscreen(on.then_some(Fullscreen::Borderless(None)));
                    }
                }
                HostCommand::Quit => {
                    let at = self.now();
                    if let Err(err) = self.presenter.input(at, Input::Leave) {
                        tracing::warn!(error = %err, "leave on quit failed");
                    }
                    self.flush_net();
                    event_loop.exit();
                }
                HostCommand::Connect {
                    address,
                    name,
                    role,
                } => self.connect_to_server(&address, name, role),
                HostCommand::Disconnect => self.disconnect_from_server(),
                HostCommand::RefreshRecordings => self.refresh_recordings(),
                HostCommand::OpenRecording { path, perspective } => {
                    self.open_recording_file(&path, perspective);
                }
            }
        }
    }
}

impl ApplicationHandler for WindowHost {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }
        let attrs = Window::default_attributes()
            .with_title("DotaOSS")
            .with_inner_size(PhysicalSize::new(INITIAL_SIZE[0], INITIAL_SIZE[1]))
            .with_fullscreen(self.fullscreen.then_some(Fullscreen::Borderless(None)));
        let window = Arc::new(event_loop.create_window(attrs).expect("create window"));
        let size = window.inner_size();
        let dims = [size.width.max(1), size.height.max(1)];
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
        let surface = instance
            .create_surface(window.clone())
            .expect("create wgpu surface");
        let ctx = pollster::block_on(gpu::request_for_surface(
            &instance,
            &surface,
            Some("gemdota2-native"),
        ))
        .expect("GPU device");
        let state = SurfaceState::new(surface, ctx, dims).expect("surface config");
        let supported_present_modes = state
            .supported_present_modes()
            .iter()
            .filter_map(|&m| present_mode_from_wgpu(m))
            .collect();
        self.presenter.set_menu_capabilities(MenuCapabilities {
            can_quit: true,
            can_open_local_recordings: true,
            local_server_address: self.local_server.clone(),
            supported_present_modes,
        });
        let scan_dir = self.recordings_dir.clone().or_else(|| {
            let fallback = PathBuf::from("replays");
            fallback.is_dir().then_some(fallback)
        });
        if let Some(dir) = scan_dir {
            self.presenter
                .set_local_recordings(scan_recordings_dir(&dir));
        }
        self.presenter
            .attach_gpu(
                state.device().clone(),
                state.queue().clone(),
                state.format(),
                dims,
                Batching::Indirect,
            )
            .expect("attach GPU surface");
        match NativeDevice::open(self.presenter.supervisor_mut()) {
            Ok(audio) => {
                if let Err(err) = audio.play() {
                    tracing::warn!(error = %err, "audio play error");
                }
                self.audio = Some(audio);
            }
            Err(err) => tracing::warn!(error = %err, "audio unavailable"),
        }
        self.presenter.set_display_fullscreen(self.fullscreen);
        self.window = Some(window.clone());
        self.surface = Some(state);
        self.flush_net();
        window.request_redraw();
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        match event {
            WindowEvent::CloseRequested => {
                let at = self.now();
                if let Err(err) = self.presenter.input(at, Input::Leave) {
                    tracing::warn!(error = %err, "leave error");
                }
                self.flush_net();
                event_loop.exit();
            }
            WindowEvent::Resized(size) => {
                let dims = [size.width.max(1), size.height.max(1)];
                if let Some(surface) = &mut self.surface {
                    surface.resize(dims);
                }
                let at = self.now();
                if let Err(err) = self
                    .presenter
                    .on_event(at, HostEvent::Resize { size: dims })
                {
                    tracing::warn!(error = %err, "resize error");
                }
            }
            WindowEvent::ModifiersChanged(mods) => self.modifiers = mods.state(),
            WindowEvent::CursorMoved { position, .. } => {
                self.cursor = [position.x.max(0.0) as u32, position.y.max(0.0) as u32];
                let at = self.now();
                if let Err(err) = self.presenter.on_event(
                    at,
                    HostEvent::Pointer {
                        source: Pointer::Mouse,
                        gesture: Gesture::Move,
                        pixel: self.cursor,
                        shift: self.modifiers.shift_key(),
                    },
                ) {
                    tracing::warn!(error = %err, "pointer move error");
                }
            }
            WindowEvent::CursorLeft { .. } => {
                let at = self.now();
                if let Err(err) = self.presenter.on_event(
                    at,
                    HostEvent::PointerLost {
                        source: Pointer::Mouse,
                    },
                ) {
                    tracing::warn!(error = %err, "pointer lost error");
                }
            }
            WindowEvent::MouseInput { state, button, .. } => {
                let gesture = match (button, state) {
                    (MouseButton::Left, ElementState::Pressed) => Some(Gesture::Down),
                    (MouseButton::Left, ElementState::Released) => Some(Gesture::Up),
                    (MouseButton::Right, ElementState::Pressed) => {
                        Some(Gesture::Context(AllyClick::Follow))
                    }
                    _ => None,
                };
                if let Some(gesture) = gesture {
                    let at = self.now();
                    if let Err(err) = self.presenter.on_event(
                        at,
                        HostEvent::Pointer {
                            source: Pointer::Mouse,
                            gesture,
                            pixel: self.cursor,
                            shift: self.modifiers.shift_key(),
                        },
                    ) {
                        tracing::warn!(error = %err, "pointer input error");
                    }
                    self.flush_net();
                    self.process_host_commands(event_loop);
                }
            }
            WindowEvent::MouseWheel { delta, .. } => {
                let steps = match delta {
                    MouseScrollDelta::LineDelta(_, y) => y.round() as i32,
                    MouseScrollDelta::PixelDelta(p) => (p.y / 32.0).round() as i32,
                };
                if steps != 0 {
                    let at = self.now();
                    if let Err(err) = self.presenter.on_event(at, HostEvent::Wheel { steps }) {
                        tracing::warn!(error = %err, "wheel error");
                    }
                }
            }
            WindowEvent::KeyboardInput { event, .. } => {
                if let PhysicalKey::Code(code) = event.physical_key {
                    let w3c_code = format!("{code:?}");
                    if event.state == ElementState::Pressed && !event.repeat && w3c_code == "F11" {
                        self.fullscreen = !self.fullscreen;
                        if let Some(window) = &self.window {
                            window.set_fullscreen(
                                self.fullscreen.then_some(Fullscreen::Borderless(None)),
                            );
                        }
                        self.presenter.set_display_fullscreen(self.fullscreen);
                        return;
                    }
                    let at = self.now();
                    if let Err(err) = self.presenter.on_event(
                        at,
                        HostEvent::Key {
                            code: &w3c_code,
                            modifiers: Modifiers {
                                alt: self.modifiers.alt_key(),
                                ctrl: self.modifiers.control_key(),
                                shift: self.modifiers.shift_key(),
                            },
                            down: event.state == ElementState::Pressed,
                            repeat: event.repeat,
                        },
                    ) {
                        tracing::warn!(error = %err, "key input error");
                    }
                    self.flush_net();
                    self.process_host_commands(event_loop);
                }
            }
            WindowEvent::RedrawRequested => {
                self.sync_net();
                self.process_host_commands(event_loop);
                self.pump_pack_loader();
                let can_present = self.has_presented_ready || self.presenter.is_screen_ready();
                if can_present && let Some(surface) = &self.surface {
                    let at = engine_now(self.origin, &mut self.clock);
                    match self.presenter.present_to_surface(at, surface) {
                        Ok(true) => self.has_presented_ready = true,
                        Ok(false) => {}
                        Err(err) => tracing::warn!(error = %err, "present error"),
                    }
                }
                if let Some(audio) = &mut self.audio
                    && let Err(err) = audio.recover(self.presenter.supervisor_mut())
                {
                    tracing::warn!(error = %err, "audio recover error");
                }
                if let Some(window) = &self.window {
                    window.request_redraw();
                }
            }
            _ => {}
        }
    }
}

fn mount_pack_dir(
    presenter: &mut Presenter,
    dir: &str,
    at: EngineInstant,
) -> io::Result<NativePackLoader> {
    let (mut loader, pack, desc) = NativePackLoader::open(dir)?;
    let epoch = presenter
        .mount_pack(at, pack, Some(desc))
        .map_err(|e| io::Error::other(format!("mount pack {dir}: {e}")))?;
    loader.bind_epoch(epoch);
    let initial_reqs = presenter.desired_shard_requests();
    loader.submit(Priority::Blocking, &initial_reqs);
    if let Some(census) = presenter.pack_census() {
        tracing::info!(
            workers = loader.worker_count(),
            queued = initial_reqs.len(),
            ready = census.ready,
            pending = census.pending,
            "pack mounted (off-thread worker pool)"
        );
    }
    Ok(loader)
}

#[expect(clippy::disallowed_methods, reason = "native process origin")]
fn main() -> io::Result<()> {
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info"));
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_target(true)
        .init();
    let origin = Instant::now();
    let launch = parse_args()?;
    let mut clock = Clock::new(stamp(origin));
    let start = engine_now(origin, &mut clock);
    let (presenter, net, pack_dir, pack_loader, recordings_dir, local_server, windowed) =
        match launch {
            Launch::Probe { address, name } => return run_probe(origin, &address, name),
            Launch::Live {
                address,
                name,
                keymap,
                pack,
                recordings_dir,
                local_server,
                windowed,
            } => {
                let net = Net::connect_with(&address, Redial::OFF)?;
                let mut session = Match::network();
                session
                    .input(
                        start,
                        Input::Connect {
                            name,
                            role: Role::Player,
                        },
                    )
                    .map_err(|e| io::Error::other(format!("connect failed: {e:?}")))?;
                let mut presenter = Presenter::new(session, start, INITIAL_SIZE);
                let pack_loader = match &pack {
                    Some(dir) => Some(mount_pack_dir(&mut presenter, dir, start)?),
                    None => None,
                };
                if let Some(template) = keymap {
                    presenter
                        .select_keymap(&template)
                        .map_err(|e| io::Error::other(format!("keymap selection failed: {e}")))?;
                }
                (
                    presenter,
                    Some(net),
                    pack,
                    pack_loader,
                    recordings_dir,
                    local_server,
                    windowed,
                )
            }
            Launch::Recording {
                path,
                perspective,
                keymap,
                pack,
                recordings_dir,
                server,
                local_server,
                windowed,
            } => {
                let bytes = std::fs::read(&path)?;
                let session = Match::recording(bytes, start, perspective)
                    .map_err(|e| io::Error::other(e.to_string()))?;
                let mut presenter = Presenter::new(session, start, INITIAL_SIZE);
                if let Some(addr) = server {
                    presenter.set_connect_target(addr, "Player".to_owned());
                }
                let pack_loader = match &pack {
                    Some(dir) => Some(mount_pack_dir(&mut presenter, dir, start)?),
                    None => None,
                };
                if let Some(template) = keymap {
                    presenter
                        .select_keymap(&template)
                        .map_err(|e| io::Error::other(format!("keymap selection failed: {e}")))?;
                }
                (
                    presenter,
                    None,
                    pack,
                    pack_loader,
                    recordings_dir,
                    local_server,
                    windowed,
                )
            }
            Launch::Demo {
                hero,
                keymap,
                pack,
                recordings_dir,
                server,
                local_server,
                windowed,
            } => {
                let hero_id = match hero.as_deref() {
                    Some(name) => resolve_hero_name(name)
                        .ok_or_else(|| io::Error::other(format!("unknown hero: {name}")))?,
                    None => HeroId(0),
                };
                let mut presenter = Presenter::new(Match::network(), start, INITIAL_SIZE);
                if let Some(addr) = server {
                    presenter.set_connect_target(addr, "Player".to_owned());
                }
                let mut pack_loader = match &pack {
                    Some(dir) => Some(mount_pack_dir(&mut presenter, dir, start)?),
                    None => None,
                };
                presenter
                    .launch_demo(start, hero_id)
                    .map_err(|e| io::Error::other(format!("launch demo failed: {e}")))?;
                if let Some(loader) = &mut pack_loader {
                    let reqs = presenter.desired_shard_requests();
                    loader.submit(Priority::Blocking, &reqs);
                }
                if let Some(template) = keymap {
                    presenter
                        .select_keymap(&template)
                        .map_err(|e| io::Error::other(format!("keymap selection failed: {e}")))?;
                }
                (
                    presenter,
                    None,
                    pack,
                    pack_loader,
                    recordings_dir,
                    local_server,
                    windowed,
                )
            }
            Launch::Menu {
                keymap,
                pack,
                recordings_dir,
                server,
                local_server,
                windowed,
            } => {
                let mut presenter = Presenter::new(Match::network(), start, INITIAL_SIZE);
                if let Some(addr) = server {
                    presenter.set_connect_target(addr, "Player".to_owned());
                }
                let pack_loader = match &pack {
                    Some(dir) => Some(mount_pack_dir(&mut presenter, dir, start)?),
                    None => None,
                };
                if let Some(template) = keymap {
                    presenter
                        .select_keymap(&template)
                        .map_err(|e| io::Error::other(format!("keymap selection failed: {e}")))?;
                }
                (
                    presenter,
                    None,
                    pack,
                    pack_loader,
                    recordings_dir,
                    local_server,
                    windowed,
                )
            }
        };
    let event_loop = EventLoop::new().map_err(|e| io::Error::other(e.to_string()))?;
    let mut host = WindowHost {
        origin,
        clock,
        presenter,
        net,
        audio: None,
        window: None,
        surface: None,
        modifiers: ModifiersState::empty(),
        cursor: [INITIAL_SIZE[0] / 2, INITIAL_SIZE[1] / 2],
        pack_dir,
        pack_loader,
        has_presented_ready: false,
        recordings_dir,
        local_server,
        fullscreen: !windowed,
    };
    event_loop
        .run_app(&mut host)
        .map_err(|e| io::Error::other(e.to_string()))
}

const _: () = assert!(
    !cfg!(gemdota_product) || PRODUCT_SAFE,
    "DotaOSS product cannot contain test features"
);
