//! Deterministic, socket-free protocol-v27 test coordinator state machine for
//! unit and integration tests.
mod lobby;

use gemdota_coordinator::GameTransport;
use radovid_proto::{
    AccountGameLimit, AccountInfo, Activities, Audience, Avatar, AvatarChange, AvatarQuery,
    ClientFrame, ClientMsg, Error as WireError, Event as WireEvent, GameEndpoint as WireEndpoint,
    GameTransport as WireTransport, Handoff, LadderRow, LeaderboardPage, LobbyId,
    MAX_LEADERBOARD_ROWS, MatchId, PROTO_VERSION, Proposal, ProposalId, PublicAccount, QueueEntry,
    QueueEntryId, QueueLeftReason, Rating, RatingSummary, RatingWindow, Reply, RulesetId,
    RulesetInfo, SeatInfo, ServerMsg, SessionToken, Ticket, decode_request, encode_message,
    valid_login, valid_nickname, valid_nickname_prefix, valid_password,
};
pub use radovid_proto::{AccountId, AccountKind, AvatarVersion};
use std::collections::{BTreeMap, BTreeSet};

/// Opaque client connection identifier managed by [`TestCoordinator`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ConnId(pub u32);

/// Outbound server action directed to one connected client.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ServerAction {
    /// Complete binary protocol-v27 frame to transmit.
    Send(Vec<u8>),
    /// Close the client's control connection.
    Close,
}

/// Seeded rated standing for one account in one ruleset inside [`TestCoordinator`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SeedRating {
    pub rating: f64,
    pub deviation: f64,
    pub games: u32,
    pub wins: u32,
    pub losses: u32,
}

/// Configured game-server endpoint advertised in test match handoffs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FixtureEndpoint {
    pub transport: GameTransport,
    pub url: String,
}

#[derive(Clone, Debug)]
struct AccountRecord {
    id: AccountId,
    login: String,
    nickname: String,
    password: String,
    kind: AccountKind,
    banned: bool,
    avatar: Option<Avatar>,
    ratings: BTreeMap<RulesetId, RatingSummary>,
    cooldown_ms: u32,
}

#[derive(Clone, Debug)]
struct ConnState {
    greeted: bool,
    account: Option<AccountId>,
    session: Option<SessionToken>,
    connected_at_ms: u64,
}

#[derive(Clone, Debug)]
struct ActiveQueue {
    entry: QueueEntryId,
    conn: ConnId,
    account: AccountId,
    ruleset: RulesetId,
    audience: Audience,
}

#[derive(Clone, Debug)]
struct ActiveProposal {
    ruleset: RulesetId,
    entries: Vec<(ConnId, AccountId, QueueEntryId)>,
    accepted: BTreeSet<AccountId>,
}

/// Default unauthenticated control connection auth deadline matching real radovid (10 seconds).
pub const AUTH_DEADLINE_MS: u64 = 10_000;

/// Default ready-check deadline advertised by test proposals (30 seconds).
const DEFAULT_ACCEPT_TIMEOUT_MS: u32 = 30_000;

/// Default decline cooldown applied when a player declines a proposal (15 seconds).
const DEFAULT_DECLINE_COOLDOWN_MS: u32 = 15_000;

/// Default initial rating spread for test rulesets.
const DEFAULT_RATING_INITIAL: u32 = 200;

/// Default per-minute rating spread growth for test rulesets.
const DEFAULT_RATING_WIDEN: u32 = 100;

/// Default maximum rating spread for test rulesets.
const DEFAULT_RATING_MAX: u32 = 1000;

/// Default per-account concurrent game cap advertised by test rulesets.
const DEFAULT_GAMES_PER_ACCOUNT: u8 = 2;

/// First assigned account identifier.
const FIRST_ACCOUNT_ID: u64 = 1;

/// First assigned match identifier.
const FIRST_MATCH_ID: u64 = 100;

/// First assigned queue entry identifier.
const FIRST_QUEUE_ID: u32 = 1;

/// First assigned proposal identifier.
const FIRST_PROPOSAL_ID: u32 = 1;

/// First assigned custom lobby identifier.
const FIRST_LOBBY_ID: u32 = 1;

/// Seats of the two teams of every custom lobby, whatever its ruleset.
const LOBBY_TEAMS: [u8; 2] = [5, 5];

/// Pure in-memory protocol-v27 coordinator server for deterministic testing.
#[derive(Debug)]
pub struct TestCoordinator {
    server_name: String,
    game_fingerprint: u64,
    rulesets: Vec<RulesetInfo>,
    handoff_endpoints: Vec<WireEndpoint>,
    seat_tickets: Vec<[u8; 32]>,
    inject_zero_ticket: bool,
    handoff_fingerprint_override: Option<u64>,
    next_conn: u32,
    next_account: u64,
    next_token_nonce: u64,
    next_queue_entry: u32,
    next_proposal: u32,
    next_match: u64,
    now_ms: u64,
    conns: BTreeMap<ConnId, ConnState>,
    accounts_by_id: BTreeMap<AccountId, AccountRecord>,
    accounts_by_login: BTreeMap<String, AccountId>,
    sessions: BTreeMap<[u8; 32], AccountId>,
    queues: Vec<ActiveQueue>,
    proposals: BTreeMap<ProposalId, ActiveProposal>,
    active_matches: BTreeMap<AccountId, Vec<Handoff>>,
    lobbies: BTreeMap<LobbyId, lobby::Lobby>,
    next_lobby: u32,
    lobby_teams: Vec<u8>,
    has_lobby_cheats: bool,
    recorded_avatar_queries: Vec<Vec<AvatarQuery>>,
    max_avatars_per_page: Option<usize>,
}

