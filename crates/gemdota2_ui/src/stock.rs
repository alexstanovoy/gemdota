//! Cook-time root index and the asset boundary shared by the Rust screen bindings.
use crate::{Document, DocumentId, Error, Fonts, Locale, PanelId, Ui, UiTime, Viewport};
use heatel::panorama::{Layout, Panel as Xml, Stylesheet, parse_css, read_layout, read_style};
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
};

/// Thread-safe cache of parsed Panorama `.vxml_c` layouts and `.vcss_c` stylesheets shared
/// across Dashboard, Settings, Selection, WorldBars, and MatchHud mounts within one pack.
#[derive(Default)]
pub struct StockCache {
    layouts: Mutex<BTreeMap<String, Layout>>,
    styles: Mutex<BTreeMap<String, Arc<Stylesheet>>>,
}

/// Observe installed layouts in any order. Duplicate root tags resolve only
/// when exactly one file is named for the class.
#[derive(Default)]
pub struct LayoutIndex(BTreeMap<String, (bool, Option<String>)>);

impl LayoutIndex {
    pub fn observe(&mut self, path: &str, layout: &Layout) -> Result<(), Error> {
        validate_layout_path(path)?;
        let Some(panel) = &layout.root else {
            return Ok(());
        };
        if crate::native::CORE_TAGS
            .binary_search(&panel.kind.as_str())
            .is_ok()
        {
            return Ok(());
        }
        let file = path
            .rsplit('/')
            .next()
            .unwrap_or_default()
            .trim_end_matches(".vxml_c");
        let key = file.replace('_', "");
        let named = key.eq_ignore_ascii_case(&panel.kind)
            || key.eq_ignore_ascii_case(panel.kind.strip_prefix("DOTA").unwrap_or(&panel.kind));
        self.0
            .entry(panel.kind.clone())
            .and_modify(|(preferred, choice)| {
                if named && !*preferred {
                    *choice = Some(path.into());
                    *preferred = true;
                } else if named == *preferred && choice.as_deref() != Some(path) {
                    *choice = None;
                }
            })
            .or_insert_with(|| (named, Some(path.into())));
        Ok(())
    }

    /// Explicitly bind a tag name to a compiled layout path (used when hydrating
    /// from the cooked `hud_layout_manifest` or registering checked-in aliases).
    pub fn register(&mut self, tag: &str, path: &str) -> Result<(), Error> {
        validate_layout_path(path)?;
        self.0.insert(tag.to_owned(), (true, Some(path.to_owned())));
        Ok(())
    }

    /// Register checked-in tag -> layout aliases (`DOTAChatWheel`, `DOTAScenePanel`, etc.).
    pub fn register_aliases(&mut self) -> Result<(), Error> {
        for &(tag, path) in crate::native::ALIAS_TAGS {
            self.register(tag, path)?;
        }
        Ok(())
    }

    #[must_use]
    pub fn contains(&self, tag: &str) -> bool {
        self.0
            .get(tag)
            .and_then(|(_, path)| path.as_deref())
            .is_some()
    }

    pub fn path(&self, tag: &str) -> Result<&str, Error> {
        self.0
            .get(tag)
            .and_then(|(_, path)| path.as_deref())
            .ok_or_else(|| Error::MissingLayout(tag.into()))
    }
}

fn validate_layout_path(path: &str) -> Result<(), Error> {
    if !path.starts_with("panorama/layout/")
        || !path.ends_with(".vxml_c")
        || path.contains(['\\', ':'])
        || path.split('/').any(|s| matches!(s, "" | ".." | "."))
    {
        return Err(Error::InvalidPath(path.into()));
    }
    Ok(())
}

type Reader<'a> = dyn FnMut(&str) -> Option<Vec<u8>> + 'a;

/// Consumed at mount. Only decoded data and immutable text resources survive.
/// The reader is the host's pack resolver for VXML and VCSS bytes.
pub struct Stock<'a> {
    id: DocumentId,
    viewport: Viewport,
    at: UiTime,
    index: &'a LayoutIndex,
    fonts: Arc<Fonts>,
    locale: Arc<Locale>,
    read: Box<Reader<'a>>,
    cache: Option<&'a StockCache>,
}

impl<'a> Stock<'a> {
    pub fn new(
        id: DocumentId,
        viewport: Viewport,
        at: UiTime,
        index: &'a LayoutIndex,
        fonts: Arc<Fonts>,
        locale: Arc<Locale>,
        read: impl FnMut(&str) -> Option<Vec<u8>> + 'a,
    ) -> Self {
        Self {
            id,
            viewport,
            at,
            index,
            fonts,
            locale,
            read: Box::new(read),
            cache: None,
        }
    }

