//! One complete bota frame per WebSocket message. The browser supplies stamps
//! in microseconds relative to performance.timeOrigin. No polling timer.
include!("../../../tools/product_guard.rs");

use bota_proto::Team;
use gemdota2_engine::api::{
    AllyClick, Clock, Control, Gesture, HostTime, Input, Instant, Keys, Perspective, Speed, Tick,
};
use gemdota2_feed::{ReplayFeed, Wire};
use gemdota2_present::Presenter;
use gemdota2_ui::Pointer;
use std::time::Duration;
#[cfg(target_arch = "wasm32")]
use wasm_bindgen::prelude::wasm_bindgen;

const DEFAULT_SIZE: [u32; 2] = [1280, 720];

#[cfg(target_arch = "wasm32")]
struct WebCanvas {
    surface: wgpu::Surface<'static>,
    device: wgpu::Device,
    queue: wgpu::Queue,
    config: wgpu::SurfaceConfiguration,
    format: wgpu::TextureFormat,
}

#[cfg_attr(target_arch = "wasm32", wasm_bindgen)]
pub struct WebClient {
    clock: Clock<HostTime>,
    presenter: Presenter<HostTime>,
    #[cfg(target_arch = "wasm32")]
    canvas: Option<WebCanvas>,
}

impl WebClient {
    fn stamp(&mut self, micros: u64) -> Result<Instant, String> {
        let elapsed = Duration::from_micros(micros);
        *self.clock.port_mut() = HostTime::measured(elapsed);
        if let Some(port) = self.presenter.wire_clock_mut() {
            *port = HostTime::measured(elapsed);
        }
        self.clock.now().map_err(|e| format!("clock: {e:?}"))
    }
}

#[cfg_attr(target_arch = "wasm32", wasm_bindgen)]
impl WebClient {
    #[cfg_attr(target_arch = "wasm32", wasm_bindgen(constructor))]
    pub fn new(name: String, micros: u64) -> Result<WebClient, String> {
        let elapsed = Duration::from_micros(micros);
        let mut clock = Clock::new(HostTime::measured(elapsed));
        let at = clock.now().map_err(|e| format!("clock: {e:?}"))?;
        let mut wire = Wire::new(HostTime::measured(elapsed));
        wire.input(Input::Connect(name))
            .map_err(|e| format!("opening: {e:?}"))?;
        Ok(WebClient {
            clock,
            presenter: Presenter::live(wire, at, DEFAULT_SIZE),
            #[cfg(target_arch = "wasm32")]
            canvas: None,
        })
    }

    /// Open an in-memory `.brp` replay in `"radiant"`, `"dire"`, or `"spectator"` perspective.
    pub fn open_replay(bytes: &[u8], micros: u64, perspective: &str) -> Result<WebClient, String> {
        let host = HostTime::measured(Duration::from_micros(micros));
        let mut clock = Clock::new(host);
        let at = clock.now().map_err(|e| format!("clock: {e:?}"))?;
        let view = parse_perspective(perspective)?;
        let feed = ReplayFeed::open(bytes.to_vec(), at, view).map_err(|e| e.to_string())?;
        Ok(WebClient {
            clock,
            presenter: Presenter::replay(feed, at, DEFAULT_SIZE),
            #[cfg(target_arch = "wasm32")]
            canvas: None,
        })
    }

    pub fn incoming(&mut self, micros: u64, frame: &[u8]) -> Result<(), String> {
        let _ = self.stamp(micros)?;
        self.presenter
            .on_server_frame(frame)
            .map_err(|e| format!("server frame: {e}"))
    }

    pub fn outgoing(&mut self) -> Result<Option<Vec<u8>>, String> {
        self.presenter
            .next_outgoing_frame()
            .map_err(|e| format!("outgoing frame: {e:?}"))
    }

    pub fn phase(&self) -> String {
        format!("{:?}", self.presenter.phase())
    }

    pub fn mount_keys(&mut self, bytes: &[u8], template: &str) -> Result<(), String> {
        let keys = Keys::import(bytes, template).map_err(|e| format!("keys: {e:?}"))?;
        self.presenter.mount_keys(keys);
        Ok(())
    }

    pub fn resize(&mut self, width: u32, height: u32) {
        let dims = [width.max(1), height.max(1)];
        self.presenter.resize(dims);
        #[cfg(target_arch = "wasm32")]
        if let Some(surface) = &mut self.canvas {
            surface.config.width = dims[0];
            surface.config.height = dims[1];
            surface.surface.configure(&surface.device, &surface.config);
        }
    }

    pub fn key_event(
        &mut self,
        micros: u64,
        key: &str,
        alt: bool,
        ctrl: bool,
        shift: bool,
        down: bool,
    ) -> Result<(), String> {
        let at = self.stamp(micros)?;
        self.presenter
            .on_key(at, key, alt, ctrl, shift, down)
            .map_err(|e| e.to_string())
    }

    /// `kind`: 0 = move, 1 = primary down, 2 = primary up, 3 = context click, 4 = pointer lost.
    pub fn pointer_event(
        &mut self,
        micros: u64,
        kind: u8,
        x: u32,
        y: u32,
        shift: bool,
    ) -> Result<(), String> {
        let at = self.stamp(micros)?;
        if kind == 4 {
            self.presenter.on_pointer_lost(at, Pointer::Mouse);
            return Ok(());
        }
        let gesture = match kind {
            0 => Gesture::Move,
            1 => Gesture::Down,
            2 => Gesture::Up,
            3 => Gesture::Context(AllyClick::Follow),
            _ => return Err("unknown pointer gesture".into()),
        };
        self.presenter
            .on_pointer(at, Pointer::Mouse, gesture, [x, y], shift)
            .map(|_| ())
            .map_err(|e| e.to_string())
    }

