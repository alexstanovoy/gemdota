//! Deterministic protocol-v27 [`Coordinator`] state machine.

use crate::{
    error::map_error,
    translate::{
        RulesetCatalog, decode_session_token, encode_session_token, sanitize_display_text,
        translate_avatars, translate_handoff, translate_leaderboard, translate_lobby_row,
        translate_lobby_view, translate_match_result, translate_me, translate_player_card,
        translate_proposal, translate_queue_entry,
    },
};
use gemdota_coordinator::{
    Answer, AvatarDelta, Command, Coordinator, Event, Fault, FaultKind, Group, LobbyId,
    MAX_PENDING_REQUESTS, Me, Mode, Offer, OfferId, Queue, RequestId, Secret,
};
use radovid_proto::{
    AccountId, AccountInfo, AccountKind, Activities, Audience, AvatarQuery as WireAvatarQuery,
    AvatarVersion as WireAvatarVersion, ClientFrame, ClientInfo, ClientMsg, Event as WireEvent,
    LOBBY_NO_SLOT, LobbyId as WireLobbyId, MAX_AVATAR_BATCH, MAX_SERVER_NAME_LEN,
    MatchId as WireMatchId, PROTO_VERSION, ProposalId, QueueEntryId, QueueLeftReason, Reply,
    Secret as WireSecret, ServerMsg, SessionToken, decode_message, encode_request,
    valid_lobby_name, valid_lobby_password, valid_nickname, valid_nickname_prefix,
};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    time::Duration,
};

/// Wire sequence number reserved for the mandatory opening `ClientMsg::Hello`.
const HELLO_SEQ: u32 = 1;

/// First wire sequence number allocated for post-handshake client requests.
const FIRST_REQUEST_SEQ: u32 = 2;

/// Upper bound on concurrently tracked open match proposals to prevent unbounded state growth.
const MAX_KNOWN_PROPOSALS: usize = 64;

/// Upper bound on concurrently tracked queue entries joined via `Queued` or session resume.
const MAX_TRACKED_QUEUE_ENTRIES: usize = 16;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Handshake {
    AwaitingWelcome,
    Ready,
}

enum PendingOp {
    Hello,
    Register {
        request: RequestId,
        desired_nickname: String,
    },
    FinishRegister {
        request: RequestId,
        desired_nickname: String,
        session: Secret,
    },
    Authenticate {
        request: RequestId,
    },
    LogOut {
        request: RequestId,
    },
    ChangeNickname {
        request: RequestId,
        nickname: String,
    },
    ChangePassword {
        request: RequestId,
    },
    DeleteAccount {
        request: RequestId,
    },
    SetAvatar {
        request: RequestId,
    },
    RemoveAvatar {
        request: RequestId,
    },
    Search {
        request: RequestId,
        queue: Queue,
        search_gen: u64,
    },
    CancelSearch {
        request: RequestId,
    },
    InternalCancel,
    AnswerOffer {
        request: RequestId,
    },
    ReturnTo {
        request: RequestId,
    },
    InternalHandoffs,
    Ladder {
        request: RequestId,
        mode: Mode,
    },
    Player {
        request: RequestId,
    },
    Avatars {
        request: RequestId,
        remaining: Vec<WireAvatarQuery>,
        collected: Vec<AvatarDelta>,
    },
    Lobbies {
        request: RequestId,
    },
    LobbyState {
        request: RequestId,
    },
    LeaveLobby {
        request: RequestId,
    },
    SimpleDone {
        request: RequestId,
    },
}

/// Pure frame-level protocol-v27 session implementing [`Coordinator`].
pub struct RadovidSession {
    game_fingerprint: u64,
    is_local: bool,
    handshake: Handshake,
    next_seq: u32,
    catalog: RulesetCatalog,
    me: Option<Me>,
    in_flight: BTreeMap<u32, PendingOp>,
    pre_welcome: VecDeque<(RequestId, Command)>,
    search_gen: u64,
    active_search_gen: Option<u64>,
    active_queue_entries: BTreeSet<QueueEntryId>,
    leave_sent: BTreeSet<QueueEntryId>,
    active_queue: Option<Queue>,
    pending_cooldown_ms: u32,
    known_proposals: BTreeMap<ProposalId, (Queue, u32)>,
    current_lobby: Option<WireLobbyId>,
    outgoing: VecDeque<Vec<u8>>,
    events: VecDeque<Event>,
}

