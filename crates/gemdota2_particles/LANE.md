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
- Next are more stage semantics, GPU storage, complete-tree census and frame cost.
  No GPU evaluator, dispatcher integration or visual parity claim. Remove the local
  workspace table and point heatel at the shared dependency during integration.
