//! Custom original-`gemdota` Panorama Dashboard over stock Dota 7.42a shell chrome
//! (`DOTADashboard` top bar + `dashboard_background_default` backdrop + bottom-left Profile
//! dock + conditional bottom-right Active Match dock + 5 custom Panorama pages:
//! Home queue cards, Heroes grid/showcase, Lobbies, Profile & Local Replays, and Ladder).
//! Zero Valve side Play drawer.
use super::{
    Controls, keep,
    lobby::{self, Lobby, LobbyChoice, LobbyForm, LobbyPanels, LobbyRow},
    markup::parse_layout_xml,
    pick::{
        self, Attribute, FILTER_BUTTONS, Hero, HeroFilter, HeroInspectStats, HeroRole,
        format_hundredths_trimmed, format_tenths, stats_match_filters, toggle_hero_filter,
    },
    remove,
};
use crate::{
    Document, Error, Image, LocKey, PanelId, PlayerText, Stock, Target, Ui, UiText, UiTime,
    Viewport, Work,
    stock::{element, root, widget},
};
use heatel::panorama::{Attribute as XmlAttr, Panel as Xml, StyleInclude};
use std::collections::BTreeMap;

const QUEUE_XML: &str = include_str!("../../assets/menu/queue.xml");
const LOBBIES_XML: &str = include_str!("../../assets/menu/local_lobbies.xml");
const PROFILE_XML: &str = include_str!("../../assets/menu/profile.xml");
const LADDER_XML: &str = include_str!("../../assets/menu/ladder.xml");

const QUEUE_CSS: &str = include_str!("../../assets/menu/queue.css");
const QUEUE_CONTROLS_CSS: &str = include_str!("../../assets/menu/queue_controls.css");
const PAGES_CSS: &str = include_str!("../../assets/menu/pages.css");
const DOCK_CSS: &str = include_str!("../../assets/menu/dock.css");

const MAX_RECORDING_ROWS: usize = 16;
const MAX_LADDER_ROWS: usize = 16;

fn embedded_css(path: &str) -> Option<&'static str> {
    match path {
        "panorama/styles/gemdota/queue.vcss_c" => Some(QUEUE_CSS),
        "panorama/styles/gemdota/queue_controls.vcss_c" => Some(QUEUE_CONTROLS_CSS),
        "panorama/styles/gemdota/pages.vcss_c" => Some(PAGES_CSS),
        "panorama/styles/gemdota/dock.vcss_c" => Some(DOCK_CSS),
        _ => None,
    }
}

/// Matchmaking queue cards rendered directly on the Home screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QueueCard {
    SoloMidUnranked = 0,
    AllPickUnranked = 1,
    SoloMidRanked = 2,
    AllPickRanked = 3,
}

impl QueueCard {
    pub const ALL: [Self; 4] = [
        Self::SoloMidUnranked,
        Self::AllPickUnranked,
        Self::SoloMidRanked,
        Self::AllPickRanked,
    ];

    #[must_use]
    pub const fn id(self) -> &'static str {
        match self {
            Self::SoloMidUnranked => "solo_mid_unranked",
            Self::AllPickUnranked => "all_pick_unranked",
            Self::SoloMidRanked => "solo_mid",
            Self::AllPickRanked => "all_pick",
        }
    }

    #[must_use]
    pub const fn index(self) -> usize {
        self as usize
    }

    #[must_use]
    pub const fn format_badge(self) -> &'static str {
        match self {
            Self::SoloMidUnranked | Self::SoloMidRanked => "1v1",
            Self::AllPickUnranked | Self::AllPickRanked => "5v5",
        }
    }

    #[must_use]
    pub const fn name_token(self) -> &'static str {
        match self {
            Self::SoloMidUnranked | Self::SoloMidRanked => "#DotaOSS_Mode_SoloMid",
            Self::AllPickUnranked | Self::AllPickRanked => "#DotaOSS_Mode_AllPick",
        }
    }

    #[must_use]
    pub const fn desc_token(self) -> &'static str {
        match self {
            Self::SoloMidUnranked | Self::SoloMidRanked => "#DotaOSS_Mode_SoloMid_Desc",
            Self::AllPickUnranked | Self::AllPickRanked => "#DotaOSS_Mode_AllPick_Desc",
        }
    }

    #[must_use]
    pub const fn is_ranked(self) -> bool {
        matches!(self, Self::SoloMidRanked | Self::AllPickRanked)
    }
}

