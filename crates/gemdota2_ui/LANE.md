# gemdota2_ui

Rust Panorama with one retained CPU tree. The engine owns screen state, gameplay facts and command admission. The library receives bytes and timestamps. It has no JS, file reads, GPU dependency, clock or RNG.

## Integrator

| Step | Contract |
|---|---|
| Cook | Call `LayoutIndex::observe(path, &layout)` on decoded install VXML. Duplicate root tags require an unambiguous file name. Search game/dota then game/core for VCSS. The shared split_label sheet is in core. |
| Text | Register installed faces with `Fonts::add_opentype`. Load localization via `Locale::load_tables` or use `with_fallback` and `extend`. Pass the BCP 47 language for shaping and the archive language name for table selection. Queue choices are owner-specified application tokens in `src/menu/english.txt`. |
| Mount | `Stock::new(document_id, viewport, at, &index, fonts, locale, read)` is consumed on mount. Mint a fresh nonzero ID on remount. For raw layouts use `Document::from(layout).at(time)`, `register(widget_layout)`, `Document::snippet` and `Ui::new` or `from_styles`. |
| HUD | `hud::Hud::with_shop(stock, ability_capacity, catalog)`, then `bind(at, &HudFacts)`. Supply current slot data, permitted actions and icons, hero stats, gold and top-bar facts. The default map is on the left. `minimap_frame()` encloses the larger `minimap()` map surface. |
| Shop and feed | An open `ShopView` takes one offer per product in catalog order. Search uses localized name and alias. Supply ordered disclosed kills. Bind on `next_kill_expiry()` as well as new events. Capacity and lifetime come from ToastManager XML. |
| Dashboard | `menu::Dashboard::mount(stock, browser_capacity)` mounts home, queue, browser and ten lobby seats. Pass `Page` and a fresh revision for each display change, including roster changes. Timer-only updates can reuse the revision. |
| Hero pick | `HeroPick::mount(stock, &heroes)` takes the authorized catalog. Supply availability in the same order, selected hero, lock permission, remaining seconds and revision. |
| Settings | `Settings::mount(stock, accepts_key)` filters the installed popup by supported convars and key actions. Discover checked values, choices and slider ranges in `fields()`. `Amount` uses thousandths. Call `set`, `select` and `ui.present`. |
| Time and input | `UiTime::from_micros(t)` is absolute and monotonic. `present` samples tracks and commits bindings. `flush` uses the current instant. `pointer(at, source, event)` manages hover, focus and one primary pointer. Decode a menu activation with `action(target)`. Use `ActionId::new(key, revision)`, verify `is_current` and recheck current authority before issue. |
| Output | `panels()` is in document order. Consume `changed()` before the next update. Draw visible rows in `paint_order()`. Hits traverse in reverse. Apply `geometry.transform` and the ancestor `clip_parent` chain. Glyph origins are relative to the content box. UTF-8 clusters index `Panel::runs` for rich spans and inline resources. |
| Scale | `LayoutUnit` is 1/64 of a design pixel at 1080 high. Pass dimensions after DPR and safe insets. Convert via `physical(rect)` and `point(x,y)`. |

## Verification

Release Clippy passed with `--all-targets --all-features -- -D warnings`. All 41 release tests passed. The release library passed `cargo check --target wasm32-unknown-unknown`.

Source the unit environment for `DOTA_DIR`. Use the shared heavy wrapper with `HEAVY_MEMORY_EST=1G HEAVY_VRAM_EST=0 CARGO_BUILD_JOBS=4`. Pass `--manifest-path crates/gemdota2_ui/Cargo.toml` to standalone Cargo commands.

- Build 6997 dumps supply HUD, resource and menu assertions. The tests compare boxes at recorded precision, text, visibility and hit targets. One scenario doubles all 350 isolated ability-bar boxes at 4K and checks 300 idle frames.
- `tests/stock.rs` uses installed XML, CSS, font and language data. The script-derived catalog checks hit all 127 enabled heroes and all 170 main-shop products. The fixture assigns opaque product IDs in shop order. Runtime IDs come from the engine.
- All 536 distinct XML label, placeholder and section references collected from the mounted fixtures resolve across 28 languages with English fallback. The 46 installed OpenType faces cover the 2,014 distinct characters or the character is a nonprinting control. All 3,556 localized hero names shape without missing glyphs.
- Geometry, cascade, text and layout scenarios cover flow, scroll, nested clips, script and bidi boundaries, literal player input, interrupted transitions, stock keyframes, stale bindings, stationary hover and lost pointer capture.

## CPU cost

