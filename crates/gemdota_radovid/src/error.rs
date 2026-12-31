//! Exhaustive mapping from [`radovid_proto::Error`] to [`gemdota_coordinator::Fault`].

use gemdota_coordinator::{Fault, FaultKind};
use radovid_proto::{Error as WireError, PROTO_VERSION};
use std::time::Duration;

/// Translates a protocol-v27 wire error into a protocol-agnostic coordinator [`Fault`].
#[must_use]
pub fn map_error(error: &WireError) -> Fault {
    match error {
        WireError::ProtoMismatch { server } => {
            if *server > PROTO_VERSION {
                Fault::new(FaultKind::ServiceIsNewer)
            } else {
                Fault::new(FaultKind::ServiceIsOlder)
            }
        }
        WireError::Malformed | WireError::Internal => Fault::new(FaultKind::ServiceFault),
        WireError::NotLoggedIn => Fault::new(FaultKind::NotLoggedIn),
        WireError::AlreadyLoggedIn
        | WireError::Forbidden
        | WireError::AudienceMismatch
        | WireError::VersionRequired
        | WireError::VersionNotAllowed
        | WireError::VersionLimit => Fault::new(FaultKind::NotAllowed),
        WireError::TooManySessions
        | WireError::ServerStopping
        | WireError::TooManyLobbies
        | WireError::CustomMatchCapacity { .. }
        | WireError::LookupTooExpensive => Fault::new(FaultKind::Busy),
        WireError::QueueFull { retry_after_ms } => Fault::with_retry_after(
            FaultKind::Busy,
            Duration::from_millis(u64::from(*retry_after_ms)),
        ),
        WireError::RateLimited { retry_after_ms }
        | WireError::Throttled { retry_after_ms }
        | WireError::QueueCooldown { retry_after_ms } => Fault::with_retry_after(
            FaultKind::Throttled,
            Duration::from_millis(u64::from(*retry_after_ms)),
        ),
        WireError::BadCredentials => Fault::new(FaultKind::BadCredentials),
        WireError::BadSession => Fault::new(FaultKind::SessionEnded),
        WireError::Banned { .. } => Fault::new(FaultKind::Banned),
        WireError::LoginTaken => Fault::new(FaultKind::LoginTaken),
        WireError::BadLogin
        | WireError::BadNickname
        | WireError::WeakPassword
        | WireError::BadLeaderboardSearch
        | WireError::BadVersion => Fault::new(FaultKind::BadText),
        WireError::BadAvatar | WireError::BadAvatarBatch => Fault::new(FaultKind::BadAvatar),
        WireError::GameVersionMismatch { .. } => Fault::new(FaultKind::OtherBuild),
        WireError::UnknownRuleset | WireError::NoQueue | WireError::BadQueueAudiences => {
            Fault::new(FaultKind::NoSuchQueue)
        }
        WireError::UnknownProposal | WireError::ProposalExpired => Fault::new(FaultKind::OfferGone),
        WireError::UnknownLobby | WireError::NotInLobby { .. } => {
            Fault::new(FaultKind::NoSuchLobby)
        }
        WireError::LobbyFull => Fault::new(FaultKind::LobbyFull),
        WireError::SlotTaken => Fault::new(FaultKind::SeatTaken),
        WireError::BadLobbyName => Fault::new(FaultKind::BadLobbyName),
        WireError::LobbyNameTaken => Fault::new(FaultKind::LobbyNameTaken),
        WireError::NotLobbyOwner => Fault::new(FaultKind::NotLobbyOwner),
        WireError::LobbyNotFull => Fault::new(FaultKind::TooFewPlayers),
        WireError::NotAllReady => Fault::new(FaultKind::NotAllReady),
        WireError::Starting => Fault::new(FaultKind::LobbyStarting),
        WireError::NoCheats => Fault::new(FaultKind::NoCheats),
        WireError::BadLobbyPassword | WireError::LobbyPasswordRequired => {
            Fault::new(FaultKind::BadLobbyPassword)
        }
        WireError::TooManyGames { .. }
        | WireError::TooManyGamesFromSource { .. }
        | WireError::TooManyGamesFromIpv6Site { .. } => Fault::new(FaultKind::AlreadyPlaying),
        WireError::UnknownAccount
        | WireError::NoSuchMember
        | WireError::NotInQueue
        | WireError::NotInMatch
        | WireError::UnknownMatch
        | WireError::NoArtifact
        | WireError::ArtifactsNotKept
        | WireError::NoSoloStart
        | WireError::NoSuchSlot => Fault::new(FaultKind::NotOffered),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use radovid_proto::{LobbyId, UnixMs};

    #[test]
    fn maps_protocol_version_direction_and_retry_after() {
        assert_eq!(
            map_error(&WireError::ProtoMismatch {
                server: PROTO_VERSION + 1
            }),
            Fault::new(FaultKind::ServiceIsNewer)
        );
        assert_eq!(
            map_error(&WireError::ProtoMismatch {
                server: PROTO_VERSION - 1
            }),
            Fault::new(FaultKind::ServiceIsOlder)
        );
        assert_eq!(
            map_error(&WireError::RateLimited {
                retry_after_ms: 2500
            }),
            Fault::with_retry_after(FaultKind::Throttled, Duration::from_millis(2500))
        );
        assert_eq!(
            map_error(&WireError::QueueCooldown {
                retry_after_ms: 15_000
            }),
            Fault::with_retry_after(FaultKind::Throttled, Duration::from_millis(15_000))
        );
        assert_eq!(
            map_error(&WireError::QueueFull {
                retry_after_ms: 4000
            }),
            Fault::with_retry_after(FaultKind::Busy, Duration::from_millis(4000))
        );
    }

    #[test]
    fn maps_account_and_security_faults_accurately() {
        assert_eq!(
            map_error(&WireError::BadCredentials),
            Fault::new(FaultKind::BadCredentials)
        );
        assert_eq!(
            map_error(&WireError::BadSession),
            Fault::new(FaultKind::SessionEnded)
        );
        assert_eq!(
            map_error(&WireError::Banned {
                reason: "cheating".into(),
                until: Some(UnixMs(1234)),
            }),
            Fault::new(FaultKind::Banned)
        );
        assert_eq!(
            map_error(&WireError::LoginTaken),
            Fault::new(FaultKind::LoginTaken)
        );
        assert_eq!(
            map_error(&WireError::GameVersionMismatch { server: 99 }),
            Fault::new(FaultKind::OtherBuild)
        );
        assert_eq!(
            map_error(&WireError::BadAvatar),
            Fault::new(FaultKind::BadAvatar)
        );
        assert_eq!(
            map_error(&WireError::NotInLobby { lobby: LobbyId(7) }),
            Fault::new(FaultKind::NoSuchLobby)
        );
        assert_eq!(
            map_error(&WireError::Malformed),
            Fault::new(FaultKind::ServiceFault)
        );
    }

    #[test]
    fn every_refusal_about_a_lobby_has_a_reason_of_its_own() {
        for (error, kind) in [
            (WireError::UnknownLobby, FaultKind::NoSuchLobby),
            (WireError::LobbyFull, FaultKind::LobbyFull),
            (WireError::BadLobbyPassword, FaultKind::BadLobbyPassword),
            (
                WireError::LobbyPasswordRequired,
                FaultKind::BadLobbyPassword,
            ),
            (WireError::BadLobbyName, FaultKind::BadLobbyName),
            (WireError::LobbyNameTaken, FaultKind::LobbyNameTaken),
            (WireError::NotLobbyOwner, FaultKind::NotLobbyOwner),
            (WireError::LobbyNotFull, FaultKind::TooFewPlayers),
            (WireError::NotAllReady, FaultKind::NotAllReady),
            (WireError::Starting, FaultKind::LobbyStarting),
            (WireError::SlotTaken, FaultKind::SeatTaken),
            (WireError::NoCheats, FaultKind::NoCheats),
            (WireError::TooManyLobbies, FaultKind::Busy),
            (WireError::AudienceMismatch, FaultKind::NotAllowed),
        ] {
            assert_eq!(map_error(&error), Fault::new(kind), "{error:?}");
        }
    }
}
