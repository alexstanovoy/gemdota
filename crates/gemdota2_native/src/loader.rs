//! Persistent off-thread pack shard worker pool and recording file loader for the native host.
//!
//! All native pack and replay disk I/O (`Cache::open_current`, `Cache::load`, directory
//! scanning, and `.drp` file loading) runs strictly inside this module so `WindowHost`'s
//! event/render thread never blocks on filesystem reads or decompression (enforced by Gate `G44`).
#![forbid(unsafe_code)]

use gemdota2_assets::{
    Cache, CompleteOutcome, Completion, Compression, Epoch, Error as AssetError, JobId, JobOutcome,
    LoadJob, Loader, Pack, Priority, Request,
};
use gemdota2_present::api::{
    Instant as EngineInstant, LocalRecording, LocalRecordings, MAX_PICTURE_BYTES,
    MAX_RECORDING_BYTES, MAX_RECORDINGS, Match, Perspective, RECORDING_HEADER_LEN,
    RecordingCompatibility, check_recording_size, inspect_recording_preamble,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File},
    io::{self, Read},
    panic::{AssertUnwindSafe, catch_unwind},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, mpsc},
    thread::{self, JoinHandle},
    time::Duration,
};

/// Default byte ceiling for `NativePackLoader`'s in-memory decoded bucket LRU cache.
pub const DEFAULT_DECODED_CACHE_BYTES: u64 = 256 << 20;

type ShardLoadFn = Arc<dyn Fn(&Pack, Request) -> Result<Completion, AssetError> + Send + Sync>;

struct WorkItem {
    id: JobId,
    request: Request,
    attempt: u8,
}

struct CompletedJob {
    id: JobId,
    epoch: Epoch,
    result: Result<Completion, bool>,
}

/// Byte-bounded LRU cache of decoded `Completion`s so cycling 128 heroes in Demo never grows
/// host memory unboundedly.
struct DecodedLru {
    entries: BTreeMap<usize, (u64, Completion)>,
    resident_bytes: u64,
    max_bytes: u64,
    clock: u64,
}

impl DecodedLru {
    fn new(max_bytes: u64) -> Self {
        Self {
            entries: BTreeMap::new(),
            resident_bytes: 0,
            max_bytes,
            clock: 0,
        }
    }

    fn entry_bytes(comp: &Completion) -> u64 {
        u64::from(comp.request().raw_len()).max(1)
    }

    fn set_budget(&mut self, max_bytes: u64) {
        self.max_bytes = max_bytes;
        self.evict_to_budget(0);
    }

    fn remove(&mut self, ordinal: usize) {
        if let Some((_, evicted)) = self.entries.remove(&ordinal) {
            self.resident_bytes = self
                .resident_bytes
                .saturating_sub(Self::entry_bytes(&evicted));
        }
    }

    fn evict_to_budget(&mut self, incoming: u64) {
        while self.resident_bytes.saturating_add(incoming) > self.max_bytes {
            let Some((&victim_ord, _)) = self.entries.iter().min_by_key(|(_, (seq, _))| *seq)
            else {
                break;
            };
            if let Some((_, evicted)) = self.entries.remove(&victim_ord) {
                self.resident_bytes = self
                    .resident_bytes
                    .saturating_sub(Self::entry_bytes(&evicted));
            }
        }
    }

    fn insert(&mut self, ordinal: usize, completion: Completion) {
        let bytes = Self::entry_bytes(&completion);
        if let Some((_, old)) = self.entries.remove(&ordinal) {
            self.resident_bytes = self.resident_bytes.saturating_sub(Self::entry_bytes(&old));
        }
        if bytes > self.max_bytes {
            return;
        }
        self.evict_to_budget(bytes);
        self.clock = self.clock.saturating_add(1);
        self.entries.insert(ordinal, (self.clock, completion));
        self.resident_bytes = self.resident_bytes.saturating_add(bytes);
    }

    fn rebind_all(&mut self, reqs: &[Request], next: &mut Loader) -> Vec<Completion> {
        let mut rebound = Vec::with_capacity(self.entries.len());
        for (&ord, (seq, cached)) in &mut self.entries {
            if let Some(&req) = reqs.get(ord)
                && let Ok(fresh) = cached.rebind(req)
            {
                self.clock = self.clock.saturating_add(1);
                *seq = self.clock;
                next.mark_ready(req);
                rebound.push(fresh);
            }
        }
        rebound
    }
}

/// Default worker count (`available_parallelism - 2`, clamped to `2..=8`) so decoding saturates
/// spare cores while leaving the UI/render thread and OS compositor uncontended.
#[must_use]
pub fn default_worker_count() -> usize {
    thread::available_parallelism()
        .map(|n| n.get().saturating_sub(2))
        .unwrap_or(4)
        .clamp(2, 8)
}