/// Top-level custom Panorama pages (original `gemdota` menu navigation).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MenuPage {
    #[default]
    Home,
    Heroes,
    Lobbies,
    Profile,
    Ladder,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ProfileTab {
    #[default]
    History,
    Services,
    Account,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LadderFilter {
    #[default]
    Players,
    Bots,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum HeroShowcaseTab {
    #[default]
    Loadout,
    About,
}

/// Conditional bottom-right Active Match rejoin dock state (completely collapsed when `Idle`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ActiveMatchDock {
    #[default]
    Idle,
    Running,
    Disconnected,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecordingRow {
    pub label: PlayerText,
    pub mode: LocKey,
    pub players: u16,
    pub capacity: u16,
    pub compatible: bool,
    pub note: Option<PlayerText>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LadderRow {
    pub rank: u32,
    pub player: PlayerText,
    pub rating: i32,
    pub confidence: i32,
    pub games: u32,
    pub wins: u32,
    pub losses: u32,
}

#[derive(Clone, Debug)]
pub struct DashboardState<'a> {
    pub page: MenuPage,
    pub can_back: bool,
    pub can_forward: bool,
    pub player_name: PlayerText,
    pub connect_address: PlayerText,
    pub local_server: Option<PlayerText>,
    pub searching: Option<(QueueCard, i32)>,
    pub options_popover: Option<QueueCard>,
    pub allow_bots: bool,
    pub status_message: Option<PlayerText>,
    pub status_is_error: bool,
    pub active_match: ActiveMatchDock,
    pub lobbies: &'a [LobbyRow],
    /// What is typed to look for a lobby.
    pub lobby_search: &'a str,
    /// The settings dialog while it is up, and the maps it can offer.
    pub lobby_form: Option<LobbyForm<'a>>,
    pub lobby_maps: &'a [usize],
    pub room: Option<&'a Lobby>,
    pub profile_tab: ProfileTab,
    pub recordings: &'a [RecordingRow],
    pub ladder_mode_all_pick: bool,
    pub ladder_filter: LadderFilter,
    pub ladder_rows: &'a [LadderRow],
    pub ladder_page: u32,
    pub selected_hero: Option<usize>,
    pub hero_search: &'a str,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MenuAction {
    OpenPage(MenuPage),
    Back,
    Forward,
    Settings,
    Quit,
    FindOrCancel(QueueCard),
    ToggleQueueOptions(QueueCard),
    CloseQueueOptions,
    ToggleAllowBots,
    SelectHero(u16),
    ToggleHeroFilter(HeroFilter),
    HeroShowcaseTab(HeroShowcaseTab),
    HeroShowcaseToggleFullscreen,
    HeroShowcasePrev,
    HeroShowcaseNext,
    DemoHero,
    RefreshLobbies,
    CreateLobby,
    DirectJoin,
    JoinLocalServer,
    Seat(u8),
    SwapTeams,
    Leave,
    EditLobby,
    StartLobby,
    HidePassword,
    ToggleCheats,
    ToggleBots,
    ToggleAdvanced,
    SubmitLobby,
    CloseLobbyForm,
    ProfileTab(ProfileTab),
    RefreshRecordings,
    OpenReplay,
    WatchRecording(u16),
    LadderMode(bool),
    LadderFilter(LadderFilter),
    LadderPrev,
    LadderNext,
    ReturnToGame,
    DisconnectMatch,
    ReconnectMatch,
    AbandonMatch,
}

struct MountedHero {
    id: crate::hud::HeroId,
    attribute: Attribute,
    name: LocKey,
    display_lower: String,
    portrait: Option<Image>,
    stats: Option<HeroInspectStats>,
    panel: PanelId,
}

/// Single stock `DOTAHeroRoles` table shared by loadout role badges and ABOUT role rows:
/// `(css_class, loc_token, role, about_column_index)`.
const SHOWCASE_ROLES: [(&str, &str, HeroRole, usize); 8] = [
    ("Carry", "DOTA_HeroRole_Carry", HeroRole::Carry, 0),
    ("Support", "DOTA_HeroRole_Support", HeroRole::Support, 0),
    ("Nuker", "DOTA_HeroRole_Nuker", HeroRole::Nuker, 0),
    ("Disabler", "DOTA_HeroRole_Disabler", HeroRole::Disabler, 0),
    ("Durable", "DOTA_HeroRole_Durable", HeroRole::Durable, 1),
    ("Escape", "DOTA_HeroRole_Escape", HeroRole::Escape, 1),
    ("Pusher", "DOTA_HeroRole_Pusher", HeroRole::Pusher, 1),
    (
        "Initiator",
        "DOTA_HeroRole_Initiator",
        HeroRole::Initiator,
        1,
    ),
];

/// Maximum primary ability slots displayed on Hero Pick and Hero Showcase.
pub const HERO_ABILITY_SLOTS: usize = 6;

/// Build the stock global alphabetical `DOTAHeroPageNewV2` Previous/Next order
/// sorted by localized hero display name (e.g. Axe -> `ARC WARDEN` / `BANE`,
/// Shadow Fiend -> `SHADOW DEMON` / `SHADOW SHAMAN`).
fn build_hero_nav_order(heroes: &[MountedHero]) -> Vec<usize> {
    let mut order: Vec<usize> = (0..heroes.len()).collect();
    order.sort_by(|&a, &b| {
        heroes[a]
            .display_lower
            .cmp(&heroes[b].display_lower)
            .then_with(|| heroes[a].id.get().cmp(&heroes[b].id.get()))
    });
    order
}

struct RecordingRowPanels {
    row: PanelId,
    match_id: PanelId,
    mode: PanelId,
    result: PanelId,
    status: PanelId,
    action: PanelId,
}

struct LadderRowPanels {
    row: PanelId,
    rank: PanelId,
    player: PanelId,
    rating: PanelId,
    confidence: PanelId,
    games: PanelId,
    record: PanelId,
}

pub struct Dashboard {
    pub ui: Ui,
    controls: Controls<MenuAction>,
    pages: [PanelId; 5],
    open_page: Option<PanelId>,
    /// Pages that were left and have not faded yet.
    leaving_pages: Vec<PanelId>,
    nav_buttons: [PanelId; 4],
    top_bar_bg: PanelId,
    top_exit_bg: Option<PanelId>,
    top_exit_hover: Option<PanelId>,
    back_button: Option<PanelId>,
    forward_button: Option<PanelId>,
    quit_button: PanelId,
    top_status_bar: Option<PanelId>,
    top_status_msg: Option<PanelId>,
    social_controls: PanelId,
    profile_dock: PanelId,
    profile_dock_name: PanelId,
    profile_dock_status: PanelId,
    active_match_dock: PanelId,
    return_btn: PanelId,
    disconnect_btn: PanelId,
    reconnect_btn: PanelId,
    abandon_btn: PanelId,
    queue_cards: [PanelId; 4],
    queue_actions: [PanelId; 4],
    queue_action_labels: [PanelId; 4],
    queue_options: [PanelId; 4],
    queue_elapsed: [PanelId; 4],
    queue_popover: PanelId,
    queue_popover_mode: PanelId,
    queue_allow_bots: PanelId,
    queue_popover_hint: PanelId,
    queue_status: PanelId,
    background: PanelId,
    hero_showcase_page: PanelId,
    hero_showcase_scene: PanelId,
    about_hero_scene: PanelId,
    hero_secondary_bar: PanelId,
    hero_secondary_content: PanelId,
    hero_secondary_tabs: PanelId,
    hero_tabs_root: PanelId,
    hero_tabs_icon: PanelId,
    hero_tab_loadout: PanelId,
    hero_tab_about: PanelId,
    hero_tab_contents: PanelId,
    hero_about_contents: PanelId,
    hero_attack_type_icon: PanelId,
    hero_fullscreen_close: PanelId,
    hero_lore_label: PanelId,
    hero_role_badges: Vec<PanelId>,
    hero_ability_slots: Vec<PanelId>,
    hero_about_role_rows: Vec<(HeroRole, PanelId)>,
    hero_quick_search: Option<PanelId>,
    hero_filter_buttons: Vec<(HeroFilter, PanelId)>,
    active_hero_filters: Vec<HeroFilter>,
    hero_showcase_tab: HeroShowcaseTab,
    hero_fullscreen: bool,
    hero_abilities: BTreeMap<crate::hud::HeroId, Vec<(crate::hud::AbilityId, Image)>>,
    hero_hype: BTreeMap<crate::hud::HeroId, LocKey>,
    hero_lore: BTreeMap<crate::hud::HeroId, LocKey>,
    hero_mini_icons: BTreeMap<crate::hud::HeroId, Image>,
    active_showcase_hero: Option<crate::hud::HeroId>,
    /// The class of the hero whose page is shown.
    hero_page_class: Option<String>,
    tooltips: crate::hud::tooltip::Tooltips,
    heroes: Vec<MountedHero>,
    hero_nav_order: Vec<usize>,
    lobby: LobbyPanels,
    profile_history_pane: PanelId,
    profile_services_pane: PanelId,
    profile_account_pane: PanelId,
    recording_rows: Vec<RecordingRowPanels>,
    ladder_rows: Vec<LadderRowPanels>,
    revision: Option<u64>,
}

pub(super) fn attr(name: &str, value: &str) -> XmlAttr {
    XmlAttr {
        name: name.to_owned(),
        value: value.to_owned(),
    }
}

pub(super) fn text_panel(
    kind: &str,
    id: Option<&str>,
    classes: &[&str],
    text: Option<&str>,
) -> Xml {
    let mut attributes = Vec::new();
    if let Some(t) = text {
        attributes.push(attr("text", t));
    }
    Xml {
        kind: kind.to_owned(),
        id: id.map(str::to_owned),
        classes: classes.iter().map(|s| (*s).to_owned()).collect(),
        attributes,
        children: Vec::new(),
    }
}

fn build_stock_profile_header(stock: &mut Stock<'_>) -> Result<(Vec<StyleInclude>, Xml), Error> {
    let mut profile_layout = stock.layout("DOTAProfileBattleStatsPage")?;
    let styles: Vec<StyleInclude> = std::mem::take(&mut profile_layout.styles)
        .into_iter()
        .filter(|s| {
            s.path.contains("dashboard_page_profile.vcss")
                || s.path.contains("dashboard_page_profile_battle_stats.vcss")
        })
        .collect();
    let profile_root = root(&mut profile_layout)?;
    let mut header = element(profile_root, "Header")?.clone();
    if !header.classes.iter().any(|c| c == "CompactProfile") {
        header.classes.push("CompactProfile".into());
    }
    // Keep only the stock `.HeaderNameContainer` identity block inside the compact dock
    // (dropping BattleReport time-range tabs, MMRContainer, and Valve online badges).
    header.children.truncate(1);
    remove(
        &mut header,
        &["RankBadge", "BattleCupVictoryIcon", "ProfileNickname"],
    );
    Ok((styles, header))
}

fn build_active_match_dock() -> Xml {
    Xml {
        kind: "Panel".into(),
        id: Some("ActiveMatchDock".into()),
        children: vec![
            text_panel(
                "TextButton",
                Some("ReturnToGameButton"),
                &["ButtonPrimary", "DockAction", "Green"],
                Some("#DotaOSS_Dock_Return"),
            ),
            text_panel(
                "TextButton",
                Some("DisconnectButton"),
                &["ButtonPrimary", "DockAction", "Red"],
                Some("#DotaOSS_Dock_Disconnect"),
            ),
            text_panel(
                "TextButton",
                Some("ReconnectButton"),
                &["ButtonPrimary", "DockAction", "Green"],
                Some("#DotaOSS_Dock_Reconnect"),
            ),
            text_panel(
                "TextButton",
                Some("AbandonButton"),
                &["ButtonPrimary", "DockAction", "Red"],
                Some("#DotaOSS_Dock_Abandon"),
            ),
        ],
        ..Xml::default()
    }
}

fn build_queue_page() -> Result<(Vec<StyleInclude>, Xml), Error> {
    let mut layout = parse_layout_xml(QUEUE_XML)?;
    let snippet = layout
        .snippets
        .iter()
        .find(|s| s.name == "QueueCard")
        .ok_or_else(|| Error::MissingSnippet("QueueCard".into()))?
        .panel
        .clone();
    let page = root(&mut layout)?;
    for card in QueueCard::ALL {
        let slot = element(page, card.id())?;
        let idx = card.index();
        let mut instance = snippet.clone();
        instance.id = Some(format!("QueueCard{idx}"));
        if card.is_ranked() {
            instance.classes.push("Ranked".into());
        }
        element(&mut instance, "QueueKind")?
            .attributes
            .push(attr("text", card.format_badge()));
        element(&mut instance, "QueueName")?
            .attributes
            .push(attr("text", card.name_token()));
        element(&mut instance, "QueueSummary")?
            .attributes
            .push(attr("text", card.desc_token()));
        element(&mut instance, "QueueElapsed")?.id = Some(format!("QueueElapsed{idx}"));
        element(&mut instance, "QueueActionLabel")?.id = Some(format!("QueueActionLabel{idx}"));
        element(&mut instance, "QueueAction")?.id = Some(format!("QueueAction{idx}"));
        element(&mut instance, "QueueOptions")?.id = Some(format!("QueueOptions{idx}"));
        element(&mut instance, "FXSearching")?.id = Some(format!("FXSearching{idx}"));
        element(&mut instance, "SearchingSmoke")?.id = Some(format!("SearchingSmoke{idx}"));
        slot.children.push(instance);
    }
    let root_xml = layout.root.take().ok_or(Error::NoRoot)?;
    Ok((layout.styles, root_xml))
}

fn build_profile_page() -> Result<(Vec<StyleInclude>, Xml), Error> {
    let mut layout = parse_layout_xml(PROFILE_XML)?;
    let page = root(&mut layout)?;
    let rows = element(page, "HistoryRows")?;
    for i in 0..MAX_RECORDING_ROWS {
        let mut row_classes = vec!["TableRow".to_owned()];
        if i % 2 == 1 {
            row_classes.push("Alternate".to_owned());
        }
        let replay_cell = Xml {
            kind: "Panel".into(),
            classes: vec!["ReplayCell".into()],
            children: vec![
                text_panel(
                    "Label",
                    Some(&format!("ReplayStatus{i}")),
                    &["Muted", "Centred"],
                    None,
                ),
                text_panel(
                    "TextButton",
                    Some(&format!("ReplayAction{i}")),
                    &["ButtonBevel", "FormAction", "Compact"],
                    Some("#DotaOSS_Profile_WatchReplay"),
                ),
            ],
            ..Xml::default()
        };
        rows.children.push(Xml {
            kind: "Panel".into(),
            id: Some(format!("HistoryRow{i}")),
            classes: row_classes,
            children: vec![
                text_panel(
                    "Label",
                    Some(&format!("HistoryMatchId{i}")),
                    &["MatchCell", "Meta"],
                    None,
                ),
                text_panel("Label", Some(&format!("HistoryMode{i}")), &["Grow"], None),
                text_panel(
                    "Label",
                    Some(&format!("HistoryResult{i}")),
                    &["ResultCell"],
                    None,
                ),
                replay_cell,
            ],
            ..Xml::default()
        });
    }
    let root_xml = layout.root.take().ok_or(Error::NoRoot)?;
    Ok((layout.styles, root_xml))
}

fn build_ladder_page() -> Result<(Vec<StyleInclude>, Xml), Error> {
    let mut layout = parse_layout_xml(LADDER_XML)?;
    let page = root(&mut layout)?;
    let rows = element(page, "LadderRows")?;
    for i in 0..MAX_LADDER_ROWS {
        let mut row_classes = vec!["TableRow".to_owned()];
        if i % 2 == 1 {
            row_classes.push("Alternate".to_owned());
        }
        rows.children.push(Xml {
            kind: "Panel".into(),
            id: Some(format!("LadderRow{i}")),
            classes: row_classes,
            children: vec![
                text_panel(
                    "Label",
                    Some(&format!("LadderRank{i}")),
                    &["Number", "Rating", "RankCell"],
                    None,
                ),
                text_panel("Label", Some(&format!("LadderPlayer{i}")), &["Grow"], None),
                text_panel(
                    "Label",
                    Some(&format!("LadderRating{i}")),
                    &["Number", "Rating", "RatingCell"],
                    None,
                ),
                text_panel(
                    "Label",
                    Some(&format!("LadderConf{i}")),
                    &["Number", "ConfidenceCell"],
                    None,
                ),
                text_panel(
                    "Label",
                    Some(&format!("LadderGames{i}")),
                    &["Number", "GamesCell"],
                    None,
                ),
                text_panel(
                    "Label",
                    Some(&format!("LadderRecord{i}")),
                    &["Number", "RecordCell"],
                    None,
                ),
            ],
            ..Xml::default()
        });
    }
    let root_xml = layout.root.take().ok_or(Error::NoRoot)?;
    Ok((layout.styles, root_xml))
}

pub(super) fn remove_by_class(node: &mut Xml, classes: &[&str]) {
    node.children
        .retain(|child| !child.classes.iter().any(|c| classes.contains(&c.as_str())));
    for child in &mut node.children {
        remove_by_class(child, classes);
    }
}

fn build_heroes_grid_page(stock: &mut Stock<'_>) -> Result<heatel::panorama::Layout, Error> {
    let mut layout = stock.layout("DOTAHeroesPage")?;
    let page = root(&mut layout)?;
    remove(page, &["BanDisplayContainer", "DefaultTipAttachment"]);
    Ok(layout)
}

fn build_hero_showcase_page(stock: &mut Stock<'_>) -> Result<heatel::panorama::Layout, Error> {
    let mut layout = stock.layout("DOTAHeroPageNewV2")?;
    let page = root(&mut layout)?;
    remove(
        page,
        &[
            "PersonaSelector",
            "PersonaSelector2",
            "FocusedHeroSetPreviewOverlay",
            "RightColumn",
            "MiddleColumn",
            "ViewArmoryButton",
            "HeroCustomize",
            "NewSetArrivalCapsuleContainer",
            "ChangeModelTabsContainer",
            "DebutToolButton",
            "HeroQuickSearch",
            "ProgressionTabContents",
            "StatsTabContents",
            "GuidesTabContents",
            "GlobalStatsContents",
            "ChangesTabContents",
        ],
    );
    remove_by_class(
        page,
        &[
            "AssignStickerButton",
            "CurrentSetInfoContainer",
            "FakeItemAbilitiesContainer",
            "ReplayDebutButton",
            "EquippedBackgroundShard",
        ],
    );
    if let Ok(preview) = element(page, "FocusedHeroSetPreview") {
        preview.attributes.push(attr("hittest", "false"));
    }
    if let Ok(about_scene) = element(page, "AboutHeroScenePanel") {
        let attributes = [attr("hittest", "false"), attr("fullbody", "true")];
        about_scene.attributes.extend(attributes);
    }
    if let Ok(roles_box) = element(page, "HeroRoles") {
        for idx in 0..SHOWCASE_ROLES.len() {
            let mut role = widget("Panel", format!("ShowcaseRole{idx}"));
            role.classes.push("HeroRole".into());
            roles_box.children.push(role);
        }
    }
    if let Ok(abilities_box) = element(page, "HeroAbilities") {
        for idx in 0..HERO_ABILITY_SLOTS {
            abilities_box
                .children
                .push(widget("DOTAAbilityImage", format!("ShowcaseAbility{idx}")));
        }
    }
    Ok(layout)
}

fn build_hero_tabs(stock: &mut Stock<'_>) -> Result<(Vec<StyleInclude>, Xml), Error> {
    let mut layout = stock.load_path("panorama/layout/dashboard_tabs_heroes.vxml_c")?;
    let tabs_root = root(&mut layout)?;
    tabs_root.id = Some("HeroesSecondaryNav".into());
    if let Some(buttons) = tabs_root
        .children
        .iter_mut()
        .find(|c| c.classes.iter().any(|cls| cls == "TabsButtonsContainer"))
    {
        let mut kept = Vec::new();
        let mut kept_sep = false;
        for child in buttons.children.drain(..) {
            if matches!(
                child.id.as_deref(),
                Some("HeroImage" | "HeroesLoadout" | "HeroesAbout")
            ) {
                kept.push(child);
            } else if !kept_sep && child.classes.iter().any(|c| c == "SecondaryTabSeparator") {
                kept.push(child);
                kept_sep = true;
            }
        }
        buttons.children = kept;
    }
    let root_xml = layout.root.take().ok_or(Error::NoRoot)?;
    Ok((layout.styles, root_xml))
}

fn build_hero_roles_layout(stock: &mut Stock<'_>) -> Result<heatel::panorama::Layout, Error> {
    let mut layout = stock.layout("DOTAHeroRoles")?;
    let snippets = layout.snippets.iter();
    let template = snippets
        .filter(|snippet| snippet.name == "RoleRow")
        .map(|snippet| snippet.panel.clone())
        .next()
        .ok_or_else(|| Error::MissingSnippet("RoleRow".into()))?;
    let tree = root(&mut layout)?;
    for (idx, &(_, tok, _, col_idx)) in SHOWCASE_ROLES.iter().enumerate() {
        if let Some(col) = tree.children.get_mut(col_idx) {
            let mut row = template.clone();
            row.id = Some(format!("ShowcaseRoleRow{idx}"));
            for attribute in row
                .children
                .iter_mut()
                .flat_map(|child| &mut child.attributes)
            {
                if attribute.name == "text" {
                    attribute.value = format!("#{tok}");
                }
            }
            col.children.push(row);
        }
    }
    Ok(layout)
}

fn build_demo_mode_button_layout(stock: &mut Stock<'_>) -> Result<heatel::panorama::Layout, Error> {
    let mut layout = stock.layout("DemoModeButton")?;
    let tree = root(&mut layout)?;
    remove_by_class(tree, &["OptionsButton", "ReturnToDemo"]);
    fn mark_start_button(node: &mut Xml) {
        if node.kind == "Button" && node.classes.iter().any(|c| c == "StartDemo") {
            node.id = Some("DemoHeroStartButton".into());
        }
        for child in &mut node.children {
            mark_start_button(child);
        }
    }
    mark_start_button(tree);
    Ok(layout)
}

fn build_shell(
    stock: &mut Stock<'_>,
    browser_capacity: u16,
    heroes: &[Hero],
) -> Result<Document, Error> {
    let mut layout = stock.layout("DOTADashboard")?;
    let dashboard = root(&mut layout)?;
    dashboard.classes.retain(|s| s != "InitialDisplay");
    if !dashboard.classes.iter().any(|s| s == "HighResTopBar") {
        dashboard.classes.push("HighResTopBar".into());
    }
    keep(
        element(dashboard, "DashboardCenter")?,
        &["DashboardCore", "Tooltips"],
    );

    let backdrop = element(dashboard, "DashboardBackgroundManager")?;
    backdrop
        .attributes
        .retain(|a| a.name != "override-background");
    let mut default_bg = stock.load_path("panorama/layout/dashboard_background_default.vxml_c")?;
    let mut scene = default_bg.root.take().ok_or(Error::NoRoot)?;
    let shown = ["DashboardBackground", "ActiveBackground"];
    scene.classes.extend(shown.map(str::to_owned));
    backdrop.children.push(scene);
    layout.styles.extend(default_bg.styles);

    // Build custom pages + stock Dota 7029 DOTAHeroesPage & DOTAHeroPageNewV2 directly inside
    // `#DashboardPages`, stock hero secondary nav inside `#TopBarSecondaryTabs`, and stock
    // `DOTAProfileBattleStatsPage` `#Header` for `#FriendlistBottom`.
    let (queue_styles, mut queue_root) = build_queue_page()?;
    let (hero_tabs_styles, hero_tabs_root) = build_hero_tabs(stock)?;
    let mut lobbies_layout = parse_layout_xml(LOBBIES_XML)?;
    let mut lobbies_root = lobbies_layout.root.take().ok_or(Error::NoRoot)?;
    let (profile_styles, mut profile_root) = build_profile_page()?;
    let (ladder_styles, mut ladder_root) = build_ladder_page()?;
    let (stock_profile_styles, stock_profile_header) = build_stock_profile_header(stock)?;

    layout.styles.push(StyleInclude {
        path: "s2r://panorama/styles/dashboard_page_shared.vcss".into(),
    });
    for styles in [
        stock_profile_styles,
        queue_styles,
        hero_tabs_styles,
        lobbies_layout.styles,
        profile_styles,
        ladder_styles,
    ] {
        layout.styles.extend(styles);
    }
    layout.styles.push(StyleInclude {
        path: "s2r://panorama/styles/gemdota/dock.css".into(),
    });

    let (dialog, lobby_settings) = lobby::dialog(stock, &mut layout.styles)?;
    // Beside the menu, so that what blurs and darkens the menu leaves the dialog alone.
    root(&mut layout)?.children.push(dialog);
    let foreground = element(root(&mut layout)?, "DashboardForeground")?;
    // Keep stock DashboardPages + TopBarSecondaryContainer + SocialControls (#FriendlistBottom)
    // + TopBar; strictly drop Valve's side Play drawer, Friends list, Party, Guilds, and Coaching.
    keep(
        foreground,
        &[
            "DashboardPages",
            "TopBarSecondaryContainer",
            "SocialControls",
            "TopBar",
        ],
    );
    let pages_host = element(foreground, "DashboardPages")?;
    pages_host.children.clear();
    // The stock pages have this class in layouts of their own.
    let own_pages = [
        &mut queue_root,
        &mut lobbies_root,
        &mut profile_root,
        &mut ladder_root,
    ];
    for page in own_pages {
        page.classes.push("DashboardPage".into());
    }
    pages_host.children.push(queue_root);
    pages_host
        .children
        .push(widget("DOTAHeroesPage", "HeroesPage".into()));
    pages_host.children.push(lobbies_root);
    pages_host.children.push(profile_root);
    pages_host.children.push(ladder_root);
    pages_host
        .children
        .push(widget("DOTAHeroPageNewV2", "HeroShowcasePage".into()));

    let secondary_content = element(foreground, "TopBarSecondaryContent")?;
    keep(secondary_content, &["TopBarSecondaryTabs"]);
    let secondary_tabs = element(secondary_content, "TopBarSecondaryTabs")?;
    secondary_tabs.children.clear();
    secondary_tabs.children.push(hero_tabs_root);

    let social = element(foreground, "SocialControls")?;
    keep(social, &["FriendlistBottom"]);
    let friendlist_bottom = element(social, "FriendlistBottom")?;
    friendlist_bottom.children.clear();
    friendlist_bottom.children.push(stock_profile_header);

    foreground.children.push(build_active_match_dock());

    let top = element(foreground, "TopBar")?;
    remove(
        top,
        &[
            "TopBarViolators",
            "PlusButtonParticlesOverlay",
            "TopBarDescendingContent",
            "DOTASettingsButton",
            "DOTASettingsViolator",
        ],
    );
    // Nobody sees the way back to the last match until one has ended, and yet it is the highest in the
    // row, in the middle of which the gear stands.
    let last_match = element(top, "LeftTopBarPostGame")?;
    last_match.attributes = vec![attr("hittest", "false")];
    // Keep stock `#TopBarHome`, `#TopBarHeroes`, `#TopBarCollection` (relabeled LOBBIES), and
    // `#TopBarLearn` (relabeled LADDER) so every stock `dashboard.vcss` width, slanted divider,
    // spacing, and selection rule applies natively; drop all unused Valve tabs.
    let nav = element(top, "TopBarMainNav")?;
    keep(
        nav,
        &[
            "TopBarHome",
            "TopBarHeroes",
            "TopBarCollection",
            "TopBarLearn",
        ],
    );
    for (id, token) in [
        ("TopBarHeroes", "#DOTA_MainMenu_Heroes"),
        ("TopBarCollection", "#DotaOSS_Nav_Lobbies"),
        ("TopBarLearn", "#DotaOSS_Nav_Ladder"),
    ] {
        let tab = element(nav, id)?;
        tab.attributes.retain(|a| {
            !a.name.eq_ignore_ascii_case("onactivate") && !a.name.eq_ignore_ascii_case("text")
        });
        tab.children.retain(|c| c.kind == "Label");
        if let Some(label) = tab.children.first_mut() {
            label
                .attributes
                .retain(|a| !a.name.eq_ignore_ascii_case("text"));
            label.attributes.push(attr("text", token));
        } else {
            tab.children
                .push(text_panel("Label", None, &[], Some(token)));
        }
    }

    if let Ok(msg) = element(top, "TopBarStatusMessage") {
        msg.attributes
            .retain(|a| !a.name.eq_ignore_ascii_case("text"));
    }
    keep(element(top, "TopBarRightButtons")?, &["DOTAQuitButton"]);
    let top_bg = element(top, "TopBarBackground")?;
    keep(top_bg, &["TopBarDefaultBackground", "TopBarExitHover"]);
    top_bg.children.insert(
        0,
        Xml {
            kind: "Panel".into(),
            id: Some("TopBarRightFill".into()),
            attributes: vec![attr("hittest", "false")],
            ..Default::default()
        },
    );

    let mut doc = Document::from(layout);

    // Register stock DOTAAvatarImage (`avatar_image.vxml_c`) with Dota's stock empty-slot avatar.
    if let Ok(mut avatar_layout) = stock.layout("DOTAAvatarImage") {
        if let Ok(avatar_root) = root(&mut avatar_layout)
            && let Ok(img) = element(avatar_root, "AvatarImage")
            && img.attr("src").is_none()
        {
            img.attributes.push(attr(
                "src",
                "s2r://panorama/images/custom_game/empty_slot_avatar_png.vtex",
            ));
        }
        doc.register(avatar_layout)?;
    }

    lobby::register(stock, &mut doc, browser_capacity)?;
    doc.register(lobby_settings)?;

    // Register stock Hero Grid & Hero Showcase pages + child templates + stock ability/text tooltips.
    doc.register(build_heroes_grid_page(stock)?)?;
    doc.register(build_hero_showcase_page(stock)?)?;
    let grid_layout = dashboard_grid(stock, heroes)?;
    doc.register(grid_layout)?;
    doc.register(stock.layout("DOTALargeModelLoadout")?)?;
    doc.register(build_hero_roles_layout(stock)?)?;
    doc.register(build_demo_mode_button_layout(stock)?)?;
    crate::hud::tooltip::compose_ability_and_text(stock, &mut doc)?;
    Ok(doc)
}

fn dashboard_grid(
    stock: &mut Stock<'_>,
    heroes: &[Hero],
) -> Result<heatel::panorama::Layout, Error> {
    let mut layout = pick::grid(stock, heroes)?;
    let panel = root(&mut layout)?;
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
            "MonsterHunterHeroAtlasProgressionOverlay",
            "MonsterHunterHeroAtlasProgressionCheck",
            "BottomRightIcons",
            "NewHeroOverlay",
            "PlaytestHeroOverlay",
            "HeroBadgeStatus",
            "AssignedStickerContainer",
        ],
    );
    Ok(layout)
}