impl TestCoordinator {
    /// Creates a test coordinator advertising standard 1v1 and 5v5 DotaOSS rulesets.
    #[must_use]
    pub fn new(game_fingerprint: u64) -> Self {
        let window = RatingWindow {
            initial: DEFAULT_RATING_INITIAL,
            widen_per_minute: DEFAULT_RATING_WIDEN,
            maximum: DEFAULT_RATING_MAX,
        };
        let make_ruleset =
            |id: &str, name: &str, teams: Vec<u8>, rated: bool, lobby_default| RulesetInfo {
                id: RulesetId(id.into()),
                name: name.into(),
                game: "dotaoss".into(),
                game_fingerprint,
                teams,
                rated,
                info: Vec::new(),
                audience: Audience::Everyone,
                lobby_min_players: 2,
                lobby_default,
                games_per_account: AccountGameLimit::Limited(DEFAULT_GAMES_PER_ACCOUNT),
                rating_ruleset: None,
                rating_window: Some(window),
            };
        let rulesets = vec![
            make_ruleset("solo_mid_unranked", "Solo Mid", vec![1, 1], false, false),
            make_ruleset(
                "solo_mid_ranked",
                "Solo Mid Ranked",
                vec![1, 1],
                true,
                false,
            ),
            make_ruleset("all_pick_unranked", "All Pick", vec![5, 5], false, true),
            make_ruleset(
                "all_pick_ranked",
                "All Pick Ranked",
                vec![5, 5],
                true,
                false,
            ),
        ];
        Self {
            server_name: "Test Arena".into(),
            game_fingerprint,
            rulesets,
            handoff_endpoints: Vec::new(),
            seat_tickets: vec![[1u8; 32], [2u8; 32]],
            inject_zero_ticket: false,
            handoff_fingerprint_override: None,
            next_conn: 1,
            next_account: FIRST_ACCOUNT_ID,
            next_token_nonce: 1,
            next_queue_entry: FIRST_QUEUE_ID,
            next_proposal: FIRST_PROPOSAL_ID,
            next_match: FIRST_MATCH_ID,
            now_ms: 0,
            conns: BTreeMap::new(),
            accounts_by_id: BTreeMap::new(),
            accounts_by_login: BTreeMap::new(),
            sessions: BTreeMap::new(),
            queues: Vec::new(),
            proposals: BTreeMap::new(),
            active_matches: BTreeMap::new(),
            lobbies: BTreeMap::new(),
            next_lobby: FIRST_LOBBY_ID,
            lobby_teams: LOBBY_TEAMS.to_vec(),
            has_lobby_cheats: true,
            recorded_avatar_queries: Vec::new(),
            max_avatars_per_page: None,
        }
    }

    /// Seeds a human or bot account directly for leaderboard, profile, and avatar scenarios.
    pub fn seed_account(
        &mut self,
        login: &str,
        nickname: &str,
        password: &str,
        kind: AccountKind,
    ) -> AccountId {
        if let Some(&existing) = self.accounts_by_login.get(login) {
            return existing;
        }
        let id = AccountId(self.next_account);
        self.next_account += 1;
        let record = AccountRecord {
            id,
            login: login.to_owned(),
            nickname: nickname.to_owned(),
            password: password.to_owned(),
            kind,
            banned: false,
            avatar: None,
            ratings: BTreeMap::new(),
            cooldown_ms: 0,
        };
        self.accounts_by_login.insert(login.to_owned(), id);
        self.accounts_by_id.insert(id, record);
        id
    }

    /// Looks up a registered or seeded account identifier by login name.
    #[must_use]
    pub fn account_id_by_login(&self, login: &str) -> Option<AccountId> {
        self.accounts_by_login.get(login).copied()
    }

    /// Sets a rated standing for `account` in `ruleset` (e.g. `"solo_mid_ranked"` or
    /// `"all_pick_ranked"`).
    pub fn set_rating(&mut self, account: AccountId, ruleset: &str, standing: SeedRating) {
        if let Some(record) = self.accounts_by_id.get_mut(&account) {
            record.ratings.insert(
                RulesetId(ruleset.to_owned()),
                RatingSummary {
                    rating: Rating {
                        rating: standing.rating,
                        deviation: standing.deviation,
                    },
                    games: standing.games,
                    wins: standing.wins,
                    draws: 0,
                    losses: standing.losses,
                    rank: None,
                },
            );
        }
    }

    /// Stores raw bounded avatar bytes (including hostile bytes for client resilience tests)
    /// and returns the derived wire [`AvatarVersion`].
    pub fn set_raw_avatar(&mut self, account: AccountId, bytes: Vec<u8>) -> AvatarVersion {
        let version = deterministic_hash(&bytes);
        if let Some(record) = self.accounts_by_id.get_mut(&account) {
            record.avatar = Some(Avatar {
                version,
                data: bytes,
            });
        }
        version
    }

    /// Clears any stored avatar for `account`.
    pub fn clear_avatar(&mut self, account: AccountId) {
        if let Some(record) = self.accounts_by_id.get_mut(&account) {
            record.avatar = None;
        }
    }

    /// Caps how many accounts each `Reply::Avatars` page answers to exercise pagination.
    pub fn set_max_avatars_per_page(&mut self, max_per_page: Option<usize>) {
        self.max_avatars_per_page = max_per_page;
    }