    #[must_use]
    pub fn with_cache(mut self, cache: &'a StockCache) -> Self {
        self.cache = Some(cache);
        self
    }

    pub fn locale(&self) -> &Locale {
        &self.locale
    }

    pub fn has_asset(&mut self, path: &str) -> bool {
        (self.read)(path).is_some()
    }

    pub fn layout_path(&mut self, path: &str) -> Result<Layout, Error> {
        self.load_path(path)
    }

    pub fn layout(&mut self, tag: &str) -> Result<Layout, Error> {
        let path = self.index.path(tag)?.to_owned();
        let layout = self.load_path(&path)?;
        let is_alias = crate::native::ALIAS_TAGS.iter().any(|&(t, _)| t == tag);
        if !is_alias && layout.root.as_ref().is_none_or(|r| r.kind != tag) {
            return Err(Error::MissingLayout(tag.into()));
        }
        Ok(layout)
    }

    /// Transitively register every custom child tag reachable from `document.layout`
    /// and its already-registered widget templates. Any unclassified tag fails loudly.
    pub fn register_reachable(&mut self, document: &mut Document) -> Result<(), Error> {
        fn collect(root: &Xml, out: &mut Vec<String>) {
            let mut stack: Vec<&Xml> = root.children.iter().collect();
            while let Some(panel) = stack.pop() {
                out.push(panel.kind.clone());
                stack.extend(&panel.children);
            }
        }
        let root_is_in_game_hud = document.layout.root.as_ref().is_some_and(|root| {
            root.kind == "DOTAHud" && root.classes.iter().any(|c| c == "IsInGame")
        });
        let mut pending = Vec::new();
        if let Some(root) = &document.layout.root {
            collect(root, &mut pending);
        }
        for widget in &document.widgets {
            if let Some(root) = &widget.root {
                collect(root, &mut pending);
            }
        }
        let mut seen = std::collections::BTreeSet::new();
        while let Some(tag) = pending.pop() {
            if !seen.insert(tag.clone()) || document.is_registered(&tag) {
                continue;
            }
            if crate::native::CORE_TAGS
                .binary_search(&tag.as_str())
                .is_ok()
            {
                continue;
            }
            if root_is_in_game_hud && crate::native::is_permanently_collapsed_in_game_overlay(&tag)
            {
                let stub = Layout {
                    root: Some(Xml {
                        kind: tag.clone(),
                        ..Xml::default()
                    }),
                    ..Layout::default()
                };
                document.register_as(tag, stub)?;
                continue;
            }
            if let Ok(path) = self.index.path(&tag).map(str::to_owned) {
                let layout = self.load_path(&path)?;
                if let Some(root) = &layout.root {
                    collect(root, &mut pending);
                }
                document.register_as(tag, layout)?;
            } else if !crate::native::is_known_builtin_tag(&tag) {
                return Err(Error::UnregisteredTag(tag));
            }
        }
        Ok(())
    }

    pub(crate) fn load_path(&mut self, path: &str) -> Result<Layout, Error> {
        if let Some(cache) = self.cache
            && let Ok(guard) = cache.layouts.lock()
            && let Some(hit) = guard.get(path)
        {
            return Ok(hit.clone());
        }
        let bytes = (self.read)(path).ok_or_else(|| Error::MissingLayout(path.into()))?;
        let layout = read_layout(&bytes)?;
        if let Some(cache) = self.cache
            && let Ok(mut guard) = cache.layouts.lock()
        {
            guard.insert(path.to_owned(), layout.clone());
        }
        Ok(layout)
    }

    pub fn open(mut self, tag: &str) -> Result<Ui, Error> {
        let layout = self.layout(tag)?;
        self.mount(layout.into())
    }

    pub fn mount(mut self, mut document: Document) -> Result<Ui, Error> {
        self.register_reachable(&mut document)?;
        let cache = self.cache;
        let read = &mut self.read;
        let mut ui =
            Ui::from_styles_unflushed(self.id, self.viewport, document.at(self.at), |p| {
                if let Some(c) = cache
                    && let Ok(guard) = c.styles.lock()
                    && let Some(hit) = guard.get(p)
                {
                    return Ok(Arc::clone(hit));
                }
                let data = (read)(p).ok_or_else(|| Error::MissingSheet(p.into()))?;
                let sheet = Arc::new(read_style(&data)?);
                if let Some(c) = cache
                    && let Ok(mut guard) = c.styles.lock()
                {
                    guard.insert(p.to_owned(), Arc::clone(&sheet));
                }
                Ok(sheet)
            })?;
        crate::native::apply_defaults(&mut ui)?;
        ui.set_locale(self.locale);
        ui.set_fonts(self.fonts);
        ui.finish_initial_mount();
        Ok(ui)
    }

