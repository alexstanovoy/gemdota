//! Shape in font units, then convert each advance and offset once. No system
//! font enumeration enters layout.
//!
//! Text stands where the game puts it. Lines are as high as the declared size makes them, or
//! `line-height` where that is more, and their baseline is four fifths down such a line. The glyphs are
//! drawn one device pixel smaller than declared, and each takes a whole number of device pixels, so
//! that all copies of a letter look alike. Boxes end on whole device pixels.
use std::{
    ops::Range,
    sync::{Arc, OnceLock},
};

use harfrust::{Direction, FontRef, Language, ShapeOptions, ShaperData, UnicodeBuffer};
use read_fonts::TableProvider;
use unicode_bidi::ParagraphBidiInfo;
use unicode_linebreak::linebreaks;
use unicode_script::{Script, UnicodeScript};
use unicode_segmentation::UnicodeSegmentation;

use crate::{Align, Error, LayoutUnit as U, Ratio, TextStyle, Ui, Viewport, Work};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct FontId(u16);

impl FontId {
    #[must_use]
    pub const fn index(self) -> u16 {
        self.0
    }
}

#[derive(Clone)]
struct Face {
    family: String,
    weight: u16,
    italic: bool,
    bytes: Arc<[u8]>,
    data: Arc<OnceLock<ShaperData>>,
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

/// Whether a cluster shows nothing, and so takes the face of its neighbour.
fn is_blank(cluster: &str) -> bool {
    cluster
        .chars()
        .all(|c| c.is_whitespace() || format_control(c))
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

    fn shaper_data(&self) -> &ShaperData {
        self.data.get_or_init(|| ShaperData::new(&self.font()))
    }
}

/// Immutable once mounted. Order breaks ties and sets the fallback order.
#[derive(Clone, Default)]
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
        self.0.push(Face {
            family: family.into(),
            weight,
            italic,
            bytes,
            data: Arc::new(OnceLock::new()),
            em,
            ascent,
            height,
        });
        Ok(id)
    }

    /// Number of registered font faces whose `harfrust::ShaperData` has been lazily initialized.
    #[must_use]
    pub fn shaper_initialized_count(&self) -> usize {
        self.0
            .iter()
            .filter(|face| face.data.get().is_some())
            .count()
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

/// What the text of a label was shaped for.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct ShapeKey {
    width: U,
    /// Whether the label is as wide as that.
    fixed_width: bool,
    least_width: U,
    /// The height that a text is made smaller for, if it is.
    shrinks_to: Option<U>,
    viewport: Viewport,
}

/// How the text of a document keeps to device pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum TextGrid {
    /// As on the pages of the game: glyphs are a pixel smaller than declared, and they, their lines
    /// and their boxes take whole pixels.
    #[default]
    Page,
    /// Not at all. What the game writes over units is not on a page: it follows them by fractions of
    /// a pixel, and our sheets for it tell the size that is seen.
    Free,
}

/// The device pixels that text keeps to, if any.
#[derive(Clone, Copy)]
pub(crate) struct Grid(Option<Viewport>);

impl Grid {
    /// How much smaller than declared glyphs are drawn.
    fn shrink(self) -> U {
        self.0.map_or(U::ZERO, |viewport| viewport.pixels(1))
    }

    /// By how much a text that does not fit is made smaller at a time.
    fn step(self) -> U {
        self.0.map_or(U::px(1), |viewport| viewport.pixels(1))
    }

    pub(crate) fn nearest(self, length: U) -> U {
        self.0
            .map_or(length, |viewport| viewport.nearest_pixels(length))
    }

    /// Without the part of a pixel at its end.
    pub(crate) fn whole(self, length: U) -> U {
        self.0
            .map_or(length, |viewport| viewport.whole_pixels(length))
    }

    fn touched(self, length: U) -> U {
        self.0
            .map_or(length, |viewport| viewport.touched_pixels(length))
    }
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
    /// Where the next line starts.
    top: U,
    grid: Grid,
    buffer: UnicodeBuffer,
}

