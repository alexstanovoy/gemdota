//! Headless Chromium WebGPU capture backend (`WebHarness`).
//! Serves the dev-gated `gemdota2_web` wasm-bindgen package, `.drp` replays, and
//! HTTP-206 range-streamable cooked packs over an in-process localhost server.
use super::{CaptureBackend, CaptureError, CaptureSpec, FrameCapture, FrameSpec};
use serde::Serialize;
use std::{
    collections::BTreeMap,
    env,
    fs::{self, File},
    io::{BufRead, BufReader, Read, Seek, SeekFrom, Write},
    net::{TcpListener, TcpStream},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc,
    },
    thread,
    time::Duration,
};

const MAX_POST_BYTES: usize = 64 << 20;
const MAX_RANGE_BYTES: u64 = 64 << 20;
const CHROMIUM_TIMEOUT: Duration = Duration::from_secs(180);

static PROFILE_SEQ: AtomicU64 = AtomicU64::new(1);

const DRIVER_HTML: &str = r#"<!doctype html><meta charset="utf-8"><script type="module">
import init, { WebCaptureRunner } from "/pkg/gemdota2_web.js";

async function fetchRange(url, offset, len) {
    const start = BigInt(offset);
    const end = start + BigInt(len) - 1n;
    const resp = await fetch(url, {
        headers: { Range: `bytes=${start}-${end}` },
        cache: "no-store",
    });
    const contentRange = resp.headers.get("Content-Range") ?? "";
    const bytes = new Uint8Array(await resp.arrayBuffer());
    return { status: resp.status, contentRange, bytes };
}

async function loadPack(runner, baseUrl) {
    const [descResp, manifestResp] = await Promise.all([
        fetch(`${baseUrl}/pack.desc`, { cache: "no-store" }),
        fetch(`${baseUrl}/pack.manifest`, { cache: "no-store" }),
    ]);
    if (!descResp.ok) throw new Error(`pack.desc HTTP ${descResp.status}`);
    if (!manifestResp.ok) throw new Error(`pack.manifest HTTP ${manifestResp.status}`);
    const descBytes = new Uint8Array(await descResp.arrayBuffer());
    const manifestBytes = new Uint8Array(await manifestResp.arrayBuffer());
    const [idxOff, idxLen] = runner.begin_pack(descBytes, manifestBytes);
    const binUrl = `${baseUrl}/pack.bin`;
    const idx = await fetchRange(binUrl, idxOff, idxLen);
    const flat = runner.mount_pack_index(idx.status, idx.contentRange, idx.bytes);
    const count = Math.floor(flat.length / 3);
    let next = 0;
    async function worker() {
        while (next < count) {
            const i = next++;
            const ord = Number(flat[i * 3]);
            const off = flat[i * 3 + 1];
            const len = flat[i * 3 + 2];
            const shard = await fetchRange(binUrl, off, len);
            if (shard.status !== 206) throw new Error(`shard ${ord} HTTP ${shard.status}`);
            runner.push_pack_shard(ord, shard.status, shard.contentRange, shard.bytes);
        }
    }
    const lanes = Math.min(4, Math.max(1, count));
    await Promise.all(Array.from({ length: lanes }, () => worker()));
}

