//! Value-level translations, bounds enforcement, and text sanitization between
//! [`radovid_proto`] and [`gemdota_coordinator`].

use gemdota_coordinator::{
    Assignment, AvatarBytes, AvatarData, AvatarDelta, AvatarVersion, Fault, FaultKind, GameAddress,
    GameTransport, Group, LadderPage, LadderRow, LobbyId, LobbyMember, LobbyRow, LobbyTerms,
    LobbyView, MatchId, MatchOver, Me, Mode, Offer, OfferId, PlayerCard, PlayerId, Queue,
    Searching, SeatKey, Secret,
};
use radovid_proto::{
    AccountId, AccountInfo, AccountKind, Audience, AvatarChange, GameTransport as WireTransport,
    Handoff, LOBBY_NO_SLOT, LadderRow as WireLadderRow, LeaderboardPage as WireLeaderboardPage,
    LobbyMember as WireLobbyMember, LobbyState as WireLobbyState, LobbySummary as WireLobbySummary,
    MAX_CLIENT_LABEL_LEN, MAX_LOBBY_NAME_LEN, MAX_NICKNAME_LEN, MatchResult as WireMatchResult,
    Outcome, Proposal, PublicAccount, QueueEntry, RulesetId, RulesetInfo, SessionToken,
    is_bidi_control, valid_display_character,
};
use std::{collections::BTreeMap, time::Duration};

/// Exact ASCII hexadecimal length of a 256-bit [`SessionToken`].
const SESSION_TOKEN_HEX_LEN: usize = 64;

/// Lowercase ASCII hexadecimal lookup table for session token encoding.
const HEX_DIGITS: &[u8; 16] = b"0123456789abcdef";

/// Canonical game label matched as fallback when server fingerprints differ.
const DOTAOSS_GAME_LABEL: &str = "dotaoss";

/// Team layout for 1v1 Solo Mid rulesets.
const SOLO_MID_TEAMS: &[u8] = &[1, 1];

/// Team layout for 5v5 All Pick rulesets.
const ALL_PICK_TEAMS: &[u8] = &[5, 5];

/// Symmetric clamping magnitude for wire Glicko-2 ratings converted to `i32`.
const MAX_RATING_ABS: f64 = 1_000_000.0;

/// Zero 256-bit ticket value rejected as invalid on coordinator match handoffs.
const ZERO_TICKET: [u8; 32] = [0u8; 32];

/// Encodes a 256-bit [`SessionToken`] into a 64-character lowercase hex [`Secret`].
#[must_use]
pub fn encode_session_token(token: SessionToken) -> Secret {
    let mut hex = String::with_capacity(SESSION_TOKEN_HEX_LEN);
    for byte in token.0 {
        hex.push(HEX_DIGITS[usize::from(byte >> 4)] as char);
        hex.push(HEX_DIGITS[usize::from(byte & 0x0f)] as char);
    }
    Secret::new(hex)
}

/// Decodes a 64-character hexadecimal [`Secret`] back into a 256-bit [`SessionToken`].
#[must_use]
pub fn decode_session_token(secret: &Secret) -> Option<SessionToken> {
    let bytes = secret.expose().as_bytes();
    if bytes.len() != SESSION_TOKEN_HEX_LEN {
        return None;
    }
    let mut out = [0u8; 32];
    let (pairs, _) = bytes.as_chunks::<2>();
    for (slot, pair) in out.iter_mut().zip(pairs) {
        let hi = decode_hex_nibble(pair[0])?;
        let lo = decode_hex_nibble(pair[1])?;
        *slot = (hi << 4) | lo;
    }
    Some(SessionToken(out))
}

