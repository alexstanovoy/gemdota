use super::{Controls, remove};
use crate::{
    Document, Error, LayoutUnit, PanelId, PlayerText, Ratio, Stock, Target, Ui, UiText, Viewport,
    stock::{element, root},
    style::decimal,
};
use heatel::panorama::{Attribute, Panel as Xml, StyleInclude};
use std::collections::{BTreeMap, BTreeSet};

const SETTINGS_CSS: &str = include_str!("../../assets/menu/settings.css");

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
pub enum ResetScope {
    Hotkeys,
    Video,
    Audio,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SettingAction {
    Section(PanelId),
    SubSection {
        section: PanelId,
        target: PanelId,
        button: PanelId,
    },
    Change(PanelId),
    Choose {
        field: PanelId,
        option: PanelId,
    },
    ClearKey(PanelId),
    ResetDefaults(ResetScope),
    ApplyResolution,
    Close,
    ClearSearch,
}

struct SubNavEntry {
    target: PanelId,
    wrapper: PanelId,
    button: PanelId,
    label_text: String,
}

struct SectionNavEntry {
    section: PanelId,
    wrapper: PanelId,
    button: PanelId,
    sub_container: PanelId,
    sub_entries: Vec<SubNavEntry>,
}

pub struct Settings {
    pub ui: Ui,
    fields: Vec<Field>,
    navigation: Vec<(PanelId, PanelId)>,
    nav_tree: Vec<SectionNavEntry>,
    reset_buttons: Vec<(ResetScope, PanelId)>,
    active_section: Option<PanelId>,
    active_subsection: Option<PanelId>,
    controls: Controls<SettingAction>,
    search_query: String,
    /// What is kept out of sight, as nothing in it would do anything.
    idle: BTreeSet<PanelId>,
    hover_classes: Vec<HoverClass>,
}

const ABILITY_BAR_SLOTS: [(&str, &str); 6] = [
    ("AbilityPrimary1", "1"),
    ("AbilityPrimary2", "2"),
    ("AbilityPrimary3", "3"),
    ("AbilitySecondary1", "4"),
    ("AbilitySecondary2", "5"),
    (
        "AbilityUltimate",
        "#dota_settings_ability_ultimate_hotkey_label",
    ),
];

const INVENTORY_BAR_SLOTS: [&str; 8] = [
    "Inventory1",
    "Inventory2",
    "Inventory3",
    "Inventory4",
    "Inventory5",
    "Inventory6",
    "InventoryNeutral",
    "InventoryTP",
];

const DEFAULT_CHAT_WHEEL_TOKENS: [&str; 8] = [
    "#dota_chatwheel_label_Okay",
    "#dota_chatwheel_label_WellPlayed",
    "#dota_chatwheel_label_Care",
    "#dota_chatwheel_label_GetBack",
    "#dota_chatwheel_label_NeedWards",
    "#dota_chatwheel_label_Stun",
    "#dota_chatwheel_label_Help",
    "#dota_chatwheel_label_Push",
];

fn explicit_key(p: &Xml) -> Option<&str> {
    p.attr("convar")
        .or_else(|| p.attr("bind"))
        .or_else(|| (p.id.as_deref() == Some("VSyncToggle")).then_some("VSyncToggle"))
}

fn humanize_identifier(name: &str) -> String {
    let mut out = String::with_capacity(name.len() + 8);
    let mut prev_lower = false;
    let mut prev_alpha = false;
    for ch in name.chars() {
        if ch == '_' {
            if !out.ends_with(' ') && !out.is_empty() {
                out.push(' ');
            }
            prev_lower = false;
            prev_alpha = false;
            continue;
        }
        if ((ch.is_ascii_uppercase() && prev_lower) || (ch.is_ascii_digit() && prev_alpha))
            && !out.ends_with(' ')
            && !out.is_empty()
        {
            out.push(' ');
        }
        out.push(ch);
        prev_lower = ch.is_ascii_lowercase();
        prev_alpha = ch.is_ascii_alphabetic();
    }
    out
}

fn set_attr(node: &mut Xml, name: &str, value: impl Into<String>) {
    let val = value.into();
    if let Some(a) = node.attributes.iter_mut().find(|a| a.name == name) {
        a.value = val;
    } else {
        node.attributes.push(Attribute {
            name: name.into(),
            value: val,
        });
    }
}

fn label_option(id: &str, text: &str, value: &str) -> Xml {
    Xml {
        kind: "Label".into(),
        id: Some(id.into()),
        attributes: vec![
            Attribute {
                name: "text".into(),
                value: text.into(),
            },
            Attribute {
                name: "value".into(),
                value: value.into(),
            },
        ],
        ..Default::default()
    }
}

fn populate_empty_dropdowns(node: &mut Xml) {
    if matches!(node.kind.as_str(), "DropDown" | "DOTASettingsEnumDropDown")
        && node.children.is_empty()
    {
        match node.id.as_deref() {
            Some("DisplayDropDown") => {
                node.children
                    .push(label_option("display_primary", "Primary Display", "0"));
            }
            Some("ResolutionDropDown") => {
                node.children
                    .push(label_option("res_1280x720", "1280 x 720", "1280x720"));
                node.children
                    .push(label_option("res_1920x1080", "1920 x 1080", "1920x1080"));
                node.children
                    .push(label_option("res_2560x1440", "2560 x 1440", "2560x1440"));
                node.children
                    .push(label_option("res_3840x2160", "3840 x 2160", "3840x2160"));
            }
            Some("RenderSystemDropDown") => {
                node.children
                    .push(label_option("api_vulkan", "Vulkan", "vulkan"));
                node.children
                    .push(label_option("api_webgpu", "WebGPU", "webgpu"));
                node.children
                    .push(label_option("api_dx12", "Direct3D 12", "dx12"));
                node.children
                    .push(label_option("api_metal", "Metal", "metal"));
            }
            Some("SoundDeviceDropDown") => {
                node.children.push(label_option(
                    "sound_default",
                    "#dota_settings_defaultaudio",
                    "default",
                ));
            }
            Some("VoiceDeviceDropDown") => {
                node.children.push(label_option(
                    "voice_default",
                    "#dota_settings_defaultaudio",
                    "default",
                ));
            }
            Some("UILanguage") => {
                node.children
                    .push(label_option("ui_lang_en", "English", "english"));
            }
            Some("AudioLanguage") => {
                node.children
                    .push(label_option("audio_lang_en", "English", "english"));
            }
            _ => {}
        }
    }
    for child in &mut node.children {
        populate_empty_dropdowns(child);
    }
}

/// Remove strictly Valve-online buttons (`DOTAShowSteamTextFilterSettings`), filter out only
/// explicitly capability-denied keys (e.g. `VSyncToggle` on Web), and ensure every
/// `DOTASettingsKeyBinder` has a valid title token or human-readable fallback.
fn prepare_controls(node: &mut Xml, accept: &impl Fn(&str) -> bool, locale: &crate::Locale) {
    node.children.retain_mut(|child| {
        if child
            .attr("onactivate")
            .is_some_and(|a| a.contains("DOTAShowSteamTextFilterSettings"))
        {
            return false;
        }
        if let Some(k) = explicit_key(child)
            && !accept(k)
        {
            return false;
        }
        if child.kind == "DOTASettingsKeyBinder"
            && let Some(bind) = child.attr("bind").map(str::to_owned)
        {
            // The game goes by the key that is bound, and takes the text of the layout without a name
            // for that alone.
            let of_key = format!("#dota_settings_bind_{bind}");
            let is_named = match child.attr("text") {
                None | Some("") => false,
                Some(text) if text.starts_with('#') => locale.token(text).is_ok(),
                Some(_) => true,
            };
            if locale.token(&of_key).is_ok() {
                set_attr(child, "text", of_key);
            } else if !is_named {
                set_attr(child, "text", humanize_identifier(&bind));
            }
        }
        prepare_controls(child, accept, locale);
        true
    });
}

fn collect_subsections(node: &Xml, out: &mut Vec<String>) {
    for child in &node.children {
        if let Some(sub) = child.attr("subsection")
            && child.attr("exclude_navigation") != Some("true")
        {
            out.push(sub.to_owned());
        }
    }
}

fn own_style() -> StyleInclude {
    StyleInclude {
        path: "s2r://panorama/styles/gemdota/settings.css".into(),
    }
}

fn prepare_ability_bar_layout(stock: &mut Stock<'_>) -> Result<heatel::panorama::Layout, Error> {
    let mut layout = stock.layout("DOTAAbilityBarSettings")?;
    layout.styles.push(own_style());
    let slot_snippet = layout
        .snippets
        .iter()
        .find(|s| s.name == "AbilityHotkeyBind")
        .map(|s| s.panel.clone());
    let tree = root(&mut layout)?;
    if let Some(snippet) = slot_snippet
        && let Ok(container) = element(tree, "AbilitiesContainer")
    {
        container.children.clear();
        for &(bind_name, _) in &ABILITY_BAR_SLOTS {
            let mut slot = snippet.clone();
            slot.id = Some(bind_name.into());
            if !slot.classes.iter().any(|c| c == "HasAbility") {
                slot.classes.push("HasAbility".into());
            }
            if !slot.classes.iter().any(|c| c == "ShowDefaultText") {
                slot.classes.push("ShowDefaultText".into());
            }
            set_attr(&mut slot, "bind", bind_name);
            container.children.push(slot);
        }
    }
    for inv_id in INVENTORY_BAR_SLOTS {
        if let Ok(inv) = element(tree, inv_id) {
            set_attr(inv, "bind", inv_id);
        }
    }
    // The mark of the game burns there in a film of a kind that nothing here can read. Its picture
    // stands for it, over the light that comes through.
    if let Ok(film) = element(tree, "PortraitMovie") {
        let mark = Xml {
            kind: "Image".into(),
            id: Some("PortraitMark".into()),
            attributes: vec![Attribute {
                name: "src".into(),
                value: "panorama/images/logos/dota_logo_psd.vtex".into(),
            }],
            ..Xml::default()
        };
        *film = Xml {
            kind: "Panel".into(),
            id: Some("PortraitGlow".into()),
            children: vec![mark],
            ..Xml::default()
        };
    }
    Ok(layout)
}

fn prepare_chat_wheel_layout(stock: &mut Stock<'_>) -> Result<heatel::panorama::Layout, Error> {
    let mut layout = stock.layout("DOTAChatWheelSettings")?;
    let tree = root(&mut layout)?;
    // Emoticons tab displays a Valve Dota Plus upsell icon.
    remove(tree, &["EmoticonSectionButton"]);
    Ok(layout)
}

fn prepare(stock: &mut Stock<'_>, accept: impl Fn(&str) -> bool) -> Result<Document, Error> {
    let mut layout = stock.layout("PopupSettingsReborn")?;
    let section_btn = layout
        .snippets
        .iter()
        .find(|s| s.name == "SettingsSectionNavigationButton")
        .ok_or_else(|| Error::MissingSnippet("SettingsSectionNavigationButton".into()))?
        .panel
        .clone();
    let sub_container_tpl = layout
        .snippets
        .iter()
        .find(|s| s.name == "SettingsSubSectionNavigationContainer")
        .ok_or_else(|| Error::MissingSnippet("SettingsSubSectionNavigationContainer".into()))?
        .panel
        .clone();
    let sub_btn_tpl = layout
        .snippets
        .iter()
        .find(|s| s.name == "SettingsSubSectionNavigationButton")
        .ok_or_else(|| Error::MissingSnippet("SettingsSubSectionNavigationButton".into()))?
        .panel
        .clone();
    let tree = root(&mut layout)?;
    tree.classes.retain(|name| name != "Hidden");
    // Remove only strictly nonexistent Valve online/account/debug chrome.
    remove(
        tree,
        &[
            "ReloadPageButton",
            "NewSection",
            "LabsSection",
            "AccountSection",
        ],
    );
    let body = element(tree, "SettingsBody")?;
    body.children.retain(|section| {
        section.attr("section").is_some() && section.attr("exclude_navigation") != Some("true")
    });
    for section in &mut body.children {
        prepare_controls(section, &accept, stock.locale());
        populate_empty_dropdowns(section);
    }
    let mut nav_items = Vec::new();
    for (n, section) in body.children.iter().enumerate() {
        let mut tab = section_btn.clone();
        tab.id = Some(format!("Section{n}"));
        if let Some(path) = section.attr("icon") {
            element(&mut tab, "SectionIcon")?
                .attributes
                .push(Attribute {
                    name: "src".into(),
                    value: path.into(),
                });
        }
        nav_items.push(tab);

        let mut subsections = Vec::new();
        collect_subsections(section, &mut subsections);
        let mut sub_box = sub_container_tpl.clone();
        sub_box.id = Some(format!("SubSectionList{n}"));
        for (m, _) in subsections.iter().enumerate() {
            let mut sub_btn = sub_btn_tpl.clone();
            sub_btn.id = Some(format!("SubSection{n}_{m}"));
            sub_box.children.push(sub_btn);
        }
        nav_items.push(sub_box);
    }
    element(tree, "SettingsNavigationButtonsContainer")?.children = nav_items;
    layout.styles.push(own_style());
    let mut doc = if stock.has_asset("panorama/styles/popups/popup_manager.vcss_c") {
        let mut host_styles = vec![StyleInclude {
            path: "s2r://panorama/styles/popups/popup_manager.css".into(),
        }];
        host_styles.append(&mut layout.styles);
        let host = heatel::panorama::Layout {
            styles: host_styles,
            scripts: Vec::new(),
            snippets: Vec::new(),
            root: Some(Xml {
                kind: "PopupManager".into(),
                id: Some("SettingsPopupHost".into()),
                children: vec![
                    Xml {
                        kind: "Panel".into(),
                        id: Some("BlurBackground".into()),
                        attributes: vec![Attribute {
                            name: "hittest".into(),
                            value: "false".into(),
                        }],
                        ..Xml::default()
                    },
                    Xml {
                        kind: "PopupSettingsReborn".into(),
                        id: Some("PopupSettingsReborn".into()),
                        ..Xml::default()
                    },
                ],
                ..Xml::default()
            }),
        };
        let mut d = Document::from(host);
        d.register(layout)?;
        d
    } else {
        Document::from(layout)
    };
    doc.register(stock.layout("DOTASettingsSlider")?)?;
    doc.register(stock.layout("DOTASettingsEnum")?)?;
    doc.register(stock.layout("DOTASettingsKeyBinder")?)?;
    if let Ok(kv2) = stock.layout("DOTASettingsKeybinderV2") {
        doc.register(kv2)?;
    }
    if let Ok(ability_bar) = prepare_ability_bar_layout(stock) {
        doc.register(ability_bar)?;
    }
    if let Ok(chat_wheel) = prepare_chat_wheel_layout(stock) {
        doc.register(chat_wheel)?;
    }
    if let Ok(chat_msg) = stock.layout("DOTAChatWheelMessage") {
        doc.register(chat_msg)?;
    }
    if let Ok(ping_wheel) = stock.layout("DOTAPingWheelSettings") {
        doc.register(ping_wheel)?;
    }
    Ok(doc)
}

fn format_slider_text(row: &crate::Panel, min: Amount, max: Amount, v: Amount) -> UiText {
    if row.attr("percentage") == Some("true") {
        if let Some(denom) = row
            .attr("value100percent")
            .and_then(|s| decimal(s, 1000, 1))
            .filter(|&d| d > 0)
        {
            return UiText::Percentage(crate::geometry::div_round(
                i64::from(v.0) * 100,
                i64::from(denom),
            ));
        }
        if let Some(min_pct) = row
            .attr("mindisplaypercentage")
            .and_then(|s| s.parse::<i32>().ok())
        {
            let span = (i64::from(max.0) - i64::from(min.0)).max(1);
            let pct = min_pct.saturating_add(crate::geometry::div_round(
                (i64::from(v.0) - i64::from(min.0)) * 100,
                span,
            ));
            return UiText::Percentage(pct);
        }
        if min.0 < 0 || max.0 > 1000 {
            let span = (i64::from(max.0) - i64::from(min.0)).max(1);
            let pct = crate::geometry::div_round((i64::from(v.0) - i64::from(min.0)) * 100, span);
            return UiText::Percentage(pct);
        }
        UiText::Percentage(crate::geometry::div_round(i64::from(v.0) * 100, 1000))
    } else {
        UiText::Fixed {
            millis: v.0,
            precision: row
                .attr("displayprecision")
                .and_then(|s| s.parse().ok())
                .unwrap_or(0),
        }
    }
}

fn resolve_token_or_player(ui: &Ui, raw: &str) -> Option<UiText> {
    if raw.starts_with('#')
        && let Ok(tok) = ui.token(raw)
    {
        return Some(UiText::Token(tok));
    }
    PlayerText::new(raw.trim_start_matches('#'))
        .ok()
        .map(UiText::Player)
}

fn set_optional_var(result: Result<(), Error>) -> Result<(), Error> {
    match result {
        Ok(()) | Err(Error::MissingVariable(_)) => Ok(()),
        Err(err) => Err(err),
    }
}

fn set_optional_class(result: Result<(), Error>) -> Result<(), Error> {
    match result {
        Ok(()) | Err(Error::UnknownClass(_)) => Ok(()),
        Err(err) => Err(err),
    }
}

fn bind_stock_placeholders(ui: &mut Ui) -> Result<(), Error> {
    // Collapse KeybinderV2 modal overlay until activated.
    if let Ok(kv2) = ui.named("DOTASettingsKeybinderV2") {
        ui.set_visible(kv2, false)?;
        set_optional_var(ui.string(
            kv2,
            "keybind_label",
            UiText::Player(PlayerText::new("").expect("empty player text")),
        ))?;
        set_optional_var(ui.string(
            kv2,
            "key_pressed",
            UiText::Player(PlayerText::new("").expect("empty player text")),
        ))?;
    }
    // Bind AbilityBarSettings slot labels and default hero selector text.
    if let Ok(ability_bar) = ui.named("AbilityBarSettings") {
        let hero_text = resolve_token_or_player(ui, "#dota_settings_abilitybar_default")
            .unwrap_or_else(|| UiText::Player(PlayerText::new("Default").expect("valid label")));
        set_optional_var(ui.string(ability_bar, "selected_hero", hero_text))?;
        for &(bind_name, symbol) in &ABILITY_BAR_SLOTS {
            if let Ok(slot_id) = ui.resolve(ability_bar, bind_name) {
                let symbol = resolve_token_or_player(ui, symbol).expect("valid symbol");
                set_optional_var(ui.string(slot_id, "ability_text", symbol))?;
                set_optional_var(ui.string(
                    slot_id,
                    "key",
                    UiText::Player(PlayerText::new("").expect("empty key")),
                ))?;
            }
        }
        for inv_id in INVENTORY_BAR_SLOTS {
            if let Ok(slot_id) = ui.resolve(ability_bar, inv_id) {
                set_optional_var(ui.string(
                    slot_id,
                    "key",
                    UiText::Player(PlayerText::new("").expect("empty key")),
                ))?;
            }
        }
    }
    // Bind HealthbarsPreview ally name so `{s:name}` never renders blank.
    if let Ok(preview) = ui.named("HealthbarsPreview") {
        let ally_name = resolve_token_or_player(ui, "#DOTA_ChatTarget_GameAllies")
            .unwrap_or_else(|| UiText::Player(PlayerText::new("Allies").expect("valid ally name")));
        set_optional_var(ui.string(preview, "name", ally_name))?;
    }
    // Bind ChatWheelSettings1 / ChatWheelSettings2 names and default wheel slot labels.
    for (id_name, title_tok) in [
        ("ChatWheelSettings1", "#dota_settings_chatwheel1"),
        ("ChatWheelSettings2", "#dota_settings_chatwheel2"),
    ] {
        if let Ok(wheel) = ui.named(id_name) {
            if let Some(title) = resolve_token_or_player(ui, title_tok) {
                set_optional_var(ui.string(wheel, "chat_wheel_name", title))?;
            }
            for (slot_idx, phrase_tok) in DEFAULT_CHAT_WHEEL_TOKENS.iter().enumerate() {
                if let Ok(btn) = ui.resolve(wheel, &format!("ChatWheelButton{slot_idx}")) {
                    set_optional_var(ui.string(
                        btn,
                        "chat_wheel_all_prefix",
                        UiText::Player(PlayerText::new("").expect("empty prefix")),
                    ))?;
                    if let Some(label) = resolve_token_or_player(ui, phrase_tok) {
                        set_optional_var(ui.string(btn, "chat_wheel_label", label))?;
                    }
                }
            }
        }
    }
    // Bind NoSearchResultsText variable `{s:no_result}`.
    if let Ok(no_res) = ui.named("NoSearchResultsContainer") {
        let text =
            resolve_token_or_player(ui, "#dota_settings_no_search_results").unwrap_or_else(|| {
                UiText::Player(PlayerText::new("No settings found").expect("valid label"))
            });
        set_optional_var(ui.string(no_res, "no_result", text))?;
    }
    Ok(())
}

/// What a panel is to its neighbours in a column of settings.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Part {
    /// The name of all settings down to the next heading or line.
    Heading,
    /// The name of the one group of choices below it.
    Title,
    Line,
    Gap,
    Idle,
    Shown,
}

