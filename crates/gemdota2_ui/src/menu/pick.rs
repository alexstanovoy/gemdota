use super::{Controls, remove};
use crate::{
    Document, Error, Image, LocKey, PanelId, PlayerText, Stock, Target, Ui, UiText, UiTime, Work,
    hud::{Channel, HeroId, Message},
    stock::{element, root, widget},
};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Attribute {
    Strength,
    Agility,
    Intelligence,
    Universal,
}

/// Stock Dota hero roles in `HeroPickTeamComposition` / `npc_heroes.txt` order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum HeroRole {
    Carry = 0,
    Support = 1,
    Nuker = 2,
    Disabler = 3,
    Jungler = 4,
    Durable = 5,
    Escape = 6,
    Pusher = 7,
    Initiator = 8,
}

impl HeroRole {
    pub const COUNT: usize = 9;

    pub fn from_kv_name(name: &str) -> Option<Self> {
        match name.trim() {
            "Carry" => Some(Self::Carry),
            "Support" => Some(Self::Support),
            "Nuker" => Some(Self::Nuker),
            "Disabler" => Some(Self::Disabler),
            "Jungler" => Some(Self::Jungler),
            "Durable" => Some(Self::Durable),
            "Escape" => Some(Self::Escape),
            "Pusher" => Some(Self::Pusher),
            "Initiator" => Some(Self::Initiator),
            _ => None,
        }
    }
}

/// Interactive footer filter buttons in stock `DOTAHeroGridNew`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum HeroFilter {
    Carry,
    Support,
    Complexity(u8),
    Melee,
    Ranged,
    Disabler,
    Durable,
    Escape,
    Initiator,
    Nuker,
    Pusher,
}

const FILTER_BUTTONS: [(&str, HeroFilter); 13] = [
    ("CarryButton", HeroFilter::Carry),
    ("SupportButton", HeroFilter::Support),
    ("Complexity1Button", HeroFilter::Complexity(1)),
    ("Complexity2Button", HeroFilter::Complexity(2)),
    ("Complexity3Button", HeroFilter::Complexity(3)),
    ("MeleeButton", HeroFilter::Melee),
    ("RangedButton", HeroFilter::Ranged),
    ("DisablerButton", HeroFilter::Disabler),
    ("DurableButton", HeroFilter::Durable),
    ("EscapeButton", HeroFilter::Escape),
    ("InitiatorButton", HeroFilter::Initiator),
    ("NukerButton", HeroFilter::Nuker),
    ("PusherButton", HeroFilter::Pusher),
];

const TEAM_COMP_ROLES: [(&str, HeroRole, usize); 8] = [
    ("DOTA_HeroRole_Carry", HeroRole::Carry, 0),
    ("DOTA_HeroRole_Support", HeroRole::Support, 0),
    ("DOTA_HeroRole_Nuker", HeroRole::Nuker, 0),
    ("DOTA_HeroRole_Disabler", HeroRole::Disabler, 0),
    ("DOTA_HeroRole_Jungler", HeroRole::Jungler, 1),
    ("DOTA_HeroRole_Durable", HeroRole::Durable, 1),
    ("DOTA_HeroRole_Escape", HeroRole::Escape, 1),
    ("DOTA_HeroRole_Pusher", HeroRole::Pusher, 1),
];