fn decode_hex_nibble(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

/// Strips control, invisible, and bidirectional characters and caps to `max_chars`
/// Unicode scalar values.
#[must_use]
pub fn sanitize_display_text(raw: &str, max_chars: usize) -> String {
    let mut out = String::new();
    let mut count = 0usize;
    for ch in raw.chars() {
        if count >= max_chars {
            break;
        }
        if ch.is_control() || is_bidi_control(ch) || !valid_display_character(ch) {
            continue;
        }
        out.push(ch);
        count += 1;
    }
    out.trim().to_owned()
}

/// Sanitizes an outbound client label sent in `Hello` to `MAX_CLIENT_LABEL_LEN` bytes.
#[must_use]
pub fn sanitize_client_label(raw: &str) -> String {
    let mut out = String::new();
    for ch in raw.chars() {
        if ch.is_control() || is_bidi_control(ch) {
            continue;
        }
        if out.len() + ch.len_utf8() > MAX_CLIENT_LABEL_LEN {
            break;
        }
        out.push(ch);
    }
    out.trim().to_owned()
}

/// Translates [`radovid_proto::GameTransport`] to [`gemdota_coordinator::GameTransport`].
#[must_use]
pub const fn map_game_transport(transport: WireTransport) -> GameTransport {
    match transport {
        WireTransport::TlsTcp => GameTransport::TlsTcp,
        WireTransport::Wss => GameTransport::Wss,
        WireTransport::Tcp => GameTransport::Tcp,
        WireTransport::Ws => GameTransport::Ws,
        WireTransport::Quic => GameTransport::Quic,
        WireTransport::WebTransport => GameTransport::WebTransport,
    }
}

/// Bidirectional index between protocol rulesets and coordinator modes/queues.
#[derive(Clone, Debug, Default)]
pub struct RulesetCatalog {
    queues_by_key: BTreeMap<(u8, bool), (RulesetId, Audience)>,
    ladder_by_mode: BTreeMap<u8, RulesetId>,
    /// `(ruleset_id, exact_fingerprint_match, is_lobby_default)` per mode discriminant.
    lobby_by_mode: BTreeMap<u8, (RulesetId, bool, bool)>,
    ruleset_to_queue: BTreeMap<RulesetId, Queue>,
    ruleset_to_mode: BTreeMap<RulesetId, Mode>,
    /// How many players need a seat before a lobby of the ruleset can start.
    lobby_minimum: BTreeMap<RulesetId, u8>,
}

impl RulesetCatalog {
    /// Builds a catalog from the rulesets advertised by a service.
    ///
    /// Rulesets whose `game_fingerprint` matches `expected_fingerprint` take
    /// priority; rulesets whose `game == "dotaoss"` serve as fallback so build
    /// mismatches still reach `GameVersionMismatch` -> `FaultKind::OtherBuild`.
    #[must_use]
    pub fn from_rulesets(rulesets: &[RulesetInfo], expected_fingerprint: u64) -> Self {
        let mut catalog = Self::default();
        for exact_only in [true, false] {
            for ruleset in rulesets {
                let matches_build = ruleset.game_fingerprint == expected_fingerprint;
                let matches_game = ruleset.game.eq_ignore_ascii_case(DOTAOSS_GAME_LABEL);
                if exact_only && !matches_build {
                    continue;
                }
                if !exact_only && (matches_build || !matches_game) {
                    continue;
                }
                let Some(mode) = mode_from_teams(&ruleset.teams) else {
                    continue;
                };
                catalog
                    .ruleset_to_mode
                    .entry(ruleset.id.clone())
                    .or_insert(mode);
                catalog
                    .lobby_minimum
                    .entry(ruleset.id.clone())
                    .or_insert(ruleset.lobby_min_players);
                let queue = Queue {
                    mode,
                    is_ranked: ruleset.rated,
                };
                catalog
                    .ruleset_to_queue
                    .entry(ruleset.id.clone())
                    .or_insert(queue);
                if !ruleset.audience.admits(AccountKind::Human) {
                    continue;
                }
                let mode_key = mode_discriminant(mode);
                if ruleset.rating_window.is_some() {
                    catalog
                        .queues_by_key
                        .entry((mode_key, ruleset.rated))
                        .or_insert_with(|| (ruleset.id.clone(), ruleset.audience));
                }
                if ruleset.rated {
                    catalog
                        .ladder_by_mode
                        .entry(mode_key)
                        .or_insert_with(|| ruleset.id.clone());
                } else {
                    let should_insert = match catalog.lobby_by_mode.get(&mode_key) {
                        None => true,
                        Some(&(_, prev_exact, prev_default)) => {
                            exact_only == prev_exact && ruleset.lobby_default && !prev_default
                        }
                    };
                    if should_insert {
                        catalog.lobby_by_mode.insert(
                            mode_key,
                            (ruleset.id.clone(), exact_only, ruleset.lobby_default),
                        );
                    }
                }
            }
        }
        catalog
    }

    /// Returns all matchmaking queues advertised for human players in stable order.
    #[must_use]
    pub fn available_queues(&self) -> Vec<Queue> {
        let mut queues = Vec::with_capacity(self.queues_by_key.len());
        for &(mode_key, is_ranked) in self.queues_by_key.keys() {
            if let Some(mode) = mode_from_discriminant(mode_key) {
                queues.push(Queue { mode, is_ranked });
            }
        }
        queues
    }

    /// Looks up the matchmaking `(RulesetId, Audience)` for `queue`.
    #[must_use]
    pub fn queue_ruleset(&self, queue: Queue) -> Option<(&RulesetId, Audience)> {
        self.queues_by_key
            .get(&(mode_discriminant(queue.mode), queue.is_ranked))
            .map(|(id, audience)| (id, *audience))
    }

    /// Looks up the rated leaderboard ruleset for `mode`.
    #[must_use]
    pub fn ladder_ruleset(&self, mode: Mode) -> Option<&RulesetId> {
        self.ladder_by_mode.get(&mode_discriminant(mode))
    }

    /// Looks up the custom lobby ruleset for `mode`.
    #[must_use]
    pub fn lobby_ruleset(&self, mode: Mode) -> Option<&RulesetId> {
        self.lobby_by_mode
            .get(&mode_discriminant(mode))
            .map(|(id, _, _)| id)
            .or_else(|| {
                self.queues_by_key
                    .get(&(mode_discriminant(mode), false))
                    .map(|(id, _)| id)
            })
    }

    /// Resolves a wire `RulesetId` back to its coordinator [`Queue`].
    #[must_use]
    pub fn queue_for_ruleset(&self, id: &RulesetId) -> Option<Queue> {
        self.ruleset_to_queue.get(id).copied()
    }

    /// Resolves a wire `RulesetId` back to its coordinator [`Mode`].
    #[must_use]
    pub fn mode_for_ruleset(&self, id: &RulesetId) -> Option<Mode> {
        self.ruleset_to_mode.get(id).copied()
    }
}

fn mode_from_teams(teams: &[u8]) -> Option<Mode> {
    if teams == SOLO_MID_TEAMS {
        Some(Mode::SoloMid)
    } else if teams == ALL_PICK_TEAMS {
        Some(Mode::AllPick)
    } else {
        None
    }
}

const fn mode_discriminant(mode: Mode) -> u8 {
    match mode {
        Mode::SoloMid => 0,
        Mode::AllPick => 1,
    }
}

const fn mode_from_discriminant(key: u8) -> Option<Mode> {
    match key {
        0 => Some(Mode::SoloMid),
        1 => Some(Mode::AllPick),
        _ => None,
    }
}

/// Translates [`AccountInfo`] into [`Me`] with sanitized display fields.
#[must_use]
pub fn translate_me(info: &AccountInfo) -> Me {
    Me {
        player: PlayerId(info.id.0),
        login: sanitize_display_text(&info.login, radovid_proto::MAX_LOGIN_LEN),
        nickname: sanitize_display_text(&info.nickname, MAX_NICKNAME_LEN),
    }
}

/// Translates a wire [`QueueEntry`] into [`Searching`].
#[must_use]
pub fn translate_queue_entry(entry: &QueueEntry, queue: Queue) -> Searching {
    Searching {
        queue,
        waited: Duration::from_millis(u64::from(entry.for_ms)),
        position: entry.position,
        waiting: entry.waiting,
        is_overloaded: entry.overloaded,
    }
}

/// Translates a wire [`Proposal`] into [`Offer`].
#[must_use]
pub fn translate_proposal(proposal: &Proposal, queue: Queue) -> Offer {
    Offer {
        offer: OfferId(u64::from(proposal.proposal.0)),
        queue,
        answer_within: Duration::from_millis(u64::from(proposal.accept_by_ms)),
        accepted: proposal.accepted,
        of: proposal.of,
    }
}

/// Validates and translates a multi-endpoint coordinator [`Handoff`] into an
/// [`Assignment`].
///
/// Fails closed if:
/// - `handoff.game_fingerprint != expected_fingerprint` (`FaultKind::OtherBuild`),
/// - `handoff.ticket` is all zeros (`FaultKind::ServiceFault`), or
/// - `handoff.endpoints` is empty, exceeds limits, or violates the
///   TLS-or-local-loopback rule (`FaultKind::ServiceFault`).
///
/// Returned assignments ALWAYS carry `key: Some(SeatKey(..))`.
pub fn translate_handoff(
    handoff: &Handoff,
    expected_fingerprint: u64,
    coordinator_is_local: bool,
    fallback_nickname: &str,
) -> Result<Assignment, Fault> {
    if handoff.game_fingerprint != expected_fingerprint {
        return Err(Fault::new(FaultKind::OtherBuild));
    }
    if handoff.ticket.0 == ZERO_TICKET {
        return Err(Fault::new(FaultKind::ServiceFault));
    }
    let address = GameAddress::told_endpoints(
        handoff
            .endpoints
            .iter()
            .map(|ep| (map_game_transport(ep.transport), ep.url.as_str())),
        coordinator_is_local,
    )
    .ok_or_else(|| Fault::new(FaultKind::ServiceFault))?;

    let seat_nick = handoff
        .seats
        .iter()
        .find(|seat| seat.slot == handoff.slot)
        .map(|seat| sanitize_display_text(&seat.nickname, MAX_NICKNAME_LEN))
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| sanitize_display_text(fallback_nickname, MAX_NICKNAME_LEN));

    Ok(Assignment {
        match_id: Some(MatchId(handoff.match_id.0)),
        address,
        nickname: seat_nick,
        key: Some(SeatKey(handoff.ticket.0)),
    })
}

