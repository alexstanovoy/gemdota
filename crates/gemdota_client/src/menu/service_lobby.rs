//! The lobbies of a service: those that it lists, and the one that the player is in.
use super::{DashboardOutcome, DashboardView, HostCommand, MenuStage, at_duration};
use super::{fault_notice_token, lobby::SERVICE_MAP, remaining_seconds};
use dotaoss_proto::limits::MAX_SEATS;
use gemdota_coordinator::{
    Answer, Command, Fault, FaultKind, LobbyEnd, LobbyId, LobbyMember, LobbyRow as ListedLobby,
    LobbyTerms, LobbyView as ServiceLobby, Me, Mode, PlayerId, RequestId, Secret, Target,
};
use gemdota_engine::api::{Duration, Instant, Phase};
use gemdota_feed::{LobbyMode, LobbySettings};
use gemdota_ui::{
    PlayerText, Ui, UiText,
    menu::{
        LOBBY_MAPS, LOBBY_MODES, Lobby, LobbyBrowser, LobbyButton, LobbyPassword,
        LobbyPasswordPrompt, LobbyRow, LobbySummary, MAX_LOBBY_ROWS, MenuAction, Seat, ServiceRoom,
    },
};
use std::collections::BTreeMap;

/// How long the player types on before the service is asked for what they look for.
const SEARCH_DEBOUNCE: Duration = Duration::from_nanos(150_000_000);
/// How long the service has for an answer. Without one the player can try again.
const PATIENCE: Duration = Duration::from_nanos(10_000_000_000);
/// Rows of a side in the room.
const SIDE: usize = MAX_SEATS / 2;

/// What the player asked the service for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Asked {
    List,
    Create,
    Join(LobbyId),
    /// Other terms for the own lobby, among them its password.
    Terms,
    /// The cheats of the own lobby alone.
    Cheats,
    /// A seat, to be ready, or to remove somebody.
    Act,
    Leave,
}

/// The dialog that asks for the password of a lobby.
#[derive(Debug)]
struct Prompt {
    lobby: LobbyId,
    password: Secret,
    is_hidden: bool,
    problem: Option<&'static str>,
    /// Whether the next frame puts what is typed into the field, before anybody clicks on it.
    wants_focus: bool,
}

/// The lobby that the player is in.
#[derive(Debug)]
struct Room {
    view: ServiceLobby,
    told_at: Instant,
    /// Whether the countdown is over, and the match waits for a server.
    is_forming: bool,
}

impl Room {
    /// Whether nobody can change anything any more.
    const fn is_closed(&self) -> bool {
        self.is_forming || self.view.starts_in.is_some()
    }

    fn seconds_left(&self, at: Instant) -> Option<u32> {
        let left = self.view.starts_in?;
        Some(remaining_seconds(at, self.told_at, left))
    }
}

#[derive(Debug, Default)]
pub(super) struct ServiceLobbies {
    listed: Vec<ListedLobby>,
    /// The mode of those that are shown, or every one.
    mode: Option<Mode>,
    chosen: Option<LobbyId>,
    is_list_due: bool,
    search_due: Option<Instant>,
    /// What has no answer yet, and until when that is waited for.
    asked: BTreeMap<RequestId, (Asked, Instant)>,
    prompt: Option<Prompt>,
    room: Option<Room>,
    /// The password that the player gave to a lobby. The service tells nobody of it.
    own_password: Option<(LobbyId, Secret)>,
    /// The one that was sent with the terms that have no answer yet. The dialog may hold another by
    /// then, or be gone.
    sent_password: Option<Secret>,
}

/// The terms that the player filled in.
fn terms_of(settings: &LobbySettings) -> LobbyTerms {
    let password = settings.password.as_str();
    LobbyTerms {
        name: settings.name.trim().to_owned(),
        mode: match settings.mode {
            LobbyMode::AllPick => Mode::AllPick,
            LobbyMode::SoloMid => Mode::SoloMid,
        },
        password: (!password.is_empty()).then(|| Secret::new(password.to_owned())),
        has_bots: settings.has_bots,
        has_cheats: settings.has_cheats,
    }
}

