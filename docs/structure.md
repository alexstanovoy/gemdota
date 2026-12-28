# gemdota Structure

This document gives a high-level map of the gemdota workspace. For goals, contributor guidelines, asset cooking, and verification workflows, see [Development Guide](development.md).

## Architecture Overview

gemdota separates pure fixed-point presentation state, CPU frame preparation, GPU rendering, offline asset cooking, and platform hosts into isolated crates. Everything up to `gemdota2_client` is `wgpu`-free; desktop Vulkan and browser WebGPU diverge only at the thin host layer.

```text
     +------------------+     +------------------+     +-------------------+
     |  gemdota2_native |     |   gemdota2_web   |     |  gemdota2_cooker  |
     | (Vulkan + cpal)  |     | (WebGPU + wasm)  |     |  (offline packs)  |
     +--------+---------+     +--------+---------+     +---------+---------+
              |                        |                         |
              +-----------+------------+                         |
                          |                               (heatel / heatel_dota)
                   gemdota2_present                              |
                  (GPU frame + LRU)                              v
                  /                \                   local / HTTP 206 packs
        gemdota2_client       gemdota2_render
        (pure-CPU frame)      (wgpu renderer)
          /      |      \       /    |    \
 gemdota2_feed   |   gemdota2_draw   |   gemdota2_video
       |         |                   |
 gemdota2_engine |    +--------------+--------------+
 (no_std, fixed) |    |              |              |
       \         | gemdota2_anim  gemdota2_particles  gemdota2_audio
        \        |                                    gemdota2_ui
         +-------+-------------------+----------------+
                                     |
                              gemdota2_assets
                                     |
                     +---------------+---------------+
                     |                               |
              gemdota2_gpu_types              gemdota2_wire
```

## Workspace Crates

All 20 workspace crates live under `crates/` with `default-features = false` everywhere.

### Foundation

- `gemdota2_wire`: Canonical little-endian wire codec with strict remaining-byte and heap allocation budgets (`#![forbid(unsafe_code)]`, `#![deny(clippy::float_arithmetic)]`).
- `gemdota2_gpu_types`: `no_std`, fixed-point semantic handles and keys across the CPU/GPU boundary where slots can only be reused in a new lifetime.
- `gemdota2_assets`: Immutable, typed runtime pack reader and streaming bundle abstractions shared by native and browser clients (`#![forbid(unsafe_code)]`, `#![deny(clippy::float_arithmetic)]`).
- `gemdota2_draw`: Pure CPU-to-GPU frame and draw-command vocabulary (`DrawFrame`), strictly free of `wgpu`, `heatel`, engine state, and transport types.

### Media and presentation primitives

- `gemdota2_anim`: Sequence graphs, layered animation blending, and Source-space skeletal pose sampling at signed game times.
- `gemdota2_particles`: Compiled VPCF particle program execution driven by authorized effect occurrences and control-point samples in game time.
- `gemdota2_ui`: Retained Panorama UI tree, CSS cascade, text shaping (`skrifa`), layout, paint ordering, and hit geometry, completely independent of GPU rendering (`#![deny(clippy::float_arithmetic)]`).
- `gemdota2_audio`: Soundevent graph evaluation, mixer routing, spatial attenuation, and 48 kHz sample-stamped stereo mixing without OS audio callback ownership.
- `gemdota2_video`: Pure-Rust RFC 6386 VP8 WebM decoder (`#![forbid(unsafe_code)]`) for Panorama background films with identical output across platforms.

### Client engine and renderer

- `gemdota2_engine`: `no_std`, fixed-point presentation state machine consuming timestamped gameplay facts and emitting scoped world updates, HUD state, animation triggers, and sound commands.
- `gemdota2_feed`: Thin adapter bridging `dotaoss_client_sdk`, `dotaoss_replay`, and `dotaoss_world` into `gemdota2_engine` so networking and replay I/O stay out of the engine's dependency graph.
- `gemdota2_client`: Pure-CPU, `wgpu`-free client presentation pipeline combining engine, feed, effects, UI, and audio to produce canonical `DrawFrame`s (and deterministic `FrameDigest`s under feature `snapshot`).
- `gemdota2_render`: Pure `wgpu` renderer (world terrain, water, posed hero/unit/prop models, Fog of War, particles, Panorama UI, films, and ground/model picking) driven solely by `DrawFrame`s and cooked GPU resources.
- `gemdota2_present`: Shared GPU presentation adapter connecting `gemdota2_client` to `gemdota2_render`, owning GPU residency tracking, shared-slot rebinding, and LRU bucket eviction identically on desktop and browser.

### Platform hosts

- `gemdota2_native`: Desktop native binary (`winit` + Vulkan `wgpu` + `cpal` audio + native file dialog + live/replay CLI and local reconnect/account persistence).
- `gemdota2_web`: Browser `wasm32` client (`WebClient`, JS/WebGPU bridge, `pack_worker.js` HTTP 206 streaming, `AudioWorklet` output, and standalone `index.html`).

### Offline asset cooking

- `gemdota2_cooker`: Native-only (`#![forbid(unsafe_code)]`, `#![deny(clippy::float_arithmetic)]`) offline asset compiler reading a local Dota 2 installation through `heatel` and `heatel_dota` to produce scoped native caches and HTTP 206 web packs, enforce pack size budgets, and prune old caches. Never depended on by runtime crates.

### Verification and tooling (`publish = false`)

- `gemdota2_scratch`: Disk-backed temporary scratch directories and test timing helpers that clean up automatically on pass or panic.
- `gemdota2_testkit`: Headless host, loopback `dotaoss_server` driver, Chromium WebGPU harness, deterministic frame capture (`gemdota2_capture` binary), and pixel/audio assertion utilities.
- `gemdota2_e2e`: End-to-end gameplay, HUD, audio, replay, residency, native Vulkan, and headless Chromium WebGPU scenario suites separated into their own crate for clean compilation boundaries.
