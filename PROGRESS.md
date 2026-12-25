# DotaOSS client progress

**Playable native and browser presentation hosts wired over shared `gemdota2_present` + `ClientApp`.** [Run it](README.md). Both `gemdota2_native` (627 LoC) and `gemdota2_web` (346 LoC Rust + 115 LoC JS) share the same live and `.drp` replay presentation loop, retained Panorama v1 overlay with transformed/rounded clips, closed-form camera rig, terrain-depth picking, posed actors, and sample-stamped audio. [Contracts](INTEGRATION.md) · [Simulator handoff](DOTAOSS-NEEDS.md).

## Current run

- **Every stock sound of a match:** `Soundtrack` turns the facts, the view and the animations of a tick into sound, speech, score and ambience, on one path for live, recorded and local matches. Each hero and the announcer has a voice bank that joins when it arrives. The line a hero speaks moves its face in the world and on the portrait. Clips lie in on-demand bundles that no screen waits for. Every hero of a pack carries all it can say in a match. What is still missing is in [the audio lane](crates/gemdota2_audio/LANE.md).
- **Retained Panorama v1 overlay + transformed/rounded ancestor clips (preserving `G7`):** Pure fixed-point overlay draw records (`OverlayQuad`, `OverlayClip`, `OverlayMask`, `OverlayRange`, `OverlaySummary`) live in `gemdota2_gpu_types::overlay`, keeping `gemdota2_render` strictly free of any normal dependency on `gemdota2_ui` or `resvg`. `gemdota2_ui::draw::Panorama` tracks transformed and rounded ancestor clip chains; `overlay.wgsl` evaluates up to 16 ancestor clip nodes per fragment across 8 image/glyph pages. Verified on Vulkan (`transformed_and_rounded_ancestor_clips_mask_descendant_quads` and retained overlay/glyph/painter-order tests).
- **Closed-form camera, terrain depth, replay feed, and effect concealment:** `gemdota2_engine` now provides pure fixed-point `CameraRig` (keyboard pan, edge pan, zoom, hero center/follow, sampling-rate invariant) and `TerrainGrid` (`height_at`, exact fixed-point `ray_depth`), `World` replay/perspective modes (`Team` / `Spectator`), and `EffectStream` lifecycle + `authorized_origin`. `gemdota2_feed::ReplayFeed` decodes `.drp` files with keyframe seeking, pause, speed changes, and per-team fog-isolated `TeamProjector` views.
- **Shared presentation loop & tiny hosts:** `gemdota2_present::Presenter` unifies live `Wire` and `ReplayFeed` sessions, atomic GPU `Projection::publish_with` batches, posed actor animation & picking, Panorama HUD/selection overlays, interactive camera/keyboard/pointer routing, and visible-unit audio emitter grants. `gemdota2_native` mounts `winit` (minimal X11/Wayland features) + `wgpu` surface + `cpal` audio + non-blocking TCP; `gemdota2_web` mounts WebGPU canvas + WebSocket frames + `.drp` replay controls + `BrowserOutlet` WebAudio with a 115-line `client.js` using DOM `event.timeStamp` only (zero timers/rAF, `G1`-clean).
- **End-to-end ability, concealment, overlap, camera, and replay scenarios:** `gemdota2_e2e` closes Axe Berserker's Call through live server cast windup, CPU/GPU skinning, 48 kHz PCM verification, `axe_beserkers_call_owner` multi-child particle tree evaluation, and Vulkan rendering + HUD overlay; proves SoloMid fog-of-war concealment and visible -> concealed -> re-emerged handle revocation without position/effect/sound leaks; verifies overlapping casts with distinct `EffectId`s, concurrent GPU particle buffers, and concurrent audio streams; and tests live `.drp` replay pause/speed/seek/perspective isolation plus camera and terrain-depth picking.
- **Release footprints (`strip = "symbols"`, `overflow-checks = true`):**
  - Default fast release (`[profile.release]`: `opt-level = "s"` with hot crates including `gemdota2_ui`, `gemdota2_client`, `gemdota2_present` at `opt-level = 3`, `lto = "thin"`, `codegen-units = 16`):
    - `tools/product native` (`gemdota2_native`): **48,950,968 bytes (46.68 MiB)** stripped.
    - `tools/product web` (`gemdota2_web.wasm`): **29,234,289 bytes (27.88 MiB)** raw, **7,045,548 bytes (6.72 MiB)** gzipped; post-`wasm-bindgen` `gemdota2_web_bg.wasm`: **27,489,232 bytes (26.22 MiB)** raw, **7,105,224 bytes (6.78 MiB)** gzipped.
  - Compact distribution release (`[profile.release-dist]`: `lto = true`, `codegen-units = 1`, overriding `gemdota2_ui`, `gemdota2_client`, `gemdota2_present` back to `opt-level = "s"`):
    - `tools/product --dist native` (`gemdota2_native`): **24,695,400 bytes (23.55 MiB)** stripped.
    - `tools/product --dist web` (`gemdota2_web.wasm`): **19,240,337 bytes (18.35 MiB)** raw, **5,458,008 bytes (5.21 MiB)** gzipped; post-`wasm-bindgen` `gemdota2_web_bg.wasm`: **17,557,686 bytes (16.74 MiB)** raw, **5,439,272 bytes (5.19 MiB)** gzipped.
  - `resvg`, `dotaoss_server`, `gemdota2_testkit`, `snapshot`, `fixture`, and `deterministic-render` remain strictly excluded from both product profiles.

