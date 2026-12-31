//! The lobbies of the menu: the stock list of the arcade with the filters of the stock browser of
//! lobbies, the stock room, and the stock dialogs that ask for the settings of a lobby and for its
//! password.
use super::{
    Controls,
    dashboard::{MenuAction, attr, remove_by_class, text_panel},
    keep, remove,
};
use crate::{
    Document, Error, Image, LocKey, PanelId, PlayerText, Stock, Ui, UiText,
    stock::{element, root, widget},
};
use heatel::panorama::{Panel as Xml, StyleInclude};

/// What a hosted lobby can be played as.
pub const LOBBY_MODES: [&str; 2] = ["DotaOSS_Mode_AllPick", "DotaOSS_Mode_SoloMid"];
/// Where it can be played.
pub const LOBBY_MAPS: [&str; 2] = ["DotaOSS_Map_Dota", "DotaOSS_Map_Demo"];
/// Who has it: this client, or the service on which the player is logged in.
const LOBBY_SERVERS: [&str; 2] = [
    "dota_lobby_settings_local_host",
    "DotaOSS_Lobbies_OnService",
];
/// The place of this client among them.
pub const LOCAL_SERVER: usize = 0;
/// The place of the service among them.
pub const SERVICE_SERVER: usize = 1;
/// How many lobbies the list has room for.
pub const MAX_LOBBY_ROWS: u16 = 100;
/// How many can be in a lobby without a seat.
const MAX_UNSEATED: usize = 32;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Seat {
    pub player: Option<PlayerText>,
    pub avatar: Option<Image>,
    pub local: bool,
    pub selectable: bool,
    /// A word about the player at the end of the row, such as that they are ready.
    pub mark: Option<&'static str>,
    /// What the cross at the end of the row does, if there is one.
    pub remove: Option<MenuAction>,
}

/// What the members of a lobby are told of its settings. Modes and maps count as in [`LOBBY_MODES`]
/// and [`LOBBY_MAPS`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LobbySummary {
    pub mode: usize,
    pub map: usize,
    pub has_password: bool,
    pub has_bots: bool,
    pub has_cheats: bool,
}

/// The button under the room.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LobbyButton {
    /// Its words, which can tell of `seconds`.
    pub label: &'static str,
    pub seconds: Option<u32>,
    /// What it does. One that does nothing says what there is to wait for.
    pub action: Option<MenuAction>,
}

/// What a room has beside its seats when a service has the lobby.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServiceRoom {
    pub server: PlayerText,
    pub settings: LobbySummary,
    pub is_owner: bool,
    /// Whether the settings can be changed now.
    pub can_edit: bool,
    /// Who is in the lobby without a seat.
    pub unseated: Vec<Seat>,
    pub button: LobbyButton,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Lobby {
    pub title: PlayerText,
    /// Not known of a server that is joined by its address.
    pub host: Option<PlayerText>,
    pub seats: [Seat; 10],
    /// Known only of a lobby that this client hosts, which it can change and start.
    pub hosted: Option<LobbySummary>,
    pub service: Option<ServiceRoom>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LobbyRow {
    /// What a click on it is told with.
    pub id: u64,
    pub name: PlayerText,
    pub players: u16,
    pub capacity: u16,
    pub mode: LocKey,
    pub map: LocKey,
    /// Where its server is, or its host if [`LobbyBrowser::has_hosts`].
    pub region: UiText,
    pub locked: bool,
}

/// What there is to the list of the lobbies beside its rows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LobbyBrowser {
    /// Whether the rows tell who hosts a lobby in the place of its region.
    pub has_hosts: bool,
    pub chosen: Option<u64>,
    pub can_join: bool,
    /// Why there are no rows.
    pub notice: Option<&'static str>,
}

/// The password of a lobby as the player sees it, who can have it hidden.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LobbyPassword<'a> {
    /// So many letters, which are not told.
    Hidden(usize),
    Shown(&'a str),
}

/// The dialog with the settings of a lobby, as far as it is filled in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LobbyForm<'a> {
    pub name: &'a str,
    pub password: LobbyPassword<'a>,
    pub choice: LobbyChoice,
    pub has_bots: bool,
    pub has_cheats: bool,
    /// Whether its rules may have cheats to turn on.
    pub has_cheat_option: bool,
    pub is_advanced: bool,
    /// Whether there is such a lobby already, whose settings change.
    pub is_edit: bool,
    /// Which of the two places of a server it can have.
    pub servers: [bool; 2],
    /// Whether the service was asked for it and has not answered yet.
    pub is_sent: bool,
    /// What the player has to know of it, such as why the service refused it.
    pub problem: Option<&'static str>,
}

/// The dialog that asks for the password of a lobby.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LobbyPasswordPrompt<'a> {
    pub password: LobbyPassword<'a>,
    /// Whether the lobby can be joined with it now.
    pub is_ready: bool,
    pub problem: Option<&'static str>,
}

/// The dialog that asks for the address of a server.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DirectConnect<'a> {
    pub address: &'a str,
    /// Whether there is a server on this computer to join without an address.
    pub has_local: bool,
    /// Whether a server can be joined now.
    pub is_ready: bool,
    /// What came of the last try.
    pub status: Option<PlayerText>,
    pub is_error: bool,
}

