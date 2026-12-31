use std::collections::BTreeMap;

use heatel::panorama::{Attribute, Layout, MAX_LAYOUT_DEPTH, MAX_PANELS, Panel as Xml};

use crate::{Error, Node, Panel, PanelId, PlayerText, State, Ui, UiText, UiTime};

/// One VXML tree plus the native templates available to its widgets. The
/// asset service supplies templates registered by root tag. Sibling instances
/// share immutable stylesheet data and have separate state and panel handles.
pub struct Document {
    pub layout: Layout,
    pub(crate) mount_time: UiTime,
    pub(crate) widgets: Vec<Layout>,
    kinds: BTreeMap<String, usize>,
}

impl From<Layout> for Document {
    fn from(layout: Layout) -> Self {
        Self {
            layout,
            mount_time: UiTime::ZERO,
            widgets: Vec::new(),
            kinds: BTreeMap::new(),
        }
    }
}

impl Document {
    /// Stamp the start of authored animations on a newly presented document.
    #[must_use]
    pub fn at(mut self, instant: UiTime) -> Self {
        self.mount_time = instant;
        self
    }

    pub fn register(&mut self, widget: Layout) -> Result<(), Error> {
        let kind = widget.root.as_ref().ok_or(Error::NoRoot)?.kind.clone();
        self.register_as(kind, widget)
    }

    /// Register a widget template under an explicit tag name (supports aliases
    /// where root tag differs from element tag, and styles-only templates).
    pub fn register_as(&mut self, tag: impl Into<String>, widget: Layout) -> Result<(), Error> {
        let kind = tag.into();
        if self.kinds.contains_key(&kind) {
            return Err(Error::DuplicateWidget(kind));
        }
        self.kinds.insert(kind, self.widgets.len());
        self.widgets.push(widget);
        Ok(())
    }

    #[must_use]
    pub fn is_registered(&self, tag: &str) -> bool {
        self.kinds.contains_key(tag)
    }

    /// Instantiate an XML snippet with its enclosing document's styles.
    pub fn snippet(mut layout: Layout, name: &str) -> Result<Self, Error> {
        let snippet = layout
            .snippets
            .into_iter()
            .find(|s| s.name == name)
            .ok_or_else(|| Error::MissingSnippet(name.into()))?;
        layout.root = Some(snippet.panel);
        layout.snippets = Vec::new();
        Ok(layout.into())
    }
}

pub(crate) struct DropDownState {
    pub(crate) button: PanelId,
    pub(crate) caption: PanelId,
    pub(crate) menu: PanelId,
    pub(crate) options: Vec<PanelId>,
    pub(crate) selected: Option<usize>,
    pub(crate) open: bool,
}

struct DeferredDropDown {
    button: PanelId,
    caption: PanelId,
    menu_id: Option<String>,
    scope: crate::cascade::Scope,
    options: Vec<Xml>,
}

struct MountCtx<'a> {
    document: &'a Document,
    deferred_dropdowns: Vec<DeferredDropDown>,
}

pub(crate) fn is_text_entry_kind(kind: &str) -> bool {
    kind.ends_with("TextEntry")
}

pub(crate) fn is_text_leaf_kind(kind: &str) -> bool {
    kind == "Label" || is_text_entry_kind(kind)
}

fn is_scene_kind(kind: &str) -> bool {
    matches!(kind, "DOTAScenePanel" | "DOTAParticleScenePanel")
}

fn is_dropdown_kind(kind: &str) -> bool {
    matches!(kind, "DropDown" | "DOTASettingsEnumDropDown")
}

pub(crate) fn is_scrollbar_kind(kind: &str) -> bool {
    matches!(kind, "VerticalScrollBar" | "HorizontalScrollBar")
}

fn synth_scrollbar_xml(kind: &str) -> Xml {
    Xml {
        kind: kind.into(),
        children: vec![Xml {
            kind: "Panel".into(),
            id: Some("ScrollThumb".into()),
            classes: vec!["ScrollThumb".into()],
            ..Default::default()
        }],
        ..Default::default()
    }
}

fn synth_label_xml(text: Option<&str>, html: Option<&str>, id: Option<&str>) -> Xml {
    let mut attributes = vec![Attribute {
        name: "hittest".into(),
        value: "false".into(),
    }];
    if let Some(t) = text {
        attributes.push(Attribute {
            name: "text".into(),
            value: t.into(),
        });
    }
    if let Some(h) = html {
        attributes.push(Attribute {
            name: "html".into(),
            value: h.into(),
        });
    }
    Xml {
        kind: "Label".into(),
        id: id.map(str::to_owned),
        attributes,
        ..Default::default()
    }
}

fn synth_box_xml(class: &str) -> Xml {
    Xml {
        kind: "Panel".into(),
        classes: vec![class.into()],
        attributes: vec![Attribute {
            name: "hittest".into(),
            value: "false".into(),
        }],
        ..Default::default()
    }
}

impl Ui {
    pub(crate) fn mount(
        &mut self,
        document: &Document,
        xml: &Xml,
        parent: Option<PanelId>,
        ordinal: u32,
        depth: usize,
    ) -> Result<(), Error> {
        let initial_scope = self.css.scopes[0];
        let mut ctx = MountCtx {
            document,
            deferred_dropdowns: Vec::new(),
        };
        self.mount_scoped(&mut ctx, xml, parent, ordinal, depth, initial_scope)
    }

