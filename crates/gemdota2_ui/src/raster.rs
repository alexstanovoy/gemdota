//! CPU glyph masks. The only float boundary is the font library's unscaled
//! outline callback. Convert to Q16.16 font units there. Geometry and coverage
//! use integers, including at fractional device scales.
use crate::{
    Error, FontId, Fonts, Glyph, Label, LayoutUnit as U, Panel, Rect, Viewport, geometry::div_round,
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
}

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
        })
    }
    pub fn bitmap(&self, viewport: Viewport) -> Option<(Point, [u32; 2])> {
        Some(self.bounds?.bitmap(self.raster_key(viewport)?.em))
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
        Ok(GlyphMask {
            bearing,
            size,
            alpha,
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
