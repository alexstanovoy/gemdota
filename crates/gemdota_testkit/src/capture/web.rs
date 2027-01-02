//! Headless Chromium WebGPU capture backend (`WebHarness`).
//! Serves the dev-gated `gemdota_web` wasm-bindgen package, `pack_worker.js`,
//! `.drp` replays, and unified Pack v13 CAS stores over an in-process localhost
//! HTTP/1.1 keep-alive server driving a persistent headless Chromium WebGPU worker.
use super::{
    CaptureBackend, CaptureError, CaptureSpec, FrameCapture, FrameSpec, HANG_GUARD, cdp::CdpClient,
    chromium::Browser, wait_until,
};
use serde::Serialize;
use std::{
    collections::BTreeMap,
    env,
    fs::{self, File},
    io::{BufRead, BufReader, ErrorKind, Read, Write},
    net::{TcpListener, TcpStream},
    path::{Path, PathBuf},
    process::Command,
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc,
    },
    thread,
    time::Duration,
};

const MAX_POST_BYTES: usize = 64 << 20;
/// How often a wait looks whether the browser is still there.
const POLL_STEP: Duration = Duration::from_millis(200);
/// How long a page that has given up must request nothing.
const QUIET_PAUSE: Duration = Duration::from_millis(550);

const PACK_WORKER_JS: &str = include_str!("../../../gemdota_web/pack_worker.js");
const CLIENT_JS: &str = include_str!("../../../gemdota_web/client.js");
const INDEX_HTML: &str = include_str!("../../../gemdota_web/index.html");
const AUDIO_DEVICE_JS: &str = include_str!("../../../gemdota_web/audio/device.js");
const AUDIO_WORKLET_JS: &str = include_str!("../../../gemdota_web/audio/worklet.js");
const AUDIO_PATH_HTML: &str = include_str!("web_audio.html");
const NEW_DEVICE_HTML: &str = include_str!("web_new_device.html");

const DRIVER_HTML: &str = r#"<!doctype html><meta charset="utf-8"><script type="module">
import init, { WebCaptureRunner } from "/pkg/gemdota_web.js";

function logToHost(msg) {
    fetch("/log", { method: "POST", body: String(msg) }).catch(() => {});
}
window.addEventListener("unhandledrejection", (ev) => {
    const r = ev.reason;
    const msg = r && r.stack ? String(r.stack) : String(r);
    fetch("/error", { method: "POST", body: "unhandledrejection: " + msg }).catch(() => {});
});
window.addEventListener("error", (ev) => {
    const err = ev.error;
    const msg = err && err.stack ? String(err.stack) : String(ev.message);
    fetch("/error", { method: "POST", body: "window.error: " + msg }).catch(() => {});
});
const origConsoleErr = console.error.bind(console);
console.error = (...args) => {
    origConsoleErr(...args);
    logToHost("console.error: " + args.map(String).join(" "));
};

async function loadPackWithWorkers(runner, baseUrl, workers) {
    const absBase = new URL(baseUrl, window.location.href).href.replace(/\/+$/, "");
    const curResp = await fetch(`${absBase}/current.json`, { cache: "no-cache" });
    if (!curResp.ok) throw new Error(`current.json HTTP ${curResp.status}`);
    const rootB3 = runner.select_pack_root(await curResp.text());
    const manifestResp = await fetch(`${absBase}/roots/${rootB3}.gd2m`, { cache: "force-cache" });
    if (!manifestResp.ok) throw new Error(`manifest HTTP ${manifestResp.status}`);
    const manifestBytes = new Uint8Array(await manifestResp.arrayBuffer());
    const jobs = JSON.parse(runner.mount_pack_manifest(rootB3, manifestBytes));
    if (jobs.length === 0) return;

    let nextIdx = 0;
    let completed = 0;
    await new Promise((resolve, reject) => {
        let failed = false;
        function dispatch(worker) {
            if (failed) return;
            if (nextIdx >= jobs.length) {
                if (completed >= jobs.length) resolve();
                return;
            }
            const item = jobs[nextIdx++];
            worker.postMessage({
                job_id: item.bucket + 1,
                epoch: 1,
                bucket: item.bucket,
                bundle_b3: item.bundle_b3,
                codec: item.codec,
                stored_len: item.stored_len,
                raw_len: item.raw_len,
                raw_digest: item.raw_digest,
                store_base: absBase,
                transcode_lz4: true,
            });
        }
        for (const worker of workers) {
            worker.onmessage = (ev) => {
                if (failed) return;
                const msg = ev.data;
                if (msg && (msg.type === "gc_done" || msg.type === "bg_flushed" || msg.type === "progress")) return;
                if (!msg || !msg.ok) {
                    failed = true;
                    reject(new Error(`worker bucket ${msg?.bucket}: ${msg?.error ?? "failed"}`));
                    return;
                }
                try {
                    runner.push_decoded_bundle(msg.bucket, new Uint8Array(msg.flat));
                } catch (err) {
                    failed = true;
                    reject(err);
                    return;
                }
                completed++;
                if (completed >= jobs.length) {
                    resolve();
                } else {
                    dispatch(worker);
                }
            };
            worker.onerror = (ev) => {
                if (failed) return;
                failed = true;
                reject(new Error(`pack_worker error: ${ev.message ?? ev}`));
            };
        }
        for (const worker of workers) {
            dispatch(worker);
        }
    });
}

try {
    await init();
    const runner = await WebCaptureRunner.init();
    await fetch("/adapter", { method: "POST", body: runner.adapter_info() });
    const workerCount = Math.min(4, Math.max(1, navigator.hardwareConcurrency || 4));
    const workers = Array.from(
        { length: workerCount },
        () => new Worker("/pack_worker.js", { type: "module" }),
    );
    let mountedPack = null;
    const replayCache = new Map();
    const emptyBytes = new Uint8Array(0);
    try {
        while (true) {
            const batchResp = await fetch("/next-batch", { cache: "no-store" });
            if (batchResp.status === 204) break;
            if (!batchResp.ok) throw new Error(`next-batch HTTP ${batchResp.status}`);
            const batch = await batchResp.json();
            for (const job of batch.jobs) {
                if (mountedPack !== job.pack_url) {
                    await loadPackWithWorkers(runner, job.pack_url, workers);
                    mountedPack = job.pack_url;
                }
                let replayBytes = emptyBytes;
                if (job.replay_url) {
                    replayBytes = replayCache.get(job.replay_url);
                    if (!replayBytes) {
                        const replayResp = await fetch(job.replay_url, { cache: "no-store" });
                        if (!replayResp.ok) throw new Error(`replay HTTP ${replayResp.status}`);
                        replayBytes = new Uint8Array(await replayResp.arrayBuffer());
                        replayCache.set(job.replay_url, replayBytes);
                    }
                }
                const specJson = JSON.stringify(job.spec);
                const out = job.cold
                    ? await runner.capture_cold(specJson, replayBytes)
                    : await runner.capture(specJson, replayBytes);
                const jsonBytes = new TextEncoder().encode(out.json);
                const rgba = out.rgba8;
                out.free();
                const payload = new Uint8Array(4 + jsonBytes.length + rgba.length);
                new DataView(payload.buffer).setUint32(0, jsonBytes.length, true);
                payload.set(jsonBytes, 4);
                payload.set(rgba, 4 + jsonBytes.length);
                const post = await fetch(`/result/${batch.id}/${job.index}`, {
                    method: "POST",
                    body: payload,
                });
                if (!post.ok) throw new Error(`POST /result/${batch.id}/${job.index} HTTP ${post.status}`);
            }
            const done = await fetch(`/batch-done/${batch.id}`, { method: "POST", body: "ok" });
            if (!done.ok) throw new Error(`POST /batch-done/${batch.id} HTTP ${done.status}`);
        }
    } finally {
        for (const w of workers) w.terminate();
        runner.free();
    }
} catch (err) {
    const msg = err && err.stack ? String(err.stack) : String(err);
    await fetch("/error", { method: "POST", body: msg });
}
</script>"#;

/// Headless Chromium WebGPU deterministic capture harness.
/// Reuses one persistent Chromium WebGPU worker across batches and shuts it down cleanly on `Drop`.
pub struct WebHarness {
    pkg_dir: PathBuf,
    worker: Mutex<Option<PersistentWorker>>,
}

impl WebHarness {
    /// Construct a `WebHarness` using an explicit wasm-bindgen package directory.
    pub fn new(pkg_dir: PathBuf) -> Result<Self, CaptureError> {
        verify_pkg_dir(&pkg_dir)?;
        Ok(Self {
            pkg_dir,
            worker: Mutex::new(None),
        })
    }

    /// Locate `web-pkg-capture` via `GEMDOTA_WEB_CAPTURE_PKG` or `CARGO_TARGET_DIR`,
    /// running `wasm-bindgen` automatically when a compiled `gemdota_web.wasm` is present.
    pub fn discover() -> Result<Self, CaptureError> {
        let pkg_dir = resolve_web_pkg()?;
        Self::new(pkg_dir)
    }

    #[must_use]
    pub fn pkg_dir(&self) -> &Path {
        &self.pkg_dir
    }

    /// Execute one cold, uncached single-frame capture inside Chromium WebGPU
    /// (bypassing `CaptureSession` caches) for cold-vs-warm proof tests.
    pub fn capture_cold(&self, spec: &FrameSpec) -> Result<FrameCapture, CaptureError> {
        let mut results = self.run_specs(std::slice::from_ref(spec), true)?;
        results
            .pop()
            .ok_or_else(|| CaptureError::Web("browser returned no cold capture".into()))
    }

    fn run_specs(
        &self,
        specs: &[FrameSpec],
        cold: bool,
    ) -> Result<Vec<FrameCapture>, CaptureError> {
        if specs.is_empty() {
            return Ok(Vec::new());
        }
        let mut worker_slot = self
            .worker
            .lock()
            .map_err(|_| CaptureError::Web("web worker lock poisoned".into()))?;
        if worker_slot.is_none() {
            *worker_slot = Some(PersistentWorker::spawn(&self.pkg_dir)?);
        }
        let worker = worker_slot.as_mut().expect("worker spawned above");
        let res = worker.execute_batch(specs, cold);
        if res.is_err() {
            // Tear down broken browser session so any subsequent call starts cleanly.
            let _ = worker_slot.take();
        }
        res
    }
}

impl CaptureBackend for WebHarness {
    fn name(&self) -> &'static str {
        "web-webgpu"
    }

    fn capture(&self, spec: &FrameSpec) -> Result<FrameCapture, CaptureError> {
        let mut results = self.capture_batch(std::slice::from_ref(spec))?;
        results
            .pop()
            .ok_or_else(|| CaptureError::Web("browser returned no capture".into()))
    }

    fn capture_batch(&self, specs: &[FrameSpec]) -> Result<Vec<FrameCapture>, CaptureError> {
        self.run_specs(specs, false)
    }
}

#[derive(Serialize)]
struct BrowserBatch {
    id: u64,
    jobs: Vec<BrowserJob>,
}

#[derive(Serialize)]
struct BrowserJob {
    index: usize,
    pack_url: String,
    replay_url: String,
    cold: bool,
    spec: CaptureSpec,
}

enum ServerEvent {
    BatchDone(u64),
    Error(String),
}

struct PendingBatch {
    next_id: u64,
    queued: Option<Vec<u8>>,
    shutdown: bool,
}

type PackRegistry = (BTreeMap<(PathBuf, [u8; 32]), usize>, Vec<PathBuf>);

struct ServerState {
    pkg_dir: PathBuf,
    packs: Mutex<PackRegistry>,
    replays: Mutex<BTreeMap<String, Vec<u8>>>,
    batch: Mutex<PendingBatch>,
    batch_cv: Condvar,
    results: Mutex<BTreeMap<(u64, usize), FrameCapture>>,
    events: Mutex<Option<mpsc::Sender<ServerEvent>>>,
}

impl ServerState {
    fn register_pack(&self, pack_dir: &Path) -> Result<usize, CaptureError> {
        let canonical = fs::canonicalize(pack_dir).map_err(|e| {
            CaptureError::Pack(format!("canonicalize pack dir {}: {e}", pack_dir.display()))
        })?;
        let current_path = canonical.join("current.json");
        if !current_path.is_file() {
            return Err(CaptureError::Pack(format!(
                "Pack v13 store missing current.json in {}",
                canonical.display()
            )));
        }
        let cur_bytes = fs::read(&current_path)?;
        let cur_hash = *blake3::hash(&cur_bytes).as_bytes();
        let mut guard = self
            .packs
            .lock()
            .map_err(|_| CaptureError::Web("packs lock poisoned".into()))?;
        let key = (canonical.clone(), cur_hash);
        if let Some(&id) = guard.0.get(&key) {
            return Ok(id);
        }
        let id = guard.1.len();
        guard.1.push(canonical);
        guard.0.insert(key, id);
        Ok(id)
    }

    fn pack_root(&self, id: usize) -> Option<PathBuf> {
        self.packs.lock().ok()?.1.get(id).cloned()
    }

    fn register_replay(&self, bytes: Vec<u8>) -> Result<String, CaptureError> {
        let hash = blake3::hash(&bytes).to_hex().to_string();
        let mut guard = self
            .replays
            .lock()
            .map_err(|_| CaptureError::Web("replays lock poisoned".into()))?;
        guard.entry(hash.clone()).or_insert(bytes);
        Ok(hash)
    }

    fn send_event(&self, event: ServerEvent) {
        if let Ok(guard) = self.events.lock()
            && let Some(tx) = guard.as_ref()
        {
            drop(tx.send(event));
        }
    }
}

struct PersistentWorker {
    port: u16,
    state: Arc<ServerState>,
    stop: Arc<AtomicBool>,
    /// None once it is closed.
    browser: Option<Browser>,
    server_thread: Option<thread::JoinHandle<()>>,
}

impl PersistentWorker {
    fn spawn(pkg_dir: &Path) -> Result<Self, CaptureError> {
        let state = Arc::new(ServerState {
            pkg_dir: pkg_dir.to_path_buf(),
            packs: Mutex::new((BTreeMap::new(), Vec::new())),
            replays: Mutex::new(BTreeMap::new()),
            batch: Mutex::new(PendingBatch {
                next_id: 1,
                queued: None,
                shutdown: false,
            }),
            batch_cv: Condvar::new(),
            results: Mutex::new(BTreeMap::new()),
            events: Mutex::new(None),
        });
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let port = listener.local_addr()?.port();
        let stop = Arc::new(AtomicBool::new(false));
        let server_thread = spawn_http_server(listener, state.clone(), stop.clone());

        // Its server ends with it, whether or not the browser starts.
        let mut worker = Self {
            port,
            state,
            stop,
            browser: None,
            server_thread: Some(server_thread),
        };
        worker.browser = Some(Browser::open(&format!("http://127.0.0.1:{port}/"), &[])?);
        Ok(worker)
    }

