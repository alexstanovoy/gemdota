# Animation

Standalone until integration. Replace the temporary heatel path with the workspace dependency and drop the nested workspace.

- `Timing` consumes signed presented game microseconds, an unwrapped age with 16 fractional bits and an integer gain ratio. Domain changes, discontinuities and seeks belong to the host. `Cycle::END` is distinct from wrap.
- `DrawKey` v1 takes only public match, perspective, visible instance, disclosed occurrence, role, semantic path, ordinal and purpose. See draw.rs for encoding and vectors.
- `AbilityAnimation::read` takes the global DOTAAbilities block, unit block and public key. Preserves cast, channel, gesture omission vs DEFAULT/ABSOLUTE/ATTACK, level points and defaults. `attack_point` reads the unit or base. Meat Hook's scripted cast is absent on the base rig. Its override needs independent binding evidence.
- `SequenceGraph::read(&Resource)` compiles a model, including typed sequence and clip references, ordered layers, per-bone inherited masks, pose grids and complete marker metadata. Resolve activities and active modifier names once. `candidates` and `select` prefer the most requirements, then earlier active tags, then weight in file order.
- `PoseInputs` accepts signed Q16.16 drivers. `PoseValue::turn` uses signed brads and effective limit for the same step. Bind the installed parameter by name. There is no velocity or yaw history.
- Clips store sparse Q16.16 scale and morph keys, i64 translations with 16 fractional bits (two installed clips exceed 47,000 inches), Q2.30 rotations and authored ground speed. `BoneMatrices` builds Source-space model and skin transforms, weighted attachments and wearable remaps in reusable storage.
- `PoseSampler::layer` samples and combines a sequence and its nested grids, masks and auto-layers. Scratch size derives from validated depth.
- `Animator::start(slot, AnimIntent)` records a disclosed occurrence. Re-anchor the same handle on phase or gain changes using `ActionProgress::timing` (beats) or `Rate::fit` (effective points). Stop by handle. `state(at)` and `PoseSampler::sample` are read-only on the animator. Clone the animator at a seek cut.
- One base and nine overlay tracks. `GestureSlots` takes distinct overlay indices from client binding data. The install alone does not establish their order. Transitions are linear over the shorter authored fade, with explicit snap and interruption support.
- Queue `next_marker()` and call `fire(token)` before forwarding its borrowed payload. Drain markers before a later fact. At equality cancel first, then fire active markers before changing pose drivers. Base wins ties, then overlay order, then authored traversal. A start at nonzero age skips history.
- `ClothSim::new` borrows the compiled PHYS rig. Step on explicit game-time anchors with a visual copy of the analytic matrices. Clone at seek cuts, reset on loss of disclosure or teleport. The solver uses dynamic nodes, parent anchors, rods, capsules, spheres, ground, stray limits, bases, reverse offsets and polar fits. It does not implement every PHYS constraint or cloth effect.
- Build 6997 coverage test loads 127 enabled bodies, samples all 13,471 sequences and checks 13,073 clips, 284 grids, 1,517 automatic layers, 293 masks, 1,112 attachments and 9,362 PHYS nodes on 99 bodies.
- Use `suspend` and `resume` for effective unit suspension, `withdraw` on loss of visibility. The host decides when those facts apply.
- World-space blends use model-space rotations and local translations. Tests also cover the full-pose tower overlay and six unmodified melee-creep attacks.
- For free variation schedule `next_variation` and call `vary` with the current tags. A constant overlay uses `Phase::Constant`. The suppression marker's boolean is evaluated at the sampled time, including late reveals.
- The 1,310 merged script rows retain 1,170 omitted slots, 134 DEFAULT, five ABSOLUTE and one ATTACK. Triangular grids alternate diagonals to join the neutral center.
- Thirty-two focused Rust tests pass in release. Use `cargo test --release --manifest-path crates/gemdota2_anim/Cargo.toml` with `DOTA_DIR` set to the directory containing pak01_dir.vpk.

## Native release measurement

`cargo run --release --manifest-path crates/gemdota2_anim/Cargo.toml --example measure` with DOTA_DIR. The example alone uses Instant. Register its single documented exception at integration.

One CPU thread on Ryzen 9 9950X3D under shared load. 10 walking heroes, 202 idle melee creeps, 8,850 bones and 826 cloth nodes. 64 warmup frames then 1,024 samples at indexed 240 Hz. Process RSS rose from 43,680 KiB with the VPK open to 228,344 KiB (+180.3 MiB, peak 228,344 KiB). Includes all clips for 11 graphs, actor state, palettes, scratch and allocator retention.

| Work | Median µs | p99 µs |
|---|---:|---:|
| 212 activity selections separately | 9.65 | 12.84 |
| 10 walking hero poses and skin | 74.65 | 114.34 |
| All 212 poses, markers and skin | 590.19 | 829.95 |
| Cloth | 60.68 | 75.54 |
| Complete CPU frame including cloth | 650.95 | 903.60 |

Synthetic CPU workload. No replay, GPU, mobile or whole-client performance claim.