/// The place of a mode in [`LOBBY_MODES`].
const fn place_of(mode: Mode) -> usize {
    match mode {
        Mode::AllPick => 0,
        Mode::SoloMid => 1,
    }
}

/// The row of a slot in the room, which has one side for each of two teams.
fn row_of(teams: &[u8], slot: u8) -> Option<usize> {
    (0..2 * SIDE).find(|&row| slot_of(teams, row) == Some(slot))
}

fn slot_of(teams: &[u8], row: usize) -> Option<u8> {
    let (team, place) = (row / SIDE, u8::try_from(row % SIDE).ok()?);
    let seats = *teams.get(team)?;
    let first = teams[..team]
        .iter()
        .try_fold(0u8, |sum, &n| sum.checked_add(n))?;
    (place < seats).then(|| first.checked_add(place)).flatten()
}

fn text(words: &str) -> PlayerText {
    PlayerText::new(words).unwrap_or_default()
}

impl ServiceLobbies {
    pub fn is_in_room(&self) -> bool {
        self.room.is_some()
    }

    /// Whether a click looks for another match, while the player plays in this lobby next.
    pub fn forbids(&self, action: MenuAction) -> bool {
        let is_for_another = matches!(
            action,
            MenuAction::FindOrCancel(_) | MenuAction::CreateLobby | MenuAction::JoinLobby
        );
        is_for_another && self.is_in_room()
    }

    pub const fn has_prompt(&self) -> bool {
        self.prompt.is_some()
    }

    /// Whether the service was asked for that and has not answered yet.
    fn waits_for(&self, is_it: impl Fn(Asked) -> bool) -> bool {
        self.asked.values().any(|&(asked, _)| is_it(asked))
    }

    /// Whether the dialog with the settings of a lobby waits for the service to take them.
    pub fn waits_for_terms(&self) -> bool {
        self.waits_for(|asked| matches!(asked, Asked::Create | Asked::Terms | Asked::Cheats))
    }

    fn waits_to_join(&self) -> bool {
        self.waits_for(|asked| matches!(asked, Asked::Join(_)))
    }

    /// What is typed into the dialog that asks for a password.
    pub fn typed_password(&mut self) -> Option<&mut String> {
        Some(self.prompt.as_mut()?.password.expose_mut())
    }

    pub fn close_prompt(&mut self) {
        self.prompt = None;
    }

    /// Whether the field of that dialog gets the focus now, which it is given once.
    pub fn takes_focus(&mut self) -> bool {
        let prompt = self.prompt.as_mut();
        prompt.is_some_and(|prompt| std::mem::take(&mut prompt.wants_focus))
    }

    /// Whether the own lobby is known to have no cheats to turn on in this mode. For another mode
    /// only the service can tell.
    pub fn lacks_cheats(&self, mode: LobbyMode) -> bool {
        let view = self.room.as_ref().map(|room| &room.view);
        view.is_some_and(|view| {
            !view.has_cheat_option && LobbyMode::ALL[place_of(view.terms.mode)] == mode
        })
    }

    /// Keeps the password that was sent with terms that hold now. An empty one opened the lobby.
    fn keep_sent_password(&mut self) {
        let lobby = self.room.as_ref().map(|room| room.view.lobby);
        let sent = self.sent_password.take().filter(|word| !word.is_empty());
        self.own_password = lobby.zip(sent);
    }

    /// Asks for the list anew once there is a frame for that.
    pub fn refresh(&mut self) {
        self.is_list_due = true;
    }

    /// Forgets everything that a service told, as another one or nobody is spoken to now. Tells
    /// whether the player was in a lobby.
    pub fn forget(&mut self) -> bool {
        let mode = self.mode;
        let forgotten = std::mem::take(self);
        self.mode = mode;
        self.is_list_due = true;
        forgotten.room.is_some()
    }

