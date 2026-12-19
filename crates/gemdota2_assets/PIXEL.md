# Pixel 10 browser memory plan

**Try ASTC first.** The full-match plan uses **1,753 MiB with ASTC** or **1,946 MiB with ETC2** against a proposed **2,048 MiB client allocation ceiling**. These are planning targets. The [Pixel 10 specifications](https://store.google.com/product/pixel_10_specs?hl=en-US) give 12 GB RAM and a 1080 × 2424 display. Android [shares RAM between CPU and GPU](https://developer.android.com/topic/performance/memory-management) and [responds to system-wide pressure](https://developer.android.com/games/optimize/vitals/lmk). Chrome offers no measured device allowance in this run. The ceiling leaves most device RAM outside the client and must be tested on hardware.

## What the ten-player replay costs

[Replay 9107999222](DELIVERY.md) includes all 7,629 logical textures at full resolution. MiB means 2²⁰ bytes. The wasm measurements came from desktop Chromium with forced tiers. Count a retained CPU copy and a distinct GPU allocation separately, but never count the same allocation twice.

| Memory in MiB | ASTC | ETC2 |
|---|---:|---:|
| Measured wasm asset allocations before upload, including texture blocks | 1,446.36 | 1,638.84 |
| Measured encoded mip chains, also the minimum bytes for a separate GPU copy | 777.21 | 969.68 |
| Eager retention plus GPU texture copy alone | 2,223.57 | 2,608.52 |
| Wasm assets after releasing uploaded texture bytes | 669.15 | 669.15 |
| After replacing full sound residency with a 24 MiB encoded cache | 333.05 | 333.05 |

The current replay inventory has **6,335 original sound files** totalling **377,595,831 B** (360.10 MiB), largest **2,627,656 B**. Retain the 52 sound programs (687,803 B), all other decoded records and the authored models. The latter include 1,304 original model files (101,118,399 B) shared by 1,310 model variants. One unresolved bank candidate is excluded. Run `cargo run --release -p gemdota2_cooker --features match-data --example match_assets -- "$GEMDOTA_REPLAYS/9107999222_1170877168.dem.zst"` for the per-kind source census and missing paths.

## Allocation limits to implement

| Allocation, MiB | ASTC | ETC2 | Basis |
|---|---:|---:|---|
| GPU texture payload | 777.21 | 969.68 | All measured levels. Physical padding beyond block layout consumes headroom |
| CPU assets and index | 352 | 352 | 333.05 above plus index, handles and tables |
| GPU geometry | 224 | 224 | LOD 0 uses 6,862,278 indices at four bytes. The remaining space holds 1,440,499 vertices at the current 144-byte GPU stride |
| Targets and presentation | 128 | 128 | Single sample with water, two RGBA16F, two Depth32 and one RGBA8 at 2424 × 1080, a 2048² depth shadow and three RGBA8 surfaces total 115.87 MiB |
| Dynamic GPU state | 80 | 80 | Proposed cap for pose, particle, draw, fog and atlas updates |
| Runtime CPU state | 96 | 96 | Proposed split of 32 for PCM and mix queues, 64 for animation, FX, engine and UI |
| Peak loading overlap | 96 | 96 | Include network buffers, JS-to-wasm copies, decoder output, scratch and in-flight GPU uploads |
| **Planned live allocations** | **1,753.21** | **1,945.68** | Includes overlap |
| **Remaining to 2,048** | **294.79** | **102.32** | Allocator slack, browser and driver overhead attributable to the match, estimation error |

The GPU rows are targets, not device readings. The 160.90 MiB decoded LOD 0 arrays in the CPU inventory are already included. They have a different layout from GPU vertices. Share buffers across draw calls and placements, select one authored LOD per live model and count actual uploaded strides before admission. The LOD alternatives overlap.

## Order of work and acceptance

1. **Loader and render.** Keep the boot pack separate. Move texture rows directly from validated worker pages into the upload queue. Retain the handle, sampler, sheet metadata and content key. Release each CPU payload once its upload is acknowledged. Re-fetch by identity on device loss. Avoid allocating the full wasm set even temporarily. Check the linear-memory high-water mark.
2. **Audio.** Schedule encoded shards on demand. Keep active voices pinned inside 24 MiB. Stream music in windows. Charge pinned clips and the PCM ring independently. Measure peak concurrent voices, waits and underruns against an eager replay. Never drop a cue to pass the budget.
3. **Bound overlap.** Initially allow two 8 MiB requests, their two wasm copies, 32 MiB of decoded pages and scratch, and 32 MiB awaiting upload. The shard target is soft. For larger individual entries serialize work or split by original mip, layer or media span before delivery. Reject a configuration that cannot fit. Avoid simultaneous old and new match copies during a seek or remount.
4. **Verify on the owner's Pixel.** On a trusted HTTPS stand record adapter limits and tier, viewport, cold boot, match admission, a crowded fight, seek, device recovery and a second match. Compare peak incremental memory against an idle tab with the same surface. Reconcile wasm, browser-process and GPU traces without adding shared pages twice. Require the 2 GiB envelope, no missing required inputs or underruns, and the 15 fps browser floor. If ETC2 exceeds the envelope, page cold UI and off-camera world resources first, then use the stock texture quality setting while preserving native-resolution UI. Repeat under sustained load.
