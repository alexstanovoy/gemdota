#!/usr/bin/env python3
"""Committed reproducible transition benchmark & worker-pool verifier (Native Vulkan + Chromium WebGPU).

Measures 3 isolated fresh-start user scenarios against a warm local Pack v14 CAS store / warm OPFS
with zero network blob fetches during measured transitions, 0 pop-in, rebuilds == 1, and
residency_failures == 0 (including synchronous `launch_*` inside the budgeted transition window):
  1. boot_to_menu     — Cold Boot -> Main Menu
  2. menu_to_demo     — 1st cold transition from fresh Menu -> Hero Demo (Shadow Fiend)
  3. menu_to_all_pick — 1st cold transition from fresh Menu -> Full 5v5 10-Hero All Pick
                        on the full `dota` 1,027-chunk map (separate fresh subprocess on Native!)

Runs `--runs N` (default 3) samples per scenario on both backends and reports/budgets medians.

Also verifies 8 genuine browser Web Worker pool resilience paths in real headless Chromium:
  1. `same_origin_guard` — real imported `resolveSameOriginUrl` rejects cross-origin/protocol-relative/JS/data URLs and accepts `/pack`
  2. `http_429_503_transient_retry` — HTTP 429 -> 503 -> 200 retry with server hit proof & `blocking_pending == 0 && missing == 0`
  3. `opfs_gc_sweeps_stale` — requires OPFS supported & verifies stale blob deleted
  4. `worker_crash_respawn_recovered` — injected worker `onerror` -> respawn & full readiness
  5. `worker_watchdog_recovered` — injected hung worker -> watchdog terminate, respawn & full readiness
  6. `respawn_storm_capped_and_surfaces_error` — 404 broken worker caps at 3 failures/slot & surfaces fatal error
  7. `slow_stream_heartbeats_and_idle_stall_recovered` — idle stall aborts/retries AND slow chunked stream > watchdogMs succeeds via progress heartbeats
  8. `in_flight_cancel_aborts_and_retargets` — real in-flight `AbortController` cancel observed on server & clean retarget

Usage:
  heavy.py --bench -- python3 tools/bench_transitions.py --runs 3 --assert-budgets [--json]
"""

import argparse
import http.server
import json
import math
import os
from pathlib import Path
import shutil
import signal
import socketserver
import statistics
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

# Pinned loaded-host smoke ceilings on full 128-hero Pack v14 (includes synchronous
# `launch_*` and isolated fresh-process Native Scenario 3). Sized as loaded-host smoke ceilings
# to absorb shared-host CPU/GPU contention while catching major regressions (Web ceilings sit
# ~35%..59% above warm-OPFS medians; Native keeps all 3 primary transitions strictly < 1,000 ms):
# - Native Vulkan (all 3 primary transitions strictly < 1,000 ms, plus steady-frame latency cap;
#   `boot_to_menu` includes upfront precompilation of all render & compute shader pipelines,
#   eliminating post-boot compiles so `menu_to_demo` and `menu_to_all_pick` carry tighter caps):
#     boot_to_menu 360 ms, menu_to_demo 550 ms, menu_to_all_pick 800 ms, steady_max 50 ms.
# - Chromium WebGPU (warm OPFS, 0 network blob fetches; absorbs Chromium Dawn `attach_canvas`
#   GPU-contention variance while also gating `boot_app_ms` <= 650 ms):
#     boot_to_menu 1,250 ms (app_boot 650 ms), menu_to_demo 950 ms, menu_to_all_pick 1,600 ms.
# - Moved-cost UX ceilings (enforced on BOTH Native and Web):
#     settings_open_ms <= 100 ms (with first_settings_open_pending_images == 0),
#     first_shop_open_ms <= 50 ms Native / <= 80 ms Web (with shop_open == true),
#     pipeline_compiles_after_boot == 0, in_match_pipeline_compiles == 0, return_to_menu_ms <= 150 ms.
# - Display-rate ceiling (both): each loading-screen frame that compiles shaders takes at least one
#   refresh of a real display. All of them together may take at most 100 ms (6 frames) at 60 Hz.
#   The native time cannot show this.
BUDGETS = {
    "native": {
        "boot_to_menu_ms": 360.0,
        "precompile_floor_60hz_ms": 100.0,
        "menu_to_demo_ms": 550.0,
        "menu_to_all_pick_ms": 800.0,
        "steady_max_ms": 50.0,
        "settings_open_ms": 100.0,
        "first_shop_open_ms": 50.0,
        "return_to_menu_ms": 150.0,
    },
    "web": {
        "boot_to_menu_ms": 1250.0,
        "precompile_floor_60hz_ms": 100.0,
        "boot_app_ms": 650.0,
        "menu_to_demo_ms": 950.0,
        "menu_to_all_pick_ms": 1600.0,
        "settings_open_ms": 100.0,
        "first_shop_open_ms": 80.0,
    },
}


def target_dir() -> Path:
    env_dir = os.environ.get("CARGO_TARGET_DIR")
    if env_dir:
        return Path(env_dir)
    if Path("/build/target").is_dir():
        return Path("/build/target")
    return ROOT / "target"


def _cooker_binary_is_fresh(bin_path: Path, bin_mtime: float) -> bool:
    """Use Cargo's compiler-emitted `.d` dep-info file as the single source of truth for freshness."""
    dep_file = bin_path.with_suffix(".d")
    if not dep_file.is_file():
        return False
    for meta in (ROOT / "Cargo.toml", ROOT / "Cargo.lock"):
        if meta.is_file() and meta.stat().st_mtime > bin_mtime:
            return False
    raw = dep_file.read_text(encoding="utf-8", errors="replace")
    # Parse Makefile dep-info line(s): `<target>: <dep1> <dep2> ...` (handling `\ ` escapes).
    for line in raw.splitlines():
        if ":" not in line:
            continue
        _, rhs = line.split(":", 1)
        token: list[str] = []
        escaped = False
        deps: list[str] = []
        for ch in rhs:
            if escaped:
                token.append(ch)
                escaped = False
            elif ch == "\\":
                escaped = True
            elif ch.isspace():
                if token:
                    deps.append("".join(token))
                    token.clear()
            else:
                token.append(ch)
        if token:
            deps.append("".join(token))
        for dep in deps:
            p = Path(dep)
            if not p.is_absolute():
                p = ROOT / p
            if not p.is_file() or p.stat().st_mtime > bin_mtime:
                return False
    return True


def expected_schema_shape() -> str:
    """Query the live compiled Pack SCHEMA_SHAPE directly from `gemdota2_cooker abi --shape`."""
    candidates = [
        (p.stat().st_mtime, p)
        for profile in ("release", "test-release", "debug")
        for p in (target_dir() / profile / "gemdota2_cooker",)
        if p.is_file()
    ]
    candidates.sort(reverse=True)
    for mtime, bin_path in candidates:
        if _cooker_binary_is_fresh(bin_path, mtime):
            out = subprocess.check_output(
                [str(bin_path), "abi", "--shape"], cwd=ROOT, text=True
            ).strip()
            if len(out) == 64 and all(c in "0123456789abcdef" for c in out):
                return out
    out = subprocess.check_output(
        [
            "cargo",
            "run",
            "--locked",
            "--profile",
            "test-release",
            "-q",
            "-p",
            "gemdota2_cooker",
            "--bin",
            "gemdota2_cooker",
            "--",
            "abi",
            "--shape",
        ],
        cwd=ROOT,
        text=True,
    ).strip()
    if len(out) != 64 or not all(c in "0123456789abcdef" for c in out):
        raise SystemExit(f"unexpected output from `gemdota2_cooker abi --shape`: {out!r}")
    return out


