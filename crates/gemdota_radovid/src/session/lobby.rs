//! The custom lobby that the player is in, and what is asked about lobbies.
use super::{PendingOp, RadovidSession};
use crate::translate::{RulesetCatalog, translate_lobby_row, translate_lobby_view};
use gemdota_coordinator::{
    Answer, Command, Event, Fault, FaultKind, LobbyEnd, LobbyId, LobbyTerms, RequestId, Secret,
};
use radovid_proto::{
    AccountId, Activities, Audience, ClientMsg, Error as WireError, LOBBY_NO_SLOT,
    LobbyId as WireLobbyId, LobbyState as WireLobbyState, MAX_LOBBY_NAME_LEN, Reply, RulesetId,
    Secret as WireSecret, valid_display_fragment, valid_lobby_name, valid_lobby_password,
};
use std::time::Duration;

/// What was asked about lobbies, which says what the answer means.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum LobbyOp {
    List,
    /// A lobby opens without cheats, which are turned on after it if they are wanted.
    Create {
        wants_cheats: bool,
    },
    Join,
    /// New terms leave the cheats as they were, so these follow them.
    Configure {
        wants_cheats: bool,
    },
    SetCheats {
        on: bool,
    },
    TakeSlot,
    SetReady,
    Kick,
    Leave,
}

impl LobbyOp {
    /// Whether it is about the lobby that the player is in.
    const fn is_of_own_lobby(self) -> bool {
        !matches!(self, Self::List | Self::Create { .. } | Self::Join)
    }
}

const fn lobby_id(lobby: WireLobbyId) -> LobbyId {
    LobbyId(lobby.0 as u64)
}

fn wire_lobby(lobby: LobbyId) -> Result<WireLobbyId, Fault> {
    let raw = u32::try_from(lobby.0).map_err(|_| Fault::new(FaultKind::NoSuchLobby))?;
    Ok(WireLobbyId(raw))
}

const fn audience_of(has_bots: bool) -> Audience {
    if has_bots {
        Audience::Everyone
    } else {
        Audience::HumansOnly
    }
}

/// A password as it is sent, if the service can take it. It hangs up on one that is far too long.
fn wire_password(password: Option<&Secret>) -> Result<Option<WireSecret>, Fault> {
    if password.is_some_and(|password| !valid_lobby_password(password.expose())) {
        return Err(Fault::new(FaultKind::BadLobbyPassword));
    }
    Ok(password.map(|password| WireSecret(password.expose().to_owned())))
}

/// The rules and the password of a lobby, if the service will take them.
fn wire_terms(
    catalog: &RulesetCatalog,
    terms: &LobbyTerms,
) -> Result<(RulesetId, Option<WireSecret>), Fault> {
    let password = wire_password(terms.password.as_ref())?;
    let ruleset = catalog.lobby_ruleset(terms.mode).cloned();
    let ruleset = ruleset.ok_or_else(|| Fault::new(FaultKind::NoSuchQueue))?;
    Ok((ruleset, password))
}

impl RadovidSession {
    /// Asks the service what a command about lobbies wants, or answers why it cannot be asked.
    pub(super) fn dispatch_lobby_command(&mut self, request: RequestId, command: Command) {
        let sent = self
            .lobby_message(command)
            .and_then(|(msg, op)| self.send_wire(msg, PendingOp::Lobby { request, op }));
        if let Err(fault) = sent {
            self.answer_err(request, fault);
        }
    }

    fn own_lobby(&self) -> Result<WireLobbyId, Fault> {
        let lobby = self.lobby.as_ref().map(|view| view.lobby);
        wire_lobby(lobby.ok_or_else(|| Fault::new(FaultKind::NoSuchLobby))?)
    }

