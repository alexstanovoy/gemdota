//! Structured coordinator faults without user-facing localized prose.
//!
//! The client translates [`FaultKind`] into localized UI tokens.

use std::{fmt, time::Duration};

/// Failure reported by a coordinator operation or session.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Fault {
    pub kind: FaultKind,
    pub retry_after: Option<Duration>,
}

impl Fault {
    #[must_use]
    pub const fn new(kind: FaultKind) -> Self {
        Self {
            kind,
            retry_after: None,
        }
    }

    #[must_use]
    pub const fn with_retry_after(kind: FaultKind, retry_after: Duration) -> Self {
        Self {
            kind,
            retry_after: Some(retry_after),
        }
    }
}

impl From<FaultKind> for Fault {
    fn from(kind: FaultKind) -> Self {
        Self::new(kind)
    }
}

impl fmt::Display for Fault {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?}", self.kind)?;
        if let Some(wait) = self.retry_after {
            write!(f, " (retry after {} ms)", wait.as_millis())?;
        }
        Ok(())
    }
}

impl std::error::Error for Fault {}

/// Machine-readable cause of a coordinator [`Fault`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FaultKind {
    BadAddress,
    Unavailable,
    Unreachable,
    NotTrusted,
    NotThisService,
    ServiceIsNewer,
    ServiceIsOlder,
    OtherBuild,
    Busy,
    Throttled,
    NotLoggedIn,
    BadCredentials,
    SessionEnded,
    Banned,
    LoginTaken,
    BadText,
    BadAvatar,
    AlreadyPlaying,
    NoSuchQueue,
    OfferGone,
    NoSuchLobby,
    LobbyFull,
    BadLobbyPassword,
    BadLobbyName,
    LobbyNameTaken,
    NotLobbyOwner,
    /// Fewer players have a seat than the rules of the lobby need, or its owner has none.
    TooFewPlayers,
    /// Somebody who has a seat is not ready.
    NotAllReady,
    /// The countdown runs, and nothing but its cancellation is taken.
    LobbyStarting,
    SeatTaken,
    /// The rules of the lobby have no cheats to turn on.
    NoCheats,
    NotAllowed,
    NotOffered,
    ServiceFault,
}

impl FaultKind {
    /// Returns `true` when automatic background reconnection should stop.
    #[must_use]
    pub const fn stops_reconnect(self) -> bool {
        matches!(
            self,
            Self::BadAddress
                | Self::Unavailable
                | Self::NotTrusted
                | Self::NotThisService
                | Self::ServiceIsNewer
                | Self::ServiceIsOlder
                | Self::BadCredentials
                | Self::SessionEnded
                | Self::Banned
                | Self::NotOffered
        )
    }

    /// Returns `true` when any cached session token for this service should be cleared.
    #[must_use]
    pub const fn clears_session(self) -> bool {
        matches!(
            self,
            Self::BadCredentials | Self::SessionEnded | Self::Banned
        )
    }
}
