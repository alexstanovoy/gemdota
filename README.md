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
| `tools/product [--dist] native` | Guarded native release (`ADDRESS NAME --pack DIR [--keys FILE TEMPLATE]`, `--probe ADDRESS NAME`, or `--replay FILE --pack DIR [--perspective radiant\|dire\|spectator]`). In the menu, and on a page as well, "Open replay" behind WATCH or a dropped `.drp` file opens a recording; on Linux the dialog is that of `zenity` or `kdialog`. A match on a server goes on when its player leaves it. The way back is kept in `gemdota2/seat` under `$XDG_STATE_HOME` or `~/.local/state` (`~/Library/Application Support` on macOS, `%LOCALAPPDATA%` on Windows), and by a page in the session storage of its tab, for the Reconnect button after another start. The services on which the player looks for matches, their profiles there and the matches they played are in `gemdota2/accounts` beside it, and a page has them in the local storage of its origin. A file that this build cannot read, because it is damaged or of a newer build, is renamed to `accounts.damaged` before another is written. No password is kept. Default uses fast thin LTO (`release`); pass `--dist` for compact fat-LTO (`release-dist`). Controls: `Space` pause/resume, `[`/`]` speed, `Left`/`Right` seek, `F1`/`F2`/`F3` perspective, `Home` center hero, `WASD`/wheel camera. On the page of a hero, dragging the scene or turning the wheel turns the hero. |
| `tools/product [--dist] web` | Guarded wasm32 release (`WebClient` + `client.js` + `pack_worker.js` + `audio/` (`device.js`, `worklet.js`) + `index.html` WebGPU standalone client with HTTP 206 `gemdota2_assets::web` pack streaming). Default uses fast thin LTO (`release`); pass `--dist` for compact fat-LTO (`release-dist`). Serve locally via `python3 tools/serve_web.py --pkg PKG_DIR --replay FILE.drp --pack WEB_PACK_DIR`. |
| `python3 tools/bench_replay.py --replay FILE.drp --follow-slot 0..9 --start-sec T` | Frame times of one player's view of a recording on Native Vulkan and Chromium WebGPU, with CPU phases, WebGPU call counts and optional frames to compare (`--save-frames DIR`, `--compare-frames DIR`). |
| `cargo run --release --locked -p gemdota2_cooker --bin gemdota2_cooker -- prune-cache [--dry-run]` | Remove the packs of `$GEMDOTA_PACK_CACHE/v14-g45` that nobody has used for longest: more than 8, or more than 25 GiB. One that is in use, as by `tools/serve_web.py`, or was used in the last hour stays. The tests do the same when they add a pack. |
| `tools/gate [standard]` | The checks of a change: static checks, then Clippy and every test that needs no browser for the crates that changed, with the install, Vulkan and an ALSA null plugin. |
| `tools/gate extended [--wasm]` | Before a merge: also every crate that builds on those, the end-to-end tests in a headless Chromium, the audio probe, and the provenance of the tables. `--wasm` adds the wasm32 type check. |
| `tools/gate full` | Before a release: all of that for every crate, also the products, the budgets of `tools/bench_transitions.py` and the cost of the sound. |
| `python3 tools/run_scenarios.py [--mode browser\|native\|all\|tests] [FILTER...]` | Build once and run each browser scenario, native scenario module, or crate test binary in its own process and `heavy.py` lease (`--jobs`, `--bin`, `--no-build`, `--no-fail-fast`, `--no-heavy`, `--dry-run`). |

A change is what differs from the merge-base with `origin/main` (`main` where there is no origin, or `--base REV`), committed or not. On `main` itself without an origin nothing tells what changed, and the gate asks for `--base` or `--all`. The last line says how many crates it was for: `GATE-OK standard (3 crates)`. A file counts for the crate it is in and for every crate that compiles or starts it by its path; a script with all that it imports from `tools/`. `Cargo.toml`, `Cargo.lock`, `.cargo/`, `clippy.toml`, `tools/gate*` and `tools/run_scenarios.py` count for every crate, and so does `--all`. What a change in a repository beside this one touches here is not known. Until every crate has passed with those repositories as they are, in this clone, `standard` says so, and `extended` checks every crate when any of them differs from its own `origin/main` (or has no origin).

`tools/gate` remembers, for each crate and each scenario module, browser test, or crate test binary, what passed with the same content of this checkout and of the repositories beside it, the same compiler and the same installed game, so a run after a failure goes on where it stopped, and `extended` runs only what `standard` did not. Another Chromium or `wasm-bindgen` runs the steps again that start a browser, and other pictures of the game the scenarios. `scenarios`, `browser-tests` and `tests` compile once and run each unit in its own process so memory and GPU allocations are reclaimed between units; each build or unit waits for room on the machine by itself, and says how long it did, if `HEAVY` (or `HEAVY_HOME`) names the resource wrapper or it is in `../heavy`. Do not start `full` under the wrapper: what it measures needs processors of its own, and it refuses. A second gate in the same checkout is refused with exit status 75. `--dry-run` lists the steps, `--only STEP` runs one, `--again` forgets what passed. Outputs are in `target/gate`.

Tests and tools keep what they write in `target/scratch` and the profiles of their browsers in `target/web-profiles` (or `GEMDOTA_WEB_PROFILE_DIR`), never in memory. A test that starts a browser belongs in a module `chromium` of the scenarios of `gemdota2_e2e`, or of the library of `gemdota2_testkit` if it is about the browser itself: the standard gate skips those, and the extended one looks for them only there.

The engine takes timestamped events. It publishes scoped scene changes and sample-stamped sound commands independently of presentation. See [contracts](INTEGRATION.md), [status and measurements](PROGRESS.md) and [simulator needs](DOTAOSS-NEEDS.md). All installed material and derived packs stay local.