impl Part {
    fn of(row: &crate::Panel, rows: &[crate::Panel], is_idle: bool, has_settings: bool) -> Self {
        let has_class = |row: &crate::Panel, start: &str| {
            row.classes.iter().any(|class| class.starts_with(start))
        };
        let mut inside = rows
            .iter()
            .filter(|inner| inner.parent == Some(row.id))
            .peekable();
        if is_idle {
            Self::Idle
        } else if has_settings {
            Self::Shown
        } else if has_class(row, "HorizontalRadioGroupTitle") {
            Self::Title
        } else if has_class(row, "SettingsSectionDivider") {
            Self::Line
        } else if row.kind == "Panel" && row.name.is_none() && inside.peek().is_none() {
            Self::Gap
        } else if std::iter::once(row)
            .chain(inside)
            .any(|row| has_class(row, "SettingsSectionSubSubtitle"))
        {
            Self::Heading
        } else {
            Self::Shown
        }
    }
}

/// What has nothing left to stand by in a column, top to bottom, that lost its idle settings:
/// headings over nothing, lines with nothing on one side, and the gaps below what is gone.
fn left_over(parts: &[(PanelId, Part)]) -> Vec<PanelId> {
    let mut gone = Vec::new();
    let is_named = |at: usize, part: Part| {
        let mut below = parts[at + 1..].iter().map(|&(_, part)| part);
        let ends = [Part::Heading, Part::Line];
        match part {
            Part::Title => below.find(|&part| part != Part::Gap) != Some(Part::Idle),
            _ => {
                let mut named = below.take_while(|part| !ends.contains(part)).peekable();
                named.peek().is_none() || named.any(|part| part == Part::Shown)
            }
        }
    };
    let is_shown = |&(_, part): &(PanelId, Part)| part == Part::Shown;
    let mut is_above = false;
    let mut is_last_gone = false;
    for (at, &(id, part)) in parts.iter().enumerate() {
        let is_gone = match part {
            Part::Heading | Part::Title => !is_named(at, part),
            Part::Line => !is_above || !parts[at + 1..].iter().any(is_shown),
            Part::Gap => is_last_gone,
            Part::Idle => true,
            Part::Shown => false,
        };
        if is_gone && part != Part::Idle {
            gone.push(id);
        }
        is_above = (is_above && (part != Part::Line || is_gone)) || part == Part::Shown;
        is_last_gone = is_gone;
    }
    gone
}

