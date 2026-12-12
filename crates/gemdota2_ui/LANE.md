# gemdota2_ui

Retained CPU Panorama in Rust. No clock, I/O, JS, simulator or GPU in UI logic. Assets stay in the install. Engine code owns widget behavior and supplies observed facts.

## Integration

| Step | Interface |
|---|---|
| Load | Decode VXML with `heatel::panorama::read_layout`. Use `Document::from(layout).at(time)`, `register(widget_layout)` by root tag, or `Document::snippet(layout, name)`. Native sheets apply only to their subtrees. |
| Mount | `Ui::new(id, viewport, document, read)` accepts compiled stylesheet bytes. Search game/dota then game/core, including split_label. `Ui::from_styles` takes decoded sheets. Give every mount a fresh nonzero `DocumentId`. |
| Bind | Resolve `PanelId` under its parent. Class, selection, visibility, enabled, focus, scroll, image and action bindings accept data only. `Image::loaded` takes display dimensions from the texture metadata. |
| Text | `Locale::extend` reads localization tables. `Fonts::add` registers family, weight, italic and installed bytes. Share via `set_locale`, `set_fonts`. Bind typed `text_var` and `integer_var` handles. Missing values yield no text. Glyph origins are relative to `geometry.content_box`. |
| Time | `present(UiTime::from_micros(t))` samples transitions and named keyframes and commits pending data. `flush()` commits at the current instant. `has_motion()` signals active tracks. |
| Publish | Read `panels()` in stable document order. Consume `changed()` before the next update. Draw visible rows in `paint_order()`. Apply `geometry.transform` to layout boxes and glyphs. Follow `clip_parent` for transformed or rounded clips. |
| Units | `LayoutUnit` is 1/64 of a design pixel at 1080 high. Pass physical viewport dimensions after DPR, inset the safe area, convert with `physical(rect)` and `point(x,y)`. |
| Input | `hit_test` uses reverse paint order. `pointer(at, source, event)` manages hover, focus and one primary mouse/touch capture. Bind `ActionId::new(key, revision)`. Check `is_current` and current authority before issuing. |

## Verification

Passed release Clippy with all targets and features under `-D warnings`, all 24 release tests, and `cargo check --release --lib --target wasm32-unknown-unknown`.

Source the unit environment for `DOTA_DIR`. Use the shared heavy wrapper with `HEAVY_MEMORY_EST=2G HEAVY_VRAM_EST=0 CARGO_BUILD_JOBS=4`. In standalone mode pass `--manifest-path crates/gemdota2_ui/Cargo.toml` to Cargo.

- Release tests cover cascade, flow, wrapping, dirty propagation, scroll, hit order, transitions, keyframes, rebinding and lost pointers. Installed Radiance faces supply exact font metrics and glyph IDs.
- Build 6997 checks include 13 list-relative boxes from the real HUD dump, five localized ability names including the captured Axe name and level, all 350 boxes at 2×, stock button activation and 300 idle samples. No generated golden or pixel comparison.
- Build `--release --example ui_cost` then run `python3 crates/gemdota2_ui/examples/measure.py crates/gemdota2_ui/target/release/examples/ui_cost`. The external timer includes pipe overhead. The fixture loads four installed ability buttons, Radiance and RadianceM. Process RSS includes the runtime and allocator. Peak includes VPK indexes.

## CPU measurement

9950X3D under shared load, 1920×1080, 350 rows, 89 visible. Twenty warm batches per case. Times are batch means per operation, including scheduling and host overhead.

| Operation | Median | p95 | Last batch, final sample |
|---|---:|---:|---|
| Idle | 19.6 ns | 75.3 ns | Zero panel work |
| Hit | 640 ns | 1,013 ns | Reverse paint order |
| Change cooldown digit | 18.31 µs | 26.00 µs | One label shaped, one changed row |
| Toggle cooldown class | 400.47 µs | 490.70 µs | 87 selector checks by row, 4 rows cascaded and changed |

Process RSS 10,160 KiB (6,632 anonymous), peak 47,004 KiB. The initial run before match retention cascaded all 87 rows in 287 µs. Shared load varied between runs. The work count improved, elapsed time did not. Profile selector matching on a full scene under controlled load before drawing conclusions.

