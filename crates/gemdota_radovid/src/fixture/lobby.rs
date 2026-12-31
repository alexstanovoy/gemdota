//! The custom lobbies of [`TestCoordinator`], under the rules of the protocol.
use super::{ConnId, ServerAction, TestCoordinator};
use radovid_proto::{
    AccountId, Audience, ClientMsg, Error as WireError, Event as WireEvent, LOBBY_COUNTDOWN_MS,
    LOBBY_NO_SLOT, LobbyId, LobbyMember, LobbyState, LobbySummary, MAX_LOBBY_LIST,
    MAX_LOBBY_MEMBERS, Reply, RulesetId, RulesetInfo, Secret, ServerMsg, valid_lobby_name,
    valid_lobby_password,
};

type Actions = Vec<(ConnId, ServerAction)>;

#[derive(Clone, Copy, Debug)]
struct Member {
    account: AccountId,
    slot: u8,
    is_ready: bool,
}

#[derive(Clone, Debug)]
pub(super) struct Lobby {
    id: LobbyId,
    name: String,
    ruleset: RulesetId,
    owner: AccountId,
    audience: Audience,
    password: Option<Secret>,
    members: Vec<Member>,
    has_cheats: bool,
    /// When its match forms, once its countdown runs.
    starts_at_ms: Option<u64>,
}

impl Lobby {
    fn holds(&self, account: AccountId) -> bool {
        self.members.iter().any(|member| member.account == account)
    }

    fn seated(&self) -> impl Iterator<Item = &Member> {
        let members = self.members.iter();
        members.filter(|member| member.slot != LOBBY_NO_SLOT)
    }

    fn has_room(&self) -> bool {
        self.members.len() < MAX_LOBBY_MEMBERS
    }

    fn unready(&mut self) {
        for member in &mut self.members {
            member.is_ready = false;
        }
    }
}

impl TestCoordinator {
    /// Tells whether the unrated rulesets have cheats for a lobby to turn on. They do at first.
    pub fn set_lobby_cheats(&mut self, are_offered: bool) {
        self.has_lobby_cheats = are_offered;
    }

    /// Offers these rulesets to whoever connects from now on.
    pub fn set_rulesets(&mut self, rulesets: Vec<RulesetInfo>) {
        self.rulesets = rulesets;
    }

    /// The ruleset of a lobby, by its name.
    #[must_use]
    pub fn lobby_ruleset(&self, name: &str) -> Option<&RulesetId> {
        let lobby = self.lobbies.values().find(|lobby| lobby.name == name);
        lobby.map(|lobby| &lobby.ruleset)
    }

    /// Gives all lobbies teams of these sizes.
    pub fn set_lobby_teams(&mut self, teams: Vec<u8>) {
        self.lobby_teams = teams;
    }

    /// Logs an account in on a connection that nobody reads, like another device of the player. It
    /// keeps the player in their lobbies while the other connections drop.
    pub fn connect_elsewhere(&mut self, login: &str) -> Option<ConnId> {
        let account = self.account_id_by_login(login)?;
        let conn = self.connect();
        if let Some(state) = self.conns.get_mut(&conn) {
            state.greeted = true;
            state.account = Some(account);
        }
        Some(conn)
    }

    /// The team of a slot, counted through [`Self::lobby_teams`].
    fn team_of(&self, slot: u8) -> Option<u8> {
        let mut first = 0;
        for (team, &seats) in (0..).zip(&self.lobby_teams) {
            if slot < first + seats {
                return Some(team);
            }
            first += seats;
        }
        None
    }

    /// The seat of a newcomer: the lowest free one of the team that has the fewest players.
    fn free_slot(&self, lobby: &Lobby) -> Option<u8> {
        let slots = self.lobby_teams.iter().sum::<u8>();
        let is_free = |slot: &u8| lobby.members.iter().all(|member| member.slot != *slot);
        let seated = |team: Option<u8>| {
            let team_mates = lobby.seated().filter(|m| self.team_of(m.slot) == team);
            team_mates.count()
        };
        let free = (0..slots).filter(is_free);
        free.min_by_key(|&slot| (seated(self.team_of(slot)), slot))
    }

