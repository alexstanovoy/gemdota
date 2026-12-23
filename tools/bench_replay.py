#!/usr/bin/env python3
"""Frame times of one player's view of a `.drp` recording, on Native Vulkan and Chromium WebGPU.

Seeks to `--start-sec` of the match, follows the hero of `--follow-slot` as a spectator does, and
draws `--duration-sec` of it at a fixed simulated cadence with the whole HUD. Every frame waits for
its GPU work and none waits for a display, so a frame time is what the frame costs. Both backends
draw the same moments, and the same moments on every run.

`cpu_ms` ends when the client has submitted a frame, and `frame_ms` when the GPU has drawn it. The
native phases are the spans of the frame path. The WebGPU calls are counted in Chromium, in a second
pass over the first seconds of the window, so that counting costs the measurement nothing: both
backends run one renderer and issue the same calls.

`--save-frames DIR` keeps evenly spaced frames, and `--compare-frames DIR` tells how many of their
pixels differ from the frames of an earlier run.

Usage:
  heavy.py --bench -- python3 tools/bench_replay.py --replay match.drp --follow-slot 6 \\
      --start-sec 3130 --duration-sec 30 [--backend native|web|both] [--save-frames DIR] [--json]
"""

import argparse
import hashlib
import json
import os
from pathlib import Path
import statistics
import struct
import subprocess
import sys
import tempfile
import threading
import urllib.parse
import zlib

import browser
from bench_transitions import (
    ROOT,
    BenchServerState,
    ReusableTCPServer,
    discover_pack_dir,
    discover_web_pkg,
    make_handler,
    run_chromium_scenario,
    target_dir,
)
from pack_cache import in_use

PNG_SIGNATURE = b"\x89PNG\r\n\x1a\n"

