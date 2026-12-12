# Audio · build 6997

The host supplies public occurrences, their bindings, listener grants and clock
anchors. No simulator, device, wall clock or random stream in audio logic.
For workspace integration remove the local workspace table and inherit dependencies
and lints. Only the Linux cost probe uses a host timer.

## Integration

1. Resolve VPK paths in `game/dota`, then `game/core`. Call `Cooker::load` on
   `soundevents/soundevents_manifest.vrman`, then `npc` and selected overrides
   in precedence order. Read `Book` includes and load the book's sound scripts.
   `Routing::read` takes soundmixers and the main VMIX bytes.
2. `Catalog::compile(&cook.graph, routing, roots)` follows imported programs and
   nested starts. Include selected `Book::events` and `Scape::events`. Resolve IDs
   once and keep the same catalog for each epoch. Decode selected original VSND
   bytes with `Clip::decode` off the pull thread. Pin `Media` through consumption.
3. `AudioEngine::new(catalog, epoch, perspective, seed, sample, game)` starts at
   1×. `GameTime::ticks(tick, phase_q16, hz)` uses the announced rate.
   `Time::Ui` counts output frames. `set_rate` preserves phase, holds gameplay
   and selects the installed pause mix at zero. Use `set_mix` for other mixes.
4. At a committed boundary replace the complete disclosed `View` via `project`.
   `Point` uses thousandths of a world unit. Use `set_listener` for camera changes.
   Explicitly authorize listener, point or follow. Use `None` for withheld sources.
   `submit_group` requires every member. Loss of a handle or generation revokes
   live and delayed audio. `Key` names an occurrence, role, marker and layer.
5. `submit(Cue)`, `cancel(key, reason)` and `advance(until, &media)` commit
   [current, until) without graphics. A same-sample cancel wins. Bind score
   variables via `Catalog::control`, apply authorized `set_control` values in
   millionths. Use `enter` and `cancel` per ambient placement. Raw soundscape
   waves use the install's legacy 2D or 3D stack.
6. `register_book` and `respond` take a speaker, concept and current disclosed
   facts including classname. Trigger and mute timings use measured client data.
   Resolve `drain_replies` with fresh target facts at the supplied deadline.
   `face(subject)` at the audible checkpoint shares the voice cursor across
   portrait and world. `Face::sample` emits expression, phoneme and normalized
   morph contributions using `Phonemes::read` and the clip's embedded curves.
7. Drain commands in sequence. `Mixer::new(catalog.routing().clone(), epoch, sample)`
   pulls 48 kHz f32 stereo via `pull(&media, commands, output)`. Retain the
   unconsumed suffix. For `Decision::Waiting`, insert decoded media at a recorded
   boundary or call `decode_failed`. Late clips skip elapsed source time.
   After an error restore paired engine/mixer clones or reset to a new epoch.
   Discard stale queued PCM, recreate the mixer and rebind books on a feed change.

## Evidence

Run in the standalone crate with `DOTA_DIR` pointing to game/dota.

```sh
cargo test --offline --release --all-targets --all-features -- --include-ignored --test-threads=1 --nocapture
cargo clippy --offline --all-targets --all-features -- -D warnings
cargo check --offline --target wasm32-unknown-unknown
```

31 checks passed, including 23 explicitly selected install and cost checks.
The five-hero trace covers Axe attack layers, Hook, Chronosphere, Supernova
and Duel. All 4,800 stereo frames matched bitwise at pull sizes 1, 127, 128,
257, 512, 1,024 and 4,800. Independent impulse, ramp, loop, delay, pause,
duck, visibility, voice 65, restart, checkpoint, speech and music assertions
use authored data or analytic expectations. No stored audio golden.

Native 9950X3D, release with deterministic-render, 240 pulls of 200 stereo frames.
A moving listener projection every fourth pull. Installed Chronosphere voices
and main VMIX. Times in µs, mean / p99. One shared-machine run.

| Voices | Start batch | Mix per pull | Projection change | Unchanged advance |
|---|---:|---:|---:|---:|
| 8 | 126 | 59 / 76 | 34 / 94 | 0.15 / 2.15 |
| 64 | 701 | 153 / 291 | 272 / 619 | 0.69 / 2.22 |

Reusing operator slots reduced the 64-voice projection mean from 798 to 272 µs.
The selected bank held 9 events, 4 programs, 17 clips and 7,287,260 PCM bytes.
Peak test process RSS during the probe was 65,428 KiB including VPK/cook work.

## Coverage and remaining work

- Root manifest across both mounts yielded 8,798 event names and 118 stacks.
  Three missing nested imports (Dark Carnival act 2, test and staging) appear
  in `Cooker::unavailable`. Missing explicit roots fail.