- The parent-channel proof committed in `48ae1c2` and retained through `ab2c799` looks up each child's declared parent independently. Exactly one inherited channel raises plain routes from six to seven. Both the local and effective distributions passed.
- Two new input cases passed. Quantized ground clicks, out-of-range rejection, Shift attack-move versus immediate learn, and distinct stop and hold orders. The host supplies the ally click preference explicitly.
- One live session mounted both displayed templates using the real asset queue. Shared shards decode once. The combined picking scenario passed for an own-body ground click and an enemy attack.

- Cast poses now read the elapsed beat count at the displayed cut. The sound path uses the typed release iterator. The 20 and 60 Hz fractional-beat test passed, including a withheld inflictor and recovery without a release.

- [Integrated L1](crates/gemdota2_e2e/tests/scenarios/journey.rs) passed in 2.33 s on Vulkan. One live demo server and player app cover lobby echo, stock inspection and lock, two installed actors, ground and unit input, damage, learning, a HUD cast, observed animation age, independent CPU vs GPU skinning, a 48 kHz command, the installed particle tree, delayed scene drain and leaving. The test selects a declared gesture and a diagnostic CP recipe. It proves the handoffs. Exact cue selection and full scene parity remain open.

- Installed ARROW and WASD bindings, derived Alt and Shift chords, profile conflicts and the literal backslash binder passed three tests. Only the supported gameplay, score and chat binders are imported. No commands are executed.

- `alt_ability_toggles_autocast` passed against a live Viper seat. Alt+Q sent the exact toggle order and changed the projected state. A second case rejected an aim on a rebound slot, then proved cancellation consumes an attack intent.

- An armed spell with a changed ID and unchanged revision returned the wrong refusal in a synthetic cut. A shared HUD, keyboard and issue-time binding now checks actor, slot, visibility, ID, aim, alternate action and layout revision. The failing case passed.

- Shared pointer routing checks the displayed frame, physical viewport and primary pointer capture. Inactive stock chat blocked the center ray. Gating hit testing for the inactive subtree fixed it without changing text or styling. Both live pointer and focus-change checks passed.

- The live courier delivery order carried the owner’s courier ID and displayed role slot. The server acknowledged it. Removing a role without changing the ability ID rejected both an old press and a new request. Both cases passed.