    /// Drains all recorded `ClientMsg::GetAvatars` query batches received by the fixture.
    pub fn take_avatar_queries(&mut self) -> Vec<Vec<(AccountId, Option<AvatarVersion>)>> {
        std::mem::take(&mut self.recorded_avatar_queries)
            .into_iter()
            .map(|batch| batch.into_iter().map(|q| (q.account, q.version)).collect())
            .collect()
    }

    /// Inspects all recorded `ClientMsg::GetAvatars` query batches without clearing them.
    #[must_use]
    pub fn peek_avatar_queries(&self) -> Vec<Vec<(AccountId, Option<AvatarVersion>)>> {
        self.recorded_avatar_queries
            .iter()
            .map(|batch| batch.iter().map(|q| (q.account, q.version)).collect())
            .collect()
    }

    /// Configures the game-server endpoints advertised in subsequent `MatchFound` handoffs.
    pub fn set_handoff_endpoints(&mut self, endpoints: Vec<FixtureEndpoint>) {
        self.handoff_endpoints = endpoints
            .into_iter()
            .map(|ep| WireEndpoint {
                transport: to_wire_transport(ep.transport),
                url: ep.url,
            })
            .collect();
    }

    /// Configures the 256-bit seat tickets handed to seats `0`, `1`, ...
    pub fn set_seat_tickets(&mut self, tickets: Vec<[u8; 32]>) {
        self.seat_tickets = tickets;
    }

    /// Forces subsequent `MatchFound` handoffs to carry an all-zero ticket (fault test).
    pub fn set_inject_zero_ticket(&mut self, enable: bool) {
        self.inject_zero_ticket = enable;
    }

    /// Overrides `Handoff::game_fingerprint` to simulate a build mismatch on handoff.
    pub fn set_handoff_fingerprint_override(&mut self, fingerprint: Option<u64>) {
        self.handoff_fingerprint_override = fingerprint;
    }

    /// Marks an account banned by login.
    pub fn ban_login(&mut self, login: &str) {
        if let Some(&id) = self.accounts_by_login.get(login)
            && let Some(acct) = self.accounts_by_id.get_mut(&id)
        {
            acct.banned = true;
        }
    }

    /// Clears a finished match from every participant's active handoff list.
    pub fn finish_match(&mut self, match_id: MatchId) {
        for handoffs in self.active_matches.values_mut() {
            handoffs.retain(|h| h.match_id != match_id);
        }
    }

    /// Advances the deterministic server clock by `delta_ms`, silently closing any connection
    /// that remains unauthenticated past [`AUTH_DEADLINE_MS`] (10 s) like the real service, and
    /// starting the matches of the lobbies whose countdown ends.
    pub fn advance(&mut self, delta_ms: u64) -> Vec<(ConnId, ServerAction)> {
        self.now_ms = self.now_ms.saturating_add(delta_ms);
        let expired: Vec<ConnId> = self
            .conns
            .iter()
            .filter_map(|(&conn, state)| {
                (state.account.is_none()
                    && self.now_ms.saturating_sub(state.connected_at_ms) >= AUTH_DEADLINE_MS)
                    .then_some(conn)
            })
            .collect();
        let mut out = Vec::new();
        for conn in expired {
            out.push((conn, ServerAction::Close));
            out.extend(self.disconnect(conn));
        }
        self.start_due_lobbies(&mut out);
        out
    }

    /// Registers a new incoming client connection.
    pub fn connect(&mut self) -> ConnId {
        let id = ConnId(self.next_conn);
        self.next_conn += 1;
        self.conns.insert(
            id,
            ConnState {
                greeted: false,
                account: None,
                session: None,
                connected_at_ms: self.now_ms,
            },
        );
        id
    }

    /// Removes a disconnected client connection, cancels its queue entries, and takes a player
    /// whose last one it was out of their lobbies. Returns what the others in those are told.
    pub fn disconnect(&mut self, conn: ConnId) -> Vec<(ConnId, ServerAction)> {
        let account = self.conns.remove(&conn).and_then(|state| state.account);
        self.queues.retain(|q| q.conn != conn);
        let mut out = Vec::new();
        let is_gone = !self.conns.values().any(|state| state.account == account);
        if let Some(account) = account.filter(|_| is_gone) {
            self.leave_all_lobbies(account, &mut out);
        }
        out
    }

    /// Encodes a malformed wire frame suitable for testing client frame rejection.
    #[must_use]
    pub fn malformed_frame() -> Vec<u8> {
        vec![0xff, 0xff, 0xff, 0x7f, 0x00]
    }

    /// Processes one client binary WebSocket frame and returns all resulting actions.
    pub fn handle_frame(&mut self, conn: ConnId, bytes: &[u8]) -> Vec<(ConnId, ServerAction)> {
        let mut out = Vec::new();
        let frame = match decode_request(bytes) {
            Ok(frame) => frame,
            Err(_) => {
                self.push_msg(
                    &mut out,
                    conn,
                    &ServerMsg::Event(WireEvent::Bye {
                        error: WireError::Malformed,
                    }),
                );
                out.push((conn, ServerAction::Close));
                return out;
            }
        };
        self.handle_client_frame(conn, frame, &mut out);
        out
    }

