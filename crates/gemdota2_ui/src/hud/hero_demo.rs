//! Stock Dota 7029 Hero Demo cheat panel (`panorama/layout/custom_game/hud_hero_demo.vxml_c`).
//! Mounted declaratively under `DOTAHud`'s `<DOTACustomUIRoot>` using stock Panorama snippets
//! (`HeroPickerCard` from `ui_hero_picker.vxml_c`, `NeutralSpawner` from `hud_hero_demo.vxml_c`),
//! with all button actions discovered generically from `onactivate` attributes and driven by
//! `dotaoss_client_sdk::hero_demo`.
use crate::{
    ActionId, DialogVar, Document, Error, Image, LocKey, PanelId, PlayerText, Stock, Ui, UiText,
    stock::{element, root, widget},
};

const HERO_DEMO_LAYOUT_PATH: &str = "panorama/layout/custom_game/hud_hero_demo.vxml_c";
const HERO_DEMO_WIDGET_TAG: &str = "HeroDemoHud";
const HERO_DEMO_HOST_ID: &str = "HudHeroDemoRoot";

/// The picker has a column for the heroes of each attribute, and one for the universal ones.
pub const DEMO_PICKER_COLUMNS: usize = 4;
/// How many heroes a column of the picker can have.
pub const DEMO_PICKER_COLUMN_CAPACITY: usize = 40;
/// Bounded lane creep spawner slot pool cloned from stock `"NeutralSpawner"` snippet.
pub const DEMO_LANE_CREEP_CAPACITY: usize = 8;
/// Bounded neutral camp spawner slot pool per camp container.
pub const DEMO_NEUTRAL_CAMP_CAPACITY: usize = 16;
/// Number of stock neutral camp containers (`Small`, `Medium`, `Large`, `Ancient`).
pub const DEMO_NEUTRAL_CAMP_COUNT: usize = 4;

const NEUTRAL_CAMP_CONTAINERS: [&str; DEMO_NEUTRAL_CAMP_COUNT] = [
    "SmallCampsContainer",
    "MediumCampsContainer",
    "LargeCampsContainer",
    "AncientCampsContainer",
];

/// Active advanced settings flyout tab in `hud_hero_demo`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum HeroDemoAdvanced {
    #[default]
    None,
    Spawn,
    Global,
}

/// A hero to pick.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HeroDemoPickOption {
    pub name: LocKey,
    pub portrait: Option<Image>,
    /// Absent for a hero that a search does not find.
    pub action: Option<ActionId>,
}

/// One lane-creep or neutral-camp unit spawner button instantiated from `"NeutralSpawner"`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HeroDemoSpawnerOption {
    pub icon: Option<Image>,
    pub action: Option<ActionId>,
}

/// Declarative per-control state matching `Hud::hero_demo_controls()` order 1-to-1.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HeroDemoControlView {
    pub visible: bool,
    pub action: Option<ActionId>,
    pub selected: bool,
}

/// Complete declarative view model for stock `hud_hero_demo.vxml_c`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HeroDemoView {
    pub visible: bool,
    pub minimized: bool,
    pub advanced: HeroDemoAdvanced,
    pub picker_open: bool,
    pub spawn_hero_name: Option<UiText>,
    pub spawn_hero_portrait: Option<Image>,
    pub picker: [Vec<HeroDemoPickOption>; DEMO_PICKER_COLUMNS],
    /// Whether a search is on, which dims the heroes that it does not find.
    pub picker_filtering: bool,
    pub search_action: Option<ActionId>,
    pub search_focused: bool,
    pub search_query: Option<PlayerText>,
    pub lane_creeps: Vec<HeroDemoSpawnerOption>,
    pub neutral_camps: [Vec<HeroDemoSpawnerOption>; DEMO_NEUTRAL_CAMP_COUNT],
    /// Indexed 1-to-1 with `Hud::hero_demo_controls()`.
    pub controls: Vec<HeroDemoControlView>,
    /// `(alias, image)` pairs for stock `<DOTAEmoticon>` nodes inside `hud_hero_demo.vxml_c`.
    pub emoticons: Vec<(String, Image)>,
}

fn set_xml_attr(panel: &mut heatel::panorama::Panel, name: &str, value: &str) {
    if let Some(attr) = panel.attributes.iter_mut().find(|a| a.name == name) {
        attr.value = value.to_owned();
    } else {
        panel.attributes.push(heatel::panorama::Attribute {
            name: name.to_owned(),
            value: value.to_owned(),
        });
    }
}