/// A class that a panel has, or has not, for as long as the pointer is over another.
#[derive(Clone, Debug)]
struct HoverClass {
    over: PanelId,
    panel: PanelId,
    class: String,
    is_added: bool,
}

/// What the layout does as the pointer comes: `AddStyle( panel, class ); RemoveStyle( panel, class )`.
fn hover_classes(ui: &Ui) -> Result<Vec<HoverClass>, Error> {
    let mut found = Vec::new();
    for row in ui.descendants(ui.root())? {
        let Some(steps) = row.attr("onmouseover") else {
            continue;
        };
        for step in steps.split(';').map(str::trim) {
            let (is_added, step) = match (
                step.strip_prefix("AddStyle("),
                step.strip_prefix("RemoveStyle("),
            ) {
                (Some(step), _) => (true, step),
                (_, Some(step)) => (false, step),
                _ => continue,
            };
            let names = step
                .strip_suffix(')')
                .and_then(|names| names.split_once(','));
            let Some((name, class)) = names.map(|(name, class)| (name.trim(), class.trim())) else {
                return Err(Error::InvalidBinding(
                    "a class for the pointer without a panel",
                ));
            };
            let panel = ui.named(name)?;
            let (over, class) = (row.id, class.to_owned());
            found.push(HoverClass {
                over,
                panel,
                class,
                is_added,
            });
        }
    }
    Ok(found)
}