impl Dashboard {
    pub fn mount(stock: Stock<'_>, browser_capacity: u16) -> Result<Self, Error> {
        Self::mount_with_heroes(stock, browser_capacity, &[])
    }

    #[must_use]
    pub fn hero_id(&self, index: usize) -> Option<crate::hud::HeroId> {
        self.heroes.get(index).map(|h| h.id)
    }

    pub fn mount_with_heroes(
        mut stock: Stock<'_>,
        browser_capacity: u16,
        roster: &[Hero],
    ) -> Result<Self, Error> {
        let doc = build_shell(&mut stock, browser_capacity, roster)?;
        let mut ui = stock.mount_with_styles(doc, embedded_css)?;

        let pages = [
            ui.named("QueuePage")?,
            ui.named("HeroesPage")?,
            ui.named("LobbiesPage")?,
            ui.named("ProfilePage")?,
            ui.named("LadderPage")?,
        ];
        let nav_buttons = [
            ui.named("TopBarHome")?,
            ui.named("TopBarHeroes")?,
            ui.named("TopBarCollection")?,
            ui.named("TopBarLearn")?,
        ];
        let top_bar_bg = ui.named("TopBarBackground")?;
        let top_exit_bg = ui.named("TopBarDefaultBackground").ok();
        let top_exit_hover = ui.named("TopBarExitHover").ok();
        let back_button = ui.named("NavigateBackButton").ok();
        let forward_button = ui.named("NavigateForwardButton").ok();
        let quit_button = ui.named("DOTAQuitButton")?;
        let top_status_bar = ui.named("TopBarStatusBar").ok();
        let top_status_msg = ui.named("TopBarStatusMessage").ok();
        if let Some(bar) = top_status_bar {
            ui.set_visible(bar, false)?;
        }

        let social_controls = ui.named("SocialControls")?;
        let profile_dock = ui.named("FriendlistBottom")?;
        let profile_dock_name = ui.resolve(profile_dock, "ProfileName")?;
        let profile_dock_status = ui.resolve(profile_dock, "UserRichPresence")?;
        let active_match_dock = ui.named("ActiveMatchDock")?;
        let return_btn = ui.named("ReturnToGameButton")?;
        let disconnect_btn = ui.named("DisconnectButton")?;
        let reconnect_btn = ui.named("ReconnectButton")?;
        let abandon_btn = ui.named("AbandonButton")?;

        let queue_cards = [
            ui.named("QueueCard0")?,
            ui.named("QueueCard1")?,
            ui.named("QueueCard2")?,
            ui.named("QueueCard3")?,
        ];
        let queue_actions = [
            ui.named("QueueAction0")?,
            ui.named("QueueAction1")?,
            ui.named("QueueAction2")?,
            ui.named("QueueAction3")?,
        ];
        let queue_action_labels = [
            ui.named("QueueActionLabel0")?,
            ui.named("QueueActionLabel1")?,
            ui.named("QueueActionLabel2")?,
            ui.named("QueueActionLabel3")?,
        ];
        let queue_options = [
            ui.named("QueueOptions0")?,
            ui.named("QueueOptions1")?,
            ui.named("QueueOptions2")?,
            ui.named("QueueOptions3")?,
        ];
        let queue_elapsed = [
            ui.named("QueueElapsed0")?,
            ui.named("QueueElapsed1")?,
            ui.named("QueueElapsed2")?,
            ui.named("QueueElapsed3")?,
        ];
        let queue_popover = ui.named("QueueOptionsPopover")?;
        let queue_popover_mode = ui.named("QueueOptionsMode")?;
        let queue_allow_bots = ui.named("QueueAllowBotsToggle")?;
        let queue_popover_hint = ui.named("QueueOptionsHint")?;
        let queue_status = ui.named("QueueStatus")?;

        let background = ui.named("DashboardBackgroundManager")?;
        let hero_showcase_page = ui.named("HeroShowcasePage")?;
        let hero_showcase_scene = ui.resolve(hero_showcase_page, "FocusedHeroSetPreview")?;
        let about_hero_scene = ui.resolve(hero_showcase_page, "AboutHeroScenePanel")?;
        let hero_secondary_bar = ui.named("TopBarSecondaryContainer")?;
        let hero_secondary_content = ui.named("TopBarSecondaryContent")?;
        let hero_secondary_tabs = ui.named("TopBarSecondaryTabs")?;
        let hero_tabs_root = ui.named("HeroesSecondaryNav")?;
        let hero_tabs_icon = ui.resolve(hero_tabs_root, "HeroImage")?;
        let hero_tab_loadout = ui.resolve(hero_tabs_root, "HeroesLoadout")?;
        let hero_tab_about = ui.resolve(hero_tabs_root, "HeroesAbout")?;
        let hero_prev_btn = ui.resolve(hero_tabs_root, "PreviousHero")?;
        let hero_next_btn = ui.resolve(hero_tabs_root, "NextHero")?;
        let hero_tab_contents = ui.resolve(hero_showcase_page, "TabContents")?;
        let hero_about_contents = ui.resolve(hero_showcase_page, "AboutTabContents")?;
        let hero_attack_type_icon = ui.resolve(hero_showcase_page, "HeroAttackTypeIcon")?;
        let hero_fullscreen_btn = ui.resolve(hero_showcase_page, "FullscreenButton")?;
        let hero_fullscreen_close = ui.resolve(hero_showcase_page, "FullscreenCloseButton")?;
        let hero_lore_label = ui.resolve(hero_about_contents, "HeroLore")?;
        let demo_button_root = ui.resolve(hero_showcase_page, "DemoHeroButton")?;
        let demo_start_btn = ui.resolve(demo_button_root, "DemoHeroStartButton")?;
        if let Ok(tok) = ui.token("DOTA_HeroLoadout_HeroFilterName") {
            ui.string(
                demo_button_root,
                "econ_item_category_name",
                UiText::Token(tok),
            )?;
        }
        let mut hero_role_badges = Vec::with_capacity(SHOWCASE_ROLES.len());
        for idx in 0..SHOWCASE_ROLES.len() {
            hero_role_badges.push(ui.resolve(hero_showcase_page, &format!("ShowcaseRole{idx}"))?);
        }
        let mut hero_ability_slots = Vec::with_capacity(HERO_ABILITY_SLOTS);
        for idx in 0..HERO_ABILITY_SLOTS {
            let slot = ui.resolve(hero_showcase_page, &format!("ShowcaseAbility{idx}"))?;
            ui.set_visible(slot, false)?;
            hero_ability_slots.push(slot);
        }
        let about_roles_host = ui.resolve(hero_about_contents, "HeroRoleDetails2")?;
        let mut hero_about_role_rows = Vec::with_capacity(SHOWCASE_ROLES.len());
        for (idx, &(_, _, role, _)) in SHOWCASE_ROLES.iter().enumerate() {
            let row = ui.resolve(about_roles_host, &format!("ShowcaseRoleRow{idx}"))?;
            hero_about_role_rows.push((role, row));
        }

        let grid = ui.resolve(pages[1], "HeroGrid")?;
        for category in ["Strength", "Agility", "Intelligence", "All"] {
            if let Ok(panel) = ui.resolve(grid, &format!("Category{category}"))
                && let Ok(name_tok) = ui.token(&format!(
                    "DOTA_HeroSelectorCategory_PrimaryAttribute_{category}"
                ))
            {
                ui.string(panel, "hero_category_name", UiText::Token(name_tok))?;
            }
        }
        let hero_quick_search = ui.resolve(grid, "QuickSearch").ok();
        let mut heroes = Vec::with_capacity(roster.len());
        let mut controls = Controls::new();
        for (idx, hero) in roster.iter().enumerate() {
            let panel = ui.resolve(grid, &format!("Card{}", hero.id.get()))?;
            if let Ok(img) = ui.resolve(panel, "HeroImage") {
                ui.bind_hero_image(img, Some(hero.name.as_str()), hero.portrait.clone())?;
            }
            let display_lower = super::hero_sort_key(&ui.locale, &hero.name);
            controls.bind(&mut ui, panel, MenuAction::SelectHero(idx as u16), 0)?;
            heroes.push(MountedHero {
                id: hero.id,
                attribute: hero.attribute,
                name: hero.name.clone(),
                display_lower,
                portrait: hero.portrait.clone(),
                stats: hero.stats,
                panel,
            });
        }
        let mut hero_filter_buttons = Vec::new();
        for &(btn_id, filter) in &FILTER_BUTTONS {
            if let Ok(panel) = ui.resolve(grid, btn_id) {
                controls.bind(&mut ui, panel, MenuAction::ToggleHeroFilter(filter), 0)?;
                hero_filter_buttons.push((filter, panel));
            }
        }
        let tooltips = crate::hud::tooltip::Tooltips::new(&mut ui)?;

        let lobby = LobbyPanels::find(&mut ui, &mut controls, browser_capacity)?;

        let profile_history_pane = ui.named("ProfileHistory")?;
        let profile_services_pane = ui.named("ProfileServices")?;
        let profile_account_pane = ui.named("ProfileAccount")?;
        let mut recording_rows = Vec::with_capacity(MAX_RECORDING_ROWS);
        for i in 0..MAX_RECORDING_ROWS {
            recording_rows.push(RecordingRowPanels {
                row: ui.named(&format!("HistoryRow{i}"))?,
                match_id: ui.named(&format!("HistoryMatchId{i}"))?,
                mode: ui.named(&format!("HistoryMode{i}"))?,
                result: ui.named(&format!("HistoryResult{i}"))?,
                status: ui.named(&format!("ReplayStatus{i}"))?,
                action: ui.named(&format!("ReplayAction{i}"))?,
            });
        }

        let mut ladder_rows = Vec::with_capacity(MAX_LADDER_ROWS);
        for i in 0..MAX_LADDER_ROWS {
            ladder_rows.push(LadderRowPanels {
                row: ui.named(&format!("LadderRow{i}"))?,
                rank: ui.named(&format!("LadderRank{i}"))?,
                player: ui.named(&format!("LadderPlayer{i}"))?,
                rating: ui.named(&format!("LadderRating{i}"))?,
                confidence: ui.named(&format!("LadderConf{i}"))?,
                games: ui.named(&format!("LadderGames{i}"))?,
                record: ui.named(&format!("LadderRecord{i}"))?,
            });
        }

        // Bind static chrome & page controls.
        for (id, action) in [
            (nav_buttons[0], MenuAction::OpenPage(MenuPage::Home)),
            (nav_buttons[1], MenuAction::OpenPage(MenuPage::Heroes)),
            (nav_buttons[2], MenuAction::OpenPage(MenuPage::Lobbies)),
            (nav_buttons[3], MenuAction::OpenPage(MenuPage::Ladder)),
            (ui.named("DOTASettingsRebornButton")?, MenuAction::Settings),
            (quit_button, MenuAction::Quit),
            (profile_dock, MenuAction::OpenPage(MenuPage::Profile)),
            (return_btn, MenuAction::ReturnToGame),
            (disconnect_btn, MenuAction::DisconnectMatch),
            (reconnect_btn, MenuAction::ReconnectMatch),
            (abandon_btn, MenuAction::AbandonMatch),
            (
                ui.named("QueueOptionsClose")?,
                MenuAction::CloseQueueOptions,
            ),
            (queue_allow_bots, MenuAction::ToggleAllowBots),
            (hero_prev_btn, MenuAction::HeroShowcasePrev),
            (hero_next_btn, MenuAction::HeroShowcaseNext),
            (
                hero_tab_loadout,
                MenuAction::HeroShowcaseTab(HeroShowcaseTab::Loadout),
            ),
            (
                hero_tab_about,
                MenuAction::HeroShowcaseTab(HeroShowcaseTab::About),
            ),
            (
                hero_fullscreen_btn,
                MenuAction::HeroShowcaseToggleFullscreen,
            ),
            (
                hero_fullscreen_close,
                MenuAction::HeroShowcaseToggleFullscreen,
            ),
            (demo_start_btn, MenuAction::DemoHero),
            (ui.named("JoinServer")?, MenuAction::DirectJoin),
            (ui.named("JoinLocalServer")?, MenuAction::JoinLocalServer),
            (
                ui.named("HistoryTab")?,
                MenuAction::ProfileTab(ProfileTab::History),
            ),
            (
                ui.named("ServicesTab")?,
                MenuAction::ProfileTab(ProfileTab::Services),
            ),
            (
                ui.named("AccountTab")?,
                MenuAction::ProfileTab(ProfileTab::Account),
            ),
            (ui.named("RefreshHistory")?, MenuAction::RefreshRecordings),
            (ui.named("OpenReplay")?, MenuAction::OpenReplay),
            (ui.named("LadderMode0")?, MenuAction::LadderMode(false)),
            (ui.named("LadderMode1")?, MenuAction::LadderMode(true)),
            (
                ui.named("PlayersTab")?,
                MenuAction::LadderFilter(LadderFilter::Players),
            ),
            (
                ui.named("BotsTab")?,
                MenuAction::LadderFilter(LadderFilter::Bots),
            ),
            (ui.named("LadderPrevious")?, MenuAction::LadderPrev),
            (ui.named("LadderNext")?, MenuAction::LadderNext),
        ] {
            controls.bind(&mut ui, id, action, 0)?;
        }
        if let Some(back) = back_button {
            controls.bind(&mut ui, back, MenuAction::Back, 0)?;
        }
        if let Some(fwd) = forward_button {
            controls.bind(&mut ui, fwd, MenuAction::Forward, 0)?;
        }
        for card in QueueCard::ALL {
            let idx = card.index();
            controls.bind(
                &mut ui,
                queue_actions[idx],
                MenuAction::FindOrCancel(card),
                0,
            )?;
            controls.bind(
                &mut ui,
                queue_options[idx],
                MenuAction::ToggleQueueOptions(card),
                0,
            )?;
        }
        let hero_nav_order = build_hero_nav_order(&heroes);
        for page in pages.into_iter().chain([hero_showcase_page]) {
            ui.set_visible(page, false)?;
        }
        let mut dash = Self {
            ui,
            controls,
            pages,
            open_page: None,
            leaving_pages: Vec::new(),
            nav_buttons,
            top_bar_bg,
            top_exit_bg,
            top_exit_hover,
            back_button,
            forward_button,
            quit_button,
            top_status_bar,
            top_status_msg,
            social_controls,
            profile_dock,
            profile_dock_name,
            profile_dock_status,
            active_match_dock,
            return_btn,
            disconnect_btn,
            reconnect_btn,
            abandon_btn,
            queue_cards,
            queue_actions,
            queue_action_labels,
            queue_options,
            queue_elapsed,
            queue_popover,
            queue_popover_mode,
            queue_allow_bots,
            queue_popover_hint,
            queue_status,
            background,
            hero_showcase_page,
            hero_showcase_scene,
            about_hero_scene,
            hero_secondary_bar,
            hero_secondary_content,
            hero_secondary_tabs,
            hero_tabs_root,
            hero_tabs_icon,
            hero_tab_loadout,
            hero_tab_about,
            hero_tab_contents,
            hero_about_contents,
            hero_attack_type_icon,
            hero_fullscreen_close,
            hero_lore_label,
            hero_role_badges,
            hero_ability_slots,
            hero_about_role_rows,
            hero_quick_search,
            hero_filter_buttons,
            active_hero_filters: Vec::new(),
            hero_showcase_tab: HeroShowcaseTab::Loadout,
            hero_fullscreen: false,
            hero_abilities: BTreeMap::new(),
            hero_hype: BTreeMap::new(),
            hero_lore: BTreeMap::new(),
            hero_mini_icons: BTreeMap::new(),
            active_showcase_hero: None,
            hero_page_class: None,
            tooltips,
            heroes,
            hero_nav_order,
            lobby,
            profile_history_pane,
            profile_services_pane,
            profile_account_pane,
            recording_rows,
            ladder_rows,
            revision: None,
        };
        let initial_state = DashboardState {
            page: MenuPage::Home,
            can_back: false,
            can_forward: false,
            player_name: PlayerText::new("Player").expect("valid default player name"),
            connect_address: PlayerText::new("127.0.0.1:7420").expect("valid default address"),
            local_server: None,
            searching: None,
            options_popover: None,
            allow_bots: true,
            status_message: None,
            status_is_error: false,
            active_match: ActiveMatchDock::Idle,
            lobbies: &[],
            lobby_search: "",
            lobby_form: None,
            lobby_maps: &[],
            room: None,
            profile_tab: ProfileTab::History,
            recordings: &[],
            ladder_mode_all_pick: false,
            ladder_filter: LadderFilter::Players,
            ladder_rows: &[],
            ladder_page: 1,
            selected_hero: None,
            hero_search: "",
        };
        dash.update(&initial_state, 0)?;
        dash.ui.flush();
        Ok(dash)
    }