## Next

- Expand widget-specific Rust bindings in the engine. Typed handles currently resolve at mount. Cook-generated symbols, dynamic child insertion and IME composition remain open.
- Compare further tooltip and dashboard rows to client dumps. Rich inline runs, date formatting, arbitrary transform lists, perspective and some CSS paint/animation properties remain incomplete. Expanded declaration values are available via `Style::property`.
- Verify rendering and full-scene budgets on target devices. These checks cover the CPU table and input boundary only.

## Stock screens

Added installed OpenType name/weight/style registration, ordered language table overlays, unsigned and filtered string fields, signed match times and regeneration. The 6997 install contains 28 dota language tables. The loader uses game/dota OpenType faces and game/core TrueType fallback. The installed-font check includes Cyrillic, Japanese, Korean, Chinese, Arabic and Thai. The separate .uifont container is still unsupported.

Use `LayoutIndex::observe` on each VXML at cook time, then `Stock::new` with the index, reader, viewport, mount time and shared locale/fonts. `hud::Hud::mount(stock, capacity)` returns one retained tree. `bind(at, &HudFacts)` updates abilities, main inventory, backpack, neutral and teleport slots, hero resources and stats, gold, minimap orientation and both teams. The engine supplies visible counters, active timers, portraits and action revisions. See `tests/stock.rs` for build 6997 geometry, text and state checks.

`Hud::with_shop` mounts a product catalog. Open `ShopView` supplies one authoritative offer per item. Search uses the localized name and the installed search aliases. `HudFacts.kills` is the ordered disclosed kill history. The ToastManager XML supplies capacity and expiry. Bind again at `next_kill_expiry()` even in a quiet match. The alias and feed scenarios check the selected action revision and loss of hidden credit.

`menu::Dashboard::mount` uses the default stock backdrop, play drawer, lobby browser and ten seat rows. Bind `Page` and a new revision on every state/roster change. Pass the activated `Target` to `action` for a typed engine command. The dashboard scenario checks four captured boxes including Play, two owner-defined queue choices, browser and lobby transitions. Queue option tokens live in `src/menu/english.txt` for the host to localize.

`menu::HeroPick::mount` uses the attribute preset and hero-card snippets. Supply the authorized catalog, availability in that same order, inspection, lock permission and timer. `menu::Settings::mount` selects host-supported bindings by convar or key name in the installed settings popup. Fields carry their authored choices and slider bounds in thousandths. These return typed menu actions to the host. The tests click Lock In and verify field range and type checks.

The language scenario mounts HUD, dashboard, picker and all settings, then resolves 536 distinct XML label/placeholder/section keys across all 28 installed languages with English fallback. All 2,014 distinct Unicode characters are covered by the 46 OpenType faces or are nonprinting controls. Each language shapes the localized Axe name. This checks coverage, not typographic fidelity to protected .uifont faces.

`Panel::runs` carries inline typography in transformed UTF-8 byte ranges, CSS span classes, inert link metadata and inline image references. Use glyph clusters to resolve the run. Inline font weights, size, script boundaries and fallback affect shaping. TTF formatting controls stay in the shaping input. The rich-label test checks live CSS changes and literal user text.

The full catalog checks use game scripts through heatel and heatel_dota. All 127 heroes resolve and are independently clickable. All 3,556 hero name and locale pairs shape without missing glyphs. All 170 main-shop products hit their purchase action at the cell centre. The fixture assigns opaque item IDs in stock catalog order.

The same external driver accepts `--example screen_cost`. Full scene workload includes the installed 170-item shop, six ability mounts with four facts, 127-hero grid, full settings, home and ten-seat lobby. The first shared-load run (16,766 panels including collapsed rows) measured 2.93 µs HUD, 3.28 µs shop, 1.11 µs dashboard, 1.11 µs lobby, 0.023 µs pick, 1.56 µs settings, 36.66 µs changing a cooldown and 131.72 µs changing the pick timer. RSS 159,072 KiB includes all menus, fonts, locale and source indexes. Timer changes shaped six labels. Investigating retained sizing.
