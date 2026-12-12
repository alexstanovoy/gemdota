# Animation

## Integration

Drop the nested workspace. Inherit workspace lints and dependencies for heatel and glam 0.33.12 (std, default features off). Register the native example clock in the reviewed exceptions list with ID `allow:clippy::disallowed_methods` and reason `native animation timing probe only`.

| Step | Contract |
|---|---|
| Load | `SequenceGraph::read(&Resource)` compiles one VMDL. Keep its IDs local to that graph. `AbilityAnimation::read` accepts the DOTAAbilities block, unit block and disclosed key. `attack_point` reads the unit or base definition. Resolve activities, modifiers and parameter names once. |
| Select | `candidates` and `select` prefer most requirements, then earlier active tags, then integer weights in file order. Draw v1 uses public match ID, perspective, visible instance, occurrence, role, semantic path, ordinal and purpose. Encoding and independent vectors live in draw.rs. |
| Start | `Animator::start(slot, AnimIntent)` consumes a timestamped occurrence. One base and nine ordered overlays are independent of nested model layers. `GestureSlots` maps DEFAULT, ABSOLUTE and ATTACK to distinct client-provided indices. An absent slot stays absent. Use `Phase::Constant` for constant layers with authored suppression. |
| Time | `GameTime` is signed presented game microseconds. `Age` has 16 fractional bits. `Cycle::END` is distinct from wrap. Re-anchor a continuing handle using `ActionProgress::timing` (elapsed beats, threshold and effective beats/s) or `Rate::fit` (authored and effective points). Use revealed phase immediately. |
| Motion | `Clip::walk_rate` takes actual speed in Q16.16 inches/s. `PoseValue::turn` takes signed brads and effective limit for one step. Supply the other named drivers in Q16.16. Never reconstruct motion or action edges from snapshots. |
| Deadlines | Drain `next_marker` before later facts. At equality cancel first, then `fire` active tokens before changing drivers. Base wins ties, then overlay order, then authored traversal. Nonzero initial age skips history. For free variation schedule `next_variation` and call `vary` with current tags. |
| Lifetime | Stop by handle. Use `suspend` and `resume` on effective unit suspension and `withdraw` on lost disclosure. Clone at seek cuts. |
| Sample | `state(at)` and `PoseSampler::sample` leave playback unchanged. Local positions use i64 with 16 fractional bits because two clips exceed 47,000 inches. Scale and morph keys use Q16.16, rotations Q2.30. `BoneMatrices` computes floating-point model and skin transforms, attachments and wearable remaps. |
| Cloth | Pass a visual copy of the matrices to `ClothSim::step` at explicit game-time anchors. Keep the analytic pose for picks. Clone cloth at seek cuts and reset on teleport or loss of disclosure. Repeatability requires identical input history and solver times. |

## Verified on build 6997

36 release tests passed (10 unit, 26 install). Strict Clippy and the wasm32-unknown-unknown library check passed. Run `cargo test --release --manifest-path crates/gemdota2_anim/Cargo.toml` with DOTA_DIR pointing to the directory containing pak01_dir.vpk.

- Sampled all 13,471 sequences across 127 enabled bodies. Verified counts for 13,073 clips, 284 blend grids, 1,517 automatic layers, 293 masks, 1,112 attachments and 9,362 PHYS nodes on 99 bodies.
- The 1,310 merged script rows include 1,170 omitted slots, 134 DEFAULT, five ABSOLUTE and one ATTACK. Tests cover cast and channel references, weighted attack and idle variants, mask inheritance, interrupted fades, marker cancellation, pause, reveal, tower overlays, creep variants and cloth resets.

## Remaining evidence and scope

- Meat Hook names a cast activity missing from the base graph. Its authored override is selectable separately. Verify the actual client hook and physical gesture precedence before binding either. The simulator must supply disclosed occurrences, phase progress, effective motion and suspension.
- Verify the signed turn normalization, linear transitions over the shorter fade, alternating triangular diagonals, model-space rotation blends and overlapping marker choices against paused client observations.
- Cloth supports direct nodes, parent anchors, rods, capsules, spheres, ground, stray limits, bases, reverse offsets and polar fits. Remaining work includes twist and surface constraints, collider filtering, cloth effects and comparison with captured motion.
- Live server adaptation, client transcript comparison and the render lane’s in-frame dispatch remain integration work.

## Native release measurement

`cargo run --release --manifest-path crates/gemdota2_anim/Cargo.toml --example measure` with DOTA_DIR. The example alone uses Instant. Register its single documented exception at integration.