/// What is chosen in the lists of the dialog.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LobbyChoice {
    pub mode: usize,
    pub map: usize,
    /// [`LOCAL_SERVER`] or [`SERVICE_SERVER`].
    pub server: usize,
}

fn option(name: &str, token: &str) -> Xml {
    text_panel("Label", Some(name), &[], Some(&format!("#{token}")))
}

/// The lists of the stock browser of lobbies that tell which lobbies to show, side by side.
fn filters(stock: &mut Stock<'_>) -> Result<Xml, Error> {
    let mut browser = stock.layout("DOTALobbyBrowser")?;
    let tree = root(&mut browser)?;
    let all_regions = option("AllRegions", "dota_lobby_browser_all_regions");
    element(tree, "RegionDropdown")?.children = vec![all_regions];
    let modes = LOBBY_MODES.iter().enumerate();
    let modes = modes.map(|(n, token)| option(&format!("BrowserMode{n}"), token));
    let mut options = vec![option("AllGameModes", "dota_lobby_browser_all_game_modes")];
    options.extend(modes);
    element(tree, "GameModeDropdown")?.children = options;
    let mut filters = widget("Panel", "LobbyFilters".into());
    for name in ["RegionDropdownContainer", "GameModeDropdownContainer"] {
        let mut filter = element(tree, name)?.clone();
        filter.classes = vec!["LeftRightFlow".into()];
        filters.children.push(filter);
    }
    Ok(filters)
}

/// The first panel under this one that has the class.
pub(super) fn by_class<'a>(node: &'a mut Xml, class: &str) -> Result<&'a mut Xml, Error> {
    let mut open = vec![node];
    while let Some(panel) = open.pop() {
        if panel.classes.iter().any(|held| held == class) {
            return Ok(panel);
        }
        open.extend(panel.children.iter_mut().rev());
    }
    Err(Error::MissingPanel(class.into()))
}

/// The page of the arcade that lists lobbies, made to list those of the game.
fn register_browser(
    stock: &mut Stock<'_>,
    doc: &mut Document,
    browser_capacity: u16,
) -> Result<(), Error> {
    let mut page = stock.layout("DOTACustomGamesLobbyListPage")?;
    page.styles.push(include("lobby_browser.vcss"));
    page.styles.push(include("gemdota/pages.vcss"));
    let tree = root(&mut page)?;
    // It is a part of a page here, which fades as a whole.
    tree.classes.clear();
    tree.children.push(filters(stock)?);
    let submit = by_class(tree, "GenericButton")?;
    submit.id = Some("SubmitButton".into());
    set_text(only_label(submit)?, "#dota_lobby_submit_filter");
    let mut direct = submit.clone();
    direct.id = Some("DirectConnectButton".into());
    set_text(only_label(&mut direct)?, "#DotaOSS_Lobbies_Direct");
    let create = by_class(tree, "CreateLobbyButton")?;
    create.id = Some("CreateLobbyButton".into());
    set_text(only_label(create)?, "#DOTA_Create_Lobby");
    // Beside the way into a lobby of the list is the way to a server that is in none.
    let row = &mut by_class(tree, "LowerButtonRow")?.children;
    let first = row
        .iter()
        .position(|child| child.id.as_deref() == Some("SubmitButton"));
    row.insert(first.map_or(0, |first| first + 1), direct);
    doc.register(page)?;

    let mut list = stock.layout("DOTACustomLobbyList")?;
    list.styles.push(include("gemdota/pages.vcss"));
    let tree = root(&mut list)?;
    set_text(
        only_label(element(tree, "HeaderGame")?)?,
        "#dota_lobby_browser_header_game_mode",
    );
    // It tells of the host instead once a service lists its lobbies.
    let region = only_label(element(tree, "HeaderRegion")?)?;
    region.id = Some("RegionTitle".into());
    region.attributes.clear();
    let notice = text_panel(
        "Label",
        Some("LobbyListNotice"),
        &["Hint", "Spaced", "Gutter"],
        None,
    );
    let rows =
        (0..browser_capacity).map(|i| widget("DOTACustomLobbyListRow", format!("LobbyRow{i}")));
    let list_rows = &mut element(tree, "LobbyListPanel")?.children;
    list_rows.push(notice);
    list_rows.extend(rows);
    doc.register(list)?;

    let mut row = stock.layout("DOTACustomLobbyListRow")?;
    row.styles.push(include("gemdota/pages.vcss"));
    doc.register(row)
}

fn only_label(node: &mut Xml) -> Result<&mut Xml, Error> {
    let mut labels = node.children.iter_mut();
    let label = labels.find(|child| child.kind == "Label");
    label.ok_or(Error::NoRoot)
}