/// Scan `dir` for local `.drp` recordings (header-validated, newest first). All are counted, but only
/// the headers of those are read that the menu has room for.
#[must_use]
pub fn scan_recordings_dir(dir: &Path) -> LocalRecordings {
    let entries = match fs::read_dir(dir) {
        Ok(rd) => rd,
        Err(err) => {
            tracing::warn!(dir = %dir.display(), error = %err, "scan recordings dir failed");
            return LocalRecordings::default();
        }
    };
    let mut paths: Vec<(std::time::SystemTime, PathBuf)> = entries
        .filter_map(|e| e.ok().map(|entry| entry.path()))
        .filter(|p| {
            p.is_file()
                && p.extension()
                    .and_then(|ext| ext.to_str())
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("drp"))
        })
        .map(|p| {
            let mtime = fs::metadata(&p)
                .and_then(|m| m.modified())
                .unwrap_or(std::time::UNIX_EPOCH);
            (mtime, p)
        })
        .collect();
    paths.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    let on_disk = paths.len();
    paths.truncate(MAX_RECORDINGS);
    let mut newest = Vec::with_capacity(paths.len());
    for (_, path) in paths {
        let label = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("recording.drp")
            .to_owned();
        let mut head = [0_u8; RECORDING_HEADER_LEN];
        let compat = match File::open(&path).and_then(|mut f| f.read_exact(&mut head)) {
            Ok(()) => inspect_recording_preamble(&head),
            Err(_) => RecordingCompatibility::InvalidHeader,
        };
        let (compatible, status_note) = match compat {
            RecordingCompatibility::Compatible => (true, None),
            RecordingCompatibility::DifferentBuild => {
                (false, Some("Recorded with a different build".to_owned()))
            }
            RecordingCompatibility::InvalidHeader => {
                (false, Some("Invalid recording header".to_owned()))
            }
        };
        newest.push(LocalRecording {
            label,
            path: path.to_string_lossy().into_owned(),
            players: 0,
            capacity: 10,
            compatible,
            status_note,
        });
    }
    LocalRecordings { newest, on_disk }
}

/// Synchronously read and parse one `.drp` recording for CLI `--replay` startup before the
/// event loop begins.
pub fn read_recording_sync(
    path: impl AsRef<Path>,
    at: EngineInstant,
    perspective: Perspective,
) -> io::Result<Match> {
    let path = path.as_ref();
    // To open a pipe would wait for someone who writes into it.
    if !fs::metadata(path)?.is_file() {
        return Err(io::Error::other(format!(
            "{} is not a file",
            path.display()
        )));
    }
    let file = File::open(path)?;
    // One that is too large is refused before a byte of it is read.
    check_recording_size(file.metadata()?.len()).map_err(io::Error::other)?;
    let bytes = read_up_to_one_past(MAX_RECORDING_BYTES, file)?;
    Match::recording(bytes, at, perspective).map_err(|e| io::Error::other(e.to_string()))
}

/// All that there is to read. A file that has grown past the limit is read one byte further than
/// that, which is enough to refuse it for its size.
fn read_up_to_one_past(limit: u64, source: impl Read) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    source.take(limit + 1).read_to_end(&mut bytes)?;
    Ok(bytes)
}

/// Scan local `.drp` recordings on a background thread so `WindowHost` never runs `read_dir`
/// or `File::open` on the event thread.
#[must_use]
pub fn spawn_recordings_scan(dir: Option<PathBuf>) -> mpsc::Receiver<LocalRecordings> {
    let (tx, rx) = mpsc::channel();
    let spawn = thread::Builder::new()
        .name("gemdota-replay-scan".to_owned())
        .spawn(move || {
            let entries = match catch_unwind(AssertUnwindSafe(|| {
                let target = dir.or_else(|| {
                    let fallback = PathBuf::from("replays");
                    fallback.is_dir().then_some(fallback)
                });
                target.map(|d| scan_recordings_dir(&d)).unwrap_or_default()
            })) {
                Ok(list) => list,
                Err(_) => {
                    tracing::warn!("recordings scan thread panicked");
                    LocalRecordings::default()
                }
            };
            if tx.send(entries).is_err() {
                tracing::debug!("recordings scan receiver dropped before completion");
            }
        });
    if let Err(err) = spawn {
        tracing::warn!(error = %err, "failed to spawn recordings scan thread");
    }
    rx
}

/// Read the picture that a player chose on a background thread. No more is read of a file than an avatar
/// can be made of, and the client tells why that is none.
#[must_use]
pub fn spawn_picture_read(path: PathBuf) -> mpsc::Receiver<Vec<u8>> {
    let (tx, rx) = mpsc::channel();
    let spawn = thread::Builder::new()
        .name("gemdota-picture".to_owned())
        .spawn(move || {
            let limit = MAX_PICTURE_BYTES as u64 + 1;
            let mut bytes = Vec::new();
            let read = File::open(&path).and_then(|file| file.take(limit).read_to_end(&mut bytes));
            if let Err(err) = read {
                tracing::warn!(path = %path.display(), error = %err, "picture is unreadable");
            }
            if tx.send(bytes).is_err() {
                tracing::debug!("picture receiver dropped before completion");
            }
        });
    if let Err(err) = spawn {
        tracing::warn!(error = %err, "failed to spawn picture thread");
    }
    rx
}

