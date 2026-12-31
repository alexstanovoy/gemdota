//! Custom original-`gemdota` Panorama Dashboard over stock Dota 7.42a shell chrome
//! (`DOTADashboard` top bar + `dashboard_background_default` backdrop + bottom-left Profile
//! dock + conditional bottom-right Active Match dock + the pages: Home queue cards, the grid of
//! heroes, a hero, About a hero, Lobbies, Ladder, Watch and Profile).
//! Zero Valve side Play drawer.
use super::{
    Controls, keep,
    lobby::{
        self, DirectConnect, Lobby, LobbyBrowser, LobbyChoice, LobbyForm, LobbyPanels,
        LobbyPasswordPrompt, LobbyRow, type_in,
    },
    markup::parse_layout_xml,
    pick::{
        self, Attribute, FILTER_BUTTONS, Hero, HeroFilter, HeroInspectStats, HeroRole,
        format_hundredths_trimmed, format_tenths, stats_match_filters, toggle_hero_filter,
    },
    player_card::{self, PlayerCardPanels, PlayerCardView},
    profile::{self, AccountsAction, ProfilePanels, ProfileTab, ProfileView},
    remove,
    watch::{self, RecordingRow, WatchPanels},
};
use crate::{
    Document, Error, Image, LayoutUnit, LocKey, PanelId, PanelPlacement, PlayerText, Ratio, Stock,
    Target, Ui, UiText, UiTime, Viewport, Work,
    stock::{element, root, widget},
};
use heatel::panorama::{Attribute as XmlAttr, Panel as Xml, StyleInclude};
use std::collections::BTreeMap;

const QUEUE_XML: &str = include_str!("../../assets/menu/queue.xml");
const LOBBIES_XML: &str = include_str!("../../assets/menu/local_lobbies.xml");
const LADDER_XML: &str = include_str!("../../assets/menu/ladder.xml");

const QUEUE_CSS: &str = include_str!("../../assets/menu/queue.css");
const QUEUE_CONTROLS_CSS: &str = include_str!("../../assets/menu/queue_controls.css");
const PAGES_CSS: &str = include_str!("../../assets/menu/pages.css");
const DOCK_CSS: &str = include_str!("../../assets/menu/dock.css");

/// The stock menu that chooses the map on which a hero is tried out.
const DEMO_MENU: &str = "DOTAContextMenuDemoMode";

/// How many of the best players the ladder lists.
pub const MAX_LADDER_ROWS: usize = 100;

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
    /// The loadout of `DashboardState::selected_hero`.
    Hero,
    /// What there is to read about that hero.
    HeroAbout,
    Lobbies,
    Ladder,
    Watch,
    Profile,
}

impl MenuPage {
    /// The panel of each page, in the order of the pages.
    const PANELS: [&str; 8] = [
        "QueuePage",
        "HeroesPage",
        "HeroShowcasePage",
        "HeroAboutPage",
        "LobbiesPage",
        "LadderPage",
        "DOTAWatchDownloadsPage",
        "ProfilePage",
    ];

    /// Whether it is a page of one hero, which has a backdrop and tabs of its own.
    const fn is_of_hero(self) -> bool {
        matches!(self, Self::Hero | Self::HeroAbout)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LadderFilter {
    #[default]
    Humans,
    Bots,
}

/// Where a hero is tried out.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DemoMap {
    #[default]
    Demo,
    Full,
}

impl DemoMap {
    pub const ALL: [Self; 2] = [Self::Demo, Self::Full];

    /// The radio button that chooses it.
    const fn button(self) -> &'static str {
        match self {
            Self::Demo => "DemoMap",
            Self::Full => "FullMap",
        }
    }
}

/// What the menu beside the demo button shows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DemoMenu {
    pub is_open: bool,
    pub map: DemoMap,
    /// Which of [`DemoMap::ALL`] there are.
    pub has_map: [bool; DemoMap::ALL.len()],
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
pub struct LadderRow {
    pub rank: u32,
    pub player: PlayerText,
    pub avatar: Option<Image>,
    pub rating: i32,
    pub confidence: i32,
    pub games: u32,
    pub wins: u32,
    pub losses: u32,
}

