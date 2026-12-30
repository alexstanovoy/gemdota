include!("../../../tools/product_guard.rs");

mod launch;

use dotaoss_client_sdk::{DEFAULT_IO_TIMEOUT, Link, Redial, Transport};
use gemdota_native::{
    NativeDevice,
    coordinator::CoordinatorSockets,
    file_dialog::{Asked, FileDialog},
    link::{Farewells, ServerLink},
    loader::{
        NativePackLoader, preflight_pack_dir, read_recording_sync, spawn_pack_open,
        spawn_picture_read, spawn_recordings_scan,
    },
    recording::RecordingLoad,
    seat_file::{AccountsFile, KeptAccounts, KeptSessions, SeatFile, SessionsFile},
};
use gemdota_present::api::{
    AllyClick, BUILD_FINGERPRINT, Batching, Clock, Connector, CursorKind,
    DEFAULT_SHADER_PRECOMPILE_BATCH, GameTransport, Gesture, HeldSeat, HeroId, HostCommand,
    HostEvent, HostTime, Input, Instant as EngineInstant, LocalMoment, LocalRecordings, Match,
    MenuCapabilities, Modifiers, PRODUCT_SAFE, Perspective, Pointer, Presenter, Role,
    TransitionState,
    gpu::{self, SurfaceState},
    plain_server, present_mode_from_wgpu, present_mode_to_wgpu, resolve_hero_name,
};
use std::{
    collections::BTreeMap,
    io,
    path::PathBuf,
    process::ExitCode,
    sync::{Arc, mpsc},
    task::{Wake, Waker},
    time::{Duration, Instant},
};
use winit::{
    application::ApplicationHandler,
    dpi::PhysicalSize,
    event::{ElementState, MouseButton, MouseScrollDelta, StartCause, WindowEvent},
    event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy},
    keyboard::{ModifiersState, PhysicalKey},
    window::{CursorGrabMode, CursorIcon, CustomCursor, Fullscreen, Window, WindowId},
};

/// User event posted by background coordinator threads so minimised or unfocused windows still
/// process incoming match offers promptly.
#[derive(Clone, Copy, Debug)]
struct CoordinatorWake;

struct CoordinatorWaker(EventLoopProxy<CoordinatorWake>);

impl Wake for CoordinatorWaker {
    fn wake(self: Arc<Self>) {
        if let Err(err) = self.0.send_event(CoordinatorWake) {
            tracing::trace!(%err, "coordinator wake dropped after event loop exit");
        }
    }

    fn wake_by_ref(self: &Arc<Self>) {
        if let Err(err) = self.0.send_event(CoordinatorWake) {
            tracing::trace!(%err, "coordinator wake dropped after event loop exit");
        }
    }
}

use launch::{Launch, Opening, WindowOptions};

const INITIAL_SIZE: [u32; 2] = [1280, 720];

/// A frame of a client that does not wait for the display: a fresh one of the game has `fps_max 120`.
const FRAME_UNSYNCED: Duration = Duration::from_nanos(1_000_000_000 / 120);

#[expect(clippy::disallowed_methods, reason = "native monotonic clock port")]
fn stamp(origin: Instant) -> HostTime {
    HostTime::measured(origin.elapsed())
}

