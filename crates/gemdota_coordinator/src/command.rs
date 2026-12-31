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

/// Validated raw avatar payload (`1..=MAX_AVATAR_BYTES`) with length-only [`fmt::Debug`].
///
/// The coordinator crate performs no image decoding; callers supply raw image bytes
/// and clients decode defensively.
#[derive(Clone, PartialEq, Eq)]
pub struct AvatarBytes(Vec<u8>);

impl AvatarBytes {
    /// Wraps raw avatar bytes when non-empty and within [`MAX_AVATAR_BYTES`].
    #[must_use]
    pub fn new(bytes: Vec<u8>) -> Option<Self> {
        (1..=MAX_AVATAR_BYTES)
            .contains(&bytes.len())
            .then_some(Self(bytes))
    }

    #[must_use]
    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.0.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    #[must_use]
    pub fn into_bytes(self) -> Vec<u8> {
        self.0
    }
}

impl fmt::Debug for AvatarBytes {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "AvatarBytes({} bytes)", self.0.len())
    }
}

/// Conditional avatar fetch entry for [`Command::Avatars`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AvatarQuery {
    pub player: PlayerId,
    /// Already-cached version tag, or `None` to fetch unconditionally.
    pub cached: Option<AvatarVersion>,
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
    SetAvatar(AvatarBytes),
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
    /// Opens a lobby and takes a seat in it.
    CreateLobby(LobbyTerms),
    /// Replaces all terms of the own lobby but its name, which stays. No password opens it to
    /// everybody, and everybody has to get ready again. Cheats come last: an answer of
    /// [`FaultKind::NoCheats`](crate::FaultKind::NoCheats) means that all the other terms hold.
    ChangeLobby(LobbyTerms),
    /// Turns the cheats of the own lobby on or off, and leaves its other terms as they are, also a
    /// password that is not known here. Everybody has to get ready again.
    SetCheats(bool),
    JoinLobby {
        lobby: LobbyId,
        password: Option<Secret>,
    },
    /// Takes a free seat, or gets up and stays in the lobby without one.
    TakeSlot(Option<u8>),
    /// Tells the others whether the player is ready. The owner who is starts the countdown, and
    /// one who is not any more ends it.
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

    #[test]
    fn avatar_bytes_enforces_size_bounds_and_redacts_debug() {
        assert_eq!(AvatarBytes::new(Vec::new()), None);
        assert_eq!(AvatarBytes::new(vec![0; MAX_AVATAR_BYTES + 1]), None);

        let exact = AvatarBytes::new(vec![0xab; MAX_AVATAR_BYTES]).expect("exact upper bound");
        assert_eq!(exact.len(), MAX_AVATAR_BYTES);
        assert!(!exact.is_empty());

        let small = AvatarBytes::new(vec![0xde, 0xad, 0xbe, 0xef]).expect("valid bytes");
        assert_eq!(small.as_bytes(), &[0xde, 0xad, 0xbe, 0xef]);
        let cmd = Command::SetAvatar(small.clone());
        let formatted = format!("{cmd:?}");
        assert_eq!(formatted, "SetAvatar(AvatarBytes(4 bytes))");
        assert!(!formatted.contains("222"));
        assert_eq!(small.into_bytes(), vec![0xde, 0xad, 0xbe, 0xef]);
    }
}
