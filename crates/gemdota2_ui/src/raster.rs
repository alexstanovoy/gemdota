//! CPU glyph masks. The only float boundary is the font library's unscaled
//! outline callback. Convert to Q16.16 font units there. Geometry and coverage
//! use integers, including at fractional device scales.
use crate::{
    Error, FontId, Fonts, Glyph, Label, LayoutUnit as U, Panel, Ratio, Rect, Viewport,
    geometry::div_round,
};
use read_fonts::types::Fixed;
use skrifa::{
    FontRef, GlyphId, MetadataProvider,
    instance::{LocationRef, Size},
    outline::OutlinePen,
};
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct RasterKey {
    pub font: FontId,
    pub glyph: u32,
    /// Physical em dimensions in 1/64 device pixels.
    pub em: [i32; 2],
    /// Absent for the letters themselves.
    pub shadow: Option<ShadowMask>,
}

/// How the shadow of a glyph is made of its coverage.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ShadowMask {
    /// In 1/64 device pixels.
    blur: i32,
    /// How many times as strong the blurred coverage is, in 1/64.
    gain: i32,
}

/// More than any sheet asks for on a screen of 2160 lines.
const MAX_BLUR: i32 = 64 * 64;
const MAX_GAIN: i32 = 16 * 64;

impl ShadowMask {
    /// In steps, so that a shadow that changes does not take a new mask for each frame.
    pub(crate) fn new(blur: U, gain: Ratio) -> Self {
        let blur = div_round(blur.raw().into(), 16).clamp(0, MAX_BLUR / 16);
        let gain = div_round(gain.raw().into(), 65536 / 8).clamp(8, MAX_GAIN / 8);
        Self {
            blur: 16 * blur,
            gain: 8 * gain,
        }
    }

    /// What tells one from another: its blur and its gain.
    #[must_use]
    pub fn parts(self) -> [i32; 2] {
        [self.blur, self.gain]
    }

    /// How many pixels it reaches out of the glyph on every side.
    fn reach(self) -> i32 {
        3 * (self.blur + 127).div_euclid(128)
    }

    fn of(self, glyph: &GlyphMask) -> GlyphMask {
        let reach = self.reach();
        let [width, height] = glyph.size.map(|side| side as usize);
        let margin = reach as usize;
        let [wide, high] = [width, height].map(|side| side + 2 * margin);
        let mut cover = vec![0_i32; wide * high];
        for (row, letters) in glyph.alpha.chunks_exact(width.max(1)).enumerate() {
            let start = (row + margin) * wide + margin;
            for (to, from) in cover[start..].iter_mut().zip(letters) {
                *to = i32::from(*from) << FRACTION;
            }
        }
        // Along the rows, and then along the columns.
        for (lines, length, across, along) in [(high, wide, wide, 1), (wide, high, 1, wide)] {
            let mut line = vec![0; length];
            for index in 0..lines {
                let at = |place: usize| index * across + place * along;
                for (place, value) in line.iter_mut().enumerate() {
                    *value = cover[at(place)];
                }
                for _ in 0..3 {
                    line = self.average(&line);
                }
                for (place, value) in line.iter().enumerate() {
                    cover[at(place)] = *value;
                }
            }
        }
        let strengthened = |value: i32| {
            let value = i64::from(value) * i64::from(self.gain);
            div_round(value, 64 << FRACTION).min(255) as u8
        };
        GlyphMask {
            bearing: glyph.bearing.map(|edge| edge - reach),
            size: glyph.size.map(|side| side + 2 * reach as u32),
            alpha: cover.into_iter().map(strengthened).collect(),
        }
    }

