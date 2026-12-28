# Development Guide

Thank you for your interest in contributing to gemdota! This document covers the project's goals, non-goals, engineering principles, asset cooking, development workflow, and verification gates. For the crate layout and layering, see [gemdota structure](structure.md).

## Goals

- **Faithful Dota 2 (`7.42a`) presentation**. Clean-room `wgpu` rendering, layered animation, VPCF particle simulation, retained Panorama HUD and menu scenes, WebM UI video playback, and 48 kHz soundevent audio built directly on real Dota 2 assets.
- **Native and browser parity**. Desktop Vulkan (`gemdota2_native`) and browser WebGPU (`gemdota2_web` on `wasm32`) share the exact same CPU presentation pipeline (`gemdota2_engine`, `gemdota2_client`, `gemdota2_present`) and are verified pixel-for-pixel against each other.
- **Fair, authoritative display**. The client renders strictly what `dotaoss_server` or a Fog-of-War `.drp` replay discloses, keeping zero client-side game authority or hidden state.
- **Security and loud failure**. Untrusted packs, assets, and network frames are strictly bounded; silent asset drops and unexplained magic constants are rejected at gate time.
- **Fast startup and smooth frame pacing**. Demand-streamed HTTP 206 packs, zero frame-path I/O, bounded GPU memory residency, and audio mixing decoupled from OS device callbacks.

## Non-Goals

