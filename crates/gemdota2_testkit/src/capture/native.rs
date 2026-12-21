//! Headless Vulkan native capture backend (`NativeHarness`).
use super::{CaptureBackend, CaptureError, CaptureSpec, FrameCapture, FrameSpec};
use gemdota2_assets::{Cache, Completion, Pack, Request};
use gemdota2_engine::api::{Clock, Instant, Manual};
use gemdota2_feed::Match;
use gemdota2_present::{
    Client, Presenter,
    capture::{
        CaptureSession, PreparedCaptureCpu, execute_capture, execute_capture_cached,
        execute_prepared_capture_cached, prepare_capture_cpu,
    },
    gpu,
};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

const MAX_CACHED_PACKS: usize = 8;
const MAX_DECODE_WORKERS: usize = 12;
const MAX_PREP_WORKERS: usize = 12;
const PREP_CHUNK_SIZE: usize = 12;

struct LoadedPack {
    current_hash: [u8; 32],
    pack: Arc<Pack>,
    bundles: Vec<Completion>,
}

/// Headless native Vulkan deterministic capture harness.
pub struct NativeHarness {
    device: wgpu::Device,
    queue: wgpu::Queue,
    adapter_info: wgpu::AdapterInfo,
    tier: gemdota2_render::Tier,
    session: Mutex<CaptureSession>,
    packs: Mutex<BTreeMap<PathBuf, Arc<LoadedPack>>>,
}

