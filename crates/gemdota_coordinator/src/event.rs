//! Events and reply payloads produced by a coordinator.
//!
//! All durations carried by events are relative so clients add them to their
//! own monotonic clock and tests stay deterministic.

use crate::{
    AvatarBytes, AvatarVersion, Fault, GameAddress, Group, LobbyId, LobbyTerms, MatchId, Mode,
    OfferId, PlayerId, Queue, RequestId, SeatKey, Secret,
};
use std::time::Duration;

/// Asynchronous notification or request reply emitted by a [`Coordinator`](crate::Coordinator).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    Welcome {
        name: String,
        queues: Vec<Queue>,
    },
    LoggedIn {
        me: Me,
        session: Secret,
    },
    Answered {
        request: RequestId,
        result: Result<Answer, Fault>,
    },
    Searching(Searching),
    SearchEnded {
        cooldown: Duration,
    },
    /// Ready-check offer; may be re-emitted as additional players accept.
    Offered(Offer),
    OfferFailed {
        offer: OfferId,
        still_searching: bool,
    },
    AwaitingServer {
        ahead: u32,
    },
    Assigned(Assignment),
    /// Ongoing match handoff reported on login or session resume (fills Reconnect/Abandon dock
    /// unless the client was actively waiting for a just-accepted match to start).
    ActiveMatch(Assignment),
    MatchOver(MatchOver),
    /// The lobby that the player is in, whenever anything of it changes.
    Lobby(LobbyView),
    LobbyLeft(LobbyId, LobbyEnd),
    /// Non-fatal fault (such as a rejected match handoff) that keeps the session alive.
    Notice(Fault),
    Ended(Fault),
}

/// Successful payload of [`Event::Answered`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Answer {
    Done,
    Ladder(LadderPage),
    Player(PlayerCard),
    Avatars(Vec<AvatarDelta>),
    Lobbies(Vec<LobbyRow>),
}

/// Authenticated caller summary.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Me {
    pub player: PlayerId,
    pub login: String,
    pub nickname: String,
}

/// Live matchmaking queue status.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Searching {
    pub queue: Queue,
    pub waited: Duration,
    pub position: u32,
    pub waiting: u32,
    pub is_overloaded: bool,
}

/// Open ready-check offer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Offer {
    pub offer: OfferId,
    pub queue: Queue,
    pub answer_within: Duration,
    pub accepted: u8,
    pub of: u8,
}

/// Match server handoff delivered when a game is ready to join.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Assignment {
    pub match_id: Option<MatchId>,
    pub address: GameAddress,
    pub nickname: String,
    /// Seat ticket required by a coordinator-launched match server; `None` for direct servers.
    pub key: Option<SeatKey>,
}

/// Post-match summary reported by the coordinator.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MatchOver {
    pub match_id: MatchId,
    pub is_won: Option<bool>,
    /// Optional `[before, after]` integer ratings for rated matches.
    pub rating: Option<[i32; 2]>,
}

/// One rated leaderboard page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LadderPage {
    pub mode: Mode,
    pub group: Group,
    pub prefix: String,
    pub rows: Vec<LadderRow>,
    pub own: Option<LadderRow>,
}

/// One ranked entry on a leaderboard or profile card.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LadderRow {
    pub player: PlayerId,
    pub rank: u32,
    pub nickname: String,
    pub rating: i32,
    pub deviation: i32,
    pub games: u32,
    pub wins: u32,
    pub losses: u32,
}

/// Public profile summary of one player.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlayerCard {
    pub player: PlayerId,
    pub nickname: String,
    pub avatar: Option<AvatarVersion>,
    pub ratings: Vec<(Mode, LadderRow)>,
}

/// Raw bounded avatar image bytes paired with their content version tag.
///
/// Clients must treat [`Self::bytes`] as untrusted image input and decode
/// defensively.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AvatarData {
    pub version: AvatarVersion,
    pub bytes: AvatarBytes,
}

/// One player's updated or cleared raw avatar in [`Answer::Avatars`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AvatarDelta {
    pub player: PlayerId,
    pub avatar: Option<AvatarData>,
}

/// Summary row of an open custom lobby.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LobbyRow {
    pub lobby: LobbyId,
    pub name: String,
    pub owner: String,
    pub mode: Mode,
    pub members: u8,
    pub seats: u8,
    pub is_locked: bool,
}

/// One member sitting in or spectating a custom lobby.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LobbyMember {
    pub player: PlayerId,
    pub nickname: String,
    pub is_bot: bool,
    pub slot: Option<u8>,
    pub is_ready: bool,
}

/// Full view of an open custom lobby.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LobbyView {
    pub lobby: LobbyId,
    pub owner: PlayerId,
    /// Its terms. A password is never told, only that there is one: see [`Self::is_locked`].
    pub terms: LobbyTerms,
    pub is_locked: bool,
    /// Whether its rules have cheats that the owner can turn on.
    pub has_cheat_option: bool,
    /// How many seats each team has. Slots count through the teams in this order.
    pub teams: Vec<u8>,
    /// How many players need a seat before the owner can start.
    pub min_players: u8,
    pub members: Vec<LobbyMember>,
    /// How long until the match starts, once the countdown runs.
    pub starts_in: Option<Duration>,
}

/// Why the player is in a lobby no longer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LobbyEnd {
    /// The player left it.
    Left,
    /// Its owner removed the player.
    Kicked,
    /// It is gone, for example because its owner left.
    Closed,
    /// Its countdown has ended, and the match that it becomes waits for a server.
    Started,
}