    fn handle_client_frame(
        &mut self,
        conn: ConnId,
        frame: ClientFrame,
        out: &mut Vec<(ConnId, ServerAction)>,
    ) {
        let seq = frame.seq;
        let Some(state) = self.conns.get(&conn).cloned() else {
            return;
        };
        if !state.greeted {
            match frame.msg {
                ClientMsg::Hello { proto, .. } => {
                    if proto != PROTO_VERSION {
                        self.push_refused(
                            out,
                            conn,
                            seq,
                            WireError::ProtoMismatch {
                                server: PROTO_VERSION,
                            },
                        );
                        out.push((conn, ServerAction::Close));
                        return;
                    }
                    if let Some(c) = self.conns.get_mut(&conn) {
                        c.greeted = true;
                    }
                    self.push_reply(
                        out,
                        conn,
                        seq,
                        Reply::Welcome {
                            proto: PROTO_VERSION,
                            server: self.server_name.clone(),
                            rulesets: self.rulesets.clone(),
                        },
                    );
                }
                _ => {
                    self.push_refused(out, conn, seq, WireError::Malformed);
                    out.push((conn, ServerAction::Close));
                }
            }
            return;
        }

        match frame.msg {
            ClientMsg::Hello { .. } => {
                self.push_refused(out, conn, seq, WireError::Malformed);
                out.push((conn, ServerAction::Close));
            }
            ClientMsg::Register {
                login, password, ..
            } => {
                if !valid_login(&login) {
                    self.push_refused(out, conn, seq, WireError::BadLogin);
                    return;
                }
                if !valid_password(&password.0) {
                    self.push_refused(out, conn, seq, WireError::WeakPassword);
                    return;
                }
                if self.accounts_by_login.contains_key(&login) {
                    self.push_refused(out, conn, seq, WireError::LoginTaken);
                    return;
                }
                let id = AccountId(self.next_account);
                self.next_account += 1;
                let record = AccountRecord {
                    id,
                    login: login.clone(),
                    nickname: login.clone(),
                    password: password.0,
                    kind: AccountKind::Human,
                    banned: false,
                    avatar: None,
                    ratings: BTreeMap::new(),
                    cooldown_ms: 0,
                };
                self.accounts_by_login.insert(login, id);
                self.accounts_by_id.insert(id, record);
                self.issue_login(conn, seq, id, out);
            }
            ClientMsg::Login {
                login, password, ..
            } => {
                let Some(&id) = self.accounts_by_login.get(&login) else {
                    self.push_refused(out, conn, seq, WireError::BadCredentials);
                    return;
                };
                let Some(record) = self.accounts_by_id.get(&id) else {
                    self.push_refused(out, conn, seq, WireError::BadCredentials);
                    return;
                };
                if record.password != password.0 {
                    self.push_refused(out, conn, seq, WireError::BadCredentials);
                    return;
                }
                if record.banned {
                    self.push_refused(
                        out,
                        conn,
                        seq,
                        WireError::Banned {
                            reason: "banned".into(),
                            until: None,
                        },
                    );
                    return;
                }
                self.issue_login(conn, seq, id, out);
            }
            ClientMsg::Resume { session, .. } => {
                let Some(&id) = self.sessions.get(&session.0) else {
                    self.push_refused(out, conn, seq, WireError::BadSession);
                    return;
                };
                let Some(record) = self.accounts_by_id.get(&id) else {
                    self.push_refused(out, conn, seq, WireError::BadSession);
                    return;
                };
                if record.banned {
                    self.push_refused(
                        out,
                        conn,
                        seq,
                        WireError::Banned {
                            reason: "banned".into(),
                            until: None,
                        },
                    );
                    return;
                }
                if let Some(c) = self.conns.get_mut(&conn) {
                    c.account = Some(id);
                    c.session = Some(session);
                }
                let me = account_info(record);
                let activities = self.activities_for(id, record.cooldown_ms);
                self.push_reply(
                    out,
                    conn,
                    seq,
                    Reply::LoggedIn {
                        me,
                        session,
                        activities,
                    },
                );
            }
            ClientMsg::Logout => {
                let Some(account_id) = state.account else {
                    self.push_refused(out, conn, seq, WireError::NotLoggedIn);
                    return;
                };
                if let Some(token) = state.session {
                    self.sessions.remove(&token.0);
                }
                if let Some(c) = self.conns.get_mut(&conn) {
                    c.account = None;
                    c.session = None;
                }
                self.queues.retain(|q| q.account != account_id);
                self.push_reply(out, conn, seq, Reply::Done);
                out.push((conn, ServerAction::Close));
            }
            ClientMsg::ChangeNickname { nickname } => {
                let Some(account_id) = state.account else {
                    self.push_refused(out, conn, seq, WireError::NotLoggedIn);
                    return;
                };
                if !valid_nickname(&nickname) {
                    self.push_refused(out, conn, seq, WireError::BadNickname);
                    return;
                }
                if let Some(record) = self.accounts_by_id.get_mut(&account_id) {
                    record.nickname = nickname;
                }
                self.push_reply(out, conn, seq, Reply::Done);
            }
            ClientMsg::ChangePassword { current, new } => {
                let Some(account_id) = state.account else {
                    self.push_refused(out, conn, seq, WireError::NotLoggedIn);
                    return;
                };
                if !valid_password(&new.0) {
                    self.push_refused(out, conn, seq, WireError::WeakPassword);
                    return;
                }
                let Some(record) = self.accounts_by_id.get_mut(&account_id) else {
                    self.push_refused(out, conn, seq, WireError::NotLoggedIn);
                    return;
                };
                if record.password != current.0 {
                    self.push_refused(out, conn, seq, WireError::BadCredentials);
                    return;
                }
                record.password = new.0;
                self.push_reply(out, conn, seq, Reply::Done);
            }
            ClientMsg::DeleteAccount { password } => {
                let Some(account_id) = state.account else {
                    self.push_refused(out, conn, seq, WireError::NotLoggedIn);
                    return;
                };
                let matches = self
                    .accounts_by_id
                    .get(&account_id)
                    .is_some_and(|r| r.password == password.0);
                if !matches {
                    self.push_refused(out, conn, seq, WireError::BadCredentials);
                    return;
                }
                if let Some(removed) = self.accounts_by_id.remove(&account_id) {
                    self.accounts_by_login.remove(&removed.login);
                }
                self.sessions.retain(|_, &mut owner| owner != account_id);
                self.queues.retain(|q| q.account != account_id);
                self.active_matches.remove(&account_id);
                if let Some(c) = self.conns.get_mut(&conn) {
                    c.account = None;
                    c.session = None;
                }
                self.push_reply(out, conn, seq, Reply::Done);
                out.push((conn, ServerAction::Close));
            }
            ClientMsg::SetAvatar { data } => {
                let Some(account_id) = state.account else {
                    self.push_refused(out, conn, seq, WireError::NotLoggedIn);
                    return;
                };
                let version = deterministic_hash(&data);
                let avatar = Avatar { version, data };
                if let Some(record) = self.accounts_by_id.get_mut(&account_id) {
                    record.avatar = Some(avatar.clone());
                }
                self.push_reply(
                    out,
                    conn,
                    seq,
                    Reply::Avatar {
                        account: account_id,
                        avatar: Some(avatar),
                    },
                );
            }
            ClientMsg::RemoveAvatar => {
                let Some(account_id) = state.account else {
                    self.push_refused(out, conn, seq, WireError::NotLoggedIn);
                    return;
                };
                if let Some(record) = self.accounts_by_id.get_mut(&account_id) {
                    record.avatar = None;
                }
                self.push_reply(
                    out,
                    conn,
                    seq,
                    Reply::Avatar {
                        account: account_id,
                        avatar: None,
                    },
                );
            }
            ClientMsg::GetAvatars { accounts } => {
                if state.account.is_none() {
                    self.push_refused(out, conn, seq, WireError::NotLoggedIn);
                    return;
                }
                self.recorded_avatar_queries.push(accounts.clone());
                let page_limit = self
                    .max_avatars_per_page
                    .unwrap_or(accounts.len())
                    .max(1)
                    .min(accounts.len());
                let mut changes = Vec::new();
                for query in &accounts[..page_limit] {
                    let stored = self
                        .accounts_by_id
                        .get(&query.account)
                        .and_then(|r| r.avatar.clone());
                    let unchanged = match (&stored, query.version) {
                        (Some(a), Some(cached)) => a.version == cached,
                        (None, None) => true,
                        _ => false,
                    };
                    if !unchanged {
                        changes.push(AvatarChange {
                            account: query.account,
                            avatar: stored,
                        });
                    }
                }
                self.push_reply(
                    out,
                    conn,
                    seq,
                    Reply::Avatars {
                        changes,
                        answered: page_limit.min(u8::MAX as usize) as u8,
                    },
                );
            }
            ClientMsg::Leaderboard {
                ruleset,
                kind,
                prefix,
            } => {
                self.handle_leaderboard((conn, seq, state.account), &ruleset, kind, &prefix, out);
            }
            ClientMsg::Account { account } => {
                self.handle_account(conn, seq, state.account, account, out);
            }
            ClientMsg::QueueJoin { ruleset, audiences } => {
                let Some(account_id) = state.account else {
                    self.push_refused(out, conn, seq, WireError::NotLoggedIn);
                    return;
                };
                let Some(record) = self.accounts_by_id.get(&account_id) else {
                    self.push_refused(out, conn, seq, WireError::NotLoggedIn);
                    return;
                };
                if record.cooldown_ms > 0 {
                    self.push_refused(
                        out,
                        conn,
                        seq,
                        WireError::QueueCooldown {
                            retry_after_ms: record.cooldown_ms,
                        },
                    );
                    return;
                }
                if !self.rulesets.iter().any(|r| r.id == ruleset) {
                    self.push_refused(out, conn, seq, WireError::UnknownRuleset);
                    return;
                }
                let Some(&audience) = audiences.first() else {
                    self.push_refused(out, conn, seq, WireError::BadQueueAudiences);
                    return;
                };
                let entry_id = QueueEntryId(self.next_queue_entry);
                self.next_queue_entry += 1;
                self.queues.push(ActiveQueue {
                    entry: entry_id,
                    conn,
                    account: account_id,
                    ruleset: ruleset.clone(),
                    audience,
                });
                let waiting = self
                    .queues
                    .iter()
                    .filter(|q| q.ruleset == ruleset && q.audience == audience)
                    .count() as u32;
                let entry = QueueEntry {
                    entry: entry_id,
                    ruleset: ruleset.clone(),
                    for_ms: 0,
                    position: waiting,
                    waiting,
                    overloaded: false,
                    games_waiting: 0,
                    audience,
                    search: entry_id,
                    window_capped: false,
                };
                self.push_reply(
                    out,
                    conn,
                    seq,
                    Reply::Queued {
                        entries: vec![entry],
                    },
                );
                self.try_form_proposal(&ruleset, audience, out);
            }
            ClientMsg::QueueLeave { entry } => {
                let Some(account_id) = state.account else {
                    self.push_refused(out, conn, seq, WireError::NotLoggedIn);
                    return;
                };
                let before = self.queues.len();
                self.queues
                    .retain(|q| !(q.entry == entry && q.account == account_id));
                if self.queues.len() == before {
                    self.push_refused(out, conn, seq, WireError::NotInQueue);
                    return;
                }
                self.push_reply(out, conn, seq, Reply::Done);
                self.push_msg(
                    out,
                    conn,
                    &ServerMsg::Event(WireEvent::QueueLeft {
                        entry,
                        reason: QueueLeftReason::Cancelled,
                        cooldown_ms: 0,
                    }),
                );
            }
            ClientMsg::MatchAccept { proposal } => {
                let Some(account_id) = state.account else {
                    self.push_refused(out, conn, seq, WireError::NotLoggedIn);
                    return;
                };
                let Some(prop) = self.proposals.get_mut(&proposal) else {
                    self.push_refused(out, conn, seq, WireError::UnknownProposal);
                    return;
                };
                if !prop.entries.iter().any(|&(_, acc, _)| acc == account_id) {
                    self.push_refused(out, conn, seq, WireError::UnknownProposal);
                    return;
                }
                prop.accepted.insert(account_id);
                let accepted_count = prop.accepted.len() as u8;
                let total = prop.entries.len() as u8;
                let recipients: Vec<ConnId> = prop.entries.iter().map(|&(c, _, _)| c).collect();
                self.push_reply(out, conn, seq, Reply::Done);
                for target in recipients {
                    self.push_msg(
                        out,
                        target,
                        &ServerMsg::Event(WireEvent::ProposalUpdate {
                            proposal,
                            accepted: accepted_count,
                            of: total,
                        }),
                    );
                }
                if accepted_count == total
                    && let Some(done) = self.proposals.remove(&proposal)
                {
                    self.emit_match_found(done, out);
                }
            }
            ClientMsg::MatchDecline { proposal } => {
                let Some(account_id) = state.account else {
                    self.push_refused(out, conn, seq, WireError::NotLoggedIn);
                    return;
                };
                let Some(done) = self.proposals.remove(&proposal) else {
                    self.push_refused(out, conn, seq, WireError::UnknownProposal);
                    return;
                };
                self.push_reply(out, conn, seq, Reply::Done);
                if let Some(record) = self.accounts_by_id.get_mut(&account_id) {
                    record.cooldown_ms = DEFAULT_DECLINE_COOLDOWN_MS;
                }
                for (peer_conn, peer_acc, entry) in done.entries {
                    let is_decliner = peer_acc == account_id;
                    self.push_msg(
                        out,
                        peer_conn,
                        &ServerMsg::Event(WireEvent::ProposalFailed {
                            proposal,
                            back_in_queue: !is_decliner,
                        }),
                    );
                    if is_decliner {
                        self.push_msg(
                            out,
                            peer_conn,
                            &ServerMsg::Event(WireEvent::QueueLeft {
                                entry,
                                reason: QueueLeftReason::Declined,
                                cooldown_ms: DEFAULT_DECLINE_COOLDOWN_MS,
                            }),
                        );
                    }
                }
            }
            ClientMsg::MyMatches => {
                let Some(account_id) = state.account else {
                    self.push_refused(out, conn, seq, WireError::NotLoggedIn);
                    return;
                };
                let list = self
                    .active_matches
                    .get(&account_id)
                    .cloned()
                    .unwrap_or_default();
                self.push_reply(out, conn, seq, Reply::Handoffs { list });
            }
            ClientMsg::MatchHandoff { match_id } => {
                let Some(account_id) = state.account else {
                    self.push_refused(out, conn, seq, WireError::NotLoggedIn);
                    return;
                };
                let found = self
                    .active_matches
                    .get(&account_id)
                    .and_then(|list| list.iter().find(|h| h.match_id == match_id))
                    .cloned();
                match found {
                    Some(handoff) => self.push_reply(out, conn, seq, Reply::Handoff { handoff }),
                    None => self.push_refused(out, conn, seq, WireError::NotInMatch),
                }
            }
            msg => match state.account {
                Some(account) => self.handle_lobby_msg(conn, seq, account, msg, out),
                None => self.push_refused(out, conn, seq, WireError::NotLoggedIn),
            },
        }
    }

