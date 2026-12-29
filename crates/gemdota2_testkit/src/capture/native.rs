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
    sync::{Arc, Mutex, PoisonError},
};

const MAX_CACHED_PACKS: usize = 6;
const MAX_CACHED_PACK_BYTES: usize = 2560 << 20;
const MAX_DECODE_WORKERS: usize = 10;
const MAX_PREP_WORKERS: usize = 8;
const PREP_CHUNK_SIZE: usize = 8;

struct LoadedPack {
    current_hash: [u8; 32],
    pack: Arc<Pack>,
    bundles: Vec<Completion>,
    raw_bytes: usize,
}

struct CachedPackEntry {
    pack: Arc<LoadedPack>,
    last_used: u64,
}

struct PackCacheState {
    entries: BTreeMap<PathBuf, CachedPackEntry>,
    next_tick: u64,
    total_bytes: usize,
}

impl PackCacheState {
    const fn new() -> Self {
        Self {
            entries: BTreeMap::new(),
            next_tick: 0,
            total_bytes: 0,
        }
    }

    fn get(&mut self, canonical: &Path, current_hash: [u8; 32]) -> Option<Arc<LoadedPack>> {
        let tick = self.next_tick;
        let entry = self.entries.get_mut(canonical)?;
        if entry.pack.current_hash != current_hash {
            return None;
        }
        self.next_tick = tick.wrapping_add(1);
        entry.last_used = tick;
        Some(Arc::clone(&entry.pack))
    }

    fn insert(&mut self, canonical: PathBuf, loaded: Arc<LoadedPack>) {
        if let Some(old) = self.entries.remove(&canonical) {
            self.total_bytes = self.total_bytes.saturating_sub(old.pack.raw_bytes);
        }
        let tick = self.next_tick;
        self.next_tick = tick.wrapping_add(1);
        self.total_bytes = self.total_bytes.saturating_add(loaded.raw_bytes);
        self.entries.insert(
            canonical.clone(),
            CachedPackEntry {
                pack: loaded,
                last_used: tick,
            },
        );
        while self.entries.len() > 1
            && (self.entries.len() > MAX_CACHED_PACKS || self.total_bytes > MAX_CACHED_PACK_BYTES)
        {
            let Some(oldest_key) = self
                .entries
                .iter()
                .filter(|(k, _)| *k != &canonical)
                .min_by_key(|(_, v)| v.last_used)
                .map(|(k, _)| k.clone())
            else {
                break;
            };
            if let Some(removed) = self.entries.remove(&oldest_key) {
                self.total_bytes = self.total_bytes.saturating_sub(removed.pack.raw_bytes);
            }
        }
    }
}

/// Headless native Vulkan deterministic capture harness.
pub struct NativeHarness {
    device: wgpu::Device,
    queue: wgpu::Queue,
    adapter_info: wgpu::AdapterInfo,
    tier: gemdota2_render::Tier,
    session: Mutex<CaptureSession>,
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
        mount_pack_any(client, at, pack_dir)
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
            match spec.perspective.seat() {
                Some(seat) => {
                    Match::recording_as_seat(replay_bytes, base, spec.perspective.to_engine(), seat)
                }
                None => Match::recording(replay_bytes, base, spec.perspective.to_engine()),
            }
            .map_err(|e| CaptureError::Replay(e.to_string()))?
        } else {
            Match::network()
        };
        let mut presenter = Presenter::new(session, base, spec.viewport);
        let fresh = decode_pack_any(&spec.pack_dir, current_hash(&spec.pack_dir)?)?;
        mount_loaded_pack(presenter.client_mut(), base, &fresh)?;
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
            match spec.perspective.seat() {
                Some(seat) => {
                    Match::recording_as_seat(replay_bytes, base, spec.perspective.to_engine(), seat)
                }
                None => Match::recording(replay_bytes, base, spec.perspective.to_engine()),
            }
            .map_err(|e| CaptureError::Replay(e.to_string()))?
        } else {
            Match::network()
        };
        let mut presenter = Presenter::new(session, base, spec.viewport);
        let loaded = load_pack_cached(&spec.pack_dir)?;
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
                loaded_packs.push(load_pack_cached(&spec.pack_dir)?);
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
                match spec.perspective.seat() {
                    Some(seat) => Match::recording_as_seat(
                        replay_bytes,
                        base,
                        spec.perspective.to_engine(),
                        seat,
                    ),
                    None => Match::recording(replay_bytes, base, spec.perspective.to_engine()),
                }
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
            let indices: Vec<usize> = (start..end).collect();
            let prepared_chunk =
                crate::par_map(&indices, MAX_PREP_WORKERS, |_, &idx| build_cpu(idx));
            let mut session = self
                .session
                .lock()
                .map_err(|_| CaptureError::Present("capture session lock poisoned".into()))?;
            for res in prepared_chunk {
                let prepared = res?;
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

/// Mount a unified Pack v13 CAS store directory (`current.json`, `roots/<b3>.gd2m`, `blobs/<b3>.gd2b`)
/// that this process decodes only once.
pub fn mount_pack_any(
    client: &mut Client,
    at: Instant,
    pack_dir: &Path,
) -> Result<(), CaptureError> {
    mount_loaded_pack(client, at, &*load_pack_cached(pack_dir)?)
}

/// A pack as every client of this process takes it: decoded once, with the bundles shared.
fn load_pack_cached(pack_dir: &Path) -> Result<Arc<LoadedPack>, CaptureError> {
    static PACKS: Mutex<PackCacheState> = Mutex::new(PackCacheState::new());
    static DECODING: Mutex<BTreeMap<PathBuf, Arc<Mutex<()>>>> = Mutex::new(BTreeMap::new());
    let packs = || PACKS.lock().unwrap_or_else(PoisonError::into_inner);
    let canonical = fs::canonicalize(pack_dir).unwrap_or_else(|_| pack_dir.to_path_buf());
    let current_hash = current_hash(&canonical)?;
    let hit = packs().get(&canonical, current_hash);
    if let Some(hit) = hit {
        return Ok(hit);
    }
    // One decodes a pack, and whoever else asks for it waits.
    let decoding = {
        let mut all = DECODING.lock().unwrap_or_else(PoisonError::into_inner);
        Arc::clone(all.entry(canonical.clone()).or_default())
    };
    let _alone = decoding.lock().unwrap_or_else(PoisonError::into_inner);
    let hit = packs().get(&canonical, current_hash);
    if let Some(hit) = hit {
        return Ok(hit);
    }
    let loaded = Arc::new(decode_pack_any(&canonical, current_hash)?);
    packs().insert(canonical, Arc::clone(&loaded));
    Ok(loaded)
}

fn current_hash(pack_dir: &Path) -> Result<[u8; 32], CaptureError> {
    let current = fs::read(pack_dir.join("current.json"))?;
    Ok(*blake3::hash(&current).as_bytes())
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
    let raw_bytes = bundles
        .iter()
        .map(|b| usize::try_from(b.request().raw_len()).unwrap_or(0))
        .sum();
    Ok(LoadedPack {
        current_hash,
        pack,
        bundles,
        raw_bytes,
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
    crate::par_map(requests, MAX_DECODE_WORKERS, |_, &req| decode(req))
        .into_iter()
        .collect()
}
