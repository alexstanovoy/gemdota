#![deny(clippy::float_arithmetic)]
//! Adapter for dotaoss's session and replay APIs. Socket and replay code in that
//! dependency must stay out of the engine's feature graph.
mod replay;
#[cfg(feature = "snapshot")]
pub mod synthetic;

use dotaoss_client::{
    Ingested, IssuedOrder, Lobby, Seat, SessionError, SessionOptions, order_legality::Verdict,
};
use dotaoss_proto::{
    ClientMsg, CodecError, LobbySlot, MAX_PAYLOAD_LEN, OutgoingOrder, RejectReason, Role,
    SeatIdentity, ServerMsg, SlotId, WorkshopCastabilityView, decode_payload, encode_frame_to_vec,
};
use gemdota2_engine::api::{
    AppError, AssetEvent, Authority, ClientApp, Control, Input, Instant, LobbyView, MatchSnapshot,
    Outcome, PauseRight, Perspective, Perspectives, RoutedOrder, SessionPort, Start, Tick,
    TickContext, TickRate, Timeline, TimingError, Update, WorldError,
};
use std::{collections::BTreeMap, sync::Arc};

#[derive(Debug, PartialEq, Eq)]
pub enum Fault {
    ExpectedWelcome,
    NotSeated,
    IncompleteTick,
    Timing(TimingError),
    Session(SessionError),
    Illegal(RejectReason),
}

#[derive(Debug, PartialEq, Eq)]
pub enum MatchError {
    Length,
    Codec(CodecError),
    App(AppError<Fault>),
    World(WorldError),
    Io(String),
    NoMatchStart,
    NoOpeningSnapshot,
    WrongLink,
}

impl std::fmt::Display for MatchError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Length => f.write_str("malformed wire frame length"),
            Self::Codec(err) => write!(f, "codec: {err:?}"),
            Self::App(err) => write!(f, "app: {err:?}"),
            Self::World(err) => write!(f, "world: {err:?}"),
            Self::Io(msg) => write!(f, "replay I/O: {msg}"),
            Self::NoMatchStart => f.write_str("replay missing MatchStart record"),
            Self::NoOpeningSnapshot => f.write_str("replay missing opening snapshot"),
            Self::WrongLink => f.write_str("network frame delivered to non-network match"),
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
    Recorded { first: Tick, last: Tick },
}

pub struct Session {
    kind: SessionKind,
    initial_perspective: Perspective,
    lobby: Lobby,
    identities: BTreeMap<SlotId, SeatIdentity>,
    seat: Option<Seat>,
    pending: Option<Box<Pending>>,
}

