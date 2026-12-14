//! One event loop for hosts and headless scenarios. The session is a port
//! while the pinned library still links socket code into every native build.
use crate::api::{
    Action, Control, Duration, InputError, Instant, Perspective, Presented, Queue, QueueError,
    RoutedOrder, Source, Speed, Tick, TickContext, TickRate, Timeline, World, WorldError,
    WorldFrame,
};
use crate::assets::{AssetError, AssetEvent, Resources};
use crate::ui::ChatLine;
use alloc::{boxed::Box, collections::VecDeque, string::String, sync::Arc, vec::Vec};
use dotaoss_proto::{
    Audience, Body, ClientMsg, EntityId, EventKind, Heard, HeroId, Line, LobbySlot, OutgoingOrder,
    PickPhase, RejectReason, Role, ServerMsg, SlotId, Team, WorldView,
};

const OUTBOX: usize = dotaoss_proto::limits::MAX_ORDERS_PER_TICK + 2;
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
    Aborted(dotaoss_proto::AbortReason),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PauseRight {
    Denied,
    Request,
    Local,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Perspectives(u8);

impl Perspectives {
    pub const NONE: Self = Self(0);
    pub const RADIANT: Self = Self(1 << 0);
    pub const DIRE: Self = Self(1 << 1);
    pub const SPECTATOR: Self = Self(1 << 2);
    pub const ALL: Self = Self(Self::RADIANT.0 | Self::DIRE.0 | Self::SPECTATOR.0);

    #[must_use]
    pub const fn of(perspective: Perspective) -> Self {
        match perspective {
            Perspective::Team(Team::Radiant) => Self::RADIANT,
            Perspective::Team(Team::Dire) => Self::DIRE,
            Perspective::Spectator => Self::SPECTATOR,
            Perspective::Team(_) => Self::NONE,
        }
    }

    #[must_use]
    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    #[must_use]
    pub const fn contains(self, perspective: Perspective) -> bool {
        let bit = Self::of(perspective).0;
        bit != 0 && (self.0 & bit) != 0
    }

    #[must_use]
    pub const fn count(self) -> u32 {
        self.0.count_ones()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Authority {
    pub seat: Option<SlotId>,
    pub pause: PauseRight,
    pub rate: bool,
    pub seek: Option<(Tick, Tick)>,
    pub perspectives: Perspectives,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Viewpoint {
    pub perspective: Perspective,
    pub focus: Option<SlotId>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PlaybackStatus {
    pub first_tick: Tick,
    pub last_keyframe: Tick,
    pub paused: bool,
    pub speed: Speed,
    pub finished: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Reposition {
    pub tick: Tick,
    pub perspective: Perspective,
}

#[derive(Debug)]
pub enum Egress {
    Send(ClientMsg),
    Reposition {
        tick: Tick,
        perspective: Perspective,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DraftAction {
    SetCaptain(SlotId),
    CmBan(HeroId),
    CmPick(HeroId),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Start {
    pub match_id: u64,
    pub rate: TickRate,
    pub perspective: Perspective,
    pub pregame: u32,
    pub timeline: Timeline,
}

#[derive(Debug)]
pub enum Input {
    Connect { name: String, role: Role },
    Chat { audience: Audience, text: String },
    Draft(DraftAction),
    LockIn(HeroId),
    Select(Presented, EntityId),
    Play(Presented, Action),
    QueueOrder(Presented, Action),
    Courier(Presented, crate::api::CourierCommand),
    EndTurn,
    Buy(crate::api::Purchase),
    Transport(Control),
    Perspective(Perspective),
    Focus(Option<SlotId>),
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
    pub connection: Option<dotaoss_proto::PlayerId>,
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

/// Single read-only frame cut sampled once per frame/input event by downstream stages.
pub struct MatchSnapshot<'a> {
    pub at: Instant,
    pub phase: Phase,
    pub match_id: u64,
    pub authority: Authority,
    pub viewpoint: Viewpoint,
    pub lobby: LobbyView<'a>,
    pub frame: Option<WorldFrame<'a>>,
    pub selected_unit: Option<EntityId>,
    pub chat: &'a VecDeque<ChatLine>,
    pub playback: Option<PlaybackStatus>,
}

pub enum Update {
    Lobby,
    Heard(Heard),
    Start(Start),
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
    fn authority(&self) -> Authority;
    fn lobby(&self) -> LobbyView<'_>;
    fn quotes<'a>(
        &'a self,
        view: &'a WorldView,
        seat: SlotId,
    ) -> Option<impl Fn(dotaoss_proto::ItemId) -> crate::api::Quote + 'a>;
    fn issue(&mut self, order: RoutedOrder) -> Result<OutgoingOrder, Self::Error>;
    fn end_turn(&mut self) -> Option<u32>;
    fn pause(&self) -> Option<dotaoss_proto::PauseView>;
    fn reset_watching(&mut self) -> Result<(), Self::Error>;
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
    reposition: Option<Reposition>,
    phase: Phase,
    viewpoint: Viewpoint,
    chat: VecDeque<ChatLine>,
    world: Option<World>,
    selected: Option<EntityId>,
    rejection: Option<(u32, RejectReason)>,
    receipt: Option<(u32, Tick)>,
    last_consumed_raw: Option<Instant>,
    bumped_at: Option<(Instant, Instant)>,
}

impl<S: SessionPort> ClientApp<S> {
    pub fn new(session: S) -> Self {
        Self {
            resources: Resources::default(),
            session,
            queue: Queue::default(),
            outbox: VecDeque::with_capacity(OUTBOX),
            reposition: None,
            phase: Phase::Offline,
            viewpoint: Viewpoint {
                perspective: Perspective::Spectator,
                focus: None,
            },
            chat: VecDeque::with_capacity(CHAT_HISTORY),
            world: None,
            selected: None,
            rejection: None,
            receipt: None,
            last_consumed_raw: None,
            bumped_at: None,
        }
    }

    pub fn quotes<'a>(
        &'a self,
        frame: &'a WorldFrame<'_>,
        seat: SlotId,
    ) -> Option<impl Fn(dotaoss_proto::ItemId) -> crate::api::Quote + 'a> {
        self.session.quotes(frame.shop_view(), seat)
    }

    pub fn quotes_for<'a>(
        &'a self,
        snap: &'a MatchSnapshot<'a>,
    ) -> Option<impl Fn(dotaoss_proto::ItemId) -> crate::api::Quote + 'a> {
        let frame = snap.frame.as_ref()?;
        let seat = snap
            .viewpoint
            .focus
            .or(snap.authority.seat)
            .or_else(|| frame.players().first().map(|p| p.slot))?;
        self.session.quotes(frame.shop_view(), seat)
    }

    fn effective_instant(&self, raw: Instant) -> Instant {
        match self.bumped_at {
            Some((source_raw, stamped)) if raw == source_raw => stamped,
            _ => raw,
        }
    }

    // An input may already be on the wire when its reply arrives on the
    // same coarse browser clock reading. Only advance to the next nanosecond
    // if source rank would otherwise put that reply before its cause.
    fn causal_stamp(&mut self, raw: Instant, source: Source) -> Result<Instant, QueueError> {
        if self.last_consumed_raw.is_some_and(|prev| raw < prev) {
            return Err(QueueError::Late);
        }
        let base = self.effective_instant(raw);
        let stamped = match self.queue.consumed() {
            Some((last, rank)) if base <= last && source < rank => last
                .after(Duration::from_nanos(1))
                .map_err(|_| QueueError::Exhausted)?,
            Some((last, _)) if base < last => last,
            _ => base,
        };
        if stamped > raw {
            self.bumped_at = Some((raw, stamped));
        } else if self.bumped_at.is_some_and(|(_, prev)| raw > prev) {
            self.bumped_at = None;
        }
        Ok(stamped)
    }

    pub fn push_input(&mut self, at: Instant, input: Input) -> Result<(), AppError<S::Error>> {
        let stamped = self
            .causal_stamp(at, Source::Input)
            .map_err(AppError::Queue)?;
        self.queue
            .push(stamped, Source::Input, Work::Input(input))
            .map_err(AppError::Queue)
    }

    pub fn push_server(&mut self, at: Instant, msg: ServerMsg) -> Result<(), AppError<S::Error>> {
        let stamped = self
            .causal_stamp(at, Source::Server)
            .map_err(AppError::Queue)?;
        self.queue
            .push(stamped, Source::Server, Work::Server(Box::new(msg)))
            .map_err(AppError::Queue)
    }

    pub fn push_asset(&mut self, at: Instant, event: AssetEvent) -> Result<(), AppError<S::Error>> {
        let rank = if matches!(event, AssetEvent::Mount { .. }) {
            Source::Control
        } else {
            Source::Asset
        };
        let stamped = self.causal_stamp(at, rank).map_err(AppError::Queue)?;
        self.queue
            .push(stamped, rank, Work::Asset(event))
            .map_err(AppError::Queue)
    }

    pub fn pack(&self) -> Option<&gemdota2_assets::Pack> {
        self.resources.pack()
    }

    pub fn assets(&self) -> Option<&gemdota2_assets::Assets> {
        self.resources.active()
    }

    pub fn descriptor(&self) -> Option<&gemdota2_assets::Descriptor> {
        self.resources.descriptor()
    }

    pub fn residency_version(&self) -> u64 {
        self.resources.residency_version()
    }

    pub fn appearance_key_by_name(
        &self,
        key: &str,
    ) -> Option<gemdota2_assets::AssetKey<gemdota2_assets::Appearance>> {
        self.resources.appearance_key_by_name(key)
    }

    pub fn appearance_by_name(&self, key: &str) -> Option<&gemdota2_assets::Appearance> {
        self.resources.appearance_by_name(key)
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

    pub fn last_dispatch(&self) -> Option<Instant> {
        self.queue.consumed().map(|(at, _)| at)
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

    pub fn take_reposition(&mut self) -> Option<Reposition> {
        self.reposition.take()
    }

    pub fn mark_recorded_finished(&mut self) {
        if let Some(world) = &mut self.world {
            world.mark_recorded_finished();
        }
    }

    pub fn phase(&self) -> Phase {
        self.phase
    }

    pub fn authority(&self) -> Authority {
        self.session.authority()
    }

    pub fn viewpoint(&self) -> Viewpoint {
        self.viewpoint
    }

    pub fn match_id(&self) -> u64 {
        self.world.as_ref().map_or(0, World::match_id)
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

    pub fn pause(&self) -> Option<dotaoss_proto::PauseView> {
        self.session.pause()
    }

    pub fn receipt(&self) -> Option<(u32, Tick)> {
        self.receipt
    }

    /// Last disclosed removal from our connection's delay line. A settled
    /// command may still be refused, queued or superseded by the simulation.
    pub fn settlement(&self) -> Option<dotaoss_proto::OrderSettlement> {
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

    pub fn horizon(&self, at: Instant) -> Result<Option<Tick>, WorldError> {
        let Some(world) = &self.world else {
            return Ok(None);
        };
        world.horizon(self.effective_instant(at))
    }

    pub fn sample(&self, at: Instant) -> Result<WorldFrame<'_>, WorldError> {
        self.world
            .as_ref()
            .ok_or(WorldError::Timing(crate::api::TimingError::NoBaseline))?
            .sample(self.effective_instant(at))
    }

    pub fn snapshot(&self, at: Instant) -> MatchSnapshot<'_> {
        let effective = self.effective_instant(at);
        let frame = self.world.as_ref().and_then(|w| w.sample(effective).ok());
        let match_id = self.world.as_ref().map_or(0, World::match_id);
        let playback = self.world.as_ref().and_then(World::playback_status);
        MatchSnapshot {
            at: effective,
            phase: self.phase,
            match_id,
            authority: self.session.authority(),
            viewpoint: self.viewpoint,
            lobby: self.session.lobby(),
            frame,
            selected_unit: self.selected,
            chat: &self.chat,
            playback,
        }
    }

    pub fn advance_to(
        &mut self,
        now: Instant,
        mut on_tick: impl FnMut(TickContext<'_>),
    ) -> Result<(), AppError<S::Error>> {
        if self.last_consumed_raw.is_some_and(|prev| now < prev) {
            return Err(AppError::Queue(QueueError::Late));
        }
        let effective = self.effective_instant(now);
        if self.bumped_at.is_some_and(|(_, stamped)| now > stamped) {
            self.bumped_at = None;
        }
        self.last_consumed_raw = Some(now);
        while let Some(event) = self.queue.pop_due(effective).map_err(AppError::Queue)? {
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
                        self.reposition = None;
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
            Update::Start(start) => {
                if let Some(world) = &self.world
                    && matches!(start.timeline, Timeline::Recorded { .. })
                {
                    if world.match_id() != start.match_id || world.rate() != start.rate {
                        return Err(AppError::World(WorldError::WrongViewer));
                    }
                } else {
                    self.world = Some(World::start(&start, at));
                    self.viewpoint.perspective = start.perspective;
                    self.phase = Phase::Starting;
                }
            }
            Update::Complete { view, events, scan } => {
                let allowed = self.session.authority().perspectives;
                let world = self.world.as_mut().ok_or(InputError::WrongPhase)?;
                let prev_epoch = world.epoch();
                world
                    .ingest(at, view, &events, scan, allowed, on_tick)
                    .map_err(AppError::World)?;
                self.viewpoint.perspective = world.perspective();
                if world.epoch() != prev_epoch {
                    self.selected = None;
                } else {
                    self.selected = self.selected.filter(|id| world.still_visible(*id));
                }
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

    fn emit(&mut self, at: Instant, egress: Egress) -> Result<(), AppError<S::Error>> {
        match egress {
            Egress::Send(message) => self.enqueue(at, message),
            Egress::Reposition { tick, perspective } => {
                self.reposition = Some(Reposition { tick, perspective });
                Ok(())
            }
        }
    }

    fn route(&mut self, at: Instant, input: Input) -> Result<(), AppError<S::Error>> {
        let auth = self.session.authority();
        let lobby = matches!(self.phase, Phase::Lobby | Phase::Selecting);
        let playing = self.phase == Phase::Playing;
        let active_world = matches!(self.phase, Phase::Playing | Phase::Ended(_));
        let egress = match input {
            Input::Connect { name, role } if self.phase == Phase::Offline => {
                if dotaoss_core::name_fault(&name).is_some() {
                    return Err(InputError::InvalidText.into());
                }
                if self.outbox.len() + 2 > OUTBOX {
                    return Err(AppError::Backpressure);
                }
                self.phase = Phase::Connecting;
                self.enqueue(
                    at,
                    ClientMsg::hello(role, name, None, dotaoss_core::WIRE_FINGERPRINT),
                )?;
                Egress::Send(ClientMsg::Catalogue(dotaoss_core::Catalogue::FULL.prefix()))
            }
            Input::Chat { audience, text } if lobby || playing || self.phase == Phase::Starting => {
                if auth.seek.is_some() {
                    return Err(InputError::Unauthorized.into());
                }
                if dotaoss_core::chat_text_fault(&text).is_some() {
                    return Err(InputError::InvalidText.into());
                }
                if auth.seat.is_some() {
                    if audience == Audience::Spectators {
                        return Err(InputError::InvalidText.into());
                    }
                } else if audience != Audience::Spectators {
                    return Err(InputError::Unauthorized.into());
                }
                Egress::Send(ClientMsg::Say(Line {
                    to: audience,
                    body: Body::Text(text),
                }))
            }
            Input::Draft(action) if self.phase == Phase::Selecting => {
                if auth.seat.is_none() {
                    return Err(InputError::Unauthorized.into());
                }
                let msg = match action {
                    DraftAction::SetCaptain(slot) => ClientMsg::SetCaptain { slot },
                    DraftAction::CmBan(hero) => ClientMsg::CmBan { hero },
                    DraftAction::CmPick(hero) => ClientMsg::CmPick { hero },
                };
                Egress::Send(msg)
            }
            Input::LockIn(hero) if self.phase == Phase::Selecting => {
                if auth.seat.is_none() {
                    return Err(InputError::Unauthorized.into());
                }
                if self.lobby().locked() || !self.lobby().available(hero) {
                    return Err(InputError::WrongPhase.into());
                }
                if self.outbox.len() + 2 > OUTBOX {
                    return Err(AppError::Backpressure);
                }
                self.enqueue(at, ClientMsg::PickHero { hero })?;
                Egress::Send(ClientMsg::SetReady(true))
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
                let slot = auth.seat.ok_or(InputError::Unauthorized)?;
                if self.outbox.len() + 1 > OUTBOX {
                    return Err(AppError::Backpressure);
                }
                let mut routed = self
                    .world
                    .as_ref()
                    .ok_or(InputError::WrongPhase)?
                    .route(stamp, slot, action)?;
                routed.queued = matches!(input, Input::QueueOrder(..))
                    && dotaoss_core::order_queues(routed.order());
                Egress::Send(
                    self.session
                        .issue(routed)
                        .map_err(AppError::Session)?
                        .message(),
                )
            }
            Input::Buy(purchase) if playing => {
                let seat = auth.seat.ok_or(InputError::Unauthorized)?;
                if self.outbox.len() + 1 > OUTBOX {
                    return Err(AppError::Backpressure);
                }
                let routed = self
                    .world
                    .as_ref()
                    .ok_or(InputError::WrongPhase)?
                    .purchase(purchase, seat, &self.session)?;
                Egress::Send(
                    self.session
                        .issue(routed)
                        .map_err(AppError::Session)?
                        .message(),
                )
            }
            Input::Courier(stamp, command) if playing => {
                let seat = auth.seat.ok_or(InputError::Unauthorized)?;
                if self.outbox.len() + 1 > OUTBOX {
                    return Err(AppError::Backpressure);
                }
                let routed = self
                    .world
                    .as_ref()
                    .ok_or(InputError::WrongPhase)?
                    .route_courier(stamp, seat, command)?;
                Egress::Send(
                    self.session
                        .issue(routed)
                        .map_err(AppError::Session)?
                        .message(),
                )
            }
            Input::EndTurn if playing => {
                if auth.seat.is_none() {
                    return Err(InputError::Unauthorized.into());
                }
                if self.outbox.len() + 1 > OUTBOX {
                    return Err(AppError::Backpressure);
                }
                Egress::Send(ClientMsg::Ack {
                    tick: self.session.end_turn().ok_or(InputError::WrongPhase)?,
                })
            }
            Input::Transport(control) if active_world => {
                return self.route_transport(at, auth, playing, control);
            }
            Input::Perspective(perspective) if active_world => {
                return self.route_perspective(at, auth, playing, perspective);
            }
            Input::Focus(slot) if self.world.is_some() => {
                self.viewpoint.focus = slot;
                return Ok(());
            }
            Input::Leave if playing || lobby => {
                if auth.seat.is_none() {
                    return Err(InputError::Unauthorized.into());
                }
                Egress::Send(ClientMsg::LeaveGame)
            }
            _ => return Err(InputError::WrongPhase.into()),
        };
        self.emit(at, egress)
    }

    fn route_transport(
        &mut self,
        at: Instant,
        auth: Authority,
        playing: bool,
        control: Control,
    ) -> Result<(), AppError<S::Error>> {
        match control {
            Control::Pause | Control::Resume => match auth.pause {
                PauseRight::Denied => Err(InputError::Unauthorized.into()),
                PauseRight::Request => {
                    if !playing {
                        return Err(InputError::WrongPhase.into());
                    }
                    let msg = if matches!(control, Control::Pause) {
                        ClientMsg::Pause
                    } else {
                        ClientMsg::Unpause
                    };
                    self.emit(at, Egress::Send(msg))
                }
                PauseRight::Local => {
                    let world = self.world.as_mut().ok_or(InputError::WrongPhase)?;
                    world.control(at, control).map_err(AppError::World)?;
                    Ok(())
                }
            },
            Control::Rate(speed) => {
                if !auth.rate {
                    return Err(InputError::Unauthorized.into());
                }
                let world = self.world.as_mut().ok_or(InputError::WrongPhase)?;
                world
                    .control(at, Control::Rate(speed))
                    .map_err(AppError::World)?;
                Ok(())
            }
            Control::Seek(target) => {
                let Some((first, _)) = auth.seek else {
                    return Err(InputError::Unauthorized.into());
                };
                let clamped = target.max(first);
                let world = self.world.as_mut().ok_or(InputError::WrongPhase)?;
                world
                    .control(at, Control::Seek(clamped))
                    .map_err(AppError::World)?;
                let perspective = world.perspective();
                self.selected = None;
                self.chat.clear();
                if matches!(self.phase, Phase::Ended(_)) {
                    self.phase = Phase::Starting;
                }
                self.session.reset_watching().map_err(AppError::Session)?;
                self.emit(
                    at,
                    Egress::Reposition {
                        tick: clamped,
                        perspective,
                    },
                )
            }
        }
    }

    fn route_perspective(
        &mut self,
        at: Instant,
        auth: Authority,
        playing: bool,
        perspective: Perspective,
    ) -> Result<(), AppError<S::Error>> {
        if !auth.perspectives.contains(perspective) {
            return Err(InputError::Unauthorized.into());
        }
        if let Some((first, _)) = auth.seek {
            let world = self.world.as_mut().ok_or(InputError::WrongPhase)?;
            if world.perspective() == perspective {
                return Ok(());
            }
            let tick = world.horizon(at).map_err(AppError::World)?.unwrap_or(first);
            world
                .set_perspective(perspective)
                .map_err(AppError::World)?;
            self.viewpoint.perspective = perspective;
            self.selected = None;
            self.chat.clear();
            if matches!(self.phase, Phase::Ended(_)) {
                self.phase = Phase::Starting;
            }
            self.session.reset_watching().map_err(AppError::Session)?;
            return self.emit(at, Egress::Reposition { tick, perspective });
        }
        if auth.seat.is_some() {
            return Err(InputError::Unauthorized.into());
        }
        if !playing {
            return Err(InputError::WrongPhase.into());
        }
        let seat = match perspective {
            Perspective::Spectator => None,
            Perspective::Team(team) => {
                let found = self
                    .world
                    .as_ref()
                    .and_then(|w| w.slot_for_team(team, self.viewpoint.focus))
                    .or_else(|| {
                        self.lobby()
                            .seats
                            .iter()
                            .find(|s| s.team == team)
                            .map(|s| s.slot)
                    });
                Some(found.ok_or(InputError::WrongPhase)?)
            }
        };
        self.emit(at, Egress::Send(ClientMsg::ViewAs { seat }))
    }
}