    fn ranked_rows(&self, ruleset: &RulesetId, kind: AccountKind) -> Vec<LadderRow> {
        let mut entries: Vec<(&AccountRecord, RatingSummary)> = self
            .accounts_by_id
            .values()
            .filter(|rec| rec.kind == kind)
            .filter_map(|rec| rec.ratings.get(ruleset).copied().map(|sum| (rec, sum)))
            .collect();
        entries.sort_by(|(a_rec, a_sum), (b_rec, b_sum)| {
            b_sum
                .rating
                .rating
                .total_cmp(&a_sum.rating.rating)
                .then_with(|| a_rec.id.0.cmp(&b_rec.id.0))
        });
        entries
            .into_iter()
            .enumerate()
            .map(|(idx, (rec, sum))| LadderRow {
                rank: (idx + 1) as u32,
                account: rec.id,
                nickname: rec.nickname.clone(),
                kind: rec.kind,
                rating: sum.rating,
                games: sum.games,
                wins: sum.wins,
                draws: sum.draws,
                losses: sum.losses,
                last_played: None,
                avatar: rec.avatar.as_ref().map(|a| a.version),
                version: None,
            })
            .collect()
    }

    fn handle_leaderboard(
        &self,
        req: (ConnId, u32, Option<AccountId>),
        ruleset: &RulesetId,
        kind: AccountKind,
        prefix: &str,
        out: &mut Vec<(ConnId, ServerAction)>,
    ) {
        let (conn, seq, caller) = req;
        let Some(caller_id) = caller else {
            self.push_refused(out, conn, seq, WireError::NotLoggedIn);
            return;
        };
        if !self.rulesets.iter().any(|r| r.id == *ruleset && r.rated) {
            self.push_refused(out, conn, seq, WireError::UnknownRuleset);
            return;
        }
        if !valid_nickname_prefix(prefix) {
            self.push_refused(out, conn, seq, WireError::BadLeaderboardSearch);
            return;
        }
        let all_kind = self.ranked_rows(ruleset, kind);
        let lower_prefix = prefix.to_ascii_lowercase();
        let matched: Vec<LadderRow> = all_kind
            .into_iter()
            .filter(|row| {
                lower_prefix.is_empty()
                    || row.nickname.to_ascii_lowercase().starts_with(&lower_prefix)
            })
            .collect();
        let total = matched.len() as u32;
        let rows: Vec<LadderRow> = matched
            .into_iter()
            .take(usize::from(MAX_LEADERBOARD_ROWS))
            .collect();
        let own = self.accounts_by_id.get(&caller_id).and_then(|rec| {
            self.ranked_rows(ruleset, rec.kind)
                .into_iter()
                .find(|row| row.account == caller_id)
        });
        self.push_reply(
            out,
            conn,
            seq,
            Reply::LeaderboardPage {
                page: LeaderboardPage {
                    ruleset: ruleset.clone(),
                    kind,
                    prefix: prefix.to_owned(),
                    limit: MAX_LEADERBOARD_ROWS,
                    total,
                    rows,
                    own,
                },
            },
        );
    }

