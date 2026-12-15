# Render

## Host contract

1. Select `Tier::choose(adapter.features())` before fetching the pack. Request
   the selected BC, ASTC or ETC2 feature, core WebGPU limits and optionally
   TIMESTAMP_QUERY. Use a matching single-sample output view, preferably sRGB.
2. `Renderer::new(&device, &queue, config, &scene)` owns one authorized viewer
   cut. Set `epoch = Epoch::new(header.epoch)` and `first_sequence = header.sequence`.
   Rebuild on gap, projection reset, resize or device loss. The host owns
   acquisition, presentation and scheduling. Skip submission while idle.
3. `apply(Batch)` in sequence starting with the baseline. Map semantic keys
   to model pool slots. Start generations at any u32 and increase on each
   reuse. Bad changes reject the whole batch. Supply only authorized bodies
   and projected R8 sight rectangles. Fog is shading, never access control.
4. `draw(view, &output)` submits once. Use `Sample::from_q16(header.fraction)`
   or `Sample::at(time, from, to)` in signed game microseconds. Set both
   endpoints equal on a hold or jump. Positions and affine skin rows are
   signed Q16.16. Facing is in brads, with the negative half-turn tie. Clip
   matrices are column-major with depth 0..1. Poll and drain `take_timing()`
   on the host. Missing timestamps yield no value.

Model slots share all parts and a model-space palette including inverse bind.
Concatenate up to two sets of four influences, total weight 32768. Bind part
materials by index. Submit verified LOD distance intervals in whole world units.
Opaque draws precede transparent draws. Transparent ties follow model, part
and slot order. Indirect compaction uses no atomics, a per-bucket instance-buffer
offset and zero first instance. Direct uses a CPU cull and the same GPU draw
stages. Admission rejects more than 250 draws including shadows and composite.

Pages are mip-major with tight rows and separate storage and display sizes.
The shared shader supports hero masks and warp tables, global lit props,
four-colour multiblend, unlit, cutout, alpha and additive surfaces. The UI
uses an array atlas and retained quads. Supply paint-order ranges and sampled
corners in 1/64 physical pixels. `Delta::Atlas` patches a single-mip layer.

## Verification

Use the build wrapper with four jobs and DOTA_DIR pointing to game/dota.
From this directory run `cargo test --release --all-features`. To inspect the
private 960×540 diagnostic set RENDER_CAPTURE to a PNG path. No admitted golden.
The initial 12 tests and Clippy with warnings denied passed on the native release
build with all targets and features. Mean absolute fixed/float difference was
0.000134 per 8-bit channel on the five-body image.

- Naga validates WGSL and generates bind groups, storage records and assertions
  for field offsets and strides. `deterministic-render` selects integer vertex
  skin positions. Both modes use integer origins, facing and culling. Lighting,
  model rotations and rasterization stay float. Exact images are machine-local.
- `snapshot` reads resident records, ordered visible lists, arguments, depth
  and colour. Probes cover signed extremes, reuse, rollback, zero idle uploads,
  fog, cutout, off-camera casters, LOD, transparency, clipping and glyph patches.
- The install fixture follows KV Model keys for Pudge, Axe, Faceless Void,
  Legion Commander and Phoenix on build 6997. It checks 17,394 triangles,
  285 bones, a decoded BC1 texel, the VMAT cutoff, and every skinned vertex
  at an idle key against widened CPU arithmetic. Direct/indirect and fresh/reused
  devices must match exactly. A separate float comparison measures differences.

## WebGPU

```sh
cargo build --release --target wasm32-unknown-unknown --example web_probe --features snapshot
wasm-bindgen --target web --out-dir target/web target/wasm32-unknown-unknown/release/examples/web_probe.wasm
cp examples/web_probe.html target/web/index.html
```

Serve target/web on loopback or trusted HTTPS. Start with direct, then
`?mode=indirect`. Add `cadence` for 240 moving 1080p rAF samples. This
is an analytic canvas probe. Chromium 156.0.8078.129 passed both draw modes.
The first cold adapter enumeration returned null with headless Chrome.
The composited screenshot required a private headless Weston display.
There ANGLE reported the RTX 5090 and both endpoint pixels matched. The
1080p indirect probe measured 60.3 fps and 16.8 ms p99 on that 60 Hz display.
This measures browser frame callbacks for one quad. Pixel 10 is unmeasured.

## Fixed scenes

