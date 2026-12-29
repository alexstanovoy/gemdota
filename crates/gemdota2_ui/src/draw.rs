//! Stable in-memory Panorama draw protocol. See DRAW.md for coordinate,
//! atlas, clipping, publication and resource lifetime conventions.
#[path = "panorama.rs"]
mod retained;
use crate::{
    Affine, BackgroundAxis, BackgroundPos, BackgroundSize, BorderStyle, Brush, Color, CssClip,
    DocumentId, DropShadow, FontId, Fonts, Glyph, HealthPips, ImageScaling, ImageSource, Label,
    LayoutUnit as U, Overflow, Panel, PanelId, PhysicalPx, RasterKey, Ratio, Rect, Ui, Viewport,
    filters::{Filters, washed},
    geometry::div_round,
    raster::ShadowMask,
    turntable::Turntable,
};
use gemdota2_gpu_types::overlay::{
    BLUR_MAX_ATLAS_SIZE, BlendMode, BlurShelves, MAX_BLUR_CLIPS, MAX_BLUR_GRADIENTS,
    MAX_BLUR_QUADS, MAX_BLUR_REGIONS, OverlayGradient, PaintRegion, RadialClip, ShadowMode,
    blur_atlas_cell,
};
pub use retained::{GlyphAtlasStats, OverlayBlurLayer, OverlayCut, Panorama, PanoramaError};
use std::{ops::Range, sync::Arc};

pub const FORMAT_VERSION: u32 = 1;
pub type Corners = [[i32; 2]; 4];
const MAX_REPEAT_TILES: usize = 64;
pub const MAX_BLUR_LAYERS: usize = MAX_BLUR_REGIONS;

/// Parsed camera and target attributes from `<DOTAScenePanel>`, `<DOTAPortrait>`,
/// or `<DOTAParticleScenePanel>` XML/runtime attributes (fixed-point Q26.6).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ScenePanelAttrs {
    pub unit: Option<Arc<str>>,
    pub map: Option<Arc<str>>,
    pub camera_name: Option<Arc<str>>,
    pub camera_origin_q6: Option<[i32; 3]>,
    pub look_at_q6: Option<[i32; 3]>,
    pub fov_q6: Option<i32>,
    pub square_pixels: Option<bool>,
    pub particle_only: bool,
    /// Whether the hero stands in it as in the loadout, but on nothing.
    pub full_body: bool,
    /// How far its model is turned by hand, counterclockwise as seen from above.
    pub yaw_q6: i32,
    /// The entities of the map that play because a handler started them.
    pub started: Vec<Arc<str>>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OffscreenSource {
    /// Per-panel layer Gaussian blur (`blur: gaussian(σx[, σy[, passes]])`).
    /// `layer` indexes `DrawList::blur_layers()`.
    LayerBlur { layer: u16 },
    /// `<DOTAScenePanel>` / `<DOTAPortrait>` offscreen 3D sub-viewport target.
    ScenePanel {
        panel: PanelId,
        kind: Arc<str>,
        attrs: ScenePanelAttrs,
    },
    /// `<DOTAParticleScenePanel>` offscreen UI particle target.
    ParticleScene {
        panel: PanelId,
        particle: Option<Arc<str>>,
        attrs: ScenePanelAttrs,
    },
    /// `<DOTAHeroMovie>`: the film of a hero, such as `npc_dota_hero_axe`.
    Film { hero: Arc<str> },
}

/// Self-contained draw sub-stream for one blurred panel and its descendants.
/// Nested `blur:` declarations inside an already-captured blurred subtree are flattened
/// into the enclosing blur layer so each subtree composites once in paint order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BlurLayer {
    pub panel: PanelId,
    /// Deviation of the Gaussian blur in Q26.6 pixels of the screen.
    pub sigma_q6: i32,
    /// Padded pixel-aligned screen-space bounds `[min_x, min_y, max_x, max_y]` in Q26.6 physical pixels.
    pub bounds_q6: [i32; 4],
    pub ops: Vec<Op>,
    pub quads: Vec<Quad>,
    pub text: Vec<Text>,
    pub clips: Vec<Clip>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Source {
    Solid,
    Image(ImageSource),
    Gradient(Arc<str>),
    Glyph { key: RasterKey, cluster: u32 },
    Offscreen(OffscreenSource),
}

/// Optional opacity mask texture sampled alongside a quad.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QuadOpacityMask {
    pub source: ImageSource,
    pub uv_q16: [u32; 4],
    pub strength: Ratio,
    /// When true, scale both linear RGB colour and alpha cover by the mask texel instead of
    /// applying CSS luminance opacity masking.
    pub modulate_rgba: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Quad {
    pub panel: PanelId,
    pub source: Source,
    pub corners: Corners,
    pub clip: [i32; 4],
    pub uv_q16: [u32; 4],
    pub tint: Color,
    pub brightness: Ratio,
    pub saturation: Ratio,
    pub contrast: Ratio,
    pub hue_turn: i32,
    pub radius: i32,
    pub radii: [i32; 4],
    pub border: [i32; 4],
    pub progress: Option<Ratio>,
    pub radial_clip: Option<RadialClip>,
    pub shadow_blur: i32,
    pub shadow_mode: ShadowMode,
    pub silhouette: bool,
    pub blend: BlendMode,
    pub gradient: Option<OverlayGradient>,
    pub opacity_mask: Option<QuadOpacityMask>,
    pub opacity_brush: Option<OverlayGradient>,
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
    pub radii: [i32; 4],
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
    blur_layers: Vec<BlurLayer>,
    in_blur: Vec<bool>,
    ranges: Vec<(Offset, Offset)>,
    /// What a panel draws over its children.
    ranges_over: Vec<(Offset, Offset)>,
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
            blur_layers: Vec::new(),
            in_blur: Vec::new(),
            ranges: Vec::new(),
            ranges_over: Vec::new(),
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
    pub fn blur_layers(&self) -> &[BlurLayer] {
        &self.blur_layers
    }
    pub fn updates(&self) -> &[Range<u32>] {
        &self.updates
    }

    /// Composite a modal `DrawList` above a `base` `DrawList`.
    /// Both lists share the same `Viewport` and `Arc<Fonts>` so one `Panorama` adapter
    /// compiles base blur/scene layers and modal into a single `Publication`.
    #[must_use]
    pub fn composite_over(base: &DrawList, modal: &DrawList) -> Self {
        let mut data = Stream {
            ops: Vec::with_capacity(base.data.ops.len() + modal.data.ops.len()),
            quads: Vec::with_capacity(base.data.quads.len() + modal.data.quads.len()),
            text: Vec::with_capacity(base.data.text.len() + modal.data.text.len()),
            clips: Vec::with_capacity(base.data.clips.len() + modal.data.clips.len()),
        };
        data.ops.extend_from_slice(&base.data.ops);
        data.quads.extend(base.data.quads.iter().cloned());
        data.text.extend(base.data.text.iter().cloned());
        data.clips.extend_from_slice(&base.data.clips);

        let mut blur_layers = base.blur_layers.clone();

        let quad_off = data.quads.len() as u32;
        let text_off = data.text.len() as u32;
        let clip_off = data.clips.len() as u32;
        let blur_off = blur_layers.len() as u16;

        for layer in &modal.blur_layers {
            if blur_layers.len() < MAX_BLUR_LAYERS {
                blur_layers.push(layer.clone());
            }
        }
        data.clips.extend_from_slice(&modal.data.clips);
        for q in &modal.data.quads {
            let mut shifted = q.clone();
            if let Source::Offscreen(OffscreenSource::LayerBlur { layer }) = &mut shifted.source {
                *layer = layer.saturating_add(blur_off);
            }
            data.quads.push(shifted);
        }
        for t in &modal.data.text {
            let mut shifted = t.clone();
            shifted.quads = (shifted.quads.start + quad_off)..(shifted.quads.end + quad_off);
            data.text.push(shifted);
        }
        for &op in &modal.data.ops {
            data.ops.push(match op {
                Op::PushClip(c) => Op::PushClip(c + clip_off),
                Op::Quad(q) => Op::Quad(q + quad_off),
                Op::Text(t) => Op::Text(t + text_off),
                Op::PopClip => Op::PopClip,
            });
        }

        Self {
            document: modal.document,
            viewport: modal.viewport,
            revision: 0,
            order_revision: 0,
            fonts: base.fonts.clone(),
            data,
            blur_layers,
            in_blur: Vec::new(),
            ranges: Vec::new(),
            ranges_over: Vec::new(),
            updates: Vec::new(),
            scratch: Stream::default(),
            stack: Vec::new(),
        }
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
        if ui
            .changed()
            .iter()
            .any(|id| self.in_blur[id.index()] || is_layer(ui, id.index()))
        {
            self.rebuild(ui);
            return;
        }
        for &id in ui.changed() {
            let i = id.index();
            for ((start, len), paint) in [
                (self.ranges[i], emit as Paint),
                (self.ranges_over[i], emit_over),
            ] {
                self.scratch.clear();
                let panel = &ui.rows[i];
                paint(&mut self.scratch, ui, panel, self.viewport, start, None);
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
        self.blur_layers.clear();
        self.in_blur.clear();
        self.in_blur.resize(ui.rows.len(), false);
        self.ranges.clear();
        self.ranges.resize(ui.rows.len(), Default::default());
        self.ranges_over.clear();
        self.ranges_over.resize(ui.rows.len(), Default::default());
        self.stack.clear();
        let order = ui.paint_order();
        let mut blur_budget = BlurBudget::default();
        let mut idx = 0usize;
        while idx < order.len() {
            let i = order[idx].index();
            while let Some(done) = self.stack.pop_if(|j| i <= *j || i >= ui.nodes[*j].end) {
                self.finish(ui, done);
            }
            let panel = &ui.rows[i];
            if is_layer(ui, i) && self.blur_layers.len() < MAX_BLUR_LAYERS {
                let start_idx = idx;
                let subtree_end = ui.nodes[i].end;
                let sigma_q6 = panel.style.blur.on(ui.viewport);
                let capture = BlurCapture {
                    root_index: i,
                    root_end: subtree_end,
                    root_panel: panel.id,
                    root_opacity: panel.geometry.opacity,
                    is_blurred: panel.style.blur.is_active(),
                };
                let mut layer_stream = Stream::default();
                let mut layer_stack: Vec<(usize, bool)> = Vec::new();
                let finish = |layer: &mut Stream, (j, is_clipped): (usize, bool)| {
                    if is_clipped {
                        layer.ops.push(Op::PopClip);
                    }
                    let (panel, base) = (&ui.rows[j], Offset::default());
                    emit_over(layer, ui, panel, ui.viewport, base, Some(capture));
                };
                while idx < order.len() {
                    let k = order[idx].index();
                    if k < i || k >= subtree_end {
                        break;
                    }
                    while let Some(done) =
                        layer_stack.pop_if(|(j, _)| k <= *j || k >= ui.nodes[*j].end)
                    {
                        finish(&mut layer_stream, done);
                    }
                    let sub_start = layer_stream.end();
                    emit(
                        &mut layer_stream,
                        ui,
                        &ui.rows[k],
                        ui.viewport,
                        Offset::default(),
                        Some(capture),
                    );
                    let is_clipped = layer_stream.span(sub_start).clip > 0;
                    if is_clipped || has_inner_shadow(&ui.rows[k]) {
                        layer_stack.push((k, is_clipped));
                    }
                    idx += 1;
                }
                while let Some(done) = layer_stack.pop() {
                    finish(&mut layer_stream, done);
                }
                if layer_stream.quads.is_empty() {
                    continue;
                }
                let complex_clips = count_complex_clips(&layer_stream);
                let unique_gradients = count_unique_gradients(&layer_stream);
                if let Some(bounds_q6) =
                    blur_layer_bounds(&layer_stream.quads, sigma_q6, ui.viewport)
                    && blur_budget.try_reserve(
                        layer_stream.quads.len(),
                        complex_clips,
                        unique_gradients,
                        bounds_q6,
                        sigma_q6,
                    )
                {
                    for &member in &order[start_idx..idx] {
                        self.in_blur[member.index()] = true;
                    }
                    let layer_index = self.blur_layers.len() as u16;
                    self.blur_layers.push(BlurLayer {
                        panel: panel.id,
                        sigma_q6,
                        bounds_q6,
                        ops: layer_stream.ops,
                        quads: layer_stream.quads,
                        text: layer_stream.text,
                        clips: layer_stream.clips,
                    });
                    let start = self.data.end();
                    emit_blur_composite(
                        &mut self.data,
                        ui,
                        panel,
                        ui.viewport,
                        layer_index,
                        bounds_q6,
                    );
                    self.ranges[i] = (start, self.data.span(start));
                    continue;
                }
                // Budget or atlas limit exceeded: fall back to sharp rendering for this subtree.
                idx = start_idx;
            }
            let start = self.data.end();
            emit(
                &mut self.data,
                ui,
                panel,
                ui.viewport,
                Offset::default(),
                None,
            );
            let len = self.data.span(start);
            if len.clip > 0 || has_inner_shadow(panel) {
                self.stack.push(i);
            }
            self.ranges[i] = (start, len);
            idx += 1;
        }
        while let Some(done) = self.stack.pop() {
            self.finish(ui, done);
        }
        let end = self.data.end().quad;
        if end > 0 {
            self.updates.push(0..end);
        }
    }
}

impl DrawList {
    /// Draw what is over the children of a panel, now that they are all there.
    fn finish(&mut self, ui: &Ui, i: usize) {
        if self.ranges[i].1.clip > 0 {
            self.data.ops.push(Op::PopClip);
        }
        let start = self.data.end();
        let (panel, base) = (&ui.rows[i], Offset::default());
        emit_over(&mut self.data, ui, panel, ui.viewport, base, None);
        self.ranges_over[i] = (start, self.data.span(start));
    }
}

/// Whether a panel is drawn as one picture with all that is in it. The game does so with one that is
/// seen through, or else the ground of a button would shine through its own letters, and when an
/// opacity mask must clip a child whose own linear transform differs from the mask owner's.
fn is_layer(ui: &Ui, i: usize) -> bool {
    let panel = &ui.rows[i];
    let style = &panel.style;
    if !panel.geometry.visible {
        return false;
    }
    if style.blur.is_active() {
        return true;
    }
    if style.opacity_mask.is_some()
        && ui.nodes[i].children.iter().any(|&child| {
            let child = &ui.rows[child];
            child.geometry.visible
                && child.geometry.transform.linear != panel.geometry.transform.linear
        })
    {
        return true;
    }
    let is_seen_through = Ratio::ZERO < style.opacity && style.opacity < Ratio::ONE;
    let has_ground = style.background.is_some_and(|[.., alpha]| alpha > 0)
        || style.background_gradient.is_some();
    is_seen_through
        && has_ground
        && panel.geometry.blend == BlendMode::Normal
        && ui.nodes[i].children.iter().any(|&child| {
            let child = &ui.rows[child];
            child.geometry.visible && child.label.is_some()
        })
}

struct BlurBudget {
    quads: usize,
    clips: usize,
    gradients: usize,
    shelves: BlurShelves,
}

impl Default for BlurBudget {
    fn default() -> Self {
        Self {
            quads: 0,
            clips: 0,
            gradients: 0,
            shelves: BlurShelves::new(BLUR_MAX_ATLAS_SIZE),
        }
    }
}

impl BlurBudget {
    fn try_reserve(
        &mut self,
        quad_count: usize,
        clip_count: usize,
        gradient_count: usize,
        bounds_q6: [i32; 4],
        sigma_q6: i32,
    ) -> bool {
        if self.quads + quad_count > MAX_BLUR_QUADS
            || self.clips + clip_count > MAX_BLUR_CLIPS
            || self.gradients + gradient_count > MAX_BLUR_GRADIENTS
        {
            return false;
        }
        let cell = blur_atlas_cell(bounds_q6, sigma_q6);
        if self.shelves.place(cell.size).is_none() {
            return false;
        }
        self.quads += quad_count;
        self.clips += clip_count;
        self.gradients += gradient_count;
        true
    }
}

pub(crate) fn is_complex_clip(clip: &Clip) -> bool {
    let [a, b, c, d] = clip.corners;
    clip.radii.iter().any(|&r| r > 0)
        || a[1] != b[1]
        || b[0] != c[0]
        || c[1] != d[1]
        || d[0] != a[0]
}

fn count_complex_clips(stream: &Stream) -> usize {
    stream
        .ops
        .iter()
        .filter(|op| match **op {
            Op::PushClip(i) => stream.clips.get(i as usize).is_some_and(is_complex_clip),
            _ => false,
        })
        .count()
}

fn count_unique_gradients(stream: &Stream) -> usize {
    let mut seen: Vec<OverlayGradient> = Vec::new();
    let mut push = |grad: OverlayGradient| {
        if !seen.contains(&grad) {
            seen.push(grad);
        }
    };
    for q in &stream.quads {
        if let Source::Gradient(_) = &q.source
            && let Some(grad) = q.gradient
        {
            push(grad);
        }
        if let Some(brush) = q.opacity_brush {
            push(brush);
        }
    }
    seen.len()
}

fn attr_any<'a>(panel: &'a Panel, names: &[&str]) -> Option<&'a str> {
    for &name in names {
        if let Some(val) = panel.attr(name) {
            let trimmed = val.trim();
            if !trimmed.is_empty() {
                return Some(trimmed);
            }
        }
    }
    None
}

