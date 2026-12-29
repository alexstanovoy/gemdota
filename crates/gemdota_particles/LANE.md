# Particles · 7.42a build 6997

## Complete trees

**17,195 / 21,570 hero roots (79.7%)**, up 1,869. Both scans compared the exact path
sets, 15,326 → 16,980 → 17,195 with zero losses. Counts include repeated, delayed
and end-cap children. All 21,570 roots parsed, expanding to 55,803 nodes.
21,038 resolved their named resources, 17,667 compiled every stage, 20,706 bound
every renderer. The intersection determines coverage. The census rejects a lower count.

Meat Hook (5 nodes, 146 slots) and Chronosphere (60, 2,910) now have zero reported
gaps. Hook uses supplied visibility and CP distance. Chronosphere uses a spiral
sphere initializer, turbulence, vector rotations and a scaled distance remap.
Installed metadata and static inspection informed the defaults. Compiler coverage
does not establish in-match hooks, CP semantics or pixel parity.

Next single blockers by complete trees are snapshot channels (91), screen shake (84)
and ground movement variants (76). Some parent-death and dynamic input variants
remain unsupported. Dependency checking now includes the stock base sprite for an
empty sprite input. An explicitly missing asset never selects a different texture.

## Integrator contract

- Cook with `bridge::compile(root_vpcf_path, &resources)`. Supply
  `bridge::Decoded::read(&resource)`, loaded VSNAPs, asset slots, sheet frame counts
  and model ASEQ indices. Typed heatel systems alone lose some KV3 parameters.
- Start one occurrence per disclosed span with a public ID and variation key for
  the match, perspective and role. Bind CPs via `binding::Bindings` or provide a
  complete `ControlPoints` sample. Mark cuts. Supply entity/socket poses, skin,
  equipment, hitboxes or volume samples as required. Use `set_terrain` for traces
  and `set_visibility` for occlusion queries. Missing inputs are counted. Where the
  game sets no more points than you do, say so with `ControlPoints::complete`: a
  function that reads another finds zero, as it does there, and no longer waits.
- CPU reference `CpuParticleSim::new(definition, start, &points)`, then
  `advance(GameTime::from_micros(t), &points)` and ordered `apply(Action)` at t.
  Game time is signed. Restore a clone and replay the same presentation history
  for seeks. `root().render` visits borrowed batches, `batch.samples()` gives CPU draws.
- Enable `compute` for `gpu::compute::Evaluator::new(device, queue, launches)`.
  `dispatch(at, samples, actions, timestamps)` uses launch-order samples and ID-keyed
  actions. Render from `output()` on the same queue. Buffers alternate. Use the
  new `spans()` after each dispatch, observe `drawable`, renderer gates and bindings.
- Independent nodes run on the device only when all numerical updates are supported.
  Host scheduling covers CPs, births, providers, deaths and dense source indices.
  Coupled nodes, world constraints and missing kernels retain CPU evaluation.
  `deterministic-render` enables compute with explicitly rounded shader sums and
  products. The compute pass uses ordered commands with no atomic slot assignment.
- The unchanged `gpu::Particle` storage ABI uses eight 16-byte rows. In order they are
  ID/parent as low-high u32 pairs, position/radius, previous/trail length, velocity/age,
  color/alpha, normal/alternate alpha, roll/speed/yaw/pitch, two u32 sequences plus
  lifetime/specular. `gpu::Program` and private command words are build-local.
- Remove the standalone workspace table and adjust the heatel path on integration.
  Keep serde on heatel and glam. Propagate the renderer's deterministic feature.

## Teamfight budget

Ten stock hero casts and opposing creep waves (three melee impacts and one ranged
shot per side), simultaneous starts, 600 samples at 240 Hz. The diagnostic inputs
move the origins over an unobstructed plane. This measures particles only.
All 180,616,320 live-row bytes matched the CPU reference across all 600 readbacks.
Product rounding alone had diverged at frame 120. Ordered sums fixed that case.

| Release, deterministic-render, 9950X3D + RTX 5090 Vulkan | p50 ms | p99 ms | Max ms | Over 4.17 ms |
|---|---:|---:|---:|---:|
| CPU simulation | 1.021 | 6.968 | 15.635 | 15 |
| CPU simulation and draw inputs | 1.340 | 8.018 | 33.397 | 32 |
| Hybrid host including upload and submit | 1.750 | 15.234 | 26.135 | 223 |
| GPU pass timestamps | 0.033 | 0.045 | 0.050 | 0 |

Shared host, synchronous verification outside timed scopes. The CPU tail misses the
240 Hz budget. No rasterization, driver readback or loading in the reported times.
53/181 nodes ran on GPU, 296,300/1,411,065 live rows (21.0%). Peak live 2,713,
9,741 reserved, 8,750 emitted, 59,060 requests over authored pool capacity, 1,282
skipped inputs. CPU state 7,627,555 B excluding shared assets. Device buffers
4,895,824 B. Upload 447,951 B/frame. More device kernels and less upload are needed.

