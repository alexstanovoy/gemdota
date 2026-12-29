#![deny(clippy::float_arithmetic)]
//! Adapter for dotaoss's session and replay APIs. Socket and replay code in that
//! dependency must stay out of the engine's feature graph.
mod framing;
mod held;
mod lobby;
mod local;
mod replay;
#[cfg(feature = "snapshot")]
pub mod synthetic;

pub use held::{Farewell, FarewellStep, HeldSeat, Redials};
pub use lobby::{LobbyMode, LobbySettings, MAX_LOBBY_TEXT};
pub use local::{LocalConfig, PreparedLocalMatch};

use dotaoss_client_sdk::{
    Ingested, IssueError, IssuedOrder, Lobby, Seat, SessionError, SessionOptions, SubmitError,
};
use dotaoss_core::admission::{Verdict, scan_legality};
use dotaoss_proto::{
    ClientMsg, CodecError, LobbySlot, OutgoingOrder, PREAMBLE_LEN, PreambleError,
    REPLAY_HEADER_LEN, RejectReason, ReplayHeaderError, ReplayIdCounts, Role, SeatIdentity,
    SeatKey, ServerMsg, SlotId, WireRevision, check_replay_header, encode_frame_to_vec,
};
use framing::Framing;
use gemdota2_engine::api::{
    AppError, AssetEvent, Authority, ClientApp, Control, Input, Instant, LobbyView, MatchSnapshot,
    Outcome, PauseRight, Perspective, Perspectives, PurchaseAvailability, Quote, QuoteParts,
    RoutedOrder, SessionPort, Start, Tick, TickContext, Timeline, TimingError, Update, WorldError,
};
use std::sync::Arc;

/// Current simulation/wire build identifier required by the 40-byte preamble.
pub const WIRE_BUILD_ID: [u8; 32] = dotaoss_core::BUILD_ID;

/// The largest recording that is opened. An hour of play takes some 100 MiB.
pub const MAX_RECORDING_BYTES: u64 = 256 << 20;

/// Refuses a recording by its size, which a host knows before it reads the file.
pub fn check_recording_size(bytes: u64) -> Result<(), MatchError> {
    if bytes > MAX_RECORDING_BYTES {
        return Err(MatchError::RecordingTooLarge);
    }
    Ok(())
}

/// Byte length of the leading `.drp` replay header inspected by [`inspect_recording_preamble`].
pub const RECORDING_HEADER_LEN: usize = REPLAY_HEADER_LEN;

/// Result of inspecting the 56-byte replay header at the start of a local `.drp` recording.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecordingCompatibility {
    Compatible,
    DifferentBuild,
    InvalidHeader,
}