struct ShapingRun<'a> {
    run: &'a crate::TextRun,
    em: [U; 2],
    spacing: U,
    order: Vec<FontId>,
}

impl Face {
    /// The height of a line whose sheet tells none: that of its glyphs in whole device pixels, and
    /// what they are smaller than declared. In the game 0.51 of a pixel is dropped and 0.59 makes one
    /// more, so it is taken to round up from 0.55.
    fn natural_height(&self, em: U, grid: Grid) -> U {
        let shrink = grid.shrink();
        let glyphs = (em - shrink).scaled(self.height, self.em);
        grid.whole(glyphs + shrink.scaled(9, 20)) + shrink
    }

    /// How deep the baseline of such a line is: every device pixel that its glyphs reach into.
    fn ascent(&self, em: U, grid: Grid) -> U {
        grid.touched((em - grid.shrink()).scaled(self.ascent, self.em))
    }
}

impl Shaper<'_> {
    /// The size that glyphs of a declared size are drawn at.
    fn drawn(&self, em: U) -> U {
        (em - self.grid.shrink()).max(self.grid.shrink())
    }

    /// How far a face reaches above and below the baseline, in whole device pixels.
    fn extent(&self, font: FontId, em: U) -> [U; 2] {
        let face = &self.fonts.0[usize::from(font.0)];
        [face.ascent, face.height - face.ascent]
            .map(|units| self.grid.touched(em.scaled(units, face.em)))
    }

    /// The place among `runs` of the one that holds this byte of the text.
    fn run_at(&self, byte: usize) -> Option<usize> {
        let index = self.runs.partition_point(|r| r.run.bytes.end <= byte);
        let run = self.runs.get(index)?;
        run.run.bytes.contains(&byte).then_some(index)
    }

    /// The face of a space that nothing stands before: that of the first letter after it in the same
    /// run, or its own where there is none.
    fn face_ahead(&self, text: &str, start: usize, key: Option<usize>) -> FontId {
        let order = key.map_or(&self.order, |n| &self.runs[n].order);
        let ahead = text.grapheme_indices(true);
        let mut ahead = ahead.take_while(|(offset, _)| self.run_at(start + offset) == key);
        let letter = ahead.find(|(_, grapheme)| !is_blank(grapheme));
        self.face_for(order, letter.map_or(" ", |(_, letter)| letter))
    }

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
            let key = self.run_at(start + offset);
            // As in Pango, a space goes on in the face of what is before it: the digits of the game
            // have a wide one of their own, which must not come between words.
            let font = if is_blank(grapheme) {
                let before = spans.last().filter(|(_, _, run, _)| *run == key);
                before.map_or_else(
                    || self.face_ahead(&text[offset..], start + offset, key),
                    |&(font, ..)| font,
                )
            } else {
                self.face_for(key.map_or(&self.order, |n| &self.runs[n].order), grapheme)
            };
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
            let em = em.map(|declared| self.drawn(declared));
            let face = &self.fonts.0[usize::from(id.0)];
            let shaper = face.shaper_data().shaper(&face.font()).build();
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
                let advance = self.grid.nearest(x(pos.x_advance));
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
            let word = advances[previous..end].iter();
            let word = word.fold(U::ZERO, |width, &advance| width + advance);
            // The game wants room for the space after a word as well.
            if previous > start && used + word > width {
                let last = start + text[start..previous].trim_end_matches([' ', '\t']).len();
                let first = out.glyphs.len();
                self.shape_line(&bidi, offset, start..last, &mut out.glyphs);
                self.finish_line(first, out);
                start = previous;
                used = U::ZERO;
            }
            used += word;
            previous = end;
        }
        let first = out.glyphs.len();
        self.shape_line(&bidi, offset, start..text.len(), &mut out.glyphs);
        self.finish_line(first, out);
    }

    fn finish_line(&mut self, first: usize, out: &mut Label) {
        let mut ascent = self.ascent;
        let mut descent = self.line_height - self.ascent;
        // What is of another face or size stands out of the line by as many whole pixels as its own
        // rounded metrics exceed those of the label. That goes for a letter as well that the face of
        // the label does not have.
        let own_em = self.drawn(self.em[1]);
        let [own_ascent, own_descent] = self.extent(self.order[0], own_em);
        for glyph in &out.glyphs[first..] {
            if glyph.inline_image {
                ascent = ascent.max(glyph.em[1]);
            } else if glyph.font != self.order[0] || glyph.em[1] != own_em {
                let [above, below] = self.extent(glyph.font, glyph.em[1]);
                ascent = ascent.max(self.ascent + above - own_ascent);
                descent = descent.max(self.line_height - self.ascent + below - own_descent);
            }
        }
        let height = ascent + descent;
        let baseline = self.top + ascent;
        out.size[1] = self.top + height;
        // Lines follow each other closer than they are high by what their glyphs are smaller than
        // declared.
        self.top += height - self.grid.shrink();
        let mut width = U::ZERO;
        for glyph in &mut out.glyphs[first..] {
            glyph.origin[0] += width;
            glyph.origin[1] += baseline;
            width += glyph.advance;
            out.missing += usize::from(glyph.glyph == 0 && !glyph.inline_image);
        }
        // The spacing after the last letter counts for nothing where a line is put into the middle or at
        // the end. A label as wide as its text has the room of two behind that letter all the same.
        let behind = self.spacing_after(&out.glyphs[first..]);
        out.lines.push(Line {
            glyphs: first..out.glyphs.len(),
            width: width - behind,
            baseline,
        });
        out.size[0] = out.size[0].max(width + behind);
    }

    /// The letter spacing that a line ends with.
    fn spacing_after(&self, line: &[Glyph]) -> U {
        let last = line.last().filter(|glyph| !glyph.inline_image);
        last.filter(|glyph| glyph.advance != U::ZERO)
            .map_or(U::ZERO, |glyph| {
                let at = glyph.cluster as usize;
                let run = self.runs.iter().find(|run| run.run.bytes.contains(&at));
                run.map_or(self.spacing, |run| run.spacing)
            })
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

/// What the sheet and the document say of the text of a label.
struct Setting<'a> {
    fonts: &'a Fonts,
    style: &'a TextStyle,
    runs: &'a [crate::TextRun],
    text: &'a str,
    /// How much larger the label is drawn along each axis than its sheet says.
    scale: [Ratio; 2],
    language: Option<Language>,
    grid: Grid,
    /// How wide a line gets before it ends in dots, if it does.
    ellipsis_at: Option<U>,
}