    /// Say what went wrong, with what the browser has to say about it.
    fn failure(&mut self, what: &str) -> CaptureError {
        let said = self.browser.as_mut().map(Browser::said);
        CaptureError::Web(format!("{what}\nstderr: {}", said.unwrap_or_default()))
    }

    fn execute_batch(
        &mut self,
        specs: &[FrameSpec],
        cold: bool,
    ) -> Result<Vec<FrameCapture>, CaptureError> {
        let mut jobs = Vec::with_capacity(specs.len());
        for (index, spec) in specs.iter().enumerate() {
            let pack_id = self.state.register_pack(&spec.pack_dir)?;
            let replay_url = if spec.scene.is_match() {
                let hash = self.state.register_replay(spec.load_replay_bytes()?)?;
                format!("/replays/{hash}.drp")
            } else {
                String::new()
            };
            jobs.push(BrowserJob {
                index,
                pack_url: format!("/pack/{pack_id}"),
                replay_url,
                cold,
                spec: spec.to_capture_spec(),
            });
        }

        let (tx, rx) = mpsc::channel::<ServerEvent>();
        {
            let mut events = self
                .state
                .events
                .lock()
                .map_err(|_| CaptureError::Web("events lock poisoned".into()))?;
            *events = Some(tx);
        }

        let batch_id = {
            let mut pending = self
                .state
                .batch
                .lock()
                .map_err(|_| CaptureError::Web("batch lock poisoned".into()))?;
            let id = pending.next_id;
            pending.next_id = pending.next_id.saturating_add(1);
            let payload = serde_json::to_vec(&BrowserBatch { id, jobs })?;
            pending.queued = Some(payload);
            self.state.batch_cv.notify_all();
            id
        };

        let outcome = self.await_batch(batch_id, specs, &rx);
        if let Ok(mut events) = self.state.events.lock() {
            *events = None;
        }
        outcome?;

        let mut map = self
            .state
            .results
            .lock()
            .map_err(|_| CaptureError::Web("result lock poisoned".into()))?;
        let mut out = Vec::with_capacity(specs.len());
        for idx in 0..specs.len() {
            let cap = map.remove(&(batch_id, idx)).ok_or_else(|| {
                CaptureError::Web(format!(
                    "missing capture result for batch {batch_id} job {idx}"
                ))
            })?;
            out.push(cap);
        }
        Ok(out)
    }
}

impl PersistentWorker {
    /// Wait until the page has delivered the batch, for as long as it goes on delivering frames.
    fn await_batch(
        &mut self,
        batch_id: u64,
        specs: &[FrameSpec],
        events: &mpsc::Receiver<ServerEvent>,
    ) -> Result<(), CaptureError> {
        let mut completed = 0;
        let mut stalled = Duration::ZERO;
        while stalled < HANG_GUARD {
            match events.recv_timeout(POLL_STEP) {
                Ok(ServerEvent::BatchDone(done)) if done == batch_id => return Ok(()),
                Ok(ServerEvent::BatchDone(_)) => {}
                Ok(ServerEvent::Error(error)) => {
                    return Err(self.failure(&format!("browser capture failed: {error}")));
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    return Err(self.failure("browser event channel closed"));
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    if let Some(status) = self.browser.as_mut().and_then(Browser::exited) {
                        let ended = format!("browser exited prematurely ({status})");
                        return Err(self.failure(&ended));
                    }
                    let results = self.state.results.lock();
                    let count = results
                        .map(|frames| {
                            frames
                                .keys()
                                .filter(|(batch, _)| *batch == batch_id)
                                .count()
                        })
                        .unwrap_or(completed);
                    if count > completed {
                        completed = count;
                        stalled = Duration::ZERO;
                    } else {
                        stalled += POLL_STEP;
                    }
                }
            }
        }
        let next = specs.get(completed).map_or("<done>", |spec| &spec.id);
        Err(self.failure(&format!(
            "browser capture stalled for {} s after {completed}/{} jobs (next={next})",
            HANG_GUARD.as_secs(),
            specs.len()
        )))
    }
}

impl Drop for PersistentWorker {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Ok(mut pending) = self.state.batch.lock() {
            pending.shutdown = true;
            self.state.batch_cv.notify_all();
        }
        self.browser = None;
        // Best-effort wake for blocking accept(); listener may already have closed.
        drop(TcpStream::connect(("127.0.0.1", self.port)));
        if let Some(handle) = self.server_thread.take()
            && let Err(err) = handle.join()
        {
            eprintln!("capture http server thread panicked: {err:?}");
        }
    }
}

fn spawn_http_server(
    listener: TcpListener,
    state: Arc<ServerState>,
    stop: Arc<AtomicBool>,
) -> thread::JoinHandle<()> {
    thread::spawn(move || {
        let mut workers: Vec<thread::JoinHandle<()>> = Vec::new();
        for stream in listener.incoming() {
            if stop.load(Ordering::Relaxed) {
                break;
            }
            let Ok(stream) = stream else {
                continue;
            };
            if let Err(err) = stream.set_nodelay(true) {
                eprintln!("capture http nodelay: {err}");
            }
            workers.retain(|h| !h.is_finished());
            let state = state.clone();
            let stop_worker = stop.clone();
            workers.push(thread::spawn(move || {
                if let Err(err) = handle_connection(stream, &state, &stop_worker)
                    && !is_expected_disconnect(&err)
                {
                    eprintln!("capture http connection error: {err}");
                }
            }));
        }
        for handle in workers {
            if let Err(err) = handle.join() {
                eprintln!("capture http worker panicked: {err:?}");
            }
        }
    })
}

fn is_expected_disconnect(err: &std::io::Error) -> bool {
    matches!(
        err.kind(),
        ErrorKind::ConnectionReset
            | ErrorKind::BrokenPipe
            | ErrorKind::UnexpectedEof
            | ErrorKind::ConnectionAborted
    )
}

/// Wait for the first byte of the next request. There is none once the browser has closed the
/// connection or the server stops.
fn next_request(reader: &mut BufReader<TcpStream>, stop: &AtomicBool) -> std::io::Result<bool> {
    reader.get_ref().set_read_timeout(Some(POLL_STEP))?;
    while !stop.load(Ordering::Relaxed) {
        match reader.fill_buf().map(|begun| !begun.is_empty()) {
            Ok(begun) => {
                reader.get_ref().set_read_timeout(Some(HANG_GUARD))?;
                return Ok(begun);
            }
            Err(err) if matches!(err.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {}
            Err(err) => return Err(err),
        }
    }
    Ok(false)
}

fn handle_connection(
    mut stream: TcpStream,
    state: &ServerState,
    stop: &AtomicBool,
) -> std::io::Result<()> {
    let mut reader = BufReader::new(stream.try_clone()?);
    while next_request(&mut reader, stop)? {
        let mut request_line = String::new();
        reader.read_line(&mut request_line)?;
        let mut parts = request_line.split_whitespace();
        let method = parts.next().unwrap_or("");
        let raw_target = parts.next().unwrap_or("/");
        let path = raw_target.split('?').next().unwrap_or("/");

        let mut content_length: usize = 0;
        let mut want_close = false;
        loop {
            let mut line = String::new();
            if reader.read_line(&mut line)? == 0 {
                return Ok(());
            }
            let trimmed = line.trim_end_matches(['\r', '\n']);
            if trimmed.is_empty() {
                break;
            }
            if let Some((name, val)) = trimmed.split_once(':') {
                if name.eq_ignore_ascii_case("content-length") {
                    content_length = val.trim().parse().unwrap_or(0);
                } else if name.eq_ignore_ascii_case("connection")
                    && val.trim().eq_ignore_ascii_case("close")
                {
                    want_close = true;
                }
            }
        }

        let keep_alive = !want_close && !stop.load(Ordering::Relaxed);
        let should_continue = match method {
            "GET" | "HEAD" => {
                let head_only = method == "HEAD";
                serve_get(&mut stream, state, path, head_only, keep_alive)?
            }
            "POST" => {
                if content_length > MAX_POST_BYTES {
                    send_simple(
                        &mut stream,
                        413,
                        "Payload Too Large",
                        "text/plain",
                        b"too large",
                        false,
                    )?;
                    return Ok(());
                }
                let mut body = vec![0_u8; content_length];
                reader.read_exact(&mut body)?;
                serve_post(&mut stream, state, path, &body, keep_alive)?;
                keep_alive
            }
            _ => {
                send_simple(
                    &mut stream,
                    405,
                    "Method Not Allowed",
                    "text/plain",
                    b"method",
                    keep_alive,
                )?;
                keep_alive
            }
        };
        stream.flush()?;
        if !should_continue {
            return Ok(());
        }
    }
    Ok(())
}

fn serve_get(
    stream: &mut TcpStream,
    state: &ServerState,
    path: &str,
    head_only: bool,
    keep_alive: bool,
) -> std::io::Result<bool> {
    if path == "/" || path == "/index.html" {
        send_bytes(
            stream,
            "text/html; charset=utf-8",
            DRIVER_HTML.as_bytes(),
            head_only,
            keep_alive,
        )?;
        return Ok(keep_alive);
    }
    if path == "/pack_worker.js" {
        send_bytes(
            stream,
            "text/javascript; charset=utf-8",
            PACK_WORKER_JS.as_bytes(),
            head_only,
            keep_alive,
        )?;
        return Ok(keep_alive);
    }
    if path == "/next-batch" {
        let next_payload = {
            let Ok(mut pending) = state.batch.lock() else {
                send_simple(stream, 204, "No Content", "text/plain", b"", false)?;
                return Ok(false);
            };
            loop {
                if let Some(payload) = pending.queued.take() {
                    break Some(payload);
                }
                if pending.shutdown {
                    break None;
                }
                let Ok(guard) = state.batch_cv.wait(pending) else {
                    break None;
                };
                pending = guard;
            }
        };
        return match next_payload {
            Some(payload) => {
                send_bytes(stream, "application/json", &payload, head_only, keep_alive)?;
                Ok(keep_alive)
            }
            None => {
                send_simple(stream, 204, "No Content", "text/plain", b"", false)?;
                Ok(false)
            }
        };
    }
    if let Some(rel) = path.strip_prefix("/pkg/") {
        let Some(target) = safe_join(&state.pkg_dir, rel) else {
            send_simple(
                stream,
                404,
                "Not Found",
                "text/plain",
                b"not found",
                keep_alive,
            )?;
            return Ok(keep_alive);
        };
        send_file(stream, &target, head_only, keep_alive)?;
        return Ok(keep_alive);
    }
    if let Some(rest) = path.strip_prefix("/replays/")
        && let Some(hash) = rest.strip_suffix(".drp")
    {
        let bytes = state
            .replays
            .lock()
            .ok()
            .and_then(|map| map.get(hash).cloned());
        if let Some(bytes) = bytes {
            send_bytes(
                stream,
                "application/octet-stream",
                &bytes,
                head_only,
                keep_alive,
            )?;
            return Ok(keep_alive);
        }
    }
    if let Some(rest) = path.strip_prefix("/pack/")
        && let Some((id_str, rel)) = rest.split_once('/')
        && let Ok(id) = id_str.parse::<usize>()
        && let Some(pack_root) = state.pack_root(id)
        && let Some(target) = safe_join(&pack_root, rel)
    {
        send_file(stream, &target, head_only, keep_alive)?;
        return Ok(keep_alive);
    }
    send_simple(
        stream,
        404,
        "Not Found",
        "text/plain",
        b"not found",
        keep_alive,
    )?;
    Ok(keep_alive)
}

fn serve_post(
    stream: &mut TcpStream,
    state: &ServerState,
    path: &str,
    body: &[u8],
    keep_alive: bool,
) -> std::io::Result<()> {
    if path == "/adapter" {
        eprintln!("WEB_CAPTURE_ADAPTER: {}", String::from_utf8_lossy(body));
        return send_simple(stream, 200, "OK", "text/plain", b"ok", keep_alive);
    }
    if path == "/log" {
        eprintln!("WEB_CAPTURE_LOG: {}", String::from_utf8_lossy(body));
        return send_simple(stream, 200, "OK", "text/plain", b"ok", keep_alive);
    }
    if let Some(id_str) = path.strip_prefix("/batch-done/")
        && let Ok(batch_id) = id_str.parse::<u64>()
    {
        state.send_event(ServerEvent::BatchDone(batch_id));
        return send_simple(stream, 200, "OK", "text/plain", b"ok", keep_alive);
    }
    if path == "/error" {
        let msg = String::from_utf8_lossy(body).into_owned();
        state.send_event(ServerEvent::Error(msg));
        return send_simple(stream, 200, "OK", "text/plain", b"recorded", false);
    }
    if let Some(rest) = path.strip_prefix("/result/")
        && let Some((batch_str, idx_str)) = rest.split_once('/')
        && let (Ok(batch_id), Ok(idx)) = (batch_str.parse::<u64>(), idx_str.parse::<usize>())
    {
        if body.len() < 4 {
            return send_simple(
                stream,
                400,
                "Bad Request",
                "text/plain",
                b"short body",
                keep_alive,
            );
        }
        let json_len = u32::from_le_bytes([body[0], body[1], body[2], body[3]]) as usize;
        if body.len() < 4 + json_len {
            return send_simple(
                stream,
                400,
                "Bad Request",
                "text/plain",
                b"truncated json",
                keep_alive,
            );
        }
        let Ok(json_str) = std::str::from_utf8(&body[4..4 + json_len]) else {
            return send_simple(
                stream,
                400,
                "Bad Request",
                "text/plain",
                b"invalid utf8",
                keep_alive,
            );
        };
        let rgba8 = body[4 + json_len..].to_vec();
        match FrameCapture::from_json(json_str, rgba8) {
            Ok(capture) => {
                if let Ok(mut guard) = state.results.lock() {
                    guard.insert((batch_id, idx), capture);
                }
                return send_simple(stream, 200, "OK", "text/plain", b"ok", keep_alive);
            }
            Err(err) => {
                state.send_event(ServerEvent::Error(format!(
                    "decode result {batch_id}/{idx}: {err}"
                )));
                return send_simple(
                    stream,
                    400,
                    "Bad Request",
                    "text/plain",
                    b"bad capture json",
                    false,
                );
            }
        }
    }
    send_simple(
        stream,
        404,
        "Not Found",
        "text/plain",
        b"not found",
        keep_alive,
    )
}

fn conn_header(keep_alive: bool) -> &'static str {
    if keep_alive { "keep-alive" } else { "close" }
}

fn safe_join(root: &Path, rel: &str) -> Option<PathBuf> {
    if rel.is_empty() || rel.contains("..") || rel.contains('\\') || rel.starts_with('/') {
        return None;
    }
    let root = fs::canonicalize(root).ok()?;
    let candidate = fs::canonicalize(root.join(rel)).ok()?;
    (candidate.starts_with(&root) && candidate.is_file()).then_some(candidate)
}

