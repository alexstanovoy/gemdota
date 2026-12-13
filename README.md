# gemdota2

Pure-`wgpu` Dota 2 client built over a `no_std` fixed-point engine (`gemdota2_engine`), shared presentation loop (`gemdota2_present`), and razor-thin native (`gemdota2_native`) and browser (`gemdota2_web`) hosts. Both hosts drive the same live server (`bota_client_core`) and `.brp` replay (`bota_replay`) loop: retained Panorama v1 HUD + transformed/rounded ancestor clips, stock atlas images and glyph masks, closed-form camera pan/edge-pan/zoom/hero-center, terrain-depth ground picking, posed model picking, and sample-stamped 48 kHz audio.

## Run the first path

Use the prepared sibling checkouts for bota `9bdf4d86`, heatel and dotadem, the local build 6997 install and a Rust 2024 toolchain. From this repository in the prepared workspace run

```sh
. ../wip/gemdota2-core/env.sh
export CARGO_BUILD_JOBS=4 HEAVY_MEMORY_EST=5G HEAVY_VRAM_EST=0
"$HEAVY" cargo test --locked --profile test-release -p gemdota2_e2e \
    --test scenarios join_chat_start_select_and_play_a_live_solo_match
```

The scenario opens a private loopback listener, joins, chats, fills the last seat, locks both picks, moves, attacks a point, learns, casts and leaves. `displayed_enemy_receives_a_targeted_melee_strike` checks an attack on another player through damage. Both use manual presentation time.

For the complete presentation scenarios including cooked models, stock UI, audio, child particle trees, concealment, overlapping lifetimes, camera/terrain picking, `.brp` replay controls, and Vulkan rendering, run
```sh
HEAVY_VRAM_EST=1G "$HEAVY" cargo test --locked --profile test-release -p gemdota2_e2e \
    --features render --test scenarios -- ability_and_fx camera replay journey
```

| Command after sourcing the environment | Purpose |
|---|---|
| `tools/product native` | Guarded native release (`ADDRESS NAME`, `--probe ADDRESS NAME`, or `--replay FILE [--perspective radiant\|dire\|spectator]`, with optional `--keys FILE TEMPLATE`). |
| `tools/product web` | Guarded wasm32 release (`WebClient` + `client.js` WebGPU canvas, WebSocket frames, `.brp` replay controls, WebAudio; DOM timestamps from a single time origin). |
| `HEAVY_MEMORY_EST=12G HEAVY_VRAM_EST=1G tools/precheck` | Final acceptance with the install, Vulkan, ALSA null plugin and wasm32 target. The script enters the resource wrapper itself. |

The engine takes timestamped events. It publishes scoped scene changes and sample-stamped sound commands independently of presentation. See [contracts](INTEGRATION.md), [status and measurements](PROGRESS.md) and [simulator needs](BOTA-NEEDS.md). All installed material and derived packs stay local.