- Dota archive inventory found 75 stacks, 947 operators, 58 classes and 4 VMIX
  files. The interpreter recognizes 57 classes with partial field support.
  Unimplemented DSP includes distant reverb, Steam Audio HRTF, pitch shifting
  and procedural VSND containers. Inspect `Decision::Unsupported` receipts.
- All 26 mixgroups, 4 mixes and 13 layers load. Tests check priority, stereo
  curves, main graph, duck overlap and pause. Both soundscape scripts yield
  100 definitions and 487 entries. The phoneme table has 31 keys and 48 rows.
- Next compare real-client transcripts for gameplay bindings, operator fields,
  speech choices, DSP and replay-speed policy. The client voice limit is 64.
  Device latency, browser PCM, mobile cost and parity with Dota remain unverified.

## Trigger inventory

`Bindings::read` traverses stock NPC includes, item scripts and shared abilities.
`load` resolves a whole-install audit. For a selected match, add chosen animation
markers and Panorama sound fields, `resolve` against the mounted graph, include
`roots` in the catalog and `bind` to get typed hook IDs. The host chooses a hook
only from a projected edge or local input. `unit` suppresses a table role owned
by the selected animation. `unbound`, `missing` and `ambiguous` distinguish
unassigned rows from absent resources and inconclusive observations.

Initial install scan passed 127 enabled heroes, 1,310 distinct hero ability
definitions, 675 shared ability rows, 566 item rows and 356 units. 543 hero
definitions and 2 items specify AbilitySound. Coverage by role and missing
simulator edges are tracked below. Device and announcer integration continue.

### Disclosed voice facts and gaps

`Audience::Team` and `EnemiesOf` are explicit recipient grants. Use
`respond_ranked` with a source-priority byte, or `respond` for equal priority.
Ties preserve order, higher priority can interrupt, withheld speakers never
participate. `record_kill` folds ordered public hero-death credit at signed game
time. Only call `begin_kill_history` for a complete feed. `announce` uses the
selected book's own classname and VRR criteria. The shared group plus 42 spree
groups, six-second multi-kill window, reconnect, competing lines, fog loss and
the move/attack cooldown boundary have exact install checks.

| Role awaiting simulator input | Minimum disclosed fact, with event-time audience |
|---|---|
| Start, release, cancel, channel and shared cooldown | Stable action ID, inflictor through recovery, actual phase edges and reason, effective rate/hold, disclosed origin, aim and target |
| Flight, impact and release | Flight ID, parent action if known, every contact with point, victim and hit or miss, latch, turn and release separately from projectile end |
| Effect loops, forms, zones and linked outcomes | Per-occurrence application, activation, refresh, stack, pulse and removal with precise end reason, relation participants, winner, reward or survival, public age at first disclosure |
| Attack and movement | Swing ID, windup and cancel, release to strike/flight link, actual contact including zero damage, disclosed attack class, movement and surface marker anchors |
| Death, award and streak | Real death vs temporary removal, death disposition/transform and cause, individually credited and victim seats or explicit shared credit, public first-blood award. Gross awards already exist |
| Building warning, courier, boss and smoke | Threat start/end, building deny flag, courier team and smoke termination cause. No previous-body or hidden-boss queries |
| Upgrade and inventory feedback | Applied skill point/slot, confirmed ordinary pickup, drop or transfer with recipient, resolved item activation, proc or target outcome and location. Distinguish purchase from a cheat grant |
| Missing view, fog and reconnect | Event-time position precision independent of source visibility, per-field audience, signed unpaused game time on skipped ticks and continuity baseline. A rendered fog mask never grants audio |

AbilityCast already states effect commitment. UI, markers, music, talker selection
and audible variation remain client work. A missing sound name is an asset or
capture gap and never calls for a wire sound ID.

## Output supervision

`DeviceSupervisor::new(mixer, capacity)` owns the final mix. On a producer
thread call `produce(media, commands, committed_until)` and drain `consumed`.
One call renders up to 512 stereo frames. A single `DeviceReader` reads
preallocated atomic slots, converts sample rate and channels, advances through
starvation and counts it. Replacing an output revokes every old callback.
`reanchor` takes a restored mixer for a seek, focus change or new epoch.
Feature `native-device` enables CPAL 0.17.3 on native targets only. Call
`native` or `native_on`, prime the queue and `play`. On route loss call
`recover` outside the callback, prime and play the new generation. Four
focused tests passed including 44.1/96 kHz, mono, starvation and ring wrap.

`Media::mobile()` chooses separate 16 MiB PCM and 16 MiB encoded payload
ceilings. `with_budgets` overrides them. Transport buffers, decoder scratch,
indexes, lipsync, catalog and device rings are additional. `load` pages MP3s
larger than 256 KiB decoded. `stream` forces paging. Up to eight simultaneous
decoders keep eight 4,096-frame pages each, at most 256 KiB stereo each.
Controlled prefetch happens on the producer in `produce_streaming` or
`Media::prepare` before an offline pull. Pinned streams resist eviction.
Real music matched full decode bit for bit at four source offsets including
seek, wrap and tail. The 8× battle track test pulled 8,192 frames without a
missing page or device starvation.