fn mime_for(path: &Path) -> &'static str {
    match path
        .extension()
        .and_then(|s| s.to_str())
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("html") => "text/html; charset=utf-8",
        Some("js" | "mjs") => "text/javascript; charset=utf-8",
        Some("wasm") => "application/wasm",
        Some("json") => "application/json",
        _ => "application/octet-stream",
    }
}

fn send_simple(
    stream: &mut TcpStream,
    code: u16,
    reason: &str,
    ctype: &str,
    body: &[u8],
    keep_alive: bool,
) -> std::io::Result<()> {
    let conn = conn_header(keep_alive);
    write!(
        stream,
        "HTTP/1.1 {code} {reason}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: {conn}\r\n\r\n",
        body.len()
    )?;
    if !body.is_empty() {
        stream.write_all(body)?;
    }
    Ok(())
}

fn send_bytes(
    stream: &mut TcpStream,
    ctype: &str,
    body: &[u8],
    head_only: bool,
    keep_alive: bool,
) -> std::io::Result<()> {
    let conn = conn_header(keep_alive);
    write!(
        stream,
        "HTTP/1.1 200 OK\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nCache-Control: no-cache\r\nConnection: {conn}\r\n\r\n",
        body.len()
    )?;
    if !head_only && !body.is_empty() {
        stream.write_all(body)?;
    }
    Ok(())
}

fn cache_control_for(path: &Path) -> &'static str {
    match path
        .extension()
        .and_then(|s| s.to_str())
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("gd2m" | "gd2b") => "public, max-age=31536000, immutable",
        _ => "no-cache",
    }
}

fn send_file(
    stream: &mut TcpStream,
    path: &Path,
    head_only: bool,
    keep_alive: bool,
) -> std::io::Result<()> {
    let mut file = File::open(path)?;
    let size = file.metadata()?.len();
    let ctype = mime_for(path);
    let cache = cache_control_for(path);
    let conn = conn_header(keep_alive);
    write!(
        stream,
        "HTTP/1.1 200 OK\r\nContent-Type: {ctype}\r\nContent-Length: {size}\r\nCache-Control: {cache}\r\nConnection: {conn}\r\n\r\n"
    )?;
    if !head_only {
        stream_exact(&mut file, stream, size)?;
    }
    Ok(())
}

fn stream_exact(
    file: &mut File,
    stream: &mut TcpStream,
    mut remaining: u64,
) -> std::io::Result<()> {
    let mut buf = [0_u8; 65536];
    while remaining > 0 {
        let want = (remaining as usize).min(buf.len());
        let read = file.read(&mut buf[..want])?;
        if read == 0 {
            break;
        }
        stream.write_all(&buf[..read])?;
        remaining -= read as u64;
    }
    Ok(())
}

fn verify_pkg_dir(dir: &Path) -> Result<(), CaptureError> {
    if !dir.join("gemdota_web.js").is_file() || !dir.join("gemdota_web_bg.wasm").is_file() {
        return Err(CaptureError::Web(format!(
            "missing gemdota_web.js / gemdota_web_bg.wasm in {}. Build with:\n  \
             cargo build --locked -p gemdota_web --target wasm32-unknown-unknown --profile test-release --features snapshot,deterministic-render\n  \
             wasm-bindgen --target web --out-dir {} <target>/wasm32-unknown-unknown/test-release/gemdota_web.wasm",
            dir.display(),
            dir.display()
        )));
    }
    Ok(())
}

pub(super) fn resolve_web_pkg() -> Result<PathBuf, CaptureError> {
    if let Some(env_dir) = env::var_os("GEMDOTA_WEB_CAPTURE_PKG") {
        let dir = PathBuf::from(env_dir);
        verify_pkg_dir(&dir)?;
        return Ok(dir);
    }
    static BINDGEN_LOCK: Mutex<()> = Mutex::new(());
    let _guard = BINDGEN_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let named = env::var_os("CARGO_TARGET_DIR").filter(|named| !named.is_empty());
    let checkout = Path::new(env!("CARGO_MANIFEST_DIR")).ancestors().nth(2);
    // A test runs in the directory of its crate, and a relative path is one of the checkout.
    let target_dir = checkout
        .expect("workspace root")
        .join(named.unwrap_or_else(|| "target".into()));
    let pkg_dir = target_dir.join("web-pkg-capture");
    let wasm_candidates = [
        target_dir.join("wasm32-unknown-unknown/test-release/gemdota_web.wasm"),
        target_dir.join("wasm32-unknown-unknown/release/gemdota_web.wasm"),
        target_dir.join("wasm32-unknown-unknown/debug/gemdota_web.wasm"),
    ];
    let existing_wasm = wasm_candidates.iter().find(|p| p.is_file());
    let need_bindgen = !pkg_dir.join("gemdota_web.js").is_file()
        || !pkg_dir.join("gemdota_web_bg.wasm").is_file()
        || existing_wasm.is_some_and(|wasm| is_newer(wasm, &pkg_dir.join("gemdota_web_bg.wasm")));

    if need_bindgen && let Some(wasm) = existing_wasm {
        let bindgen = find_wasm_bindgen()?;
        fs::create_dir_all(&pkg_dir)?;
        let output = Command::new(&bindgen)
            .arg("--target")
            .arg("web")
            .arg("--out-dir")
            .arg(&pkg_dir)
            .arg(wasm)
            .output()
            .map_err(|e| CaptureError::Web(format!("run {}: {e}", bindgen.display())))?;
        if !output.status.success() {
            return Err(CaptureError::Web(format!(
                "wasm-bindgen failed: {}",
                String::from_utf8_lossy(&output.stderr)
            )));
        }
    }
    verify_pkg_dir(&pkg_dir)?;
    Ok(pkg_dir)
}

fn is_newer(src: &Path, dst: &Path) -> bool {
    let Ok(sm) = fs::metadata(src).and_then(|m| m.modified()) else {
        return false;
    };
    let Ok(dm) = fs::metadata(dst).and_then(|m| m.modified()) else {
        return true;
    };
    sm > dm
}

fn find_wasm_bindgen() -> Result<PathBuf, CaptureError> {
    if let Some(path) = env::var_os("WASM_BINDGEN") {
        let p = PathBuf::from(path);
        if p.is_file() {
            return Ok(p);
        }
    }
    if let Some(cargo_home) = env::var_os("CARGO_HOME") {
        let p = PathBuf::from(cargo_home).join("bin/wasm-bindgen");
        if p.is_file() {
            return Ok(p);
        }
    }
    if let Some(paths) = env::var_os("PATH") {
        for dir in env::split_paths(&paths) {
            let candidate = dir.join("wasm-bindgen");
            if candidate.is_file() {
                return Ok(candidate);
            }
        }
    }
    Err(CaptureError::Web(
        "wasm-bindgen not found on PATH or CARGO_HOME/bin".into(),
    ))
}

/// Results of real end-user headless Chromium E2E tests against unmodified `index.html` +
/// `client.js` + `pack_worker.js` + built `gemdota_web` WASM.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EndUserWebBootReport {
    /// Case 1: Cold boot with HTTP 404 menu bucket surfaces visible error notice (no hang).
    pub cold_boot_404_notice: Option<String>,
    /// Case 2a: Cold boot with HTTP 503 menu failures surfaces visible failure notice.
    pub cold_boot_503_exhaust_notice: Option<String>,
    /// Case 2b: After host-time backoff & HTTP 200 recovery, Dashboard mounts and hides `#notice`.
    pub cold_boot_503_recovered_hidden: bool,
    /// Case 2c (Nit 2): Total `/pack/blobs/<menu>` HTTP requests observed across exhaustion + recovery (`>= 13`).
    pub cold_boot_503_hits: u64,
    /// Case 3a: Broken 404 `pack_worker.js` surfaces visible worker-pool fatal notice.
    pub broken_worker_notice: Option<String>,
    /// Case 3b: Total `/pack_worker.js` 404 requests stay strictly bounded (`<= 12`, no storm).
    pub broken_worker_hits: u64,
    pub broken_worker_hits_stable_after_pause: bool,
    /// Case 4: Cross-origin `?pack=https://evil.example/pack` rejected in real `index.html`.
    pub cross_origin_notice: Option<String>,
    /// Case 5: Missing `/audio/device.js` (HTTP 404) stays non-fatal and Main Menu still boots cleanly.
    pub audio_device_404_booted_cleanly: bool,
    /// Case 5: The first click, and nothing before it, requests the missing script.
    pub audio_404_requested_by_click: bool,
    /// Case 5: Sound notice on screen after that click.
    pub audio_404_notice: Option<String>,
    /// Case 5: With the notice up, a click on HEROES still changes the menu page.
    pub audio_404_menu_still_navigates: bool,
    /// Case 5: Uncaught page errors.
    pub audio_404_page_errors: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Deserialize)]
pub struct EndUserWebLifecycleReport {
    pub ok: bool,
    pub error: Option<String>,
    pub demo1_peak_resident_bytes: u64,
    pub demo1_steady_resident_bytes: u64,
    pub practice_peak_resident_bytes: u64,
    pub practice_steady_resident_bytes: u64,
    pub demo2_steady_resident_bytes: u64,
    pub total_pop_in: u32,
    pub rebuilds: u64,
    pub residency_failures: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Deserialize)]
pub struct EndUserWebLateSpawnReport {
    pub ok: bool,
    pub error: Option<String>,
    pub peak_resident_bytes: u64,
    pub steady_resident_bytes: u64,
    pub actors_before: u64,
    pub actors_after: u64,
    pub rig_errors: u64,
    pub residency_failures: u64,
    pub missing: u64,
}

#[derive(Clone, Debug, PartialEq, serde::Deserialize)]
pub struct EndUserWebAudioReport {
    pub before_gesture_contexts: u32,
    pub contexts_created: u32,
    pub context_state: String,
    pub sample_rate: u32,
    pub worklet_loaded: bool,
    pub worklet_node_created: bool,
    pub worklet_started: bool,
    pub blocks_delivered: u64,
    pub non_zero_samples: u64,
    pub peak_abs: f64,
    /// Frames of 16 to 45 ms with a spike of some 100 ms now and then.
    pub uneven: WebAudioStretch,
    /// One frame that takes far longer than any sound is mixed ahead, and those after it.
    pub frozen: WebAudioStretch,
    /// Ordinary frames again.
    pub thawed: WebAudioStretch,
    pub console_errors: Vec<String>,
    pub page_errors: Vec<String>,
}

/// What the worklet had nothing to play for while the page drew these frames.
#[derive(Clone, Debug, PartialEq, serde::Deserialize)]
pub struct WebAudioStretch {
    pub frames: u32,
    pub longest_ms: f64,
    pub starved_ms: f64,
    /// By how much frames came later than 120 ms after the last. A busy host has such frames, and
    /// no more than this may be lost to them.
    pub excused_ms: f64,
}

/// How a match looks on a second device, as `web_new_device.html` sees it.
#[derive(Clone, Debug, PartialEq, Eq, serde::Deserialize)]
pub struct WebNewDeviceReport {
    /// Files the client had let go of and needs again.
    pub waited_for: u32,
    /// Frames that were shown while such files were missing.
    pub shown_early: u32,
    /// Pixels that are not what they were on the first device, and by how much at most.
    pub differing: u32,
    pub largest: u32,
    /// Pixels that are not dark, of all that were compared.
    pub lit: u32,
    pub error: Option<String>,
}

