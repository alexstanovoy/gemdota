include!("../../../tools/product_guard.rs");

use dotaoss_client::{DEFAULT_IO_TIMEOUT, Link, Net, Redial, Transport};
use gemdota2_native::{
    NativeDevice,
    loader::{
        NativePackLoader, preflight_pack_dir, read_recording_sync, spawn_pack_open,
        spawn_recording_load, spawn_recordings_scan,
    },
};
use gemdota2_present::api::{
    AllyClick, Batching, Clock, DEFAULT_SHADER_PRECOMPILE_BATCH, Gesture, HeroId, HostCommand,
    HostEvent, HostTime, Input, Instant as EngineInstant, LocalRecording, Match, MenuCapabilities,
    Modifiers, PRODUCT_SAFE, Perspective, Pointer, Presenter, Role, TransitionState,
    gpu::{self, SurfaceState},
    present_mode_from_wgpu, present_mode_to_wgpu, resolve_hero_name,
};
use std::{
    io,
    path::PathBuf,
    sync::{Arc, mpsc},
    time::{Duration, Instant},
};
use winit::{
    application::ApplicationHandler,
    dpi::PhysicalSize,
    event::{ElementState, MouseButton, MouseScrollDelta, WindowEvent},
    event_loop::{ActiveEventLoop, EventLoop},
    keyboard::{ModifiersState, PhysicalKey},
    window::{CursorGrabMode, CursorIcon, Fullscreen, Window, WindowId},
};

const INITIAL_SIZE: [u32; 2] = [1280, 720];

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

type PackOpenReceiver =
    mpsc::Receiver<Result<(NativePackLoader, Arc<gemdota2_assets::Pack>), String>>;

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
    initial_demo_hero: Option<HeroId>,
    pack_loader: Option<NativePackLoader>,
    pending_pack_open: Option<PackOpenReceiver>,
    pending_recording: Option<mpsc::Receiver<Result<Match, String>>>,
    pending_recordings_scan: Option<mpsc::Receiver<Vec<LocalRecording>>>,
    has_presented_ready: bool,
    boot_clear_presented: bool,
    initial_hydrated: bool,
    reported_boot_error: Option<String>,
    reported_load_error: Option<String>,
    fatal_exit_error: Option<String>,
    recordings_dir: Option<PathBuf>,
    local_server: Option<String>,
    fullscreen: bool,
    window_focused: bool,
    cursor_confined: bool,
    cursor_grab_retries: u8,
}

/// Bounded retry budget for `CursorGrabMode::Confined` when a display server rejects
/// early grab requests (for example, X11 before the window is mapped/viewable).
const MAX_CURSOR_GRAB_RETRIES: u8 = 8;

impl WindowHost {
    fn sync_cursor_grab(&mut self) {
        let Some(window) = &self.window else {
            self.cursor_confined = false;
            self.cursor_grab_retries = 0;
            return;
        };
        let want = self.window_focused && self.presenter.wants_cursor_confine();
        if want {
            if !self.cursor_confined && self.cursor_grab_retries < MAX_CURSOR_GRAB_RETRIES {
                self.cursor_grab_retries = self.cursor_grab_retries.saturating_add(1);
                if window.set_cursor_grab(CursorGrabMode::Confined).is_ok() {
                    self.cursor_confined = true;
                }
            }
        } else {
            self.cursor_grab_retries = 0;
            if self.cursor_confined {
                drop(window.set_cursor_grab(CursorGrabMode::None));
                self.cursor_confined = false;
            }
        }
    }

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

