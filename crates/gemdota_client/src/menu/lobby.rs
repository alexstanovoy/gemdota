//! What a player types and chooses in the lobbies of the menu, before the session hears of it.
use super::{
    ClientError, DashboardOutcome, HostCommand, MenuStage, accounts::MAX_ADDRESS,
    service_lobby::ServiceLobbies,
};
use dotaoss_proto::{MapId, SlotId};
use gemdota_engine::api::{LobbyView, Phase};
use gemdota_feed::{LobbyMode, LobbySettings, MAX_LOBBY_TEXT};
use gemdota_ui::{
    PlayerText,
    menu::{
        DemoMap, LOCAL_SERVER, Lobby, LobbyChoice, LobbyForm, LobbyPassword, LobbyRow,
        LobbySummary, MenuAction, SERVICE_SERVER,
    },
};

/// The maps in the order of [`gemdota_ui::menu::LOBBY_MAPS`].
pub(crate) const MAPS: [MapId; 2] = [dotaoss_core::DOTA_ID, dotaoss_core::DEMO_ID];
/// The place of each of [`DemoMap::ALL`] among them.
const DEMO_MAPS: [usize; DemoMap::ALL.len()] = [1, 0];
/// The map on which every service plays, by its place in [`MAPS`]. It is there even for a client
/// that has only the other one yet.
pub(super) const SERVICE_MAP: usize = 0;

pub(crate) const fn map_of(demo: DemoMap) -> MapId {
    MAPS[DEMO_MAPS[demo as usize]]
}

/// Rows of a side in the room.
const SIDE: usize = 5;

#[derive(Debug)]
struct Form {
    settings: LobbySettings,
    is_password_hidden: bool,
    is_advanced: bool,
    is_edit: bool,
    /// Whether a service has the lobby, and not this client.
    is_online: bool,
    /// Why the service did not take what was filled in, or what the player has to know of it.
    problem: Option<&'static str>,
}

#[derive(Debug, Default)]
pub(super) struct Lobbies {
    search: String,
    form: Option<Form>,
    hosted: Option<LobbySettings>,
    /// The maps that the pack has, as places in [`MAPS`].
    maps: Vec<usize>,
    /// Those that a test shows without a service.
    listed: Vec<LobbyRow>,
}

fn choice(settings: &LobbySettings, is_online: bool) -> LobbyChoice {
    LobbyChoice {
        server: if is_online {
            SERVICE_SERVER
        } else {
            LOCAL_SERVER
        },
        mode: LobbyMode::ALL
            .iter()
            .position(|mode| *mode == settings.mode)
            .unwrap_or(0),
        map: if is_online {
            SERVICE_MAP
        } else {
            let mut maps = MAPS.iter();
            maps.position(|map| *map == settings.map).unwrap_or(0)
        },
    }
}

impl Lobbies {
    pub fn search(&self) -> &str {
        &self.search
    }

    pub fn maps(&self) -> &[usize] {
        &self.maps
    }

    pub fn listed(&self) -> &[LobbyRow] {
        &self.listed
    }

    fn has_form(&self) -> bool {
        self.form.is_some()
    }

    pub fn is_form_online(&self) -> bool {
        self.form.as_ref().is_some_and(|form| form.is_online)
    }

    /// What is filled in for a lobby of a service, and whether there is that lobby already.
    pub fn online_form(&self) -> Option<(&LobbySettings, bool)> {
        let form = self.form.as_ref().filter(|form| form.is_online)?;
        Some((&form.settings, form.is_edit))
    }

    pub fn close_form(&mut self) {
        self.form = None;
    }

    pub fn set_problem(&mut self, problem: Option<&'static str>) {
        if let Some(form) = &mut self.form {
            form.problem = problem;
        }
    }

    /// The service is gone. A lobby that is to be made can wait for it, with what was filled in.
    pub fn on_service_lost(&mut self, why: Option<&'static str>) {
        self.form
            .take_if(|form| form.is_online && (form.is_edit || why.is_none()));
        if self.is_form_online() {
            self.set_problem(why);
        }
    }

    /// Opens the dialog for the settings of a lobby that a service has.
    pub fn edit_online(&mut self, settings: LobbySettings, is_password_unknown: bool) {
        self.open_form(Some(settings), true);
        self.set_problem(is_password_unknown.then_some("DotaOSS_Lobbies_PasswordAgain"));
    }