/// What a page plays while its audio stands still between the steps of `web_audio.html`.
#[derive(Clone, Debug, PartialEq, serde::Deserialize)]
pub struct WebAudioPathReport {
    /// How far any frame was from what the mixer meant for it.
    pub off: f64,
    /// Messages whose memory came back to the page.
    pub returned: u32,
    /// The largest step while sounds took the place of each other amid their turns.
    pub step: f64,
    pub not_a_number: u32,
    /// Frames that were heard before the first one the mixer meant to be.
    pub early: u32,
    pub on_time: f64,
    pub connected_at_another_rate: u32,
    pub rate_errors: Vec<String>,
    /// What a message that could not be sent did to the frame at work.
    pub thrown: Option<String>,
    pub told_amid: u32,
    pub send_errors: Vec<String>,
    pub let_go: bool,
    pub sounds_again: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct EndUserWebEdgePanReport {
    pub right_exit_diff: f64,
    pub interior_hold_diff: f64,
    pub hud_border_exit_diff: f64,
    pub minimap_drag_hold_diff: f64,
    pub paused_edge_pan_diff: f64,
    pub blur_hold_diff: f64,
    /// How often the client was told of a lost focus: once the pointer had left the page, and once
    /// another tab had come to the front.
    pub focus_losses: [u64; 2],
    pub console_errors: Vec<String>,
    pub page_errors: Vec<String>,
}

const E2E_LATE_SPAWN_HTML: &str = r#"<!doctype html>
<html><head><meta charset="utf-8"><title>Late Spawn</title></head>
<body><canvas id="c" width="1280" height="720"></canvas>
<script type="module">
import init, { WebClient } from "/pkg/gemdota_web.js";
import { loadWebPack } from "/client.js";

const toMicros = (ms) => BigInt(Math.max(0, Math.round(ms * 1000)));
const report = async (payload) => {
    await fetch("/e2e_notice", {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({ visible: true, text: JSON.stringify(payload) }),
    });
};

(async () => {
    try {
        await init();
        const drpResp = await fetch("/replay.drp");
        if (!drpResp.ok) throw new Error(`replay HTTP ${drpResp.status}`);
        const drpBytes = new Uint8Array(await drpResp.arrayBuffer());

        const canvas = document.getElementById("c");
        const sim = { ms: 0 };
        const client = WebClient.open_recording(drpBytes, 0n, "spectator");
        await client.attach_canvas(canvas);
        client.resize(1280, 720);
        const loader = await loadWebPack(client, "/pack", null, 4, { transcodeLz4: true });

        let peakBytes = 0;
        let ready = false;
        for (let i = 0; i < 20000; i++) {
            loader.pumpNeeded(true);
            sim.ms += 16;
            client.present(toMicros(sim.ms));
            const st = JSON.parse(client.pack_status());
            if (st.resident_bytes > peakBytes) peakBytes = st.resident_bytes;
            if (client.is_screen_ready() && client.phase() === "Playing" && st.blocking_pending === 0) {
                ready = true;
                break;
            }
            await new Promise((r) => setTimeout(r, 4));
        }
        if (!ready) throw new Error(`replay never became ready: ${client.pack_status()}`);

        // Run >= 64 steady frames before tick 105 (3.5s) to trigger per-entry blob release.
        for (let i = 0; i < 64; i++) {
            loader.pumpNeeded(true);
            sim.ms += 16;
            client.present(toMicros(sim.ms));
            const st = JSON.parse(client.pack_status());
            if (st.resident_bytes > peakBytes) peakBytes = st.resident_bytes;
            await new Promise((r) => setTimeout(r, 2));
        }
        const steady = JSON.parse(client.pack_status());
        const actorsBefore = steady.actors;

        // Play past Lycan wolves + Beastmaster boar casts and the 1:00 neutral camp spawn.
        for (let step = 0; step < 180; step++) {
            loader.pumpNeeded(true);
            sim.ms += step < 40 ? 100 : 500;
            client.present(toMicros(sim.ms));
            if (step % 8 === 0) await new Promise((r) => setTimeout(r, 4));
        }
        for (let i = 0; i < 32; i++) {
            loader.pumpNeeded(true);
            sim.ms += 16;
            client.present(toMicros(sim.ms));
            await new Promise((r) => setTimeout(r, 4));
        }
        const finalSt = JSON.parse(client.pack_status());
        loader.close();

        await report({
            ok: true,
            error: null,
            peak_resident_bytes: peakBytes,
            steady_resident_bytes: steady.resident_bytes,
            actors_before: actorsBefore,
            actors_after: finalSt.actors,
            rig_errors: finalSt.rig_errors,
            residency_failures: finalSt.residency_failures,
            missing: finalSt.missing,
        });
    } catch (err) {
        await report({
            ok: false,
            error: String(err && err.stack ? err.stack : err),
            peak_resident_bytes: 0,
            steady_resident_bytes: 0,
            actors_before: 0,
            actors_after: 0,
            rig_errors: 999,
            residency_failures: 999,
            missing: 999,
        });
    }
})();
</script></body></html>"#;

const E2E_LIFECYCLE_HTML: &str = r#"<!doctype html>
<html><head><meta charset="utf-8"><title>Lifecycle</title></head>
<body><canvas id="c" width="1280" height="720"></canvas>
<script type="module">
import init, { WebClient } from "/pkg/gemdota_web.js";
import { loadWebPack } from "/client.js";

const toMicros = (ms) => BigInt(Math.max(0, Math.round(ms * 1000)));
const report = async (payload) => {
    await fetch("/e2e_notice", {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({ visible: true, text: JSON.stringify(payload) }),
    });
};

async function waitForReadyMenu(client, loader, sim) {
    for (let i = 0; i < 20000; i++) {
        loader.pumpNeeded(false);
        sim.ms += 16;
        client.present(toMicros(sim.ms));
        if (client.is_screen_ready() && JSON.parse(client.pack_status()).blocking_pending === 0) {
            return;
        }
        await new Promise((r) => setTimeout(r, 4));
    }
    throw new Error(`menu not ready: ${client.pack_status()}`);
}

async function driveToMatch(client, loader, sim) {
    let popIn = 0;
    let peakBytes = 0;
    let committed = false;
    for (let i = 0; i < 20000; i++) {
        loader.pumpNeeded(false);
        sim.ms += 16;
        client.present(toMicros(sim.ms));
        const st = JSON.parse(client.pack_status());
        if (st.resident_bytes > peakBytes) peakBytes = st.resident_bytes;
        if (client.phase() === "Playing") {
            if (!client.is_screen_ready()) popIn += 1;
            committed = true;
            break;
        }
        await new Promise((r) => setTimeout(r, 4));
    }
    if (!committed) throw new Error(`match never committed: ${client.pack_status()}`);
    for (let i = 0; i < 24; i++) {
        loader.pumpNeeded(false);
        sim.ms += 16;
        client.present(toMicros(sim.ms));
        const st = JSON.parse(client.pack_status());
        if (st.resident_bytes > peakBytes) peakBytes = st.resident_bytes;
        if (!client.is_screen_ready()) popIn += 1;
        await new Promise((r) => setTimeout(r, 4));
    }
    const steady = JSON.parse(client.pack_status());
    return { popIn, peakBytes, steady };
}

function parseButton(params, key) {
    const raw = params.get(key);
    if (!raw) throw new Error(`missing button query param: ${key}`);
    const parts = raw.split(",").map(Number);
    if (parts.length !== 2 || parts.some((n) => !Number.isFinite(n))) {
        throw new Error(`invalid button query param ${key}=${raw}`);
    }
    return parts;
}

function clickButton(client, loader, sim, [x, y]) {
    for (const kind of [0, 1, 2]) {
        sim.ms += 16;
        client.pointer_event(toMicros(sim.ms), kind, x, y, false);
    }
    loader.pumpNeeded(false);
    sim.ms += 16;
    client.present(toMicros(sim.ms));
}

function leaveToMenu(client, loader, sim, dashboardBtn, disconnectBtn) {
    clickButton(client, loader, sim, dashboardBtn);
    clickButton(client, loader, sim, disconnectBtn);
    if (client.phase() !== "Offline") {
        throw new Error(`leaving match stayed in phase ${client.phase()}`);
    }
    for (let i = 0; i < 3; i++) {
        loader.pumpNeeded(false);
        sim.ms += 16;
        client.present(toMicros(sim.ms));
    }
}

(async () => {
    try {
        await init();
        const params = new URLSearchParams(window.location.search);
        const dashboardBtn = parseButton(params, "dash");
        const disconnectBtn = parseButton(params, "disc");
        const canvas = document.getElementById("c");
        const sim = { ms: 0 };
        const client = WebClient.open_menu(0n);
        await client.attach_canvas(canvas);
        client.resize(1280, 720);
        const loader = await loadWebPack(client, "/pack", null, 4, { transcodeLz4: true });
        await waitForReadyMenu(client, loader, sim);

        // 1. Menu -> Demo (Shadow Fiend) -> steady frames trigger Assets::release_blobs().
        sim.ms += 16;
        client.launch_demo("nevermore", toMicros(sim.ms));
        const demo1 = await driveToMatch(client, loader, sim);

        // 2. Demo -> Menu -> Practice (Lina on full Dota map; evicts Demo map & hero blobs).
        leaveToMenu(client, loader, sim, dashboardBtn, disconnectBtn);
        sim.ms += 16;
        client.launch_practice("lina", toMicros(sim.ms));
        const practice = await driveToMatch(client, loader, sim);

        // 3. Practice -> Menu -> Demo (Shadow Fiend) re-entry after eviction.
        leaveToMenu(client, loader, sim, dashboardBtn, disconnectBtn);
        sim.ms += 16;
        client.launch_demo("nevermore", toMicros(sim.ms));
        const demo2 = await driveToMatch(client, loader, sim);
        loader.close();

        await report({
            ok: true,
            error: null,
            demo1_peak_resident_bytes: demo1.peakBytes,
            demo1_steady_resident_bytes: demo1.steady.resident_bytes,
            practice_peak_resident_bytes: practice.peakBytes,
            practice_steady_resident_bytes: practice.steady.resident_bytes,
            demo2_steady_resident_bytes: demo2.steady.resident_bytes,
            total_pop_in: demo1.popIn + practice.popIn + demo2.popIn,
            rebuilds: demo2.steady.rebuilds,
            residency_failures: demo2.steady.residency_failures,
        });
    } catch (err) {
        await report({
            ok: false,
            error: String(err && err.stack ? err.stack : err),
            demo1_peak_resident_bytes: 0,
            demo1_steady_resident_bytes: 0,
            practice_peak_resident_bytes: 0,
            practice_steady_resident_bytes: 0,
            demo2_steady_resident_bytes: 0,
            total_pop_in: 999,
            rebuilds: 0,
            residency_failures: 999,
        });
    }
})();
</script></body></html>"#;

const E2E_NOTICE_OBSERVER_SCRIPT: &str = r#"<script>
(() => {
    const notice = document.getElementById("notice");
    if (!notice) return;
    const post = () => {
        fetch("/e2e_notice", {
            method: "POST",
            headers: { "Content-Type": "application/json" },
            body: JSON.stringify({
                visible: notice.classList.contains("visible"),
                text: (notice.textContent || "").trim(),
            }),
        }).catch(() => {});
    };
    new MutationObserver(post).observe(notice, {
        attributes: true,
        attributeFilter: ["class"],
        childList: true,
        characterData: true,
        subtree: true,
    });
    post();
})();
</script>
</body>"#;

const E2E_AUDIO_OBSERVER_SCRIPT: &str = r#"<script>
(() => {
    const spy = {
        contextsCreated: 0,
        contextState: "",
        sampleRate: 0,
        workletLoaded: false,
        workletNodeCreated: false,
        workletStarted: false,
        blocksDelivered: 0,
        nonZeroSamples: 0,
        peakAbs: 0,
        pumpTicks: 0,
        consoleErrors: [],
        consoleWarnings: [],
        pageErrors: [],
    };
    window.__gemdotaAudioSpy = spy;
    window.addEventListener("load", () => {
        const p = document.getElementById("pump");
        if (p) p.addEventListener("animationiteration", () => { spy.pumpTicks += 1; });
    });

    // Every frame of the page begins here, and takes as much longer as a test asks for.
    let begun = [];
    let busy = () => 0;
    window.addEventListener("animationiteration", () => {
        begun.push(performance.now());
        const until = performance.now() + busy(begun.length);
        while (performance.now() < until) {}
    }, { capture: true });
    const starved = () => new Promise(resolve => {
        const port = spy.node.port;
        const answer = ({ data }) => {
            if (data.type !== "metrics") return;
            port.removeEventListener("message", answer);
            resolve(data.starved / data.sampleRate * 1000);
        };
        port.addEventListener("message", answer);
        port.postMessage({ type: "metrics" });
    });
    spy.stretch = async (frames, load) => {
        const before = await starved();
        begun = [];
        busy = load;
        while (begun.length < frames) await new Promise(r => setTimeout(r, 20));
        busy = () => 0;
        const gaps = begun.slice(1).map((at, n) => at - begun[n]);
        return {
            frames: begun.length,
            longest_ms: Math.max(...gaps),
            excused_ms: gaps.reduce((sum, gap) => sum + Math.max(0, gap - 120), 0),
            starved_ms: await starved() - before,
        };
    };

    const origConsoleErr = console.error.bind(console);
    console.error = (...args) => {
        spy.consoleErrors.push(args.map(String).join(" "));
        origConsoleErr(...args);
    };
    const origConsoleWarn = console.warn.bind(console);
    console.warn = (...args) => {
        spy.consoleWarnings.push(args.map(String).join(" "));
        origConsoleWarn(...args);
    };
    window.addEventListener("error", ev => {
        spy.pageErrors.push(String(ev.error?.stack ?? ev.message ?? ev));
    });
    window.addEventListener("unhandledrejection", ev => {
        spy.pageErrors.push(String(ev.reason?.stack ?? ev.reason ?? ev));
    });

    const origPortPost = MessagePort.prototype.postMessage;
    MessagePort.prototype.postMessage = function(message, transfer) {
        if (
            message &&
            typeof message === "object" &&
            message.samples instanceof Float32Array &&
            typeof message.frame === "number" &&
            typeof message.generation === "number"
        ) {
            spy.blocksDelivered += 1;
            const buf = message.samples;
            for (let i = 0; i < buf.length; ++i) {
                const a = Math.abs(buf[i]);
                if (a > 1e-6) {
                    spy.nonZeroSamples += 1;
                    if (a > spy.peakAbs) spy.peakAbs = a;
                }
            }
        }
        return transfer !== undefined
            ? origPortPost.call(this, message, transfer)
            : origPortPost.call(this, message);
    };

    const OrigAudioContext = window.AudioContext;
    if (OrigAudioContext) {
        window.AudioContext = function(...args) {
            const ctx = new OrigAudioContext(...args);
            spy.contextsCreated += 1;
            spy.sampleRate = ctx.sampleRate || 0;
            spy.contextState = ctx.state || "";
            ctx.addEventListener("statechange", () => {
                spy.contextState = ctx.state || "";
                if (ctx.sampleRate) spy.sampleRate = ctx.sampleRate;
            });
            if (ctx.audioWorklet && typeof ctx.audioWorklet.addModule === "function") {
                const origAdd = ctx.audioWorklet.addModule.bind(ctx.audioWorklet);
                ctx.audioWorklet.addModule = async (...margs) => {
                    const res = await origAdd(...margs);
                    spy.workletLoaded = true;
                    return res;
                };
            }
            return ctx;
        };
        window.AudioContext.prototype = OrigAudioContext.prototype;
    }

    const OrigWorkletNode = window.AudioWorkletNode;
    if (OrigWorkletNode) {
        window.AudioWorkletNode = function(ctx, name, options) {
            const node = new OrigWorkletNode(ctx, name, options);
            if (name === "gemdota-stereo") {
                spy.workletNodeCreated = true;
                spy.node = node;
                node.port.addEventListener("message", ev => {
                    if (ev.data && ev.data.type === "started") {
                        spy.workletStarted = true;
                    }
                });
            }
            return node;
        };
        window.AudioWorkletNode.prototype = OrigWorkletNode.prototype;
    }
})();
</script>"#;

const E2E_CANVAS_READBACK_SCRIPT: &str = r#"<script>
(() => {
    const spy = {
        pumpTicks: 0,
        blurCount: 0,
        pointerLeaves: 0,
        pointerDowns: 0,
        consoleErrors: [],
        consoleWarnings: [],
        pageErrors: [],
    };
    window.__gemdotaCanvasSpy = spy;
    window.addEventListener("blur", () => { spy.blurCount += 1; });
    window.addEventListener("load", () => {
        const p = document.getElementById("pump");
        if (p) p.addEventListener("animationiteration", () => { spy.pumpTicks += 1; });
        const c = document.querySelector("canvas");
        if (c) {
            c.addEventListener("pointerleave", () => { spy.pointerLeaves += 1; });
            c.addEventListener("pointerdown", () => { spy.pointerDowns += 1; });
        }
    });

    const origConsoleErr = console.error.bind(console);
    console.error = (...args) => {
        spy.consoleErrors.push(args.map(String).join(" "));
        origConsoleErr(...args);
    };
    const origConsoleWarn = console.warn.bind(console);
    console.warn = (...args) => {
        spy.consoleWarnings.push(args.map(String).join(" "));
        origConsoleWarn(...args);
    };
    window.addEventListener("error", ev => {
        spy.pageErrors.push(String(ev.error?.stack ?? ev.message ?? ev));
    });
    window.addEventListener("unhandledrejection", ev => {
        spy.pageErrors.push(String(ev.reason?.stack ?? ev.reason ?? ev));
    });

    if (typeof GPUCanvasContext !== "undefined" && typeof GPUQueue !== "undefined") {
        let gpuDevice = null;
        let lastCanvasTex = null;
        const origConfigure = GPUCanvasContext.prototype.configure;
        GPUCanvasContext.prototype.configure = function(desc) {
            gpuDevice = desc && desc.device ? desc.device : gpuDevice;
            const patched = desc
                ? { ...desc, usage: (desc.usage ?? GPUTextureUsage.RENDER_ATTACHMENT) | GPUTextureUsage.COPY_SRC }
                : desc;
            return origConfigure.call(this, patched);
        };
        const origGetCur = GPUCanvasContext.prototype.getCurrentTexture;
        GPUCanvasContext.prototype.getCurrentTexture = function() {
            const tex = origGetCur.call(this);
            lastCanvasTex = tex;
            return tex;
        };
        const origSubmit = GPUQueue.prototype.submit;
        GPUQueue.prototype.submit = function(cmds) {
            const ret = origSubmit.call(this, cmds);
            if (lastCanvasTex) {
                const tex = lastCanvasTex;
                lastCanvasTex = null;
                const cb = window.__gemdotaGrabNext;
                if (cb && gpuDevice && tex.width >= 736 && tex.height >= 348) {
                    window.__gemdotaGrabNext = null;
                    try {
                        const w = 256, h = 128, bpr = 1024;
                        const buf = gpuDevice.createBuffer({
                            size: bpr * h,
                            usage: GPUBufferUsage.COPY_DST | GPUBufferUsage.MAP_READ,
                        });
                        const enc = gpuDevice.createCommandEncoder();
                        enc.copyTextureToBuffer(
                            { texture: tex, origin: { x: 480, y: 220 } },
                            { buffer: buf, bytesPerRow: bpr, rowsPerImage: h },
                            { width: w, height: h },
                        );
                        origSubmit.call(this, [enc.finish()]);
                        buf.mapAsync(GPUMapMode.READ).then(() => {
                            const raw = new Uint8Array(buf.getMappedRange());
                            const out = [];
                            for (let y = 0; y < h; y += 4) {
                                for (let x = 0; x < w; x += 4) {
                                    const i = y * bpr + x * 4;
                                    out.push(raw[i], raw[i + 1], raw[i + 2]);
                                }
                            }
                            buf.unmap();
                            buf.destroy();
                            cb.resolve(out);
                        }).catch(err => {
                            try { buf.destroy(); } catch {}
                            cb.reject(String(err));
                        });
                    } catch (err) {
                        cb.reject(String(err));
                    }
                }
            }
            return ret;
        };
    }
})();
</script>"#;

#[derive(Clone, Copy)]
pub(super) enum EndUserFaultMode {
    Menu404,
    Menu503ExhaustThenRecover,
    BrokenWorker404,
    CrossOriginReject,
    AudioDeviceJs404,
    LifecycleCycle,
    LateSpawnReplay,
    NewDevice,
    IndexHtmlAudio,
    IndexHtmlCanvas,
    AudioPath,
}

struct EndUserServerState {
    pack_dir: PathBuf,
    pkg_dir: PathBuf,
    menu_blob_rel: String,
    replay_bytes: Vec<u8>,
    mode: EndUserFaultMode,
    menu_503_hits: AtomicU64,
    worker_404_hits: AtomicU64,
    audio_404_hits: AtomicU64,
    events: Mutex<Vec<(bool, String)>>,
    cv: Condvar,
}

fn handle_end_user_conn(
    mut stream: TcpStream,
    state: &EndUserServerState,
    stop: &AtomicBool,
) -> std::io::Result<()> {
    let mut reader = BufReader::new(stream.try_clone()?);
    while next_request(&mut reader, stop)? {
        let mut req_line = String::new();
        reader.read_line(&mut req_line)?;
        let parts: Vec<&str> = req_line.split_whitespace().collect();
        if parts.len() < 2 {
            return Ok(());
        }
        let method = parts[0];
        let raw_target = parts[1];
        let path = raw_target.split('?').next().unwrap_or(raw_target);
        let mut content_length = 0usize;
        let mut want_close = false;
        loop {
            let mut line = String::new();
            if reader.read_line(&mut line)? == 0 {
                return Ok(());
            }
            let trimmed = line.trim_end_matches(['\r', '\n']);
            if trimmed.is_empty() {
                break;
            }
            if let Some((name, val)) = trimmed.split_once(':') {
                if name.eq_ignore_ascii_case("content-length") {
                    content_length = val.trim().parse().unwrap_or(0);
                } else if name.eq_ignore_ascii_case("connection")
                    && val.trim().eq_ignore_ascii_case("close")
                {
                    want_close = true;
                }
            }
        }
        let keep_alive = !want_close && !stop.load(Ordering::Relaxed);
        if method == "POST" {
            let mut body = vec![0_u8; content_length.min(65536)];
            reader.read_exact(&mut body)?;
            if path == "/e2e_notice"
                && let Ok(val) = serde_json::from_slice::<serde_json::Value>(&body)
            {
                let visible = val
                    .get("visible")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                let text = val
                    .get("text")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_owned();
                if let Ok(mut guard) = state.events.lock() {
                    guard.push((visible, text));
                    state.cv.notify_all();
                }
            }
            send_simple(&mut stream, 200, "OK", "text/plain", b"ok", keep_alive)?;
            stream.flush()?;
            if !keep_alive {
                return Ok(());
            }
            continue;
        }
        let head_only = method == "HEAD";
        if path == "/" || path == "/index.html" {
            if matches!(state.mode, EndUserFaultMode::LifecycleCycle) {
                send_bytes(
                    &mut stream,
                    "text/html; charset=utf-8",
                    E2E_LIFECYCLE_HTML.as_bytes(),
                    head_only,
                    keep_alive,
                )?;
            } else if matches!(state.mode, EndUserFaultMode::LateSpawnReplay) {
                send_bytes(
                    &mut stream,
                    "text/html; charset=utf-8",
                    E2E_LATE_SPAWN_HTML.as_bytes(),
                    head_only,
                    keep_alive,
                )?;
            } else if matches!(state.mode, EndUserFaultMode::NewDevice) {
                send_bytes(
                    &mut stream,
                    "text/html; charset=utf-8",
                    NEW_DEVICE_HTML.as_bytes(),
                    head_only,
                    keep_alive,
                )?;
            } else if matches!(state.mode, EndUserFaultMode::AudioPath) {
                send_bytes(
                    &mut stream,
                    "text/html; charset=utf-8",
                    AUDIO_PATH_HTML.as_bytes(),
                    head_only,
                    keep_alive,
                )?;
            } else if matches!(state.mode, EndUserFaultMode::IndexHtmlAudio) {
                let with_spy =
                    INDEX_HTML.replace("<head>", &format!("<head>\n{E2E_AUDIO_OBSERVER_SCRIPT}"));
                let observed = with_spy.replace("</body>", E2E_NOTICE_OBSERVER_SCRIPT);
                send_bytes(
                    &mut stream,
                    "text/html; charset=utf-8",
                    observed.as_bytes(),
                    head_only,
                    keep_alive,
                )?;
            } else if matches!(
                state.mode,
                EndUserFaultMode::IndexHtmlCanvas | EndUserFaultMode::AudioDeviceJs404
            ) {
                let with_spy =
                    INDEX_HTML.replace("<head>", &format!("<head>\n{E2E_CANVAS_READBACK_SCRIPT}"));
                let observed = with_spy.replace("</body>", E2E_NOTICE_OBSERVER_SCRIPT);
                send_bytes(
                    &mut stream,
                    "text/html; charset=utf-8",
                    observed.as_bytes(),
                    head_only,
                    keep_alive,
                )?;
            } else {
                let observed = INDEX_HTML.replace("</body>", E2E_NOTICE_OBSERVER_SCRIPT);
                send_bytes(
                    &mut stream,
                    "text/html; charset=utf-8",
                    observed.as_bytes(),
                    head_only,
                    keep_alive,
                )?;
            }
        } else if path == "/replay.drp" && !state.replay_bytes.is_empty() {
            send_bytes(
                &mut stream,
                "application/octet-stream",
                &state.replay_bytes,
                head_only,
                keep_alive,
            )?;
        } else if path == "/client.js" {
            send_bytes(
                &mut stream,
                "text/javascript; charset=utf-8",
                CLIENT_JS.as_bytes(),
                head_only,
                keep_alive,
            )?;
        } else if path == "/audio/device.js" {
            if matches!(state.mode, EndUserFaultMode::AudioDeviceJs404) {
                state.audio_404_hits.fetch_add(1, Ordering::Relaxed);
                send_simple(
                    &mut stream,
                    404,
                    "Not Found",
                    "text/plain",
                    b"missing audio/device.js",
                    keep_alive,
                )?;
            } else {
                send_bytes(
                    &mut stream,
                    "text/javascript; charset=utf-8",
                    AUDIO_DEVICE_JS.as_bytes(),
                    head_only,
                    keep_alive,
                )?;
            }
        } else if path == "/audio/worklet.js" {
            send_bytes(
                &mut stream,
                "text/javascript; charset=utf-8",
                AUDIO_WORKLET_JS.as_bytes(),
                head_only,
                keep_alive,
            )?;
        } else if path == "/pack_worker.js" {
            if matches!(state.mode, EndUserFaultMode::BrokenWorker404) {
                state.worker_404_hits.fetch_add(1, Ordering::Relaxed);
                send_simple(
                    &mut stream,
                    404,
                    "Not Found",
                    "text/plain",
                    b"broken deploy 404",
                    keep_alive,
                )?;
            } else {
                send_bytes(
                    &mut stream,
                    "text/javascript; charset=utf-8",
                    PACK_WORKER_JS.as_bytes(),
                    head_only,
                    keep_alive,
                )?;
            }
        } else if let Some(rel) = path.strip_prefix("/pkg/") {
            let file_path = state.pkg_dir.join(rel);
            if file_path.is_file() {
                send_file(&mut stream, &file_path, head_only, keep_alive)?;
            } else {
                send_simple(
                    &mut stream,
                    404,
                    "Not Found",
                    "text/plain",
                    b"missing",
                    keep_alive,
                )?;
            }
        } else if let Some(rel) = path.strip_prefix("/pack/") {
            if rel == state.menu_blob_rel {
                match state.mode {
                    EndUserFaultMode::Menu404 => {
                        send_simple(
                            &mut stream,
                            404,
                            "Not Found",
                            "text/plain",
                            b"menu blob 404",
                            keep_alive,
                        )?;
                        stream.flush()?;
                        if !keep_alive {
                            return Ok(());
                        }
                        continue;
                    }
                    EndUserFaultMode::Menu503ExhaustThenRecover => {
                        // Nit 2: Exhaustion takes 3 Loader attempts x 3 worker fetch attempts = 9 HTTP 503s,
                        // hits 10..=12 fail the first post-backoff retry attempt, and hit 13 returns HTTP 200.
                        let hit = state.menu_503_hits.fetch_add(1, Ordering::Relaxed) + 1;
                        if hit <= 12 {
                            send_simple(
                                &mut stream,
                                503,
                                "Service Unavailable",
                                "text/plain",
                                b"transient 503",
                                keep_alive,
                            )?;
                            stream.flush()?;
                            if !keep_alive {
                                return Ok(());
                            }
                            continue;
                        }
                    }
                    EndUserFaultMode::BrokenWorker404
                    | EndUserFaultMode::CrossOriginReject
                    | EndUserFaultMode::AudioDeviceJs404
                    | EndUserFaultMode::LifecycleCycle
                    | EndUserFaultMode::LateSpawnReplay
                    | EndUserFaultMode::NewDevice
                    | EndUserFaultMode::IndexHtmlAudio
                    | EndUserFaultMode::IndexHtmlCanvas
                    | EndUserFaultMode::AudioPath => {}
                }
            }
            let file_path = state.pack_dir.join(rel);
            if file_path.is_file() {
                send_file(&mut stream, &file_path, head_only, keep_alive)?;
            } else {
                send_simple(
                    &mut stream,
                    404,
                    "Not Found",
                    "text/plain",
                    b"missing",
                    keep_alive,
                )?;
            }
        } else {
            send_simple(
                &mut stream,
                404,
                "Not Found",
                "text/plain",
                b"missing",
                keep_alive,
            )?;
        }
        stream.flush()?;
        if !keep_alive {
            return Ok(());
        }
    }
    Ok(())
}

struct EndUserCaseCtx<'a> {
    pack_dir: &'a Path,
    pkg_dir: &'a Path,
    menu_blob_rel: &'a str,
    replay_bytes: &'a [u8],
}

