//! The lobbies of the menu: the stock drawer with its browser and its room, and the stock dialog
//! that asks for the settings of a lobby.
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

/// The stock templates of the drawer. What nothing stands behind here is left out of them.
pub(super) fn register(
    stock: &mut Stock<'_>,
    doc: &mut Document,
    browser_capacity: u16,
) -> Result<(), Error> {
    let mut browser = stock.layout("DOTALobbyBrowser")?;
    let tree = root(&mut browser)?;
    let rows =
        (0..browser_capacity).map(|i| widget("DOTALobbyBrowserInstance", format!("LobbyRow{i}")));
    element(tree, "LobbyInstanceContainer")?
        .children
        .extend(rows);
    let all_regions = option("AllRegions", "dota_lobby_browser_all_regions");
    element(tree, "RegionDropdown")?.children = vec![all_regions];
    let modes = LOBBY_MODES.iter().enumerate();
    let modes = modes.map(|(n, token)| option(&format!("BrowserMode{n}"), token));
    let mut options = vec![option("AllGameModes", "dota_lobby_browser_all_game_modes")];
    options.extend(modes);
    element(tree, "GameModeDropdown")?.children = options;
    doc.register(browser)?;
    doc.register(stock.layout("DOTALobbyBrowserInstance")?)?;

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
    let backdrop = Xml {
        kind: "Panel".into(),
        id: Some("BlurBackground".into()),
        ..Xml::default()
    };
    let host = Xml {
        kind: "PopupManager".into(),
        id: Some("LobbySettingsHost".into()),
        children: vec![
            backdrop,
            widget("PopupLobbySettings", "LobbySettings".into()),
        ],
        ..Xml::default()
    };
    Ok((host, layout))
}

/// The panels of the lobbies that change with what goes on.
pub(super) struct LobbyPanels {
    direct_join: PanelId,
    selector: PanelId,
    browser: PanelId,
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
            selector: ui.named("LobbySelectorContent")?,
            browser,
            entries: entries.collect::<Result<_, _>>()?,
            room: ui.named("Lobby")?,
            play_button: ui.named("LobbyPlayButton")?,
            play_text: ui.named("LobbyPlayText")?,
            dialog_host: ui.named("LobbySettingsHost")?,
            dialog: ui.named("LobbySettings")?,
        };
        let Self { room, dialog, .. } = panels;
        for (parent, name, action) in [
            (browser, "RefreshButton", MenuAction::RefreshLobbies),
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
        ui.set_visible(self.selector, room.is_none())?;
        ui.set_visible(self.room, room.is_some())?;
        let can_start = room.is_some_and(|room| room.hosted.is_some());
        ui.set_visible(self.play_button, room.is_none() || can_start)?;
        let caption = if room.is_some() {
            "Dota_Lobby_Start_Game"
        } else {
            "DOTA_Join_Lobby"
        };
        ui.set_token(self.play_text, Some(ui.token(caption)?))?;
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

    /// The lobbies that the filter lets through.
    pub(super) fn bind_browser(
        &self,
        ui: &mut Ui,
        controls: &mut Controls<MenuAction>,
        rows: &[LobbyRow],
        search: &str,
        revision: u64,
    ) -> Result<(), Error> {
        let modes = ui.resolve(self.browser, "GameModeDropdown")?;
        let chosen = ui.dropdown_selected(modes)?;
        let mut options = ui.dropdown_options(modes)?.iter();
        // The first one is for all modes.
        let mode = options
            .position(|&option| Some(option) == chosen)
            .unwrap_or(0);
        let mode = match mode.checked_sub(1) {
            Some(mode) => Some(ui.token(LOBBY_MODES[mode])?),
            None => None,
        };
        let wanted = search.to_lowercase();
        let fits = |row: &LobbyRow| {
            let has_name = row.name.as_str().to_lowercase().contains(&wanted);
            has_name && mode.as_ref().is_none_or(|mode| *mode == row.mode)
        };
        let shown = rows.iter().enumerate().filter(|(_, row)| fits(row));
        let shown: Vec<_> = shown.take(self.entries.len()).collect();
        ui.number(self.browser, "lobbies_available", shown.len() as i32)?;
        ui.toggle(self.browser, "NoLobbies", rows.is_empty())?;
        let is_filtered_out = shown.is_empty() && !rows.is_empty();
        ui.toggle(self.browser, "NoSearchMatches", is_filtered_out)?;
        for (n, &panel) in self.entries.iter().enumerate() {
            ui.set_visible(panel, n < shown.len())?;
            let Some(&(place, row)) = shown.get(n) else {
                continue;
            };
            ui.string(panel, "game_name", UiText::Player(row.name.clone()))?;
            let slots = UiText::Count {
                current: row.players,
                total: row.capacity,
            };
            ui.string(panel, "slots", slots)?;
            ui.string(panel, "game_mode", UiText::Token(row.mode.clone()))?;
            ui.string(panel, "region", UiText::Token(row.region.clone()))?;
            ui.toggle(panel, "LobbyPassworded", row.locked)?;
            controls.bind(ui, panel, MenuAction::JoinLobbyRow(place as u16), revision)?;
        }
        let entry = ui.resolve(self.browser, "LobbyPasswordEntry")?;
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
