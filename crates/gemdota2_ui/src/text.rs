//! Shape in font units, then convert each advance and offset once. No system
//! font enumeration, device metrics or pixel rounding enters layout.
use std::{ops::Range, sync::Arc};

use harfrust::{Direction, FontRef, Language, ShapeOptions, ShaperData, UnicodeBuffer};
use read_fonts::TableProvider;
use unicode_bidi::ParagraphBidiInfo;
use unicode_linebreak::linebreaks;
use unicode_script::{Script, UnicodeScript};
use unicode_segmentation::UnicodeSegmentation;

use crate::{Align, Error, LayoutUnit as U, TextStyle, Ui, Work};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct FontId(u16);

impl FontId {
    #[must_use]
    pub const fn index(self) -> u16 {
        self.0
    }
}

struct Face {
    family: String,
    weight: u16,
    italic: bool,
    bytes: Arc<[u8]>,
    data: ShaperData,
    em: i32,
    ascent: i32,
    height: i32,
}

// Format controls participate in bidi and shaping without requiring a
// nominal glyph. Keep them in the input until the shaper has used them.
fn format_control(c: char) -> bool {
    use unicode_bidi::BidiClass::*;
    c.is_control()
        || matches!(
            unicode_bidi::bidi_class(c),
            BN | LRE | LRO | RLE | RLO | PDF | LRI | RLI | FSI | PDI
        )
}

impl Face {
    fn supports(&self, cluster: &str) -> bool {
        self.font().cmap().is_ok_and(|map| {
            cluster.chars().all(|c| {
                format_control(c)
                    || map.map_codepoint(c).is_some_and(|gid| gid.to_u32() != 0)
                    || (c.is_whitespace()
                        && map.map_codepoint(' ').is_some_and(|gid| gid.to_u32() != 0))
            })
        })
    }

    fn font(&self) -> FontRef<'_> {
        FontRef::new(&self.bytes).expect("validated immutable font")
    }
}

/// Immutable once mounted. Order breaks ties and sets the fallback order.
#[derive(Default)]
pub struct Fonts(Vec<Face>);

impl Fonts {
    pub fn add(
        &mut self,
        family: &str,
        weight: u16,
        italic: bool,
        bytes: Arc<[u8]>,
    ) -> Result<FontId, Error> {
        let id = FontId(
            self.0
                .len()
                .try_into()
                .map_err(|_| Error::Limit("font count"))?,
        );
        let font = FontRef::new(&bytes).map_err(|_| Error::Font("directory"))?;
        let em = i32::from(font.head().map_err(|_| Error::Font("head"))?.units_per_em());
        if em == 0 {
            return Err(Error::Font("unitsPerEm"));
        }
        let metrics = font.hhea().map_err(|_| Error::Font("hhea"))?;
        let ascent = i32::from(metrics.ascender().to_i16());
        let height = ascent - i32::from(metrics.descender().to_i16())
            + i32::from(metrics.line_gap().to_i16());
        font.cmap().map_err(|_| Error::Font("cmap"))?;
        let data = ShaperData::new(&font);
        self.0.push(Face {
            family: family.into(),
            weight,
            italic,
            bytes,
            data,
            em,
            ascent,
            height,
        });
        Ok(id)
    }

    pub fn bytes(&self, id: FontId) -> Option<&[u8]> {
        self.0
            .get(usize::from(id.0))
            .map(|face| face.bytes.as_ref())
    }

    fn priority(&self, style: &TextStyle) -> Vec<FontId> {
        let mut order: Vec<_> = (0..self.0.len()).map(|i| FontId(i as u16)).collect();
        order.sort_by_cached_key(|&id| {
            let face = &self.0[usize::from(id.0)];
            let family = style
                .family
                .split(',')
                .position(|s| {
                    s.trim()
                        .trim_matches(['\'', '"'])
                        .eq_ignore_ascii_case(&face.family)
                })
                .unwrap_or(usize::MAX);
            (
                family,
                face.italic != style.italic,
                face.weight.abs_diff(style.weight),
                id.0,
            )
        });
        order
    }
}