fn engine_now(origin: Instant, clock: &mut Clock<HostTime>) -> EngineInstant {
    *clock.port_mut() = stamp(origin);
    clock.now().expect("monotonic host clock")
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
    for _ in 0..dotaoss_client_sdk::MAX_MESSAGES_BEFORE_MATCH_START {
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
    mpsc::Receiver<Result<(NativePackLoader, Arc<gemdota_assets::Pack>), String>>;

struct WindowHost {
    origin: Instant,
    clock: Clock<HostTime>,
    presenter: Presenter,
    link: ServerLink,
    coordinators: CoordinatorSockets,
    seat_file: Option<SeatFile>,
    accounts_file: Option<AccountsFile>,
    sessions_file: Option<SessionsFile>,
    farewells: Farewells,
    audio: Option<NativeDevice>,
    window: Option<Arc<Window>>,
    surface: Option<SurfaceState<'static>>,
    modifiers: ModifiersState,
    cursor: [u32; 2],
    /// The cursor that is shown, and every one that has been.
    cursor_kind: CursorKind,
    cursors: BTreeMap<(CursorKind, u16), CustomCursor>,
    pack_dir: PathBuf,
    initial_demo_hero: Option<HeroId>,
    pack_loader: Option<NativePackLoader>,
    pending_pack_open: Option<PackOpenReceiver>,
    recording: RecordingLoad,
    pending_recordings_scan: Option<mpsc::Receiver<LocalRecordings>>,
    file_dialog: Option<FileDialog>,
    pending_picture: Option<mpsc::Receiver<Vec<u8>>>,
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

    fn sync_link(&mut self) {
        let (origin, clock) = (self.origin, &mut self.clock);
        let now = || engine_now(origin, clock);
        self.link.sync(&mut self.presenter, now);
    }

    fn sync_coordinators(&mut self) {
        let (origin, clock) = (self.origin, &mut self.clock);
        let now = || engine_now(origin, clock);
        self.coordinators.sync(&mut self.presenter, now);
    }

    fn flush_link(&mut self) {
        let at = self.now();
        self.link.flush(&mut self.presenter, at);
        self.coordinators.flush(&mut self.presenter);
    }

    /// Keep the seat of a match that goes on for the next time the game is started.
    fn keep_seat(&self, seat: Option<HeldSeat>) {
        if let Some(file) = &self.seat_file {
            file.keep(seat);
        }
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

    /// Play the recording that was opened, once it is read.
    fn poll_recording(&mut self) {
        let at = self.now();
        let is_on = self
            .recording
            .finish(&mut self.presenter, at, Duration::ZERO);
        if !is_on {
            return;
        }
        self.link.hang_up();
        // Keep the existing worker pool and Arc<Pack>; rebind already-decoded
        // completions in memory via Completion::rebind with zero disk I/O.
        let Some(loader) = &mut self.pack_loader else {
            return;
        };
        match self.presenter.mount_pack(at, loader.pack()) {
            Ok(epoch) => {
                let rebound = loader.rebind_epoch(epoch);
                for comp in rebound {
                    if let Err(err) = self.presenter.on_pack_ready(at, comp) {
                        tracing::warn!(error = %err, "rebound shard error");
                    }
                }
                self.presenter.hydrate_pack(at);
                let (blocking, prefetch) = self.presenter.desired_shard_requests_prioritized();
                loader.sync_wants(at.nanos(), &blocking, &prefetch);
            }
            Err(err) => {
                tracing::warn!(error = %err, "remount pack after opening recording failed");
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

    /// Ask the player for a file, in one dialog at a time.
    fn choose_file(&mut self, asked: Asked) {
        if self.file_dialog.is_some() {
            return;
        }
        match FileDialog::ask(asked) {
            Ok(dialog) => self.file_dialog = Some(dialog),
            Err(reason) => self.refuse_choice(asked, &reason),
        }
    }

    /// Open what the player has chosen in the file dialog, once they have.
    fn poll_file_dialog(&mut self) {
        let dialog = self.file_dialog.as_mut();
        let answer = dialog.and_then(|dialog| Some((dialog.asked(), dialog.answer()?)));
        let Some((asked, choice)) = answer else {
            return;
        };
        self.file_dialog = None;
        match (asked, choice) {
            (Asked::Recording, Ok(Some(path))) => {
                self.open_recording(path, self.presenter.recording_perspective());
            }
            (Asked::Avatar, Ok(Some(path))) => {
                self.pending_picture = Some(spawn_picture_read(path));
            }
            (_, Ok(None)) => {}
            (asked, Err(reason)) => self.refuse_choice(asked, &reason),
        }
    }

    fn refuse_choice(&mut self, asked: Asked, reason: &str) {
        tracing::warn!(reason, "no file dialog");
        let what = match asked {
            Asked::Recording => "open recording",
            Asked::Avatar => "choose a picture",
        };
        self.presenter
            .report_host_error(format!("Cannot {what}: {reason}"));
    }

    /// Hand the picture that the player has chosen on, once it is read.
    fn poll_picture(&mut self) {
        let read = self.pending_picture.as_ref().map(mpsc::Receiver::try_recv);
        match read {
            Some(Ok(bytes)) => self.presenter.on_avatar_chosen(&bytes),
            Some(Err(mpsc::TryRecvError::Disconnected)) => {}
            Some(Err(mpsc::TryRecvError::Empty)) | None => return,
        }
        self.pending_picture = None;
    }

    /// Take a file that was dropped on the window for what the player is about to choose.
    fn take_dropped(&mut self, path: PathBuf) {
        let is_picture = path
            .extension()
            .is_some_and(|kind| kind.eq_ignore_ascii_case("png"));
        if is_picture && self.presenter.wants_avatar() {
            self.pending_picture = Some(spawn_picture_read(path));
        } else {
            self.open_recording(path, self.presenter.recording_perspective());
        }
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

    fn refresh_recordings(&mut self) {
        self.pending_recordings_scan = Some(spawn_recordings_scan(self.recordings_dir.clone()));
    }

    /// Open a recording that the player has chosen or dropped on the window.
    fn open_recording(&mut self, path: PathBuf, perspective: Perspective) {
        let at = self.now();
        self.recording
            .begin(&mut self.presenter, at, path, perspective);
    }

    /// Show a cursor of the game, or that of the desktop where it has no picture or cannot be drawn.
    fn show_cursor(&mut self, event_loop: &ActiveEventLoop, kind: CursorKind) {
        self.cursor_kind = kind;
        let Some(window) = &self.window else {
            return;
        };
        let side = self.presenter.cursor_side(window.scale_factor());
        let known = self.cursors.get(&(kind, side)).cloned();
        let cursor = known.or_else(|| {
            let image = self.presenter.cursor_image(kind, side)?;
            let [x, y] = image.spot;
            match CustomCursor::from_rgba(image.rgba, side, side, x, y) {
                Ok(source) => {
                    let made = event_loop.create_custom_cursor(source);
                    self.cursors.insert((kind, side), made.clone());
                    Some(made)
                }
                Err(err) => {
                    tracing::warn!(?kind, error = %err, "cursor picture refused");
                    None
                }
            }
        });
        match cursor {
            Some(cursor) => window.set_cursor(cursor),
            None => window.set_cursor(CursorIcon::Default),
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
                HostCommand::SetCursor(kind) => self.show_cursor(event_loop, kind),
                // A match goes on without its player, who can come back to it.
                HostCommand::Quit => event_loop.exit(),
                HostCommand::Connect {
                    address,
                    name,
                    role,
                } => {
                    let at = self.now();
                    self.link
                        .connect(&mut self.presenter, at, &address, name, role);
                }
                HostCommand::Disconnect => {
                    let at = self.now();
                    self.link.disconnect(&mut self.presenter, at);
                }
                HostCommand::KeepSeat(seat) => self.keep_seat(seat),
                HostCommand::GiveUpSeat(seat) => self.farewells.say(seat),
                HostCommand::RefreshRecordings => self.refresh_recordings(),
                HostCommand::OpenRecording { path, perspective } => {
                    self.open_recording(path.into(), perspective);
                }
                HostCommand::ChooseRecording => self.choose_file(Asked::Recording),
                HostCommand::ChooseAvatar => self.choose_file(Asked::Avatar),
                HostCommand::KeepAccounts(text) => {
                    if let Some(file) = &self.accounts_file {
                        file.keep(Some(KeptAccounts(text)));
                    }
                }
                HostCommand::KeepSessions(text) => {
                    if let Some(file) = &self.sessions_file {
                        file.keep(text.map(KeptSessions));
                    }
                }
                HostCommand::Dial { link, dial } => {
                    self.coordinators.dial(link, dial);
                    self.coordinators.flush(&mut self.presenter);
                }
                HostCommand::HangUp(link) => {
                    self.coordinators.hang_up(link);
                }
            }
        }
    }
}

impl WindowHost {
    /// The display holds back the frames that wait for it. Of the others there are as many as in a
    /// fresh client of the game, and not as many as the machine can make.
    fn ask_for_next_frame(&self, event_loop: &ActiveEventLoop, began: EngineInstant) {
        let is_synced = self.presenter.present_mode_setting().is_vsync();
        if is_synced {
            event_loop.set_control_flow(ControlFlow::Wait);
            if let Some(window) = &self.window {
                window.request_redraw();
            }
        } else {
            let next = self.origin + Duration::from_nanos(began.nanos()) + FRAME_UNSYNCED;
            event_loop.set_control_flow(ControlFlow::WaitUntil(next));
        }
    }
}

impl ApplicationHandler<CoordinatorWake> for WindowHost {
    fn user_event(&mut self, event_loop: &ActiveEventLoop, _event: CoordinatorWake) {
        self.sync_coordinators();
        self.process_host_commands(event_loop);
        self.coordinators.flush(&mut self.presenter);
        if let Some(window) = &self.window {
            window.request_redraw();
        }
    }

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
            Some("gemdota-native"),
        ))
        .expect("GPU device");
        let mut state = SurfaceState::new(surface, ctx, dims).expect("surface config");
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
            game_transports: DIALABLE_GAME_TRANSPORTS,
        });
        state.set_present_mode(present_mode_to_wgpu(self.presenter.present_mode_setting()));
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
        if self.pack_loader.is_none() && self.pending_pack_open.is_none() {
            let dir = self.pack_dir.clone();
            let features = state.device().features();
            let compression = gemdota_assets::Compression {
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
        self.flush_link();
        window.request_redraw();
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        match event {
            WindowEvent::CloseRequested => event_loop.exit(),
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
            WindowEvent::ScaleFactorChanged { .. } => {
                self.show_cursor(event_loop, self.cursor_kind)
            }
            WindowEvent::DroppedFile(path) => {
                self.take_dropped(path);
            }
            WindowEvent::ModifiersChanged(mods) => self.modifiers = mods.state(),
            WindowEvent::Focused(focused) => {
                self.window_focused = focused;
                self.cursor_grab_retries = 0;
                if !focused {
                    let at = self.now();
                    if let Err(err) = self.presenter.on_event(at, HostEvent::FocusLost) {
                        tracing::warn!(error = %err, "focus loss error");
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
                    self.link.notice_break(&mut self.presenter, at);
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
                    self.flush_link();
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
                    self.link.notice_break(&mut self.presenter, at);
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
                    self.flush_link();
                    self.process_host_commands(event_loop);
                    self.sync_cursor_grab();
                }
            }
            WindowEvent::RedrawRequested => {
                let began = self.now();
                if let Err(err) = self.presenter.forecast_audio() {
                    tracing::warn!(error = %err, "audio forecast error");
                }
                self.sync_link();
                self.sync_coordinators();
                self.poll_recording();
                self.poll_pending_recordings_scan();
                self.poll_file_dialog();
                self.poll_picture();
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
                self.ask_for_next_frame(event_loop, began);
            }
            _ => {}
        }
    }

    fn new_events(&mut self, _event_loop: &ActiveEventLoop, cause: StartCause) {
        if let StartCause::ResumeTimeReached { .. } = cause
            && let Some(window) = &self.window
        {
            window.request_redraw();
        }
    }
}

/// Initialized presenter and persisted state files ready for `WindowHost`.
struct OpenedPresenter {
    presenter: Presenter,
    link: ServerLink,
    demo_hero: Option<HeroId>,
    accounts_file: Option<AccountsFile>,
    sessions_file: Option<SessionsFile>,
}

/// What a window shows first, before it is there.
fn open_presenter(options: WindowOptions, start: EngineInstant) -> io::Result<OpenedPresenter> {
    let mut target = options.server.map(|address| (address, None));
    let mut link = ServerLink::default();
    let mut demo_hero = None;
    let session = match options.opening {
        Opening::Menu => Match::network(),
        Opening::Demo { hero } => {
            demo_hero = Some(match hero {
                Some(name) => resolve_hero_name(&name)
                    .ok_or_else(|| io::Error::other(format!("unknown hero: {name}")))?,
                None => HeroId(0),
            });
            Match::network()
        }
        Opening::Recording { path, perspective } => read_recording_sync(&path, start, perspective)?,
        Opening::Match { address, name } => {
            link = ServerLink::open(&address)?;
            let mut session = Match::network();
            let connect = Input::Connect {
                name: name.clone(),
                role: Role::Player,
            };
            session
                .input(start, connect)
                .map_err(|e| io::Error::other(format!("connect failed: {e:?}")))?;
            target = Some((address, Some(name)));
            session
        }
    };
    let coordinators: Vec<Box<dyn Connector>> = vec![
        plain_server(),
        gemdota_radovid::connector(BUILD_FINGERPRINT),
    ];
    let mut presenter = Presenter::with_coordinators(session, start, INITIAL_SIZE, coordinators);
    presenter.set_menu_capabilities(MenuCapabilities {
        game_transports: DIALABLE_GAME_TRANSPORTS,
        ..MenuCapabilities::default()
    });
    let accounts_file = open_accounts_file(&mut presenter);
    let sessions_file = open_sessions_file(&mut presenter);
    // What the command line says goes before what was kept.
    if let Some((address, name)) = target {
        let known = || presenter.client().accounts().profile().nickname.clone();
        let name = name.unwrap_or_else(known);
        presenter.set_connect_target(address, name);
    }
    if let Some(template) = options.keymap {
        presenter
            .select_keymap(&template)
            .map_err(|e| io::Error::other(format!("keymap selection failed: {e}")))?;
    }
    Ok(OpenedPresenter {
        presenter,
        link,
        demo_hero,
        accounts_file,
        sessions_file,
    })
}

/// Game-server transports dialable by `gemdota_native` via `dotaoss_client_sdk`
/// (`transport` + `websocket`: `wss://` for remote matches, `tcp://` and `ws://` for loopback).
const DIALABLE_GAME_TRANSPORTS: &[GameTransport] =
    &[GameTransport::Wss, GameTransport::Tcp, GameTransport::Ws];

/// Go on with the services and the profiles that the process before this one kept.
fn open_accounts_file(presenter: &mut Presenter) -> Option<AccountsFile> {
    let opened = AccountsFile::open(AccountsFile::usual_path()?);
    let opened = opened.inspect_err(|err| tracing::warn!(error = %err, "accounts are not kept"));
    let (file, kept) = opened.ok()?;
    if let Some(KeptAccounts(text)) = kept
        && !presenter.restore_accounts(&text)
    {
        file.set_aside();
    }
    Some(file)
}

/// Restores private `0600` coordinator session tokens kept by the previous process.
fn open_sessions_file(presenter: &mut Presenter) -> Option<SessionsFile> {
    let opened = SessionsFile::open(SessionsFile::usual_path()?);
    let opened = opened.inspect_err(|err| tracing::warn!(error = %err, "sessions are not kept"));
    let (file, kept) = opened.ok()?;
    if let Some(KeptSessions(text)) = kept
        && !presenter.restore_sessions(text.expose())
    {
        file.keep(None);
    }
    Some(file)
}

fn local_time() -> LocalMoment {
    let now = jiff::Zoned::now();
    LocalMoment {
        year: now.year().unsigned_abs(),
        month: now.month().unsigned_abs(),
        day: now.day().unsigned_abs(),
        hour: now.hour().unsigned_abs(),
        minute: now.minute().unsigned_abs(),
    }
}

/// Offer the way back to the match that the process before this one was in.
fn open_seat_file(presenter: &mut Presenter) -> Option<SeatFile> {
    let opened = SeatFile::open(SeatFile::usual_path()?);
    let opened = opened.inspect_err(|err| tracing::warn!(error = %err, "seats are not kept"));
    let (file, seat) = opened.ok()?;
    if let Some(seat) = seat {
        presenter.restore_seat(seat);
    }
    Some(file)
}

#[expect(clippy::disallowed_methods, reason = "native process origin")]
fn run() -> io::Result<()> {
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info"));
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_target(true)
        .init();
    let origin = Instant::now();
    let options = match Launch::from_arguments(std::env::args().skip(1), preflight_pack_dir)? {
        Launch::Probe { address, name } => return run_probe(origin, &address, name),
        Launch::Window(options) => options,
    };
    let mut clock = Clock::new(stamp(origin));
    let start = engine_now(origin, &mut clock);
    let pack_dir = options.pack.clone();
    let recordings_dir = options.recordings_dir.clone();
    let local_server = options.local_server.clone();
    let windowed = options.windowed;
    let OpenedPresenter {
        mut presenter,
        link,
        demo_hero: initial_demo_hero,
        accounts_file,
        sessions_file,
    } = open_presenter(options, start)?;
    presenter.set_local_clock(local_time);
    let seat_file = open_seat_file(&mut presenter);
    let event_loop = EventLoop::<CoordinatorWake>::with_user_event()
        .build()
        .map_err(|e| io::Error::other(e.to_string()))?;
    let mut coordinators = CoordinatorSockets::default();
    coordinators.set_waker(Waker::from(Arc::new(CoordinatorWaker(
        event_loop.create_proxy(),
    ))));
    let mut host = WindowHost {
        origin,
        clock,
        presenter,
        link,
        coordinators,
        seat_file,
        accounts_file,
        sessions_file,
        farewells: Farewells::default(),
        audio: None,
        window: None,
        surface: None,
        modifiers: ModifiersState::empty(),
        cursor: [INITIAL_SIZE[0] / 2, INITIAL_SIZE[1] / 2],
        cursor_kind: CursorKind::Dashboard,
        cursors: BTreeMap::new(),
        pack_dir,
        initial_demo_hero,
        pack_loader: None,
        pending_pack_open: None,
        recording: RecordingLoad::default(),
        pending_recordings_scan: None,
        file_dialog: None,
        pending_picture: None,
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
    let farewells = std::mem::take(&mut host.farewells);
    let fatal_exit_error = host.fatal_exit_error.take();
    // The window goes first, so that nobody looks at one that does nothing any more.
    drop(host);
    if !farewells.finish() {
        tracing::warn!("a server may not know that its seat is given up");
    }
    fatal_exit_error.map_or(Ok(()), |msg| Err(io::Error::other(msg)))
}

/// 2 tells that the command line was refused, 1 that something failed later.
fn main() -> ExitCode {
    let Err(err) = run() else {
        return ExitCode::SUCCESS;
    };
    eprintln!("gemdota_native: {err}");
    ExitCode::from(match err.kind() {
        io::ErrorKind::InvalidInput => 2,
        _ => 1,
    })
}

const _: () = assert!(
    !cfg!(gemdota_product) || PRODUCT_SAFE,
    "DotaOSS product cannot contain test features"
);
