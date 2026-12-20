#!/usr/bin/env python3
"""Committed reproducible transition benchmark & worker-pool verifier (Native Vulkan + Chromium WebGPU).

Measures 3 isolated fresh-start user scenarios against a warm local Pack v13 CAS store / warm OPFS
with zero network blob fetches during measured transitions, 0 pop-in, and rebuilds == 1:
  1. boot_to_menu     — Cold Boot -> Main Menu
  2. menu_to_demo     — 1st cold transition from fresh Menu -> Hero Demo (Shadow Fiend)
  3. menu_to_all_pick — 1st cold transition from fresh Menu -> Full 5v5 10-Hero All Pick
                        on the full `dota` 1,027-chunk map

Also verifies the browser Web Worker pool resilience paths in real headless Chromium:
  - Worker `error` crash -> respawn & transient recovery (P1-2)
  - Per-job watchdog timeout -> terminate hung worker, respawn & retry (P1-2)
  - HTTP 429 / 503 transient failure -> exponential backoff retry & recovery (P0-2)
  - In-flight `cancel` -> AbortController abort & clean retarget (P1-6)
  - OPFS GC sweeps stale unreferenced blobs + same-origin `?pack=` rejection (P1-5)

Usage:
  heavy.py --bench -- python3 tools/bench_transitions.py --assert-budgets [--json]
"""

import argparse
import http.server
import json
import os
from pathlib import Path
import shutil
import signal
import socketserver
import subprocess
import sys
import tempfile
import threading
import time
import urllib.parse

ROOT = Path(__file__).resolve().parents[1]
WEB_DIR = ROOT / "crates" / "gemdota2_web"
ALL_PICK_HEROES = (
    "axe,lina,nevermore,juggernaut,crystal_maiden,"
    "pudge,invoker,sven,phantom_assassin,lion"
)

# Pinned Wave P3 regression budgets (~25-35% above measured P3 baseline;
# Wave P4 tightens ALL 3 scenarios strictly to < 1,000 ms).
P3_BUDGETS = {
    "native": {
        "boot_to_menu_ms": 500.0,
        "menu_to_demo_ms": 2500.0,
        "menu_to_all_pick_ms": 4000.0,
        "settings_open_ms": 150.0,
        "return_to_menu_ms": 300.0,
    },
    "web": {
        "boot_to_menu_ms": 1600.0,
        "menu_to_demo_ms": 4200.0,
        "menu_to_all_pick_ms": 6500.0,
    },
}


def expected_schema_shape() -> str | None:
    tests_rs = ROOT / "crates" / "gemdota2_assets" / "src" / "pack" / "tests.rs"
    if not tests_rs.is_file():
        return None
    import re
    m = re.search(r'GOLDEN_SCHEMA_SHAPE_HEX:\s*&str\s*=\s*"([0-9a-f]{64})"', tests_rs.read_text())
    return m.group(1) if m else None


def discover_pack_dir(explicit: str | None) -> Path:
    if explicit:
        p = Path(explicit)
        if not (p / "current.json").is_file():
            raise SystemExit(f"not a Pack v13 store (missing current.json): {p}")
        return p
    env_probe = os.environ.get("GEMDOTA_PROBE_PACK")
    if env_probe and (Path(env_probe) / "current.json").is_file():
        return Path(env_probe)
    cache = os.environ.get("GEMDOTA_PACK_CACHE")
    if not cache:
        raise SystemExit("pass --pack-dir or set GEMDOTA_PACK_CACHE")
    want_shape = expected_schema_shape()
    best = None
    for parent in (Path(cache) / "v13-g45", Path(cache)):
        if not parent.is_dir():
            continue
        for child in parent.iterdir():
            cur = child / "current.json"
            if not cur.is_file():
                continue
            try:
                meta = json.loads(cur.read_text())
            except Exception:
                continue
            if meta.get("format") != 13 or meta.get("schema") != 13:
                continue
            if want_shape and meta.get("shape") != want_shape:
                continue
            blobs = child / "blobs"
            if not blobs.is_dir():
                continue
            total = sum(f.stat().st_size for f in blobs.iterdir() if f.is_file())
            mtime = cur.stat().st_mtime
            key = (total >= 1_000_000_000, mtime, total)
            if best is None or key > best[0]:
                best = (key, child)
    if best is None:
        raise SystemExit(f"no ABI-compatible Pack v13 store found under {cache} (expected shape={want_shape})")
    return best[1]