/// Baseline positions relative to the content box, in visual order. `cluster`
/// is the UTF-8 byte index in the final transformed label.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Glyph {
    pub ink: Option<crate::Rect>,
    pub(crate) bounds: Option<crate::raster::Bounds>,
    pub font: FontId,
    pub glyph: u32,
    pub cluster: u32,
    pub origin: [U; 2],
    pub advance: U,
    /// Scaled font dimensions for this glyph or the inline image.
    pub em: [U; 2],
    /// An inline object uses its TextRun image at the corresponding cluster.
    pub inline_image: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Line {
    pub glyphs: Range<usize>,
    pub width: U,
    pub baseline: U,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Label {
    pub ink: Option<crate::Rect>,
    pub glyphs: Vec<Glyph>,
    pub lines: Vec<Line>,
    pub size: [U; 2],
    pub em: [U; 2],
    pub missing: usize,
}

struct Shaper<'a> {
    fonts: &'a Fonts,
    runs: Vec<ShapingRun<'a>>,
    order: Vec<FontId>,
    language: Option<Language>,
    em: [U; 2],
    spacing: U,
    line_height: U,
    ascent: U,
    buffer: UnicodeBuffer,
}

struct ShapingRun<'a> {
    run: &'a crate::TextRun,
    em: [U; 2],
    spacing: U,
    order: Vec<FontId>,
}