    fn handle_account(
        &self,
        conn: ConnId,
        seq: u32,
        caller: Option<AccountId>,
        account: AccountId,
        out: &mut Vec<(ConnId, ServerAction)>,
    ) {
        if caller.is_none() {
            self.push_refused(out, conn, seq, WireError::NotLoggedIn);
            return;
        }
        let Some(rec) = self.accounts_by_id.get(&account) else {
            self.push_refused(out, conn, seq, WireError::UnknownAccount);
            return;
        };
        let online = self.conns.values().any(|c| c.account == Some(account));
        let ratings = rec
            .ratings
            .iter()
            .map(|(ruleset, &sum)| {
                let rank = self
                    .ranked_rows(ruleset, rec.kind)
                    .into_iter()
                    .find(|row| row.account == account)
                    .map(|row| row.rank);
                (ruleset.clone(), RatingSummary { rank, ..sum })
            })
            .collect();
        self.push_reply(
            out,
            conn,
            seq,
            Reply::Account {
                account: PublicAccount {
                    id: rec.id,
                    nickname: rec.nickname.clone(),
                    kind: rec.kind,
                    online,
                    ratings,
                    avatar: rec.avatar.as_ref().map(|a| a.version),
                    version: None,
                    main_account: None,
                },
            },
        );
    }

