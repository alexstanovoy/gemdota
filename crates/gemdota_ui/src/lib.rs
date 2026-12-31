#![deny(clippy::float_arithmetic)]
//! Retained Panorama scene. The host supplies assets, data changes and timestamps.
//! Layout, text, paint order and hit geometry live here, independently of rendering.

mod cascade;
mod dialog;
mod document;
pub mod draw;
mod filters;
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
pub use raster::{GlyphMask, RasterKey, ShadowMask};
mod sound;
pub use sound::Cue;
mod stock;
pub use stock::{LayoutIndex, Stock, StockCache};
mod style;
mod text;
mod transform;
mod turntable;
mod uifont;
pub use text::{FontId, Fonts, Glyph, Label, Line};
pub use transform::{Affine, Transform};
pub use uifont::{PackageFace, UiFontPackage};

pub use dialog::{
    COOKED_LOCALE_MAGIC, CookedLocale, DialogVar, LocKey, LocalMoment, Locale, PlayerText,
    SpecialValue, TextRun, UiText,
};
use std::{num::NonZeroU32, sync::Arc};

pub use cascade::PanelPlacement;
use cascade::{Block, Cascade};
pub use filters::Filters;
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

/// Health that is counted in hits, as a row of equal parts, each with the same stock picture. Parts lie
/// as far apart as the border of their panel is wide.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HealthPips {
    pub picture: Image,
    /// It shows the parts that are not whole any more, and not what is left of them.
    pub is_lost: bool,
    pub count: u16,
    /// How much of the whole row is left.
    pub left: Ratio,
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
    /// Whether radial progress clips sweep counter-clockwise from 12 o'clock (clockwise-emptying).
    pub radial_countdown: bool,
    pub map: Option<Arc<hud::Minimap>>,
    pub health_ticks: Option<HealthTicks>,
    pub health_pips: Option<HealthPips>,
    pub style: Style,
    pub text: Option<String>,
    pub runs: Vec<TextRun>,
    pub label: Option<Label>,
    pub image: Option<Image>,
    pub geometry: Geometry,
    turntable: Option<turntable::Turntable>,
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
    style_resolved: bool,
    children_deferred: bool,
    visible: bool,
    children: Vec<usize>,
    hit: bool,
    hit_children: bool,
    accepts_pointer: bool,
    cache: Cache,
    tracks: Vec<motion::Track>,
    pending_transition: Option<(UiTime, i32)>,
    snap_transition: bool,
    /// Its next change of style takes the time which the style it has now asks for.
    leaves: bool,
    animation: Option<Box<motion::Animation>>,
    shown: bool,
    children_shown: bool,
    shape_key: Option<text::ShapeKey>,
    binding: dialog::Binding,
    synth_label: Option<usize>,
    placeholder: Option<usize>,
    synth_scrollbar: bool,
    reuse: Option<sound::Reuse>,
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
    /// Searches of all panels for the one under the pointer.
    pub hit_tested: usize,
    pub changed: usize,
}