/// Read and parse a `.drp` recording on a background thread so `WindowHost` stays responsive
/// at 60 FPS while opening replays from the Menu.
#[must_use]
pub fn spawn_recording_load(
    path: PathBuf,
    at: EngineInstant,
    perspective: Perspective,
) -> mpsc::Receiver<Result<Match, String>> {
    let (tx, rx) = mpsc::channel();
    let spawn = thread::Builder::new()
        .name("gemdota-replay-io".to_owned())
        .spawn(move || {
            let outcome = match catch_unwind(AssertUnwindSafe(|| {
                read_recording_sync(&path, at, perspective).map_err(|e| e.to_string())
            })) {
                Ok(res) => res,
                Err(_) => {
                    let path = path.display();
                    tracing::warn!(%path, "recording loader thread panicked");
                    Err(format!("internal error reading recording {path}"))
                }
            };
            if tx.send(outcome).is_err() {
                tracing::debug!(path = %path.display(), "recording load receiver dropped before completion");
            }
        });
    if let Err(err) = spawn {
        tracing::warn!(error = %err, "failed to spawn recording loader thread");
    }
    rx
}

/// Check that `dir` holds a pack of this client, and that the manifest of every tier that its index
/// names is whole. It is asked before the window opens. A thread of its own opens the pack once the
/// texture formats of the GPU are known (`spawn_pack_open`).
pub fn preflight_pack_dir(dir: &Path) -> io::Result<()> {
    if !dir.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "there is no such directory, so it has no current.json",
        ));
    }
    let cache = Cache::new(dir);
    let index_path = cache.current_path();
    let text = fs::read_to_string(&index_path).map_err(|err| {
        let message = format!("cannot read pack index {}: {err}", index_path.display());
        io::Error::new(err.kind(), message)
    })?;
    let index = gemdota2_assets::CurrentIndex::from_json(&text).map_err(|err| {
        let path = index_path.display();
        io::Error::other(format!("invalid pack index {path}: {err}"))
    })?;
    if index.roots.is_empty() {
        let path = index_path.display();
        return Err(io::Error::other(format!(
            "pack index {path} names no manifest"
        )));
    }
    for &root in index.roots.values() {
        let manifest = cache.manifest_path(root);
        if !manifest.is_file() {
            let path = manifest.display();
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                format!("its manifest {path} is missing"),
            ));
        }
        cache.open_root(root).map_err(|err| {
            let path = manifest.display();
            io::Error::other(format!("its manifest {path} is damaged: {err}"))
        })?;
    }
    Ok(())
}

/// Open a Pack v13 store and spawn its worker pool on a background thread once the GPU
/// adapter's texture compression tier is known, keeping `WindowHost` free of synchronous
/// filesystem I/O (G44).
#[must_use]
pub fn spawn_pack_open(
    dir: impl Into<PathBuf>,
    compression: Compression,
) -> mpsc::Receiver<Result<(NativePackLoader, Arc<Pack>), String>> {
    let dir: PathBuf = dir.into();
    let (tx, rx) = mpsc::channel();
    let spawn = thread::Builder::new()
        .name("gemdota-pack-open".to_owned())
        .spawn(move || {
            let outcome = match catch_unwind(AssertUnwindSafe(|| {
                NativePackLoader::open_for_compression(&dir, compression).map_err(|e| e.to_string())
            })) {
                Ok(res) => res,
                Err(_) => {
                    tracing::warn!(dir = %dir.display(), "pack open thread panicked");
                    Err(format!("internal error opening pack {}", dir.display()))
                }
            };
            if tx.send(outcome).is_err() {
                tracing::debug!(dir = %dir.display(), "pack open receiver dropped before completion");
            }
        });
    if let Err(err) = spawn {
        tracing::warn!(error = %err, "failed to spawn pack open thread");
    }
    rx
}

/// Persistent pure-`std::thread` worker pool driven by the deterministic `gemdota2_assets::Loader`.
pub struct NativePackLoader {
    pack: Arc<Pack>,
    shard_count: usize,
    loader: Option<Loader>,
    next_job_id: u64,
    last_now_ns: u64,
    max_inflight: usize,
    worker_count: usize,
    decoded_cache: DecodedLru,
    cancelled: Arc<Mutex<BTreeSet<JobId>>>,
    pending_done: Vec<CompletedJob>,
    job_tx: Option<mpsc::Sender<WorkItem>>,
    done_rx: mpsc::Receiver<CompletedJob>,
    workers: Vec<JoinHandle<()>>,
}

impl NativePackLoader {
    /// Open a Pack v13 CAS store directory and start the persistent off-thread worker pool.
    pub fn open(dir: impl Into<PathBuf>) -> io::Result<(Self, Arc<Pack>)> {
        Self::with_worker_count(dir, default_worker_count())
    }

    /// Open a Pack v13 CAS store strictly selecting the texture tier compatible with the GPU
    /// adapter's advertised compression formats (`Bc` -> `Astc` -> `Etc2`, never a silent BC fallback).
    pub fn open_for_compression(
        dir: impl Into<PathBuf>,
        compression: Compression,
    ) -> io::Result<(Self, Arc<Pack>)> {
        let dir = dir.into();
        let worker_count = default_worker_count().clamp(1, 8);
        let cache = Cache::new(&dir);
        let pack = cache
            .open_for_compression(compression)
            .map_err(|e| io::Error::other(format!("open pack {}: {e}", dir.display())))?;
        let pack = Arc::new(pack);
        let cache = Arc::new(cache);
        let worker_fn: ShardLoadFn = Arc::new(move |p, req| cache.load(p, req));
        let loader = Self::spawn_pool(Arc::clone(&pack), worker_count, worker_fn)?;
        Ok((loader, pack))
    }

