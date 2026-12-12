# DotaOSS client

**Acceptance at `a703452`** One `tools/precheck` run. All 11 gate controls, guard checks, resolved graphs, formatting and workspace Clippy passed. Of 326 distinct Rust cases, 325 passed and the expanded scoreboard made the scenario's unscoped level lookup ambiguous. Scoping each lookup to its own widget fixed the remaining case. Only the broken test ran again, with the existing exact text, geometry and input checks intact. Includes all 55 engine scenarios. Count the isolated ALSA child once. One timing probe was intentionally filtered.

Targeted Clippy on both hosts and the changed test passed after making both product dependency checks visible in all configurations. The final wasm32 web check passed with the pinned replay writer warning. Local logs are `target/acceptance.log`, `target/acceptance-hud.log` and `target/acceptance-wasm.log`. Later lane changes receive targeted checks.

| Implemented | Check |
|---|---|
| Rust 2024 workspace, sealed monotonic clock ports, shared scene keys, sourced scenario expectations | Targeted Clippy and `regressing_port_never_rewinds_the_clock` passed. |
| Match-rate playout, 3-second arrival window, p95 jitter, bounded slew and holds, catch-up, snap, reconnect, playback controls | Eight `scenarios::playout` tests passed at 10–240 Hz, including a server pause and one resync across 100 same-instant receipts. |
| Bounded event queue, stable ties, late rejection, overflow count and wakeups | `scenarios::queue` passed. |
| Viewer-scoped history, signed clock, event-only skips, Q16.16 transform brackets | Five `scenarios::world` checks passed. Holding at a missing bracket avoids guessing motion. |
| Presented input handles, target visibility and binding checks | `scenarios::input` passed for exact aim and invalidated epochs, including a same-ability rebind. |
| One event-driven ClientApp and a pinned Seat adapter. Lobby, filtered chat, complete ticks, command admission, observed order tick and bounded outbox | Two `scenarios::feed` tests and core Clippy passed. The pin warns about an unused replay writer method with the writer disabled. |
| In-process two-player lockstep server over framed loopback. The last join starts selection. Server picks precede MatchStart on this pin. | `join_chat_start_select_and_play_a_live_solo_match` passed in 0.17 s. Checks lobby, chat echo, hero, selection, movement, attack-move, learn, cast event and leave. |
| Second two-seat scenario at the demo map starts | `displayed_enemy_receives_a_targeted_melee_strike` passed in 0.06 s. Exact spawn positions, attack target, one launch and one damage event. Hero Demo requires cheats enabled. No cheat orders. |
| SceneReader publishes ordered instance lifetimes and transform changes per cut | Two `scenarios::scene` tests passed. Independent CPU reconstruction, delayed consumers, lost history and fresh baselines. |
| Engine to mixer using the audio lane | `a_projected_marker` with deterministic-render passed in 0.12 s. Installed attack soundevent with three simultaneous layers and a 50 ms child. Absolute samples at 1× and 8× without frames. No gameplay trigger claimed. |
| Shared wire adapter, headless native lobby probe (`ADDRESS NAME`) and WebClient socket callbacks | Frame round trip plus trailing-data refusal passed. Wasm32 check passed. Neither host displays a client yet. |
| Coarse host clocks | `coarse_clock_callbacks` reproduced a dropped reply. The wire now preserves causal order on equal readings and rejects actual clock regression. Lockstep catch-up also passed after a one-second host stall. |
| Scripted network | `one_stalled_frame` passed in 0.07 s. A one-second stall delayed six ticks, each handler ran once. The reader reproduced every public pose from the independent pre-Seat records. Receipt reached tick 7 while presentation held at tick 2. |
| Snapshot and optional extras are staged until Events. Orders continue against the last complete tick. | `an_input_between_snapshot_and_events` passed using the real server. |
| Order boundaries | `refusal_receipt_and_settlement` passed. A refused spell used no sequence number. The server acknowledged the next order before tick 2 and reported its settlement in tick 2. |
| Match end | A real opponent leave produced the winning side and blocked postgame orders. The abort scenario preserved its reason and cleared pending traffic. |
| Negative checks | Eleven source and graph controls passed individually. Eight Rust clock exceptions. Two JS workers have six clock reads each and the render probe has two. Both render HTML probes have one animation frame callback. Rustc rejected both forbidden product features through the shared guard. |
| UI to server | `live_stock_hud` passed. Level and clock text match, health follows the displayed record. The exact list-local rectangle is retained. A click in the captured ability image sends the observed slot through real admission. An unchanged bind has zero dirty work. |
| Scores and victory | `live_scoreboard_binds` passed in 0.43 s. Both players and heroes, only local gold, no work on rebinding, cleared rows on close and a server-confirmed Radiant victory. |
| Glyph bindings | `installed_glyphs_share` passed. Exact stock cap bytes, physical bounds, UVs, tint and one upload for two occurrences. Page exhaustion, font-set mismatch and device loss covered. Full HUD composition remains open. |
| Match chat | `live_team_chat_appears` passed in 0.46 s. Localized channel, sender retained at receipt, literal user text, no line before echo or extra dirty work. |
| Stock draft | `selecting_and_locking` passed with the full live pool, localized hero names, inspecting a card, lock, ordered pick and ready frames, and the first confirmed hero. |
| Stock room | `a_live_lobby_binds` passed. Roster on the two sides, local name and remote join after the stock transition. Title and host are caller-supplied. |
| Timestamped asset publication | `completion_is_an_event` rejected a replaced mount’s late shard and exposed the new bytes at the scheduled instant. |
| Range file | `range_responses_share` passed with the current schema. Host and engine share one verified index. The [lane delivery probe](crates/gemdota2_assets/DELIVERY.md) measured desktop Chromium loopback loads of 5.429–8.475 s for the full working set. No device upload. |
| Animation inputs | `disclosed_edges_get` passed against the installed model’s eligible sequence set. Separate keys may select the same variant. `a_live_windup` verified the disclosed spell’s installed gesture and cast point. |
| Voice to face | `the_committed_voice` passed. Shared cursor at 96 ms. Revoking the emitter clears all 45 flex weights. |
| Audio hosts | CPAL null-device reopen and stale callback tests passed. Browser worker and AudioWorklet adapter checked for wasm32. No physical output. |
| Effect inputs | `particles_use_signed` passed. A skipped event without an authorized game time does not start an effect. |
| Particle device | `gpu_readback_matches_all_128_bytes` passed with deterministic-render. Shared effect types moved out of the compute crate and a graph control bars it from the engine. |
| Renderer projection | `--test projection` with deterministic-render and snapshot passed. Checks failed upload retry, reuse, stale input, idle suppression and exact XY/yaw. |
| Server to audio | `live_cast_commit` passed in 0.27 s. Typed cast hooks, installed AbilitySound, authorized follow, exact occurrence and sample. Independent caster and target grants passed. Trigger parity with Dota remains open. |
| Server to assets to animation | `a_disclosed_template` with `cook` passed in 0.83 s including a cold one-body in-memory fixture. Confirms 73 installed sequences, matching rig lengths and wrong-template rejection. |
| Fixed-point picking | Three new `cook` scenarios passed for a live tower selection, an aimed cast confirmed against the picked enemy, and invalid viewport rejection. Analytic camera, authored box sets and bind poses. Non-box hit shapes are explicitly unsupported. |
| Headless device path | `live_bracket_and_cooked_skeleton` with `render` passed in 1.08 s. A live transform, cooked material, original rig and palette reached Vulkan. Diffuse warp now uses the same linear lookup role on cook and render. |
| Animated GPU readback | `every_animated_vertex` passed in 0.95 s for a specified half-cycle pose against independent widened CPU arithmetic. No image or golden. |
| Timing publication | `delayed_input_samples` and `rendering_at_arbitrary` passed. Scene cuts carry their own mapping. An older timestamp sees only records then received, intersected with current visibility. |