    /// The dialog as it is filled in. The service can be offered for a new lobby, and may have what
    /// was sent to it still before it.
    pub fn form(&self, has_service: bool, of_service: &ServiceLobbies) -> Option<LobbyForm<'_>> {
        let form = self.form.as_ref()?;
        let password = &form.settings.password;
        let is_own = form.is_online && form.is_edit;
        let has_cheat_option = !is_own || !of_service.lacks_cheats(form.settings.mode);
        Some(LobbyForm {
            name: &form.settings.name,
            password: if form.is_password_hidden {
                LobbyPassword::Hidden(password.chars().count())
            } else {
                LobbyPassword::Shown(password)
            },
            choice: choice(&form.settings, form.is_online),
            has_bots: form.settings.has_bots,
            has_cheats: form.settings.has_cheats && has_cheat_option,
            has_cheat_option,
            is_advanced: form.is_advanced,
            is_edit: form.is_edit,
            servers: if form.is_edit {
                [!form.is_online, form.is_online]
            } else {
                [true, has_service || form.is_online]
            },
            is_sent: of_service.waits_for_terms(),
            problem: form.problem,
        })
    }

    fn summary(&self) -> Option<LobbySummary> {
        let settings = self.hosted.as_ref()?;
        let LobbyChoice { mode, map, .. } = choice(settings, false);
        Some(LobbySummary {
            mode,
            map,
            has_password: !settings.password.is_empty(),
            has_bots: settings.has_bots,
            has_cheats: settings.has_cheats,
        })
    }

    /// The room that the client is in, which has the name of the server unless it is hosted here.
    pub fn room(
        &self,
        lobby: LobbyView<'_>,
        address: &str,
        player: &PlayerText,
    ) -> Result<Lobby, ClientError> {
        let hosted = self.hosted.as_ref();
        let name = hosted.map_or(address, |settings| &settings.name);
        let mut room = lobby.local_room(PlayerText::new(name)?)?;
        room.hosted = self.summary();
        room.host = hosted.map(|_| player.clone());
        // Its host can take every other seat.
        let side = hosted.map_or(0, |settings| usize::from(settings.mode.side()));
        for (n, seat) in room.seats.iter_mut().enumerate() {
            seat.selectable = n % SIDE < side && !seat.local;
        }
        Ok(room)
    }

    fn has_field(&self, name: &str) -> bool {
        // A service lets no lobby change its name.
        let is_named = self.online_form().is_some_and(|(_, is_edit)| is_edit);
        match name {
            "LobbySearchTextEntry" => true,
            "GameNameTextEntry" => self.has_form() && !is_named,
            "PasswordTextEntry" => self.has_form(),
            _ => false,
        }
    }

    /// What is typed in the field of that name. The game searches in one that it named for passwords.
    fn field(&mut self, name: &str) -> Option<&mut String> {
        let settings = self.form.as_mut().map(|form| &mut form.settings);
        match name {
            "LobbySearchTextEntry" => Some(&mut self.search),
            "GameNameTextEntry" => Some(&mut settings?.name),
            "PasswordTextEntry" => Some(&mut settings?.password),
            _ => None,
        }
    }

    /// The seat behind a row of the room.
    fn seat(&self, row: usize) -> Option<SlotId> {
        let side = usize::from(self.hosted.as_ref()?.mode.side());
        let (team, place) = (row / SIDE, row % SIDE);
        (team < 2 && place < side)
            .then(|| u8::try_from(team * side + place).ok().and_then(SlotId::new))
            .flatten()
    }

    fn open_form(&mut self, edited: Option<LobbySettings>, is_online: bool) {
        let first = self.maps.first().map_or(MAPS[0], |&map| MAPS[map]);
        self.form = Some(Form {
            is_edit: edited.is_some(),
            settings: edited.unwrap_or_else(|| LobbySettings {
                map: first,
                // Bots of a service are players who may join, and not ones that only stand there.
                has_bots: is_online,
                ..LobbySettings::default()
            }),
            is_password_hidden: true,
            is_advanced: false,
            is_online,
            problem: None,
        });
    }

    /// Hand on what the dialog holds, if the lobby has a name.
    fn submit(&mut self) -> DashboardOutcome {
        let is_named = |form: &mut Form| !form.settings.name.trim().is_empty();
        let Some(form) = self.form.take_if(is_named) else {
            return DashboardOutcome::None;
        };
        if form.is_edit {
            DashboardOutcome::ChangeLobby(form.settings)
        } else {
            DashboardOutcome::HostLobby(form.settings)
        }
    }
}

impl MenuStage {
    /// Tell the menu of the lobby that this client hosts, and which of [`LOBBY_MAPS`] the pack has.
    ///
    /// [`LOBBY_MAPS`]: gemdota_ui::menu::LOBBY_MAPS
    pub fn set_lobbies(&mut self, hosted: Option<&LobbySettings>, has_map: [bool; MAPS.len()]) {
        let lobbies = &mut self.lobbies;
        let maps = (0..MAPS.len()).filter(|&map| has_map[map]);
        if lobbies.hosted.as_ref() != hosted || !maps.clone().eq(lobbies.maps.iter().copied()) {
            lobbies.hosted = hosted.cloned();
            lobbies.maps = maps.collect();
            self.bump_dashboard_revision();
        }
    }

    /// Tell the menu which of [`MAPS`] a hero can be tried on.
    pub(crate) fn set_demo_maps(&mut self, has_map: [bool; MAPS.len()]) {
        let has_map = DEMO_MAPS.map(|place| has_map[place]);
        if self.demo_menu.has_map != has_map {
            self.demo_menu.has_map = has_map;
            self.bump_dashboard_revision();
        }
        // A pack with one map leaves nothing to choose.
        let is_there = |map: &DemoMap| has_map[*map as usize];
        if !is_there(&self.demo_menu.map)
            && let Some(map) = DemoMap::ALL.into_iter().find(is_there)
        {
            self.demo_menu.map = map;
            self.bump_dashboard_revision();
        }
    }