    /// Open a Pack v13 CAS store directory with an explicit worker count (clamped to `1..=8`).
    pub fn with_worker_count(
        dir: impl Into<PathBuf>,
        worker_count: usize,
    ) -> io::Result<(Self, Arc<Pack>)> {
        let dir = dir.into();
        let worker_count = worker_count.clamp(1, 8);
        let cache = Cache::new(&dir);
        let pack = cache
            .open_current()
            .map_err(|e| io::Error::other(format!("open pack {}: {e}", dir.display())))?;
        let pack = Arc::new(pack);
        let cache = Arc::new(cache);
        let worker_fn: ShardLoadFn = Arc::new(move |p, req| cache.load(p, req));
        let loader = Self::spawn_pool(Arc::clone(&pack), worker_count, worker_fn)?;
        Ok((loader, pack))
    }

    fn spawn_pool(pack: Arc<Pack>, worker_count: usize, load_fn: ShardLoadFn) -> io::Result<Self> {
        let shard_count = pack.requests(Epoch::new(0)).len();
        let (job_tx, job_rx) = mpsc::channel::<WorkItem>();
        let (done_tx, done_rx) = mpsc::channel::<CompletedJob>();
        let shared_rx = Arc::new(Mutex::new(job_rx));
        let cancelled = Arc::new(Mutex::new(BTreeSet::<JobId>::new()));

        let mut workers = Vec::with_capacity(worker_count);
        for idx in 0..worker_count {
            let rx = Arc::clone(&shared_rx);
            let tx = done_tx.clone();
            let cancel_set = Arc::clone(&cancelled);
            let worker_pack = Arc::clone(&pack);
            let worker_load = Arc::clone(&load_fn);
            let handle = thread::Builder::new()
                .name(format!("gemdota-pack-io-{idx}"))
                .spawn(move || {
                    loop {
                        let work = {
                            let Ok(guard) = rx.lock() else {
                                break;
                            };
                            match guard.recv() {
                                Ok(item) => item,
                                Err(_) => break,
                            }
                        };
                        // Skip cancelled/preempted jobs before sleeping or doing disk/CPU work.
                        if cancel_set.lock().is_ok_and(|mut c| c.remove(&work.id)) {
                            continue;
                        }
                        if work.attempt > 0 {
                            let delay_ms = 50_u64 << (work.attempt - 1).min(4);
                            thread::sleep(Duration::from_millis(delay_ms));
                            if cancel_set.lock().is_ok_and(|mut c| c.remove(&work.id)) {
                                continue;
                            }
                        }
                        let ordinal = work.request.ordinal();
                        let result = match catch_unwind(AssertUnwindSafe(|| {
                            worker_load(&worker_pack, work.request)
                        })) {
                            Ok(Ok(completion)) => Ok(completion),
                            Ok(Err(err)) => {
                                let rejected = !matches!(err, AssetError::Io(_));
                                tracing::warn!(
                                    ordinal,
                                    rejected,
                                    error = %err,
                                    "pack shard load failed"
                                );
                                Err(rejected)
                            }
                            Err(_) => {
                                tracing::warn!(
                                    ordinal,
                                    "pack I/O worker panicked while decoding shard"
                                );
                                Err(true)
                            }
                        };
                        if cancel_set.lock().is_ok_and(|mut c| c.remove(&work.id)) {
                            continue;
                        }
                        if tx
                            .send(CompletedJob {
                                id: work.id,
                                epoch: work.request.epoch(),
                                result,
                            })
                            .is_err()
                        {
                            break;
                        }
                    }
                })?;
            workers.push(handle);
        }

        Ok(Self {
            pack,
            shard_count,
            loader: None,
            next_job_id: 1,
            last_now_ns: 0,
            max_inflight: worker_count.saturating_mul(2),
            worker_count,
            decoded_cache: DecodedLru::new(DEFAULT_DECODED_CACHE_BYTES),
            cancelled,
            pending_done: Vec::new(),
            job_tx: Some(job_tx),
            done_rx,
            workers,
        })
    }

    #[must_use]
    pub fn pack(&self) -> Arc<Pack> {
        Arc::clone(&self.pack)
    }

    /// Configure the byte ceiling for the in-memory decoded bucket LRU cache.
    pub fn set_decoded_cache_budget(&mut self, max_bytes: u64) {
        self.decoded_cache.set_budget(max_bytes);
    }

    #[must_use]
    pub fn cached_bytes(&self) -> u64 {
        self.decoded_cache.resident_bytes
    }

    #[must_use]
    pub fn cached_buckets(&self) -> usize {
        self.decoded_cache.entries.len()
    }

    /// Bind this worker pool's scheduler to a fresh `Epoch`, preserving monotonic `JobId`s
    /// across rebinds and rebinding all LRU-resident decoded completions in memory with
    /// zero disk I/O.
    pub fn rebind_epoch(&mut self, epoch: Epoch) -> Vec<Completion> {
        let mut next = self.make_fresh_loader(epoch);
        let reqs: Vec<Request> = self.pack.requests(epoch).collect();
        let rebound = self.decoded_cache.rebind_all(&reqs, &mut next);
        self.loader = Some(next);
        rebound
    }