const PREGAME_CHAT_CAPACITY: usize = 16;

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
    pub roles: [u8; HeroRole::COUNT],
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
    Random,
    ToggleFilter(HeroFilter),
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
    hero_descriptions: BTreeMap<HeroId, LocKey>,
    hero_abilities: BTreeMap<HeroId, Vec<Image>>,
    similar_icons: BTreeMap<HeroId, [Option<Image>; 3]>,
    inspect_abilities: Vec<PanelId>,
    active_filters: Vec<HeroFilter>,
    filter_buttons: Vec<(HeroFilter, PanelId)>,
    controls: Controls<PickAction>,
    button: PanelId,
    random_button: Option<PanelId>,
    cm_captain_button: PanelId,
    cm_select_button: PanelId,
    cm_ban_button: PanelId,
    cm_options: Vec<(PanelId, PanelId)>,
    team_slots: Vec<PanelId>,
    team_comp: Option<PanelId>,
    team_comp_rows: Vec<(HeroRole, PanelId)>,
    chat_input: Option<PanelId>,
    chat_prompt: Option<PanelId>,
    chat_rows: Vec<(PanelId, Option<Message>)>,
    quick_search: Option<PanelId>,
    clock: PanelId,
    selection_text: PanelId,
    radiant_reserve: Option<PanelId>,
    dire_reserve: Option<PanelId>,
    revision: Option<u64>,
    last_availability: Vec<Availability>,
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
    // Keep full #MainContents + #Footer (#ArrangeContainer + #Filters), removing only strictly
    // nonexistent Valve monetization/event overlays and custom-grid edit mode chrome.
    remove(
        panel,
        &[
            "LoadingOverlay",
            "FailedToLoadOverlay",
            "PlusRestrictedOverlay",
            "RolesOverlay",
            "MissingHeroesOverlay",
            "PlusCategory",
            "BattlePassCategory",
            "GuildCategory",
            "EventsCategory",
            "StickersCategory",
            "MonsterHunterContainer",
            "OverworldContainer",
            "EditModeControls",
            "EditCurrentConfigButton",
        ],
    );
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

fn prepare_team_composition(stock: &mut Stock<'_>) -> Result<heatel::panorama::Layout, Error> {
    let mut layout = stock.layout("DOTAHeroPickingTeamComposition")?;
    let role_row = layout
        .snippets
        .iter()
        .find(|s| s.name == "RoleRow")
        .map(|s| s.panel.clone());
    let tree = root(&mut layout)?;
    if let Some(row_tpl) = role_row
        && let Ok(cols_container) = element(tree, "RoleColumnContainer")
    {
        for (idx, (_, _, col_idx)) in TEAM_COMP_ROLES.iter().enumerate() {
            if let Some(col) = cols_container.children.get_mut(*col_idx) {
                let mut row = row_tpl.clone();
                row.id = Some(format!("TeamCompRoleRow{idx}"));
                col.children.push(row);
            }
        }
    }
    Ok(layout)
}