    /// The match that the lobby became has a server, or comes to nothing.
    pub fn on_match_settled(&mut self) {
        self.room.take_if(|room| room.is_closed());
    }

    fn shown(&self) -> impl Iterator<Item = &ListedLobby> {
        let is_shown = |row: &&ListedLobby| self.mode.is_none_or(|mode| row.mode == mode);
        let shown = self.listed.iter().filter(is_shown);
        shown.take(usize::from(MAX_LOBBY_ROWS))
    }

    pub fn rows(&self, ui: &Ui) -> Vec<LobbyRow> {
        let row = |lobby: &ListedLobby| {
            Some(LobbyRow {
                id: lobby.lobby.0,
                name: text(&lobby.name),
                players: lobby.members.into(),
                capacity: lobby.seats.into(),
                mode: ui.token(LOBBY_MODES[place_of(lobby.mode)]).ok()?,
                map: ui.token(LOBBY_MAPS[SERVICE_MAP]).ok()?,
                region: UiText::Player(text(&lobby.owner)),
                locked: lobby.is_locked,
            })
        };
        self.shown().filter_map(row).collect()
    }

    /// What there is beside the rows of the list. Without a service these are not of one.
    pub fn browser(&self, has_service: bool, search: &str) -> LobbyBrowser {
        if !has_service {
            return LobbyBrowser::default();
        }
        let is_empty = self.shown().next().is_none();
        let is_filtered = self.mode.is_some() || !search.trim().is_empty();
        let notice = if self.waits_for(|asked| asked == Asked::List) || self.is_list_due {
            "dota_lobby_browser_updating"
        } else if is_filtered {
            "dota_lobby_browser_no_matching_lobbies"
        } else {
            "dota_lobby_browser_no_lobbies"
        };
        let chosen = self.shown().find(|row| Some(row.lobby) == self.chosen);
        LobbyBrowser {
            has_hosts: true,
            chosen: chosen.map(|row| row.lobby.0),
            can_join: chosen.is_some() && !self.waits_to_join(),
            notice: is_empty.then_some(notice),
        }
    }

