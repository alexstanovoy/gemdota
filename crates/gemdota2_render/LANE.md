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
All 12 tests and Clippy with warnings denied passed on the native release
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
RTX 5090 Vulkan 610.57.04 under heavy.sh. The five bodies repeat in view with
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

## Integration and remaining work

Drop the local workspace and clippy.toml. Inherit workspace dependencies
(including native test-only heatel and heatel_dota) and lints. Register the
single `expect:clippy::disallowed_methods` in `examples/frame_time.rs` with
reason `headless render timing harness`. Product builds reject both probe features.

The host still needs to connect animation segments to palette changes,
particle batches, equipment, map lighting and Panorama paint. Water/refraction,
cubemap/status shading, curved clips and multiple UI atlas pages remain open.
Costs exclude these, simulation and display. Pixel 10, mobile pack fidelity,
full-client cadence and visual parity are unverified.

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

First deterministic capture repeated exactly. The stock distance check
uses the two 6997 camera records at 1920×1080 and the reference project's
CIEDE2000 and SSIM. River frame mean 13.434 / 0.6312. Mid mean 16.969 /
0.4884. Both fail the scenario targets. No admission. Chromium's first
attempt rejected an ambiguous expression in the upstream animation WGSL.