/// The stock templates of the page. What nothing stands behind here is left out of them.
pub(super) fn register(
    stock: &mut Stock<'_>,
    doc: &mut Document,
    browser_capacity: u16,
) -> Result<(), Error> {
    register_browser(stock, doc, browser_capacity)?;

    let mut room = stock.layout("DOTALobby")?;
    let tree = root(&mut room)?;
    tree.classes.push("LocalPlayerIsAdmin".into());
    keep(tree, &["LobbyContent"]);
    remove(
        tree,
        &[
            "BalancedShuffleButton",
            "ToggleBroadcastersButton",
            "RadiantCoachesContainer",
            "DireCoachesContainer",
            "RadiantTeamDropdown",
            "DireTeamDropdown",
        ],
    );
    remove_by_class(
        tree,
        &["CoachRowContainer", "ADSetting", "PlayerDraftSetting"],
    );
    // Nobody but the host sees the lobby, no league plays in it, and the map is to be told.
    let league = element(tree, "LobbySettingLeagueName")?;
    league.id = Some("LobbySettingMap".into());
    for label in leaves(tree) {
        if label.attr("text") == Some("#LobbySetting_League") {
            set_text(label, "#DOTA_Custom_Lobby_Settings_Map");
        }
    }
    // Who has no seat stands in the same row as who has one.
    let unseated = (0..MAX_UNSEATED).map(|n| widget("DOTALobbyPlayerRow", format!("Unseated{n}")));
    element(tree, "UnassignedPlayersList")?.children = unseated.collect();
    doc.register(room)?;
    doc.register(player_row(stock)?)
}

/// The stock row of a player. Its cross stands beside the button of the seat and not in it, because
/// whoever cannot take the seat may still remove the one who has it.
fn player_row(stock: &mut Stock<'_>) -> Result<heatel::panorama::Layout, Error> {
    let mut row = stock.layout("DOTALobbyPlayerRow")?;
    let tree = root(&mut row)?;
    let mut cross = by_class(tree, "LobbyPlayerLeaveButton")?.clone();
    cross.id = Some("LobbyPlayerRemove".into());
    remove_by_class(tree, &["LobbyPlayerLeaveButton"]);
    let seat = &mut element(tree, "LobbySlotBackground")?.children;
    let join = seat.last_mut().ok_or(Error::NoRoot)?;
    join.id = Some("LobbyPlayerJoin".into());
    let mut mark = text_panel("Label", Some("LobbyPlayerMark"), &["LobbyMark"], None);
    mark.attributes.push(attr("hittest", "false"));
    tree.children.extend([mark, cross]);
    row.styles.push(include("gemdota/pages.vcss"));
    Ok(row)
}

/// Every panel under this one that has none under it, as labels do.
fn leaves(node: &mut Xml) -> Vec<&mut Xml> {
    let mut found = Vec::new();
    let mut open: Vec<&mut Xml> = node.children.iter_mut().collect();
    while let Some(panel) = open.pop() {
        if panel.children.is_empty() {
            found.push(panel);
        } else {
            open.extend(panel.children.iter_mut());
        }
    }
    found
}

pub(super) fn include(sheet: &str) -> StyleInclude {
    StyleInclude {
        path: format!("s2r://panorama/styles/{sheet}"),
    }
}

fn set_text(node: &mut Xml, token: &str) {
    node.attributes.retain(|attribute| attribute.name != "text");
    node.attributes.push(attr("text", token));
}

/// The stock dialog over the menu, which darkens behind it.
pub(super) fn dialog(
    stock: &mut Stock<'_>,
    styles: &mut Vec<StyleInclude>,
) -> Result<(Xml, heatel::panorama::Layout), Error> {
    let mut layout = stock.layout("PopupLobbySettings")?;
    // Before those of the game, which stay as they are where both have a rule.
    layout.styles.insert(0, include("gemdota/pages.vcss"));
    let tree = root(&mut layout)?;
    let options = |name: &str, tokens: &[&str]| {
        let tokens = tokens.iter().enumerate();
        let options = tokens.map(|(n, token)| option(&format!("{name}{n}"), token));
        options.collect::<Vec<_>>()
    };
    // A rule widens the open lists of these two, but spells their names in another case, and in the
    // game it finds nothing. Here no case of theirs is the name of a rule.
    let modes = element(tree, "GameModeDropdown")?;
    modes.id = Some("LobbyModeDropdown".into());
    modes.children = options("LobbyMode", &LOBBY_MODES);
    let servers = element(tree, "ServerLocationDropdown")?;
    servers.id = Some("LobbyServerDropdown".into());
    servers.children = options("LobbyServer", &LOBBY_SERVERS);
    // Such a lobby is always unlisted. Its place in the dialog has the map.
    let map = element(tree, "VisibilityDropdown")?;
    map.id = Some("MapDropdown".into());
    map.attributes
        .retain(|attribute| !attribute.name.starts_with("onmouse"));
    map.children = options("LobbyMap", &LOBBY_MAPS);
    let advanced = element(tree, "AdvancedControls")?;
    let bots = advanced.children.pop().ok_or(Error::NoRoot)?;
    advanced.children = vec![bots];
    remove(tree, &["PlayerDraftEnabled", "ServerLocationRequired"]);
    remove_by_class(tree, &["InfoIcon"]);
    // Why a service refuses a lobby, in the line of the buttons.
    let problem = ["Hint", "Negative", "EntryText"];
    let problem = text_panel("Label", Some("LobbyProblem"), &problem, None);
    by_class(tree, "ButtonFooter")?.children.push(problem);
    for label in leaves(tree) {
        if label.attr("text") == Some("#DOTA_Lobby_Settings_Visibility") {
            set_text(label, "#DOTA_Custom_Lobby_Settings_Map");
        }
    }
    // Bots only stand there, which is the one difficulty that needs no choice.
    let bots = element(tree, "AdvancedControls")?;
    let bots = bots.children.first_mut().ok_or(Error::NoRoot)?;
    bots.children.truncate(2);

    styles.push(include("popups/popup_manager.css"));
    let host = popup_host("LobbySettingsHost", "PopupLobbySettings", "LobbySettings");
    Ok((host, layout))
}

