//! Retained Panorama scene. The host supplies assets, data changes and timestamps.
//! Layout, text, paint order and hit geometry live here, independently of rendering.

mod cascade;
mod dialog;
mod geometry;
mod input;
mod layout;
pub use input::{ActionId, Pointer, PointerEvent, PointerResult, Target};
mod motion;
pub use motion::UiTime;
mod style;
mod text;
mod transform;
pub use text::{FontId, Fonts, Glyph, Label, Line};
pub use transform::{Affine, Transform};

pub use dialog::{DialogVar, LocKey, Locale, PlayerText, UiText};
use std::{num::NonZeroU32, sync::Arc};

use cascade::{Block, Cascade};
use heatel::panorama::{self, Layout, MAX_LAYOUT_DEPTH, MAX_PANELS, Stylesheet};
use layout::Cache;
pub use layout::Geometry;

pub use geometry::{LayoutUnit, PhysicalPx, Rect, Viewport};
pub use style::{
    Align, Case, Color, Flow, LayoutStyle, Length, Overflow, Ratio, Style, TextStyle, Visibility,
};

#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    #[error("layout has no root panel")]
    NoRoot,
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
    pub style: Style,
    pub text: Option<String>,
    pub label: Option<Label>,
    pub geometry: Geometry,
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
    visible: bool,
    children: Vec<usize>,
    hit: bool,
    hit_children: bool,
    cache: Cache,
    tracks: Vec<motion::Track>,
    shape_key: Option<(LayoutUnit, bool)>,
    binding: dialog::Binding,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Work {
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
    input: input::Input,
    pending: Vec<PanelId>,
    time: UiTime,
    active: Vec<usize>,
    initialized: bool,
    fonts: Arc<Fonts>,
    locale: Arc<Locale>,
    dirty_text: Vec<usize>,
    viewport: Viewport,
    changed: Vec<PanelId>,
    order: Vec<PanelId>,
    order_dirty: bool,
}

impl Ui {
    /// The reader gets normalized relative pack paths, including the _c extension.
    pub fn new(
        id: DocumentId,
        viewport: Viewport,
        layout: Layout,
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
        layout: Layout,
        read: impl FnMut(&str) -> Result<Stylesheet, Error>,
    ) -> Result<Self, Error> {
        let css = Cascade::load(&layout, read)?;
        let mut ui = Self {
            id,
            css,
            rows: Vec::new(),
            nodes: Vec::new(),
            dirty: vec![0],
            input: input::Input::default(),
            pending: Vec::new(),
            time: UiTime::ZERO,
            active: Vec::new(),
            initialized: false,
            fonts: Arc::default(),
            locale: Arc::default(),
            dirty_text: Vec::new(),
            viewport,
            changed: Vec::new(),
            order: Vec::new(),
            order_dirty: true,
        };
        ui.mount(layout.root.ok_or(Error::NoRoot)?, None, 0, 0)?;
        ui.flush();
        ui.initialized = true;
        Ok(ui)
    }

    fn mount(
        &mut self,
        xml: panorama::Panel,
        parent: Option<PanelId>,
        ordinal: u32,
        depth: usize,
    ) -> Result<(), Error> {
        let slot = self.rows.len();
        if depth > MAX_LAYOUT_DEPTH || slot >= MAX_PANELS {
            return Err(Error::Limit("layout depth or panel count"));
        }
        let id = PanelId {
            document: self.id,
            slot: slot as u32,
        };
        let flag = |key: &str, default: bool| {
            xml.attr(key)
                .map_or(default, |v| v != "0" && !v.eq_ignore_ascii_case("false"))
        };
        self.nodes.push(Node {
            end: 0,
            inline: self.css.inline(xml.attr("style"))?,
            visible: flag("visible", true),
            children: Vec::with_capacity(xml.children.len()),
            hit: flag("hittest", true),
            hit_children: flag("hittestchildren", true),
            cache: Cache::default(),
            tracks: Vec::new(),
            shape_key: None,
            binding: dialog::Binding::default(),
        });
        let state = State {
            disabled: !flag("enabled", true),
            selected: flag("selected", false),
            ..State::default()
        };
        self.rows.push(Panel {
            id,
            parent,
            ordinal,
            state,
            action: None,
            tag: xml.kind.to_ascii_lowercase(),
            kind: xml.kind,
            name: xml.id,
            classes: xml.classes,
            attributes: xml.attributes,
            style: Style::default(),
            text: None,
            label: None,
            geometry: Geometry::default(),
        });
        if self.rows[slot].attr("text").is_some() {
            self.prepare_label(slot);
        }
        for (ordinal, child) in xml.children.into_iter().enumerate() {
            self.nodes[slot].children.push(self.rows.len());
            self.mount(child, Some(id), ordinal as u32, depth + 1)?;
        }
        self.nodes[slot].end = self.rows.len();
        Ok(())
    }

    pub fn panels(&self) -> &[Panel] {
        &self.rows
    }
    pub fn root(&self) -> PanelId {
        self.rows[0].id
    }
    pub fn panel(&self, id: PanelId) -> Result<&Panel, Error> {
        let i = self.check(id)?;
        Ok(&self.rows[i])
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
        self.dirty.push(i);
        Ok(())
    }

    pub fn set_visible(&mut self, id: PanelId, visible: bool) -> Result<(), Error> {
        let i = self.check(id)?;
        if self.nodes[i].visible != visible {
            self.nodes[i].visible = visible;
            self.dirty.push(i);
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
            if !self.dirty.is_empty() {
                self.resolve_dirty(&mut work);
            }
        }
        self.changed.sort_unstable();
        self.changed.dedup();
        work.changed = self.changed.len();
        PointerResult { activate, work }
    }
    fn resolve_dirty(&mut self, work: &mut Work) {
        self.dirty.sort_unstable();
        let mut end = 0;
        for n in 0..self.dirty.len() {
            let start = self.dirty[n];
            if start < end {
                continue;
            }
            end = self.nodes[start].end;
            for i in start..end {
                self.rows[i].state.parent_disabled = self.rows[i].parent.is_some_and(|parent| {
                    let state = self.rows[parent.index()].state;
                    state.disabled || state.parent_disabled
                });
                let mut style = self.css.compute(&self.rows, i, &self.nodes[i].inline);
                if !self.nodes[i].visible {
                    style.layout.visibility = Visibility::Collapse;
                }
                self.retarget(i, &mut style);
                let old = &self.rows[i].style;
                if old.text.case != style.text.case {
                    self.dirty_text.push(i);
                }
                if old.text != style.text || old.scale != style.scale {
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
                    || old.radius != style.radius;
                self.rows[i].style = style;
                self.changed.push(self.rows[i].id);
                if arrange {
                    self.invalidate(i, layout_changed);
                }
                work.styled += 1;
            }
        }
        if !self.dirty.is_empty() {
            self.active.retain(|&i| !self.nodes[i].tracks.is_empty());
        }
        self.dirty.clear();
        self.update_labels(work);
        self.layout(work);
    }
}