impl Settings {
    /// Shows what the window has for the place of the pointer.
    pub fn follow_pointer(&mut self) -> Result<(), Error> {
        for HoverClass {
            over,
            panel,
            class,
            is_added,
        } in &self.hover_classes
        {
            let is_over = self.ui.panel(*over)?.state.hovered;
            self.ui.toggle(*panel, class, is_over == *is_added)?;
        }
        Ok(())
    }

    /// Show only the settings that `has_effect` knows by their names, and what is around them. Of the
    /// choices of a setting, `idle_choices` are left out: its name and the value of each.
    pub fn show_only(
        &mut self,
        has_effect: impl Fn(&str) -> bool,
        idle_choices: &[(&str, &str)],
    ) -> Result<(), Error> {
        let works: BTreeMap<PanelId, bool> = self
            .fields
            .iter()
            .map(|field| (field.panel, has_effect(&field.name)))
            .collect();
        let is_idle = |field: &Field, value: &str| {
            idle_choices.contains(&(field.name.as_str(), value)) || !works[&field.panel]
        };
        let mut idle = BTreeSet::new();
        for field in &self.fields {
            match &field.kind {
                FieldKind::Choice(choices) => {
                    let choices = choices.iter().filter(|(_, value)| is_idle(field, value));
                    idle.extend(choices.map(|&(panel, _)| panel));
                }
                FieldKind::DropDown => {
                    for &option in self.ui.dropdown_options(field.panel)? {
                        let row = self.ui.panel(option)?;
                        let value = row.attr("value").or(row.name.as_deref());
                        if value.is_some_and(|value| is_idle(field, value)) {
                            idle.insert(option);
                        }
                    }
                }
                _ => {}
            }
        }
        for entry in &self.nav_tree {
            let mut is_section_used = false;
            for sub in &entry.sub_entries {
                let is_used = self.gather_idle(sub.target, &works, &has_effect, &mut idle)?;
                is_section_used |= is_used;
                if !is_used {
                    idle.extend([sub.target, sub.wrapper]);
                }
            }
            if !is_section_used {
                idle.extend([entry.section, entry.wrapper, entry.sub_container]);
            }
        }
        for &panel in &idle {
            self.ui.set_visible(panel, false)?;
        }
        self.idle = idle;
        let first = self
            .nav_tree
            .iter()
            .find(|entry| !self.idle.contains(&entry.section));
        if let Some(section) = first.map(|entry| entry.section) {
            self.select(section)?;
        }
        Ok(())
    }

    /// Finds the outermost panels of a subsection in which nothing works, and says whether anything
    /// in it does.
    fn gather_idle(
        &self,
        subsection: PanelId,
        works: &BTreeMap<PanelId, bool>,
        has_effect: &impl Fn(&str) -> bool,
        idle: &mut BTreeSet<PanelId>,
    ) -> Result<bool, Error> {
        let rows = self.ui.descendants(subsection)?;
        // For each panel, how many settings are in it and how many of them work.
        let mut counts: BTreeMap<PanelId, [usize; 2]> = BTreeMap::new();
        let parents: BTreeMap<_, _> = rows.iter().map(|row| (row.id, row.parent)).collect();
        let is_of_field = |mut id: PanelId| {
            while let Some(Some(parent)) = parents.get(&id) {
                if works.contains_key(parent) {
                    return true;
                }
                id = *parent;
            }
            false
        };
        for row in rows {
            let is_button = matches!(row.kind.as_str(), "Button" | "TextButton")
                && row.attr("onactivate").is_some();
            let is_reset = row
                .classes
                .iter()
                .any(|class| class == "ResetDefaultsButton");
            let does = match works.get(&row.id) {
                Some(&does) => does,
                None if is_button && !is_reset && !is_of_field(row.id) => {
                    row.name.as_deref().is_some_and(has_effect)
                }
                None => continue,
            };
            let mut at = Some(row.id);
            while let Some(id) = at {
                let [all, working] = counts.entry(id).or_default();
                *all += 1;
                *working += usize::from(does);
                at = parents
                    .get(&id)
                    .copied()
                    .flatten()
                    .filter(|_| id != subsection);
            }
        }
        let is_idle = |id| {
            let count = counts.get(&id);
            count.is_some_and(|&[all, working]| all > 0 && working == 0)
        };
        for row in rows.iter().filter(|row| row.id != subsection) {
            if !is_idle(row.id) || row.parent.is_some_and(|parent| idle.contains(&parent)) {
                continue;
            }
            // An empty column keeps the other as wide as it is, and the name of a whole subsection
            // stays where the settings beside it go.
            let has_class = |row: &crate::Panel, class| row.classes.iter().any(|own| own == class);
            let inside = || rows.iter().filter(|inner| inner.parent == Some(row.id));
            let is_name = |inner: &&crate::Panel| has_class(inner, "SettingsSectionSubtitle");
            if has_class(row, "SettingsSectionColumn") || inside().any(|inner| is_name(&inner)) {
                let rest = inside().filter(|inner| !is_name(inner));
                idle.extend(rest.map(|inner| inner.id));
            } else {
                idle.insert(row.id);
            }
        }
        let is_around = |id| !works.contains_key(id) && counts.get(id).is_some_and(|n| n[1] > 0);
        for row in rows.iter().filter(|row| is_around(&row.id)) {
            let inside = rows.iter().filter(|inner| inner.parent == Some(row.id));
            let parts: Vec<_> = inside
                .map(|inner| {
                    let is_used = counts.contains_key(&inner.id);
                    let part = Part::of(inner, rows, is_idle(inner.id), is_used);
                    (inner.id, part)
                })
                .collect();
            idle.extend(left_over(&parts));
        }
        Ok(counts
            .get(&subsection)
            .is_some_and(|&[_, working]| working > 0))
    }