def discover_pack_dir(explicit: str | None) -> Path:
    if explicit:
        p = Path(explicit)
        if not (p / "current.json").is_file():
            raise SystemExit(f"not a Pack store (missing current.json): {p}")
        return p
    env_probe = os.environ.get("GEMDOTA_PROBE_PACK")
    if env_probe and (Path(env_probe) / "current.json").is_file():
        return Path(env_probe)
    cache = os.environ.get("GEMDOTA_PACK_CACHE")
    if not cache:
        raise SystemExit("pass --pack-dir or set GEMDOTA_PACK_CACHE")
    want_shape = expected_schema_shape()
    best = None
    for parent in (Path(cache) / "v14-g45", Path(cache) / "v13-g45", Path(cache)):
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
            if not isinstance(meta.get("format"), int) or not isinstance(meta.get("schema"), int):
                continue
            if meta.get("shape") != want_shape:
                continue
            blobs = child / "blobs"
            if not blobs.is_dir():
                continue
            total = sum(f.stat().st_size for f in blobs.iterdir() if f.is_file())
            mtime = cur.stat().st_mtime
            # Prefer full 128-hero G45 stores (`v14-g45` / >= 900 MB) over smaller scoped E2E packs.
            key = (parent.name == "v14-g45", total >= 900_000_000, mtime, total)
            if best is None or key > best[0]:
                best = (key, child)
    if best is None:
        raise SystemExit(
            f"no ABI-compatible Pack store found under {cache} (expected shape={want_shape})"
        )
    return best[1]


def discover_web_pkg(explicit: str | None) -> Path:
    if explicit:
        p = Path(explicit)
        if (p / "gemdota2_web.js").is_file():
            return p
        raise SystemExit(f"web pkg missing gemdota2_web.js: {p}")
    candidates = [
        target_dir() / "web-pkg",
        target_dir() / "web-pkg-capture",
        Path("/build/target/web-pkg"),
        Path("/build/target/web-pkg-capture"),
        ROOT / "target" / "web-pkg",
        WEB_DIR / "pkg",
    ]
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
import {{ loadWebPack, resolveSameOriginUrl, toMicros }} from "/client.js";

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

function shadersCompiled(client) {{
    return JSON.parse(client.pack_status()).shaders_compiled;
}}

// The real page presents on every display frame while the pack loads, and shaders already compile
// there. Resolves to the loader and the number of frames that compiled some.
async function loadPackLikeThePage(client, simMsRef, options) {{
    let loading = true;
    let slices = 0;
    let compiled = shadersCompiled(client);
    const frame = () => {{
        if (!loading) return;
        simMsRef.ms += 16;
        client.present(toMicros(simMsRef.ms));
        const compiledNow = shadersCompiled(client);
        if (compiledNow > compiled) slices += 1;
        compiled = compiledNow;
        requestAnimationFrame(frame);
    }};
    requestAnimationFrame(frame);
    try {{
        const loader = await loadWebPack(client, "/pack", null, 4, options);
        return {{ loader, slices }};
    }} finally {{
        loading = false;
    }}
}}

// Resolves to the duration of every frame that compiled shaders.
async function waitForReadyMenu(client, loader, simMsRef) {{
    const precompileMs = [];
    let compiled = shadersCompiled(client);
    for (let i = 0; i < 2400; i++) {{
        if (client.is_screen_ready()) return precompileMs;
        const pending = loader.pumpNeeded(true);
        if (pending) await pending;
        simMsRef.ms += 16;
        client.hydrate_pack(toMicros(simMsRef.ms));
        const frameStart = performance.now();
        client.present(toMicros(simMsRef.ms));
        const frameMs = performance.now() - frameStart;
        const compiledNow = shadersCompiled(client);
        if (compiledNow > compiled) {{
            precompileMs.push(frameMs);
            compiled = compiledNow;
        }}
        if (!client.is_screen_ready()) {{
            // The page presents once per display frame.
            await new Promise(requestAnimationFrame);
        }}
    }}
    throw new Error(`waitForReadyMenu timed out (status=${{client.pack_status()}})`);
}}

function isCleanlyReady(client, st) {{
    return (
        client.is_screen_ready() &&
        st.ready > 0 &&
        st.blocking_pending === 0 &&
        st.missing === 0 &&
        st.boot_error === null &&
        st.error === null
    );
}}

async function waitCleanReady(client, loader, maxIters = 1000) {{
    const sim = {{ ms: 0 }};
    for (let i = 0; i < maxIters; i++) {{
        const pending = loader.pumpNeeded(false);
        if (pending) await pending;
        sim.ms += 16;
        client.hydrate_pack(toMicros(sim.ms));
        const st = JSON.parse(client.pack_status());
        if (isCleanlyReady(client, st)) return st;
        await new Promise(r => setTimeout(r, 5));
    }}
    return JSON.parse(client.pack_status());
}}

async function stepFramesUntilPlaying(client, loader, simMsRef, tStart, launchMs, compilesBeforeLaunch = 0) {{
    const waitingMs = [];
    const steadyMs = [];
    let commitMs = 0;
    let transitionMs = 0;
    let popIn = 0;
    let committed = false;
    let compilesAtCommit = 0;
    for (let i = 0; i < 1600; i++) {{
        const fStart = performance.now();
        loader.pumpNeeded(false);
        simMsRef.ms += 16;
        client.hydrate_pack(toMicros(simMsRef.ms));
        client.present(toMicros(simMsRef.ms));
        const dt = performance.now() - fStart;
        const nowPlaying = client.phase() === "Playing";
        if (nowPlaying && !client.is_screen_ready()) {{
            popIn++;
        }}
        if (!committed && nowPlaying) {{
            commitMs = dt;
            transitionMs = performance.now() - tStart;
            compilesAtCommit = JSON.parse(client.pack_status()).pipeline_compiles;
            committed = true;
        }} else if (!committed) {{
            waitingMs.push(dt);
            await new Promise(r => setTimeout(r, 1));
        }} else {{
            steadyMs.push(dt);
            if (steadyMs.length >= 8) {{
                const shopStart = performance.now();
                simMsRef.ms += 16;
                client.key_event(toMicros(simMsRef.ms), "F4", 0, true);
                simMsRef.ms += 16;
                client.present(toMicros(simMsRef.ms));
                const firstShopOpenMs = performance.now() - shopStart;
                const status = JSON.parse(client.pack_status());
                const inMatchPipelineCompiles = Math.max(
                    0,
                    status.pipeline_compiles - compilesAtCommit,
                );
                const pipelineCompilesAfterBoot = Math.max(
                    0,
                    status.pipeline_compiles - compilesBeforeLaunch,
                );
                return {{
                    committed,
                    launch_ms: Number(launchMs.toFixed(2)),
                    transition_ms: Number(transitionMs.toFixed(2)),
                    wait_frames: waitingMs.length,
                    wait_p50_ms: Number(pct(waitingMs, 50).toFixed(2)),
                    wait_p95_ms: Number(pct(waitingMs, 95).toFixed(2)),
                    wait_max_ms: Number(pct(waitingMs, 100).toFixed(2)),
                    commit_ms: Number(commitMs.toFixed(2)),
                    steady_max_ms: Number(pct(steadyMs, 100).toFixed(2)),
                    first_shop_open_ms: Number(firstShopOpenMs.toFixed(2)),
                    shop_open: Boolean(status.shop_open),
                    pipeline_compiles_after_boot: pipelineCompilesAfterBoot,
                    in_match_pipeline_compiles: inMatchPipelineCompiles,
                    pop_in: popIn,
                    rebuilds: status.rebuilds,
                    residency_failures: status.residency_failures,
                    status,
                }};
            }}
        }}
    }}
    throw new Error(`scenario ${{scenario}} never committed to Phase::Playing (status=${{client.pack_status()}})`);
}}

