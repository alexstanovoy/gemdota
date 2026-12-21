# Panorama draw protocol v1

```rust
let mut list = ui.draw_list();  // full baseline
// Consume this baseline, then on each new presented cut
list.refresh(&ui);
for span in list.updates() {
    let patch = &list.quads()[span.start as usize..span.end as usize];
    // Resolve atlas material and write patch starting at span.start.
}
```

`draw::FORMAT_VERSION = 1` specifies an in-process semantic contract. The Rust layouts are not serialized. Use a fresh DocumentId per mount and scope resources to the current pack epoch. Never issue a delta across a device reset or missed publication without first rebuilding the baseline.

| Stream | Consumption |
|---|---|
| `quads()` | Flat paint order. Four [x,y] corners in signed 1/64 **physical** pixels, source TL, TR, BR, BL after transform. Winding can reverse on a mirror. Clip is [left,top,right,bottom) in the same units. |
| `ops()` | For full fidelity walk once in order. `Quad(i)` paints one non-text quad. `Text(i)` paints the indicated run's half-open quad range. Do not paint glyph quads twice. |
| `clips()` | `PushClip(i)` intersects the current clip with a local rectangle mapped to these corners. `axes` selects local x and/or y. Radius is in 1/64 physical pixels before the affine transform. `PopClip` restores the prior region. The flat scissor is the rectangular fast path. Rounded or transformed clips need a mask or stencil. |
| `text()` | Visual-order runs partitioned at line, font, em, color, underline and embedded image boundaries. Clusters are byte offsets into the panel's resolved UTF-8 text. `Panel::runs` contains inline links and styles. A space advances without emitting a quad. |
| `updates()` | Sorted disjoint half-open ranges into the current quad array. Copy in order, then truncate the old buffer to `quads().len()`, even on empty updates. Read ops, text and clips from this same cut. A changed row with a different command shape, resize, reorder or skipped cut gives a full replacement. |

## Atlas adapter

- `Solid` uses a white texel. `Image(Stock(path))` references the host pack. `Image(Texture(id))` references a bound texture. Resolve region, UVs and layer at the renderer. Missing inputs remain missing.
- `Glyph { key, cluster }` uses `list.fonts().rasterize(key)` on a cache miss. Upload tight R8 coverage or its red channel, set mask mode, keep a sampling gutter. Quad positions already include the bearing. Cache by font-set identity, font, glyph and physical em. Retain the Arc returned by `font_set` for its lifetime.
- `Gradient` carries the expanded Panorama paint expression for the material resolver. Tint is straight sRGB RGBA8 with inherited opacity already applied to alpha. Convert RGB to the renderer's working space. Brightness, saturation, contrast and optional progress are Q16.16. Radius uses the clip convention. A renderer limited to a sampled quad, tint and rectangular scissor cannot represent all these effects.
- All references are valid until refresh. Inputs to rendering are immutable. Publish atlas changes and referencing quads atomically. See `tests/ui/draw.rs` for the CPU contract.