    /// Whether a setting is there for the player to change.
    #[must_use]
    pub fn is_shown(&self, field: &Field) -> bool {
        !self.is_in_idle(field.panel)
    }

    /// Show the whole window at once, also if it was on its way out.
    pub fn open(&mut self) -> Result<(), Error> {
        for panel in self.window()? {
            self.ui.toggle(panel, "Hidden", false)?;
            self.ui.cancel_motion(panel)?;
        }
        self.ui.toggle(self.ui.root(), "Closing", false)?;
        self.ui.flush();
        Ok(())
    }

    /// Let the window fade over what is behind it, as its own sheet tells.
    pub fn close(&mut self) -> Result<(), Error> {
        for panel in self.window()? {
            self.ui.leave(panel, "Hidden")?;
        }
        self.ui.toggle(self.ui.root(), "Closing", true)?;
        self.ui.flush();
        Ok(())
    }

    /// Whether something of a closed window is still to be seen.
    pub fn is_fading(&self) -> Result<bool, Error> {
        let mut fades = false;
        for panel in self.window()? {
            fades |= self.ui.is_moving(panel)?;
        }
        Ok(fades)
    }

    /// The window, and what dims the screen behind it where the game has that.
    fn window(&self) -> Result<Vec<PanelId>, Error> {
        let window = self.ui.named("PopupSettingsReborn")?;
        let dimmed = self.ui.named("BlurBackground").ok();
        Ok(dimmed.into_iter().chain([window]).collect())
    }

    /// Mount the full stock `PopupSettingsReborn` tree, omitting only capability-gated keys
    /// rejected by `accept` (e.g. `VSyncToggle` on hosts without swapchain present-mode control).
    pub fn mount(mut stock: Stock<'_>, accept: impl Fn(&str) -> bool) -> Result<Self, Error> {
        let doc = prepare(&mut stock, accept)?;
        let mut ui = stock.mount_with_styles(doc, |path| {
            (path == "panorama/styles/gemdota/settings.vcss_c").then_some(SETTINGS_CSS)
        })?;
        bind_stock_placeholders(&mut ui)?;

        let mut controls = Controls::new();
        let mut navigation = Vec::new();
        let mut nav_tree = Vec::new();
        let body = ui.named("SettingsBody")?;
        let sections = ui
            .descendants(body)?
            .iter()
            .filter(|p| p.parent == Some(body) && p.attr("section").is_some())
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

            let sub_container = ui.named(&format!("SubSectionList{n}"))?;
            let sub_targets: Vec<(PanelId, String)> = ui
                .descendants(panel)?
                .iter()
                .filter(|p| {
                    p.parent == Some(panel)
                        && p.attr("subsection").is_some()
                        && p.attr("exclude_navigation") != Some("true")
                })
                .filter_map(|p| Some((p.id, p.attr("subsection")?.to_owned())))
                .collect();
            let mut sub_entries = Vec::with_capacity(sub_targets.len());
            for (m, (target, sub_tok)) in sub_targets.into_iter().enumerate() {
                let Ok(wrapper) = ui.named(&format!("SubSection{n}_{m}")) else {
                    continue;
                };
                let sub_button = ui.resolve(wrapper, "SubSectionButton")?;
                let ui_text = resolve_token_or_player(&ui, &sub_tok).unwrap_or_else(|| {
                    UiText::Player(
                        PlayerText::new(&humanize_identifier(&sub_tok))
                            .unwrap_or_else(|_| PlayerText::new("Section").expect("valid label")),
                    )
                });
                let label_text = ui
                    .locale
                    .token(&sub_tok)
                    .ok()
                    .and_then(|k| ui.locale.get(&k))
                    .unwrap_or_else(|| sub_tok.trim_start_matches('#'))
                    .to_owned();
                ui.string(wrapper, "subsection_name", ui_text)?;
                controls.bind(
                    &mut ui,
                    sub_button,
                    SettingAction::SubSection {
                        section: panel,
                        target,
                        button: sub_button,
                    },
                    0,
                )?;
                sub_entries.push(SubNavEntry {
                    target,
                    wrapper,
                    button: sub_button,
                    label_text,
                });
            }
            nav_tree.push(SectionNavEntry {
                section: panel,
                wrapper: tab,
                button,
                sub_container,
                sub_entries,
            });
        }

        // Track panels belonging to DOTASettingsEnum so standalone RadioButtons can be grouped cleanly.
        let mut enum_children = std::collections::BTreeSet::new();
        let mut fields = Vec::new();
        let mut radio_groups: BTreeMap<String, Vec<(PanelId, String)>> = BTreeMap::new();
        let mut clear_key_binds: Vec<(PanelId, PanelId)> = Vec::new();
        let mut reset_buttons: Vec<(PanelId, ResetScope)> = Vec::new();

        let body_descendants: Vec<(PanelId, String, Option<String>, Vec<String>)> = ui
            .descendants(body)?
            .iter()
            .map(|p| (p.id, p.kind.clone(), p.name.clone(), p.classes.clone()))
            .collect();

        for (panel_id, kind, name, classes) in &body_descendants {
            let p = ui.panel(*panel_id)?;
            if kind == "Button" && classes.iter().any(|c| c == "ResetDefaultsButton") {
                let resets = |what| p.attr("onactivate").is_some_and(|does| does.contains(what));
                // There are no wheels here to set up, and their button has nothing to bring back.
                if !resets("PingWheel") {
                    let scope = if resets("Video") {
                        ResetScope::Video
                    } else if resets("Audio") {
                        ResetScope::Audio
                    } else {
                        ResetScope::Hotkeys
                    };
                    reset_buttons.push((*panel_id, scope));
                }
                continue;
            }
            if name.as_deref() == Some("ApplyResolutionButton") {
                controls.bind(&mut ui, *panel_id, SettingAction::ApplyResolution, 0)?;
                continue;
            }
            if kind == "DOTASettingsEnum" {
                let field_name = p.attr("convar").or(name.as_deref()).map(str::to_owned);
                let Some(field_name) = field_name else {
                    continue;
                };
                let opts: Vec<(PanelId, String)> = ui
                    .descendants(*panel_id)?
                    .iter()
                    .filter_map(|c| {
                        let v = c.attr("value")?.to_owned();
                        enum_children.insert(c.id);
                        Some((c.id, v))
                    })
                    .collect();
                if !opts.is_empty() {
                    fields.push(Field {
                        panel: *panel_id,
                        name: field_name,
                        kind: FieldKind::Choice(opts),
                    });
                }
                continue;
            }
            if kind == "RadioButton" && !enum_children.contains(panel_id) {
                if let Some(group) = p.attr("group").map(str::to_owned) {
                    let opt_val = name
                        .clone()
                        .or_else(|| p.attr("value").map(str::to_owned))
                        .or_else(|| p.attr("text").map(str::to_owned))
                        .unwrap_or_else(|| format!("{}", panel_id.index()));
                    radio_groups
                        .entry(group)
                        .or_default()
                        .push((*panel_id, opt_val));
                }
                continue;
            }
            if kind == "DOTASettingsCheckbox" || kind == "ToggleButton" {
                let field_name = p
                    .attr("convar")
                    .or(name.as_deref())
                    .or_else(|| p.attr("text"))
                    .map(str::to_owned);
                if let Some(field_name) = field_name {
                    fields.push(Field {
                        panel: *panel_id,
                        name: field_name,
                        kind: FieldKind::Check,
                    });
                }
                continue;
            }
            if kind == "DOTASettingsKeyBinder" {
                if let Some(bind_name) = p.attr("bind").map(str::to_owned) {
                    if let Some(clear_btn) = ui
                        .descendants(*panel_id)?
                        .iter()
                        .find(|c| c.classes.iter().any(|cl| cl == "ClearKeybinding"))
                        .map(|c| c.id)
                    {
                        clear_key_binds.push((clear_btn, *panel_id));
                    }
                    fields.push(Field {
                        panel: *panel_id,
                        name: bind_name,
                        kind: FieldKind::Key,
                    });
                }
                continue;
            }
            // DOTAAbilityBarSettings ability & inventory bind slots carry `bind="..."` on a Panel.
            if kind == "Panel"
                && let Some(bind_name) = p.attr("bind").map(str::to_owned)
            {
                fields.push(Field {
                    panel: *panel_id,
                    name: bind_name,
                    kind: FieldKind::Key,
                });
                continue;
            }
            if kind == "DOTASettingsSlider" {
                let Some(field_name) = p.attr("convar").or(name.as_deref()).map(str::to_owned)
                else {
                    continue;
                };
                let number = |attr_key| {
                    p.attr(attr_key)
                        .and_then(|s| decimal(s, 1000, 1))
                        .map(Amount)
                        .ok_or(Error::InvalidBinding("missing slider bounds"))
                };
                fields.push(Field {
                    panel: *panel_id,
                    name: field_name,
                    kind: FieldKind::Slider {
                        min: number("min")?,
                        max: number("max")?,
                    },
                });
                continue;
            }
            if kind == "SlottedSlider" {
                let Some(field_name) = name.clone() else {
                    continue;
                };
                let notches = p
                    .attr("notches")
                    .and_then(|s| s.parse::<i32>().ok())
                    .unwrap_or(4)
                    .max(2);
                fields.push(Field {
                    panel: *panel_id,
                    name: field_name,
                    kind: FieldKind::Slider {
                        min: Amount(0),
                        max: Amount((notches - 1) * 1000),
                    },
                });
                continue;
            }
            if kind == "DOTASettingsEnumDropDown" || kind == "DropDown" {
                let Some(field_name) = p.attr("convar").or(name.as_deref()).map(str::to_owned)
                else {
                    continue;
                };
                fields.push(Field {
                    panel: *panel_id,
                    name: field_name,
                    kind: FieldKind::DropDown,
                });
            }
        }