/// How the lines of a text stand.
struct Spacing {
    /// Whether the sheet tells how high they are.
    is_given: bool,
    /// How high a line of these letters is by itself, and an empty one between paragraphs.
    natural: U,
    empty: Option<U>,
}

impl<'a> Setting<'a> {
    /// What shapes the text with letters smaller than the sheet has them by `lowered`.
    fn shaper(&self, lowered: U) -> (Shaper<'a>, Spacing) {
        let (style, grid) = (self.style, self.grid);
        let [x, y] = self.scale;
        let [wide, high] = [x, y].map(|scale| scale.apply(style.size));
        let em = (high - lowered).max(grid.step());
        let is_lowered = lowered > U::ZERO && high > U::ZERO;
        // Letters that are drawn wider than high stay as much wider.
        let in_proportion = |size: U| match is_lowered {
            true => size.scaled(em.raw(), high.raw()),
            false => size,
        };
        let em = [in_proportion(wide).max(grid.step()), em];
        // Words of another size get smaller in the same proportion.
        let lower = |size: U| match is_lowered {
            true => grid.nearest(in_proportion(size)),
            false => size,
        };
        let order = self.fonts.priority(style);
        let face = &self.fonts.0[usize::from(order[0].0)];
        let natural = face.natural_height(em[1], grid);
        let given_height = match style.line_height {
            crate::Length::Percent(ratio) => {
                Some(ratio.apply(em[1])).filter(|height| *height > natural)
            }
            other => other.scaled(y).absolute(em[1]),
        }
        .map(|height| height.max(U::ZERO));
        // Letters stand no higher in a line that is too low for them than in one of their own.
        let natural_ascent = face.ascent(em[1], grid);
        let ascent = given_height.map_or(natural_ascent, |height| {
            grid.whole(height.scaled(4, 5)).max(natural_ascent)
        });
        let runs = self.runs.iter().map(|run| ShapingRun {
            run,
            order: self.fonts.priority(&run.style),
            em: [x, y].map(|scale| lower(scale.apply(run.style.size))),
            spacing: x.apply(run.style.spacing),
        });
        // The spacing of paragraphs is the size of the text that an empty line between them would have.
        let empty = Some(style.paragraph_spacing)
            .filter(|spacing| *spacing > U::ZERO)
            .map(|spacing| face.natural_height(spacing, grid));
        let shaper = Shaper {
            fonts: self.fonts,
            runs: runs.collect(),
            order,
            language: self.language.clone(),
            em,
            spacing: x.apply(style.spacing),
            line_height: given_height.unwrap_or(natural),
            ascent,
            top: U::ZERO,
            grid,
            buffer: UnicodeBuffer::new(),
        };
        let spacing = Spacing {
            is_given: given_height.is_some(),
            natural,
            empty,
        };
        (shaper, spacing)
    }

