# Particle evaluator · 7.42a build 6997

## Integration

1. Call `bridge::compile(root_vpcf_path, &resources)` at cook time. Paths have the
   uncompiled extension. `Resources::system` returns `bridge::Decoded::read(&resource)`
   with any loaded VSNAP in `.system.snapshot`. Supply nonzero asset slots, sprite
   sequence frame counts and model ASEQ indices. Typed heatel systems alone lose some
   KV3 parameters. An absent resource or unimplemented stage is reported in `Coverage`.
2. Dispatch one `CpuParticleSim::new(definition, Start, &points)` per authorized occurrence
   and disconnected visible span. Supply the public occurrence ID and a stable variation
   key derived from match, perspective and role. Child declaration, emitter and birth
   ordinals partition draws. Equal-time births use file order. No event inference.
3. Use `binding::Bindings::sample` or supply the complete `ControlPoints` sample directly.
   Bind named components, entity/socket poses, offsets, parent frames and visible endpoints.
   Mark teleports with `mark_cut`. Supply bones, snapshots, equipment and `geometry::Terrain`
   when required. Missing model or terrain inputs cannot create substitute geometry.
4. Call `advance(GameTime::from_micros(t), &points)` in order, then `apply(Action)` at that
   instant for freeze, release, stop, drain, end cap or destroy. Repeated times do no work.
   Restore a clone and replay the ordered suffix for seeks. Float presentation integrators
   require the same sample history. The smallest authored maximum step bounds a tree.
5. `root().render(|batch| …)` borrows renderer parameters, assets and particles.
   `batch.samples()` evaluates CPU draw inputs. `metrics()` and per-node counts cover
   births, skipped inputs, overflows, live particles, bounds and state storage.
   `gpu::Program::compile(&definition)` encodes this same program into preorder system
   and instruction buffers plus 32-bit argument words. `gpu::State::capture` exposes
   controls, emitter counters, particles and history for readback comparison.
   The layout is internal to one build. No GPU kernels or framebuffer output in this crate.

Remove the standalone manifest's workspace table and adapt its relative heatel path
when integrating. Keep serde enabled on heatel and glam.

## Measured coverage

All 83,716 VPCFs in the main package parsed. Each file is also a candidate root.
Every child occurrence counts, including repeats, delays and end caps. Each column
requires the whole tree to pass that check. The last column requires all three checks.

| Roots | Expanded nodes | Dependencies resolved | Stages compiled | Renderers bound | All checks |
|---|---:|---:|---:|---:|---:|
| Heroes · 21,570 | 55,803 | 21,045 | 15,908 | 20,258 | 15,326 (71.1%) |
| Package · 83,716 | 250,425 | 78,735 | 51,635 | 71,834 | 47,346 (56.6%) |

| Probe | Nodes | Slots | Remaining stage occurrences |
|---|---:|---:|---|
| Meat Hook | 5 | 146 | 3 visibility remaps, 1 CP distance |
| Chronosphere | 60 | 2,910 | 2 vector rotations, 2 turbulence forces, 1 spiral sphere, 1 previous-particle difference variant |
| Supernova egg | 20 | 679 | 0 |
| Duel ring | 26 | 1,072 | 0 |
| Duel victory | 7 | 481 | 0 |
| Berserker's Call | 1 | 192 | 0 |

These are compiler checks. Asset resolution checks package entries and referenced
metadata. Trigger evidence, in-match CP sources and units, GPU execution and visible
output are unverified. A compiled class can still have unverified parameter semantics.

## CPU cost

Six simultaneous roots, 600 frames at 240 samples/s on the 9950X3D, release, shared host.
The probe injects CP values, a moving origin and a plane. Timing excludes loading, startup,
metric collection, rasterization and GPU work.

| µs/frame | Mean | p50 | p99 | Max |
|---|---:|---:|---:|---:|
| Simulation | 274 | 293 | 374 | 479 |
| Draw inputs | 82 | 86 | 107 | 160 |
| Combined | 356 | 379 | 477 | 586 |