Run `cargo run --release --example frame_time --features deterministic-render`
and `cargo run --release --example frame_time`. One run per build on shared
RTX 5090 Vulkan 610.57.04 under heavy.py. The five bodies repeat in view with
continuous motion and a different idle key every eight samples. 1920×1080,
2048² shadow, 11 draws, 64 warmup + 720 measured, timestamps on, snapshot off.
Includes upload, encode, submit and a fence every frame. Measurements in µs.
GPU payload excludes host output, driver, staging and queries.

| Bodies | Mode | Fixed mean / p99 / max | Float mean / p99 / max | Fixed GPU span | Payload bytes |
|---:|---|---|---|---:|---:|
| 5 | direct | 124 / 191 / 2252 | 117 / 174 / 2056 | 34 | 46,944,788 |
| 5 | indirect | 154 / 202 / 3058 | 164 / 197 / 2109 | 51 | 46,945,068 |
| 50 | direct | 176 / 219 / 2026 | 161 / 208 / 2171 | 63 | 47,072,948 |
| 50 | indirect | 228 / 273 / 2090 | 195 / 249 / 2052 | 82 | 47,073,228 |
| 220 | direct | 365 / 2579 / 17081 | 257 / 356 / 2105 | 144 | 47,557,108 |
| 220 | indirect | 325 / 426 / 3166 | 271 / 387 / 2387 | 163 | 47,557,388 |

Final source 424681c. Fixed indirect missed 0/2160 at 4.167 ms. Fixed direct
missed 2/2160, both consecutive at 220 bodies. Float missed 0/4320. All p99
values fit. At 220 bodies, 765,336 triangles/pass, fixed indirect averaged
74,564 uploaded bytes/frame, 119.6 µs CPU to submit, 4.3 µs GPU cull,
46.4 shadow, 82.8 world, 6.1 post. Process high-water RSS was 290,948 KiB
fixed and 296,216 KiB float, including driver and fixtures. First scene
setup through first frame took 138/61 ms after device creation. Direct had
lower GPU span on all three loads. No causal attribution for host outliers.

## Integration

Replace the standalone workspace, dependency paths, lint tables and clippy.toml
at integration. The native timing exceptions in the reviewed list are
`expect:clippy::disallowed_methods` for `examples/frame_time.rs`
(`headless render timing harness`) and `examples/match_scene.rs`
(`combined scene timing harness`). Product builds reject snapshot, fixture
and deterministic-render. The animation shader source is a build dependency
too. Use the same animation features for both dependency edges.

## Connected lanes

The standalone manifest reads the GPU animation and cooked material lanes,
and the integrated particle crate. Rebase all three to workspace dependencies.
`set_animation(epoch, first, &[(id, &animator)])` installs a complete event-rate
program. `draw_at(view, game_micros, output)` computes directly into the bone
table consumed by both passes. A revoke or manual change to an owned palette
retires that program. The caller republishes the remaining owners. An installed
Axe attack passed exact palette and vertex checks at 0, 241357 and 499999 µs.

`set_particles` consumes the particle lane's 128-byte `gpu::Particle` rows
and resolved, ordered sprite ranges. `update_particles` reuses the allocation.
The lane owns emission, force integration and sheet selection. The GPU owns
bracket motion and projected, depth-tested billboard draws. A 65-row test
checks both halves of each ID, interpolated Q16.16 positions, radius, coverage,
and ordering. `Delta::Style` takes resolved tint, opacity, rim and finish
plus the viewer's outline. A separate silhouette attachment uses surface
coverage and depth. Stone, clear and invisible pixels passed the first probe.

`material::Surfaces` resolves typed VMAT links and maps distinct terrain
colour pages with authored per-layer UV scale, rotation, paint and modulation.
Water reads a preserved opaque colour and depth image before transparency.
A focused Vulkan test cooked and bound Axe, dire lava and river water via
the new assets graph and repeated exact image and depth after time changed.

## Combined fixture

`match_scene cook` built a private render fixture for the river and mid
cameras. All 17,017 world placements resolved, with 52 materials over
146,778 visible map triangles in the union of both cuts. The populated
cut adds ten default hero bodies, 12 melee and 12 ranged creeps and 750
particles across 23 sprite groups. 139 draws, 303,207 main-pass triangles.
Four VPCF roots at 375 ms supplied 1,130 live particles. The other 11
renderer groups, equipment, map emitters, grass and visibility history
are excluded. All-lit fog is an explicit input for this diagnostic.
Time-varying actors and injected CPs exercise the renderer independently
of replay decisions. Geometry and texture payloads remain local.

### Stock distance