    /// Shows lobbies as if a service had told of them.
    #[cfg(feature = "snapshot")]
    pub(crate) fn list_lobbies(&mut self, rows: Vec<LobbyRow>) {
        self.lobbies.listed = rows;
        self.bump_dashboard_revision();
    }

    /// Shows a ladder as if a service had told of it.
    #[cfg(feature = "snapshot")]
    pub(crate) fn list_ladder(&mut self, rows: Vec<gemdota_ui::menu::LadderRow>) {
        self.ladder.set_fixture(rows);
        self.bump_dashboard_revision();
    }

    /// What a click on a control of the lobbies does.
    pub(super) fn on_lobby_action(&mut self, action: MenuAction) -> DashboardOutcome {
        let has_service = self.has_service_lobbies();
        let lobbies = &mut self.lobbies;
        let mut outcome = DashboardOutcome::None;
        match (action, &mut lobbies.form) {
            (MenuAction::CreateLobby, _) => lobbies.open_form(None, has_service),
            (MenuAction::EditLobby, _) => lobbies.open_form(lobbies.hosted.clone(), false),
            (MenuAction::CloseLobbyForm, form) => *form = None,
            (MenuAction::HidePassword, Some(form)) => form.is_password_hidden ^= true,
            (MenuAction::ToggleAdvanced, Some(form)) => form.is_advanced ^= true,
            (MenuAction::ToggleCheats, Some(form)) => form.settings.has_cheats ^= true,
            (MenuAction::ToggleBots, Some(form)) => form.settings.has_bots ^= true,
            (MenuAction::SubmitLobby, _) => outcome = lobbies.submit(),
            (MenuAction::StartLobby, _) => outcome = DashboardOutcome::StartLobby,
            (MenuAction::Seat(row), _) => {
                let seat = lobbies.seat(usize::from(row));
                outcome = seat.map_or(outcome, DashboardOutcome::TakeSeat);
            }
            (MenuAction::SwapTeams, _) => outcome = DashboardOutcome::SwapTeams,
            _ => {}
        }
        self.bump_dashboard_revision();
        outcome
    }

    /// Take over what was chosen in the lists of the dialog.
    pub(super) fn sync_lobby_choice(&mut self, chosen: LobbyChoice) {
        let Some(form) = &mut self.lobbies.form else {
            return;
        };
        if choice(&form.settings, form.is_online) != chosen {
            form.settings.mode = LobbyMode::ALL[chosen.mode];
            if !form.is_online {
                form.settings.map = MAPS[chosen.map];
            }
            let is_online = chosen.server == SERVICE_SERVER;
            if form.is_online != is_online {
                form.is_online = is_online;
                form.settings.has_bots = is_online;
                form.problem = None;
            }
            self.bump_dashboard_revision();
        }
    }

    /// The text that a field of the menu holds, and how long it can get.
    pub(super) fn typed_text(&mut self, field: &str) -> Option<(&mut String, usize)> {
        match field {
            "ServerAddress" => Some((self.direct_address.as_mut()?, MAX_ADDRESS)),
            "PasswordTextEntry" if self.service_lobbies.has_prompt() => {
                Some((self.service_lobbies.typed_password()?, MAX_LOBBY_TEXT))
            }
            "LadderSearch" => Some((&mut self.ladder.search, MAX_LOBBY_TEXT)),
            _ if self.lobbies.has_field(field) => {
                Some((self.lobbies.field(field)?, MAX_LOBBY_TEXT))
            }
            _ => self.account_field(field),
        }
    }

    /// Whether a dialog took the key: it closes on Escape, and nothing else reaches the menu
    /// behind it.
    pub(super) fn on_lobby_key(&mut self, phase: Phase, code: &str, down: bool) -> bool {
        let (has_form, has_address) = (self.lobbies.has_form(), self.direct_address.is_some());
        let has_prompt = self.service_lobbies.has_prompt();
        if down && code == "Escape" {
            if has_prompt {
                self.service_lobbies.close_prompt();
                self.bump_dashboard_revision();
            } else if has_form {
                self.on_lobby_action(MenuAction::CloseLobbyForm);
            } else if has_address {
                self.close_direct_connect(phase);
            }
        }
        has_form || has_address || has_prompt
    }

    /// Whether a server is asked whose address was typed in the dialog that is still up.
    pub(crate) fn asks_typed_server(&self, phase: Phase) -> bool {
        let is_for_match = self.searching.is_some() || self.held_seat.is_some();
        self.direct_address.is_some() && phase == Phase::Connecting && !is_for_match
    }

    /// Takes the dialog away, and tells whether a server was still asked: it is let go of then.
    pub(super) fn close_direct_connect(&mut self, phase: Phase) -> bool {
        let lets_go = self.asks_typed_server(phase);
        if lets_go {
            self.push_command(HostCommand::Disconnect);
        }
        self.direct_address = None;
        self.bump_dashboard_revision();
        lets_go
    }
}