    fn make_fresh_loader(&mut self, epoch: Epoch) -> Loader {
        if let Some(prev) = &self.loader {
            self.next_job_id = self.next_job_id.max(prev.next_job_id());
            // Cancel the previous epoch's in-flight jobs so stale disk/decode work
            // never starves the new epoch's blocking buckets.
            self.record_cancelled(prev.in_flight_job_ids());
        }
        Loader::with_first_job_id(
            self.pack.graph(),
            epoch,
            self.shard_count,
            self.max_inflight,
            self.next_job_id,
        )
    }

    fn record_cancelled(&self, ids: Vec<JobId>) {
        if !ids.is_empty()
            && let Ok(mut c) = self.cancelled.lock()
        {
            c.extend(ids);
        }
    }

    /// Evict an ordinal from both the scheduler (`Loader::mark_evicted`) and the decoded
    /// completion cache so a subsequent `sync_wants` cleanly re-reads it from disk and frees
    /// the backing `AlignedBuf` immediately.
    pub fn mark_evicted(&mut self, ordinal: usize) {
        self.decoded_cache.remove(ordinal);
        let cancelled = if let Some(loader) = &mut self.loader {
            loader.mark_evicted(ordinal);
            loader.take_cancelled()
        } else {
            Vec::new()
        };
        self.record_cancelled(cancelled);
    }

    /// Drop a bucket's cached decoded `Completion` copy after `Assets::release_blobs` so the
    /// multi-MiB `AlignedBuf` is not kept alive by `decoded_cache`.
    pub fn drop_cached(&mut self, ordinal: usize) {
        self.decoded_cache.remove(ordinal);
    }

    /// Reconcile the scheduler's wanted sets at host monotonic time `now_ns`, cancelling
    /// abandoned queued/in-flight requests and advancing host-time backoff retries.
    pub fn sync_wants(&mut self, now_ns: u64, blocking: &[Request], prefetch: &[Request]) {
        self.last_now_ns = self.last_now_ns.max(now_ns);
        if let Some(first) = blocking.first().or_else(|| prefetch.first()) {
            let epoch = first.epoch();
            if self.loader.as_ref().is_none_or(|l| l.epoch() != epoch) {
                // Automatic epoch sync never marks LRU buckets Ready while dropping completions!
                self.loader = Some(self.make_fresh_loader(epoch));
            }
        }
        let cancelled = if let Some(loader) = &mut self.loader {
            loader.sync_wants(now_ns, blocking, prefetch);
            loader.take_cancelled()
        } else {
            Vec::new()
        };
        self.record_cancelled(cancelled);
        self.dispatch_pending();
    }

    /// Enqueue deduplicated shard requests at `priority` and dispatch immediately up to capacity.
    pub fn submit(&mut self, priority: Priority, requests: &[Request]) {
        if requests.is_empty() {
            return;
        }
        let epoch = requests[0].epoch();
        if self.loader.as_ref().is_none_or(|l| l.epoch() != epoch) {
            self.loader = Some(self.make_fresh_loader(epoch));
        }
        if let Some(loader) = &mut self.loader {
            loader.want(requests.iter().copied(), priority);
        }
        self.dispatch_pending();
    }

    /// Block for at most `timeout` waiting for the next worker completion during cold boot so
    /// native hosts never busy-spin at 100% CPU while shards stream off-thread.
    pub fn wait_timeout(&mut self, timeout: Duration) {
        if !self.pending_done.is_empty() || !self.has_in_flight() {
            return;
        }
        if let Ok(done) = self.done_rx.recv_timeout(timeout) {
            self.pending_done.push(done);
        }
    }

    /// Non-blockingly drain all shard loads completed by worker threads since the last call,
    /// advancing the deterministic `Loader` state machine, automatically retrying transient I/O
    /// errors up to `MAX_TRANSIENT_RETRIES`, and refilling idle workers.
    pub fn drain(&mut self) -> Vec<(Request, Result<Completion, bool>)> {
        let now_ns = self.last_now_ns;
        self.drain_at(now_ns)
    }

    /// Non-blockingly drain completed worker jobs anchoring any transient retry backoff to `now_ns`.
    pub fn drain_at(&mut self, now_ns: u64) -> Vec<(Request, Result<Completion, bool>)> {
        self.last_now_ns = self.last_now_ns.max(now_ns);
        let mut out = Vec::new();
        let mut any_activity = false;
        let mut batch = std::mem::take(&mut self.pending_done);
        while let Ok(done) = self.done_rx.try_recv() {
            batch.push(done);
        }
        if !batch.is_empty()
            && let Ok(mut c) = self.cancelled.lock()
        {
            for done in &batch {
                c.remove(&done.id);
            }
        }
        for done in batch {
            let Some(loader) = &mut self.loader else {
                continue;
            };
            if done.epoch != loader.epoch() {
                continue;
            }
            let outcome = match &done.result {
                Ok(_) => JobOutcome::Ready,
                Err(rejected) => JobOutcome::Failed {
                    rejected: *rejected,
                },
            };
            let Some(completed) = loader.complete(done.id, self.last_now_ns, outcome) else {
                continue;
            };
            any_activity = true;
            match completed {
                CompleteOutcome::Ready(request) => {
                    if let Ok(completion) = done.result {
                        self.decoded_cache
                            .insert(request.ordinal(), completion.clone());
                        out.push((request, Ok(completion)));
                    }
                }
                CompleteOutcome::Retrying { request, attempt } => {
                    tracing::warn!(
                        ordinal = request.ordinal(),
                        attempt,
                        "retrying transient pack shard load failure"
                    );
                }
                CompleteOutcome::Failed { request, rejected } => {
                    out.push((request, Err(rejected)));
                }
            }
        }
        if any_activity {
            self.dispatch_pending();
        }
        out
    }