impl RadovidSession {
    /// Creates a new session and immediately queues `ClientMsg::Hello`.
    #[must_use]
    pub fn new(game_fingerprint: u64, client_label: String, is_local: bool) -> Self {
        let mut session = Self {
            game_fingerprint,
            is_local,
            handshake: Handshake::AwaitingWelcome,
            next_seq: FIRST_REQUEST_SEQ,
            catalog: RulesetCatalog::default(),
            me: None,
            in_flight: BTreeMap::new(),
            pre_welcome: VecDeque::new(),
            search_gen: 0,
            active_search_gen: None,
            active_queue_entries: BTreeSet::new(),
            leave_sent: BTreeSet::new(),
            active_queue: None,
            pending_cooldown_ms: 0,
            known_proposals: BTreeMap::new(),
            current_lobby: None,
            outgoing: VecDeque::new(),
            events: VecDeque::new(),
        };
        let hello = ClientFrame {
            seq: HELLO_SEQ,
            msg: ClientMsg::Hello {
                proto: PROTO_VERSION,
                game_fingerprint,
                client: client_label,
            },
        };
        if let Ok(bytes) = encode_request(&hello) {
            session.in_flight.insert(HELLO_SEQ, PendingOp::Hello);
            session.outgoing.push_back(bytes);
        }
        session
    }

    fn allocate_seq(&mut self) -> Option<u32> {
        for _ in 0..=MAX_PENDING_REQUESTS {
            let seq = self.next_seq;
            self.next_seq = self.next_seq.wrapping_add(1);
            if self.next_seq < FIRST_REQUEST_SEQ {
                self.next_seq = FIRST_REQUEST_SEQ;
            }
            if !self.in_flight.contains_key(&seq) {
                return Some(seq);
            }
        }
        None
    }

    fn send_wire(&mut self, msg: ClientMsg, op: PendingOp) -> Result<(), Fault> {
        let seq = self
            .allocate_seq()
            .ok_or_else(|| Fault::new(FaultKind::Busy))?;
        let frame = ClientFrame { seq, msg };
        let bytes = encode_request(&frame).map_err(|_| Fault::new(FaultKind::BadText))?;
        self.in_flight.insert(seq, op);
        self.outgoing.push_back(bytes);
        Ok(())
    }

    fn send_request(&mut self, request: RequestId, msg: ClientMsg, op: PendingOp) {
        if let Err(fault) = self.send_wire(msg, op) {
            self.answer_err(request, fault);
        }
    }

    fn answer_err(&mut self, request: RequestId, fault: Fault) {
        self.events.push_back(Event::Answered {
            request,
            result: Err(fault),
        });
    }

    fn answer_ok(&mut self, request: RequestId, answer: Answer) {
        self.events.push_back(Event::Answered {
            request,
            result: Ok(answer),
        });
    }

