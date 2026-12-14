//! Custom original-`gemdota` Panorama Dashboard over stock Dota 7.42a shell chrome
//! (`DOTADashboard` top bar + `dashboard_background_default` backdrop + bottom-left Profile
//! dock + conditional bottom-right Active Match dock + 5 custom Panorama pages:
//! Home queue cards, Heroes grid/showcase, Lobbies, Profile & Local Replays, and Ladder).
//! Zero Valve side Play drawer.
use super::{
    Controls, keep,
    markup::parse_layout_xml,
    pick::{self, Attribute, Hero},
    remove,
};
use crate::{
    Document, Error, Image, LocKey, PanelId, PlayerText, Stock, Target, Ui, UiText, UiTime,
    Viewport, Work,
    stock::{element, root, widget},
};
use heatel::panorama::{Attribute as XmlAttr, Panel as Xml, StyleInclude};

const QUEUE_XML: &str = include_str!("../../assets/menu/queue.xml");
const HEROES_XML: &str = include_str!("../../assets/menu/heroes.xml");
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
pub enum LobbiesTab {
    #[default]
    Service,
    Local,
    Direct,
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

/// Conditional bottom-right Active Match rejoin dock state (completely collapsed when `Idle`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ActiveMatchDock {
    #[default]
    Idle,
    Running,
    Disconnected,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Seat {
    pub player: Option<PlayerText>,
    pub avatar: Option<Image>,
    pub local: bool,
    pub selectable: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Lobby {
    pub title: PlayerText,
    pub host: PlayerText,
    pub seats: [Seat; 10],
    pub can_start: bool,
    pub can_edit: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LobbyRow {
    pub name: PlayerText,
    pub players: u16,
    pub capacity: u16,
    pub mode: LocKey,
    pub region: LocKey,
    pub locked: bool,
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
    pub lobbies_tab: LobbiesTab,
    pub local_mode_all_pick: bool,
    pub lobbies: &'a [LobbyRow],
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
    HeroShowcaseBack,
    HeroShowcasePrev,
    HeroShowcaseNext,
    DemoHero,
    LobbiesTab(LobbiesTab),
    SelectLocalMode(bool),
    LaunchLocal,
    RefreshLobbies,
    CreateLobby,
    JoinLobbyRow(u16),
    DirectJoin,
    Seat(u8),
    Leave,
    Edit,
    Start,
    ProfileTab(ProfileTab),
    RefreshRecordings,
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
    attribute: Attribute,
    name: LocKey,
    display_lower: String,
    portrait: Option<Image>,
    panel: PanelId,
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
    heroes_grid_pane: PanelId,
    hero_showcase_pane: PanelId,
    hero_showcase_name: PanelId,
    hero_showcase_attr: PanelId,
    hero_showcase_summary: PanelId,
    hero_showcase_notice: PanelId,
    heroes: Vec<MountedHero>,
    lobbies_service_pane: PanelId,
    lobbies_local_pane: PanelId,
    lobbies_direct_pane: PanelId,
    service_browser_host: PanelId,
    service_room_host: PanelId,
    lobby_browser: PanelId,
    lobby_room: PanelId,
    lobby_entries: Vec<PanelId>,
    profile_history_pane: PanelId,
    profile_services_pane: PanelId,
    profile_account_pane: PanelId,
    recording_rows: Vec<RecordingRowPanels>,
    ladder_rows: Vec<LadderRowPanels>,
    revision: Option<u64>,
}

fn attr(name: &str, value: &str) -> XmlAttr {
    XmlAttr {
        name: name.to_owned(),
        value: value.to_owned(),
    }
}

fn text_panel(kind: &str, id: Option<&str>, classes: &[&str], text: Option<&str>) -> Xml {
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
                &["ButtonBevel", "DockAction", "Red"],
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
                &["ButtonBevel", "DockAction", "Red"],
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

/// Derive the stock right-side Exit slot box and slant opacity-mask directly from `dashboard.vcss_c`
/// (`#TopBarExitHover` width & picture, `.TopBarRightBackground` art height) so `#TopBarDefaultBackground`
/// shows only the slanted Exit slot without unused Valve slots.
fn exit_slot_inline_style(
    stock: &mut Stock<'_>,
    styles: &[StyleInclude],
) -> Result<Option<String>, Error> {
    let mut exit_width: Option<String> = None;
    let mut exit_shape: Option<String> = None;
    let mut right_height: Option<String> = None;
    for include in styles {
        let Ok(sheet) = stock.stylesheet(&include.path) else {
            continue;
        };
        for rule in &sheet.rules {
            let is_exit_hover = rule.selectors.iter().any(|sel| {
                matches!(
                    sel.segments.as_slice(),
                    [only]
                        if only.compound.id.as_deref() == Some("TopBarExitHover")
                            && only.compound.classes.is_empty()
                            && only.compound.pseudos.is_empty()
                )
            });
            let is_right_bg = rule.selectors.iter().any(|sel| {
                matches!(
                    sel.segments.as_slice(),
                    [only]
                        if only.compound.id.is_none()
                            && only.compound.classes == ["TopBarRightBackground"]
                            && only.compound.pseudos.is_empty()
                )
            });
            for decl in &rule.declarations {
                if is_exit_hover {
                    if decl.property == "width" {
                        exit_width = Some(decl.value.trim().to_owned());
                    } else if decl.property == "background-image" {
                        exit_shape = Some(decl.value.trim().to_owned());
                    }
                }
                if is_right_bg && decl.property == "background-size" {
                    let mut parts = decl.value.split_ascii_whitespace();
                    let _ = parts.next();
                    if let Some(h) = parts.next() {
                        right_height = Some(h.to_owned());
                    }
                }
            }
        }
    }
    Ok(match (exit_width, right_height, exit_shape) {
        (Some(w), Some(h), Some(shape)) => Some(format!(
            "width: {w}; height: {h}; opacity-mask: {shape} 1.0;"
        )),
        _ => None,
    })
}

fn build_shell(
    stock: &mut Stock<'_>,
    browser_capacity: u16,
    heroes: &[Hero],
) -> Result<Document, Error> {
    let mut layout = stock.layout("DOTADashboard")?;
    let exit_slot_style = exit_slot_inline_style(stock, &layout.styles)?;
    let dashboard = root(&mut layout)?;
    dashboard.classes.retain(|s| s != "InitialDisplay");
    if !dashboard.classes.iter().any(|s| s == "HighResTopBar") {
        dashboard.classes.push("HighResTopBar".into());
    }
    keep(element(dashboard, "DashboardCenter")?, &["DashboardCore"]);

    let backdrop = element(dashboard, "DashboardBackgroundManager")?;
    backdrop
        .attributes
        .retain(|a| a.name != "override-background");
    let mut default_bg = stock.load_path("panorama/layout/dashboard_background_default.vxml_c")?;
    backdrop
        .children
        .push(default_bg.root.take().ok_or(Error::NoRoot)?);
    layout.styles.extend(default_bg.styles);

    // Build all 5 custom original-gemdota Panorama pages directly inside `#DashboardPages`
    // and extract stock `DOTAProfileBattleStatsPage` `#Header` for `#FriendlistBottom`.
    let (queue_styles, queue_root) = build_queue_page()?;
    let mut heroes_layout = parse_layout_xml(HEROES_XML)?;
    let heroes_root = heroes_layout.root.take().ok_or(Error::NoRoot)?;
    let mut lobbies_layout = parse_layout_xml(LOBBIES_XML)?;
    let lobbies_root = lobbies_layout.root.take().ok_or(Error::NoRoot)?;
    let (profile_styles, profile_root) = build_profile_page()?;
    let (ladder_styles, ladder_root) = build_ladder_page()?;
    let (stock_profile_styles, stock_profile_header) = build_stock_profile_header(stock)?;

    for styles in [
        stock_profile_styles,
        queue_styles,
        heroes_layout.styles,
        lobbies_layout.styles,
        profile_styles,
        ladder_styles,
    ] {
        layout.styles.extend(styles);
    }
    layout.styles.push(StyleInclude {
        path: "s2r://panorama/styles/gemdota/dock.css".into(),
    });

    let foreground = element(root(&mut layout)?, "DashboardForeground")?;
    // Keep stock DashboardPages + stock SocialControls (#FriendlistBottom) + stock TopBar;
    // strictly drop Valve's PlaySlideOut side drawer, Friends list, Party, Guilds, and Coaching.
    keep(foreground, &["DashboardPages", "SocialControls", "TopBar"]);
    let pages_host = element(foreground, "DashboardPages")?;
    pages_host.children.clear();
    pages_host.children.push(queue_root);
    pages_host.children.push(heroes_root);
    pages_host.children.push(lobbies_root);
    pages_host.children.push(profile_root);
    pages_host.children.push(ladder_root);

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
            "LeftTopBarPostGame",
            "TopBarViolators",
            "PlusButtonParticlesOverlay",
            "TopBarDescendingContent",
            "DOTASettingsRebornButton",
            "DOTASettingsViolator",
        ],
    );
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
    if let Some(style) = &exit_slot_style
        && let Ok(default_bg) = element(top_bg, "TopBarDefaultBackground")
    {
        default_bg
            .attributes
            .retain(|a| !a.name.eq_ignore_ascii_case("style"));
        default_bg.attributes.push(attr("style", style));
    }
    let settings_btn = element(top, "DOTASettingsButton")?;
    if !settings_btn
        .classes
        .iter()
        .any(|c| c == "ActiveSettingsButton")
    {
        settings_btn.classes.push("ActiveSettingsButton".into());
    }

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

    // Register stock Lobby Browser & Lobby Room templates for Lobbies -> Service Lobbies.
    let mut browser = stock.layout("DOTALobbyBrowser")?;
    let container = element(root(&mut browser)?, "LobbyInstanceContainer")?;
    for i in 0..browser_capacity {
        container
            .children
            .push(widget("DOTALobbyBrowserInstance", format!("LobbyRow{i}")));
    }
    doc.register(browser)?;
    doc.register(stock.layout("DOTALobbyBrowserInstance")?)?;
    let mut room = stock.layout("DOTALobby")?;
    let room_tree = root(&mut room)?;
    keep(room_tree, &["BackgroundClickCatcher", "LobbyContent"]);
    remove(
        room_tree,
        &[
            "PlayerButtonsContainer",
            "RadiantCoachJoinButton",
            "RadiantCoachLeaveButton",
            "DireCoachJoinButton",
            "DireCoachLeaveButton",
            "ToggleBroadcastersButton",
            "DestroyLobbyButton",
        ],
    );
    keep(
        element(room_tree, "SettingsContainer")?,
        &["SettingsHeaderRow"],
    );
    doc.register(room)?;
    doc.register(stock.layout("DOTALobbyPlayerRow")?)?;

    // Register stock Hero Grid & Hero Inspect for Heroes page (Dashboard's own
    // pruned view, independent of Draft's full unpruned `pick::grid`).
    let grid_layout = dashboard_grid(stock, heroes)?;
    doc.register(grid_layout)?;
    doc.register(stock.layout("DOTAHeroInspect")?)?;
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

        let heroes_grid_pane = ui.named("HeroesGridPane")?;
        let hero_showcase_pane = ui.named("HeroShowcasePane")?;
        let hero_showcase_name = ui.named("HeroShowcaseName")?;
        let hero_showcase_attr = ui.named("HeroShowcaseAttr")?;
        let hero_showcase_summary = ui.named("HeroShowcaseSummary")?;
        let hero_showcase_notice = ui.named("HeroShowcaseNotice")?;

        let grid = ui.named("DashboardHeroGrid")?;
        for (group, label) in [
            ("CategoryStrength", "DOTA_Hero_Selection_STR"),
            ("CategoryAgility", "DOTA_Hero_Selection_AGI"),
            ("CategoryIntelligence", "DOTA_Hero_Selection_INT"),
            ("CategoryAll", "DOTA_Hero_Selection_ALL"),
        ] {
            if let Ok(panel) = ui.resolve(grid, group)
                && let Ok(name_label) = ui.resolve(panel, "HeroCategoryName")
                && let Ok(tok) = ui.token(label)
            {
                ui.set_token(name_label, Some(tok))?;
            }
        }
        let mut heroes = Vec::with_capacity(roster.len());
        let mut controls = Controls::new();
        for (idx, hero) in roster.iter().enumerate() {
            let panel = ui.resolve(grid, &format!("Card{}", hero.id.get()))?;
            if let Ok(img) = ui.resolve(panel, "HeroImage") {
                ui.bind_image(img, hero.portrait.clone())?;
            }
            let display_lower = ui.locale.get(&hero.name).unwrap_or_default().to_lowercase();
            controls.bind(&mut ui, panel, MenuAction::SelectHero(idx as u16), 0)?;
            heroes.push(MountedHero {
                attribute: hero.attribute,
                name: hero.name.clone(),
                display_lower,
                portrait: hero.portrait.clone(),
                panel,
            });
        }

        let lobbies_service_pane = ui.named("ServiceLobbiesPane")?;
        let lobbies_local_pane = ui.named("LocalLobbyPane")?;
        let lobbies_direct_pane = ui.named("DirectJoinPane")?;
        let service_browser_host = ui.named("ServiceBrowserHost")?;
        let service_room_host = ui.named("ServiceRoomHost")?;
        let lobby_browser = ui.named("LobbyBrowser")?;
        let lobby_room = ui.named("Lobby")?;
        let mut lobby_entries = Vec::new();
        for n in 0..browser_capacity {
            lobby_entries.push(ui.resolve(lobby_browser, &format!("LobbyRow{n}"))?);
        }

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
            (ui.named("DOTASettingsButton")?, MenuAction::Settings),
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
            (ui.named("HeroShowcaseBack")?, MenuAction::HeroShowcaseBack),
            (ui.named("HeroShowcasePrev")?, MenuAction::HeroShowcasePrev),
            (ui.named("HeroShowcaseNext")?, MenuAction::HeroShowcaseNext),
            (ui.named("DemoHeroButton")?, MenuAction::DemoHero),
            (
                ui.named("ServiceTab")?,
                MenuAction::LobbiesTab(LobbiesTab::Service),
            ),
            (
                ui.named("LocalTab")?,
                MenuAction::LobbiesTab(LobbiesTab::Local),
            ),
            (
                ui.named("AddressTab")?,
                MenuAction::LobbiesTab(LobbiesTab::Direct),
            ),
            (
                ui.named("LocalModeSolo")?,
                MenuAction::SelectLocalMode(false),
            ),
            (
                ui.named("LocalModeAllPick")?,
                MenuAction::SelectLocalMode(true),
            ),
            (ui.named("LaunchLocalButton")?, MenuAction::LaunchLocal),
            (ui.named("JoinLobby")?, MenuAction::DirectJoin),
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
        for (name, action) in [
            ("CreateLobbyButton", MenuAction::CreateLobby),
            ("RefreshButton", MenuAction::RefreshLobbies),
            ("LeaveLobbyButton", MenuAction::Leave),
            ("SettingsEditButton", MenuAction::Edit),
        ] {
            if let Ok(id) = ui.named(name) {
                controls.bind(&mut ui, id, action, 0)?;
            }
        }

        let mut dash = Self {
            ui,
            controls,
            pages,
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
            heroes_grid_pane,
            hero_showcase_pane,
            hero_showcase_name,
            hero_showcase_attr,
            hero_showcase_summary,
            hero_showcase_notice,
            heroes,
            lobbies_service_pane,
            lobbies_local_pane,
            lobbies_direct_pane,
            service_browser_host,
            service_room_host,
            lobby_browser,
            lobby_room,
            lobby_entries,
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
            lobbies_tab: LobbiesTab::Service,
            local_mode_all_pick: false,
            lobbies: &[],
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

    pub fn action(&self, target: Target) -> Option<MenuAction> {
        self.controls.resolve(&self.ui, target)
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
        self.ui.present(at)
    }

    fn update(&mut self, state: &DashboardState<'_>, revision: u64) -> Result<(), Error> {
        // 1. Active page visibility & top-bar selection + background highlight + history buttons.
        let active_idx = match state.page {
            MenuPage::Home => 0,
            MenuPage::Heroes => 1,
            MenuPage::Lobbies => 2,
            MenuPage::Profile => 3,
            MenuPage::Ladder => 4,
        };
        for (i, &page) in self.pages.iter().enumerate() {
            self.ui.set_visible(page, i == active_idx)?;
        }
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
        let find_tok = self.ui.token("DOTA_FindMatch")?;
        let cancel_tok = self.ui.token("DOTA_Cancel")?;
        for card in QueueCard::ALL {
            let idx = card.index();
            let is_searching_this = state.searching.is_some_and(|(q, _)| q == card);
            let is_searching_other = state.searching.is_some_and(|(q, _)| q != card);
            self.ui
                .toggle(self.queue_cards[idx], "QueueSearching", is_searching_this)?;
            self.ui
                .toggle(self.queue_cards[idx], "QueueDisabled", is_searching_other)?;
            self.ui
                .toggle(self.queue_actions[idx], "Green", !is_searching_this)?;
            self.ui
                .toggle(self.queue_actions[idx], "Red", is_searching_this)?;
            self.ui
                .set_enabled(self.queue_actions[idx], !is_searching_other)?;
            self.ui
                .set_enabled(self.queue_options[idx], !is_searching_other)?;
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

        // 4. Heroes page: grid search filter + showcase view.
        let show_showcase = state
            .selected_hero
            .is_some_and(|idx| idx < self.heroes.len());
        self.ui.set_visible(self.heroes_grid_pane, !show_showcase)?;
        self.ui
            .set_visible(self.hero_showcase_pane, show_showcase)?;
        let query = state.hero_search.trim().to_lowercase();
        for hero in &self.heroes {
            let matches = query.is_empty() || hero.display_lower.contains(&query);
            self.ui.set_visible(hero.panel, matches)?;
        }
        if let Some(idx) = state.selected_hero
            && let Some(hero) = self.heroes.get(idx)
        {
            self.ui
                .set_token(self.hero_showcase_name, Some(hero.name.clone()))?;
            let attr_label = match hero.attribute {
                Attribute::Strength => "DOTA_Hero_Selection_STR",
                Attribute::Agility => "DOTA_Hero_Selection_AGI",
                Attribute::Intelligence => "DOTA_Hero_Selection_INT",
                Attribute::Universal => "DOTA_Hero_Selection_ALL",
            };
            if let Ok(tok) = self.ui.token(attr_label) {
                self.ui.set_token(self.hero_showcase_attr, Some(tok))?;
            }
            let summary_text = if state.local_server.is_some() {
                "Click DEMO HERO to launch on your configured local server."
            } else {
                "Pass --local-server ADDR to launch Demo Hero against a local server."
            };
            if let Ok(pt) = PlayerText::new(summary_text) {
                self.ui
                    .native_text(self.hero_showcase_summary, Some(UiText::Player(pt)))?;
            }
            self.ui.native_text(
                self.hero_showcase_notice,
                if state.page == MenuPage::Heroes {
                    state.status_message.clone().map(UiText::Player)
                } else {
                    None
                },
            )?;
            if let Ok(inspect) = self.ui.named("DashboardHeroInspect") {
                self.ui.toggle(inspect, "InspectingHero", true)?;
                if let Ok(movie) = self.ui.resolve(inspect, "HeroMovie") {
                    self.ui.bind_image(movie, hero.portrait.clone())?;
                }
            }
        }

        // 5. Lobbies page (Service Lobbies / Local & LAN / Direct Join).
        self.ui.set_visible(
            self.lobbies_service_pane,
            state.lobbies_tab == LobbiesTab::Service,
        )?;
        self.ui.set_visible(
            self.lobbies_local_pane,
            state.lobbies_tab == LobbiesTab::Local,
        )?;
        self.ui.set_visible(
            self.lobbies_direct_pane,
            state.lobbies_tab == LobbiesTab::Direct,
        )?;
        for (id, sel) in [
            ("ServiceTab", state.lobbies_tab == LobbiesTab::Service),
            ("LocalTab", state.lobbies_tab == LobbiesTab::Local),
            ("AddressTab", state.lobbies_tab == LobbiesTab::Direct),
            ("LocalModeSolo", !state.local_mode_all_pick),
            ("LocalModeAllPick", state.local_mode_all_pick),
        ] {
            if let Ok(p) = self.ui.named(id) {
                self.ui.set_selected(p, sel)?;
            }
        }
        if let Ok(info) = self.ui.named("LocalServerInfo") {
            let msg = match &state.local_server {
                Some(addr) => format!("Configured local server: {}", addr.as_str()),
                None => "No local server configured. Start dotaoss_server separately and pass --local-server ADDR.".to_owned(),
            };
            if let Ok(pt) = PlayerText::new(&msg) {
                self.ui.native_text(info, Some(UiText::Player(pt)))?;
            }
        }
        if let Ok(launch_btn) = self.ui.named("LaunchLocalButton") {
            self.ui
                .set_enabled(launch_btn, state.local_server.is_some())?;
        }
        if let Ok(status) = self.ui.named("LocalLobbyStatus") {
            let show = state.page == MenuPage::Lobbies && state.lobbies_tab == LobbiesTab::Local;
            self.ui.native_text(
                status,
                if show {
                    state.status_message.clone().map(UiText::Player)
                } else {
                    None
                },
            )?;
        }
        if let Ok(status) = self.ui.named("DirectJoinStatus") {
            let show = state.page == MenuPage::Lobbies && state.lobbies_tab == LobbiesTab::Direct;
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
        self.ui
            .set_visible(self.service_room_host, state.room.is_some())?;
        self.ui
            .set_visible(self.service_browser_host, state.room.is_none())?;
        if let Some(room) = state.room {
            self.bind_room(room, revision)?;
        } else {
            self.bind_browser(state.lobbies, revision)?;
        }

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
                PlayerText::new("No local .drp recordings found. Pass --replays-dir DIR to scan.")
                    .ok()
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

    fn bind_room(&mut self, room: &Lobby, revision: u64) -> Result<(), Error> {
        let ui = &mut self.ui;
        ui.string(
            self.lobby_room,
            "lobby_name",
            UiText::Player(room.title.clone()),
        )?;
        ui.string(
            self.lobby_room,
            "lobby_host_name",
            UiText::Player(room.host.clone()),
        )?;
        for (name, team) in [
            ("team_name_good_guys", "DOTA_GoodGuys"),
            ("team_name_bad_guys", "DOTA_BadGuys"),
        ] {
            ui.string(self.lobby_room, name, UiText::Token(ui.token(team)?))?;
        }
        ui.set_enabled(
            ui.resolve(self.lobby_room, "SettingsEditButton")?,
            room.can_edit,
        )?;
        for (n, slot) in room.seats.iter().enumerate() {
            let row = ui.resolve(self.lobby_room, &format!("LobbySlot{n}"))?;
            ui.toggle(row, "PlayerInSlot", slot.player.is_some())?;
            ui.toggle(row, "LocalPlayerInSlot", slot.local)?;
            ui.native_text(
                ui.resolve(row, "LobbyPlayerName")?,
                slot.player.clone().map(UiText::Player),
            )?;
            ui.bind_image(ui.resolve(row, "LobbyPlayerAvatar")?, slot.avatar.clone())?;
            let key = ui.resolve(row, "LobbySlotBackground")?;
            ui.set_enabled(key, slot.selectable)?;
            self.controls
                .bind(ui, key, MenuAction::Seat(n as u8), revision)?;
        }
        Ok(())
    }

    fn bind_browser(&mut self, rows: &[LobbyRow], revision: u64) -> Result<(), Error> {
        let ui = &mut self.ui;
        ui.number(self.lobby_browser, "lobbies_available", rows.len() as i32)?;
        ui.toggle(self.lobby_browser, "NoSearchMatches", rows.is_empty())?;
        for (i, &panel) in self.lobby_entries.iter().enumerate() {
            ui.set_visible(panel, i < rows.len())?;
            let Some(row) = rows.get(i) else {
                continue;
            };
            ui.string(panel, "game_name", UiText::Player(row.name.clone()))?;
            ui.string(
                panel,
                "slots",
                UiText::Count {
                    current: row.players,
                    total: row.capacity,
                },
            )?;
            ui.string(panel, "game_mode", UiText::Token(row.mode.clone()))?;
            ui.string(panel, "region", UiText::Token(row.region.clone()))?;
            ui.toggle(panel, "LobbyPassworded", row.locked)?;
            self.controls
                .bind(ui, panel, MenuAction::JoinLobbyRow(i as u16), revision)?;
        }
        Ok(())
    }
}
