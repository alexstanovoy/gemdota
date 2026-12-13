//! Stable in-memory Panorama draw protocol. See DRAW.md for coordinate,
//! atlas, clipping, publication and resource lifetime conventions.
#[path = "panorama.rs"]
mod retained;
pub use retained::{OverlayCut, Panorama, PanoramaError};
use crate::{
    Affine, Color, DocumentId, FontId, Fonts, Glyph, ImageSource, LayoutUnit as U, Overflow, Panel,
    PanelId, PhysicalPx, RasterKey, Ratio, Rect, Ui, Viewport, geometry::div_round,
};
use std::{ops::Range, sync::Arc};

pub const FORMAT_VERSION: u32 = 1;
pub type Corners = [[i32; 2]; 4];

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Source {
    Solid,
    Image(ImageSource),
    Gradient(Arc<str>),
    Glyph { key: RasterKey, cluster: u32 },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Quad {
    pub panel: PanelId,
    pub source: Source,
    pub corners: Corners,
    pub clip: [i32; 4],
    pub tint: Color,
    pub brightness: Ratio,
    pub saturation: Ratio,
    pub contrast: Ratio,
    pub radius: i32,
    pub progress: Option<Ratio>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Text {
    pub panel: PanelId,
    pub quads: Range<u32>,
    pub font: FontId,
    pub em: [i32; 2],
    pub color: Color,
    pub underline: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Clip {
    pub panel: PanelId,
    pub corners: Corners,
    pub axes: [bool; 2],
    pub radius: i32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Op {
    PushClip(u32),
    Quad(u32),
    Text(u32),
    PopClip,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Offset {
    op: u32,
    quad: u32,
    text: u32,
    clip: u32,
}

#[derive(Default)]
struct Stream {
    ops: Vec<Op>,
    quads: Vec<Quad>,
    text: Vec<Text>,
    clips: Vec<Clip>,
}

impl Stream {
    fn clear(&mut self) {
        self.ops.clear();
        self.quads.clear();
        self.text.clear();
        self.clips.clear();
    }
    fn end(&self) -> Offset {
        Offset {
            op: self.ops.len() as u32,
            quad: self.quads.len() as u32,
            text: self.text.len() as u32,
            clip: self.clips.len() as u32,
        }
    }
    fn span(&self, start: Offset) -> Offset {
        let end = self.end();
        Offset {
            op: end.op - start.op,
            quad: end.quad - start.quad,
            text: end.text - start.text,
            clip: end.clip - start.clip,
        }
    }
}

/// Caller-owned retained render input. A baseline contains all visible
/// quads. `refresh` patches equal-length ranges and rebuilds on shape changes.
pub struct DrawList {
    document: DocumentId,
    viewport: Viewport,
    revision: u64,
    order_revision: u64,
    fonts: Arc<Fonts>,
    data: Stream,
    ranges: Vec<(Offset, Offset)>,
    updates: Vec<Range<u32>>,
    scratch: Stream,
    stack: Vec<usize>,
}

impl Ui {
    pub fn draw_list(&self) -> DrawList {
        let mut list = DrawList {
            document: self.id,
            viewport: self.viewport,
            revision: self.revision,
            order_revision: self.order_revision,
            fonts: self.fonts.clone(),
            data: Stream::default(),
            ranges: Vec::new(),
            updates: Vec::new(),
            scratch: Stream::default(),
            stack: Vec::new(),
        };
        list.rebuild(self);
        list
    }
}

impl DrawList {
    pub fn document(&self) -> DocumentId {
        self.document
    }
    pub fn viewport(&self) -> Viewport {
        self.viewport
    }
    pub fn fonts(&self) -> &Fonts {
        &self.fonts
    }
    pub fn font_set(&self) -> &Arc<Fonts> {
        &self.fonts
    }
    pub fn ops(&self) -> &[Op] {
        &self.data.ops
    }
    pub fn clips(&self) -> &[Clip] {
        &self.data.clips
    }
    pub fn quads(&self) -> &[Quad] {
        &self.data.quads
    }
    pub fn text(&self) -> &[Text] {
        &self.data.text
    }
    pub fn updates(&self) -> &[Range<u32>] {
        &self.updates
    }

    pub fn refresh(&mut self, ui: &Ui) {
        self.updates.clear();
        if self.ranges.len() != ui.rows.len()
            || self.document != ui.id
            || self.viewport != ui.viewport
            || self.order_revision != ui.order_revision
            || !Arc::ptr_eq(&self.fonts, &ui.fonts)
        {
            self.rebuild(ui);
            return;
        }
        if self.revision == ui.revision {
            return;
        }
        if self.revision.wrapping_add(1) != ui.revision || ui.changed().is_empty() {
            self.rebuild(ui);
            return;
        }
        for &id in ui.changed() {
            let i = id.index();
            let (start, len) = self.ranges[i];
            self.scratch.clear();
            emit(&mut self.scratch, &ui.rows[i], self.viewport, start);
            if self.scratch.end() != len {
                self.rebuild(ui);
                return;
            }
            let range = start.quad..start.quad + len.quad;
            if !range.is_empty() {
                self.updates.push(range);
            }
            patch(&mut self.data.quads, &self.scratch.quads, start.quad);
            patch(&mut self.data.text, &self.scratch.text, start.text);
            patch(&mut self.data.clips, &self.scratch.clips, start.clip);
            patch(&mut self.data.ops, &self.scratch.ops, start.op);
        }
        self.updates.sort_unstable_by_key(|r| r.start);
        self.updates.dedup_by(|a, b| {
            if a.start == b.end {
                b.end = a.end;
                true
            } else {
                false
            }
        });
        self.revision = ui.revision;
    }

    fn rebuild(&mut self, ui: &Ui) {
        self.document = ui.id;
        self.viewport = ui.viewport;
        self.revision = ui.revision;
        self.order_revision = ui.order_revision;
        self.fonts = ui.fonts.clone();
        self.updates.clear();
        self.data.clear();
        self.ranges.resize(ui.rows.len(), Default::default());
        for &id in ui.paint_order() {
            let i = id.index();
            while self
                .stack
                .last()
                .is_some_and(|&j| i <= j || i >= ui.nodes[j].end)
            {
                self.stack.pop();
                self.data.ops.push(Op::PopClip);
            }
            let start = self.data.end();
            emit(&mut self.data, &ui.rows[i], ui.viewport, Offset::default());
            let len = self.data.span(start);
            if len.clip > 0 {
                self.stack.push(i);
            }
            self.ranges[i] = (start, len);
        }
        while self.stack.pop().is_some() {
            self.data.ops.push(Op::PopClip);
        }
        let end = self.data.end().quad;
        if end > 0 {
            self.updates.push(0..end);
        }
    }
}

fn patch<T: Clone>(dest: &mut [T], src: &[T], first: u32) {
    let start = first as usize;
    dest[start..start + src.len()].clone_from_slice(src);
}

fn physical(vp: Viewport, point: [U; 2]) -> [i32; 2] {
    let [x, y, _, _] = vp.physical(Rect {
        origin: point,
        size: [U::ZERO; 2],
    });
    [x.raw(), y.raw()]
}

fn corners(vp: Viewport, map: Affine, r: Rect) -> Corners {
    let [x, y] = r.origin;
    let end = r.end(0);
    let bottom = r.end(1);
    [[x, y], [end, y], [end, bottom], [x, bottom]].map(|p| physical(vp, map.map(p)))
}

fn scissor(vp: Viewport, clip: Rect) -> [i32; 4] {
    let [left, top, w, h] = vp.physical(clip).map(PhysicalPx::raw);
    [left, top, left.saturating_add(w), top.saturating_add(h)]
}

fn glyph_corners(vp: Viewport, map: Affine, origin: [U; 2], glyph: &Glyph) -> Option<Corners> {
    let ([left, top], [width, height]) = glyph.bitmap(vp)?;
    let base = physical(
        vp,
        map.map(std::array::from_fn(|a| origin[a] + glyph.origin[a])),
    );
    let right = left.saturating_add_unsigned(width);
    let bottom = top.saturating_add_unsigned(height);
    let points = [[left, top], [right, top], [right, bottom], [left, bottom]];
    Some(points.map(|[x, y]| {
        std::array::from_fn(|a| {
            let [u, v] = map.linear[a];
            let dx = u.apply(U::px(x));
            let dy = v.apply(U::px(y));
            base[a].saturating_add((dx + dy).raw())
        })
    }))
}

struct Writer<'a> {
    stream: &'a mut Stream,
    panel: &'a Panel,
    viewport: Viewport,
    base: Offset,
    clip: [i32; 4],
}

fn emit(stream: &mut Stream, panel: &Panel, viewport: Viewport, base: Offset) {
    let g = panel.geometry;
    if !g.visible {
        return;
    }
    let clip = scissor(viewport, g.clip);
    let mut w = Writer {
        stream,
        panel,
        viewport,
        base,
        clip,
    };
    let radius = viewport.scale(g.radius).raw();
    if g.rect.size.iter().all(|&u| u > U::ZERO) && clip[0] < clip[2] && clip[1] < clip[3] {
        let style = &panel.style;
        if let Some(color) = style.background {
            w.rect(g.rect, Source::Solid, color, radius);
        } else if let Some(value) = style
            .property("background-color")
            .filter(|s| s.starts_with("gradient("))
        {
            w.rect(g.rect, Source::Gradient(value.into()), [255; 4], radius);
        }
        let tint = style.wash.unwrap_or([255; 4]);
        if let Some(path) = style.property("background-image").and_then(url) {
            w.rect(
                g.rect,
                Source::Image(ImageSource::Stock(path.into())),
                tint,
                radius,
            );
        }
        if let Some(image) = &panel.image {
            w.rect(
                g.content_box,
                Source::Image(image.source().clone()),
                tint,
                radius,
            );
        }
        if let Some(map) = &panel.map {
            if let Some(sight) = &map.sight {
                w.rect(
                    g.content_box,
                    Source::Image(sight.source().clone()),
                    [255; 4],
                    0,
                );
            }
            w.clip = scissor(viewport, g.clip.intersect(g.bounds()));
            for marker in &map.markers {
                if let Some(rect) = marker.rect(panel) {
                    w.rect(
                        rect,
                        Source::Image(marker.image.source().clone()),
                        [255; 4],
                        0,
                    );
                }
            }
            w.clip = clip;
        }
        w.text();
    }
    let axes = panel
        .style
        .layout
        .overflow
        .map(|o| matches!(o, Overflow::Clip | Overflow::Scroll));
    if axes != [false, false] {
        let index = base.clip + w.stream.clips.len() as u32;
        w.stream.ops.push(Op::PushClip(index));
        w.stream.clips.push(Clip {
            panel: panel.id,
            corners: corners(viewport, g.transform, g.rect),
            axes,
            radius,
        });
    }
}

fn url(s: &str) -> Option<&str> {
    let path = s
        .strip_prefix("url(")?
        .split_once(')')?
        .0
        .trim()
        .trim_matches(['\'', '"']);
    Some(path.strip_prefix("s2r://").unwrap_or(path))
}

impl Writer<'_> {
    fn quad(&mut self, points: Corners, source: Source, mut tint: Color, radius: i32) {
        let style = &self.panel.style;
        tint[3] = div_round(
            i64::from(tint[3]) * i64::from(self.panel.geometry.opacity.raw()),
            65536,
        ) as u8;
        self.stream.quads.push(Quad {
            panel: self.panel.id,
            source,
            corners: points,
            clip: self.clip,
            tint,
            brightness: style.brightness,
            saturation: style.saturation,
            contrast: style.contrast,
            radius,
            progress: self.panel.value,
        });
    }

    fn rect(&mut self, rect: Rect, source: Source, tint: Color, radius: i32) {
        let points = corners(self.viewport, self.panel.geometry.transform, rect);
        self.stream
            .ops
            .push(Op::Quad(self.base.quad + self.stream.quads.len() as u32));
        self.quad(points, source, tint, radius);
    }

    fn text(&mut self) {
        let p = self.panel;
        let Some(label) = &p.label else {
            return;
        };
        let g = p.geometry;
        for line in &label.lines {
            let mut current = None;
            for glyph in &label.glyphs[line.glyphs.clone()] {
                let cluster = glyph.cluster;
                let run = p
                    .runs
                    .iter()
                    .find(|run| run.bytes.contains(&(cluster as usize)));
                if glyph.inline_image {
                    if let Some(path) = run.and_then(|r| r.image.as_ref())
                        && let Some(mut rect) = glyph.ink
                    {
                        for a in 0..2 {
                            rect.origin[a] += g.content_box.origin[a];
                        }
                        self.rect(
                            rect,
                            Source::Image(ImageSource::Stock(path.clone())),
                            [255; 4],
                            0,
                        );
                    }
                    current = None;
                    continue;
                }
                let Some(key) = glyph.raster_key(self.viewport) else {
                    continue;
                };
                let Some(points) =
                    glyph_corners(self.viewport, g.transform, g.content_box.origin, glyph)
                else {
                    continue;
                };
                let color = run.map_or(p.style.text.color, |s| s.style.color);
                let underline = run.is_some_and(|s| s.underline);
                let group = (key.font, key.em, color, underline);
                if current != Some(group) {
                    let first = self.base.quad + self.stream.quads.len() as u32;
                    self.stream
                        .ops
                        .push(Op::Text(self.base.text + self.stream.text.len() as u32));
                    self.stream.text.push(Text {
                        panel: p.id,
                        quads: first..first,
                        font: key.font,
                        em: key.em,
                        color,
                        underline,
                    });
                    current = Some(group);
                }
                self.quad(points, Source::Glyph { key, cluster }, color, 0);
                self.stream.text.last_mut().expect("current run").quads.end += 1;
            }
        }
    }
}