Build `--release --example screen_cost`, then run `python3 crates/gemdota2_ui/examples/measure.py crates/gemdota2_ui/target/release/examples/screen_cost`. The same driver accepts `ui_cost` for the isolated ability bar. Timings are per operation, including host pipe and scheduling overhead, using 20 warm batches on the shared 9950X3D. The 1920×1080 full fixture retains 16,766 panels across all screens, including collapsed rows. RSS includes the source indexes, all mounted trees, fonts, localization and allocator.

| Screen or change | Median µs/frame | p95 µs/frame | Visible rows |
|---|---:|---:|---:|
| HUD | 4.36 | 4.45 | 526 |
| HUD, changing cooldown | 9.85 | 10.58 | 526 |
| Shop open | 5.08 | 5.51 | 790 |
| Dashboard | 1.89 | 1.97 | 39 |
| Lobby | 1.89 | 2.04 | 130 |
| Hero pick | 0.028 | 0.030 | 648 |
| Hero pick, changing clock | 3.09 | 5.31 | 648 |
| Settings | 1.60 | 1.83 | 1,562 |

These are batch averages with each UI already mounted. No GPU, device uploads, cold layout or navigation time is included. Process RSS was 158,852 KiB (154,960 anonymous). Earlier cooldown and clock changes took 36.66 and 131.72 µs respectively. Comparing label extents and retaining settled layout reduced measured panels from 272 to 1 for the cooldown and from 107 to 1 for the clock. Shared machine load varied between runs.

## Remaining

- The tested boundary ends at the panel table and typed actions. Verify GPU rendering, actual menu service transitions, full client frame times and device behavior after integration.
- OpenType fallbacks cover the sampled strings. Six separate .uifont containers remain undecoded. Exact font fidelity, arbitrary date formats, IME, some paint effects and perspective transforms remain open.
- Remount for larger catalog or row capacity and locale changes to screen-owned search indexes. Extend typed bindings to additional widgets as their facts become available. No Valve assets or generated pixel goldens are stored here.

## Glyph coverage

The shaper preserves advances from each font. `Glyph::ink` and `Label::ink` give OpenType bounds relative to the content box. `Panel::text_box()` adds the content origin. Apply the panel transform and clip chain afterward. Rasterize a glyph on an atlas miss via `Fonts::rasterize(glyph.raster_key(viewport)?)`. Scope keys to the font set. Masks are tight R8, top row first, integer bearing relative to the baseline. Spaces have advance with no mask. `tests/raster.rs` checks the exact TrueType stem and CFF/TrueType counters against the install.

`UiFontPackage::parse` reads all six installed v1 packages (nine encrypted members) and rejects truncated frames. `register` needs a host decoder returning a clear CUIFontFilePB per member. It validates all members before publishing any face. The install test covers the envelope and an injected OpenType payload, not the encrypted glyphs. No package key or font contents are included.

`HudFacts.scoreboard` mounts two sets of five score rows. A missing row, gold or ultimate timer revokes the old text. `HudFacts.controls` binds glyph, radar, courier, shop and buyback actions, death timer and winner. Supply permission-filtered actions. The tests check installed scoreboard typography, hidden data removal and transitions through buyback and victory.

`Hud::with_history` takes the host's chat capacity. Supply a disclosed oldest-first message window and chat target. `HudFacts.map` supplies terrain, optional sight image and ordered icons from the viewer's projected map. `Marker::center` is normalized from top left. Use `minimap_hit` for the final transformed marker target. Removing map data revokes hits immediately.

## Render handoff

`Ui::draw_list()` establishes a CPU baseline and `DrawList::refresh` supplies retained quad ranges. The [v1 contract](DRAW.md) covers coordinates, clipping, text, atlas sources, ordering and reset. The draw tests cover 4K clip/corner values, exact glyph extent, retained changes, gap recovery and z reorder.

Set `HudFacts.tooltip` to a displayed Target, preferred edge and typed ability, item, buff, gold, glyph or scan body. Dismiss by clearing it. Binding revisions suppress a stale tooltip. The installed tooltip test checks the captured Axe texts, arrow dimensions and horizontal placement. Variable-rich descriptions still require corresponding projected values.

See [FACTS.md](FACTS.md) for the pinned simulator fields, missing projected facts and client-owned choices.

ProgressBar instances use their stock left and right child panels. The integrated draw test checks the 412×26 captured health fill, equal halves on update, map-layer order, a balanced command stream and a fresh CPU mirror after removal.

Held tooltips also track the target-centred arrow when the window is edge-clamped. The item, buff, gold, glyph and scan switching test checks separate data and arrow alignment.