    fn dispatch_command(&mut self, request: RequestId, command: Command) {
        match command {
            Command::Register {
                login,
                password,
                nickname,
            } => {
                if !nickname.is_empty() && !valid_nickname(&nickname) {
                    self.answer_err(request, Fault::new(FaultKind::BadText));
                    return;
                }
                let msg = ClientMsg::Register {
                    login,
                    password: WireSecret(password.expose().to_owned()),
                    kind: AccountKind::Human,
                    client: ClientInfo::default(),
                };
                self.send_request(
                    request,
                    msg,
                    PendingOp::Register {
                        request,
                        desired_nickname: nickname,
                    },
                );
            }
            Command::LogIn { login, password } => {
                let msg = ClientMsg::Login {
                    login,
                    password: WireSecret(password.expose().to_owned()),
                    client: ClientInfo::default(),
                };
                self.send_request(request, msg, PendingOp::Authenticate { request });
            }
            Command::Resume(secret) => {
                let Some(token) = decode_session_token(&secret) else {
                    self.answer_err(request, Fault::new(FaultKind::SessionEnded));
                    return;
                };
                let msg = ClientMsg::Resume {
                    session: token,
                    client: ClientInfo::default(),
                };
                self.send_request(request, msg, PendingOp::Authenticate { request });
            }
            Command::LogOut => {
                self.send_request(request, ClientMsg::Logout, PendingOp::LogOut { request });
            }
            Command::ChangeNickname(nickname) => {
                let msg = ClientMsg::ChangeNickname {
                    nickname: nickname.clone(),
                };
                self.send_request(
                    request,
                    msg,
                    PendingOp::ChangeNickname { request, nickname },
                );
            }
            Command::ChangePassword { current, new } => {
                let msg = ClientMsg::ChangePassword {
                    current: WireSecret(current.expose().to_owned()),
                    new: WireSecret(new.expose().to_owned()),
                };
                self.send_request(request, msg, PendingOp::ChangePassword { request });
            }
            Command::SetAvatar(bytes) => {
                let msg = ClientMsg::SetAvatar {
                    data: bytes.into_bytes(),
                };
                self.send_request(request, msg, PendingOp::SetAvatar { request });
            }
            Command::RemoveAvatar => {
                self.send_request(
                    request,
                    ClientMsg::RemoveAvatar,
                    PendingOp::RemoveAvatar { request },
                );
            }
            Command::DeleteAccount { password } => {
                let msg = ClientMsg::DeleteAccount {
                    password: WireSecret(password.expose().to_owned()),
                };
                self.send_request(request, msg, PendingOp::DeleteAccount { request });
            }
            Command::Search { queue, allows_bots } => {
                let Some((ruleset, audience)) = self.catalog.queue_ruleset(queue) else {
                    self.answer_err(request, Fault::new(FaultKind::NoSuchQueue));
                    return;
                };
                let ruleset = ruleset.clone();
                let audiences = match audience {
                    Audience::HumansOnly => vec![Audience::HumansOnly],
                    Audience::Everyone => {
                        if allows_bots {
                            vec![Audience::HumansOnly, Audience::Everyone]
                        } else {
                            vec![Audience::HumansOnly]
                        }
                    }
                    Audience::BotsOnly => {
                        self.answer_err(request, Fault::new(FaultKind::NotAllowed));
                        return;
                    }
                };
                let stale_entries: Vec<QueueEntryId> = self
                    .active_queue_entries
                    .iter()
                    .copied()
                    .filter(|entry| !self.leave_sent.contains(entry))
                    .collect();
                for entry in stale_entries {
                    drop(
                        self.send_wire(ClientMsg::QueueLeave { entry }, PendingOp::InternalCancel),
                    );
                }
                self.active_queue_entries.clear();
                self.leave_sent.clear();
                self.active_queue = None;
                self.pending_cooldown_ms = 0;

                self.search_gen = self.search_gen.wrapping_add(1).max(1);
                let search_gen = self.search_gen;
                self.active_search_gen = Some(search_gen);

                let msg = ClientMsg::QueueJoin {
                    ruleset: ruleset.clone(),
                    audiences,
                };
                self.send_request(
                    request,
                    msg,
                    PendingOp::Search {
                        request,
                        queue,
                        search_gen,
                    },
                );
            }
            Command::CancelSearch => {
                self.active_search_gen = None;
                self.active_queue = None;
                let to_leave: Vec<QueueEntryId> = self
                    .active_queue_entries
                    .iter()
                    .copied()
                    .filter(|entry| !self.leave_sent.contains(entry))
                    .collect();
                if let Some((&first, rest)) = to_leave.split_first() {
                    self.leave_sent.insert(first);
                    self.send_request(
                        request,
                        ClientMsg::QueueLeave { entry: first },
                        PendingOp::CancelSearch { request },
                    );
                    for &entry in rest {
                        self.leave_sent.insert(entry);
                        drop(
                            self.send_wire(
                                ClientMsg::QueueLeave { entry },
                                PendingOp::InternalCancel,
                            ),
                        );
                    }
                } else {
                    self.answer_ok(request, Answer::Done);
                }
            }
            Command::Answer { offer, accepts } => {
                let Ok(raw_id) = u32::try_from(offer.0) else {
                    self.answer_err(request, Fault::new(FaultKind::OfferGone));
                    return;
                };
                let proposal = ProposalId(raw_id);
                let msg = if accepts {
                    ClientMsg::MatchAccept { proposal }
                } else {
                    self.known_proposals.remove(&proposal);
                    ClientMsg::MatchDecline { proposal }
                };
                self.send_request(request, msg, PendingOp::AnswerOffer { request });
            }
            Command::ReturnTo(match_id) => {
                let msg = ClientMsg::MatchHandoff {
                    match_id: WireMatchId(match_id.0),
                };
                self.send_request(request, msg, PendingOp::ReturnTo { request });
            }
            Command::Ladder {
                mode,
                group,
                prefix,
            } => {
                if !valid_nickname_prefix(&prefix) {
                    self.answer_err(request, Fault::new(FaultKind::BadText));
                    return;
                }
                let Some(ruleset) = self.catalog.ladder_ruleset(mode).cloned() else {
                    self.answer_err(request, Fault::new(FaultKind::NoSuchQueue));
                    return;
                };
                let kind = match group {
                    Group::Humans => AccountKind::Human,
                    Group::Bots => AccountKind::Bot,
                };
                let msg = ClientMsg::Leaderboard {
                    ruleset,
                    kind,
                    prefix,
                };
                self.send_request(request, msg, PendingOp::Ladder { request, mode });
            }
            Command::Player(player) => {
                let msg = ClientMsg::Account {
                    account: AccountId(player.0),
                };
                self.send_request(request, msg, PendingOp::Player { request });
            }
            Command::Avatars(queries) => {
                if queries.is_empty() {
                    self.answer_ok(request, Answer::Avatars(Vec::new()));
                    return;
                }
                if queries.len() > MAX_AVATAR_BATCH {
                    self.answer_err(request, Fault::new(FaultKind::BadAvatar));
                    return;
                }
                let mut seen = BTreeSet::new();
                let mut accounts = Vec::with_capacity(queries.len());
                for query in queries {
                    if !seen.insert(query.player) {
                        self.answer_err(request, Fault::new(FaultKind::BadAvatar));
                        return;
                    }
                    accounts.push(WireAvatarQuery {
                        account: AccountId(query.player.0),
                        version: query.cached.map(|v| WireAvatarVersion(v.0)),
                    });
                }
                let remaining = accounts.clone();
                self.send_request(
                    request,
                    ClientMsg::GetAvatars { accounts },
                    PendingOp::Avatars {
                        request,
                        remaining,
                        collected: Vec::new(),
                    },
                );
            }
            Command::Lobbies { search } => {
                let msg = if search.is_empty() {
                    ClientMsg::LobbyList
                } else {
                    ClientMsg::LobbySearch { query: search }
                };
                self.send_request(request, msg, PendingOp::Lobbies { request });
            }
            Command::CreateLobby(terms) => {
                if !valid_lobby_name(&terms.name) {
                    self.answer_err(request, Fault::new(FaultKind::BadText));
                    return;
                }
                if terms
                    .password
                    .as_ref()
                    .is_some_and(|p| !valid_lobby_password(p.expose()))
                {
                    self.answer_err(request, Fault::new(FaultKind::BadLobbyPassword));
                    return;
                }
                let Some(ruleset) = self.catalog.lobby_ruleset(terms.mode).cloned() else {
                    self.answer_err(request, Fault::new(FaultKind::NoSuchQueue));
                    return;
                };
                let msg = ClientMsg::LobbyCreate {
                    ruleset,
                    name: terms.name,
                    audience: if terms.has_bots {
                        Audience::Everyone
                    } else {
                        Audience::HumansOnly
                    },
                    password: terms.password.map(|p| WireSecret(p.expose().to_owned())),
                };
                self.send_request(request, msg, PendingOp::LobbyState { request });
            }
            Command::ChangeLobby(terms) => {
                let Some(lobby) = self.current_lobby else {
                    self.answer_err(request, Fault::new(FaultKind::NoSuchLobby));
                    return;
                };
                let Some(ruleset) = self.catalog.lobby_ruleset(terms.mode).cloned() else {
                    self.answer_err(request, Fault::new(FaultKind::NoSuchQueue));
                    return;
                };
                let msg = ClientMsg::LobbyConfigure {
                    lobby,
                    ruleset,
                    audience: if terms.has_bots {
                        Audience::Everyone
                    } else {
                        Audience::HumansOnly
                    },
                    password: terms.password.map(|p| WireSecret(p.expose().to_owned())),
                };
                self.send_request(request, msg, PendingOp::SimpleDone { request });
            }
            Command::JoinLobby { lobby, password } => {
                let Ok(raw_id) = u32::try_from(lobby.0) else {
                    self.answer_err(request, Fault::new(FaultKind::NoSuchLobby));
                    return;
                };
                let msg = ClientMsg::LobbyJoin {
                    lobby: WireLobbyId(raw_id),
                    password: password.map(|p| WireSecret(p.expose().to_owned())),
                };
                self.send_request(request, msg, PendingOp::LobbyState { request });
            }
            Command::TakeSlot(slot) => {
                let Some(lobby) = self.current_lobby else {
                    self.answer_err(request, Fault::new(FaultKind::NoSuchLobby));
                    return;
                };
                let msg = ClientMsg::LobbySlot {
                    lobby,
                    account: None,
                    slot: slot.unwrap_or(LOBBY_NO_SLOT),
                };
                self.send_request(request, msg, PendingOp::SimpleDone { request });
            }
            Command::SetReady(ready) => {
                let Some(lobby) = self.current_lobby else {
                    self.answer_err(request, Fault::new(FaultKind::NoSuchLobby));
                    return;
                };
                let msg = ClientMsg::LobbyReady { lobby, ready };
                self.send_request(request, msg, PendingOp::SimpleDone { request });
            }
            Command::Kick(player) => {
                let Some(lobby) = self.current_lobby else {
                    self.answer_err(request, Fault::new(FaultKind::NoSuchLobby));
                    return;
                };
                let msg = ClientMsg::LobbyKick {
                    lobby,
                    account: AccountId(player.0),
                };
                self.send_request(request, msg, PendingOp::SimpleDone { request });
            }
            Command::LeaveLobby => {
                let Some(lobby) = self.current_lobby else {
                    self.answer_err(request, Fault::new(FaultKind::NoSuchLobby));
                    return;
                };
                let msg = ClientMsg::LobbyLeave { lobby };
                self.send_request(request, msg, PendingOp::LeaveLobby { request });
            }
        }
    }