REPLAY_HTML = """<!doctype html>
<html>
<head><meta charset="utf-8"><title>gemdota2 replay bench</title></head>
<body>
<canvas id="canvas"></canvas>
<script type="module">
import init, { WebClient } from "/pkg/gemdota2_web.js";
import { loadWebPack, toMicros } from "/client.js";

const MAX_LOADING_FRAMES = 20000;
const post = (path, body) => fetch(path, { method: "POST", body });

let device = null;
const requestDevice = GPUAdapter.prototype.requestDevice;
GPUAdapter.prototype.requestDevice = async function (...args) {
    device = await requestDevice.apply(this, args);
    return device;
};

// The texture of the canvas, readable, so that a drawn frame can be kept.
let drawn = null;
function keepDrawnTexture() {
    const { configure, getCurrentTexture } = GPUCanvasContext.prototype;
    GPUCanvasContext.prototype.configure = function (options) {
        const usage = (options.usage ?? GPUTextureUsage.RENDER_ATTACHMENT) | GPUTextureUsage.COPY_SRC;
        return configure.call(this, { ...options, usage });
    };
    GPUCanvasContext.prototype.getCurrentTexture = function () {
        drawn = getCurrentTexture.call(this);
        return drawn;
    };
}

// The RGBA pixels of the canvas. It holds them only until the task that drew them ends.
async function readDrawn() {
    const { width, height, format } = drawn;
    const row = Math.ceil((width * 4) / 256) * 256;
    const usage = GPUBufferUsage.COPY_DST | GPUBufferUsage.MAP_READ;
    const buffer = device.createBuffer({ size: row * height, usage });
    const encoder = device.createCommandEncoder();
    encoder.copyTextureToBuffer({ texture: drawn }, { buffer, bytesPerRow: row }, [width, height]);
    device.queue.submit([encoder.finish()]);
    await buffer.mapAsync(GPUMapMode.READ);
    const mapped = new Uint8Array(buffer.getMappedRange());
    const pixels = new Uint8Array(width * height * 4);
    for (let y = 0; y < height; y++) pixels.set(mapped.subarray(y * row, y * row + width * 4), y * width * 4);
    buffer.destroy();
    if (format.startsWith("bgra")) {
        for (let i = 0; i < pixels.length; i += 4) [pixels[i], pixels[i + 2]] = [pixels[i + 2], pixels[i]];
    }
    return pixels;
}

const counts = {};
// Counts every call of `methods` under `name`, and what `size` makes of its arguments.
function count(owner, name, methods, size = null) {
    counts[name] = 0;
    if (size) counts[size.name] = 0;
    for (const method of methods) {
        const original = owner.prototype[method];
        owner.prototype[method] = function (...args) {
            counts[name] += 1;
            if (size) counts[size.name] += size(...args);
            return original.apply(this, args);
        };
    }
}

function countCalls() {
    const methods = owner => Object.getOwnPropertyNames(owner.prototype).filter(
        name => typeof Object.getOwnPropertyDescriptor(owner.prototype, name).value === "function"
            && name !== "constructor",
    );
    const write_buffer_bytes = (buffer, offset, data, from, size) => size ?? data.byteLength;
    count(GPURenderPassEncoder, "render_pass_calls", methods(GPURenderPassEncoder));
    count(GPURenderPassEncoder, "draw_calls", methods(GPURenderPassEncoder).filter(name => name.startsWith("draw")));
    count(GPUCommandEncoder, "render_passes", ["beginRenderPass"]);
    count(GPUCommandEncoder, "compute_passes", ["beginComputePass"]);
    count(GPUDevice, "bind_groups_created", ["createBindGroup"]);
    count(GPUDevice, "buffers_created", ["createBuffer"]);
    count(GPUDevice, "textures_created", ["createTexture"]);
    count(GPUQueue, "write_buffer_calls", ["writeBuffer"], write_buffer_bytes);
    count(GPUQueue, "write_texture_calls", ["writeTexture"]);
}

async function run() {
    const config = await (await fetch("/replay_config")).json();
    const canvas = document.getElementById("canvas");
    [canvas.width, canvas.height] = config.size;
    if (config.keyframes.length > 0) keepDrawnTexture();

    const wasmModule = await WebAssembly.compileStreaming(fetch("/pkg/gemdota2_web_bg.wasm"));
    await init({ module_or_path: wasmModule });
    const recording = new Uint8Array(await (await fetch("/replay.drp")).arrayBuffer());
    let now = 0;
    const client = WebClient.open_recording(recording, toMicros(now), config.perspective);
    await client.attach_canvas(canvas);
    client.resize(...config.size);
    const loader = await loadWebPack(client, "/pack", null, 4, { wasmModule });

    // Draws the present moment of the match until nothing it needs is still to load.
    async function settle() {
        for (let i = 0; i < MAX_LOADING_FRAMES; i++) {
            await loader.drainAll();
            client.hydrate_pack(toMicros(now));
            client.present(toMicros(now));
            await device.queue.onSubmittedWorkDone();
            if (client.is_screen_ready() && client.phase() === "Playing" && !client.pack_work_dirty()) return;
        }
        throw new Error(`the match never finished loading: ${client.pack_status()}`);
    }

    // Seeks to before the window, then calls `each` with every frame of `seconds` of it.
    async function watch(seconds, begin, each) {
        client.watch_player(toMicros(now), config.slot, config.start_sec - config.warmup_sec);
        await settle();
        const opened = now;
        const warmup = config.warmup_sec * config.fps;
        for (let frame = 0; frame < warmup + seconds * config.fps; frame++) {
            if (frame === warmup) await begin();
            now = opened + ((frame + 1) * 1000) / config.fps;
            const at = toMicros(now);
            const started = performance.now();
            loader.pumpNeeded(false);
            client.present(at);
            const encoded = performance.now();
            const kept = frame >= warmup && each(frame - warmup);
            if (kept) await kept;
            await device.queue.onSubmittedWorkDone();
            const finished = performance.now();
            if (frame < warmup || kept) continue;
            cpu_us.push(Math.round((encoded - started) * 1000));
            frame_us.push(Math.round((finished - started) * 1000));
            if (!client.is_screen_ready()) pop_in += 1;
        }
    }

    const blobs = async () => Number(await (await fetch("/blob_requests")).text());
    await settle();
    let [cpu_us, frame_us, pop_in, blobsBefore] = [[], [], 0, 0];
    await watch(config.duration_sec, async () => { blobsBefore = await blobs(); }, index => {
        const kept = config.keyframes.indexOf(index);
        return kept < 0 ? null : readDrawn().then(pixels => post(`/keyframe?index=${kept}`, pixels));
    });
    const result = { frame_us, cpu_us, pop_in, files_arrived: (await blobs()) - blobsBefore };

    [cpu_us, frame_us] = [[], []];
    await watch(config.count_sec, async () => countCalls(), () => null);
    result.calls = Object.fromEntries(
        Object.entries(counts).map(([name, total]) => [name, total / (config.count_sec * config.fps)]),
    );
    result.residency_failures = JSON.parse(client.pack_status()).residency_failures;
    return result;
}

run().then(
    result => post("/result", JSON.stringify(result)),
    error => post("/error", JSON.stringify({ error: String(error?.stack ?? error) })),
);
</script>
</body>
</html>
"""