    /// The mean around each value over a box. Three of them come close to a Gaussian. As measured on
    /// build 7029, a box is a pixel wider than the blur is declared.
    fn average(self, line: &[i32]) -> Vec<i32> {
        // On either side of the middle pixel: whole pixels, and a part of the next.
        let side = self.blur / 2;
        let (whole, part) = ((side / 64) as usize, i64::from(side % 64));
        let mut sums = vec![0_i64];
        for value in line {
            sums.push(sums[sums.len() - 1] + i64::from(*value));
        }
        let value = |place: Option<usize>| {
            let value = place.and_then(|place| line.get(place));
            value.map_or(0, |value| i64::from(*value))
        };
        let mean = |middle: usize| {
            let first = middle.saturating_sub(whole);
            let end = (middle + whole + 1).min(line.len());
            let ends = value(middle.checked_sub(whole + 1)) + value(Some(middle + whole + 1));
            let total = 64 * (sums[end] - sums[first]) + part * ends;
            div_round(total, i64::from(64 + 2 * side))
        };
        (0..line.len()).map(mean).collect()
    }
}

/// So many bits more than a coverage has while it is blurred.
const FRACTION: u32 = 8;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GlyphMask {
    /// Top left relative to the baseline origin in whole device pixels, y down.
    pub bearing: [i32; 2],
    pub size: [u32; 2],
    /// Tight rows, R8 linear coverage.
    pub alpha: Vec<u8>,
}

type Point = [i32; 2];
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Bounds {
    units: i32,
    min: Point,
    max: Point,
}

fn fixed(x: f32) -> i32 {
    Fixed::from_f64(f64::from(x)).to_bits()
}

impl Bounds {
    fn read(font: &FontRef<'_>, index: u32) -> Option<Self> {
        let units = i32::from(
            font.metrics(Size::unscaled(), LocationRef::default())
                .units_per_em,
        );
        if units == 0 {
            return None;
        }
        let b = font
            .glyph_metrics(Size::unscaled(), LocationRef::default())
            .bounds(GlyphId::new(index))?;
        let min = [fixed(b.x_min), fixed(b.y_max).saturating_neg()];
        let max = [fixed(b.x_max), fixed(b.y_min).saturating_neg()];
        (min[0] < max[0] && min[1] < max[1]).then_some(Self { units, min, max })
    }

    fn ink(self, origin: [U; 2], em: [U; 2]) -> Rect {
        let pixel = |n: i32, a: usize| {
            U::from_raw(div_round(
                i64::from(em[a].raw()) * i64::from(n),
                i64::from(self.units) << 16,
            ))
        };
        Rect {
            origin: std::array::from_fn(|a| origin[a] + pixel(self.min[a], a)),
            size: std::array::from_fn(|a| pixel(self.max[a], a) - pixel(self.min[a], a)),
        }
    }

    fn bitmap(self, em: Point) -> (Point, [u32; 2]) {
        let den = i64::from(self.units) << 22;
        let min: Point = std::array::from_fn(|a| {
            (i64::from(self.min[a]) * i64::from(em[a])).div_euclid(den) as i32
        });
        let size = std::array::from_fn(|a| {
            let edge = i64::from(self.max[a]) * i64::from(em[a]);
            ((edge + den - 1).div_euclid(den) - i64::from(min[a])).max(0) as u32
        });
        (min, size)
    }
}

pub(crate) type MetricCache = BTreeMap<(FontId, u32), Option<Bounds>>;

impl Label {
    pub(crate) fn measure_ink(&mut self, fonts: &Fonts, cache: &mut MetricCache) {
        for g in &mut self.glyphs {
            let bounds = if g.inline_image {
                Some(Rect {
                    origin: g.origin,
                    size: g.em,
                })
            } else {
                let metric = *cache.entry((g.font, g.glyph)).or_insert_with(|| {
                    let font = FontRef::new(fonts.bytes(g.font)?).ok()?;
                    Bounds::read(&font, g.glyph)
                });
                g.bounds = metric;
                metric.map(|b| b.ink(g.origin, g.em))
            };
            g.ink = bounds;
            if let Some(rect) = bounds {
                self.ink = Some(if let Some(previous) = self.ink {
                    let origin = std::array::from_fn(|a| rect.origin[a].min(previous.origin[a]));
                    Rect {
                        origin,
                        size: std::array::from_fn(|a| rect.end(a).max(previous.end(a)) - origin[a]),
                    }
                } else {
                    rect
                });
            }
        }
    }
}