    fn issue_login(
        &mut self,
        conn: ConnId,
        seq: u32,
        id: AccountId,
        out: &mut Vec<(ConnId, ServerAction)>,
    ) {
        let token = self.next_session_token();
        self.sessions.insert(token.0, id);
        if let Some(c) = self.conns.get_mut(&conn) {
            c.account = Some(id);
            c.session = Some(token);
        }
        if let Some(record) = self.accounts_by_id.get(&id) {
            let me = account_info(record);
            let activities = self.activities_for(id, record.cooldown_ms);
            self.push_reply(
                out,
                conn,
                seq,
                Reply::LoggedIn {
                    me,
                    session: token,
                    activities,
                },
            );
        }
    }

    fn activities_for(&self, account_id: AccountId, cooldown_ms: u32) -> Activities {
        let matches = self
            .active_matches
            .get(&account_id)
            .map(|list| list.iter().map(|handoff| handoff.match_id).collect())
            .unwrap_or_default();
        Activities {
            lobbies: self.lobbies_of(account_id),
            matches,
            cooldown_ms,
            ..Activities::default()
        }
    }

    fn next_session_token(&mut self) -> SessionToken {
        let n = self.next_token_nonce;
        self.next_token_nonce += 1;
        let mut bytes = [0u8; 32];
        bytes[..8].copy_from_slice(&n.to_le_bytes());
        bytes[8..16].copy_from_slice(&n.wrapping_mul(0x9e37_79b9_7f4a_7c15).to_le_bytes());
        bytes[16..24].copy_from_slice(&n.wrapping_mul(0xbf58_476d_1ce4_e5b9).to_le_bytes());
        bytes[24..32].copy_from_slice(&n.wrapping_mul(0x94d0_49bb_1331_11eb).to_le_bytes());
        SessionToken(bytes)
    }

    fn try_form_proposal(
        &mut self,
        ruleset: &RulesetId,
        audience: Audience,
        out: &mut Vec<(ConnId, ServerAction)>,
    ) {
        let matching: Vec<usize> = self
            .queues
            .iter()
            .enumerate()
            .filter_map(|(idx, q)| (q.ruleset == *ruleset && q.audience == audience).then_some(idx))
            .take(2)
            .collect();
        if matching.len() < 2 {
            return;
        }
        let second = self.queues.remove(matching[1]);
        let first = self.queues.remove(matching[0]);
        let proposal_id = ProposalId(self.next_proposal);
        self.next_proposal += 1;
        let entries = vec![
            (first.conn, first.account, first.entry),
            (second.conn, second.account, second.entry),
        ];
        self.proposals.insert(
            proposal_id,
            ActiveProposal {
                ruleset: ruleset.clone(),
                entries: entries.clone(),
                accepted: BTreeSet::new(),
            },
        );
        for (target, _, entry) in entries {
            self.push_msg(
                out,
                target,
                &ServerMsg::Event(WireEvent::MatchProposed {
                    proposal: Proposal {
                        proposal: proposal_id,
                        entry,
                        ruleset: ruleset.clone(),
                        accept_by_ms: DEFAULT_ACCEPT_TIMEOUT_MS,
                        accepted: 0,
                        of: 2,
                        audience,
                        search: entry,
                    },
                }),
            );
        }
    }