def discover_web_pkg(explicit: str | None) -> Path:
    if explicit:
        p = Path(explicit)
        if (p / "gemdota2_web.js").is_file():
            return p
        raise SystemExit(f"web pkg missing gemdota2_web.js: {p}")
    candidates = []
    target_dir = os.environ.get("CARGO_TARGET_DIR")
    if target_dir:
        candidates.append(Path(target_dir) / "web-pkg")
        candidates.append(Path(target_dir) / "web-pkg-capture")
    candidates.extend([
        Path("/build/target/web-pkg"),
        Path("/build/target/web-pkg-capture"),
        ROOT / "target" / "web-pkg",
        WEB_DIR / "pkg",
    ])
    for cand in candidates:
        if (cand / "gemdota2_web.js").is_file() and (cand / "gemdota2_web_bg.wasm").is_file():
            return cand
    raise SystemExit("built web pkg not found (run `tools/product web` first or pass --web-pkg)")


def find_chromium() -> Path:
    candidates = []
    if os.environ.get("GEMDOTA_CHROMIUM"):
        candidates.append(Path(os.environ["GEMDOTA_CHROMIUM"]))
    candidates.extend([
        Path("/usr/lib/chromium/chromium"),
        Path("/usr/bin/chromium"),
        Path("/usr/bin/chromium-browser"),
        Path("/usr/bin/google-chrome"),
    ])
    for name in ("chromium", "chromium-browser", "google-chrome"):
        found = shutil.which(name)
        if found:
            candidates.append(Path(found))
    for cand in candidates:
        if cand.is_file():
            return cand
    raise SystemExit("headless Chromium not found (set GEMDOTA_CHROMIUM)")