impl Shaper<'_> {
    fn face_for(&self, order: &[FontId], cluster: &str) -> FontId {
        order
            .iter()
            .copied()
            .find(|&id| self.fonts.0[usize::from(id.0)].supports(cluster))
            .unwrap_or(order[0])
    }

    fn shape_range(&mut self, text: &str, start: usize, rtl: bool, glyphs: &mut Vec<Glyph>) {
        let mut spans: Vec<(FontId, Script, Option<usize>, Range<usize>)> = Vec::new();
        for (offset, grapheme) in text.grapheme_indices(true) {
            let index = self
                .runs
                .partition_point(|r| r.run.bytes.end <= start + offset);
            let run = self
                .runs
                .get(index)
                .filter(|r| r.run.bytes.contains(&(start + offset)));
            let key = run.map(|_| index);
            let font = self.face_for(run.map_or(&self.order, |r| &r.order), grapheme);
            let script = grapheme
                .chars()
                .map(|c| c.script())
                .find(|s| !matches!(s, Script::Common | Script::Inherited))
                .unwrap_or(Script::Common);
            let end = offset + grapheme.len();
            if let Some((id, writing, old_key, range)) = spans.last_mut()
                && *old_key == key
                && *id == font
                && (*writing == script || script == Script::Common || *writing == Script::Common)
            {
                if *writing == Script::Common {
                    *writing = script;
                }
                range.end = end;
            } else {
                spans.push((font, script, key, offset..end));
            }
        }
        if rtl {
            spans.reverse();
        }
        for (id, _, key, span) in spans {
            let run = key.map(|n| &self.runs[n]);
            let em = run.map_or(self.em, |r| r.em);
            let spacing = run.map_or(self.spacing, |r| r.spacing);
            if run.is_some_and(|r| r.run.image.is_some()) {
                glyphs.push(Glyph {
                    ink: None,
                    bounds: None,
                    font: id,
                    glyph: 0,
                    cluster: (start + span.start) as u32,
                    origin: [U::ZERO, U::ZERO - em[1]],
                    advance: em[0],
                    em,
                    inline_image: true,
                });
                continue;
            }
            let face = &self.fonts.0[usize::from(id.0)];
            let shaper = face.data.shaper(&face.font()).build();
            let mut buf = std::mem::take(&mut self.buffer);
            buf.set_flags(harfrust::BufferFlags::REMOVE_DEFAULT_IGNORABLES);
            buf.push_str(&text[span.clone()]);
            buf.set_direction(if rtl {
                Direction::RightToLeft
            } else {
                Direction::LeftToRight
            });
            if let Some(lang) = &self.language {
                buf.set_language(lang.clone());
            }
            buf.guess_segment_properties();
            let shaped = shaper.shape(buf, ShapeOptions::new());
            let x = |n| em[0].scaled(n, face.em);
            let y = |n| em[1].scaled(n, face.em);
            for (info, pos) in shaped.glyph_infos().iter().zip(shaped.glyph_positions()) {
                let advance = x(pos.x_advance);
                glyphs.push(Glyph {
                    ink: None,
                    bounds: None,
                    font: id,
                    em,
                    inline_image: false,
                    glyph: info.glyph_id,
                    cluster: (start + span.start) as u32 + info.cluster,
                    origin: [x(pos.x_offset), U::ZERO - y(pos.y_offset)],
                    advance: if advance == U::ZERO {
                        advance
                    } else {
                        advance + spacing
                    },
                });
            }
            self.buffer = shaped.clear();
        }
    }

    fn shape_line(
        &mut self,
        bidi: &ParagraphBidiInfo<'_>,
        offset: usize,
        range: Range<usize>,
        glyphs: &mut Vec<Glyph>,
    ) {
        if range.is_empty() {
            return;
        }
        if !bidi.has_rtl() {
            self.shape_range(
                &bidi.text[range.clone()],
                offset + range.start,
                false,
                glyphs,
            );
            return;
        }
        let (levels, runs) = bidi.visual_runs(range);
        for run in runs {
            let rtl = levels[run.start].is_rtl();
            self.shape_range(&bidi.text[run.clone()], offset + run.start, rtl, glyphs);
        }
    }

    fn paragraph(&mut self, text: &str, offset: usize, width: Option<U>, out: &mut Label) {
        let bidi = ParagraphBidiInfo::new(text, None);
        let first = out.glyphs.len();
        self.shape_line(&bidi, offset, 0..text.len(), &mut out.glyphs);
        let glyphs = &out.glyphs[first..];
        let total = glyphs.iter().fold(U::ZERO, |w, g| w + g.advance);
        let Some(width) = width.filter(|&w| w > U::ZERO && total > w) else {
            self.finish_line(first, out);
            return;
        };
        // Break in logical order. Re-shape the resulting lines for joining
        // forms and run direction at the new line boundaries.
        let mut advances = vec![U::ZERO; text.len()];
        for g in glyphs {
            advances[g.cluster as usize - offset] += g.advance;
        }
        out.glyphs.truncate(first);
        let mut start = 0;
        let mut previous = 0;
        let mut used = U::ZERO;
        for (end, _) in linebreaks(text) {
            let word = text[previous..end].trim_end_matches([' ', '\t']);
            let sum =
                |range: Range<usize>| advances[range].iter().copied().fold(U::ZERO, |w, a| w + a);
            if previous > start && used + sum(previous..previous + word.len()) > width {
                let last = start + text[start..previous].trim_end_matches([' ', '\t']).len();
                let first = out.glyphs.len();
                self.shape_line(&bidi, offset, start..last, &mut out.glyphs);
                self.finish_line(first, out);
                start = previous;
                used = U::ZERO;
            }
            used += sum(previous..end);
            previous = end;
        }
        let first = out.glyphs.len();
        self.shape_line(&bidi, offset, start..text.len(), &mut out.glyphs);
        self.finish_line(first, out);
    }

    fn finish_line(&self, first: usize, out: &mut Label) {
        let mut ascent = self.ascent;
        let mut descent = self.line_height - self.ascent;
        if !self.runs.is_empty() {
            for glyph in &out.glyphs[first..] {
                let face = &self.fonts.0[usize::from(glyph.font.0)];
                if glyph.inline_image {
                    ascent = ascent.max(glyph.em[1]);
                } else {
                    ascent = ascent.max(glyph.em[1].scaled(face.ascent, face.em));
                    descent = descent.max(glyph.em[1].scaled(face.height - face.ascent, face.em));
                }
            }
        }
        let baseline = out.size[1] + ascent;
        let mut width = U::ZERO;
        for glyph in &mut out.glyphs[first..] {
            glyph.origin[0] += width;
            glyph.origin[1] += baseline;
            width += glyph.advance;
            out.missing += usize::from(glyph.glyph == 0 && !glyph.inline_image);
        }
        out.lines.push(Line {
            glyphs: first..out.glyphs.len(),
            width,
            baseline,
        });
        out.size[0] = out.size[0].max(width);
        out.size[1] += ascent + descent;
    }

    fn apply_ellipsis(&mut self, max_width: U, out: &mut Label) {
        if out.lines.iter().all(|line| line.width <= max_width) {
            return;
        }
        let mut dots = Vec::new();
        let dot_str = if self.fonts.0[usize::from(self.order[0].0)].supports("\u{2026}") {
            "\u{2026}"
        } else {
            "..."
        };
        self.shape_range(dot_str, 0, false, &mut dots);
        let dot_width = dots.iter().fold(U::ZERO, |w, g| w + g.advance);
        let budget = (max_width - dot_width).max(U::ZERO);

        let mut new_glyphs = Vec::with_capacity(out.glyphs.len());
        let mut new_width = U::ZERO;
        for line in &mut out.lines {
            let start = new_glyphs.len();
            if line.width <= max_width {
                new_glyphs.extend_from_slice(&out.glyphs[line.glyphs.clone()]);
                line.glyphs = start..new_glyphs.len();
                new_width = new_width.max(line.width);
                continue;
            }
            let mut used = U::ZERO;
            let mut last_cluster = 0u32;
            for g in &out.glyphs[line.glyphs.clone()] {
                if used + g.advance > budget && new_glyphs.len() > start {
                    break;
                }
                if used + g.advance <= budget {
                    last_cluster = g.cluster;
                    new_glyphs.push(*g);
                    used += g.advance;
                }
            }
            if used + dot_width <= max_width {
                let mut cursor = used;
                for d in &dots {
                    let mut dg = *d;
                    dg.cluster = last_cluster;
                    dg.origin[0] += cursor;
                    dg.origin[1] += line.baseline;
                    cursor += dg.advance;
                    new_glyphs.push(dg);
                }
                used = cursor;
            }
            line.glyphs = start..new_glyphs.len();
            line.width = used;
            new_width = new_width.max(used);
        }
        out.glyphs = new_glyphs;
        out.size[0] = new_width;
    }
}

