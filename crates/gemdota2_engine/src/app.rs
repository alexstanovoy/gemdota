//! One event loop for hosts and headless scenarios. The session is a port
//! while the pinned library still links socket code into every native build.
use crate::api::{
    Action, InputError, Instant, Presented, Queue, QueueError, RoutedOrder, Source, Tick,
    TickContext, TickRate, World, WorldError, WorldFrame,
};
use crate::assets::{AssetError, AssetEvent, Resources};
use crate::ui::ChatLine;
use alloc::{boxed::Box, collections::VecDeque, string::String, sync::Arc, vec::Vec};
use bota_proto::{
    Audience, Body, ClientMsg, EntityId, EventKind, Heard, HeroId, Line, LobbySlot, OutgoingOrder,
    PickPhase, RejectReason, Role, ServerMsg, SlotId, Team, WorldView,
};

const OUTBOX: usize = bota_proto::limits::MAX_ORDERS_PER_TICK + 2;
const CHAT_HISTORY: usize = 128;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Offline,
    Connecting,
    Lobby,
    Selecting,
    Starting,
    Playing,
    Ended(Outcome),
    Disconnected,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Finished(Team),
    Aborted(bota_proto::AbortReason),
}

#[derive(Debug)]
pub enum Input {
    Connect(String),
    Chat { audience: Audience, text: String },
    LockIn(HeroId),
    Select(Presented, EntityId),
    Play(Presented, Action),
    QueueOrder(Presented, Action),
    Courier(Presented, crate::api::CourierCommand),
    EndTurn,
    Buy(crate::api::Purchase),
    Leave,
}

impl Input {
    /// Only gameplay orders can be queued. The shared rules decide which.
    pub fn with_shift(self) -> Self {
        match self {
            Self::Play(stamp, action) => Self::QueueOrder(stamp, action),
            other => other,
        }
    }
}

enum Work {
    Asset(AssetEvent),
    Server(Box<ServerMsg>),
    Input(Input),
}

#[derive(Clone, Copy)]
pub struct LobbyView<'a> {
    pub same_heroes: bool,
    pub slot: Option<SlotId>,
    pub connection: Option<bota_proto::PlayerId>,
    pub seats: &'a [LobbySlot],
    pub heroes: &'a [HeroId],
    pub pick: &'a PickPhase,
}

impl LobbyView<'_> {
    pub fn available(self, hero: HeroId) -> bool {
        self.heroes.contains(&hero)
            && (self.same_heroes
                || !self
                    .seats
                    .iter()
                    .any(|s| Some(s.slot) != self.slot && s.hero == Some(hero)))
    }

    pub fn locked(self) -> bool {
        self.seats
            .iter()
            .find(|s| Some(s.slot) == self.slot)
            .is_none_or(|s| s.ready)
    }
}

pub enum Update {
    Lobby,
    Heard(Heard),
    Start {
        match_id: u64,
        rate: TickRate,
        team: Team,
        pregame: u32,
    },
    Complete {
        scan: Option<crate::api::ScanState>,
        view: Arc<WorldView>,
        events: Vec<EventKind>,
    },
    Receipt {
        seq: u32,
        earliest: Tick,
    },
    Rejected {
        seq: u32,
        reason: RejectReason,
    },
    Paused(Tick),
    Resume,
    End(Outcome),
    Ping,
    Other,
}

/// Only the seat adapter implements this port. It has no clock or transport.
pub trait SessionPort {
    type Error;
    fn ingest(&mut self, message: ServerMsg) -> Result<Update, Self::Error>;
    fn lobby(&self) -> LobbyView<'_>;
    fn quotes<'a>(
        &'a self,
        view: &'a WorldView,
        seat: SlotId,
    ) -> Option<impl Fn(bota_proto::ItemId) -> crate::api::Quote + 'a>;
    fn issue(&mut self, order: RoutedOrder) -> Result<OutgoingOrder, Self::Error>;
    fn end_turn(&mut self) -> Option<u32>;
    fn pause(&self) -> Option<bota_proto::PauseView>;
}