    fn flush_pre_welcome(&mut self) {
        while let Some((request, command)) = self.pre_welcome.pop_front() {
            self.dispatch_command(request, command);
        }
    }

    fn handle_reply(&mut self, seq: u32, reply: Reply) -> Result<(), Fault> {
        let Some(op) = self.in_flight.remove(&seq) else {
            return Err(Fault::new(FaultKind::ServiceFault));
        };
        match (op, reply) {
            (
                PendingOp::Hello,
                Reply::Welcome {
                    proto,
                    server,
                    rulesets,
                },
            ) => {
                if proto != PROTO_VERSION {
                    let kind = if proto > PROTO_VERSION {
                        FaultKind::ServiceIsNewer
                    } else {
                        FaultKind::ServiceIsOlder
                    };
                    return Err(Fault::new(kind));
                }
                self.handshake = Handshake::Ready;
                self.catalog = RulesetCatalog::from_rulesets(&rulesets, self.game_fingerprint);
                let name = sanitize_display_text(&server, MAX_SERVER_NAME_LEN);
                let queues = self.catalog.available_queues();
                self.events.push_back(Event::Welcome { name, queues });
                self.flush_pre_welcome();
                Ok(())
            }
            (
                PendingOp::Register {
                    request,
                    desired_nickname,
                },
                Reply::LoggedIn {
                    me,
                    session,
                    activities,
                },
            ) => {
                // Emit LoggedIn immediately so Desk and host storage persist the renewable session
                // token before chaining ChangeNickname (surviving mid-flight drops cleanly).
                let secret = self.record_logged_in(&me, session, &activities);
                if !desired_nickname.is_empty() && desired_nickname != me.nickname {
                    let msg = ClientMsg::ChangeNickname {
                        nickname: desired_nickname.clone(),
                    };
                    self.send_request(
                        request,
                        msg,
                        PendingOp::FinishRegister {
                            request,
                            desired_nickname,
                            session: secret,
                        },
                    );
                } else {
                    self.answer_ok(request, Answer::Done);
                }
                Ok(())
            }
            (
                PendingOp::FinishRegister {
                    request,
                    desired_nickname,
                    session,
                },
                Reply::Done,
            ) => {
                if let Some(me) = &mut self.me {
                    me.nickname =
                        sanitize_display_text(&desired_nickname, radovid_proto::MAX_NICKNAME_LEN);
                    self.events.push_back(Event::LoggedIn {
                        me: me.clone(),
                        session,
                    });
                }
                self.answer_ok(request, Answer::Done);
                Ok(())
            }
            (
                PendingOp::Authenticate { request },
                Reply::LoggedIn {
                    me,
                    session,
                    activities,
                },
            ) => {
                let _ = self.record_logged_in(&me, session, &activities);
                self.answer_ok(request, Answer::Done);
                Ok(())
            }
            (PendingOp::LogOut { request }, Reply::Done) => {
                self.clear_session_state();
                self.answer_ok(request, Answer::Done);
                Ok(())
            }
            (PendingOp::ChangeNickname { request, nickname }, Reply::Done) => {
                if let Some(me) = &mut self.me {
                    me.nickname = sanitize_display_text(&nickname, radovid_proto::MAX_NICKNAME_LEN);
                }
                self.answer_ok(request, Answer::Done);
                Ok(())
            }
            (
                PendingOp::ChangePassword { request }
                | PendingOp::AnswerOffer { request }
                | PendingOp::SimpleDone { request },
                Reply::Done,
            ) => {
                self.answer_ok(request, Answer::Done);
                Ok(())
            }
            (PendingOp::DeleteAccount { request }, Reply::Done) => {
                self.clear_session_state();
                self.answer_ok(request, Answer::Done);
                Ok(())
            }
            (
                PendingOp::SetAvatar { request } | PendingOp::RemoveAvatar { request },
                Reply::Avatar { .. } | Reply::Done,
            ) => {
                self.answer_ok(request, Answer::Done);
                Ok(())
            }
            (
                PendingOp::Search {
                    request,
                    queue,
                    search_gen,
                },
                Reply::Queued { entries },
            ) => {
                if entries.len() > MAX_TRACKED_QUEUE_ENTRIES {
                    return Err(Fault::new(FaultKind::ServiceFault));
                }
                self.answer_ok(request, Answer::Done);
                if self.active_search_gen != Some(search_gen) {
                    // Superseded by CancelSearch or a newer Search while Queued was in flight:
                    // leave the obsolete server queue entries without touching the active search.
                    for entry in &entries {
                        drop(self.send_wire(
                            ClientMsg::QueueLeave { entry: entry.entry },
                            PendingOp::InternalCancel,
                        ));
                    }
                } else {
                    self.active_queue = Some(queue);
                    self.active_queue_entries = entries.iter().map(|entry| entry.entry).collect();
                    if let Some(first) = entries.first() {
                        self.events
                            .push_back(Event::Searching(translate_queue_entry(first, queue)));
                    }
                }
                Ok(())
            }
            (PendingOp::CancelSearch { request }, Reply::Done) => {
                self.answer_ok(request, Answer::Done);
                Ok(())
            }
            (PendingOp::InternalCancel, Reply::Done) => Ok(()),
            (PendingOp::ReturnTo { request }, Reply::Handoff { handoff }) => {
                let fallback = self.me.as_ref().map_or("", |me| me.nickname.as_str());
                match translate_handoff(&handoff, self.game_fingerprint, self.is_local, fallback) {
                    Ok(assignment) => {
                        self.events.push_back(Event::Assigned(assignment));
                        self.answer_ok(request, Answer::Done);
                    }
                    Err(fault) => self.answer_err(request, fault),
                }
                Ok(())
            }
            (PendingOp::InternalHandoffs, Reply::Handoffs { list }) => {
                let fallback = self
                    .me
                    .as_ref()
                    .map_or(String::new(), |me| me.nickname.clone());
                for handoff in list {
                    match translate_handoff(
                        &handoff,
                        self.game_fingerprint,
                        self.is_local,
                        &fallback,
                    ) {
                        Ok(assignment) => self.events.push_back(Event::ActiveMatch(assignment)),
                        Err(fault) => self.events.push_back(Event::Notice(fault)),
                    }
                }
                Ok(())
            }
            (PendingOp::Ladder { request, mode }, Reply::LeaderboardPage { page }) => {
                self.answer_ok(request, Answer::Ladder(translate_leaderboard(&page, mode)));
                Ok(())
            }
            (PendingOp::Player { request }, Reply::Account { account }) => {
                let card = translate_player_card(&account, &self.catalog);
                self.answer_ok(request, Answer::Player(card));
                Ok(())
            }
            (
                PendingOp::Avatars {
                    request,
                    mut remaining,
                    mut collected,
                },
                Reply::Avatars { changes, answered },
            ) => {
                let answered = usize::from(answered);
                if answered == 0 || answered > remaining.len() || changes.len() > answered {
                    return Err(Fault::new(FaultKind::ServiceFault));
                }
                let mut expected: BTreeSet<AccountId> = remaining[..answered]
                    .iter()
                    .map(|query| query.account)
                    .collect();
                for change in &changes {
                    if !expected.remove(&change.account) {
                        return Err(Fault::new(FaultKind::ServiceFault));
                    }
                }
                let deltas = translate_avatars(changes)?;
                collected.extend(deltas);
                remaining.drain(..answered);
                if remaining.is_empty() {
                    self.answer_ok(request, Answer::Avatars(collected));
                } else {
                    let accounts = remaining.clone();
                    self.send_request(
                        request,
                        ClientMsg::GetAvatars { accounts },
                        PendingOp::Avatars {
                            request,
                            remaining,
                            collected,
                        },
                    );
                }
                Ok(())
            }
            (PendingOp::Lobbies { request }, Reply::Lobbies { list }) => {
                let rows = list
                    .iter()
                    .filter_map(|summary| translate_lobby_row(summary, &self.catalog))
                    .collect();
                self.answer_ok(request, Answer::Lobbies(rows));
                Ok(())
            }
            (PendingOp::LobbyState { request }, Reply::Lobby { state }) => {
                self.current_lobby = Some(state.id);
                let view = translate_lobby_view(&state, &self.catalog);
                self.events.push_back(Event::Lobby(view));
                self.answer_ok(request, Answer::Done);
                Ok(())
            }
            (PendingOp::LeaveLobby { request }, Reply::Done) => {
                if let Some(lobby) = self.current_lobby.take() {
                    self.events
                        .push_back(Event::LobbyLeft(LobbyId(u64::from(lobby.0))));
                }
                self.answer_ok(request, Answer::Done);
                Ok(())
            }
            _ => Err(Fault::new(FaultKind::ServiceFault)),
        }
    }