- **Game simulation or server logic**. Deterministic gameplay rules, Fog-of-War enforcement, bots, and match hosting live in [`dotaoss`](https://github.com/alexstanovoy/dotaoss).
- **Shipping Valve assets**. gemdota ships no Valve game files and never re-authors proprietary UI artwork; all runtime packs are cooked locally from a user's own Dota 2 installation.
- **Custom game UI scripting or general-purpose mod tools**. Panorama, particles, and asset cooking target Dota 2 specifically.

## Engineering Principles

### Pure-CPU core and razor-thin hosts

Presentation logic lives in portable, `wgpu`-free crates so native desktop, browser WebGPU, headless tests, and deterministic frame capture all execute the same code:

- **`gemdota2_engine`** (`#![no_std]`, `#![deny(clippy::float_arithmetic)]`) ingests timestamped facts from `dotaoss` and emits scoped scene updates, animation decisions, UI state, and sample-stamped sound commands independently of rendering.
- **`gemdota2_client`** (`wgpu`-free) builds canonical `gemdota2_draw::DrawFrame`s (and deterministic `FrameDigest`s under feature `snapshot`) with zero GPU, windowing, audio-device, or browser DOM dependencies.
- **`gemdota2_present`** translates `DrawFrame`s into `gemdota2_render::Renderer` calls and manages GPU residency and bucket eviction identically across desktop and web.
- **`gemdota2_native`** and **`gemdota2_web`** stay thin platform adapters: windowing/canvas, OS or WebSocket transport, local/HTTP 206 pack loading, and audio output (`cpal` on native, `AudioWorklet` on web).

### Asset fidelity and fail-closed cooking

Every model, texture, sound, particle system, and Panorama scene comes from a local Dota 2 installation decoded via [`heatel`](https://github.com/alexstanovoy/heatel) and [`heatel_dota`](https://github.com/alexstanovoy/heatel):

- **Zero silent drops (`cook_is_loud`)**. `gemdota2_cooker` forbids silently discarding fallible results when decoding or packing game files; missing or malformed resources fail loudly with their source path.
- **Provenance checks**. Installed constants, convar defaults, shader names, and lookup tables are verified directly against the local Dota 2 installation (`tools/gates.py` provenance checks), never guessed.
- **No hand-authored UI artwork (`custom_ui_assets`)**. HUD and menu layouts, styles, fonts, icons, and films are driven from installed Panorama assets rather than custom replacements.
- **Tracked asset and cue coverage**. Checked-in ledgers and tests verify live particle compilation (`coverage/particles.tsv`), unit appearance/wearables/bars/rings across all `npc_units.txt` entries, and live simulator-to-client effect cue reachability (`every_cue_fires`).

### Determinism and cross-backend parity

- **Fixed-point core**. `gemdota2_wire`, `gemdota2_gpu_types`, `gemdota2_assets`, `gemdota2_engine`, `gemdota2_feed`, `gemdota2_ui`, and `gemdota2_cooker` all deny floating-point arithmetic (`#![deny(clippy::float_arithmetic)]`). Floating point is confined strictly to presentation (`gemdota2_anim`, `gemdota2_particles`, `gemdota2_render`, `gemdota2_audio`).
- **Manual presentation time**. Neither simulation nor tests read wall-clock timers. `tools/no_wall_clock_tests.py` enforces virtual/manual time across every Rust and Python test.
- **Native Vulkan vs. Chromium WebGPU E2E**. End-to-end scenarios in `gemdota2_e2e` render the same live matches, menus, HUD interactions, spells, fog-of-war scenes, and audio streams on native Vulkan and in headless Chromium WebGPU, comparing frame output and audio samples directly.

### Streaming packs and GPU residency

- **Pack format (`gemdota2_assets`)**. Offline cooking splits assets into scoped role buckets (`Menu`, `MatchCore`, `MapCommon`, `MapDota`, `MapDemo`, `HeroShared`, per-hero bundles, per-hero audio bundles, `Item`, `Scene`, and UI films) backed by bounded `gemdota2_wire` codecs (`#![forbid(unsafe_code)]`).
- **Zero frame-path I/O (`no_frame_path_io`)**. The hot frame loop never blocks on filesystem or network reads. Desktop loads buckets asynchronously; browser streams ranges over HTTP 206 via `pack_worker.js`.
- **Residency and LRU budgets**. GPU textures, meshes, and CPU blobs are tracked against strict size budgets, reclaiming evicted buckets and rebinding shared slots cleanly across menu/match/demo transitions without pop-in.

### Audio and Panorama UI

- **48 kHz sample-stamped audio (`gemdota2_audio`)**. Soundevent graphs, mixers, voice rules, and spatial attenuation render into stereo frames at `48_000 Hz`. Platform callbacks (`cpal` / Web Audio worklet) only consume mixed samples; device loss or recovery never owns or stalls the engine.
- **Retained Panorama UI (`gemdota2_ui`)**. Layout, CSS cascade, glyph shaping (`skrifa`), SVG/atlas icons, rounded/transformed ancestor clips, and hit geometry run deterministically on CPU independently of GPU drawing.
- **UI video (`gemdota2_video`)**. Pure-Rust RFC 6386 VP8 WebM decoding (`#![forbid(unsafe_code)]`) ensures Panorama background films decode identically on every host.

## Live Matches, Replays, and Local State

Both `gemdota2_native` and `gemdota2_web` drive the exact same `dotaoss_client_sdk` and `dotaoss_replay` loop:

- **Live matches**: Connect to a `dotaoss_server` address with player credentials, participate in lobby/draft/match, reconnect seamlessly after disconnects, or join as a spectator.
- **Offline `.drp` replays**: Pass `--replay FILE.drp` on native, use **WATCH → Open replay** (uses `zenity`/`kdialog` on Linux), or drag-and-drop a `.drp` file onto the desktop window or browser page.
- **Controls**: `Space` pause/resume, `[`/`]` playback speed, `Left`/`Right` seek, `F1`/`F2`/`F3` perspective (`radiant`/`dire`/`spectator`), `Home` center hero, `WASD`/wheel/edge-pan camera; drag or scroll on a hero page to rotate the hero.
- **Local persistence**: Active match reconnect handles are stored in `gemdota2/seat` under `$XDG_STATE_HOME` / `~/.local/state` (`~/Library/Application Support` on macOS, `%LOCALAPPDATA%` on Windows) on desktop, and in tab `sessionStorage` on web. Service profiles and match history live beside it in `gemdota2/accounts` (browser `localStorage`); unreadable or newer-version files are renamed to `accounts.damaged` before writing anew. Passwords are never stored.

## Prerequisites

- **Rust stable** (`rust-version = "1.100"`, Rust edition `2024`, with `rustfmt`, `clippy`, and `wasm32-unknown-unknown` installed).
- **Sibling checkouts** beside the `gemdota` directory:
  - `../dotaoss` (protocol, core rules, client SDK, replay reader, server for E2E).
  - `../heatel` (`heatel` and `heatel_dota` Source 2 parsers).
  - `../dotadem` (Source 2 `.dem` reader).
- **Local Dota 2 (`7.42a`) installation** (`DOTA_DIR=/path/to/dota 2 beta/game/dota`) for cooking packs, verifying provenance, and running install-backed E2E tests. Never commit Valve assets.
- **Graphics / browser tooling for E2E**: Vulkan-capable GPU (or Vulkan ICD) for native render scenarios, ALSA null plugin for audio tests, and Chromium + `wasm-bindgen` for browser WebGPU E2E tests.

## Quick Start

1. **Cook a native cache and HTTP 206 web pack from a `.drp` replay (or map + hero set):**

   ```sh
   cargo run --release --locked -p gemdota2_cooker --bin gemdota2_cooker -- \
     --dota-dir "$DOTA_DIR" --replay FILE.drp --out PACK_DIR --web-out WEB_PACK_DIR
   ```

   Pass `--map dota|demo --heroes all|axe,pudge` instead of `--replay` to cook an arbitrary hero roster.

2. **Build the guarded native client (`tools/product`):**

   ```sh
   tools/product native
   ```

   Run against a live server (`ADDRESS NAME --pack DIR [--keys FILE TEMPLATE]`), probe a server (`--probe ADDRESS NAME`), or play a `.drp` replay (`--replay FILE.drp --pack DIR [--perspective radiant|dire|spectator]`). Pass `--dist` for compact fat-LTO builds (`release-dist`).

3. **Build and serve the standalone WebGPU browser client:**

   ```sh
   tools/product web
   python3 tools/serve_web.py --pkg PKG_DIR --replay FILE.drp --pack WEB_PACK_DIR
   ```

4. **Run a live solo match scenario end-to-end:**

   ```sh
   cargo test --locked --profile test-release -p gemdota2_e2e \
     --test scenarios join_chat_start_select_and_play_a_live_solo_match
   ```

5. **Benchmark replay frame times on Native Vulkan and Chromium WebGPU:**

   ```sh
   python3 tools/bench_replay.py --replay FILE.drp --follow-slot 0 --start-sec 60
   ```

6. **Prune old local pack caches:**

   ```sh
   cargo run --release --locked -p gemdota2_cooker --bin gemdota2_cooker -- prune-cache --dry-run
   ```

   Keeps packs currently in use (e.g. served by `tools/serve_web.py`) or touched within the last hour, and evicts the oldest packs beyond 8 packs or 25 GiB under `$GEMDOTA_PACK_CACHE`.

## Development Workflow

Iterate in the tightest loop that validates your change, then widen before opening or merging a pull request:

1. **Quick edit check (`pregate`):**

   ```sh
   tools/gate pregate
   ```

   Runs fast static checks, `clippy` on changed crates only, and unit/integration tests targeted strictly to the edited modules and files (skipping slow pack-cooking or unrelated scenario targets). Passing checks count toward `standard`.

2. **Focused scenario or crate tests (`tools/run_scenarios.py`):**

   ```sh
   python3 tools/run_scenarios.py --mode tests gemdota2_ui
   python3 tools/run_scenarios.py --mode native ability_and_fx camera
   python3 tools/run_scenarios.py --mode browser hud_match
   ```

   Compiles once and runs each crate test binary, native scenario module, or Chromium browser scenario in its own process so memory and GPU allocations are reclaimed between units.

3. **Standard gate (before opening a PR):**

   ```sh
   tools/gate
   ```

   Runs in phases (static checks → `clippy` + `wasm-check` → native tests & Vulkan scenarios) for every crate affected by the diff against `origin/main` (`--base REV` or `--all` to override). Passing steps are cached per tree and sibling-repo state, so reruns after a fix resume where they stopped. Useful flags: `--dry-run`, `--only STEP`, `--again`, `--all`.

4. **Extended gate (before merging):**

   ```sh
   tools/gate extended --wasm
   ```

   Expands to every downstream consumer crate, headless Chromium WebGPU browser tests (`chromium` modules in `gemdota2_e2e` and `gemdota2_testkit`), audio probes, and full table provenance verification against the local install.

5. **Full release gate:**

   ```sh
   tools/gate full
   ```

   Checks every crate regardless of diff, builds both `native` and `web` products, and measures transition/audio performance budgets (`tools/bench_transitions.py`).

Outputs are written to `target/gate`, temporary test files to `target/scratch`, and Chromium profiles to `target/web-profiles` (or `GEMDOTA_WEB_PROFILE_DIR`).

## Key Invariants and Static Gates

`tools/gates.py` and the test suites enforce the following automatically:

- **Layering and cooker isolation (`direct_layer_deps`, `cooker_isolation_manifest`):** Runtime crates never depend on `gemdota2_cooker`, and every crate disables default features (`default-features = false`).
- **Fail-closed cooking (`cook_is_loud`):** Discarding `Result`s across `gemdota2_cooker/src` is forbidden outside an audited exception list.
- **No frame-path I/O (`no_frame_path_io`):** Hot presentation loops must not perform blocking filesystem or network I/O.
- **No custom UI assets (`custom_ui_assets`):** Panorama UI assets come from installed Dota 2 files rather than custom replacements.
- **No unexplained magic numbers (`numbers_have_reasons`):** Constants require documented reasons or provenance; the baseline in `tools/gates/unexplained_constants.tsv` may only shrink.
- **Workaround retirement (`workarounds_end`):** Temporary `*_7029.tsv` tables carry `# until: <dotaoss_proto symbol>` headers checked against `../dotaoss/crates/dotaoss_proto/src/` and fail automatically once the protocol field lands so workarounds are retired promptly.
- **Live coverage ratchets:** Particle operator coverage (`coverage/particles.tsv`), simulator-to-client cue reachability (`every_cue_fires`), pack size budgets (`pack_budgets`), and all-unit appearance checks (`appearance`) are verified against the real install and ratcheted monotonically.
- **No wall-clock tests (`no_wall_clock_tests.py`):** Tests use manual presentation time; `tools/wall_clock_escapes.json` may only shrink.

## Code Quality Checklist

Before opening a pull request:

```sh
cargo fmt --check
cargo clippy --workspace --all-targets -- -D warnings
cargo deny check
python3 tools/gates.py
tools/gate --wasm
```

All five must pass cleanly (and `tools/gate extended --wasm` must report `GATE-OK` before merge).
