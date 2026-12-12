# gemdota2

The first playable sequence runs as a Rust scenario against a real two-seat bota server in the same process. The native binary is a lobby probe. The browser host exposes framed socket callbacks and audio output. A complete interactive match window remains open.

## Run the first path

Use the prepared sibling checkouts for bota `9bdf4d86`, heatel and dotadem, the local build 6997 install and a Rust 2024 toolchain. From this repository in the prepared workspace run

```sh
. ../wip/gemdota2-core/env.sh
export CARGO_BUILD_JOBS=4 HEAVY_MEMORY_EST=5G HEAVY_VRAM_EST=0
"$HEAVY" cargo test --locked --profile test-release -p gemdota2_e2e \
    --test scenarios join_chat_start_select_and_play_a_live_solo_match
```

The scenario opens a private loopback listener, joins, chats, fills the last seat, locks both picks, moves, attacks a point, learns, casts and leaves. `displayed_enemy_receives_a_targeted_melee_strike` checks an attack on another player through damage. Both use manual presentation time.

For the complete presentation scenario including cooked models, stock UI, audio, particles and Vulkan vertex checks, run
```sh
HEAVY_VRAM_EST=1G "$HEAVY" cargo test --locked --profile test-release -p gemdota2_e2e \
    --features render --test scenarios join_chat_pick_move_attack_and_cast_through_the_live_presentation
```

| Command after sourcing the environment | Purpose |
|---|---|
| `tools/product native` | Guarded native release. The lobby probe takes `ADDRESS NAME`. |
| `tools/product web` | Guarded wasm32 release. Browser callbacks take microseconds from a single time origin. |
| `HEAVY_MEMORY_EST=12G HEAVY_VRAM_EST=1G tools/precheck` | Final acceptance with the install, Vulkan, ALSA null plugin and wasm32 target. The script enters the resource wrapper itself. |

The engine takes timestamped events. It publishes scoped scene changes and sample-stamped sound commands independently of presentation. See [contracts](INTEGRATION.md), [status and measurements](PROGRESS.md) and [simulator needs](BOTA-NEEDS.md). All installed material and derived packs stay local.