/// The host of a stock dialog that asks for one line, with what this dialog has in it.
fn one_line_host(name: &str, dialog_name: &str, contents: Vec<Xml>) -> Xml {
    let mut host = popup_host(name, "PopupLobbyPassword", dialog_name);
    for dialog in &mut host.children {
        dialog.children.clone_from(&contents);
    }
    host
}

fn popup_host(name: &str, dialog: &str, dialog_name: &str) -> Xml {
    Xml {
        kind: "PopupManager".into(),
        id: Some(name.into()),
        children: vec![widget(dialog, dialog_name.into())],
        ..Xml::default()
    }
}

/// The stock dialog that asks for the password of a lobby, and another one like it that asks for the
/// address of a server. Both have their contents in the same frame.
pub(super) fn one_line_dialogs(
    stock: &mut Stock<'_>,
) -> Result<([Xml; 2], heatel::panorama::Layout), Error> {
    let mut frame = stock.layout("PopupLobbyPassword")?;
    frame.styles.push(include("gemdota/pages.vcss"));
    let mut asks_password = root(&mut frame)?.clone();
    let mut asks_address = asks_password.clone();
    root(&mut frame)?.children.clear();
    // Why it was refused stands in the line of the last control, as there is no room under it.
    let status = ["Hint", "Negative", "Grow"];
    let status = text_panel("Label", Some("LobbyPasswordStatus"), &status, None);
    let lines = &mut by_class(&mut asks_password, "TopBottomFlow")?.children;
    let toggle = lines.pop().ok_or(Error::NoRoot)?;
    lines.push(Xml {
        kind: "Panel".into(),
        classes: vec!["Row".into()],
        children: vec![status, toggle],
        ..Xml::default()
    });
    ask_for_address(&mut asks_address)?;
    let hosts = [
        one_line_host("LobbyPasswordHost", "LobbyPassword", asks_password.children),
        one_line_host("DirectConnectHost", "DirectConnect", asks_address.children),
    ];
    Ok((hosts, frame))
}

fn ask_for_address(tree: &mut Xml) -> Result<(), Error> {
    remove(tree, &["HidePasswordToggle"]);
    set_text(by_class(tree, "DialogTitle")?, "#DotaOSS_Lobbies_Direct");
    let entry = element(tree, "PasswordTextEntry")?;
    entry.id = Some("ServerAddress".into());
    entry.attributes = vec![attr("placeholder", "127.0.0.1:7420")];
    let status = text_panel("Label", Some("DirectConnectStatus"), &["Hint"], None);
    let join = element(tree, "OKButton")?;
    join.id = Some("JoinServer".into());
    set_text(only_label(join)?, "#DotaOSS_Lobbies_Join");
    let mut join_local = join.clone();
    join_local.id = Some("JoinLocalServer".into());
    set_text(only_label(&mut join_local)?, "#DotaOSS_Lobbies_JoinLocal");
    let close = element(tree, "CancelButton")?;
    close.id = Some("CloseDirectConnect".into());
    close.classes.push("RightAlign".into());
    set_text(only_label(close)?, "#DOTA_Close");
    // The footer has room for the two buttons of the game. The third is another way to say where to go.
    let ways = &mut by_class(tree, "TopBottomFlow")?.children;
    ways.extend([status, join_local]);
    Ok(())
}

/// The panels of the lobbies that change with what goes on.
pub(super) struct LobbyPanels {
    browser: PanelId,
    entries: Vec<PanelId>,
    room: PanelId,
    unseated: Vec<PanelId>,
    play_button: PanelId,
    play_text: PanelId,
    dialog_host: PanelId,
    dialog: PanelId,
    direct_host: PanelId,
    direct: PanelId,
    prompt_host: PanelId,
    prompt: PanelId,
}

impl LobbyPanels {
    pub(super) fn find(
        ui: &mut Ui,
        controls: &mut Controls<MenuAction>,
        browser_capacity: u16,
    ) -> Result<Self, Error> {
        let browser = ui.named("LobbyBrowser")?;
        let entries = (0..browser_capacity).map(|n| ui.resolve(browser, &format!("LobbyRow{n}")));
        let entries = entries.collect::<Result<_, _>>()?;
        let room = ui.named("Lobby")?;
        let unseated = (0..MAX_UNSEATED).map(|n| ui.resolve(room, &format!("Unseated{n}")));
        let panels = Self {
            browser,
            entries,
            room,
            unseated: unseated.collect::<Result<_, _>>()?,
            play_button: ui.named("LobbyPlayButton")?,
            play_text: ui.named("LobbyPlayText")?,
            dialog_host: ui.named("LobbySettingsHost")?,
            dialog: ui.named("LobbySettings")?,
            direct_host: ui.named("DirectConnectHost")?,
            direct: ui.named("DirectConnect")?,
            prompt_host: ui.named("LobbyPasswordHost")?,
            prompt: ui.named("LobbyPassword")?,
        };
        panels.bind_buttons(ui, controls)?;
        ui.string(
            browser,
            "connect_button_text",
            UiText::Token(ui.token("DOTA_Join_Lobby")?),
        )?;
        Ok(panels)
    }

