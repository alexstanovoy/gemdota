# gemdota2_ui

Pure Rust retained Panorama. The host applies DPR before constructing `Viewport`, supplies safe insets and maps device pointers with `point`. Layout operates in 1/64 design pixels at 1080 high. `physical` projects both edges to 1/64 device pixels.

Run from the repository root under the shared build wrapper with `CARGO_BUILD_JOBS=4`, `HEAVY_MEMORY_EST=4G` and `HEAVY_VRAM_EST=0`.

- `cargo test --manifest-path crates/gemdota2_ui/Cargo.toml --release --test geometry` checks safe-area conversion, scale, clipping and hit seams.

Next are stock layout loading, cascade, flow, glyphs and interaction. No performance measurements yet.
