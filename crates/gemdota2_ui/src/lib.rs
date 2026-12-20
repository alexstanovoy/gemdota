#![deny(clippy::float_arithmetic)]
//! Retained Panorama scene. The host supplies assets, data changes and timestamps.
//! Layout, text, paint order and hit geometry live here, independently of rendering.

mod cascade;
mod dialog;
mod document;
pub mod draw;
pub use document::Document;
mod geometry;
pub mod gradient;
pub mod hud;
mod image;
pub use image::{Image, ImageScaling, ImageSource, TextureId};
mod input;
mod layout;
pub mod menu;
pub use input::{ActionId, Pointer, PointerEvent, PointerResult, Target};
mod motion;
pub mod native;
mod raster;
pub use motion::UiTime;
pub use raster::{GlyphMask, RasterKey};
mod stock;
pub use stock::{LayoutIndex, Stock};
mod style;
mod text;
mod transform;
mod uifont;
pub use text::{FontId, Fonts, Glyph, Label, Line};
pub use transform::{Affine, Transform};
pub use uifont::{PackageFace, UiFontPackage};

pub use dialog::{
    COOKED_LOCALE_MAGIC, CookedLocale, DialogVar, LocKey, Locale, PlayerText, SpecialValue,
    TextRun, UiText,
};
use std::{num::NonZeroU32, sync::Arc};

pub use cascade::PanelPlacement;
use cascade::{Block, Cascade};
use heatel::panorama::{self, Stylesheet};
use layout::Cache;
pub use layout::Geometry;

pub use geometry::{LayoutUnit, PhysicalPx, Rect, Viewport};
pub use style::{
    Align, BackgroundAxis, BackgroundPos, BackgroundSize, Blur, BorderStyle, BoxShadow, Brush,
    Case, Color, CssClip, DropShadow, Flow, LayoutStyle, Length, OpacityMask, Overflow, Ratio,
    Style, TextStyle, Visibility,
};