fn attr_opt_bool(panel: &Panel, names: &[&str]) -> Option<bool> {
    let v = attr_any(panel, names)?;
    if v.eq_ignore_ascii_case("true") || v == "1" {
        Some(true)
    } else if v.eq_ignore_ascii_case("false") || v == "0" {
        Some(false)
    } else {
        None
    }
}

fn attr_bool(panel: &Panel, names: &[&str]) -> bool {
    attr_opt_bool(panel, names).unwrap_or(false)
}

/// Deterministic pure-integer decimal parser returning Q26.6 fixed-point units.
fn parse_fixed_q6(raw: &str) -> Option<i32> {
    let s = raw.trim();
    if s.is_empty() {
        return None;
    }
    let (neg, rest) = if let Some(r) = s.strip_prefix('-') {
        (true, r)
    } else if let Some(r) = s.strip_prefix('+') {
        (false, r)
    } else {
        (false, s)
    };
    let (int_str, frac_str) = match rest.split_once('.') {
        Some((a, b)) => (a, b),
        None => (rest, ""),
    };
    if int_str.is_empty() && frac_str.is_empty() {
        return None;
    }
    let int_part: i64 = if int_str.is_empty() {
        0
    } else {
        int_str.parse().ok()?
    };
    let mut frac_num: i64 = 0;
    let mut frac_den: i64 = 1;
    for b in frac_str.bytes().take(6) {
        if !b.is_ascii_digit() {
            return None;
        }
        frac_num = frac_num * 10 + i64::from(b - b'0');
        frac_den *= 10;
    }
    let scaled_frac = (frac_num * 64 + frac_den / 2) / frac_den;
    let mag = int_part.checked_mul(64)?.checked_add(scaled_frac)?;
    let signed = if neg { -mag } else { mag };
    Some(signed.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32)
}

fn parse_vec3_q6(raw: &str) -> Option<[i32; 3]> {
    let mut parts = raw
        .split(|c: char| c.is_ascii_whitespace() || c == ',')
        .filter(|s| !s.is_empty());
    let x = parse_fixed_q6(parts.next()?)?;
    let y = parse_fixed_q6(parts.next()?)?;
    let z = parse_fixed_q6(parts.next()?)?;
    Some([x, y, z])
}

fn parse_scene_panel_attrs(panel: &Panel, particle_only: bool) -> ScenePanelAttrs {
    let raw_camera = attr_any(panel, &["camera"]);
    let camera_origin_q6 = attr_any(panel, &["cameraOrigin", "cameraorigin"])
        .and_then(parse_vec3_q6)
        .or_else(|| raw_camera.and_then(parse_vec3_q6));
    let camera_name = raw_camera
        .filter(|raw| parse_vec3_q6(raw).is_none())
        .map(Arc::from);
    ScenePanelAttrs {
        unit: attr_any(panel, &["unit", "hero"]).map(Arc::from),
        map: attr_any(panel, &["map"]).map(Arc::from),
        camera_name,
        camera_origin_q6,
        look_at_q6: attr_any(panel, &["lookAt", "lookat", "lookAtPos"]).and_then(parse_vec3_q6),
        fov_q6: attr_any(panel, &["fov", "FOV"]).and_then(parse_fixed_q6),
        square_pixels: attr_opt_bool(panel, &["squarePixels", "squarepixels"]),
        particle_only,
        full_body: attr_bool(panel, &["fullbody"]),
        yaw_q6: panel.turntable.as_ref().map_or(0, Turntable::yaw_q6),
        started: playing_entities(panel),
    }
}

/// The entities that play in the scene of a panel: those its `onload` starts, as in
/// `DOTASceneFireEntityInput( ui_home_embers, start, 1 )`, until something else is told of them.
fn playing_entities(panel: &Panel) -> Vec<Arc<str>> {
    if let Some(playing) = panel.attr(PLAYING) {
        let names = playing.split(';').filter(|name| !name.is_empty());
        return names.map(Arc::from).collect();
    }
    let mut playing = Vec::new();
    for call in panel
        .attr("onload")
        .into_iter()
        .flat_map(|calls| calls.split(';'))
    {
        if let [entity, input, ..] = arguments(call, "DOTASceneFireEntityInput")[..] {
            tell_entity(&mut playing, entity, input);
        }
    }
    playing
}

/// Names the entities that play in a scene once a handler elsewhere has changed them.
const PLAYING: &str = "playing-entities";

/// What a call of a handler hands to `function`. Nothing when it calls another one.
fn arguments<'a>(call: &'a str, function: &str) -> Vec<&'a str> {
    let inner = call.trim().strip_prefix(function).map(str::trim_start);
    let inner = inner.and_then(|rest| rest.strip_prefix('(')?.trim_end().strip_suffix(')'));
    inner.map_or_else(Vec::new, |inner| inner.split(',').map(str::trim).collect())
}

fn tell_entity(playing: &mut Vec<Arc<str>>, entity: &str, input: &str) {
    playing.retain(|known| !known.eq_ignore_ascii_case(entity));
    if input.eq_ignore_ascii_case("start") {
        playing.push(entity.into());
    }
}