    pub fn resize(&mut self, viewport: Viewport) {
        self.ui.resize(viewport);
    }

    /// Toggle stock Panorama `PopupBackgroundBlur` (`blur: gaussian(5); wash-color: #657b7baa;`)
    /// on the dashboard shell while a modal popup such as Settings is open.
    pub fn set_popup_blur(&mut self, blurred: bool) -> Result<(), Error> {
        let root = self.ui.root();
        self.ui.toggle(root, "PopupBackgroundBlur", blurred)
    }

    /// Show or hide the Quit button and its right-side Exit slot backer based on host capability
    /// (enabled on Native, hidden on Web).
    pub fn set_can_quit(&mut self, can_quit: bool) -> Result<(), Error> {
        self.ui.set_visible(self.quit_button, can_quit)?;
        self.ui.set_enabled(self.quit_button, can_quit)?;
        if let Some(bg) = self.top_exit_bg {
            self.ui.set_visible(bg, can_quit)?;
        }
        if let Some(hover) = self.top_exit_hover {
            self.ui.set_visible(hover, can_quit)?;
        }
        Ok(())
    }

    /// What is chosen in the lists of the settings dialog of a lobby.
    pub fn lobby_choice(&self) -> Result<LobbyChoice, Error> {
        self.lobby.choice(&self.ui)
    }