struct EndUserCaseResult {
    events: Vec<(bool, String)>,
    worker_hits: u64,
    worker_hits_after_pause: u64,
    menu_503_hits: u64,
}

pub(super) struct EndUserServer {
    port: u16,
    state: Arc<EndUserServerState>,
    stop: Arc<AtomicBool>,
    handle: Option<thread::JoinHandle<()>>,
}

impl EndUserServer {
    pub(super) fn port(&self) -> u16 {
        self.port
    }

    pub(super) fn spawn(
        pack_dir: &Path,
        pkg_dir: &Path,
        menu_blob_rel: &str,
        replay_bytes: &[u8],
        mode: EndUserFaultMode,
    ) -> Result<Self, CaptureError> {
        let listener = TcpListener::bind(("127.0.0.1", 0))?;
        let port = listener.local_addr()?.port();
        let state = Arc::new(EndUserServerState {
            pack_dir: pack_dir.to_path_buf(),
            pkg_dir: pkg_dir.to_path_buf(),
            menu_blob_rel: menu_blob_rel.to_owned(),
            replay_bytes: replay_bytes.to_vec(),
            mode,
            menu_503_hits: AtomicU64::new(0),
            worker_404_hits: AtomicU64::new(0),
            audio_404_hits: AtomicU64::new(0),
            events: Mutex::new(Vec::new()),
            cv: Condvar::new(),
        });
        let stop = Arc::new(AtomicBool::new(false));
        let srv_state = Arc::clone(&state);
        let srv_stop = Arc::clone(&stop);
        let handle = thread::spawn(move || {
            let mut workers: Vec<thread::JoinHandle<()>> = Vec::new();
            for stream in listener.incoming() {
                if srv_stop.load(Ordering::Relaxed) {
                    break;
                }
                let Ok(stream) = stream else {
                    continue;
                };
                drop(stream.set_nodelay(true));
                workers.retain(|h| !h.is_finished());
                let s = Arc::clone(&srv_state);
                let st = Arc::clone(&srv_stop);
                workers.push(thread::spawn(move || {
                    drop(handle_end_user_conn(stream, &s, &st));
                }));
            }
            for w in workers {
                drop(w.join());
            }
        });
        Ok(Self {
            port,
            state,
            stop,
            handle: Some(handle),
        })
    }

    /// All that the page has told once it is `done`, or once it hangs.
    fn wait_for(
        &self,
        done: impl Fn(&[(bool, String)]) -> bool,
    ) -> Result<Vec<(bool, String)>, CaptureError> {
        let poisoned = || CaptureError::Web("end-user event mutex poisoned".into());
        let events = self.state.events.lock().map_err(|_| poisoned())?;
        let waiting = |events: &mut Vec<(bool, String)>| !done(events);
        let waited = self
            .state
            .cv
            .wait_timeout_while(events, HANG_GUARD, waiting);
        let (events, _) = waited.map_err(|_| poisoned())?;
        Ok(events.clone())
    }
}

impl Drop for EndUserServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        // Wake the thread that waits for a connection.
        drop(TcpStream::connect(("127.0.0.1", self.port)));
        if let Some(h) = self.handle.take() {
            drop(h.join());
        }
    }
}