    fn lobby_message(&self, command: Command) -> Result<(ClientMsg, LobbyOp), Fault> {
        Ok(match command {
            Command::Lobbies { search } if search.is_empty() => {
                (ClientMsg::LobbyList, LobbyOp::List)
            }
            Command::Lobbies { search: query } => {
                let is_short = query.chars().count() <= MAX_LOBBY_NAME_LEN;
                if !is_short || !valid_display_fragment(&query) {
                    return Err(Fault::new(FaultKind::BadLobbyName));
                }
                (ClientMsg::LobbySearch { query }, LobbyOp::List)
            }
            Command::CreateLobby(terms) => {
                if !valid_lobby_name(&terms.name) {
                    return Err(Fault::new(FaultKind::BadLobbyName));
                }
                let (ruleset, password) = wire_terms(&self.catalog, &terms)?;
                let msg = ClientMsg::LobbyCreate {
                    ruleset,
                    name: terms.name,
                    audience: audience_of(terms.has_bots),
                    password,
                };
                let wants_cheats = terms.has_cheats;
                (msg, LobbyOp::Create { wants_cheats })
            }
            Command::JoinLobby { lobby, password } => {
                let msg = ClientMsg::LobbyJoin {
                    lobby: wire_lobby(lobby)?,
                    password: wire_password(password.as_ref())?,
                };
                (msg, LobbyOp::Join)
            }
            command => self.own_lobby_message(self.own_lobby()?, command)?,
        })
    }

    fn own_lobby_message(
        &self,
        lobby: WireLobbyId,
        command: Command,
    ) -> Result<(ClientMsg, LobbyOp), Fault> {
        Ok(match command {
            Command::ChangeLobby(terms) => {
                let (ruleset, password) = wire_terms(&self.catalog, &terms)?;
                let msg = ClientMsg::LobbyConfigure {
                    lobby,
                    ruleset,
                    audience: audience_of(terms.has_bots),
                    password,
                };
                let wants_cheats = terms.has_cheats;
                (msg, LobbyOp::Configure { wants_cheats })
            }
            Command::SetCheats(on) => (
                ClientMsg::LobbyCheats { lobby, on },
                LobbyOp::SetCheats { on },
            ),
            Command::TakeSlot(slot) => {
                let msg = ClientMsg::LobbySlot {
                    lobby,
                    account: None,
                    slot: slot.unwrap_or(LOBBY_NO_SLOT),
                };
                (msg, LobbyOp::TakeSlot)
            }
            Command::SetReady(ready) => (ClientMsg::LobbyReady { lobby, ready }, LobbyOp::SetReady),
            Command::Kick(player) => {
                let account = AccountId(player.0);
                (ClientMsg::LobbyKick { lobby, account }, LobbyOp::Kick)
            }
            Command::LeaveLobby => (ClientMsg::LobbyLeave { lobby }, LobbyOp::Leave),
            _ => return Err(Fault::new(FaultKind::NotOffered)),
        })
    }

    pub(super) fn handle_lobby_reply(
        &mut self,
        request: RequestId,
        op: LobbyOp,
        reply: Reply,
    ) -> Result<(), Fault> {
        match (op, reply) {
            (LobbyOp::List, Reply::Lobbies { list }) => {
                let rows = list.iter();
                let rows = rows.filter_map(|row| translate_lobby_row(row, &self.catalog));
                let rows = rows.collect();
                self.answer_ok(request, Answer::Lobbies(rows));
            }
            (LobbyOp::Join, Reply::Lobby { state }) => {
                self.enter_lobby(&state);
                self.answer_ok(request, Answer::Done);
            }
            (LobbyOp::Create { wants_cheats }, Reply::Lobby { state }) => {
                self.enter_lobby(&state);
                if wants_cheats {
                    self.dispatch_lobby_command(request, Command::SetCheats(true));
                } else {
                    self.answer_ok(request, Answer::Done);
                }
            }
            (LobbyOp::Configure { wants_cheats }, Reply::Done) => {
                let had_cheats = self
                    .lobby
                    .as_ref()
                    .is_some_and(|view| view.terms.has_cheats);
                if wants_cheats || had_cheats {
                    self.dispatch_lobby_command(request, Command::SetCheats(wants_cheats));
                } else {
                    self.answer_ok(request, Answer::Done);
                }
            }
            (LobbyOp::Leave, Reply::Done) => {
                self.lose_lobby(LobbyEnd::Left);
                self.answer_ok(request, Answer::Done);
            }
            (
                LobbyOp::SetCheats { .. } | LobbyOp::TakeSlot | LobbyOp::SetReady | LobbyOp::Kick,
                Reply::Done,
            ) => self.answer_ok(request, Answer::Done),
            _ => return Err(Fault::new(FaultKind::ServiceFault)),
        }
        Ok(())
    }