    pub fn prompt(&self) -> Option<LobbyPasswordPrompt<'_>> {
        let prompt = self.prompt.as_ref()?;
        Some(LobbyPasswordPrompt {
            password: if prompt.is_hidden {
                LobbyPassword::Hidden(prompt.password.char_count())
            } else {
                LobbyPassword::Shown(prompt.password.expose())
            },
            is_ready: !prompt.password.is_empty() && !self.waits_to_join(),
            problem: prompt.problem,
        })
    }

    /// How long the countdown goes on, in seconds.
    pub fn countdown(&self, at: Instant) -> Option<u32> {
        self.room.as_ref()?.seconds_left(at)
    }

    /// The room as the player sees it.
    pub fn room(&self, at: Instant, me: PlayerId, server: &str) -> Option<Lobby> {
        let room = self.room.as_ref()?;
        let view = &room.view;
        let (is_owner, is_closed) = (view.owner == me, room.is_closed());
        let owner = view.members.iter().find(|one| one.player == view.owner);
        let mut shown = Lobby {
            title: text(&view.terms.name),
            host: owner.map(|one| text(&one.nickname)),
            ..Lobby::default()
        };
        let has_seat = |one: &LobbyMember| one.slot.and_then(|slot| row_of(&view.teams, slot));
        for (row, seat) in shown.seats.iter_mut().enumerate() {
            seat.selectable = !is_closed && slot_of(&view.teams, row).is_some();
        }
        let mut unseated = Vec::new();
        for one in &view.members {
            let is_me = one.player == me;
            let row = has_seat(one);
            let remove = match (is_me, row) {
                (true, Some(_)) => Some(MenuAction::LeaveSeat),
                (false, _) if is_owner => Some(MenuAction::RemoveMember(one.player.0)),
                _ => None,
            };
            let mark = if one.player == view.owner {
                Some("DotaOSS_Lobbies_IsHost")
            } else {
                one.is_ready.then_some("DotaOSS_Lobbies_IsReady")
            };
            let seat = Seat {
                player: Some(text(&one.nickname)),
                local: is_me,
                mark,
                remove: remove.filter(|_| !is_closed),
                ..Seat::default()
            };
            match row {
                Some(row) => shown.seats[row] = seat,
                None => unseated.push(seat),
            }
        }
        shown.service = Some(ServiceRoom {
            server: text(server),
            settings: LobbySummary {
                mode: place_of(view.terms.mode),
                map: SERVICE_MAP,
                has_password: view.is_locked,
                has_bots: view.terms.has_bots,
                has_cheats: view.terms.has_cheats,
            },
            is_owner,
            can_edit: is_owner && !is_closed,
            unseated,
            button: button(room, me, at),
        });
        Some(shown)
    }

    /// The settings of the own lobby as far as the service tells of them, and whether its password
    /// has to be typed again to stay.
    fn own_settings(&self) -> Option<(LobbySettings, bool)> {
        let view = &self.room.as_ref()?.view;
        let known = self.own_password.as_ref();
        let known = known.filter(|(lobby, _)| *lobby == view.lobby && view.is_locked);
        let settings = LobbySettings {
            name: view.terms.name.clone(),
            password: known.map_or_else(String::new, |(_, word)| word.expose().to_owned()),
            mode: LobbyMode::ALL[place_of(view.terms.mode)],
            has_bots: view.terms.has_bots,
            has_cheats: view.terms.has_cheats,
            ..LobbySettings::default()
        };
        Some((settings, view.is_locked && known.is_none()))
    }

    /// What to ask for so that the own lobby has these terms, or nothing if it has them. Cheats
    /// alone are asked for alone: all terms together would open a lobby whose password only the
    /// service knows.
    fn change_to(&self, settings: &LobbySettings) -> Option<Command> {
        let (now, _) = self.own_settings()?;
        let mut wanted = terms_of(settings);
        wanted.has_cheats &= !self.lacks_cheats(settings.mode);
        let is_same = LobbyTerms {
            has_cheats: now.has_cheats,
            ..wanted.clone()
        } == terms_of(&now);
        match (is_same, wanted.has_cheats == now.has_cheats) {
            (true, true) => None,
            (true, false) => Some(Command::SetCheats(wanted.has_cheats)),
            (false, _) => Some(Command::ChangeLobby(wanted)),
        }
    }
}

/// What the button under the room says, and what it does for this player.
fn button(room: &Room, me: PlayerId, at: Instant) -> LobbyButton {
    let view = &room.view;
    let is_owner = view.owner == me;
    let seated = || view.members.iter().filter(|one| one.slot.is_some());
    let own = seated().find(|one| one.player == me);
    let is_everybody_ready = seated().all(|one| one.is_ready || one.player == view.owner);
    let (label, action) = if room.is_forming {
        ("DotaOSS_Lobbies_AwaitingServer", None)
    } else if view.starts_in.is_some() {
        if is_owner {
            let cancel = MenuAction::LobbyReady(false);
            ("DotaOSS_Lobbies_CancelStart", Some(cancel))
        } else {
            ("DotaOSS_Lobbies_StartingIn", None)
        }
    } else {
        match own {
            None => ("DotaOSS_Lobbies_TakeSeat", None),
            Some(_) if is_owner => {
                if seated().count() < usize::from(view.min_players) {
                    ("DotaOSS_Lobbies_AwaitingPlayers", None)
                } else if !is_everybody_ready {
                    ("DotaOSS_Lobbies_AwaitingReady", None)
                } else {
                    let start = MenuAction::LobbyReady(true);
                    ("Dota_Lobby_Start_Game", Some(start))
                }
            }
            Some(own) => {
                let label = if own.is_ready {
                    "DotaOSS_Lobbies_Unready"
                } else {
                    "DotaOSS_Lobbies_Ready"
                };
                (label, Some(MenuAction::LobbyReady(!own.is_ready)))
            }
        }
    };
    LobbyButton {
        label,
        seconds: room.seconds_left(at).filter(|_| !room.is_forming),
        action,
    }
}

