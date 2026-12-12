# gemdota2_ui

Pure Rust retained Panorama. The host applies DPR before constructing `Viewport`, supplies safe insets and maps device pointers with `point`. Layout operates in 1/64 design pixels at 1080 high. `physical` projects both edges to 1/64 device pixels.

Run from the repository root under the shared build wrapper with `CARGO_BUILD_JOBS=4`, `HEAVY_MEMORY_EST=4G` and `HEAVY_VRAM_EST=0`.

- `cargo test --manifest-path crates/gemdota2_ui/Cargo.toml --release --test geometry` checks safe-area conversion, scale, clipping and hit seams.
- `--test cascade` covers descendant + child, negation, specificity, equal priority and inline styles. With `DOTA_DIR` pointing to build 6997 game/dota, `--test install` checks ability header, classes, inheritance and @define against installed VXML and VCSS.

Mount a decoded `heatel::panorama::Layout` with `Ui::new` and a reader of compiled CSS bytes. Search game/dota then game/core (dotastyles imports split_label). `Ui::from_styles` takes predecoded styles. Mint a fresh `DocumentId` per mount. Resolve typed panel and class handles within that scope. Apply data changes in Rust, then `flush` once to update the affected ranges of `panels()`. Scripts never run.

Next are flow, glyphs and interaction. No performance measurements yet.