    fn poll_pending_pack_open(&mut self) {
        let outcome = {
            let Some(rx) = &self.pending_pack_open else {
                return;
            };
            if !self.has_presented_ready {
                match rx.recv_timeout(Duration::from_millis(4)) {
                    Ok(outcome) => outcome,
                    Err(mpsc::RecvTimeoutError::Timeout) => return,
                    Err(mpsc::RecvTimeoutError::Disconnected) => {
                        self.pending_pack_open = None;
                        self.record_fatal_pack_error(
                            "Asset pack opener terminated unexpectedly".into(),
                        );
                        return;
                    }
                }
            } else {
                match rx.try_recv() {
                    Ok(outcome) => outcome,
                    Err(mpsc::TryRecvError::Empty) => return,
                    Err(mpsc::TryRecvError::Disconnected) => {
                        self.pending_pack_open = None;
                        self.record_fatal_pack_error(
                            "Asset pack opener terminated unexpectedly".into(),
                        );
                        return;
                    }
                }
            }
        };
        self.pending_pack_open = None;
        let at = self.now();
        match outcome {
            Ok((mut loader, pack)) => match self.presenter.mount_pack(at, pack) {
                Ok(epoch) => {
                    let rebound = loader.rebind_epoch(epoch);
                    for comp in rebound {
                        if let Err(err) = self.presenter.on_pack_ready(at, comp) {
                            tracing::warn!(error = %err, "rebound shard error");
                        }
                    }
                    if let Some(hero_id) = self.initial_demo_hero.take()
                        && let Err(err) = self.presenter.launch_demo(at, hero_id)
                    {
                        self.record_fatal_pack_error(format!("Launch demo failed: {err}"));
                        return;
                    }
                    let (blocking, prefetch) = self.presenter.desired_shard_requests_prioritized();
                    loader.sync_wants(at.nanos(), &blocking, &prefetch);
                    if let Some(census) = self.presenter.pack_census() {
                        tracing::info!(
                            workers = loader.worker_count(),
                            queued = blocking.len() + prefetch.len(),
                            ready = census.ready,
                            pending = census.pending,
                            "pack mounted (off-thread worker pool)"
                        );
                    }
                    self.pack_loader = Some(loader);
                }
                Err(err) => {
                    self.record_fatal_pack_error(format!("Asset pack mount failed: {err}"));
                }
            },
            Err(err) => {
                self.record_fatal_pack_error(format!("Asset pack unavailable: {err}"));
            }
        }
    }

    fn record_fatal_pack_error(&mut self, msg: String) {
        tracing::error!(error = %msg, "fatal pack startup error");
        eprintln!("{msg}");
        self.presenter.report_host_error(msg.clone());
        self.fatal_exit_error = Some(msg);
    }

    fn pump_pack_loader(&mut self) {
        self.poll_pending_pack_open();
        let Some(loader) = &mut self.pack_loader else {
            return;
        };
        if !self.has_presented_ready && !self.presenter.is_screen_ready() {
            loader.wait_timeout(Duration::from_millis(4));
        }
        let drain_now_ns = engine_now(self.origin, &mut self.clock).nanos();
        let completed = loader.drain_at(drain_now_ns);
        let any_completed = !completed.is_empty();
        for (request, result) in completed {
            let at = engine_now(self.origin, &mut self.clock);
            match result {
                Ok(completion) => {
                    if let Err(err) = self.presenter.on_pack_ready(at, completion) {
                        tracing::warn!(error = %err, "pack shard completion error");
                    }
                }
                Err(rejected) => {
                    if let Err(err) = self.presenter.on_pack_failed(at, request, rejected) {
                        tracing::warn!(error = %err, "pack shard failure error");
                    }
                }
            }
        }
        if any_completed || !self.initial_hydrated {
            let at = engine_now(self.origin, &mut self.clock);
            self.presenter.hydrate_pack(at);
            self.initial_hydrated = true;
        }
        let evicted = self.presenter.take_evicted_buckets();
        let released = self.presenter.take_released_blob_buckets();
        let (blocking, prefetch) = self.presenter.desired_shard_requests_prioritized();
        if let Some(loader) = &mut self.pack_loader {
            for bid in evicted {
                loader.mark_evicted(bid.index());
            }
            for bid in released {
                loader.drop_cached(bid.index());
            }
            let now_ns = engine_now(self.origin, &mut self.clock).nanos();
            loader.sync_wants(now_ns, &blocking, &prefetch);
        }
    }

    fn poll_pending_recording(&mut self) {
        let Some(rx) = &self.pending_recording else {
            return;
        };
        let outcome = match rx.try_recv() {
            Ok(outcome) => outcome,
            Err(mpsc::TryRecvError::Empty) => return,
            Err(mpsc::TryRecvError::Disconnected) => {
                self.pending_recording = None;
                return;
            }
        };
        self.pending_recording = None;
        match outcome {
            Ok(session) => {
                let at = self.now();
                self.net = None;
                self.presenter.install_recording_session(at, session);
                // Keep the existing worker pool and Arc<Pack>; rebind already-decoded
                // completions in memory via Completion::rebind with zero disk I/O.
                if let Some(loader) = &mut self.pack_loader {
                    match self.presenter.mount_pack(at, loader.pack()) {
                        Ok(epoch) => {
                            let rebound = loader.rebind_epoch(epoch);
                            for comp in rebound {
                                if let Err(err) = self.presenter.on_pack_ready(at, comp) {
                                    tracing::warn!(error = %err, "rebound shard error");
                                }
                            }
                            self.presenter.hydrate_pack(at);
                            let (blocking, prefetch) =
                                self.presenter.desired_shard_requests_prioritized();
                            loader.sync_wants(at.nanos(), &blocking, &prefetch);
                        }
                        Err(err) => {
                            tracing::warn!(error = %err, "remount pack after opening recording failed");
                        }
                    }
                }
            }
            Err(err) => {
                tracing::warn!(error = %err, "background recording open failed");
                self.presenter
                    .report_host_error(format!("Cannot open recording: {err}"));
            }
        }
    }