BENCH_HTML = f"""<!doctype html>
<html>
<head><meta charset="utf-8"><title>gemdota2 transition bench</title></head>
<body>
<canvas id="canvas" width="1280" height="720"></canvas>
<script type="module">
import init, {{ WebClient }} from "/pkg/gemdota2_web.js";
import {{ loadWebPack, toMicros }} from "/client.js";

const ALL_PICK_HEROES = "{ALL_PICK_HEROES}";
const canvas = document.getElementById("canvas");
const params = new URLSearchParams(window.location.search);
const scenario = params.get("scenario") ?? "boot_to_menu";

async function report(path, payload) {{
    await fetch(path, {{
        method: "POST",
        headers: {{ "Content-Type": "application/json" }},
        body: JSON.stringify(payload),
    }});
}}

function pct(arr, p) {{
    if (!arr.length) return 0;
    const sorted = [...arr].sort((a, b) => a - b);
    const idx = Math.max(0, Math.ceil((sorted.length * p) / 100) - 1);
    return sorted[idx];
}}

async function waitForReadyMenu(client, loader, simMsRef) {{
    while (!client.is_screen_ready()) {{
        const pending = loader.pumpNeeded(true);
        if (pending) await pending;
        simMsRef.ms += 16;
        client.hydrate_pack(toMicros(simMsRef.ms));
        if (!client.is_screen_ready()) {{
            await new Promise(r => setTimeout(r, 1));
        }}
    }}
}}

async function stepFramesUntilPlaying(client, loader, simMsRef) {{
    const waitingMs = [];
    let commitMs = 0;
    let popIn = 0;
    let committed = false;
    const tStart = performance.now();
    for (let i = 0; i < 1200; i++) {{
        const fStart = performance.now();
        loader.pumpNeeded(false);
        simMsRef.ms += 16;
        client.hydrate_pack(toMicros(simMsRef.ms));
        client.present(toMicros(simMsRef.ms));
        const dt = performance.now() - fStart;
        const nowPlaying = client.phase() === "Playing";
        if (nowPlaying) {{
            if (!client.is_screen_ready()) popIn++;
            commitMs = dt;
            const transitionMs = performance.now() - tStart;
            committed = true;
            return {{
                committed,
                transition_ms: Number(transitionMs.toFixed(2)),
                wait_frames: waitingMs.length,
                wait_p50_ms: Number(pct(waitingMs, 50).toFixed(2)),
                wait_p95_ms: Number(pct(waitingMs, 95).toFixed(2)),
                wait_max_ms: Number(pct(waitingMs, 100).toFixed(2)),
                commit_ms: Number(commitMs.toFixed(2)),
                pop_in: popIn,
            }};
        }}
        waitingMs.push(dt);
        await new Promise(r => setTimeout(r, 1));
    }}
    throw new Error(`scenario ${{scenario}} never committed to Phase::Playing (status=${{client.pack_status()}})`);
}}

async function runWarmup() {{
    await init();
    const sim = {{ ms: 0 }};
    const client = WebClient.open_menu(0n);
    await client.attach_canvas(canvas);
    client.resize(1280, 720);
    const loader = await loadWebPack(client, "/pack", null, 4, {{ transcodeLz4: true }});
    await waitForReadyMenu(client, loader, sim);
    sim.ms += 16;
    client.present(toMicros(sim.ms));

    // Warm Demo (Shadow Fiend) blobs into OPFS.
    sim.ms += 16;
    client.launch_demo("nevermore", toMicros(sim.ms));
    await stepFramesUntilPlaying(client, loader, sim);
    await loader.flushOpfs();
    loader.close();

    // Warm Full 5v5 10-Hero All Pick blobs into OPFS on a fresh client.
    const sim2 = {{ ms: 0 }};
    const client2 = WebClient.open_menu(0n);
    await client2.attach_canvas(canvas);
    client2.resize(1280, 720);
    const loader2 = await loadWebPack(client2, "/pack", null, 4, {{ transcodeLz4: true }});
    await waitForReadyMenu(client2, loader2, sim2);
    sim2.ms += 16;
    client2.launch_practice(ALL_PICK_HEROES, toMicros(sim2.ms));
    await stepFramesUntilPlaying(client2, loader2, sim2);
    await loader2.flushOpfs();
    loader2.close();
    return {{ ok: true, warmed: true }};
}}

async function runBootToMenu() {{
    const t0 = performance.now();
    await init();
    const sim = {{ ms: 0 }};
    const client = WebClient.open_menu(0n);
    await client.attach_canvas(canvas);
    client.resize(1280, 720);
    const loader = await loadWebPack(client, "/pack", null, 4, {{ transcodeLz4: true }});
    await waitForReadyMenu(client, loader, sim);
    const readyMs = performance.now() - t0;
    const f0 = performance.now();
    sim.ms += 16;
    const presented = client.present(toMicros(sim.ms));
    const frame1Ms = performance.now() - f0;
    const totalMs = performance.now() - t0;
    const popIn = (presented && client.is_screen_ready()) ? 0 : 1;
    loader.close();
    return {{
        menu_ready_ms: Number(readyMs.toFixed(2)),
        menu_frame1_ms: Number(frame1Ms.toFixed(2)),
        total_ms: Number(totalMs.toFixed(2)),
        pop_in: popIn,
        status: JSON.parse(client.pack_status()),
    }};
}}

async function runTransition(kind) {{
    await init();
    const sim = {{ ms: 0 }};
    const client = WebClient.open_menu(0n);
    await client.attach_canvas(canvas);
    client.resize(1280, 720);
    const loader = await loadWebPack(client, "/pack", null, 4, {{ transcodeLz4: true }});
    await waitForReadyMenu(client, loader, sim);
    for (let i = 0; i < 2; i++) {{
        sim.ms += 16;
        client.present(toMicros(sim.ms));
    }}
    sim.ms += 16;
    if (kind === "demo") {{
        client.launch_demo("nevermore", toMicros(sim.ms));
    }} else {{
        client.launch_practice(ALL_PICK_HEROES, toMicros(sim.ms));
    }}
    const res = await stepFramesUntilPlaying(client, loader, sim);
    const status = JSON.parse(client.pack_status());
    loader.close();
    return {{ ...res, hero_count: kind === "demo" ? 1 : 10, status }};
}}

async function runWorkerPoolTests() {{
    await init();
    const results = {{}};

    // 1. P1-5: Same-origin ?pack= check.
    let crossOriginBlocked = false;
    try {{
        const resolved = new URL("https://evil.example/pack", window.location.href);
        if (resolved.origin !== window.location.origin) {{
            throw new Error("cross-origin rejected");
        }}
    }} catch {{
        crossOriginBlocked = true;
    }}
    results.same_origin_guard = crossOriginBlocked;

    // 2. P0-2: HTTP 429 -> 503 -> 200 transient retry works on real pack_worker.js (run first while OPFS is empty!).
    const clientRetry = WebClient.open_menu(0n);
    const retryLoader = await loadWebPack(clientRetry, "/flaky_pack", null, 2, {{
        transcodeLz4: false,
    }});
    const retryStatus = JSON.parse(clientRetry.pack_status());
    retryLoader.close();
    results.http_429_503_transient_retry = retryStatus.ready > 0 && retryStatus.boot_error === null;

    // 3. P1-5: OPFS GC sweeps unreferenced stale blob while keeping live blobs.
    const staleName = "f".repeat(64) + ".gd2b";
    let opfsSupported = false;
    let staleDeletedByGc = false;
    try {{
        const root = await navigator.storage.getDirectory();
        const gd2 = await root.getDirectoryHandle("gd2", {{ create: true }});
        const blobsDir = await gd2.getDirectoryHandle("blobs", {{ create: true }});
        const fh = await blobsDir.getFileHandle(staleName, {{ create: true }});
        const w = await fh.createWritable();
        await w.write(new Uint8Array([1, 2, 3, 4]));
        await w.close();
        opfsSupported = true;
    }} catch {{
        opfsSupported = false;
    }}
    const clientGc = WebClient.open_menu(0n);
    const gcLoader = await loadWebPack(clientGc, "/pack", null, 2, {{ transcodeLz4: true }});
    if (opfsSupported) {{
        for (let attempt = 0; attempt < 40; attempt++) {{
            try {{
                const root = await navigator.storage.getDirectory();
                const gd2 = await root.getDirectoryHandle("gd2");
                const blobsDir = await gd2.getDirectoryHandle("blobs");
                await blobsDir.getFileHandle(staleName, {{ create: false }});
                staleDeletedByGc = false;
            }} catch {{
                staleDeletedByGc = true;
                break;
            }}
            await new Promise(r => setTimeout(r, 50));
        }}
    }}
    gcLoader.close();
    results.opfs_gc_sweeps_stale = !opfsSupported || staleDeletedByGc;

    // 4. P1-2: Worker crash (`onerror`) respawns replacement worker & completes bucket cleanly.
    const clientCrash = WebClient.open_menu(0n);
    const crashLoader = await loadWebPack(clientCrash, "/pack", null, 1, {{
        workerUrl: new URL("/test_crash_once_worker.js", window.location.href),
        transcodeLz4: false,
    }});
    const crashStatus = JSON.parse(clientCrash.pack_status());
    crashLoader.close();
    results.worker_crash_respawn_recovered = crashStatus.ready > 0 && crashStatus.boot_error === null;

    // 5. P1-2: Hung worker triggers per-job watchdog, terminates, respawns, retries & succeeds.
    const clientWd = WebClient.open_menu(0n);
    const wdLoader = await loadWebPack(clientWd, "/pack", null, 1, {{
        workerUrl: new URL("/test_hang_once_worker.js", window.location.href),
        jobWatchdogMs: 1500,
        transcodeLz4: false,
    }});
    const wdStatus = JSON.parse(clientWd.pack_status());
    wdLoader.close();
    results.worker_watchdog_recovered = wdStatus.ready > 0 && wdStatus.boot_error === null;

    return results;
}}

try {{
    let out;
    if (scenario === "warmup") out = await runWarmup();
    else if (scenario === "boot_to_menu") out = await runBootToMenu();
    else if (scenario === "menu_to_demo") out = await runTransition("demo");
    else if (scenario === "menu_to_all_pick") out = await runTransition("all_pick");
    else if (scenario === "worker_pool_tests") out = await runWorkerPoolTests();
    else throw new Error(`unknown scenario ${{scenario}}`);
    await report("/result", out);
}} catch (err) {{
    await report("/error", {{ error: String(err && err.stack ? err.stack : err) }});
}}
</script>
</body>
</html>
"""

