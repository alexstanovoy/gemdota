include!("../../../tools/product_guard.rs");

use bota_client_core::{DEFAULT_IO_TIMEOUT, Link, Net, Redial, Transport};
use bota_proto::Team;
use gemdota2_assets::Cache;
use gemdota2_engine::api::{
    AllyClick, Clock, Gesture, HostTime, Input, Instant as EngineInstant, Keys, Perspective,
};
use gemdota2_feed::{ReplayFeed, Wire};
use gemdota2_native::NativeDevice;
use gemdota2_present::{Presenter, ReplayStatus};
use gemdota2_render::{Batching, Tier};
use gemdota2_ui::Pointer;
use std::{io, sync::Arc, time::Instant};
use winit::{
    application::ApplicationHandler,
    dpi::PhysicalSize,
    event::{ElementState, MouseButton, MouseScrollDelta, WindowEvent},
    event_loop::{ActiveEventLoop, EventLoop},
    keyboard::{KeyCode, ModifiersState, PhysicalKey},
    window::{Window, WindowId},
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
        keys: Option<(String, String)>,
        pack: Option<String>,
    },
    Replay {
        path: String,
        perspective: Perspective,
        pack: Option<String>,
    },
}

const USAGE: &str = "usage: gemdota2_native [--probe] ADDRESS NAME [--pack DIR] [--keys FILE TEMPLATE] | --replay FILE [--pack DIR] [--perspective radiant|dire|spectator]";

fn parse_args() -> io::Result<Launch> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut i = 0;
    let mut probe = false;
    let mut replay: Option<String> = None;
    let mut pack: Option<String> = None;
    let mut perspective = Perspective::Spectator;
    let mut keys: Option<(String, String)> = None;
    let mut positional: Vec<String> = Vec::new();
    while i < args.len() {
        match args[i].as_str() {
            "--probe" => {
                probe = true;
                i += 1;
            }
            "--replay" if i + 1 < args.len() => {
                replay = Some(args[i + 1].clone());
                i += 2;
            }
            "--pack" if i + 1 < args.len() => {
                pack = Some(args[i + 1].clone());
                i += 2;
            }
            "--perspective" if i + 1 < args.len() => {
                perspective = parse_perspective(&args[i + 1])?;
                i += 2;
            }
            "--keys" if i + 2 < args.len() => {
                keys = Some((args[i + 1].clone(), args[i + 2].clone()));
                i += 3;
            }
            other if other.starts_with("--") => return Err(io::Error::other(USAGE)),
            _ => {
                positional.push(args[i].clone());
                i += 1;
            }
        }
    }
    if let Some(path) = replay {
        if probe || keys.is_some() || !positional.is_empty() {
            return Err(io::Error::other(USAGE));
        }
        return Ok(Launch::Replay {
            path,
            perspective,
            pack,
        });
    }
    if positional.len() != 2 {
        return Err(io::Error::other(USAGE));
    }
    let address = positional.remove(0);
    let name = positional.remove(0);
    if probe {
        if keys.is_some() || pack.is_some() {
            return Err(io::Error::other(USAGE));
        }
        return Ok(Launch::Probe { address, name });
    }
    Ok(Launch::Live {
        address,
        name,
        keys,
        pack,
    })
}

fn parse_perspective(name: &str) -> io::Result<Perspective> {
    match name {
        "radiant" => Ok(Perspective::Team(Team::Radiant)),
        "dire" => Ok(Perspective::Team(Team::Dire)),
        "spectator" => Ok(Perspective::Spectator),
        _ => Err(io::Error::other(
            "perspective must be radiant, dire, or spectator",
        )),
    }
}

