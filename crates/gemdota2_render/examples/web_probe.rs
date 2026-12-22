//! WebGPU capability and correctness check for a secure origin. This is an
//! analytic scene. Run the direct path first on new devices.
#![cfg(target_arch = "wasm32")]

use gemdota2_render::*;
use wasm_bindgen::prelude::*;
use web_sys::HtmlCanvasElement;
use wgpu::{CurrentSurfaceTexture, TextureUsages};

const UNIT: i32 = 65536;
const IDENTITY: [[f32; 4]; 4] = [
    [1., 0., 0., 0.],
    [0., 1., 0., 0.],
    [0., 0., 1., 0.],
    [0., 0., 0., 1.],
];

#[wasm_bindgen]
pub async fn probe(canvas: HtmlCanvasElement, indirect: bool) -> Result<Probe, JsValue> {
    console_error_panic_hook::set_once();
    let [width, height] = [canvas.width(), canvas.height()];
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    let surface = instance
        .create_surface(wgpu::SurfaceTarget::Canvas(canvas))
        .map_err(|e| e.to_string())?;
    let adapter = instance
        .request_adapter(&wgpu::RequestAdapterOptions {
            compatible_surface: Some(&surface),
            ..Default::default()
        })
        .await
        .map_err(|e| e.to_string())?;
    let features = adapter.features();
    let tier = Tier::choose(features).map_err(|e| e.to_string())?;
    let (device, queue) = adapter
        .request_device(&wgpu::DeviceDescriptor {
            required_features: tier.feature()
                | features.intersection(wgpu::Features::TIMESTAMP_QUERY),
            ..Default::default()
        })
        .await
        .map_err(|e| e.to_string())?;
    let mut swap = surface
        .get_default_config(&adapter, width, height)
        .ok_or("no canvas configuration")?;
    swap.usage |= TextureUsages::COPY_SRC;
    let format = swap.format.add_srgb_suffix();
    if format != swap.format {
        swap.view_formats.push(format);
    }
    surface.configure(&device, &swap);
    let batching = if indirect {
        Batching::Indirect
    } else {
        Batching::Direct
    };
    let config = Config {
        size: [width, height],
        format: from_wgpu_format(format).map_err(|e| e.to_string())?,
        shadow_size: 256,
        batching,
        timestamps: true,
        max_bytes: 128 << 20,
    };
    let guard = device.push_error_scope(wgpu::ErrorFilter::Validation);
    let mut renderer = setup(&device, &queue, config).map_err(|e| e.to_string())?;
    if let Some(error) = guard.pop().await {
        return Err(error.to_string().into());
    }
    let (frame, output) = acquire(&surface, format)?;
    let view = View {
        environment: None,
        view_projection: IDENTITY,
        light_projection: IDENTITY,
        sample: Sample::at(
            GameTime::from_micros(0),
            GameTime::from_micros(-1),
            GameTime::from_micros(1),
        )
        .unwrap(),
        eye: [0, 0, UNIT],
        light_direction: [0., 0., 1.],
        sun: [1.; 3],
        ambient: [0.; 3],
        fog_bounds: [-1., -1., 2., 2.],
        fog_light: 0.,
        exposure: 1.,
    };
    let stats = renderer.draw(view, &output).map_err(|e| e.to_string())?;
    let image = renderer
        .snapshot(&frame.texture)
        .await
        .map_err(|e| e.to_string())?;
    queue.present(frame);
    let bgra = format == wgpu::TextureFormat::Bgra8UnormSrgb;
    for (i, color) in image.color.as_chunks::<4>().0.iter().enumerate() {
        let x = i as u32 % width;
        if x == 0 || x + 1 == width {
            let expected = if x == 0 {
                [0, 0, 0, 255]
            } else if bgra {
                [0, 0, 255, 255]
            } else {
                [255, 0, 0, 255]
            };
            if *color != expected {
                return Err(format!("fog/color at {i} = {color:?}").into());
            }
        }
    }
    if !image.depth.iter().all(|z| *z == 0.25_f32.to_bits()) || image.draws[1].visible != [[64, 0]]
    {
        return Err("incorrect depth or visible slot".into());
    }
    let report = format!(
        "{:?} {tier:?} {width}×{height} {format:?} {batching:?} draws={} timestamps={} bytes={} storage={}",
        adapter.get_info(),
        stats.draws,
        renderer.timestamps_available(),
        renderer.resident_bytes(),
        device.limits().max_storage_buffer_binding_size
    );
    Ok(Probe {
        renderer,
        surface,
        queue,
        view,
        format,
        report,
    })
}

