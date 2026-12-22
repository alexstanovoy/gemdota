# gemdota2

Pure-`wgpu` Dota 2 client built over a `no_std` fixed-point engine (`gemdota2_engine`), shared presentation loop (`gemdota2_present`), and razor-thin native (`gemdota2_native`) and browser (`gemdota2_web`) hosts. Both hosts drive the same live server (`dotaoss_client`) and `.drp` replay (`dotaoss_replay`) loop: retained Panorama v1 HUD + transformed/rounded ancestor clips, stock atlas images and glyph masks, closed-form camera pan/edge-pan/zoom/hero-center, terrain-depth ground picking, posed model picking, and sample-stamped 48 kHz audio.

## Run the first path

Use sibling checkouts (`../dotaoss` @ `10ccea564`, `../heatel`, `../dotadem`), a local Dota 7.42a build 7029 install (`DOTA_DIR=/path/to/game/dota`), and a Rust 2024 toolchain. Run:

```sh
cargo test --locked --profile test-release -p gemdota2_e2e \
    --test scenarios join_chat_start_select_and_play_a_live_solo_match
```

The scenario opens a private loopback listener, joins, chats, fills the last seat, locks both picks, moves, attacks a point, learns, casts and leaves. `displayed_enemy_receives_a_targeted_melee_strike` checks an attack on another player through damage. Both use manual presentation time.

For the complete presentation scenarios including cooked models, stock UI, audio, child particle trees, concealment, overlapping lifetimes, camera/terrain picking, `.drp` replay controls, and Vulkan rendering, run
```sh
HEAVY_VRAM_EST=1G "$HEAVY" cargo test --locked --profile test-release -p gemdota2_e2e \
    --features render --test scenarios -- ability_and_fx camera replay journey
```

| Command | Purpose |
|---|---|
| `cargo run --release --locked -p gemdota2_cooker --bin gemdota2_cooker -- --dota-dir "$DOTA_DIR" --replay FILE.drp --out PACK_DIR --web-out WEB_PACK_DIR` | Cook a scoped native cache + HTTP 206 web pack directly from a `.drp` replay (or pass `--map dota\|demo --heroes all\|axe,pudge`). |
| `tools/product [--dist] native` | Guarded native release (`ADDRESS NAME [--pack DIR] [--keys FILE TEMPLATE]`, `--probe ADDRESS NAME`, or `--replay FILE [--pack DIR] [--perspective radiant\|dire\|spectator]`). Default uses fast thin LTO (`release`); pass `--dist` for compact fat-LTO (`release-dist`). Controls: `Space` pause/resume, `[`/`]` speed, `Left`/`Right` seek, `F1`/`F2`/`F3` perspective, `Home` center hero, `WASD`/wheel camera. |
| `tools/product [--dist] web` | Guarded wasm32 release (`WebClient` + `client.js` + `pack_worker.js` + `audio/` (`device.js`, `worklet.js`) + `index.html` WebGPU standalone client with HTTP 206 `gemdota2_assets::web` pack streaming). Default uses fast thin LTO (`release`); pass `--dist` for compact fat-LTO (`release-dist`). Serve locally via `python3 tools/serve_web.py --pkg PKG_DIR --replay FILE.drp --pack WEB_PACK_DIR`. |
| `python3 tools/bench_replay.py --replay FILE.drp --follow-slot 0..9 --start-sec T` | Frame times of one player's view of a recording on Native Vulkan and Chromium WebGPU, with CPU phases, WebGPU call counts and optional frames to compare (`--save-frames DIR`, `--compare-frames DIR`). |
| `HEAVY_MEMORY_EST=24G HEAVY_VRAM_EST=14G tools/precheck` | Final acceptance with the install, Vulkan, ALSA null plugin and wasm32 target. The script enters the resource wrapper itself. |

The engine takes timestamped events. It publishes scoped scene changes and sample-stamped sound commands independently of presentation. See [contracts](INTEGRATION.md), [status and measurements](PROGRESS.md) and [simulator needs](DOTAOSS-NEEDS.md). All installed material and derived packs stay local.