/// Translates [`WireMatchResult`] for the authenticated `me` account.
#[must_use]
pub fn translate_match_result(result: &WireMatchResult, me: Option<PlayerId>) -> MatchOver {
    let my_seat = me.and_then(|id| {
        result
            .seats
            .iter()
            .find(|seat| seat.account == AccountId(id.0))
    });
    let is_won = my_seat.and_then(|seat| match result.outcome {
        Outcome::Winner { team } => Some(seat.team == team),
        Outcome::Draw | Outcome::Null => None,
    });
    let rating = my_seat.and_then(|seat| {
        let before = seat.before?;
        let after = seat.after?;
        Some([clamp_rating(before.rating), clamp_rating(after.rating)])
    });
    MatchOver {
        match_id: MatchId(result.match_id.0),
        is_won,
        rating,
    }
}

/// Translates a wire [`WireLeaderboardPage`] into [`LadderPage`].
#[must_use]
pub fn translate_leaderboard(page: &WireLeaderboardPage, mode: Mode) -> LadderPage {
    let group = match page.kind {
        AccountKind::Human => Group::Humans,
        AccountKind::Bot => Group::Bots,
    };
    LadderPage {
        mode,
        group,
        prefix: sanitize_display_text(&page.prefix, MAX_NICKNAME_LEN),
        rows: page.rows.iter().map(translate_ladder_row).collect(),
        own: page.own.as_ref().map(translate_ladder_row),
    }
}

