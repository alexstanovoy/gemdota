# DotaOSS client progress

**First path complete in Rust.** [Run it](README.md). The native lobby probe and web socket callbacks share `ClientApp`. Neither host presents a complete playable match yet. [Contracts](INTEGRATION.md) · [Simulator handoff](BOTA-NEEDS.md).

## Current run

Final acceptance awaits the owner’s finish signal for both active lanes. Only new and broken cases run until then.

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

- Blocked writes lost the second opening frame. Two checks now pass for ordered retry on the same stream, no duplicate greeting and the original enqueue stamp after a one-second delay. Reconnection still needs an authoritative command cursor.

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
| Live session | `local_lobby.rs` checks chat, exact orders, learn, cast, targeted melee damage, split ticks, refusal, receipt, settlement and result. Real in-process bota over private loopback. Last join opens selection. Picks precede MatchStart. The pin lacks a manual in-memory host covering lobby chat. |
| Time and input | Tests at 10–240 Hz cover p95 jitter, holds, slew, resync, pause, reconnect, seeks and 8×. A one-second stall delivers seven cuts exactly once, showing tick 2 at receipt 7. Input retains the displayed tick and rejects revoked targets and changed binding revisions. No velocity extrapolation without authorized motion. |
| UI and picking | Live stock lobby rows, card lock, HUD button geometry, team chat echo, hidden opponent gold and victory label. Tower selection and targeted cast use authored boxes, bind poses and caller-supplied ground depth. Glyph masks preserve subpixel geometry and recover on device loss. |
| Scene and effects | Every public pose checked against pre-Seat frames. Stale mount and lost-reader recovery. Installed actor, 73 sequences, authorized windup, per-vertex CPU/Vulkan comparison and direct particle buffer swaps. Skipped facts without game time cannot start an effect. |
| Sound | Exact 48 kHz layer starts at 1× and 8×, live cast roles, independent emitter grants, voice-to-face cursor and revocation. Native null output and browser adapter checks. |

## Merged lane heads

| Lane | Merged through | Main adaptation |
|---|---|---|
| Audio | `e76958d` → `bf6a648` → `fd1450b` → `327fa3e` → `2d4dcb5` → `2e8dd0f` → `4a25110` → `3fcbbe8` | Typed cast hooks and sample stream. Device adapters live in the hosts. Pulse and proc attribution need simulator support. |
| UI | `68e5e4f` → `1e5aa49` → `9ad7b3a` → `e8f3c6e` → `fe9bbae` → `b1d5c06` → `41ebb9a` → `5cc61f2` → `6d78086` → `7f4ddb4` → `ee52dc3` → `c6fd810` | Panorama [draw v1](crates/gemdota2_ui/DRAW.md), skrifa 0.44, scoped HUD controls. The engine binds roster, draft, abilities, chat and result. |
| Assets | `b0f6dcc` → `11c152b` → `f03238b` → `4295592` → `d00d077` → `256c570` → `f304da2` | Pack v6, worker completion epochs, cache, checked actor narrowing. Native dev-only particle decoder. [Delivery](crates/gemdota2_assets/DELIVERY.md). |
| Animation | `cc1c855` → `fa397c5` → `c482d52` → `7031361` → `b47bb65` → `65a9418` → `0cd44af` → `ab2c799` | Signed anchors and occurrence keys. Checked 127 heroes, one inherited channel, three inherited slots and summon declaration ownership. |
| Particles | `0bf716f` → `dc1688a` → `65df64d` → `a0b26eb` → `51a3f27` → `e04a5ed` → `03e7b36` → `85ee999` → `5284767` → `034bba7` → `7dee764` → `b43de02` | Device-independent effect IDs and signed times. Vulkan evaluator, fallback per unsupported node, 17,493 complete hero trees reported by the lane. |
| Render | `0599b4e` → `e32c642` → `9d74289` → `fc8642e` → `2459b61` → `b4fc30a` → `1e7355b` → `dd90785` → `f223cd9` → `ec25a72` | Transactional actor slots, cooked surfaces, checked WGSL math, live GPU particle spans and mask uploads. [Workloads](crates/gemdota2_render/LANE.md). |


## Measured limits

- The [render lane](crates/gemdota2_render/LANE.md) measured 2.967 ms deterministic p99 and zero misses over 720 frames on the 1080p combined Vulkan fixture. Desktop Chromium delivered 59.92 fps on a 60 Hz display. Timing excludes full simulation, UI, equipment, live particle dispatch and native presentation. **240 fps end to end and 15 fps on Pixel 10 Chrome remain unverified.**
- The render lane’s regional lighting survey has 15 bound frames (mean ΔE2000 18.4822 → 14.9800, SSIM 0.5380 → 0.6183) and five diagnostic frames. SSIM improved across all 20, but day mid mean ΔE2000 went from 16.970 to 17.261 while night mid improved from 22.329 to 13.524. No visual admission. The earlier timing figures predate this shader and live FX gather.
- Desktop [range delivery](crates/gemdota2_assets/DELIVERY.md) took 5.429–8.475 s across three full-resolution tiers. [Pixel memory figures](crates/gemdota2_assets/PIXEL.md) are estimates. No handset measurement.

## Next work and owner decisions

1. Finish the native and web presentation loop, stock atlas images, transformed clips, HUD controls, posed picks and terrain depth. Keep the native and browser logic in the same application.
2. Close one ability through authorized animation, control points, sound, child systems and rendering. Then exercise concealment and overlapping lifetimes. Continue the replay feed beyond the existing clock controls.
3. Measure the complete deterministic workload and sustained Pixel 10 Chrome workload, including frame tails, simulation rate, misses and memory.

| Owner question | Recommendation |
|---|---|
| Which observation owns a click during a stall? | Keep the implemented displayed revision, recheck authority and reject changed slots. Verify against a stalled reference capture. |
| Which simulator changes come first? | Prioritize the manual host and pure session, observed order binding, signed game time and disclosed action lifetimes. Review each [fact request](BOTA-NEEDS.md) before protocol changes. |
| What should be admitted for mobile? | Test ASTC first when supported, ETC2 otherwise, with full-resolution UI. Keep both performance targets open until on-device results exist. |