### Browser

Enable `browser-device` on the web host only. Serve `web/device.js` and
`web/worklet.js` side by side over HTTPS or localhost. On the page call
`audioDevice(worker, onStatus)`. On the dedicated producer worker call
`serveAudio((rate, generation) => producer)`. A producer advances the committed
commands with `produce_streaming`, then uses `supervisor.browser(rate)`'s
`render(Float32Array)` to fill each requested block. See `examples/browser_probe.rs`.
Call `reanchor` on perspective or seek and supply the correct checkpoint in
the worker's new connection. The adapter also rebinds after focus/route changes.
The worklet uses four transferred 512-frame buffers (16 KiB). It accepts actual
quantum lengths and reports queue depth, starvation and output timestamps.

Headless Chromium over loopback with gesture-required autoplay passed startup,
forced failure, trusted retry, rebind and two 49,152-frame worker runs. The last
128-frame quantum reported 0 starved samples, 2,048 frames queued. A 92 s
music stream retained 2,963,459 encoded bytes and 262,144 PCM bytes. Per run
the producer spent 38.3 / 34.8 ms on streaming and VMIX, including first fill.
Wasm decoded 32 stock Axe voice clips (3,151,449 scalar samples) in 52.3 ms.
The headless device timestamp is diagnostic only.

Build `probe_media` as a native release example, then `browser_probe` as a
wasm32-unknown-unknown release example with `browser-device,deterministic-render`.
Run `python3 -B web/probe/check.py` with Chromium and matching wasm-bindgen.
Set `AUDIO_TARGET` to the workspace target directory when integrated.
The probe creates transient original media only in a temporary local folder.

The Linux native route test starts a child with a process-local ALSA null
configuration. It negotiated stereo at 48 kHz, played and recovered into a
new generation without opening physical speakers.

### Direct UI and actor inputs

At cook time feed layout and stylesheet resources to `Bindings::layout` and
`stylesheet`. The UI supplies the selected literal at the actual action or
style edge via `Hooks::panel_sound`. Nested timers stay in the UI.
`Bindings::animation` collects marker references. Call `Hooks::fire_marker`
on the animation lane's unsuppressed deadline and `cancel` for a sequence
change only when its marker asks. An explicit stop is scoped to the same
projected source. `speak` maps typed `VoiceEvent` and speech markers into
the same response evaluator. Local orders require the local speaker.

The independent archive scan read 946 soundevent resources (105,628 distinct
names), 1,884 layouts, 1,917 styles and all 127 enabled base models. It found
173 resolved Panorama names and 6,614 PlaySound, 30 position, 74 stop, 188
attack, 5 backstab and 448 speech markers. An empty game-selected attack
marker still needs the disclosed attack variant/SoundSet.

### Replay and ID joins

`data/replay_6997.tsv` supplements the scripts with 456 event/role rows.
`python3 tools/verify_witnesses.py data/replay_6997.tsv DUMPS` confirmed
30,530 starts in 38 public matches. It checks both directions on exact match,
tick, count and recorded caster/target class or world origin. The actor check
is class-level. Recordings establish observed relations, never visibility
grants or proof of a universal trigger. Ambiguous and cosmetic variants stay out.
An apparent Centaur movement match failed the per-tick check and was excluded.

Join the active simulator registry per typed ID space with `Hooks::registry`.
Look up each role by ID. Unknown IDs and known IDs with empty role tables are
distinct. Use `fire_at` with independently disclosed caster, target and point.
No missing source can inherit another layer's coordinates. Exact tests cover
two Duel layers and Rupture's target without its caster. The default mount
compiled 1,809 reachable soundevents and 1,749 clip references before model
and UI resources. The cook covers 585 cast keys, 15 phase-start keys, 98
item activation keys and distinct result, effect, pulse and channel rows.

### Live registry coverage

Generate the per-ID table with `cargo run --release --example fact_coverage -- PATH_TO_IDS_TXT`.
Each row shows declared behavior, active versus silent programs, required
origins and unresolved evidence. On the simulator registry used here, roles
resolved for 127/127 heroes, 292/323 unit keys, 61/61 neutrals, 560/926
ability IDs, 104/365 items and 27/1,076 effects. These are direct table
bindings. Many definitions are passive, recipes, or served through a different
edge. A missing role is not proof of silence. Of entries declaring a targeted,
no-target, point, vector or toggle behavior without PASSIVE, 161 abilities
and 32 items still lack a direct binding. No name-based substitute is used.
An attack launch has a playable table event on 125 heroes, a pre-attack on
98, a projectile impact on 65 and a death on 42, before sequence markers.