fn translate_ladder_row(row: &WireLadderRow) -> LadderRow {
    LadderRow {
        player: PlayerId(row.account.0),
        rank: row.rank,
        nickname: sanitize_display_text(&row.nickname, MAX_NICKNAME_LEN),
        rating: clamp_rating(row.rating.rating),
        deviation: clamp_rating(row.rating.deviation),
        games: row.games,
        wins: row.wins,
        losses: row.losses,
    }
}

/// Translates [`PublicAccount`] into [`PlayerCard`], deduplicating per-mode entries while
/// preferring the active rated leaderboard ruleset for each mode.
#[must_use]
pub fn translate_player_card(account: &PublicAccount, catalog: &RulesetCatalog) -> PlayerCard {
    let nickname = sanitize_display_text(&account.nickname, MAX_NICKNAME_LEN);
    let mut by_mode: BTreeMap<u8, (bool, Mode, LadderRow)> = BTreeMap::new();
    for (ruleset, summary) in &account.ratings {
        let Some(mode) = catalog.mode_for_ruleset(ruleset) else {
            continue;
        };
        let preferred = catalog.ladder_ruleset(mode) == Some(ruleset);
        let key = mode_discriminant(mode);
        if by_mode
            .get(&key)
            .is_some_and(|&(prev_preferred, _, _)| prev_preferred || !preferred)
        {
            continue;
        }
        by_mode.insert(
            key,
            (
                preferred,
                mode,
                LadderRow {
                    player: PlayerId(account.id.0),
                    rank: summary.rank.unwrap_or(0),
                    nickname: nickname.clone(),
                    rating: clamp_rating(summary.rating.rating),
                    deviation: clamp_rating(summary.rating.deviation),
                    games: summary.games,
                    wins: summary.wins,
                    losses: summary.losses,
                },
            ),
        );
    }
    let ratings = by_mode
        .into_values()
        .map(|(_, mode, row)| (mode, row))
        .collect();
    PlayerCard {
        player: PlayerId(account.id.0),
        nickname,
        avatar: account.avatar.map(|v| AvatarVersion(v.0)),
        ratings,
    }
}

