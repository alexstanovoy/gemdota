//! The lobbies of the menu: the stock list of the arcade with the filters of the stock browser of
//! lobbies, the stock room, and the stock dialog that asks for the settings of a lobby.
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

/// What a hosted lobby can be played as, by the names the game has for it.
pub const LOBBY_MODES: [&str; 2] = ["game_mode_lobby_name_1", "game_mode_lobby_name_21"];
/// Where it can be played.
pub const LOBBY_MAPS: [&str; 2] = ["DotaOSS_Map_Dota", "DotaOSS_Map_Demo"];

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Seat {
    pub player: Option<PlayerText>,
    pub avatar: Option<Image>,
    pub local: bool,
    pub selectable: bool,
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

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Lobby {
    pub title: PlayerText,
    /// Not known of a server that is joined by its address.
    pub host: Option<PlayerText>,
    pub seats: [Seat; 10],
    /// Known only of a lobby that this client hosts, which it can change and start.
    pub hosted: Option<LobbySummary>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LobbyRow {
    pub name: PlayerText,
    pub players: u16,
    pub capacity: u16,
    pub mode: LocKey,
    pub map: LocKey,
    pub region: LocKey,
    pub locked: bool,
}

/// The dialog with the settings of a lobby, as far as it is filled in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LobbyForm<'a> {
    pub name: &'a str,
    pub password: &'a str,
    pub is_password_hidden: bool,
    pub choice: LobbyChoice,
    pub has_bots: bool,
    pub has_cheats: bool,
    pub is_advanced: bool,
    /// Whether there is such a lobby already, whose settings change.
    pub is_edit: bool,
}

/// What is chosen in the lists of the dialog.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LobbyChoice {
    pub mode: usize,
    pub map: usize,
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
fn by_class<'a>(node: &'a mut Xml, class: &str) -> Result<&'a mut Xml, Error> {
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
    let create = by_class(tree, "CreateLobbyButton")?;
    create.id = Some("CreateLobbyButton".into());
    set_text(only_label(create)?, "#DOTA_Create_Lobby");
    doc.register(page)?;

    let mut list = stock.layout("DOTACustomLobbyList")?;
    list.styles.push(include("gemdota/pages.vcss"));
    let tree = root(&mut list)?;
    set_text(
        only_label(element(tree, "HeaderGame")?)?,
        "#dota_lobby_browser_header_game_mode",
    );
    let rows =
        (0..browser_capacity).map(|i| widget("DOTACustomLobbyListRow", format!("LobbyRow{i}")));
    element(tree, "LobbyListPanel")?.children.extend(rows);
    let nothing = text_panel(
        "Label",
        Some("NoLobbies"),
        &[],
        Some("#dota_lobby_browser_no_lobbies"),
    );
    tree.children.push(nothing);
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
    doc.register(room)?;
    let mut row = stock.layout("DOTALobbyPlayerRow")?;
    // A player always has a seat, so nobody gets up from one.
    let tree = root(&mut row)?;
    remove_by_class(tree, &["LobbyPlayerLeaveButton"]);
    let seat = &mut element(tree, "LobbySlotBackground")?.children;
    let join = seat.last_mut().ok_or(Error::NoRoot)?;
    join.id = Some("LobbyPlayerJoin".into());
    row.styles.push(include("gemdota/pages.vcss"));
    doc.register(row)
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

fn include(sheet: &str) -> StyleInclude {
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
    servers.children = options("LobbyServer", &["dota_lobby_settings_local_host"]);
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
    remove_by_class(tree, &["InfoIcon", "CreateSpinner"]);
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
    let host = Xml {
        kind: "PopupManager".into(),
        id: Some("LobbySettingsHost".into()),
        children: vec![widget("PopupLobbySettings", "LobbySettings".into())],
        ..Xml::default()
    };
    Ok((host, layout))
}

/// The panels of the lobbies that change with what goes on.
pub(super) struct LobbyPanels {
    direct_join: PanelId,
    browser: PanelId,
    nothing: PanelId,
    entries: Vec<PanelId>,
    room: PanelId,
    play_button: PanelId,
    play_text: PanelId,
    dialog_host: PanelId,
    dialog: PanelId,
}