- Stock delivery button plus F2 and F3 passed on the live map. The HUD binds courier item count, respawn, delivery, burst and shield from the delayed cut. Stale bindings revoke on slot, role, owner or layout changes.

- The stock death panel now sends a body-free buyback and revokes it after return. The real demo test verified the four-second label, displayed cost, same hero after buyback, ledger tick 6 and event tick 7. An empty group panel had intercepted the click. Changed prices and different falls reject old commands. Test setup damage and gold use the verification-only feature.

- `restored_team_controls` passed through the real demo server. Both stock buttons and installed J/P shortcuts use displayed Glyph and Scan state. The session’s current scan ledger refused a second spend while the screen still showed one charge.

- Offline mix driver passed a new live case with O, Q to learn and Q to cast, and no render callback. Both stereo channels were silent before the release, produced a signal within 100 ms and matched bit-for-bit for a single pull and 127/512-frame blocks. The same check now follows the integrated path’s command assertions.

- Blocked writes lost the second opening frame. Two checks now pass for ordered retry on the same stream, no duplicate greeting and the original enqueue stamp after a one-second delay. A connection that breaks is dialed again and takes its seat back by its key. Orders that were under way are not sent again, for that still needs an authoritative command cursor.

- Live stock shop tests passed. The HEX alias led to Scythe of Vyse at 5,200 and item 260 reached inventory. Receiving Mystic Staff invalidated a held quote before presentation caught up. The updated 2,400 price issued without losing a sequence number.

## Earlier verification

| Scope | Result |
|---|---|
| One `tools/precheck` at `a703452` | 11 gate controls, product rejection, resolved dependency graphs, Rustfmt and workspace Clippy with warnings denied passed. 325 of 326 distinct Rust tests passed, including install and headless device checks. Count the isolated ALSA child once. The timing probe was intentionally filtered. |
| Correction `4ced00b` | The expanded scoreboard made the scenario's root lookup for `LevelLabel` ambiguous. Scoped it to the XP widget and kept every exact assertion. The failed test passed in 0.41 s. All 55 engine scenarios accounted for. Clippy on changed hosts and scenario passed. The wasm32 web check passed with one unused replay writer warning in the pin. |
| Subsequent lane merges | Four new asset tests and the Vulkan particle phase-order test passed. Targeted Clippy passed on affected crates and examples. Checked changed source and manifests against the nine reviewed Rust exceptions. No second suite run. |
| Local logs | `target/acceptance.log`, `target/acceptance-hud.log`, `target/acceptance-wasm.log`. No reference approvals changed. |

## Implemented paths

| Boundary | Evidence in [Rust scenarios](crates/gemdota2_e2e/tests/scenarios) |
|---|---|
| Foundation | Rust 2024, no-std engine, sealed clock ports, private stamps, bounded queue, typed command and asset handles, feature guards and sourced expectations. Host time, RNG, shader ordering and dependency gates in `tools/`. |
| Live session | `local_lobby.rs` checks chat, exact orders, learn, cast, targeted melee damage, split ticks, refusal, receipt, settlement and result. Real in-process dotaoss over private loopback. Last join opens selection. Picks precede MatchStart. The pin lacks a manual in-memory host covering lobby chat. |
| Time and input | Tests at 10–240 Hz cover p95 jitter, holds, slew, resync, pause, reconnect, seeks and 8×. A one-second stall delivers seven cuts exactly once, showing tick 2 at receipt 7. Input retains the displayed tick and rejects revoked targets and changed binding revisions. No velocity extrapolation without authorized motion. |
| UI and picking | Live stock lobby rows, card lock, HUD button geometry, team chat echo, hidden opponent gold and victory label. Tower selection and targeted cast use authored boxes, bind poses and caller-supplied ground depth. Glyph masks preserve subpixel geometry and recover on device loss. |
| Scene and effects | Every public pose checked against pre-Seat frames. Stale mount and lost-reader recovery. Installed actor, 73 sequences, authorized windup, per-vertex CPU/Vulkan comparison and direct particle buffer swaps. Skipped facts without game time cannot start an effect. |
| Sound | One duel on the real server, from the lobby to the result, [heard](crates/gemdota2_e2e/tests/scenarios/sounds.rs) live from its own seat and again from its recording by either side and a spectator. Every blow, fall, purchase, spell, line, call, bed and track is counted against what the server told. Nothing in the fog is heard, sixty orders in half a minute get a handful of answers, and Native and Web play the same samples. |
| Combat feel | [Items](crates/gemdota2_e2e/tests/scenarios/combat_feel.rs) in the six main slots, the scroll and the neutral slot go through the keys, buttons, aim, quickcast and double tap of abilities, and the simulator's own view says how each is aimed. What is refused says so in the stock line in the middle of the screen. Every payment an event tells of rings once and shows as a golden number, also when the purse is full. Hits of one kind on one target add up in white, purple or gold over the health bars. The same duel by keys and clicks looks and sounds the same on native Vulkan and in headless Chromium. |