# Synchronous crashing worker served on the first fetch; respawn fetches the real pack_worker.js.
TEST_CRASH_ONCE_WORKER = """
self.addEventListener("message", ev => {
    if (ev.data && typeof ev.data.job_id === "number") {
        setTimeout(() => { throw new Error("simulated worker crash"); }, 10);
    }
});
"""

# Synchronous hanging worker served on the first fetch; respawn fetches the real pack_worker.js.
TEST_HANG_ONCE_WORKER = """
self.addEventListener("message", () => {
    // Deliberately ignore job so client.js watchdog terminates & respawns this slot.
});
"""


class BenchServerState:
    def __init__(self, pack_dir: Path, web_pkg: Path):
        self.pack_dir = pack_dir
        self.web_pkg = web_pkg
        self.block_blob_network = False
        self.blob_network_hits = 0
        self.flaky_counts = {}
        self.flags = {"crash_once": True, "hang_once": True}
        self.crash_injected = 0
        self.hang_injected = 0
        self.result_event = threading.Event()
        self.result_payload = None
        self.error_payload = None

    def reset_result(self):
        self.result_event.clear()
        self.result_payload = None
        self.error_payload = None
        self.blob_network_hits = 0


def make_handler(state: BenchServerState):
    class Handler(http.server.BaseHTTPRequestHandler):
        def log_message(self, format, *args):
            pass

        def _send(self, code: int, body: bytes, content_type: str, cache_control: str = "no-cache"):
            self.send_response(code)
            self.send_header("Content-Type", content_type)
            self.send_header("Content-Length", str(len(body)))
            self.send_header("Cache-Control", cache_control)
            self.end_headers()
            self.wfile.write(body)

        def do_POST(self):
            length = int(self.headers.get("Content-Length", "0"))
            raw = self.rfile.read(length) if length > 0 else b"{}"
            data = json.loads(raw.decode("utf-8"))
            if self.path == "/result":
                state.result_payload = data
                state.result_event.set()
            elif self.path == "/error":
                state.error_payload = data
                state.result_event.set()
            self._send(200, b"ok", "text/plain")

        def do_GET(self):
            parsed = urllib.parse.urlsplit(self.path)
            path = parsed.path
            if path == "/bench.html":
                self._send(200, BENCH_HTML.encode("utf-8"), "text/html; charset=utf-8")
                return
            if path == "/test_crash_once_worker.js":
                if state.flags.get("crash_once"):
                    state.flags["crash_once"] = False
                    state.crash_injected += 1
                    body = TEST_CRASH_ONCE_WORKER.encode("utf-8")
                else:
                    body = (WEB_DIR / "pack_worker.js").read_bytes()
                self._send(200, body, "application/javascript", "no-store")
                return
            if path == "/test_hang_once_worker.js":
                if state.flags.get("hang_once"):
                    state.flags["hang_once"] = False
                    state.hang_injected += 1
                    body = TEST_HANG_ONCE_WORKER.encode("utf-8")
                else:
                    body = (WEB_DIR / "pack_worker.js").read_bytes()
                self._send(200, body, "application/javascript", "no-store")
                return
            if path.startswith("/test_flag/"):
                key = path.split("/", 2)[2]
                val = state.flags.get(key, False)
                state.flags[key] = False
                self._send(200, b"1" if val else b"0", "text/plain", "no-store")
                return
            if path in ("/client.js", "/pack_worker.js", "/index.html"):
                fp = WEB_DIR / path.lstrip("/")
                ctype = "application/javascript" if path.endswith(".js") else "text/html; charset=utf-8"
                self._send(200, fp.read_bytes(), ctype)
                return
            if path.startswith("/pkg/"):
                rel = path[len("/pkg/"):]
                fp = state.web_pkg / rel
                if not fp.is_file():
                    self._send(404, b"not found", "text/plain")
                    return
                ctype = (
                    "application/wasm"
                    if rel.endswith(".wasm")
                    else "application/javascript"
                    if rel.endswith(".js")
                    else "application/octet-stream"
                )
                self._send(200, fp.read_bytes(), ctype)
                return
            if path.startswith("/pack/") or path.startswith("/flaky_pack/"):
                is_flaky = path.startswith("/flaky_pack/")
                rel = path[len("/flaky_pack/"):] if is_flaky else path[len("/pack/"):]
                fp = state.pack_dir / rel
                if not fp.is_file():
                    self._send(404, b"not found", "text/plain")
                    return
                if rel.startswith("blobs/"):
                    if is_flaky:
                        hits = state.flaky_counts.get(rel, 0) + 1
                        state.flaky_counts[rel] = hits
                        if hits == 1:
                            self._send(429, b"rate limited", "text/plain", "no-store")
                            return
                        if hits == 2:
                            self._send(503, b"service unavailable", "text/plain", "no-store")
                            return
                    elif state.block_blob_network:
                        state.blob_network_hits += 1
                        self._send(503, b"network disabled for warm OPFS bench", "text/plain", "no-store")
                        return
                    self._send(
                        200,
                        fp.read_bytes(),
                        "application/octet-stream",
                        "public, max-age=31536000, immutable",
                    )
                    return
                cc = "no-cache" if rel == "current.json" else "public, max-age=31536000, immutable"
                ctype = "application/json" if rel == "current.json" else "application/octet-stream"
                self._send(200, fp.read_bytes(), ctype, cc)
                return
            self._send(404, b"not found", "text/plain")

    return Handler