    /// What the buttons do that always do the same.
    fn bind_buttons(&self, ui: &mut Ui, controls: &mut Controls<MenuAction>) -> Result<(), Error> {
        let &Self {
            browser,
            room,
            dialog,
            direct,
            prompt,
            ..
        } = self;
        for (parent, name, action) in [
            (
                browser,
                "LobbyListRefreshButton",
                MenuAction::RefreshLobbies,
            ),
            (browser, "SubmitButton", MenuAction::RefreshLobbies),
            (room, "LeaveLobbyButton", MenuAction::Leave),
            (room, "DestroyLobbyButton", MenuAction::Leave),
            (room, "SettingsEditButton", MenuAction::EditLobby),
            (room, "EditLobbySettingsIcon", MenuAction::EditLobby),
            (room, "SwapTeamsButton", MenuAction::SwapTeams),
            (dialog, "HidePasswordToggle", MenuAction::HidePassword),
            (dialog, "CheatsToggleButton", MenuAction::ToggleCheats),
            (dialog, "FillWithBotsToggleButton", MenuAction::ToggleBots),
            (dialog, "AdvancedSettingsTitle", MenuAction::ToggleAdvanced),
            (dialog, "CreateButton", MenuAction::SubmitLobby),
            (dialog, "OKButton", MenuAction::SubmitLobby),
            (dialog, "CancelButton", MenuAction::CloseLobbyForm),
            (
                browser,
                "DirectConnectButton",
                MenuAction::OpenDirectConnect,
            ),
            (direct, "JoinServer", MenuAction::DirectJoin),
            (direct, "JoinLocalServer", MenuAction::JoinLocalServer),
            (direct, "CloseDirectConnect", MenuAction::CloseDirectConnect),
            (browser, "ConnectButton", MenuAction::JoinLobby),
            (browser, "CreateLobbyButton", MenuAction::CreateLobby),
            (prompt, "OKButton", MenuAction::SubmitLobbyPassword),
            (prompt, "HidePasswordToggle", MenuAction::HideJoinPassword),
            (prompt, "CancelButton", MenuAction::CloseLobbyPassword),
        ] {
            let panel = ui.resolve(parent, name)?;
            controls.bind(ui, panel, action, 0)?;
        }
        Ok(())
    }

    /// What is chosen in the lists of the settings dialog.
    pub(super) fn choice(&self, ui: &Ui) -> Result<LobbyChoice, Error> {
        Ok(LobbyChoice {
            mode: chosen(ui, self.dialog, "LobbyModeDropdown")?,
            map: chosen(ui, self.dialog, "MapDropdown")?,
            server: chosen(ui, self.dialog, "LobbyServerDropdown")?,
        })
    }

    /// The mode of [`LOBBY_MODES`] whose lobbies alone are looked for. The first of the list is all.
    pub(super) fn mode_filter(&self, ui: &Ui) -> Result<Option<usize>, Error> {
        Ok(chosen(ui, self.browser, "GameModeDropdown")?.checked_sub(1))
    }

    pub(super) fn bind_room(
        &self,
        ui: &mut Ui,
        controls: &mut Controls<MenuAction>,
        room: Option<&Lobby>,
        revision: u64,
    ) -> Result<(), Error> {
        ui.set_visible(self.browser, room.is_none())?;
        ui.set_visible(self.room, room.is_some())?;
        let button = room.and_then(|room| match &room.service {
            Some(service) => Some(service.button),
            None => room.hosted.map(|_| LobbyButton {
                label: "Dota_Lobby_Start_Game",
                seconds: None,
                action: Some(MenuAction::StartLobby),
            }),
        });
        self.bind_button(ui, controls, button, revision)?;
        let Some(room) = room else {
            return Ok(());
        };
        ui.string(self.room, "lobby_name", UiText::Player(room.title.clone()))?;
        let host = ui.resolve(self.room, "LobbyHost")?;
        ui.toggle(host, "HostNotFound", room.host.is_none())?;
        if let Some(host) = &room.host {
            ui.string(self.room, "lobby_host_name", UiText::Player(host.clone()))?;
        }
        for (name, team) in [
            ("team_name_good_guys", "DOTA_GoodGuys"),
            ("team_name_bad_guys", "DOTA_BadGuys"),
        ] {
            ui.string(self.room, name, UiText::Token(ui.token(team)?))?;
        }
        for (n, seat) in room.seats.iter().enumerate() {
            let row = ui.resolve(self.room, &format!("LobbySlot{n}"))?;
            bind_seat(ui, controls, row, seat, revision)?;
            let button = ui.resolve(row, "LobbySlotBackground")?;
            controls.bind(ui, button, MenuAction::Seat(n as u8), revision)?;
        }
        let unseated = room.service.as_ref().map_or(&[][..], |room| &room.unseated);
        for (n, &row) in self.unseated.iter().enumerate() {
            ui.set_visible(row, n < unseated.len())?;
            if let Some(seat) = unseated.get(n) {
                bind_seat(ui, controls, row, seat, revision)?;
            }
        }
        self.bind_settings(ui, room)
    }