impl Panel {
    /// Ink bounds in document space before the panel transform and clips.
    pub fn text_box(&self) -> Option<Rect> {
        let mut rect = self.label.as_ref()?.ink?;
        for a in 0..2 {
            rect.origin[a] += self.geometry.content_box.origin[a];
        }
        Some(rect)
    }
}

impl Glyph {
    pub fn raster_key(&self, viewport: Viewport) -> Option<RasterKey> {
        self.bounds?;
        let em = self.em.map(|u| viewport.scale(u).raw());
        Some(RasterKey {
            font: self.font,
            glyph: self.glyph,
            em,
            shadow: None,
        })
    }
    pub fn bitmap(&self, viewport: Viewport) -> Option<(Point, [u32; 2])> {
        Some(self.bounds?.bitmap(self.raster_key(viewport)?.em))
    }

    /// The bitmap of its shadow, which is larger.
    pub(crate) fn shadow_bitmap(
        &self,
        viewport: Viewport,
        shadow: ShadowMask,
    ) -> Option<(Point, [u32; 2])> {
        let (bearing, size) = self.bitmap(viewport)?;
        let reach = shadow.reach();
        Some((
            bearing.map(|edge| edge - reach),
            size.map(|side| side + 2 * reach as u32),
        ))
    }
}

impl Fonts {
    /// Render on an atlas miss. The caller scopes keys to this font set.
    pub fn rasterize(&self, key: RasterKey) -> Result<GlyphMask, Error> {
        if !key.em.iter().all(|&v| (1..=4096 * 64).contains(&v)) {
            return Err(Error::Limit("physical glyph em"));
        }
        let bytes = self.bytes(key.font).ok_or(Error::Font("unknown face"))?;
        let font = FontRef::new(bytes).map_err(|_| Error::Font("directory"))?;
        let outlines = font.outline_glyphs();
        let outline = outlines
            .get(GlyphId::new(key.glyph))
            .ok_or(Error::Font("outline"))?;
        let Some(bounds) = Bounds::read(&font, key.glyph) else {
            return Ok(GlyphMask::default());
        };
        let (bearing, size) = bounds.bitmap(key.em);
        if size.iter().any(|&v| v > 4096) {
            return Err(Error::Limit("glyph bitmap"));
        }
        let mut pen = Pen {
            units: bounds.units,
            em: key.em,
            bearing,
            ..Default::default()
        };
        outline
            .draw(Size::unscaled(), &mut pen)
            .map_err(|_| Error::Font("outline commands"))?;
        let alpha = pen.coverage(size)?;
        let letter = GlyphMask {
            bearing,
            size,
            alpha,
        };
        Ok(match key.shadow {
            Some(shadow) => shadow.of(&letter),
            None => letter,
        })
    }
}

// Q12 device coordinates, horizontal area integration, 64 vertical samples
// per pixel. Endpoints are half-open and winding is nonzero.
const ONE: i32 = 4096;
const STEP: i32 = ONE / 64;
const MAX_EDGES: usize = 32_768;

#[derive(Default)]
struct Pen {
    units: i32,
    em: Point,
    bearing: Point,
    current: Point,
    start: Point,
    edges: Vec<(Point, Point)>,
    invalid: bool,
}

fn mid(a: Point, b: Point) -> Point {
    std::array::from_fn(|i| a[i].midpoint(b[i]))
}

impl Pen {
    fn point(&self, x: f32, y: f32) -> Point {
        let q = [fixed(x), fixed(y).saturating_neg()];
        std::array::from_fn(|i| {
            let value = i64::from(q[i]) * i64::from(self.em[i]) * 64;
            div_round(value, i64::from(self.units) << 16)
                .saturating_sub(self.bearing[i].saturating_mul(ONE))
        })
    }