impl Ui {
    /// Does what a handler such as `DOTAGlobalSceneFireEntityInput( HomeButtonMap, ui_home_embers,
    /// stopplayendcap, 1 )` tells the entities of the scene of another panel.
    pub(crate) fn fire_scene_entities(&mut self, calls: &str) -> Result<(), crate::Error> {
        for call in calls.split(';') {
            let [scene, entity, input, ..] = arguments(call, "DOTAGlobalSceneFireEntityInput")[..]
            else {
                continue;
            };
            let mut panels = self.rows.iter();
            let Some(scene) = panels.find(|panel| panel.name.as_deref() == Some(scene)) else {
                continue;
            };
            let id = scene.id;
            let mut playing = playing_entities(scene);
            tell_entity(&mut playing, entity, input);
            // Told even when nothing plays, or `onload` would have the last word.
            let names = playing.join(";") + ";";
            self.set_drawn_attribute(id, PLAYING, Some(&names))?;
        }
        Ok(())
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

/// Whole pixels of colour that start half a pixel in, as what stands in the middle of an odd room
/// does, are drawn from the next one on. Otherwise their first or last edge goes missing.
fn settle(map: Affine, source: &Source, quad: &mut Corners) {
    if map.linear != Affine::default().linear
        || !matches!(source, Source::Solid | Source::Gradient(_))
    {
        return;
    }
    for axis in 0..2 {
        let length = quad[2][axis] - quad[0][axis];
        if quad[0][axis].rem_euclid(64) == 32 && length % 64 == 0 {
            quad.iter_mut().for_each(|corner| corner[axis] += 32);
        }
    }
}

/// Thinnest line that stock styles draw. Anything smaller is layout rounding residue, such as
/// the empty end of a full progress bar.
const THINNEST_RULE: U = U::from_raw(32);

/// Corners of a fill. Where scaling made it thinner than one device pixel, it grows around its own
/// centre line to exactly one, because a thinner rule can fall between pixel centres.
fn fill_corners(vp: Viewport, map: Affine, r: Rect) -> Corners {
    let mut quad = corners(vp, map, r);
    let sides_across = [[(0, 1), (3, 2)], [(0, 3), (1, 2)]];
    for (axis, sides) in sides_across.into_iter().enumerate() {
        if r.size[axis] < THINNEST_RULE {
            continue;
        }
        for (near, far) in sides {
            let span: [i64; 2] =
                std::array::from_fn(|i| i64::from(quad[far][i]) - i64::from(quad[near][i]));
            let length = (span[0] * span[0] + span[1] * span[1]).isqrt();
            if !(1..64).contains(&length) {
                continue;
            }
            for i in 0..2 {
                let extra = div_round(span[i] * (64 - length), length);
                quad[near][i] -= extra / 2;
                quad[far][i] += extra - extra / 2;
            }
        }
    }
    quad
}

/// Insets `[top, right, bottom, left]` from the sides of `outer` to the same sides of `inner`,
/// negative where `inner` sticks out. Exact for axis-aligned quads.
fn side_insets(outer: Corners, inner: Corners) -> [i32; 4] {
    let along = |from: [i32; 2], to: [i32; 2], side: [usize; 2]| {
        let dot = |a: [i64; 2], b: [i64; 2]| a[0] * b[0] + a[1] * b[1];
        let step = |a: [i32; 2], b: [i32; 2]| -> [i64; 2] {
            std::array::from_fn(|i| i64::from(b[i]) - i64::from(a[i]))
        };
        let direction = step(outer[side[0]], outer[side[1]]);
        let length = dot(direction, direction).isqrt().max(1);
        div_round(dot(step(from, to), direction), length)
    };
    [
        along(outer[0], inner[0], [0, 3]),
        along(inner[2], outer[2], [0, 1]),
        along(inner[2], outer[2], [0, 3]),
        along(outer[0], inner[0], [0, 1]),
    ]
}

fn scissor(vp: Viewport, clip: Rect) -> [i32; 4] {
    let [left, top, w, h] = vp.physical(clip).map(PhysicalPx::raw);
    [left, top, left.saturating_add(w), top.saturating_add(h)]
}

fn quad_intersects_clip(points: Corners, clip: [i32; 4]) -> bool {
    let min_x = points[0][0]
        .min(points[1][0])
        .min(points[2][0])
        .min(points[3][0]);
    let min_y = points[0][1]
        .min(points[1][1])
        .min(points[2][1])
        .min(points[3][1]);
    let max_x = points[0][0]
        .max(points[1][0])
        .max(points[2][0])
        .max(points[3][0]);
    let max_y = points[0][1]
        .max(points[1][1])
        .max(points[2][1])
        .max(points[3][1]);
    max_x > clip[0] && min_x < clip[2] && max_y > clip[1] && min_y < clip[3]
}

fn blur_layer_bounds(quads: &[Quad], sigma_q6: i32, viewport: Viewport) -> Option<[i32; 4]> {
    let mut min_x = i32::MAX;
    let mut min_y = i32::MAX;
    let mut max_x = i32::MIN;
    let mut max_y = i32::MIN;
    for q in quads {
        let mut qx0 = i32::MAX;
        let mut qy0 = i32::MAX;
        let mut qx1 = i32::MIN;
        let mut qy1 = i32::MIN;
        for pt in q.corners {
            qx0 = qx0.min(pt[0]);
            qy0 = qy0.min(pt[1]);
            qx1 = qx1.max(pt[0]);
            qy1 = qy1.max(pt[1]);
        }
        qx0 = qx0.max(q.clip[0]);
        qy0 = qy0.max(q.clip[1]);
        qx1 = qx1.min(q.clip[2]);
        qy1 = qy1.min(q.clip[3]);
        if qx0 < qx1 && qy0 < qy1 {
            min_x = min_x.min(qx0);
            min_y = min_y.min(qy0);
            max_x = max_x.max(qx1);
            max_y = max_y.max(qy1);
        }
    }
    if min_x >= max_x || min_y >= max_y {
        return None;
    }
    // Past three deviations, and the pixel that is hit in part, nothing is left of a blur.
    // Unblurred masked/opacity layers stay 1:1 with their panel bounds so masks never stretch.
    let pad = if sigma_q6 == 0 {
        0
    } else {
        (3 * sigma_q6 + 2 * 64 - 1) / 64 * 64
    };
    let ([vp_x, vp_y], [vp_w, vp_h]) = viewport.physical_bounds();
    let vp_x0 = vp_x.saturating_mul(64);
    let vp_y0 = vp_y.saturating_mul(64);
    let vp_x1 = vp_x.saturating_add(vp_w).saturating_mul(64);
    let vp_y1 = vp_y.saturating_add(vp_h).saturating_mul(64);
    // Align to whole physical pixels so 1:1 blur atlas cells avoid subpixel resampling blur.
    let x0 = (min_x.saturating_sub(pad).div_euclid(64) * 64).clamp(vp_x0, vp_x1);
    let y0 = (min_y.saturating_sub(pad).div_euclid(64) * 64).clamp(vp_y0, vp_y1);
    let x1 =
        ((max_x.saturating_add(pad).saturating_add(63)).div_euclid(64) * 64).clamp(vp_x0, vp_x1);
    let y1 =
        ((max_y.saturating_add(pad).saturating_add(63)).div_euclid(64) * 64).clamp(vp_y0, vp_y1);
    (x1 > x0 && y1 > y0).then_some([x0, y0, x1, y1])
}

fn mask_uv_physical(quad_q6: [i32; 4], mask_q6: [i32; 4]) -> [u32; 4] {
    let mw = i64::from(mask_q6[2]).saturating_sub(i64::from(mask_q6[0]));
    let mh = i64::from(mask_q6[3]).saturating_sub(i64::from(mask_q6[1]));
    if mw <= 0 || mh <= 0 {
        return PaintRegion::FULL_UV;
    }
    let frac = |off: i64, total: i64| -> u32 {
        div_round(off.saturating_mul(65536), total).clamp(0, 65536) as u32
    };
    [
        frac(i64::from(quad_q6[0]) - i64::from(mask_q6[0]), mw),
        frac(i64::from(quad_q6[1]) - i64::from(mask_q6[1]), mh),
        frac(i64::from(quad_q6[2]) - i64::from(mask_q6[0]), mw),
        frac(i64::from(quad_q6[3]) - i64::from(mask_q6[1]), mh),
    ]
}

fn emit_blur_composite(
    stream: &mut Stream,
    ui: &Ui,
    panel: &Panel,
    viewport: Viewport,
    layer: u16,
    bounds_q6: [i32; 4],
) {
    let g = panel.geometry;
    let style = &panel.style;
    let clip = scissor(viewport, g.clip);
    if clip[0] >= clip[2] || clip[1] >= clip[3] {
        return;
    }
    // Where nothing is blurred, each part has the filters already.
    let is_blurred = style.blur.is_active();
    let filters = if is_blurred { g.filters } else { Filters::NONE };
    let mut tint = filters.wash;
    let opacity_brush = match style.opacity_brush.filter(|_| is_blurred) {
        Some(Brush::Solid(c)) => {
            for ch in 0..4 {
                tint[ch] = div_round(i64::from(tint[ch]) * i64::from(c[ch]), 255) as u8;
            }
            None
        }
        Some(Brush::Gradient(grad)) => {
            // The blur reaches past the panel, and the brush does not.
            let whole = scissor(viewport, g.transform.bounds(g.rect));
            let [whole, blurred] = [whole, bounds_q6].map(|[x0, y0, x1, y1]| Rect {
                origin: [x0, y0].map(U::from_raw),
                size: [x1 - x0, y1 - y0].map(U::from_raw),
            });
            Some(grad.on_part(panel, whole, blurred))
        }
        None => None,
    };
    tint[3] = div_round(i64::from(tint[3]) * i64::from(g.opacity.raw()), 65536) as u8;
    let opacity_mask = g.mask_panel.and_then(|mp| {
        let owner = &ui.rows[mp.index()];
        let mask = owner.style.opacity_mask.as_ref()?;
        let m_bounds = scissor(
            viewport,
            owner.geometry.transform.bounds(owner.geometry.rect),
        );
        Some(QuadOpacityMask {
            source: ImageSource::Stock(mask.path.clone()),
            uv_q16: mask_uv_physical(bounds_q6, m_bounds),
            strength: mask.strength,
            modulate_rgba: false,
        })
    });
    let [x0, y0, x1, y1] = bounds_q6;
    stream.ops.push(Op::Quad(stream.quads.len() as u32));
    stream.quads.push(Quad {
        panel: panel.id,
        source: Source::Offscreen(OffscreenSource::LayerBlur { layer }),
        corners: [[x0, y0], [x1, y0], [x1, y1], [x0, y1]],
        clip,
        uv_q16: PaintRegion::FULL_UV,
        tint,
        brightness: filters.brightness,
        saturation: filters.saturation,
        contrast: filters.contrast,
        hue_turn: filters.hue_turn,
        radius: 0,
        radii: [0; 4],
        border: [0; 4],
        progress: None,
        radial_clip: None,
        shadow_blur: 0,
        shadow_mode: ShadowMode::None,
        silhouette: false,
        blend: g.blend,
        gradient: None,
        opacity_mask,
        opacity_brush,
    });
}

/// The top left of the pixels of a glyph from its origin, and their number.
type Bitmap = ([i32; 2], [u32; 2]);

fn glyph_corners(
    vp: Viewport,
    map: Affine,
    origin: [U; 2],
    glyph: &Glyph,
    bitmap: Bitmap,
) -> Corners {
    let ([left, top], [width, height]) = bitmap;
    let base = physical(
        vp,
        map.map(std::array::from_fn(|a| origin[a] + glyph.origin[a])),
    );
    let right = left.saturating_add_unsigned(width);
    let bottom = top.saturating_add_unsigned(height);
    let points = [[left, top], [right, top], [right, bottom], [left, bottom]];
    points.map(|[x, y]| {
        std::array::from_fn(|a| {
            let [u, v] = map.linear[a];
            let dx = u.apply(U::px(x));
            let dy = v.apply(U::px(y));
            base[a].saturating_add((dx + dy).raw())
        })
    })
}

/// Where a glyph stands in its document, before the transform of its panel.
fn glyph_rect(vp: Viewport, origin: [U; 2], glyph: &Glyph, (bearing, size): Bitmap) -> Rect {
    Rect {
        origin: std::array::from_fn(|a| {
            origin[a] + glyph.origin[a] + vp.pixels(i64::from(bearing[a]))
        }),
        size: size.map(|pixels| vp.pixels(i64::from(pixels))),
    }
}

fn div_round_i128(n: i128, d: i128) -> i32 {
    if d == 0 {
        return 0;
    }
    let half = d.abs() / 2;
    let signed = if (n >= 0) == (d >= 0) {
        (n + half) / d
    } else {
        (n - half) / d
    };
    signed.clamp(i128::from(i32::MIN), i128::from(i32::MAX)) as i32
}

fn clip_rect_and_uv(draw: Rect, bounds: Rect) -> Option<(Rect, [u32; 4])> {
    if draw.size[0] <= U::ZERO || draw.size[1] <= U::ZERO {
        return None;
    }
    let x0 = draw.origin[0].max(bounds.origin[0]);
    let y0 = draw.origin[1].max(bounds.origin[1]);
    let x1 = draw.end(0).min(bounds.end(0));
    let y1 = draw.end(1).min(bounds.end(1));
    if x0 >= x1 || y0 >= y1 {
        return None;
    }
    let frac = |offset: U, total: U| -> u32 {
        div_round(i64::from(offset.raw()) * 65536, i64::from(total.raw())).clamp(0, 65536) as u32
    };
    let uv = [
        frac(x0 - draw.origin[0], draw.size[0]),
        frac(y0 - draw.origin[1], draw.size[1]),
        frac(x1 - draw.origin[0], draw.size[0]),
        frac(y1 - draw.origin[1], draw.size[1]),
    ];
    Some((
        Rect {
            origin: [x0, y0],
            size: [x1 - x0, y1 - y0],
        },
        uv,
    ))
}

fn aspect_fit(box_size: [U; 2], nat: [U; 2], cover: bool) -> [U; 2] {
    let lhs = i128::from(nat[0].raw()) * i128::from(box_size[1].raw());
    let rhs = i128::from(box_size[0].raw()) * i128::from(nat[1].raw());
    let wider = lhs >= rhs;
    if wider == cover {
        [
            U::from_raw(div_round_i128(lhs, i128::from(nat[1].raw()))),
            box_size[1],
        ]
    } else {
        [
            box_size[0],
            U::from_raw(div_round_i128(rhs, i128::from(nat[0].raw()))),
        ]
    }
}

fn resolve_background_size(
    box_size: [U; 2],
    nat: Option<[U; 2]>,
    mode: BackgroundSize,
) -> Option<[U; 2]> {
    let size = match mode {
        BackgroundSize::Stretch => box_size,
        BackgroundSize::Contain => match nat {
            Some(n) => aspect_fit(box_size, n, false),
            None => box_size,
        },
        BackgroundSize::Cover => match nat {
            Some(n) => aspect_fit(box_size, n, true),
            None => box_size,
        },
        BackgroundSize::Explicit(axes) => {
            let resolved: [Option<U>; 2] = std::array::from_fn(|a| match axes[a] {
                BackgroundAxis::Auto => None,
                BackgroundAxis::Px(p) => Some(p),
                BackgroundAxis::Percent(r) => Some(r.apply(box_size[a])),
            });
            match (resolved[0], resolved[1], nat) {
                (Some(w), Some(h), _) => [w, h],
                (Some(w), None, Some(n)) => [
                    w,
                    U::from_raw(div_round_i128(
                        i128::from(w.raw()) * i128::from(n[1].raw()),
                        i128::from(n[0].raw()),
                    )),
                ],
                (None, Some(h), Some(n)) => [
                    U::from_raw(div_round_i128(
                        i128::from(h.raw()) * i128::from(n[0].raw()),
                        i128::from(n[1].raw()),
                    )),
                    h,
                ],
                (Some(w), None, None) => [w, box_size[1]],
                (None, Some(h), None) => [box_size[0], h],
                (None, None, Some(n)) => n,
                (None, None, None) => box_size,
            }
        }
    };
    (size[0] > U::ZERO && size[1] > U::ZERO).then_some(size)
}

fn resolve_bg_offset(box_size: U, draw_size: U, pos: BackgroundPos) -> U {
    match pos {
        BackgroundPos::Percent(p) => p.apply(box_size - draw_size),
        BackgroundPos::Px(p) => p,
        BackgroundPos::FromEnd(p) => box_size - p,
    }
}

fn remap_uv_q16(sub: [u32; 4], fit: [u32; 4]) -> [u32; 4] {
    let lerp = |a: u32, b: u32, t: u32| -> u32 {
        let span = i64::from(b) - i64::from(a);
        (i64::from(a) + i64::from(div_round(span * i64::from(t), 65536))).clamp(0, 65536) as u32
    };
    [
        lerp(sub[0], sub[2], fit[0]),
        lerp(sub[1], sub[3], fit[1]),
        lerp(sub[0], sub[2], fit[2]),
        lerp(sub[1], sub[3], fit[3]),
    ]
}

fn fit_image_scaling(
    bounds: Rect,
    nat: Option<[U; 2]>,
    scaling: ImageScaling,
) -> Option<(Rect, [u32; 4])> {
    let box_size = bounds.size;
    let draw_size = match (scaling, nat) {
        (ImageScaling::Stretch, _) | (_, None) => box_size,
        (ImageScaling::Contain, Some(n)) => aspect_fit(box_size, n, false),
        (ImageScaling::Cover, Some(n)) => aspect_fit(box_size, n, true),
        (ImageScaling::FitX, Some(n)) => [
            box_size[0],
            U::from_raw(div_round_i128(
                i128::from(box_size[0].raw()) * i128::from(n[1].raw()),
                i128::from(n[0].raw()),
            )),
        ],
        (ImageScaling::FitY, Some(n)) => [
            U::from_raw(div_round_i128(
                i128::from(box_size[1].raw()) * i128::from(n[0].raw()),
                i128::from(n[1].raw()),
            )),
            box_size[1],
        ],
        (ImageScaling::None, Some(n)) => n,
    };
    let draw = Rect {
        origin: std::array::from_fn(|a| {
            bounds.origin[a] + (box_size[a] - draw_size[a]).scaled(1, 2)
        }),
        size: draw_size,
    };
    clip_rect_and_uv(draw, bounds)
}

fn mask_uv_for(quad_rect: Rect, mask_rect: Rect) -> [u32; 4] {
    if mask_rect.size[0] <= U::ZERO || mask_rect.size[1] <= U::ZERO {
        return PaintRegion::FULL_UV;
    }
    let frac = |off: U, total: U| -> u32 {
        div_round(i64::from(off.raw()) * 65536, i64::from(total.raw())).clamp(0, 65536) as u32
    };
    [
        frac(quad_rect.origin[0] - mask_rect.origin[0], mask_rect.size[0]),
        frac(quad_rect.origin[1] - mask_rect.origin[1], mask_rect.size[1]),
        frac(quad_rect.end(0) - mask_rect.origin[0], mask_rect.size[0]),
        frac(quad_rect.end(1) - mask_rect.origin[1], mask_rect.size[1]),
    ]
}

fn resolve_radial_clip(panel: &Panel) -> Option<RadialClip> {
    let swept = panel
        .value
        .filter(|_| !matches!(panel.kind.as_str(), "ProgressBar" | "CircularProgressBar"))
        .map(|value| value.raw().clamp(0, 65536));
    if let Some(CssClip::Radial {
        center,
        start_turn,
        sweep_turn,
    }) = panel.style.clip
    {
        let size = panel.geometry.rect.size;
        let center_q16 = std::array::from_fn(|a| {
            let basis = size[a];
            if basis <= U::ZERO {
                32768
            } else {
                let c = center[a].scaled(panel.style.scale[a]).resolve(basis);
                div_round(i64::from(c.raw()) * 65536, i64::from(basis.raw()))
            }
        });
        let sweep_turn = match swept {
            Some(amount) if panel.radial_countdown => -amount,
            Some(amount) => amount,
            None => sweep_turn,
        };
        return Some(RadialClip {
            center_q16,
            start_turn,
            sweep_turn,
        });
    }
    swept.map(|amount| RadialClip {
        center_q16: [32768, 32768],
        start_turn: 0,
        sweep_turn: if panel.radial_countdown {
            -amount
        } else {
            amount
        },
    })
}

#[derive(Clone)]
struct QuadSpec {
    uv_q16: [u32; 4],
    radii: [i32; 4],
    border: [i32; 4],
    shadow_blur: i32,
    shadow_mode: ShadowMode,
    silhouette: bool,
    gradient: Option<OverlayGradient>,
    mask_rect: Rect,
}

impl QuadSpec {
    /// A part of a picture and nothing else.
    const fn picture(rect: Rect, part: [u32; 4]) -> Self {
        Self {
            uv_q16: part,
            radii: [0; 4],
            border: [0; 4],
            shadow_blur: 0,
            shadow_mode: ShadowMode::None,
            silhouette: false,
            gradient: None,
            mask_rect: rect,
        }
    }
}

#[derive(Clone, Copy)]
struct BlurCapture {
    root_index: usize,
    root_end: usize,
    root_panel: PanelId,
    root_opacity: Ratio,
    /// Whether the effects of the root are laid on the whole picture, and not on each part of it.
    is_blurred: bool,
}

struct Writer<'a> {
    stream: &'a mut Stream,
    panel: &'a Panel,
    viewport: Viewport,
    base: Offset,
    clip: [i32; 4],
    radial_clip: Option<RadialClip>,
    active_mask: Option<(Arc<str>, Rect, Ratio)>,
    effective_opacity: Ratio,
    suppress_root_effects: bool,
}

/// Draws a part of a panel.
type Paint = fn(&mut Stream, &Ui, &Panel, Viewport, Offset, Option<BlurCapture>);

fn has_inner_shadow(panel: &Panel) -> bool {
    let shadow = panel.style.box_shadow;
    shadow.is_some_and(|shadow| shadow.mode == ShadowMode::Inset)
}

/// The inner shadow of a panel and the border around it, which lie over the children.
fn emit_over(
    stream: &mut Stream,
    ui: &Ui,
    panel: &Panel,
    viewport: Viewport,
    base: Offset,
    capture: Option<BlurCapture>,
) {
    let g = panel.geometry;
    let Some(shadow) = panel.style.box_shadow.filter(|_| has_inner_shadow(panel)) else {
        return;
    };
    let is_empty = |clip: [i32; 4]| clip[0] >= clip[2] || clip[1] >= clip[3];
    if !g.visible || g.rect.size.iter().any(|&side| side <= U::ZERO) {
        return;
    }
    let mut w = writer(stream, ui, panel, viewport, base, capture);
    if is_empty(w.clip) {
        return;
    }
    let radii = g.radii.map(|r| viewport.scale(r).raw());
    let [x, y] = shadow.offset;
    let hole = [
        shadow.spread + y,
        shadow.spread - x,
        shadow.spread - y,
        shadow.spread + x,
    ];
    w.emit_rect(
        g.rect,
        Source::Solid,
        shadow.color,
        QuadSpec {
            uv_q16: PaintRegion::FULL_UV,
            radii,
            border: hole.map(|inset| viewport.scale(inset).raw()),
            shadow_blur: viewport.scale(shadow.blur).raw(),
            shadow_mode: ShadowMode::Inset,
            silhouette: false,
            gradient: None,
            mask_rect: g.rect,
        },
    );
    w.emit_borders(g.rect, radii);
}

fn writer<'a>(
    stream: &'a mut Stream,
    ui: &Ui,
    panel: &'a Panel,
    viewport: Viewport,
    base: Offset,
    capture: Option<BlurCapture>,
) -> Writer<'a> {
    let g = panel.geometry;
    let mut clip = scissor(viewport, g.clip);
    if let Some(CssClip::Rect([top, right, bottom, left])) = panel.style.clip {
        let s = panel.style.scale;
        let t = top.scaled(s[1]).resolve(g.rect.size[1]);
        let r = right.scaled(s[0]).resolve(g.rect.size[0]);
        let b = bottom.scaled(s[1]).resolve(g.rect.size[1]);
        let l = left.scaled(s[0]).resolve(g.rect.size[0]);
        let css_rect = Rect {
            origin: [g.rect.origin[0] + l, g.rect.origin[1] + t],
            size: [(r - l).max(U::ZERO), (b - t).max(U::ZERO)],
        };
        let css_clip = scissor(viewport, g.transform.bounds(css_rect));
        clip = [
            clip[0].max(css_clip[0]),
            clip[1].max(css_clip[1]),
            clip[2].min(css_clip[2]),
            clip[3].min(css_clip[3]),
        ];
    }
    let suppress_root_effects = capture.is_some_and(|c| c.is_blurred && c.root_panel == panel.id);
    let effective_opacity = match capture {
        None => g.opacity,
        Some(c) if c.root_panel == panel.id => Ratio::ONE,
        Some(c) => Ratio(
            div_round(
                i64::from(g.opacity.raw()) * 65536,
                i64::from(c.root_opacity.raw().max(1)),
            )
            .clamp(0, 65536),
        ),
    };
    let active_mask = g.mask_panel.and_then(|mp| {
        if let Some(c) = capture {
            let idx = mp.index();
            // Masks owned by the blur root or any of its ancestors apply once to the final
            // blurred layer composite quad, not before blurring.
            if idx <= c.root_index || idx >= c.root_end {
                return None;
            }
        }
        let owner = &ui.rows[mp.index()];
        let mask = owner.style.opacity_mask.as_ref()?;
        Some((mask.path.clone(), owner.geometry.rect, mask.strength))
    });
    let radial_clip = resolve_radial_clip(panel);
    Writer {
        stream,
        panel,
        viewport,
        base,
        clip,
        radial_clip,
        active_mask,
        effective_opacity,
        suppress_root_effects,
    }
}

