use super::{Controls, keep, remove};
use crate::{
    Document, Error, Image, LocKey, PanelId, PlayerText, Stock, Target, Ui, UiText, UiTime, Work,
    stock::{element, root, widget},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Queue {
    Humans,
    HumansAndBots,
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
    Heroes,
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
    let mut default = stock.from_path("panorama/layout/dashboard_background_default.vxml_c")?;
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
    keep(
        element(top, "TopBarMainNav")?,
        &["TopBarHome", "TopBarHeroes"],
    );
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
    keep(
        element(tree, "PlaySlideOutContent")?,
        &["LobbiesSection", "RankedSection", "GameModeSection"],
    );
    // The product's two queue choices use the two stock game-style controls.
    keep(element(tree, "RankedSection")?, &["GameStyle_Ranked"]);
    keep(element(tree, "GameModeSection")?, &["GameStyle_Normal"]);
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
        let mut entries = Vec::new();
        for n in 0..browser_capacity {
            entries.push(ui.resolve(browser, &format!("LobbyRow{n}"))?);
        }
        for (panel, key) in [
            ("GameStyle_Ranked", "DotaOSS_Queue_Players"),
            ("GameStyle_Normal", "DotaOSS_Queue_Mixed"),
        ] {
            ui.set_token(ui.resolve(play, panel)?, Some(ui.token(key)?))?;
        }
        let mut controls = Controls::new();
        for (name, action) in [
            ("TopBarHome", MenuAction::Home),
            ("TopBarHeroes", MenuAction::Heroes),
            ("DOTASettingsRebornButton", MenuAction::Settings),
            ("DOTAQuitButton", MenuAction::Quit),
            ("GameStyle_Lobbies", MenuAction::ShowLobbies),
            ("CreateNewLobbyButton", MenuAction::CreateLobby),
            ("CreateLobbyButton", MenuAction::CreateLobby),
            ("BrowseLobbiesButton", MenuAction::Browse),
            ("RefreshButton", MenuAction::Refresh),
            ("LeaveLobbyButton", MenuAction::Leave),
            ("SettingsEditButton", MenuAction::Edit),
            ("CancelSearch", MenuAction::CancelSearch),
            ("GameStyle_Ranked", MenuAction::Select(Queue::Humans)),
            ("GameStyle_Normal", MenuAction::Select(Queue::HumansAndBots)),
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
            entries,
            revision: None,
        };
        result.update(Page::Home, 0)?;
        result.ui.flush();
        Ok(result)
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
                matches!(page,Page::Room(l) if l.can_start),
            ),
        ] {
            ui.toggle(self.play, name, enabled)?;
        }
        for (name, selected) in [
            ("GameStyle_Lobbies", lobbies),
            ("GameStyle_Ranked", page == Page::Play(Queue::Humans)),
            ("GameStyle_Normal", page == Page::Play(Queue::HumansAndBots)),
        ] {
            ui.set_selected(ui.resolve(self.play, name)?, selected)?;
        }
        let button = ui.resolve(self.play, "PlayButton")?;
        let (key, action, enabled) = match page {
            Page::Home => ("dota_play", MenuAction::ShowPlay, true),
            Page::Play(q) => ("DOTA_FindMatch", MenuAction::Find(q), true),
            Page::Room(l) => ("DOTA_LobbyStartGame", MenuAction::Start, l.can_start),
            Page::Browser(_) => ("custom_game_join_lobby", MenuAction::Browse, false),
            Page::Lobbies => ("DOTA_Create_Lobby", MenuAction::CreateLobby, true),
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