def encode_png(pixels: bytes, size: tuple[int, int]) -> bytes:
    width, height = size
    row = width * 4
    if len(pixels) != row * height:
        raise ValueError(f"{len(pixels)} bytes are not {width}x{height} RGBA pixels")

    def chunk(kind: bytes, data: bytes) -> bytes:
        return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data))

    rows = b"".join(b"\0" + pixels[at : at + row] for at in range(0, len(pixels), row))
    header = struct.pack(">IIBBBBB", width, height, 8, 6, 0, 0, 0)
    return PNG_SIGNATURE + chunk(b"IHDR", header) + chunk(b"IDAT", zlib.compress(rows, 1)) + chunk(b"IEND", b"")


def decode_png(data: bytes) -> tuple[bytes, tuple[int, int]]:
    """The pixels of a file that `encode_png` wrote."""
    if not data.startswith(PNG_SIGNATURE):
        raise ValueError("not a PNG file")
    chunks, at = {}, len(PNG_SIGNATURE)
    while at < len(data):
        (length,) = struct.unpack_from(">I", data, at)
        chunks[data[at + 4 : at + 8]] = data[at + 8 : at + 8 + length]
        at += length + 12
    width, height = struct.unpack_from(">II", chunks[b"IHDR"])
    rows, row = zlib.decompress(chunks[b"IDAT"]), width * 4 + 1
    if len(rows) != row * height or any(rows[::row]):
        raise ValueError("not a frame that this tool saved")
    return b"".join(rows[at + 1 : at + row] for at in range(0, len(rows), row)), (width, height)


