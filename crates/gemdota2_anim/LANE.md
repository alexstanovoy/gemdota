# Animation

## Integration

Drop the nested workspace. Inherit workspace lints and dependencies for heatel and glam 0.33.12 (std, default features off). Use native dev dependencies bytemuck, pollster and wgpu 30 (std, WGSL, Vulkan). Register the native example clock in the reviewed exceptions list with ID `allow:clippy::disallowed_methods` and reason `native animation timing probe only`.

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
| Cloth | Pass a visual copy of the matrices to `ClothSim::step_animated` with the sampled state at explicit game-time anchors. Keep the analytic pose for picks. Clone cloth at seek cuts and reset on teleport or loss of disclosure. Repeatability requires identical input history and solver times. |

## Action and attachment inputs

- Bind `AttackBinding::read` per rig and attack class. `start` uses ordered visible form/equipment modifiers followed by the highest inclusive range and speed tiers from unit KV. Give `Swing` the actual Q16.16 separation and effective speed, with None for withheld values. Tiers select the sequence. Timing comes only from `ActionTime`.
- Build `CastBindings` with the client’s gesture routing. Bind simulator ability or item keys to the owning script definitions at load. Start from a disclosed `CastFact`. Windup and channel resolve independently. The three explicit script playback multipliers apply once after gameplay timing.
- Keep the returned `ActiveAction` through recovery. On reported changes use `reanchor` with current progress, gain or hold. Stop by handle. All 127 bodies select attacks under both tested fact sets. The tests exercise both cast and channel routes on 1,310 merged definitions. [FACTS.md](FACTS.md) lists coverage, simulator gaps and visibility cases.
- Bind `Anchor::attachment` or `Anchor::joint` to one visible part instance and its graph. Pass the post-merge `PartPose` to `world`. Changed generation, different model and lost disclosure invalidate the socket. Tests exercise animated weapon, mount and separate arm, chain and hook anchors.

## Voice and face

- Audio owns phonemes, expression timing and the audible cursor. Adapt its `Face::sample` callback to `FacePose::sample(base, |emit| ...)`. Forward the ordered `face::Flex` channel, controller token, signed value and weight in millionths. Use an empty stream on lost voice.
- `FaceRig::read` reads the first embedded MRPH. For each mesh `FaceRig::compile` accepts its flex definitions. Expressions blend in order, visemes add in controller units and normalized morphs map through the controller range. Rules output Q16.16 weights in description order. Share one pose across world and portrait.
- Pack assets' sparse targets into `gpu::MorphPage` via `Contribution` with original vertex index, flex ID, Q16.16 position and float normal in Source space. Apply the resulting deltas before skinning on the original joints for both shadow and color.

## Render contract v1

`gpu::Batch::update` takes the current visible instances after a change. `PaletteBase` is in bones. The host owns epoch, lifetimes and disjoint destination ranges. Keep one page across updates and upload only the appended tail of immutable data. A failed update invalidates submission. Use group 0 with the following four bindings in either pipeline.

| Binding | `gpu::SHADER` entry `animate` | `gpu::MORPH_SHADER` entry `morph` |
|---|---|---|
| 0 uniform | `Batch::sample(game_time)` | `MorphPage::dispatch(count).0` after checking the result |
| 1 storage read | `Batch::assets()` shared bind, ancestor, mask and sparse clip words | `MorphPage::assets()` vertex offsets then seven-word records |
| 2 storage read | `Batch::instances()` event-rate segments and ordered layer instructions | `write_weights` contiguous per actor |
| 3 storage read/write | `palette_len()` × 48 B, three signed Q16.16 vec4 rows of model × inverse bind | Two padded Q16.16 rows per actor vertex for position and normal |

Dispatch X from `Batch::workgroups()` (256 lanes per actor) or the second result of `MorphPage::dispatch` (64 lanes). Y and Z equal one. The fixed CPU references are `PoseSampler` → `gpu::Palette::solve` and `MorphPage::delta`. The deterministic-render kernel uses integer normalization. Default verifies a floating estimate with integer products, correcting the residual before accepting the floor.

Limits per actor are 256 bones, 128 clocks, 2,048 instructions and 12 pose registers. Storage pages are limited to 128 MiB. Handle errors before dispatch. Signed Q16.16 palette rows cannot represent two clips with local positions above 47,000 inches. The CPU graph preserves those keys and the GPU packer returns `Range`. Outside the supported blend envelope domain the program returns `Unsupported`.

## Verification on build 6997

Final acceptance passed 61 release tests, including three headless Vulkan readbacks. Strict all-target Clippy and wasm32-unknown-unknown library checks passed. With DOTA_DIR pointing at game/dota, use the machine's heavy wrapper with four Cargo jobs from this crate.

- `cargo test --release --all-features -- --include-ignored --test-threads=2`
- `cargo run --release --example teamfight --features deterministic-render` and the same command without the feature for default
- `cargo run --release --features deterministic-render --example measure` for the separate native CPU workload

