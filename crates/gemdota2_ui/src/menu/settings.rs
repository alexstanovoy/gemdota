use super::{Controls, remove};
use crate::{
    Document, Error, LayoutUnit, PanelId, PlayerText, Ratio, Stock, Target, Ui, UiText, Viewport,
    stock::{element, root},
    style::decimal,
};
use heatel::panorama::{Attribute, Panel as Xml};

/// A convar in thousandths of one unit. The accepted range and display
/// precision come from each installed slider.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Amount(i32);
impl Amount {
    pub const fn from_millis(n: i32) -> Self {
        Self(n)
    }
    pub const fn millis(self) -> i32 {
        self.0
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FieldKind {
    Check,
    Choice(Vec<(PanelId, String)>),
    Slider { min: Amount, max: Amount },
    Key,
    DropDown,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Field {
    pub panel: PanelId,
    pub name: String,
    pub kind: FieldKind,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SettingValue<'a> {
    Check(bool),
    Choice(&'a str),
    Slider(Amount),
    Key(Option<PlayerText>),
    DropDown(UiText),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SettingAction {
    Section(PanelId),
    Change(PanelId),
    Choose { field: PanelId, option: PanelId },
    Close,
    ClearSearch,
}

pub struct Settings {
    pub ui: Ui,
    fields: Vec<Field>,
    navigation: Vec<(PanelId, PanelId)>,
    active_section: Option<PanelId>,
    controls: Controls<SettingAction>,
}

fn key(p: &Xml) -> Option<&str> {
    p.attr("convar")
        .or_else(|| p.attr("bind"))
        .or_else(|| (p.id.as_deref() == Some("VSyncToggle")).then_some("VSyncToggle"))
}

fn is_interactive_widget(kind: &str) -> bool {
    matches!(
        kind,
        "ToggleButton"
            | "RadioButton"
            | "Button"
            | "TextButton"
            | "TabButton"
            | "Slider"
            | "SlottedSlider"
            | "DropDown"
            | "TextEntry"
            | "DOTASettingsCheckbox"
            | "DOTASettingsSlider"
            | "DOTASettingsEnum"
            | "DOTASettingsEnumDropDown"
            | "DOTASettingsKeyBinder"
            | "DOTASettingsKeybinderV2"
    ) || kind.starts_with("DOTASettings")
}

fn has_controls_or_subsections(node: &Xml) -> bool {
    if key(node).is_some()
        || is_interactive_widget(&node.kind)
        || node.attr("subsection").is_some()
    {
        return true;
    }
    node.children.iter().any(has_controls_or_subsections)
}

fn is_section_header(node: &Xml) -> bool {
    node.classes
        .iter()
        .any(|c| c == "SettingsSectionTitleContainer" || c == "SettingsSectionTitle")
}

fn is_divider_or_spacer(node: &Xml) -> bool {
    node.kind == "Panel"
        && node.children.is_empty()
        && node.attr("src").is_none()
        && node.attr("text").is_none()
        && (node.classes.is_empty()
            || node
                .classes
                .iter()
                .all(|c| c.contains("Divider") || c.contains("Spacer")))
}

fn prune_unwired_widgets(node: &mut Xml) {
    node.children
        .retain_mut(|child| {
            if is_interactive_widget(&child.kind) && key(child).is_none() {
                return false;
            }
            prune_unwired_widgets(child);
            true
        });
}

fn trim_orphan_dividers(children: &mut Vec<Xml>) {
    let mut cleaned: Vec<Xml> = Vec::with_capacity(children.len());
    for child in children.drain(..) {
        if is_divider_or_spacer(&child) {
            if cleaned.is_empty() || cleaned.last().is_some_and(is_divider_or_spacer) {
                continue;
            }
        }
        cleaned.push(child);
    }
    while cleaned.last().is_some_and(is_divider_or_spacer) {
        cleaned.pop();
    }
    *children = cleaned;
}

fn supported(node: &mut Xml, accept: &impl Fn(&str) -> bool, locale: &crate::Locale) -> bool {
    if let Some(name) = key(node) {
        if !accept(name) {
            return false;
        }
        // Native key titles also live in the generated bind-token namespace.
        if node.attr("bind").is_some() {
            let token = format!("#dota_settings_bind_{name}");
            if let Some(title) = node.attributes.iter_mut().find(|a| a.name == "text")
                && locale.token(&title.value).is_err()
                && locale.token(&token).is_ok()
            {
                title.value = token;
            }
        }
        return true;
    }
    // Prune every unwired interactive widget (`RadioButton`, `ToggleButton`, `SlottedSlider`,
    // `DropDown`, `Button`, etc.) instead of leaving dead Valve controls in the modal.
    if is_interactive_widget(&node.kind) {
        return false;
    }
    let mut keep_flags = Vec::with_capacity(node.children.len());
    let mut any = false;
    for child in &mut node.children {
        if is_section_header(child) {
            // Keep section title banners whenever their parent section survives, while still
            // stripping any unwired auxiliary buttons (such as ResetDefaultsButton) inside them.
            prune_unwired_widgets(child);
            keep_flags.push(true);
            continue;
        }
        let had_controls = has_controls_or_subsections(child);
        let found = supported(child, accept, locale);
        any |= found;
        keep_flags.push(found || !had_controls);
    }
    if !any {
        node.children.clear();
        return false;
    }
    let mut flags = keep_flags.into_iter();
    node.children.retain(|_| flags.next().unwrap_or(false));
    trim_orphan_dividers(&mut node.children);
    true
}

fn prepare(stock: &mut Stock<'_>, accept: impl Fn(&str) -> bool) -> Result<Document, Error> {
    let mut layout = stock.layout("PopupSettingsReborn")?;
    let button = layout
        .snippets
        .iter()
        .find(|s| s.name == "SettingsSectionNavigationButton")
        .ok_or_else(|| Error::MissingSnippet("SettingsSectionNavigationButton".into()))?
        .panel
        .clone();
    let tree = root(&mut layout)?;
    tree.classes.retain(|name| name != "Hidden");
    remove(tree, &["ReloadPageButton"]);
    let body = element(tree, "SettingsBody")?;
    body.children.retain_mut(|section| {
        section.attr("section").is_some() && supported(section, &accept, stock.locale())
    });
    // Fold Spectator Hotkeys under the Hotkeys tab so Settings presents the clean 4-tab
    // structure (Hotkeys, Options, Audio, Video) matching Dota 7.42a + original gemdota.
    if let Some(spec_idx) = body
        .children
        .iter()
        .position(|s| s.id.as_deref() == Some("SpectatorHotkeysSection"))
        && body
            .children
            .iter()
            .any(|s| s.id.as_deref() == Some("HotkeysSection"))
    {
        let mut spec = body.children.remove(spec_idx);
        spec.attributes.retain(|a| a.name != "section");
        if let Some(hotkeys) = body
            .children
            .iter_mut()
            .find(|s| s.id.as_deref() == Some("HotkeysSection"))
        {
            hotkeys.children.push(spec);
        }
    }
    // Use the stock `#dota_settings_options` title on OptionsSection so the 4 tabs read
    // HOTKEYS, OPTIONS, AUDIO, VIDEO across all installed languages.
    if stock.locale().token("#dota_settings_options").is_ok()
        && let Some(options) = body
            .children
            .iter_mut()
            .find(|s| s.id.as_deref() == Some("OptionsSection"))
    {
        if let Some(attr) = options.attributes.iter_mut().find(|a| a.name == "section") {
            attr.value = "#dota_settings_options".into();
        }
        fn set_section_title(node: &mut Xml, token: &str) {
            if node.classes.iter().any(|c| c == "SettingsSectionTitle")
                && let Some(a) = node.attributes.iter_mut().find(|a| a.name == "text")
            {
                a.value = token.into();
            }
            for child in &mut node.children {
                set_section_title(child, token);
            }
        }
        set_section_title(options, "#dota_settings_options");
    }
    // Canonical 4-tab order: Hotkeys, Options, Audio, Video.
    body.children.sort_by_key(|s| match s.id.as_deref() {
        Some("HotkeysSection") => 0u8,
        Some("OptionsSection") => 1,
        Some("AudioSection") => 2,
        Some("GraphicsSection") => 3,
        _ => 4,
    });
    let mut tabs = Vec::new();
    for (n, section) in body.children.iter().enumerate() {
        let mut tab = button.clone();
        tab.id = Some(format!("Section{n}"));
        if let Some(path) = section.attr("icon") {
            element(&mut tab, "SectionIcon")?
                .attributes
                .push(Attribute {
                    name: "src".into(),
                    value: path.into(),
                });
        }
        tabs.push(tab);
    }
    element(tree, "SettingsNavigationButtonsContainer")?.children = tabs;
    let mut doc = Document::from(layout);
    doc.register(stock.layout("DOTASettingsSlider")?)?;
    doc.register(stock.layout("DOTASettingsEnum")?)?;
    doc.register(stock.layout("DOTASettingsKeyBinder")?)?;
    Ok(doc)
}

impl Settings {
    /// The host supplies the set of supported convars and key actions.
    pub fn mount(mut stock: Stock<'_>, accept: impl Fn(&str) -> bool) -> Result<Self, Error> {
        let doc = prepare(&mut stock, accept)?;
        let mut ui = stock.mount(doc)?;
        let mut controls = Controls::new();
        let mut navigation = Vec::new();
        let body = ui.named("SettingsBody")?;
        let sections = ui
            .descendants(body)?
            .iter()
            .filter(|p| p.parent == Some(body))
            .map(|p| p.id)
            .collect::<Vec<_>>();
        for (n, panel) in sections.into_iter().enumerate() {
            let label = ui.token(
                ui.panel(panel)?
                    .attr("section")
                    .ok_or(Error::InvalidBinding("section without title"))?,
            )?;
            let tab = ui.named(&format!("Section{n}"))?;
            let button = ui.resolve(tab, "SectionButton")?;
            ui.string(tab, "section_name", UiText::Token(label))?;
            controls.bind(&mut ui, button, SettingAction::Section(panel), 0)?;
            navigation.push((panel, button));
        }
        let mut fields = Vec::new();
        for p in ui.descendants(body)? {
            let Some(key) = p
                .attr("convar")
                .or_else(|| p.attr("bind"))
                .or_else(|| (p.name.as_deref() == Some("VSyncToggle")).then_some("VSyncToggle"))
            else {
                continue;
            };
            let kind = match p.kind.as_str() {
                "DOTASettingsCheckbox" | "ToggleButton" => FieldKind::Check,
                "DOTASettingsKeyBinder" => FieldKind::Key,
                "DOTASettingsEnumDropDown" => FieldKind::DropDown,
                "DOTASettingsEnum" => FieldKind::Choice(
                    ui.descendants(p.id)?
                        .iter()
                        .filter_map(|c| c.attr("value").map(|v| (c.id, v.to_owned())))
                        .collect(),
                ),
                "DOTASettingsSlider" => {
                    let number = |key| {
                        p.attr(key)
                            .and_then(|s| decimal(s, 1000, 1))
                            .map(Amount)
                            .ok_or(Error::InvalidBinding("missing slider bounds"))
                    };
                    FieldKind::Slider {
                        min: number("min")?,
                        max: number("max")?,
                    }
                }
                _ => continue,
            };
            fields.push(Field {
                panel: p.id,
                kind,
                name: key.to_owned(),
            });
        }
        for field in &fields {
            controls.bind(&mut ui, field.panel, SettingAction::Change(field.panel), 0)?;
            if let FieldKind::Choice(values) = &field.kind {
                for &(option, _) in values {
                    controls.bind(
                        &mut ui,
                        option,
                        SettingAction::Choose {
                            field: field.panel,
                            option,
                        },
                        0,
                    )?;
                }
            }
            let title = match field.kind {
                FieldKind::Slider { .. } => "Title",
                FieldKind::Choice(_) | FieldKind::Key => "title",
                _ => continue,
            };
            if let Some(text) = ui
                .panel(field.panel)?
                .attr("text")
                .filter(|s| s.starts_with('#'))
                && let Ok(key) = ui.token(text)
            {
                ui.set_token(ui.resolve(field.panel, title)?, Some(key))?;
            }
        }
        for (name, action) in [
            ("CloseButton", SettingAction::Close),
            (
                "SettingsNavigationSearchClearButton",
                SettingAction::ClearSearch,
            ),
        ] {
            let id = ui.named(name)?;
            controls.bind(&mut ui, id, action, 0)?;
        }
        let mut result = Self {
            ui,
            fields,
            navigation,
            active_section: None,
            controls,
        };
        if let Some(&(section, _)) = result.navigation.first() {
            result.select(section)?;
        }
        result.ui.flush();
        Ok(result)
    }

    pub fn resize(&mut self, viewport: Viewport) {
        self.ui.resize(viewport);
    }

    pub fn fields(&self) -> &[Field] {
        &self.fields
    }

    pub fn field_by_name(&self, name: &str) -> Option<&Field> {
        self.fields.iter().find(|f| f.name == name)
    }

    pub fn sections(&self) -> &[(PanelId, PanelId)] {
        &self.navigation
    }

    pub fn section_by_name(&self, id_name: &str) -> Option<PanelId> {
        self.navigation.iter().find_map(|&(section, _)| {
            self.ui
                .panel(section)
                .ok()
                .and_then(|p| (p.name.as_deref() == Some(id_name)).then_some(section))
        })
    }

    pub fn active_section(&self) -> Option<PanelId> {
        self.active_section
    }

    pub fn action(&self, target: Target) -> Option<SettingAction> {
        self.controls.resolve(&self.ui, target)
    }

    /// Highlight one `DOTASettingsKeyBinder` while waiting for the next key press.
    pub fn set_listening(&mut self, field: Option<PanelId>) -> Result<(), Error> {
        for f in &self.fields {
            if f.kind == FieldKind::Key {
                self.ui.set_selected(f.panel, Some(f.panel) == field)?;
            }
        }
        Ok(())
    }

    /// Map a layout-space pointer position inside a `DOTASettingsSlider` track to a clamped `Amount`.
    pub fn slider_value_at(&self, field: PanelId, point: [LayoutUnit; 2]) -> Option<Amount> {
        let entry = self.fields.iter().find(|f| f.panel == field)?;
        let FieldKind::Slider { min, max } = entry.kind else {
            return None;
        };
        if max <= min {
            return None;
        }
        let slider = self.ui.resolve(field, "Slider").ok()?;
        let bounds = self.ui.panel(slider).ok()?.geometry.bounds();
        let width = bounds.size[0].raw();
        if width <= 0 {
            return None;
        }
        let rel = (point[0].raw() - bounds.origin[0].raw()).clamp(0, width);
        let span = i64::from(max.millis()) - i64::from(min.millis());
        let val = i64::from(min.millis())
            + (span * i64::from(rel) + i64::from(width) / 2) / i64::from(width);
        Some(Amount::from_millis(
            val.clamp(i64::from(min.millis()), i64::from(max.millis())) as i32,
        ))
    }

    pub fn select(&mut self, section: PanelId) -> Result<(), Error> {
        if !self.navigation.iter().any(|(p, _)| *p == section) {
            return Err(Error::InvalidBinding("unknown settings section"));
        }
        for &(id, button) in &self.navigation {
            self.ui.set_selected(button, id == section)?;
            self.ui.toggle(id, "ActiveSection", id == section)?;
        }
        self.active_section = Some(section);
        let body = self.ui.named("SettingsBody")?;
        let y = self.ui.panel(section)?.geometry.rect.origin[1]
            - self.ui.panel(body)?.geometry.content_box.origin[1]
            + self.ui.panel(body)?.geometry.scroll[1];
        self.ui.set_scroll(body, [crate::LayoutUnit::ZERO, y])
    }

    pub fn set(&mut self, id: PanelId, value: SettingValue<'_>) -> Result<(), Error> {
        let field = self
            .fields
            .iter()
            .find(|f| f.panel == id)
            .ok_or(Error::InvalidBinding("unknown settings control"))?;
        let ui = &mut self.ui;
        match (&field.kind, value) {
            (FieldKind::Check, SettingValue::Check(v)) => ui.set_selected(id, v),
            (FieldKind::Choice(values), SettingValue::Choice(choice))
                if values.iter().any(|(_, v)| v == choice) =>
            {
                for (option, v) in values {
                    ui.set_selected(*option, v == choice)?;
                }
                Ok(())
            }
            (FieldKind::Key, SettingValue::Key(k)) => {
                ui.native_text(ui.resolve(id, "value")?, k.map(UiText::Player))
            }
            (FieldKind::DropDown, SettingValue::DropDown(key)) => ui.native_text(id, Some(key)),
            (FieldKind::Slider { min, max }, SettingValue::Slider(v))
                if *min <= v && v <= *max && max > min =>
            {
                let fraction = Ratio::fraction(v.0.abs_diff(min.0), max.0.abs_diff(min.0));
                ui.set_progress(ui.resolve(id, "Slider")?, fraction)?;
                let row = ui.panel(id)?;
                let value = if row.attr("percentage") == Some("true") {
                    let denom = row
                        .attr("value100percent")
                        .and_then(|s| decimal(s, 1000, 1))
                        .filter(|&v| v > 0)
                        .unwrap_or(1000);
                    UiText::Percentage(crate::geometry::div_round(
                        i64::from(v.0) * 100,
                        i64::from(denom),
                    ))
                } else {
                    UiText::Fixed {
                        millis: v.0,
                        precision: row
                            .attr("displayprecision")
                            .and_then(|s| s.parse().ok())
                            .unwrap_or(0),
                    }
                };
                ui.native_text(ui.resolve(id, "Value")?, Some(value))
            }
            _ => Err(Error::InvalidBinding(
                "value outside the installed setting's domain",
            )),
        }
    }
}