pub(super) fn compose(stock: &mut Stock<'_>, doc: &mut Document) -> Result<(), Error> {
    if !stock.has_asset(HERO_DEMO_LAYOUT_PATH) {
        return Ok(());
    }
    let mut demo_layout = stock.layout_path(HERO_DEMO_LAYOUT_PATH)?;
    let mut spawner_card = demo_layout
        .snippets
        .iter()
        .find(|s| s.name == "NeutralSpawner")
        .map(|s| s.panel.clone())
        .ok_or_else(|| Error::MissingSnippet("NeutralSpawner".into()))?;
    set_xml_attr(&mut spawner_card, "visible", "false");

    let demo_root = root(&mut demo_layout)?;
    // Single-player Hero Demo mode uses ConnectedClient height and collapses sub-drawers
    // before initial mount so Hud::mount never eagerly styles/lays out hidden Hero Demo subtrees.
    if !demo_root.classes.iter().any(|c| c == "ConnectedClient") {
        demo_root.classes.push("ConnectedClient".into());
    }
    for hidden_id in [
        "MultiplayerCategory",
        "MultiplayerCategoryRule",
        "AdvancedPartySettings",
        "AdvancedUnitSettings",
        "AdvancedSettingsContainer",
        "SelectHeroContainer",
    ] {
        if let Ok(panel) = element(demo_root, hidden_id) {
            set_xml_attr(panel, "visible", "false");
        }
    }
    if let Ok(lane_container) = element(demo_root, "NormalCreepsContainer") {
        for i in 0..DEMO_LANE_CREEP_CAPACITY {
            let mut slot = spawner_card.clone();
            slot.id = Some(format!("DemoLaneCreep{i}"));
            lane_container.children.push(slot);
        }
    }
    for (camp_idx, container_id) in NEUTRAL_CAMP_CONTAINERS.iter().enumerate() {
        if let Ok(camp_container) = element(demo_root, container_id) {
            for i in 0..DEMO_NEUTRAL_CAMP_CAPACITY {
                let mut slot = spawner_card.clone();
                slot.id = Some(format!("DemoNeutralCamp{camp_idx}_{i}"));
                camp_container.children.push(slot);
            }
        }
    }

    let mut picker = stock.layout("DOTAUIHeroPicker")?;
    let mut hero_card = picker
        .snippets
        .iter()
        .find(|s| s.name == "HeroPickerCard")
        .map(|s| s.panel.clone())
        .ok_or_else(|| Error::MissingSnippet("HeroPickerCard".into()))?;
    set_xml_attr(&mut hero_card, "visible", "false");
    if let Ok(badge) = element(&mut hero_card, "HeroBadgeStatus") {
        set_xml_attr(badge, "visible", "false");
    }
    let list = element(root(&mut picker)?, "HeroList")?;
    for column in 0..DEMO_PICKER_COLUMNS {
        let mut category = widget("Panel", format!("DemoHeroes{column}"));
        category.classes.push("HeroCategory".into());
        for i in 0..DEMO_PICKER_COLUMN_CAPACITY {
            let mut card = hero_card.clone();
            card.id = Some(format!("DemoHeroPick{i}"));
            category.children.push(card);
        }
        list.children.push(category);
    }
    doc.register(picker)?;
    let host_parent = element(root(&mut doc.layout)?, "CustomUIRoot")?;
    let mut host = widget(HERO_DEMO_WIDGET_TAG, HERO_DEMO_HOST_ID.into());
    set_xml_attr(&mut host, "visible", "false");
    host_parent.children.push(host);
    doc.register_as(HERO_DEMO_WIDGET_TAG, demo_layout)
}

struct PickerSlot {
    card: PanelId,
    image: PanelId,
}

struct SpawnerSlot {
    button: PanelId,
    image: PanelId,
}

struct Panels {
    host: PanelId,
    advanced_container: Option<PanelId>,
    close_advanced: Option<PanelId>,
    adv_spawn: Option<PanelId>,
    adv_global: Option<PanelId>,
    select_hero_container: Option<PanelId>,
    picker: Option<PanelId>,
    search_entry: Option<PanelId>,
    picker_slots: [Vec<PickerSlot>; DEMO_PICKER_COLUMNS],
    lane_creep_slots: Vec<SpawnerSlot>,
    neutral_camp_slots: [Vec<SpawnerSlot>; DEMO_NEUTRAL_CAMP_COUNT],
    hero_picker_image: Option<PanelId>,
    spawn_hero_name: Option<DialogVar<UiText>>,
    control_panels: Vec<PanelId>,
    auto_hide_categories: Vec<(PanelId, Vec<usize>)>,
    emoticon_nodes: Vec<(PanelId, String)>,
}