#[derive(Clone, Debug, Default)]
pub struct DashboardState<'a> {
    pub page: MenuPage,
    pub can_back: bool,
    pub can_forward: bool,
    pub player_name: PlayerText,
    pub searching: Option<(QueueCard, i32)>,
    /// For each card whether bots may play too.
    pub allow_bots: [bool; QueueCard::ALL.len()],
    pub status_message: Option<PlayerText>,
    pub status_is_error: bool,
    pub active_match: ActiveMatchDock,
    pub lobbies: &'a [LobbyRow],
    pub lobby_browser: LobbyBrowser,
    /// What is typed to look for a lobby.
    pub lobby_search: &'a str,
    /// The dialog that asks for the password of a lobby while it is up.
    pub lobby_password: Option<LobbyPasswordPrompt<'a>>,
    /// The settings dialog while it is up, and the maps it can offer.
    pub lobby_form: Option<LobbyForm<'a>>,
    pub lobby_maps: &'a [usize],
    /// The dialog that asks for the address of a server while it is up.
    pub direct_connect: Option<DirectConnect<'a>>,
    pub room: Option<&'a Lobby>,
    pub profile: ProfileView<'a>,
    pub recordings: &'a [RecordingRow],
    /// How many replays there are on this computer, also those with no row.
    pub recordings_on_disk: usize,
    pub ladder_mode_all_pick: bool,
    pub ladder_filter: LadderFilter,
    /// What is typed to look for a player.
    pub ladder_search: &'a str,
    /// Those of the ladder with such a name.
    pub ladder_rows: &'a [LadderRow],
    /// Signed-in player's own standing pinned below the ladder table, even if outside the page.
    pub ladder_own: Option<&'a LadderRow>,
    /// Whether a ladder-capable coordinator session is connected.
    pub ladder_connected: bool,
    /// Public profile card modal open over the dashboard, if inspecting a player.
    pub player_card: Option<PlayerCardView<'a>>,
    pub selected_hero: Option<usize>,
    pub demo_menu: DemoMenu,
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
    ToggleAllowBots(QueueCard),
    SelectHero(u16),
    ToggleHeroFilter(HeroFilter),
    HeroShowcaseToggleFullscreen,
    HeroShowcasePrev,
    HeroShowcaseNext,
    DemoHero,
    ToggleDemoMenu,
    ChooseDemoMap(DemoMap),
    RefreshLobbies,
    /// Choose the lobby of this number in the list.
    SelectLobby(u64),
    /// Join the one that is chosen.
    JoinLobby,
    SubmitLobbyPassword,
    HideJoinPassword,
    CloseLobbyPassword,
    CreateLobby,
    OpenDirectConnect,
    CloseDirectConnect,
    DirectJoin,
    JoinLocalServer,
    Seat(u8),
    /// Get up from the own seat and stay in the lobby.
    LeaveSeat,
    /// Remove the player of this number from the lobby.
    RemoveMember(u64),
    /// Be ready for the match of the lobby, which starts it for the owner, or be it no longer.
    LobbyReady(bool),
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
    Accounts(AccountsAction),
    RefreshRecordings,
    OpenReplay,
    WatchRecording(u16),
    LadderMode(bool),
    LadderFilter(LadderFilter),
    InspectPlayer(usize),
    InspectOwnPlayer,
    ClosePlayerCard,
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

struct LadderRowPanels {
    row: PanelId,
    rank: PanelId,
    avatar: PanelId,
    player: PanelId,
    rating: PanelId,
    confidence: PanelId,
    games: PanelId,
    record: PanelId,
}

pub struct Dashboard {
    pub ui: Ui,
    controls: Controls<MenuAction>,
    pages: [PanelId; MenuPage::PANELS.len()],
    open_page: Option<MenuPage>,
    /// Pages that were left and have not faded yet. One of them at most can still be seen.
    leaving_pages: Vec<MenuPage>,
    nav_buttons: [(MenuPage, PanelId); 5],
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
    profile_dock_avatar: PanelId,
    active_match_dock: PanelId,
    return_btn: PanelId,
    disconnect_btn: PanelId,
    reconnect_btn: PanelId,
    abandon_btn: PanelId,
    queue_cards: [PanelId; 4],
    queue_actions: [PanelId; 4],
    queue_action_labels: [PanelId; 4],
    queue_allow_bots: [PanelId; 4],
    queue_elapsed: [PanelId; 4],
    queue_status: PanelId,
    background: PanelId,
    hero_showcase_scene: PanelId,
    about_hero_scene: PanelId,
    hero_secondary_bar: PanelId,
    hero_secondary_content: PanelId,
    hero_secondary_tabs: PanelId,
    hero_tabs_root: PanelId,
    hero_tabs_icon: PanelId,
    hero_tab_loadout: PanelId,
    hero_tab_about: PanelId,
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
    hero_fullscreen: bool,
    demo_map_button: PanelId,
    demo_menu: PanelId,
    hero_abilities: BTreeMap<crate::hud::HeroId, Vec<(crate::hud::AbilityId, Image)>>,
    hero_hype: BTreeMap<crate::hud::HeroId, LocKey>,
    hero_lore: BTreeMap<crate::hud::HeroId, LocKey>,
    hero_mini_icons: BTreeMap<crate::hud::HeroId, Image>,
    active_showcase_hero: Option<crate::hud::HeroId>,
    /// The classes that the page of a hero and the one about a hero have for theirs.
    hero_page_classes: [Option<String>; 2],
    tooltips: crate::hud::tooltip::Tooltips,
    heroes: Vec<MountedHero>,
    hero_nav_order: Vec<usize>,
    lobby: LobbyPanels,
    profile: ProfilePanels,
    watch: WatchPanels,
    ladder_rows_body: PanelId,
    ladder_rows: Vec<LadderRowPanels>,
    ladder_own_section: PanelId,
    ladder_own_row: LadderRowPanels,
    player_card: PlayerCardPanels,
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
        &[
            "RankBadge",
            "BattleCupVictoryIcon",
            "ProfileNickname",
            "UserRichPresence",
        ],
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
        element(&mut instance, "QueueName")?
            .attributes
            .push(attr("text", card.name_token()));
        element(&mut instance, "QueueSummary")?
            .attributes
            .push(attr("text", card.desc_token()));
        element(&mut instance, "QueueElapsed")?.id = Some(format!("QueueElapsed{idx}"));
        element(&mut instance, "QueueActionLabel")?.id = Some(format!("QueueActionLabel{idx}"));
        element(&mut instance, "QueueAction")?.id = Some(format!("QueueAction{idx}"));
        element(&mut instance, "QueueAllowBots")?.id = Some(format!("QueueAllowBots{idx}"));
        element(&mut instance, "FXSearching")?.id = Some(format!("FXSearching{idx}"));
        element(&mut instance, "SearchingSmoke")?.id = Some(format!("SearchingSmoke{idx}"));
        slot.children.push(instance);
    }
    let root_xml = layout.root.take().ok_or(Error::NoRoot)?;
    Ok((layout.styles, root_xml))
}