    pub fn action(&self, target: Target) -> Option<MenuAction> {
        self.controls.resolve(&self.ui, target)
    }

    pub fn set_hero_abilities(
        &mut self,
        hero: crate::hud::HeroId,
        abilities: Vec<(crate::hud::AbilityId, Image)>,
    ) {
        self.hero_abilities.insert(hero, abilities);
        self.revision = None;
    }

    pub fn set_hero_bio(
        &mut self,
        hero: crate::hud::HeroId,
        hype: Option<LocKey>,
        lore: Option<LocKey>,
    ) {
        if let Some(h) = hype {
            self.hero_hype.insert(hero, h);
        }
        if let Some(l) = lore {
            self.hero_lore.insert(hero, l);
        }
        self.revision = None;
    }

    pub fn set_hero_mini_icon(&mut self, hero: crate::hud::HeroId, icon: Image) {
        self.hero_mini_icons.insert(hero, icon);
        self.revision = None;
    }

    #[must_use]
    pub fn active_hero_filters(&self) -> &[HeroFilter] {
        &self.active_hero_filters
    }

    pub fn toggle_hero_filter(&mut self, filter: HeroFilter) {
        toggle_hero_filter(&mut self.active_hero_filters, filter);
        self.revision = None;
    }

    /// The revision of the state that is on the screen.
    #[must_use]
    pub fn bound_revision(&self) -> Option<u64> {
        self.revision
    }