fn prepare_pregame_chat(stock: &mut Stock<'_>) -> Result<heatel::panorama::Layout, Error> {
    let mut chat = stock.layout("DOTAChat")?;
    let tree = root(&mut chat)?;
    remove(
        tree,
        &[
            "ChatHeaderPanel",
            "ParticipantArea",
            "ChatHelpPanel",
            "ChatTabOptions",
            "ChatEmoticonButton",
            "ChatTabReadyCheckButton",
            "ChatTabShareButton",
            "ChatTabHelpButton",
            "ChatOverlayPanel",
            "ChatFooter",
            "ChatTotalMissed",
        ],
    );
    let lines = element(tree, "ChatLinesPanel")?;
    for n in 0..PREGAME_CHAT_CAPACITY {
        let mut line = widget("Label", format!("ChatLine{n}"));
        line.classes.push("ChatLine".into());
        lines.children.push(line);
    }
    Ok(chat)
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
        tree.classes.extend([
            "DOTA_GAMERULES_STATE_HERO_SELECTION".into(),
            "EndPregameIntro".into(),
            "AllDraftMode".into(),
            "BothPicking".into(),
            "RandomingEnabled".into(),
            "LocalPlayerIsRadiant".into(),
        ]);
        if let Ok(bg) = element(tree, "PregameBG")
            && !bg.classes.iter().any(|c| c == "SceneLoaded")
        {
            bg.classes.push("SceneLoaded".into());
        }
        // Keep full stock DOTAHudPreGame structure (Header + TitlesContainer + HeroGrid with Footer
        // + HeroInspect + PickControls + BottomPanelsContainer with Minimap, TeamComposition, and
        // PreGameChat), removing only strictly nonexistent Valve monetization/online/debug chrome
        // and inactive full-screen transition overlays.
        remove(
            tree,
            &[
                "HitBlocker",
                "SettingsButton",
                "FriendsAndFoes",
                "BattlePassContainer",
                "PlusChallengeContainer",
                "SetPreviewControls",
                "StrategyScreen",
                "PlayerDraftScreen",
                "TeamPicker",
                "WaitingForMapLoad",
                "ToGameTransition",
                "PreConnectContainer",
                "ConnectingLabelContainer",
                "ConnectionFailed",
                "NemesticeBG",
                "VersusScreen2",
                "SpectateHeroSelection",
                "AbilityDraft",
                "RandomConfirm",
                "DebugInfoBlock",
                "HeroPickViewStrategy",
                "BacktoHeroGrid",
                "RadiantCoachPlayer",
                "DireCoachPlayer",
                "NemesticeLogo",
                "MutationInfo",
            ],
        );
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
        let mut inspect_layout = stock.layout("DOTAHeroInspect")?;
        if let Ok(inspect_root) = root(&mut inspect_layout)
            && let Ok(abilities_box) = element(inspect_root, "HeroAbilities")
            && abilities_box.children.is_empty()
        {
            for idx in 0..6 {
                abilities_box
                    .children
                    .push(widget("DOTAAbilityImage", format!("InspectAbility{idx}")));
            }
        }
        document.register(inspect_layout)?;
        if let Ok(simple_desc) = stock.layout("DOTASimpleHeroDescription") {
            document.register(simple_desc)?;
        }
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
        if let Ok(mut minimap) = stock.layout("DOTAHeroPickingMinimap") {
            if let Ok(mm_root) = root(&mut minimap) {
                // Keep LaneGlows hidden until a lane hitbox is hovered.
                remove(mm_root, &["LaneGlows"]);
            }
            document.register(minimap)?;
        }
        if let Ok(team_comp) = prepare_team_composition(&mut stock) {
            document.register(team_comp)?;
        }
        if let Ok(chat) = prepare_pregame_chat(&mut stock) {
            document.register(chat)?;
        }
        let mut ui = stock.mount(document)?;
        let button = ui.named("LockInButton")?;
        let random_button = ui.named("RandomButton").ok();
        let cm_captain_button = ui.named("CaptainsModeBecomeCaptainButton")?;
        let cm_select_button = ui.named("CaptainsModeSelectButton")?;
        let cm_ban_button = ui.named("CaptainsModeBanButton")?;
        let clock = ui.named("ClockLabel")?;
        let selection_text = ui.named("HeroSelectionText")?;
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

        // Bind header game mode & draft phase subtitles + grid arrange label.
        ui.set_token(
            selection_text,
            Some(ui.token("DOTA_Hero_Selection_ChooseHero")?),
        )?;
        if let Ok(tok) = ui.token("game_mode_22") {
            set_optional_var(ui.string(ui.root(), "game_mode", UiText::Token(tok)))?;
        }
        if let Ok(tok) = ui.token("DOTA_Hero_Selection_AllPick_PickPhase_Label") {
            set_optional_var(ui.string(ui.root(), "all_draft_phase_name", UiText::Token(tok)))?;
        }
        if let Ok(grid_panel) = ui.named("HeroGrid") {
            let arrange_text = ui
                .token("DOTA_HeroGrid_Preset_Attributes")
                .map(UiText::Token)
                .unwrap_or_else(|_| {
                    UiText::Player(PlayerText::new("Attributes").expect("valid label"))
                });
            set_optional_var(ui.string(grid_panel, "selected_config_name", arrange_text))?;
        }
        let mut inspect_abilities = Vec::with_capacity(6);
        if let Ok(abilities_box) = ui.named("HeroAbilities") {
            for idx in 0..6 {
                if let Ok(slot) = ui.resolve(abilities_box, &format!("InspectAbility{idx}")) {
                    ui.set_visible(slot, false)?;
                    inspect_abilities.push(slot);
                }
            }
        }
        if let Ok(desc_panel) = ui.named("HeroSimpleDescription") {
            set_optional_var(ui.string(
                desc_panel,
                "hero_desc1",
                UiText::Player(PlayerText::new("").expect("empty desc")),
            ))?;
        }

        // Bind Team Composition role row titles and initial counts.
        let team_comp = ui.named("HeroPickTeamComposition").ok();
        let mut team_comp_rows = Vec::new();
        if let Some(comp) = team_comp {
            for (idx, &(tok_name, role, _)) in TEAM_COMP_ROLES.iter().enumerate() {
                if let Ok(row) = ui.resolve(comp, &format!("TeamCompRoleRow{idx}")) {
                    if let Ok(tok) = ui.token(tok_name) {
                        set_optional_var(ui.string(row, "role_name", UiText::Token(tok)))?;
                    }
                    team_comp_rows.push((role, row));
                }
            }
            set_optional_var(ui.number(comp, "melee_count", 0))?;
            set_optional_var(ui.number(comp, "ranged_count", 0))?;
        }

        // Bind PreGameChat (`DOTAChat.PreGameChat`).
        let mut chat_input = None;
        let mut chat_prompt = None;
        let mut chat_rows = Vec::new();
        if let Ok(chat_host) = ui.named("Chat") {
            if let Ok(input) = ui.resolve(chat_host, "ChatInput") {
                chat_input = Some(input);
            }
            if let Ok(prompt) = ui.resolve(chat_host, "ChatTargetLabel") {
                if let Ok(tok) = ui.token("DOTA_ChatTarget_Prompt_Default") {
                    ui.set_token(prompt, Some(tok))?;
                }
                if let Ok(target_tok) = ui.token("DOTA_ChatTarget_GameAllies") {
                    set_optional_var(ui.string(prompt, "target", UiText::Token(target_tok)))?;
                }
                chat_prompt = Some(prompt);
            }
            for n in 0..PREGAME_CHAT_CAPACITY {
                if let Ok(row_id) = ui.resolve(chat_host, &format!("ChatLine{n}")) {
                    ui.set_visible(row_id, false)?;
                    chat_rows.push((row_id, None));
                }
            }
        }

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
        let mut filter_buttons = Vec::new();
        for &(btn_id, filter) in &FILTER_BUTTONS {
            if let Ok(panel) = ui.named(btn_id) {
                controls.bind(&mut ui, panel, PickAction::ToggleFilter(filter), 0)?;
                filter_buttons.push((filter, panel));
            }
        }
        if let Some(rand_btn) = random_button {
            controls.bind(&mut ui, rand_btn, PickAction::Random, 0)?;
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
            cards,
            hero_descriptions: BTreeMap::new(),
            hero_abilities: BTreeMap::new(),
            similar_icons: BTreeMap::new(),
            inspect_abilities,
            active_filters: Vec::new(),
            filter_buttons,
            controls,
            button,
            random_button,
            cm_captain_button,
            cm_select_button,
            cm_ban_button,
            cm_options,
            team_slots,
            team_comp,
            team_comp_rows,
            chat_input,
            chat_prompt,
            chat_rows,
            quick_search,
            clock,
            selection_text,
            radiant_reserve,
            dire_reserve,
            revision: None,
            last_availability: Vec::new(),
        })
    }

    pub fn action(&self, target: Target) -> Option<PickAction> {
        self.controls.resolve(&self.ui, target)
    }

    pub fn card(&self, hero: HeroId) -> Option<PanelId> {
        self.cards.iter().find(|c| c.id == hero).map(|c| c.panel)
    }

    pub fn set_hero_description(&mut self, hero: HeroId, desc: LocKey) {
        self.hero_descriptions.insert(hero, desc);
    }

    pub fn set_hero_abilities(&mut self, hero: HeroId, icons: Vec<Image>) {
        self.hero_abilities.insert(hero, icons);
    }

    pub fn set_similar_hero_icons(&mut self, hero: HeroId, icons: [Option<Image>; 3]) {
        self.similar_icons.insert(hero, icons);
    }

    pub fn active_filters(&self) -> &[HeroFilter] {
        &self.active_filters
    }

    pub fn toggle_filter(&mut self, filter: HeroFilter) {
        if let Some(pos) = self.active_filters.iter().position(|&f| f == filter) {
            self.active_filters.remove(pos);
        } else {
            // Mutually exclusive pairs: Melee/Ranged and Complexity 1/2/3.
            match filter {
                HeroFilter::Melee => self.active_filters.retain(|&f| f != HeroFilter::Ranged),
                HeroFilter::Ranged => self.active_filters.retain(|&f| f != HeroFilter::Melee),
                HeroFilter::Complexity(_) => self
                    .active_filters
                    .retain(|f| !matches!(f, HeroFilter::Complexity(_))),
                _ => {}
            }
            self.active_filters.push(filter);
        }
        self.revision = None;
    }

    #[must_use]
    pub fn chat_focused(&self) -> bool {
        self.chat_input
            .is_some_and(|input| self.ui.focused() == Some(input))
    }

    pub fn focus_chat(&mut self, focused: bool) {
        let target = focused.then_some(self.chat_input).flatten();
        let result = self.ui.set_focus(target);
        debug_assert!(result.is_ok(), "chat input handle belongs to HeroPick UI");
    }

    #[must_use]
    pub fn random_available(&self) -> Option<HeroId> {
        self.cards
            .iter()
            .zip(self.last_availability.iter())
            .find(|(_, av)| **av == Availability::Available)
            .map(|(card, _)| card.id)
    }

    /// Bind pre-game team chat lines and the current input draft into stock `DOTAChat.PreGameChat`.
    pub fn bind_chat(&mut self, messages: &[Message], draft: Option<&str>) -> Result<(), Error> {
        let ui = &mut self.ui;
        if let Some(prompt) = self.chat_prompt
            && let Ok(target_tok) = ui.token("DOTA_ChatTarget_GameAllies")
        {
            set_optional_var(ui.string(prompt, "target", UiText::Token(target_tok)))?;
        }
        if let Some(input) = self.chat_input {
            let draft_text = draft
                .filter(|s| !s.is_empty())
                .and_then(|s| PlayerText::new(s).ok())
                .map(UiText::Player);
            ui.native_text(input, draft_text)?;
        }
        let start = messages.len().saturating_sub(self.chat_rows.len());
        let window = &messages[start..];
        for ((id, old), message) in self
            .chat_rows
            .iter_mut()
            .zip(window.iter().map(Some).chain(std::iter::repeat(None)))
        {
            if old.as_ref() == message {
                if message.is_none() {
                    break;
                }
                continue;
            }
            ui.set_visible(*id, message.is_some())?;
            if let Some(msg) = message {
                let channel_tok = match msg.channel {
                    Channel::Allies => "DOTA_ChatTarget_GameAllies",
                    Channel::All => "DOTA_ChatTarget_GameAll",
                    Channel::Spectator => "DOTA_ChatTarget_GameSpectator",
                };
                if let Ok(tok) = ui.token("DOTA_ChatMessage_Default") {
                    ui.set_token(*id, Some(tok))?;
                }
                if let Ok(tok) = ui.token(channel_tok) {
                    ui.string(*id, "target", UiText::Token(tok))?;
                }
                for key in ["event_crest", "battle_cup_icon", "new_player_icon"] {
                    set_optional_var(ui.string(*id, key, UiText::Player(PlayerText::default())))?;
                }
                ui.string(*id, "persona", UiText::Player(msg.sender.clone()))?;
                ui.string(*id, "message", UiText::Player(msg.body.clone()))?;
                ui.toggle(*id, "Expired", false)?;
            } else {
                ui.set_token(*id, None)?;
            }
            *old = message.cloned();
        }
        Ok(())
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
            self.last_availability = state.availability.to_vec();
            let query = state.search_query.trim().to_lowercase();
            for &(filter, btn_panel) in &self.filter_buttons {
                ui.set_selected(btn_panel, self.active_filters.contains(&filter))?;
            }
            for (card, &fact) in self.cards.iter().zip(state.availability) {
                let matches_search = query.is_empty() || card.display_lower.contains(&query);
                let matches_filter = hero_matches_filters(card, &self.active_filters);
                ui.set_visible(card.panel, matches_search)?;
                ui.toggle(card.panel, "Filtered", !matches_filter)?;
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
            let local_is_dire = state
                .slots
                .iter()
                .enumerate()
                .find(|(_, s)| s.local)
                .is_some_and(|(idx, _)| idx >= 5);

            // Stage/phase header banner and subtitle tokens.
            let mode_tok = if is_cm { "game_mode_2" } else { "game_mode_22" };
            if let Ok(tok) = ui.token(mode_tok) {
                set_optional_var(ui.string(ui.root(), "game_mode", UiText::Token(tok)))?;
            }
            let (phase_label_tok, banner_tok) = match stage {
                DraftStage::AllPick => (
                    "DOTA_Hero_Selection_AllPick_PickPhase_Label",
                    "DOTA_Hero_Selection_ChooseHero",
                ),
                DraftStage::CaptainsIntro | DraftStage::CaptainsCaptainPick { .. } => (
                    "DOTA_Hero_Selection_AllPick_PickPhase_Label",
                    "DOTA_Hero_Selection_CaptainsMode_ChooseCaptain",
                ),
                DraftStage::CaptainsBan {
                    local_team_active: true,
                    ..
                } => (
                    "DOTA_Hero_Selection_AllPick_BanPhase_Label",
                    "DOTA_Hero_Selection_CaptainsMode_YouBan",
                ),
                DraftStage::CaptainsBan { .. } => (
                    "DOTA_Hero_Selection_AllPick_BanPhase_Label",
                    "DOTA_Hero_Selection_CaptainsMode_TheyBan",
                ),
                DraftStage::CaptainsPick {
                    local_team_active: true,
                    ..
                } => (
                    "DOTA_Hero_Selection_AllPick_PickPhase_Label",
                    "DOTA_Hero_Selection_CaptainsMode_YouSelect",
                ),
                DraftStage::CaptainsPick { .. } => (
                    "DOTA_Hero_Selection_AllPick_PickPhase_Label",
                    "DOTA_Hero_Selection_CaptainsMode_TheySelect",
                ),
                DraftStage::CaptainsHeroAssign => (
                    "DOTA_Hero_Selection_AllPick_PickPhase_Label",
                    "DOTA_Hero_Selection_ChooseHero",
                ),
            };
            if let Ok(tok) = ui.token(phase_label_tok) {
                set_optional_var(ui.string(ui.root(), "all_draft_phase_name", UiText::Token(tok)))?;
            }
            if let Ok(tok) = ui.token(banner_tok) {
                ui.set_token(self.selection_text, Some(tok))?;
            }

            let can_random =
                !is_cm && !state.locked && state.availability.contains(&Availability::Available);
            for (name, active) in [
                ("AllDraftMode", !is_cm),
                ("BothPicking", !is_cm),
                (
                    "RadiantPicking",
                    is_cm && !local_is_dire && local_team_active,
                ),
                ("DirePicking", is_cm && local_is_dire && local_team_active),
                ("LocalPlayerIsRadiant", !local_is_dire),
                ("LocalPlayerIsDire", local_is_dire),
                ("RandomingEnabled", can_random),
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
            // Show Radiant/Dire pick pips in All Pick header subtitle.
            for pip in 1..=5 {
                let rad_picked = state.slots.get(pip - 1).is_some_and(|s| s.hero.is_some());
                let dire_picked = state
                    .slots
                    .get(5 + pip - 1)
                    .is_some_and(|s| s.hero.is_some());
                if let Ok(p) = ui.named(&format!("RadiantPip{pip}")) {
                    ui.toggle(p, "Hidden", is_cm || rad_picked)?;
                }
                if let Ok(p) = ui.named(&format!("DirePip{pip}")) {
                    ui.toggle(p, "Hidden", is_cm || dire_picked)?;
                }
            }
            let inspect = ui.named("HeroInspect")?;
            ui.toggle(inspect, "NoHeroesSelected", selected.is_none())?;
            bind_inspect_classes(ui, inspect, selected)?;

            // All Pick / HeroAssign Lock-In and Random buttons.
            ui.set_enabled(self.button, !is_cm && state.can_lock && !state.locked)?;
            if let Some(rand_btn) = self.random_button {
                ui.set_enabled(rand_btn, can_random)?;
            }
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
                let ability_list = self.hero_abilities.get(&card.id);
                for (idx, &slot) in self.inspect_abilities.iter().enumerate() {
                    let icon = ability_list.and_then(|list| list.get(idx)).cloned();
                    ui.bind_image(slot, icon.clone())?;
                    ui.set_visible(slot, icon.is_some())?;
                }
                if let Ok(desc_panel) = ui.named("HeroSimpleDescription") {
                    let desc_text = self
                        .hero_descriptions
                        .get(&card.id)
                        .cloned()
                        .map(UiText::Token)
                        .unwrap_or_else(|| {
                            UiText::Player(PlayerText::new("").expect("empty desc"))
                        });
                    set_optional_var(ui.string(desc_panel, "hero_desc1", desc_text))?;
                    let similar = self.similar_icons.get(&card.id);
                    let any_similar = similar.is_some_and(|s| s.iter().any(Option::is_some));
                    for (idx, name) in ["SimilarHero1", "SimilarHero2", "SimilarHero3"]
                        .iter()
                        .enumerate()
                    {
                        if let Ok(slot) = ui.resolve(desc_panel, name) {
                            let icon = similar.and_then(|s| s[idx].clone());
                            ui.bind_image(slot, icon.clone())?;
                            ui.set_visible(slot, icon.is_some())?;
                        }
                    }
                    if let Ok(sim_box) = ui.resolve(desc_panel, "SimilarHeroes") {
                        ui.set_visible(sim_box, any_similar)?;
                    }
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

            // Bind Team Composition melee/ranged counts and role pip totals from local team picks.
            if let Some(comp) = self.team_comp {
                let team_range = if local_is_dire { 5..10 } else { 0..5 };
                let mut melee_count = 0i32;
                let mut ranged_count = 0i32;
                let mut role_totals = [0u32; HeroRole::COUNT];
                for idx in team_range {
                    if let Some((hero_tok, _)) = state.slots.get(idx).and_then(|s| s.hero.as_ref())
                        && let Some(card) = self.cards.iter().find(|c| &c.name == hero_tok)
                        && let Some(stats) = card.stats
                    {
                        if stats.melee {
                            melee_count += 1;
                        } else {
                            ranged_count += 1;
                        }
                        for r in 0..HeroRole::COUNT {
                            role_totals[r] =
                                role_totals[r].saturating_add(u32::from(stats.roles[r]));
                        }
                    }
                }
                set_optional_var(ui.number(comp, "melee_count", melee_count))?;
                set_optional_var(ui.number(comp, "ranged_count", ranged_count))?;
                let inspected_roles = selected
                    .and_then(|c| c.stats)
                    .map(|s| s.roles)
                    .unwrap_or([0; HeroRole::COUNT]);
                for &(role, row_panel) in &self.team_comp_rows {
                    let r = role as usize;
                    let base = role_totals[r].min(9);
                    let with_selected = (role_totals[r] + u32::from(inspected_roles[r])).min(9);
                    for level in 1..=9 {
                        set_optional_class(ui.toggle(
                            row_panel,
                            &format!("RoleLevel{level}"),
                            base == level,
                        ))?;
                        set_optional_class(ui.toggle(
                            row_panel,
                            &format!("SelectedRoleLevel{level}"),
                            with_selected == level && with_selected > base,
                        ))?;
                    }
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

fn hero_matches_filters(card: &HeroCard, filters: &[HeroFilter]) -> bool {
    if filters.is_empty() {
        return true;
    }
    let Some(stats) = card.stats else {
        return true;
    };
    filters.iter().all(|&filter| match filter {
        HeroFilter::Carry => stats.roles[HeroRole::Carry as usize] > 0,
        HeroFilter::Support => stats.roles[HeroRole::Support as usize] > 0,
        HeroFilter::Complexity(c) => stats.complexity == c,
        HeroFilter::Melee => stats.melee,
        HeroFilter::Ranged => !stats.melee,
        HeroFilter::Disabler => stats.roles[HeroRole::Disabler as usize] > 0,
        HeroFilter::Durable => stats.roles[HeroRole::Durable as usize] > 0,
        HeroFilter::Escape => stats.roles[HeroRole::Escape as usize] > 0,
        HeroFilter::Initiator => stats.roles[HeroRole::Initiator as usize] > 0,
        HeroFilter::Nuker => stats.roles[HeroRole::Nuker as usize] > 0,
        HeroFilter::Pusher => stats.roles[HeroRole::Pusher as usize] > 0,
    })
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