        // Register grouped standalone RadioButtons (VideoDetails, CustomResolution, AspectRatioButtons, etc.).
        for (group_name, options) in radio_groups {
            if let Some(&(first_panel, _)) = options.first() {
                fields.push(Field {
                    panel: first_panel,
                    name: group_name,
                    kind: FieldKind::Choice(options),
                });
            }
        }

        for field in &fields {
            match &field.kind {
                FieldKind::Choice(values) => {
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
                FieldKind::DropDown => {
                    controls.bind(&mut ui, field.panel, SettingAction::Change(field.panel), 0)?;
                    if let Ok(opts) = ui.dropdown_options(field.panel).map(<[PanelId]>::to_vec) {
                        for option in opts {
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
                }
                _ => {
                    controls.bind(&mut ui, field.panel, SettingAction::Change(field.panel), 0)?;
                }
            }
            let title_id = match field.kind {
                FieldKind::Slider { .. } if ui.panel(field.panel)?.kind == "DOTASettingsSlider" => {
                    Some("Title")
                }
                FieldKind::Choice(_) if ui.panel(field.panel)?.kind == "DOTASettingsEnum" => {
                    Some("title")
                }
                FieldKind::Key if ui.panel(field.panel)?.kind == "DOTASettingsKeyBinder" => {
                    Some("title")
                }
                _ => None,
            };
            if let Some(title) = title_id
                && let Some(text) = ui.panel(field.panel)?.attr("text").map(str::to_owned)
            {
                let target = ui.resolve(field.panel, title)?;
                if text.starts_with('#') {
                    if let Ok(key) = ui.token(&text) {
                        ui.set_token(target, Some(key))?;
                    } else if let Ok(pt) = PlayerText::new(&humanize_identifier(&field.name)) {
                        ui.native_text(target, Some(UiText::Player(pt)))?;
                    }
                } else if !text.is_empty()
                    && let Ok(pt) = PlayerText::new(&text)
                {
                    ui.native_text(target, Some(UiText::Player(pt)))?;
                }
            }
        }

        for (clear_btn, key_field) in clear_key_binds {
            controls.bind(&mut ui, clear_btn, SettingAction::ClearKey(key_field), 0)?;
        }
        let mut reset_by_scope = Vec::with_capacity(reset_buttons.len());
        for (btn, scope) in reset_buttons {
            controls.bind(&mut ui, btn, SettingAction::ResetDefaults(scope), 0)?;
            reset_by_scope.push((scope, btn));
        }
        let popup_root = ui
            .panels()
            .iter()
            .find(|p| p.kind == "PopupSettingsReborn")
            .map_or_else(|| ui.root(), |p| p.id);
        let close_btn = ui
            .descendants(popup_root)?
            .iter()
            .find(|p| p.parent == Some(popup_root) && p.name.as_deref() == Some("CloseButton"))
            .map(|p| p.id)
            .ok_or_else(|| Error::MissingPanel("CloseButton".into()))?;
        controls.bind(&mut ui, close_btn, SettingAction::Close, 0)?;
        let clear_search = ui.named("SettingsNavigationSearchClearButton")?;
        controls.bind(&mut ui, clear_search, SettingAction::ClearSearch, 0)?;
        let hover_classes = hover_classes(&ui)?;
        let mut result = Self {
            ui,
            fields,
            navigation,
            nav_tree,
            reset_buttons: reset_by_scope,
            active_section: None,
            active_subsection: None,
            controls,
            idle: BTreeSet::new(),
            hover_classes,
            search_query: String::new(),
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

    pub fn reset_button(&self, scope: ResetScope) -> Option<PanelId> {
        self.reset_buttons
            .iter()
            .find_map(|&(s, id)| (s == scope).then_some(id))
    }

    /// Find a subsection panel inside any section by its `subsection="..."` token attribute.
    pub fn subsection_by_attr(&self, attr: &str) -> Option<(PanelId, PanelId, PanelId)> {
        for entry in &self.nav_tree {
            for sub in &entry.sub_entries {
                if self
                    .ui
                    .panel(sub.target)
                    .ok()
                    .and_then(|p| p.attr("subsection"))
                    == Some(attr)
                {
                    return Some((entry.section, sub.target, sub.button));
                }
            }
        }
        None
    }

    pub fn active_section(&self) -> Option<PanelId> {
        self.active_section
    }

    pub fn active_subsection(&self) -> Option<PanelId> {
        self.active_subsection
    }

    #[must_use]
    pub fn search_query(&self) -> &str {
        &self.search_query
    }

    #[must_use]
    pub fn search_focused(&self) -> bool {
        self.ui
            .focused()
            .and_then(|f| self.ui.panel(f).ok())
            .is_some_and(|p| p.name.as_deref() == Some("SettingsNavigationSearchTextEntry"))
    }

    pub fn action(&self, target: Target) -> Option<SettingAction> {
        self.controls.resolve(&self.ui, target)
    }

    /// Highlight one keybind control while waiting for the next key press.
    pub fn set_listening(&mut self, field: Option<PanelId>) -> Result<(), Error> {
        for f in &self.fields {
            if f.kind == FieldKind::Key {
                self.ui.set_selected(f.panel, Some(f.panel) == field)?;
            }
        }
        Ok(())
    }

    /// Map a layout-space pointer position inside a `DOTASettingsSlider` or `SlottedSlider` track
    /// to a clamped `Amount`.
    pub fn slider_value_at(&self, field: PanelId, point: [LayoutUnit; 2]) -> Option<Amount> {
        let entry = self.fields.iter().find(|f| f.panel == field)?;
        let FieldKind::Slider { min, max } = entry.kind else {
            return None;
        };
        if max <= min {
            return None;
        }
        let is_slotted = self
            .ui
            .panel(field)
            .ok()
            .is_some_and(|p| p.kind == "SlottedSlider");
        let slider = if is_slotted {
            field
        } else {
            self.ui.resolve(field, "Slider").ok()?
        };
        let bounds = self.ui.panel(slider).ok()?.geometry.bounds();
        let knob = self
            .ui
            .resolve(slider, "SliderThumb")
            .and_then(|knob| self.ui.panel(knob));
        let knob = knob.map_or(0, |knob| knob.geometry.bounds().size[0].raw());
        // The way of the middle of the knob, which goes from edge to edge.
        let width = bounds.size[0].raw() - knob;
        if width <= 0 {
            return None;
        }
        let rel = (point[0].raw() - bounds.origin[0].raw() - knob / 2).clamp(0, width);
        let span = i64::from(max.millis()) - i64::from(min.millis());
        let mut val = i64::from(min.millis())
            + (span * i64::from(rel) + i64::from(width) / 2) / i64::from(width);
        if is_slotted {
            val = ((val + 500) / 1000) * 1000;
        }
        Some(Amount::from_millis(
            val.clamp(i64::from(min.millis()), i64::from(max.millis())) as i32,
        ))
    }

    /// Scroll `#SettingsBody` so `target` sits near the top of the scroll viewport.
    pub fn scroll_to_panel(&mut self, target: PanelId) -> Result<(), Error> {
        let body = self.ui.named("SettingsBody")?;
        let y = self.ui.panel(target)?.geometry.rect.origin[1]
            - self.ui.panel(body)?.geometry.content_box.origin[1]
            + self.ui.panel(body)?.geometry.scroll[1];
        let clamped = y.max(LayoutUnit::ZERO).min(self.max_body_scroll(body));
        self.ui.set_scroll(body, [LayoutUnit::ZERO, clamped])
    }

    /// Scroll `#SettingsBody` vertically by `delta_px` (positive scrolls down) and sync active
    /// section/subsection highlighting.
    pub fn scroll_by(&mut self, delta_px: i32) -> Result<(), Error> {
        let body = self.ui.named("SettingsBody")?;
        let current = self.ui.panel(body)?.geometry.scroll[1];
        let next = (current + LayoutUnit::px(delta_px))
            .max(LayoutUnit::ZERO)
            .min(self.max_body_scroll(body));
        self.ui.set_scroll(body, [LayoutUnit::ZERO, next])?;
        self.ui.flush();
        self.sync_active_from_scroll()?;
        Ok(())
    }

    fn max_body_scroll(&self, body: PanelId) -> LayoutUnit {
        let Ok(body_panel) = self.ui.panel(body) else {
            return LayoutUnit::ZERO;
        };
        let body_top = body_panel.geometry.content_box.origin[1];
        let body_height = body_panel.geometry.content_box.size[1];
        let current_scroll = body_panel.geometry.scroll[1];
        let mut max_bottom = LayoutUnit::ZERO;
        for entry in &self.nav_tree {
            if let Ok(sec) = self.ui.panel(entry.section)
                && sec.geometry.visible
            {
                let bottom = sec.geometry.rect.end(1) - body_top + current_scroll;
                if bottom > max_bottom {
                    max_bottom = bottom;
                }
            }
        }
        (max_bottom - body_height).max(LayoutUnit::ZERO)
    }

    fn sync_active_from_scroll(&mut self) -> Result<(), Error> {
        let body = self.ui.named("SettingsBody")?;
        let threshold = self.ui.panel(body)?.geometry.content_box.origin[1] + LayoutUnit::px(120);
        let mut active_sec = None;
        let mut active_sub = None;
        for entry in &self.nav_tree {
            let sec = self.ui.panel(entry.section)?;
            if !sec.geometry.visible {
                continue;
            }
            if sec.geometry.rect.origin[1] <= threshold || active_sec.is_none() {
                active_sec = Some(entry.section);
                active_sub = None;
                for sub in &entry.sub_entries {
                    let sub_panel = self.ui.panel(sub.target)?;
                    if sub_panel.geometry.visible && sub_panel.geometry.rect.origin[1] <= threshold
                    {
                        active_sub = Some(sub.target);
                    }
                }
            }
        }
        if let Some(sec) = active_sec {
            self.apply_active_highlights(sec, active_sub)?;
        }
        Ok(())
    }

    fn apply_active_highlights(
        &mut self,
        section: PanelId,
        subsection: Option<PanelId>,
    ) -> Result<(), Error> {
        let searching = !self.search_query.trim().is_empty();
        for entry in &self.nav_tree {
            let is_sec = entry.section == section;
            self.ui.set_selected(entry.button, is_sec)?;
            self.ui.toggle(entry.section, "ActiveSection", is_sec)?;
            let show_subs = is_sec || searching;
            self.ui.set_visible(
                entry.sub_container,
                show_subs && !entry.sub_entries.is_empty(),
            )?;
            for sub in &entry.sub_entries {
                let is_sub = subsection == Some(sub.target);
                self.ui.set_selected(sub.button, is_sub)?;
                self.ui.toggle(sub.target, "ActiveSection", is_sub)?;
            }
        }
        self.active_section = Some(section);
        self.active_subsection = subsection;
        Ok(())
    }

    pub fn select(&mut self, section: PanelId) -> Result<(), Error> {
        if !self.navigation.iter().any(|(p, _)| *p == section) {
            return Err(Error::InvalidBinding("unknown settings section"));
        }
        let first_sub = self
            .nav_tree
            .iter()
            .find(|e| e.section == section)
            .and_then(|e| e.sub_entries.first())
            .map(|s| s.target);
        self.apply_active_highlights(section, first_sub)?;
        self.scroll_to_panel(section)
    }

    pub fn select_subsection(&mut self, section: PanelId, target: PanelId) -> Result<(), Error> {
        if !self.navigation.iter().any(|(p, _)| *p == section) {
            return Err(Error::InvalidBinding("unknown settings section"));
        }
        self.apply_active_highlights(section, Some(target))?;
        self.scroll_to_panel(target)
    }

    /// Filter visible sections and subsections live by case-insensitive substring query.
    pub fn set_search(&mut self, query: &str) -> Result<(), Error> {
        self.search_query = query.to_owned();
        if let Ok(entry) = self.ui.named("SettingsNavigationSearchTextEntry") {
            let text = (!query.is_empty())
                .then(|| PlayerText::new(query).ok().map(UiText::Player))
                .flatten();
            self.ui.native_text(entry, text)?;
        }
        if let Ok(clear_btn) = self.ui.named("SettingsNavigationSearchClearButton") {
            self.ui
                .toggle(clear_btn, "ShowClearButton", !query.is_empty())?;
        }
        let needle = query.trim().to_ascii_lowercase();
        let mut any_match = false;
        let mut first_visible_sec = None;
        for entry_idx in 0..self.nav_tree.len() {
            let section = self.nav_tree[entry_idx].section;
            let wrapper = self.nav_tree[entry_idx].wrapper;
            let sub_container = self.nav_tree[entry_idx].sub_container;
            let sub_count = self.nav_tree[entry_idx].sub_entries.len();

            if self.idle.contains(&section) {
                continue;
            }
            if needle.is_empty() {
                self.ui.set_visible(section, true)?;
                self.ui.set_visible(wrapper, true)?;
                for m in 0..sub_count {
                    let target = self.nav_tree[entry_idx].sub_entries[m].target;
                    let sub_wrap = self.nav_tree[entry_idx].sub_entries[m].wrapper;
                    let is_used = !self.idle.contains(&target);
                    self.ui.set_visible(target, is_used)?;
                    self.ui.set_visible(sub_wrap, is_used)?;
                }
                any_match = true;
                if first_visible_sec.is_none() {
                    first_visible_sec = Some(section);
                }
                continue;
            }

            let section_matches = self.panel_subtree_matches(section, &needle);
            let mut any_sub_visible = false;
            for m in 0..sub_count {
                let target = self.nav_tree[entry_idx].sub_entries[m].target;
                let sub_wrap = self.nav_tree[entry_idx].sub_entries[m].wrapper;
                let sub_title = self.nav_tree[entry_idx].sub_entries[m]
                    .label_text
                    .to_ascii_lowercase();
                let sub_hit = !self.idle.contains(&target)
                    && (sub_title.contains(&needle) || self.panel_subtree_matches(target, &needle));
                self.ui.set_visible(target, sub_hit)?;
                self.ui.set_visible(sub_wrap, sub_hit)?;
                any_sub_visible |= sub_hit;
            }
            let sec_visible = any_sub_visible || (sub_count == 0 && section_matches);
            self.ui.set_visible(section, sec_visible)?;
            self.ui.set_visible(wrapper, sec_visible)?;
            self.ui
                .set_visible(sub_container, sec_visible && any_sub_visible)?;
            if sec_visible {
                any_match = true;
                if first_visible_sec.is_none() {
                    first_visible_sec = Some(section);
                }
            }
        }
        if let Ok(nav) = self.ui.named("SettingsNavigationContainer") {
            self.ui
                .toggle(nav, "NoSearchResults", !needle.is_empty() && !any_match)?;
        }
        if let Some(sec) = first_visible_sec {
            let first_sub = self
                .nav_tree
                .iter()
                .find(|e| e.section == sec)
                .and_then(|e| {
                    e.sub_entries.iter().find(|s| {
                        self.ui
                            .panel(s.target)
                            .ok()
                            .is_some_and(|p| p.geometry.visible)
                    })
                })
                .map(|s| s.target);
            self.apply_active_highlights(sec, first_sub)?;
        }
        let body = self.ui.named("SettingsBody")?;
        self.ui
            .set_scroll(body, [LayoutUnit::ZERO, LayoutUnit::ZERO])?;
        Ok(())
    }

    fn is_in_idle(&self, mut id: PanelId) -> bool {
        if self.idle.is_empty() {
            return false;
        }
        loop {
            if self.idle.contains(&id) {
                return true;
            }
            match self.ui.panel(id).ok().and_then(|row| row.parent) {
                Some(parent) => id = parent,
                None => return false,
            }
        }
    }

    fn panel_subtree_matches(&self, root_id: PanelId, needle: &str) -> bool {
        let Ok(desc) = self.ui.descendants(root_id) else {
            return false;
        };
        for p in desc.iter().filter(|row| !self.is_in_idle(row.id)) {
            if let Some(t) = p.text.as_deref()
                && t.to_ascii_lowercase().contains(needle)
            {
                return true;
            }
            if let Some(c) = p.attr("convar")
                && c.to_ascii_lowercase().contains(needle)
            {
                return true;
            }
            if let Some(b) = p.attr("bind")
                && b.to_ascii_lowercase().contains(needle)
            {
                return true;
            }
        }
        false
    }

    /// Update stock CSS state classes and enabled flags for interrelated Settings containers
    /// (Custom Resolution, Basic/Advanced Video, Direct Cast Ability Bar, and Minimap Preview).
    pub fn sync_dependent_states(
        &mut self,
        use_custom_res: bool,
        use_advanced_video: bool,
        direct_cast: bool,
        [minimap_bg, minimap_primary, minimap_secondary]: [&str; 3],
        is_colorblind: bool,
    ) -> Result<(), Error> {
        // A choice that is not there locks nothing.
        let is_offered = |group: &str| {
            let mut fields = self.fields.iter().filter(|field| field.name == group);
            fields.any(|field| self.is_shown(field))
        };
        let use_custom_res = use_custom_res || !is_offered("CustomResolution");
        let use_advanced_video = use_advanced_video || !is_offered("VideoDetails");
        if let Ok(panel) = self.ui.named("CustomVideoResolution") {
            self.ui.set_enabled(panel, use_custom_res)?;
        }
        if let Ok(panel) = self.ui.named("BasicVideo") {
            self.ui.set_enabled(panel, !use_advanced_video)?;
        }
        if let Ok(panel) = self.ui.named("AdvancedVideo") {
            self.ui.set_enabled(panel, use_advanced_video)?;
        }
        if let Ok(bar) = self.ui.named("AbilityBarSettings") {
            set_optional_class(self.ui.toggle(bar, "DirectCastEnabled", direct_cast))?;
        }
        if let Ok(minimap) = self.ui.named("MinimapContainer") {
            set_optional_class(self.ui.toggle(minimap, "NoBackground", minimap_bg == "0"))?;
            set_optional_class(
                self.ui
                    .toggle(minimap, "SimpleBackground", minimap_bg == "1"),
            )?;
            set_optional_class(self.ui.toggle(minimap, "ColorBlindMode", is_colorblind))?;
            for (val, class) in [
                ("0", "PrimaryUseHeroIconsWithArrow"),
                ("1", "PrimaryArrowPlayerColors"),
                ("2", "PrimaryArrowTeamColors"),
                ("3", "PrimaryUseHeroIconsOnly"),
                ("4", "PrimaryUseHeroNames"),
            ] {
                set_optional_class(self.ui.toggle(minimap, class, minimap_primary == val))?;
            }
            for (val, class) in [
                ("0", "SecondaryUseHeroIconsWithArrow"),
                ("1", "SecondaryArrowPlayerColors"),
                ("2", "SecondaryArrowTeamColors"),
                ("3", "SecondaryUseHeroIconsOnly"),
                ("4", "SecondaryUseHeroNames"),
            ] {
                set_optional_class(self.ui.toggle(minimap, class, minimap_secondary == val))?;
            }
        }
        Ok(())
    }

    pub fn set(&mut self, id: PanelId, value: SettingValue<'_>) -> Result<(), Error> {
        let field = self
            .fields
            .iter()
            .find(|f| f.panel == id)
            .ok_or(Error::InvalidBinding("unknown settings control"))?;
        let ui = &mut self.ui;
        match (&field.kind, value) {
            (FieldKind::Check, SettingValue::Check(v)) => {
                let display = if ui.panel(id)?.attr("invert") == Some("true") {
                    !v
                } else {
                    v
                };
                ui.set_selected(id, display)
            }
            (FieldKind::Choice(values), SettingValue::Choice(choice))
                if values.iter().any(|(_, v)| v == choice) =>
            {
                for (option, v) in values {
                    ui.set_selected(*option, v == choice)?;
                }
                Ok(())
            }
            (FieldKind::Key, SettingValue::Key(k)) => {
                if let Ok(val_panel) = ui.resolve(id, "value") {
                    ui.native_text(val_panel, k.map(UiText::Player))
                } else {
                    let text = k
                        .map(UiText::Player)
                        .unwrap_or_else(|| UiText::Player(PlayerText::new("").expect("empty key")));
                    ui.string(id, "key", text)
                }
            }
            (FieldKind::DropDown, SettingValue::DropDown(key)) => ui.native_text(id, Some(key)),
            (FieldKind::Slider { min, max }, SettingValue::Slider(v))
                if *min <= v && v <= *max && max > min =>
            {
                let fraction = Ratio::fraction(v.0.abs_diff(min.0), max.0.abs_diff(min.0));
                if ui.panel(id)?.kind == "SlottedSlider" {
                    ui.set_progress(id, fraction)
                } else {
                    ui.set_progress(ui.resolve(id, "Slider")?, fraction)?;
                    let row = ui.panel(id)?;
                    let formatted = format_slider_text(row, *min, *max, v);
                    ui.native_text(ui.resolve(id, "Value")?, Some(formatted))
                }
            }
            _ => Err(Error::InvalidBinding(
                "value outside the installed setting's domain",
            )),
        }
    }
}
