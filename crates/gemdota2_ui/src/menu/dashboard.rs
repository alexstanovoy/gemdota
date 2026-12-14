use super::{Controls, keep, remove};
use crate::{
    Document, Error, Image, LocKey, PanelId, PlayerText, Stock, Target, Ui, UiText, UiTime,
    Viewport, Work,
    stock::{element, root, widget},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Queue {
    Online,
    Practice,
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Page<'a> {
    Home,
    Play(Queue),
    Searching { elapsed_seconds: i32 },
    Lobbies,
    Browser(&'a [LobbyRow]),
    Room(&'a Lobby),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MenuAction {
    Home,
    Settings,
    Quit,
    ShowPlay,
    Select(Queue),
    Find(Queue),
    CancelSearch,
    ShowLobbies,
    CreateLobby,
    Browse,
    Refresh,
    JoinRow(u16),
    Seat(u8),
    Leave,
    Edit,
    Start,
}

pub struct Dashboard {
    pub ui: Ui,
    controls: Controls<MenuAction>,
    play: PanelId,
    lobby: PanelId,
    browser: PanelId,
    quit_button: PanelId,
    entries: Vec<PanelId>,
    revision: Option<u64>,
}

fn shell(stock: &mut Stock<'_>) -> Result<Document, Error> {
    let mut layout = stock.layout("DOTADashboard")?;
    let dashboard = root(&mut layout)?;
    dashboard.classes.retain(|s| s != "InitialDisplay");
    keep(element(dashboard, "DashboardCenter")?, &["DashboardCore"]);
    let backdrop = element(dashboard, "DashboardBackgroundManager")?;
    backdrop
        .attributes
        .retain(|a| a.name != "override-background");
    let mut default = stock.load_path("panorama/layout/dashboard_background_default.vxml_c")?;
    backdrop
        .children
        .push(default.root.take().ok_or(Error::NoRoot)?);
    layout.styles.extend(default.styles);
    let foreground = element(root(&mut layout)?, "DashboardForeground")?;
    keep(foreground, &["DashboardPages", "Play", "TopBar"]);
    let home = element(foreground, "DashboardPages")?;
    home.children.push(widget("DOTAHomePage", "Home".into()));
    let top = element(foreground, "TopBar")?;
    remove(
        top,
        &[
            "TopBarStatusBar",
            "TopBarViolators",
            "PlusButtonParticlesOverlay",
            "TopBarDescendingContent",
            "DOTASettingsViolator",
            "DOTASettingsButton",
        ],
    );
    // Strict Dashboard scope: keep only Home, Settings, and Quit in the top bar.
    keep(element(top, "TopBarMainNav")?, &["TopBarHome"]);
    keep(element(top, "TopBarRightButtons")?, &["DOTAQuitButton"]);
    element(top, "DOTASettingsRebornButton")?
        .classes
        .push("ActiveSettingsButton".into());
    let mut doc = Document::from(layout);
    let mut home = stock.layout("DOTAHomePage")?;
    remove(
        root(&mut home)?,
        &["FullscreenVideoContainer", "FrontpageContents"],
    );
    doc.register(home)?;
    Ok(doc)
}

fn play(stock: &mut Stock<'_>, doc: &mut Document, capacity: u16) -> Result<(), Error> {
    let mut layout = stock.layout("DOTAPlay")?;
    let tree = root(&mut layout)?;
    keep(
        tree,
        &[
            "PlaySlideOut",
            "CloseButton",
            "PlayButton",
            "Searching",
            "FXSearching",
        ],
    );
    // Strict Dashboard Play slide-out scope: Play, Practice, and Local Replays / Lobbies.
    keep(
        element(tree, "PlaySlideOutContent")?,
        &["GameModeSection", "PracticeBotsSection", "LobbiesSection"],
    );
    keep(element(tree, "GameModeSection")?, &["GameStyle_Normal"]);
    keep(
        element(tree, "PracticeBotsSection")?,
        &["GameStyle_PracticeBots"],
    );
    remove(
        tree,
        &[
            "WeekendTourneySetup",
            "DashboardGames",
            "SearchReturnToWeekendTourneyButton",
            "SearchSettingsWeekendTourney",
            "SearchingCount",
        ],
    );
    doc.register(layout)?;
    let mut browser = stock.layout("DOTALobbyBrowser")?;
    let container = element(root(&mut browser)?, "LobbyInstanceContainer")?;
    for i in 0..capacity {
        container
            .children
            .push(widget("DOTALobbyBrowserInstance", format!("LobbyRow{i}")));
    }
    doc.register(browser)?;
    doc.register(stock.layout("DOTALobbyBrowserInstance")?)?;
    let mut room = stock.layout("DOTALobby")?;
    let tree = root(&mut room)?;
    keep(tree, &["BackgroundClickCatcher", "LobbyContent"]);
    remove(
        tree,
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
    keep(element(tree, "SettingsContainer")?, &["SettingsHeaderRow"]);
    doc.register(room)?;
    doc.register(stock.layout("DOTALobbyPlayerRow")?)?;
    Ok(())
}

impl Dashboard {
    pub fn mount(mut stock: Stock<'_>, browser_capacity: u16) -> Result<Self, Error> {
        let mut doc = shell(&mut stock)?;
        play(&mut stock, &mut doc, browser_capacity)?;
        let mut ui = stock.mount(doc)?;
        let play = ui.named("Play")?;
        let browser = ui.resolve(play, "LobbyBrowser")?;
        let lobby = ui.resolve(play, "Lobby")?;
        let quit_button = ui.named("DOTAQuitButton")?;
        let mut entries = Vec::new();
        for n in 0..browser_capacity {
            entries.push(ui.resolve(browser, &format!("LobbyRow{n}"))?);
        }
        for (panel, key) in [
            ("GameStyle_Normal", "DotaOSS_Play_Online"),
            ("GameStyle_Lobbies", "DotaOSS_Local_Replays"),
        ] {
            ui.set_token(ui.resolve(play, panel)?, Some(ui.token(key)?))?;
        }
        let mut controls = Controls::new();
        for (name, action) in [
            ("TopBarHome", MenuAction::Home),
            ("DOTASettingsRebornButton", MenuAction::Settings),
            ("DOTAQuitButton", MenuAction::Quit),
            ("GameStyle_Normal", MenuAction::Select(Queue::Online)),
            (
                "GameStyle_PracticeBots",
                MenuAction::Select(Queue::Practice),
            ),
            ("GameStyle_Lobbies", MenuAction::ShowLobbies),
            ("CreateNewLobbyButton", MenuAction::CreateLobby),
            ("CreateLobbyButton", MenuAction::CreateLobby),
            ("BrowseLobbiesButton", MenuAction::Browse),
            ("RefreshButton", MenuAction::Refresh),
            ("LeaveLobbyButton", MenuAction::Leave),
            ("SettingsEditButton", MenuAction::Edit),
            ("CancelSearch", MenuAction::CancelSearch),
        ] {
            let id = ui.named(name)?;
            controls.bind(&mut ui, id, action, 0)?;
        }
        let mut result = Self {
            ui,
            controls,
            play,
            lobby,
            browser,
            quit_button,
            entries,
            revision: None,
        };
        result.update(Page::Home, 0)?;
        result.ui.flush();
        Ok(result)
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

    /// Show or hide the Quit button based on host capability (enabled on Native, hidden on Web).
    pub fn set_can_quit(&mut self, can_quit: bool) -> Result<(), Error> {
        self.ui.set_visible(self.quit_button, can_quit)?;
        self.ui.set_enabled(self.quit_button, can_quit)
    }

    pub fn action(&self, target: Target) -> Option<MenuAction> {
        self.controls.resolve(&self.ui, target)
    }

    /// Change revision whenever a displayed action can refer to another row or match.
    pub fn bind(&mut self, at: UiTime, page: Page<'_>, revision: u64) -> Result<Work, Error> {
        if at < self.ui.time() {
            return Err(Error::TimeRegression);
        }
        if self.revision != Some(revision) {
            self.update(page, revision)?;
            self.revision = Some(revision);
        }
        if let Page::Searching { elapsed_seconds } = page {
            self.ui.string(
                self.ui.resolve(self.play, "SearchingTime")?,
                "find_match_time",
                UiText::Clock(elapsed_seconds),
            )?;
        }
        self.ui.present(at)
    }

    fn update(&mut self, page: Page<'_>, revision: u64) -> Result<(), Error> {
        if let Page::Browser(rows) = page {
            if rows.len() > self.entries.len() {
                return Err(Error::Limit("lobby browser rows"));
            }
            self.browse(rows, revision)?;
        }
        if let Page::Room(room) = page {
            self.room(room, revision)?;
        }
        let ui = &mut self.ui;
        let room = matches!(page, Page::Room(_));
        let search = matches!(page, Page::Searching { .. });
        let browsing = matches!(page, Page::Browser(_));
        let slide = !matches!(page, Page::Home | Page::Searching { .. });
        let lobbies = matches!(page, Page::Lobbies);
        for (name, enabled) in [
            ("SlideOutVisible", slide),
            ("LobbyVisible", room),
            ("LobbySelectorVisible", browsing),
            ("FindingMatch", search),
            ("SectionVisible_Lobbies", lobbies),
            ("PlayButtonStartsSearching", matches!(page, Page::Play(_))),
            (
                "LobbyLeaderStart",
                matches!(page, Page::Room(l) if l.can_start),
            ),
        ] {
            ui.toggle(self.play, name, enabled)?;
        }
        for (name, selected) in [
            ("GameStyle_Normal", page == Page::Play(Queue::Online)),
            (
                "GameStyle_PracticeBots",
                page == Page::Play(Queue::Practice),
            ),
            ("GameStyle_Lobbies", lobbies),
        ] {
            ui.set_selected(ui.resolve(self.play, name)?, selected)?;
        }
        let button = ui.resolve(self.play, "PlayButton")?;
        let (key, action, enabled) = match page {
            Page::Home => ("dota_play", MenuAction::ShowPlay, true),
            Page::Play(Queue::Online) => ("DOTA_FindMatch", MenuAction::Find(Queue::Online), true),
            Page::Play(Queue::Practice) => (
                "dota_play_practice_with_bots",
                MenuAction::Find(Queue::Practice),
                true,
            ),
            Page::Room(l) => ("DOTA_LobbyStartGame", MenuAction::Start, l.can_start),
            Page::Browser(_) => ("custom_game_join_lobby", MenuAction::Browse, false),
            Page::Lobbies => ("dota_play_browse_lobbies", MenuAction::Browse, true),
            Page::Searching { .. } => ("dota_play", MenuAction::CancelSearch, false),
        };
        ui.string(button, "play_button_label", UiText::Token(ui.token(key)?))?;
        ui.set_visible(button, !search)?;
        ui.set_enabled(button, enabled)?;
        self.controls.bind(ui, button, action, revision)?;
        Ok(())
    }

    fn room(&mut self, room: &Lobby, revision: u64) -> Result<(), Error> {
        let ui = &mut self.ui;
        ui.string(self.lobby, "lobby_name", UiText::Player(room.title.clone()))?;
        ui.string(
            self.lobby,
            "lobby_host_name",
            UiText::Player(room.host.clone()),
        )?;
        for (name, team) in [
            ("team_name_good_guys", "DOTA_GoodGuys"),
            ("team_name_bad_guys", "DOTA_BadGuys"),
        ] {
            ui.string(self.lobby, name, UiText::Token(ui.token(team)?))?;
        }
        ui.set_enabled(ui.resolve(self.lobby, "SettingsEditButton")?, room.can_edit)?;
        for (n, slot) in room.seats.iter().enumerate() {
            let row = ui.resolve(self.lobby, &format!("LobbySlot{n}"))?;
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

    fn browse(&mut self, rows: &[LobbyRow], revision: u64) -> Result<(), Error> {
        let ui = &mut self.ui;
        ui.number(self.browser, "lobbies_available", rows.len() as i32)?;
        ui.toggle(self.browser, "NoSearchMatches", rows.is_empty())?;
        for (i, &panel) in self.entries.iter().enumerate() {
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
                .bind(ui, panel, MenuAction::JoinRow(i as u16), revision)?;
        }
        Ok(())
    }
}