fn run_probe(origin: Instant, address: &str, name: String) -> io::Result<()> {
    let mut link = Link::connect(address, DEFAULT_IO_TIMEOUT)?.with_redial(Redial::OFF);
    let mut wire = Wire::new(stamp(origin));
    let error = |cause| io::Error::other(format!("lobby connection failed: {cause:?}"));
    wire.input(Input::Connect(name)).map_err(error)?;
    wire.send_all(|msg| link.send(msg))?;
    for _ in 0..bota_client_core::MAX_MESSAGES_BEFORE_MATCH_START {
        let message = link
            .recv()?
            .ok_or_else(|| io::Error::other("server closed before lobby"))?;
        *wire.clock_mut() = stamp(origin);
        wire.receive(message).map_err(error)?;
        wire.send_all(|msg| link.send(msg))?;
        let lobby = wire.app().lobby();
        if !lobby.seats.is_empty() {
            println!(
                "DotaOSS {:?} seated at {:?} of {}",
                wire.app().phase(),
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
    presenter: Presenter<HostTime>,
    net: Option<Net>,
    audio: Option<NativeDevice>,
    window: Option<Arc<Window>>,
    surface: Option<wgpu::Surface<'static>>,
    surface_config: Option<wgpu::SurfaceConfiguration>,
    device: Option<wgpu::Device>,
    queue: Option<wgpu::Queue>,
    format: wgpu::TextureFormat,
    modifiers: ModifiersState,
    cursor: [u32; 2],
    last_title: String,
}

impl WindowHost {
    fn now(&mut self) -> EngineInstant {
        engine_now(self.origin, &mut self.clock)
    }

    fn sync_net(&mut self) {
        let Some(net) = &mut self.net else { return };
        for msg in net.poll() {
            if let Some(port) = self.presenter.wire_clock_mut() {
                *port = stamp(self.origin);
            }
            if let Err(err) = self.presenter.on_server_msg(msg) {
                eprintln!("server message error: {err}");
                break;
            }
        }
        let _ = self.presenter.send_all(|msg| net.send(msg));
    }

    fn flush_net(&mut self) {
        if let Some(net) = &mut self.net {
            let _ = self.presenter.send_all(|msg| net.send(msg));
        }
    }

    fn update_title(&mut self, at: EngineInstant) {
        let Some(window) = &self.window else { return };
        let Some(status) = self.presenter.replay_status(at) else {
            return;
        };
        let title = format_replay_title(status);
        if title != self.last_title {
            window.set_title(&title);
            self.last_title = title;
        }
    }
}

fn format_replay_title(status: ReplayStatus) -> String {
    let secs = status.game_micros / 1_000_000;
    let sign = if secs < 0 { "-" } else { "" };
    let abs = secs.unsigned_abs();
    let speed = match status.speed_quarters {
        1 => "0.25x",
        2 => "0.5x",
        4 => "1x",
        8 => "2x",
        16 => "4x",
        32 => "8x",
        _ => "1x",
    };
    let state = if status.finished {
        "END"
    } else if status.paused {
        "PAUSED"
    } else {
        "PLAY"
    };
    let side = match status.perspective {
        Perspective::Spectator => "Spectator",
        Perspective::Team(Team::Radiant) => "Radiant",
        Perspective::Team(Team::Dire) => "Dire",
        Perspective::Team(_) => "Team",
    };
    format!(
        "DotaOSS Replay | {sign}{:02}:{:02} | {speed} {state} | {side}",
        abs / 60,
        abs % 60
    )
}

impl ApplicationHandler for WindowHost {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }
        let attrs = Window::default_attributes()
            .with_title("DotaOSS")
            .with_inner_size(PhysicalSize::new(INITIAL_SIZE[0], INITIAL_SIZE[1]));
        let window = Arc::new(event_loop.create_window(attrs).expect("create window"));
        let size = window.inner_size();
        let dims = [size.width.max(1), size.height.max(1)];
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
        let surface = instance
            .create_surface(window.clone())
            .expect("create wgpu surface");
        let (adapter, device, queue) = pollster::block_on(async {
            let adapter = instance
                .request_adapter(&wgpu::RequestAdapterOptions {
                    compatible_surface: Some(&surface),
                    power_preference: wgpu::PowerPreference::HighPerformance,
                    ..Default::default()
                })
                .await
                .expect("GPU adapter");
            let tier = Tier::choose(adapter.features()).ok();
            let required_features = tier.map_or(wgpu::Features::empty(), Tier::feature);
            let (device, queue) = adapter
                .request_device(&wgpu::DeviceDescriptor {
                    required_features,
                    ..Default::default()
                })
                .await
                .expect("GPU device");
            (adapter, device, queue)
        });
        let mut config = surface
            .get_default_config(&adapter, dims[0], dims[1])
            .expect("surface config");
        let format = config.format.add_srgb_suffix();
        if config.format != format {
            config.view_formats.push(format);
        }
        surface.configure(&device, &config);
        self.presenter.attach_gpu(
            device.clone(),
            queue.clone(),
            format,
            dims,
            Batching::Indirect,
        );
        if let Ok(audio) = NativeDevice::open(self.presenter.supervisor_mut()) {
            let _ = audio.play();
            self.audio = Some(audio);
        }
        self.window = Some(window.clone());
        self.surface = Some(surface);
        self.surface_config = Some(config);
        self.device = Some(device);
        self.queue = Some(queue);
        self.format = format;
        self.flush_net();
        window.request_redraw();
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        let at = self.now();
        match event {
            WindowEvent::CloseRequested => {
                if let Some(port) = self.presenter.wire_clock_mut() {
                    *port = stamp(self.origin);
                }
                let _ = self.presenter.input(Input::Leave);
                self.flush_net();
                event_loop.exit();
            }
            WindowEvent::Resized(size) => {
                let dims = [size.width.max(1), size.height.max(1)];
                if let (Some(surface), Some(device), Some(config)) =
                    (&self.surface, &self.device, &mut self.surface_config)
                {
                    config.width = dims[0];
                    config.height = dims[1];
                    surface.configure(device, config);
                }
                self.presenter.resize(dims);
            }
            WindowEvent::ModifiersChanged(mods) => self.modifiers = mods.state(),
            WindowEvent::CursorMoved { position, .. } => {
                self.cursor = [position.x.max(0.0) as u32, position.y.max(0.0) as u32];
                let _ = self.presenter.on_pointer(
                    at,
                    Pointer::Mouse,
                    Gesture::Move,
                    self.cursor,
                    self.modifiers.shift_key(),
                );
            }
            WindowEvent::CursorLeft { .. } => {
                self.presenter.on_pointer_lost(at, Pointer::Mouse);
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
                    if let Some(port) = self.presenter.wire_clock_mut() {
                        *port = stamp(self.origin);
                    }
                    let _ = self.presenter.on_pointer(
                        at,
                        Pointer::Mouse,
                        gesture,
                        self.cursor,
                        self.modifiers.shift_key(),
                    );
                    self.flush_net();
                }
            }
            WindowEvent::MouseWheel { delta, .. } => {
                let steps = match delta {
                    MouseScrollDelta::LineDelta(_, y) => y.round() as i32,
                    MouseScrollDelta::PixelDelta(p) => (p.y / 32.0).round() as i32,
                };
                if steps != 0 {
                    self.presenter.on_wheel(at, steps);
                }
            }
            WindowEvent::KeyboardInput { event, .. } => {
                if let PhysicalKey::Code(code) = event.physical_key
                    && let Some(name) = key_name(code)
                {
                    if let Some(port) = self.presenter.wire_clock_mut() {
                        *port = stamp(self.origin);
                    }
                    let _ = self.presenter.on_key(
                        at,
                        name,
                        self.modifiers.alt_key(),
                        self.modifiers.control_key(),
                        self.modifiers.shift_key(),
                        event.state == ElementState::Pressed,
                    );
                    self.flush_net();
                }
            }
            WindowEvent::RedrawRequested => {
                self.sync_net();
                if let (Some(surface), Some(queue)) = (&self.surface, &self.queue) {
                    use wgpu::CurrentSurfaceTexture as Status;
                    match surface.get_current_texture() {
                        Status::Success(frame) | Status::Suboptimal(frame) => {
                            let view = frame.texture.create_view(&wgpu::TextureViewDescriptor {
                                format: Some(self.format),
                                ..Default::default()
                            });
                            if let Err(err) = self.presenter.present(at, &view) {
                                eprintln!("present error: {err}");
                            }
                            queue.present(frame);
                        }
                        Status::Lost | Status::Outdated => {
                            if let (Some(device), Some(config)) =
                                (&self.device, &self.surface_config)
                            {
                                surface.configure(device, config);
                            }
                        }
                        _ => {}
                    }
                }
                if let Some(audio) = &mut self.audio {
                    let _ = audio.recover(self.presenter.supervisor_mut());
                }
                self.update_title(at);
                if let Some(window) = &self.window {
                    window.request_redraw();
                }
            }
            _ => {}
        }
    }
}