    fn mount_scoped(
        &mut self,
        ctx: &mut MountCtx<'_>,
        xml: &Xml,
        parent: Option<PanelId>,
        ordinal: u32,
        depth: usize,
        caller_scope: crate::cascade::Scope,
    ) -> Result<(), Error> {
        let slot = self.rows.len();
        if depth > MAX_LAYOUT_DEPTH || slot >= MAX_PANELS {
            return Err(Error::Limit("layout depth or panel count"));
        }
        let id = PanelId {
            document: self.id,
            slot: slot as u32,
        };
        let document = ctx.document;
        let mut scope = caller_scope;
        let mut template_scope = caller_scope;
        let template = if let Some(&k) = document.kinds.get(&xml.kind) {
            let own = self.css.scopes[k + 1];
            scope.include(own);
            if !document.widgets[k].styles.is_empty() {
                template_scope = own;
            }
            document.widgets[k].root.as_ref()
        } else if parent.is_none() || crate::native::is_known_builtin_tag(&xml.kind) {
            None
        } else {
            return Err(Error::UnregisteredTag(xml.kind.clone()));
        };
        let attr = |key: &str| xml.attr(key).or_else(|| template.and_then(|t| t.attr(key)));
        let flag = |key: &str, default: bool| {
            attr(key).map_or(default, |v| v != "0" && !v.eq_ignore_ascii_case("false"))
        };
        let defaults = template.map_or(&[][..], |t| t.children.as_slice());
        let is_dropdown = is_dropdown_kind(&xml.kind);
        let direct_xml_children = if is_dropdown {
            &[][..]
        } else {
            xml.children.as_slice()
        };
        let count = defaults.len() + direct_xml_children.len();
        if count > MAX_PANELS - slot - 1 {
            return Err(Error::Limit("panel count"));
        }
        self.nodes.push(Node {
            end: 0,
            matched: Vec::new(),
            own_dirty: false,
            inherited_changed: false,
            style_resolved: false,
            children_deferred: false,
            inline: self.css.inline(attr("style"))?,
            visible: flag("visible", true),
            children: Vec::with_capacity(count),
            hit: flag("hittest", true),
            hit_children: flag("hittestchildren", true),
            accepts_pointer: true,
            cache: Default::default(),
            tracks: Vec::new(),
            pending_transition: None,
            snap_transition: false,
            leaves: false,
            animation: None,
            shown: false,
            children_shown: false,
            shape_key: None,
            binding: Default::default(),
            synth_label: None,
            placeholder: None,
            synth_scrollbar: false,
            reuse: None,
        });
        let state = State {
            disabled: !flag("enabled", true),
            selected: flag("selected", false),
            ..State::default()
        };
        let mut classes = xml.classes.clone();
        let mut attributes = xml.attributes.clone();
        if let Some(t) = template {
            for class in &t.classes {
                if !classes.contains(class) {
                    classes.push(class.clone());
                }
            }
            attributes.extend(
                t.attributes
                    .iter()
                    .filter(|a| xml.attr(&a.name).is_none())
                    .cloned(),
            );
        }
        let explicit_size =
            crate::image::parse_xml_texture_size(attr("texturewidth"), attr("textureheight"));
        let initial_value = if matches!(xml.kind.as_str(), "ProgressBar" | "CircularProgressBar") {
            parse_progress_attr(attr("min"), attr("max"), attr("value"))
        } else {
            None
        };
        let panel_name = xml
            .id
            .clone()
            .or_else(|| template.and_then(|t| t.id.clone()));
        if let Some(name) = &panel_name {
            self.name_index.entry(name.clone()).or_default().push(slot);
        }
        let is_turned = flag("allowrotation", false);
        if is_turned {
            self.turntables.push(slot);
        }
        if is_scene_kind(&xml.kind) {
            self.scenes.push(slot);
        }
        self.rows.push(Panel {
            id,
            parent,
            ordinal,
            state,
            scope,
            action: None,
            value: initial_value,
            radial_countdown: false,
            map: None,
            health_ticks: None,
            health_pips: None,
            turntable: is_turned.then(Default::default),
            tag: xml.kind.to_ascii_lowercase(),
            kind: xml.kind.clone(),
            name: panel_name,
            classes,
            attributes,
            style: Default::default(),
            text: None,
            runs: Vec::new(),
            label: None,
            image: if xml.kind == "MoviePanel" {
                None
            } else {
                crate::Image::stock_with_size(&self.css, attr("src"), explicit_size)
            },
            geometry: Default::default(),
        });
        if is_text_leaf_kind(&xml.kind) && attr("text").is_some() {
            self.prepare_label(slot);
        }

        // Synthesize leading control indicator boxes before authored children.
        let leading_box = match xml.kind.as_str() {
            "ToggleButton" | "DOTASettingsCheckbox" => Some("TickBox"),
            "RadioButton" => Some("RadioBox"),
            _ => None,
        };
        if let Some(box_class) = leading_box {
            let has_box = defaults
                .iter()
                .chain(direct_xml_children.iter())
                .any(|c| c.classes.iter().any(|cl| cl == box_class));
            if !has_box {
                let piece = synth_box_xml(box_class);
                self.mount_child(ctx, slot, id, &piece, depth + 1, scope)?;
            }
        }

        // Synthesize standard internal labels / popups for native Panorama controls.
        let text_attr = attr("text").map(str::to_owned);
        let html_attr = attr("html").map(str::to_owned);
        let needs_own_label_before_children = matches!(
            xml.kind.as_str(),
            "ToggleButton" | "DOTASettingsCheckbox" | "RadioButton"
        ) && text_attr.is_some();
        if needs_own_label_before_children {
            let has_textless_child_label = defaults
                .iter()
                .chain(direct_xml_children.iter())
                .any(|c| c.kind == "Label" && c.attr("text").is_none());
            if !has_textless_child_label {
                let piece = synth_label_xml(text_attr.as_deref(), html_attr.as_deref(), None);
                let label_slot = self.mount_child(ctx, slot, id, &piece, depth + 1, scope)?;
                self.nodes[slot].synth_label = Some(label_slot);
            }
        }

        let mut mounted_direct_into_slot = false;
        for child in defaults {
            let child_slot = self.mount_child(ctx, slot, id, child, depth + 1, template_scope)?;
            if !mounted_direct_into_slot
                && xml.kind == "DOTASettingsEnum"
                && self.rows[child_slot].name.as_deref() == Some("values")
            {
                let values_id = self.rows[child_slot].id;
                for authored in direct_xml_children {
                    self.mount_child(ctx, child_slot, values_id, authored, depth + 2, scope)?;
                }
                self.nodes[child_slot].end = self.rows.len();
                mounted_direct_into_slot = true;
            }
        }
        if !mounted_direct_into_slot {
            for child in direct_xml_children {
                self.mount_child(ctx, slot, id, child, depth + 1, scope)?;
            }
        }

        if is_dropdown {
            let initial_text = xml
                .children
                .is_empty()
                .then_some(text_attr.as_deref())
                .flatten();
            let caption_xml = synth_label_xml(initial_text, html_attr.as_deref(), None);
            let caption_slot = self.mount_child(ctx, slot, id, &caption_xml, depth + 1, scope)?;
            self.nodes[slot].synth_label = Some(caption_slot);
            let menu_id = self.rows[slot]
                .name
                .as_ref()
                .map(|n| format!("{n}DropDownMenu"));
            ctx.deferred_dropdowns.push(DeferredDropDown {
                button: id,
                caption: self.rows[caption_slot].id,
                menu_id,
                scope,
                options: xml.children.clone(),
            });
        } else {
            let existing_label = self.nodes[slot]
                .children
                .iter()
                .copied()
                .find(|&c| self.rows[c].kind == "Label");
            let needs_label = match xml.kind.as_str() {
                "ToggleButton" | "DOTASettingsCheckbox" | "RadioButton" => text_attr.is_some(),
                "TextButton"
                | "TabButton"
                | "DOTAHotkey"
                | "DOTAUserName"
                | "DOTAUserRichPresence" => true,
                _ => false,
            };
            if needs_label && self.nodes[slot].synth_label.is_none() {
                let label_slot = if let Some(existing) = existing_label {
                    existing
                } else {
                    let piece = synth_label_xml(text_attr.as_deref(), html_attr.as_deref(), None);
                    self.mount_child(ctx, slot, id, &piece, depth + 1, scope)?
                };
                self.nodes[slot].synth_label = Some(label_slot);
            }
            if xml.kind == "DOTAHotkey" {
                let has_initial_text = text_attr.as_deref().is_some_and(|s| !s.is_empty())
                    || existing_label
                        .is_some_and(|c| self.rows[c].attr("text").is_some_and(|s| !s.is_empty()));
                if !has_initial_text && !self.rows[slot].classes.iter().any(|c| c == "Hidden") {
                    self.rows[slot].classes.push("Hidden".into());
                }
            }
        }

        if is_text_entry_kind(&xml.kind)
            && let Some(ph) = attr("placeholder")
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
        {
            let existing_ph = self.nodes[slot]
                .children
                .iter()
                .copied()
                .find(|&c| self.rows[c].name.as_deref() == Some("PlaceholderText"));
            let ph_slot = if let Some(existing) = existing_ph {
                existing
            } else {
                let piece = synth_label_xml(Some(&ph), None, Some("PlaceholderText"));
                self.mount_child(ctx, slot, id, &piece, depth + 1, scope)?
            };
            self.nodes[slot].placeholder = Some(ph_slot);
            self.sync_placeholder(slot);
        }

        if xml.kind == "ProgressBar" {
            for suffix in ["Left", "Right"] {
                let class = format!("ProgressBar{suffix}");
                if self.nodes[slot]
                    .children
                    .iter()
                    .any(|&c| self.rows[c].classes.contains(&class))
                {
                    continue;
                }
                let piece = Xml {
                    kind: "Panel".into(),
                    id: self.rows[slot]
                        .name
                        .as_ref()
                        .map(|name| format!("{name}_{suffix}")),
                    classes: vec![class],
                    attributes: vec![Attribute {
                        name: "hittest".into(),
                        value: "false".into(),
                    }],
                    ..Default::default()
                };
                self.mount_child(ctx, slot, id, &piece, depth + 1, template_scope)?;
            }
        }
        if xml.kind == "CircularProgressBar" {
            for suffix in ["BG", "FG"] {
                let class = format!("CircularProgressBar{suffix}");
                if self.nodes[slot]
                    .children
                    .iter()
                    .any(|&c| self.rows[c].classes.contains(&class))
                {
                    continue;
                }
                let piece = Xml {
                    kind: "Panel".into(),
                    id: self.rows[slot]
                        .name
                        .as_ref()
                        .map(|name| format!("{name}_{suffix}")),
                    classes: vec![class],
                    attributes: vec![Attribute {
                        name: "hittest".into(),
                        value: "false".into(),
                    }],
                    ..Default::default()
                };
                self.mount_child(ctx, slot, id, &piece, depth + 1, template_scope)?;
            }
        }
        if matches!(xml.kind.as_str(), "Slider" | "SlottedSlider") {
            for part_id in ["SliderTrack", "SliderTrackProgress", "SliderThumb"] {
                if self.nodes[slot]
                    .children
                    .iter()
                    .any(|&c| self.rows[c].name.as_deref() == Some(part_id))
                {
                    continue;
                }
                let piece = Xml {
                    kind: "Panel".into(),
                    id: Some(part_id.into()),
                    // The sheet of the game knows the knob by its class.
                    classes: (part_id == "SliderThumb")
                        .then(|| part_id.into())
                        .into_iter()
                        .collect(),
                    attributes: vec![Attribute {
                        name: "hittest".into(),
                        value: "false".into(),
                    }],
                    ..Default::default()
                };
                self.mount_child(ctx, slot, id, &piece, depth + 1, template_scope)?;
            }
        }

        if !is_scrollbar_kind(&xml.kind) {
            let scroll_axes = self
                .css
                .may_scroll(&self.rows, slot, &self.nodes[slot].inline);
            for (axis, bar_kind) in [
                (0usize, "HorizontalScrollBar"),
                (1usize, "VerticalScrollBar"),
            ] {
                if scroll_axes[axis]
                    && !self.nodes[slot]
                        .children
                        .iter()
                        .any(|&c| self.rows[c].kind == bar_kind)
                {
                    let bar = synth_scrollbar_xml(bar_kind);
                    let sb_slot = self.mount_child(ctx, slot, id, &bar, depth + 1, scope)?;
                    self.nodes[sb_slot].synth_scrollbar = true;
                }
            }
        }

        if parent.is_none() {
            let deferred = std::mem::take(&mut ctx.deferred_dropdowns);
            for dd in deferred {
                let mut option_xmls = Vec::with_capacity(dd.options.len());
                for mut opt in dd.options {
                    if !opt.classes.iter().any(|c| c == "DropDownChild") {
                        opt.classes.push("DropDownChild".into());
                    }
                    option_xmls.push(opt);
                }
                let menu_xml = Xml {
                    kind: "DropDownMenu".into(),
                    id: dd.menu_id,
                    classes: vec!["DropDownMenu".into()],
                    attributes: vec![Attribute {
                        name: "visible".into(),
                        value: "false".into(),
                    }],
                    children: option_xmls,
                };
                let menu_slot = self.mount_child(ctx, slot, id, &menu_xml, depth + 1, dd.scope)?;
                let options: Vec<PanelId> = self.nodes[menu_slot]
                    .children
                    .iter()
                    .filter(|&&c| !is_scrollbar_kind(&self.rows[c].kind))
                    .map(|&c| self.rows[c].id)
                    .collect();
                let dd_idx = self.dropdowns.len();
                let initial_sel = (!options.is_empty()).then_some(0);
                if let Some(first) = options.first() {
                    self.rows[first.index()].state.selected = true;
                }
                self.dropdowns.push(DropDownState {
                    button: dd.button,
                    caption: dd.caption,
                    menu: self.rows[menu_slot].id,
                    options,
                    selected: initial_sel,
                    open: false,
                });
                if initial_sel.is_some() {
                    self.sync_dropdown_caption(dd_idx);
                }
            }
        }

        self.nodes[slot].end = self.rows.len();
        Ok(())
    }