## Merged lane heads

| Lane | Merged through | Main adaptation |
|---|---|---|
| Audio | `e76958d` → `bf6a648` → `fd1450b` → `327fa3e` → `2d4dcb5` → `2e8dd0f` → `4a25110` → `3fcbbe8` | Typed cast hooks and sample stream. Device adapters live in the hosts. A critical strike is attributed to the attacker's own ability unless an item's proc is told with it. |
| UI | `68e5e4f` → `1e5aa49` → `9ad7b3a` → `e8f3c6e` → `fe9bbae` → `b1d5c06` → `41ebb9a` → `5cc61f2` → `6d78086` → `7f4ddb4` → `ee52dc3` → `c6fd810` | Panorama [draw v1](crates/gemdota2_ui/DRAW.md), skrifa 0.44, scoped HUD controls. The engine binds roster, draft, abilities, chat and result. |
| Assets | `b0f6dcc` → `11c152b` → `f03238b` → `4295592` → `d00d077` → `256c570` → `f304da2` | Pack v6, worker completion epochs, cache, checked actor narrowing. Native dev-only particle decoder. [Delivery](crates/gemdota2_assets/DELIVERY.md). |
| Animation | `cc1c855` → `fa397c5` → `c482d52` → `7031361` → `b47bb65` → `65a9418` → `0cd44af` → `ab2c799` | Signed anchors and occurrence keys. Checked 127 heroes, one inherited channel, three inherited slots and summon declaration ownership. |
| Particles | `0bf716f` → `dc1688a` → `65df64d` → `a0b26eb` → `51a3f27` → `e04a5ed` → `03e7b36` → `85ee999` → `5284767` → `034bba7` → `7dee764` → `b43de02` | Device-independent effect IDs and signed times. Vulkan evaluator, fallback per unsupported node, 17,493 complete hero trees reported by the lane. |
| Render | `0599b4e` → `e32c642` → `9d74289` → `fc8642e` → `2459b61` → `b4fc30a` → `1e7355b` → `dd90785` → `f223cd9` → `ec25a72` | Transactional actor slots, cooked surfaces, checked WGSL math, live GPU particle spans and mask uploads. [Workloads](crates/gemdota2_render/LANE.md). |


## Measured limits

- **Deterministic Vulkan 1080p render (`frame_time`, RTX 5090, 1920×1080 + 2048 shadow, `deterministic=true`, 720 frames):**
  - 220 real cooked bodies (765,336 tris/pass), Indirect: mean **0.297 ms**, p99 **0.364 ms**, max **2.042 ms**, GPU span **0.204 ms**, **0/720 misses** at 240 Hz, 11 draws, 56.2 MB logical GPU bytes, peak process RSS **VmHWM 317.4 MiB**. Direct: mean **0.269 ms**, p99 **0.334 ms**, GPU span **0.186 ms**, 0/720 misses.