All pixels, sRGB → CIE Lab D65 → ΔE2000. SSIM is the reference implementation
on luminance. The world region uses x=[0,1920), y=[86,842). Reference cameras
come from the actual frame metadata with build 6997's measured 829.28 px
focal length. No fitted constants from these images. Both captures fail
mean ΔE ≤3 and SSIM ≥0.95. No new golden and no reference edits.

| Capture / identity / tick | Full mean / p95 ΔE | Full SSIM | World mean ΔE / SSIM | RGB-equal pixels |
|---|---|---:|---|---:|
| 03a river vision / 402b5589b8fa78d2 / 30 | 13.434 / 30.347 | 0.6312 | 13.150 / 0.6492 | 29 / 2,073,600 |
| 01 day mid / 73f1331d93ba21cf / 35 | 16.969 / 35.552 | 0.4884 | 17.390 / 0.4742 | 2 / 2,073,600 |

The camera aligns landmark positions. River colour, cliff layers, vegetation,
tinting, illumination and missing dynamic effects differ visibly. This measures
the complete image gap under incomplete environmental inputs. It does not
isolate a shader-only residual. The three rendered images and GPU samples
repeated exactly when the deterministic fixture was resubmitted.

### Native cost

RTX 5090 Vulkan, 1920×1080 and 2048² shadows. 32 warm frames, 720 measured
samples, 240 distinct instants in a scripted second. CPU time to submit,
GPU timestamps and a fence every frame. No snapshot code, simulation or
present in the timed run. One shared-host run per build. 196,071,009 bytes
of logical GPU payload, 203 texture pages, 448 bytes uploaded per frame.

| Mode | Wall mean / p50 / p95 / p99 / max ms | 4.167 ms misses | GPU mean ms | Peak RSS KiB |
|---|---|---:|---:|---:|
| Deterministic | 0.972 / 0.788 / 1.797 / 2.967 / 3.284 | 0 | 0.548 | 769,064 |
| Shipped math | 1.054 / 0.766 / 2.671 / 3.522 / 5.188 | 3 single | 0.571 | 889,056 |

Shipped mean GPU times in µs were pose 75.6, cull 5.2, sprite motion 2.5,
shadow 54.1, opaque 196.5, water + transparency + sprites 154.7, post 8.0.
Shipped CPU to submit averaged 315 µs. Logical GPU bytes exclude the output,
driver, transient uploads and timer staging. RSS includes decoded assets.

### Chromium WebGPU

Chromium 156.0.8078.129, ANGLE Vulkan RTX 5090, private 60 Hz Weston,
1920×1080 BC. Same fixture. After 32 warmups, 240 animation-frame samples
delivered **59.92 fps**. GPU timestamps were present. No synchronous GPU
waits. Measured frame callbacks include browser scheduling. No claim about
physical scanout. All 15 native tests passed. The three captured PNGs stayed
byte-identical across the browser shader normalization change.

| ms | mean | p50 | p95 | p99 | max |
|---|---:|---:|---:|---:|---:|
| rAF | 16.689 | 16.700 | 16.800 | 16.800 | 19.800 |
| CPU to submit | 0.447 | 0.400 | 0.800 | 3.300 | 5.700 |
| GPU span | 1.723 | 1.704 | 1.769 | 1.835 | 3.473 |

Tint rejected implicit WGSL arithmetic/bitwise grouping and a redundant
tail continue in the animation instruction loop. The build reflects the
shared animation program with Naga, drops only continues at the very end
of loop bodies and emits explicit grouping on both targets.

### Pixel 10 sensitivity

No handset run. Using SPEC §3.4's 26–62× GPU factors, **the desktop WebGPU
mean of 1.723 ms scales to 44.8–106.8 ms at 1080p** or 56.6–134.9 ms when
scaling all work by 2424/1920 at phone resolution. Browser p99 projects to
60.2–143.6 ms there. CPU to submit at 1.33–2.65× is 0.59–1.18 ms on average,
already including wasm. The 15 fps / 66.7 ms budget is at risk. Native's
0.571 ms GPU mean would give a more optimistic 18.8–44.7 ms at phone resolution.
The scaling factors also multiply scheduling gaps. They cannot model thermals,
tile traffic, BC→ASTC/ETC2 changes, driver ceilings or phone memory pressure.

### Reproduce privately

From this crate with DOTA_DIR and GEMDOTA_GOLDENS set, use the host resource
wrapper. Serve only the local measurement directory on loopback. Never publish
the fixture, shader inputs or screenshots. The binary is versioned fixture
input for a trusted local development host. Production reads the asset graph.