Probe commit `ceb2d67`. One CPU thread on Ryzen 9 9950X3D under shared load. 10 walking heroes, 202 idle melee creeps, 8,850 bones and 826 cloth nodes. 64 warmup frames then 1,024 samples at indexed 240 Hz. Process RSS rose from 43,680 KiB with the VPK open to 228,344 KiB (+180.3 MiB, peak 228,344 KiB). Includes all clips for 11 graphs, actor state, palettes, scratch and allocator retention.

| Work | Median µs | p99 µs |
|---|---:|---:|
| 212 activity selections separately | 9.65 | 12.84 |
| 10 walking hero poses and skin | 74.65 | 114.34 |
| All 212 poses, markers and skin | 590.19 | 829.95 |
| Cloth | 60.68 | 75.54 |
| Complete CPU frame including cloth | 650.95 | 903.60 |

Synthetic CPU workload. No replay, GPU, mobile or whole-client performance claim.

## Voice and face

- Audio owns the full voice cursor, VSND, VCD and phoneme lookup. For each displayed speaker pass its ordered stream to `FacePose::sample(base, |emit| ...)`. Map each audio Flex to `face::Flex` with the identical channel, controller token, value and weight in millionths. Supply an empty stream on silence or lost voice.
- `FaceRig::read` loads a model's MRPH. `FaceRig::compile` accepts each mesh's Flex. Use `FacePose::weights` in MRPH order for the world and portrait before skinning. Three tests verify the installed jaw rule, expression order, signed ranges and release.

## GPU integration

`gpu::Batch` packs immutable rig and clip words, event-rate segment instructions and per-instance palette offsets. `gpu::Palette` produces the renderer's three signed Q16.16 rows per bone from the analytic pose. Two packing tests passed.

The deterministic-render Vulkan readback test now passes on the RTX 5090 for all 158 bones across ten times, including rate 4/3, long reveal, turn grid, masked gesture, crossfade and suspension. The shader uses four bindings (uniform, immutable words, actor words, writable bone rows) with one 256-thread workgroup per actor. Native dev-only dependencies are wgpu 30 Vulkan/WGSL, bytemuck and pollster.

Older PHYS uses `Cloth::first_position_driven() -> Option<usize>`. With no suffix boundary, inverse masses and goal locks select dynamic nodes over the entire non-static range. The unit test enumerates 194 distinct model paths, loads all 18 lacking this field and solves two cloth anchors on each. The neutral beast and flying courier keep their exact installed node and rod counts.

`gpu::MorphPage` accepts the assets lane's sparse Source-space contributions (flex ID, original vertex index, Q16.16 position and normal in float). Write controller-rule outputs with `write_weights` in actor order. `MORPH_SHADER` entry `morph` emits two padded Q16.16 rows per vertex (position and normal deltas). Apply before the vertex's original joint palette in shadow and color passes. Vulkan test compared every vertex of an installed mesh (597 of 3,067 moved for the jaw), plus a silent second actor.

GPU probe on RTX 5090, 240 independently submitted frames after 24 warmups. Scripted 5v5 cast/attack slice plus 105 melee and 105 ranged creeps, 9,590 bones. At `243e78f`, deterministic-render took 88.480 µs median, 108.768 µs p99 and 1,052.576 µs maximum. All 67,130 matrices compared at seven instants matched exactly. Raw float normalization drifted by up to 805 Q16.16 units. The default path now verifies and corrects its estimate with wide integer products. It measured 67.648 µs median, 82.432 µs p99, 928.416 µs maximum and zero mismatches on the same workload. GPU bytes include 1,428,072 for resident selected clips and rigs, 52,560 event-rate state, 460,320 palette and 16 per frame for time. No upload, CPU work, readback, cloth, facial morphs or drawing in these timestamps.

Model-space masked rotation blending now runs on the GPU using joint ancestors in parent order. The Vulkan readback matches every joint across nine instants of both an upper-body mask and a nested 3×3 directional grid.

PHYS now projects authored triangle and quad rest distances (including diagonals), transfers swing and twist along node chains, and filters sphere, capsule and oriented-box collisions through tree masks and vertex maps. Two new tests cover six surface/twist rigs and two mapped rigs. This is a presentation approximation pending capture comparison.

`AnimState::cloth_cues` samples current markers by clip age. `ClothSim::step_animated` applies direct stiffening, ground offsets and named PHYS wind/stiffness with per-node maps and overlay weights. It reports unresolved requests. The install test checks the selected wind effect's token and exact peak, tail and end. Wind is directional only. Turbulence and vortices remain unverified.

Roster check reads the embedded face programs for all 121 enabled bodies carrying MRPH and rejects silently omitted operations. Batch uniforms reject an age overflow before submission. A held sample remains valid.