try {
    await init();
    const jobsResp = await fetch("/jobs.json", { cache: "no-store" });
    if (!jobsResp.ok) throw new Error(`jobs.json HTTP ${jobsResp.status}`);
    const jobs = await jobsResp.json();
    const runner = await WebCaptureRunner.init();
    await fetch("/adapter", { method: "POST", body: runner.adapter_info() });
    let mountedPack = null;
    for (const job of jobs) {
        if (mountedPack !== job.pack_url) {
            await loadPack(runner, job.pack_url);
            mountedPack = job.pack_url;
        }
        const replayResp = await fetch(job.replay_url, { cache: "no-store" });
        if (!replayResp.ok) throw new Error(`replay HTTP ${replayResp.status}`);
        const replayBytes = new Uint8Array(await replayResp.arrayBuffer());
        const out = await runner.capture(JSON.stringify(job.spec), replayBytes);
        const jsonBytes = new TextEncoder().encode(out.json);
        const rgba = out.rgba8;
        out.free();
        const payload = new Uint8Array(4 + jsonBytes.length + rgba.length);
        new DataView(payload.buffer).setUint32(0, jsonBytes.length, true);
        payload.set(jsonBytes, 4);
        payload.set(rgba, 4 + jsonBytes.length);
        const post = await fetch(`/result/${job.index}`, {
            method: "POST",
            body: payload,
        });
        if (!post.ok) throw new Error(`POST /result/${job.index} HTTP ${post.status}`);
    }
    runner.free();
    await fetch("/done", { method: "POST", body: "ok" });
} catch (err) {
    const msg = err && err.stack ? String(err.stack) : String(err);
    await fetch("/error", { method: "POST", body: msg });
}
</script>"#;

/// Headless Chromium WebGPU deterministic capture harness.
pub struct WebHarness {
    pkg_dir: PathBuf,
    chromium_path: PathBuf,
}

impl WebHarness {
    /// Construct a `WebHarness` using an explicit wasm-bindgen package directory.
    pub fn new(pkg_dir: PathBuf) -> Result<Self, CaptureError> {
        verify_pkg_dir(&pkg_dir)?;
        let chromium_path = find_chromium()?;
        Ok(Self {
            pkg_dir,
            chromium_path,
        })
    }

    /// Locate `web-pkg-capture` via `GEMDOTA_WEB_CAPTURE_PKG` or `CARGO_TARGET_DIR`,
    /// running `wasm-bindgen` automatically when a compiled `gemdota2_web.wasm` is present.
    pub fn discover() -> Result<Self, CaptureError> {
        let pkg_dir = resolve_web_pkg()?;
        Self::new(pkg_dir)
    }

    #[must_use]
    pub fn pkg_dir(&self) -> &Path {
        &self.pkg_dir
    }