**Pixel 10 estimate only.** Applying PERF §6 and SPEC §3.4 to desktop medians gives
3.35–5.36 ms CPU simulation plus draw inputs, 4.38–7.00 ms hybrid host and
0.87–2.07 ms compute (CPU ×2.5–4, GPU ×26–62). Chrome host would be roughly
10.50–17.50 ms at another ×2.4–2.5. These are separate scopes. Desktop contention,
integer throughput, WebGPU and thermal behavior make this a planning range only.

## Acceptance and reproduction

17 analytic and 24 install/device cases passed. The full run found one failure,
then the focused rerun passed after preserving departing parents through child
initialization. Strict Clippy and wasm32 library checking passed. The browser,
in-match hooks and a physical phone were outside these checks.

Set `DOTA_DIR` to game/dota and `HEAVY` to heavy.py. Use `--impact previous.txt`
with paths stripped of their `complete ` prefix for the per-root regression check.

```sh
export HEAVY_MEMORY_EST=3G HEAVY_VRAM_EST=1G CARGO_BUILD_JOBS=4
m=crates/gemdota2_particles/Cargo.toml
"$HEAVY" cargo test --offline --release --manifest-path "$m" --all-features --all-targets --quiet
"$HEAVY" cargo clippy --offline --release --manifest-path "$m" --all-features --all-targets -- -D warnings
"$HEAVY" cargo check --offline --manifest-path "$m" --target wasm32-unknown-unknown --all-features --lib
"$HEAVY" cargo run --offline --release --manifest-path "$m" --features deterministic-render --example teamfight
"$HEAVY" cargo run --offline --release --manifest-path "$m" --example census -- --impact
```

## Live-row migration

The instrumented baseline reproduces 600 exact frames and the 296,300/1,411,065
device rows. CPU sim+draw p99 1.069 ms, hybrid host p99 1.200 ms. The seven slowest
hybrid frames spent 0.2% off-thread on Linux. Preparing operators averaged 454 of
540 µs. The prior shared-host tail did not reproduce on this pass. The top three CPU
nodes are Chronosphere surface B (180,020), flecks (153,437), surface A (124,020).

Motion batch verified on Vulkan, 600 exact frames. Attraction, shell projection,
direction, turbulence, axis rotation and CP distance moved 632,612 rows to the
device (61 systems, 65.8% of live rows). Exact mode uses binary32 radial math,
rounded division and square root. The signed turbulence lattice retains all 64 seed
bits. Radius predicates still run before host compaction. Mean preparation fell
to 342 µs. Upload rose from 26 to 232 µs with 576,278 B/frame.

Channel batch verified 139/181 systems and 1,345,829 rows (95.4%), all 600 frames
exact. A sixth storage binding holds ping-pong unfaded alpha outside the 128-byte
render ABI. Neighbour reads use the immutable prior row plus motion through the
authored step. Host mirrors only scalars required for death checks. Alternating
whole writes and 128 KiB chunks gave upload p99 309/312 µs and host p99 1.025/1.029
ms. Retained whole writes. Most host time still goes to preparation.

In the first Linux CPU sample (216 ticks), scalar-context construction led with
16 ticks. Caching full-step rotation, retention and constant radius ranges,
compacting contiguous survivors and sharing bit-identical command streams
preserved 600 frames. Preparation p99 fell from 837 to 637 µs, CPU sim+draw
1.011 to 0.924 ms. Transfer fell 630,510 → 516,411 B/frame, yet upload p99
rose 75 → 327 µs and hybrid p99 1.086 → 1.148 ms. Measurements vary with load.

CP feedback batch verified 159/181 systems, 1,407,270 device rows out of
1,411,065 (99.73%). The scheduler also computed motion for 58,734 rows that
feed CP bounds, child births, visibility or terrain queries. The new
`Stats::motion_feedback_rows` counts that overlap. All 600 frames matched.
Alternating direct writes and reusable staging pages measured upload plus submit
p99 371 vs 524 µs. Kept direct writes. One 10.97 ms preparation outlier was
largely off-thread (running maximum 0.69 ms). The 3,795 remaining CPU rows use
both distance and plane constraints.

Distance and plane ordering completed all 1,411,065 device rows. 179/181 nodes
have device programs, the remaining two are empty containers. 62,529 rows in
36 nodes also provide motion to host consumers. All 180,616,320 bytes match
on 600 frames. CPU sim+draw p99 0.917 ms, hybrid host p99 1.215 ms, GPU p99
0.443 ms. The benchmark asserts the exact row count and zero CPU-only rows.

Coverage now 17,493/21,570 (+298, no path lost). Added VSNAP name binding,
camera shake, CP-triggered ground traces, inherited creation time and attraction
providers. The two analytic coverage checks and five installed roots passed.
Resolve `CpSnapshot::bone_names()` once with `bind_bones`, supply that snapshot
and the matching CP skin palette. Missing required influences block skinning.
`Primitive::ScreenShake` carries the camera scales and a regular Sample envelope.
The renderer handles falloff and camera application.