    fn handle_refused(&mut self, seq: u32, error: &radovid_proto::Error) -> Result<(), Fault> {
        let Some(op) = self.in_flight.remove(&seq) else {
            return Err(Fault::new(FaultKind::ServiceFault));
        };
        let fault = map_error(error);
        match op {
            PendingOp::Hello => Err(fault),
            PendingOp::FinishRegister { request, .. } => {
                // Account registration already succeeded and LoggedIn was emitted; surface the
                // nickname refusal cleanly without clearing or losing the active session.
                self.answer_err(request, fault);
                Ok(())
            }
            PendingOp::Search {
                request,
                search_gen,
                ..
            } => {
                if self.active_search_gen == Some(search_gen) {
                    self.active_search_gen = None;
                }
                self.answer_err(request, fault);
                Ok(())
            }
            PendingOp::InternalCancel | PendingOp::InternalHandoffs => Ok(()),
            PendingOp::Register { request, .. }
            | PendingOp::Authenticate { request }
            | PendingOp::LogOut { request }
            | PendingOp::ChangeNickname { request, .. }
            | PendingOp::ChangePassword { request }
            | PendingOp::DeleteAccount { request }
            | PendingOp::SetAvatar { request }
            | PendingOp::RemoveAvatar { request }
            | PendingOp::CancelSearch { request }
            | PendingOp::AnswerOffer { request }
            | PendingOp::ReturnTo { request }
            | PendingOp::Ladder { request, .. }
            | PendingOp::Player { request }
            | PendingOp::Avatars { request, .. }
            | PendingOp::Lobbies { request }
            | PendingOp::LobbyState { request }
            | PendingOp::LeaveLobby { request }
            | PendingOp::SimpleDone { request } => {
                self.answer_err(request, fault);
                Ok(())
            }
        }
    }