/// Inspect the leading bytes of a `.drp` recording file (the 56-byte replay header)
/// to determine whether it is compatible with the current wire revision and ID tables
/// without unpacking the file.
#[must_use]
pub fn inspect_recording_preamble(head: &[u8]) -> RecordingCompatibility {
    let Some(raw) = head.get(..REPLAY_HEADER_LEN) else {
        return RecordingCompatibility::InvalidHeader;
    };
    let Ok(arr): Result<&[u8; REPLAY_HEADER_LEN], _> = raw.try_into() else {
        return RecordingCompatibility::InvalidHeader;
    };
    match check_replay_header(arr, WireRevision::CURRENT, ReplayIdCounts::CURRENT) {
        Ok(_) => RecordingCompatibility::Compatible,
        Err(
            ReplayHeaderError::IncompatibleRevision { .. } | ReplayHeaderError::UnknownIds { .. },
        ) => RecordingCompatibility::DifferentBuild,
        Err(ReplayHeaderError::BadMagic(_)) => RecordingCompatibility::InvalidHeader,
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Fault {
    ExpectedWelcome,
    NotSeated,
    /// The server knows nothing of the seat that was to be taken back, and gave out another one.
    AnotherSeat,
    IncompleteTick,
    Timing(TimingError),
    Session(SessionError),
    Illegal(RejectReason),
    Issue(IssueError),
}

impl Fault {
    fn from_issue(err: IssueError) -> Self {
        match err {
            IssueError::Refused(reason) => Self::Illegal(reason),
            IssueError::NotSeated => Self::NotSeated,
            IssueError::NoBaseline => Self::IncompleteTick,
            other => Self::Issue(other),
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum MatchError {
    Length,
    PreambleLength {
        got: usize,
    },
    Preamble(PreambleError),
    Codec(CodecError),
    App(AppError<Fault>),
    World(WorldError),
    Io(String),
    Local(String),
    NoMatchStart,
    NoOpeningSnapshot,
    RecordingTooLarge,
    /// The file ends within the recording, as one does that was not copied whole.
    RecordingCutShort,
    WrongLink,
    /// The server has not let go yet of the connection that broke. It is to be asked again.
    SeatHeld,
}

impl MatchError {
    /// Whether what the player asked for was turned down before any server heard of it.
    #[must_use]
    pub fn is_denial(&self) -> bool {
        matches!(
            self,
            Self::App(AppError::Input(_) | AppError::Session(Fault::Illegal(_)))
        )
    }

    /// Whether the server has no seat for the player, which asking again does not change.
    #[must_use]
    pub fn is_turned_away(&self) -> bool {
        matches!(
            self,
            Self::App(AppError::Session(
                Fault::AnotherSeat | Fault::Session(SessionError::Refused(_))
            ))
        )
    }
}

impl std::fmt::Display for MatchError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Length => f.write_str("malformed wire frame length"),
            Self::PreambleLength { got } => {
                write!(
                    f,
                    "expected {PREAMBLE_LEN}-byte build preamble, got {got} bytes"
                )
            }
            Self::Preamble(err) => write!(f, "wire preamble: {err}"),
            Self::Codec(err) => write!(f, "codec: {err:?}"),
            Self::App(_) if self.is_turned_away() => f.write_str("the server has no seat for you"),
            Self::App(err) => write!(f, "app: {err:?}"),
            Self::World(err) => write!(f, "world: {err:?}"),
            Self::Io(msg) => f.write_str(msg),
            Self::Local(msg) => write!(f, "local match: {msg}"),
            Self::NoMatchStart => f.write_str("replay missing MatchStart record"),
            Self::NoOpeningSnapshot => f.write_str("replay missing opening snapshot"),
            Self::RecordingTooLarge => {
                write!(
                    f,
                    "the file is larger than {} MiB",
                    MAX_RECORDING_BYTES >> 20
                )
            }
            Self::RecordingCutShort => f.write_str("the file ends within the recording"),
            Self::WrongLink => f.write_str("network frame delivered to non-network match"),
            Self::SeatHeld => f.write_str("your seat is still taken by a connection that broke"),
        }
    }
}

impl std::error::Error for MatchError {}

impl From<AppError<Fault>> for MatchError {
    fn from(error: AppError<Fault>) -> Self {
        Self::App(error)
    }
}

impl From<WorldError> for MatchError {
    fn from(error: WorldError) -> Self {
        Self::World(error)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SessionKind {
    Network,
    Recorded {
        first: Tick,
        last: Tick,
        seat: Option<SlotId>,
    },
}

pub struct Session {
    kind: SessionKind,
    initial_perspective: Perspective,
    lobby: Lobby,
    seat: Option<Seat>,
    rejoin: Option<SeatKey>,
    /// The seat that is to be taken back, and no other.
    returns_to: Option<SeatKey>,
}

impl Default for Session {
    fn default() -> Self {
        Self::network()
    }
}

impl Session {
    #[must_use]
    pub fn network() -> Self {
        Self {
            kind: SessionKind::Network,
            initial_perspective: Perspective::Spectator,
            lobby: Lobby::default(),
            seat: None,
            rejoin: None,
            returns_to: None,
        }
    }

    /// A session that takes back a seat in a match that has begun.
    #[must_use]
    pub fn returning(key: SeatKey) -> Self {
        Self {
            returns_to: Some(key),
            ..Self::network()
        }
    }

    #[must_use]
    pub fn watching(timeline: Timeline, perspective: Perspective) -> Self {
        Self::watching_with_seat(timeline, perspective, None)
    }

    /// Watch a recorded match from a player seat's perspective (preserving player rendering while
    /// retaining local replay transport controls).
    #[must_use]
    pub fn watching_as_seat(timeline: Timeline, perspective: Perspective, seat: SlotId) -> Self {
        Self::watching_with_seat(timeline, perspective, Some(seat))
    }

    fn watching_with_seat(
        timeline: Timeline,
        perspective: Perspective,
        seat: Option<SlotId>,
    ) -> Self {
        let kind = match timeline {
            Timeline::Arrival => SessionKind::Network,
            Timeline::Recorded { first, last } => SessionKind::Recorded { first, last, seat },
        };
        Self {
            kind,
            initial_perspective: perspective,
            lobby: Lobby::default(),
            seat: Some(Seat::watching(SessionOptions::default())),
            rejoin: None,
            returns_to: None,
        }
    }

    /// Server-minted rejoin key received in `ServerMsg::Welcome::rejoin`.
    /// The key to greet the server with again: that of the seat, also while the server has yet to give
    /// it back.
    #[must_use]
    pub fn rejoin_key(&self) -> Option<SeatKey> {
        self.rejoin.or(self.returns_to)
    }

    /// The key of the seat in a match that goes on. A lobby gives its seats to whoever asks next, and
    /// a match that is over has none to come back to.
    #[must_use]
    pub fn running_seat(&self) -> Option<SeatKey> {
        let session = self.seat.as_ref()?.session()?;
        let is_on = session.slot().is_some() && session.ended().is_none();
        self.rejoin.filter(|_| is_on)
    }

    /// Take the key that the server gave out with a seat. A match that has begun gives its seats only to
    /// who has the key, so another one is of another match. Who watches has no seat, and is told of a key
    /// that opens nothing: a server with reserved seats turns away whoever comes back with it.
    fn take_key(&mut self, slot: Option<SlotId>, key: SeatKey) -> Result<(), Fault> {
        let key = slot.map(|_| key);
        let expected = self.returns_to.or_else(|| self.running_seat());
        if expected.is_some() && expected != key {
            return Err(Fault::AnotherSeat);
        }
        self.rejoin = key.or(self.rejoin);
        Ok(())
    }

    #[must_use]
    pub fn seat_identity(&self, seat: SlotId) -> Option<&SeatIdentity> {
        self.seat.as_ref()?.seat_identity(seat)
    }

    fn sync_lobby_slot_identity(&mut self, identity: &SeatIdentity) {
        let role = Some(if identity.bot {
            Role::Bot
        } else {
            Role::Player
        });
        if let Some(row) = self
            .lobby
            .slots
            .iter_mut()
            .find(|row| row.slot == identity.slot)
        {
            row.name.clone_from(&identity.name);
            row.role = role;
        }
    }

    fn sync_roster_from_picks(&mut self, picks: &[dotaoss_proto::Pick]) {
        for pick in picks {
            let identity = self.seat.as_ref().and_then(|s| s.seat_identity(pick.slot));
            if let Some(row) = self
                .lobby
                .slots
                .iter_mut()
                .find(|row| row.slot == pick.slot)
            {
                row.hero = Some(pick.hero);
                row.ready = true;
                if let Some(identity) = identity {
                    row.name.clone_from(&identity.name);
                    row.role = Some(if identity.bot {
                        Role::Bot
                    } else {
                        Role::Player
                    });
                }
            } else {
                let (name, role) = if let Some(identity) = identity {
                    (
                        identity.name.clone(),
                        Some(if identity.bot {
                            Role::Bot
                        } else {
                            Role::Player
                        }),
                    )
                } else {
                    (
                        format!("Player {}", usize::from(pick.slot.index()) + 1),
                        Some(Role::Player),
                    )
                };
                self.lobby.slots.push(LobbySlot {
                    slot: pick.slot,
                    team: pick.team,
                    name,
                    role,
                    hero: Some(pick.hero),
                    ready: true,
                });
            }
        }
        self.lobby.slots.sort_by_key(|row| row.slot);
    }

    fn welcome(&mut self, message: &ServerMsg) -> Result<(), Fault> {
        match message {
            ServerMsg::Welcome { slot, rejoin, .. } => {
                self.take_key(*slot, *rejoin)?;
                self.lobby.observe(message);
            }
            ServerMsg::Refused { reason } => {
                return Err(Fault::Session(SessionError::Refused(*reason)));
            }
            _ => return Err(Fault::ExpectedWelcome),
        }
        self.seat = Some(match self.lobby.seated() {
            Some(seated) => Seat::new(seated, SessionOptions::default()),
            None => Seat::watching(SessionOptions::default()),
        });
        Ok(())
    }
}

impl SessionPort for Session {
    type Error = Fault;

    fn authority(&self) -> Authority {
        match self.kind {
            SessionKind::Recorded { first, last, seat } => Authority {
                seat,
                pause: PauseRight::Local,
                rate: true,
                seek: Some((first, last)),
                perspectives: Perspectives::ALL,
            },
            SessionKind::Network => match &self.seat {
                None => Authority {
                    seat: None,
                    pause: PauseRight::Denied,
                    rate: false,
                    seek: None,
                    perspectives: Perspectives::NONE,
                },
                Some(seat) => match seat.seated() {
                    Some(seated) => {
                        let team = seat.session().map(|s| s.team()).or_else(|| {
                            self.lobby
                                .slots
                                .iter()
                                .find(|s| s.slot == seated.slot)
                                .map(|s| s.team)
                        });
                        Authority {
                            seat: Some(seated.slot),
                            pause: PauseRight::Request,
                            rate: false,
                            seek: None,
                            perspectives: team.map_or(Perspectives::NONE, |t| {
                                Perspectives::of(Perspective::Team(t))
                            }),
                        }
                    }
                    None => Authority {
                        seat: None,
                        pause: PauseRight::Denied,
                        rate: false,
                        seek: None,
                        perspectives: Perspectives::ALL,
                    },
                },
            },
        }
    }

    fn lobby(&self) -> LobbyView<'_> {
        LobbyView {
            same_heroes: self.lobby.same_heroes,
            connection: self.seat.as_ref().and_then(Seat::seated).map(|s| s.player),
            slot: self.lobby.slot,
            seats: &self.lobby.slots,
            heroes: &self.lobby.heroes,
            pick: &self.lobby.pick,
        }
    }

    fn ingest(&mut self, message: ServerMsg) -> Result<Update, Fault> {
        if matches!(message, ServerMsg::Ping) {
            return Ok(Update::Ping);
        }
        // What the enemy can cast is told ahead of the tick, for bots. Once a cheat has put the
        // seat on the other side, it is told for a side that the session does not know of before
        // that tick. Nothing here shows it.
        if matches!(message, ServerMsg::WorkshopCastability(_)) {
            return Ok(Update::Other);
        }
        if self.seat.is_none() {
            self.welcome(&message)?;
        }
        let start = if let ServerMsg::MatchStart { info } = &message {
            Some((
                info.tick_rate().map_err(|e| Fault::Timing(e.into()))?,
                info.map,
                info.rules.preset,
                info.rules.objectives,
                info.rules.pregame_ticks.count(),
                info.match_id,
                info.picks.clone(),
            ))
        } else {
            None
        };
        let seat = self.seat.as_mut().ok_or(Fault::NotSeated)?;
        let result = seat
            .ingest(message, &mut ())
            .map_err(|e| Fault::Session(e.into()))?;
        let has_session = seat.session().is_some();
        Ok(match result {
            Ingested::Passed(msg) => match *msg {
                ServerMsg::Welcome { slot, rejoin, .. } if has_session => {
                    self.take_key(slot, rejoin)?;
                    Update::Resume
                }
                ServerMsg::Welcome { slot, rejoin, .. } => {
                    self.take_key(slot, rejoin)?;
                    self.lobby.observe(&msg);
                    Update::Lobby
                }
                ServerMsg::LobbyState { .. } => {
                    self.lobby.observe(&msg);
                    Update::Lobby
                }
                ServerMsg::SeatIdentity(identity) => {
                    self.sync_lobby_slot_identity(&identity);
                    Update::Other
                }
                ServerMsg::OrderReceived { seq, tick, .. } if has_session => Update::Receipt {
                    seq,
                    earliest: tick,
                },
                ServerMsg::Heard(heard) => Update::Heard(heard),
                ServerMsg::Ping => Update::Ping,
                _ => Update::Other,
            },
            Ingested::Started { slot, team } => {
                let (rate, map, preset, objectives, pregame, match_id, picks) =
                    start.ok_or(Fault::ExpectedWelcome)?;
                self.sync_roster_from_picks(&picks);
                let perspective = match slot {
                    Some(_) => Perspective::Team(team),
                    None => self.initial_perspective,
                };
                let timeline = match self.kind {
                    SessionKind::Network => Timeline::Arrival,
                    SessionKind::Recorded { first, last, .. } => Timeline::Recorded { first, last },
                };
                Update::Start(Start {
                    match_id,
                    map,
                    preset,
                    objectives,
                    rate,
                    perspective,
                    pregame,
                    timeline,
                })
            }
            Ingested::Tick { .. } | Ingested::Resumed { .. } => {
                let session = seat.session().ok_or(Fault::IncompleteTick)?;
                let record = session.current_arc().ok_or(Fault::IncompleteTick)?;
                let scan = record
                    .view
                    .viewer
                    .and_then(|team| session.scan(team))
                    .map(|side| gemdota2_engine::api::ScanState {
                        charges: side.charges,
                        available: matches!(scan_legality(Some(side)), Verdict::Legal),
                    });
                Update::Complete {
                    scan,
                    view: Arc::new(record.view.clone()),
                    events: record.events.clone(),
                }
            }
            Ingested::Paused { tick, .. } => Update::Paused(tick),
            Ingested::Rejected { seq, reason } => Update::Rejected { seq, reason },
            Ingested::Over { winner, .. } => Update::End(Outcome::Finished(winner)),
            Ingested::Aborted { reason, .. } => Update::End(Outcome::Aborted(reason)),
            Ingested::Unheard => Update::Other,
        })
    }

    fn quotes<'a>(
        &'a self,
        view: &'a dotaoss_proto::WorldView,
        seat: SlotId,
    ) -> Option<impl Fn(dotaoss_proto::ItemId) -> Quote + 'a> {
        use dotaoss_client_sdk::shop::{Buyer, PurchaseAvailability as ClientAvailability};
        let session = self.seat.as_ref()?.session()?;
        let player = view.player(seat)?;
        if view.viewer.is_some_and(|viewer| viewer != player.team) {
            return None;
        }
        let buyer = Buyer::for_view(view, seat, session.statics())?;
        let access = buyer.access();
        Some(move |id| match buyer.quote(id) {
            Some(quoted) => Quote {
                gold: quoted.gold,
                recipe_gold: quoted.recipe_gold,
                parts: QuoteParts::from_slice(quoted.parts.as_slice()),
                access: quoted.access,
                availability: match quoted.availability {
                    ClientAvailability::Available => PurchaseAvailability::Available,
                    ClientAvailability::NoBuyer => PurchaseAvailability::NoBuyer,
                    ClientAvailability::NotOffered => PurchaseAvailability::NotOffered,
                    ClientAvailability::InsufficientGold => PurchaseAvailability::InsufficientGold,
                    ClientAvailability::OutOfStock => PurchaseAvailability::OutOfStock,
                    ClientAvailability::NoPlacement => PurchaseAvailability::NoPlacement,
                    ClientAvailability::NoShop => PurchaseAvailability::NoShop,
                    ClientAvailability::NothingToBuy => PurchaseAvailability::NothingToBuy,
                    ClientAvailability::Restricted => PurchaseAvailability::Restricted,
                },
                stock: quoted.stock,
                owned: quoted.owned,
            },
            None => Quote {
                gold: 0,
                recipe_gold: 0,
                parts: QuoteParts::EMPTY,
                access,
                availability: PurchaseAvailability::NotOffered,
                stock: None,
                owned: false,
            },
        })
    }

    fn issue<E>(
        &mut self,
        order: RoutedOrder,
        enqueue: impl FnOnce(OutgoingOrder) -> Result<(), E>,
    ) -> Result<Result<(), E>, Fault> {
        let session = self
            .seat
            .as_mut()
            .and_then(Seat::session_mut)
            .ok_or(Fault::NotSeated)?;
        let mut ready = session.seated().map_err(Fault::from_issue)?;
        let seen = order.seen();
        let request = IssuedOrder::from(order.into_order());
        match ready.issue(request, dotaoss_proto::Tick::new(seen), |outgoing| {
            enqueue(outgoing.clone())
        }) {
            Ok(_seq) => Ok(Ok(())),
            Err(SubmitError::Issue(issue)) => Err(Fault::from_issue(issue)),
            Err(SubmitError::Enqueue(err)) => Ok(Err(err)),
        }
    }

    fn pause(&self) -> Option<dotaoss_proto::PauseView> {
        self.seat.as_ref()?.session()?.pause()
    }

    fn end_turn(&mut self) -> Option<Tick> {
        self.seat.as_mut()?.session_mut()?.end_turn()
    }

    fn reset_watching(&mut self) -> Result<(), Fault> {
        if self.seat.as_ref().and_then(Seat::seated).is_some() {
            return Err(Fault::NotSeated);
        }
        self.seat = Some(Seat::watching(SessionOptions::default()));
        Ok(())
    }
}

enum Link {
    Network(Framing),
    Recording(Box<replay::Recording>),
    Local(Box<local::LocalSession>),
    Lobby(Box<lobby::HostedLobby>),
}

/// Non-generic unified live & recorded match transport feeding one `ClientApp<Session>`.
pub struct Match {
    app: ClientApp<Session>,
    link: Link,
}

impl Match {
    #[must_use]
    pub fn network() -> Self {
        Self {
            app: ClientApp::new(Session::network()),
            link: Link::Network(Framing::default()),
        }
    }

    /// Reset this match transport to a fresh offline network session while preserving
    /// any mounted pack resources inside `ClientApp`.
    pub fn reset_network(&mut self) {
        self.reset_to(Session::network());
    }

    fn reset_to(&mut self, session: Session) {
        self.app.reset_session(session);
        self.link = Link::Network(Framing::default());
    }

    /// Ask for a seat in a match that has begun, as one who comes back to it.
    pub fn rejoin(&mut self, at: Instant, seat: &HeldSeat) -> Result<(), MatchError> {
        self.reset_to(Session::returning(seat.key()));
        let name = seat.name().to_owned();
        let greeted = self.app.greet(at, Role::Player, name, Some(seat.key()));
        Ok(greeted?)
    }

    #[must_use]
    pub fn is_network(&self) -> bool {
        matches!(self.link, Link::Network(_))
    }

    /// The key of the seat in a match on a server, for as long as it goes on.
    #[must_use]
    pub fn running_seat(&self) -> Option<SeatKey> {
        let session = self.app.session();
        session.running_seat().filter(|_| self.is_network())
    }

    /// The connection broke and is being made again. Tells whether that is news.
    pub fn on_link_lost(&mut self) -> bool {
        self.is_network() && self.app.on_link_lost()
    }

    /// Go on with what is on over another connection, for a host whose transport does not greet the
    /// server again by itself.
    pub fn dial_again(&mut self, at: Instant) -> Result<(), MatchError> {
        if !self.is_network() {
            return Err(MatchError::WrongLink);
        }
        self.link = Link::Network(Framing::default());
        let key = self.app.session().rejoin_key();
        Ok(self.app.greet_again(at, key)?)
    }

    /// Mark an active network session as disconnected after transport EOF/close.
    pub fn mark_disconnected(&mut self) {
        if self.is_network() {
            self.app.mark_disconnected();
        }
    }

    pub fn recording(
        bytes: Vec<u8>,
        at: Instant,
        perspective: Perspective,
    ) -> Result<Self, MatchError> {
        check_recording_size(bytes.len() as u64)?;
        let (app, recording) = replay::Recording::open(bytes, at, perspective, None)?;
        Ok(Self {
            app,
            link: Link::Recording(Box::new(recording)),
        })
    }

    /// Open a `.drp` recording from a player seat's perspective (retaining full player visual
    /// fidelity such as atmospheric haze alongside local replay seeking).
    pub fn recording_as_seat(
        bytes: Vec<u8>,
        at: Instant,
        perspective: Perspective,
        seat: SlotId,
    ) -> Result<Self, MatchError> {
        check_recording_size(bytes.len() as u64)?;
        let (app, recording) = replay::Recording::open(bytes, at, perspective, Some(seat))?;
        Ok(Self {
            app,
            link: Link::Recording(Box::new(recording)),
        })
    }

    /// Start a standalone embedded in-process match (`Hero Demo` or solo practice)
    /// feeding the exact same `ServerMsg -> Session -> ClientApp` pipeline.
    pub fn local(cfg: LocalConfig, at: Instant) -> Result<Self, MatchError> {
        let mut app = ClientApp::new(Session::network());
        let session = local::LocalSession::open(&mut app, cfg, at, &mut |_| {})?;
        Ok(Self {
            app,
            link: Link::Local(Box::new(session)),
        })
    }

    /// Replace the active session with an embedded local match while preserving any
    /// mounted `Pack` and decoded shards inside `ClientApp`.
    pub fn start_local(
        &mut self,
        cfg: LocalConfig,
        at: Instant,
        mut on_tick: impl FnMut(TickContext<'_>),
    ) -> Result<(), MatchError> {
        let session = local::LocalSession::open(&mut self.app, cfg, at, &mut on_tick)?;
        self.link = Link::Local(Box::new(session));
        Ok(())
    }

    /// Replace the active session with a pre-built `PreparedLocalMatch` without re-initializing
    /// `dotaoss_world` on the commit frame.
    pub fn start_local_prepared(
        &mut self,
        prepared: PreparedLocalMatch,
        at: Instant,
        mut on_tick: impl FnMut(TickContext<'_>),
    ) -> Result<(), MatchError> {
        let session =
            local::LocalSession::open_prepared(&mut self.app, prepared, at, &mut on_tick)?;
        self.link = Link::Local(Box::new(session));
        Ok(())
    }

    /// Open a lobby that this client hosts, with its player in the first seat.
    pub fn host_lobby(
        &mut self,
        settings: LobbySettings,
        player_name: String,
        at: Instant,
    ) -> Result<(), MatchError> {
        let app = &mut self.app;
        let lobby = lobby::HostedLobby::open(app, settings, player_name, at, &mut |_| {})?;
        self.link = Link::Lobby(Box::new(lobby));
        Ok(())
    }

    /// The settings of the lobby that this client hosts.
    #[must_use]
    pub fn hosted_lobby(&self) -> Option<&LobbySettings> {
        match &self.link {
            Link::Lobby(lobby) => Some(lobby.settings()),
            _ => None,
        }
    }

    pub fn change_lobby(&mut self, settings: LobbySettings, at: Instant) -> Result<(), MatchError> {
        match &mut self.link {
            Link::Lobby(lobby) => lobby.change(&mut self.app, settings, at, &mut |_| {}),
            _ => Err(MatchError::WrongLink),
        }
    }

    /// Move the player of a hosted lobby to another seat.
    pub fn take_seat(&mut self, seat: SlotId, at: Instant) -> Result<(), MatchError> {
        match &mut self.link {
            Link::Lobby(lobby) => lobby.take_seat(&mut self.app, seat, at, &mut |_| {}),
            _ => Err(MatchError::WrongLink),
        }
    }

    /// Have the sides of the hosted lobby change places.
    pub fn swap_teams(&mut self, at: Instant) -> Result<(), MatchError> {
        match &mut self.link {
            Link::Lobby(lobby) => {
                let seat = lobby.opposite_seat();
                lobby.take_seat(&mut self.app, seat, at, &mut |_| {})
            }
            _ => Err(MatchError::WrongLink),
        }
    }

    /// Let everybody in the hosted lobby pick their heroes.
    pub fn start_lobby(&mut self, at: Instant) -> Result<(), MatchError> {
        match &mut self.link {
            Link::Lobby(lobby) => lobby.start(at),
            _ => Err(MatchError::WrongLink),
        }
    }

    /// The match that the hosted lobby has drafted, once.
    pub fn take_drafted(&mut self) -> Option<LocalConfig> {
        match &mut self.link {
            Link::Lobby(lobby) => lobby.take_drafted(),
            _ => None,
        }
    }

    #[must_use]
    pub fn is_recording(&self) -> bool {
        matches!(self.link, Link::Recording(_))
    }

    pub fn input(&mut self, at: Instant, input: Input) -> Result<(), MatchError> {
        self.input_with(at, input, |_| {})
    }

    pub fn input_with(
        &mut self,
        at: Instant,
        input: Input,
        mut on_tick: impl FnMut(TickContext<'_>),
    ) -> Result<(), MatchError> {
        if self.is_recording()
            && matches!(
                input,
                Input::Transport(Control::Pause | Control::Resume | Control::Rate(_))
            )
        {
            self.advance(at, &mut on_tick)?;
        }
        if matches!(self.link, Link::Local(_) | Link::Lobby(_)) && matches!(input, Input::Leave) {
            self.reset_network();
            return Ok(());
        }
        self.app.push_input(at, input)?;
        self.app.advance_to(at, &mut on_tick)?;
        match &mut self.link {
            Link::Local(local) => local.drain_outgoing(&mut self.app, at, &mut on_tick)?,
            Link::Lobby(lobby) => lobby.drain_outgoing(&mut self.app),
            Link::Network(_) | Link::Recording(_) => {}
        }
        self.service_reposition(at, &mut on_tick)
    }

    pub fn asset(&mut self, at: Instant, event: AssetEvent) -> Result<(), MatchError> {
        self.asset_with(at, event, |_| {})
    }

    pub fn asset_with(
        &mut self,
        at: Instant,
        event: AssetEvent,
        on_tick: impl FnMut(TickContext<'_>),
    ) -> Result<(), MatchError> {
        self.app.push_asset(at, event)?;
        self.app.advance_to(at, on_tick)?;
        Ok(())
    }

    pub fn receive_frame(
        &mut self,
        at: Instant,
        frame: &[u8],
        on_tick: impl FnMut(TickContext<'_>),
    ) -> Result<(), MatchError> {
        let Link::Network(framing) = &mut self.link else {
            return Err(MatchError::WrongLink);
        };
        match framing.read(frame)? {
            Some(message) => self.receive_msg(at, message, on_tick),
            None => Ok(()),
        }
    }

    pub fn receive_msg(
        &mut self,
        at: Instant,
        msg: ServerMsg,
        on_tick: impl FnMut(TickContext<'_>),
    ) -> Result<(), MatchError> {
        if !self.is_network() {
            return Err(MatchError::WrongLink);
        }
        let reason = RejectReason::SeatHeld;
        if msg == (ServerMsg::Refused { reason }) {
            return Err(MatchError::SeatHeld);
        }
        self.app.push_server(at, msg)?;
        self.app.advance_to(at, on_tick)?;
        Ok(())
    }

    pub fn advance(
        &mut self,
        at: Instant,
        mut on_tick: impl FnMut(TickContext<'_>),
    ) -> Result<(), MatchError> {
        self.app.advance_to(at, &mut on_tick)?;
        self.service_reposition(at, &mut on_tick)?;
        match &mut self.link {
            Link::Recording(recording) => {
                if let Some(horizon) = self.app.horizon(at)? {
                    recording.advance_to(&mut self.app, at, horizon.index(), &mut on_tick)?;
                }
            }
            Link::Local(local) => {
                local.advance(&mut self.app, at, &mut on_tick)?;
            }
            Link::Lobby(lobby) => lobby.advance(&mut self.app, at, &mut on_tick)?,
            Link::Network(_) => {}
        }
        Ok(())
    }

    pub fn next_outgoing_frame(&mut self) -> Result<Option<Vec<u8>>, MatchError> {
        if matches!(self.link, Link::Local(_) | Link::Lobby(_)) {
            return Ok(None);
        }
        if let Link::Network(framing) = &mut self.link
            && let Some(preamble) = framing.preamble()
        {
            return Ok(Some(preamble));
        }
        self.app
            .send_next(|out| encode_frame_to_vec(out.message()).map_err(MatchError::Codec))
    }

    pub fn send_all<E>(
        &mut self,
        mut write: impl FnMut(&ClientMsg) -> Result<(), E>,
    ) -> Result<(), E> {
        while self.app.send_next(|out| write(out.message()))?.is_some() {}
        Ok(())
    }

    #[must_use]
    pub fn snapshot(&self, at: Instant) -> MatchSnapshot<'_> {
        self.app.snapshot(at)
    }

    #[must_use]
    pub fn app(&self) -> &ClientApp<Session> {
        &self.app
    }

    #[must_use]
    pub fn last_dispatch(&self) -> Option<Instant> {
        self.app.last_dispatch()
    }

    fn service_reposition(
        &mut self,
        at: Instant,
        on_tick: &mut impl FnMut(TickContext<'_>),
    ) -> Result<(), MatchError> {
        if let Some(reposition) = self.app.take_reposition()
            && let Link::Recording(recording) = &mut self.link
        {
            recording.reposition(&mut self.app, at, reposition, on_tick)?;
        }
        Ok(())
    }
}