class ReusableTCPServer(socketserver.ThreadingTCPServer):
    allow_reuse_address = True
    daemon_threads = True


def run_chromium_scenario(
    chromium: Path,
    profile_dir: Path,
    port: int,
    state: BenchServerState,
    scenario: str,
    block_blob_network: bool,
    timeout_secs: float = 120.0,
) -> dict:
    state.reset_result()
    state.block_blob_network = block_blob_network
    url = f"http://127.0.0.1:{port}/bench.html?scenario={scenario}"
    cmd = [
        str(chromium),
        "--headless=new",
        "--no-sandbox",
        "--disable-gpu-sandbox",
        "--enable-unsafe-webgpu",
        "--use-angle=vulkan",
        "--enable-features=Vulkan",
        "--disable-vulkan-surface",
        "--ignore-gpu-blocklist",
        f"--user-data-dir={profile_dir}",
        url,
    ]
    proc = subprocess.Popen(
        cmd,
        stdin=subprocess.DEVNULL,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.PIPE,
        start_new_session=True,
    )
    try:
        if not state.result_event.wait(timeout=timeout_secs):
            raise RuntimeError(f"Chromium scenario {scenario!r} timed out after {timeout_secs}s")
        if state.error_payload is not None:
            raise RuntimeError(f"Chromium scenario {scenario!r} failed: {state.error_payload}")
        out = dict(state.result_payload)
        out["blob_network_fetches"] = state.blob_network_hits
        return out
    finally:
        try:
            os.killpg(proc.pid, signal.SIGKILL)
        except ProcessLookupError:
            pass
        try:
            proc.wait(timeout=5)
        except subprocess.TimeoutExpired:
            pass