    fn mount_child(
        &mut self,
        ctx: &mut MountCtx<'_>,
        parent_slot: usize,
        parent_id: PanelId,
        child: &Xml,
        depth: usize,
        scope: crate::cascade::Scope,
    ) -> Result<usize, Error> {
        let ordinal = self.nodes[parent_slot].children.len() as u32;
        let child_slot = self.rows.len();
        self.nodes[parent_slot].children.push(child_slot);
        self.mount_scoped(ctx, child, Some(parent_id), ordinal, depth, scope)?;
        Ok(child_slot)
    }

    /// Update a `<DOTAHotkey>`'s bound key text, collapsing it via `.Hidden` when unbound.
    pub fn set_hotkey(&mut self, id: PanelId, label: Option<&str>) -> Result<(), Error> {
        let slot = self.check(id)?;
        let label_slot = self.nodes[slot].synth_label.unwrap_or(slot);
        let label_id = self.rows[label_slot].id;
        let active = label.filter(|s| !s.is_empty());
        if let Some(text) = active {
            self.set_synth_native_text(label_id, Some(UiText::Player(PlayerText::new(text)?)))?;
        } else {
            self.set_synth_native_text(label_id, None)?;
        }
        let classes = &mut self.rows[slot].classes;
        let hidden = active.is_none();
        match (classes.iter().position(|c| c == "Hidden"), hidden) {
            (None, true) => {
                classes.push("Hidden".into());
                self.mark_style(slot);
            }
            (Some(at), false) => {
                classes.remove(at);
                self.mark_style(slot);
            }
            _ => {}
        }
        Ok(())
    }

