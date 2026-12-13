//! Headless Vulkan native capture backend (`NativeHarness`).
use super::{CaptureBackend, CaptureError, FrameCapture, FrameSpec};
use gemdota2_assets::{
    Cache, Descriptor, Request,
    web::{Budget, Manifest},
};
use gemdota2_engine::api::{Clock, Instant, Manual};
use gemdota2_feed::Match;
use gemdota2_present::{Presenter, capture::execute_capture, feed_all_shards};
use std::{
    fs::{self, File},
    io::{Read, Seek, SeekFrom},
    path::Path,
    sync::Arc,
};

/// Headless native Vulkan deterministic capture harness.
pub struct NativeHarness {
    device: wgpu::Device,
    queue: wgpu::Queue,
    adapter_info: wgpu::AdapterInfo,
    tier: gemdota2_render::Tier,
}

impl NativeHarness {
    pub fn new() -> Result<Self, CaptureError> {
        pollster::block_on(async {
            let instance =
                wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
            let adapter = instance
                .request_adapter(&wgpu::RequestAdapterOptions {
                    power_preference: wgpu::PowerPreference::HighPerformance,
                    ..Default::default()
                })
                .await
                .map_err(|e| CaptureError::Gpu(format!("request Vulkan adapter: {e}")))?;
            let adapter_info = adapter.get_info();
            let tier = gemdota2_render::Tier::choose(adapter.features())
                .map_err(|e| CaptureError::Gpu(format!("choose texture tier: {e}")))?;
            let (device, queue) = adapter
                .request_device(&wgpu::DeviceDescriptor {
                    label: Some("gemdota2-native-capture"),
                    required_features: tier.feature(),
                    required_limits: wgpu::Limits::default(),
                    ..Default::default()
                })
                .await
                .map_err(|e| CaptureError::Gpu(format!("request Vulkan device: {e}")))?;
            Ok(Self {
                device,
                queue,
                adapter_info,
                tier,
            })
        })
    }

    #[must_use]
    pub fn adapter_info(&self) -> &wgpu::AdapterInfo {
        &self.adapter_info
    }

    #[must_use]
    pub fn tier(&self) -> gemdota2_render::Tier {
        self.tier
    }

    #[must_use]
    pub fn asset_tier(&self) -> gemdota2_assets::Tier {
        match self.tier {
            gemdota2_render::Tier::Bc => gemdota2_assets::Tier::Bc,
            gemdota2_render::Tier::Astc => gemdota2_assets::Tier::Astc,
            gemdota2_render::Tier::Etc2 => gemdota2_assets::Tier::Etc2,
        }
    }
}

impl CaptureBackend for NativeHarness {
    fn name(&self) -> &'static str {
        "native-vulkan"
    }

    fn capture(&self, spec: &FrameSpec) -> Result<FrameCapture, CaptureError> {
        let replay_bytes = spec.load_replay_bytes()?;
        let mut clock = Clock::new(Manual::default());
        let base = clock
            .now()
            .map_err(|e| CaptureError::Present(format!("clock: {e:?}")))?;
        let session = Match::recording(replay_bytes, base, spec.perspective.to_engine())
            .map_err(|e| CaptureError::Replay(e.to_string()))?;
        let mut presenter = Presenter::new(session, base, spec.viewport);
        mount_pack_any(&mut presenter, base, &spec.pack_dir)?;
        let cap_spec = spec.to_capture_spec();
        pollster::block_on(execute_capture(
            &mut presenter,
            base,
            &self.device,
            &self.queue,
            wgpu::TextureFormat::Rgba8UnormSrgb,
            &cap_spec,
            self.name(),
        ))
        .map_err(|e| CaptureError::Present(e.to_string()))
    }
}

/// Mount either a native `Cache` directory (`pack.desc` + `.index` + `.shard`)
/// or an HTTP-206 web bundle directory (`pack.desc` + `pack.manifest` + `pack.bin`).
fn mount_pack_any(
    presenter: &mut Presenter,
    at: Instant,
    pack_dir: &Path,
) -> Result<(), CaptureError> {
    let cache = Cache::new(pack_dir);
    if let Ok((desc, pack)) = cache.open_descriptor() {
        feed_all_shards(presenter, at, Arc::new(pack), Some(desc), |p, req| {
            cache.load(p, req)
        })
        .map_err(|e| {
            CaptureError::Pack(format!("mount native cache {}: {e}", pack_dir.display()))
        })?;
        return Ok(());
    }
    let desc_bytes = fs::read(pack_dir.join("pack.desc"))?;
    let manifest_bytes = fs::read(pack_dir.join("pack.manifest"))?;
    let desc = Descriptor::decode(&desc_bytes)
        .map_err(|e| CaptureError::Pack(format!("decode pack.desc: {e}")))?;
    let manifest = Manifest::decode(&manifest_bytes, desc.identity, Budget::MATCH)
        .map_err(|e| CaptureError::Pack(format!("decode pack.manifest: {e}")))?;
    let mut bin = File::open(pack_dir.join("pack.bin"))?;
    let idx_range = manifest.index();
    let idx_bytes = read_file_range(&mut bin, idx_range.offset(), idx_range.byte_len())?;
    let web_pack = manifest
        .open(206, &idx_range.content_range(), &idx_bytes)
        .map_err(|e| CaptureError::Pack(format!("open web pack index: {e}")))?;
    if web_pack.pack().graph() != desc.graph {
        return Err(CaptureError::Pack(
            "pack graph mismatch with descriptor".into(),
        ));
    }
    let epoch = presenter
        .mount_pack(at, web_pack.shared(), Some(desc))
        .map_err(|e| CaptureError::Pack(format!("mount web pack: {e}")))?;
    let requests: Vec<Request> = web_pack.pack().requests(epoch).collect();
    for req in requests {
        let range = web_pack
            .range(req)
            .map_err(|e| CaptureError::Pack(format!("shard range: {e}")))?;
        let bytes = read_file_range(&mut bin, range.offset(), range.byte_len())?;
        let completion = web_pack
            .decode(req, 206, &range.content_range(), &bytes)
            .map_err(|e| CaptureError::Pack(format!("decode web shard: {e}")))?;
        presenter
            .on_pack_ready(completion)
            .map_err(|e| CaptureError::Pack(format!("publish web shard: {e}")))?;
    }
    Ok(())
}

fn read_file_range(file: &mut File, offset: u64, len: usize) -> Result<Vec<u8>, CaptureError> {
    file.seek(SeekFrom::Start(offset))?;
    let mut buf = vec![0_u8; len];
    file.read_exact(&mut buf)?;
    Ok(buf)
}