#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    #[error("layout has no root panel")]
    NoRoot,
    #[error("invalid UI binding {0}")]
    InvalidBinding(&'static str),
    #[error("missing or ambiguous layout {0:?}")]
    MissingLayout(String),
    #[error("missing language table {0:?}")]
    MissingTable(String),
    #[error("duplicate native template for {0}")]
    DuplicateWidget(String),
    #[error("unregistered custom Panorama tag {0:?}")]
    UnregisteredTag(String),
    #[error("unknown layout snippet {0:?}")]
    MissingSnippet(String),
    #[error("UI time moved backwards")]
    TimeRegression,
    #[error("invalid stylesheet path {0:?}")]
    InvalidPath(String),
    #[error("missing stylesheet {0}")]
    MissingSheet(String),
    #[error(transparent)]
    Asset(#[from] heatel::Error),
    #[error("Panorama limit exceeded for {0}")]
    Limit(&'static str),
    #[error("panel handle belongs to a different document or generation")]
    StaleHandle,
    #[error("no panel named {0:?} in this subtree")]
    MissingPanel(String),
    #[error("multiple panels named {0:?}, resolve under a narrower parent")]
    AmbiguousPanel(String),
    #[error("unknown class {0:?} in this layout and its stylesheets")]
    UnknownClass(String),
    #[error("missing localization token {0:?}")]
    UnknownToken(String),
    #[error("dialog variable {0:?} absent or declared with a different type")]
    MissingVariable(String),
    #[error("invalid font {0}")]
    Font(&'static str),
}

/// A nonzero document lifetime chosen by the engine. Mint a fresh value on remount.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct DocumentId(NonZeroU32);

impl DocumentId {
    pub fn new(generation: u32) -> Option<Self> {
        NonZeroU32::new(generation).map(Self)
    }

    pub fn get(self) -> u32 {
        self.0.get()
    }
}

/// Stable for the lifetime of a mounted document, including collapsed rows.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct PanelId {
    document: DocumentId,
    slot: u32,
}

impl PanelId {
    pub fn document(self) -> DocumentId {
        self.document
    }
    pub fn slot(self) -> u32 {
        self.slot
    }
    fn index(self) -> usize {
        self.slot as usize
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Class {
    document: DocumentId,
    name: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct State {
    pub hovered: bool,
    pub active: bool,
    pub selected: bool,
    pub disabled: bool,
    pub focused: bool,
    pub descendant_focus: bool,
    pub parent_disabled: bool,
}

/// Stock `healthbar_sheet.vtex` texture + cropped Q16 UV rects for vertical HP tick dividers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HealthTickSheet {
    pub texture: TextureId,
    pub minor_uv_q16: [u32; 4],
    pub major_uv_q16: [u32; 4],
}

/// Vertical HP-bar tick divider spec for native `DOTAHeroHealthBarTicks` widgets
/// (driven by Dota 7029 `dota_health_per_vertical_marker`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HealthTicks {
    pub max_hp: u32,
    pub minor_step: u32,
    pub major_step: u32,
    pub pip_sheet: Option<HealthTickSheet>,
}

/// Stable document order. Repeated anonymous panels are identified by
/// parent and ordinal, independently of their eventual paint order.
#[derive(Debug, PartialEq, Eq)]
pub struct Panel {
    pub id: PanelId,
    pub parent: Option<PanelId>,
    pub ordinal: u32,
    pub kind: String,
    pub name: Option<String>,
    pub classes: Vec<String>,
    pub state: State,
    pub action: Option<ActionId>,
    pub value: Option<Ratio>,
    pub map: Option<Arc<hud::Minimap>>,
    pub health_ticks: Option<HealthTicks>,
    pub style: Style,
    pub text: Option<String>,
    pub runs: Vec<TextRun>,
    pub label: Option<Label>,
    pub image: Option<Image>,
    pub geometry: Geometry,
    scope: cascade::Scope,
    tag: String,
    attributes: Vec<panorama::Attribute>,
}

impl Panel {
    /// XML metadata, including declarative handlers. Scripts are never executed.
    pub fn attr(&self, key: &str) -> Option<&str> {
        self.attributes
            .iter()
            .find(|a| a.name.eq_ignore_ascii_case(key))
            .map(|a| a.value.as_str())
    }
}

struct Node {
    end: usize,
    inline: Block,
    matched: Vec<usize>,
    own_dirty: bool,
    inherited_changed: bool,
    visible: bool,
    children: Vec<usize>,
    hit: bool,
    hit_children: bool,
    accepts_pointer: bool,
    cache: Cache,
    tracks: Vec<motion::Track>,
    pending_transition: Option<(UiTime, i32)>,
    snap_transition: bool,
    animation: Option<Box<motion::Animation>>,
    shown: bool,
    children_shown: bool,
    shape_key: Option<(LayoutUnit, bool)>,
    binding: dialog::Binding,
    synth_label: Option<usize>,
    placeholder: Option<usize>,
    synth_scrollbar: bool,
}

impl Node {
    fn moving(&self) -> bool {
        !self.tracks.is_empty() || self.animation.as_ref().is_some_and(|a| a.running)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Work {
    pub matched: usize,
    pub styled: usize,
    pub animated: usize,
    pub formatted: usize,
    pub shaped: usize,
    pub measured: usize,
    pub arranged: usize,
    pub changed: usize,
}

/// One document, with its retained panel table. Bindings only change data.
/// Call `flush` once after applying all changes at an instant.
pub struct Ui {
    id: DocumentId,
    css: Cascade,
    rows: Vec<Panel>,
    nodes: Vec<Node>,
    dirty: Vec<usize>,
    pending_transitions: Vec<usize>,
    input: input::Input,
    pending: Vec<PanelId>,
    time: UiTime,
    active: Vec<usize>,
    initialized: bool,
    fonts: Arc<Fonts>,
    metrics: raster::MetricCache,
    locale: Arc<Locale>,
    dirty_text: Vec<usize>,
    viewport: Viewport,
    changed: Vec<PanelId>,
    order: Vec<PanelId>,
    order_dirty: bool,
    tooltip_anchor: Option<(PanelId, PanelId, PanelId, hud::Edge)>,
    dropdowns: Vec<document::DropDownState>,
    revision: u64,
    order_revision: u64,
}

impl Ui {
    /// The reader gets normalized relative pack paths, including the _c extension.
    pub fn new(
        id: DocumentId,
        viewport: Viewport,
        layout: impl Into<Document>,
        mut read: impl FnMut(&str) -> Option<Vec<u8>>,
    ) -> Result<Self, Error> {
        Self::from_styles(id, viewport, layout, |path| {
            let data = read(path).ok_or_else(|| Error::MissingSheet(path.into()))?;
            Ok(panorama::read_style(&data)?)
        })
    }

    /// Mount an already decoded VXML and its VCSS imports from the asset service.
    pub fn from_styles(
        id: DocumentId,
        viewport: Viewport,
        layout: impl Into<Document>,
        read: impl FnMut(&str) -> Result<Stylesheet, Error>,
    ) -> Result<Self, Error> {
        let document = layout.into();
        let css = Cascade::load(&document, read)?;
        let mut ui = Self {
            id,
            css,
            rows: Vec::new(),
            nodes: Vec::new(),
            dirty: vec![0],
            pending_transitions: Vec::new(),
            input: input::Input::default(),
            pending: Vec::new(),
            time: document.mount_time,
            active: Vec::new(),
            initialized: false,
            fonts: Arc::default(),
            metrics: Default::default(),
            locale: Arc::default(),
            dirty_text: Vec::new(),
            viewport,
            changed: Vec::new(),
            order: Vec::new(),
            order_dirty: true,
            tooltip_anchor: None,
            dropdowns: Vec::new(),
            revision: 0,
            order_revision: 0,
        };
        ui.mount(
            &document,
            document.layout.root.as_ref().ok_or(Error::NoRoot)?,
            None,
            0,
            0,
        )?;
        ui.flush();
        ui.initialized = true;
        Ok(ui)
    }

    pub fn panels(&self) -> &[Panel] {
        &self.rows
    }
    pub fn unsupported_css_properties(&self) -> &std::collections::BTreeSet<String> {
        &self.css.unsupported_properties
    }
    pub fn root(&self) -> PanelId {
        self.rows[0].id
    }
    pub fn panel(&self, id: PanelId) -> Result<&Panel, Error> {
        let i = self.check(id)?;
        Ok(&self.rows[i])
    }

    pub(crate) fn set_transition_origin(
        &mut self,
        id: PanelId,
        trigger: UiTime,
        extra_delay_micros: i32,
    ) -> Result<(), Error> {
        let i = self.check(id)?;
        self.nodes[i].pending_transition = Some((trigger, extra_delay_micros.max(0)));
        self.pending_transitions.push(i);
        Ok(())
    }

    pub(crate) fn cancel_motion(&mut self, id: PanelId) -> Result<(), Error> {
        let i = self.check(id)?;
        self.nodes[i].tracks.clear();
        self.nodes[i].pending_transition = None;
        self.nodes[i].snap_transition = true;
        self.pending_transitions.push(i);
        self.nodes[i].animation = None;
        self.mark_style(i);
        self.invalidate(i, false);
        Ok(())
    }

    /// Restart any active CSS `@keyframes` animation on `id` from `t = 0` on the next present.
    pub fn restart_animation(&mut self, id: PanelId) -> Result<(), Error> {
        let i = self.check(id)?;
        self.nodes[i].animation = None;
        self.mark_style(i);
        Ok(())
    }

    /// Panorama `TriggerClass` equivalent: ensure `name` is set on `id` and restart its
    /// `@keyframes` animation from `t = 0` at the next present.
    pub fn trigger_class(&mut self, id: PanelId, name: &str) -> Result<(), Error> {
        let i = self.check(id)?;
        if !self.rows[i].classes.iter().any(|c| c == name) {
            let class = self.class(name)?;
            self.set_class(id, &class, true)?;
        }
        self.nodes[i].animation = None;
        self.mark_style(i);
        Ok(())
    }

    pub(crate) fn panel_moving(&self, id: PanelId) -> bool {
        self.check(id).is_ok_and(|i| self.nodes[i].moving())
    }

    /// Active anchored tooltip `(window, target, arrow, side)`, when visible.
    #[must_use]
    pub fn tooltip_anchor(&self) -> Option<(PanelId, PanelId, PanelId, hud::Edge)> {
        self.tooltip_anchor
    }

    fn check(&self, id: PanelId) -> Result<usize, Error> {
        if id.document == self.id && id.index() < self.rows.len() {
            Ok(id.index())
        } else {
            Err(Error::StaleHandle)
        }
    }

    /// Resolve a generated binding once at mount. Repeated XML IDs outside
    /// the selected subtree cannot capture this binding.
    pub fn resolve(&self, parent: PanelId, name: &str) -> Result<PanelId, Error> {
        let i = self.check(parent)?;
        let mut found = self.rows[i..self.nodes[i].end]
            .iter()
            .filter(|p| p.name.as_deref() == Some(name));
        let first = found
            .next()
            .ok_or_else(|| Error::MissingPanel(name.into()))?;
        if found.next().is_some() {
            return Err(Error::AmbiguousPanel(name.into()));
        }
        Ok(first.id)
    }

    pub fn class(&self, name: &str) -> Result<Class, Error> {
        if self.css.has_class(name)
            || self
                .rows
                .iter()
                .any(|p| p.classes.iter().any(|s| s == name))
        {
            Ok(Class {
                document: self.id,
                name: name.into(),
            })
        } else {
            Err(Error::UnknownClass(name.into()))
        }
    }

    pub fn set_class(&mut self, id: PanelId, class: &Class, enabled: bool) -> Result<(), Error> {
        let i = self.check(id)?;
        if self.id != class.document {
            return Err(Error::StaleHandle);
        }
        let classes = &mut self.rows[i].classes;
        match (classes.iter().position(|s| s == &class.name), enabled) {
            (None, true) => classes.push(class.name.clone()),
            (Some(at), false) => {
                classes.remove(at);
            }
            _ => return Ok(()),
        }
        self.mark_style(i);
        Ok(())
    }

    pub fn set_visible(&mut self, id: PanelId, visible: bool) -> Result<(), Error> {
        let i = self.check(id)?;
        if self.nodes[i].visible != visible {
            self.nodes[i].visible = visible;
            self.mark_style(i);
        }
        Ok(())
    }

    pub fn set_panel_placement(
        &mut self,
        id: PanelId,
        placement: PanelPlacement,
    ) -> Result<(), Error> {
        let i = self.check(id)?;
        if self.nodes[i].inline.placement != placement {
            self.nodes[i].inline.placement = placement;
            self.mark_style(i);
        }
        Ok(())
    }

    pub fn set_health_ticks(
        &mut self,
        id: PanelId,
        ticks: Option<HealthTicks>,
    ) -> Result<(), Error> {
        let i = self.check(id)?;
        if self.rows[i].health_ticks != ticks {
            self.rows[i].health_ticks = ticks;
            self.pending.push(id);
        }
        Ok(())
    }

    /// Sample existing transitions at the supplied instant, then apply data
    /// changes stamped at that instant. Route input against this same table.
    pub fn present(&mut self, at: UiTime) -> Result<Work, Error> {
        if at < self.time {
            return Err(Error::TimeRegression);
        }
        Ok(self.update(at, None).work)
    }

    /// Commit at the most recently presented instant.
    pub fn flush(&mut self) -> Work {
        self.update(self.time, None).work
    }

    fn update(&mut self, at: UiTime, event: Option<(Pointer, PointerEvent)>) -> PointerResult {
        self.changed.clear();
        self.changed.append(&mut self.pending);
        let mut work = Work::default();
        if at != self.time {
            self.time = at;
            self.sample_tracks(&mut work);
        }
        self.resolve_dirty(&mut work);
        let mut activate = None;
        if event.is_some() || !self.changed.is_empty() {
            activate = self.route(event);
            if !self.dirty.is_empty() || !self.dirty_text.is_empty() {
                self.resolve_dirty(&mut work);
            }
        }
        self.changed.sort_unstable();
        self.changed.dedup();
        work.changed = self.changed.len();
        if work.changed > 0 {
            self.revision = self.revision.wrapping_add(1);
        }
        PointerResult { activate, work }
    }
    fn mark_style(&mut self, i: usize) {
        if !self.nodes[i].own_dirty {
            self.nodes[i].own_dirty = true;
            self.dirty.push(i);
        }
    }

    fn resolve_dirty(&mut self, work: &mut Work) {
        for _ in 0..2 {
            self.dirty.sort_unstable();
            let mut end = 0;
            for n in 0..self.dirty.len() {
                let start = self.dirty[n];
                if start < end {
                    continue;
                }
                end = self.nodes[start].end;
                for i in start..end {
                    if self.nodes[i].binding.rich {
                        self.dirty_text.push(i);
                    }
                    let inherited = i != start
                        && self.rows[i]
                            .parent
                            .is_some_and(|p| self.nodes[p.index()].inherited_changed);
                    let parent_disabled = self.rows[i].parent.is_some_and(|parent| {
                        let state = self.rows[parent.index()].state;
                        state.disabled || state.parent_disabled
                    });
                    let node = &mut self.nodes[i];
                    node.inherited_changed = false;
                    let force = std::mem::take(&mut node.own_dirty)
                        || !self.initialized
                        || inherited
                        || self.rows[i].state.parent_disabled != parent_disabled;
                    self.rows[i].state.parent_disabled = parent_disabled;
                    work.matched += 1;
                    let Some(mut style) =
                        self.css
                            .compute(&self.rows, i, &node.inline, &mut node.matched, force)
                    else {
                        continue;
                    };
                    if !self.nodes[i].visible {
                        style.layout.visibility = Visibility::Collapse;
                    }
                    let shown = style.layout.visibility == Visibility::Visible
                        && self.rows[i]
                            .parent
                            .is_none_or(|p| self.nodes[p.index()].children_shown);
                    let prev_shown = self.nodes[i].shown;
                    let prev_children_shown = self.nodes[i].children_shown;
                    self.nodes[i].shown = shown;
                    self.retarget(i, &mut style);
                    let children_shown =
                        shown && (style.opacity > Ratio::ZERO || self.nodes[i].moving());
                    self.nodes[i].children_shown = children_shown;
                    self.nodes[i].inherited_changed =
                        shown != prev_shown || children_shown != prev_children_shown;
                    let old = &self.rows[i].style;
                    if old.text.case != style.text.case {
                        self.dirty_text.push(i);
                    }
                    if old.text != style.text || old.scale != style.scale {
                        self.nodes[i].inherited_changed = true;
                        self.nodes[i].shape_key = None;
                    }
                    self.order_dirty |= old.z_index != style.z_index;
                    let layout_changed = old.layout != style.layout
                        || old.text != style.text
                        || old.scale != style.scale;
                    let arrange = layout_changed
                        || old.opacity != style.opacity
                        || old.transform != style.transform
                        || old.pre_scale != style.pre_scale
                        || old.pre_rotate != style.pre_rotate
                        || old.transform_origin != style.transform_origin
                        || old.radius != style.radius
                        || old.radii != style.radii
                        || old.opacity_mask != style.opacity_mask;
                    self.rows[i].style = style;
                    self.changed.push(self.rows[i].id);
                    if arrange {
                        self.invalidate(i, layout_changed);
                    }
                    work.styled += 1;
                }
            }
            if !self.dirty.is_empty() {
                self.active.retain(|&i| self.nodes[i].moving());
            }
            for i in self.pending_transitions.drain(..) {
                self.nodes[i].pending_transition = None;
                self.nodes[i].snap_transition = false;
            }
            self.dirty.clear();
            self.update_labels(work);
            if self.dirty.is_empty() {
                break;
            }
        }
        self.layout(work);
    }
}

#[cfg(test)]
mod tests {
    use super::{DocumentId, Ratio, Ui, UiTime, Viewport};
    use heatel::panorama::{Layout, Panel, StyleInclude, parse_css};

    #[test]
    fn pending_transition_is_cleared_when_not_consumed() {
        let css = r#"
            #Root { width: 1920px; height: 1080px; }
            #Box {
                width: 100px; height: 100px;
                opacity: 1.0;
                background-color: #101010ff;
                transition-property: opacity;
                transition-duration: 0.2s;
                transition-timing-function: linear;
            }
            #Box.Dim { opacity: 0.2; }
        "#;
        let layout = Layout {
            styles: vec![StyleInclude {
                path: "test.css".into(),
            }],
            root: Some(Panel {
                kind: "Panel".into(),
                id: Some("Root".into()),
                children: vec![Panel {
                    kind: "Panel".into(),
                    id: Some("Box".into()),
                    ..Panel::default()
                }],
                ..Panel::default()
            }),
            ..Layout::default()
        };
        let sheet = parse_css(css).unwrap();
        let mut ui = Ui::from_styles(
            DocumentId::new(402).unwrap(),
            Viewport::new(1920, 1080).unwrap(),
            layout,
            |_| Ok(sheet.clone()),
        )
        .unwrap();
        ui.flush();
        let bx = ui.resolve(ui.root(), "Box").unwrap();
        ui.present(UiTime::from_micros(0)).unwrap();

        // Queue a transition origin at t=0 without changing any transitioned property.
        ui.set_transition_origin(bx, UiTime::from_micros(0), 0)
            .unwrap();
        ui.present(UiTime::from_micros(500_000)).unwrap();

        // Later at t=1_000_000, toggle .Dim. If the stale origin at t=0 had leaked,
        // opacity would snap immediately to 0.2 instead of starting its 0.2s transition at t=1s.
        ui.toggle(bx, "Dim", true).unwrap();
        ui.present(UiTime::from_micros(1_000_000)).unwrap();
        assert!(
            ui.panel(bx).unwrap().style.opacity > Ratio(60_000),
            "stale pending_transition must not snap a later unrelated class change"
        );
        assert!(ui.has_motion());
    }
}