/// Open the page and wait until what it tells is `done`, or it hangs.
fn run_one_end_user_case(
    ctx: &EndUserCaseCtx<'_>,
    mode: EndUserFaultMode,
    query: &str,
    done: impl Fn(&[(bool, String)]) -> bool,
) -> Result<EndUserCaseResult, CaptureError> {
    let server = EndUserServer::spawn(
        ctx.pack_dir,
        ctx.pkg_dir,
        ctx.menu_blob_rel,
        ctx.replay_bytes,
        mode,
    )?;
    let url = format!("http://127.0.0.1:{}/index.html{query}", server.port);
    let _browser = Browser::open(&url, &[])?;
    let events = server.wait_for(done)?;
    let worker_hits = server.state.worker_404_hits.load(Ordering::Relaxed);
    if matches!(mode, EndUserFaultMode::BrokenWorker404) {
        // That nothing more comes can only be seen by waiting. A slow host sends less, not more.
        thread::sleep(QUIET_PAUSE);
    }
    Ok(EndUserCaseResult {
        events,
        worker_hits,
        worker_hits_after_pause: server.state.worker_404_hits.load(Ordering::Relaxed),
        menu_503_hits: server.state.menu_503_hits.load(Ordering::Relaxed),
    })
}

fn join_case<T>(
    handle: thread::ScopedJoinHandle<'_, Result<T, CaptureError>>,
    label: &str,
) -> Result<T, CaptureError> {
    handle
        .join()
        .map_err(|_| CaptureError::Web(format!("end-user {label} thread panicked")))?
}

/// Run real end-user headless Chromium failure & recovery E2E scenarios against the real
/// `crates/gemdota_web/index.html` + `client.js` + `pack_worker.js` + fresh `gemdota_web` WASM,
/// as many at once as there may be browsers.
pub fn run_end_user_web_boot_checks(pack_dir: &Path) -> Result<EndUserWebBootReport, CaptureError> {
    // Always use mtime-checked `resolve_web_pkg()` instead of a potentially stale `web-pkg`.
    let pkg_dir = resolve_web_pkg()?;
    let cache = gemdota_assets::Cache::new(pack_dir);
    let pack = cache
        .open_current()
        .map_err(|e| CaptureError::Pack(format!("open pack for web boot checks: {e}")))?;
    let menu_bucket = pack
        .buckets()
        .iter()
        .find(|b| b.role == gemdota_assets::BucketRole::Menu)
        .ok_or_else(|| CaptureError::Pack("playable pack missing Menu bucket".into()))?;
    let menu_blob_rel = format!("blobs/{}.gd2b", blake3::Hash::from(menu_bucket.bundle_b3));
    let ctx = EndUserCaseCtx {
        pack_dir,
        pkg_dir: &pkg_dir,
        menu_blob_rel: &menu_blob_rel,
        replay_bytes: &[],
    };

    // Each case owns its own ephemeral TCP port and browser.
    let (case_404, case_503, case_worker, case_xorig, case_audio_404) =
        std::thread::scope(|scope| {
            let h_404 = scope.spawn(|| {
                // Case 1: Cold boot with HTTP 404 menu bucket MUST surface error notice (no hang).
                run_one_end_user_case(&ctx, EndUserFaultMode::Menu404, "?pack=/pack", |evs| {
                    evs.iter()
                        .any(|(vis, txt)| *vis && txt.contains("Asset load error"))
                })
            });
            let h_503 = scope.spawn(|| {
                // Case 2: Cold boot with HTTP 503 exhaustion (9 hits) + 1st backoff retry fail (10..=12)
                // MUST surface error notice, then recover cleanly on hit 13 and hide `#notice`!
                run_one_end_user_case(
                    &ctx,
                    EndUserFaultMode::Menu503ExhaustThenRecover,
                    "?pack=/pack",
                    |evs| {
                        let saw_err_idx = evs
                            .iter()
                            .position(|(vis, txt)| *vis && txt.contains("Asset load error"));
                        saw_err_idx.is_some_and(|idx| evs[idx + 1..].iter().any(|(vis, _)| !*vis))
                    },
                )
            });
            let h_worker = scope.spawn(|| {
                // Case 3: Broken 404 `/pack_worker.js` MUST stop respawning at 3 failures/slot
                // and surface visible fatal error in `#notice` (zero unbounded respawn storm!).
                run_one_end_user_case(
                    &ctx,
                    EndUserFaultMode::BrokenWorker404,
                    "?pack=/pack",
                    |evs| {
                        evs.iter()
                            .any(|(vis, txt)| *vis && txt.contains("3 consecutive failures"))
                    },
                )
            });
            let h_xorig = scope.spawn(|| {
                // Case 4: Cross-origin `?pack=https://evil.example/pack` rejected in real `index.html`.
                run_one_end_user_case(
                    &ctx,
                    EndUserFaultMode::CrossOriginReject,
                    "?pack=https://evil.example/pack",
                    |evs| {
                        evs.iter()
                            .any(|(vis, txt)| *vis && txt.contains("cross-origin"))
                    },
                )
            });
            let h_audio_404 = scope.spawn(|| {
                // Case 5: Missing `/audio/device.js` (HTTP 404) only costs the sound: Main Menu
                // boots, a click reports the loss on screen, and the menu keeps working.
                run_missing_audio_case(&ctx)
            });
            Ok::<_, CaptureError>((
                join_case(h_404, "404")?,
                join_case(h_503, "503")?,
                join_case(h_worker, "worker")?,
                join_case(h_xorig, "xorig")?,
                join_case(h_audio_404, "audio 404")?,
            ))
        })?;

    let cold_boot_404_notice = case_404
        .events
        .iter()
        .rev()
        .find(|(vis, txt)| *vis && txt.contains("Asset load error"))
        .map(|(_, txt)| txt.clone());
    let err_pos = case_503
        .events
        .iter()
        .position(|(vis, txt)| *vis && txt.contains("Asset load error"));
    let cold_boot_503_exhaust_notice = err_pos.map(|idx| case_503.events[idx].1.clone());
    let cold_boot_503_recovered_hidden =
        err_pos.is_some_and(|idx| case_503.events[idx + 1..].iter().any(|(vis, _)| !*vis));
    let cold_boot_503_hits = case_503.menu_503_hits;
    let broken_worker_hits = case_worker.worker_hits_after_pause;
    let broken_worker_notice = case_worker
        .events
        .iter()
        .rev()
        .find(|(vis, txt)| *vis && txt.contains("3 consecutive failures"))
        .map(|(_, txt)| txt.clone());
    let broken_worker_hits_stable_after_pause =
        broken_worker_notice.is_some() && broken_worker_hits == case_worker.worker_hits;
    let cross_origin_notice = case_xorig
        .events
        .iter()
        .rev()
        .find(|(vis, txt)| *vis && txt.contains("cross-origin"))
        .map(|(_, txt)| txt.clone());

    let audio_device_404_booted_cleanly = {
        let shown = case_audio_404.events.iter().position(|(vis, _)| *vis);
        let hid_notice = shown.is_some_and(|idx| {
            case_audio_404.events[idx + 1..]
                .iter()
                .any(|(vis, _)| !*vis)
        });
        let no_fatal = !case_audio_404
            .events
            .iter()
            .any(|(vis, txt)| *vis && (txt.contains("Asset load error") || txt.contains("failed")));
        hid_notice && no_fatal
    };

    Ok(EndUserWebBootReport {
        cold_boot_404_notice,
        cold_boot_503_exhaust_notice,
        cold_boot_503_recovered_hidden,
        cold_boot_503_hits,
        broken_worker_notice,
        broken_worker_hits,
        broken_worker_hits_stable_after_pause,
        cross_origin_notice,
        audio_device_404_booted_cleanly,
        audio_404_requested_by_click: case_audio_404.requested_by_click,
        audio_404_notice: case_audio_404.notice,
        audio_404_menu_still_navigates: case_audio_404.menu_still_navigates,
        audio_404_page_errors: case_audio_404.page_errors,
    })
}

struct MissingAudioCase {
    events: Vec<(bool, String)>,
    requested_by_click: bool,
    notice: Option<String>,
    menu_still_navigates: bool,
    page_errors: Vec<String>,
}

/// Boot the real `index.html` without `/audio/device.js`, then play on with trusted clicks.
fn run_missing_audio_case(ctx: &EndUserCaseCtx<'_>) -> Result<MissingAudioCase, CaptureError> {
    let server = EndUserServer::spawn(
        ctx.pack_dir,
        ctx.pkg_dir,
        ctx.menu_blob_rel,
        ctx.replay_bytes,
        EndUserFaultMode::AudioDeviceJs404,
    )?;
    let page = format!("127.0.0.1:{}/index.html", server.port);
    let mut browser = Browser::open(
        &format!("http://{page}?pack=/pack"),
        &[
            "--remote-debugging-port=0",
            "--remote-allow-origins=*",
            "--window-size=1280,720",
        ],
    )?;
    let requests = || server.state.audio_404_hits.load(Ordering::Relaxed);

    let outcome = (|| -> Result<MissingAudioCase, CaptureError> {
        let mut cdp = CdpClient::connect_page(browser.profile(), &page)?;
        cdp_wait_for(
            &mut cdp,
            "document.body?.dataset.screenReady === '1' \
             && !document.getElementById('notice').classList.contains('visible') || null",
        )?
        .ok_or_else(|| CaptureError::Web("Main Menu did not open without audio".into()))?;
        let home = cdp_capture_world_grid(&mut cdp)?;
        let requests_before_click = requests();

        // The menu lays out in a 1080-high design box. HOME is the open page, so clicking it only
        // serves as the gesture that unlocks sound.
        let height = cdp
            .eval_json("document.querySelector('canvas').getBoundingClientRect().height")?
            .as_f64()
            .ok_or_else(|| CaptureError::Web("canvas has no height".into()))?;
        let click = |cdp: &mut CdpClient, x: f64, y: f64| -> Result<(), CaptureError> {
            let [x, y] = [x, y].map(|v| v * height / 1080.0);
            cdp.dispatch_mouse("mousePressed", x, y, "left", 1, 1)?;
            cdp.dispatch_mouse("mouseReleased", x, y, "left", 0, 1)
        };
        click(&mut cdp, 288.0, 37.0)?;
        let notice = cdp_wait_for(
            &mut cdp,
            "(() => { const t = document.getElementById('toast'); const s = getComputedStyle(t); \
             return s.display !== 'none' && s.visibility === 'visible' && s.opacity > 0.5 \
             ? t.textContent : null; })()",
        )?
        .and_then(|text| text.as_str().map(str::to_owned));
        let requested_by_click = requests_before_click == 0 && requests() > 0;

        click(&mut cdp, 470.0, 30.0)?;
        let (_, heroes_diff) = cdp_poll_world_diff_above(&mut cdp, &home, 10.0, 120)?;
        let page_errors = cdp.eval_json("window.__gemdotaCanvasSpy.pageErrors")?;
        let events = server
            .state
            .events
            .lock()
            .map_err(|_| CaptureError::Web("audio 404 event mutex poisoned".into()))?
            .clone();
        Ok(MissingAudioCase {
            events,
            requested_by_click,
            notice,
            menu_still_navigates: heroes_diff >= 10.0,
            page_errors: serde_json::from_value(page_errors)?,
        })
    })();

    let stderr = browser.said();
    outcome.map_err(|e| CaptureError::Web(format!("{e}\nchromium stderr:\n{stderr}")))
}

fn panel_center(ui: &gemdota_ui::Ui, name: &str) -> Result<[u32; 2], CaptureError> {
    let id = ui
        .resolve(ui.root(), name)
        .map_err(|e| CaptureError::Web(format!("resolve {name}: {e}")))?;
    let panel = ui
        .panel(id)
        .map_err(|e| CaptureError::Web(format!("panel {name}: {e}")))?;
    let phys = ui.viewport().physical(panel.geometry.bounds());
    Ok([
        ((i64::from(phys[0].raw()) + i64::from(phys[2].raw()) / 2) / 64).max(0) as u32,
        ((i64::from(phys[1].raw()) + i64::from(phys[3].raw()) / 2) / 64).max(0) as u32,
    ])
}

/// Locate `#DashboardButton` in the match HUD and `#DisconnectButton` in the in-match Dashboard
/// overlay on pure CPU so browser lifecycle checks leave matches as a player does.
fn leave_button_centers(
    pack_dir: &Path,
    viewport: [u32; 2],
) -> Result<[[u32; 2]; 2], CaptureError> {
    let cache = gemdota_assets::Cache::new(pack_dir);
    let pack = Arc::new(
        cache
            .open_current()
            .map_err(|e| CaptureError::Web(format!("open pack for button layout: {e}")))?,
    );
    let at = |nanos| {
        gemdota_engine::api::Clock::new(crate::Manual { nanos })
            .now()
            .expect("manual clock")
    };
    let mut client = gemdota_present::Client::new(gemdota_feed::Match::network(), at(0), viewport);
    client
        .mount_pack(at(0), Arc::clone(&pack))
        .map_err(|e| CaptureError::Web(format!("mount pack for button layout: {e}")))?;
    let pump = |client: &mut gemdota_present::Client, now| -> Result<(), CaptureError> {
        for _ in 0..32 {
            let reqs = client.desired_shard_requests();
            if reqs.is_empty() {
                break;
            }
            for req in reqs {
                let comp = cache
                    .load(&pack, req)
                    .map_err(|e| CaptureError::Web(format!("load shard: {e}")))?;
                client
                    .on_pack_ready(now, comp)
                    .map_err(|e| CaptureError::Web(format!("publish shard: {e}")))?;
            }
            client.hydrate_pack(now);
        }
        Ok(())
    };
    pump(&mut client, at(1_000_000))?;
    client
        .launch_demo(at(16_000_000), dotaoss_proto::HeroId::SHADOW_FIEND)
        .map_err(|e| CaptureError::Web(format!("launch demo for button layout: {e}")))?;
    pump(&mut client, at(32_000_000))?;
    let _ = client
        .try_commit_pending_transition(at(48_000_000), true)
        .map_err(|e| CaptureError::Web(format!("commit demo for button layout: {e}")))?;
    client
        .advance_frame(at(64_000_000))
        .map_err(|e| CaptureError::Web(format!("advance demo for button layout: {e}")))?;
    let _ = client
        .prepare_frame(at(64_000_000))
        .map_err(|e| CaptureError::Web(format!("prepare demo for button layout: {e}")))?;
    let dashboard = {
        let ui = client
            .active_ui()
            .ok_or_else(|| CaptureError::Web("missing match HUD UI".into()))?;
        panel_center(ui, "DashboardButton")?
    };
    client.open_dashboard_over_match(at(80_000_000));
    let _ = client
        .prepare_frame(at(80_000_000))
        .map_err(|e| CaptureError::Web(format!("prepare dashboard overlay: {e}")))?;
    let disconnect = {
        let ui = client
            .active_ui()
            .ok_or_else(|| CaptureError::Web("missing dashboard overlay UI".into()))?;
        panel_center(ui, "DisconnectButton")?
    };
    Ok([dashboard, disconnect])
}