async function initSharedWasm() {{
    let mod;
    try {{
        mod = await WebAssembly.compileStreaming(fetch("/pkg/gemdota2_web_bg.wasm"));
    }} catch {{
        const resp = await fetch("/pkg/gemdota2_web_bg.wasm");
        if (!resp.ok) throw new Error(`WASM HTTP ${{resp.status}}`);
        mod = await WebAssembly.compile(await resp.arrayBuffer());
    }}
    await init({{ module_or_path: mod }});
    return mod;
}}

async function runWarmup() {{
    const wasmModule = await initSharedWasm();
    const sim = {{ ms: 0 }};
    const client = WebClient.open_menu(0n);
    await client.attach_canvas(canvas);
    client.resize(1280, 720);
    const loader = await loadWebPack(client, "/pack", null, 4, {{ transcodeLz4: true, wasmModule }});
    await waitForReadyMenu(client, loader, sim);
    sim.ms += 16;
    client.present(toMicros(sim.ms));

    // Warm Demo (Shadow Fiend) blobs + prefetch buckets into OPFS.
    const tDemo = performance.now();
    sim.ms += 16;
    client.launch_demo("nevermore", toMicros(sim.ms));
    await stepFramesUntilPlaying(client, loader, sim, tDemo, performance.now() - tDemo);
    await loader.drainAll();
    await loader.flushOpfs();
    loader.close();

    // Warm Full 5v5 10-Hero All Pick blobs + prefetch buckets into OPFS on a fresh client.
    const sim2 = {{ ms: 0 }};
    const client2 = WebClient.open_menu(0n);
    await client2.attach_canvas(canvas);
    client2.resize(1280, 720);
    const loader2 = await loadWebPack(client2, "/pack", null, 4, {{ transcodeLz4: true, wasmModule }});
    await waitForReadyMenu(client2, loader2, sim2);
    const tAp = performance.now();
    sim2.ms += 16;
    client2.launch_practice(ALL_PICK_HEROES, toMicros(sim2.ms));
    await stepFramesUntilPlaying(client2, loader2, sim2, tAp, performance.now() - tAp);
    await loader2.drainAll();
    await loader2.flushOpfs();
    loader2.close();
    return {{ ok: true, warmed: true }};
}}

async function runBootToMenu() {{
    const t0 = performance.now();
    const currentPromise = fetch("/pack/current.json", {{ cache: "no-cache" }}).then(r => {{
        if (!r.ok) throw new Error(`current.json HTTP ${{r.status}}`);
        return r.text();
    }});
    const wasmModule = await initSharedWasm();
    const wasmMs = performance.now() - t0;
    const sim = {{ ms: 0 }};
    const client = WebClient.open_menu(0n);
    const tAttach = performance.now();
    await client.attach_canvas(canvas);
    const attachMs = performance.now() - tAttach;
    client.resize(1280, 720);
    const tMount = performance.now();
    const {{ loader, slices }} = await loadPackLikeThePage(client, sim, {{
        transcodeLz4: true,
        wasmModule,
        prefetchedCurrent: currentPromise,
    }});
    const mountMs = performance.now() - tMount;
    const tWait = performance.now();
    const precompileMs = await waitForReadyMenu(client, loader, sim);
    const waitMs = performance.now() - tWait;
    const readyMs = performance.now() - t0;
    const f0 = performance.now();
    sim.ms += 16;
    const presented = client.present(toMicros(sim.ms));
    const frame1Ms = performance.now() - f0;
    const totalMs = performance.now() - t0;
    let popIn = (presented && client.is_screen_ready()) ? 0 : 1;
    // Verify post-boot steady Menu frames remain free of pop-in and let background Settings
    // prefetch + single-path hidden pre-mount settle before measuring first Settings open.
    for (let i = 0; i < 4; i++) {{
        loader.pumpNeeded(false);
        sim.ms += 16;
        client.hydrate_pack(toMicros(sim.ms));
        const ok = client.present(toMicros(sim.ms));
        if (!ok || !client.is_screen_ready()) popIn++;
    }}
    for (let i = 0; i < 200; i++) {{
        const st = JSON.parse(client.pack_status());
        if (st.settings_pending_images === 0 && client.is_screen_ready()) break;
        const pending = loader.pumpNeeded(false);
        if (pending) await pending;
        sim.ms += 16;
        client.hydrate_pack(toMicros(sim.ms));
        client.present(toMicros(sim.ms));
        await new Promise(r => setTimeout(r, 2));
    }}
    // Click the stock top-left DOTASettingsButton on the 1280x720 Dashboard via real pointer
    // input (zero extra wasm exports), then present and verify settings_open && 0 pending images.
    const setOpenStart = performance.now();
    sim.ms += 16;
    client.pointer_event(toMicros(sim.ms), 0, 44, 24, false);
    client.pointer_event(toMicros(sim.ms), 1, 44, 24, false);
    client.pointer_event(toMicros(sim.ms), 2, 44, 24, false);
    sim.ms += 16;
    client.present(toMicros(sim.ms));
    const settingsOpenMs = performance.now() - setOpenStart;
    const status = JSON.parse(client.pack_status());
    const settingsOpen = Boolean(status.settings_open);
    const settingsPendingImages = status.settings_pending_images;
    sim.ms += 16;
    client.key_event(toMicros(sim.ms), "Escape", 0, true);
    sim.ms += 16;
    client.present(toMicros(sim.ms));
    loader.close();
    const appBootMs = wasmMs + mountMs + waitMs + frame1Ms;
    return {{
        wasm_ms: Number(wasmMs.toFixed(2)),
        attach_ms: Number(attachMs.toFixed(2)),
        mount_ms: Number(mountMs.toFixed(2)),
        wait_ms: Number(waitMs.toFixed(2)),
        app_boot_ms: Number(appBootMs.toFixed(2)),
        menu_ready_ms: Number(readyMs.toFixed(2)),
        menu_frame1_ms: Number(frame1Ms.toFixed(2)),
        total_ms: Number(totalMs.toFixed(2)),
        settings_open_ms: Number(settingsOpenMs.toFixed(2)),
        settings_open: settingsOpen,
        settings_pending_images: settingsPendingImages,
        pipeline_compiles_at_boot: status.pipeline_compiles,
        shaders_compiled: status.shaders_compiled,
        shaders_total: status.shaders_total,
        precompile_slices_while_loading: slices,
        precompile_frames: precompileMs.length,
        precompile_frame_p50_ms: Number(pct(precompileMs, 50).toFixed(2)),
        present_mode: status.present_mode,
        pop_in: popIn,
        rebuilds: status.rebuilds,
        residency_failures: status.residency_failures,
        status,
    }};
}}