fn acquire(
    surface: &wgpu::Surface<'_>,
    format: wgpu::TextureFormat,
) -> Result<(wgpu::SurfaceTexture, wgpu::TextureView), JsValue> {
    let frame = match surface.get_current_texture() {
        CurrentSurfaceTexture::Success(frame) | CurrentSurfaceTexture::Suboptimal(frame) => frame,
        _ => return Err("cannot acquire WebGPU canvas".into()),
    };
    let output = frame.texture.create_view(&wgpu::TextureViewDescriptor {
        format: Some(format),
        ..Default::default()
    });
    Ok((frame, output))
}

#[wasm_bindgen]
pub struct Probe {
    renderer: Renderer,
    surface: wgpu::Surface<'static>,
    queue: wgpu::Queue,
    view: View,
    format: wgpu::TextureFormat,
    report: String,
}

#[wasm_bindgen]
impl Probe {
    pub fn report(&self) -> String {
        self.report.clone()
    }

    /// One motion sample per host animation frame, no synchronous readback.
    pub fn draw(&mut self, fraction: u16) -> Result<(), JsValue> {
        let (frame, output) = acquire(&self.surface, self.format)?;
        self.view.sample = Sample::from_q16(fraction);
        self.renderer
            .draw(self.view, &output)
            .map_err(|e| e.to_string())?;
        self.queue.present(frame);
        while self.renderer.take_timing().is_some() {}
        Ok(())
    }
}

fn setup(device: &wgpu::Device, queue: &wgpu::Queue, config: Config) -> Result<Renderer, Error> {
    let vertices = [[-1, -1], [1, -1], [1, 1], [-1, 1]].map(|[x, y]| Vertex {
        position: [x * UNIT, y * UNIT, UNIT / 2],
        normal: [0., 0., 1.],
        tangent: [1., 0., 0., 1.],
        uv: [0.5; 2],
        joints: [0; 8],
        weights: [4096; 8],
        blend: [1., 0., 0., 0.],
        softness: [0.5; 4],
        paint: [1.; 4],
        face: 0,
    });
    let page = Page {
        size: [1, 1],
        display: [1, 1],
        layers: 1,
        mips: 1,
        format: PageFormat::Rgba8UnormSrgb,
        data: &[255, 0, 0, 255],
    };
    let material = Material {
        casts_shadow: true,
        ..Material::unlit(Image {
            page: PageId::new(0),
            layer: 0,
        })
    };
    let part = Part {
        vertices: &vertices,
        indices: &[0, 1, 2, 0, 2, 3],
        material: MaterialId::new(0),
        near: 0,
        far: None,
    };
    let model = Model {
        capacity: 65,
        bones: 1,
        faces: 0,
        parts: &[part],
    };
    let mut renderer = Renderer::new(
        device,
        queue,
        config,
        &Scene {
            first_sequence: 0,
            epoch: Epoch::new(1),
            pages: &[page],
            materials: &[material],
            models: &[model],
            fog_size: [2, 1],
            overlay: None,
        },
    )?;
    let transform = |x| Transform {
        origin: [x, 0, 0],
        ..Transform::IDENTITY
    };
    let instance = Instance {
        from: transform(-UNIT),
        to: transform(UNIT),
        radius: 2,
        tint: [1.; 4],
    };
    let away = Instance {
        from: transform(10 * UNIT),
        to: transform(10 * UNIT),
        ..instance
    };
    let id = |slot| InstanceId {
        slot,
        model: ModelId::new(0),
        generation: 1,
    };
    let mut bone = Bone::IDENTITY;
    bone.0[2][3] = -UNIT / 4;
    renderer.apply(Batch {
        epoch: Epoch::new(1),
        sequence: 0,
        changes: &[
            Delta::Spawn(id(0), away, &[bone]),
            Delta::Spawn(id(64), instance, &[bone]),
            Delta::Fog {
                origin: [0, 0],
                size: [2, 1],
                visibility: &[0, 255],
            },
        ],
    })?;
    Ok(renderer)
}