#[derive(Debug, PartialEq, Eq)]
pub enum AppError<E> {
    Asset(AssetError),
    Queue(QueueError),
    Input(InputError),
    Session(E),
    World(WorldError),
    Backpressure,
}

impl<E> From<InputError> for AppError<E> {
    fn from(error: InputError) -> Self {
        Self::Input(error)
    }
}

pub struct Transmission {
    at: Instant,
    message: ClientMsg,
}

impl Transmission {
    pub fn at(&self) -> Instant {
        self.at
    }
    pub fn message(&self) -> &ClientMsg {
        &self.message
    }
}

pub struct ClientApp<S> {
    resources: Resources,
    session: S,
    queue: Queue<Work, 256>,
    outbox: VecDeque<Transmission>,
    phase: Phase,
    chat: VecDeque<ChatLine>,
    world: Option<World>,
    selected: Option<EntityId>,
    rejection: Option<(u32, RejectReason)>,
    receipt: Option<(u32, Tick)>,
}

impl<S: SessionPort> ClientApp<S> {
    pub fn new(session: S) -> Self {
        Self {
            resources: Resources::default(),
            session,
            queue: Queue::default(),
            outbox: VecDeque::with_capacity(OUTBOX),
            phase: Phase::Offline,
            chat: VecDeque::with_capacity(CHAT_HISTORY),
            world: None,
            selected: None,
            rejection: None,
            receipt: None,
        }
    }