Next up are scene and FX bindings. The second render merge passed the new combined multiblend, water and hero test, 65-particle and selection test, and installed GPU palette test. Verify the stock camera, terrain depth, posed picking and overlap priority against the reference. See [integration](INTEGRATION.md) and [simulator needs](BOTA-NEEDS.md).

| Lane | Merged through | Main adaptation |
|---|---|---|
| Audio | `e76958d` → `bf6a648` → `fd1450b` → `327fa3e` → `2d4dcb5` → `2e8dd0f` → `4a25110` → `3fcbbe8` | Soundtrack and sample stream. Install checks passed for disclosed outcomes, origins, pulses, phases, loops and releases. Qualified attack procs need simulator support. |
| UI | `68e5e4f` → `1e5aa49` → `9ad7b3a` → `e8f3c6e` → `fe9bbae` → `b1d5c06` → `41ebb9a` → `5cc61f2` → `6d78086` → `7f4ddb4` → `ee52dc3` → `c6fd810` | Stock HUD with typed actions and signed clock. Settled layout, font raster, retained paint, captured tooltip, arrow rebinding and full-HUD draw checks passed. Icons, item actions, dead HUD and authoritative team credit remain open. |
| Assets | `b0f6dcc` → `11c152b` → `f03238b` → `4295592` → `d00d077` → `256c570` → `f304da2` | Mount and worker completion events, epoch cancellation. Cache behind `cook` or `cache`. Opaque ETC2 upload, color/alpha/normal and range isolation checks passed. Pack v6 preserves wide coordinates and N-way flex inputs. Both new checks passed. The actor uploader refuses positions requiring extra scaling. Native dev-only particle decoder. Four new coverage, snapshot and sound tests passed after acceptance. |
| Animation | `cc1c855` → `fa397c5` → `c482d52` → `7031361` → `b47bb65` → `65a9418` → `0cd44af` → `ab2c799` | Signed game time, distinct occurrence keys and explicit base precedence tested. 127-hero routing and all gesture slots verified, including one inherited channel and three inherited slots. Both summon declaration checks passed. |
| Particles | `0bf716f` → `dc1688a` → `65df64d` → `a0b26eb` → `51a3f27` | EffectStream mints public effect IDs only at known game instants. Removed all three argument-count exemptions. Visibility, child bursts and volume placement covered. Lane reports 17,195 complete hero trees. |
| Render | `0599b4e` → `e32c642` → `9d74289` → `fc8642e` → `2459b61` | Transactional model slot mapping, epoch and bracket transfer. Both timing examples have counted clock exemptions. Product excludes the combined fixture. Direct particle transfer passed the CPU comparison through both buffer swaps. |

The render lane at `424681c` measured 220 bodies in 2.579 ms p99 direct (two consecutive missed frames) and 0.426 ms p99 indirect with deterministic-render. This excludes maps, wearables, effects, UI, animation, simulation and display. See its [workload](crates/gemdota2_render/LANE.md). The combined fixture at `9d74289` missed both visual checks (river 13.434 / 0.6312, mid 16.969 / 0.4884 mean CIEDE2000 / SSIM). The build checks the animation math mode and normalizes WGSL. The combined desktop probe measured 2.967 ms deterministic p99 (0 of 720 over 4.167 ms) and 59.92 fps in 60 Hz desktop Chrome. Missing equipment, some effects, UI, simulation and native presentation prevent a full workload claim. Both 240 fps here with deterministic-render and 15 fps in Pixel 10 Chrome remain unverified.

**Owner decision** During a stall, target the last displayed binding and reject changed or revoked targets on issue. Recommended until measured against the reference client.

Run `tools/precheck` after sourcing the unit environment for final acceptance. It checks sources, resolved graphs, formatting, Clippy, scenarios, wasm and product guards.