    /// Bind every `<DOTAHotkey keybind="..."/>` in the document using `lookup`.
    pub fn bind_hotkeys(
        &mut self,
        mut lookup: impl FnMut(&str) -> Option<String>,
    ) -> Result<(), Error> {
        let targets: Vec<(PanelId, String)> = self
            .rows
            .iter()
            .filter(|p| p.kind == "DOTAHotkey")
            .filter_map(|p| Some((p.id, p.attr("keybind")?.to_owned())))
            .collect();
        for (id, keybind) in targets {
            let value = lookup(&keybind);
            self.set_hotkey(id, value.as_deref())?;
        }
        Ok(())
    }

    /// Popup `<DropDownMenu>` panel owned by a `<DropDown>`.
    pub fn dropdown_menu(&self, dropdown: PanelId) -> Result<PanelId, Error> {
        self.check(dropdown)?;
        self.dropdowns
            .iter()
            .find(|d| d.button == dropdown)
            .map(|d| d.menu)
            .ok_or(Error::InvalidBinding("panel is not a DropDown"))
    }

    /// Option panels moved into a `<DropDown>`'s popup `<DropDownMenu>`.
    pub fn dropdown_options(&self, dropdown: PanelId) -> Result<&[PanelId], Error> {
        self.check(dropdown)?;
        self.dropdowns
            .iter()
            .find(|d| d.button == dropdown)
            .map(|d| d.options.as_slice())
            .ok_or(Error::InvalidBinding("panel is not a DropDown"))
    }