    /// The button under the room: to start, to get ready, or to tell what there is to wait for.
    fn bind_button(
        &self,
        ui: &mut Ui,
        controls: &mut Controls<MenuAction>,
        button: Option<LobbyButton>,
        revision: u64,
    ) -> Result<(), Error> {
        ui.set_visible(self.play_button, button.is_some())?;
        let Some(button) = button else {
            return Ok(());
        };
        ui.set_token(self.play_text, Some(ui.token(button.label)?))?;
        if let Some(seconds) = button.seconds {
            let seconds = i32::try_from(seconds).unwrap_or(i32::MAX);
            ui.number(self.play_text, "seconds", seconds)?;
        }
        ui.toggle(
            self.play_button,
            "LobbyLeaderStart",
            button.action.is_some(),
        )?;
        ui.set_enabled(self.play_button, button.action.is_some())?;
        match button.action {
            Some(action) => controls.bind(ui, self.play_button, action, revision),
            None => Ok(()),
        }
    }

    /// The settings of the lobby, for whoever knows them, and the ways to change it.
    fn bind_settings(&self, ui: &mut Ui, room: &Lobby) -> Result<(), Error> {
        let service = room.service.as_ref();
        let settings = service.map(|service| service.settings).or(room.hosted);
        let container = ui.resolve(self.room, "SettingsContainer")?;
        ui.set_visible(container, settings.is_some())?;
        let is_owner = service.map_or(room.hosted.is_some(), |service| service.is_owner);
        ui.toggle(self.room, "LocalPlayerIsAdmin", is_owner)?;
        // A service moves nobody to another seat at once with the others.
        let swap = ui.resolve(self.room, "SwapTeamsButton")?;
        ui.set_visible(swap, service.is_none())?;
        let edit = ui.resolve(self.room, "SettingsEditButton")?;
        ui.set_visible(edit, service.is_none_or(|service| service.can_edit))?;
        let Some(settings) = settings else {
            return Ok(());
        };
        self.bind_summary(ui, &settings, service)
    }

    fn bind_summary(
        &self,
        ui: &mut Ui,
        summary: &LobbySummary,
        service: Option<&ServiceRoom>,
    ) -> Result<(), Error> {
        let yes = |has: bool| if has { "UI_Yes" } else { "UI_No" };
        let is_public = service.is_some();
        let bots = if summary.has_bots { "Passive" } else { "None" };
        let bots = format!("DOTA_Lobby_Settings_Bot_Difficulty_{bots}");
        // On a service they are players of their own who may take a seat.
        let bots = if is_public {
            yes(summary.has_bots)
        } else {
            &bots
        };
        let visibility = if is_public {
            "DOTA_Lobby_Settings_Visibility_Public"
        } else {
            "DOTA_Lobby_Settings_Visibility_Unlisted"
        };
        for (name, token) in [
            ("lobbysetting_gamemode", LOBBY_MODES[summary.mode]),
            ("lobbysetting_bots_radiant", bots),
            ("lobbysetting_bots_dire", bots),
            ("lobbysetting_password", yes(summary.has_password)),
            ("lobbysetting_spectators", yes(false)),
            ("lobbysetting_server", LOBBY_SERVERS[LOCAL_SERVER]),
            ("lobbysetting_cheats", yes(summary.has_cheats)),
            ("lobbysetting_visibility", visibility),
        ] {
            ui.string(self.room, name, UiText::Token(ui.token(token)?))?;
        }
        if let Some(service) = service {
            let server = UiText::Player(service.server.clone());
            ui.string(self.room, "lobbysetting_server", server)?;
        }
        let map = ui.resolve(self.room, "LobbySettingMap")?;
        ui.set_token(map, Some(ui.token(LOBBY_MAPS[summary.map])?))
    }

    /// The lobbies that there are.
    pub(super) fn bind_browser(
        &self,
        ui: &mut Ui,
        controls: &mut Controls<MenuAction>,
        rows: &[LobbyRow],
        browser: LobbyBrowser,
        search: &str,
    ) -> Result<(), Error> {
        let region = if browser.has_hosts {
            "DotaOSS_Lobbies_Host"
        } else {
            "DOTA_Custom_Lobby_List_Region_Header"
        };
        let title = ui.resolve(self.browser, "RegionTitle")?;
        ui.set_token(title, Some(ui.token(region)?))?;
        let notice = ui.resolve(self.browser, "LobbyListNotice")?;
        ui.set_visible(notice, browser.notice.is_some())?;
        let words = browser.notice.map(|notice| ui.token(notice)).transpose()?;
        ui.set_token(notice, words)?;
        let join = ui.resolve(self.browser, "ConnectButton")?;
        ui.set_enabled(join, browser.can_join)?;
        for (n, &panel) in self.entries.iter().enumerate() {
            ui.set_visible(panel, n < rows.len())?;
            let Some(row) = rows.get(n) else {
                continue;
            };
            ui.string(panel, "lobby_name", UiText::Player(row.name.clone()))?;
            for (field, count) in [
                ("lobby_players", row.players),
                ("lobby_max_players", row.capacity),
            ] {
                ui.string(panel, field, UiText::Number(count.into()))?;
            }
            for (field, token) in [("lobby_game", &row.mode), ("lobby_map", &row.map)] {
                ui.string(panel, field, UiText::Token(token.clone()))?;
            }
            ui.string(panel, "lobby_region", row.region.clone())?;
            // A press is for the lobby under it, and not for one that slides in before the release.
            controls.bind(ui, panel, MenuAction::SelectLobby(row.id), row.id)?;
            ui.set_selected(panel, browser.chosen == Some(row.id))?;
            ui.toggle(panel, "LobbyPassworded", row.locked)?;
            ui.toggle(panel, "ConnectionQualityUnavailable", true)?;
            // A lobby of a host has no server yet that could be near or far.
            let quality = ui.resolve(panel, "ConnectionQualityIcon")?;
            ui.set_visible(quality, !browser.has_hosts)?;
        }
        let entry = ui.resolve(self.browser, "LobbySearchTextEntry")?;
        type_in(ui, entry, search)
    }

