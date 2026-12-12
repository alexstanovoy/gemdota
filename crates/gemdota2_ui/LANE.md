# gemdota2_ui

Pure Rust retained Panorama. The host applies DPR before constructing `Viewport`, supplies safe insets and maps device pointers with `point`. Layout operates in 1/64 design pixels at 1080 high. `physical` projects both edges to 1/64 device pixels.

Run from the repository root under the shared build wrapper with `CARGO_BUILD_JOBS=4`, `HEAVY_MEMORY_EST=2G` and `HEAVY_VRAM_EST=0`.

- `cargo test --manifest-path crates/gemdota2_ui/Cargo.toml --release --test geometry` checks safe-area conversion, scale, clipping and hit seams.
- `--test cascade` covers descendant + child, negation, specificity, equal priority and inline styles. With `DOTA_DIR` pointing to build 6997 game/dota, `--test install` checks ability header, classes, inheritance and @define against installed VXML and VCSS.

Mount a decoded `heatel::panorama::Layout` with `Ui::new` and a reader of compiled CSS bytes. Search game/dota then game/core (dotastyles imports split_label). To compose native widgets use `Document::from(layout)`, then `register(widget_layout)` per root tag. The native sheet follows only its instances and descendants. `Document::snippet(layout, name)` selects an XML snippet. `Ui::from_styles` takes predecoded styles. Mint a fresh `DocumentId` per mount. Resolve typed panel and class handles within that scope. Apply data changes in Rust, then `flush` once to update the affected ranges of `panels()`. Scripts never run.

`Ui::new(id, viewport, layout, read)` computes the initial table. Each `flush()` reports dirty work. Consume `changed()` before the next flush. Rows have stable IDs, parent, ordinal, attributes, style (typed, plus expanded declarations), rect, inherited clip, content extent, scroll and effective opacity, visibility and hit flags. Traverse `paint_order()` for drawing, `hit_test(viewport.point(x,y))` for targeting.

- `--test layout` covers fit, fill, wrap, clipping, scrolling, hit order, dirty sibling reflow and 300 idle frames.
- `--test install four_ability_buttons` uses four installed button templates under the installed ability list. Its list, four slot, well and image rectangles match the build 6997 HUD dump in list-local coordinates.

Load language tables with `Locale::extend` and share via `set_locale`. Bind scoped `text_var` or `integer_var` handles. Missing tokens/values produce no text. Substitutions are literal. The install scenario switches between five ability names through the stock patterns and checks the captured Axe name and level.

`Fonts::add(family, weight, italic, bytes)` registers an installed face. Share the immutable set with `set_fonts`. Label glyphs are visual-order baseline positions relative to `geometry.content_box`. Uncovered characters count as missing. `--test text` checks hhea/hmtx/cmap-derived numbers, wrapping, fallback, bidi and cached glyphs at 4K.

`geometry.rect` is the layout box. Apply `geometry.transform` to points or use `geometry.bounds()` for the projected extent. Retain the clip chain (`clip_parent`) for rounded or transformed ancestor clips. The hit path inverts precisely these maps. `--test layout transformed_child` checks the nested case.

`present(UiTime::from_micros(t))` samples transitions then commits pending bindings at t. Time cannot regress. `flush()` commits at the current instant. `has_motion()` signals pending motion. Size/position, opacity and planar transform transitions use absolute timestamps. The layout tests cover an interrupted slide, uneven samples, hits during motion and a delayed width change.

`pointer(at, source, event)` resolves one primary mouse/touch pointer, focus, hover and capture. Native controls bind `ActionId::new(key,revision)`. `is_current` checks the presented binding. Check the authoritative revision again before issuing any game command. The layout tests cover lost touch, stationary hover and slot rebinding. No performance measurements yet.