fn build_ladder_page() -> Result<(Vec<StyleInclude>, Xml), Error> {
    let mut layout = parse_layout_xml(LADDER_XML)?;
    let template = profile::snippet(&layout, "LadderRow")?;
    let page = root(&mut layout)?;
    let mut rows: Vec<Xml> = profile::rows(&template, "LadderRow", MAX_LADDER_ROWS).collect();
    for row in rows.iter_mut().skip(1).step_by(2) {
        row.classes.push("Alternate".into());
    }
    element(page, "LadderRows")?.children = rows;
    let mut own_row = template;
    own_row.id = Some("LadderOwnRow".into());
    own_row.classes.push("OwnRow".into());
    element(page, "LadderOwnSection")?.children.push(own_row);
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

/// The stock page of a hero with its loadout. What it opens over itself is a page of its own here.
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
            "TabContents",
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
        // In the stock page it is the scene within that says so.
        preview.attributes.push(attr("allowrotation", "true"));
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

/// What there is to read about a hero: what the stock page of the hero shows over its loadout.
fn build_hero_about_page(stock: &mut Stock<'_>) -> Result<heatel::panorama::Layout, Error> {
    let mut layout = stock.layout("DOTAHeroPageNewV2")?;
    let page = root(&mut layout)?;
    page.kind = "HeroAboutPage".into();
    page.classes.push("SubTabAboutTabContents".into());
    keep(
        page,
        &["HeroLoadoutBackgroundImageContainer", "TabContents"],
    );
    keep(
        element(page, "TabContentsContainer")?,
        &["AboutTabContents"],
    );
    let scene = element(page, "AboutHeroScenePanel")?;
    scene
        .attributes
        .extend([attr("hittest", "false"), attr("fullbody", "true")]);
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

/// The stock button that tries a hero out, with the arrow beside it that opens the menu of the maps.
fn build_demo_mode_button_layout(stock: &mut Stock<'_>) -> Result<heatel::panorama::Layout, Error> {
    let mut layout = stock.layout("DemoModeButton")?;
    let tree = root(&mut layout)?;
    remove_by_class(tree, &["ReturnToDemo"]);
    let buttons = tree.children.iter_mut().flat_map(|row| &mut row.children);
    for button in buttons {
        let is_arrow = button.classes.iter().any(|class| class == "OptionsButton");
        let name = if is_arrow {
            "DemoMapButton"
        } else {
            "DemoHeroStartButton"
        };
        button.id = Some(name.into());
    }
    Ok(layout)
}

/// The stock menu of the maps. The game puts what is in it into the stock frame of such menus, which has the
/// sheets of both then.
fn build_demo_menu(stock: &mut Stock<'_>) -> Result<heatel::panorama::Layout, Error> {
    let mut layout = stock.layout(DEMO_MENU)?;
    // Under the maps the game asks whether friends may join, and nobody can here.
    let maps = root(&mut layout)?.children.drain(..).take(1).collect();
    let mut frame = stock.load_path("panorama/layout/context_menus/context_menu_base.vxml_c")?;
    let tree = root(&mut frame)?;
    tree.kind = DEMO_MENU.into();
    // What lies under the menu can still be clicked, and that closes it.
    tree.attributes = vec![attr("hittest", "false")];
    element(tree, "ContextMenuBody")?
        .classes
        .push("TopArrowVisible".into());
    element(tree, "Contents")?.children = maps;
    frame.styles.append(&mut layout.styles);
    Ok(frame)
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
        ladder_styles,
    ] {
        layout.styles.extend(styles);
    }
    layout.styles.push(StyleInclude {
        path: "s2r://panorama/styles/gemdota/dock.css".into(),
    });

    let (dialog, lobby_settings) = lobby::dialog(stock, &mut layout.styles)?;
    let (one_line_dialogs, one_line_frame) = lobby::one_line_dialogs(stock)?;
    let demo_menu = widget(DEMO_MENU, "DemoMapMenu".into());
    let player_card_host = player_card::host_xml();
    // Beside the menu, so that what blurs and darkens the menu leaves the dialogs alone.
    let popups = [demo_menu, dialog, player_card_host];
    let popups = popups.into_iter().chain(one_line_dialogs);
    root(&mut layout)?.children.extend(popups);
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
    for page in [&mut queue_root, &mut lobbies_root, &mut ladder_root] {
        page.classes.push("DashboardPage".into());
    }
    let stock_page = |kind: &str, name: &str| widget(kind, name.into());
    pages_host.children.extend([
        queue_root,
        stock_page("DOTAHeroesPage", "HeroesPage"),
        lobbies_root,
        ladder_root,
        stock_page("DOTAWatchDownloadsPage", "DOTAWatchDownloadsPage"),
        stock_page("DOTAProfileHeroStatsPage", "ProfilePage"),
        stock_page("DOTAHeroPageNewV2", "HeroShowcasePage"),
        stock_page("HeroAboutPage", "HeroAboutPage"),
    ]);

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
    // spacing, and selection rule applies natively; drop all unused Valve tabs. The replays of this
    // computer have nothing of the Valve tab that shows live games and tournaments, so theirs is an
    // own tab in the stock class.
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
    let mut replays = element(nav, "TopBarLearn")?.clone();
    replays.id = Some("TopBarReplays".into());
    nav.children.push(replays);
    for (id, token) in [
        ("TopBarHeroes", "#DOTA_MainMenu_Heroes"),
        ("TopBarCollection", "#DotaOSS_Nav_Lobbies"),
        ("TopBarLearn", "#DotaOSS_Nav_Ladder"),
        ("TopBarReplays", "#DotaOSS_Nav_Watch"),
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
    doc.register(one_line_frame)?;
    doc.register(build_demo_menu(stock)?)?;
    doc.register(stock.layout("DOTASettingsEnum")?)?;
    profile::register(stock, &mut doc)?;
    watch::register(stock, &mut doc)?;

    // Register stock Hero Grid & Hero Showcase pages + child templates + stock ability/text tooltips.
    doc.register(build_heroes_grid_page(stock)?)?;
    doc.register(build_hero_showcase_page(stock)?)?;
    doc.register(build_hero_about_page(stock)?)?;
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

        let mut pages = [ui.root(); MenuPage::PANELS.len()];
        for (page, name) in pages.iter_mut().zip(MenuPage::PANELS) {
            *page = ui.named(name)?;
        }
        let nav_buttons = [
            (MenuPage::Home, ui.named("TopBarHome")?),
            (MenuPage::Heroes, ui.named("TopBarHeroes")?),
            (MenuPage::Lobbies, ui.named("TopBarCollection")?),
            (MenuPage::Ladder, ui.named("TopBarLearn")?),
            (MenuPage::Watch, ui.named("TopBarReplays")?),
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
        let profile_dock_avatar = profile::avatar_image(&ui, profile_dock, "AvatarImage")?;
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
        let queue_allow_bots = [
            ui.named("QueueAllowBots0")?,
            ui.named("QueueAllowBots1")?,
            ui.named("QueueAllowBots2")?,
            ui.named("QueueAllowBots3")?,
        ];
        let queue_elapsed = [
            ui.named("QueueElapsed0")?,
            ui.named("QueueElapsed1")?,
            ui.named("QueueElapsed2")?,
            ui.named("QueueElapsed3")?,
        ];
        let queue_status = ui.named("QueueStatus")?;

        let background = ui.named("DashboardBackgroundManager")?;
        let hero_showcase_page = pages[MenuPage::Hero as usize];
        let hero_about_page = pages[MenuPage::HeroAbout as usize];
        let hero_showcase_scene = ui.resolve(hero_showcase_page, "FocusedHeroSetPreview")?;
        let about_hero_scene = ui.resolve(hero_about_page, "AboutHeroScenePanel")?;
        let hero_secondary_bar = ui.named("TopBarSecondaryContainer")?;
        let hero_secondary_content = ui.named("TopBarSecondaryContent")?;
        let hero_secondary_tabs = ui.named("TopBarSecondaryTabs")?;
        let hero_tabs_root = ui.named("HeroesSecondaryNav")?;
        let hero_tabs_icon = ui.resolve(hero_tabs_root, "HeroImage")?;
        let hero_tab_loadout = ui.resolve(hero_tabs_root, "HeroesLoadout")?;
        let hero_tab_about = ui.resolve(hero_tabs_root, "HeroesAbout")?;
        let hero_prev_btn = ui.resolve(hero_tabs_root, "PreviousHero")?;
        let hero_next_btn = ui.resolve(hero_tabs_root, "NextHero")?;
        let hero_about_contents = ui.resolve(hero_about_page, "AboutTabContents")?;
        let hero_attack_type_icon = ui.resolve(hero_showcase_page, "HeroAttackTypeIcon")?;
        let hero_fullscreen_btn = ui.resolve(hero_showcase_page, "FullscreenButton")?;
        let hero_fullscreen_close = ui.resolve(hero_showcase_page, "FullscreenCloseButton")?;
        let hero_lore_label = ui.resolve(hero_about_contents, "HeroLore")?;
        let demo_button_root = ui.resolve(hero_showcase_page, "DemoHeroButton")?;
        let demo_start_btn = ui.resolve(demo_button_root, "DemoHeroStartButton")?;
        let demo_map_button = ui.resolve(demo_button_root, "DemoMapButton")?;
        let demo_menu = ui.named("DemoMapMenu")?;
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

        let grid = ui.resolve(pages[MenuPage::Heroes as usize], "HeroGrid")?;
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

        let profile_page = pages[MenuPage::Profile as usize];
        let profile = ProfilePanels::find(&mut ui, &mut controls, profile_page)?;
        let watch = WatchPanels::find(&mut ui, &mut controls, pages[MenuPage::Watch as usize])?;
        let find_ladder_row = |ui: &Ui, name: &str| -> Result<LadderRowPanels, Error> {
            let row = ui.named(name)?;
            Ok(LadderRowPanels {
                row,
                rank: ui.resolve(row, "Rank")?,
                avatar: profile::avatar_image(ui, row, "Avatar")?,
                player: ui.resolve(row, "Player")?,
                rating: ui.resolve(row, "Rating")?,
                confidence: ui.resolve(row, "Confidence")?,
                games: ui.resolve(row, "Games")?,
                record: ui.resolve(row, "Record")?,
            })
        };
        let ladder_rows_body = ui.named("LadderRows")?;
        let mut ladder_rows = Vec::with_capacity(MAX_LADDER_ROWS);
        for i in 0..MAX_LADDER_ROWS {
            let panels = find_ladder_row(&ui, &format!("LadderRow{i}"))?;
            controls.bind(&mut ui, panels.row, MenuAction::InspectPlayer(i), 0)?;
            ladder_rows.push(panels);
        }
        let ladder_own_section = ui.named("LadderOwnSection")?;
        let ladder_own_row = find_ladder_row(&ui, "LadderOwnRow")?;
        controls.bind(&mut ui, ladder_own_row.row, MenuAction::InspectOwnPlayer, 0)?;
        let player_card = PlayerCardPanels::find(&mut ui, &mut controls)?;

        // Bind static chrome & page controls.
        for (id, action) in [
            (ui.named("DOTASettingsRebornButton")?, MenuAction::Settings),
            (quit_button, MenuAction::Quit),
            (profile_dock, MenuAction::OpenPage(MenuPage::Profile)),
            (return_btn, MenuAction::ReturnToGame),
            (disconnect_btn, MenuAction::DisconnectMatch),
            (reconnect_btn, MenuAction::ReconnectMatch),
            (abandon_btn, MenuAction::AbandonMatch),
            (hero_prev_btn, MenuAction::HeroShowcasePrev),
            (hero_next_btn, MenuAction::HeroShowcaseNext),
            (hero_tab_loadout, MenuAction::OpenPage(MenuPage::Hero)),
            (hero_tab_about, MenuAction::OpenPage(MenuPage::HeroAbout)),
            (
                hero_fullscreen_btn,
                MenuAction::HeroShowcaseToggleFullscreen,
            ),
            (
                hero_fullscreen_close,
                MenuAction::HeroShowcaseToggleFullscreen,
            ),
            (demo_start_btn, MenuAction::DemoHero),
            (demo_map_button, MenuAction::ToggleDemoMenu),
            (ui.named("LadderMode0")?, MenuAction::LadderMode(false)),
            (ui.named("LadderMode1")?, MenuAction::LadderMode(true)),
            (
                ui.named("HumansTab")?,
                MenuAction::LadderFilter(LadderFilter::Humans),
            ),
            (
                ui.named("BotsTab")?,
                MenuAction::LadderFilter(LadderFilter::Bots),
            ),
        ] {
            controls.bind(&mut ui, id, action, 0)?;
        }
        for (page, button) in nav_buttons {
            controls.bind(&mut ui, button, MenuAction::OpenPage(page), 0)?;
        }
        for map in DemoMap::ALL {
            let button = ui.resolve(demo_menu, map.button())?;
            controls.bind(&mut ui, button, MenuAction::ChooseDemoMap(map), 0)?;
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
                queue_allow_bots[idx],
                MenuAction::ToggleAllowBots(card),
                0,
            )?;
        }
        let hero_nav_order = build_hero_nav_order(&heroes);
        for page in pages {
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
            profile_dock_avatar,
            active_match_dock,
            return_btn,
            disconnect_btn,
            reconnect_btn,
            abandon_btn,
            queue_cards,
            queue_actions,
            queue_action_labels,
            queue_allow_bots,
            queue_elapsed,
            queue_status,
            background,
            hero_showcase_scene,
            about_hero_scene,
            hero_secondary_bar,
            hero_secondary_content,
            hero_secondary_tabs,
            hero_tabs_root,
            hero_tabs_icon,
            hero_tab_loadout,
            hero_tab_about,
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
            hero_fullscreen: false,
            demo_map_button,
            demo_menu,
            hero_abilities: BTreeMap::new(),
            hero_hype: BTreeMap::new(),
            hero_lore: BTreeMap::new(),
            hero_mini_icons: BTreeMap::new(),
            active_showcase_hero: None,
            hero_page_classes: [None, None],
            tooltips,
            heroes,
            hero_nav_order,
            lobby,
            profile,
            watch,
            ladder_rows_body,
            ladder_rows,
            ladder_own_section,
            ladder_own_row,
            player_card,
            revision: None,
        };
        let initial_state = DashboardState {
            player_name: PlayerText::new("Player")?,
            allow_bots: [true; QueueCard::ALL.len()],
            ..DashboardState::default()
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

    /// Lets the player type the password of a lobby without a click on its field.
    pub fn focus_lobby_password(&mut self) -> Result<(), Error> {
        self.lobby.focus_password(&mut self.ui)?;
        self.ui.flush();
        Ok(())
    }

    /// The mode of [`super::LOBBY_MODES`] that is chosen over the list of the lobbies, if one is.
    pub fn lobby_mode_filter(&self) -> Result<Option<usize>, Error> {
        self.lobby.mode_filter(&self.ui)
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
        if self.open_page != Some(MenuPage::Hero) || self.hero_fullscreen {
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
        self.frame_pages()?;
        Ok(work)
    }

    fn panel_of(&self, page: MenuPage) -> PanelId {
        self.pages[page as usize]
    }

    /// Opens a page. The last one goes first and this one comes after it, so that only one of them is
    /// ever to be seen. The first page of all is there at once.
    ///
    /// A page that is wanted again before it has gone is the one that is seen, and turns back without a
    /// wait. Any other waits for as long as a page takes to go, which is enough for whichever was seen.
    fn turn_to(&mut self, page: MenuPage) -> Result<(), Error> {
        if self.open_page == Some(page) {
            return Ok(());
        }
        let panel = self.panel_of(page);
        let is_seen = self.ui.panel(panel)?.geometry.opacity > Ratio::ZERO;
        let returns = is_seen && self.leaving_pages.contains(&page);
        self.leaving_pages.retain(|&leaving| leaving != page);
        self.ui.set_visible(panel, true)?;
        self.ui.toggle(panel, "PageReturns", returns)?;
        self.ui.toggle(panel, "PageVisible", true)?;
        self.ui.pointer_active(panel, true)?;
        let Some(last) = self.open_page.replace(page) else {
            return self.ui.cancel_motion(panel);
        };
        let last_panel = self.panel_of(last);
        self.ui.toggle(last_panel, "PageVisible", false)?;
        self.ui.pointer_active(last_panel, false)?;
        self.leaving_pages.push(last);
        Ok(())
    }

    /// Hides the pages that have faded.
    fn put_away_pages(&mut self) -> Result<(), Error> {
        let (ui, pages) = (&self.ui, &self.pages);
        let has_faded = |page: &mut MenuPage| !ui.panel_moving(pages[*page as usize]);
        let faded: Vec<_> = self.leaving_pages.extract_if(.., has_faded).collect();
        for page in faded {
            self.ui.set_visible(self.panel_of(page), false)?;
            let scene = match page {
                MenuPage::Hero => self.hero_showcase_scene,
                MenuPage::HeroAbout => self.about_hero_scene,
                _ => continue,
            };
            self.ui.set_scene_unit(scene, None)?;
        }
        Ok(())
    }

    /// What is around the pages belongs to them: the tabs of a hero come and go with the pages of the
    /// hero, and the common backdrop goes once the hero's own covers it.
    fn frame_pages(&mut self) -> Result<(), Error> {
        let is_of_hero = self.open_page.is_some_and(MenuPage::is_of_hero);
        let leaves_hero = self.leaving_pages.iter().any(|page| page.is_of_hero());
        let has_come = self.leaving_pages.is_empty();
        let is_still = self
            .open_page
            .is_some_and(|page| !self.ui.panel_moving(self.panel_of(page)));
        let has_tabs = is_of_hero && (has_come || leaves_hero);
        self.ui.toggle(
            self.background,
            "HideDashboardBackground",
            is_of_hero && has_come && is_still,
        )?;
        self.ui
            .set_visible(self.hero_secondary_bar, has_tabs || leaves_hero)?;
        for panel in [self.hero_secondary_content, self.hero_secondary_tabs] {
            self.ui.toggle(panel, "Hidden", !has_tabs)?;
        }
        Ok(())
    }

    fn update(&mut self, state: &DashboardState<'_>, revision: u64) -> Result<(), Error> {
        // 1. Active page visibility & top-bar selection + background highlight + history buttons.
        let shown_hero = state
            .selected_hero
            .filter(|&idx| state.page.is_of_hero() && idx < self.heroes.len());
        // Without its hero the page has nothing to show.
        let page = if state.page.is_of_hero() && shown_hero.is_none() {
            MenuPage::Heroes
        } else {
            state.page
        };
        self.turn_to(page)?;
        self.frame_pages()?;
        let fullscreen = page == MenuPage::Hero && self.hero_fullscreen;
        self.ui
            .toggle(self.ui.root(), "FullscreenPage", fullscreen)?;
        self.ui
            .toggle(self.panel_of(MenuPage::Hero), "FullscreenPage", fullscreen)?;
        self.ui
            .toggle(self.hero_fullscreen_close, "Show", fullscreen)?;
        let tab = if page.is_of_hero() {
            MenuPage::Heroes
        } else {
            page
        };
        for (page, button) in self.nav_buttons {
            self.ui.set_selected(button, page == tab)?;
        }
        for (page, class) in [
            (MenuPage::Home, "TopBarHome"),
            (MenuPage::Heroes, "TopBarHeroes"),
            (MenuPage::Lobbies, "TopBarCollection"),
            (MenuPage::Ladder, "TopBarWatch"),
            (MenuPage::Watch, "TopBarLearn"),
        ] {
            self.ui.toggle(self.top_bar_bg, class, tab == page)?;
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
        self.ui
            .bind_image(self.profile_dock_avatar, state.profile.avatar.clone())?;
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

        // 3. Home page queue cards & status notice.
        let match_locked = state.active_match != ActiveMatchDock::Idle;
        // Whoever is in a lobby plays in that one next.
        let search_locked = match_locked || state.room.is_some();
        let find_tok = self.ui.token("DOTA_FindMatch")?;
        let cancel_tok = self.ui.token("DOTA_Cancel")?;
        for card in QueueCard::ALL {
            let idx = card.index();
            let is_searching_this = state.searching.is_some_and(|(q, _)| q == card);
            let is_searching_other = state.searching.is_some_and(|(q, _)| q != card);
            let disabled = !is_searching_this && (search_locked || is_searching_other);
            self.ui
                .toggle(self.queue_cards[idx], "QueueSearching", is_searching_this)?;
            self.ui
                .toggle(self.queue_cards[idx], "QueueDisabled", disabled)?;
            self.ui
                .toggle(self.queue_actions[idx], "Green", !is_searching_this)?;
            self.ui
                .toggle(self.queue_actions[idx], "Red", is_searching_this)?;
            self.ui.set_enabled(self.queue_actions[idx], !disabled)?;
            let allow_bots = self.queue_allow_bots[idx];
            self.ui
                .set_enabled(allow_bots, !disabled && !is_searching_this)?;
            self.ui.set_selected(allow_bots, state.allow_bots[idx])?;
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
        let demo_button = self
            .ui
            .resolve(self.panel_of(MenuPage::Hero), "DemoHeroStartButton")?;
        self.ui.set_enabled(demo_button, !match_locked)?;
        let create_button = self.ui.named("CreateLobbyButton")?;
        self.ui.set_enabled(create_button, !match_locked)?;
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
        self.active_showcase_hero = shown_hero.map(|idx| self.heroes[idx].id);
        if let Some(idx) = shown_hero {
            self.bind_hero_showcase(page, idx, state.hero_search)?;
        }
        self.bind_demo_menu(state.demo_menu, page)?;

        // 5. Lobbies page.
        let (ui, controls) = (&mut self.ui, &mut self.controls);
        self.lobby.bind_room(ui, controls, state.room, revision)?;
        if state.room.is_none() {
            let (rows, search) = (state.lobbies, state.lobby_search);
            self.lobby
                .bind_browser(ui, controls, rows, state.lobby_browser, search)?;
        }
        self.lobby
            .bind_password(ui, state.lobby_password.as_ref())?;
        self.lobby
            .bind_dialog(ui, state.lobby_form.as_ref(), state.lobby_maps)?;
        self.lobby
            .bind_direct_connect(ui, state.direct_connect.as_ref())?;

        // 6. Profile and Watch pages.
        let heroes = &self.heroes;
        let hero = |id: crate::hud::HeroId| {
            let hero = heroes.iter().find(|hero| hero.id == id)?;
            Some((hero.name.clone(), hero.portrait.clone()))
        };
        self.profile
            .bind(ui, &state.profile, &state.player_name, hero)?;
        let notice = state.status_message.as_ref();
        let notice = notice.filter(|_| state.page == MenuPage::Watch);
        self.watch.bind(
            ui,
            controls,
            state.recordings,
            state.recordings_on_disk,
            notice,
            revision,
        )?;

        // 7. Ladder page.
        for (id, sel) in [
            ("LadderMode0", !state.ladder_mode_all_pick),
            ("LadderMode1", state.ladder_mode_all_pick),
            ("HumansTab", state.ladder_filter == LadderFilter::Humans),
            ("BotsTab", state.ladder_filter == LadderFilter::Bots),
        ] {
            let tab = self.ui.named(id)?;
            self.ui.set_selected(tab, sel)?;
        }
        let search = self.ui.named("LadderSearch")?;
        type_in(&mut self.ui, search, state.ladder_search)?;
        let notice = self.ui.named("LadderNotice")?;
        let why_empty = if !state.ladder_search.trim().is_empty() {
            "DotaOSS_Ladder_NotFound"
        } else if state.ladder_connected {
            "DotaOSS_Ladder_NoPlayers"
        } else {
            "DotaOSS_Ladder_Empty"
        };
        let why_empty = self.ui.token(why_empty)?;
        self.ui.set_visible(notice, state.ladder_rows.is_empty())?;
        self.ui
            .native_text(notice, Some(UiText::Token(why_empty)))?;
        self.bind_ladder(state.ladder_rows, state.ladder_own)?;
        self.player_card
            .bind(&mut self.ui, state.player_card.as_ref())?;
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

    /// Whether a point of the screen is on the open menu of the maps, or on the arrow that opens it.
    #[must_use]
    pub fn is_on_demo_menu(&self, point: [LayoutUnit; 2]) -> bool {
        let is_on = |panel: PanelId| {
            let panel = self.ui.panel(panel).ok();
            panel.is_some_and(|panel| {
                panel.geometry.visible && panel.geometry.bounds().contains(point)
            })
        };
        let body = self.ui.resolve(self.demo_menu, "ContextMenuBody").ok();
        body.is_some_and(is_on) || is_on(self.demo_map_button)
    }

    /// The menu hangs under the arrow beside the demo button. Its own arrow points at the middle of that one,
    /// where the game has it a little to the left, and the menu a little to the right.
    fn bind_demo_menu(&mut self, menu: DemoMenu, page: MenuPage) -> Result<(), Error> {
        const TO_THE_RIGHT: LayoutUnit = LayoutUnit::px(2);
        const ARROW_TO_THE_LEFT: LayoutUnit = LayoutUnit::px(1);
        let is_open = menu.is_open && page == MenuPage::Hero;
        self.ui.set_visible(self.demo_menu, is_open)?;
        if !is_open {
            return Ok(());
        }
        for (map, is_there) in DemoMap::ALL.into_iter().zip(menu.has_map) {
            let button = self.ui.resolve(self.demo_menu, map.button())?;
            self.ui.set_selected(button, map == menu.map)?;
            self.ui.set_visible(button, is_there)?;
        }
        self.ui.flush();
        let body = self.ui.resolve(self.demo_menu, "ContextMenuBody")?;
        let arrow = self.ui.resolve(self.demo_menu, "TopArrow")?;
        let button = self.ui.panel(self.demo_map_button)?.geometry.bounds();
        let [width, _] = self.ui.panel(body)?.geometry.rect.size;
        let [arrow_width, _] = self.ui.panel(arrow)?.geometry.rect.size;
        let middle = button.origin[0] + button.size[0].scaled(1, 2);
        let left = (middle + TO_THE_RIGHT - width.scaled(1, 2)).max(LayoutUnit::ZERO);
        let place = |left, top| PanelPlacement {
            margin_left: Some(left),
            margin_top: top,
            ..PanelPlacement::default()
        };
        self.ui
            .set_panel_placement(body, place(left, Some(button.end(1))))?;
        let left = middle - ARROW_TO_THE_LEFT - arrow_width.scaled(1, 2) - left;
        self.ui.set_panel_placement(arrow, place(left, None))
    }

    fn bind_hero_showcase(
        &mut self,
        shown: MenuPage,
        idx: usize,
        hero_search: &str,
    ) -> Result<(), Error> {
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
        let page = self.panel_of(shown);
        let is_about = shown == MenuPage::HeroAbout;
        let complexity = stats.map_or(1, |s| s.complexity);

        for (class, active) in [
            ("Strength", attribute == Attribute::Strength),
            ("Agility", attribute == Attribute::Agility),
            ("Intelligence", attribute == Attribute::Intelligence),
            ("Universal", attribute == Attribute::Universal),
            ("Complexity2", complexity == 2),
            ("Complexity3", complexity >= 3),
        ] {
            self.ui.toggle(page, class, active)?;
        }
        // The stock sheets give each hero a backdrop by this class.
        let known = &mut self.hero_page_classes[usize::from(is_about)];
        if known.as_deref() != Some(hero_class) {
            if let Some(previous) = known.replace(hero_class.to_owned()) {
                self.ui.toggle(page, &previous, false)?;
            }
            self.ui.toggle(page, hero_class, true)?;
        }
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
        if is_about {
            let title = self.ui.token("DOTA_HeroLoadout_About")?;
            self.ui
                .string(page, "selected_tab_title", UiText::Token(title))?;
            let nothing = UiText::Player(PlayerText::default());
            let hype = self.hero_hype.get(&hero_id).cloned();
            self.ui
                .string(page, "hero_hype", hype.map_or(nothing, UiText::Token))?;
            self.ui
                .set_token(self.hero_lore_label, self.hero_lore.get(&hero_id).cloned())?;
        }
        // That of the other page is let go of when the page has gone.
        let scene = if is_about {
            self.about_hero_scene
        } else {
            self.hero_showcase_scene
        };
        self.ui.set_scene_unit(scene, Some(hero_key))?;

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
            // Each of the two pages tells some of them.
            if let Ok(shown) = self.ui.text_var(page, key) {
                let value = PlayerText::new(value)?;
                self.ui.set_text(&shown, UiText::Player(value))?;
            }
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
            if let Ok(shown) = self.ui.integer_var(page, key) {
                self.ui.set_integer(&shown, value)?;
            }
        }
        Ok(())
    }

    /// Returns the index range of ladder rows currently overlapping the `#LadderRows` viewport,
    /// capped to `max_visible` rows so remote avatars pack into bounded sheet cells cleanly.
    #[must_use]
    pub fn visible_ladder_range(&self, count: usize, max_visible: usize) -> std::ops::Range<usize> {
        let count = count.min(self.ladder_rows.len());
        if count == 0 || max_visible == 0 {
            return 0..0;
        }
        let Ok(body) = self.ui.panel(self.ladder_rows_body) else {
            return 0..count.min(max_visible);
        };
        let box_bounds = body.geometry.bounds();
        if box_bounds.size[1] <= LayoutUnit::ZERO {
            return 0..count.min(max_visible);
        }
        let top = box_bounds.origin[1];
        let bottom = box_bounds.end(1);
        let mut first = None;
        let mut last = 0usize;
        for (idx, slot) in self.ladder_rows.iter().enumerate().take(count) {
            let Ok(panel) = self.ui.panel(slot.row) else {
                continue;
            };
            if !panel.geometry.visible {
                continue;
            }
            let bounds = panel.geometry.bounds();
            if bounds.end(1) >= top && bounds.origin[1] <= bottom {
                if first.is_none() {
                    first = Some(idx);
                }
                last = idx + 1;
            }
        }
        let Some(start) = first else {
            return 0..count.min(max_visible);
        };
        start..last.min(start + max_visible)
    }

    fn bind_ladder(&mut self, rows: &[LadderRow], own: Option<&LadderRow>) -> Result<(), Error> {
        for i in 0..self.ladder_rows.len() {
            let slot_row = self.ladder_rows[i].row;
            let Some(entry) = rows.get(i) else {
                self.ui.set_visible(slot_row, false)?;
                continue;
            };
            self.ui.set_visible(slot_row, true)?;
            bind_ladder_row_cells(&mut self.ui, &self.ladder_rows[i], entry)?;
        }
        self.ui
            .set_visible(self.ladder_own_section, own.is_some())?;
        if let Some(entry) = own {
            self.ui.set_visible(self.ladder_own_row.row, true)?;
            bind_ladder_row_cells(&mut self.ui, &self.ladder_own_row, entry)?;
        }
        Ok(())
    }
}

fn bind_ladder_row_cells(
    ui: &mut Ui,
    slot: &LadderRowPanels,
    entry: &LadderRow,
) -> Result<(), Error> {
    if let Ok(pt) = PlayerText::new(&format!("#{}", entry.rank)) {
        ui.native_text(slot.rank, Some(UiText::Player(pt)))?;
    }
    ui.bind_image(slot.avatar, entry.avatar.clone())?;
    ui.native_text(slot.player, Some(UiText::Player(entry.player.clone())))?;
    if let Ok(pt) = PlayerText::new(&entry.rating.to_string()) {
        ui.native_text(slot.rating, Some(UiText::Player(pt)))?;
    }
    if let Ok(pt) = PlayerText::new(&format!("±{}", entry.confidence)) {
        ui.native_text(slot.confidence, Some(UiText::Player(pt)))?;
    }
    if let Ok(pt) = PlayerText::new(&entry.games.to_string()) {
        ui.native_text(slot.games, Some(UiText::Player(pt)))?;
    }
    if let Ok(pt) = PlayerText::new(&format!("{}-{}", entry.wins, entry.losses)) {
        ui.native_text(slot.record, Some(UiText::Player(pt)))?;
    }
    Ok(())
}