    #[must_use]
    pub fn hero_showcase_tab(&self) -> HeroShowcaseTab {
        self.hero_showcase_tab
    }

    pub fn set_hero_showcase_tab(&mut self, tab: HeroShowcaseTab) {
        if self.hero_showcase_tab != tab {
            self.hero_showcase_tab = tab;
            if tab == HeroShowcaseTab::About {
                self.hero_fullscreen = false;
            }
            self.revision = None;
        }
    }

    #[must_use]
    pub fn hero_fullscreen(&self) -> bool {
        self.hero_fullscreen
    }

    pub fn set_hero_fullscreen(&mut self, full: bool) {
        if self.hero_fullscreen != full {
            self.hero_fullscreen = full;
            self.revision = None;
        }
    }

    pub fn toggle_hero_fullscreen(&mut self) {
        self.hero_fullscreen = !self.hero_fullscreen;
        self.revision = None;
    }

    #[must_use]
    pub fn hero_card_panel(&self, index: usize) -> Option<PanelId> {
        self.heroes.get(index).map(|h| h.panel)
    }

    #[must_use]
    pub fn showcase_ability_panel(&self, slot: usize) -> Option<PanelId> {
        self.hero_ability_slots.get(slot).copied()
    }

    #[must_use]
    pub fn hovered_showcase_ability(
        &self,
    ) -> Option<(crate::hud::HeroId, crate::hud::AbilityId, PanelId)> {
        if self.hero_showcase_tab != HeroShowcaseTab::Loadout || self.hero_fullscreen {
            return None;
        }
        let hero = self.active_showcase_hero?;
        let list = self.hero_abilities.get(&hero)?;
        let hovered = self.ui.hovered()?;
        let slot_idx = self
            .hero_ability_slots
            .iter()
            .position(|&id| id == hovered)?;
        let &(ability_id, _) = list.get(slot_idx)?;
        Some((hero, ability_id, hovered))
    }

    /// What pops up over the hero under the pointer in the grid of all of them.
    #[must_use]
    pub fn hero_card_tooltip(&self) -> Option<crate::hud::Tooltip> {
        let hovered = self.ui.hovered()?;
        let hero = self.heroes.iter().find(|hero| hero.panel == hovered)?;
        pick::hero_card_tooltip(&self.ui, hovered, &hero.name, hero.portrait.as_ref())
    }

    pub fn bind_tooltip(
        &mut self,
        at: UiTime,
        tooltip: Option<&crate::hud::Tooltip>,
    ) -> Result<(), Error> {
        self.tooltips.bind(&mut self.ui, at, tooltip)
    }

    pub fn bind(
        &mut self,
        at: UiTime,
        state: &DashboardState<'_>,
        revision: u64,
    ) -> Result<Work, Error> {
        if at < self.ui.time() {
            return Err(Error::TimeRegression);
        }
        if self.revision != Some(revision) {
            self.update(state, revision)?;
            self.revision = Some(revision);
        }
        if let Some(hover_panel) = self.top_exit_hover {
            let quit_hovered = self.ui.panel(self.quit_button)?.state.hovered;
            self.ui.toggle(hover_panel, "Hover", quit_hovered)?;
        }
        if let Some((card, elapsed_seconds)) = state.searching {
            self.ui.native_text(
                self.queue_elapsed[card.index()],
                Some(UiText::Clock(elapsed_seconds)),
            )?;
        }
        let work = self.ui.present(at)?;
        self.put_away_pages()?;
        Ok(work)
    }

    /// Opens a page as the stock sheet has it: the new one fades in while the last one fades away.
    /// The first page of all is there at once.
    fn turn_to(&mut self, page: PanelId) -> Result<(), Error> {
        if self.open_page == Some(page) {
            return Ok(());
        }
        self.leaving_pages.retain(|&leaving| leaving != page);
        self.ui.set_visible(page, true)?;
        self.ui.toggle(page, "PageVisible", true)?;
        self.ui.pointer_active(page, true)?;
        let Some(last) = self.open_page.replace(page) else {
            return self.ui.cancel_motion(page);
        };
        self.ui.toggle(last, "PageVisible", false)?;
        self.ui.pointer_active(last, false)?;
        self.leaving_pages.push(last);
        Ok(())
    }

    /// Hides the pages that have faded.
    fn put_away_pages(&mut self) -> Result<(), Error> {
        let ui = &self.ui;
        let has_faded = |page: &mut PanelId| !ui.panel_moving(*page);
        let faded: Vec<_> = self.leaving_pages.extract_if(.., has_faded).collect();
        for page in faded {
            self.ui.set_visible(page, false)?;
            if page == self.hero_showcase_page {
                self.ui.set_scene_unit(self.hero_showcase_scene, None)?;
                self.ui.set_scene_unit(self.about_hero_scene, None)?;
            }
        }
        Ok(())
    }