    fn handle_event(&mut self, event: WireEvent) -> Result<(), Fault> {
        if let WireEvent::Bye { error } = event {
            return Err(map_error(&error));
        }
        if self.handshake != Handshake::Ready || self.me.is_none() {
            return Err(Fault::new(FaultKind::ServiceFault));
        }
        match event {
            WireEvent::QueueStatus { entry } => {
                if self.active_search_gen.is_none()
                    || !self.active_queue_entries.contains(&entry.entry)
                    || self.leave_sent.contains(&entry.entry)
                {
                    return Ok(());
                }
                let queue = self
                    .catalog
                    .queue_for_ruleset(&entry.ruleset)
                    .or(self.active_queue)
                    .unwrap_or(Queue {
                        mode: Mode::SoloMid,
                        is_ranked: false,
                    });
                self.active_queue = Some(queue);
                self.events
                    .push_back(Event::Searching(translate_queue_entry(&entry, queue)));
                Ok(())
            }
            WireEvent::MatchProposed { proposal } => {
                let is_known = self.known_proposals.contains_key(&proposal.proposal);
                if !is_known && self.active_search_gen.is_none() {
                    return Ok(());
                }
                if !is_known && self.known_proposals.len() >= MAX_KNOWN_PROPOSALS {
                    return Err(Fault::new(FaultKind::ServiceFault));
                }
                let queue = self
                    .catalog
                    .queue_for_ruleset(&proposal.ruleset)
                    .or(self.active_queue)
                    .unwrap_or(Queue {
                        mode: Mode::SoloMid,
                        is_ranked: false,
                    });
                self.known_proposals
                    .insert(proposal.proposal, (queue, proposal.accept_by_ms));
                self.events
                    .push_back(Event::Offered(translate_proposal(&proposal, queue)));
                Ok(())
            }
            WireEvent::ProposalUpdate {
                proposal,
                accepted,
                of,
            } => {
                if let Some(&(queue, accept_by_ms)) = self.known_proposals.get(&proposal) {
                    self.events.push_back(Event::Offered(Offer {
                        offer: OfferId(u64::from(proposal.0)),
                        queue,
                        answer_within: Duration::from_millis(u64::from(accept_by_ms)),
                        accepted,
                        of,
                    }));
                }
                Ok(())
            }
            WireEvent::ProposalFailed {
                proposal,
                back_in_queue,
            } => {
                self.known_proposals.remove(&proposal);
                if !back_in_queue {
                    self.active_search_gen = None;
                    self.active_queue = None;
                }
                self.events.push_back(Event::OfferFailed {
                    offer: OfferId(u64::from(proposal.0)),
                    still_searching: back_in_queue,
                });
                Ok(())
            }
            WireEvent::QueueLeft {
                entry,
                reason,
                cooldown_ms,
            } => {
                self.leave_sent.remove(&entry);
                let tracked = self.active_queue_entries.remove(&entry);
                if !tracked {
                    // Ignore late QueueLeft from a superseded/cancelled search; still surface an
                    // explicit cooldown when idle with no active search.
                    if self.active_search_gen.is_none()
                        && cooldown_ms > 0
                        && reason != QueueLeftReason::Matched
                    {
                        self.events.push_back(Event::SearchEnded {
                            cooldown: Duration::from_millis(u64::from(cooldown_ms)),
                        });
                    }
                    return Ok(());
                }
                self.pending_cooldown_ms = self.pending_cooldown_ms.max(cooldown_ms);
                if self.active_queue_entries.is_empty() {
                    self.active_search_gen = None;
                    self.active_queue = None;
                    let cooldown = Duration::from_millis(u64::from(self.pending_cooldown_ms));
                    self.pending_cooldown_ms = 0;
                    if reason != QueueLeftReason::Matched {
                        self.events.push_back(Event::SearchEnded { cooldown });
                    }
                }
                Ok(())
            }
            WireEvent::MatchQueued { ahead, .. } => {
                self.active_search_gen = None;
                self.active_queue_entries.clear();
                self.leave_sent.clear();
                self.active_queue = None;
                self.known_proposals.clear();
                self.pending_cooldown_ms = 0;
                self.events.push_back(Event::AwaitingServer { ahead });
                Ok(())
            }
            WireEvent::MatchFound { handoff } => {
                self.active_search_gen = None;
                self.active_queue_entries.clear();
                self.leave_sent.clear();
                self.active_queue = None;
                self.known_proposals.clear();
                self.pending_cooldown_ms = 0;
                let fallback = self.me.as_ref().map_or("", |me| me.nickname.as_str());
                match translate_handoff(&handoff, self.game_fingerprint, self.is_local, fallback) {
                    Ok(assignment) => self.events.push_back(Event::Assigned(assignment)),
                    Err(fault) => self.events.push_back(Event::Notice(fault)),
                }
                Ok(())
            }
            WireEvent::MatchResult { result } => {
                let me_id = self.me.as_ref().map(|me| me.player);
                self.events
                    .push_back(Event::MatchOver(translate_match_result(&result, me_id)));
                Ok(())
            }
            WireEvent::LobbyState { state } => {
                self.current_lobby = Some(state.id);
                let view = translate_lobby_view(&state, &self.catalog);
                self.events.push_back(Event::Lobby(view));
                Ok(())
            }
            WireEvent::LobbyStarting { .. } => Ok(()),
            WireEvent::LobbyKicked { lobby } | WireEvent::LobbyClosed { lobby } => {
                if self.current_lobby == Some(lobby) {
                    self.current_lobby = None;
                }
                self.events
                    .push_back(Event::LobbyLeft(LobbyId(u64::from(lobby.0))));
                Ok(())
            }
            WireEvent::Bye { .. } => unreachable!("handled above"),
        }
    }