struct Pending {
    view: dotaoss_proto::WorldView,
    workshops: Vec<WorkshopCastabilityView>,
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
            identities: BTreeMap::new(),
            seat: None,
            pending: None,
        }
    }

    #[must_use]
    pub fn watching(timeline: Timeline, perspective: Perspective) -> Self {
        let kind = match timeline {
            Timeline::Arrival => SessionKind::Network,
            Timeline::Recorded { first, last } => SessionKind::Recorded { first, last },
        };
        Self {
            kind,
            initial_perspective: perspective,
            lobby: Lobby::default(),
            identities: BTreeMap::new(),
            seat: Some(Seat::watching(SessionOptions::default())),
            pending: None,
        }
    }

    fn apply_seat_identity(&mut self, identity: SeatIdentity) {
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
        self.identities.insert(identity.slot, identity);
    }

    fn sync_roster_from_match_start(&mut self, info: &dotaoss_proto::MatchInfo) {
        for pick in &info.picks {
            if let Some(row) = self
                .lobby
                .slots
                .iter_mut()
                .find(|row| row.slot == pick.slot)
            {
                row.hero = Some(pick.hero);
                row.ready = true;
                if row.name.is_empty()
                    && let Some(identity) = self.identities.get(&pick.slot)
                {
                    row.name.clone_from(&identity.name);
                    row.role = Some(if identity.bot {
                        Role::Bot
                    } else {
                        Role::Player
                    });
                }
            } else {
                let (name, role) = if let Some(identity) = self.identities.get(&pick.slot) {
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
                        format!("Player {}", usize::from(pick.slot.0) + 1),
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

    // Hold the incomplete suffix outside Seat. Order checks and ledger writes
    // continue against the previous complete record even during a long stall.
    fn stage(&mut self, message: ServerMsg) -> Result<Option<ServerMsg>, Fault> {
        let strict = self.seat.as_ref().and_then(Seat::seated).is_some();
        match message {
            ServerMsg::Snapshot { view } => {
                if self.pending.is_some() || self.seat.as_ref().and_then(Seat::session).is_none() {
                    return Err(Fault::IncompleteTick);
                }
                self.pending = Some(Box::new(Pending {
                    view,
                    workshops: Vec::new(),
                }));
                Ok(None)
            }
            ServerMsg::WorkshopCastability(extra) => {
                if let Some(pending) = self.pending.as_mut() {
                    if strict && !pending.workshops.is_empty() {
                        return Err(Fault::IncompleteTick);
                    }
                    pending.workshops.push(extra);
                    Ok(None)
                } else if strict {
                    Err(Fault::IncompleteTick)
                } else {
                    Ok(Some(ServerMsg::WorkshopCastability(extra)))
                }
            }
            ServerMsg::Events { tick, .. } => {
                let pending = self.pending.take().ok_or(Fault::IncompleteTick)?;
                if pending.view.tick != tick {
                    return Err(Fault::IncompleteTick);
                }
                let seat = self.seat.as_mut().ok_or(Fault::NotSeated)?;
                seat.ingest(ServerMsg::Snapshot { view: pending.view }, &mut ())
                    .map_err(|e| Fault::Session(e.into()))?;
                for extra in pending.workshops {
                    seat.ingest(ServerMsg::WorkshopCastability(extra), &mut ())
                        .map_err(|e| Fault::Session(e.into()))?;
                }
                Ok(Some(message))
            }
            ServerMsg::MatchOver { .. } | ServerMsg::MatchAborted { .. }
                if self.pending.is_some() =>
            {
                Err(Fault::IncompleteTick)
            }
            ServerMsg::Welcome { .. } => {
                self.pending = None;
                Ok(Some(message))
            }
            other => Ok(Some(other)),
        }
    }

    fn welcome(&mut self, message: &ServerMsg) -> Result<(), Fault> {
        match message {
            ServerMsg::Welcome { .. } => self.lobby.observe(message),
            ServerMsg::WireMismatch { server_fingerprint } => {
                return Err(Fault::Session(SessionError::WireMismatch {
                    server: *server_fingerprint,
                }));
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
            SessionKind::Recorded { first, last } => Authority {
                seat: None,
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
        if self.seat.is_none() {
            self.welcome(&message)?;
        }
        let Some(message) = self.stage(message)? else {
            return Ok(Update::Other);
        };
        if let ServerMsg::MatchStart { info } = &message {
            self.sync_roster_from_match_start(info);
        }
        let start = if let ServerMsg::MatchStart { info } = &message {
            Some((
                TickRate::announced(info).map_err(Fault::Timing)?,
                info.rules.pregame_ticks,
                info.match_id,
            ))
        } else {
            None
        };
        let events = match &message {
            ServerMsg::Events { events, .. } => events.clone(),
            _ => Vec::new(),
        };
        let seat = self.seat.as_mut().ok_or(Fault::NotSeated)?;
        let result = seat
            .ingest(message, &mut ())
            .map_err(|e| Fault::Session(e.into()))?;
        let has_session = seat.session().is_some();
        Ok(match result {
            Ingested::Passed(msg) => match *msg {
                ServerMsg::Welcome { .. } if has_session => Update::Resume,
                ServerMsg::Welcome { .. } | ServerMsg::LobbyState { .. } => {
                    self.lobby.observe(&msg);
                    Update::Lobby
                }
                ServerMsg::SeatIdentity(identity) => {
                    self.apply_seat_identity(identity);
                    Update::Other
                }
                ServerMsg::OrderReceived { seq, tick, .. } if has_session => Update::Receipt {
                    seq,
                    earliest: Tick::from_record(tick),
                },
                ServerMsg::Heard(heard) => Update::Heard(heard),
                ServerMsg::PauseChanged { tick, .. } => Update::Paused(Tick::from_record(tick)),
                ServerMsg::Ping => Update::Ping,
                _ => Update::Other,
            },
            Ingested::Started { slot, team } => {
                let (rate, pregame, match_id) = start.ok_or(Fault::ExpectedWelcome)?;
                let perspective = match slot {
                    Some(_) => Perspective::Team(team),
                    None => self.initial_perspective,
                };
                let timeline = match self.kind {
                    SessionKind::Network => Timeline::Arrival,
                    SessionKind::Recorded { first, last } => Timeline::Recorded { first, last },
                };
                Update::Start(Start {
                    match_id,
                    rate,
                    perspective,
                    pregame,
                    timeline,
                })
            }
            Ingested::Snapshot { .. } => return Err(Fault::IncompleteTick),
            Ingested::TickComplete { .. } => {
                let session = seat.session().ok_or(Fault::IncompleteTick)?;
                let view = session.current_arc().ok_or(Fault::IncompleteTick)?;
                let scan = view.viewer.and_then(|team| session.scan(team)).map(|side| {
                    gemdota2_engine::api::ScanState {
                        charges: side.ledger.charges,
                        available: matches!(
                            dotaoss_client::order_legality::scan_legality(Some(&side)),
                            Verdict::Legal
                        ),
                    }
                });
                Update::Complete {
                    scan,
                    view: Arc::clone(view),
                    events,
                }
            }
            Ingested::Rejected { seq, reason } => Update::Rejected { seq, reason },
            Ingested::Over { winner, .. } => Update::End(Outcome::Finished(winner)),
            Ingested::Aborted { reason, .. } => Update::End(Outcome::Aborted(reason)),
            Ingested::Resumed { .. } | Ingested::Unheard => Update::Other,
        })
    }

    fn quotes<'a>(
        &'a self,
        view: &'a dotaoss_proto::WorldView,
        seat: SlotId,
    ) -> Option<impl Fn(dotaoss_proto::ItemId) -> gemdota2_engine::api::Quote + 'a> {
        use dotaoss_client::shop;
        let session = self.seat.as_ref()?.session()?;
        let statics = session.statics();
        let player = view.player(seat)?;
        if Some(player.team) != view.viewer || self.lobby.slot != Some(seat) {
            return None;
        }
        let held = shop::held_items(view, player);
        let primary = shop::primary_of(player);
        let free = statics.metadata().rules.free_purchases;
        let latest_matches = session.current().is_some_and(|cur| cur.tick == view.tick);
        Some(move |id| {
            let cost = if latest_matches && let Some(quoted) = shop::quote(session, id) {
                let gold = if free {
                    quoted
                        .parts
                        .iter()
                        .copied()
                        .filter_map(shop::whole_price)
                        .sum::<i32>()
                } else {
                    quoted.gold
                };
                gold.max(0) as u32
            } else {
                shop::price_for(id, &held, primary).max(0) as u32
            };
            gemdota2_engine::api::Quote {
                cost,
                stock: view
                    .stock
                    .iter()
                    .find(|s| s.team == player.team && s.item == id)
                    .map(|s| u16::from(s.left)),
                owned: held.contains(&id),
                available: shop::purchase_availability(view, player, statics, id)
                    == shop::PurchaseAvailability::Available,
            }
        })
    }

    fn issue(&mut self, order: RoutedOrder) -> Result<OutgoingOrder, Fault> {
        let session = self
            .seat
            .as_mut()
            .and_then(Seat::session_mut)
            .ok_or(Fault::NotSeated)?;
        let context = session.order_context().ok_or(Fault::IncompleteTick)?;
        if let Verdict::Illegal(reason) = context.check(order.unit(), order.order(), order.queued())
        {
            return Err(Fault::Illegal(reason));
        }
        if matches!(order.order(), dotaoss_proto::Order::Scan { .. }) {
            let side = session
                .current()
                .and_then(|v| v.viewer)
                .and_then(|team| session.scan(team));
            if let Verdict::Illegal(reason) =
                dotaoss_client::order_legality::scan_legality(side.as_ref())
            {
                return Err(Fault::Illegal(reason));
            }
        }
        let mut request = match order.unit() {
            Some(unit) => IssuedOrder::courier(unit, order.order()),
            None => IssuedOrder::hero(order.order()),
        };
        if order.queued() {
            request = request.queued();
        }
        let mut sent = session.issue(request).map_err(Fault::Session)?;
        // Preserve the actual observed tick on the wire until ReadySeat::issue accepts it directly.
        sent.seen = order.seen();
        Ok(sent)
    }

    fn pause(&self) -> Option<dotaoss_proto::PauseView> {
        self.seat.as_ref()?.session()?.pause()
    }

    fn end_turn(&mut self) -> Option<u32> {
        self.seat.as_mut()?.session_mut()?.end_turn()
    }

    fn reset_watching(&mut self) -> Result<(), Fault> {
        if self.seat.as_ref().and_then(Seat::seated).is_some() {
            return Err(Fault::NotSeated);
        }
        self.seat = Some(Seat::watching(SessionOptions::default()));
        self.pending = None;
        Ok(())
    }
}

enum Link {
    Network,
    Recording(Box<replay::Recording>),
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
            link: Link::Network,
        }
    }

    pub fn recording(
        bytes: Vec<u8>,
        at: Instant,
        perspective: Perspective,
    ) -> Result<Self, MatchError> {
        let (app, recording) = replay::Recording::open(bytes, at, perspective)?;
        Ok(Self {
            app,
            link: Link::Recording(Box::new(recording)),
        })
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
        if matches!(self.link, Link::Recording(_))
            && matches!(
                input,
                Input::Transport(Control::Pause | Control::Resume | Control::Rate(_))
            )
        {
            self.advance(at, &mut on_tick)?;
        }
        self.app.push_input(at, input)?;
        self.app.advance_to(at, &mut on_tick)?;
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
        if !matches!(self.link, Link::Network) {
            return Err(MatchError::WrongLink);
        }
        let (size, payload) = frame.split_first_chunk::<4>().ok_or(MatchError::Length)?;
        if payload.len() > MAX_PAYLOAD_LEN || u32::from_le_bytes(*size) as usize != payload.len() {
            return Err(MatchError::Length);
        }
        self.receive_msg(
            at,
            decode_payload(payload).map_err(MatchError::Codec)?,
            on_tick,
        )
    }

    pub fn receive_msg(
        &mut self,
        at: Instant,
        msg: ServerMsg,
        on_tick: impl FnMut(TickContext<'_>),
    ) -> Result<(), MatchError> {
        if !matches!(self.link, Link::Network) {
            return Err(MatchError::WrongLink);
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
        if let Link::Recording(recording) = &mut self.link
            && let Some(horizon) = self.app.horizon(at)?
        {
            recording.advance_to(&mut self.app, at, horizon.index(), &mut on_tick)?;
        }
        Ok(())
    }

    pub fn next_outgoing_frame(&mut self) -> Result<Option<Vec<u8>>, MatchError> {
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
