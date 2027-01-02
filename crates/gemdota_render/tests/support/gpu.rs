use gemdota_render::{Batching, Config, PageFormat, Tier, to_wgpu_format};
use std::sync::OnceLock;

/// The only adapter of the process. Two threads looking for one at once crash in the driver.
fn adapter() -> wgpu::Adapter {
    static FOUND: OnceLock<wgpu::Adapter> = OnceLock::new();
    FOUND
        .get_or_init(|| {
            let instance =
                wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
            let options = wgpu::RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::HighPerformance,
                ..Default::default()
            };
            pollster::block_on(instance.request_adapter(&options)).expect("WebGPU adapter")
        })
        .clone()
}

pub async fn device() -> (wgpu::Device, wgpu::Queue) {
    let adapter = adapter();
    let available = adapter.features();
    let tier = Tier::choose(available).expect("compressed texture tier");
    eprintln!("adapter {:?}, tier {tier:?}", adapter.get_info());
    let (device, queue) = adapter
        .request_device(&wgpu::DeviceDescriptor {
            required_features: tier.feature() | (available & wgpu::Features::TIMESTAMP_QUERY),
            memory_hints: wgpu::MemoryHints::MemoryUsage,
            ..Default::default()
        })
        .await
        .expect("core limits");
    // Keep each device until the process ends: destroying one while another thread ends hangs the driver.
    Box::leak(Box::new((device.clone(), queue.clone())));
    (device, queue)
}

pub fn config(size: [u32; 2], batching: Batching) -> Config {
    Config {
        size,
        format: PageFormat::Rgba8UnormSrgb,
        shadow_size: size[1].next_power_of_two(),
        batching,
        timestamps: true,
        max_bytes: 256 << 20,
    }
}

pub fn output(device: &wgpu::Device, config: Config) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some("headless"),
        size: wgpu::Extent3d {
            width: config.size[0],
            height: config.size[1],
            depth_or_array_layers: 1,
        },
        format: to_wgpu_format(config.format),
        usage: wgpu::TextureUsages::COPY_SRC | wgpu::TextureUsages::RENDER_ATTACHMENT,
        dimension: wgpu::TextureDimension::D2,
        sample_count: 1,
        mip_level_count: 1,
        view_formats: &[],
    })
}