fn key_name(code: KeyCode) -> Option<&'static str> {
    Some(match code {
        KeyCode::KeyA => "A",
        KeyCode::KeyB => "B",
        KeyCode::KeyC => "C",
        KeyCode::KeyD => "D",
        KeyCode::KeyE => "E",
        KeyCode::KeyF => "F",
        KeyCode::KeyG => "G",
        KeyCode::KeyH => "H",
        KeyCode::KeyI => "I",
        KeyCode::KeyJ => "J",
        KeyCode::KeyK => "K",
        KeyCode::KeyL => "L",
        KeyCode::KeyM => "M",
        KeyCode::KeyN => "N",
        KeyCode::KeyO => "O",
        KeyCode::KeyP => "P",
        KeyCode::KeyQ => "Q",
        KeyCode::KeyR => "R",
        KeyCode::KeyS => "S",
        KeyCode::KeyT => "T",
        KeyCode::KeyU => "U",
        KeyCode::KeyV => "V",
        KeyCode::KeyW => "W",
        KeyCode::KeyX => "X",
        KeyCode::KeyY => "Y",
        KeyCode::KeyZ => "Z",
        KeyCode::Digit0 => "0",
        KeyCode::Digit1 => "1",
        KeyCode::Digit2 => "2",
        KeyCode::Digit3 => "3",
        KeyCode::Digit4 => "4",
        KeyCode::Digit5 => "5",
        KeyCode::Digit6 => "6",
        KeyCode::Digit7 => "7",
        KeyCode::Digit8 => "8",
        KeyCode::Digit9 => "9",
        KeyCode::F1 => "F1",
        KeyCode::F2 => "F2",
        KeyCode::F3 => "F3",
        KeyCode::F4 => "F4",
        KeyCode::F5 => "F5",
        KeyCode::F6 => "F6",
        KeyCode::F7 => "F7",
        KeyCode::F8 => "F8",
        KeyCode::F9 => "F9",
        KeyCode::F10 => "F10",
        KeyCode::F11 => "F11",
        KeyCode::F12 => "F12",
        KeyCode::ArrowLeft => "LEFT",
        KeyCode::ArrowRight => "RIGHT",
        KeyCode::ArrowUp => "UP",
        KeyCode::ArrowDown => "DOWN",
        KeyCode::Home => "HOME",
        KeyCode::Space => "SPACE",
        KeyCode::Escape => "ESCAPE",
        KeyCode::Tab => "TAB",
        KeyCode::Enter => "ENTER",
        KeyCode::BracketLeft => "[",
        KeyCode::BracketRight => "]",
        KeyCode::Minus => "MINUS",
        KeyCode::Equal => "EQUALS",
        KeyCode::Backslash => "\\",
        _ => return None,
    })
}