    fn update(&mut self, state: &DashboardState<'_>, revision: u64) -> Result<(), Error> {
        // 1. Active page visibility & top-bar selection + background highlight + history buttons.
        let show_showcase = state.page == MenuPage::Heroes
            && state
                .selected_hero
                .is_some_and(|idx| idx < self.heroes.len());
        let active_idx = match state.page {
            MenuPage::Home => 0,
            MenuPage::Heroes => 1,
            MenuPage::Lobbies => 2,
            MenuPage::Profile => 3,
            MenuPage::Ladder => 4,
        };
        self.turn_to(if show_showcase {
            self.hero_showcase_page
        } else {
            self.pages[active_idx]
        })?;
        // The page of a hero has a backdrop of its own, and `hidebackground` for that.
        self.ui
            .toggle(self.background, "HideDashboardBackground", show_showcase)?;
        self.ui
            .set_visible(self.hero_secondary_bar, show_showcase)?;
        self.ui
            .toggle(self.hero_secondary_content, "Hidden", !show_showcase)?;
        self.ui
            .toggle(self.hero_secondary_tabs, "Hidden", !show_showcase)?;
        let fullscreen = show_showcase && self.hero_fullscreen;
        self.ui
            .toggle(self.ui.root(), "FullscreenPage", fullscreen)?;
        self.ui
            .toggle(self.hero_showcase_page, "FullscreenPage", fullscreen)?;
        self.ui
            .toggle(self.hero_fullscreen_close, "Show", fullscreen)?;
        let nav_selected = [
            state.page == MenuPage::Home,
            state.page == MenuPage::Heroes,
            state.page == MenuPage::Lobbies,
            state.page == MenuPage::Ladder,
        ];
        for (i, &btn) in self.nav_buttons.iter().enumerate() {
            self.ui.set_selected(btn, nav_selected[i])?;
        }
        for (page, class) in [
            (MenuPage::Home, "TopBarHome"),
            (MenuPage::Heroes, "TopBarHeroes"),
            (MenuPage::Lobbies, "TopBarCollection"),
            (MenuPage::Ladder, "TopBarWatch"),
        ] {
            self.ui.toggle(self.top_bar_bg, class, state.page == page)?;
        }
        if let Some(back) = self.back_button {
            self.ui.set_enabled(back, state.can_back)?;
        }
        if let Some(fwd) = self.forward_button {
            self.ui.set_enabled(fwd, state.can_forward)?;
        }

        // Top-bar status banner (shown only on connection error / offline status).
        let show_bar = state.status_is_error && state.status_message.is_some();
        let root_id = self.ui.root();
        self.ui.toggle(root_id, "GCStatusVisible", show_bar)?;
        self.ui.toggle(root_id, "GCStatusScary", show_bar)?;
        if let Some(bar) = self.top_status_bar {
            self.ui.set_visible(bar, show_bar)?;
            if show_bar && let Some(msg_panel) = self.top_status_msg {
                self.ui
                    .native_text(msg_panel, state.status_message.clone().map(UiText::Player))?;
            }
        }

        // 2. Bottom-left stock Profile dock (`#FriendlistBottom` + `#Header.CompactProfile`,
        //    hidden while on Profile page) & bottom-right Active Match dock.
        self.ui
            .toggle(root_id, "OnHomePage", state.page == MenuPage::Home)?;
        self.ui
            .set_visible(self.social_controls, state.page != MenuPage::Profile)?;
        self.ui
            .set_visible(self.profile_dock, state.page != MenuPage::Profile)?;
        self.ui.native_text(
            self.profile_dock_name,
            Some(UiText::Player(state.player_name.clone())),
        )?;
        let summary = if state.recordings.is_empty() {
            "Profile & Replays".to_owned()
        } else {
            format!("{} local replays", state.recordings.len())
        };
        if let Ok(pt) = PlayerText::new(&summary) {
            self.ui
                .native_text(self.profile_dock_status, Some(UiText::Player(pt)))?;
        }
        let dock_visible = state.active_match != ActiveMatchDock::Idle;
        self.ui.set_visible(self.active_match_dock, dock_visible)?;
        self.ui.set_visible(
            self.return_btn,
            state.active_match == ActiveMatchDock::Running,
        )?;
        self.ui.set_visible(
            self.disconnect_btn,
            state.active_match == ActiveMatchDock::Running,
        )?;
        self.ui.set_visible(
            self.reconnect_btn,
            state.active_match == ActiveMatchDock::Disconnected,
        )?;
        self.ui.set_visible(
            self.abandon_btn,
            state.active_match == ActiveMatchDock::Disconnected,
        )?;

        // 3. Home page queue cards, options popover & status notice.
        let match_locked = state.active_match != ActiveMatchDock::Idle;
        let find_tok = self.ui.token("DOTA_FindMatch")?;
        let cancel_tok = self.ui.token("DOTA_Cancel")?;
        for card in QueueCard::ALL {
            let idx = card.index();
            let is_searching_this =
                !match_locked && state.searching.is_some_and(|(q, _)| q == card);
            let is_searching_other = state.searching.is_some_and(|(q, _)| q != card);
            let disabled = match_locked || is_searching_other;
            self.ui
                .toggle(self.queue_cards[idx], "QueueSearching", is_searching_this)?;
            self.ui
                .toggle(self.queue_cards[idx], "QueueDisabled", disabled)?;
            self.ui
                .toggle(self.queue_actions[idx], "Green", !is_searching_this)?;
            self.ui
                .toggle(self.queue_actions[idx], "Red", is_searching_this)?;
            self.ui.set_enabled(self.queue_actions[idx], !disabled)?;
            self.ui.set_enabled(self.queue_options[idx], !disabled)?;
            self.ui.set_token(
                self.queue_action_labels[idx],
                Some(if is_searching_this {
                    cancel_tok.clone()
                } else {
                    find_tok.clone()
                }),
            )?;
            if !is_searching_this {
                self.ui.native_text(self.queue_elapsed[idx], None)?;
            }
        }
        if let Ok(demo_btn) = self
            .ui
            .resolve(self.hero_showcase_page, "DemoHeroStartButton")
        {
            self.ui.set_enabled(demo_btn, !match_locked)?;
        }
        if let Ok(join_btn) = self.ui.named("JoinServer") {
            self.ui.set_enabled(join_btn, !match_locked)?;
        }
        if let Ok(create_btn) = self.ui.named("CreateLobbyButton") {
            self.ui.set_enabled(create_btn, !match_locked)?;
        }
        if let Some(opt_card) = state.options_popover {
            self.ui.set_visible(self.queue_popover, true)?;
            if let Ok(tok) = self.ui.token(opt_card.name_token()) {
                self.ui.set_token(self.queue_popover_mode, Some(tok))?;
            }
            self.ui
                .set_selected(self.queue_allow_bots, state.allow_bots)?;
            let hint_tok = self.ui.token(if state.allow_bots {
                "DotaOSS_Queue_Mixed"
            } else {
                "DotaOSS_Queue_Players"
            })?;
            self.ui.set_token(self.queue_popover_hint, Some(hint_tok))?;
        } else {
            self.ui.set_visible(self.queue_popover, false)?;
        }
        self.ui
            .toggle(self.queue_status, "QueueError", state.status_is_error)?;
        self.ui.native_text(
            self.queue_status,
            state.status_message.clone().map(UiText::Player),
        )?;

        // 4. Stock DOTAHeroesPage (`DOTAHeroGridNew` filtering & quick search) + stock DOTAHeroPageNewV2.
        for &(filter, btn_panel) in &self.hero_filter_buttons {
            self.ui
                .set_selected(btn_panel, self.active_hero_filters.contains(&filter))?;
        }
        let query = state.hero_search.trim().to_lowercase();
        for hero in &self.heroes {
            let matches_search = query.is_empty() || hero.display_lower.contains(&query);
            let matches_filter = stats_match_filters(hero.stats, &self.active_hero_filters);
            self.ui.set_visible(hero.panel, matches_search)?;
            self.ui.toggle(hero.panel, "Filtered", !matches_filter)?;
        }
        if let Some(qs) = self.hero_quick_search {
            let text = (!state.hero_search.is_empty())
                .then(|| PlayerText::new(state.hero_search).ok())
                .flatten()
                .map(UiText::Player);
            self.ui.native_text(qs, text)?;
            self.ui.set_visible(qs, !state.hero_search.is_empty())?;
        }
        if show_showcase
            && let Some(idx) = state.selected_hero
            && idx < self.heroes.len()
        {
            self.active_showcase_hero = Some(self.heroes[idx].id);
            self.bind_hero_showcase(idx, state.hero_search)?;
        } else {
            self.active_showcase_hero = None;
        }

        // 5. Lobbies page.
        let join_local = self.ui.named("JoinLocalServer")?;
        self.ui
            .set_visible(join_local, state.local_server.is_some())?;
        if let Ok(status) = self.ui.named("DirectJoinStatus") {
            let show = state.page == MenuPage::Lobbies;
            let text = if show && state.status_message.is_some() {
                state.status_message.clone()
            } else {
                PlayerText::new(&format!("Target: {}", state.connect_address.as_str())).ok()
            };
            self.ui.native_text(status, text.map(UiText::Player))?;
        }
        if let Ok(p) = self.ui.named("ServerAddress") {
            let addr = if state.connect_address.as_str().is_empty() {
                None
            } else {
                Some(UiText::Player(state.connect_address.clone()))
            };
            self.ui.native_text(p, addr)?;
        }
        let (ui, controls) = (&mut self.ui, &mut self.controls);
        self.lobby.bind_room(ui, controls, state.room, revision)?;
        if state.room.is_none() {
            self.lobby
                .bind_browser(ui, state.lobbies, state.lobby_search)?;
        }
        self.lobby
            .bind_dialog(ui, state.lobby_form.as_ref(), state.lobby_maps)?;

        // 6. Profile & Local Replays page.
        self.ui.set_visible(
            self.profile_history_pane,
            state.profile_tab == ProfileTab::History,
        )?;
        self.ui.set_visible(
            self.profile_services_pane,
            state.profile_tab == ProfileTab::Services,
        )?;
        self.ui.set_visible(
            self.profile_account_pane,
            state.profile_tab == ProfileTab::Account,
        )?;
        for (id, sel) in [
            ("HistoryTab", state.profile_tab == ProfileTab::History),
            ("ServicesTab", state.profile_tab == ProfileTab::Services),
            ("AccountTab", state.profile_tab == ProfileTab::Account),
        ] {
            if let Ok(p) = self.ui.named(id) {
                self.ui.set_selected(p, sel)?;
            }
        }
        if let Ok(p) = self.ui.resolve(self.pages[3], "ProfileName") {
            self.ui
                .native_text(p, Some(UiText::Player(state.player_name.clone())))?;
        }
        if let Ok(p) = self.ui.named("AccountNickname") {
            self.ui
                .native_text(p, Some(UiText::Player(state.player_name.clone())))?;
        }
        if let Ok(p) = self.ui.named("ActiveService") {
            self.ui
                .native_text(p, Some(UiText::Player(state.connect_address.clone())))?;
        }
        if let Ok(p) = self.ui.named("ActiveURL") {
            self.ui
                .native_text(p, Some(UiText::Player(state.connect_address.clone())))?;
        }
        if let Ok(p) = self.ui.named("Connection") {
            let label = if state.status_is_error {
                "Disconnected"
            } else if state.searching.is_some() {
                "Searching"
            } else {
                "Idle"
            };
            if let Ok(pt) = PlayerText::new(label) {
                self.ui.native_text(p, Some(UiText::Player(pt)))?;
            }
        }
        if let Ok(p) = self.ui.named("ProfileStatus") {
            let msg = format!("{} local recordings available", state.recordings.len());
            if let Ok(pt) = PlayerText::new(&msg) {
                self.ui.native_text(p, Some(UiText::Player(pt)))?;
            }
        }
        if let Ok(p) = self.ui.named("HistoryNotice") {
            let msg = if state.recordings.is_empty() {
                PlayerText::new("No local replays found. Open one, or drop its file here.").ok()
            } else if state.page == MenuPage::Profile && state.status_message.is_some() {
                state.status_message.clone()
            } else {
                None
            };
            self.ui.native_text(p, msg.map(UiText::Player))?;
        }
        self.bind_recordings(state.recordings, revision)?;

        // 7. Ladder page.
        for (id, sel) in [
            ("LadderMode0", !state.ladder_mode_all_pick),
            ("LadderMode1", state.ladder_mode_all_pick),
            ("PlayersTab", state.ladder_filter == LadderFilter::Players),
            ("BotsTab", state.ladder_filter == LadderFilter::Bots),
        ] {
            if let Ok(p) = self.ui.named(id) {
                self.ui.set_selected(p, sel)?;
            }
        }
        if let Ok(p) = self.ui.named("LadderService") {
            self.ui
                .native_text(p, Some(UiText::Player(state.connect_address.clone())))?;
        }
        if let Ok(p) = self.ui.named("LadderNotice") {
            let msg = if state.ladder_rows.is_empty() {
                PlayerText::new("Connect to a matchmaking service to view live Glicko-2 rankings.")
                    .ok()
            } else {
                None
            };
            self.ui.native_text(p, msg.map(UiText::Player))?;
        }
        if let Ok(p) = self.ui.named("LadderPageNumber")
            && let Ok(pt) = PlayerText::new(&format!("Page {}", state.ladder_page.max(1)))
        {
            self.ui.native_text(p, Some(UiText::Player(pt)))?;
        }
        self.bind_ladder(state.ladder_rows)?;
        Ok(())
    }

    /// Return the previous or next roster index following stock global alphabetical hero order
    /// by localized display name, honoring active search and filter chips.
    #[must_use]
    pub fn adjacent_hero_index(
        &self,
        current_idx: usize,
        hero_search: &str,
        forward: bool,
    ) -> Option<usize> {
        if self.hero_nav_order.is_empty() {
            return None;
        }
        let query = hero_search.trim().to_lowercase();
        let filtered: Vec<usize> = self
            .hero_nav_order
            .iter()
            .copied()
            .filter(|&i| {
                let h = &self.heroes[i];
                let ok_search = query.is_empty() || h.display_lower.contains(&query);
                let ok_filter = stats_match_filters(h.stats, &self.active_hero_filters);
                ok_search && ok_filter
            })
            .collect();
        let list: &[usize] = if filtered.is_empty() {
            &self.hero_nav_order
        } else {
            &filtered
        };
        let pos = list.iter().position(|&i| i == current_idx).unwrap_or(0);
        let next_pos = if forward {
            (pos + 1) % list.len()
        } else {
            (pos + list.len() - 1) % list.len()
        };
        Some(list[next_pos])
    }