impl NativeHarness {
    pub fn new() -> Result<Self, CaptureError> {
        let ctx = pollster::block_on(gpu::request_headless(Some("gemdota2-native-capture"), true))
            .map_err(|e| CaptureError::Gpu(e.to_string()))?;
        let tier = ctx
            .tier
            .ok_or_else(|| CaptureError::Gpu("missing required compression tier".into()))?;
        let session = CaptureSession::new(ctx.device.clone(), ctx.queue.clone());
        Ok(Self {
            device: ctx.device,
            queue: ctx.queue,
            adapter_info: ctx.info,
            tier,
            session: Mutex::new(session),
            packs: Mutex::new(BTreeMap::new()),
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

    /// Return a cloned handle to the shared `RenderDevice` (reusing compiled shaders,
    /// layouts, pipelines, and content-addressed immutable texture views across tests).
    #[must_use]
    pub fn render_device(&self) -> gemdota2_render::RenderDevice {
        self.session
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .render_device()
            .clone()
    }

    /// Mount a cached Pack v13/v14 store into `client`, decoding bundles from disk once
    /// per content-addressed `current.json` digest and rebinding cached completions thereafter.
    pub fn mount_pack_cached(
        &self,
        client: &mut Client,
        at: Instant,
        pack_dir: &Path,
    ) -> Result<(), CaptureError> {
        let loaded = self.load_pack_cached(pack_dir)?;
        mount_loaded_pack(client, at, &loaded)
    }

    /// Execute `spec` on an already-constructed `Presenter` (live `dotaoss_server` or `.drp` recording)
    /// through the ONE unified `execute_capture` pipeline, reusing immutable session caches.
    pub fn capture_presenter(
        &self,
        presenter: &mut Presenter,
        base: Instant,
        spec: &CaptureSpec,
    ) -> Result<FrameCapture, CaptureError> {
        let mut session = self
            .session
            .lock()
            .map_err(|_| CaptureError::Present("capture session lock poisoned".into()))?;
        pollster::block_on(execute_capture_cached(
            &mut session,
            presenter,
            base,
            wgpu::TextureFormat::Rgba8UnormSrgb,
            spec,
            self.name(),
        ))
        .map_err(|e| CaptureError::Present(e.to_string()))
    }

    /// Execute a completely cold, uncached single-frame capture (fresh pack decode,
    /// fresh hydration, fresh `RenderDevice` & `Renderer`) for cold-vs-warm proof tests.
    pub fn capture_cold(&self, spec: &FrameSpec) -> Result<FrameCapture, CaptureError> {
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

    fn load_pack_cached(&self, pack_dir: &Path) -> Result<Arc<LoadedPack>, CaptureError> {
        let canonical = fs::canonicalize(pack_dir).unwrap_or_else(|_| pack_dir.to_path_buf());
        let cur_bytes = fs::read(canonical.join("current.json"))?;
        let current_hash = *blake3::hash(&cur_bytes).as_bytes();
        if let Ok(guard) = self.packs.lock()
            && let Some(cached) = guard.get(&canonical)
            && cached.current_hash == current_hash
        {
            return Ok(Arc::clone(cached));
        }
        let loaded = Arc::new(decode_pack_any(&canonical, current_hash)?);
        if let Ok(mut guard) = self.packs.lock() {
            if guard.len() >= MAX_CACHED_PACKS {
                guard.clear();
            }
            guard.insert(canonical, Arc::clone(&loaded));
        }
        Ok(loaded)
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
        let loaded = self.load_pack_cached(&spec.pack_dir)?;
        mount_loaded_pack(presenter.client_mut(), base, &loaded)?;
        let cap_spec = spec.to_capture_spec();
        self.capture_presenter(&mut presenter, base, &cap_spec)
    }

    fn capture_batch(&self, specs: &[FrameSpec]) -> Result<Vec<FrameCapture>, CaptureError> {
        if specs.is_empty() {
            return Ok(Vec::new());
        }
        if specs.len() == 1 {
            return Ok(vec![self.capture(&specs[0])?]);
        }

        // Pre-resolve cached packs, shared HydrationCaches, and unique replay files once.
        let mut loaded_packs: Vec<Arc<LoadedPack>> = Vec::with_capacity(specs.len());
        let mut hyd_caches = Vec::with_capacity(specs.len());
        let mut replay_cache: BTreeMap<PathBuf, Arc<[u8]>> = BTreeMap::new();
        {
            for spec in specs {
                loaded_packs.push(self.load_pack_cached(&spec.pack_dir)?);
                if spec.scene.is_match()
                    && spec.replay_bytes.is_none()
                    && let Some(path) = &spec.replay_path
                    && !replay_cache.contains_key(path)
                {
                    let bytes: Arc<[u8]> = fs::read(path)?.into();
                    replay_cache.insert(path.clone(), bytes);
                }
            }
            let mut session = self
                .session
                .lock()
                .map_err(|_| CaptureError::Present("capture session lock poisoned".into()))?;
            for loaded in &loaded_packs {
                hyd_caches.push(session.hydration_cache(loaded.pack.graph()));
            }
        }

        let build_cpu = |idx: usize| -> Result<PreparedCaptureCpu, CaptureError> {
            let spec = &specs[idx];
            let mut clock = Clock::new(Manual::default());
            let base = clock
                .now()
                .map_err(|e| CaptureError::Present(format!("clock: {e:?}")))?;
            let match_session = if spec.scene.is_match() {
                let replay_bytes = if let Some(bytes) = &spec.replay_bytes {
                    bytes.clone()
                } else if let Some(path) = &spec.replay_path
                    && let Some(cached) = replay_cache.get(path)
                {
                    cached.to_vec()
                } else {
                    spec.load_replay_bytes()?
                };
                Match::recording(replay_bytes, base, spec.perspective.to_engine())
                    .map_err(|e| CaptureError::Replay(e.to_string()))?
            } else {
                Match::network()
            };
            let mut presenter = Presenter::new(match_session, base, spec.viewport);
            mount_loaded_pack(presenter.client_mut(), base, &loaded_packs[idx])?;
            presenter.set_hydration_cache(Arc::clone(&hyd_caches[idx]));
            prepare_capture_cpu(presenter, base, spec.to_capture_spec())
                .map_err(|e| CaptureError::Present(e.to_string()))
        };

        let mut out = Vec::with_capacity(specs.len());
        let mut start = 0usize;
        // If the first spec's HydrationCache is cold, warm it on index 0 before fanning out
        // so parallel workers share the parsed PanoramaShared/Audio/Particles without duplication.
        if !hyd_caches[0].is_panorama_warm() {
            let prepared = build_cpu(0)?;
            let mut session = self
                .session
                .lock()
                .map_err(|_| CaptureError::Present("capture session lock poisoned".into()))?;
            let cap = pollster::block_on(execute_prepared_capture_cached(
                &mut session,
                prepared,
                wgpu::TextureFormat::Rgba8UnormSrgb,
                self.name(),
            ))
            .map_err(|e| CaptureError::Present(e.to_string()))?;
            out.push(cap);
            start = 1;
        }

        while start < specs.len() {
            let end = (start + PREP_CHUNK_SIZE).min(specs.len());
            let chunk_len = end - start;
            let workers = std::thread::available_parallelism()
                .map_or(4, |n| n.get())
                .clamp(1, MAX_PREP_WORKERS)
                .min(chunk_len);
            let next = std::sync::atomic::AtomicUsize::new(0);
            let prepared_slots: Mutex<Vec<Option<Result<PreparedCaptureCpu, CaptureError>>>> =
                Mutex::new((0..chunk_len).map(|_| None).collect());
            std::thread::scope(|scope| {
                for _ in 0..workers {
                    scope.spawn(|| {
                        loop {
                            let local = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                            if local >= chunk_len {
                                break;
                            }
                            let res = build_cpu(start + local);
                            if let Ok(mut guard) = prepared_slots.lock() {
                                guard[local] = Some(res);
                            }
                        }
                    });
                }
            });
            let mut guard = prepared_slots
                .into_inner()
                .map_err(|_| CaptureError::Present("capture prep slots poisoned".into()))?;
            let mut session = self
                .session
                .lock()
                .map_err(|_| CaptureError::Present("capture session lock poisoned".into()))?;
            for slot in &mut guard {
                let prepared = slot
                    .take()
                    .ok_or_else(|| CaptureError::Present("missing prepared capture".into()))??;
                let cap = pollster::block_on(execute_prepared_capture_cached(
                    &mut session,
                    prepared,
                    wgpu::TextureFormat::Rgba8UnormSrgb,
                    self.name(),
                ))
                .map_err(|e| CaptureError::Present(e.to_string()))?;
                out.push(cap);
            }
            start = end;
        }
        Ok(out)
    }
}

fn mount_loaded_pack(
    client: &mut Client,
    at: Instant,
    loaded: &LoadedPack,
) -> Result<(), CaptureError> {
    let epoch = client
        .mount_pack(at, Arc::clone(&loaded.pack))
        .map_err(|e| CaptureError::Pack(format!("mount cached pack: {e}")))?;
    let requests: Vec<Request> = loaded.pack.requests(epoch).collect();
    if requests.len() != loaded.bundles.len() {
        return Err(CaptureError::Pack("cached bundle count mismatch".into()));
    }
    for (req, stored) in requests.into_iter().zip(&loaded.bundles) {
        let completion = stored
            .rebind(req)
            .map_err(|e| CaptureError::Pack(format!("rebind bucket {}: {e}", req.ordinal())))?;
        client
            .on_pack_ready(at, completion)
            .map_err(|e| CaptureError::Pack(format!("publish bucket {}: {e}", req.ordinal())))?;
    }
    Ok(())
}

/// Mount a unified Pack v13 CAS store directory (`current.json`, `roots/<b3>.gd2m`, `blobs/<b3>.gd2b`).
pub fn mount_pack_any(
    client: &mut Client,
    at: Instant,
    pack_dir: &Path,
) -> Result<(), CaptureError> {
    let cur_bytes = fs::read(pack_dir.join("current.json"))?;
    let current_hash = *blake3::hash(&cur_bytes).as_bytes();
    let loaded = decode_pack_any(pack_dir, current_hash)?;
    mount_loaded_pack(client, at, &loaded)
}

fn decode_pack_any(pack_dir: &Path, current_hash: [u8; 32]) -> Result<LoadedPack, CaptureError> {
    let cache = Cache::new(pack_dir);
    let pack = cache
        .open_current()
        .map_err(|e| CaptureError::Pack(format!("open pack store {}: {e}", pack_dir.display())))?;
    let pack = Arc::new(pack);
    let requests: Vec<Request> = pack.requests(gemdota2_assets::Epoch::new(1)).collect();
    let bundles = decode_bundles_parallel(&requests, |req| {
        cache
            .load(&pack, req)
            .map_err(|e| CaptureError::Pack(format!("decode bundle {}: {e}", req.ordinal())))
    })?;
    Ok(LoadedPack {
        current_hash,
        pack,
        bundles,
    })
}

fn decode_bundles_parallel<F>(
    requests: &[Request],
    decode: F,
) -> Result<Vec<Completion>, CaptureError>
where
    F: Fn(Request) -> Result<Completion, CaptureError> + Sync,
{
    if requests.len() <= 2 {
        return requests.iter().copied().map(decode).collect();
    }
    let workers = std::thread::available_parallelism()
        .map_or(4, |n| n.get())
        .clamp(1, MAX_DECODE_WORKERS)
        .min(requests.len());
    let next = std::sync::atomic::AtomicUsize::new(0);
    let results: Mutex<Vec<Option<Result<Completion, CaptureError>>>> =
        Mutex::new((0..requests.len()).map(|_| None).collect());
    std::thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(|| {
                loop {
                    let idx = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    if idx >= requests.len() {
                        break;
                    }
                    let res = decode(requests[idx]);
                    if let Ok(mut guard) = results.lock() {
                        guard[idx] = Some(res);
                    }
                }
            });
        }
    });
    let mut guard = results
        .into_inner()
        .map_err(|_| CaptureError::Pack("bundle decode results poisoned".into()))?;
    let mut out = Vec::with_capacity(requests.len());
    for slot in &mut guard {
        let res = slot
            .take()
            .ok_or_else(|| CaptureError::Pack("missing decoded bundle".into()))?;
        out.push(res?);
    }
    Ok(out)
}