/// Translates raw bounded avatar deltas without performing any image decoding.
pub fn translate_avatars(changes: Vec<AvatarChange>) -> Result<Vec<AvatarDelta>, Fault> {
    let mut out = Vec::with_capacity(changes.len());
    for change in changes {
        let avatar = match change.avatar {
            None => None,
            Some(raw) => {
                let bytes = AvatarBytes::new(raw.data)
                    .ok_or_else(|| Fault::new(FaultKind::ServiceFault))?;
                Some(AvatarData {
                    version: AvatarVersion(raw.version.0),
                    bytes,
                })
            }
        };
        out.push(AvatarDelta {
            player: PlayerId(change.account.0),
            avatar,
        });
    }
    Ok(out)
}

/// Translates a wire [`WireLobbySummary`] into [`LobbyRow`].
#[must_use]
pub fn translate_lobby_row(
    summary: &WireLobbySummary,
    catalog: &RulesetCatalog,
) -> Option<LobbyRow> {
    let mode = catalog.mode_for_ruleset(&summary.ruleset)?;
    Some(LobbyRow {
        lobby: LobbyId(u64::from(summary.id.0)),
        name: sanitize_display_text(&summary.name, MAX_LOBBY_NAME_LEN),
        owner: sanitize_display_text(&summary.owner_nickname, MAX_NICKNAME_LEN),
        mode,
        members: summary.members,
        seats: summary.seats,
        is_locked: summary.locked,
    })
}