def compare_pixels(before: bytes, after: bytes) -> dict:
    """How many RGBA pixels differ, and by how much at most in one channel."""
    if len(before) != len(after):
        raise ValueError("frames of different sizes")
    if before == after:
        return {"changed_pixels": 0, "max_difference": 0}
    changed, largest = set(), 0
    for index, (old, new) in enumerate(zip(before, after)):
        if old != new:
            changed.add(index // 4)
            largest = max(largest, abs(old - new))
    return {"changed_pixels": len(changed), "max_difference": largest}


def distribution(samples_us: list[int]) -> dict:
    """Nearest-rank percentiles in milliseconds."""
    ordered = sorted(samples_us)
    rank = lambda p: ordered[max(0, -(-len(ordered) * p // 100) - 1)] / 1000
    return {
        "p50": rank(50),
        "p95": rank(95),
        "p99": rank(99),
        "mean": round(statistics.fmean(ordered) / 1000, 3),
        "max": rank(100),
    }


def keyframe_indices(frames: int, count: int) -> list[int]:
    """`count` frames spread evenly from the first to the last."""
    gaps = max(1, count - 1)
    return sorted({k * (frames - 1) // gaps for k in range(count)})


def summarize(raw: dict) -> dict:
    """Replace the samples of a run by their distributions."""
    out = {key: value for key, value in raw.items() if not key.endswith("_us")}
    out["frames"] = len(raw["frame_us"])
    out["frame_ms"] = distribution(raw["frame_us"])
    out["cpu_ms"] = distribution(raw["cpu_us"])
    out["fps"] = round(1000 / out["frame_ms"]["mean"], 1)
    if "phase_us" in raw:
        phases = {name: distribution(samples) for name, samples in raw["phase_us"].items()}
        out["phase_ms"] = {name: {"mean": of["mean"], "p95": of["p95"]} for name, of in phases.items()}
    return out


def frame_name(backend: str, index: int) -> str:
    return f"{backend}-{index}.png"


def load_references(args) -> dict[str, bytes]:
    """The frames that an earlier run saved, for this run to be compared with. Read before anything
    is drawn, so a directory that does not fit costs no run and may be the one to save into."""
    if not args.compare_frames:
        return {}
    backends = ("native", "web") if args.backend == "both" else (args.backend,)
    references = {}
    for name in (frame_name(backend, index) for backend in backends for index in range(len(args.keyframes))):
        path = args.compare_frames / name
        try:
            pixels, size = decode_png(path.read_bytes())
        except FileNotFoundError:
            raise SystemExit(f"no frame to compare with: {path} (save it with --save-frames and as many frames)")
        except (KeyError, ValueError, struct.error, zlib.error) as error:
            raise SystemExit(f"cannot compare with {path}: {error!r}")
        if size != args.size:
            raise SystemExit(f"cannot compare with {path}: it is {size[0]}x{size[1]}, not {args.resolution}")
        references[name] = pixels
    return references


def store_frame(args, backend: str, index: int, pixels: bytes) -> dict:
    """Keep one frame as PNG and describe it."""
    name = frame_name(backend, index)
    if args.save_frames:
        (args.save_frames / name).write_bytes(encode_png(pixels, args.size))
    frame = {"name": name, "sha256": hashlib.sha256(pixels).hexdigest()}
    if args.compare_frames:
        frame |= compare_pixels(args.references[name], pixels)
    return frame


def run_native(args, pack_dir: Path) -> dict:
    binary = args.native_bin
    if binary is None:
        package = ["-p", "gemdota2_native", "--example", "replay_frame_time"]
        subprocess.run(["cargo", "build", "--locked", "--release", *package], cwd=ROOT, check=True)
        binary = target_dir() / "release" / "examples" / "replay_frame_time"
    # On the disk: the frames are of some megabytes each.
    with tempfile.TemporaryDirectory(prefix="bench-replay-", dir=target_dir()) as scratch:
        options = {
            "--replay": args.replay,
            "--pack": pack_dir,
            "--follow-slot": args.follow_slot,
            "--perspective": args.perspective,
            "--start-sec": args.start_sec,
            "--warmup-sec": args.warmup_sec,
            "--duration-sec": args.duration_sec,
            "--fps": args.fps,
            "--resolution": args.resolution,
            "--keyframes": ",".join(map(str, args.keyframes)),
        }
        if args.keyframes:
            options["--save-frames"] = scratch
        command = [str(binary), *(str(word) for option in options.items() for word in option)]
        done = subprocess.run(command, cwd=ROOT, capture_output=True, text=True, timeout=args.timeout)
        if done.returncode != 0:
            raise SystemExit(f"native replay benchmark failed:\n{done.stderr}")
        result = summarize(json.loads(done.stdout.splitlines()[-1]))
        result["keyframes"] = [
            store_frame(args, "native", index, (Path(scratch) / f"{index}.rgba").read_bytes())
            for index in range(len(args.keyframes))
        ]
    return result


def make_replay_handler(args, state: BenchServerState, keyframes: dict[int, bytes]):
    class Handler(make_handler(state)):
        def end_headers(self):
            # An isolated page measures time in 5 us steps instead of 100 us.
            self.send_header("Cross-Origin-Opener-Policy", "same-origin")
            self.send_header("Cross-Origin-Embedder-Policy", "require-corp")
            super().end_headers()

        def do_GET(self):
            path = urllib.parse.urlsplit(self.path).path
            if path == "/bench.html":
                self._send(200, REPLAY_HTML.encode(), "text/html; charset=utf-8")
            elif path == "/replay.drp":
                self._send(200, args.replay.read_bytes(), "application/octet-stream")
            elif path == "/blob_requests":
                self._send(200, str(state.blob_network_hits).encode(), "text/plain", "no-store")
            elif path == "/replay_config":
                config = {
                    "size": args.size,
                    "slot": args.follow_slot,
                    "perspective": args.perspective,
                    "start_sec": args.start_sec,
                    "warmup_sec": args.warmup_sec,
                    "duration_sec": args.duration_sec,
                    "count_sec": min(args.count_sec, args.duration_sec),
                    "fps": args.fps,
                    "keyframes": args.keyframes,
                }
                self._send(200, json.dumps(config).encode(), "application/json", "no-store")
            else:
                super().do_GET()

        def do_POST(self):
            url = urllib.parse.urlsplit(self.path)
            if url.path != "/keyframe":
                super().do_POST()
                return
            index = int(urllib.parse.parse_qs(url.query)["index"][0])
            keyframes[index] = self.rfile.read(int(self.headers["Content-Length"]))
            self._send(200, b"ok", "text/plain", "no-store")

        def _serve_blob(self, prefix, rel, fp):
            with state.lock:
                state.blob_network_hits += 1
            super()._serve_blob(prefix, rel, fp)

    return Handler


def run_web(args, pack_dir: Path) -> dict:
    state = BenchServerState(pack_dir, discover_web_pkg(args.web_pkg))
    keyframes: dict[int, bytes] = {}
    server = ReusableTCPServer(("127.0.0.1", 0), make_replay_handler(args, state, keyframes))
    threading.Thread(target=server.serve_forever, daemon=True).start()
    try:
        with browser.profile("bench_replay") as profile:
            raw = run_chromium_scenario(profile, server.server_address[1], state, "replay", False, args.timeout)
    finally:
        server.shutdown()
        server.server_close()
    raw.pop("blob_network_fetches")
    result = summarize(raw)
    if len(keyframes) != len(args.keyframes):
        raise SystemExit(f"Chromium delivered {len(keyframes)} of {len(args.keyframes)} frames")
    result["keyframes"] = [store_frame(args, "web", index, keyframes[index]) for index in sorted(keyframes)]
    return result


def describe(backend: str, result: dict) -> str:
    lines = [f"{backend}: {result['fps']} FPS over {result['frames']} frames, pop_in={result['pop_in']}, "
             f"files_arrived={result['files_arrived']}, residency_failures={result['residency_failures']}"]
    for name in ("frame_ms", "cpu_ms"):
        lines.append(f"  {name:9}" + "  ".join(f"{key}={value:.2f}" for key, value in result[name].items()))
    if "phase_ms" in result:
        ordered = sorted(result["phase_ms"].items(), key=lambda item: -item[1]["mean"])
        lines.append("  phases mean/p95  " + "  ".join(f"{key}={of['mean']:.2f}/{of['p95']:.2f}" for key, of in ordered))
    if "calls" in result:
        ordered = sorted(result["calls"].items(), key=lambda item: -item[1])
        lines.append("  calls per frame  " + "  ".join(f"{key}={value:.1f}" for key, value in ordered))
    for frame in result["keyframes"]:
        if "changed_pixels" in frame:
            lines.append(f"  {frame['name']}: {frame['changed_pixels']} pixels changed, by up to {frame['max_difference']}")
    return "\n".join(lines)


def parse_args(argv: list[str] | None = None) -> argparse.Namespace:
    ap = argparse.ArgumentParser(description="Replay frame-time benchmark, Native Vulkan and Chromium WebGPU")
    ap.add_argument("--replay", type=Path, default=os.environ.get("GEMDOTA_BENCH_REPLAY"),
                    help=".drp recording (default: GEMDOTA_BENCH_REPLAY)")
    ap.add_argument("--follow-slot", type=int, required=True, choices=range(10), metavar="0..9")
    ap.add_argument("--perspective", default="spectator", choices=("spectator", "radiant", "dire"))
    ap.add_argument("--start-sec", type=int, required=True, help="where the window begins, in seconds of the recording")
    ap.add_argument("--duration-sec", type=int, default=30)
    ap.add_argument("--warmup-sec", type=int, default=3, help="drawn before the window, not measured")
    ap.add_argument("--count-sec", type=int, default=5, help="how much of the window the WebGPU calls are counted over")
    ap.add_argument("--fps", type=int, default=60, help="simulated cadence of the frames")
    ap.add_argument("--resolution", default="1280x720")
    ap.add_argument("--backend", default="both", choices=("native", "web", "both"))
    ap.add_argument("--pack-dir", help="pack store (default: the ABI-matching store in GEMDOTA_PACK_CACHE)")
    ap.add_argument("--web-pkg", help="built gemdota2_web wasm-bindgen package")
    ap.add_argument("--native-bin", type=Path, help="run this replay_frame_time binary instead of building it")
    ap.add_argument("--save-frames", type=Path, help="keep evenly spaced frames here")
    ap.add_argument("--compare-frames", type=Path, help="compare those frames with the ones an earlier run saved here, and fail if any differs")
    ap.add_argument("--frame-count", type=int, default=5, help="how many frames to keep or compare")
    ap.add_argument("--timeout", type=float, default=600)
    ap.add_argument("--json", action="store_true")
    args = ap.parse_args(argv)
    if args.replay is None or not args.replay.is_file():
        ap.error("pass --replay FILE.drp or set GEMDOTA_BENCH_REPLAY")
    if min(args.duration_sec, args.count_sec, args.fps) < 1 or not 0 <= args.warmup_sec <= args.start_sec:
        ap.error("the window and its warmup must lie inside the match")
    width, _, height = args.resolution.partition("x")
    if not (width.isdigit() and height.isdigit()):
        ap.error("--resolution takes WIDTHxHEIGHT")
    args.replay, args.size = args.replay.resolve(), (int(width), int(height))
    wanted = args.frame_count if args.save_frames or args.compare_frames else 0
    args.keyframes = keyframe_indices(args.duration_sec * args.fps, wanted) if wanted > 0 else []
    if args.save_frames:
        args.save_frames.mkdir(parents=True, exist_ok=True)
    return args


def changed_frames(report: dict) -> list[str]:
    """The compared frames that are not what they were."""
    frames = [frame for backend in ("native", "web") for frame in report.get(backend, {}).get("keyframes", [])]
    return [frame["name"] for frame in frames if frame.get("changed_pixels")]


def main(argv: list[str] | None = None) -> int:
    args = parse_args(argv)
    args.references = load_references(args)
    pack_dir = discover_pack_dir(args.pack_dir)
    report = {
        "replay": args.replay.name,
        "follow_slot": args.follow_slot,
        "window_sec": [args.start_sec, args.start_sec + args.duration_sec],
        "resolution": args.resolution,
        "fps": args.fps,
    }
    with in_use(pack_dir):
        if args.backend != "web":
            report["native"] = run_native(args, pack_dir)
        if args.backend != "native":
            report["web"] = run_web(args, pack_dir)
    changed = changed_frames(report)
    if changed:
        print(f"frames changed: {', '.join(changed)}", file=sys.stderr)
    if args.json:
        print(json.dumps(report, indent=2))
        return 1 if changed else 0
    print(f"{args.replay.name}: slot {args.follow_slot}, {args.start_sec}..{args.start_sec + args.duration_sec} s, "
          f"{args.resolution}, {args.fps} simulated frames per second")
    for backend in ("native", "web"):
        if backend in report:
            print(describe(backend, report[backend]))
    return 1 if changed else 0


if __name__ == "__main__":
    raise SystemExit(main())