    #[must_use]
    pub fn chromium_path(&self) -> &Path {
        &self.chromium_path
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
        if specs.is_empty() {
            return Ok(Vec::new());
        }
        let mut pack_dirs: Vec<PathBuf> = Vec::new();
        let mut pack_index: BTreeMap<PathBuf, usize> = BTreeMap::new();
        let mut replays: Vec<Vec<u8>> = Vec::with_capacity(specs.len());
        let mut jobs: Vec<BrowserJob> = Vec::with_capacity(specs.len());

        for (index, spec) in specs.iter().enumerate() {
            let pack_dir = fs::canonicalize(&spec.pack_dir).map_err(|e| {
                CaptureError::Pack(format!(
                    "canonicalize pack dir {}: {e}",
                    spec.pack_dir.display()
                ))
            })?;
            for required in ["pack.desc", "pack.manifest", "pack.bin"] {
                if !pack_dir.join(required).is_file() {
                    return Err(CaptureError::Pack(format!(
                        "web bundle missing {required} in {}",
                        pack_dir.display()
                    )));
                }
            }
            let pack_id = match pack_index.get(&pack_dir).copied() {
                Some(id) => id,
                None => {
                    let id = pack_dirs.len();
                    pack_dirs.push(pack_dir.clone());
                    pack_index.insert(pack_dir, id);
                    id
                }
            };
            replays.push(spec.load_replay_bytes()?);
            jobs.push(BrowserJob {
                index,
                pack_url: format!("/pack/{pack_id}"),
                replay_url: format!("/replays/{index}.drp"),
                spec: spec.to_capture_spec(),
            });
        }

        let jobs_json = serde_json::to_vec(&jobs)?;
        let (tx, rx) = mpsc::channel::<ServerEvent>();
        let state = Arc::new(ServerState {
            pkg_dir: self.pkg_dir.clone(),
            pack_dirs,
            replays,
            jobs_json,
            results: Mutex::new(BTreeMap::new()),
            events: tx,
        });

        let listener = TcpListener::bind("127.0.0.1:0")?;
        let port = listener.local_addr()?.port();
        let stop = Arc::new(AtomicBool::new(false));
        let server_thread = spawn_http_server(listener, state.clone(), stop.clone());

        let profile_dir = env::temp_dir().join(format!(
            "gemdota2_web_capture_{}_{}",
            std::process::id(),
            PROFILE_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        if let Err(err) = fs::remove_dir_all(&profile_dir)
            && err.kind() != std::io::ErrorKind::NotFound
        {
            return Err(err.into());
        }
        fs::create_dir_all(&profile_dir)?;

        let url = format!("http://127.0.0.1:{port}/");
        let mut child = ChildGuard::spawn(&self.chromium_path, &profile_dir, &url)?;
        let wait_result = rx.recv_timeout(CHROMIUM_TIMEOUT);

        let stderr_tail = child.stop_and_read_stderr();
        stop.store(true, Ordering::Relaxed);
        // Best-effort wake for blocking accept(); listener may already have closed.
        drop(TcpStream::connect(("127.0.0.1", port)));
        if let Err(err) = server_thread.join() {
            eprintln!("capture http server thread panicked: {err:?}");
        }
        if let Err(err) = fs::remove_dir_all(&profile_dir)
            && err.kind() != std::io::ErrorKind::NotFound
        {
            eprintln!("cleanup temp profile {}: {err}", profile_dir.display());
        }

        match wait_result {
            Ok(ServerEvent::Done) => {}
            Ok(ServerEvent::Error(msg)) => {
                return Err(CaptureError::Web(format!(
                    "browser capture failed: {msg}\nstderr: {stderr_tail}"
                )));
            }
            Err(_) => {
                return Err(CaptureError::Web(format!(
                    "browser capture timed out after {}s\nstderr: {stderr_tail}",
                    CHROMIUM_TIMEOUT.as_secs()
                )));
            }
        }

        let mut map = state
            .results
            .lock()
            .map_err(|_| CaptureError::Web("result lock poisoned".into()))?;
        let mut out = Vec::with_capacity(specs.len());
        for idx in 0..specs.len() {
            let cap = map.remove(&idx).ok_or_else(|| {
                CaptureError::Web(format!("missing capture result for job {idx}"))
            })?;
            out.push(cap);
        }
        Ok(out)
    }
}

#[derive(Serialize)]
struct BrowserJob {
    index: usize,
    pack_url: String,
    replay_url: String,
    spec: CaptureSpec,
}

enum ServerEvent {
    Done,
    Error(String),
}

struct ServerState {
    pkg_dir: PathBuf,
    pack_dirs: Vec<PathBuf>,
    replays: Vec<Vec<u8>>,
    jobs_json: Vec<u8>,
    results: Mutex<BTreeMap<usize, FrameCapture>>,
    events: mpsc::Sender<ServerEvent>,
}

struct ChildGuard {
    child: Option<Child>,
}

impl ChildGuard {
    fn spawn(chromium: &Path, profile_dir: &Path, url: &str) -> Result<Self, CaptureError> {
        let child = Command::new(chromium)
            .arg("--headless=new")
            .arg("--no-sandbox")
            .arg("--disable-gpu-sandbox")
            .arg("--enable-unsafe-webgpu")
            .arg("--use-angle=vulkan")
            .arg("--enable-features=Vulkan")
            .arg("--disable-vulkan-surface")
            .arg("--ignore-gpu-blocklist")
            .arg(format!("--user-data-dir={}", profile_dir.display()))
            .arg(url)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| CaptureError::Web(format!("spawn {}: {e}", chromium.display())))?;
        Ok(Self { child: Some(child) })
    }

    fn stop_and_read_stderr(&mut self) -> String {
        let Some(mut child) = self.child.take() else {
            return String::new();
        };
        // Child may already have exited cleanly before teardown.
        drop(child.kill());
        drop(child.wait());
        let mut stderr = String::new();
        if let Some(mut pipe) = child.stderr.take() {
            let mut buf = Vec::new();
            if let Err(err) = pipe.read_to_end(&mut buf) {
                eprintln!("read chromium stderr: {err}");
            }
            let raw = String::from_utf8_lossy(&buf);
            let filtered: Vec<&str> = raw
                .lines()
                .filter(|line| !line.contains("dbus/bus.cc") && !line.contains("Fontconfig error"))
                .take(24)
                .collect();
            stderr = filtered.join("\n");
        }
        stderr
    }
}

impl Drop for ChildGuard {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            drop(child.kill());
            drop(child.wait());
        }
    }
}