impl LobbyPanels {
    pub(super) fn find(
        ui: &mut Ui,
        controls: &mut Controls<MenuAction>,
        browser_capacity: u16,
    ) -> Result<Self, Error> {
        let browser = ui.named("LobbyBrowser")?;
        let entries = (0..browser_capacity).map(|n| ui.resolve(browser, &format!("LobbyRow{n}")));
        let panels = Self {
            direct_join: ui.named("DirectJoinPane")?,
            browser,
            nothing: ui.resolve(browser, "NoLobbies")?,
            entries: entries.collect::<Result<_, _>>()?,
            room: ui.named("Lobby")?,
            play_button: ui.named("LobbyPlayButton")?,
            play_text: ui.named("LobbyPlayText")?,
            dialog_host: ui.named("LobbySettingsHost")?,
            dialog: ui.named("LobbySettings")?,
        };
        let Self { room, dialog, .. } = panels;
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
        ] {
            let panel = ui.resolve(parent, name)?;
            controls.bind(ui, panel, action, 0)?;
        }
        // Nothing is ever chosen in the list, as no service fills it yet.
        let join = ui.resolve(browser, "ConnectButton")?;
        ui.string(
            browser,
            "connect_button_text",
            UiText::Token(ui.token("DOTA_Join_Lobby")?),
        )?;
        ui.set_enabled(join, false)?;
        let create = ui.named("CreateLobbyButton")?;
        controls.bind(ui, create, MenuAction::CreateLobby, 0)?;
        controls.bind(ui, panels.play_button, MenuAction::StartLobby, 0)?;
        Ok(panels)
    }

    /// Whether the settings dialog is up, and what is chosen in its lists.
    pub(super) fn choice(&self, ui: &Ui) -> Result<LobbyChoice, Error> {
        let chosen = |list: &str| -> Result<usize, Error> {
            let list = ui.resolve(self.dialog, list)?;
            let chosen = ui.dropdown_selected(list)?;
            let mut options = ui.dropdown_options(list)?.iter();
            let place = options.position(|&option| Some(option) == chosen);
            Ok(place.unwrap_or(0))
        };
        Ok(LobbyChoice {
            mode: chosen("LobbyModeDropdown")?,
            map: chosen("MapDropdown")?,
        })
    }

    pub(super) fn bind_room(
        &self,
        ui: &mut Ui,
        controls: &mut Controls<MenuAction>,
        room: Option<&Lobby>,
        revision: u64,
    ) -> Result<(), Error> {
        ui.set_visible(self.direct_join, room.is_none())?;
        ui.set_visible(self.browser, room.is_none())?;
        ui.set_visible(self.room, room.is_some())?;
        let can_start = room.is_some_and(|room| room.hosted.is_some());
        ui.set_visible(self.play_button, can_start)?;
        ui.set_token(self.play_text, Some(ui.token("Dota_Lobby_Start_Game")?))?;
        ui.toggle(self.play_button, "LobbyLeaderStart", can_start)?;
        ui.set_enabled(self.play_button, can_start)?;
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
            controls.bind(ui, button, MenuAction::Seat(n as u8), revision)?;
        }
        let settings = ui.resolve(self.room, "SettingsContainer")?;
        ui.set_visible(settings, room.hosted.is_some())?;
        ui.toggle(self.room, "LocalPlayerIsAdmin", room.hosted.is_some())?;
        match &room.hosted {
            Some(summary) => self.bind_summary(ui, summary),
            None => Ok(()),
        }
    }

    fn bind_summary(&self, ui: &mut Ui, summary: &LobbySummary) -> Result<(), Error> {
        let yes = |has: bool| if has { "UI_Yes" } else { "UI_No" };
        let bots = if summary.has_bots { "Passive" } else { "None" };
        let bots = format!("DOTA_Lobby_Settings_Bot_Difficulty_{bots}");
        for (name, token) in [
            ("lobbysetting_gamemode", LOBBY_MODES[summary.mode]),
            ("lobbysetting_bots_radiant", &bots),
            ("lobbysetting_bots_dire", &bots),
            ("lobbysetting_password", yes(summary.has_password)),
            ("lobbysetting_spectators", yes(false)),
            ("lobbysetting_server", "dota_lobby_settings_local_host"),
            ("lobbysetting_cheats", yes(summary.has_cheats)),
            (
                "lobbysetting_visibility",
                "DOTA_Lobby_Settings_Visibility_Unlisted",
            ),
        ] {
            ui.string(self.room, name, UiText::Token(ui.token(token)?))?;
        }
        let map = ui.resolve(self.room, "LobbySettingMap")?;
        ui.set_token(map, Some(ui.token(LOBBY_MAPS[summary.map])?))
    }

    /// The lobbies that there are. No service lists any yet, so there is nothing to filter or to join.
    pub(super) fn bind_browser(
        &self,
        ui: &mut Ui,
        rows: &[LobbyRow],
        search: &str,
    ) -> Result<(), Error> {
        ui.set_visible(self.nothing, rows.is_empty())?;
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
            for (field, token) in [
                ("lobby_game", &row.mode),
                ("lobby_map", &row.map),
                ("lobby_region", &row.region),
            ] {
                ui.string(panel, field, UiText::Token(token.clone()))?;
            }
            ui.toggle(panel, "LobbyPassworded", row.locked)?;
            ui.toggle(panel, "ConnectionQualityUnavailable", true)?;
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
        ui.set_visible(self.dialog_host, form.is_some())?;
        // The stock host has two backdrops. This dialog darkens the page and leaves it sharp.
        for (backdrop, is_shown) in [("DimBackground", form.is_some()), ("BlurBackground", false)] {
            let backdrop = ui.resolve(self.dialog_host, backdrop)?;
            ui.toggle(backdrop, "Hidden", !is_shown)?;
        }
        let dialog = self.dialog;
        ui.toggle(dialog, "Hidden", form.is_none())?;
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
        for button in ["CreateButton", "OKButton"] {
            let button = ui.resolve(dialog, button)?;
            ui.set_enabled(button, !is_unnamed)?;
        }
        for (name, is_on) in [
            ("HidePasswordToggle", form.is_password_hidden),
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
        ] {
            let list = ui.resolve(dialog, list)?;
            let option = ui.dropdown_options(list)?.get(choice).copied();
            if let Some(option) = option {
                ui.set_dropdown_selected(list, option)?;
            }
        }
        let list = ui.resolve(dialog, "MapDropdown")?;
        for (n, option) in ui.dropdown_options(list)?.to_vec().into_iter().enumerate() {
            ui.set_visible(option, maps.contains(&n))?;
        }
        let name = ui.resolve(dialog, "GameNameTextEntry")?;
        type_in(ui, name, form.name)?;
        let password = ui.resolve(dialog, "PasswordTextEntry")?;
        let dots = "\u{25cf}".repeat(form.password.chars().count());
        let shown = if form.is_password_hidden {
            &dots
        } else {
            form.password
        };
        type_in(ui, password, shown)
    }
}

/// Show what is typed in a field. An empty one shows its hint.
fn type_in(ui: &mut Ui, entry: PanelId, text: &str) -> Result<(), Error> {
    let text = (!text.is_empty())
        .then(|| PlayerText::new(text))
        .transpose()?;
    ui.native_text(entry, text.map(UiText::Player))
}