fn mount_pack_dir(
    presenter: &mut Presenter<HostTime>,
    dir: &str,
    at: EngineInstant,
) -> io::Result<()> {
    let cache = Cache::new(dir);
    let (desc, pack) = cache
        .open_descriptor()
        .map_err(|e| io::Error::other(format!("open pack {dir}: {e}")))?;
    gemdota2_present::feed_all_shards(presenter, Arc::new(pack), Some(desc), |pack, req| {
        cache.load(pack, req)
    })
    .map_err(|e| io::Error::other(format!("mount pack {dir}: {e}")))?;
    presenter.hydrate_pack(at);
    if let Some(census) = presenter.pack_census() {
        let stats = presenter.mount_stats();
        eprintln!(
            "DotaOSS pack mounted: {} ready / {} missing assets (world={} terrain={} hud={} audio={} particles={})",
            census.ready,
            census.missing,
            stats.has_world,
            stats.has_terrain_grid,
            stats.has_hud,
            stats.has_audio,
            stats.particle_defs,
        );
    }
    Ok(())
}

#[expect(clippy::disallowed_methods, reason = "native process origin")]
fn main() -> io::Result<()> {
    let origin = Instant::now();
    let launch = parse_args()?;
    let mut clock = Clock::new(stamp(origin));
    let start = engine_now(origin, &mut clock);
    let (presenter, net) = match launch {
        Launch::Probe { address, name } => return run_probe(origin, &address, name),
        Launch::Live {
            address,
            name,
            keys,
            pack,
        } => {
            let net = Net::connect_with(&address, Redial::OFF)?;
            let mut wire = Wire::new(stamp(origin));
            wire.input(Input::Connect(name))
                .map_err(|e| io::Error::other(format!("connect failed: {e:?}")))?;
            let mut presenter = Presenter::live(wire, start, INITIAL_SIZE);
            if let Some((path, template)) = keys {
                let bytes = std::fs::read(&path)?;
                let loaded = Keys::import(&bytes, &template)
                    .map_err(|e| io::Error::other(format!("keys import failed: {e:?}")))?;
                presenter.mount_keys(loaded);
            }
            if let Some(dir) = pack {
                mount_pack_dir(&mut presenter, &dir, start)?;
            }
            (presenter, Some(net))
        }
        Launch::Replay {
            path,
            perspective,
            pack,
        } => {
            let bytes = std::fs::read(&path)?;
            let feed = ReplayFeed::open(bytes, start, perspective)
                .map_err(|e| io::Error::other(e.to_string()))?;
            let mut presenter = Presenter::replay(feed, start, INITIAL_SIZE);
            if let Some(dir) = pack {
                mount_pack_dir(&mut presenter, &dir, start)?;
            }
            (presenter, None)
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
        surface_config: None,
        device: None,
        queue: None,
        format: wgpu::TextureFormat::Bgra8UnormSrgb,
        modifiers: ModifiersState::empty(),
        cursor: [INITIAL_SIZE[0] / 2, INITIAL_SIZE[1] / 2],
        last_title: String::new(),
    };
    event_loop
        .run_app(&mut host)
        .map_err(|e| io::Error::other(e.to_string()))
}

const _: () = assert!(
    !cfg!(gemdota_product) || (gemdota2_engine::api::PRODUCT_SAFE && gemdota2_render::PRODUCT_SAFE),
    "DotaOSS product cannot contain test features"
);