/// Whether the player is logged in on a service that has lobbies.
pub(super) fn has_lobbies(me: Option<&Me>, target: Option<&Target>) -> bool {
    me.is_some() && target.is_some_and(|target| target.kind.features.lobbies)
}

impl MenuStage {
    pub(super) fn has_service_lobbies(&self) -> bool {
        has_lobbies(self.logged_in_me.as_ref(), self.active_target.as_ref())
    }

    fn ask_for_lobby(&mut self, at: Instant, asked: Asked, command: Command) {
        let request = self.desk.ask(at_duration(at), command);
        // The player is told of these where they asked for them.
        self.ladder.internal_requests.insert(request);
        let until = at.after(PATIENCE).unwrap_or(at);
        self.service_lobbies.asked.insert(request, (asked, until));
        self.bump_dashboard_revision();
    }

    fn list_service_lobbies(&mut self, at: Instant) {
        self.service_lobbies.is_list_due = false;
        self.service_lobbies.search_due = None;
        // Only the answer to the last question counts.
        let asked = &mut self.service_lobbies.asked;
        asked.retain(|_, (asked, _)| *asked != Asked::List);
        let search = self.lobbies.search().trim().to_owned();
        self.ask_for_lobby(at, Asked::List, Command::Lobbies { search });
    }

    /// Asks for the list when it is due, and gives up on answers that do not come.
    pub(super) fn step_service_lobbies(&mut self, at: Instant) {
        let asked = &self.service_lobbies.asked;
        let late = asked.iter().find(|(_, (_, until))| at >= *until);
        if let Some(request) = late.map(|(&request, _)| request) {
            self.on_lobby_answered(at, request, &Err(FaultKind::Unreachable.into()));
        }
        let lobbies = &self.service_lobbies;
        let is_due = lobbies.is_list_due || lobbies.search_due.is_some_and(|due| at >= due);
        let is_seen = self.view == DashboardView::Lobbies && !lobbies.is_in_room();
        if is_due && is_seen && self.has_service_lobbies() {
            self.list_service_lobbies(at);
        }
    }

    /// The player types what they look for. The service is asked for it when they pause.
    pub(super) fn on_lobby_search_typed(&mut self, at: Instant, is_entered: bool) {
        if !self.has_service_lobbies() {
            return;
        }
        if is_entered {
            self.list_service_lobbies(at);
        } else {
            self.service_lobbies.search_due = at.after(SEARCH_DEBOUNCE).ok();
        }
    }

    /// Shows only the lobbies of a mode, by its place in [`LOBBY_MODES`], or all of them.
    pub(super) fn filter_lobbies(&mut self, mode: Option<usize>) {
        self.service_lobbies.mode = mode.map(|place| {
            let modes = [Mode::AllPick, Mode::SoloMid];
            modes[place.min(modes.len() - 1)]
        });
        self.bump_dashboard_revision();
    }

    /// Whether the room of the service is on the page of the lobbies, and not one that a server or
    /// this client hosts.
    pub(super) fn shows_service_room(&self, phase: Phase) -> bool {
        phase != Phase::Lobby && self.service_lobbies.is_in_room()
    }

    /// Whether a click is for a lobby of the service, and not for one that this client hosts.
    pub(super) fn is_for_service_lobby(&self, phase: Phase, action: MenuAction) -> bool {
        match action {
            MenuAction::SelectLobby(_)
            | MenuAction::JoinLobby
            | MenuAction::SubmitLobbyPassword
            | MenuAction::HideJoinPassword
            | MenuAction::CloseLobbyPassword
            | MenuAction::LobbyReady(_)
            | MenuAction::RemoveMember(_)
            | MenuAction::LeaveSeat => true,
            MenuAction::RefreshLobbies => self.has_service_lobbies(),
            MenuAction::SubmitLobby => self.lobbies.is_form_online(),
            MenuAction::Leave | MenuAction::Seat(_) | MenuAction::EditLobby => {
                self.shows_service_room(phase)
            }
            _ => false,
        }
    }