    /// Currently selected option panel of a `<DropDown>`, if any.
    pub fn dropdown_selected(&self, dropdown: PanelId) -> Result<Option<PanelId>, Error> {
        self.check(dropdown)?;
        self.dropdowns
            .iter()
            .find(|d| d.button == dropdown)
            .map(|d| d.selected.and_then(|i| d.options.get(i).copied()))
            .ok_or(Error::InvalidBinding("panel is not a DropDown"))
    }

    /// Whether a `<DropDown>`'s popup menu is currently open.
    pub fn is_dropdown_open(&self, dropdown: PanelId) -> Result<bool, Error> {
        self.check(dropdown)?;
        self.dropdowns
            .iter()
            .find(|d| d.button == dropdown)
            .map(|d| d.open)
            .ok_or(Error::InvalidBinding("panel is not a DropDown"))
    }

    /// Select one of a `<DropDown>`'s option panels and sync the button caption.
    pub fn set_dropdown_selected(
        &mut self,
        dropdown: PanelId,
        option: PanelId,
    ) -> Result<(), Error> {
        self.check(dropdown)?;
        self.check(option)?;
        let Some(dd_idx) = self.dropdowns.iter().position(|d| d.button == dropdown) else {
            return Err(Error::InvalidBinding("panel is not a DropDown"));
        };
        let Some(opt_idx) = self.dropdowns[dd_idx]
            .options
            .iter()
            .position(|&o| o == option)
        else {
            return Err(Error::InvalidBinding("option does not belong to DropDown"));
        };
        self.apply_dropdown_selection(dd_idx, opt_idx);
        Ok(())
    }

    pub(crate) fn set_dropdown_open(&mut self, dd_idx: usize, open: bool) {
        if open {
            for other in 0..self.dropdowns.len() {
                if other != dd_idx && self.dropdowns[other].open {
                    self.apply_dropdown_open(other, false);
                }
            }
        }
        self.apply_dropdown_open(dd_idx, open);
    }

    pub(crate) fn close_all_dropdowns(&mut self) {
        for idx in 0..self.dropdowns.len() {
            if self.dropdowns[idx].open {
                self.apply_dropdown_open(idx, false);
            }
        }
    }

    fn apply_dropdown_open(&mut self, dd_idx: usize, open: bool) {
        if self.dropdowns[dd_idx].open == open {
            return;
        }
        self.dropdowns[dd_idx].open = open;
        let menu_slot = self.dropdowns[dd_idx].menu.index();
        self.nodes[menu_slot].visible = open;
        let classes = &mut self.rows[menu_slot].classes;
        match (
            classes.iter().position(|c| c == "DropDownMenuVisible"),
            open,
        ) {
            (None, true) => classes.push("DropDownMenuVisible".into()),
            (Some(at), false) => {
                classes.remove(at);
            }
            _ => {}
        }
        self.mark_style(menu_slot);
        self.invalidate(menu_slot, true);
        self.order_dirty = true;
    }

    pub(crate) fn select_dropdown_index(&mut self, dd_idx: usize, opt_idx: usize) {
        self.apply_dropdown_selection(dd_idx, opt_idx);
        self.apply_dropdown_open(dd_idx, false);
    }

    fn apply_dropdown_selection(&mut self, dd_idx: usize, opt_idx: usize) {
        let prev = self.dropdowns[dd_idx].selected;
        self.dropdowns[dd_idx].selected = Some(opt_idx);
        let options = self.dropdowns[dd_idx].options.clone();
        for (i, opt_id) in options.into_iter().enumerate() {
            let slot = opt_id.index();
            let sel = i == opt_idx;
            if self.rows[slot].state.selected != sel {
                self.rows[slot].state.selected = sel;
                self.mark_style(slot);
            }
        }
        if prev != Some(opt_idx) {
            self.sync_dropdown_caption(dd_idx);
        }
    }

    pub(crate) fn resync_dropdown_captions(&mut self) {
        for idx in 0..self.dropdowns.len() {
            if self.dropdowns[idx].selected.is_some() {
                self.sync_dropdown_caption(idx);
            }
        }
    }