impl Label {
    fn fit(&mut self, style: &TextStyle, room: [U; 2], fixed_width: bool) {
        if style.shrink && self.size[0] > room[0] && room[0] > U::ZERO {
            let shrink = |v: U| v.scaled(room[0].raw(), self.size[0].raw());
            self.em = self.em.map(shrink);
            for glyph in &mut self.glyphs {
                glyph.origin = glyph.origin.map(shrink);
                glyph.em = glyph.em.map(shrink);
                glyph.advance = shrink(glyph.advance);
            }
            for line in &mut self.lines {
                line.width = shrink(line.width);
                line.baseline = shrink(line.baseline);
            }
            self.size = self.size.map(shrink);
        }
        let width = if fixed_width { room[0] } else { self.size[0] };
        for line in &self.lines {
            let free = width - line.width;
            let offset = match style.align {
                Align::Start => U::ZERO,
                Align::Center => free.scaled(1, 2),
                Align::End => free,
            };
            for g in &mut self.glyphs[line.glyphs.clone()] {
                g.origin[0] += offset;
            }
        }
    }
}

impl Ui {
    pub fn fonts(&self) -> &Fonts {
        &self.fonts
    }
    pub fn font_set(&self) -> &Arc<Fonts> {
        &self.fonts
    }
    pub fn set_fonts(&mut self, fonts: Arc<Fonts>) {
        if Arc::ptr_eq(&fonts, &self.fonts) {
            return;
        }
        self.fonts = fonts;
        self.metrics.clear();
        for i in 0..self.rows.len() {
            if self.rows[i].text.is_some() {
                self.invalidate_label(i);
            }
        }
    }

    pub(crate) fn invalidate_label(&mut self, i: usize) {
        self.nodes[i].shape_key = None;
        self.invalidate(i, true);
    }

    pub(crate) fn measure_label(
        &mut self,
        i: usize,
        room: [U; 2],
        fixed_width: bool,
        work: &mut Work,
    ) -> [U; 2] {
        let key = (room[0], fixed_width);
        let row = &mut self.rows[i];
        if self.nodes[i].shape_key == Some(key) {
            return row.label.as_ref().map_or([U::ZERO; 2], |label| label.size);
        }
        self.nodes[i].shape_key = Some(key);
        let Some(text) = row
            .text
            .as_deref()
            .filter(|s| !s.is_empty() && !self.fonts.0.is_empty())
        else {
            row.label = None;
            return [U::ZERO; 2];
        };
        let style = &row.style.text;
        let [x, y] = row.style.scale;
        let em = [x.apply(style.size), y.apply(style.size)];
        let order = self.fonts.priority(style);
        let face = &self.fonts.0[usize::from(order[0].0)];
        let line_height = style
            .line_height
            .scaled(y)
            .absolute(em[1])
            .unwrap_or_else(|| em[1].scaled(face.height, face.em))
            .max(U::ZERO);
        let mut shaper = Shaper {
            fonts: &self.fonts,
            runs: row
                .runs
                .iter()
                .map(|run| ShapingRun {
                    run,
                    order: self.fonts.priority(&run.style),
                    em: [x.apply(run.style.size), y.apply(run.style.size)],
                    spacing: x.apply(run.style.spacing),
                })
                .collect(),
            order,
            language: self.locale.language().parse().ok(),
            em,
            spacing: x.apply(style.spacing),
            line_height,
            ascent: em[1].scaled(face.ascent, face.em),
            buffer: UnicodeBuffer::new(),
        };
        let mut out = Label {
            em,
            ..Label::default()
        };
        let mut offset = 0;
        let paragraph_spacing = style.paragraph_spacing.max(U::ZERO);
        for (idx, line) in text.split('\n').enumerate() {
            if idx > 0 && paragraph_spacing > U::ZERO {
                out.size[1] += paragraph_spacing;
            }
            let width = (style.wrap && !style.shrink && !style.ellipsis).then_some(room[0]);
            shaper.paragraph(line.trim_end_matches('\r'), offset, width, &mut out);
            offset += line.len() + 1;
        }
        if style.ellipsis && room[0] > U::ZERO {
            shaper.apply_ellipsis(room[0], &mut out);
        }
        out.fit(style, room, fixed_width);
        out.measure_ink(&self.fonts, &mut self.metrics);
        let size = out.size;
        row.label = Some(out);
        self.changed.push(row.id);
        work.shaped += 1;
        size
    }
}

