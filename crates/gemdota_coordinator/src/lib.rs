//! Protocol-agnostic coordinator abstraction for accounts, matchmaking queues,
//! multi-endpoint match handoffs, leaderboards, profiles, raw bounded avatars,
//! and custom lobbies.
//!
//! This crate intentionally has zero external or workspace dependencies and
//! forbids `unsafe` code so it compiles cleanly on native and `wasm32` hosts.
//! Concrete coordinator implementations plug into [`Connector`] and
//! [`Coordinator`] without leaking protocol details into `gemdota_client`,
//! `gemdota_ui`, or `gemdota_present`.
//!
//! # Transport ownership
//!
//! A concrete [`Connector::open`] returns [`Opened`]:
//! - With `dial: Some(Dial { .. })`, the host opens and owns a binary message
//!   socket and forwards frames through [`Coordinator::receive`] and
//!   [`Coordinator::next_outgoing`].
//! - With `dial: None`, the coordinator either handles commands locally (such as
//!   [`Direct`] or test fixtures) or drives its own transport when
//!   [`Coordinator::poll`] is called.
//!
//! # Raw avatars
//!
//! Avatars cross this boundary strictly as raw bounded byte payloads
//! (`1..=MAX_AVATAR_BYTES`, tagged with a 32-byte SHA-256 [`AvatarVersion`]).
//! Image parsing and bomb defense belong exclusively in the client.

#![forbid(unsafe_code)]

#[cfg(all(gemdota_product, feature = "fixture"))]
compile_error!("DotaOSS product cannot contain test features");

pub mod address;
pub mod command;
pub mod desk;
pub mod direct;
pub mod event;
pub mod fault;
#[cfg(feature = "fixture")]
pub mod fixture;

pub use address::{
    GameAddress, GameEndpoint, GameTransport, MAX_ENDPOINT_URL_LEN, MAX_ENDPOINTS,
    NATIVE_TRANSPORTS, WEB_TRANSPORTS, is_loopback_address,
};
pub use command::{
    AVATAR_SIDE, AvatarBytes, AvatarQuery, AvatarVersion, Command, Group, LobbyId, LobbyTerms,
    MAX_AVATAR_BYTES, MatchId, Mode, OfferId, PlayerId, Queue, RequestId, SeatKey, Secret,
};
pub use desk::{
    Desk, DeskEvent, Errand, LinkEnd, LinkId, MAX_PENDING_REQUESTS, MAX_QUEUED_EVENTS, Target,
};
pub use direct::{Direct, Unavailable};
pub use event::{
    Answer, Assignment, AvatarData, AvatarDelta, Event, LadderPage, LadderRow, LobbyEnd,
    LobbyMember, LobbyRow, LobbyView, MatchOver, Me, Offer, PlayerCard, Searching,
};
pub use fault::{Fault, FaultKind};

use std::time::Duration;

/// Validation rule for one text field accepted by a coordinator.
#[derive(Clone, Copy, Debug)]
pub struct TextRule {
    /// Maximum accepted byte length.
    pub longest: usize,
    /// Predicate returning `true` when `text` satisfies the coordinator's rule.
    pub admits: fn(&str) -> bool,
    /// Localization token shown when validation fails.
    pub fault: &'static str,
}

impl TextRule {
    /// Returns `true` when `text` satisfies this rule.
    #[must_use]
    pub fn accepts(&self, text: &str) -> bool {
        (self.admits)(text)
    }
}

/// Credential and avatar rules of a coordinator that offers persistent accounts.
#[derive(Clone, Copy, Debug)]
pub struct AccountRules {
    pub login: TextRule,
    pub password: TextRule,
    pub has_avatar: bool,
}

/// Matchmaking and social surfaces offered by a coordinator.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Features {
    pub queues: bool,
    pub ladder: bool,
    pub lobbies: bool,
}

/// Static description of one kind of coordinator registered with the client.
///
/// Descriptors are compared by their stable [`Self::id`], which is also stored
/// in the player's accounts file.
#[derive(Debug)]
pub struct Descriptor {
    /// Stable identifier persisted in the accounts file. Never changes after release.
    pub id: &'static str,
    /// Localization token describing what profiles on this coordinator offer.
    pub offers: &'static str,
    /// Nickname rule for players on this coordinator.
    pub nickname: TextRule,
    /// Account rules, or `None` for direct match servers without accounts.
    pub account: Option<AccountRules>,
    /// Supported coordinator features.
    pub features: Features,
}

impl PartialEq for Descriptor {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id
    }
}

impl Eq for Descriptor {}

/// Binary WebSocket control endpoint for a host-managed coordinator socket.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Dial {
    pub url: String,
    pub max_message_bytes: usize,
}

/// A newly opened coordinator session and optional host-managed socket target.
pub struct Opened {
    pub session: Box<dyn Coordinator>,
    /// Socket target for the host to dial, or `None` if no host-managed socket is needed.
    pub dial: Option<Dial>,
}

/// Factory for one kind of coordinator plugged into the client by a host.
pub trait Connector: Send {
    fn descriptor(&self) -> &'static Descriptor;
    fn open(&self, address: &str, nickname: &str) -> Result<Opened, Fault>;
}

/// One live conversation with a coordinator.
///
/// Pure protocol translators leave [`Self::poll`] at its default no-op and
/// exchange frames via [`Self::receive`] and [`Self::next_outgoing`].
/// Implementations that drive their own transport or local schedule can override
/// [`Self::poll`] and return `dial: None` from [`Connector::open`].
pub trait Coordinator: Send {
    fn submit(&mut self, request: RequestId, command: Command) -> Result<(), Fault>;

    /// Delivers one complete binary message from the host-managed socket.
    /// Returning an error ends the session with that fault.
    fn receive(&mut self, message: &[u8]) -> Result<(), Fault>;

    /// Advances time-sensitive or self-driven transport state at monotonic time `at`.
    fn poll(&mut self, _at: Duration) {}

    /// Updates the local player nickname in place without reconnecting.
    fn set_nickname(&mut self, _nickname: &str) {}

    fn next_outgoing(&mut self) -> Option<Vec<u8>>;
    fn next_event(&mut self) -> Option<Event>;
}
