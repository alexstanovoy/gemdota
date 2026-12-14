//! Headless Vulkan native capture backend (`NativeHarness`).
use super::{CaptureBackend, CaptureError, CaptureSpec, FrameCapture, FrameSpec};
use gemdota2_assets::{
    Cache, Descriptor, Request,
    web::{Budget, Manifest},
};
use gemdota2_engine::api::{Clock, Instant, Manual};
use gemdota2_feed::Match;
use gemdota2_present::{Client, Presenter, capture::execute_capture, feed_all_shards, gpu};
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
        let ctx = pollster::block_on(gpu::request_headless(Some("gemdota2-native-capture"), true))
            .map_err(|e| CaptureError::Gpu(e.to_string()))?;
        let tier = ctx
            .tier
            .ok_or_else(|| CaptureError::Gpu("missing required compression tier".into()))?;
        Ok(Self {
            device: ctx.device,
            queue: ctx.queue,
            adapter_info: ctx.info,
            tier,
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
        gpu::asset_tier(self.tier)
    }

    #[must_use]
    pub fn device(&self) -> &wgpu::Device {
        &self.device
    }

    #[must_use]
    pub fn queue(&self) -> &wgpu::Queue {
        &self.queue
    }

    /// Execute `spec` on an already-constructed `Presenter` (live `dotaoss_server` or `.drp` recording)
    /// through the ONE unified `execute_capture` pipeline.
    pub fn capture_presenter(
        &self,
        presenter: &mut Presenter,
        base: Instant,
        spec: &CaptureSpec,
    ) -> Result<FrameCapture, CaptureError> {
        pollster::block_on(execute_capture(
            presenter,
            base,
            &self.device,
            &self.queue,
            wgpu::TextureFormat::Rgba8UnormSrgb,
            spec,
            self.name(),
        ))
        .map_err(|e| CaptureError::Present(e.to_string()))
    }
}

impl CaptureBackend for NativeHarness {
    fn name(&self) -> &'static str {
        "native-vulkan"
    }

    fn capture(&self, spec: &FrameSpec) -> Result<FrameCapture, CaptureError> {
        let mut clock = Clock::new(Manual::default());
        let base = clock
            .now()
            .map_err(|e| CaptureError::Present(format!("clock: {e:?}")))?;
        let session = if spec.scene.is_match() {
            let replay_bytes = spec.load_replay_bytes()?;
            Match::recording(replay_bytes, base, spec.perspective.to_engine())
                .map_err(|e| CaptureError::Replay(e.to_string()))?
        } else {
            Match::network()
        };
        let mut presenter = Presenter::new(session, base, spec.viewport);
        mount_pack_any(presenter.client_mut(), base, &spec.pack_dir)?;
        let cap_spec = spec.to_capture_spec();
        self.capture_presenter(&mut presenter, base, &cap_spec)
    }
}

/// Mount either a native `Cache` directory (`pack.desc` + `.index` + `.shard`)
/// or an HTTP-206 web bundle directory (`pack.desc` + `pack.manifest` + `pack.bin`).
pub fn mount_pack_any(
    client: &mut Client,
    at: Instant,
    pack_dir: &Path,
) -> Result<(), CaptureError> {
    let cache = Cache::new(pack_dir);
    if let Ok((desc, pack)) = cache.open_descriptor() {
        feed_all_shards(client, at, Arc::new(pack), Some(desc), |p, req| {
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
    let epoch = client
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
        client
            .on_pack_ready(at, completion)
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