    fn lobby_state(&self, lobby: &Lobby) -> LobbyState {
        let left = lobby.starts_at_ms;
        let left = left.map(|at| at.saturating_sub(self.now_ms) as u32);
        let member = |member: &Member| {
            let record = self.accounts_by_id.get(&member.account)?;
            Some(LobbyMember {
                account: record.id,
                nickname: record.nickname.clone(),
                kind: record.kind,
                rating: None,
                slot: member.slot,
                team: self.team_of(member.slot).unwrap_or(LOBBY_NO_SLOT),
                ready: member.is_ready,
                version: None,
            })
        };
        LobbyState {
            id: lobby.id,
            name: lobby.name.clone(),
            ruleset: lobby.ruleset.clone(),
            owner: lobby.owner,
            audience: lobby.audience,
            rated: false,
            locked: lobby.password.is_some(),
            members: lobby.members.iter().filter_map(member).collect(),
            starting_in_ms: left,
            teams: self.lobby_teams.clone(),
            cheats: self.has_lobby_cheats.then_some(lobby.has_cheats),
        }
    }

    fn list_lobbies(&self, query: &str) -> Reply {
        let query = query.to_lowercase();
        let summary = |lobby: &Lobby| {
            let owner = self.accounts_by_id.get(&lobby.owner)?;
            let is_found = [&lobby.name, &owner.nickname]
                .iter()
                .any(|text| text.to_lowercase().contains(&query));
            let is_free = lobby.has_room() && self.free_slot(lobby).is_some();
            let is_open = lobby.starts_at_ms.is_none() && is_free;
            (is_found && is_open).then(|| LobbySummary {
                id: lobby.id,
                name: lobby.name.clone(),
                ruleset: lobby.ruleset.clone(),
                owner: lobby.owner,
                owner_nickname: owner.nickname.clone(),
                audience: lobby.audience,
                locked: lobby.password.is_some(),
                members: lobby.members.len() as u8,
                seats: self.lobby_teams.iter().sum(),
                version: None,
            })
        };
        let newest_first = self.lobbies.values().rev();
        let list = newest_first.filter_map(summary);
        Reply::Lobbies {
            list: list.take(MAX_LOBBY_LIST).collect(),
        }
    }

    /// Answers a request, and then tells everybody what came of it: a connection writes its answer
    /// before the news.
    pub(super) fn handle_lobby_msg(
        &mut self,
        conn: ConnId,
        seq: u32,
        account: AccountId,
        msg: ClientMsg,
        out: &mut Actions,
    ) {
        let mut news = Actions::new();
        match self.answer_lobby_msg(account, msg, &mut news) {
            Ok(reply) => self.push_reply(out, conn, seq, reply),
            Err(error) => self.push_refused(out, conn, seq, error),
        }
        out.append(&mut news);
    }

    fn answer_lobby_msg(
        &mut self,
        me: AccountId,
        msg: ClientMsg,
        out: &mut Actions,
    ) -> Result<Reply, WireError> {
        match msg {
            ClientMsg::LobbyList => Ok(self.list_lobbies("")),
            ClientMsg::LobbySearch { query } => Ok(self.list_lobbies(&query)),
            ClientMsg::LobbyCreate {
                ruleset,
                name,
                audience,
                password,
            } => self.create_lobby(me, name, ruleset, audience, password),
            ClientMsg::LobbyJoin { lobby, password } => {
                self.join_lobby(me, lobby, password.as_ref(), out)
            }
            ClientMsg::LobbyReady { lobby, ready } => self.ready_in_lobby(me, lobby, ready, out),
            ClientMsg::LobbySlot { lobby, slot, .. } => self.take_slot(me, lobby, slot, out),
            ClientMsg::LobbyLeave { lobby } => {
                self.change_lobby(me, lobby, false)?;
                self.leave_lobby(me, lobby, out);
                Ok(Reply::Done)
            }
            ClientMsg::LobbyKick { lobby, account } => {
                let room = self.change_lobby(me, lobby, true)?;
                if account == me || !room.holds(account) {
                    return Err(WireError::NoSuchMember);
                }
                room.members.retain(|member| member.account != account);
                self.notify(account, &WireEvent::LobbyKicked { lobby }, out);
                self.broadcast(lobby, None, out);
                Ok(Reply::Done)
            }
            ClientMsg::LobbyCheats { lobby, on } => {
                let are_offered = self.has_lobby_cheats;
                let room = self.change_lobby(me, lobby, true)?;
                if !are_offered {
                    return Err(WireError::NoCheats);
                }
                room.has_cheats = on;
                room.unready();
                self.broadcast(lobby, None, out);
                Ok(Reply::Done)
            }
            ClientMsg::LobbyConfigure {
                lobby,
                ruleset,
                audience,
                password,
            } => {
                check_password(password.as_ref())?;
                self.check_lobby_ruleset(&ruleset)?;
                let are_offered = self.has_lobby_cheats;
                let room = self.change_lobby(me, lobby, true)?;
                room.ruleset = ruleset;
                room.audience = audience;
                room.password = password;
                room.has_cheats &= are_offered;
                room.unready();
                self.broadcast(lobby, None, out);
                Ok(Reply::Done)
            }
            _ => Err(WireError::Forbidden),
        }
    }