    fn line(&mut self, p: Point) {
        if self.edges.len() >= MAX_EDGES {
            self.invalid = true;
        } else if self.current[1] != p[1] {
            self.edges.push((self.current, p));
        }
        self.current = p;
    }

    fn curve(&mut self, b: Point, c: Point, d: Point, depth: u8) {
        if self.invalid {
            return;
        }
        let a = self.current;
        // de Casteljau subdivision until both control-point second differences
        // are below one layout subpixel. Limit work even for malformed paths.
        let flat = (0..2).all(|i| {
            let [p, q, r, s] = [a[i], b[i], c[i], d[i]].map(i64::from);
            (p - 2 * q + r).abs() <= 16 && (q - 2 * r + s).abs() <= 16
        });
        if flat || depth >= 12 {
            self.line(d);
            return;
        }
        let ab = mid(a, b);
        let bc = mid(b, c);
        let cd = mid(c, d);
        let abc = mid(ab, bc);
        let bcd = mid(bc, cd);
        self.curve(ab, abc, mid(abc, bcd), depth + 1);
        self.curve(bcd, cd, d, depth + 1);
    }

    fn coverage(&self, [width, height]: [u32; 2]) -> Result<Vec<u8>, Error> {
        if self.invalid || u64::from(height) * self.edges.len() as u64 > 16_777_216 {
            return Err(Error::Limit("glyph edges"));
        }
        let mut out = Vec::with_capacity(width as usize * height as usize);
        let mut area = vec![0i32; width as usize];
        let mut crossings = Vec::with_capacity(self.edges.len());
        for row in 0..height as i32 {
            area.fill(0);
            for sample in 0..64 {
                let y = row * ONE + sample * STEP + STEP / 2;
                crossings.clear();
                for &(a, b) in &self.edges {
                    if y < a[1].min(b[1]) || y >= a[1].max(b[1]) {
                        continue;
                    }
                    let (lo, hi, wind) = if a[1] < b[1] { (a, b, 1) } else { (b, a, -1) };
                    let dx = i64::from(hi[0]) - i64::from(lo[0]);
                    let dy = i64::from(hi[1]) - i64::from(lo[1]);
                    let along = i64::from(y) - i64::from(lo[1]);
                    let x = div_round(along.saturating_mul(dx), dy).saturating_add(lo[0]);
                    crossings.push((x.clamp(0, width as i32 * ONE), wind));
                }
                crossings.sort_unstable();
                let (mut left, mut winding) = (0, 0);
                for &(right, direction) in &crossings {
                    if winding != 0 {
                        for col in (left / ONE)..((right + ONE - 1) / ONE) {
                            area[col as usize] += right.min((col + 1) * ONE) - left.max(col * ONE);
                        }
                    }
                    left = right;
                    winding += direction;
                }
            }
            out.extend(
                area.iter()
                    .map(|&v| ((v * 255 + ONE * 32) / (ONE * 64)) as u8),
            );
        }
        Ok(out)
    }
}

impl OutlinePen for Pen {
    fn move_to(&mut self, x: f32, y: f32) {
        self.start = self.point(x, y);
        self.current = self.start;
    }
    fn line_to(&mut self, x: f32, y: f32) {
        self.line(self.point(x, y));
    }
    fn quad_to(&mut self, cx: f32, cy: f32, x: f32, y: f32) {
        let ctrl = self.point(cx, cy);
        let end = self.point(x, y);
        let third = |p: Point| {
            std::array::from_fn(|i| div_round(i64::from(p[i]) + 2 * i64::from(ctrl[i]), 3))
        };
        self.curve(third(self.current), third(end), end, 0);
    }
    fn curve_to(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, x: f32, y: f32) {
        self.curve(self.point(x0, y0), self.point(x1, y1), self.point(x, y), 0);
    }
    fn close(&mut self) {
        self.line(self.start);
    }
}