/// Translates a wire [`WireLobbyState`] into [`LobbyView`].
#[must_use]
pub fn translate_lobby_view(state: &WireLobbyState, catalog: &RulesetCatalog) -> LobbyView {
    let mode = catalog
        .mode_for_ruleset(&state.ruleset)
        .or_else(|| mode_from_teams(&state.teams))
        .unwrap_or(Mode::AllPick);
    LobbyView {
        lobby: LobbyId(u64::from(state.id.0)),
        owner: PlayerId(state.owner.0),
        terms: LobbyTerms {
            name: sanitize_display_text(&state.name, MAX_LOBBY_NAME_LEN),
            mode,
            password: None,
            has_bots: matches!(state.audience, Audience::Everyone | Audience::BotsOnly),
            has_cheats: state.cheats.unwrap_or(false),
        },
        is_locked: state.locked,
        has_cheat_option: state.cheats.is_some(),
        teams: state.teams.clone(),
        // The service refuses to start too early in any case.
        min_players: catalog
            .lobby_minimum
            .get(&state.ruleset)
            .copied()
            .unwrap_or_default(),
        members: state.members.iter().map(translate_lobby_member).collect(),
        starts_in: state
            .starting_in_ms
            .map(|ms| Duration::from_millis(u64::from(ms))),
    }
}

fn translate_lobby_member(member: &WireLobbyMember) -> LobbyMember {
    LobbyMember {
        player: PlayerId(member.account.0),
        nickname: sanitize_display_text(&member.nickname, MAX_NICKNAME_LEN),
        is_bot: member.kind == AccountKind::Bot,
        slot: (member.slot != LOBBY_NO_SLOT).then_some(member.slot),
        is_ready: member.ready,
    }
}

fn clamp_rating(value: f64) -> i32 {
    if !value.is_finite() {
        return 0;
    }
    value.clamp(-MAX_RATING_ABS, MAX_RATING_ABS).round() as i32
}

#[cfg(test)]
mod tests {
    use super::*;
    use radovid_proto::{GameEndpoint as WireEndpoint, MatchId as WireMatchId, SeatInfo, Ticket};

    #[test]
    fn session_token_hex_roundtrip_and_rejection() {
        let token = SessionToken([0x5a; 32]);
        let secret = encode_session_token(token);
        assert_eq!(secret.expose().len(), 64);
        assert_eq!(decode_session_token(&secret), Some(token));
        assert_eq!(decode_session_token(&Secret::new("short".into())), None);
        assert_eq!(decode_session_token(&Secret::new("g".repeat(64))), None);
    }

    #[test]
    fn handoff_validation_enforces_fingerprint_nonzero_ticket_and_endpoints() {
        let base_handoff = |endpoints: Vec<WireEndpoint>, ticket: [u8; 32], fp: u64| Handoff {
            match_id: WireMatchId(77),
            ruleset: RulesetId("solo_mid".into()),
            rated: false,
            game: "dotaoss".into(),
            endpoints,
            ticket: Ticket(ticket),
            slot: 0,
            team: 0,
            seats: vec![SeatInfo {
                slot: 0,
                team: 0,
                account: AccountId(1),
                nickname: "Alice".into(),
                kind: AccountKind::Human,
                rating: None,
                version: None,
            }],
            game_fingerprint: fp,
        };

        let remote_ep = vec![
            WireEndpoint {
                transport: WireTransport::TlsTcp,
                url: "tls://game.example.org:7420".into(),
            },
            WireEndpoint {
                transport: WireTransport::Wss,
                url: "wss://game.example.org:7421".into(),
            },
        ];
        let assigned = translate_handoff(
            &base_handoff(remote_ep.clone(), [0x11; 32], 42),
            42,
            false,
            "Bob",
        )
        .expect("valid remote handoff");
        assert_eq!(assigned.key, Some(SeatKey([0x11; 32])));
        assert_eq!(assigned.nickname, "Alice");
        assert_eq!(assigned.address.endpoints().len(), 2);

        // Wrong build fingerprint -> OtherBuild.
        assert_eq!(
            translate_handoff(
                &base_handoff(remote_ep.clone(), [0x11; 32], 99),
                42,
                false,
                "Bob"
            ),
            Err(Fault::new(FaultKind::OtherBuild))
        );

        // Zero ticket -> ServiceFault.
        assert_eq!(
            translate_handoff(&base_handoff(remote_ep, [0; 32], 42), 42, false, "Bob"),
            Err(Fault::new(FaultKind::ServiceFault))
        );

        // Empty endpoints -> ServiceFault.
        assert_eq!(
            translate_handoff(&base_handoff(Vec::new(), [0x11; 32], 42), 42, true, "Bob"),
            Err(Fault::new(FaultKind::ServiceFault))
        );

        // Plaintext loopback allowed ONLY when coordinator_is_local == true.
        let local_ep = vec![
            WireEndpoint {
                transport: WireTransport::Tcp,
                url: "tcp://127.0.0.1:7420".into(),
            },
            WireEndpoint {
                transport: WireTransport::Ws,
                url: "ws://127.0.0.1:7421".into(),
            },
        ];
        assert!(
            translate_handoff(
                &base_handoff(local_ep.clone(), [0x22; 32], 42),
                42,
                true,
                "Bob"
            )
            .is_ok()
        );
        assert_eq!(
            translate_handoff(&base_handoff(local_ep, [0x22; 32], 42), 42, false, "Bob"),
            Err(Fault::new(FaultKind::ServiceFault))
        );

        // Plaintext non-loopback always rejected even on local coordinator.
        let remote_plain = vec![WireEndpoint {
            transport: WireTransport::Ws,
            url: "ws://game.example.org:7421".into(),
        }];
        assert_eq!(
            translate_handoff(&base_handoff(remote_plain, [0x22; 32], 42), 42, true, "Bob"),
            Err(Fault::new(FaultKind::ServiceFault))
        );
    }

