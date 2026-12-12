# Animation

Standalone until integration. Replace the temporary heatel path with the workspace dependency and drop the nested workspace.

- `Timing` consumes signed presented game microseconds, an unwrapped age with 16 fractional bits and an integer gain ratio. Domain changes, discontinuities and seeks belong to the host. `Cycle::END` is distinct from wrap.
- `DrawKey` v1 takes only public match, perspective, visible instance, disclosed occurrence, role, semantic path, ordinal and purpose. See draw.rs for encoding and vectors.
- Four focused Rust tests pass in release. Use `cargo test --release --manifest-path crates/gemdota2_anim/Cargo.toml` with `DOTA_DIR` set to the directory containing pak01_dir.vpk.
- Next work covers installed graph compilation, segment and marker decisions, pose sampling, attachments, cloth and measured frame cost. No frame or memory result yet.
