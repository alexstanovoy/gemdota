use std::collections::BTreeMap;

use heatel::panorama::{Layout, MAX_LAYOUT_DEPTH, MAX_PANELS, Panel as Xml};

use crate::{Error, Node, Panel, PanelId, State, Ui, UiTime};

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
        let kind = &widget.root.as_ref().ok_or(Error::NoRoot)?.kind;
        if self.kinds.contains_key(kind) {
            return Err(Error::DuplicateWidget(kind.clone()));
        }
        self.kinds.insert(kind.clone(), self.widgets.len());
        self.widgets.push(widget);
        Ok(())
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
        self.mount_scoped(document, xml, parent, ordinal, depth, initial_scope)
    }

    fn mount_scoped(
        &mut self,
        document: &Document,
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
        let mut scope = caller_scope;
        let mut template_scope = caller_scope;
        let template = if let Some(&k) = document.kinds.get(&xml.kind) {
            let own = self.css.scopes[k + 1];
            scope.include(own);
            if !document.widgets[k].styles.is_empty() {
                template_scope = own;
            }
            document.widgets[k].root.as_ref()
        } else {
            None
        };
        let attr = |key: &str| xml.attr(key).or_else(|| template.and_then(|t| t.attr(key)));
        let flag = |key: &str, default: bool| {
            attr(key).map_or(default, |v| v != "0" && !v.eq_ignore_ascii_case("false"))
        };
        let defaults = template.map_or(&[][..], |t| t.children.as_slice());
        let count = defaults.len() + xml.children.len();
        if count > MAX_PANELS - slot - 1 {
            return Err(Error::Limit("panel count"));
        }
        self.nodes.push(Node {
            end: 0,
            matched: Vec::new(),
            own_dirty: false,
            inherited_changed: false,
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
            animation: None,
            shown: false,
            children_shown: false,
            shape_key: None,
            binding: Default::default(),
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
        self.rows.push(Panel {
            id,
            parent,
            ordinal,
            state,
            scope,
            action: None,
            value: initial_value,
            map: None,
            tag: xml.kind.to_ascii_lowercase(),
            kind: xml.kind.clone(),
            name: xml
                .id
                .clone()
                .or_else(|| template.and_then(|t| t.id.clone())),
            classes,
            attributes,
            style: Default::default(),
            text: None,
            runs: Vec::new(),
            label: None,
            image: crate::Image::stock_with_size(&self.css, attr("src"), explicit_size),
            geometry: Default::default(),
        });
        if attr("text").is_some() {
            self.prepare_label(slot);
        }
        for (n, child) in defaults.iter().enumerate() {
            self.nodes[slot].children.push(self.rows.len());
            self.mount_scoped(
                document,
                child,
                Some(id),
                n as u32,
                depth + 1,
                template_scope,
            )?;
        }
        for (offset, child) in xml.children.iter().enumerate() {
            let n = defaults.len() + offset;
            self.nodes[slot].children.push(self.rows.len());
            self.mount_scoped(document, child, Some(id), n as u32, depth + 1, scope)?;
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
                    attributes: vec![heatel::panorama::Attribute {
                        name: "hittest".into(),
                        value: "false".into(),
                    }],
                    ..Default::default()
                };
                let n = self.nodes[slot].children.len();
                self.nodes[slot].children.push(self.rows.len());
                self.mount_scoped(
                    document,
                    &piece,
                    Some(id),
                    n as u32,
                    depth + 1,
                    template_scope,
                )?;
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
                    attributes: vec![heatel::panorama::Attribute {
                        name: "hittest".into(),
                        value: "false".into(),
                    }],
                    ..Default::default()
                };
                let n = self.nodes[slot].children.len();
                self.nodes[slot].children.push(self.rows.len());
                self.mount_scoped(
                    document,
                    &piece,
                    Some(id),
                    n as u32,
                    depth + 1,
                    template_scope,
                )?;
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
                    attributes: vec![heatel::panorama::Attribute {
                        name: "hittest".into(),
                        value: "false".into(),
                    }],
                    ..Default::default()
                };
                let n = self.nodes[slot].children.len();
                self.nodes[slot].children.push(self.rows.len());
                self.mount_scoped(
                    document,
                    &piece,
                    Some(id),
                    n as u32,
                    depth + 1,
                    template_scope,
                )?;
            }
        }
        self.nodes[slot].end = self.rows.len();
        Ok(())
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