    fn record_logged_in(
        &mut self,
        info: &AccountInfo,
        session: SessionToken,
        activities: &Activities,
    ) -> Secret {
        let me = translate_me(info);
        let secret = encode_session_token(session);
        self.me = Some(me.clone());
        self.events.push_back(Event::LoggedIn {
            me,
            session: secret.clone(),
        });

        if !activities.queued.is_empty() {
            self.search_gen = self.search_gen.wrapping_add(1).max(1);
            self.active_search_gen = Some(self.search_gen);
            self.active_queue_entries = activities
                .queued
                .iter()
                .take(MAX_TRACKED_QUEUE_ENTRIES)
                .map(|entry| entry.entry)
                .collect();
            if let Some(first) = activities.queued.first() {
                let queue = self
                    .catalog
                    .queue_for_ruleset(&first.ruleset)
                    .unwrap_or(Queue {
                        mode: Mode::SoloMid,
                        is_ranked: false,
                    });
                self.active_queue = Some(queue);
                self.events
                    .push_back(Event::Searching(translate_queue_entry(first, queue)));
            }
            for proposal in activities.proposals.iter().take(MAX_KNOWN_PROPOSALS) {
                let queue = self
                    .catalog
                    .queue_for_ruleset(&proposal.ruleset)
                    .or(self.active_queue)
                    .unwrap_or(Queue {
                        mode: Mode::SoloMid,
                        is_ranked: false,
                    });
                self.known_proposals
                    .insert(proposal.proposal, (queue, proposal.accept_by_ms));
                self.events
                    .push_back(Event::Offered(translate_proposal(proposal, queue)));
            }
        }
        if activities.cooldown_ms > 0 && activities.queued.is_empty() {
            self.events.push_back(Event::SearchEnded {
                cooldown: Duration::from_millis(u64::from(activities.cooldown_ms)),
            });
        }
        if !activities.matches.is_empty() {
            drop(self.send_wire(ClientMsg::MyMatches, PendingOp::InternalHandoffs));
        }
        secret
    }