    pub fn wheel_event(&mut self, micros: u64, steps: i32) -> Result<(), String> {
        let at = self.stamp(micros)?;
        self.presenter.on_wheel(at, steps);
        Ok(())
    }

    pub fn replay_pause(&mut self, micros: u64) -> Result<(), String> {
        let at = self.stamp(micros)?;
        self.presenter
            .replay_control(at, Control::Pause)
            .map_err(|e| e.to_string())
    }

    pub fn replay_resume(&mut self, micros: u64) -> Result<(), String> {
        let at = self.stamp(micros)?;
        self.presenter
            .replay_control(at, Control::Resume)
            .map_err(|e| e.to_string())
    }

    /// `quarters`: 1 = 0.25x, 2 = 0.5x, 4 = 1x, 8 = 2x, 16 = 4x, 32 = 8x.
    pub fn replay_speed(&mut self, micros: u64, quarters: u8) -> Result<(), String> {
        let speed = match quarters {
            1 => Speed::Quarter,
            2 => Speed::Half,
            4 => Speed::Normal,
            8 => Speed::Double,
            16 => Speed::Four,
            32 => Speed::Eight,
            _ => return Err("unsupported replay speed".into()),
        };
        let at = self.stamp(micros)?;
        self.presenter
            .replay_control(at, Control::Rate(speed))
            .map_err(|e| e.to_string())
    }

    pub fn replay_seek(&mut self, micros: u64, tick: u32) -> Result<(), String> {
        let at = self.stamp(micros)?;
        self.presenter
            .replay_control(at, Control::Seek(Tick::from_record(tick)))
            .map_err(|e| e.to_string())
    }

    pub fn replay_perspective(&mut self, micros: u64, perspective: &str) -> Result<(), String> {
        let at = self.stamp(micros)?;
        self.presenter
            .replay_perspective(at, parse_perspective(perspective)?)
            .map_err(|e| e.to_string())
    }
}

#[cfg(target_arch = "wasm32")]
#[wasm_bindgen]
impl WebClient {
    pub async fn attach_canvas(
        &mut self,
        canvas: web_sys::HtmlCanvasElement,
    ) -> Result<(), String> {
        let dims = [canvas.width().max(1), canvas.height().max(1)];
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
        let surface = instance
            .create_surface(wgpu::SurfaceTarget::Canvas(canvas))
            .map_err(|e| e.to_string())?;
        let adapter = instance
            .request_adapter(&wgpu::RequestAdapterOptions {
                compatible_surface: Some(&surface),
                power_preference: wgpu::PowerPreference::HighPerformance,
                ..Default::default()
            })
            .await
            .map_err(|e| e.to_string())?;
        let required_features = gemdota2_render::Tier::choose(adapter.features())
            .map_or(wgpu::Features::empty(), gemdota2_render::Tier::feature);
        let (device, queue) = adapter
            .request_device(&wgpu::DeviceDescriptor {
                required_features,
                ..Default::default()
            })
            .await
            .map_err(|e| e.to_string())?;
        let mut config = surface
            .get_default_config(&adapter, dims[0], dims[1])
            .ok_or("unsupported WebGPU canvas")?;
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
            gemdota2_render::Batching::Indirect,
        );
        self.canvas = Some(WebCanvas {
            surface,
            device,
            queue,
            config,
            format,
        });
        Ok(())
    }

    pub fn present(&mut self, micros: u64) -> Result<bool, String> {
        let at = self.stamp(micros)?;
        let Some(web) = &self.canvas else {
            return Ok(false);
        };
        use wgpu::CurrentSurfaceTexture as Status;
        let frame = match web.surface.get_current_texture() {
            Status::Success(frame) | Status::Suboptimal(frame) => frame,
            _ => return Ok(false),
        };
        let target = frame.texture.create_view(&wgpu::TextureViewDescriptor {
            format: Some(web.format),
            ..Default::default()
        });
        let drew = self
            .presenter
            .present(at, &target)
            .map_err(|e| e.to_string())?
            .is_some();
        web.queue.present(frame);
        Ok(drew)
    }

    pub fn attach_audio(&mut self, rate: u32) -> Result<BrowserDevice, String> {
        BrowserDevice::attach(self.presenter.supervisor_mut(), rate).map_err(str::to_owned)
    }
}

fn parse_perspective(name: &str) -> Result<Perspective, String> {
    match name {
        "radiant" => Ok(Perspective::Team(Team::Radiant)),
        "dire" => Ok(Perspective::Team(Team::Dire)),
        "spectator" => Ok(Perspective::Spectator),
        _ => Err("perspective must be radiant, dire, or spectator".into()),
    }
}

const _: () = assert!(
    !cfg!(gemdota_product) || (gemdota2_engine::api::PRODUCT_SAFE && gemdota2_render::PRODUCT_SAFE),
    "DotaOSS product cannot contain test features"
);

#[cfg(target_arch = "wasm32")]
mod audio;
#[cfg(target_arch = "wasm32")]
pub use audio::BrowserDevice;