- **Deterministic Vulkan compute particles (`teamfight`, RTX 5090, 13 spells / 181 systems / 179 GPU, `deterministic=true`, 600 checkpoints = 180.6 MB bit-exact CPU==GPU):**
  - GPU host: mean **0.369 ms**, p99 **1.531 ms**, max **3.865 ms**, **0 misses** at 240 Hz. GPU compute pass: mean **0.333 ms**, p99 **0.442 ms**, max **0.473 ms**. Peak 2,713 particles / 105 batches, 7.09 MB device buffers.
- **Full vmix + projection audio (`cost_of_projected_fight_and_full_vmix_at_240_hz`, release):**
  - 8 voices: mix **56.7 µs** (p99 **60.2 µs**) + projected **26.8 µs** (p99 **30.0 µs**). 64 voices: mix **187.6 µs** (p99 **192.8 µs**) + projected **219.3 µs** (p99 **224.0 µs**), peak RSS **63.7 MiB**.
  - Before voices were mixed in spans. Side by side on a busy machine since then, 200 frames of 8 voices take a median **12.8 µs** instead of **76.8 µs**, and of 64 voices **44.9 µs** instead of **217.7 µs**.
- **Sound over late frames (Hero Demo, `index.html` in headless Chromium and CPAL on a private PipeWire, old and new side by side):**
  - Missing of some 13 s in the browser at 55 fps: **0 ms** instead of **953 ms** as it is, **0 ms** instead of **1,041 ms** with a stall of 100 ms every 1.5 s, **384 ms** instead of **1,617 ms** with one of 250 ms every 3 s. New sound begins about 64 ms ahead of the device, and frames may come up to some 150 ms apart.
  - A sound waits until the frame that raises it is mixed. If that one frame works for more than some 50 to 60 ms, the sound still loses part of its beginning, natively and in the browser. On a page that plays a recorded duel it is nothing up to 48 ms of work, at most 2.7 ms at 66 ms, and at most 37 ms at 98 ms. Sounds raised before a long frame lose nothing.
- Earlier combined render-lane fixture (1080p Vulkan + terrain) measured 2.967 ms deterministic p99 / 0 misses over 720 frames and 59.92 fps on 60 Hz desktop Chromium (`match_scene cook` requires external golden captures). **Full live interactive 240 fps end-to-end and 15 fps on Pixel 10 Chrome remain unverified.**
- The render lane’s regional lighting survey has 15 bound frames (mean ΔE2000 18.4822 → 14.9800, SSIM 0.5380 → 0.6183) and five diagnostic frames. No visual admission yet.
- Desktop [range delivery](crates/gemdota2_assets/DELIVERY.md) took 5.429–8.475 s across three full-resolution tiers. [Pixel memory figures](crates/gemdota2_assets/PIXEL.md) are estimates. No handset measurement.

## Next work and owner decisions

1. Simulator protocol items in [DOTAOSS-NEEDS.md](DOTAOSS-NEEDS.md) (in-memory deterministic host, pure `dotaoss_client` session split, observed order binding & authoritative resume cursor, signed game time, disclosed action/motion/effect/audio outcomes, cooldown totals).
2. Real-map terrain heightmap & cooked asset pack streaming into live `Presenter` sessions, plus sustained Pixel 10 Chrome and live 240 Hz end-to-end profiling.

| Owner question | Recommendation |
|---|---|
| Which observation owns a click during a stall? | Keep the implemented displayed revision, recheck authority and reject changed slots. Verify against a stalled reference capture. |
| Which simulator changes come first? | Prioritize the manual host and pure session, observed order binding, signed game time and disclosed action lifetimes. Review each [fact request](DOTAOSS-NEEDS.md) before protocol changes. |
| What should be admitted for mobile? | Test ASTC first when supported, ETC2 otherwise, with full-resolution UI. Keep both performance targets open until on-device results exist. |