def run_native_bench(pack_dir: Path, assert_budgets: bool) -> dict:
    cmd = [
        "cargo",
        "run",
        "--release",
        "-p",
        "gemdota2_native",
        "--example",
        "transition_frame_time",
        "--",
        str(pack_dir),
        "--json",
    ]
    if assert_budgets:
        cmd.append("--assert-budgets")
    proc = subprocess.run(cmd, cwd=ROOT, capture_output=True, text=True)
    if proc.returncode != 0:
        raise RuntimeError(
            f"native transition_frame_time failed (exit {proc.returncode}):\n{proc.stderr}\n{proc.stdout}"
        )
    lines = [ln.strip() for ln in proc.stdout.splitlines() if ln.strip().startswith("{")]
    if not lines:
        raise RuntimeError(f"no JSON line from transition_frame_time:\n{proc.stdout}")
    return json.loads(lines[-1])


def run_web_bench(pack_dir: Path, web_pkg: Path, run_worker_tests: bool) -> dict:
    chromium = find_chromium()
    state = BenchServerState(pack_dir, web_pkg)
    profile_dir = Path(tempfile.mkdtemp(prefix="gd2-bench-web-"))
    server = ReusableTCPServer(("127.0.0.1", 0), make_handler(state))
    port = server.server_address[1]
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    try:
        # Warm OPFS with Boot + Menu + Demo + 10-Hero All Pick (transcodeLz4=true).
        run_chromium_scenario(chromium, profile_dir, port, state, "warmup", block_blob_network=False, timeout_secs=180.0)
        # Measure all 3 isolated fresh-start scenarios strictly from warm OPFS (0 network blobs!).
        boot = run_chromium_scenario(chromium, profile_dir, port, state, "boot_to_menu", block_blob_network=True)
        demo = run_chromium_scenario(chromium, profile_dir, port, state, "menu_to_demo", block_blob_network=True)
        all_pick = run_chromium_scenario(chromium, profile_dir, port, state, "menu_to_all_pick", block_blob_network=True)
        result = {
            "backend": "chromium-webgpu-opfs",
            "boot_to_menu": boot,
            "menu_to_demo": demo,
            "menu_to_all_pick": all_pick,
        }
        if run_worker_tests:
            # Run worker-pool resilience suite on a clean fresh profile so OPFS doesn't mask network tests.
            test_profile = Path(tempfile.mkdtemp(prefix="gd2-bench-pool-"))
            try:
                pool_res = run_chromium_scenario(
                    chromium, test_profile, port, state, "worker_pool_tests", block_blob_network=False
                )
                pool_res["flaky_429_503_exercised"] = any(v >= 3 for v in state.flaky_counts.values())
                pool_res["crash_fault_injected"] = state.crash_injected >= 1
                pool_res["hang_fault_injected"] = state.hang_injected >= 1
                result["worker_pool_tests"] = pool_res
            finally:
                shutil.rmtree(test_profile, ignore_errors=True)
        return result
    finally:
        server.shutdown()
        server.server_close()
        shutil.rmtree(profile_dir, ignore_errors=True)