    fn emit_match_found(
        &mut self,
        proposal: ActiveProposal,
        out: &mut Vec<(ConnId, ServerAction)>,
    ) {
        for &(target, _, entry) in &proposal.entries {
            let left = WireEvent::QueueLeft {
                entry,
                reason: QueueLeftReason::Matched,
                cooldown_ms: 0,
            };
            self.push_msg(out, target, &ServerMsg::Event(left));
        }
        let seats: Vec<(AccountId, u8)> = (0u8..)
            .zip(&proposal.entries)
            .map(|(slot, &(_, account, _))| (account, slot % 2))
            .collect();
        self.launch_match(&proposal.ruleset, &seats, out);
    }

    fn seat_ticket(&self, slot: u8) -> Ticket {
        if self.inject_zero_ticket {
            return Ticket([0u8; 32]);
        }
        let ticket = self.seat_tickets.get(usize::from(slot)).copied();
        Ticket(ticket.unwrap_or([slot.saturating_add(1); 32]))
    }

    /// Forms a match of players, each with their team, and tells all of them where it is.
    fn launch_match(
        &mut self,
        ruleset: &RulesetId,
        players: &[(AccountId, u8)],
        out: &mut Vec<(ConnId, ServerAction)>,
    ) {
        let match_id = MatchId(self.next_match);
        self.next_match += 1;
        let seats: Vec<SeatInfo> = (0u8..)
            .zip(players)
            .map(|(slot, &(account, team))| SeatInfo {
                slot,
                team,
                account,
                nickname: self
                    .accounts_by_id
                    .get(&account)
                    .map_or_else(|| format!("seat{slot}"), |r| r.nickname.clone()),
                kind: AccountKind::Human,
                rating: None,
                version: None,
            })
            .collect();
        let endpoints = if self.handoff_endpoints.is_empty() {
            vec![WireEndpoint {
                transport: WireTransport::Tcp,
                url: "tcp://127.0.0.1:7420".into(),
            }]
        } else {
            self.handoff_endpoints.clone()
        };
        let game_fingerprint = self
            .handoff_fingerprint_override
            .unwrap_or(self.game_fingerprint);
        for seat in &seats {
            let handoff = Handoff {
                match_id,
                ruleset: ruleset.clone(),
                rated: false,
                game: "dotaoss".into(),
                endpoints: endpoints.clone(),
                ticket: self.seat_ticket(seat.slot),
                slot: seat.slot,
                team: seat.team,
                seats: seats.clone(),
                game_fingerprint,
            };
            self.active_matches
                .entry(seat.account)
                .or_default()
                .push(handoff.clone());
            let queued = WireEvent::MatchQueued {
                match_id,
                ahead: 0,
                overloaded: false,
            };
            self.notify(seat.account, &queued, out);
            self.notify(seat.account, &WireEvent::MatchFound { handoff }, out);
        }
    }

    fn push_reply(
        &self,
        out: &mut Vec<(ConnId, ServerAction)>,
        conn: ConnId,
        seq: u32,
        reply: Reply,
    ) {
        self.push_msg(out, conn, &ServerMsg::Reply { seq, reply });
    }

    fn push_refused(
        &self,
        out: &mut Vec<(ConnId, ServerAction)>,
        conn: ConnId,
        seq: u32,
        error: WireError,
    ) {
        self.push_msg(out, conn, &ServerMsg::Refused { seq, error });
    }

    fn push_msg(&self, out: &mut Vec<(ConnId, ServerAction)>, conn: ConnId, msg: &ServerMsg) {
        if let Ok(bytes) = encode_message(msg) {
            out.push((conn, ServerAction::Send(bytes)));
        }
    }
}

fn account_info(record: &AccountRecord) -> AccountInfo {
    AccountInfo {
        id: record.id,
        login: record.login.clone(),
        nickname: record.nickname.clone(),
        kind: AccountKind::Human,
        admin: false,
        version: None,
        main_account: None,
    }
}

const fn to_wire_transport(transport: GameTransport) -> WireTransport {
    match transport {
        GameTransport::TlsTcp => WireTransport::TlsTcp,
        GameTransport::Wss => WireTransport::Wss,
        GameTransport::Tcp => WireTransport::Tcp,
        GameTransport::Ws => WireTransport::Ws,
        GameTransport::Quic => WireTransport::Quic,
        GameTransport::WebTransport => WireTransport::WebTransport,
    }
}

fn deterministic_hash(bytes: &[u8]) -> AvatarVersion {
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    for &byte in bytes {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    let mut out = [0u8; 32];
    for (idx, chunk) in out.as_chunks_mut::<8>().0.iter_mut().enumerate() {
        let mixed = hash.wrapping_mul((idx as u64) + 1);
        *chunk = mixed.to_le_bytes();
    }
    AvatarVersion(out)
}