Sampled 13,471 sequences across all 127 enabled bodies. Verified 13,073 clips, 284 grids, 1,517 automatic layers, 293 masks, 1,112 attachments, 121 embedded facial programs and 9,362 PHYS nodes on 99 bodies. Of 1,310 merged ability rows, 1,170 omit the slot, 134 use DEFAULT, five ABSOLUTE and one ATTACK.

All 18 older PHYS rigs lacking a partition among 194 distinct unit templates passed two solver anchors. `first_position_driven()` preserves None. Inverse masses and locks select dynamic nodes across the non-static range in this case. Checks include exact beast and flying courier counts, triangle/quad shapes, swing and twist chains, mapped colliders and a named wind envelope.

Every hero-body attachment has a single resolved bone. One ignores rotation. All 13,471 sequence IK lock arrays, 127 autoplay IK lock arrays and 127 bone flex driver arrays are empty. No model evidence for an IK target was found. Runtime IK remains unverified.

Restored solver checkpoints reproduce every palette row across four movement anchors on all 99 PHYS rigs. The import checks cover 126 triangles, 120 quads, 44 twist links, 440 Kelager bends, 389 axial edges, 147 named effects and 951 cloth markers. The measured separation between interpolated opposing edge midpoints and the shared edge matched the 389 rest distances within 0.000016 inches. All 197 vortex layers and their choppiness, speed and cell limits are retained. The asset alone does not establish the field's phases or transport.

`step_animated` excludes complete unit suspension intervals even if no frames were sampled during a hold. Pass the same timestamp as the animation sample. The exact resume test passes with and without intermediate frames.

The Vulkan tests compare every output joint across long seeks, masks, interruption, suspension, model-space blends and nested directional grids. The face test compares 3,067 vertices (597 moved under the jaw control) and a silent second actor.

## Measured cost

RTX 5090, 240 independently submitted frames after 24 warmups. Scripted 5v5 action slice plus 105 melee and 105 ranged creeps. 9,590 bones. All 67,130 matrices checked at seven instants matched exactly in each mode. The pass uses 1,428,072 B of rig and selected clip data, 52,560 B of actor state, 460,320 B of palettes and a 16 B time uniform. GPU timestamps exclude upload, readback, host work, cloth, facial deformation and drawing.

| GPU animation | Median µs | p99 µs | Max µs |
|---|---:|---:|---:|
| Default with corrected estimates | 67.648 | 82.432 | 928.416 |
| deterministic-render | 88.480 | 108.768 | 1,052.576 |

CPU probe at `659d4fa` on one Ryzen 9 9950X3D thread under shared load. Ten walking heroes, 202 idle creeps, 8,850 bones and 826 cloth nodes. 1,024 frames after 64 warmups. Process RSS increased 180.5 MiB over VPK open with all clips for 11 graphs (44,168 to 229,008 KiB).

| CPU work | Median µs | p99 µs |
|---|---:|---:|
| 212 activity selections separately | 9.88 | 13.38 |
| Pose, markers and skin | 625.55 | 851.91 |
| Animated cloth | 64.55 | 84.09 |
| Combined frame | 690.38 | 932.20 |

## Next evidence

- Hook's scripted cast activity is absent from the base graph. Its override is separately selectable. Verify the actual hook, gesture placement order, driver normalization, transition curves and marker overlaps against live observations.
- The cloth solver uses rest-distance projection, swing/twist transfer, masks and directional wind. Turbulence, vortices and exact motion parity need capture evidence.
- Connect the render passes and the audio callback in the host. Browser, phone and end-to-end frame timing remain unmeasured.
- Cast audit batch 1 separates the 76 explicit `ACT_INVALID` rows as `ActivityLink::Disabled`. A disabled request returns `ActionError::Disabled` and preserves an active pose. The 130 missing model references remain distinct. Verification queued.
- Cast audit batch 2 follows declared local and shared BaseClass chains up to 16 levels, with per-field precedence and a final ability_base lookup. Explicit clears stop inheritance. Cycles produce errors. Verification queued.
- Cast audit batch 3 reads nonempty `_base` before `BaseClass` with ASCII case folding on definition keys, matching the install reader's ability-definition precedence. Verification queued.
- Install audit found 15 `_base` references. The parent rows supply ten suppressions, three plain casts and two requiring tags. The old counts described local fields. Tests now check both totals. No shared ability or parent supplied any of the 130 explicit local misses. The three new focused inheritance and suppression tests passed.
- Batch 4 separates passive defaults and attack autocasts among explicit unresolved cast names. `PassiveDeclaration` and `NeedsSwing` preserve the original token for auditing. An actual swing uses `AttackBinding`. No fallback from a cast to a guessed attack. Focused verification pending.
- Batch 5 distinguishes one inherited channel and three inherited DEFAULT slots. Both the raw and resolved distributions are checked.
- Batch 6 indexes unique declaration owners with `AbilitySources::new`. For an acting unit call `CastBindings::bind_slot` with that unit's declared slot and own graph. This resolves Fetch on the bear and Raise Dead on the troll. Duplicate foreign definitions are rejected. Focused tests and strict Clippy pass for all six batches.