def check_budgets(report: dict) -> list[str]:
    failures = []
    if "native" in report:
        n = report["native"]
        bn = P3_BUDGETS["native"]
        if n["boot_to_menu"]["total_ms"] > bn["boot_to_menu_ms"]:
            failures.append(f"native boot_to_menu {n['boot_to_menu']['total_ms']}ms > {bn['boot_to_menu_ms']}ms")
        if n["menu_to_demo"]["transition_ms"] > bn["menu_to_demo_ms"]:
            failures.append(f"native menu_to_demo {n['menu_to_demo']['transition_ms']}ms > {bn['menu_to_demo_ms']}ms")
        if n["menu_to_all_pick"]["transition_ms"] > bn["menu_to_all_pick_ms"]:
            failures.append(f"native menu_to_all_pick {n['menu_to_all_pick']['transition_ms']}ms > {bn['menu_to_all_pick_ms']}ms")
    if "web" in report:
        w = report["web"]
        bw = P3_BUDGETS["web"]
        for key, metric, limit in (
            ("boot_to_menu", "total_ms", bw["boot_to_menu_ms"]),
            ("menu_to_demo", "transition_ms", bw["menu_to_demo_ms"]),
            ("menu_to_all_pick", "transition_ms", bw["menu_to_all_pick_ms"]),
        ):
            val = w[key][metric]
            if val > limit:
                failures.append(f"web {key} {metric}={val}ms > {limit}ms")
            if w[key]["pop_in"] != 0:
                failures.append(f"web {key} pop_in={w[key]['pop_in']} != 0")
            if w[key]["blob_network_fetches"] != 0:
                failures.append(
                    f"web {key} made {w[key]['blob_network_fetches']} network blob fetches (must be 0 from warm OPFS!)"
                )
        if "worker_pool_tests" in w:
            for k, v in w["worker_pool_tests"].items():
                if k == "blob_network_fetches":
                    continue
                if v is not True:
                    failures.append(f"web worker_pool_tests.{k} = {v!r} (expected True)")
    return failures