    fn poll_pending_recordings_scan(&mut self) {
        let Some(rx) = &self.pending_recordings_scan else {
            return;
        };
        let list = match rx.try_recv() {
            Ok(list) => list,
            Err(mpsc::TryRecvError::Empty) => return,
            Err(mpsc::TryRecvError::Disconnected) => {
                self.pending_recordings_scan = None;
                return;
            }
        };
        self.pending_recordings_scan = None;
        self.presenter.set_local_recordings(list);
    }

    fn surface_host_errors(&mut self) {
        if let Some(err) = self.presenter.boot_error()
            && self.reported_boot_error.as_deref() != Some(err)
        {
            tracing::error!(error = %err, "boot asset load failed");
            eprintln!("DotaOSS: {err}");
            self.reported_boot_error = Some(err.to_owned());
        }
        if let Some(err) = self.presenter.last_load_error()
            && self.reported_load_error.as_deref() != Some(err)
        {
            tracing::error!(error = %err, "asset transition aborted");
            self.reported_load_error = Some(err.to_owned());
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
        self.pending_recordings_scan = Some(spawn_recordings_scan(self.recordings_dir.clone()));
    }

    fn open_recording_file(&mut self, path: &str, perspective: Perspective) {
        let at = self.now();
        self.pending_recording = Some(spawn_recording_load(path.to_owned(), at, perspective));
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
                HostCommand::SetTargetCursor(on) => {
                    if let Some(window) = &self.window {
                        window.set_cursor(match on {
                            true => CursorIcon::Crosshair,
                            false => CursorIcon::Default,
                        });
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
        self.refresh_recordings();
        self.presenter.set_incremental_shader_precompile(true);
        self.presenter
            .attach_gpu(
                state.device().clone(),
                state.queue().clone(),
                state.format(),
                dims,
                Batching::Indirect,
            )
            .expect("attach GPU surface");
        // Select the Pack v13 texture tier strictly from the attached GPU adapter's
        // advertised compression features (`Bc` -> `Astc` -> `Etc2`), opening the manifest
        // off-thread so `WindowHost` stays free of synchronous filesystem I/O (G44).
        if self.pack_loader.is_none()
            && self.pending_pack_open.is_none()
            && let Some(dir) = self.pack_dir.clone()
        {
            let features = state.device().features();
            let compression = gemdota2_assets::Compression {
                bc: features.contains(wgpu::Features::TEXTURE_COMPRESSION_BC),
                astc: features.contains(wgpu::Features::TEXTURE_COMPRESSION_ASTC),
                etc2: features.contains(wgpu::Features::TEXTURE_COMPRESSION_ETC2),
            };
            self.pending_pack_open = Some(spawn_pack_open(dir, compression));
        }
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
        self.window_focused = window.has_focus();
        self.cursor_grab_retries = 0;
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
                self.cursor_grab_retries = 0;
                self.sync_cursor_grab();
            }
            WindowEvent::ModifiersChanged(mods) => self.modifiers = mods.state(),
            WindowEvent::Focused(focused) => {
                self.window_focused = focused;
                self.cursor_grab_retries = 0;
                if !focused {
                    let at = self.now();
                    if let Err(err) = self.presenter.on_event(
                        at,
                        HostEvent::PointerLost {
                            source: Pointer::Mouse,
                        },
                    ) {
                        tracing::warn!(error = %err, "pointer lost on focus loss error");
                    }
                }
                self.sync_cursor_grab();
            }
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
                    self.sync_cursor_grab();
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
                    self.sync_cursor_grab();
                }
            }
            WindowEvent::RedrawRequested => {
                if let Err(err) = self.presenter.forecast_audio() {
                    tracing::warn!(error = %err, "audio forecast error");
                }
                self.sync_net();
                self.poll_pending_recording();
                self.poll_pending_recordings_scan();
                self.process_host_commands(event_loop);
                self.pump_pack_loader();
                self.sync_cursor_grab();
                if self.fatal_exit_error.is_some() {
                    event_loop.exit();
                    return;
                }
                self.surface_host_errors();
                let boot_failed_without_ui =
                    self.presenter.boot_error().is_some() && self.presenter.active_ui().is_none();
                let waiting_transition = matches!(
                    self.presenter.transition_state(),
                    TransitionState::Waiting { .. }
                );
                let compiling_with_ui =
                    !self.presenter.shaders_ready() && self.presenter.active_ui().is_some();
                if !self.presenter.shaders_ready()
                    && !compiling_with_ui
                    && self.presenter.boot_error().is_none()
                    && self.pending_pack_open.is_none()
                {
                    let _ = self
                        .presenter
                        .precompile_shaders_step(DEFAULT_SHADER_PRECOMPILE_BATCH);
                }
                let can_present = self.has_presented_ready
                    || (self.pending_pack_open.is_none()
                        && (self.presenter.is_screen_ready()
                            || waiting_transition
                            || compiling_with_ui));
                if boot_failed_without_ui && let Some(surface) = &self.surface {
                    let _ = surface.present_error_clear();
                } else if can_present && let Some(surface) = &self.surface {
                    let at = engine_now(self.origin, &mut self.clock);
                    match self.presenter.present_to_surface(at, surface) {
                        Ok(true) => {
                            if self.presenter.is_screen_ready() {
                                self.has_presented_ready = true;
                            }
                        }
                        Ok(false) => {}
                        Err(err) => tracing::warn!(error = %err, "present error"),
                    }
                } else if !self.boot_clear_presented
                    && let Some(surface) = &self.surface
                    && surface.present_clear()
                {
                    self.boot_clear_presented = true;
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
    let (presenter, net, pack_dir, initial_demo_hero, recordings_dir, local_server, windowed) =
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
                if let Some(template) = keymap {
                    presenter
                        .select_keymap(&template)
                        .map_err(|e| io::Error::other(format!("keymap selection failed: {e}")))?;
                }
                (
                    presenter,
                    Some(net),
                    pack,
                    None,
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
                let session = read_recording_sync(&path, start, perspective)?;
                let mut presenter = Presenter::new(session, start, INITIAL_SIZE);
                if let Some(addr) = server {
                    presenter.set_connect_target(addr, "Player".to_owned());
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
                    None,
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
                if pack.is_none() {
                    presenter
                        .launch_demo(start, hero_id)
                        .map_err(|e| io::Error::other(format!("launch demo failed: {e}")))?;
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
                    Some(hero_id),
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
                if let Some(template) = keymap {
                    presenter
                        .select_keymap(&template)
                        .map_err(|e| io::Error::other(format!("keymap selection failed: {e}")))?;
                }
                (
                    presenter,
                    None,
                    pack,
                    None,
                    recordings_dir,
                    local_server,
                    windowed,
                )
            }
        };
    // Fail fast with a loud non-zero exit if `--pack` points to a missing/corrupt store
    // before opening a window; GPU-tier selection and manifest decode remain off-thread in
    // `WindowHost::resumed` (`spawn_pack_open`, G44).
    if let Some(dir) = &pack_dir {
        preflight_pack_dir(std::path::Path::new(dir))?;
    }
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
        initial_demo_hero,
        pack_loader: None,
        pending_pack_open: None,
        pending_recording: None,
        pending_recordings_scan: None,
        has_presented_ready: false,
        boot_clear_presented: false,
        initial_hydrated: false,
        reported_boot_error: None,
        reported_load_error: None,
        fatal_exit_error: None,
        recordings_dir,
        local_server,
        fullscreen: !windowed,
        window_focused: false,
        cursor_confined: false,
        cursor_grab_retries: 0,
    };
    event_loop
        .run_app(&mut host)
        .map_err(|e| io::Error::other(e.to_string()))?;
    if let Some(msg) = host.fatal_exit_error {
        return Err(io::Error::other(msg));
    }
    Ok(())
}

const _: () = assert!(
    !cfg!(gemdota_product) || PRODUCT_SAFE,
    "DotaOSS product cannot contain test features"
);