/// One document, with its retained panel table. Bindings only change data.
/// Call `flush` once after applying all changes at an instant.
pub struct Ui {
    id: DocumentId,
    css: Cascade,
    rows: Vec<Panel>,
    nodes: Vec<Node>,
    name_index: std::collections::BTreeMap<String, Vec<usize>>,
    dirty: Vec<usize>,
    pending_transitions: Vec<usize>,
    input: input::Input,
    pending: Vec<PanelId>,
    time: UiTime,
    active: Vec<usize>,
    initialized: bool,
    fonts: Arc<Fonts>,
    text_grid: text::TextGrid,
    metrics: raster::MetricCache,
    locale: Arc<Locale>,
    dirty_text: Vec<usize>,
    viewport: Viewport,
    changed: Vec<PanelId>,
    order: Vec<PanelId>,
    order_dirty: bool,
    tooltip_anchor: Option<(PanelId, PanelId, PanelId, hud::Edge)>,
    dropdowns: Vec<document::DropDownState>,
    turntables: Vec<usize>,
    /// The panels that show a scene or an effect of the game.
    scenes: Vec<usize>,
    cues: Vec<Cue>,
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
        mut read: impl FnMut(&str) -> Result<Stylesheet, Error>,
    ) -> Result<Self, Error> {
        let mut ui =
            Self::from_styles_unflushed(id, viewport, layout, |path| read(path).map(Arc::new))?;
        ui.finish_initial_mount();
        Ok(ui)
    }

    pub(crate) fn from_styles_unflushed(
        id: DocumentId,
        viewport: Viewport,
        layout: impl Into<Document>,
        read: impl FnMut(&str) -> Result<Arc<Stylesheet>, Error>,
    ) -> Result<Self, Error> {
        let document = layout.into();
        let css = Cascade::load(&document, read)?;
        let mut ui = Self {
            id,
            css,
            rows: Vec::new(),
            nodes: Vec::new(),
            name_index: std::collections::BTreeMap::new(),
            dirty: vec![0],
            pending_transitions: Vec::new(),
            input: input::Input::default(),
            pending: Vec::new(),
            time: document.mount_time,
            active: Vec::new(),
            initialized: false,
            fonts: Arc::default(),
            text_grid: Default::default(),
            metrics: Default::default(),
            locale: Arc::default(),
            dirty_text: Vec::new(),
            viewport,
            changed: Vec::new(),
            order: Vec::new(),
            order_dirty: true,
            tooltip_anchor: None,
            dropdowns: Vec::new(),
            turntables: Vec::new(),
            scenes: Vec::new(),
            cues: Vec::new(),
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
        Ok(ui)
    }

    pub(crate) fn finish_initial_mount(&mut self) {
        self.flush();
        self.initialized = true;
    }

    pub fn panels(&self) -> &[Panel] {
        &self.rows
    }

    /// The panels that show a scene or an effect of the game, in the order of the document.
    pub fn scenes(&self) -> impl Iterator<Item = &Panel> {
        self.scenes.iter().map(|&i| &self.rows[i])
    }

    /// True when `id` and every ancestor panel are visible (`visibility: visible` with non-zero
    /// ancestor opacity after style resolution).
    #[must_use]
    pub fn is_panel_shown(&self, id: PanelId) -> bool {
        let idx = id.index();
        self.nodes.get(idx).is_some_and(|node| node.shown) && self.collapsed_ancestor(idx).is_none()
    }

    pub(crate) fn collapsed_ancestor(&self, mut i: usize) -> Option<usize> {
        let mut highest = None;
        while let Some(parent) = self.rows[i].parent {
            let p = parent.index();
            if !self.nodes[p].visible
                || (self.nodes[p].style_resolved
                    && self.rows[p].style.layout.visibility == Visibility::Collapse)
            {
                highest = Some(p);
            }
            i = p;
        }
        highest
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

    /// Let a panel go at the pace it has while it is there, not at that of the state it goes to.
    pub(crate) fn leave(&mut self, id: PanelId, class: &str) -> Result<(), Error> {
        let i = self.check(id)?;
        self.nodes[i].leaves = true;
        self.pending_transitions.push(i);
        self.toggle(id, class, true)?;
        Ok(())
    }

    pub(crate) fn is_moving(&self, id: PanelId) -> Result<bool, Error> {
        Ok(self.nodes[self.check(id)?].moving())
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
        let end = self.nodes[i].end;
        let Some(slots) = self.name_index.get(name) else {
            return Err(Error::MissingPanel(name.into()));
        };
        let lo = slots.partition_point(|&s| s < i);
        let mut in_range = slots[lo..].iter().take_while(|&&s| s < end);
        let &first = in_range
            .next()
            .ok_or_else(|| Error::MissingPanel(name.into()))?;
        if in_range.next().is_some() {
            return Err(Error::AmbiguousPanel(name.into()));
        }
        Ok(self.rows[first].id)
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

    /// Reorder the direct children of `parent` for flow layout and paint order.
    /// `ordered` must be an exact permutation of `parent`'s direct children.
    pub fn reorder_children(&mut self, parent: PanelId, ordered: &[PanelId]) -> Result<(), Error> {
        let p = self.check(parent)?;
        if ordered.len() != self.nodes[p].children.len() {
            return Err(Error::InvalidBinding(
                "reordered children must match direct child count",
            ));
        }
        let mut next = Vec::with_capacity(ordered.len());
        for &child in ordered {
            let idx = self.check(child)?;
            if self.rows[idx].parent != Some(parent) || next.contains(&idx) {
                return Err(Error::InvalidBinding(
                    "reordered children must be a permutation of direct children",
                ));
            }
            next.push(idx);
        }
        if self.nodes[p].children == next {
            return Ok(());
        }
        self.nodes[p].children = next;
        self.order_dirty = true;
        self.invalidate(p, true);
        self.pending.push(parent);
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

    pub fn set_health_pips(&mut self, id: PanelId, pips: Option<HealthPips>) -> Result<(), Error> {
        let i = self.check(id)?;
        if self.rows[i].health_pips != pips {
            self.rows[i].health_pips = pips;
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

    /// How large a panel is with all that is bound so far, ahead of the next frame.
    pub(crate) fn settled_size(&mut self, id: PanelId) -> Result<[LayoutUnit; 2], Error> {
        self.resolve_dirty(&mut Work::default());
        // What changed is still to be told by the next update.
        self.pending.append(&mut self.changed);
        Ok(self.panel(id)?.geometry.bounds().size)
    }

    fn update(&mut self, at: UiTime, event: Option<(Pointer, PointerEvent)>) -> PointerResult {
        self.changed.clear();
        self.changed.append(&mut self.pending);
        let mut work = Work::default();
        if at != self.time {
            let before = std::mem::replace(&mut self.time, at);
            self.sample_tracks(&mut work);
            self.turn_scenes(before);
        }
        self.resolve_dirty(&mut work);
        let mut activate = None;
        if event.is_some() || !self.changed.is_empty() {
            activate = self.route(event, &mut work);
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
                if let Some(collapsed_anc) = self.collapsed_ancestor(start) {
                    self.nodes[collapsed_anc].children_deferred = true;
                    continue;
                }
                end = self.nodes[start].end;
                let mut i = start;
                while i < end {
                    let inherited = i != start
                        && self.rows[i]
                            .parent
                            .is_some_and(|p| self.nodes[p.index()].inherited_changed);
                    let parent_disabled = self.rows[i].parent.is_some_and(|parent| {
                        let state = self.rows[parent.index()].state;
                        state.disabled || state.parent_disabled
                    });
                    let was_resolved = self.nodes[i].style_resolved;
                    let node = &mut self.nodes[i];
                    node.inherited_changed = false;
                    let force = std::mem::take(&mut node.own_dirty)
                        || !self.initialized
                        || !was_resolved
                        || inherited
                        || self.rows[i].state.parent_disabled != parent_disabled;
                    self.rows[i].state.parent_disabled = parent_disabled;
                    work.matched += 1;
                    let computed =
                        self.css
                            .compute(&self.rows, i, &node.inline, &mut node.matched, force);
                    let Some(mut style) = computed else {
                        if self.rows[i].style.layout.visibility == Visibility::Collapse {
                            self.nodes[i].children_deferred = true;
                            i = self.nodes[i].end;
                        } else {
                            if self.nodes[i].binding.rich {
                                self.dirty_text.push(i);
                            }
                            if std::mem::take(&mut self.nodes[i].children_deferred) {
                                self.nodes[i].inherited_changed = true;
                            }
                            i += 1;
                        }
                        continue;
                    };
                    self.nodes[i].style_resolved = true;
                    self.hear_style(i, &style, was_resolved);
                    if !self.nodes[i].visible {
                        style.layout.visibility = Visibility::Collapse;
                    }
                    let collapsed = style.layout.visibility == Visibility::Collapse;
                    let shown = !collapsed
                        && style.layout.visibility == Visibility::Visible
                        && self.rows[i]
                            .parent
                            .is_none_or(|p| self.nodes[p.index()].children_shown);
                    let prev_shown = self.nodes[i].shown;
                    let prev_children_shown = self.nodes[i].children_shown;
                    self.nodes[i].shown = shown;
                    self.retarget(i, &mut style, was_resolved);
                    let children_shown =
                        shown && (style.opacity > Ratio::ZERO || self.nodes[i].moving());
                    self.nodes[i].children_shown = children_shown;
                    let woke_deferred =
                        !collapsed && std::mem::take(&mut self.nodes[i].children_deferred);
                    self.nodes[i].inherited_changed = woke_deferred
                        || shown != prev_shown
                        || children_shown != prev_children_shown;
                    let old = &self.rows[i].style;
                    // The case is taken in while a text is not shown: nothing tells of it later on.
                    if old.text.case != style.text.case || !collapsed && self.nodes[i].binding.rich
                    {
                        self.dirty_text.push(i);
                    }
                    if old.text != style.text || old.scale != style.scale {
                        self.nodes[i].inherited_changed = true;
                        self.nodes[i].shape_key = None;
                    }
                    self.order_dirty |= old.z_index != style.z_index;
                    self.input.is_hit_stale |= old.layout.overflow != style.layout.overflow;
                    let layout_changed = old.layout != style.layout
                        || old.text != style.text
                        || old.scale != style.scale;
                    let arrange = layout_changed
                        || old.opacity != style.opacity
                        || Filters::of(old) != Filters::of(&style)
                        || old.blur.is_active() != style.blur.is_active()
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
                    if collapsed {
                        self.nodes[i].children_deferred = true;
                        if prev_children_shown {
                            let sub_end = self.nodes[i].end;
                            for node in &mut self.nodes[(i + 1)..sub_end] {
                                node.shown = false;
                                node.children_shown = false;
                                node.animation = None;
                                node.tracks.clear();
                                node.pending_transition = None;
                                node.snap_transition = false;
                                node.leaves = false;
                            }
                        }
                        i = self.nodes[i].end;
                    } else {
                        i += 1;
                    }
                }
            }
            if !self.dirty.is_empty() {
                self.active.retain(|&i| self.nodes[i].moving());
            }
            for i in self.pending_transitions.drain(..) {
                self.nodes[i].pending_transition = None;
                self.nodes[i].snap_transition = false;
                self.nodes[i].leaves = false;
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

    #[test]
    fn collapsed_subtree_expanded_matches_eager_style_and_layout() {
        let css = r#"
            #Root { width: 1280px; height: 720px; flow-children: down; }
            #Drawer {
                width: 400px; height: fit-children;
                flow-children: down;
                padding: 12px;
                background-color: #202428ff;
                visibility: collapse;
            }
            #Drawer.Open { visibility: visible; }
            #Drawer .Row {
                width: 100%; height: 48px;
                margin-bottom: 8px;
                flow-children: right;
            }
            #Drawer.Open .Row.Highlight {
                background-color: #4488ccff;
                opacity: 0.85;
            }
            #Drawer .Row .Badge {
                width: 32px; height: 32px;
                background-color: #ffcc00ff;
                border-radius: 4px;
            }
        "#;
        let make_layout = |start_open: bool| Layout {
            styles: vec![StyleInclude {
                path: "test.css".into(),
            }],
            root: Some(Panel {
                kind: "Panel".into(),
                id: Some("Root".into()),
                children: vec![Panel {
                    kind: "Panel".into(),
                    id: Some("Drawer".into()),
                    classes: if start_open {
                        vec!["Open".into()]
                    } else {
                        vec![]
                    },
                    children: vec![
                        Panel {
                            kind: "Panel".into(),
                            id: Some("Row1".into()),
                            classes: vec!["Row".into(), "Highlight".into()],
                            children: vec![Panel {
                                kind: "Panel".into(),
                                id: Some("Badge1".into()),
                                classes: vec!["Badge".into()],
                                ..Panel::default()
                            }],
                            ..Panel::default()
                        },
                        Panel {
                            kind: "Panel".into(),
                            id: Some("Row2".into()),
                            classes: vec!["Row".into()],
                            children: vec![Panel {
                                kind: "Panel".into(),
                                id: Some("Badge2".into()),
                                classes: vec!["Badge".into()],
                                ..Panel::default()
                            }],
                            ..Panel::default()
                        },
                    ],
                    ..Panel::default()
                }],
                ..Panel::default()
            }),
            ..Layout::default()
        };
        let sheet = parse_css(css).unwrap();

        // Reference UI: starts open and is styled/laid out eagerly from frame 0.
        let mut eager = Ui::from_styles(
            DocumentId::new(403).unwrap(),
            Viewport::new(1280, 720).unwrap(),
            make_layout(true),
            |_| Ok(sheet.clone()),
        )
        .unwrap();
        eager.flush();
        eager.present(UiTime::from_micros(0)).unwrap();

        // Deferred UI: starts collapsed (children_deferred = true), then opens on frame 1.
        let mut deferred = Ui::from_styles(
            DocumentId::new(404).unwrap(),
            Viewport::new(1280, 720).unwrap(),
            make_layout(false),
            |_| Ok(sheet.clone()),
        )
        .unwrap();
        let initial_work = deferred.flush();
        deferred.present(UiTime::from_micros(0)).unwrap();
        assert!(
            initial_work.styled <= 2,
            "collapsed subtree should defer styling descendants, styled={}",
            initial_work.styled
        );

        let drawer = deferred.resolve(deferred.root(), "Drawer").unwrap();
        deferred.toggle(drawer, "Open", true).unwrap();
        deferred.flush();
        deferred.present(UiTime::from_micros(16_667)).unwrap();

        for name in ["Drawer", "Row1", "Badge1", "Row2", "Badge2"] {
            let e_id = eager.resolve(eager.root(), name).unwrap();
            let d_id = deferred.resolve(deferred.root(), name).unwrap();
            let e_panel = eager.panel(e_id).unwrap();
            let d_panel = deferred.panel(d_id).unwrap();
            assert_eq!(
                d_panel.style, e_panel.style,
                "expanded panel {name} style must match eagerly styled panel"
            );
            assert_eq!(
                d_panel.geometry.rect, e_panel.geometry.rect,
                "expanded panel {name} layout rect must match eagerly styled panel"
            );
        }
    }
}