impl Fonts {
    /// Register a stock OpenType face using its own family, weight and style.
    pub fn add_opentype(&mut self, bytes: Arc<[u8]>) -> Result<FontId, Error> {
        use read_fonts::tables::name::NameId;
        let font = FontRef::new(&bytes).map_err(|_| Error::Font("directory"))?;
        let names = font.name().map_err(|_| Error::Font("name"))?;
        let family = [NameId::TYPOGRAPHIC_FAMILY_NAME, NameId::FAMILY_NAME]
            .into_iter()
            .find_map(|id| {
                names
                    .name_record()
                    .iter()
                    .filter(|r| r.name_id() == id && r.is_unicode())
                    .min_by_key(|r| r.language_id() != 0x409)
                    .and_then(|n| n.string(names.string_data()).ok())
                    .map(|s| s.chars().collect::<String>())
            })
            .ok_or(Error::Font("family"))?;
        let (weight, italic) = if let Ok(os) = font.os2() {
            (os.us_weight_class(), os.fs_selection().bits() & 1 != 0)
        } else {
            // Some legacy TrueType faces supply style flags in head alone.
            let flags = font
                .head()
                .map_err(|_| Error::Font("head"))?
                .mac_style()
                .bits();
            (if flags & 1 != 0 { 700 } else { 400 }, flags & 2 != 0)
        };
        self.add(&family, weight, italic, bytes)
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
    pub fn covers(&self, text: &str) -> bool {
        text.graphemes(true)
            .all(|cluster| self.0.iter().any(|face| face.supports(cluster)))
    }

    /// Resolve a single ASCII glyph (`0-9`, etc.) and horizontal advance in Q26.6 physical pixels
    /// using the best loaded bold/regular UI face (zero system fonts).
    #[must_use]
    pub fn ascii_glyph(&self, ch: char, em_q6: i32) -> Option<(crate::RasterKey, i32)> {
        if !(1..=4096 * 64).contains(&em_q6) {
            return None;
        }
        let (idx, face) = self
            .0
            .iter()
            .enumerate()
            .filter(|(_, f)| {
                !f.italic
                    && f.font()
                        .cmap()
                        .ok()
                        .and_then(|c| c.map_codepoint(ch))
                        .is_some_and(|g| g.to_u32() != 0)
            })
            .min_by_key(|(_, f)| f.weight.abs_diff(700))
            .or_else(|| {
                self.0.iter().enumerate().find(|(_, f)| {
                    f.font()
                        .cmap()
                        .ok()
                        .and_then(|c| c.map_codepoint(ch))
                        .is_some_and(|g| g.to_u32() != 0)
                })
            })?;
        let font = face.font();
        let gid = font.cmap().ok()?.map_codepoint(ch)?;
        let adv_units = font
            .hmtx()
            .ok()
            .and_then(|h| h.advance(gid))
            .map(i32::from)
            .unwrap_or(face.em / 2);
        let adv_q6 = crate::geometry::div_round(
            i64::from(em_q6) * i64::from(adv_units),
            i64::from(face.em.max(1)),
        );
        Some((
            crate::RasterKey {
                font: FontId(u16::try_from(idx).ok()?),
                glyph: gid.to_u32(),
                em: [em_q6, em_q6],
            },
            adv_q6,
        ))
    }
}

impl FontId {
    pub(crate) fn offset(self, base: usize) -> Result<Self, Error> {
        u16::try_from(base + usize::from(self.0))
            .map(Self)
            .map_err(|_| Error::Limit("font count"))
    }
}
impl Fonts {
    pub(crate) fn append(&mut self, other: Self) {
        self.0.extend(other.0);
    }
}