5,480 reserved slots, 2,226 peak live, 2,322 peak draw samples, 65 peak batches.
4,674,872 B owned CPU state including reserved storage, excluding shared programs,
host assets and allocator overhead. 356,576 B packed GPU program buffers.
5,673 births, 3,536 culled, 3,998 rejected at authored pool capacity, 1,184 skipped
evaluations, 4,276 unsubmitted batches. This is a partial workload.

## Reproduce

From the repository root with `DOTA_DIR` set to game/dota and `HEAVY` set to heavy.sh.
Passed 18 install and 15 analytic tests, strict Clippy and wasm32 library checking.

```sh
export HEAVY_MEMORY_EST=1G HEAVY_VRAM_EST=0 CARGO_BUILD_JOBS=4
manifest=crates/gemdota2_particles/Cargo.toml
"$HEAVY" cargo test --manifest-path "$manifest" --release --offline --all-targets --all-features --quiet
"$HEAVY" cargo clippy --manifest-path "$manifest" --release --offline --all-targets --all-features -- -D warnings
"$HEAVY" cargo check --manifest-path "$manifest" --offline --lib --target wasm32-unknown-unknown
"$HEAVY" cargo run --manifest-path "$manifest" --release --offline --example census -- --all --frames \
  pudge_meathook faceless_void_chronosphere phoenix_supernova_egg legion_duel_ring legion_commander_duel_victory axe_beserkers_call
```

Pass just a system stem to `census` for per-node diagnostics. Next address unsupported
sprite inputs and snapshot channels, the two incomplete probes, then compare GPU
aggregates on identical histories and verify actual bindings and visuals against captures.

## Second pass

The initial hero census now ranks each remaining class by roots with that single
blocker. Run the census with `--impact` and save its `complete` paths. Passing
a previous list as the next argument rejects the loss of any earlier complete tree.
The starting set contains 15,326 paths. The renderer's 128-byte Particle row stays fixed.

The five-node Meat Hook tree and the sixty-node Chronosphere tree now compile through
GPU program encoding. Supply the visible fraction via `ControlPoints::set_visibility`
or `Bindings::set_visibility` before sampling occlusion-dependent effects. A missing
query suppresses that batch. The installed sprite-card default texture applies to an
empty layer only. Dedicated checks cover the defaults, mapped angles, strength,
alternate alpha and Hook visibility. No trigger or pixel claim is implied.

## Compute interface

- Enable `compute` to construct `gpu::compute::Evaluator` on the render device and queue.
  `deterministic-render` enables compute and rounded binary32 shader products. Both
  use the same typed stage definitions, game-time scheduler, CPs and birth order.
- Supply `Launch` records once. `dispatch(at, samples, actions, timestamps)` takes the CP
  sets in launch order and actions by public effect ID. It submits a compute pass
  without waiting. A rejected input or interval leaves the previous frame intact.
- Render from `output()` on the same queue. Consecutive submissions alternate buffers.
  `spans()` maps (effect ID, preorder node) to (first row, count). Respect `drawable`,
  the node's renderer gates and bound assets. The output is also COPY_SRC for tests.
- The render ABI stays at eight 16-byte rows per particle. In order these are
  ID and parent as u32 pairs, position/radius, previous/trail length, velocity/age,
  color/alpha, normal/alternate alpha, roll/speed/yaw/pitch, two u32 sequences plus
  lifetime and specular. There are no pointers or external handles in a particle row.
- Independent leaves use the device only when the entire numerical operator list is
  supported. Their position, velocity, roll, fades and other live attributes persist
  there. The host resolves births, providers and death predicates, and supplies
  stable source indices. Coupled nodes, world constraints and unsupported kernels
  remain CPU-evaluated. `Stats` separates device rows, all rows, arithmetic commands
  and bytes uploaded. Shader verification and teamfight cost follow below.

Ten stock spell roots and two waves of three melee impacts and a ranged shot ran
for 600 samples on Vulkan. All 180,616,320 bytes of the 128-byte rows matched
the CPU reference. Rounding products alone had missed one position bit at frame 120.
The exact shader now preserves ordered sums too. The second scan gained 1,654
complete hero trees and lost none of the previous set. The floor is now 16,980.