    fn sync_dropdown_caption(&mut self, dd_idx: usize) {
        let Some(opt_idx) = self.dropdowns[dd_idx].selected else {
            return;
        };
        let Some(&opt_id) = self.dropdowns[dd_idx].options.get(opt_idx) else {
            return;
        };
        let caption_id = self.dropdowns[dd_idx].caption;
        let caption_slot = caption_id.index();
        let raw_opt_slot = opt_id.index();
        let source_slot = if is_text_leaf_kind(&self.rows[raw_opt_slot].kind) {
            raw_opt_slot
        } else {
            self.nodes[raw_opt_slot]
                .synth_label
                .or_else(|| {
                    self.nodes[raw_opt_slot]
                        .children
                        .iter()
                        .copied()
                        .find(|&c| self.rows[c].kind == "Label")
                })
                .unwrap_or(raw_opt_slot)
        };
        let token = self.nodes[source_slot].binding.token.clone();
        let text_attr = self.rows[source_slot].attr("text").map(str::to_owned);
        let html_attr = self.rows[source_slot].attr("html").map(str::to_owned);
        let native = self.nodes[source_slot].binding.native.clone();
        if let Some(tok) = token {
            self.rows[caption_slot]
                .attributes
                .retain(|a| !a.name.eq_ignore_ascii_case("text"));
            self.nodes[caption_slot].binding.native = None;
            self.nodes[caption_slot].binding.token = Some(tok);
            self.prepare_label(caption_slot);
        } else if let Some(raw) = text_attr {
            self.rows[caption_slot].attributes.retain(|a| {
                !a.name.eq_ignore_ascii_case("text") && !a.name.eq_ignore_ascii_case("html")
            });
            self.rows[caption_slot].attributes.push(Attribute {
                name: "text".into(),
                value: raw,
            });
            if let Some(h) = html_attr {
                self.rows[caption_slot].attributes.push(Attribute {
                    name: "html".into(),
                    value: h,
                });
            }
            self.nodes[caption_slot].binding.token = None;
            self.nodes[caption_slot].binding.native = None;
            self.prepare_label(caption_slot);
        } else if let Some(val) = native {
            self.set_synth_native_text_slot(caption_slot, Some(val));
        } else {
            self.set_synth_native_text_slot(caption_slot, None);
        }
    }

    pub(crate) fn sync_placeholder(&mut self, slot: usize) {
        let Some(ph_slot) = self.nodes[slot].placeholder else {
            return;
        };
        let show = !self.rows[slot].state.focused
            && self.rows[slot].text.as_deref().is_none_or(str::is_empty);
        if self.nodes[ph_slot].visible != show {
            self.nodes[ph_slot].visible = show;
            self.mark_style(ph_slot);
        }
    }
}