    #[test]
    fn sanitize_strips_controls_and_bidi_overrides() {
        let dirty = " \u{202e}Hero\x07\nName\u{200b} ";
        assert_eq!(sanitize_display_text(dirty, 20), "HeroName");
        assert_eq!(sanitize_display_text("abcdefghij", 4), "abcd");
    }

    #[test]
    fn lobby_default_ruleset_wins_over_earlier_non_default_and_canonicalizes_endpoints() {
        let rulesets = vec![
            RulesetInfo {
                id: RulesetId("all_pick_custom".into()),
                name: "All Pick Custom".into(),
                game: "dotaoss".into(),
                game_fingerprint: 42,
                teams: vec![5, 5],
                rated: false,
                info: Vec::new(),
                audience: Audience::Everyone,
                lobby_min_players: 2,
                lobby_default: false,
                games_per_account: radovid_proto::AccountGameLimit::Limited(2),
                rating_ruleset: None,
                rating_window: None,
            },
            RulesetInfo {
                id: RulesetId("all_pick_default".into()),
                name: "All Pick Default".into(),
                game: "dotaoss".into(),
                game_fingerprint: 42,
                teams: vec![5, 5],
                rated: false,
                info: Vec::new(),
                audience: Audience::Everyone,
                lobby_min_players: 2,
                lobby_default: true,
                games_per_account: radovid_proto::AccountGameLimit::Limited(2),
                rating_ruleset: None,
                rating_window: None,
            },
        ];
        let catalog = RulesetCatalog::from_rulesets(&rulesets, 42);
        assert_eq!(
            catalog.lobby_ruleset(Mode::AllPick),
            Some(&RulesetId("all_pick_default".into()))
        );

        let handoff = Handoff {
            match_id: WireMatchId(88),
            ruleset: RulesetId("solo_mid".into()),
            rated: false,
            game: "dotaoss".into(),
            endpoints: vec![WireEndpoint {
                transport: WireTransport::Wss,
                url: "WSS://game.example.org:7421/m".into(),
            }],
            ticket: Ticket([0x55; 32]),
            slot: 0,
            team: 0,
            seats: Vec::new(),
            game_fingerprint: 42,
        };
        let assigned = translate_handoff(&handoff, 42, false, "Alice").expect("valid handoff");
        assert_eq!(
            assigned.address.preferred(&[GameTransport::Wss]),
            Some("wss://game.example.org:7421/m")
        );
    }
}