/// Run real headless Chromium WebGPU multi-transition residency lifecycle E2E check:
/// `Menu -> Demo(nevermore) -> Menu -> Practice(lina, Dota map) -> Menu -> Demo(nevermore)`
/// proving `Assets::release_blobs()`, bounded LRU eviction, clean re-entry, 0 pop-in,
/// 0 residency failures, and 1 GpuScene init (0 rebuilds).
pub fn run_end_user_web_lifecycle_check(
    pack_dir: &Path,
) -> Result<EndUserWebLifecycleReport, CaptureError> {
    let pkg_dir = resolve_web_pkg()?;
    let [[dash_x, dash_y], [disc_x, disc_y]] = leave_button_centers(pack_dir, [1280, 720])?;
    let query = format!("?dash={dash_x},{dash_y}&disc={disc_x},{disc_y}");
    let ctx = EndUserCaseCtx {
        pack_dir,
        pkg_dir: &pkg_dir,
        menu_blob_rel: "",
        replay_bytes: &[],
    };
    let result = run_one_end_user_case(&ctx, EndUserFaultMode::LifecycleCycle, &query, |evs| {
        !evs.is_empty()
    })?;
    let (_, raw_json) = result.events.last().ok_or_else(|| {
        CaptureError::Web("headless Chromium lifecycle check timed out without reporting".into())
    })?;
    serde_json::from_str::<EndUserWebLifecycleReport>(raw_json)
        .map_err(|e| CaptureError::Web(format!("parse lifecycle report ({raw_json}): {e}")))
}

/// Run real headless Chromium WebGPU late-spawn verification after >= 64 steady frames of
/// per-entry consumed blob release: plays a recorded Lycan + Beastmaster + 1:00 neutral spawn
/// `.drp` replay and proves summons and neutrals build rigs cleanly with 0 rig errors and
/// 0 residency failures.
pub fn run_end_user_web_late_spawn_check(
    pack_dir: &Path,
    replay_bytes: &[u8],
) -> Result<EndUserWebLateSpawnReport, CaptureError> {
    let pkg_dir = resolve_web_pkg()?;
    let ctx = EndUserCaseCtx {
        pack_dir,
        pkg_dir: &pkg_dir,
        menu_blob_rel: "",
        replay_bytes,
    };
    let result = run_one_end_user_case(&ctx, EndUserFaultMode::LateSpawnReplay, "", |evs| {
        !evs.is_empty()
    })?;
    let (_, raw_json) = result.events.last().ok_or_else(|| {
        CaptureError::Web("headless Chromium late-spawn check timed out without reporting".into())
    })?;
    serde_json::from_str::<EndUserWebLateSpawnReport>(raw_json)
        .map_err(|e| CaptureError::Web(format!("parse late-spawn report ({raw_json}): {e}")))
}

/// Play a recording in headless Chromium until the client lets go of files it has given to the GPU,
/// then move it to a canvas with a new device, and compare the two pictures.
pub fn run_web_new_device_check(
    pack_dir: &Path,
    replay_bytes: &[u8],
) -> Result<WebNewDeviceReport, CaptureError> {
    let pkg_dir = resolve_web_pkg()?;
    let ctx = EndUserCaseCtx {
        pack_dir,
        pkg_dir: &pkg_dir,
        menu_blob_rel: "",
        replay_bytes,
    };
    let is_done = |events: &[(bool, String)]| !events.is_empty();
    let result = run_one_end_user_case(&ctx, EndUserFaultMode::NewDevice, "", is_done)?;
    let Some((_, report)) = result.events.last() else {
        return Err(CaptureError::Web(
            "the page with a new device never reported".into(),
        ));
    };
    serde_json::from_str(report)
        .map_err(|e| CaptureError::Web(format!("parse the report of a new device ({report}): {e}")))
}

/// Run the real `/audio/device.js` and `/audio/worklet.js` in headless Chromium on a clock that only
/// the check moves, so that all it hears is the same each time.
pub fn run_web_audio_path_check() -> Result<WebAudioPathReport, CaptureError> {
    let nothing = Path::new("");
    let ctx = EndUserCaseCtx {
        pack_dir: nothing,
        pkg_dir: nothing,
        menu_blob_rel: "",
        replay_bytes: &[],
    };
    let mode = EndUserFaultMode::AudioPath;
    let result = run_one_end_user_case(&ctx, mode, "", |told| !told.is_empty())?;
    let told = result.events.last();
    let (_, raw) = told.ok_or_else(|| CaptureError::Web("the audio path never reported".into()))?;
    serde_json::from_str(raw)
        .map_err(|e| CaptureError::Web(format!("audio path report {raw}: {e}")))
}

/// Poll `expr` until it is neither `null` nor `undefined`.
fn cdp_wait_for(
    cdp: &mut CdpClient,
    expr: &str,
) -> Result<Option<serde_json::Value>, CaptureError> {
    wait_until(|| Ok(Some(cdp.eval_json(expr)?).filter(|value| !value.is_null())))
}

/// Wait until the page `#pump` counter advances by at least `min_delta` ticks, so end-user
/// Chromium checks synchronize to live present ticks instead of blind wall-clock sleeps.
fn cdp_wait_pump_ticks(
    cdp: &mut CdpClient,
    spy_var: &str,
    min_delta: u64,
) -> Result<u64, CaptureError> {
    let expr = format!("window.{spy_var} ? window.{spy_var}.pumpTicks : 0");
    let start = cdp.eval_json(&expr)?.as_u64().unwrap_or(0);
    let mut last = start;
    let reached = wait_until(|| {
        last = cdp.eval_json(&expr)?.as_u64().unwrap_or(0);
        Ok((last >= start.saturating_add(min_delta)).then_some(last))
    })?;
    reached.ok_or_else(|| {
        CaptureError::Web(format!(
            "{spy_var}.pumpTicks did not advance by {min_delta} (start={start}, last={last})"
        ))
    })
}

/// Repeatedly read back rendered WebGPU frames until the central 3D world mean RGB diff
/// against `base` reaches at least `min_diff`, bounded by `max_frames` submitted frames.
fn cdp_poll_world_diff_above(
    cdp: &mut CdpClient,
    base: &[u8],
    min_diff: f64,
    max_frames: u32,
) -> Result<(Vec<u8>, f64), CaptureError> {
    let mut best_grid = Vec::new();
    let mut best_diff = 0.0_f64;
    for _ in 0..max_frames {
        let grid = cdp_capture_world_grid(cdp)?;
        let diff = center_world_rgb_diff(base, &grid);
        if diff >= best_diff {
            best_diff = diff;
            best_grid = grid;
        }
        if best_diff >= min_diff {
            return Ok((best_grid, best_diff));
        }
    }
    Ok((best_grid, best_diff))
}

/// Run real end-user headless Chromium Web Audio E2E against the real `index.html`, `client.js`,
/// `/audio/device.js`, `/audio/worklet.js`, and fresh `gemdota_web` WASM:
/// boots Hero Demo (Shadow Fiend), dispatches trusted CDP user gestures, casts Shadowraze,
/// and proves AudioContext attaches, AudioWorklet runs, 0 console/page errors occur, and
/// non-zero stereo PCM samples are delivered to the worklet. Then it holds up the page's own
/// frames and asks the worklet how much of its output was missing.
pub fn run_end_user_web_audio_check(
    pack_dir: &Path,
) -> Result<EndUserWebAudioReport, CaptureError> {
    let pkg_dir = resolve_web_pkg()?;
    let server = EndUserServer::spawn(
        pack_dir,
        &pkg_dir,
        "",
        &[],
        EndUserFaultMode::IndexHtmlAudio,
    )?;

    let url = format!(
        "http://127.0.0.1:{}/index.html?pack=/pack&mode=demo&hero=nevermore",
        server.port
    );
    let mut browser = Browser::open(
        &url,
        &[
            "--autoplay-policy=user-gesture-required",
            "--remote-debugging-port=0",
            "--remote-allow-origins=*",
            "--window-size=1280,720",
        ],
    )?;

    let outcome = (|| -> Result<EndUserWebAudioReport, CaptureError> {
        // Wait for Hero Demo to finish booting (`#notice` shown during load, then hidden once ready).
        let booted = |events: &[(bool, String)]| {
            let shown = events.iter().position(|(visible, _)| *visible);
            shown.is_some_and(|at| events[at..].iter().any(|(visible, _)| !*visible))
        };
        if !booted(&server.wait_for(booted)?) {
            return Err(CaptureError::Web(
                "index.html Hero Demo did not hide #notice".into(),
            ));
        }

        let mut cdp = CdpClient::connect_page(
            browser.profile(),
            &format!("127.0.0.1:{}/index.html", server.port),
        )
        .map_err(|e| CaptureError::Web(format!("cdp connect_page: {e}")))?;

        // Wait for boot shader precompilation + Hero Demo GPU upload + transition commit
        // (`document.body.dataset.screenReady === "1"` and >= 20 live present ticks)
        // before sending gameplay keys so Hero Demo is actively in Playing phase.
        cdp_wait_for(
            &mut cdp,
            "document.body?.dataset.screenReady === '1' \
             && window.__gemdotaAudioSpy?.pumpTicks >= 20 || null",
        )?
        .ok_or_else(|| {
            CaptureError::Web("index.html Hero Demo did not reach screenReady=1".into())
        })?;

        // Before any user gesture, AudioContext must NOT have been created.
        let before_gesture_contexts = cdp
            .eval_json("window.__gemdotaAudioSpy ? window.__gemdotaAudioSpy.contextsCreated : -1")
            .map_err(|e| CaptureError::Web(format!("cdp before_gesture: {e}")))?
            .as_u64()
            .unwrap_or(0) as u32;

        // Dispatch a real trusted mouse click on canvas center to unlock AudioContext & attach worklet.
        cdp.dispatch_mouse("mousePressed", 640.0, 360.0, "left", 1, 1)
            .map_err(|e| CaptureError::Web(format!("cdp mousePressed: {e}")))?;
        cdp.dispatch_mouse("mouseReleased", 640.0, 360.0, "left", 0, 1)
            .map_err(|e| CaptureError::Web(format!("cdp mouseReleased: {e}")))?;

        let started = cdp_wait_for(
            &mut cdp,
            "window.__gemdotaAudioSpy?.workletStarted === true || null",
        )?;
        if started.is_none() {
            let snap = cdp
                .eval_json("JSON.stringify(window.__gemdotaAudioSpy)")
                .map_err(|e| CaptureError::Web(format!("cdp started snap: {e}")))?;
            return Err(CaptureError::Web(format!(
                "AudioWorklet did not reach started state after trusted gesture: {snap}"
            )));
        }

        // Learn Q via stock LearnAbilities hotkey (`O` then `Q`) and cast Shadowraze (`Q`)
        // via real trusted CDP keyboard events.
        let learn_and_cast = |cdp: &mut CdpClient| -> Result<(), CaptureError> {
            cdp.dispatch_key("keyDown", "KeyO", "o", 79, 0)?;
            cdp.dispatch_key("keyUp", "KeyO", "o", 79, 0)?;
            let _ = cdp_wait_pump_ticks(cdp, "__gemdotaAudioSpy", 3)?;
            cdp.dispatch_key("keyDown", "KeyQ", "q", 81, 0)?;
            cdp.dispatch_key("keyUp", "KeyQ", "q", 81, 0)?;
            let _ = cdp_wait_pump_ticks(cdp, "__gemdotaAudioSpy", 6)?;
            cdp.dispatch_key("keyDown", "KeyQ", "q", 81, 0)?;
            cdp.dispatch_key("keyUp", "KeyQ", "q", 81, 0)?;
            Ok(())
        };
        // A cast that comes before the ability is learned is lost, so it is repeated now and then.
        let mut looks = 0_u32;
        wait_until(|| {
            if looks.is_multiple_of(80) {
                learn_and_cast(&mut cdp)
                    .map_err(|e| CaptureError::Web(format!("cdp learn+cast: {e}")))?;
            }
            looks += 1;
            let heard = "(s => s.nonZeroSamples > 0 && s.blocksDelivered >= 4 || null)\
                         (window.__gemdotaAudioSpy)";
            let heard = cdp
                .eval_json(heard)
                .map_err(|e| CaptureError::Web(format!("cdp poll samples: {e}")))?;
            Ok((!heard.is_null()).then_some(()))
        })?;

        // Extra milliseconds of each frame. The demo itself takes some 15 more.
        let mut stretch = |frames: u32, load: &str| {
            let run = format!("window.__gemdotaAudioSpy.stretch({frames}, {load})");
            cdp.eval_async_json(&run)
                .map_err(|e| CaptureError::Web(format!("cdp stretch {load}: {e}")))
        };
        let uneven = stretch(160, "n => n % 40 === 0 ? 90 : [0, 9, 25, 4, 17, 12][n % 6]")?;
        let frozen = stretch(40, "n => n === 10 ? 400 : 0")?;
        let thawed = stretch(80, "() => 0")?;

        let mut snap = cdp
            .eval_json(
                "(() => { const s = window.__gemdotaAudioSpy; return { \
                 before_gesture_contexts: 0, \
                 contexts_created: s.contextsCreated, \
                 context_state: s.contextState, \
                 sample_rate: s.sampleRate, \
                 worklet_loaded: s.workletLoaded, \
                 worklet_node_created: s.workletNodeCreated, \
                 worklet_started: s.workletStarted, \
                 blocks_delivered: s.blocksDelivered, \
                 non_zero_samples: s.nonZeroSamples, \
                 peak_abs: s.peakAbs, \
                 console_errors: s.consoleErrors, \
                 page_errors: s.pageErrors }; })()",
            )
            .map_err(|e| CaptureError::Web(format!("cdp final snap: {e}")))?;
        for (name, stretch) in [("uneven", uneven), ("frozen", frozen), ("thawed", thawed)] {
            snap[name] = stretch;
        }
        let mut report: EndUserWebAudioReport = serde_json::from_value(snap)?;
        report.before_gesture_contexts = before_gesture_contexts;
        Ok(report)
    })();

    let stderr = browser.said();
    outcome.map_err(|e| CaptureError::Web(format!("{e}\nchromium stderr:\n{stderr}")))
}

/// Read back the exact rendered WebGPU swapchain central 3D world crop `[480..736, 220..348]`
/// from unmodified `index.html` right after `GPUQueue.submit` (subsampled to 64x32 RGB).
fn cdp_capture_world_grid(cdp: &mut CdpClient) -> Result<Vec<u8>, CaptureError> {
    let val = cdp.eval_async_json(
        "new Promise((resolve, reject) => { \
         window.__gemdotaGrabNext = { resolve, reject }; \
        })",
    )?;
    let arr = val.as_array().ok_or_else(|| {
        CaptureError::Web("canvas world grid capture did not return array".into())
    })?;
    let mut rgb = Vec::with_capacity(arr.len());
    for v in arr {
        rgb.push(v.as_u64().unwrap_or(0) as u8);
    }
    if rgb.iter().all(|&b| b == 0) {
        return Err(CaptureError::Web(
            "captured WebGPU canvas world grid was completely black".into(),
        ));
    }
    Ok(rgb)
}