    fn clear_session_state(&mut self) {
        self.me = None;
        self.active_search_gen = None;
        self.active_queue_entries.clear();
        self.leave_sent.clear();
        self.active_queue = None;
        self.pending_cooldown_ms = 0;
        self.known_proposals.clear();
        self.current_lobby = None;
    }
}

impl Coordinator for RadovidSession {
    fn submit(&mut self, request: RequestId, command: Command) -> Result<(), Fault> {
        if self.handshake == Handshake::AwaitingWelcome {
            if self.pre_welcome.len() >= MAX_PENDING_REQUESTS {
                return Err(Fault::new(FaultKind::Busy));
            }
            self.pre_welcome.push_back((request, command));
            return Ok(());
        }
        self.dispatch_command(request, command);
        Ok(())
    }

    fn receive(&mut self, message: &[u8]) -> Result<(), Fault> {
        let decoded = decode_message(message).map_err(|_| Fault::new(FaultKind::ServiceFault))?;
        match decoded {
            ServerMsg::Reply { seq, reply } => self.handle_reply(seq, reply),
            ServerMsg::Refused { seq, error } => self.handle_refused(seq, &error),
            ServerMsg::Event(event) => self.handle_event(event),
        }
    }

    fn next_outgoing(&mut self) -> Option<Vec<u8>> {
        self.outgoing.pop_front()
    }

    fn next_event(&mut self) -> Option<Event> {
        self.events.pop_front()
    }
}