    fn dispatch_pending(&mut self) {
        let (jobs, cancelled) = {
            let Some(loader) = &mut self.loader else {
                return;
            };
            let mut jobs: Vec<LoadJob> = Vec::new();
            loader.poll_jobs(&mut jobs);
            let cancelled = loader.take_cancelled();
            (jobs, cancelled)
        };
        self.record_cancelled(cancelled);
        let Some(tx) = &self.job_tx else {
            return;
        };
        let mut iter = jobs.into_iter();
        while let Some(job) = iter.next() {
            if tx
                .send(WorkItem {
                    id: job.id,
                    request: job.request,
                    attempt: job.attempt,
                })
                .is_err()
            {
                if let Some(loader) = &mut self.loader {
                    let _ = loader.complete(
                        job.id,
                        self.last_now_ns,
                        JobOutcome::Failed { rejected: true },
                    );
                    for rest in iter {
                        let _ = loader.complete(
                            rest.id,
                            self.last_now_ns,
                            JobOutcome::Failed { rejected: true },
                        );
                    }
                }
                break;
            }
        }
        if let Some(loader) = &self.loader {
            self.next_job_id = self.next_job_id.max(loader.next_job_id());
        }
    }

    #[must_use]
    pub const fn worker_count(&self) -> usize {
        self.worker_count
    }

    #[must_use]
    pub fn has_in_flight(&self) -> bool {
        self.loader
            .as_ref()
            .is_some_and(|l| l.in_flight_count() > 0)
    }
}