    /// The text in lines no wider than `width`, if they may break.
    fn set(&self, width: Option<U>, lowered: U) -> Label {
        let (mut shaper, spacing) = self.shaper(lowered);
        let grid = self.grid;
        let mut out = Label {
            em: shaper.em,
            ..Label::default()
        };
        let mut offset = 0;
        let mut before = 0;
        // How far down the text would end if the sheet told nothing of its lines.
        let mut natural_end = U::ZERO;
        for line in self.text.split('\n') {
            let top = shaper.top;
            before = out.lines.len();
            shaper.paragraph(line.trim_end_matches('\r'), offset, width, &mut out);
            if let Some(height) = spacing.empty.filter(|_| line.trim().is_empty()) {
                shaper.top = top + height;
                out.size[1] = shaper.top;
                natural_end += height;
            } else {
                let lines = (out.lines.len() - before) as i32;
                natural_end += (spacing.natural - grid.shrink()).scaled(lines, 1);
            }
            offset += line.len() + 1;
        }
        // The game leaves a device pixel more below a last paragraph that takes several lines.
        // Where the sheet tells how high they are, lines that are too low for their letters follow
        // each other closer, and the box is still as high as without that.
        let is_wrapped = out.lines.len() > before + 1;
        let below = if is_wrapped { grid.shrink() } else { U::ZERO };
        out.size[1] = if spacing.is_given {
            out.size[1].max(natural_end + grid.shrink() + below)
        } else {
            out.size[1] + below
        };
        if let Some(width) = self.ellipsis_at {
            shaper.apply_ellipsis(width, &mut out);
        }
        out.size = [grid.touched(out.size[0]), grid.whole(out.size[1])];
        out
    }

    /// The text as large as it is in `room`. It takes more lines first, as many as there is height
    /// for, and only then gets smaller, by whole device pixels as in the game.
    fn fitted(&self, room: [U; 2]) -> Label {
        let width = (self.style.wrap && !self.style.ellipsis).then_some(room[0]);
        let whole = self.set(width, U::ZERO);
        if !self.style.shrink || whole.fits(room) {
            return whole;
        }
        // A label that is only too low for its text stays as wide as that would have been.
        let wide = whole.size[0].min(room[0]);
        let step = self.grid.step();
        let smallest = whole.em[1].raw() / step.raw().max(1) - 1;
        let lowered = |steps: i32| self.set(width, step.scaled(steps, 1));
        // Most texts fit a pixel or two lower, so the steps start small and double. What is between
        // the last two of them is halved until the largest that fits is left.
        let (mut too_large, mut steps, mut out) = (0, 1, whole);
        while steps <= smallest {
            out = lowered(steps);
            if out.fits(room) || steps == smallest {
                break;
            }
            (too_large, steps) = (steps, (2 * steps).min(smallest));
        }
        while steps - too_large > 1 && out.fits(room) {
            let middle = too_large.midpoint(steps);
            let label = lowered(middle);
            if label.fits(room) {
                (steps, out) = (middle, label);
            } else {
                too_large = middle;
            }
        }
        out.size[0] = out.size[0].max(wide);
        out
    }
}