    fn bind_hero_showcase(&mut self, idx: usize, hero_search: &str) -> Result<(), Error> {
        let hero_id = self.heroes[idx].id;
        let hero_name = self.heroes[idx].name.clone();
        let hero_key = hero_name.as_str();
        let hero_key = hero_key.strip_suffix(":n").unwrap_or(hero_key);
        let attribute = self.heroes[idx].attribute;
        let stats = self.heroes[idx].stats;
        let portrait = self.heroes[idx].portrait.clone();
        // A hero is `npc_dota_hero_<name>`, and sheets of the game call it by the name.
        let hero_class = hero_key.splitn(4, '_').last().unwrap_or(hero_key);
        let prev_idx = self
            .adjacent_hero_index(idx, hero_search, false)
            .unwrap_or(idx);
        let next_idx = self
            .adjacent_hero_index(idx, hero_search, true)
            .unwrap_or(idx);
        let prev_name = self.heroes[prev_idx].name.clone();
        let next_name = self.heroes[next_idx].name.clone();
        let page = self.hero_showcase_page;
        let is_about = self.hero_showcase_tab == HeroShowcaseTab::About;
        let complexity = stats.map_or(1, |s| s.complexity);

        for (class, active) in [
            ("Strength", attribute == Attribute::Strength),
            ("Agility", attribute == Attribute::Agility),
            ("Intelligence", attribute == Attribute::Intelligence),
            ("Universal", attribute == Attribute::Universal),
            ("Complexity2", complexity == 2),
            ("Complexity3", complexity >= 3),
            ("SubTabAboutTabContents", is_about),
        ] {
            self.ui.toggle(page, class, active)?;
        }
        // The stock sheets give each hero a backdrop by this class.
        if self.hero_page_class.as_deref() != Some(hero_class) {
            if let Some(previous) = self.hero_page_class.replace(hero_class.to_owned()) {
                self.ui.toggle(page, &previous, false)?;
            }
            self.ui.toggle(page, hero_class, true)?;
        }
        self.ui.set_visible(self.hero_tab_contents, is_about)?;
        self.ui
            .toggle(self.hero_about_contents, "AnimateLeftIn", is_about)?;
        self.ui.set_selected(self.hero_tab_loadout, !is_about)?;
        self.ui.set_selected(self.hero_tab_about, is_about)?;
        self.ui.string(
            self.hero_tabs_root,
            "previous_hero_id",
            UiText::Token(prev_name),
        )?;
        self.ui.string(
            self.hero_tabs_root,
            "next_hero_id",
            UiText::Token(next_name),
        )?;
        let mini_icon = self.hero_mini_icons.get(&hero_id).cloned().or(portrait);
        self.ui
            .bind_hero_image(self.hero_tabs_icon, Some(hero_name.as_str()), mini_icon)?;
        self.ui
            .string(page, "selected_hero_name", UiText::Token(hero_name.clone()))?;
        if let Ok(about_tok) = self.ui.token("DOTA_HeroLoadout_About") {
            self.ui
                .string(page, "selected_tab_title", UiText::Token(about_tok))?;
        }
        let hype = self
            .hero_hype
            .get(&hero_id)
            .cloned()
            .map(UiText::Token)
            .unwrap_or_else(|| UiText::Player(PlayerText::new("").expect("empty hype")));
        self.ui.string(page, "hero_hype", hype)?;
        self.ui
            .set_token(self.hero_lore_label, self.hero_lore.get(&hero_id).cloned())?;

        // Drive only the active 3D scene panel (Loadout full-body OR About portrait) to avoid
        // rendering two offscreen hero scenes in the same frame.
        self.ui
            .set_scene_unit(self.hero_showcase_scene, (!is_about).then_some(hero_key))?;
        self.ui
            .set_scene_unit(self.about_hero_scene, is_about.then_some(hero_key))?;

        self.bind_hero_showcase_roles_and_abilities(hero_id, stats)?;
        if let Some(s) = stats {
            self.bind_hero_showcase_stats(page, s)?;
        }
        Ok(())
    }

    fn bind_hero_showcase_roles_and_abilities(
        &mut self,
        hero_id: crate::hud::HeroId,
        stats: Option<HeroInspectStats>,
    ) -> Result<(), Error> {
        let melee = stats.is_none_or(|s| s.melee);
        self.ui.toggle(self.hero_attack_type_icon, "Melee", melee)?;
        self.ui
            .toggle(self.hero_attack_type_icon, "Ranged", !melee)?;

        let mut ranked_roles: Vec<(&'static str, u8)> = SHOWCASE_ROLES
            .iter()
            .filter_map(|&(class, _, role, _)| {
                let level = stats.map_or(0, |s| s.roles[role as usize]);
                (level > 0).then_some((class, level))
            })
            .collect();
        ranked_roles.sort_by_key(|a| std::cmp::Reverse(a.1));
        for (slot_idx, &badge) in self.hero_role_badges.iter().enumerate() {
            let active_class = ranked_roles.get(slot_idx).map(|&(cls, _)| cls);
            self.ui.set_visible(badge, active_class.is_some())?;
            for &(cls, _, _, _) in &SHOWCASE_ROLES {
                self.ui.toggle(badge, cls, active_class == Some(cls))?;
            }
        }
        for &(role, row) in &self.hero_about_role_rows {
            let level = stats.map_or(0, |s| s.roles[role as usize]);
            for tier in 1..=3 {
                self.ui
                    .toggle(row, &format!("RoleLevel{tier}"), level == tier)?;
            }
        }
        let abilities = self.hero_abilities.get(&hero_id).cloned();
        for (slot_idx, &slot) in self.hero_ability_slots.iter().enumerate() {
            let icon = abilities
                .as_ref()
                .and_then(|list| list.get(slot_idx))
                .map(|(_, img)| img.clone());
            self.ui.bind_image(slot, icon.clone())?;
            self.ui.set_visible(slot, icon.is_some())?;
        }
        Ok(())
    }

    fn bind_hero_showcase_stats(
        &mut self,
        page: PanelId,
        s: HeroInspectStats,
    ) -> Result<(), Error> {
        let base_str = s.base_str.to_string();
        let str_gain = format_tenths(s.str_per_level_tenths);
        let base_agi = s.base_agi.to_string();
        let agi_gain = format_tenths(s.agi_per_level_tenths);
        let base_int = s.base_int.to_string();
        let int_gain = format_tenths(s.int_per_level_tenths);
        let armor = format_tenths(s.armor_tenths);
        let magic_res = format_tenths(s.magic_resistance_tenths);
        let turn_rate = format_tenths(s.turn_rate_tenths);
        let attack_rate = format_hundredths_trimmed(s.attack_rate_hundredths);
        let health_regen = format_tenths(s.health_regen_tenths);
        let mana_regen = format_tenths(s.mana_regen_tenths);
        for (key, value) in [
            ("base_str", base_str.as_str()),
            ("str_per_level", str_gain.as_str()),
            ("base_agi", base_agi.as_str()),
            ("agi_per_level", agi_gain.as_str()),
            ("base_int", base_int.as_str()),
            ("int_per_level", int_gain.as_str()),
            ("armor", armor.as_str()),
            ("magic_resistance", magic_res.as_str()),
            ("turn_rate", turn_rate.as_str()),
            ("attack_rate", attack_rate.as_str()),
            ("health_regen", health_regen.as_str()),
            ("mana_regen", mana_regen.as_str()),
        ] {
            self.ui
                .string(page, key, UiText::Player(PlayerText::new(value)?))?;
        }
        for (key, value) in [
            ("damage_min", s.damage_min),
            ("damage_max", s.damage_max),
            ("movement_speed", s.movement_speed),
            ("base_attack_speed", s.base_attack_speed),
            ("attack_range", s.attack_range),
            ("projectile_speed", s.projectile_speed),
            ("day_sight_range", s.day_sight_range),
            ("night_sight_range", s.night_sight_range),
            ("max_health", s.max_health),
            ("max_mana", s.max_mana),
        ] {
            self.ui.number(page, key, value)?;
        }
        Ok(())
    }

    fn bind_recordings(&mut self, rows: &[RecordingRow], revision: u64) -> Result<(), Error> {
        let diff_build_tok = self.ui.token("DotaOSS_Profile_DiffBuild")?;
        for (i, slot) in self.recording_rows.iter().enumerate() {
            let Some(rec) = rows.get(i) else {
                self.ui.set_visible(slot.row, false)?;
                continue;
            };
            self.ui.set_visible(slot.row, true)?;
            self.ui
                .native_text(slot.match_id, Some(UiText::Player(rec.label.clone())))?;
            self.ui.set_token(slot.mode, Some(rec.mode.clone()))?;
            self.ui.native_text(
                slot.result,
                Some(UiText::Count {
                    current: rec.players,
                    total: rec.capacity,
                }),
            )?;
            self.ui.set_visible(slot.action, rec.compatible)?;
            self.ui.set_enabled(slot.action, rec.compatible)?;
            self.ui.set_visible(slot.status, !rec.compatible)?;
            if rec.compatible {
                self.controls.bind(
                    &mut self.ui,
                    slot.action,
                    MenuAction::WatchRecording(i as u16),
                    revision,
                )?;
            } else if let Some(note) = &rec.note {
                self.ui
                    .native_text(slot.status, Some(UiText::Player(note.clone())))?;
            } else {
                self.ui
                    .set_token(slot.status, Some(diff_build_tok.clone()))?;
            }
        }
        Ok(())
    }

    fn bind_ladder(&mut self, rows: &[LadderRow]) -> Result<(), Error> {
        for (i, slot) in self.ladder_rows.iter().enumerate() {
            let Some(entry) = rows.get(i) else {
                self.ui.set_visible(slot.row, false)?;
                continue;
            };
            self.ui.set_visible(slot.row, true)?;
            if let Ok(pt) = PlayerText::new(&format!("#{}", entry.rank)) {
                self.ui.native_text(slot.rank, Some(UiText::Player(pt)))?;
            }
            self.ui
                .native_text(slot.player, Some(UiText::Player(entry.player.clone())))?;
            if let Ok(pt) = PlayerText::new(&entry.rating.to_string()) {
                self.ui.native_text(slot.rating, Some(UiText::Player(pt)))?;
            }
            if let Ok(pt) = PlayerText::new(&format!("±{}", entry.confidence)) {
                self.ui
                    .native_text(slot.confidence, Some(UiText::Player(pt)))?;
            }
            if let Ok(pt) = PlayerText::new(&entry.games.to_string()) {
                self.ui.native_text(slot.games, Some(UiText::Player(pt)))?;
            }
            if let Ok(pt) = PlayerText::new(&format!("{}-{}", entry.wins, entry.losses)) {
                self.ui.native_text(slot.record, Some(UiText::Player(pt)))?;
            }
        }
        Ok(())
    }
}