fn subtree_range(ui: &Ui, id: PanelId) -> Result<(usize, usize), Error> {
    let start = id.index();
    Ok((start, start + 1 + ui.descendants(id)?.len()))
}

fn contains_slot(range: (usize, usize), slot: usize) -> bool {
    slot >= range.0 && slot < range.1
}

pub(super) struct HeroDemo {
    panels: Option<Panels>,
    control_onactivates: Vec<String>,
    last: Option<HeroDemoView>,
}

impl HeroDemo {
    pub fn new(ui: &mut Ui) -> Result<Self, Error> {
        let Ok(host) = ui.named(HERO_DEMO_HOST_ID) else {
            return Ok(Self {
                panels: None,
                control_onactivates: Vec::new(),
                last: None,
            });
        };

        let mut permanent_hidden_ranges = Vec::new();
        for hidden_id in [
            "MultiplayerCategory",
            "MultiplayerCategoryRule",
            "AdvancedPartySettings",
            "AdvancedUnitSettings",
        ] {
            if let Ok(panel) = ui.resolve(host, hidden_id) {
                permanent_hidden_ranges.push(subtree_range(ui, panel)?);
            }
        }

        let advanced_container = ui.resolve(host, "AdvancedSettingsContainer").ok();
        let close_advanced = advanced_container.and_then(|c| ui.resolve(c, "CloseButton").ok());
        let adv_spawn =
            advanced_container.and_then(|c| ui.resolve(c, "AdvancedSpawnSettings").ok());
        let adv_global =
            advanced_container.and_then(|c| ui.resolve(c, "AdvancedGlobalSettings").ok());
        let select_hero_container = ui.resolve(host, "SelectHeroContainer").ok();
        let search_entry =
            select_hero_container.and_then(|c| ui.resolve(c, "HeroSearchTextEntry").ok());

        let picker = select_hero_container.and_then(|c| ui.resolve(c, "HeroPicker").ok());
        let mut picker_slots = [const { Vec::new() }; DEMO_PICKER_COLUMNS];
        let mut hero_list_range = None;
        if let Some(picker) = picker {
            let title = UiText::Token(ui.token("DOTA_Compendium_ChooseHero")?);
            ui.string(picker, "choose", title)?;
            let list = ui.resolve(picker, "HeroList")?;
            hero_list_range = Some(subtree_range(ui, list)?);
            for (column, slots) in picker_slots.iter_mut().enumerate() {
                let column = ui.resolve(list, &format!("DemoHeroes{column}"))?;
                for i in 0..DEMO_PICKER_COLUMN_CAPACITY {
                    let card = ui.resolve(column, &format!("DemoHeroPick{i}"))?;
                    ui.set_visible(ui.resolve(card, "HeroBadgeStatus")?, false)?;
                    let image = ui.resolve(card, "HeroImage")?;
                    slots.push(PickerSlot { card, image });
                }
            }
        }

        let mut spawner_ranges = Vec::new();
        let mut lane_creep_slots = Vec::new();
        if let Ok(container) = ui.resolve(host, "NormalCreepsContainer") {
            spawner_ranges.push(subtree_range(ui, container)?);
            for i in 0..DEMO_LANE_CREEP_CAPACITY {
                if let Ok(button) = ui.resolve(container, &format!("DemoLaneCreep{i}"))
                    && let Ok(image) = ui.resolve(button, "NeutralImage")
                {
                    lane_creep_slots.push(SpawnerSlot { button, image });
                }
            }
        }
        let mut neutral_camp_slots: [Vec<SpawnerSlot>; DEMO_NEUTRAL_CAMP_COUNT] =
            core::array::from_fn(|_| Vec::new());
        for (camp_idx, container_id) in NEUTRAL_CAMP_CONTAINERS.iter().enumerate() {
            if let Ok(container) = ui.resolve(host, container_id) {
                spawner_ranges.push(subtree_range(ui, container)?);
                for i in 0..DEMO_NEUTRAL_CAMP_CAPACITY {
                    if let Ok(button) =
                        ui.resolve(container, &format!("DemoNeutralCamp{camp_idx}_{i}"))
                        && let Ok(image) = ui.resolve(button, "NeutralImage")
                    {
                        neutral_camp_slots[camp_idx].push(SpawnerSlot { button, image });
                    }
                }
            }
        }

        let hero_picker_image = ui.resolve(host, "HeroPickerImage").ok();
        let spawn_hero_name = ui
            .resolve(host, "SpawnHeroName")
            .ok()
            .and_then(|lbl| ui.text_var(lbl, "hero_name").ok());

        // Discover every static control (`onactivate`), `<DOTAEmoticon>`, and auto-hide category
        // in one pass over the DFS-ordered descendant slice, skipping cloned card/spawner pools.
        let mut control_panel = None;
        let mut control_panels = Vec::new();
        let mut control_onactivates = Vec::new();
        let mut emoticon_nodes = Vec::new();
        let mut category_candidates = Vec::new();
        {
            let descendants = ui.descendants(host)?;
            let base_slot = host.index() + 1;
            let mut offset = 0usize;
            while offset < descendants.len() {
                let p = &descendants[offset];
                let slot = base_slot + offset;
                if let Some(range) = hero_list_range
                    && slot == range.0
                {
                    offset = range.1.saturating_sub(base_slot);
                    continue;
                }
                if let Some(&(_, end)) = permanent_hidden_ranges.iter().find(|&&(s, _)| s == slot) {
                    offset = end.saturating_sub(base_slot);
                    continue;
                }
                if control_panel.is_none() && p.classes.iter().any(|c| c == "ControlPanel") {
                    control_panel = Some(p.id);
                }
                let in_spawner = spawner_ranges.iter().any(|&r| contains_slot(r, slot));
                if !in_spawner && let Some(oa) = p.attr("onactivate") {
                    control_panels.push(p.id);
                    control_onactivates.push(oa.to_owned());
                }
                if p.kind == "DOTAEmoticon"
                    && let Some(alias) = p
                        .attr("alias")
                        .or_else(|| p.attr("emoticonid"))
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                {
                    emoticon_nodes.push((p.id, alias.to_owned()));
                }
                if p.classes.iter().any(|c| {
                    matches!(
                        c.as_str(),
                        "Category" | "TimeScaleCategory" | "AdvancedCategory"
                    )
                }) {
                    category_candidates.push(p.id);
                }
                offset += 1;
            }
        }

        let mut auto_hide_categories = Vec::new();
        for cat_id in category_candidates {
            let cat_range = subtree_range(ui, cat_id)?;
            if spawner_ranges
                .iter()
                .any(|&(sc_start, _)| contains_slot(cat_range, sc_start))
            {
                continue;
            }
            let indices: Vec<usize> = control_panels
                .iter()
                .enumerate()
                .filter_map(|(idx, &panel)| contains_slot(cat_range, panel.index()).then_some(idx))
                .collect();
            if !indices.is_empty() {
                auto_hide_categories.push((cat_id, indices));
            }
        }

        // Pass pointer hits through full-screen wrappers while keeping buttons interactive.
        ui.set_hittest(host, false)?;
        if let Some(cp) = control_panel {
            ui.set_hittest(cp, false)?;
        }
        if let Ok(thumb_container) = ui.resolve(host, "ControlPanelSlideThumbContainer") {
            ui.set_hittest(thumb_container, false)?;
        }

        Ok(Self {
            panels: Some(Panels {
                host,
                advanced_container,
                close_advanced,
                adv_spawn,
                adv_global,
                select_hero_container,
                picker,
                search_entry,
                picker_slots,
                lane_creep_slots,
                neutral_camp_slots,
                hero_picker_image,
                spawn_hero_name,
                control_panels,
                auto_hide_categories,
                emoticon_nodes,
            }),
            control_onactivates,
            last: None,
        })
    }