impl Label {
    /// Whether it goes into `room`. A side of it without a length has no end.
    fn fits(&self, room: [U; 2]) -> bool {
        (0..2).all(|axis| self.size[axis] <= room[axis] || room[axis] <= U::ZERO)
    }

    /// Puts each line where the sheet has it across a label of this `width`.
    fn align(&mut self, align: Align, width: U, grid: Grid) {
        for line in &self.lines {
            let free = width - line.width;
            let offset = match align {
                Align::Start => U::ZERO,
                Align::Center => grid.nearest(free.scaled(1, 2)),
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
    /// True if any shaped label in this document currently reports missing glyphs (`missing > 0`),
    /// signaling that deferred fallback font faces should be loaded.
    #[must_use]
    pub fn has_missing_glyphs(&self) -> bool {
        self.rows
            .iter()
            .any(|row| row.label.as_ref().is_some_and(|label| label.missing > 0))
    }
    pub fn set_fonts(&mut self, fonts: Arc<Fonts>) {
        if Arc::ptr_eq(&fonts, &self.fonts) {
            return;
        }
        self.fonts = fonts;
        self.metrics.clear();
        self.invalidate_labels();
    }

    pub(crate) fn text_grid(&self) -> Grid {
        Grid((self.text_grid == TextGrid::Page).then_some(self.viewport))
    }

    pub(crate) fn set_text_grid(&mut self, text_grid: TextGrid) {
        if self.text_grid == text_grid {
            return;
        }
        self.text_grid = text_grid;
        self.invalidate_labels();
    }

    fn invalidate_labels(&mut self) {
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
        least_width: U,
        work: &mut Work,
    ) -> [U; 2] {
        let grid = self.text_grid();
        let row = &mut self.rows[i];
        let shrinks_to = row.style.text.shrink.then_some(room[1]);
        let key = ShapeKey {
            width: room[0],
            fixed_width,
            least_width,
            shrinks_to,
            viewport: self.viewport,
        };
        if self.nodes[i].shape_key == Some(key) {
            return row.label.as_ref().map_or([U::ZERO; 2], |label| label.size);
        }
        self.nodes[i].shape_key = Some(key);
        // A field to type in has a line for its caret before there is a letter in it.
        let is_field = crate::document::is_text_entry_kind(&row.kind);
        let text = row.text.as_deref().or(is_field.then_some(""));
        let Some(text) = text.filter(|s| (is_field || !s.is_empty()) && !self.fonts.0.is_empty())
        else {
            row.label = None;
            return [U::ZERO; 2];
        };
        let style = &row.style.text;
        let setting = Setting {
            fonts: &self.fonts,
            style,
            runs: &row.runs,
            text,
            scale: row.style.scale,
            language: self.locale.language().parse().ok(),
            grid,
            ellipsis_at: Some(room[0]).filter(|width| style.ellipsis && *width > U::ZERO),
        };
        let mut out = setting.fitted(room);
        let width = if fixed_width {
            room[0]
        } else {
            // At least as wide as its `min-width`.
            out.size[0].max(least_width)
        };
        out.align(style.align, width, grid);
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
}

impl FontId {
    pub(crate) fn offset(self, base: usize) -> Result<Self, Error> {
        u16::try_from(base + usize::from(self.0))
            .map(Self)
            .map_err(|_| Error::Limit("font count"))
    }
}
impl Fonts {
    pub fn append(&mut self, other: Self) {
        self.0.extend(other.0);
    }
}