    pub(super) fn handle_lobby_refusal(
        &mut self,
        request: RequestId,
        op: LobbyOp,
        error: &WireError,
        fault: Fault,
    ) {
        if op.is_of_own_lobby() && fault.kind == FaultKind::NoSuchLobby {
            self.lose_lobby(LobbyEnd::Closed);
        }
        let is_so_already = match op {
            LobbyOp::SetCheats { on } => !on && fault.kind == FaultKind::NoCheats,
            LobbyOp::Kick => *error == WireError::NoSuchMember,
            LobbyOp::Leave => fault.kind == FaultKind::NoSuchLobby,
            _ => false,
        };
        if is_so_already {
            self.answer_ok(request, Answer::Done);
        } else {
            self.answer_err(request, fault);
        }
    }

    /// Asks for the lobby that the account is still in. Whoever is in a lobby and joins it again
    /// is told of it, and needs no password.
    pub(super) fn recover_lobby(&mut self, activities: &Activities) {
        let Some(&lobby) = activities.lobbies.last() else {
            return;
        };
        let msg = ClientMsg::LobbyJoin {
            lobby,
            password: None,
        };
        drop(self.send_wire(msg, PendingOp::RecoverLobby));
    }

    pub(super) fn enter_lobby(&mut self, state: &WireLobbyState) {
        let view = translate_lobby_view(state, &self.catalog);
        self.lobby = Some(view.clone());
        self.events.push_back(Event::Lobby(view));
    }

    /// Takes news of the own lobby. An account can be in others through other connections, and
    /// what is told of those is not for this one.
    pub(super) fn on_lobby_state(&mut self, state: &WireLobbyState) {
        let me = self.me.as_ref().map(|me| AccountId(me.player.0));
        let is_member = state
            .members
            .iter()
            .any(|member| Some(member.account) == me);
        let is_own = self.is_own_lobby(state.id) || self.lobby.is_none();
        if is_member && is_own {
            self.enter_lobby(state);
        }
    }

    pub(super) fn on_lobby_starting(&mut self, lobby: WireLobbyId, in_ms: u32) {
        if self.is_own_lobby(lobby)
            && let Some(view) = &mut self.lobby
        {
            view.starts_in = Some(Duration::from_millis(u64::from(in_ms)));
            self.events.push_back(Event::Lobby(view.clone()));
        }
    }

    pub(super) fn on_lobby_ended(&mut self, lobby: WireLobbyId, why: LobbyEnd) {
        if self.is_own_lobby(lobby) {
            self.lose_lobby(why);
        }
    }

    /// The match that comes is that of the lobby if its countdown was running.
    pub(super) fn on_match_formed(&mut self) {
        if self
            .lobby
            .as_ref()
            .is_some_and(|view| view.starts_in.is_some())
        {
            self.lose_lobby(LobbyEnd::Started);
        }
    }

    fn is_own_lobby(&self, lobby: WireLobbyId) -> bool {
        let own = self.lobby.as_ref().map(|view| view.lobby);
        own == Some(lobby_id(lobby))
    }

    fn lose_lobby(&mut self, why: LobbyEnd) {
        if let Some(view) = self.lobby.take() {
            self.events.push_back(Event::LobbyLeft(view.lobby, why));
        }
    }
}