    /// The hero of the picker at a panel of its card.
    pub(super) fn hero_at_panel(&self, panel: PanelId) -> Option<&HeroDemoPickOption> {
        let slots = self.panels.as_ref()?.picker_slots.iter();
        let view = self.last.as_ref().filter(|view| view.picker_open)?;
        slots.zip(&view.picker).find_map(|(slots, heroes)| {
            let at = |slot: &PickerSlot| slot.card == panel || slot.image == panel;
            heroes.get(slots.iter().position(at)?)
        })
    }

    pub(super) fn control_onactivates(&self) -> &[String] {
        &self.control_onactivates
    }

    pub fn bind(&mut self, ui: &mut Ui, view: &HeroDemoView) -> Result<(), Error> {
        let Some(p) = &self.panels else {
            return Ok(());
        };
        if self.last.as_ref() == Some(view) {
            return Ok(());
        }
        let first_show = self.last.as_ref().is_none_or(|prev| !prev.visible);
        ui.set_visible(p.host, view.visible)?;
        if !view.visible {
            self.last = Some(view.clone());
            return Ok(());
        }

        ui.toggle(p.host, "Minimized", view.minimized)?;

        let adv_open = !view.minimized && view.advanced != HeroDemoAdvanced::None;
        let show_spawn = !view.minimized && view.advanced == HeroDemoAdvanced::Spawn;
        let show_global = !view.minimized && view.advanced == HeroDemoAdvanced::Global;
        if let Some(container) = p.advanced_container {
            ui.set_visible(container, adv_open)?;
        }
        if let Some(btn) = p.close_advanced {
            ui.toggle(btn, "Visible", adv_open)?;
        }
        if let Some(tab) = p.adv_spawn {
            ui.set_visible(tab, show_spawn)?;
            ui.toggle(tab, "AdvancedSettingsVisible", show_spawn)?;
        }
        if let Some(tab) = p.adv_global {
            ui.set_visible(tab, show_global)?;
            ui.toggle(tab, "AdvancedSettingsVisible", show_global)?;
        }

        if show_spawn {
            bind_spawner_pool(ui, &p.lane_creep_slots, &view.lane_creeps)?;
            for (slots, opts) in p.neutral_camp_slots.iter().zip(&view.neutral_camps) {
                bind_spawner_pool(ui, slots, opts)?;
            }
        }

        let picker_open = !view.minimized && view.picker_open;
        if let Some(container) = p.select_hero_container {
            ui.set_visible(container, picker_open)?;
            ui.toggle(container, "HeroPickerVisible", picker_open)?;
        }
        if let Some(search) = p.search_entry {
            ui.bind_action(search, picker_open.then_some(view.search_action).flatten())?;
            ui.set_selected(search, picker_open && view.search_focused)?;
            let has_input = view
                .search_query
                .as_ref()
                .is_some_and(|q| !q.as_str().is_empty());
            ui.native_text(search, view.search_query.clone().map(UiText::Player))?;
            ui.toggle(search, "HasInput", has_input)?;
        }
        if picker_open && let Some(picker) = p.picker {
            ui.toggle(picker, "Filtering", view.picker_filtering)?;
            for (slots, heroes) in p.picker_slots.iter().zip(&view.picker) {
                for (index, slot) in slots.iter().enumerate() {
                    let hero = heroes.get(index);
                    let action = hero.and_then(|hero| hero.action);
                    ui.set_visible(slot.card, hero.is_some())?;
                    ui.bind_action(slot.card, action)?;
                    ui.set_enabled(slot.image, action.is_some())?;
                    let portrait = hero.and_then(|hero| hero.portrait.clone());
                    ui.bind_image(slot.image, portrait)?;
                }
            }
        }

        if let Some(img) = p.hero_picker_image {
            ui.bind_image(img, view.spawn_hero_portrait.clone())?;
        }
        if let Some(var) = &p.spawn_hero_name
            && let Some(name) = view.spawn_hero_name.clone()
        {
            ui.set_text(var, name)?;
        }

        for (panel, alias) in &p.emoticon_nodes {
            let img = view
                .emoticons
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case(alias))
                .map(|(_, img)| img.clone());
            ui.bind_image(*panel, img)?;
        }