    pub(super) fn on_service_lobby_action(
        &mut self,
        at: Instant,
        phase: Phase,
        action: MenuAction,
    ) -> DashboardOutcome {
        self.clear_notice();
        match action {
            MenuAction::RefreshLobbies => self.list_service_lobbies(at),
            MenuAction::SelectLobby(id) => self.service_lobbies.chosen = Some(LobbyId(id)),
            MenuAction::JoinLobby => return self.join_chosen_lobby(at, phase),
            MenuAction::SubmitLobbyPassword => return self.join_with_password(at, phase),
            MenuAction::CloseLobbyPassword => self.service_lobbies.close_prompt(),
            MenuAction::HideJoinPassword => {
                if let Some(prompt) = &mut self.service_lobbies.prompt {
                    prompt.is_hidden ^= true;
                }
            }
            MenuAction::SubmitLobby => return self.submit_service_lobby(at),
            MenuAction::EditLobby => {
                if let Some((settings, is_word_unknown)) = self.service_lobbies.own_settings() {
                    self.lobbies.edit_online(settings, is_word_unknown);
                }
            }
            MenuAction::Leave => self.leave_service_lobby(at),
            MenuAction::Seat(row) => {
                let teams = self
                    .service_lobbies
                    .room
                    .as_ref()
                    .map(|room| &room.view.teams);
                if let Some(slot) = teams.and_then(|teams| slot_of(teams, row.into())) {
                    self.ask_for_lobby(at, Asked::Act, Command::TakeSlot(Some(slot)));
                }
            }
            MenuAction::LeaveSeat => self.ask_for_lobby(at, Asked::Act, Command::TakeSlot(None)),
            MenuAction::LobbyReady(is_ready) => {
                self.ask_for_lobby(at, Asked::Act, Command::SetReady(is_ready));
            }
            MenuAction::RemoveMember(player) => {
                self.ask_for_lobby(at, Asked::Act, Command::Kick(PlayerId(player)));
            }
            _ => {}
        }
        self.bump_dashboard_revision();
        self.pump_coordinator(at)
    }

    fn join_chosen_lobby(&mut self, at: Instant, phase: Phase) -> DashboardOutcome {
        let lobbies = &mut self.service_lobbies;
        let chosen = lobbies
            .shown()
            .find(|row| Some(row.lobby) == lobbies.chosen);
        let Some((lobby, is_locked)) = chosen.map(|row| (row.lobby, row.is_locked)) else {
            return DashboardOutcome::None;
        };
        if is_locked {
            self.ask_for_password(lobby);
            return DashboardOutcome::None;
        }
        self.join_service_lobby(at, phase, lobby, None)
    }

    fn ask_for_password(&mut self, lobby: LobbyId) {
        self.service_lobbies.prompt = Some(Prompt {
            lobby,
            password: Secret::default(),
            is_hidden: true,
            problem: None,
            wants_focus: true,
        });
        self.bump_dashboard_revision();
    }

    /// Joins the lobby whose password was asked for, once there is one.
    pub(super) fn join_with_password(&mut self, at: Instant, phase: Phase) -> DashboardOutcome {
        let lobbies = &mut self.service_lobbies;
        let is_joining = lobbies.waits_to_join();
        let prompt = lobbies.prompt.as_mut();
        let Some(prompt) = prompt.filter(|_| !is_joining) else {
            return DashboardOutcome::None;
        };
        if prompt.password.is_empty() {
            prompt.wants_focus = true;
            return DashboardOutcome::None;
        }
        prompt.problem = None;
        let (lobby, password) = (prompt.lobby, prompt.password.clone());
        self.join_service_lobby(at, phase, lobby, Some(password))
    }