impl Drop for NativePackLoader {
    fn drop(&mut self) {
        self.job_tx.take();
        for handle in self.workers.drain(..) {
            if handle.join().is_err() {
                tracing::warn!("pack I/O worker thread panicked during shutdown");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gemdota2_assets::{Identity, Link, SourcePanorama, Tier, Writer};
    use gemdota2_scratch::{Scratch, hang_guard};
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn a_file_that_never_ends_is_read_one_byte_past_the_limit() {
        let endless = read_up_to_one_past(1000, io::repeat(7)).expect("it can be read");
        assert_eq!(endless.len(), 1001);
        let short = read_up_to_one_past(1000, [1, 2, 3].as_slice()).expect("it can be read");
        assert_eq!(short, [1, 2, 3]);
    }

    #[test]
    fn every_replay_of_a_folder_is_counted_and_the_newest_are_listed() {
        let scratch = Scratch::new("many_replays");
        let count = MAX_RECORDINGS + 7;
        for n in 0..count {
            let file = File::create(scratch.join(format!("{n}.drp"))).expect("create a file");
            let written = std::time::UNIX_EPOCH + Duration::from_secs(1_000_000 + n as u64);
            file.set_modified(written).expect("give it an age");
        }
        fs::write(scratch.join("notes.txt"), "no replay").expect("write a file");
        let found = scan_recordings_dir(scratch.path());
        assert_eq!(found.on_disk, count);
        let labels: Vec<_> = found.newest.iter().map(|one| one.label.clone()).collect();
        let newest = (7..count).rev().map(|n| format!("{n}.drp"));
        assert_eq!(labels, newest.collect::<Vec<_>>());
    }

    fn make_test_pack(count: usize) -> (Arc<Pack>, Vec<Vec<u8>>) {
        let identity = Identity::new([1; 32], [2; 32], [3; 32], Tier::Bc);
        let mut writer = Writer::new(identity, 512).expect("writer");
        for i in 0..count {
            let link = Link::<SourcePanorama>::panorama_file(&format!("panorama/test_{i:03}.txt"))
                .expect("link");
            let mut state = (i as u32).wrapping_mul(0x9e37_79b9).wrapping_add(1);
            let bytes: Vec<u8> = (0..1024)
                .map(|_| {
                    state = state.wrapping_mul(1664525).wrapping_add(1013904223);
                    (state >> 24) as u8
                })
                .collect();
            writer
                .insert(
                    link,
                    &SourcePanorama {
                        bytes: bytes.into(),
                    },
                )
                .expect("insert");
        }
        let encoded = writer.finish().expect("finish pack");
        let pack = Arc::new(Pack::open(&encoded.manifest, identity).expect("open pack"));
        let bundles = encoded.bundles.into_iter().map(|b| b.bytes).collect();
        (pack, bundles)
    }

    #[test]
    fn default_worker_count_clamps_to_two_through_eight() {
        let count = default_worker_count();
        assert!((2..=8).contains(&count));
    }

    #[test]
    fn open_missing_directory_returns_specific_error() {
        let missing = Path::new(env!("CARGO_MANIFEST_DIR")).join("no such directory");
        let err = NativePackLoader::open(&missing)
            .err()
            .expect("missing pack directory must fail");
        let msg = err.to_string();
        assert!(msg.contains("open pack"), "unexpected error: {msg}");
    }

    #[test]
    fn worker_panic_reports_rejected_failure_without_wedging_pool() {
        let (pack, shards) = make_test_pack(3);
        let shards = Arc::new(shards);
        let panicking_ord = 0usize;
        let load_fn = Arc::new(move |p: &Pack, req: Request| {
            if req.ordinal() == panicking_ord {
                panic!("simulated decoder panic");
            }
            p.decode(req, &shards[req.ordinal()])
        });
        let mut pool =
            NativePackLoader::spawn_pool(Arc::clone(&pack), 1, load_fn).expect("spawn pool");
        let epoch = Epoch::new(1);
        let reqs: Vec<Request> = pack.requests(epoch).collect();
        assert!(reqs.len() >= 2);
        let _ = pool.rebind_epoch(epoch);
        pool.submit(Priority::Blocking, &[reqs[0], reqs[1]]);

        let mut got = BTreeMap::new();
        for _ in 0..200 {
            pool.wait_timeout(hang_guard());
            for (req, res) in pool.drain() {
                got.insert(req.ordinal(), res.map(|_| ()));
            }
            if got.len() == 2 {
                break;
            }
        }
        assert_eq!(got.get(&reqs[0].ordinal()), Some(&Err(true)));
        assert_eq!(got.get(&reqs[1].ordinal()), Some(&Ok(())));
        assert!(!pool.has_in_flight());
    }

    #[test]
    fn rebind_epoch_replays_cached_completions_without_disk_io() {
        let (pack, shards) = make_test_pack(2);
        let shards = Arc::new(shards);
        let io_calls = Arc::new(AtomicUsize::new(0));
        let io_calls_worker = Arc::clone(&io_calls);
        let load_fn = Arc::new(move |p: &Pack, req: Request| {
            io_calls_worker.fetch_add(1, Ordering::Relaxed);
            p.decode(req, &shards[req.ordinal()])
        });
        let mut pool =
            NativePackLoader::spawn_pool(Arc::clone(&pack), 2, load_fn).expect("spawn pool");
        let epoch1 = Epoch::new(1);
        let reqs1: Vec<Request> = pack.requests(epoch1).collect();
        let _ = pool.rebind_epoch(epoch1);
        pool.submit(Priority::Blocking, &reqs1);
        let mut done = 0usize;
        for _ in 0..200 {
            pool.wait_timeout(hang_guard());
            done += pool.drain().len();
            if done == reqs1.len() {
                break;
            }
        }
        let calls_before_rebind = io_calls.load(Ordering::Relaxed);
        assert_eq!(calls_before_rebind, reqs1.len());

        // Rebind to epoch 2: all cached completions rebind in memory with 0 extra I/O calls!
        let epoch2 = Epoch::new(2);
        let rebound = pool.rebind_epoch(epoch2);
        assert_eq!(rebound.len(), reqs1.len());
        assert!(rebound.iter().all(|c| c.request().epoch() == epoch2));
        assert_eq!(io_calls.load(Ordering::Relaxed), calls_before_rebind);
    }

    #[test]
    fn decoded_cache_evicts_lru_entries_when_exceeding_byte_budget() {
        let (pack, shards) = make_test_pack(6);
        let shards = Arc::new(shards);
        let load_fn = Arc::new(move |p: &Pack, req: Request| p.decode(req, &shards[req.ordinal()]));
        let mut pool =
            NativePackLoader::spawn_pool(Arc::clone(&pack), 1, load_fn).expect("spawn pool");
        let epoch1 = Epoch::new(1);
        let reqs: Vec<Request> = pack.requests(epoch1).collect();
        assert_eq!(reqs.len(), 6);
        // Set budget to fit at most 2 buckets so cycling through all 6 evicts the oldest 4.
        let two_bucket_budget = u64::from(reqs[0].raw_len()) * 2 + 64;
        pool.set_decoded_cache_budget(two_bucket_budget);
        let _ = pool.rebind_epoch(epoch1);
        for &req in &reqs {
            pool.submit(Priority::Blocking, &[req]);
            let mut got = false;
            for _ in 0..200 {
                pool.wait_timeout(hang_guard());
                if !pool.drain().is_empty() {
                    got = true;
                    break;
                }
            }
            assert!(got, "bucket {} failed to complete", req.ordinal());
            assert!(
                pool.cached_bytes() <= two_bucket_budget,
                "LRU cache exceeded budget: {} > {}",
                pool.cached_bytes(),
                two_bucket_budget
            );
        }
        assert_eq!(pool.cached_buckets(), 2);
        let rebound = pool.rebind_epoch(Epoch::new(2));
        let rebound_ords: Vec<usize> = rebound.iter().map(|c| c.request().ordinal()).collect();
        assert_eq!(rebound_ords, vec![4, 5]);
    }

    #[test]
    fn sync_wants_reloads_on_auto_epoch_and_cancels_queued_worker_jobs() {
        let (pack, shards) = make_test_pack(4);
        let shards = Arc::new(shards);
        let gate = Arc::new((Mutex::new(false), std::sync::Condvar::new()));
        let gate_worker = Arc::clone(&gate);
        let (blocked, worker_blocks) = mpsc::channel();
        let started_ords = Arc::new(Mutex::new(Vec::<usize>::new()));
        let started_worker = Arc::clone(&started_ords);
        let load_fn = Arc::new(move |p: &Pack, req: Request| {
            started_worker.lock().unwrap().push(req.ordinal());
            if req.ordinal() == 0 {
                blocked.send(()).unwrap();
                let (m, cv) = &*gate_worker;
                let mut released = m.lock().unwrap();
                while !*released {
                    released = cv.wait(released).unwrap();
                }
            }
            p.decode(req, &shards[req.ordinal()])
        });
        let mut pool =
            NativePackLoader::spawn_pool(Arc::clone(&pack), 1, load_fn).expect("spawn pool");
        let epoch1 = Epoch::new(1);
        let reqs1: Vec<Request> = pack.requests(epoch1).collect();
        // Submit [0, 1] on a 1-worker pool (max_inflight = 2): worker blocks on 0, 1 sits in channel.
        pool.sync_wants(0, &[reqs1[0], reqs1[1]], &[]);
        worker_blocks
            .recv_timeout(hang_guard())
            .expect("the worker starts bucket 0");
        // Cancel [1] before worker finishes [0]; worker must skip [1] completely.
        pool.sync_wants(1_000_000, &[reqs1[0]], &[]);
        {
            let (m, cv) = &*gate;
            *m.lock().unwrap() = true;
            cv.notify_all();
        }
        let mut got = Vec::new();
        for _ in 0..200 {
            pool.wait_timeout(hang_guard());
            got.extend(pool.drain().into_iter().map(|(r, _)| r.ordinal()));
            if got.contains(&0) {
                break;
            }
        }
        assert_eq!(got, vec![0]);
        assert!(
            !started_ords.lock().unwrap().contains(&1),
            "cancelled queued bucket 1 should not run worker_load"
        );

        // Calling sync_wants directly on a new epoch WITHOUT explicit rebind_epoch must
        // NOT mark LRU-cached bucket 0 Ready while dropping its completion!
        let epoch2 = Epoch::new(2);
        let reqs2: Vec<Request> = pack.requests(epoch2).collect();
        pool.sync_wants(2_000_000, &[reqs2[0]], &[]);
        let mut got2 = Vec::new();
        for _ in 0..200 {
            pool.wait_timeout(hang_guard());
            got2.extend(pool.drain().into_iter().map(|(r, _)| r.ordinal()));
            if !got2.is_empty() {
                break;
            }
        }
        assert_eq!(got2, vec![0]);
    }

    #[test]
    fn rebind_epoch_cancels_previous_epoch_inflight_jobs_and_prunes_cancel_set() {
        let (pack, shards) = make_test_pack(4);
        let shards = Arc::new(shards);
        let gate = Arc::new((Mutex::new(false), std::sync::Condvar::new()));
        let gate_worker = Arc::clone(&gate);
        let (blocked, worker_blocks) = mpsc::channel();
        let started = Arc::new(Mutex::new(Vec::<(u64, usize)>::new()));
        let started_worker = Arc::clone(&started);
        let load_fn = Arc::new(move |p: &Pack, req: Request| {
            started_worker
                .lock()
                .unwrap()
                .push((req.epoch().raw(), req.ordinal()));
            if req.epoch().raw() == 1 && req.ordinal() == 0 {
                blocked.send(()).unwrap();
                let (m, cv) = &*gate_worker;
                let mut released = m.lock().unwrap();
                while !*released {
                    released = cv.wait(released).unwrap();
                }
            }
            p.decode(req, &shards[req.ordinal()])
        });
        let mut pool =
            NativePackLoader::spawn_pool(Arc::clone(&pack), 1, load_fn).expect("spawn pool");
        let reqs1: Vec<Request> = pack.requests(Epoch::new(1)).collect();
        // Queue [0, 1] on epoch 1: worker blocks on (1, 0), (1, 1) sits in the shared channel.
        pool.sync_wants(0, &[reqs1[0], reqs1[1]], &[]);
        worker_blocks
            .recv_timeout(hang_guard())
            .expect("the worker starts bucket 0");

        // Switch immediately to epoch 2: epoch 1's in-flight jobs [0, 1] MUST be cancelled!
        let _ = pool.rebind_epoch(Epoch::new(2));
        let reqs2: Vec<Request> = pack.requests(Epoch::new(2)).collect();
        pool.sync_wants(1_000_000, &[reqs2[2]], &[]);
        {
            let (m, cv) = &*gate;
            *m.lock().unwrap() = true;
            cv.notify_all();
        }
        let mut got = Vec::new();
        for _ in 0..200 {
            pool.wait_timeout(hang_guard());
            got.extend(pool.drain().into_iter().map(|(r, _)| r.ordinal()));
            if got.contains(&2) {
                break;
            }
        }
        assert_eq!(got, vec![2]);
        assert!(
            !started.lock().unwrap().contains(&(1, 1)),
            "stale epoch 1 queued job 1 must be cancelled on epoch switch instead of starving epoch 2"
        );
        assert!(
            pool.cancelled.lock().unwrap().is_empty(),
            "cancelled IDs must be pruned once workers skip/complete them"
        );
    }
}
