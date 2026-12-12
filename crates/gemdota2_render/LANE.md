# Render lane

A standalone Rust 2024 crate. Remove the local `[workspace]` and rebase the
native test dependency on the workspace copy of `heatel` during integration.
No runtime VPK or simulator dependency.

## Contract in progress

The host owns display scheduling, surface and device recovery. A renderer owns
one viewer epoch, immutable geometry and material pages, instance and palette
slots, and the projected fog mask. The engine supplies ordered deltas and an
explicit sample in signed game microseconds. It determines authorization,
pose and visible lifetimes. A new projection baseline replaces the scene.
The renderer never reconstructs play from motion.

## Verification plan

Compare stable GPU compaction and fixed interpolation against a CPU reference,
exercise install data and analytic probes on Vulkan, then check WebGPU.
Measure release and deterministic builds separately. No frame golden admitted.

`Scene` borrows homogeneous texture arrays, VMAT parameters and model pools.
One slot spans all body parts of a model. `Batch` carries an epoch, contiguous
sequence from zero and generational slot changes. Supply complete palette rows
(model × inverse bind), signed Q16.16 origins, a shared `Sample::at` bracket,
column-major clip matrices and projected R8 fog rectangles. A hold or teleport
uses the same transform twice. No timing depends on a particular tick rate.

## Progress

The build validates WGSL with Naga and reflects typed bind groups, POD field
offsets and strides. The first install probe read the five declared default
bodies (17,394 triangles and 285 bones), base colours, alpha-green normals
and masks directly from build 6997. The test follows the script's Model key.
The GPU pipeline and measurements are pending.

## Native path

`Tier::choose(adapter.features())` selects BC, ASTC or ETC2. Request its feature
and optionally TIMESTAMP_QUERY, with WebGPU core limits. Call
`Renderer::new(device, queue, config, &scene)`, `apply(batch)` and
`draw(view, output_view)` once per requested frame. The renderer submits once.
Poll from the host and drain `take_timing()` when enabled. Uploaded bytes count
queue writes after load. `resident_bytes()` counts logical texture and buffer
payload, excluding output, driver overhead, staging and queries.

Indirect uses one compute group per bucket, stable compaction without atomics,
zero indirect first instance and an offset instance buffer. Direct is a
non-compute path using the same vertex and fragment stages. Both keep material
pages and geometry resident. Shadow and scene share cutout, pose and transforms.
Only adjacent parts with equal model, material and LOD are merged.
`deterministic-render` selects signed fixed-point GPU skin position arithmetic.
Both builds use fixed origins and conservative integer culling. Lighting,
quaternions, surface filtering and rasterization remain GPU floats.

The Vulkan probe passed on RTX 5090 (driver 610.57.04) with
`cargo test --release --features deterministic-render,snapshot --test render --test install`.
It checks all 17×9 pixels and depth bits, 130-slot compaction order, update
rollback, fog, depth, palette replacement, reused slots, direct vs indirect,
and zero idle uploads. `snapshot` also checks uploaded tables and arguments.
Next are install-backed frames, browser verification and profiling.

`--test stock` loads all five declared bodies, full-resolution BC mip chains
and idle keys through native test-only heatel adapters. It asserts actual draw
ranges, visible indices, rasterized coverage, repeated bytes after a second
sample and equality to a fresh device and CPU-compacted draws. A separate
float-skin comparison measures channel differences. Set `RENDER_CAPTURE` to
a private PNG path to inspect the 960×540 diagnostic. Equipment, full animation
graphs and world lighting are outside this fixture. The first capture showed
bright highlights. VMAT warp inputs still need connecting.

New probes pass for every vertex of the five bodies at their second idle key.
`Renderer::samples(id)` in `snapshot` runs the real transform and skin kernels
against the resident buffers and compares in tests to widened Rust arithmetic.
Weights now match the assets lane's two 4-influence sets (sum 32768).
Page bytes are mip-major, including all layers. Pass both physical storage
and display extents. The material path now consumes Fresnel and diffuse lookup
pages and blend floors. Rerun the private capture during acceptance.

`Scene.overlay` reserves a homogeneous array atlas and quad capacity.
Use `Delta::Quads` in paint order to append or overwrite changed ranges and
`TruncateQuads` to shorten the list. Supply transformed corners and clip edges
in 1/64 physical pixels from the same UI sample as hit testing. The final pass
blends the UI after world exposure. The retained overlay Vulkan probe passes
full-image order and clipping, rollback, 96 bytes for one changed quad, zero
idle bytes and empty paint. One atlas array and rectangular clips so far.

## Browser probe

Build the shipped float path with test-only readback. Use a matching
`wasm-bindgen` CLI and serve the output on loopback or trusted HTTPS.