    /// Whoever goes into a lobby neither waits in a queue any longer nor for another server.
    fn join_service_lobby(
        &mut self,
        at: Instant,
        phase: Phase,
        lobby: LobbyId,
        password: Option<Secret>,
    ) -> DashboardOutcome {
        let outcome = self.stop_searching(at);
        if !matches!(outcome, DashboardOutcome::None) {
            return outcome;
        }
        let command = Command::JoinLobby { lobby, password };
        self.ask_for_lobby(at, Asked::Join(lobby), command);
        let outcome = self.pump_coordinator(at);
        if matches!(outcome, DashboardOutcome::None) && phase == Phase::Connecting {
            self.push_command(HostCommand::Disconnect);
            return DashboardOutcome::ResetOffline;
        }
        outcome
    }

    /// Hands on what the dialog holds, which stays up until the service has taken it.
    fn submit_service_lobby(&mut self, at: Instant) -> DashboardOutcome {
        if self.service_lobbies.waits_for_terms() {
            return DashboardOutcome::None;
        }
        let Some((settings, is_edit)) = self.lobbies.online_form() else {
            return DashboardOutcome::None;
        };
        let command = if is_edit {
            self.service_lobbies.change_to(settings)
        } else {
            Some(Command::CreateLobby(terms_of(settings)))
        };
        let asked = match command {
            Some(Command::CreateLobby(_)) => Asked::Create,
            Some(Command::SetCheats(_)) => Asked::Cheats,
            _ => Asked::Terms,
        };
        if asked != Asked::Cheats {
            let sent = Secret::new(settings.password.clone());
            self.service_lobbies.sent_password = Some(sent);
        }
        self.lobbies.set_problem(None);
        match command {
            Some(command) => self.ask_for_lobby(at, asked, command),
            None => self.lobbies.close_form(),
        }
        self.bump_dashboard_revision();
        self.pump_coordinator(at)
    }

    fn leave_service_lobby(&mut self, at: Instant) {
        let room = self.service_lobbies.room.as_ref();
        if room.is_some_and(|room| room.is_forming) {
            // The service has no lobby any more to leave.
            self.close_service_room();
        } else {
            self.ask_for_lobby(at, Asked::Leave, Command::LeaveLobby);
        }
    }

    /// Goes back to the list, which has changed since it was seen.
    fn close_service_room(&mut self) {
        let lobbies = &mut self.service_lobbies;
        lobbies.room = None;
        lobbies.own_password = None;
        lobbies.is_list_due = true;
        self.lobbies.close_form();
        self.bump_dashboard_revision();
    }

    /// Takes over what the service tells of the lobby that the player is in.
    pub(super) fn on_service_lobby(&mut self, at: Instant, view: ServiceLobby) {
        let lobbies = &mut self.service_lobbies;
        let known = lobbies.room.as_ref().map(|room| room.view.lobby);
        let is_new = known != Some(view.lobby);
        if is_new {
            lobbies.own_password = None;
            lobbies.prompt = None;
        }
        let is_locked = view.is_locked;
        lobbies.room = Some(Room {
            view,
            told_at: at,
            is_forming: false,
        });
        if !is_locked {
            // Whoever locks it again may do so from elsewhere, with another one.
            lobbies.own_password = None;
        } else if is_new && lobbies.waits_for(|asked| asked == Asked::Create) {
            lobbies.keep_sent_password();
        }
        if is_new {
            self.lobbies.close_form();
            self.direct_address = None;
            self.clear_notice();
            if !self.in_network_match {
                self.set_dashboard_view(DashboardView::Lobbies);
            }
        }
        self.bump_dashboard_revision();
    }