async function runTransition(kind) {{
    const wasmModule = await initSharedWasm();
    const sim = {{ ms: 0 }};
    const client = WebClient.open_menu(0n);
    await client.attach_canvas(canvas);
    client.resize(1280, 720);
    const {{ loader }} = await loadPackLikeThePage(client, sim, {{ transcodeLz4: true, wasmModule }});
    await waitForReadyMenu(client, loader, sim);
    for (let i = 0; i < 2; i++) {{
        sim.ms += 16;
        client.present(toMicros(sim.ms));
    }}
    // Include synchronous launch_* inside the measured & budgeted transition window.
    const compilesBeforeLaunch = JSON.parse(client.pack_status()).pipeline_compiles;
    const tStart = performance.now();
    sim.ms += 16;
    if (kind === "demo") {{
        client.launch_demo("nevermore", toMicros(sim.ms));
    }} else {{
        client.launch_practice(ALL_PICK_HEROES, toMicros(sim.ms));
    }}
    const launchMs = performance.now() - tStart;
    const res = await stepFramesUntilPlaying(client, loader, sim, tStart, launchMs, compilesBeforeLaunch);
    loader.close();
    return {{ ...res, hero_count: kind === "demo" ? 1 : 10 }};
}}

async function runWorkerPoolTests() {{
    await init();
    const results = {{}};

    // 1. Exercise the REAL exported `resolveSameOriginUrl` from `/client.js`.
    const badUrls = [
        "//evil.example/pack",
        "\\\\evil.example/pack",
        "https://evil.example/pack",
        "javascript:alert(1)",
        "data:text/html,x",
    ];
    let allBadRejected = true;
    for (const bad of badUrls) {{
        let threw = false;
        try {{
            resolveSameOriginUrl(bad, "pack", window.location.href);
        }} catch {{
            threw = true;
        }}
        if (!threw) allBadRejected = false;
    }}
    let goodAccepted = false;
    try {{
        const resolved = resolveSameOriginUrl("/pack", "pack", window.location.href);
        goodAccepted = resolved === `${{window.location.origin}}/pack`;
    }} catch {{
        goodAccepted = false;
    }}
    results.same_origin_guard = allBadRejected && goodAccepted;

    // 2. HTTP 429 -> 503 -> 200 transient retry on real pack_worker.js (clean OPFS).
    const clientRetry = WebClient.open_menu(0n);
    const retryLoader = await loadWebPack(clientRetry, "/flaky_pack", null, 2, {{
        transcodeLz4: false,
    }});
    const retryStatus = await waitCleanReady(clientRetry, retryLoader);
    retryLoader.close();
    results.http_429_503_transient_retry = isCleanlyReady(clientRetry, retryStatus);

    // 3. OPFS GC MUST be supported AND delete planted stale unreferenced blob.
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
    const gcStatus = await waitCleanReady(clientGc, gcLoader);
    if (opfsSupported) {{
        for (let attempt = 0; attempt < 60; attempt++) {{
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
    results.opfs_gc_sweeps_stale = opfsSupported && staleDeletedByGc && isCleanlyReady(clientGc, gcStatus);

    // 4. Worker crash (`onerror`) respawns replacement worker & reaches full readiness.
    const clientCrash = WebClient.open_menu(0n);
    const crashLoader = await loadWebPack(clientCrash, "/pack", null, 1, {{
        workerUrl: new URL("/test_crash_once_worker.js", window.location.href),
        transcodeLz4: false,
    }});
    const crashStatus = await waitCleanReady(clientCrash, crashLoader);
    crashLoader.close();
    results.worker_crash_respawn_recovered = isCleanlyReady(clientCrash, crashStatus);

    // 5. Hung worker triggers per-job watchdog, terminates, respawns, retries & reaches full readiness.
    const clientWd = WebClient.open_menu(0n);
    const wdLoader = await loadWebPack(clientWd, "/pack", null, 1, {{
        workerUrl: new URL("/test_hang_once_worker.js", window.location.href),
        jobWatchdogMs: 1500,
        transcodeLz4: false,
    }});
    const wdStatus = await waitCleanReady(clientWd, wdLoader);
    wdLoader.close();
    results.worker_watchdog_recovered = isCleanlyReady(clientWd, wdStatus);

    // 6. Broken 404 worker caps respawns at 3 consecutive failures/slot & surfaces fatal error.
    let fatalPoolMsg = null;
    const clientDead = WebClient.open_menu(0n);
    const deadLoader = await loadWebPack(clientDead, "/pack", null, 2, {{
        workerUrl: new URL("/broken_404_worker.js", window.location.href),
        transcodeLz4: false,
        onFatalError: msg => {{ fatalPoolMsg = msg; }},
    }});
    for (let i = 0; i < 60 && fatalPoolMsg === null; i++) {{
        await new Promise(r => setTimeout(r, 50));
    }}
    const deadStatus = JSON.parse(clientDead.pack_status());
    deadLoader.close();
    results.respawn_storm_capped_and_surfaces_error =
        typeof fatalPoolMsg === "string" &&
        fatalPoolMsg.includes("3 consecutive failures") &&
        deadStatus.boot_error !== null;

    // 7. Clear OPFS blobs, then fetch via `/stream_pack` where attempt 1 stalls > idleTimeoutMs
    //    (abort + retry) and attempt 2 streams slowly over ~1.5s > jobWatchdogMs=1000ms (kept alive by heartbeats!).
    try {{
        const root = await navigator.storage.getDirectory();
        const gd2 = await root.getDirectoryHandle("gd2");
        await gd2.removeEntry("blobs", {{ recursive: true }});
    }} catch {{}}
    const clientStream = WebClient.open_menu(0n);
    const streamLoader = await loadWebPack(clientStream, "/stream_pack", null, 2, {{
        jobWatchdogMs: 1000,
        idleTimeoutMs: 600,
        transcodeLz4: false,
    }});
    const streamStatus = await waitCleanReady(clientStream, streamLoader, 1500);
    streamLoader.close();
    results.slow_stream_heartbeats_and_idle_stall_recovered = isCleanlyReady(clientStream, streamStatus);

    // 8. Real in-flight `AbortController` cancel & clean retarget.
    //    First warm shared Demo buckets via `lina`, then arm server hold on `/cancel_pack`,
    //    launch `nevermore` (holds ONLY hero_nevermore in-flight), verify server sees active GET,
    //    retarget to `axe` -> worker aborts `nevermore` fetch via AbortController & `axe` commits cleanly!
    try {{
        const root = await navigator.storage.getDirectory();
        const gd2 = await root.getDirectoryHandle("gd2");
        await gd2.removeEntry("blobs", {{ recursive: true }});
    }} catch {{}}
    const simC = {{ ms: 0 }};
    const clientCancel = WebClient.open_menu(0n);
    await clientCancel.attach_canvas(canvas);
    clientCancel.resize(1280, 720);
    const cancelLoader = await loadWebPack(clientCancel, "/cancel_pack", null, 4, {{
        transcodeLz4: false,
    }});
    await waitForReadyMenu(clientCancel, cancelLoader, simC);
    simC.ms += 16;
    clientCancel.launch_demo("lina", toMicros(simC.ms));
    const tLina = performance.now();
    await stepFramesUntilPlaying(clientCancel, cancelLoader, simC, tLina, 0);
    await cancelLoader.drainAll();
    // Return cleanly to Offline while keeping shared Demo buckets resident in Assets,
    // so launching `nevermore` requests ONLY `hero_nevermore`!
    simC.ms += 16;
    clientCancel.disconnect(toMicros(simC.ms));

    // Arm hold on next blob fetch, then request `nevermore` (which only needs hero_nevermore).
    await fetch("/cancel_arm", {{ method: "POST" }});
    simC.ms += 16;
    clientCancel.launch_demo("nevermore", toMicros(simC.ms));
    cancelLoader.pumpNeeded(false);
    let sawInFlight = false;
    for (let i = 0; i < 100; i++) {{
        const r = await (await fetch("/cancel_status")).json();
        if (r.held_active >= 1) {{
            sawInFlight = true;
            break;
        }}
        await new Promise(r2 => setTimeout(r2, 20));
    }}
    // Disarm future fetches (existing held fetch stays dripping until AbortController kills it!),
    // then retarget immediately to `axe` and drive to Phase::Playing.
    await fetch("/cancel_retarget", {{ method: "POST" }});
    simC.ms += 16;
    const tAxe = performance.now();
    clientCancel.launch_demo("axe", toMicros(simC.ms));
    cancelLoader.pumpNeeded(false);
    const axeRes = await stepFramesUntilPlaying(clientCancel, cancelLoader, simC, tAxe, performance.now() - tAxe);
    // Give server thread a brief tick to observe TCP reset from AbortController.
    let cancelAborts = 0;
    for (let i = 0; i < 40; i++) {{
        const r = await (await fetch("/cancel_status")).json();
        cancelAborts = r.aborts;
        if (cancelAborts >= 1) break;
        await new Promise(r2 => setTimeout(r2, 25));
    }}
    cancelLoader.close();
    results.in_flight_cancel_aborts_and_retargets =
        sawInFlight &&
        cancelAborts >= 1 &&
        axeRes.committed &&
        axeRes.pop_in === 0 &&
        isCleanlyReady(clientCancel, axeRes.status);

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

TEST_CRASH_ONCE_WORKER = """
self.addEventListener("message", ev => {
    if (ev.data && typeof ev.data.job_id === "number") {
        setTimeout(() => { throw new Error("simulated worker crash"); }, 10);
    }
});
"""

TEST_HANG_ONCE_WORKER = """
self.addEventListener("message", () => {
    // Deliberately ignore job so client.js watchdog terminates & respawns this slot.
});
"""


class BenchServerState:
    def __init__(self, pack_dir: Path, web_pkg: Path):
        self.pack_dir = pack_dir
        self.web_pkg = web_pkg
        self.lock = threading.Lock()
        self.block_blob_network = False
        self.blob_network_hits = 0
        self.flaky_counts = {}
        self.stream_counts = {}
        self.stream_stall_aborted = 0
        self.stream_slow_completed = 0
        self.broken_worker_hits = 0
        self.cancel_hold_new = False
        self.cancel_held_active = 0
        self.cancel_aborts_observed = 0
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
            if self.path == "/cancel_arm":
                with state.lock:
                    state.cancel_hold_new = True
                self._send(200, b"ok", "text/plain", "no-store")
                return
            if self.path == "/cancel_retarget":
                with state.lock:
                    state.cancel_hold_new = False
                self._send(200, b"ok", "text/plain", "no-store")
                return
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
            if path == "/cancel_status":
                with state.lock:
                    payload = json.dumps({
                        "held_active": state.cancel_held_active,
                        "aborts": state.cancel_aborts_observed,
                    }).encode("utf-8")
                self._send(200, payload, "application/json", "no-store")
                return
            if path == "/broken_404_worker.js":
                with state.lock:
                    state.broken_worker_hits += 1
                self._send(404, b"missing worker script", "text/plain", "no-store")
                return
            if path == "/test_crash_once_worker.js":
                with state.lock:
                    inject = state.flags.get("crash_once", False)
                    if inject:
                        state.flags["crash_once"] = False
                        state.crash_injected += 1
                body = TEST_CRASH_ONCE_WORKER.encode("utf-8") if inject else (WEB_DIR / "pack_worker.js").read_bytes()
                self._send(200, body, "application/javascript", "no-store")
                return
            if path == "/test_hang_once_worker.js":
                with state.lock:
                    inject = state.flags.get("hang_once", False)
                    if inject:
                        state.flags["hang_once"] = False
                        state.hang_injected += 1
                body = TEST_HANG_ONCE_WORKER.encode("utf-8") if inject else (WEB_DIR / "pack_worker.js").read_bytes()
                self._send(200, body, "application/javascript", "no-store")
                return
            if path in ("/client.js", "/pack_worker.js", "/index.html", "/audio/device.js", "/audio/worklet.js"):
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
            for prefix in ("/pack/", "/flaky_pack/", "/stream_pack/", "/cancel_pack/"):
                if path.startswith(prefix):
                    rel = path[len(prefix):]
                    fp = state.pack_dir / rel
                    if not fp.is_file():
                        self._send(404, b"not found", "text/plain")
                        return
                    if rel.startswith("blobs/"):
                        self._serve_blob(prefix, rel, fp)
                        return
                    cc = "no-cache" if rel == "current.json" else "public, max-age=31536000, immutable"
                    ctype = "application/json" if rel == "current.json" else "application/octet-stream"
                    self._send(200, fp.read_bytes(), ctype, cc)
                    return
            self._send(404, b"not found", "text/plain")

        def _serve_blob(self, prefix: str, rel: str, fp: Path):
            data = fp.read_bytes()
            if prefix == "/flaky_pack/":
                with state.lock:
                    hits = state.flaky_counts.get(rel, 0) + 1
                    state.flaky_counts[rel] = hits
                if hits == 1:
                    self._send(429, b"rate limited", "text/plain", "no-store")
                    return
                if hits == 2:
                    self._send(503, b"service unavailable", "text/plain", "no-store")
                    return
                self._send(200, data, "application/octet-stream", "no-store")
                return

            if prefix == "/stream_pack/" and len(data) >= (1 << 20):
                with state.lock:
                    hits = state.stream_counts.get(rel, 0) + 1
                    state.stream_counts[rel] = hits
                self.send_response(200)
                self.send_header("Content-Type", "application/octet-stream")
                self.send_header("Content-Length", str(len(data)))
                self.send_header("Cache-Control", "no-store")
                self.end_headers()
                if hits == 1:
                    # Attempt 1: send first 1 KiB then stall > idleTimeoutMs (600ms) so worker aborts & retries.
                    try:
                        self.wfile.write(data[:1024])
                        self.wfile.flush()
                        time.sleep(0.85)
                        # On localhost TCP, a first write after peer close triggers RST and a second
                        # write 50ms later reliably raises BrokenPipeError/ConnectionResetError.
                        off = 1024
                        for _ in range(12):
                            self.wfile.write(data[off : off + 64])
                            self.wfile.flush()
                            off += 64
                            time.sleep(0.05)
                    except (BrokenPipeError, ConnectionResetError, OSError):
                        with state.lock:
                            state.stream_stall_aborted += 1
                    return
                # Attempt 2: stream 6 chunks spaced 250ms apart (~1.5s > jobWatchdogMs=1000ms)
                # so worker progress heartbeats prove they re-arm the watchdog!
                chunks = 6
                chunk_size = max(1, (len(data) + chunks - 1) // chunks)
                try:
                    for off in range(0, len(data), chunk_size):
                        if off > 0:
                            time.sleep(0.25)
                        self.wfile.write(data[off : off + chunk_size])
                        self.wfile.flush()
                    with state.lock:
                        state.stream_slow_completed += 1
                except (BrokenPipeError, ConnectionResetError, OSError):
                    pass
                return

            if prefix == "/cancel_pack/":
                with state.lock:
                    should_hold = state.cancel_hold_new
                    if should_hold:
                        state.cancel_held_active += 1
                if should_hold:
                    self.send_response(200)
                    self.send_header("Content-Type", "application/octet-stream")
                    self.send_header("Content-Length", str(len(data)))
                    self.send_header("Cache-Control", "no-store")
                    self.end_headers()
                    aborted = False
                    off = 0
                    try:
                        # Drip 64-byte chunks every 40ms until AbortController closes the socket.
                        for _ in range(250):
                            if off >= len(data):
                                break
                            end = min(len(data), off + 64)
                            self.wfile.write(data[off:end])
                            self.wfile.flush()
                            off = end
                            time.sleep(0.04)
                    except (BrokenPipeError, ConnectionResetError, OSError):
                        aborted = True
                    finally:
                        with state.lock:
                            state.cancel_held_active = max(0, state.cancel_held_active - 1)
                            if aborted:
                                state.cancel_aborts_observed += 1
                    return
                self._send(200, data, "application/octet-stream", "no-store")
                return

            if state.block_blob_network:
                with state.lock:
                    state.blob_network_hits += 1
                self._send(503, b"network disabled for warm OPFS bench", "text/plain", "no-store")
                return
            self._send(
                200,
                data,
                "application/octet-stream",
                "public, max-age=31536000, immutable",
            )

    return Handler


class ReusableTCPServer(socketserver.ThreadingTCPServer):
    allow_reuse_address = True
    daemon_threads = True

    def handle_error(self, request, client_address):
        _, exc, _ = sys.exc_info()
        if isinstance(exc, (BrokenPipeError, ConnectionResetError)):
            return
        super().handle_error(request, client_address)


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


def aggregate_samples(samples: list[dict]) -> dict:
    """Compute elementwise medians across N isolated runs while taking worst-case (max) for error/pop-in counts."""
    if not samples:
        raise ValueError("no samples to aggregate")
    max_keys = {
        "pop_in",
        "residency_failures",
        "blob_network_fetches",
        "settings_pending_images",
        "pipeline_compiles_after_boot",
        "in_match_pipeline_compiles",
    }
    all_true_keys = {"shop_open", "settings_open"}
    out = {}
    for k in samples[0]:
        vals = [s.get(k) for s in samples]
        if k == "status":
            out[k] = samples[-1][k]
        elif k in all_true_keys:
            out[k] = all(v is True for v in vals)
        elif k in max_keys and all(isinstance(v, (int, float)) and not isinstance(v, bool) for v in vals):
            out[k] = max(vals)
        elif k == "rebuilds" and all(isinstance(v, int) and not isinstance(v, bool) for v in vals):
            # Surface any non-1 rebuild count instead of hiding it behind a median!
            out[k] = next((v for v in vals if v != 1), 1)
        elif all(isinstance(v, int) and not isinstance(v, bool) for v in vals):
            out[k] = int(round(statistics.median(vals)))
        elif all(isinstance(v, (int, float)) and not isinstance(v, bool) for v in vals):
            out[k] = round(float(statistics.median(vals)), 2)
        else:
            out[k] = samples[-1][k]
    out["runs"] = len(samples)
    out["samples_ms"] = [
        s.get("transition_ms", s.get("total_ms"))
        for s in samples
    ]
    return out


def aggregate_boot_samples(samples: list[dict]) -> dict:
    """Add how long shader precompilation holds up the menu at least on a 60 Hz display.

    The loading screen compiles one slice per frame. The web harness waits for the display between
    those frames, like the page. The native one runs them back to back, so its time omits this floor."""
    boot = aggregate_samples(samples)
    boot["precompile_floor_60hz_ms"] = round(boot["precompile_frames"] * 1000 / 60, 2)
    return boot


def precompile_summary(boot: dict) -> str:
    present_mode = boot["present_mode"]
    pacing = f"{present_mode} canvas, one frame per refresh" if present_mode else "offscreen, frames back to back"
    return (
        f"     Shaders: {boot['shaders_compiled']}/{boot['shaders_total']}, {boot['precompile_slices_while_loading']} "
        f"slices while files loaded, then {boot['precompile_frames']} loading-screen frames "
        f"(p50={boot['precompile_frame_p50_ms']:.2f} ms), at least {boot['precompile_floor_60hz_ms']:.2f} ms "
        f"on a 60 Hz display; {pacing}\n"
    )


def build_native_bench_binary() -> Path:
    subprocess.run(
        [
            "cargo",
            "build",
            "--locked",
            "--release",
            "-p",
            "gemdota2_native",
            "--example",
            "transition_frame_time",
        ],
        cwd=ROOT,
        check=True,
    )
    bin_path = target_dir() / "release" / "examples" / "transition_frame_time"
    if not bin_path.is_file():
        raise RuntimeError(f"built transition_frame_time binary missing at {bin_path}")
    return bin_path


def run_native_bench(pack_dir: Path, runs: int) -> dict:
    bin_path = build_native_bench_binary()
    adapter = None
    per_scenario: dict[str, list[dict]] = {
        "boot_to_menu": [],
        "menu_to_demo": [],
        "menu_to_all_pick": [],
    }
    for _ in range(runs):
        for scen in ("boot_to_menu", "menu_to_demo", "menu_to_all_pick"):
            proc = subprocess.run(
                [str(bin_path), str(pack_dir), "--scenario", scen, "--json"],
                cwd=ROOT,
                capture_output=True,
                text=True,
            )
            if proc.returncode != 0:
                raise RuntimeError(
                    f"native transition_frame_time --scenario {scen} failed (exit {proc.returncode}):\n{proc.stderr}\n{proc.stdout}"
                )
            lines = [ln.strip() for ln in proc.stdout.splitlines() if ln.strip().startswith("{")]
            if not lines:
                raise RuntimeError(f"no JSON line from transition_frame_time --scenario {scen}:\n{proc.stdout}")
            parsed = json.loads(lines[-1])
            adapter = parsed.get("adapter", adapter)
            if scen not in parsed:
                raise RuntimeError(f"missing {scen!r} key in transition_frame_time output: {parsed}")
            per_scenario[scen].append(parsed[scen])
    return {
        "backend": "native-vulkan-isolated-subprocesses",
        "adapter": adapter,
        "pack_dir": str(pack_dir),
        "runs": runs,
        "boot_to_menu": aggregate_boot_samples(per_scenario["boot_to_menu"]),
        "menu_to_demo": aggregate_samples(per_scenario["menu_to_demo"]),
        "menu_to_all_pick": aggregate_samples(per_scenario["menu_to_all_pick"]),
    }


def run_web_bench(pack_dir: Path, web_pkg: Path, runs: int, run_worker_tests: bool) -> dict:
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
        # Measure all 3 isolated fresh-start scenarios `runs` times from warm OPFS (0 network blobs!).
        boot_samples = []
        demo_samples = []
        all_pick_samples = []
        for _ in range(runs):
            boot_samples.append(run_chromium_scenario(chromium, profile_dir, port, state, "boot_to_menu", block_blob_network=True))
            demo_samples.append(run_chromium_scenario(chromium, profile_dir, port, state, "menu_to_demo", block_blob_network=True))
            all_pick_samples.append(run_chromium_scenario(chromium, profile_dir, port, state, "menu_to_all_pick", block_blob_network=True))
        result = {
            "backend": "chromium-webgpu-opfs",
            "runs": runs,
            "boot_to_menu": aggregate_boot_samples(boot_samples),
            "menu_to_demo": aggregate_samples(demo_samples),
            "menu_to_all_pick": aggregate_samples(all_pick_samples),
        }
        if run_worker_tests:
            test_profile = Path(tempfile.mkdtemp(prefix="gd2-bench-pool-"))
            try:
                pool_res = run_chromium_scenario(
                    chromium, test_profile, port, state, "worker_pool_tests", block_blob_network=False, timeout_secs=180.0
                )
                pool_res["flaky_429_503_exercised"] = any(v >= 3 for v in state.flaky_counts.values())
                pool_res["crash_fault_injected"] = state.crash_injected >= 1
                pool_res["hang_fault_injected"] = state.hang_injected >= 1
                pool_res["respawn_storm_hits_bounded"] = 2 <= state.broken_worker_hits <= 8
                pool_res["stream_stall_and_slow_exercised"] = (
                    state.stream_stall_aborted >= 1 and state.stream_slow_completed >= 1
                )
                pool_res["cancel_abort_observed_on_server"] = state.cancel_aborts_observed >= 1
                result["worker_pool_tests"] = pool_res
            finally:
                shutil.rmtree(test_profile, ignore_errors=True)
        return result
    finally:
        server.shutdown()
        server.server_close()
        shutil.rmtree(profile_dir, ignore_errors=True)


def _lookup(obj, keys: tuple[str, ...]):
    cur = obj
    for k in keys:
        if not isinstance(cur, dict) or k not in cur:
            return None, False
        cur = cur[k]
    return cur, True


def _require_le(failures: list[str], obj: dict, keys: tuple[str, ...], limit: float, label: str):
    val, present = _lookup(obj, keys)
    if not present or val is None:
        failures.append(f"{label}: missing/null metric ({'.'.join(keys)})")
        return
    if isinstance(val, bool) or not isinstance(val, (int, float)) or not math.isfinite(val):
        failures.append(f"{label}: non-finite metric {val!r} ({'.'.join(keys)})")
        return
    if val > limit:
        failures.append(f"{label}: {val:.2f}ms > budget {limit:.2f}ms")


def _require_eq(failures: list[str], obj: dict, keys: tuple[str, ...], expected, label: str):
    val, present = _lookup(obj, keys)
    if not present or val is None:
        failures.append(f"{label}: missing/null invariant ({'.'.join(keys)})")
        return
    if val != expected:
        failures.append(f"{label}: {val!r} != {expected!r}")


def _require_ge(failures: list[str], obj: dict, keys: tuple[str, ...], minimum: float, label: str):
    val, present = _lookup(obj, keys)
    if not present or val is None or isinstance(val, bool) or not isinstance(val, (int, float)) or not math.isfinite(val):
        failures.append(f"{label}: missing/non-finite metric {val!r} ({'.'.join(keys)})")
        return
    if val < minimum:
        failures.append(f"{label}: {val} < minimum {minimum}")


def check_budgets(report: dict) -> list[str]:
    failures: list[str] = []
    if "native" in report:
        n = report["native"]
        bn = BUDGETS["native"]
        _require_le(failures, n, ("boot_to_menu", "total_ms"), bn["boot_to_menu_ms"], "native boot_to_menu")
        _require_ge(failures, n, ("boot_to_menu", "shaders_total"), 40, "native boot shaders_total")
        _require_eq(
            failures,
            n,
            ("boot_to_menu", "shaders_compiled"),
            _lookup(n, ("boot_to_menu", "shaders_total"))[0],
            "native boot shaders_compiled == shaders_total",
        )
        _require_ge(failures, n, ("boot_to_menu", "precompile_slices_while_loading"), 1, "native boot compiles while files load")
        _require_le(failures, n, ("boot_to_menu", "precompile_floor_60hz_ms"), bn["precompile_floor_60hz_ms"], "native boot precompile at 60 Hz")
        _require_le(failures, n, ("boot_to_menu", "settings_open_ms"), bn["settings_open_ms"], "native settings_open")
        _require_eq(failures, n, ("boot_to_menu", "settings_pending_images"), 0, "native first_settings_open_pending_images")
        _require_le(failures, n, ("menu_to_demo", "transition_ms"), bn["menu_to_demo_ms"], "native menu_to_demo")
        _require_le(failures, n, ("menu_to_demo", "steady_max_ms"), bn["steady_max_ms"], "native demo steady_max")
        _require_le(failures, n, ("menu_to_demo", "first_shop_open_ms"), bn["first_shop_open_ms"], "native demo first_shop_open")
        _require_eq(failures, n, ("menu_to_demo", "shop_open"), True, "native demo shop_open")
        _require_eq(failures, n, ("menu_to_demo", "pipeline_compiles_after_boot"), 0, "native demo pipeline_compiles_after_boot")
        _require_eq(failures, n, ("menu_to_demo", "in_match_pipeline_compiles"), 0, "native demo in_match_pipeline_compiles")
        _require_le(failures, n, ("menu_to_demo", "return_to_menu_ms"), bn["return_to_menu_ms"], "native demo return_to_menu")
        _require_le(failures, n, ("menu_to_all_pick", "transition_ms"), bn["menu_to_all_pick_ms"], "native menu_to_all_pick")
        _require_le(failures, n, ("menu_to_all_pick", "steady_max_ms"), bn["steady_max_ms"], "native all_pick steady_max")
        _require_le(failures, n, ("menu_to_all_pick", "first_shop_open_ms"), bn["first_shop_open_ms"], "native all_pick first_shop_open")
        _require_eq(failures, n, ("menu_to_all_pick", "shop_open"), True, "native all_pick shop_open")
        _require_eq(failures, n, ("menu_to_all_pick", "pipeline_compiles_after_boot"), 0, "native all_pick pipeline_compiles_after_boot")
        _require_eq(failures, n, ("menu_to_all_pick", "in_match_pipeline_compiles"), 0, "native all_pick in_match_pipeline_compiles")
        _require_le(failures, n, ("menu_to_all_pick", "return_to_menu_ms"), bn["return_to_menu_ms"], "native all_pick return_to_menu")
        _require_ge(failures, n, ("menu_to_all_pick", "world_chunks"), 500, "native menu_to_all_pick world_chunks")
        for scen in ("boot_to_menu", "menu_to_demo", "menu_to_all_pick"):
            _require_eq(failures, n, (scen, "pop_in"), 0, f"native {scen} pop_in")
            _require_eq(failures, n, (scen, "rebuilds"), 1, f"native {scen} rebuilds")
            _require_eq(failures, n, (scen, "residency_failures"), 0, f"native {scen} residency_failures")
    if "web" in report:
        w = report["web"]
        bw = BUDGETS["web"]
        _require_le(failures, w, ("boot_to_menu", "app_boot_ms"), bw["boot_app_ms"], "web boot_to_menu app_boot_ms")
        _require_ge(failures, w, ("boot_to_menu", "shaders_total"), 40, "web boot shaders_total")
        _require_eq(
            failures,
            w,
            ("boot_to_menu", "shaders_compiled"),
            _lookup(w, ("boot_to_menu", "shaders_total"))[0],
            "web boot shaders_compiled == shaders_total",
        )
        _require_ge(failures, w, ("boot_to_menu", "precompile_slices_while_loading"), 1, "web boot compiles while files load")
        _require_le(failures, w, ("boot_to_menu", "precompile_floor_60hz_ms"), bw["precompile_floor_60hz_ms"], "web boot precompile at 60 Hz")
        _require_le(failures, w, ("boot_to_menu", "settings_open_ms"), bw["settings_open_ms"], "web settings_open")
        _require_eq(failures, w, ("boot_to_menu", "settings_open"), True, "web settings_open")
        _require_eq(failures, w, ("boot_to_menu", "settings_pending_images"), 0, "web first_settings_open_pending_images")
        for scen in ("menu_to_demo", "menu_to_all_pick"):
            _require_le(failures, w, (scen, "first_shop_open_ms"), bw["first_shop_open_ms"], f"web {scen} first_shop_open")
            _require_eq(failures, w, (scen, "shop_open"), True, f"web {scen} shop_open")
            _require_eq(failures, w, (scen, "pipeline_compiles_after_boot"), 0, f"web {scen} pipeline_compiles_after_boot")
            _require_eq(failures, w, (scen, "in_match_pipeline_compiles"), 0, f"web {scen} in_match_pipeline_compiles")
        for scen, metric, limit in (
            ("boot_to_menu", "total_ms", bw["boot_to_menu_ms"]),
            ("menu_to_demo", "transition_ms", bw["menu_to_demo_ms"]),
            ("menu_to_all_pick", "transition_ms", bw["menu_to_all_pick_ms"]),
        ):
            _require_le(failures, w, (scen, metric), limit, f"web {scen} {metric}")
            _require_eq(failures, w, (scen, "pop_in"), 0, f"web {scen} pop_in")
            _require_eq(failures, w, (scen, "rebuilds"), 1, f"web {scen} rebuilds")
            _require_eq(failures, w, (scen, "residency_failures"), 0, f"web {scen} residency_failures")
            _require_eq(failures, w, (scen, "blob_network_fetches"), 0, f"web {scen} blob_network_fetches")
        if "worker_pool_tests" in w:
            tests = w["worker_pool_tests"]
            if not isinstance(tests, dict):
                failures.append(f"web worker_pool_tests invalid payload: {tests!r}")
            else:
                for k, v in tests.items():
                    if k == "blob_network_fetches":
                        continue
                    if v is not True:
                        failures.append(f"web worker_pool_tests.{k} = {v!r} (expected True)")
    return failures


def main() -> int:
    ap = argparse.ArgumentParser(description="Gemdota2 Pack v14 Native + Web transition benchmark")
    ap.add_argument("--pack-dir", help="Pack v14 CAS store directory (defaults to ABI-matching store in GEMDOTA_PACK_CACHE)")
    ap.add_argument("--web-pkg", help="Built gemdota2_web wasm-bindgen pkg directory")
    ap.add_argument("--runs", type=int, default=3, help="Isolated samples per scenario for median calculation (default: 3)")
    ap.add_argument("--native-only", action="store_true")
    ap.add_argument("--web-only", action="store_true")
    ap.add_argument("--skip-worker-tests", action="store_true")
    ap.add_argument("--json", action="store_true", help="Print structured JSON output")
    ap.add_argument("--assert-budgets", action="store_true", help="Exit non-zero if any budget or invariant fails")
    args = ap.parse_args()
    if args.runs < 1:
        raise SystemExit("--runs must be >= 1")

    pack_dir = discover_pack_dir(args.pack_dir)
    report = {"pack_dir": str(pack_dir), "runs": args.runs, "budgets": BUDGETS}

    if not args.web_only:
        report["native"] = run_native_bench(pack_dir, args.runs)
    if not args.native_only:
        web_pkg = discover_web_pkg(args.web_pkg)
        report["web"] = run_web_bench(pack_dir, web_pkg, args.runs, run_worker_tests=not args.skip_worker_tests)

    if args.json:
        print(json.dumps(report, indent=2))
    else:
        print(f"Pack v14 store: {pack_dir} (median of {args.runs} isolated runs)")
        if "native" in report:
            n = report["native"]
            print(
                f"Native Vulkan ({n['adapter']}, isolated subprocesses):\n"
                f"  1. Cold Boot -> Main Menu:       {n['boot_to_menu']['total_ms']:.2f} ms "
                f"(ready={n['boot_to_menu']['menu_ready_ms']:.2f}, frame1={n['boot_to_menu']['menu_frame1_ms']:.2f}, pop_in={n['boot_to_menu']['pop_in']}, rebuilds={n['boot_to_menu']['rebuilds']}, res_fail={n['boot_to_menu']['residency_failures']})\n"
                f"{precompile_summary(n['boot_to_menu'])}"
                f"  2. Menu -> Demo (SF):            {n['menu_to_demo']['transition_ms']:.2f} ms "
                f"(launch={n['menu_to_demo']['launch_ms']:.2f}, wait_p95={n['menu_to_demo']['wait_p95_ms']:.2f}, commit={n['menu_to_demo']['commit_ms']:.2f}, return={n['menu_to_demo']['return_to_menu_ms']:.2f}, pop_in={n['menu_to_demo']['pop_in']}, rebuilds={n['menu_to_demo']['rebuilds']}, res_fail={n['menu_to_demo']['residency_failures']})\n"
                f"  3. Menu -> Full 5v5 All Pick:    {n['menu_to_all_pick']['transition_ms']:.2f} ms "
                f"(heroes={n['menu_to_all_pick']['hero_count']}, chunks={n['menu_to_all_pick']['world_chunks']}, launch={n['menu_to_all_pick']['launch_ms']:.2f}, wait_p95={n['menu_to_all_pick']['wait_p95_ms']:.2f}, commit={n['menu_to_all_pick']['commit_ms']:.2f}, return={n['menu_to_all_pick']['return_to_menu_ms']:.2f}, pop_in={n['menu_to_all_pick']['pop_in']}, rebuilds={n['menu_to_all_pick']['rebuilds']}, res_fail={n['menu_to_all_pick']['residency_failures']})"
            )
        if "web" in report:
            w = report["web"]
            print(
                "Chromium WebGPU (warm OPFS, 0 network blob downloads):\n"
                f"  1. Cold Boot -> Main Menu:       {w['boot_to_menu']['total_ms']:.2f} ms "
                f"(ready={w['boot_to_menu']['menu_ready_ms']:.2f}, frame1={w['boot_to_menu']['menu_frame1_ms']:.2f}, pop_in={w['boot_to_menu']['pop_in']}, rebuilds={w['boot_to_menu']['rebuilds']}, res_fail={w['boot_to_menu']['residency_failures']}, net_blobs={w['boot_to_menu']['blob_network_fetches']})\n"
                f"{precompile_summary(w['boot_to_menu'])}"
                f"  2. Menu -> Demo (SF):            {w['menu_to_demo']['transition_ms']:.2f} ms "
                f"(launch={w['menu_to_demo']['launch_ms']:.2f}, wait_p95={w['menu_to_demo']['wait_p95_ms']:.2f}, commit={w['menu_to_demo']['commit_ms']:.2f}, steady_max={w['menu_to_demo']['steady_max_ms']:.2f}, pop_in={w['menu_to_demo']['pop_in']}, rebuilds={w['menu_to_demo']['rebuilds']}, res_fail={w['menu_to_demo']['residency_failures']}, net_blobs={w['menu_to_demo']['blob_network_fetches']})\n"
                f"  3. Menu -> Full 5v5 All Pick:    {w['menu_to_all_pick']['transition_ms']:.2f} ms "
                f"(heroes={w['menu_to_all_pick']['hero_count']}, launch={w['menu_to_all_pick']['launch_ms']:.2f}, wait_p95={w['menu_to_all_pick']['wait_p95_ms']:.2f}, commit={w['menu_to_all_pick']['commit_ms']:.2f}, steady_max={w['menu_to_all_pick']['steady_max_ms']:.2f}, pop_in={w['menu_to_all_pick']['pop_in']}, rebuilds={w['menu_to_all_pick']['rebuilds']}, res_fail={w['menu_to_all_pick']['residency_failures']}, net_blobs={w['menu_to_all_pick']['blob_network_fetches']})"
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
