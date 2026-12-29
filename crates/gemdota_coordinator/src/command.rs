//! Commands sent from the client to a coordinator and their value types.

use std::fmt;

/// Maximum raw byte length of an uploaded or downloaded avatar payload (48 KiB).
pub const MAX_AVATAR_BYTES: usize = 48 * 1024;

/// Expected square side length of decoded avatar images, in pixels.
pub const AVATAR_SIDE: u32 = 256;

/// Correlation identifier for one command submitted to a [`Coordinator`](crate::Coordinator).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct RequestId(pub u32);

/// Identifier of an open match ready-check offer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct OfferId(pub u64);

/// Identifier of a coordinator-managed match.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct MatchId(pub u64);

/// Identifier of a player account on a coordinator.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PlayerId(pub u64);

/// Identifier of a custom lobby hosted on a coordinator.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct LobbyId(pub u64);

/// Matchmaking or lobby game mode.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Mode {
    AllPick,
    SoloMid,
}

/// One matchmaking queue selector.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Queue {
    pub mode: Mode,
    pub is_ranked: bool,
}

/// Leaderboard player category.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Group {
    Humans,
    Bots,
}

/// Secret string (password or session token) redacted in [`fmt::Debug`].
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Secret(String);

impl Secret {
    #[must_use]
    pub fn new(text: String) -> Self {
        Self(text)
    }

    #[must_use]
    pub fn expose(&self) -> &str {
        &self.0
    }

    /// Mutable access for in-place text entry widgets.
    pub fn expose_mut(&mut self) -> &mut String {
        &mut self.0
    }

    /// Number of Unicode scalar values, used to render masked bullets without exposing content.
    #[must_use]
    pub fn char_count(&self) -> usize {
        self.0.chars().count()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret")
    }
}

/// 256-bit seat ticket accepted by an assigned game server; redacted in [`fmt::Debug`].
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct SeatKey(pub [u8; 32]);

impl fmt::Debug for SeatKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SeatKey")
    }
}

/// 256-bit SHA-256 content version tag of a raw avatar payload.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct AvatarVersion(pub [u8; 32]);

/// Conditional avatar fetch entry for [`Command::Avatars`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AvatarQuery {
    pub player: PlayerId,
    /// Already-cached version tag, or `None` to fetch unconditionally.
    pub cached: Option<AvatarVersion>,
}

impl AvatarQuery {
    #[must_use]
    pub const fn unconditional(player: PlayerId) -> Self {
        Self {
            player,
            cached: None,
        }
    }
}

/// Configuration of a coordinator-managed custom lobby.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LobbyTerms {
    pub name: String,
    pub mode: Mode,
    pub password: Option<Secret>,
    pub has_bots: bool,
    pub has_cheats: bool,
}

/// Action requested from a coordinator.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Command {
    Register {
        login: String,
        password: Secret,
        nickname: String,
    },
    LogIn {
        login: String,
        password: Secret,
    },
    Resume(Secret),
    LogOut,
    ChangeNickname(String),
    ChangePassword {
        current: Secret,
        new: Secret,
    },
    /// Upload raw avatar image bytes (`1..=MAX_AVATAR_BYTES`); the coordinator performs no decoding.
    SetAvatar(Vec<u8>),
    RemoveAvatar,
    DeleteAccount {
        password: Secret,
    },
    Search {
        queue: Queue,
        allows_bots: bool,
    },
    CancelSearch,
    Answer {
        offer: OfferId,
        accepts: bool,
    },
    ReturnTo(MatchId),
    Ladder {
        mode: Mode,
        group: Group,
        prefix: String,
    },
    Player(PlayerId),
    Avatars(Vec<AvatarQuery>),
    Lobbies {
        search: String,
    },
    CreateLobby(LobbyTerms),
    ChangeLobby(LobbyTerms),
    JoinLobby {
        lobby: LobbyId,
        password: Option<Secret>,
    },
    TakeSlot(Option<u8>),
    SetReady(bool),
    Kick(PlayerId),
    LeaveLobby,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secrets_and_seat_keys_are_redacted_in_debug() {
        let login = Command::LogIn {
            login: "june".into(),
            password: Secret::new("correct horse battery staple".into()),
        };
        assert!(!format!("{login:?}").contains("horse"));

        let key = SeatKey([0xab; 32]);
        assert_eq!(format!("{key:?}"), "SeatKey");
        assert!(!format!("{key:?}").contains("171"));
    }
}
