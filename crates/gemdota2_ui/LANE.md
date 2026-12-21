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

## CPU cost

The lane timed the retained boundary with the `screen_cost` example and `examples/measure.py`. The integrated workspace places the example under the root target directory.

| Screen or change | Median µs/frame | p95 µs/frame | Visible rows |
|---|---:|---:|---:|
| HUD | 3.32 | 3.38 | 544 |
| HUD, changing cooldown | 7.03 | 7.38 | 544 |
| Shop open | 3.68 | 3.79 | 808 |
| Dashboard | 1.19 | 1.20 | 39 |
| Lobby | 1.19 | 1.26 | 130 |
| Hero pick | 0.026 | 0.027 | 648 |
| Hero pick, changing clock | 3.48 | 3.54 | 648 |
| Settings | 1.71 | 1.74 | 1,564 |

The measured step includes binding, presentation and retained draw-list refresh. Masks are warmed before timing (351 unique keys, 51,780 R8 bytes). No cold rasterization, GPU, upload, mount or navigation time is included. Process RSS was 164,496 KiB (159,212 anonymous). The changing cooldown and clock each reshape and remeasure one label.

## Remaining

- The tested boundary ends at typed actions, CPU glyph masks and the draw protocol. Verify GPU rendering, actual menu service transitions, full client frame times and device behavior after integration.
- OpenType fallbacks cover the sampled strings. The nine encrypted font members require an authorized provider. Exact font fidelity, arbitrary date formats, IME, some paint effects and perspective transforms remain open.
- Remount for larger catalog or row capacity and locale changes to screen-owned search indexes. Extend typed bindings to additional widgets as their facts become available. No Valve assets or generated pixel goldens are stored here.

## Glyph coverage

The shaper preserves advances from each font. `Glyph::ink` and `Label::ink` give OpenType bounds relative to the content box. `Panel::text_box()` adds the content origin. Apply the panel transform and clip chain afterward. Rasterize a glyph on an atlas miss via `Fonts::rasterize(glyph.raster_key(viewport)?)`. Scope keys to the font set. Masks are tight R8, top row first, integer bearing relative to the baseline. Spaces have advance with no mask. `tests/ui/raster.rs` checks the exact TrueType stem and CFF/TrueType counters against the install.

`UiFontPackage::parse` reads all six installed v1 packages (nine encrypted members) and rejects truncated frames. `register` needs a host decoder returning a clear CUIFontFilePB per member. It validates all members before publishing any face. The install test covers the envelope and an injected OpenType payload. The encrypted glyphs remain unverified. No package key or font contents are included.

## Match bindings

`HudFacts.scoreboard` mounts two sets of five score rows. A missing row, gold or ultimate timer revokes the old text. `HudFacts.controls` binds glyph, radar, courier, shop and buyback actions, death timer and winner. Supply permission-filtered actions. The tests check installed scoreboard typography, hidden data removal and transitions through buyback and victory.

`Hud::with_history` takes the host's chat capacity. Supply a disclosed oldest-first message window and chat target. `HudFacts.map` supplies terrain, optional sight image and ordered icons from the viewer's projected map. `Marker::center` is normalized from top left. Use `minimap_hit` for the final transformed marker target. Removing map data revokes hits immediately.

Set `HudFacts.tooltip` to a displayed Target, preferred edge and typed ability, item, buff, gold, glyph or scan body. Dismiss by clearing it. Binding revisions suppress a stale tooltip. The installed tooltip test checks the captured Axe texts, arrow dimensions and horizontal placement. Variable-rich descriptions still require corresponding projected values.

See [FACTS.md](FACTS.md) for the pinned simulator fields, missing projected facts and client-owned choices.

## Render handoff

`Ui::draw_list()` establishes a CPU baseline and `DrawList::refresh` supplies retained quad ranges. The [v1 contract](DRAW.md) covers coordinates, clipping, text, atlas sources, ordering and reset. The draw tests cover 4K clip/corner values, exact glyph extent, retained changes, gap recovery and z reorder.

ProgressBar instances use their stock left and right child panels. The integrated draw test checks the 412×26 captured health fill, equal halves on update, map-layer order, a balanced command stream and a fresh CPU mirror after removal.

Held tooltips also track the target-centred arrow when the window is edge-clamped. The item, buff, gold, glyph and scan switching test checks separate data and arrow alignment.