    pub(crate) fn mount_with_styles(
        mut self,
        mut document: Document,
        mut extra: impl FnMut(&str) -> Option<&'static str>,
    ) -> Result<Ui, Error> {
        self.register_reachable(&mut document)?;
        let cache = self.cache;
        let read = &mut self.read;
        let mut ui =
            Ui::from_styles_unflushed(self.id, self.viewport, document.at(self.at), |path| {
                if let Some(css) = extra(path) {
                    return Ok(Arc::new(parse_css(css)?));
                }
                if let Some(c) = cache
                    && let Ok(guard) = c.styles.lock()
                    && let Some(hit) = guard.get(path)
                {
                    return Ok(Arc::clone(hit));
                }
                let data = (read)(path).ok_or_else(|| Error::MissingSheet(path.into()))?;
                let sheet = Arc::new(read_style(&data)?);
                if let Some(c) = cache
                    && let Ok(mut guard) = c.styles.lock()
                {
                    guard.insert(path.to_owned(), Arc::clone(&sheet));
                }
                Ok(sheet)
            })?;
        crate::native::apply_defaults(&mut ui)?;
        ui.set_locale(self.locale);
        ui.set_fonts(self.fonts);
        ui.finish_initial_mount();
        Ok(ui)
    }
}

pub(crate) fn root(layout: &mut Layout) -> Result<&mut Xml, Error> {
    layout.root.as_mut().ok_or(Error::NoRoot)
}

pub(crate) fn element<'a>(panel: &'a mut Xml, name: &str) -> Result<&'a mut Xml, Error> {
    fn find<'a>(p: &'a mut Xml, name: &str) -> Option<&'a mut Xml> {
        if p.id.as_deref() == Some(name) {
            return Some(p);
        }
        p.children.iter_mut().find_map(|c| find(c, name))
    }
    find(panel, name).ok_or_else(|| Error::MissingPanel(name.into()))
}

pub(crate) fn widget(kind: &str, id: String) -> Xml {
    Xml {
        kind: kind.to_owned(),
        id: Some(id),
        ..Xml::default()
    }
}

impl Ui {
    pub fn descendants(&self, scope: PanelId) -> Result<&[crate::Panel], Error> {
        let i = self.check(scope)?;
        Ok(&self.rows[i + 1..self.nodes[i].end])
    }

    pub(crate) fn named(&self, name: &str) -> Result<PanelId, Error> {
        self.resolve(self.root(), name)
    }
}

impl Ui {
    /// Semantic fill of a native progress bar, cooldown sweep or slider.
    pub fn set_progress(&mut self, id: PanelId, value: Option<Ratio>) -> Result<(), Error> {
        let i = self.check(id)?;
        if self.rows[i].value != value || self.rows[i].radial_countdown {
            self.rows[i].value = value;
            self.rows[i].radial_countdown = false;
            if matches!(
                self.rows[i].kind.as_str(),
                "ProgressBar" | "CircularProgressBar" | "Slider" | "SlottedSlider"
            ) {
                self.invalidate(i, false);
            }
            self.pending.push(id);
        }
        Ok(())
    }

    /// Radial countdown ring that empties clockwise from 12 o'clock as `value` decreases toward 0.
    pub fn set_countdown_progress(
        &mut self,
        id: PanelId,
        value: Option<Ratio>,
    ) -> Result<(), Error> {
        let i = self.check(id)?;
        if self.rows[i].value != value || !self.rows[i].radial_countdown {
            self.rows[i].value = value;
            self.rows[i].radial_countdown = true;
            self.pending.push(id);
        }
        Ok(())
    }

    pub(crate) fn toggle(&mut self, id: PanelId, name: &str, on: bool) -> Result<(), Error> {
        if self.panel(id)?.classes.iter().any(|s| s == name) == on {
            return Ok(());
        }
        self.set_class(id, &self.class(name)?, on)
    }
    pub(crate) fn number(&mut self, id: PanelId, key: &str, value: i32) -> Result<(), Error> {
        self.set_integer(&self.integer_var(id, key)?, value)
    }
    pub(crate) fn string(
        &mut self,
        id: PanelId,
        key: &str,
        value: crate::UiText,
    ) -> Result<(), Error> {
        self.set_text(&self.text_var(id, key)?, value)
    }
}

use crate::Ratio;
impl Ratio {
    pub fn fraction(value: u32, total: u32) -> Option<Self> {
        (total != 0).then(|| {
            Self(crate::geometry::div_round(
                i64::from(value.min(total)) << 16,
                i64::from(total),
            ))
        })
    }
}
