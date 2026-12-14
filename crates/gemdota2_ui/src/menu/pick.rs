use super::{Controls, keep, remove};
use crate::{
    Document, Error, Image, LocKey, PanelId, PlayerText, Stock, Target, Ui, UiText, UiTime, Work,
    hud::HeroId,
    stock::{element, root, widget},
};
use std::collections::BTreeSet;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Attribute {
    Strength,
    Agility,
    Intelligence,
    Universal,
}

/// Level-1 hero stats displayed inside stock `DOTAHeroInspect` (`hero_inspect.vxml_c`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HeroInspectStats {
    pub base_str: i32,
    pub str_per_level_tenths: i32,
    pub base_agi: i32,
    pub agi_per_level_tenths: i32,
    pub base_int: i32,
    pub int_per_level_tenths: i32,
    pub max_health: i32,
    pub health_regen_tenths: i32,
    pub max_mana: i32,
    pub mana_regen_tenths: i32,
    pub damage: i32,
    pub armor_tenths: i32,
    pub movement_speed: i32,
    pub attack_rate_hundredths: i32,
    pub base_attack_speed: i32,
    pub attack_range: i32,
    pub melee: bool,
    pub complexity: u8,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hero {
    pub id: HeroId,
    pub attribute: Attribute,
    pub name: LocKey,
    pub portrait: Option<Image>,
    pub stats: Option<HeroInspectStats>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Availability {
    Available,
    Picked,
    Banned,
    Unavailable,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PickSlot {
    pub player: Option<PlayerText>,
    pub hero: Option<(LocKey, Option<Image>)>,
    pub local: bool,
    pub captain: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DraftStage {
    #[default]
    AllPick,
    CaptainsIntro,
    CaptainsCaptainPick {
        team_needs_captain: bool,
    },
    CaptainsBan {
        local_is_captain: bool,
        local_team_active: bool,
    },
    CaptainsPick {
        local_is_captain: bool,
        local_team_active: bool,
    },
    CaptainsHeroAssign,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CaptainsDraftView<'a> {
    pub stage: DraftStage,
    pub radiant_reserve_seconds: u32,
    pub dire_reserve_seconds: u32,
    pub local_team_picks: &'a [(HeroId, LocKey, bool)],
}

pub struct PickView<'a> {
    /// One fact per hero in the mounted catalog's order.
    pub availability: &'a [Availability],
    pub inspected: Option<HeroId>,
    pub can_lock: bool,
    pub locked: bool,
    pub remaining_seconds: u32,
    pub revision: u64,
    pub search_query: &'a str,
    pub slots: &'a [PickSlot],
    pub captains: Option<CaptainsDraftView<'a>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PickAction {
    Inspect(HeroId),
    LockIn(HeroId),
    BecomeCaptain,
    CmBan(HeroId),
    CmPick(HeroId),
    Settings,
    Dashboard,
}

struct HeroCard {
    id: HeroId,
    attribute: Attribute,
    name: LocKey,
    display_lower: String,
    portrait: Option<Image>,
    stats: Option<HeroInspectStats>,
    panel: PanelId,
}

pub struct HeroPick {
    pub ui: Ui,
    cards: Vec<HeroCard>,
    controls: Controls<PickAction>,
    button: PanelId,
    cm_captain_button: PanelId,
    cm_select_button: PanelId,
    cm_ban_button: PanelId,
    cm_options: Vec<(PanelId, PanelId)>,
    team_slots: Vec<PanelId>,
    quick_search: Option<PanelId>,
    clock: PanelId,
    radiant_reserve: Option<PanelId>,
    dire_reserve: Option<PanelId>,
    revision: Option<u64>,
}

pub(crate) fn grid(
    stock: &mut Stock<'_>,
    heroes: &[Hero],
) -> Result<heatel::panorama::Layout, Error> {
    let mut layout = stock.layout("DOTAHeroGridNew")?;
    let snippet = |name: &str| {
        layout
            .snippets
            .iter()
            .find(|s| s.name == name)
            .map(|s| s.panel.clone())
            .ok_or_else(|| Error::MissingSnippet(name.into()))
    };
    let template = snippet("HeroCategory")?;
    let mut card = snippet("HeroCard")?;
    remove(
        &mut card,
        &[
            "MonsterHunterHeroAtlasProgressionOverlay",
            "MonsterHunterHeroAtlasProgressionCheck",
            "BottomRightIcons",
            "NewHeroOverlay",
            "PlaytestHeroOverlay",
            "HeroBadgeStatus",
            "AssignedStickerContainer",
        ],
    );
    let panel = root(&mut layout)?;
    panel
        .classes
        .extend(["ConfigType_Preset", "ConfigPreset_Attributes"].map(String::from));
    keep(panel, &["MainContents"]);
    keep(
        element(panel, "MainContents")?,
        &["GridCategories", "GridOverlay"],
    );
    if let Ok(overlay) = element(panel, "GridOverlay") {
        keep(overlay, &["QuickSearch"]);
    }
    let categories = element(panel, "GridCategories")?;
    let mut seen = BTreeSet::new();
    for (kind, name, icon) in [
        (Attribute::Strength, "Strength", "StrengthIcon"),
        (Attribute::Agility, "Agility", "AgilityIcon"),
        (Attribute::Intelligence, "Intelligence", "IntelligenceIcon"),
        (Attribute::Universal, "All", "BalanceIcon"),
    ] {
        let mut group = template.clone();
        group.id = Some(format!("Category{name}"));
        group
            .classes
            .extend(["HasCategoryIcon".into(), icon.into()]);
        let children = &mut element(&mut group, "HeroList")?.children;
        for hero in heroes.iter().filter(|hero| hero.attribute == kind) {
            if !seen.insert(hero.id) {
                return Err(Error::InvalidBinding("duplicate hero"));
            }
            let mut instance = card.clone();
            instance.id = Some(format!("Card{}", hero.id.get()));
            children.push(instance);
        }
        categories.children.push(group);
    }
    Ok(layout)
}

impl HeroPick {
    pub fn mount(mut stock: Stock<'_>, heroes: &[Hero]) -> Result<Self, Error> {
        let mut layout = stock.layout("DOTAHudPreGame")?;
        let cm_option_snippet = layout
            .snippets
            .iter()
            .find(|s| s.name == "CaptainsModeHeroPickOption")
            .map(|s| s.panel.clone());
        let tree = root(&mut layout)?;
        tree.classes.retain(|s| s != "Hidden");
        tree.classes
            .push("DOTA_GAMERULES_STATE_HERO_SELECTION".into());
        tree.classes.push("EndPregameIntro".into());
        keep(
            tree,
            &[
                "PreGameBackgroundImage",
                "PregameBGStatic",
                "PregameBG",
                "MainContents",
                "Header",
                "HeaderCaptainsMode",
                "DashboardButton",
                "SettingsRebornButton",
            ],
        );
        keep(element(tree, "MainContents")?, &["ScreenContainer"]);
        keep(element(tree, "ScreenContainer")?, &["HeroPickScreen"]);
        keep(
            element(tree, "HeroPickScreenContents")?,
            &[
                "MainHeroPickScreenContents",
                "CaptainsModeHeroPickScreenContents",
            ],
        );
        keep(
            element(tree, "HeroPickControls")?,
            &[
                "LockInButton",
                "CaptainsModeBecomeCaptainButton",
                "CaptainsModeSelectButton",
                "CaptainsModeBanButton",
            ],
        );
        remove(tree, &["HitBlocker", "BanButton"]);
        // Populate / assign deterministic IDs to the 10 stock team header slots (Radiant 0..5, Dire 5..10).
        for (team_id, base) in [("RadiantTeamPlayers", 0usize), ("DireTeamPlayers", 5usize)] {
            if let Ok(team_panel) = element(tree, team_id) {
                let mut idx = 0usize;
                for child in &mut team_panel.children {
                    if child.kind == "DOTAHudHeroPickingPlayer" && idx < 5 {
                        child.id = Some(format!("TeamPickSlot{}", base + idx));
                        idx += 1;
                    }
                }
                while idx < 5 {
                    team_panel.children.push(widget(
                        "DOTAHudHeroPickingPlayer",
                        format!("TeamPickSlot{}", base + idx),
                    ));
                    idx += 1;
                }
            }
        }
        // Populate CaptainsModeHeroPickOption1..5 from the stock snippet if present.
        if let Some(snippet) = cm_option_snippet
            && let Ok(options) = element(tree, "CaptainsModeHeroPickOptions")
        {
            for child in &mut options.children {
                if child.kind == "DOTAHeroPickingCaptainsModeHeroPickOption"
                    && child.children.is_empty()
                {
                    child.children.push(snippet.clone());
                }
            }
        }

        let mut document = Document::from(layout);
        document.register(grid(&mut stock, heroes)?)?;
        document.register(stock.layout("DOTAHeroInspect")?)?;
        if let Ok(mut player_slot) = stock.layout("DOTAHudHeroPickingPlayer") {
            if let Ok(slot_root) = root(&mut player_slot) {
                remove(
                    slot_root,
                    &[
                        "PickedParticlesContainer",
                        "EventLevelShield",
                        "HeroBadge",
                        "PlayerRank",
                        "MVPLastGameImage",
                        "NewPlayerIconPanel",
                        "GuidePlayerIconPanel",
                        "GuildTag",
                        "HeroGameplayUpdatesAlert",
                    ],
                );
            }
            document.register(player_slot)?;
        }
        if let Ok(cm_pb) = stock.layout("DOTAHeroPickingCaptainsModePicksBans") {
            document.register(cm_pb)?;
        }
        let mut ui = stock.mount(document)?;
        let button = ui.named("LockInButton")?;
        let cm_captain_button = ui.named("CaptainsModeBecomeCaptainButton")?;
        let cm_select_button = ui.named("CaptainsModeSelectButton")?;
        let cm_ban_button = ui.named("CaptainsModeBanButton")?;
        let clock = ui.named("ClockLabel")?;
        let radiant_reserve = ui.named("RadiantReserveTime").ok();
        let dire_reserve = ui.named("DireReserveTime").ok();
        let quick_search = ui.named("QuickSearch").ok();

        let mut team_slots = Vec::with_capacity(10);
        for i in 0..10 {
            if let Ok(slot) = ui.named(&format!("TeamPickSlot{i}")) {
                team_slots.push(slot);
            }
        }
        let mut cm_options = Vec::new();
        for i in 1..=5 {
            if let Ok(opt) = ui.named(&format!("CaptainsModeHeroPickOption{i}"))
                && let Ok(btn) = ui.resolve(opt, "CaptainsModeHeroPickButton")
            {
                cm_options.push((opt, btn));
            }
        }

        ui.set_token(
            ui.named("HeroSelectionText")?,
            Some(ui.token("DOTA_Hero_Selection_ChooseHero")?),
        )?;
        for category in ["Strength", "Agility", "Intelligence", "All"] {
            let id = ui.named(&format!("Category{category}"))?;
            let name = ui.token(&format!(
                "DOTA_HeroSelectorCategory_PrimaryAttribute_{category}"
            ))?;
            ui.string(id, "hero_category_name", UiText::Token(name))?;
        }
        let mut controls = Controls::new();
        let mut cards = Vec::with_capacity(heroes.len());
        for hero in heroes {
            let card = ui.named(&format!("Card{}", hero.id.get()))?;
            ui.bind_image(ui.resolve(card, "HeroImage")?, hero.portrait.clone())?;
            controls.bind(&mut ui, card, PickAction::Inspect(hero.id), 0)?;
            let display_lower = ui.locale.get(&hero.name).unwrap_or_default().to_lowercase();
            cards.push(HeroCard {
                id: hero.id,
                attribute: hero.attribute,
                name: hero.name.clone(),
                display_lower,
                portrait: hero.portrait.clone(),
                stats: hero.stats,
                panel: card,
            });
        }
        for (name, action) in [
            ("SettingsRebornButton", PickAction::Settings),
            ("DashboardButton", PickAction::Dashboard),
            ("CaptainsModeBecomeCaptainButton", PickAction::BecomeCaptain),
        ] {
            let panel = ui.named(name)?;
            controls.bind(&mut ui, panel, action, 0)?;
        }
        ui.set_enabled(button, false)?;
        ui.set_enabled(cm_select_button, false)?;
        ui.set_enabled(cm_ban_button, false)?;
        ui.flush();
        Ok(Self {
            ui,
            button,
            cm_captain_button,
            cm_select_button,
            cm_ban_button,
            cm_options,
            team_slots,
            quick_search,
            clock,
            radiant_reserve,
            dire_reserve,
            cards,
            controls,
            revision: None,
        })
    }

    pub fn action(&self, target: Target) -> Option<PickAction> {
        self.controls.resolve(&self.ui, target)
    }

    pub fn card(&self, hero: HeroId) -> Option<PanelId> {
        self.cards.iter().find(|c| c.id == hero).map(|c| c.panel)
    }

    pub fn bind(&mut self, at: UiTime, state: PickView<'_>) -> Result<Work, Error> {
        if at < self.ui.time() {
            return Err(Error::TimeRegression);
        }
        if state.availability.len() != self.cards.len() {
            return Err(Error::InvalidBinding("incomplete hero availability"));
        }
        let selected = self.cards.iter().find(|c| Some(c.id) == state.inspected);
        if selected.is_none() && (state.inspected.is_some() || state.can_lock) {
            return Err(Error::InvalidBinding("invalid inspected hero"));
        }
        let ui = &mut self.ui;
        if self.revision != Some(state.revision) {
            let query = state.search_query.trim().to_lowercase();
            for (card, &fact) in self.cards.iter().zip(state.availability) {
                let matches_search = query.is_empty() || card.display_lower.contains(&query);
                ui.set_visible(card.panel, matches_search)?;
                ui.toggle(card.panel, "Banned", fact == Availability::Banned)?;
                ui.toggle(card.panel, "AlreadyPicked", fact == Availability::Picked)?;
                ui.toggle(card.panel, "Unavailable", fact == Availability::Unavailable)?;
                ui.set_selected(card.panel, Some(card.id) == state.inspected)?;
                ui.set_enabled(
                    card.panel,
                    matches_search && fact == Availability::Available,
                )?;
            }
            if let Some(qs) = self.quick_search {
                let text = (!state.search_query.is_empty())
                    .then(|| PlayerText::new(state.search_query).ok())
                    .flatten()
                    .map(UiText::Player);
                ui.native_text(qs, text)?;
                ui.set_visible(qs, !state.search_query.is_empty())?;
            }

            let stage = state
                .captains
                .as_ref()
                .map_or(DraftStage::AllPick, |cm| cm.stage);
            let is_cm = !matches!(stage, DraftStage::AllPick);
            let needs_captain = matches!(
                stage,
                DraftStage::CaptainsCaptainPick {
                    team_needs_captain: true
                }
            );
            let is_cm_ban = matches!(stage, DraftStage::CaptainsBan { .. });
            let is_cm_select = matches!(stage, DraftStage::CaptainsPick { .. });
            let is_cm_assign = matches!(stage, DraftStage::CaptainsHeroAssign);
            let local_is_captain = matches!(
                stage,
                DraftStage::CaptainsBan {
                    local_is_captain: true,
                    ..
                } | DraftStage::CaptainsPick {
                    local_is_captain: true,
                    ..
                }
            );
            let local_team_active = matches!(
                stage,
                DraftStage::CaptainsBan {
                    local_team_active: true,
                    ..
                } | DraftStage::CaptainsPick {
                    local_team_active: true,
                    ..
                }
            );
            let inspected_banned = state.inspected.is_some_and(|id| {
                self.cards
                    .iter()
                    .zip(state.availability)
                    .any(|(c, &f)| c.id == id && f == Availability::Banned)
            });

            for (name, active) in [
                ("LocalPlayerInControl", !state.locked),
                ("InspectingHero", selected.is_some()),
                ("InspectedHeroAvailableToPick", state.can_lock),
                ("InspectedHeroBanned", inspected_banned),
                ("HasSelectedHero", state.locked),
                ("CaptainsModeHeroPicking", is_cm),
                ("LocalTeamNeedsCaptain", needs_captain),
                ("LocalPlayerIsCaptain", local_is_captain),
                ("LocalTeamIsActive", local_team_active),
                ("IsCaptainsModeBanPhase", is_cm_ban),
                ("IsCaptainsModeSelectPhase", is_cm_select),
                ("IsCaptainsModePickPhase", is_cm_assign),
                (
                    "NextCaptainActionIsBan",
                    is_cm_ban && local_is_captain && local_team_active,
                ),
                (
                    "NextCaptainActionIsSelect",
                    is_cm_select && local_is_captain && local_team_active,
                ),
            ] {
                ui.toggle(ui.root(), name, active)?;
            }
            let inspect = ui.named("HeroInspect")?;
            ui.toggle(inspect, "NoHeroesSelected", selected.is_none())?;
            bind_inspect_classes(ui, inspect, selected)?;

            // All Pick / HeroAssign Lock-In button.
            ui.set_enabled(self.button, !is_cm && state.can_lock && !state.locked)?;
            // Captains Mode action buttons.
            ui.set_enabled(self.cm_captain_button, needs_captain)?;
            let can_cm_ban = is_cm_ban && local_is_captain && local_team_active && state.can_lock;
            let can_cm_select =
                is_cm_select && local_is_captain && local_team_active && state.can_lock;
            ui.set_enabled(self.cm_ban_button, can_cm_ban)?;
            ui.set_enabled(self.cm_select_button, can_cm_select)?;

            if let Some(card) = selected {
                ui.string(
                    ui.root(),
                    "inspect_hero_id",
                    UiText::Token(card.name.clone()),
                )?;
                if let Some(stats) = card.stats {
                    bind_inspect_stats(ui, inspect, stats)?;
                }
                if let Ok(hero_movie) = ui.named("HeroMovie") {
                    ui.bind_image(hero_movie, card.portrait.clone())?;
                }
                if let Ok(icon) = ui.named("CaptainsModeSelectButtonHeroIcon") {
                    ui.bind_image(icon, card.portrait.clone())?;
                }
                if let Ok(icon) = ui.named("CaptainsModeBanButtonHeroIcon") {
                    ui.bind_image(icon, card.portrait.clone())?;
                }
                self.controls
                    .bind(ui, self.button, PickAction::LockIn(card.id), state.revision)?;
                self.controls.bind(
                    ui,
                    self.cm_ban_button,
                    PickAction::CmBan(card.id),
                    state.revision,
                )?;
                self.controls.bind(
                    ui,
                    self.cm_select_button,
                    PickAction::CmPick(card.id),
                    state.revision,
                )?;
            } else {
                ui.bind_action(self.button, None)?;
                ui.bind_action(self.cm_ban_button, None)?;
                ui.bind_action(self.cm_select_button, None)?;
            }

            if needs_captain {
                self.controls.bind(
                    ui,
                    self.cm_captain_button,
                    PickAction::BecomeCaptain,
                    state.revision,
                )?;
            }

            // Captains Mode HeroAssign drafted-hero option buttons.
            let drafted = state
                .captains
                .as_ref()
                .map_or(&[][..], |cm| cm.local_team_picks);
            for (idx, &(opt, btn)) in self.cm_options.iter().enumerate() {
                if let Some((hero_id, hero_name, available)) = drafted.get(idx) {
                    ui.toggle(opt, "AvailableToPick", *available && !state.locked)?;
                    ui.toggle(opt, "PlayerLocked", !*available)?;
                    ui.string(opt, "hero_id", UiText::Token(hero_name.clone()))?;
                    ui.set_enabled(btn, *available && !state.locked)?;
                    self.controls
                        .bind(ui, btn, PickAction::LockIn(*hero_id), state.revision)?;
                } else {
                    ui.toggle(opt, "AvailableToPick", false)?;
                    ui.toggle(opt, "PlayerLocked", false)?;
                    ui.set_enabled(btn, false)?;
                    ui.bind_action(btn, None)?;
                }
            }

            // Bind the 10 team header slots (0..5 Radiant, 5..10 Dire).
            for (idx, &slot_panel) in self.team_slots.iter().enumerate() {
                let slot = state.slots.get(idx);
                let is_captain = slot.is_some_and(|s| s.captain);
                ui.toggle(
                    slot_panel,
                    "IsLocalPlayerPawn",
                    slot.is_some_and(|s| s.local),
                )?;
                ui.toggle(slot_panel, "IsCaptain", is_captain)?;
                if let Ok(hero_img) = ui.resolve(slot_panel, "HeroImage") {
                    let img = slot.and_then(|s| s.hero.as_ref().and_then(|(_, i)| i.clone()));
                    ui.bind_image(hero_img, img)?;
                }
                if let Some(player) = slot.and_then(|s| s.player.clone()) {
                    ui.string(slot_panel, "player_name", UiText::Player(player))?;
                }
                if let Some((hero_tok, _)) = slot.and_then(|s| s.hero.as_ref()) {
                    ui.string(slot_panel, "hero_id", UiText::Token(hero_tok.clone()))?;
                }
            }

            self.revision = Some(state.revision);
        }

        if let Some(cm) = &state.captains {
            if let Some(r) = self.radiant_reserve {
                ui.native_text(r, Some(UiText::Clock(cm.radiant_reserve_seconds as i32)))?;
            }
            if let Some(d) = self.dire_reserve {
                ui.native_text(d, Some(UiText::Clock(cm.dire_reserve_seconds as i32)))?;
            }
        }
        ui.native_text(self.clock, Some(UiText::Unsigned(state.remaining_seconds)))?;
        ui.present(at)
    }
}

fn bind_inspect_classes(
    ui: &mut Ui,
    inspect: PanelId,
    selected: Option<&HeroCard>,
) -> Result<(), Error> {
    let attr = selected.map(|c| c.attribute);
    let complexity = selected.and_then(|c| c.stats).map_or(0, |s| s.complexity);
    for (class, active) in [
        ("InspectHeroStrength", attr == Some(Attribute::Strength)),
        ("InspectHeroAgility", attr == Some(Attribute::Agility)),
        (
            "InspectHeroIntelligence",
            attr == Some(Attribute::Intelligence),
        ),
        ("InspectHeroAll", attr == Some(Attribute::Universal)),
        ("InspectHeroComplexity1", complexity == 1),
        ("InspectHeroComplexity2", complexity == 2),
        ("InspectHeroComplexity3", complexity == 3),
    ] {
        for target in [ui.root(), inspect] {
            set_optional_class(ui.toggle(target, class, active))?;
        }
    }
    Ok(())
}

fn bind_inspect_stats(ui: &mut Ui, inspect: PanelId, stats: HeroInspectStats) -> Result<(), Error> {
    let str_base = stats.base_str.to_string();
    let str_gain = format_tenths(stats.str_per_level_tenths);
    let agi_base = stats.base_agi.to_string();
    let agi_gain = format_tenths(stats.agi_per_level_tenths);
    let int_base = stats.base_int.to_string();
    let int_gain = format_tenths(stats.int_per_level_tenths);
    let armor = format_tenths(stats.armor_tenths);
    let attack_rate = format_hundredths_trimmed(stats.attack_rate_hundredths);
    let health_regen = format_tenths(stats.health_regen_tenths);
    let mana_regen = format_tenths(stats.mana_regen_tenths);
    let attack_type = if stats.melee { "Melee" } else { "Ranged" };

    for (key, value) in [
        ("base_str", str_base.as_str()),
        ("str_per_level", str_gain.as_str()),
        ("base_agi", agi_base.as_str()),
        ("agi_per_level", agi_gain.as_str()),
        ("base_int", int_base.as_str()),
        ("int_per_level", int_gain.as_str()),
        ("armor", armor.as_str()),
        ("attack_rate", attack_rate.as_str()),
        ("inspected_hero_attack_type", attack_type),
        ("health_regen", health_regen.as_str()),
        ("mana_regen", mana_regen.as_str()),
    ] {
        let text = UiText::Player(PlayerText::new(value)?);
        set_optional_var(ui.string(inspect, key, text))?;
    }
    for (key, value) in [
        ("max_health", stats.max_health),
        ("max_mana", stats.max_mana),
        ("damage", stats.damage),
        ("movement_speed", stats.movement_speed),
        ("base_attack_speed", stats.base_attack_speed),
        ("attack_range", stats.attack_range),
    ] {
        set_optional_var(ui.number(inspect, key, value))?;
    }
    Ok(())
}

fn format_tenths(tenths: i32) -> String {
    let sign = if tenths < 0 { "-" } else { "" };
    let abs = tenths.unsigned_abs();
    format!("{sign}{}.{}", abs / 10, abs % 10)
}

fn format_hundredths_trimmed(hundredths: i32) -> String {
    let sign = if hundredths < 0 { "-" } else { "" };
    let abs = hundredths.unsigned_abs();
    let whole = abs / 100;
    let frac = abs % 100;
    if frac == 0 {
        format!("{sign}{whole}")
    } else if frac.is_multiple_of(10) {
        format!("{sign}{whole}.{}", frac / 10)
    } else {
        format!("{sign}{whole}.{frac:02}")
    }
}

fn set_optional_class(result: Result<(), Error>) -> Result<(), Error> {
    match result {
        Ok(()) | Err(Error::UnknownClass(_)) => Ok(()),
        Err(err) => Err(err),
    }
}

fn set_optional_var(result: Result<(), Error>) -> Result<(), Error> {
    match result {
        Ok(()) | Err(Error::MissingVariable(_)) => Ok(()),
        Err(err) => Err(err),
    }
}