```sh
mkdir -p target/match
cargo run --release --features fixture --example match_scene -- cook target/match/scene.bin
cargo run --release --features fixture,snapshot,deterministic-render --example match_scene -- capture target/match/scene.bin
cargo run --release --features fixture,deterministic-render --example match_scene -- time target/match/scene.bin
cargo run --release --features fixture --example match_scene -- time target/match/scene.bin
cargo build --release --target wasm32-unknown-unknown --features fixture --example web_match
wasm-bindgen --target web --out-dir target/match target/wasm32-unknown-unknown/release/examples/web_match.wasm
cp examples/web_match.html target/match/index.html
```

For `python3 -B examples/compare.py` put the reference project's
`tools/reference` on PYTHONPATH. The comparison reads only the stock
screenshots, capture metadata and two terrain outputs. Fixture v1 SHA-256
`41202d22bcb71303dafc45b0dc4648e1e35e35e26826bf49bfe4115939bbd1f3`.

## Live particle handoff

After the particle lane's compute merge, `draw_evaluated(view, t, target, LiveParticles)`
borrows its `gpu::compute::Evaluator` on the same device and queue. Call after
dispatch. Supply only permission-filtered sprites with resolved gates, sheet
frames, effect ID, system ordinal and current count. The renderer checks
epoch, identity, count and drawable flag, then gathers just these dense
ranges GPU to GPU before sampling. Unchanged groups reuse the allocation.
Ranges changing size or binding rebuild the particle pass. No CPU download in
play. Enable the particles dependency's `compute` feature and forward
`deterministic-render` for exact comparisons.

The focused Vulkan Chronosphere test matched all 2,048 checked bytes of
drawable device rows with the independent CPU simulation, including reversed
span order and alternating buffers. The test also rejects a stale draw.
Clippy and the wasm32 library check passed. The two timed runs above used
the same frozen, already emitted particle rows and live GPU sampling. Their
cost excludes the newly added evaluator dispatch and gather. The fixture
uses the first sprite sheet frame and simplified additive/alpha blending.
It still needs animated sheets, non-sprite draws, equipment, environmental
lighting and actual match visibility for visual parity.


## Fixed world comparisons, build 6997

The sweep discovers Dota captures without HUD, staged actors or setup
commands. Validate build, identity, scenario, tick, viewport and actual
eye, angles, distance and FOV before comparing. Render the terrain at the
recorded physical size, with repeated exact colour and depth. No actual
sight field or synchronized water time is supplied. The initial renderer
used full visibility, global day lighting and a fixed water instant. The
injected teamfight has no matching stock capture. Exclude it and all actor
or HUD scenarios from this world comparison. A dash means unbound provenance
and the result is diagnostic only. No stock files or approvals changed.

Run `match_scene sweep target/before` under the resource wrapper with fixture,
snapshot and deterministic-render. Then run `examples/compare.py target/before`
using the same reference metrics module. This is full-image ΔE2000 / SSIM.
The 13 bound cases have 15 frames. Five more frames are unbound.

| Scene | Identity | Tick | Before | Zones |
|---|---|---:|---:|---:|
| 01_terrain_day_mid | 73f1331d93ba21cf | 35 | 16.970 / 0.4884 | 17.261 / 0.5735 |
| 02_terrain_night_mid | 3ddaa40ff7575c59 | 31 | 22.329 / 0.5125 | 13.524 / 0.6058 |
| 03_terrain_fow_river | fdaf710d05069881 | 31 | 13.467 / 0.6294 | 14.220 / 0.6885 |
| 03a_terrain_river_vision | 402b5589b8fa78d2 | 30 | 13.444 / 0.6311 | 14.136 / 0.6915 |
| 07_river_nw | f91b4d7321ddca16 | 34 | 14.249 / 0.5926 | 13.815 / 0.6637 |
| 08_river_se1 | 3eafa163639d43ee | 33 | 17.983 / 0.5307 | 17.381 / 0.6307 |
| 09_river_se2 | 20065e4f77201e18 | 32 | 19.120 / 0.4098 | 16.767 / 0.4925 |
| 10_river_nw2 | dc9d57e7544a97c2 | 32 | 15.607 / 0.5312 | 10.663 / 0.6317 |
| 11_river_night_mid | bcd31d6b120e2c84 | 31 | 21.755 / 0.6405 | 10.913 / 0.7170 |
| 12_river_night_se1 | 4ff09246c121c33f | 33 | 22.546 / 0.5810 | 12.548 / 0.6739 |
| 13_void_west_edge | 468fef7589e6b7f1 | 32 | 21.209 / 0.5117 | 22.008 / 0.5413 |
| 14_grass_mid_jungle | — | 30 | 18.315 / 0.4328 | 16.233 / 0.5450 |
| 15_grass_radiant_jungle | — | 30 | 15.047 / 0.6079 | 18.482 / 0.6154 |
| 16_grass_bot_lane | — | 30 | 18.093 / 0.4446 | 17.041 / 0.5480 |
| 17_grass_top_lane | — | 31 | 20.307 / 0.4503 | 18.334 / 0.5400 |
| audio_ambient_day | 98e0f98676a0bec2 | 31 | 17.012 / 0.4843 | 17.349 / 0.5605 |
| audio_ambient_day | 98e0f98676a0bec2 | 330 | 16.998 / 0.4883 | 17.259 / 0.5696 |
| audio_ambient_night | 4ea4e13601a58cf8 | 31 | 22.344 / 0.5157 | 13.561 / 0.6073 |
| audio_ambient_night | 4ea4e13601a58cf8 | 331 | 22.200 / 0.5227 | 13.296 / 0.6273 |
| dota_river | — | 30 | 13.325 / 0.5975 | 13.899 / 0.6762 |

