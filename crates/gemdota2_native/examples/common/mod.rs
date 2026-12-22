//! What the headless frame-time benchmarks share.

use gemdota2_assets::Compression;
use gemdota2_native::loader::NativePackLoader;
use gemdota2_present::api::{Clock, HostTime, Instant as EngineInstant, Presenter};
use std::time::Duration;

pub const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8UnormSrgb;

/// Simulated host time. Every stamp moves it on by `step`.
pub struct SimClock {
    clock: Clock<HostTime>,
    now: Duration,
    /// How far the next stamp moves.
    pub step: Duration,
}

impl SimClock {
    pub fn new(step: Duration) -> Self {
        Self {
            clock: Clock::new(HostTime::measured(Duration::ZERO)),
            now: Duration::ZERO,
            step,
        }
    }

    pub fn next(&mut self) -> EngineInstant {
        self.now += self.step;
        *self.clock.port_mut() = HostTime::measured(self.now);
        self.clock.now().expect("monotonic clock")
    }

    pub fn now_ns(&self) -> u64 {
        u64::try_from(self.now.as_nanos()).unwrap_or(u64::MAX)
    }
}

pub fn gpu_wait(device: &wgpu::Device) {
    device
        .poll(wgpu::PollType::Wait {
            submission_index: None,
            timeout: Some(Duration::from_secs(30)),
        })
        .expect("gpu wait");
}

pub fn pump_one(
    presenter: &mut Presenter,
    loader: &mut NativePackLoader,
    sim: &mut SimClock,
) -> usize {
    let done = loader.drain();
    let count = done.len();
    for (request, result) in done {
        let at = sim.next();
        match result {
            Ok(c) => {
                presenter.on_pack_ready(at, c).expect("publish pack shard");
            }
            Err(rejected) => {
                presenter
                    .on_pack_failed(at, request, rejected)
                    .expect("record failed pack shard");
            }
        }
    }
    if count > 0 {
        presenter.hydrate_pack(sim.next());
    }
    for bid in presenter.take_evicted_buckets() {
        loader.mark_evicted(bid.index());
    }
    for bid in presenter.take_released_blob_buckets() {
        loader.drop_cached(bid.index());
    }
    let (blocking, prefetch) = presenter.desired_shard_requests_prioritized();
    loader.sync_wants(sim.now_ns(), &blocking, &prefetch);
    count
}

/// The texture formats that `device` samples.
pub fn compression(device: &wgpu::Device) -> Compression {
    let features = device.features();
    Compression {
        bc: features.contains(wgpu::Features::TEXTURE_COMPRESSION_BC),
        astc: features.contains(wgpu::Features::TEXTURE_COMPRESSION_ASTC),
        etc2: features.contains(wgpu::Features::TEXTURE_COMPRESSION_ETC2),
    }
}

/// Frames go to this texture instead of a swapchain, so nothing waits for a display.
pub fn offscreen_target(device: &wgpu::Device, [width, height]: [u32; 2]) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some("bench-target"),
        size: wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: FORMAT,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    })
}