    pub(crate) fn quotes<'a>(
        &'a self,
        frame: &'a WorldFrame<'_>,
        seat: SlotId,
    ) -> Option<impl Fn(bota_proto::ItemId) -> crate::api::Quote + 'a> {
        self.session.quotes(frame.shop_view(), seat)
    }
    pub fn input(&mut self, at: Instant, input: Input) -> Result<(), QueueError> {
        self.queue.push(at, Source::Input, Work::Input(input))
    }
    pub fn server(&mut self, at: Instant, msg: ServerMsg) -> Result<(), QueueError> {
        self.queue
            .push(at, Source::Server, Work::Server(Box::new(msg)))
    }

    pub fn assets_event(&mut self, at: Instant, event: AssetEvent) -> Result<(), QueueError> {
        let rank = if matches!(event, AssetEvent::Mount(_)) {
            Source::Control
        } else {
            Source::Asset
        };
        self.queue.push(at, rank, Work::Asset(event))
    }
    pub fn pack(&self) -> Option<&gemdota2_assets::Pack> {
        self.resources.pack()
    }

    pub fn assets(&self) -> Option<&gemdota2_assets::Assets> {
        self.resources.active()
    }
    pub fn appearance(
        &self,
        body: &crate::api::UnitSample<'_>,
    ) -> Result<crate::api::ResidentAppearance<'_>, AssetError> {
        self.resources.resolve(body)
    }
    pub fn stale_assets(&self) -> u64 {
        self.resources.stale
    }
    pub fn wakeup(&self) -> Option<Instant> {
        self.queue.wakeup()
    }
    /// Remove the oldest transmission only once a framed sink takes ownership.
    /// A nonblocking refusal preserves its original input stamp and position.
    pub fn send_next<T, E>(
        &mut self,
        accept: impl FnOnce(&Transmission) -> Result<T, E>,
    ) -> Result<Option<T>, E> {
        let Some(first) = self.outbox.front() else {
            return Ok(None);
        };
        let accepted = accept(first)?;
        self.outbox.pop_front();
        Ok(Some(accepted))
    }

    pub fn pop_outgoing(&mut self) -> Option<Transmission> {
        self.outbox.pop_front()
    }
    pub fn phase(&self) -> Phase {
        self.phase
    }
    pub fn lobby(&self) -> LobbyView<'_> {
        self.session.lobby()
    }
    pub fn chat(&self) -> &VecDeque<ChatLine> {
        &self.chat
    }
    pub fn next_scene<'a>(
        &self,
        reader: &'a mut crate::api::SceneReader,
    ) -> Option<crate::api::SceneBatch<'a>> {
        reader.next(self.world.as_ref()?)
    }
    pub fn selected(&self) -> Option<EntityId> {
        self.selected
    }
    pub fn pause(&self) -> Option<bota_proto::PauseView> {
        self.session.pause()
    }

    pub fn receipt(&self) -> Option<(u32, Tick)> {
        self.receipt
    }
    /// Last disclosed removal from our connection's delay line. A settled
    /// command may still be refused, queued or superseded by the simulation.
    pub fn settlement(&self) -> Option<bota_proto::OrderSettlement> {
        let lobby = self.lobby();
        self.world
            .as_ref()?
            .settlement(lobby.slot?, lobby.connection)
    }
    pub fn rejection(&self) -> Option<(u32, RejectReason)> {
        self.rejection
    }
    pub fn latest_tick(&self) -> Option<Tick> {
        self.world.as_ref()?.latest_tick()
    }
    pub fn rate(&self) -> Option<TickRate> {
        self.world.as_ref().map(World::rate)
    }
    pub fn sample(&self, at: Instant) -> Result<WorldFrame<'_>, WorldError> {
        self.world
            .as_ref()
            .ok_or(WorldError::Timing(crate::api::TimingError::NoBaseline))?
            .sample(at)
    }

    pub fn advance_to(
        &mut self,
        now: Instant,
        mut on_tick: impl FnMut(TickContext<'_>),
    ) -> Result<(), AppError<S::Error>> {
        while let Some(event) = self.queue.pop_due(now).map_err(AppError::Queue)? {
            let at = event.at();
            match event.into_payload() {
                Work::Asset(event) => self.resources.apply(event).map_err(AppError::Asset)?,
                Work::Input(input) => self.route(at, input)?,
                Work::Server(message) => {
                    if let Err(error) = self.receive(at, *message, &mut on_tick) {
                        self.phase = Phase::Disconnected;
                        self.world = None;
                        self.selected = None;
                        self.outbox.clear();
                        return Err(error);
                    }
                }
            }
        }
        Ok(())
    }

    fn receive(
        &mut self,
        at: Instant,
        message: ServerMsg,
        on_tick: impl FnMut(TickContext<'_>),
    ) -> Result<(), AppError<S::Error>> {
        if self.phase == Phase::Disconnected {
            return Err(InputError::WrongPhase.into());
        }
        match self.session.ingest(message).map_err(AppError::Session)? {
            Update::Lobby => {
                self.phase = match self.lobby().pick {
                    PickPhase::Waiting => Phase::Lobby,
                    PickPhase::Tactical { .. } => Phase::Starting,
                    _ => Phase::Selecting,
                };
            }
            Update::Heard(heard) => {
                let line = ChatLine::new(at, heard, self.lobby())
                    .map_err(|_| AppError::World(WorldError::Limit))?;
                if self.chat.len() == CHAT_HISTORY {
                    self.chat.pop_front();
                }
                self.chat.push_back(line);
            }
            Update::Start {
                match_id,
                rate,
                team,
                pregame,
            } => {
                self.world = Some(World::live(match_id, rate, team, pregame));
                self.phase = Phase::Starting;
            }
            Update::Complete { view, events, scan } => {
                let world = self.world.as_mut().ok_or(InputError::WrongPhase)?;
                world
                    .ingest_seat(at, view, &events, scan, on_tick)
                    .map_err(AppError::World)?;
                self.selected = self.selected.filter(|id| world.still_visible(*id));
                self.phase = Phase::Playing;
            }
            Update::Receipt { seq, earliest } => self.receipt = Some((seq, earliest)),
            Update::Rejected { seq, reason } => self.rejection = Some((seq, reason)),
            Update::Paused(tick) => {
                let world = self.world.as_mut().ok_or(InputError::WrongPhase)?;
                if world.latest_tick() == Some(tick) {
                    world.pause(tick).map_err(AppError::World)?;
                }
            }
            Update::Resume => {
                self.rejection = None;
                self.receipt = None;
                self.world
                    .as_mut()
                    .ok_or(InputError::WrongPhase)?
                    .reconnect()
                    .map_err(AppError::World)?;
                self.selected = None;
                self.outbox.clear();
                self.phase = Phase::Starting;
            }
            Update::End(outcome) => {
                self.phase = Phase::Ended(outcome);
                self.outbox.clear();
            }
            Update::Ping => self.enqueue(at, ClientMsg::Pong)?,
            Update::Other => {}
        }
        Ok(())
    }

    fn enqueue(&mut self, at: Instant, message: ClientMsg) -> Result<(), AppError<S::Error>> {
        if self.outbox.len() == OUTBOX {
            return Err(AppError::Backpressure);
        }
        self.outbox.push_back(Transmission { at, message });
        Ok(())
    }

    fn route(&mut self, at: Instant, input: Input) -> Result<(), AppError<S::Error>> {
        let lobby = matches!(self.phase, Phase::Lobby | Phase::Selecting);
        let playing = self.phase == Phase::Playing;
        // Reserve a local send slot before issuing, since bota records the order immediately.
        let needed = if matches!(input, Input::Connect(_) | Input::LockIn(_)) {
            2
        } else {
            1
        };
        if self.outbox.len() + needed > OUTBOX {
            return Err(AppError::Backpressure);
        }
        let msg = match input {
            Input::Connect(name) if self.phase == Phase::Offline => {
                if bota_core::name_fault(&name).is_some() {
                    return Err(InputError::InvalidText.into());
                }
                self.phase = Phase::Connecting;
                self.enqueue(
                    at,
                    ClientMsg::hello(Role::Player, name, None, bota_core::WIRE_FINGERPRINT),
                )?;
                ClientMsg::Catalogue(bota_core::Catalogue::FULL.prefix())
            }
            Input::Chat { audience, text } if lobby || playing || self.phase == Phase::Starting => {
                if audience == Audience::Spectators || bota_core::chat_text_fault(&text).is_some() {
                    return Err(InputError::InvalidText.into());
                }
                ClientMsg::Say(Line {
                    to: audience,
                    body: Body::Text(text),
                })
            }
            Input::LockIn(hero)
                if self.phase == Phase::Selecting
                    && !self.lobby().locked()
                    && self.lobby().available(hero) =>
            {
                self.enqueue(at, ClientMsg::PickHero { hero })?;
                ClientMsg::SetReady(true)
            }
            Input::Select(stamp, id) if playing => {
                self.world
                    .as_ref()
                    .ok_or(InputError::WrongPhase)?
                    .confirm_target(stamp, id)?;
                self.selected = Some(id);
                return Ok(());
            }
            Input::Play(stamp, action) | Input::QueueOrder(stamp, action) if playing => {
                let slot = self.lobby().slot.ok_or(InputError::WrongPhase)?;
                let mut routed = self
                    .world
                    .as_ref()
                    .ok_or(InputError::WrongPhase)?
                    .route(stamp, slot, action)?;
                routed.queued = matches!(input, Input::QueueOrder(..))
                    && bota_core::order_queues(routed.order());
                self.session
                    .issue(routed)
                    .map_err(AppError::Session)?
                    .message()
            }
            Input::Buy(purchase) if playing => {
                let seat = self.lobby().slot.ok_or(InputError::WrongPhase)?;
                let routed = self
                    .world
                    .as_ref()
                    .ok_or(InputError::WrongPhase)?
                    .purchase(purchase, seat, &self.session)?;
                self.session
                    .issue(routed)
                    .map_err(AppError::Session)?
                    .message()
            }
            Input::Courier(stamp, command) if playing => {
                let seat = self.lobby().slot.ok_or(InputError::WrongPhase)?;
                let routed = self
                    .world
                    .as_ref()
                    .ok_or(InputError::WrongPhase)?
                    .route_courier(stamp, seat, command)?;
                self.session
                    .issue(routed)
                    .map_err(AppError::Session)?
                    .message()
            }
            Input::EndTurn if playing => ClientMsg::Ack {
                tick: self.session.end_turn().ok_or(InputError::WrongPhase)?,
            },
            Input::Leave if playing || lobby => ClientMsg::LeaveGame,
            _ => return Err(InputError::WrongPhase.into()),
        };
        self.enqueue(at, msg)
    }
}
