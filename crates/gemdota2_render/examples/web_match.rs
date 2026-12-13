//! Display the private, native-built workload through a real WebGPU canvas.
#![cfg(target_arch = "wasm32")]
mod fixture;
use gemdota2_render::{Renderer, Tier, View};
use wasm_bindgen::prelude::*;

#[wasm_bindgen]
pub struct Match {
    renderer: Renderer,
    hud: Vec<gemdota2_render::panorama::Publication>,
    view: View,
    surface: wgpu::Surface<'static>,
    queue: wgpu::Queue,
    format: wgpu::TextureFormat,
    summary: String,
}

#[wasm_bindgen]
pub async fn open_match(
    canvas: web_sys::HtmlCanvasElement,
    bytes: &[u8],
) -> Result<Match, JsValue> {
    console_error_panic_hook::set_once();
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
    let features = adapter.features();
    let tier = Tier::choose(features).map_err(|e| e.to_string())?;
    if tier != Tier::Bc {
        return Err("this measurement fixture requires its original BC tier".into());
    }
    let (device, queue) = adapter
        .request_device(&wgpu::DeviceDescriptor {
            required_features: tier.feature()
                | features.intersection(wgpu::Features::TIMESTAMP_QUERY),
            ..Default::default()
        })
        .await
        .map_err(|e| e.to_string())?;
    let [w, h] = fixture::SIZE;
    let mut config = surface
        .get_default_config(&adapter, w, h)
        .ok_or("unsupported surface")?;
    let format = config.format.add_srgb_suffix();
    if config.format != format {
        config.view_formats.push(format);
    }
    surface.configure(&device, &config);
    let guard = device.push_error_scope(wgpu::ErrorFilter::Validation);
    let scene = fixture::Fixture::decode(bytes)?;
    let page_format =
        gemdota2_render::from_wgpu_format(format).ok_or("unsupported surface format")?;
    let renderer = scene.build(&device, &queue, page_format, true)?;
    if let Some(error) = guard.pop().await {
        return Err(error.to_string().into());
    }
    let summary = format!(
        "{w}×{h} {format:?} {tier:?}, {} bodies, {} sprites, {} HUD quads, {} GPU bytes, timestamp feature {}",
        scene.units.iter().map(|u| u.slots.len()).sum::<usize>(),
        scene.rows.len() / size_of::<gemdota2_render::particles::Particle>(),
        scene.hud[0].length,
        renderer.resident_bytes(),
        renderer.timestamps_available()
    );
    Ok(Match {
        renderer,
        view: scene.views[0],
        hud: scene.hud,
        surface,
        queue,
        format,
        summary,
    })
}

#[wasm_bindgen]
impl Match {
    pub fn summary(&self) -> String {
        self.summary.clone()
    }
    pub fn draw(&mut self, index: u32) -> Result<f64, JsValue> {
        use wgpu::CurrentSurfaceTexture as Status;
        let frame = match self.surface.get_current_texture() {
            Status::Success(frame) | Status::Suboptimal(frame) => frame,
            _ => return Err("frame unavailable".into()),
        };
        let target = frame.texture.create_view(&wgpu::TextureViewDescriptor {
            format: Some(self.format),
            ..Default::default()
        });
        fixture::sample(&mut self.renderer, self.view, &target, index, &self.hud)
            .map_err(|e| e.to_string())?;
        self.queue.present(frame);
        Ok(self
            .renderer
            .take_timing()
            .map_or(-1., |v| v.span_ns as f64 / 1e6))
    }
}