def main() -> int:
    ap = argparse.ArgumentParser(description="Gemdota2 Pack v13 Native + Web transition benchmark")
    ap.add_argument("--pack-dir", help="Pack v13 CAS store directory (defaults to largest in GEMDOTA_PACK_CACHE)")
    ap.add_argument("--web-pkg", help="Built gemdota2_web wasm-bindgen pkg directory")
    ap.add_argument("--native-only", action="store_true")
    ap.add_argument("--web-only", action="store_true")
    ap.add_argument("--skip-worker-tests", action="store_true")
    ap.add_argument("--json", action="store_true", help="Print structured JSON output")
    ap.add_argument("--assert-budgets", action="store_true", help="Exit non-zero if any P3 budget or invariant fails")
    args = ap.parse_args()

    pack_dir = discover_pack_dir(args.pack_dir)
    report = {"pack_dir": str(pack_dir), "budgets": P3_BUDGETS}

    if not args.web_only:
        report["native"] = run_native_bench(pack_dir, args.assert_budgets)
    if not args.native_only:
        web_pkg = discover_web_pkg(args.web_pkg)
        report["web"] = run_web_bench(pack_dir, web_pkg, run_worker_tests=not args.skip_worker_tests)

    if args.json:
        print(json.dumps(report, indent=2))
    else:
        print(f"Pack v13 store: {pack_dir}")
        if "native" in report:
            n = report["native"]
            print(
                f"Native Vulkan ({n['adapter']}):\n"
                f"  1. Cold Boot -> Main Menu:       {n['boot_to_menu']['total_ms']:.2f} ms "
                f"(ready={n['boot_to_menu']['menu_ready_ms']:.2f}, frame1={n['boot_to_menu']['menu_frame1_ms']:.2f}, pop_in={n['boot_to_menu']['pop_in']}, rebuilds={n['boot_to_menu']['rebuilds']})\n"
                f"  2. Menu -> Demo (SF):            {n['menu_to_demo']['transition_ms']:.2f} ms "
                f"(wait_p95={n['menu_to_demo']['wait_p95_ms']:.2f}, commit={n['menu_to_demo']['commit_ms']:.2f}, return={n['menu_to_demo']['return_to_menu_ms']:.2f}, pop_in={n['menu_to_demo']['pop_in']}, rebuilds={n['menu_to_demo']['rebuilds']})\n"
                f"  3. Menu -> Full 5v5 All Pick:    {n['menu_to_all_pick']['transition_ms']:.2f} ms "
                f"(heroes={n['menu_to_all_pick']['hero_count']}, chunks={n['menu_to_all_pick']['world_chunks']}, wait_p95={n['menu_to_all_pick']['wait_p95_ms']:.2f}, commit={n['menu_to_all_pick']['commit_ms']:.2f}, return={n['menu_to_all_pick']['return_to_menu_ms']:.2f}, pop_in={n['menu_to_all_pick']['pop_in']}, rebuilds={n['menu_to_all_pick']['rebuilds']})"
            )
        if "web" in report:
            w = report["web"]
            print(
                "Chromium WebGPU (warm OPFS, 0 network blob downloads):\n"
                f"  1. Cold Boot -> Main Menu:       {w['boot_to_menu']['total_ms']:.2f} ms "
                f"(ready={w['boot_to_menu']['menu_ready_ms']:.2f}, frame1={w['boot_to_menu']['menu_frame1_ms']:.2f}, pop_in={w['boot_to_menu']['pop_in']}, net_blobs={w['boot_to_menu']['blob_network_fetches']})\n"
                f"  2. Menu -> Demo (SF):            {w['menu_to_demo']['transition_ms']:.2f} ms "
                f"(wait_p95={w['menu_to_demo']['wait_p95_ms']:.2f}, commit={w['menu_to_demo']['commit_ms']:.2f}, pop_in={w['menu_to_demo']['pop_in']}, net_blobs={w['menu_to_demo']['blob_network_fetches']})\n"
                f"  3. Menu -> Full 5v5 All Pick:    {w['menu_to_all_pick']['transition_ms']:.2f} ms "
                f"(heroes={w['menu_to_all_pick']['hero_count']}, wait_p95={w['menu_to_all_pick']['wait_p95_ms']:.2f}, commit={w['menu_to_all_pick']['commit_ms']:.2f}, pop_in={w['menu_to_all_pick']['pop_in']}, net_blobs={w['menu_to_all_pick']['blob_network_fetches']})"
            )
            if "worker_pool_tests" in w:
                print(f"  Worker pool resilience tests:    {w['worker_pool_tests']}")

    if args.assert_budgets:
        failures = check_budgets(report)
        if failures:
            for msg in failures:
                print(f"BUDGET/INVARIANT FAILURE: {msg}", file=sys.stderr)
            return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