    /// Bring the settings dialog up, filled in like this, or take it away.
    pub(super) fn bind_dialog(
        &self,
        ui: &mut Ui,
        form: Option<&LobbyForm<'_>>,
        maps: &[usize],
    ) -> Result<(), Error> {
        let dialog = self.dialog;
        show_popup(ui, self.dialog_host, dialog, form.is_some())?;
        let Some(form) = form else {
            return Ok(());
        };
        ui.toggle(dialog, "CreatingLobby", !form.is_edit)?;
        ui.toggle(dialog, "EditingLobby", form.is_edit)?;
        let content = ui.resolve(dialog, "PopupContent")?;
        ui.toggle(content, "AdvancedVisible", form.is_advanced)?;
        let is_unnamed = form.name.trim().is_empty();
        let required = ui.resolve(dialog, "GameNameRequired")?;
        ui.toggle(required, "RequiredVisible", is_unnamed)?;
        let problem = ui.resolve(dialog, "LobbyProblem")?;
        let words = form.problem.map(|words| ui.token(words)).transpose()?;
        ui.set_token(problem, words)?;
        let cheats = ui.resolve(dialog, "CheatsToggleButton")?;
        ui.set_enabled(cheats, form.has_cheat_option)?;
        ui.toggle(dialog, "CreateMsgInFlight", form.is_sent)?;
        for button in ["CreateButton", "OKButton"] {
            let button = ui.resolve(dialog, button)?;
            ui.set_enabled(button, !is_unnamed && !form.is_sent)?;
        }
        let is_hidden = matches!(form.password, LobbyPassword::Hidden(_));
        for (name, is_on) in [
            ("HidePasswordToggle", is_hidden),
            ("CheatsToggleButton", form.has_cheats),
            ("FillWithBotsToggleButton", form.has_bots),
            ("AdvancedSettingsTitle", form.is_advanced),
        ] {
            let toggle = ui.resolve(dialog, name)?;
            ui.set_selected(toggle, is_on)?;
        }
        for (list, choice) in [
            ("LobbyModeDropdown", form.choice.mode),
            ("MapDropdown", form.choice.map),
            ("LobbyServerDropdown", form.choice.server),
        ] {
            let list = ui.resolve(dialog, list)?;
            let option = ui.dropdown_options(list)?.get(choice).copied();
            if let Some(option) = option {
                ui.set_dropdown_selected(list, option)?;
            }
        }
        let is_online = form.choice.server == SERVICE_SERVER;
        // A service plays on its own map.
        let list = ui.resolve(dialog, "MapDropdown")?;
        ui.set_enabled(list, !is_online)?;
        show_options(ui, list, |n| maps.contains(&n))?;
        let list = ui.resolve(dialog, "LobbyServerDropdown")?;
        show_options(ui, list, |n| form.servers[n])?;
        let bots = ui.resolve(dialog, "FillWithBotsToggleButton")?;
        let bots_token = if is_online {
            "DotaOSS_Queue_AllowBots"
        } else {
            "DOTA_Lobby_Settings_Fill_Bots"
        };
        ui.set_token(bots, Some(ui.token(bots_token)?))?;
        let name = ui.resolve(dialog, "GameNameTextEntry")?;
        ui.set_enabled(name, !(is_online && form.is_edit))?;
        type_in(ui, name, form.name)?;
        let password = ui.resolve(dialog, "PasswordTextEntry")?;
        type_password(ui, password, form.password)
    }

    /// Bring the dialog up that asks for the password of a lobby, or take it away.
    pub(super) fn bind_password(
        &self,
        ui: &mut Ui,
        prompt: Option<&LobbyPasswordPrompt<'_>>,
    ) -> Result<(), Error> {
        show_popup(ui, self.prompt_host, self.prompt, prompt.is_some())?;
        let Some(prompt) = prompt else {
            return Ok(());
        };
        let join = ui.resolve(self.prompt, "OKButton")?;
        ui.set_enabled(join, prompt.is_ready)?;
        let hides = ui.resolve(self.prompt, "HidePasswordToggle")?;
        ui.set_selected(hides, matches!(prompt.password, LobbyPassword::Hidden(_)))?;
        let entry = ui.resolve(self.prompt, "PasswordTextEntry")?;
        type_password(ui, entry, prompt.password)?;
        let status = ui.resolve(self.prompt, "LobbyPasswordStatus")?;
        let problem = prompt.problem.map(|problem| ui.token(problem));
        ui.set_token(status, problem.transpose()?)
    }