    pub(super) fn on_lobby_left(&mut self, at: Instant, lobby: LobbyId, why: LobbyEnd) {
        let lobbies = &mut self.service_lobbies;
        let is_leaving = lobbies.waits_for(|asked| asked == Asked::Leave);
        let Some(room) = &mut lobbies.room else {
            return;
        };
        if room.view.lobby != lobby {
            return;
        }
        // The match goes on without whoever has no seat, and all they are told is that the lobby
        // closes, a little sooner or later than the countdown ends here.
        let me = self.logged_in_me.as_ref().map(|me| me.player);
        let own = room.view.members.iter().find(|one| Some(one.player) == me);
        let is_left_behind = own.is_some_and(|own| own.slot.is_none())
            && room.seconds_left(at).is_some_and(|seconds| seconds <= 1);
        if why == LobbyEnd::Started {
            room.is_forming = true;
            self.lobbies.close_form();
            self.bump_dashboard_revision();
            return;
        }
        self.close_service_room();
        // A lobby closes when its owner leaves, who knows that.
        match why {
            LobbyEnd::Kicked => self.set_notice_of("DotaOSS_Lobbies_Kicked"),
            LobbyEnd::Closed if is_left_behind => {
                self.set_notice_of("DotaOSS_Lobbies_StartedWithout")
            }
            LobbyEnd::Closed if !is_leaving => self.set_notice_of("DotaOSS_Lobbies_Closed"),
            _ => {}
        }
    }

    /// Handles the answer to something that was asked about lobbies. Late ones find nothing.
    pub(super) fn on_lobby_answered(
        &mut self,
        at: Instant,
        request: RequestId,
        result: &Result<Answer, Fault>,
    ) {
        let Some((asked, _)) = self.service_lobbies.asked.remove(&request) else {
            return;
        };
        self.bump_dashboard_revision();
        match result {
            Ok(Answer::Lobbies(rows)) if asked == Asked::List => {
                self.service_lobbies.listed.clone_from(rows);
            }
            Ok(_) => {
                if asked == Asked::Terms {
                    self.service_lobbies.keep_sent_password();
                }
                if matches!(asked, Asked::Terms | Asked::Cheats) {
                    self.lobbies.close_form();
                }
            }
            Err(fault) => {
                if asked == Asked::Terms {
                    self.on_terms_refused(fault.kind);
                }
                self.on_lobby_refused(at, asked, fault.kind);
            }
        }
    }

    /// The password may hold though the terms were refused, as the cheats come after it.
    fn on_terms_refused(&mut self, kind: FaultKind) {
        let lobbies = &mut self.service_lobbies;
        match kind {
            FaultKind::NoCheats => lobbies.keep_sent_password(),
            // Nobody knows which of the two holds, so the player is asked before the next change.
            FaultKind::Unreachable
            | FaultKind::Busy
            | FaultKind::Throttled
            | FaultKind::ServiceFault => lobbies.own_password = None,
            _ => {}
        }
    }

    /// Tells the player where they asked why it was not done.
    fn on_lobby_refused(&mut self, at: Instant, asked: Asked, kind: FaultKind) {
        let problem = fault_notice_token(kind);
        match asked {
            Asked::Create | Asked::Terms | Asked::Cheats if self.lobbies.is_form_online() => {
                self.lobbies.set_problem(Some(problem));
            }
            Asked::Join(lobby) => {
                self.service_lobbies.search_due = Some(at);
                let is_word_wrong = kind == FaultKind::BadLobbyPassword;
                match &mut self.service_lobbies.prompt {
                    Some(prompt) => {
                        prompt.problem = Some(problem);
                        if is_word_wrong {
                            prompt.password = Secret::default();
                            prompt.wants_focus = true;
                        }
                    }
                    // It got its password after the list was made.
                    None if is_word_wrong => self.ask_for_password(lobby),
                    None => self.set_notice_of(problem),
                }
            }
            // Any other refusal leaves the player in the lobby, who can try again.
            Asked::Leave if matches!(kind, FaultKind::Unreachable | FaultKind::NoSuchLobby) => {
                self.close_service_room();
                self.set_notice_of(problem);
            }
            _ => self.set_notice_of(problem),
        }
    }

    /// The connection or the account is gone, and with it the place in the lobby.
    pub(super) fn lose_service_lobbies(&mut self, why: Option<&'static str>) {
        self.lobbies.on_service_lost(why);
        if self.service_lobbies.forget()
            && let Some(why) = why
        {
            self.set_notice_of(why);
        }
        self.bump_dashboard_revision();
    }
}