fn spawn_http_server(
    listener: TcpListener,
    state: Arc<ServerState>,
    stop: Arc<AtomicBool>,
) -> thread::JoinHandle<()> {
    thread::spawn(move || {
        let mut workers = Vec::new();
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
            let state = state.clone();
            workers.push(thread::spawn(move || {
                if let Err(err) = handle_connection(stream, &state) {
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

fn handle_connection(mut stream: TcpStream, state: &ServerState) -> std::io::Result<()> {
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut request_line = String::new();
    if reader.read_line(&mut request_line)? == 0 {
        return Ok(());
    }
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or("");
    let raw_target = parts.next().unwrap_or("/");
    let path = raw_target.split('?').next().unwrap_or("/");

    let mut content_length: usize = 0;
    let mut range_header: Option<String> = None;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line)? == 0 {
            break;
        }
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if trimmed.is_empty() {
            break;
        }
        if let Some((name, val)) = trimmed.split_once(':') {
            if name.eq_ignore_ascii_case("content-length") {
                content_length = val.trim().parse().unwrap_or(0);
            } else if name.eq_ignore_ascii_case("range") {
                range_header = Some(val.trim().to_owned());
            }
        }
    }

    match method {
        "GET" | "HEAD" => {
            let head_only = method == "HEAD";
            serve_get(&mut stream, state, path, range_header.as_deref(), head_only)
        }
        "POST" => {
            if content_length > MAX_POST_BYTES {
                return send_simple(
                    &mut stream,
                    413,
                    "Payload Too Large",
                    "text/plain",
                    b"too large",
                );
            }
            let mut body = vec![0_u8; content_length];
            reader.read_exact(&mut body)?;
            serve_post(&mut stream, state, path, &body)
        }
        _ => send_simple(
            &mut stream,
            405,
            "Method Not Allowed",
            "text/plain",
            b"method",
        ),
    }
}

fn serve_get(
    stream: &mut TcpStream,
    state: &ServerState,
    path: &str,
    range: Option<&str>,
    head_only: bool,
) -> std::io::Result<()> {
    if path == "/" || path == "/index.html" {
        return send_bytes(
            stream,
            "text/html; charset=utf-8",
            DRIVER_HTML.as_bytes(),
            head_only,
        );
    }
    if path == "/jobs.json" {
        return send_bytes(stream, "application/json", &state.jobs_json, head_only);
    }
    if let Some(rel) = path.strip_prefix("/pkg/") {
        let Some(target) = safe_join(&state.pkg_dir, rel) else {
            return send_simple(stream, 404, "Not Found", "text/plain", b"not found");
        };
        return send_file(stream, &target, range, head_only);
    }
    if let Some(rest) = path.strip_prefix("/replays/")
        && let Some(num) = rest.strip_suffix(".drp")
        && let Ok(idx) = num.parse::<usize>()
        && let Some(bytes) = state.replays.get(idx)
    {
        return send_bytes(stream, "application/octet-stream", bytes, head_only);
    }
    if let Some(rest) = path.strip_prefix("/pack/")
        && let Some((id_str, rel)) = rest.split_once('/')
        && let Ok(id) = id_str.parse::<usize>()
        && let Some(pack_root) = state.pack_dirs.get(id)
        && let Some(target) = safe_join(pack_root, rel)
    {
        return send_file(stream, &target, range, head_only);
    }
    send_simple(stream, 404, "Not Found", "text/plain", b"not found")
}

fn serve_post(
    stream: &mut TcpStream,
    state: &ServerState,
    path: &str,
    body: &[u8],
) -> std::io::Result<()> {
    if path == "/adapter" {
        eprintln!("WEB_CAPTURE_ADAPTER: {}", String::from_utf8_lossy(body));
        return send_simple(stream, 200, "OK", "text/plain", b"ok");
    }
    if path == "/done" {
        if let Err(err) = state.events.send(ServerEvent::Done) {
            eprintln!("capture /done receiver closed: {err}");
        }
        return send_simple(stream, 200, "OK", "text/plain", b"ok");
    }
    if path == "/error" {
        let msg = String::from_utf8_lossy(body).into_owned();
        if let Err(err) = state.events.send(ServerEvent::Error(msg)) {
            eprintln!("capture /error receiver closed: {err}");
        }
        return send_simple(stream, 200, "OK", "text/plain", b"recorded");
    }
    if let Some(idx_str) = path.strip_prefix("/result/")
        && let Ok(idx) = idx_str.parse::<usize>()
    {
        if body.len() < 4 {
            return send_simple(stream, 400, "Bad Request", "text/plain", b"short body");
        }
        let json_len = u32::from_le_bytes([body[0], body[1], body[2], body[3]]) as usize;
        if body.len() < 4 + json_len {
            return send_simple(stream, 400, "Bad Request", "text/plain", b"truncated json");
        }
        let Ok(json_str) = std::str::from_utf8(&body[4..4 + json_len]) else {
            return send_simple(stream, 400, "Bad Request", "text/plain", b"invalid utf8");
        };
        let rgba8 = body[4 + json_len..].to_vec();
        match FrameCapture::from_json(json_str, rgba8) {
            Ok(capture) => {
                if let Ok(mut guard) = state.results.lock() {
                    guard.insert(idx, capture);
                }
                return send_simple(stream, 200, "OK", "text/plain", b"ok");
            }
            Err(err) => {
                if let Err(send_err) = state
                    .events
                    .send(ServerEvent::Error(format!("decode result {idx}: {err}")))
                {
                    eprintln!("capture result error receiver closed: {send_err}");
                }
                return send_simple(
                    stream,
                    400,
                    "Bad Request",
                    "text/plain",
                    b"bad capture json",
                );
            }
        }
    }
    send_simple(stream, 404, "Not Found", "text/plain", b"not found")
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
) -> std::io::Result<()> {
    write!(
        stream,
        "HTTP/1.1 {code} {reason}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
        body.len()
    )?;
    stream.write_all(body)
}

fn send_bytes(
    stream: &mut TcpStream,
    ctype: &str,
    body: &[u8],
    head_only: bool,
) -> std::io::Result<()> {
    write!(
        stream,
        "HTTP/1.1 200 OK\r\nAccept-Ranges: bytes\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
        body.len()
    )?;
    if !head_only {
        stream.write_all(body)?;
    }
    Ok(())
}

fn send_file(
    stream: &mut TcpStream,
    path: &Path,
    range: Option<&str>,
    head_only: bool,
) -> std::io::Result<()> {
    let mut file = File::open(path)?;
    let size = file.metadata()?.len();
    let ctype = mime_for(path);
    if let Some(hdr) = range {
        let Some((start, end)) = parse_byte_range(hdr) else {
            return send_simple(
                stream,
                416,
                "Range Not Satisfiable",
                "text/plain",
                b"bad range",
            );
        };
        let len = end.saturating_sub(start).saturating_add(1);
        if start > end || end >= size || len == 0 || len > MAX_RANGE_BYTES {
            return send_simple(stream, 416, "Range Not Satisfiable", "text/plain", b"range");
        }
        write!(
            stream,
            "HTTP/1.1 206 Partial Content\r\nAccept-Ranges: bytes\r\nContent-Type: {ctype}\r\nContent-Range: bytes {start}-{end}/{size}\r\nContent-Length: {len}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n"
        )?;
        if !head_only {
            file.seek(SeekFrom::Start(start))?;
            stream_exact(&mut file, stream, len)?;
        }
        return Ok(());
    }
    write!(
        stream,
        "HTTP/1.1 200 OK\r\nAccept-Ranges: bytes\r\nContent-Type: {ctype}\r\nContent-Length: {size}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n"
    )?;
    if !head_only {
        stream_exact(&mut file, stream, size)?;
    }
    Ok(())
}

fn parse_byte_range(header: &str) -> Option<(u64, u64)> {
    let rest = header.trim().strip_prefix("bytes=")?;
    let (s, e) = rest.split_once('-')?;
    Some((s.parse().ok()?, e.parse().ok()?))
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
    if !dir.join("gemdota2_web.js").is_file() || !dir.join("gemdota2_web_bg.wasm").is_file() {
        return Err(CaptureError::Web(format!(
            "missing gemdota2_web.js / gemdota2_web_bg.wasm in {}. Build with:\n  \
             cargo build --locked -p gemdota2_web --target wasm32-unknown-unknown --profile test-release --features snapshot,deterministic-render\n  \
             wasm-bindgen --target web --out-dir {} <target>/wasm32-unknown-unknown/test-release/gemdota2_web.wasm",
            dir.display(),
            dir.display()
        )));
    }
    Ok(())
}

fn resolve_web_pkg() -> Result<PathBuf, CaptureError> {
    if let Some(env_dir) = env::var_os("GEMDOTA_WEB_CAPTURE_PKG") {
        let dir = PathBuf::from(env_dir);
        verify_pkg_dir(&dir)?;
        return Ok(dir);
    }
    let target_dir = env::var_os("CARGO_TARGET_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .ancestors()
                .nth(2)
                .expect("workspace root")
                .join("target")
        });
    let pkg_dir = target_dir.join("web-pkg-capture");
    let wasm_candidates = [
        target_dir.join("wasm32-unknown-unknown/test-release/gemdota2_web.wasm"),
        target_dir.join("wasm32-unknown-unknown/release/gemdota2_web.wasm"),
        target_dir.join("wasm32-unknown-unknown/debug/gemdota2_web.wasm"),
    ];
    let existing_wasm = wasm_candidates.iter().find(|p| p.is_file());
    let need_bindgen = !pkg_dir.join("gemdota2_web.js").is_file()
        || !pkg_dir.join("gemdota2_web_bg.wasm").is_file()
        || existing_wasm.is_some_and(|wasm| is_newer(wasm, &pkg_dir.join("gemdota2_web_bg.wasm")));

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

fn find_chromium() -> Result<PathBuf, CaptureError> {
    let mut candidates = Vec::new();
    if let Some(env_bin) = env::var_os("GEMDOTA_CHROMIUM") {
        candidates.push(PathBuf::from(env_bin));
    }
    candidates.push(PathBuf::from("/usr/lib/chromium/chromium"));
    candidates.push(PathBuf::from("/usr/bin/chromium"));
    candidates.push(PathBuf::from("/usr/bin/chromium-browser"));
    candidates.push(PathBuf::from("/usr/bin/google-chrome"));
    if let Some(paths) = env::var_os("PATH") {
        for dir in env::split_paths(&paths) {
            for name in ["chromium", "chromium-browser", "google-chrome"] {
                candidates.push(dir.join(name));
            }
        }
    }
    for candidate in candidates {
        if candidate.is_file()
            && Command::new(&candidate)
                .arg("--version")
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .is_ok_and(|s| s.success())
        {
            return Ok(candidate);
        }
    }
    Err(CaptureError::Web(
        "working Chromium binary not found (set GEMDOTA_CHROMIUM)".into(),
    ))
}