    fn check_lobby_ruleset(&self, ruleset: &RulesetId) -> Result<(), WireError> {
        let is_known = self.rulesets.iter().any(|known| known.id == *ruleset);
        is_known.then_some(()).ok_or(WireError::UnknownRuleset)
    }

    /// The lobby of a member who wants to change something of it, before its countdown runs.
    fn change_lobby(
        &mut self,
        me: AccountId,
        lobby: LobbyId,
        is_for_owner: bool,
    ) -> Result<&mut Lobby, WireError> {
        let room = self.lobbies.get_mut(&lobby);
        let room = room.ok_or(WireError::UnknownLobby)?;
        if !room.holds(me) {
            return Err(WireError::NotInLobby { lobby });
        }
        if is_for_owner && room.owner != me {
            return Err(WireError::NotLobbyOwner);
        }
        if room.starts_at_ms.is_some() {
            return Err(WireError::Starting);
        }
        Ok(room)
    }

    fn create_lobby(
        &mut self,
        me: AccountId,
        name: String,
        ruleset: RulesetId,
        audience: Audience,
        password: Option<Secret>,
    ) -> Result<Reply, WireError> {
        if !valid_lobby_name(&name) {
            return Err(WireError::BadLobbyName);
        }
        check_password(password.as_ref())?;
        self.check_lobby_ruleset(&ruleset)?;
        let mut names = self.lobbies.values().map(|lobby| &lobby.name);
        if names.any(|taken| taken.eq_ignore_ascii_case(&name)) {
            return Err(WireError::LobbyNameTaken);
        }
        let id = LobbyId(self.next_lobby);
        self.next_lobby += 1;
        let lobby = Lobby {
            id,
            name,
            ruleset,
            owner: me,
            audience,
            password,
            members: vec![Member {
                account: me,
                slot: 0,
                is_ready: false,
            }],
            has_cheats: false,
            starts_at_ms: None,
        };
        let state = self.lobby_state(&lobby);
        self.lobbies.insert(id, lobby);
        Ok(Reply::Lobby { state })
    }

    fn join_lobby(
        &mut self,
        me: AccountId,
        lobby: LobbyId,
        password: Option<&Secret>,
        out: &mut Actions,
    ) -> Result<Reply, WireError> {
        let room = self.lobbies.get(&lobby).ok_or(WireError::UnknownLobby)?;
        if !room.holds(me) {
            if room.starts_at_ms.is_some() {
                return Err(WireError::Starting);
            }
            let slot = self.free_slot(room).ok_or(WireError::LobbyFull)?;
            if !room.has_room() {
                return Err(WireError::LobbyFull);
            }
            match (password, &room.password) {
                (_, None) => {}
                (None, Some(_)) => return Err(WireError::LobbyPasswordRequired),
                (Some(given), Some(set)) if given.0 == set.0 => {}
                (Some(_), Some(_)) => return Err(WireError::BadLobbyPassword),
            }
            if let Some(room) = self.lobbies.get_mut(&lobby) {
                room.members.push(Member {
                    account: me,
                    slot,
                    is_ready: false,
                });
            }
            self.broadcast(lobby, Some(me), out);
        }
        let room = self.lobbies.get(&lobby).ok_or(WireError::UnknownLobby)?;
        Ok(Reply::Lobby {
            state: self.lobby_state(room),
        })
    }

    fn take_slot(
        &mut self,
        me: AccountId,
        lobby: LobbyId,
        slot: u8,
        out: &mut Actions,
    ) -> Result<Reply, WireError> {
        let is_seat = self.team_of(slot).is_some();
        let room = self.change_lobby(me, lobby, false)?;
        if slot != LOBBY_NO_SLOT {
            if !is_seat {
                return Err(WireError::NoSuchSlot);
            }
            if room.seated().any(|m| m.slot == slot && m.account != me) {
                return Err(WireError::SlotTaken);
            }
        }
        if let Some(member) = room.members.iter_mut().find(|m| m.account == me) {
            member.slot = slot;
            member.is_ready = false;
        }
        self.broadcast(lobby, None, out);
        Ok(Reply::Done)
    }