fn emit(
    stream: &mut Stream,
    ui: &Ui,
    panel: &Panel,
    viewport: Viewport,
    base: Offset,
    capture: Option<BlurCapture>,
) {
    let g = panel.geometry;
    if !g.visible {
        return;
    }
    let mut w = writer(stream, ui, panel, viewport, base, capture);
    let clip = w.clip;
    let radii = g.radii.map(|r| viewport.scale(r).raw());
    let radius = radii[0];
    if g.rect.size.iter().all(|&u| u > U::ZERO) && clip[0] < clip[2] && clip[1] < clip[3] {
        let style = &panel.style;

        // 1. Outer CSS box-shadow (drawn behind background).
        if let Some(shadow) = style.box_shadow
            && shadow.mode != ShadowMode::Inset
        {
            let expand = shadow.spread + shadow.blur;
            let srect = Rect {
                origin: [
                    g.rect.origin[0] + shadow.offset[0] - expand,
                    g.rect.origin[1] + shadow.offset[1] - expand,
                ],
                size: [
                    (g.rect.size[0] + expand + expand).max(U::ZERO),
                    (g.rect.size[1] + expand + expand).max(U::ZERO),
                ],
            };
            if srect.size[0] > U::ZERO && srect.size[1] > U::ZERO {
                let quad = corners(viewport, g.transform, srect);
                let border_box = corners(viewport, g.transform, g.rect);
                w.emit_quad(
                    quad,
                    Source::Solid,
                    shadow.color,
                    QuadSpec {
                        uv_q16: PaintRegion::FULL_UV,
                        radii,
                        border: side_insets(quad, border_box),
                        shadow_blur: viewport.scale(shadow.blur).raw(),
                        shadow_mode: shadow.mode,
                        silhouette: false,
                        gradient: None,
                        mask_rect: g.rect,
                    },
                );
            }
        }

        // 2. Background color or gradient.
        if let Some(color) = style.background {
            w.fill(g.rect, Source::Solid, color, radii, None);
        } else if let Some(value) = style
            .property("background-color")
            .filter(|s| s.starts_with("gradient("))
        {
            let grad = style.background_gradient.map(|grad| grad.on(panel));
            w.fill(
                g.rect,
                Source::Gradient(value.into()),
                [255; 4],
                radii,
                grad,
            );
        }

        // 3. CSS background-image with background-size, background-position, background-repeat, background-img-opacity.
        if let Some(path) = style.property("background-image").and_then(url) {
            let mut bg_tint = [255; 4];
            bg_tint[3] = div_round(
                i64::from(bg_tint[3]) * i64::from(style.background_img_opacity.raw()),
                65536,
            ) as u8;
            let nat = style.background_texture_size.or_else(|| {
                ui.image_dimensions(path)
                    .map(|d| std::array::from_fn(|a| style.scale[a].apply(U::px(i32::from(d[a])))))
            });
            w.emit_background_image(path, g.rect, nat, bg_tint, radii);
        }

        // 4. Panel image (<Image>, DOTAPortrait, DOTAAbilityImage, DOTAItemImage, DOTAHeroImage).
        let mut map_quad: Option<(usize, Rect)> = None;
        if let Some(image) = &panel.image {
            let scaling = ImageScaling::parse(panel.attr("scaling"), &panel.kind);
            let nat = image.size(style.scale).or_else(|| {
                if let ImageSource::Stock(p) = image.source() {
                    ui.image_dimensions(p).map(|d| {
                        std::array::from_fn(|a| style.scale[a].apply(U::px(i32::from(d[a]))))
                    })
                } else {
                    None
                }
            });
            if let Some((draw_rect, fit_uv)) = fit_image_scaling(g.content_box, nat, scaling) {
                let uv_q16 = match image.uv_q16() {
                    Some(sub) => remap_uv_q16(sub, fit_uv),
                    None => fit_uv,
                };
                if let Some(sh) = style.img_shadow {
                    w.emit_img_shadow(
                        draw_rect,
                        uv_q16,
                        Source::Image(image.source().clone()),
                        sh,
                        radii,
                    );
                }
                let before = w.stream.quads.len();
                w.emit_rect(
                    draw_rect,
                    Source::Image(image.source().clone()),
                    [255; 4],
                    QuadSpec {
                        uv_q16,
                        radii,
                        border: [0; 4],
                        shadow_blur: 0,
                        shadow_mode: ShadowMode::None,
                        silhouette: false,
                        gradient: None,
                        mask_rect: draw_rect,
                    },
                );
                if w.stream.quads.len() > before {
                    map_quad = Some((before, draw_rect));
                }
            }
        }

        // 4a. The film of a <DOTAHeroMovie> fills it, whatever its proportions.
        if panel.kind == "DOTAHeroMovie"
            && let Some(hero) = panel.attr("heroname")
        {
            let film = Source::Offscreen(OffscreenSource::Film { hero: hero.into() });
            w.fill(g.content_box, film, [255; 4], radii, None);
        }

        // 4b. Offscreen 3D <DOTAPortrait>/<DOTALargeModelLoadout>/<DOTAScenePanel> and <DOTAParticleScenePanel> targets.
        let particle_only = attr_bool(panel, &["particleonly", "particleOnly"]);
        let is_particle_scene = panel.kind == "DOTAParticleScenePanel"
            || (panel.kind == "DOTAScenePanel" && particle_only);
        let is_scene_panel = matches!(
            panel.kind.as_str(),
            "DOTAPortrait" | "DOTALargeModelLoadout"
        ) || (panel.kind == "DOTAScenePanel" && !is_particle_scene)
            // The game draws the units of the strip on one canvas under their frames.
            || (panel.kind == "DOTAMultiUnitFrame" && panel.attr("unit").is_some());
        if (is_scene_panel || is_particle_scene)
            && g.content_box.size[0] > U::ZERO
            && g.content_box.size[1] > U::ZERO
        {
            let attrs = parse_scene_panel_attrs(panel, particle_only);
            let source = if is_scene_panel {
                Some(Source::Offscreen(OffscreenSource::ScenePanel {
                    panel: panel.id,
                    kind: panel.kind.as_str().into(),
                    attrs,
                }))
            } else if w.effective_opacity > Ratio::ZERO {
                attr_any(panel, &["particleName", "particle", "map"]).map(|name| {
                    Source::Offscreen(OffscreenSource::ParticleScene {
                        panel: panel.id,
                        particle: Some(Arc::from(name)),
                        attrs,
                    })
                })
            } else {
                None
            };
            if let Some(source) = source {
                w.emit_rect(
                    g.content_box,
                    source,
                    [255; 4],
                    QuadSpec {
                        uv_q16: PaintRegion::FULL_UV,
                        radii,
                        border: [0; 4],
                        shadow_blur: 0,
                        shadow_mode: ShadowMode::None,
                        silhouette: false,
                        gradient: None,
                        mask_rect: g.content_box,
                    },
                );
            }
        }

        // 5. Native `DOTAHeroHealthBarTicks` vertical HP-segment dividers (driven by CSS color +
        //    optional stock `healthbar_sheet.vtex` `hbuv_black` UV swatch). Every tick is 2 virtual
        //    px wide and full bar height so 720p/1080p scaling never drops sub-pixel dividers; major
        //    ticks use the full CSS alpha (225) and minor ticks use 5/12 alpha (94).
        if let Some(ticks) = panel.health_ticks
            && ticks.minor_step > 0
            && ticks.max_hp > ticks.minor_step
            && g.content_box.size[0] > U::ZERO
            && g.content_box.size[1] > U::ZERO
        {
            let box_rect = g.content_box;
            let major_color = style.text.color;
            let minor_alpha = div_round(i64::from(major_color[3]) * 5, 12).clamp(1, 255) as u8;
            let minor_color = [major_color[0], major_color[1], major_color[2], minor_alpha];
            let mut mark = ticks.minor_step;
            let mut drawn = 0u32;
            while mark < ticks.max_hp && drawn < 40 {
                let major = ticks.major_step > 0 && mark % ticks.major_step == 0;
                let tx =
                    box_rect.origin[0] + box_rect.size[0].scaled(mark as i32, ticks.max_hp as i32);
                let tick_color = if major { major_color } else { minor_color };
                let tick_rect = Rect {
                    origin: [tx, box_rect.origin[1]],
                    size: [U::px(2), box_rect.size[1]],
                };
                if let Some(sheet) = ticks.pip_sheet {
                    w.emit_rect(
                        tick_rect,
                        Source::Image(ImageSource::Texture(sheet.texture)),
                        tick_color,
                        QuadSpec {
                            uv_q16: if major {
                                sheet.major_uv_q16
                            } else {
                                sheet.minor_uv_q16
                            },
                            radii: [0; 4],
                            border: [0; 4],
                            shadow_blur: 0,
                            shadow_mode: ShadowMode::None,
                            silhouette: false,
                            gradient: None,
                            mask_rect: tick_rect,
                        },
                    );
                } else {
                    w.rect(tick_rect, Source::Solid, tick_color, [0; 4]);
                }
                mark = mark.saturating_add(ticks.minor_step);
                drawn += 1;
            }
        }

        if let Some(pips) = &panel.health_pips {
            w.health_pips(panel, pips);
        }

        // 6. Minimap sight, FoW tinting, camera frustum trapezoid, markers, and pings.
        if let Some(map) = &panel.map {
            if let Some(sight) = &map.sight {
                w.rect(
                    g.content_box,
                    Source::Image(sight.source().clone()),
                    [255; 4],
                    [0; 4],
                );
            }
            w.clip = scissor(viewport, g.clip.intersect(g.bounds()));
            let fog_mask = |rect: Rect| QuadOpacityMask {
                source: ImageSource::Live(Arc::from(crate::hud::MINIMAP_FOG_LIVE)),
                uv_q16: mask_uv_for(rect, g.content_box),
                strength: Ratio::ONE,
                modulate_rgba: true,
            };
            if let Some((quad_idx, rect)) = map_quad {
                if map.fog.is_some() {
                    w.stream.quads[quad_idx].opacity_mask = Some(fog_mask(rect));
                }
            } else if let Some(bare_lit) = map.bare_ground {
                let before = w.stream.quads.len();
                w.rect(g.content_box, Source::Solid, bare_lit, [0; 4]);
                if map.fog.is_some()
                    && w.stream.quads.len() > before
                    && let Some(quad) = w.stream.quads.last_mut()
                {
                    quad.opacity_mask = Some(fog_mask(g.content_box));
                }
            }
            // Under the marks: nothing of theirs is lit by it.
            if let (Some(frustum), Some(picture)) = (map.frustum, &map.frustum_image) {
                let points = frustum.map(|point| {
                    let at = |axis: usize| {
                        g.content_box.origin[axis] + point[axis].apply(g.content_box.size[axis])
                    };
                    physical(viewport, g.transform.map([at(0), at(1)]))
                });
                let part = picture.uv_q16().unwrap_or(PaintRegion::FULL_UV);
                w.light(points, picture.source().clone(), part, g.content_box);
            }
            for marker in &map.markers {
                if let Some(rect) = marker.rect(panel) {
                    let part = marker.image.uv_q16().unwrap_or(PaintRegion::FULL_UV);
                    w.turned_picture(rect, marker, part);
                }
            }
            let map_box = g.content_box;
            for ping in &map.pings {
                let p = ping.progress.raw().clamp(0, 65536);
                let alpha = div_round(i64::from(ping.color[3]) * i64::from(65536 - p), 65536)
                    .clamp(0, 255) as u8;
                if alpha == 0 {
                    continue;
                }
                let side_px = 14 + div_round(i64::from(p) * 22, 65536);
                let size = [
                    style.scale[0].apply(U::px(side_px)),
                    style.scale[1].apply(U::px(side_px)),
                ];
                let origin = std::array::from_fn(|i| {
                    map_box.origin[i] + ping.center[i].apply(map_box.size[i]) - size[i].scaled(1, 2)
                });
                let rect = Rect { origin, size };
                let color = [ping.color[0], ping.color[1], ping.color[2], alpha];
                if let Some(icon) = &ping.icon {
                    let part = icon.uv_q16().unwrap_or(PaintRegion::FULL_UV);
                    w.picture(rect, icon.source().clone(), part, color);
                } else {
                    let r = viewport.scale(size[0].scaled(1, 2)).raw().max(64);
                    let thick = viewport.scale(U::px(2)).raw().max(64);
                    w.emit_rect(
                        rect,
                        Source::Solid,
                        color,
                        QuadSpec {
                            uv_q16: PaintRegion::FULL_UV,
                            radii: [r; 4],
                            border: [thick; 4],
                            shadow_blur: 0,
                            shadow_mode: ShadowMode::None,
                            silhouette: false,
                            gradient: None,
                            mask_rect: rect,
                        },
                    );
                }
            }
            w.clip = clip;
        }

        // 6. Hollow rounded/per-side borders & border-brush. An inner shadow is under them.
        if !has_inner_shadow(panel) {
            w.emit_borders(g.rect, radii);
        }

        // 7. Text (with optional text-shadow and underline).
        w.text();
    }
    let explicit = panel
        .style
        .layout
        .overflow
        .map(|o| matches!(o, Overflow::Clip | Overflow::Scroll));
    let axes = if explicit != [false, false] {
        crate::layout::clip_axes(panel.style.layout.overflow, radii != [0; 4])
    } else if radii != [0; 4] && !ui.nodes[panel.id.index()].children.is_empty() {
        crate::layout::clip_axes(panel.style.layout.overflow, true)
    } else {
        [false, false]
    };
    if axes != [false, false] {
        let index = base.clip + w.stream.clips.len() as u32;
        w.stream.ops.push(Op::PushClip(index));
        w.stream.clips.push(Clip {
            panel: panel.id,
            corners: corners(viewport, g.transform, g.rect),
            axes,
            radius,
            radii,
        });
    }
}