```sh
cargo build --release --target wasm32-unknown-unknown --example web_probe --features snapshot
wasm-bindgen --target web --out-dir target/web target/wasm32-unknown-unknown/release/examples/web_probe.wasm
cp examples/web_probe.html target/web/index.html
```

Open the page for direct instancing, then `?mode=indirect`. Both passed
512×256 WebGPU readback on Chromium 156.0.8078.129. The probe checks a
two-workgroup-width slot pool, a hidden slot, midpoint, skin, depth and fog
edges on the canvas. A cold first adapter enumeration returned null under
headless Chrome. The actual device request after enumeration succeeded.
On the private headless Weston display, ANGLE reported NVIDIA RTX 5090
and the presented black-to-red ramp passed both endpoint probes. Headless
Chrome without a compositor gave an invalid screenshot despite good readback.
Pixel 10, mobile packs and on-device cadence are unverified.

## Fixed workloads on this machine

RTX 5090 Vulkan, 610.57.04. 1920×1080, 2048² shadow, 11 draws, one submit.
The harness repeats the five body meshes in view, moves each on a bracket
and publishes an authored idle key every eighth sample. 64 warmup frames,
720 timed, one GPU fence per frame, pass timestamps on. No snapshot feature.
Includes queue uploads and CPU encode. Excludes startup, present, maps,
wearables, effects, UI, animation sampling and game simulation. Shared host
under heavy.sh, four build jobs, no isolation. Values in µs, one run per build.

| Bodies | Mode | Fixed mean / p99 / max | Float mean / p99 / max | Fixed GPU span | Payload bytes |
|---:|---|---|---|---:|---:|
| 5 | direct | 103 / 162 / 1806 | 173 / 1912 / 3902 | 34 | 46,944,788 |
| 5 | indirect | 135 / 215 / 1964 | 222 / 1639 / 4496 | 51 | 46,945,068 |
| 50 | direct | 157 / 206 / 2058 | 157 / 228 / 2323 | 63 | 47,072,948 |
| 50 | indirect | 159 / 236 / 2285 | 197 / 245 / 2262 | 82 | 47,073,228 |
| 220 | direct | 239 / 363 / 2411 | 283 / 919 / 5839 | 144 | 47,557,108 |
| 220 | indirect | 255 / 395 / 2263 | 310 / 420 / 3220 | 163 | 47,557,388 |

Fixed missed 0/4320 at 4.167 ms. Float missed two single frames. At 220 bodies,
765,336 triangles/pass, fixed indirect averaged 74,564 uploaded bytes/frame,
4.3 µs cull, 46.3 shadow, 82.8 world, 6.1 post. Process high-water RSS was
307,764 KiB fixed and 295,464 KiB float, including the driver and fixtures.
First device-warm scene setup through first frame was 104/83 ms. Direct was
cheaper on these small bucket counts. Use direct for the initial phone probe.
These measurements cannot establish end-to-end cadence on any target.

Reproduce from this directory with DOTA_DIR set and the host build wrapper.
Run `cargo run --release --example frame_time --features deterministic-render`
and `cargo run --release --example frame_time`. See the example for exact inputs.

New probes pass the signed Q16.16 map extremes, inclusive endpoint and exact
LOD boundary with an off-camera caster. A decoded BC1 endpoint from the
installed Faceless Void material matched the sampled sRGB pixel. At its VMAT
cutoff an opaque fragment had retained partial coverage. Opaque fragments
now write full alpha after passing cutout.

The mixed-material test caught a pass ordering error when an opaque bucket
followed a transparent one. All opaque draws now precede alpha/additive draws.
Transparent ties keep caller order by model, part and slot. No distance sort
is inferred. The test checks order, depth and removal of the top layer.

The renderer accepts the shared cut directly. Start each `Scene` at
`first_sequence = header.sequence` and apply that batch first. Use
`Epoch::new(header.epoch)`, `Sample::from_q16(header.fraction)` and
`Transform { origin: [x,y,z], facing, ..Transform::IDENTITY }`. Brads follow
the negative half-turn tie. Interpolation floors negative motion exactly.
The engine adapter owns semantic key to model-slot mapping. Slot generations
can start at zero and must increase on each reuse. A readback probe passed
with sequence 722, generation 0, both signed coordinate extremes and a half turn.
Admission also checks core binding, dispatch, layer, mip and payload limits.

`Delta::Atlas` replaces a whole-block rectangle of one single-mip overlay
layer. The R8 glyph test changed two texels with four uploaded bytes and
proved that an invalid later patch rolls back the entire batch.

The example page also accepts `?cadence` (or `?mode=indirect&cadence`) for
240 moving canvas samples at 1080p, reporting rAF intervals separately from
correctness. This is a diagnostic quad, not the mobile acceptance workload.