Initial causes identified by source inspection and the install inventory

- Mid and jungle lack trees. The 40 nearby tree placements included model
  instances with a default mask but no geometry from the generic reader.
- Day and night use the same global lighting despite four authored day/night
  volumes. The river uses material-local flow and omits the map flow texture.
- Multiblend omits the layer tint selectors and world UV mode. The overlay
  applies the same depth rule to coincident surfaces.
- The edge capture reaches a texture-free solid shader. Bottom lane also
  reaches crystal shader variants that the material adapter rejects.

### Wide vertices

Reused main's Upload bridge (9ea5a9e), including staging bounds, material
rollback and primitive tint. The build-6997 regression checks both exclamation
cards and bm_sky1. Their original maximum Z values are 10,402,016,256 /
30,811,383,808 raw Q16 units. All three report the expected scaling limit.
The geometry fixture checks coordinate range after the placement transform.

The first geometry correction uses the entity's body value with the asset
lane's body mask and resolves placement skins before material overrides.
All 2,394 installed tree entities specify body 1. The surveyed pine and oak
models default to mask 9 (two empty groups) and require their model group.
The fixture now selects that group through the placement, including shadow
geometry, without a tree-specific rendering branch.

### Regional lighting and surface inputs

Zones is the first corrected sweep under target/after. All 20 GPU
colour/depth pairs repeated exactly. No stock frame matched. SSIM rose
on all 20. Mid now has 56 visible materials and 120,509 triangles.
The day frames still look too dark. The largest ΔE improvements are at
night. The same visibility baseline and unsynchronized water and ambient
effects still limit the comparisons.

- Supply View.environment for the zone sample, or None for direct lights.
  The fixture normalizes ent_dota_lightinfo weights at the camera focus,
  with authored sun, specular, shadow, distance fog and veil inputs.
- Surfaces::with_water_flow takes the map's data-texture link. The shader
  uses map bounds, phased normal flows, bed depth, refraction and glint.
  Sky irradiance stands in for reflection until a mirrored view is added.
- Terrain shares the hero lookup slots for four rotated tangent normals.
  VMAT tint masks select the primary and B tints per layer. The hero path
  consumes specular scale, rim floor, warp selection and shadow order.

The arithmetic mean over 15 bound frames changed from 18.4822 to
14.9800 ΔE2000 and 0.5380 to 0.6183 SSIM in the first corrected sweep.
For side-by-side inspection save the comparator output to metrics.jsonl
in the sweep directory and run `python3 -B examples/review.py target/after`.
Open the resulting local review.html. It links both original sizes, with
no writes under the stock root.

### Exposure and untextured inputs

The installed env_tonemap_controller fixes both exposure bounds to
1.0. The fixture now reads it and checks the bounds match. This removes
an additional 1/π factor used in the first two sweeps. Ambient direction
and sky tint come from the same weighted zones. Water's three colour
vectors use the VMAT colour transfer. The world shader uses the material's
specular exponent on the reflected ray.

The edge case is global_lit_simple with F_SOLID_COLOR and g_vColorTint,
with no texture input. A constant texel compiles that authored colour.
Missing g_tColor without this flag still fails. The Faceless Void texel
test also checks exact veil and distance-fog ordering at fixed depth.