    fn ready_in_lobby(
        &mut self,
        me: AccountId,
        lobby: LobbyId,
        is_ready: bool,
        out: &mut Actions,
    ) -> Result<Reply, WireError> {
        let now = self.now_ms;
        let needed = |coordinator: &Self, ruleset: &RulesetId| {
            let mut known = coordinator.rulesets.iter();
            let rules = known.find(|rules| rules.id == *ruleset);
            rules.map_or(usize::MAX, |rules| usize::from(rules.lobby_min_players))
        };
        let room = self.lobbies.get(&lobby).ok_or(WireError::UnknownLobby)?;
        let needed = needed(self, &room.ruleset);
        let is_cancel = room.owner == me && room.starts_at_ms.is_some() && !is_ready;
        if !is_cancel {
            self.change_lobby(me, lobby, false)?;
        }
        let room = self.lobbies.get_mut(&lobby);
        let room = room.ok_or(WireError::UnknownLobby)?;
        let starts = room.owner == me && is_ready;
        if starts {
            let has_seat = room.seated().any(|member| member.account == me);
            if !has_seat || room.seated().count() < needed {
                return Err(WireError::LobbyNotFull);
            }
            if room.seated().any(|m| m.account != me && !m.is_ready) {
                return Err(WireError::NotAllReady);
            }
        }
        if let Some(member) = room.members.iter_mut().find(|m| m.account == me) {
            member.is_ready = is_ready;
        }
        if is_cancel {
            room.starts_at_ms = None;
        }
        if starts {
            room.starts_at_ms = Some(now + u64::from(LOBBY_COUNTDOWN_MS));
            let in_ms = LOBBY_COUNTDOWN_MS;
            for member in room.members.clone() {
                let event = WireEvent::LobbyStarting { lobby, in_ms };
                self.notify(member.account, &event, out);
            }
        }
        self.broadcast(lobby, None, out);
        Ok(Reply::Done)
    }

    /// Takes a player out of a lobby, which closes when its owner goes.
    fn leave_lobby(&mut self, me: AccountId, lobby: LobbyId, out: &mut Actions) {
        let Some(room) = self.lobbies.get_mut(&lobby) else {
            return;
        };
        if room.owner == me {
            let members = std::mem::take(&mut room.members);
            self.lobbies.remove(&lobby);
            for member in members {
                self.notify(member.account, &WireEvent::LobbyClosed { lobby }, out);
            }
            return;
        }
        room.members.retain(|member| member.account != me);
        if room.starts_at_ms.take().is_some() {
            room.unready();
        }
        self.broadcast(lobby, None, out);
    }

    /// Whoever has no connection left is in no lobby either.
    pub(super) fn leave_all_lobbies(&mut self, account: AccountId, out: &mut Actions) {
        let rooms = self.lobbies.values().filter(|room| room.holds(account));
        for lobby in rooms.map(|room| room.id).collect::<Vec<_>>() {
            self.leave_lobby(account, lobby, out);
        }
    }

    pub(super) fn lobbies_of(&self, account: AccountId) -> Vec<LobbyId> {
        let rooms = self.lobbies.values().filter(|room| room.holds(account));
        rooms.map(|room| room.id).collect()
    }

    /// Forms the matches of the lobbies whose countdown is over. Whoever has no seat stays behind.
    pub(super) fn start_due_lobbies(&mut self, out: &mut Actions) {
        let is_due = |room: &&Lobby| room.starts_at_ms.is_some_and(|at| at <= self.now_ms);
        let due: Vec<_> = self
            .lobbies
            .values()
            .filter(is_due)
            .map(|room| room.id)
            .collect();
        for lobby in due {
            let Some(mut room) = self.lobbies.remove(&lobby) else {
                continue;
            };
            room.members.sort_by_key(|member| member.slot);
            let mut seats = Vec::new();
            for member in &room.members {
                match self.team_of(member.slot) {
                    Some(team) => seats.push((member.account, team)),
                    None => self.notify(member.account, &WireEvent::LobbyClosed { lobby }, out),
                }
            }
            self.launch_match(&room.ruleset, &seats, out);
        }
    }

    fn broadcast(&self, lobby: LobbyId, except: Option<AccountId>, out: &mut Actions) {
        let Some(room) = self.lobbies.get(&lobby) else {
            return;
        };
        let state = self.lobby_state(room);
        let members = room.members.iter().map(|member| member.account);
        for account in members.filter(|&account| Some(account) != except) {
            let state = state.clone();
            self.notify(account, &WireEvent::LobbyState { state }, out);
        }
    }

    /// Tells a player something on every connection that they have.
    pub(super) fn notify(&self, account: AccountId, event: &WireEvent, out: &mut Actions) {
        for (&conn, state) in &self.conns {
            if state.account == Some(account) {
                self.push_msg(out, conn, &ServerMsg::Event(event.clone()));
            }
        }
    }
}

fn check_password(password: Option<&Secret>) -> Result<(), WireError> {
    let is_bad = password.is_some_and(|password| !valid_lobby_password(&password.0));
    (!is_bad).then_some(()).ok_or(WireError::BadLobbyPassword)
}