/// Mean absolute RGB diff across the captured central 3D world grid.
fn center_world_rgb_diff(a: &[u8], b: &[u8]) -> f64 {
    let n = a.len().min(b.len());
    if n == 0 {
        return 0.0;
    }
    let sum: u64 = a[..n]
        .iter()
        .zip(&b[..n])
        .map(|(&x, &y)| u64::from(x.abs_diff(y)))
        .sum();
    sum as f64 / n as f64
}

/// Real end-user browser E2E verifying reliable camera edge-pan on unmodified `index.html`
/// via trusted CDP pointer/keyboard input and bounded frame/tick polling:
/// right edge exit pans, returning inside stops panning immediately, top HUD border pans,
/// dragging the minimap suppresses edge-pan, pausing with F9 still allows edge-pan, and
/// losing window focus cancels panning immediately.
pub fn run_end_user_web_edge_pan_check(
    pack_dir: &Path,
) -> Result<EndUserWebEdgePanReport, CaptureError> {
    let pkg_dir = resolve_web_pkg()?;
    let server = EndUserServer::spawn(
        pack_dir,
        &pkg_dir,
        "",
        &[],
        EndUserFaultMode::IndexHtmlCanvas,
    )?;

    let url = format!(
        "http://127.0.0.1:{}/index.html?pack=/pack&mode=demo&hero=nevermore",
        server.port
    );
    let mut browser = Browser::open(
        &url,
        &[
            "--remote-debugging-port=0",
            "--remote-allow-origins=*",
            "--window-size=1280,720",
        ],
    )?;

    let outcome = (|| -> Result<EndUserWebEdgePanReport, CaptureError> {
        let mut cdp = CdpClient::connect_page(
            browser.profile(),
            &format!("127.0.0.1:{}/index.html", server.port),
        )
        .map_err(|e| CaptureError::Web(format!("cdp connect_page: {e}")))?;
        drop(cdp.call(
            "Emulation.setFocusEmulationEnabled",
            serde_json::json!({ "enabled": true }),
        ));

        let mut last_boot_state = serde_json::Value::Null;
        let booted = wait_until(|| {
            let st = cdp
                .eval_json(
                    "(() => { const n = document.getElementById('notice'); \
                     const b = document.getElementById('error-banner'); \
                     return { \
                       visible: n ? n.classList.contains('visible') : true, \
                       screenReady: document.body?.dataset.screenReady === '1', \
                       text: n ? (n.textContent || '').trim() : '', \
                       banner: b ? (b.textContent || '').trim() : '', \
                       ticks: window.__gemdotaCanvasSpy ? window.__gemdotaCanvasSpy.pumpTicks : 0, \
                       errs: window.__gemdotaCanvasSpy ? window.__gemdotaCanvasSpy.consoleErrors : [], \
                       warns: window.__gemdotaCanvasSpy ? window.__gemdotaCanvasSpy.consoleWarnings : [], \
                       perrs: window.__gemdotaCanvasSpy ? window.__gemdotaCanvasSpy.pageErrors : [] \
                     }; })()",
                )
                .map_err(|e| CaptureError::Web(format!("cdp boot poll: {e}")))?;
            let vis = st.get("visible").and_then(|v| v.as_bool()).unwrap_or(true);
            let screen_ready = st
                .get("screenReady")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let ticks = st.get("ticks").and_then(|v| v.as_u64()).unwrap_or(0);
            last_boot_state = st;
            Ok((!vis && screen_ready && ticks >= 25).then_some(()))
        })?;
        if booted.is_none() {
            return Err(CaptureError::Web(format!(
                "index.html Hero Demo did not finish booting (state={last_boot_state})"
            )));
        }

        // Park cursor at canvas interior and capture baseline 3D world.
        let canvas_geom = cdp.eval_json(
            "(() => { const c = document.querySelector('canvas'); const r = c.getBoundingClientRect(); \
             return { left: r.left, top: r.top, width: r.width, height: r.height, cw: c.width, ch: c.height, dpr: window.devicePixelRatio, iw: window.innerWidth, ih: window.innerHeight }; })()",
        )?;
        let cx = canvas_geom["left"].as_f64().unwrap_or(0.0)
            + canvas_geom["width"].as_f64().unwrap_or(1280.0) * 0.5;
        let cy = canvas_geom["top"].as_f64().unwrap_or(0.0)
            + canvas_geom["height"].as_f64().unwrap_or(720.0) * 0.5;
        let rw = canvas_geom["width"].as_f64().unwrap_or(1280.0);
        let rh = canvas_geom["height"].as_f64().unwrap_or(720.0);
        cdp.dispatch_mouse("mouseMoved", cx, cy, "none", 0, 0)
            .map_err(|e| CaptureError::Web(format!("park cursor: {e}")))?;
        let _ = cdp_wait_pump_ticks(&mut cdp, "__gemdotaCanvasSpy", 4)?;
        let s0 = cdp_capture_world_grid(&mut cdp)
            .map_err(|e| CaptureError::Web(format!("capture s0: {e}")))?;

        // 1. Trusted fast exit straight from center across the right edge of `<canvas>`.
        cdp.dispatch_mouse("mouseMoved", rw + 12.0, cy, "none", 0, 0)?;
        let _ = cdp_wait_pump_ticks(&mut cdp, "__gemdotaCanvasSpy", 20)?;
        let (_s1, right_exit_diff) = cdp_poll_world_diff_above(&mut cdp, &s0, 10.0, 20)
            .map_err(|e| CaptureError::Web(format!("poll right_exit_diff: {e}")))?;

        // 2. Trusted move back into interior -> edge-pan must stop immediately.
        cdp.dispatch_mouse("mouseMoved", cx, cy, "none", 0, 0)?;
        let _ = cdp_wait_pump_ticks(&mut cdp, "__gemdotaCanvasSpy", 10)?;
        let s2 = cdp_capture_world_grid(&mut cdp)
            .map_err(|e| CaptureError::Web(format!("capture s2: {e}")))?;
        let _ = cdp_wait_pump_ticks(&mut cdp, "__gemdotaCanvasSpy", 18)?;
        let s3 = cdp_capture_world_grid(&mut cdp)
            .map_err(|e| CaptureError::Web(format!("capture s3: {e}")))?;
        let interior_hold_diff = center_world_rgb_diff(&s2, &s3);

        // The camera moves with time, not with frames, so on a slow host one pan can run off the
        // map. Start the next one from mid-lane again, with a click on the minimap.
        let recenter = |cdp: &mut CdpClient| -> Result<(), CaptureError> {
            // The minimap is on the left.
            let [x, y] = [rw * 0.05, rh * 0.89];
            cdp.dispatch_mouse("mouseMoved", x, y, "none", 0, 0)?;
            cdp.dispatch_mouse("mousePressed", x, y, "left", 1, 1)?;
            cdp.dispatch_mouse("mouseReleased", x, y, "left", 0, 1)?;
            cdp.dispatch_mouse("mouseMoved", cx, cy, "none", 0, 0)?;
            cdp_wait_pump_ticks(cdp, "__gemdotaCanvasSpy", 6).map(drop)
        };

        // 3. Trusted move onto the top border (over the TopBar HUD) -> camera must pan north.
        recenter(&mut cdp)?;
        let mid_lane = cdp_capture_world_grid(&mut cdp)
            .map_err(|e| CaptureError::Web(format!("capture mid_lane: {e}")))?;
        cdp.dispatch_mouse("mouseMoved", cx, 2.0, "none", 0, 0)?;
        let _ = cdp_wait_pump_ticks(&mut cdp, "__gemdotaCanvasSpy", 20)?;
        let (_s4, hud_border_exit_diff) = cdp_poll_world_diff_above(&mut cdp, &mid_lane, 10.0, 20)
            .map_err(|e| CaptureError::Web(format!("poll hud_border_exit_diff: {e}")))?;

        // 4. Active minimap drag onto the right screen border must keep edge-pan suppressed.
        let mm_x = rw * 0.09;
        let mm_y = rh * 0.82;
        cdp.dispatch_mouse("mouseMoved", mm_x, mm_y, "none", 0, 0)?;
        cdp.dispatch_mouse("mousePressed", mm_x, mm_y, "left", 1, 1)?;
        cdp.dispatch_mouse("mouseMoved", rw - 2.0, cy, "left", 1, 0)?;
        let _ = cdp_wait_pump_ticks(&mut cdp, "__gemdotaCanvasSpy", 10)?;
        let sm0 = cdp_capture_world_grid(&mut cdp)
            .map_err(|e| CaptureError::Web(format!("capture sm0: {e}")))?;
        let _ = cdp_wait_pump_ticks(&mut cdp, "__gemdotaCanvasSpy", 18)?;
        let sm1 = cdp_capture_world_grid(&mut cdp)
            .map_err(|e| CaptureError::Web(format!("capture sm1: {e}")))?;
        let minimap_drag_hold_diff = center_world_rgb_diff(&sm0, &sm1);
        cdp.dispatch_mouse("mouseReleased", cx, cy, "left", 0, 1)?;
        cdp.dispatch_mouse("mouseMoved", cx, cy, "none", 0, 0)?;

        // 5. Recenter, pause via stock F9 hotkey, and prove edge-pan continues working while paused.
        recenter(&mut cdp)?;
        cdp.dispatch_key("keyDown", "F9", "F9", 120, 0)?;
        cdp.dispatch_key("keyUp", "F9", "F9", 120, 0)?;
        let _ = cdp_wait_pump_ticks(&mut cdp, "__gemdotaCanvasSpy", 4)?;
        let sp0 = cdp_capture_world_grid(&mut cdp)
            .map_err(|e| CaptureError::Web(format!("capture sp0: {e}")))?;
        cdp.dispatch_mouse("mouseMoved", rw - 2.0, cy, "none", 0, 0)?;
        let _ = cdp_wait_pump_ticks(&mut cdp, "__gemdotaCanvasSpy", 16)?;
        let (_sp1, paused_edge_pan_diff) = cdp_poll_world_diff_above(&mut cdp, &sp0, 10.0, 20)
            .map_err(|e| CaptureError::Web(format!("poll paused_edge_pan_diff: {e}")))?;
        cdp.dispatch_key("keyDown", "F9", "F9", 120, 0)?;
        cdp.dispatch_key("keyUp", "F9", "F9", 120, 0)?;

        // The page has this very module, so what it calls is counted from here on.
        let _ = cdp.eval_async_json(
            "import('./pkg/gemdota_web.js').then(({ WebClient }) => { \
             const spy = window.__gemdotaCanvasSpy; \
             const told = WebClient.prototype.pointer_event; \
             spy.focusLosses = 0; \
             WebClient.prototype.pointer_event = function(at, kind, ...where) { \
               if (kind === 5) spy.focusLosses += 1; \
               return told.call(this, at, kind, ...where); \
             }; \
             return true; \
            })",
        )?;
        let focus_losses = |cdp: &mut CdpClient| -> Result<u64, CaptureError> {
            let losses = cdp.eval_json("window.__gemdotaCanvasSpy.focusLosses")?;
            losses
                .as_u64()
                .ok_or_else(|| CaptureError::Web("focus losses are not counted".into()))
        };

        // 6. Real browser tab-switch focus loss while actively edge-panning off the top edge ->
        //    opening a new foreground tab via browser-level CDP fires genuine Chromium `blur` +
        //    `visibilitychange` and must clear edge-pan so returning to the tab with the cursor
        //    still outside the viewport does not stay stuck panning.
        cdp.dispatch_mouse("mouseMoved", cx, -12.0, "none", 0, 0)?;
        let _ = cdp_wait_pump_ticks(&mut cdp, "__gemdotaCanvasSpy", 12)?;
        let pointer_left = focus_losses(&mut cdp)?;
        let _ = cdp.call(
            "Emulation.setFocusEmulationEnabled",
            serde_json::json!({ "enabled": false }),
        )?;
        let game_target_id = cdp
            .target_id()
            .ok_or_else(|| CaptureError::Web("CDP page target missing id".into()))?
            .to_owned();
        let mut browser_cdp = CdpClient::connect_browser(browser.profile())
            .map_err(|e| CaptureError::Web(format!("cdp connect_browser: {e}")))?;
        let new_tab = browser_cdp
            .call(
                "Target.createTarget",
                serde_json::json!({ "url": "about:blank" }),
            )
            .map_err(|e| CaptureError::Web(format!("cdp Target.createTarget: {e}")))?;
        let saw_blur = cdp_wait_for(
            &mut cdp,
            "window.__gemdotaCanvasSpy?.blurCount >= 1 || null",
        )?;
        if saw_blur.is_none() {
            return Err(CaptureError::Web(
                "opening foreground tab via CDP did not trigger window blur".into(),
            ));
        }
        let _ = browser_cdp.call(
            "Target.activateTarget",
            serde_json::json!({ "targetId": game_target_id }),
        )?;
        if let Some(tab_id) = new_tab.get("targetId").and_then(|v| v.as_str()) {
            drop(browser_cdp.call(
                "Target.closeTarget",
                serde_json::json!({ "targetId": tab_id }),
            ));
        }
        let _ = cdp_wait_pump_ticks(&mut cdp, "__gemdotaCanvasSpy", 8)?;
        let s5 = cdp_capture_world_grid(&mut cdp)
            .map_err(|e| CaptureError::Web(format!("capture s5: {e}")))?;
        let _ = cdp_wait_pump_ticks(&mut cdp, "__gemdotaCanvasSpy", 18)?;
        let s6 = cdp_capture_world_grid(&mut cdp)
            .map_err(|e| CaptureError::Web(format!("capture s6: {e}")))?;
        let blur_hold_diff = center_world_rgb_diff(&s5, &s6);
        let focus_losses = [pointer_left, focus_losses(&mut cdp)?];

        let errs = cdp.eval_json(
            "(() => ({ console_errors: window.__gemdotaCanvasSpy?.consoleErrors ?? [], page_errors: window.__gemdotaCanvasSpy?.pageErrors ?? [] }))()",
        )?;
        let console_errors: Vec<String> = errs
            .get("console_errors")
            .and_then(|v| serde_json::from_value(v.clone()).ok())
            .unwrap_or_default();
        let page_errors: Vec<String> = errs
            .get("page_errors")
            .and_then(|v| serde_json::from_value(v.clone()).ok())
            .unwrap_or_default();

        Ok(EndUserWebEdgePanReport {
            right_exit_diff,
            interior_hold_diff,
            hud_border_exit_diff,
            minimap_drag_hold_diff,
            paused_edge_pan_diff,
            blur_hold_diff,
            focus_losses,
            console_errors,
            page_errors,
        })
    })();

    let stderr = browser.said();
    outcome.map_err(|e| CaptureError::Web(format!("{e}\nchromium stderr:\n{stderr}")))
}