    /// Puts what is typed next into the field for the password of a lobby.
    pub(super) fn focus_password(&self, ui: &mut Ui) -> Result<(), Error> {
        let entry = ui.resolve(self.prompt, "PasswordTextEntry")?;
        ui.set_focus(Some(entry))
    }

    /// Bring the dialog up that asks for a server, or take it away.
    pub(super) fn bind_direct_connect(
        &self,
        ui: &mut Ui,
        asked: Option<&DirectConnect<'_>>,
    ) -> Result<(), Error> {
        let dialog = self.direct;
        show_popup(ui, self.direct_host, dialog, asked.is_some())?;
        let Some(asked) = asked else {
            return Ok(());
        };
        let has_address = !asked.address.trim().is_empty();
        for (button, is_shown, is_ready) in [
            ("JoinServer", true, asked.is_ready && has_address),
            ("JoinLocalServer", asked.has_local, asked.is_ready),
        ] {
            let button = ui.resolve(dialog, button)?;
            ui.set_visible(button, is_shown)?;
            ui.set_enabled(button, is_ready)?;
        }
        let address = ui.resolve(dialog, "ServerAddress")?;
        type_in(ui, address, asked.address)?;
        let status = ui.resolve(dialog, "DirectConnectStatus")?;
        ui.toggle(status, "Negative", asked.is_error)?;
        let hint = UiText::Token(ui.token("DotaOSS_Lobbies_DirectHint")?);
        let line = asked.status.clone().map_or(hint, UiText::Player);
        ui.native_text(status, Some(line))
    }
}

/// Who has a seat, or only stands in the room, and what can be done with them.
fn bind_seat(
    ui: &mut Ui,
    controls: &mut Controls<MenuAction>,
    row: PanelId,
    seat: &Seat,
    revision: u64,
) -> Result<(), Error> {
    ui.toggle(row, "PlayerInSlot", seat.player.is_some())?;
    ui.toggle(row, "LocalPlayerInSlot", seat.local)?;
    let name = ui.resolve(row, "LobbyPlayerName")?;
    ui.native_text(name, seat.player.clone().map(UiText::Player))?;
    let avatar = ui.resolve(row, "LobbyPlayerAvatar")?;
    ui.bind_image(avatar, seat.avatar.clone())?;
    let button = ui.resolve(row, "LobbySlotBackground")?;
    ui.set_enabled(button, seat.selectable)?;
    // It fades away while somebody sits down.
    let is_offered = seat.selectable || seat.player.is_some();
    let join = ui.resolve(button, "LobbyPlayerJoin")?;
    ui.set_visible(join, is_offered)?;
    ui.toggle(row, "HasMark", seat.mark.is_some())?;
    let mark = ui.resolve(row, "LobbyPlayerMark")?;
    ui.set_visible(mark, seat.mark.is_some())?;
    let words = seat.mark.map(|words| ui.token(words)).transpose()?;
    ui.set_token(mark, words)?;
    let cross = ui.resolve(row, "LobbyPlayerRemove")?;
    ui.set_visible(cross, seat.remove.is_some())?;
    // To get up is not as grave as to remove somebody, so the own one is not red.
    ui.toggle(cross, "LobbyPlayerLeaveButton", !seat.local)?;
    match seat.remove {
        Some(action) => controls.bind(ui, cross, action, revision),
        None => Ok(()),
    }
}

/// The place of what is chosen in a list.
fn chosen(ui: &Ui, scope: PanelId, list: &str) -> Result<usize, Error> {
    let list = ui.resolve(scope, list)?;
    let chosen = ui.dropdown_selected(list)?;
    let mut options = ui.dropdown_options(list)?.iter();
    let place = options.position(|&option| Some(option) == chosen);
    Ok(place.unwrap_or(0))
}

fn show_options(ui: &mut Ui, list: PanelId, is_there: impl Fn(usize) -> bool) -> Result<(), Error> {
    for (n, option) in ui.dropdown_options(list)?.to_vec().into_iter().enumerate() {
        ui.set_visible(option, is_there(n))?;
    }
    Ok(())
}

/// The stock host has two backdrops. These dialogs darken the page and leave it sharp.
pub(super) fn show_popup(
    ui: &mut Ui,
    host: PanelId,
    dialog: PanelId,
    is_up: bool,
) -> Result<(), Error> {
    ui.set_visible(host, is_up)?;
    for (backdrop, is_shown) in [("DimBackground", is_up), ("BlurBackground", false)] {
        let backdrop = ui.resolve(host, backdrop)?;
        ui.toggle(backdrop, "Hidden", !is_shown)?;
        ui.set_hittest(backdrop, is_shown)?;
    }
    ui.toggle(dialog, "Hidden", !is_up)
}

fn type_password(ui: &mut Ui, entry: PanelId, password: LobbyPassword<'_>) -> Result<(), Error> {
    match password {
        LobbyPassword::Hidden(length) => type_in(ui, entry, &"\u{25cf}".repeat(length)),
        LobbyPassword::Shown(letters) => type_in(ui, entry, letters),
    }
}

/// Show what is typed in a field. An empty one shows its hint.
pub(super) fn type_in(ui: &mut Ui, entry: PanelId, text: &str) -> Result<(), Error> {
    let text = (!text.is_empty())
        .then(|| PlayerText::new(text))
        .transpose()?;
    ui.native_text(entry, text.map(UiText::Player))
}
