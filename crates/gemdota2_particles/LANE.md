# Particles

- `bridge::compile("…vpcf", &impl Resources)` takes validated heatel systems in file order.
  The host loads snapshots into the systems, resolves typed assets and supplies sheet lengths.
  `Coverage` counts the expanded tree, including repeated, delayed and end-cap declarations.
  Inspect missing children, unresolved assets, stage and renderer gaps separately. This checks
  program support only. The dispatcher owns trigger evidence and permission to show an effect.
- Per public occurrence call `CpuParticleSim::new(definition, Start, &points)`, then
  `advance(game_time, &complete_cp_sample)` at ordered events and frame samples.
  Signed microseconds include pregame. Freeze, stop, drain, end cap, release and destroy
  via `apply` at the current instant. Restore a clone and replay the same suffix for seeks.
  The operator integrator uses the authored maximum step. Exact replay needs identical
  presentation sample history. No internal tick rate, host clock or ambient RNG.
- `root().render(callback)` visits borrowed batches. Missing render assets and unsupported
  stages never generate substitute geometry. `metrics()` reports reservations, live particles,
  drops, skips and owned state bytes. Per-node counts and dense birth IDs remain inspectable.
- Build 6997, `DOTA_DIR` set to game/dota. Ran `cargo test --manifest-path
  crates/gemdota2_particles/Cargo.toml --release --offline --test install` via heavy.sh.
  Three cases passed, including all five §6 tree counts, absent/cyclic children and pause.
- Next are more stage semantics, complete-tree census and frame cost.
  No GPU evaluator, dispatcher integration or visual parity claim. Remove the local
  workspace table and point heatel at the shared dependency during integration.

The census example accepts system stems for a diagnostic dump, or scans all hero roots
without arguments. Distance/plane/path constraints, path maintenance, axis twist, signed
angles and sprite-sheet lifetimes now use authored parameters. Two further install cases
passed (`--test install -- duel_victory chronosphere`), including CP2.x with a Y-only
negative control, 200 particles at 200 ms and 32 particles at 150 ms.

`gpu::Program::compile(&effect.definition)` emits 16-byte-aligned systems and instructions
plus 32-bit arguments, using the CPU stage types directly. Stable preorder indexes every
occurrence. `gpu::State::capture` exports dense attributes, transforms and birth IDs for
readback comparison. Two further checks passed (`--test install -- gpu_layout hook_checkpoint`)
including independent decoding of Chronosphere's four-particle root burst and both ends
of a moving 16-link Hook path after checkpoint replay. No shader dispatch was tested.

`binding::Bindings` samples named values per axis, visible span endpoints and entity/socket
poses into the same CP input. Use a separate occurrence per disclosed span. Sample-once,
follow, cuts and parent-space offsets are explicit. Supply the map through
`ControlPoints::set_terrain` (or the binding set). A missing trace is counted and the
particle omitted. Two binding and terrain cases passed (`hook_binding ripple_projects`).

`batch.samples()` evaluates authored paint, size, UV distance, trail endpoints, decal
selection, light intensity, model choice/scale and status attributes without a draw-list
allocation. The consumer owns camera projection, sheet lookup, tessellation and shading.
Verified the Duel burst's 200 live particles, zero-length trails at birth and 200 stock
trails 1 ms later. Without the texture, no batch. Without CP3, no particles. A separate
Duel case checks delayed and end-cap children, drain and repeated stops.

The resource entry point is `bridge::Decoded::read(&heatel::Resource)`. Return this
from `Resources::system` after loading its optional `.system.snapshot`. It preserves
literal child groups, previous-particle distance parameters and authored CP rotation.
The world ping group and lightning remap pass independent build 6997 checks. A typed
heatel system alone can be converted with `.into()`, with lost parameters reported as gaps.

The full Supernova egg tree compiles with its sheet data, and the inherited pose follows CP1.
Five analytic cases verify continuous births across a cut, the area of a repeating fade,
the 5,000-particle limit and explicit overflow count, end-cap-only emission and easing.

Emission merges by birth time then file ordinal. Local variation keys use the exposed
occurrence, child ordinal, emitter ordinal, emitter-local requested birth and stage index.
Two more analytic checks passed for independent interleaved draws and 137 births over
241 uneven intervals. Neither frame index nor storage slot participates in the key.

`Resources::model_sequences` resolves candidate names against actual model ASEQ order.
The full Duel ring compiles, including the banner's secondary sequence. Model placement
binds to host hitboxes, bones or mesh samples. Missing input and an exact joint-space
placement passed (`duel_ring_resolves absent_model_drops`).

Axe Call matches raw KV3 child order and stage accounting. Three further analytic cases
verify authored stop boundaries, cadence-independent decay and GPU rows with distinct
birth and current attributes. `gpu::History` and `gpu::Emitter` share dense slot and stage
order. External entity, mesh, terrain and equipment data remain host responsibilities.

First scan and CPU measurement, before the next coverage pass. The package scan counts
each .vpcf_c as a root, compiling its complete reachable tree. 21,570/21,570 hero roots
parsed and 13,552 had no reported gaps. One package parse failure out of 83,716.
The six-root probe peaked at 2,226 live particles and 4,490,944 owned state bytes.
Combined simulation and render-input p50/p99 were 402/725 µs over 600 samples.
The scene supplies diagnostic CP values and a plane, with no inferred game hooks.

Added warp timing, radius-relative offsets, saved segmented paths, glow, noise, percentage
remaps and supported world collisions. Axe Call now has no flagged compilation gaps.
The one failing package file used a literal group with inactive map metadata. Its check
passes together with rejection of dynamic and fractional group inputs and a bounce case.