fn parse_progress_attr(
    min_raw: Option<&str>,
    max_raw: Option<&str>,
    val_raw: Option<&str>,
) -> Option<crate::Ratio> {
    let val = crate::style::decimal(val_raw?, 1000, 1)?;
    let min = min_raw
        .and_then(|s| crate::style::decimal(s, 1000, 1))
        .unwrap_or(0);
    let max = max_raw
        .and_then(|s| crate::style::decimal(s, 1000, 1))
        .unwrap_or(1000);
    let span = max.checked_sub(min)?;
    if span <= 0 {
        return None;
    }
    let clamped = val.clamp(min, max) - min;
    crate::Ratio::fraction(clamped as u32, span as u32)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{DocumentId, LayoutUnit as U, Pointer, PointerEvent, Viewport, Visibility};
    use heatel::panorama::{StyleInclude, parse_css};

    fn attr(name: &str, value: &str) -> Attribute {
        Attribute {
            name: name.into(),
            value: value.into(),
        }
    }

    fn mount(doc: Document, css: &str) -> Ui {
        let sheet = parse_css(css).unwrap();
        let mut ui = Ui::from_styles(
            DocumentId::new(701).unwrap(),
            Viewport::new(1920, 1080).unwrap(),
            doc,
            |_| Ok(sheet.clone()),
        )
        .unwrap();
        ui.flush();
        ui
    }

    #[test]
    fn composite_widget_with_text_attr_does_not_double_render_or_skip_children() {
        let template = Layout {
            root: Some(Xml {
                kind: "DOTASettingsSlider".into(),
                children: vec![
                    Xml {
                        kind: "Label".into(),
                        id: Some("Title".into()),
                        attributes: vec![attr("text", "Master Volume")],
                        ..Default::default()
                    },
                    Xml {
                        kind: "Slider".into(),
                        id: Some("Slider".into()),
                        ..Default::default()
                    },
                ],
                ..Default::default()
            }),
            ..Default::default()
        };
        let main = Layout {
            styles: vec![StyleInclude {
                path: "s.css".into(),
            }],
            root: Some(Xml {
                kind: "Panel".into(),
                id: Some("Root".into()),
                children: vec![Xml {
                    kind: "DOTASettingsSlider".into(),
                    id: Some("Vol".into()),
                    attributes: vec![attr("text", "Master Volume")],
                    ..Default::default()
                }],
                ..Default::default()
            }),
            ..Default::default()
        };
        let mut doc = Document::from(main);
        doc.register(template).unwrap();
        let css = r#"
            #Root { width: 800px; height: 400px; }
            #Vol { width: 420px; height: fit-children; flow-children: down; }
            #Title { width: 100%; height: 24px; }
            #Slider { width: 100%; height: 30px; }
        "#;
        let ui = mount(doc, css);
        let vol = ui.resolve(ui.root(), "Vol").unwrap();
        let title = ui.resolve(vol, "Title").unwrap();
        let slider = ui.resolve(vol, "Slider").unwrap();
        assert_eq!(ui.panel(vol).unwrap().text, None);
        assert_eq!(
            ui.panel(title).unwrap().text.as_deref(),
            Some("Master Volume")
        );
        assert_eq!(ui.panel(slider).unwrap().geometry.rect.size[0], U::px(420));
        assert_eq!(ui.panel(slider).unwrap().geometry.rect.size[1], U::px(30));
    }

    #[test]
    fn toggle_button_and_radio_button_synthesize_tickbox_and_radiobox_with_label() {
        let layout = Layout {
            styles: vec![StyleInclude {
                path: "s.css".into(),
            }],
            root: Some(Xml {
                kind: "Panel".into(),
                id: Some("Root".into()),
                children: vec![
                    Xml {
                        kind: "ToggleButton".into(),
                        id: Some("Check".into()),
                        attributes: vec![attr("text", "Enable VSync")],
                        ..Default::default()
                    },
                    Xml {
                        kind: "RadioButton".into(),
                        id: Some("Opt".into()),
                        attributes: vec![attr("text", "Borderless")],
                        ..Default::default()
                    },
                    Xml {
                        kind: "TextButton".into(),
                        id: Some("Apply".into()),
                        attributes: vec![attr("text", "Apply")],
                        ..Default::default()
                    },
                ],
                ..Default::default()
            }),
            ..Default::default()
        };
        let css = r#"
            #Root { width: 600px; height: 300px; flow-children: down; }
            .TickBox { width: 18px; height: 18px; }
            .RadioBox { width: 16px; height: 16px; }
        "#;
        let ui = mount(Document::from(layout), css);
        let check = ui.resolve(ui.root(), "Check").unwrap();
        let opt = ui.resolve(ui.root(), "Opt").unwrap();
        let apply = ui.resolve(ui.root(), "Apply").unwrap();
        assert_eq!(ui.panel(check).unwrap().text, None);
        assert_eq!(ui.panel(opt).unwrap().text, None);
        assert_eq!(ui.panel(apply).unwrap().text, None);

        let check_desc = ui.descendants(check).unwrap();
        let tick = check_desc
            .iter()
            .find(|p| p.classes.iter().any(|c| c == "TickBox"))
            .expect("TickBox");
        assert_eq!(tick.geometry.rect.size, [U::px(18), U::px(18)]);
        assert_eq!(
            check_desc
                .iter()
                .find(|p| p.kind == "Label")
                .and_then(|p| p.text.as_deref()),
            Some("Enable VSync")
        );

        let opt_desc = ui.descendants(opt).unwrap();
        let radio = opt_desc
            .iter()
            .find(|p| p.classes.iter().any(|c| c == "RadioBox"))
            .expect("RadioBox");
        assert_eq!(radio.geometry.rect.size, [U::px(16), U::px(16)]);
        assert_eq!(
            opt_desc
                .iter()
                .find(|p| p.kind == "Label")
                .and_then(|p| p.text.as_deref()),
            Some("Borderless")
        );

        let apply_desc = ui.descendants(apply).unwrap();
        assert_eq!(
            apply_desc
                .iter()
                .find(|p| p.kind == "Label")
                .and_then(|p| p.text.as_deref()),
            Some("Apply")
        );
    }

    #[test]
    fn dropdown_opens_menu_selects_option_and_updates_active_label() {
        let layout = Layout {
            styles: vec![StyleInclude {
                path: "s.css".into(),
            }],
            root: Some(Xml {
                kind: "Panel".into(),
                id: Some("Root".into()),
                children: vec![Xml {
                    kind: "DropDown".into(),
                    id: Some("FogDropDown".into()),
                    children: vec![
                        Xml {
                            kind: "Label".into(),
                            id: Some("FogBoth".into()),
                            attributes: vec![attr("text", "Fog: Both Teams")],
                            ..Default::default()
                        },
                        Xml {
                            kind: "Label".into(),
                            id: Some("FogRadiant".into()),
                            attributes: vec![attr("text", "Fog: Radiant")],
                            ..Default::default()
                        },
                    ],
                    ..Default::default()
                }],
                ..Default::default()
            }),
            ..Default::default()
        };
        let css = r#"
            #Root { width: 800px; height: 400px; }
            #FogDropDown { x: 40px; y: 30px; width: 200px; height: 32px; }
            #FogDropDownDropDownMenu { width: 200px; }
            .DropDownChild { width: 100%; height: 28px; }
        "#;
        let mut ui = mount(Document::from(layout), css);
        let dd = ui.resolve(ui.root(), "FogDropDown").unwrap();
        let menu = ui.dropdown_menu(dd).unwrap();
        assert_eq!(
            ui.panel(menu).unwrap().name.as_deref(),
            Some("FogDropDownDropDownMenu")
        );
        assert!(!ui.is_dropdown_open(dd).unwrap());
        assert_eq!(
            ui.panel(menu).unwrap().style.layout.visibility,
            Visibility::Collapse
        );

        let caption_text = |ui: &Ui| {
            ui.descendants(dd)
                .unwrap()
                .iter()
                .find(|p| p.kind == "Label")
                .and_then(|p| p.text.clone())
        };
        assert_eq!(caption_text(&ui).as_deref(), Some("Fog: Both Teams"));

        // Click the DropDown button to open its popup menu.
        let btn_center = [U::px(100), U::px(46)];
        ui.pointer(
            UiTime::from_micros(10),
            Pointer::Mouse,
            PointerEvent::Down(btn_center),
        )
        .unwrap();
        ui.pointer(
            UiTime::from_micros(20),
            Pointer::Mouse,
            PointerEvent::Up(btn_center),
        )
        .unwrap();
        assert!(ui.is_dropdown_open(dd).unwrap());
        assert!(
            ui.panel(menu)
                .unwrap()
                .classes
                .iter()
                .any(|c| c == "DropDownMenuVisible")
        );
        let menu_rect = ui.panel(menu).unwrap().geometry.rect;
        assert_eq!(menu_rect.origin, [U::px(40), U::px(62)]);

        // Click the second option (`FogRadiant`) inside the popup menu.
        let radiant = ui.resolve(menu, "FogRadiant").unwrap();
        let rad_rect = ui.panel(radiant).unwrap().geometry.rect;
        let rad_pt = [
            rad_rect.origin[0] + rad_rect.size[0].scaled(1, 2),
            rad_rect.origin[1] + rad_rect.size[1].scaled(1, 2),
        ];
        ui.pointer(
            UiTime::from_micros(30),
            Pointer::Mouse,
            PointerEvent::Down(rad_pt),
        )
        .unwrap();
        let res = ui
            .pointer(
                UiTime::from_micros(40),
                Pointer::Mouse,
                PointerEvent::Up(rad_pt),
            )
            .unwrap();
        assert_eq!(res.activate.map(|t| t.panel), Some(radiant));
        assert!(!ui.is_dropdown_open(dd).unwrap());
        assert_eq!(ui.dropdown_selected(dd).unwrap(), Some(radiant));
        assert_eq!(caption_text(&ui).as_deref(), Some("Fog: Radiant"));

        // Re-open, then click outside to dismiss.
        ui.pointer(
            UiTime::from_micros(50),
            Pointer::Mouse,
            PointerEvent::Down(btn_center),
        )
        .unwrap();
        ui.pointer(
            UiTime::from_micros(60),
            Pointer::Mouse,
            PointerEvent::Up(btn_center),
        )
        .unwrap();
        assert!(ui.is_dropdown_open(dd).unwrap());
        let outside = [U::px(500), U::px(300)];
        ui.pointer(
            UiTime::from_micros(70),
            Pointer::Mouse,
            PointerEvent::Down(outside),
        )
        .unwrap();
        assert!(!ui.is_dropdown_open(dd).unwrap());
    }

    #[test]
    fn dota_hotkey_collapses_when_unbound_and_shows_bound_key() {
        let layout = Layout {
            styles: vec![StyleInclude {
                path: "s.css".into(),
            }],
            root: Some(Xml {
                kind: "Panel".into(),
                id: Some("Root".into()),
                children: vec![Xml {
                    kind: "DOTAHotkey".into(),
                    id: Some("StatBranchHotkey".into()),
                    attributes: vec![attr("keybind", "LearnStats")],
                    ..Default::default()
                }],
                ..Default::default()
            }),
            ..Default::default()
        };
        let css = r#"
            #Root { width: 400px; height: 200px; }
            #StatBranchHotkey { min-width: 14px; min-height: 14px; }
        "#;
        let mut ui = mount(Document::from(layout), css);
        let hk = ui.resolve(ui.root(), "StatBranchHotkey").unwrap();
        assert_eq!(
            ui.panel(hk).unwrap().style.layout.visibility,
            Visibility::Collapse
        );
        assert_eq!(ui.panel(hk).unwrap().geometry.rect.size, [U::ZERO, U::ZERO]);

        ui.bind_hotkeys(|name| (name == "LearnStats").then(|| "U".into()))
            .unwrap();
        ui.flush();
        assert_eq!(
            ui.panel(hk).unwrap().style.layout.visibility,
            Visibility::Visible
        );
        assert!(ui.panel(hk).unwrap().geometry.rect.size[0] >= U::px(14));
        assert_eq!(
            ui.descendants(hk)
                .unwrap()
                .iter()
                .find(|p| p.kind == "Label")
                .and_then(|p| p.text.as_deref()),
            Some("U")
        );

        ui.bind_hotkeys(|_| None).unwrap();
        ui.flush();
        assert_eq!(
            ui.panel(hk).unwrap().style.layout.visibility,
            Visibility::Collapse
        );
    }

    #[test]
    fn text_entry_placeholder_collapses_when_focused_or_non_empty() {
        let layout = Layout {
            styles: vec![StyleInclude {
                path: "s.css".into(),
            }],
            root: Some(Xml {
                kind: "Panel".into(),
                id: Some("Root".into()),
                children: vec![Xml {
                    kind: "TextEntry".into(),
                    id: Some("Search".into()),
                    attributes: vec![attr("placeholder", "Search...")],
                    ..Default::default()
                }],
                ..Default::default()
            }),
            ..Default::default()
        };
        let css = r#"
            #Root { width: 400px; height: 100px; }
            #Search { width: 240px; height: 32px; }
        "#;
        let mut ui = mount(Document::from(layout), css);
        let search = ui.resolve(ui.root(), "Search").unwrap();
        let ph = ui.resolve(search, "PlaceholderText").unwrap();
        assert_eq!(ui.panel(ph).unwrap().text.as_deref(), Some("Search..."));
        assert_eq!(
            ui.panel(ph).unwrap().style.layout.visibility,
            Visibility::Visible
        );

        ui.set_focus(Some(search)).unwrap();
        ui.flush();
        assert_eq!(
            ui.panel(ph).unwrap().style.layout.visibility,
            Visibility::Collapse
        );

        ui.set_focus(None).unwrap();
        ui.native_text(
            search,
            Some(UiText::Player(PlayerText::new("blink").unwrap())),
        )
        .unwrap();
        ui.flush();
        assert_eq!(
            ui.panel(ph).unwrap().style.layout.visibility,
            Visibility::Collapse
        );

        ui.native_text(search, None).unwrap();
        ui.flush();
        assert_eq!(
            ui.panel(ph).unwrap().style.layout.visibility,
            Visibility::Visible
        );
    }
}