        for (idx, &panel) in p.control_panels.iter().enumerate() {
            let ctrl = view.controls.get(idx).copied().unwrap_or_default();
            ui.set_visible(panel, ctrl.visible)?;
            let active_action = ctrl.visible.then_some(ctrl.action).flatten();
            ui.bind_action(panel, active_action)?;
            ui.set_enabled(panel, active_action.is_some())?;
            ui.set_selected(panel, ctrl.selected)?;
            if first_show {
                ui.cancel_motion(panel)?;
            }
        }

        for (cat_id, indices) in &p.auto_hide_categories {
            let any_visible = indices
                .iter()
                .any(|&idx| view.controls.get(idx).is_some_and(|c| c.visible));
            ui.set_visible(*cat_id, any_visible)?;
        }

        self.last = Some(view.clone());
        Ok(())
    }
}

fn bind_spawner_pool(
    ui: &mut Ui,
    slots: &[SpawnerSlot],
    options: &[HeroDemoSpawnerOption],
) -> Result<(), Error> {
    for (idx, slot) in slots.iter().enumerate() {
        if let Some(opt) = options.get(idx) {
            ui.set_visible(slot.button, true)?;
            ui.bind_action(slot.button, opt.action)?;
            ui.set_enabled(slot.button, opt.action.is_some())?;
            ui.bind_image(slot.image, opt.icon.clone())?;
        } else {
            ui.set_visible(slot.button, false)?;
            ui.bind_action(slot.button, None)?;
        }
    }
    Ok(())
}