pub(crate) fn url(s: &str) -> Option<&str> {
    let path = s
        .strip_prefix("url(")?
        .split_once(')')?
        .0
        .trim()
        .trim_matches(['\'', '"']);
    Some(path.strip_prefix("s2r://").unwrap_or(path))
}

impl Writer<'_> {
    fn emit_background_image(
        &mut self,
        path: &str,
        bounds: Rect,
        nat: Option<[U; 2]>,
        tint: Color,
        radii: [i32; 4],
    ) {
        let style = &self.panel.style;
        let Some(tile_size) = resolve_background_size(bounds.size, nat, style.background_size)
        else {
            return;
        };
        let offset: [U; 2] = std::array::from_fn(|a| {
            resolve_bg_offset(bounds.size[a], tile_size[a], style.background_position[a])
        });
        let source = Source::Image(ImageSource::Stock(path.into()));
        let repeat = style.background_repeat;
        if !repeat[0] && !repeat[1] {
            let draw = Rect {
                origin: [bounds.origin[0] + offset[0], bounds.origin[1] + offset[1]],
                size: tile_size,
            };
            if let Some((clipped, uv_q16)) = clip_rect_and_uv(draw, bounds) {
                if let Some(sh) = style.img_shadow
                    && self.panel.image.is_none()
                {
                    self.emit_img_shadow(clipped, uv_q16, source.clone(), sh, radii);
                }
                self.emit_rect(
                    clipped,
                    source,
                    tint,
                    QuadSpec {
                        uv_q16,
                        radii,
                        border: [0; 4],
                        shadow_blur: 0,
                        shadow_mode: ShadowMode::None,
                        silhouette: false,
                        gradient: None,
                        mask_rect: clipped,
                    },
                );
            }
            return;
        }
        // Tiled repeat within `bounds`, strictly bounded to `MAX_REPEAT_TILES`.
        let start: [U; 2] = std::array::from_fn(|a| {
            if !repeat[a] {
                bounds.origin[a] + offset[a]
            } else {
                let mut pos = bounds.origin[a] + offset[a];
                while pos > bounds.origin[a] {
                    pos -= tile_size[a];
                }
                pos
            }
        });
        let mut emitted = 0usize;
        let mut y = start[1];
        loop {
            let mut x = start[0];
            loop {
                let draw = Rect {
                    origin: [x, y],
                    size: tile_size,
                };
                if let Some((clipped, uv_q16)) = clip_rect_and_uv(draw, bounds) {
                    self.emit_rect(
                        clipped,
                        source.clone(),
                        tint,
                        QuadSpec {
                            uv_q16,
                            radii,
                            border: [0; 4],
                            shadow_blur: 0,
                            shadow_mode: ShadowMode::None,
                            silhouette: false,
                            gradient: None,
                            mask_rect: clipped,
                        },
                    );
                    emitted += 1;
                    if emitted >= MAX_REPEAT_TILES {
                        return;
                    }
                }
                if !repeat[0] {
                    break;
                }
                x += tile_size[0];
                if x >= bounds.end(0) {
                    break;
                }
            }
            if !repeat[1] {
                break;
            }
            y += tile_size[1];
            if y >= bounds.end(1) {
                break;
            }
        }
    }

    fn emit_img_shadow(
        &mut self,
        draw_rect: Rect,
        uv_q16: [u32; 4],
        source: Source,
        sh: DropShadow,
        radii: [i32; 4],
    ) {
        let mut color = sh.color;
        color[3] = div_round(i64::from(color[3]) * i64::from(sh.strength.raw()), 65536)
            .clamp(0, 255) as u8;
        if color[3] == 0 {
            return;
        }
        let off_y = if sh.offset == [U::ZERO; 2] && sh.blur > U::ZERO {
            U::px(1)
        } else {
            sh.offset[1]
        };
        let shifted = Rect {
            origin: [
                draw_rect.origin[0] + sh.offset[0],
                draw_rect.origin[1] + off_y,
            ],
            size: draw_rect.size,
        };
        self.emit_rect(
            shifted,
            source,
            color,
            QuadSpec {
                uv_q16,
                radii,
                border: [0; 4],
                shadow_blur: 0,
                shadow_mode: ShadowMode::None,
                silhouette: true,
                gradient: None,
                mask_rect: draw_rect,
            },
        );
    }

    fn emit_borders(&mut self, rect: Rect, radii: [i32; 4]) {
        let style = &self.panel.style;
        let widths: [i32; 4] = std::array::from_fn(|s| {
            if style.border_style[s] == BorderStyle::None {
                0
            } else {
                self.viewport.stroke(style.layout.border[s]).raw()
            }
        });
        if widths == [0; 4] {
            return;
        }
        if let Some(brush) = style.border_brush {
            let drawn = widths.iter().position(|&width| width > 0).unwrap_or(0);
            let base = style.border_color[drawn].unwrap_or([255; 4]);
            if base[3] == 0 {
                return;
            }
            match brush {
                Brush::Gradient(grad) => {
                    let expr = style
                        .property("border-brush")
                        .unwrap_or("gradient(linear, 0% 0%, 0% 100%, from(white), to(white))");
                    self.emit_rect(
                        rect,
                        Source::Gradient(expr.into()),
                        base,
                        QuadSpec {
                            uv_q16: PaintRegion::FULL_UV,
                            radii,
                            border: widths,
                            shadow_blur: 0,
                            shadow_mode: ShadowMode::None,
                            silhouette: false,
                            gradient: Some(grad.on(self.panel)),
                            mask_rect: rect,
                        },
                    );
                }
                Brush::Solid(c) if c[3] > 0 => {
                    let tint = std::array::from_fn(|ch| {
                        div_round(i64::from(c[ch]) * i64::from(base[ch]), 255) as u8
                    });
                    if tint[3] > 0 {
                        self.emit_rect(
                            rect,
                            Source::Solid,
                            tint,
                            QuadSpec {
                                uv_q16: PaintRegion::FULL_UV,
                                radii,
                                border: widths,
                                shadow_blur: 0,
                                shadow_mode: ShadowMode::None,
                                silhouette: false,
                                gradient: None,
                                mask_rect: rect,
                            },
                        );
                    }
                }
                _ => {}
            }
            return;
        }
        // Group visible sides by color so uniform borders emit a single hollow rounded ring.
        let mut emitted = [false; 4];
        for s in 0..4 {
            if emitted[s] || widths[s] == 0 {
                continue;
            }
            let Some(col) = style.border_color[s] else {
                continue;
            };
            if col[3] == 0 {
                continue;
            }
            let mut group = [0; 4];
            for k in s..4 {
                if !emitted[k] && widths[k] > 0 && style.border_color[k] == Some(col) {
                    group[k] = widths[k];
                    emitted[k] = true;
                }
            }
            self.emit_rect(
                rect,
                Source::Solid,
                col,
                QuadSpec {
                    uv_q16: PaintRegion::FULL_UV,
                    radii,
                    border: group,
                    shadow_blur: 0,
                    shadow_mode: ShadowMode::None,
                    silhouette: false,
                    gradient: None,
                    mask_rect: rect,
                },
            );
        }
    }

    fn quad(&mut self, points: Corners, source: Source, mut tint: Color, spec: QuadSpec) {
        let style = &self.panel.style;
        let is_glyph = matches!(source, Source::Glyph { .. });
        let text_gradient = is_glyph.then_some(spec.gradient).flatten();
        let quad_gradient = if is_glyph { None } else { spec.gradient };
        let opacity_brush = if self.suppress_root_effects {
            text_gradient
        } else {
            match style.opacity_brush {
                Some(Brush::Solid(c)) => {
                    for ch in 0..4 {
                        tint[ch] = div_round(i64::from(tint[ch]) * i64::from(c[ch]), 255) as u8;
                    }
                    text_gradient
                }
                // The renderer spreads the brush of a text over all of its glyphs by itself.
                Some(Brush::Gradient(g)) if is_glyph => Some(g.on(self.panel)),
                Some(Brush::Gradient(g)) => {
                    let whole = self.panel.geometry.rect;
                    Some(g.on_part(self.panel, whole, spec.mask_rect))
                }
                None => text_gradient,
            }
        };
        tint[3] = div_round(
            i64::from(tint[3]) * i64::from(self.effective_opacity.raw()),
            65536,
        ) as u8;
        let opacity_mask =
            self.active_mask
                .as_ref()
                .map(|(path, mrect, strength)| QuadOpacityMask {
                    source: ImageSource::Stock(path.clone()),
                    uv_q16: mask_uv_for(spec.mask_rect, *mrect),
                    strength: *strength,
                    modulate_rgba: false,
                });
        let (filters, blend) = if self.suppress_root_effects {
            (Filters::NONE, BlendMode::Normal)
        } else {
            (self.panel.geometry.filters, self.panel.geometry.blend)
        };
        let is_plain = is_glyph || matches!(source, Source::Solid) || spec.silhouette;
        let filters = if is_plain {
            let (painted, rest) = filters.paint(tint);
            tint = painted;
            rest
        } else {
            tint = washed(tint, filters.wash);
            filters
        };
        self.stream.quads.push(Quad {
            panel: self.panel.id,
            source,
            corners: points,
            clip: self.clip,
            uv_q16: spec.uv_q16,
            tint,
            brightness: filters.brightness,
            saturation: filters.saturation,
            contrast: filters.contrast,
            hue_turn: filters.hue_turn,
            radius: spec.radii[0],
            radii: spec.radii,
            border: spec.border,
            progress: self.panel.value,
            radial_clip: self.radial_clip,
            shadow_blur: spec.shadow_blur,
            shadow_mode: spec.shadow_mode,
            silhouette: spec.silhouette,
            blend,
            gradient: quad_gradient,
            opacity_mask,
            opacity_brush,
        });
    }

    fn emit_quad(&mut self, points: Corners, source: Source, tint: Color, spec: QuadSpec) {
        if !quad_intersects_clip(points, self.clip) {
            return;
        }
        self.stream
            .ops
            .push(Op::Quad(self.base.quad + self.stream.quads.len() as u32));
        self.quad(points, source, tint, spec);
    }

    fn emit_rect(&mut self, rect: Rect, source: Source, tint: Color, spec: QuadSpec) {
        let map = self.panel.geometry.transform;
        let mut points = corners(self.viewport, map, rect);
        settle(map, &source, &mut points);
        self.emit_quad(points, source, tint, spec);
    }

    /// A background or a rule, which stays at least one device pixel thick.
    fn fill(
        &mut self,
        rect: Rect,
        source: Source,
        tint: Color,
        radii: [i32; 4],
        gradient: Option<OverlayGradient>,
    ) {
        let map = self.panel.geometry.transform;
        let mut points = fill_corners(self.viewport, map, rect);
        settle(map, &source, &mut points);
        self.emit_quad(
            points,
            source,
            tint,
            QuadSpec {
                uv_q16: PaintRegion::FULL_UV,
                radii,
                border: [0; 4],
                shadow_blur: 0,
                shadow_mode: ShadowMode::None,
                silhouette: false,
                gradient,
                mask_rect: rect,
            },
        );
    }

    fn rect(&mut self, rect: Rect, source: Source, tint: Color, radii: [i32; 4]) {
        self.part(rect, source, PaintRegion::FULL_UV, tint, radii);
    }

    /// Health that is counted in hits: either what is left, or the parts that are not whole any more.
    fn health_pips(&mut self, panel: &Panel, pips: &HealthPips) {
        let geometry = &panel.geometry;
        let (inside, tint) = (geometry.content_box, panel.style.text.color);
        let gap = inside.origin[0] - geometry.rect.origin[0];
        let count = i32::from(pips.count.max(1));
        let left = i64::from(pips.left.raw()) * i64::from(count);
        for n in 0..count {
            let from = (inside.size[0] + gap).scaled(n, count);
            let to = (inside.size[0] + gap).scaled(n + 1, count) - gap;
            let part = Rect {
                origin: [inside.origin[0] + from, inside.origin[1]],
                size: [to - from, inside.size[1]],
            };
            let share = (left - (i64::from(n) << 16)).clamp(0, 1 << 16);
            let share = Ratio::from_raw(share as i32);
            let shown = match pips.is_lost {
                true if share == Ratio::ONE => continue,
                true => Ratio::ONE,
                false => share,
            };
            if let Some(picture) = pips.picture.with_cropped_width(shown) {
                let size = [shown.apply(part.size[0]), part.size[1]];
                let uv = picture.uv_q16().unwrap_or(PaintRegion::FULL_UV);
                self.picture(Rect { size, ..part }, picture.source().clone(), uv, tint);
            }
        }
    }

    /// A part of a picture, as an icon of a sheet is.
    fn picture(&mut self, rect: Rect, source: ImageSource, part: [u32; 4], tint: Color) {
        self.part(rect, Source::Image(source), part, tint, [0; 4]);
    }

    /// The picture of a mark on the minimap, turned about its middle.
    fn turned_picture(&mut self, rect: Rect, marker: &crate::hud::Marker, part: [u32; 4]) {
        let source = marker.image.source().clone();
        if marker.turn == 0 {
            return self.picture(rect, source, part, marker.tint);
        }
        let (sin, cos) = crate::transform::sin_cos(i32::from(marker.turn));
        let half = rect.size.map(|side| side.scaled(1, 2));
        let middle: [U; 2] = std::array::from_fn(|axis| rect.origin[axis] + half[axis]);
        let corner = |[x, y]: [U; 2]| {
            let turned = [
                middle[0] + cos.apply(x) + sin.apply(y),
                middle[1] + cos.apply(y) - sin.apply(x),
            ];
            physical(self.viewport, self.panel.geometry.transform.map(turned))
        };
        let [right, down] = half;
        let [left, up] = half.map(|side| U::ZERO - side);
        let corners = [[left, up], [right, up], [right, down], [left, down]].map(corner);
        let spec = QuadSpec::picture(rect, part);
        self.emit_quad(corners, Source::Image(source), marker.tint, spec);
    }

    /// A picture that brightens what is under it, stretched between four points.
    fn light(&mut self, points: Corners, source: ImageSource, part: [u32; 4], within: Rect) {
        let before = self.stream.quads.len();
        let spec = QuadSpec::picture(within, part);
        self.emit_quad(points, Source::Image(source), [255; 4], spec);
        for quad in &mut self.stream.quads[before..] {
            quad.blend = BlendMode::Screen;
        }
    }

    fn part(&mut self, rect: Rect, source: Source, part: [u32; 4], tint: Color, radii: [i32; 4]) {
        let spec = QuadSpec {
            radii,
            ..QuadSpec::picture(rect, part)
        };
        self.emit_rect(rect, source, tint, spec);
    }

    /// The shadow of a text, or its glow. As measured on build 7029, it is as strong as the root of
    /// its alpha times its strength, and saturates once it is blurred.
    fn text_shadow(&mut self, label: &Label, shadow: DropShadow) {
        let [red, green, blue, alpha] = shadow.color;
        let root = ((u64::from(alpha) << 32) / 255).isqrt();
        let force = shadow.strength.product(Ratio::from_raw(root as i32));
        let tint = div_round(i64::from(force.raw().min(65536)) * 255, 65536) as u8;
        if tint == 0 {
            return;
        }
        let vp = self.viewport;
        let blur = U::from_raw(vp.scale(shadow.blur).raw());
        let mask = ShadowMask::new(blur, force);
        let g = self.panel.geometry;
        let offset = shadow.offset.map(|side| U::from_raw(vp.scale(side).raw()));
        let offset: [i32; 2] = std::array::from_fn(|a| {
            let [u, v] = g.transform.linear[a];
            (u.apply(offset[0]) + v.apply(offset[1])).raw()
        });
        let origin = g.content_box.origin;
        for glyph in label
            .lines
            .iter()
            .flat_map(|line| &label.glyphs[line.glyphs.clone()])
        {
            if glyph.inline_image {
                continue;
            }
            let bitmap = glyph.shadow_bitmap(vp, mask);
            let (Some(key), Some(bitmap)) = (glyph.raster_key(vp), bitmap) else {
                continue;
            };
            let points = glyph_corners(vp, g.transform, origin, glyph, bitmap);
            let points =
                points.map(|[x, y]| [x.saturating_add(offset[0]), y.saturating_add(offset[1])]);
            if !quad_intersects_clip(points, self.clip) {
                continue;
            }
            let quad_index = self.base.quad + self.stream.quads.len() as u32;
            self.stream.ops.push(Op::Quad(quad_index));
            let key = RasterKey {
                shadow: Some(mask),
                ..key
            };
            let source = Source::Glyph {
                key,
                cluster: glyph.cluster,
            };
            let within = glyph_rect(vp, origin, glyph, bitmap);
            self.quad(
                points,
                source,
                [red, green, blue, tint],
                QuadSpec::picture(within, PaintRegion::FULL_UV),
            );
        }
    }

    fn text(&mut self) {
        let p = self.panel;
        let Some(label) = &p.label else {
            return;
        };
        let g = p.geometry;
        let text_shadow = p.style.text.shadow.filter(|sh| sh.color[3] > 0);
        // Conservative early-out for labels scrolled completely outside their active clip rect.
        let mut text_bounds = g.transform.bounds(g.content_box);
        let pad = U::px(64)
            + text_shadow.map_or(U::ZERO, |sh| {
                U::from_raw(
                    sh.offset[0]
                        .raw()
                        .saturating_abs()
                        .max(sh.offset[1].raw().saturating_abs()),
                ) + sh.blur
            });
        text_bounds.origin[0] -= pad;
        text_bounds.origin[1] -= pad;
        text_bounds.size[0] += pad + pad;
        text_bounds.size[1] += pad + pad;
        let tb = scissor(self.viewport, text_bounds);
        if tb[2] <= self.clip[0]
            || tb[0] >= self.clip[2]
            || tb[3] <= self.clip[1]
            || tb[1] >= self.clip[3]
        {
            return;
        }
        // The shadow is under all of the letters.
        if let Some(shadow) = text_shadow {
            self.text_shadow(label, shadow);
        }

        let mut underlines: Vec<(Rect, Color)> = Vec::new();
        for line in &label.lines {
            let mut current = None;
            let mut line_ul: Option<(U, U, Color)> = None;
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
                            [0; 4],
                        );
                        current = None;
                    }
                    continue;
                }
                let color = run.map_or(p.style.text.color, |r| r.style.color);
                let text_gradient = run
                    .map_or(p.style.text.color_gradient, |r| r.style.color_gradient)
                    .map(|grad| grad.on(p));
                let glyph_tint = if text_gradient.is_some() {
                    [255, 255, 255, 255]
                } else {
                    color
                };
                let underline = p.style.text.underline || run.is_some_and(|r| r.underline);
                if underline {
                    let x0 = g.content_box.origin[0] + glyph.origin[0];
                    let x1 = x0 + glyph.advance;
                    match &mut line_ul {
                        Some((_, end, c)) if *c == color => *end = (*end).max(x1),
                        Some((start, end, c)) => {
                            let y = g.content_box.origin[1] + line.baseline + U::px(2);
                            underlines.push((
                                Rect {
                                    origin: [*start, y],
                                    size: [(*end - *start).max(U::ZERO), U::px(1)],
                                },
                                *c,
                            ));
                            line_ul = Some((x0, x1, color));
                        }
                        None => line_ul = Some((x0, x1, color)),
                    }
                }
                let Some(key) = glyph.raster_key(self.viewport) else {
                    continue;
                };
                let Some(bitmap) = glyph.bitmap(self.viewport) else {
                    continue;
                };
                let origin = g.content_box.origin;
                let mask_rect = glyph_rect(self.viewport, origin, glyph, bitmap);
                let points = glyph_corners(self.viewport, g.transform, origin, glyph, bitmap);
                if !quad_intersects_clip(points, self.clip) {
                    continue;
                }
                let quad_index = self.base.quad + self.stream.quads.len() as u32;
                let extend = current.and_then(|index| {
                    let span: &mut Text = &mut self.stream.text[index];
                    (span.font == key.font
                        && span.em == key.em
                        && span.color == color
                        && span.underline == underline)
                        .then_some(span)
                });
                if let Some(span) = extend {
                    span.quads.end = quad_index + 1;
                } else {
                    let index = self.stream.text.len();
                    self.stream
                        .ops
                        .push(Op::Text(self.base.text + index as u32));
                    self.stream.text.push(Text {
                        panel: p.id,
                        quads: quad_index..quad_index + 1,
                        font: key.font,
                        em: key.em,
                        color,
                        underline,
                    });
                    current = Some(index);
                }
                self.quad(
                    points,
                    Source::Glyph { key, cluster },
                    glyph_tint,
                    QuadSpec {
                        uv_q16: PaintRegion::FULL_UV,
                        radii: [0; 4],
                        border: [0; 4],
                        shadow_blur: 0,
                        shadow_mode: ShadowMode::None,
                        silhouette: false,
                        gradient: text_gradient,
                        mask_rect,
                    },
                );
            }
            if let Some((start, end, c)) = line_ul {
                let y = g.content_box.origin[1] + line.baseline + U::px(2);
                underlines.push((
                    Rect {
                        origin: [start, y],
                        size: [(end - start).max(U::ZERO), U::px(1)],
                    },
                    c,
                ));
            }
        }
        for (rect, col) in underlines {
            if rect.size[0] > U::ZERO {
                self.fill(rect, Source::Solid, col, [0; 4], None);
            }
        }
        // A search gives the focus to what it has found, and its field stays selected.
        let is_typed_in = p.state.focused || p.state.selected;
        if is_typed_in && crate::document::is_text_entry_kind(&p.kind) {
            self.caret(label);
        }
    }

    /// The line behind the last letter of a field that takes what is typed. As measured on build
    /// 7029, it is a pixel wide and a pixel lower than the letters have room. It does not blink.
    fn caret(&mut self, label: &Label) {
        let Some(line) = label.lines.last() else {
            return;
        };
        let last = label.glyphs[line.glyphs.clone()].last();
        let end = last.map_or(U::ZERO, |glyph| glyph.origin[0] + glyph.advance);
        let [left, top] = self.panel.geometry.content_box.origin;
        let rect = Rect {
            origin: [left + end, top],
            size: [U::px(1), label.size[1] - U::px(1)],
        };
        self.fill(
            rect,
            Source::Solid,
            self.panel.style.text.color,
            [0; 4],
            None,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{DocumentId, Ui, Viewport};
    use heatel::panorama::{Layout, Panel as XmlPanel, StyleInclude, parse_css};

    #[test]
    fn blur_layer_falls_back_to_sharp_when_quad_clip_or_atlas_budget_exceeded() {
        let css = r#"
            #Root { width: 1280px; height: 720px; }
            .BigBlur { width: 1200px; height: 680px; blur: gaussian(6px); }
            .SmallBlur { width: 20px; height: 20px; blur: gaussian(4px); background-color: #ff0000ff; }
            .ClipChild { width: 12px; height: 12px; border-radius: 4px; overflow: clip; background-color: #336699ff; }
        "#;
        let sheet = parse_css(css).unwrap();
        let vp = Viewport::new(1280, 720).unwrap();

        // 1. Clip budget overflow (> MAX_BLUR_CLIPS rounded clipping children inside a single blurred panel).
        let clip_children: Vec<XmlPanel> = (0..=MAX_BLUR_CLIPS)
            .map(|i| XmlPanel {
                kind: "Panel".into(),
                id: Some(format!("c{i}")),
                classes: vec!["ClipChild".into()],
                ..XmlPanel::default()
            })
            .collect();
        let layout_clips = Layout {
            styles: vec![StyleInclude {
                path: "t.css".into(),
            }],
            root: Some(XmlPanel {
                kind: "Panel".into(),
                id: Some("Root".into()),
                children: vec![XmlPanel {
                    kind: "Panel".into(),
                    id: Some("OverflowClipBlur".into()),
                    classes: vec!["BigBlur".into()],
                    children: clip_children,
                    ..XmlPanel::default()
                }],
                ..XmlPanel::default()
            }),
            ..Layout::default()
        };
        let mut ui = Ui::from_styles(DocumentId::new(1).unwrap(), vp, layout_clips, |_| {
            Ok(sheet.clone())
        })
        .unwrap();
        ui.flush();
        let list = ui.draw_list();
        assert!(
            list.blur_layers().is_empty(),
            "clip-overflowing blurred subtree must fall back to sharp"
        );
        assert!(
            list.quads().len() > MAX_BLUR_CLIPS,
            "sharp fallback must still emit the panel subtree's quads"
        );
        assert!(
            !list.quads().iter().any(|q| matches!(
                q.source,
                Source::Offscreen(OffscreenSource::LayerBlur { .. })
            )),
            "no dangling LayerBlur composite quad when falling back to sharp"
        );
        let mut adapter = Panorama::new(&list, 256).unwrap();
        adapter
            .prepare(&list, |_| None)
            .expect("Panorama::prepare must succeed without Limit error on sharp fallback");

        // 2. Region budget overflow (> MAX_BLUR_REGIONS distinct blurred panels):
        // first MAX_BLUR_REGIONS blur cleanly, excess panels fall back to sharp instead of vanishing!
        let many_blurs: Vec<XmlPanel> = (0..MAX_BLUR_REGIONS + 4)
            .map(|i| XmlPanel {
                kind: "Panel".into(),
                id: Some(format!("b{i}")),
                classes: vec!["SmallBlur".into()],
                ..XmlPanel::default()
            })
            .collect();
        let layout_regions = Layout {
            styles: vec![StyleInclude {
                path: "t.css".into(),
            }],
            root: Some(XmlPanel {
                kind: "Panel".into(),
                id: Some("Root".into()),
                children: many_blurs,
                ..XmlPanel::default()
            }),
            ..Layout::default()
        };
        let mut ui2 = Ui::from_styles(DocumentId::new(2).unwrap(), vp, layout_regions, |_| {
            Ok(sheet.clone())
        })
        .unwrap();
        ui2.flush();
        let list2 = ui2.draw_list();
        assert_eq!(list2.blur_layers().len(), MAX_BLUR_REGIONS);
        let blur_composites = list2
            .quads()
            .iter()
            .filter(|q| {
                matches!(
                    q.source,
                    Source::Offscreen(OffscreenSource::LayerBlur { .. })
                )
            })
            .count();
        let sharp_solids = list2
            .quads()
            .iter()
            .filter(|q| matches!(q.source, Source::Solid))
            .count();
        assert_eq!(blur_composites, MAX_BLUR_REGIONS);
        assert_eq!(
            sharp_solids, 4,
            "excess blurred panels past MAX_BLUR_REGIONS must render sharp instead of vanishing"
        );
    }

    #[test]
    fn scene_panel_and_particle_scene_parse_per_panel_attributes_including_map() {
        use heatel::panorama::Attribute;

        let css = r#"
            #Root { width: 1920px; height: 1080px; }
            #BgScene { width: 1920px; height: 1080px; }
            #HeroPreview { x: 100px; y: 100px; width: 320px; height: 320px; }
            #Sparkles { x: 500px; y: 100px; width: 200px; height: 200px; }
        "#;
        let sheet = parse_css(css).unwrap();
        let vp = Viewport::new(1920, 1080).unwrap();
        let attr = |n: &str, v: &str| Attribute {
            name: n.into(),
            value: v.into(),
        };
        let layout = Layout {
            styles: vec![StyleInclude {
                path: "s.css".into(),
            }],
            root: Some(XmlPanel {
                kind: "Panel".into(),
                id: Some("Root".into()),
                children: vec![
                    XmlPanel {
                        kind: "DOTAScenePanel".into(),
                        id: Some("BgScene".into()),
                        attributes: vec![
                            attr("map", "backgrounds/pregame_phase"),
                            attr("cameraOrigin", "10 -240 120.5"),
                            attr("lookAt", "0 0 80"),
                            attr("fov", "42.5"),
                        ],
                        ..XmlPanel::default()
                    },
                    XmlPanel {
                        kind: "DOTAScenePanel".into(),
                        id: Some("HeroPreview".into()),
                        attributes: vec![
                            attr("unit", "hero_preview"),
                            attr("squarePixels", "true"),
                        ],
                        ..XmlPanel::default()
                    },
                    XmlPanel {
                        kind: "DOTAParticleScenePanel".into(),
                        id: Some("Sparkles".into()),
                        attributes: vec![
                            attr("particleName", "particles/ui/glow.vpcf"),
                            attr("cameraOrigin", "0 -180 40"),
                            attr("lookAt", "0 0 10"),
                            attr("fov", "30"),
                            attr("squarePixels", "true"),
                        ],
                        ..XmlPanel::default()
                    },
                ],
                ..XmlPanel::default()
            }),
            ..Layout::default()
        };
        let mut ui = Ui::from_styles(DocumentId::new(11).unwrap(), vp, layout, |_| {
            Ok(sheet.clone())
        })
        .unwrap();
        ui.flush();
        let list = ui.draw_list();
        let bg_id = ui.resolve(ui.root(), "BgScene").unwrap();
        let hero_id = ui.resolve(ui.root(), "HeroPreview").unwrap();
        let spark_id = ui.resolve(ui.root(), "Sparkles").unwrap();

        let scenes: Vec<_> = list
            .quads()
            .iter()
            .filter_map(|q| match &q.source {
                Source::Offscreen(OffscreenSource::ScenePanel { panel, attrs, .. }) => {
                    Some((*panel, attrs))
                }
                _ => None,
            })
            .collect();
        assert_eq!(scenes.len(), 2);
        assert_eq!(scenes[0].0, bg_id);
        assert_eq!(
            scenes[0].1.map.as_deref(),
            Some("backgrounds/pregame_phase")
        );
        assert_eq!(scenes[0].1.camera_origin_q6, Some([640, -15360, 7712]));
        assert_eq!(scenes[0].1.look_at_q6, Some([0, 0, 5120]));
        assert_eq!(scenes[0].1.fov_q6, Some(2720));
        assert_eq!(scenes[0].1.square_pixels, None);
        assert_eq!(scenes[1].0, hero_id);
        assert_eq!(scenes[1].1.unit.as_deref(), Some("hero_preview"));
        assert_eq!(scenes[1].1.square_pixels, Some(true));

        let particles: Vec<_> = list
            .quads()
            .iter()
            .filter_map(|q| match &q.source {
                Source::Offscreen(OffscreenSource::ParticleScene {
                    panel,
                    particle,
                    attrs,
                }) => Some((*panel, particle.as_deref(), attrs)),
                _ => None,
            })
            .collect();
        assert_eq!(particles.len(), 1);
        assert_eq!(particles[0].0, spark_id);
        assert_eq!(particles[0].1, Some("particles/ui/glow.vpcf"));
        assert_eq!(particles[0].2.fov_q6, Some(1920));
        assert_eq!(particles[0].2.square_pixels, Some(true));
    }

    #[test]
    fn border_radius_with_default_squish_pushes_rounded_clip() {
        let css = r#"
            #Root { width: 200px; height: 200px; }
            #Slot { width: 44px; height: 44px; border-radius: 50%; background-color: #202020ff; }
            #Art { width: 76px; height: 58px; background-color: #ffcc00ff; }
        "#;
        let sheet = parse_css(css).unwrap();
        let vp = Viewport::new(1920, 1080).unwrap();
        let layout = Layout {
            styles: vec![StyleInclude {
                path: "radius_clip.css".into(),
            }],
            root: Some(XmlPanel {
                kind: "Panel".into(),
                id: Some("Root".into()),
                children: vec![XmlPanel {
                    kind: "Panel".into(),
                    id: Some("Slot".into()),
                    children: vec![XmlPanel {
                        kind: "Panel".into(),
                        id: Some("Art".into()),
                        ..XmlPanel::default()
                    }],
                    ..XmlPanel::default()
                }],
                ..XmlPanel::default()
            }),
            ..Layout::default()
        };
        let mut ui = Ui::from_styles(DocumentId::new(10).unwrap(), vp, layout, |_| {
            Ok(sheet.clone())
        })
        .unwrap();
        ui.flush();
        let slot = ui.resolve(ui.root(), "Slot").unwrap();
        let list = ui.draw_list();
        let clip = list
            .clips()
            .iter()
            .find(|c| c.panel == slot)
            .expect("rounded panel with default overflow: squish must push a rounded clip");
        assert_eq!(clip.axes, [true, true]);
        assert_eq!(clip.radii, [22 * 64; 4]);
    }

    #[test]
    fn border_radius_with_noclip_skips_clip() {
        let css = r#"
            #Root { width: 200px; height: 200px; }
            #Slot { width: 44px; height: 44px; border-radius: 50%; overflow: noclip; background-color: #202020ff; }
            #Art { width: 76px; height: 58px; background-color: #ffcc00ff; }
        "#;
        let sheet = parse_css(css).unwrap();
        let vp = Viewport::new(1920, 1080).unwrap();
        let layout = Layout {
            styles: vec![StyleInclude {
                path: "radius_noclip.css".into(),
            }],
            root: Some(XmlPanel {
                kind: "Panel".into(),
                id: Some("Root".into()),
                children: vec![XmlPanel {
                    kind: "Panel".into(),
                    id: Some("Slot".into()),
                    children: vec![XmlPanel {
                        kind: "Panel".into(),
                        id: Some("Art".into()),
                        ..XmlPanel::default()
                    }],
                    ..XmlPanel::default()
                }],
                ..XmlPanel::default()
            }),
            ..Layout::default()
        };
        let mut ui = Ui::from_styles(DocumentId::new(11).unwrap(), vp, layout, |_| {
            Ok(sheet.clone())
        })
        .unwrap();
        ui.flush();
        let slot = ui.resolve(ui.root(), "Slot").unwrap();
        let list = ui.draw_list();
        assert!(
            !list.clips().iter().any(|c| c.panel == slot),
            "rounded panel with explicit overflow: noclip must skip pushing a clip"
        );
    }

    #[test]
    fn composite_over_merges_base_and_modal_with_shifted_indices() {
        let base_css = r#"
            #BaseRoot { width: 100%; height: 100%; background-color: #102030ff; }
            #BaseCard { width: 200px; height: 120px; border-radius: 12px; background-color: #304050ff; }
            #BaseInner { width: 100px; height: 60px; background-color: #506070ff; }
        "#;
        let modal_css = r#"
            #ModalRoot { width: 100%; height: 100%; }
            #ModalBox { width: 400px; height: 300px; border-radius: 8px; background-color: #1f2123ff; }
            #ModalBtn { width: 120px; height: 40px; background-color: #2c4a6eff; }
        "#;
        let base_sheet = parse_css(base_css).unwrap();
        let modal_sheet = parse_css(modal_css).unwrap();
        let vp = Viewport::new(1280, 720).unwrap();
        let fonts = Arc::new(Fonts::default());
        let base_layout = Layout {
            styles: vec![StyleInclude {
                path: "base.css".into(),
            }],
            root: Some(XmlPanel {
                kind: "Panel".into(),
                id: Some("BaseRoot".into()),
                children: vec![XmlPanel {
                    kind: "Panel".into(),
                    id: Some("BaseCard".into()),
                    children: vec![XmlPanel {
                        kind: "Panel".into(),
                        id: Some("BaseInner".into()),
                        ..XmlPanel::default()
                    }],
                    ..XmlPanel::default()
                }],
                ..XmlPanel::default()
            }),
            ..Layout::default()
        };
        let modal_layout = Layout {
            styles: vec![StyleInclude {
                path: "modal.css".into(),
            }],
            root: Some(XmlPanel {
                kind: "Panel".into(),
                id: Some("ModalRoot".into()),
                children: vec![XmlPanel {
                    kind: "Panel".into(),
                    id: Some("ModalBox".into()),
                    children: vec![XmlPanel {
                        kind: "Panel".into(),
                        id: Some("ModalBtn".into()),
                        ..XmlPanel::default()
                    }],
                    ..XmlPanel::default()
                }],
                ..XmlPanel::default()
            }),
            ..Layout::default()
        };
        let mut base_ui = Ui::from_styles(DocumentId::new(21).unwrap(), vp, base_layout, |_| {
            Ok(base_sheet.clone())
        })
        .unwrap();
        base_ui.set_fonts(fonts.clone());
        base_ui.flush();
        let mut modal_ui = Ui::from_styles(DocumentId::new(22).unwrap(), vp, modal_layout, |_| {
            Ok(modal_sheet.clone())
        })
        .unwrap();
        modal_ui.set_fonts(fonts);
        modal_ui.flush();

        let base_list = base_ui.draw_list();
        let modal_list = modal_ui.draw_list();
        let composed = DrawList::composite_over(&base_list, &modal_list);

        assert_eq!(
            composed.quads().len(),
            base_list.quads().len() + modal_list.quads().len()
        );
        assert_eq!(
            composed.clips().len(),
            base_list.clips().len() + modal_list.clips().len()
        );

        let mut adapter = Panorama::new(&composed, 128).unwrap();
        let cut = adapter.prepare(&composed, |_| None).unwrap();
        assert_eq!(cut.length as usize, composed.quads().len());
    }
}
