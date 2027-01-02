//! One event loop for hosts and headless scenarios. The session is a port
//! while the pinned library still links socket code into every native build.
use crate::api::{
    Action, Control, Duration, GameTime, InputError, Instant, Perspective, Presented, Queue,
    QueueError, RoutedOrder, Source, Speed, Tick, TickContext, TickRate, Timeline, World,
    WorldError, WorldFrame,
};
use crate::assets::{AssetError, AssetEvent, Resources};
use crate::squad::{GroupAct, Own, Squad, SquadRules};
use crate::ui::ChatLine;
use alloc::{
    boxed::Box,
    collections::{BTreeMap, VecDeque},
    format,
    string::String,
    sync::Arc,
    vec::Vec,
};
use dotaoss_proto::{
    Audience, Body, ClientMsg, EntityId, EventKind, Heard, HeroId, Line, LobbySlot, OutgoingOrder,
    PickPhase, Ping, RejectReason, Role, SeatKey, ServerMsg, SlotId, Team, UnitKind,
    UnitTemplateId, WorldView,
};

mod last_seen;
mod news;
pub use news::{AegisFate, News, NewsRecord, RuneFate};

const OUTBOX: usize = dotaoss_proto::limits::MAX_ORDERS_PER_TICK + 2;
const CHAT_HISTORY: usize = 128;
const KILL_FEED_HISTORY: usize = 16;
const MULTIKILL_WINDOW_MICROS: i64 = 18_000_000;

/// Typed participant identity for kill/objective announcements; UI resolves localized tokens.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum KillPartyKind {
    Hero {
        name: String,
    },
    Team(Team),
    Courier(Team),
    Roshan,
    Tower {
        team: Team,
        tier: Option<u8>,
    },
    Barracks(Team),
    Ancient(Team),
    Outpost(Team),
    /// By what the game has a name for: its template.
    Ward {
        team: Team,
        template: UnitTemplateId,
    },
}

/// One participant in a kill or objective feed announcement.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KillParty {
    pub seat: Option<SlotId>,
    pub hero: Option<HeroId>,
    pub kind: KillPartyKind,
    pub team: Option<Team>,
}

/// Authoritative kill or objective event stamped at delivery time for mode-blind feed rendering.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KillRecord {
    pub at: Instant,
    pub killer: Option<KillParty>,
    pub victim: KillParty,
    pub bounty: Option<u32>,
    pub streak: u8,
}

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
    pub map: dotaoss_proto::MapId,
    pub preset: dotaoss_proto::RulePreset,
    pub objectives: dotaoss_proto::ObjectiveSet,
    pub rate: TickRate,
    pub perspective: Perspective,
    pub pregame: u32,
    pub timeline: Timeline,
}

/// What the settings of a player say of selecting and of orders.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct OrderRules {
    pub squad: SquadRules,
    /// Nothing but Stop and Hold breaks off a teleport.
    pub keeps_teleport: bool,
    /// Nor any other channel.
    pub keeps_channel: bool,
    /// Nor what a hero does to something of the map, which takes it a while.
    pub keeps_interaction: bool,
}

impl OrderRules {
    /// Whether an order that does not wait is kept from `unit`, which channels something that the
    /// player wants to go on until Stop or Hold.
    #[must_use]
    pub fn hold_back(self, action: Action, unit: &dotaoss_proto::UnitView) -> bool {
        let breaks_off = action.is_for_group() && !matches!(action, Action::Stop | Action::Hold);
        if !breaks_off || unit.statuses.bits & dotaoss_proto::StatusFlags::CHANNELLING == 0 {
            return false;
        }
        let channel = unit
            .action
            .filter(|action| action.phase == dotaoss_proto::ActionPhase::Channel);
        let ability = channel.and_then(|channel| match channel.inflictor {
            Some(dotaoss_proto::Inflictor::Ability(id)) => Some(id),
            _ => None,
        });
        let mut kinds = dotaoss_core::UNIT_KINDS.iter();
        if unit.active_item() == Some(dotaoss_proto::ItemSlot::TOWN_PORTAL) {
            self.keeps_teleport
        } else if ability.is_some() && kinds.any(|kind| kind.interact == ability) {
            self.keeps_interaction
        } else {
            self.keeps_channel
        }
    }
}

#[derive(Debug)]
pub enum Input {
    Connect {
        name: String,
        role: Role,
    },
    Chat {
        audience: Audience,
        text: String,
    },
    /// A mark set on the map for one's own side.
    Ping(Ping),
    Draft(DraftAction),
    LockIn(HeroId),
    Select(Presented, EntityId),
    ToggleSelect(Presented, EntityId),
    SelectGroup(Presented, Vec<EntityId>),
    /// Every unit of one's own but couriers.
    SelectAll {
        with_hero: bool,
    },
    /// What a key does with one of the groups, counted from zero.
    Group {
        number: u8,
        act: GroupAct,
    },
    CycleSelected,
    CycleSelectedPrev,
    Play(Presented, Action),
    QueueOrder(Presented, Action),
    /// An order that every unit of one's own but couriers takes, whatever is in hand.
    PlayByAll(Presented, Action),
    /// What the player's settings say from now on.
    Rules(OrderRules),
    Courier(Presented, crate::api::CourierCommand),
    EndTurn,
    Buy(crate::api::Purchase),
    Give(crate::api::Gift),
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

    /// Whether it is a word to the server, and not for this client alone.
    fn is_for_server(&self) -> bool {
        !matches!(
            self,
            Self::Connect { .. }
                | Self::Select(..)
                | Self::ToggleSelect(..)
                | Self::SelectGroup(..)
                | Self::CycleSelected
                | Self::CycleSelectedPrev
                | Self::Focus(_)
        )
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
    pub fn local_team(self) -> Option<Team> {
        self.seats
            .iter()
            .find(|s| Some(s.slot) == self.slot)
            .map(|s| s.team)
    }

    pub fn available(self, hero: HeroId) -> bool {
        if !self.heroes.contains(&hero) {
            return false;
        }
        if let PickPhase::CaptainsMode(cm) = self.pick {
            return match cm.phase {
                dotaoss_proto::CaptainsModePhase::HeroAssign => {
                    let pool = match self.local_team() {
                        Some(Team::Radiant) => cm.radiant_picks.as_slice(),
                        Some(Team::Dire) => cm.dire_picks.as_slice(),
                        _ => &[],
                    };
                    pool.contains(&hero)
                        && !self
                            .seats
                            .iter()
                            .any(|s| Some(s.slot) != self.slot && s.hero == Some(hero))
                }
                _ => {
                    !cm.bans.contains(&hero)
                        && !cm.radiant_picks.contains(&hero)
                        && !cm.dire_picks.contains(&hero)
                }
            };
        }
        self.same_heroes
            || !self
                .seats
                .iter()
                .any(|s| Some(s.slot) != self.slot && s.hero == Some(hero))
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
    /// Whom the interface tells of: whoever is looked at, or else the active unit in hand.
    pub selected_unit: Option<EntityId>,
    /// Whoever is looked at alone, or else all in hand. `squad` tells who takes the orders.
    pub selected_units: &'a [EntityId],
    pub squad: &'a Squad,
    pub chat: &'a VecDeque<ChatLine>,
    pub kills: &'a VecDeque<KillRecord>,
    /// What else the feed tells of, oldest first.
    pub news: &'a VecDeque<NewsRecord>,
    /// What the chat tells of the players besides what they say.
    pub deeds: &'a VecDeque<NewsRecord>,
    pub playback: Option<PlaybackStatus>,
    pub pause: Option<dotaoss_proto::PauseView>,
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

/// Whether an order is to the whole side or match, and not to a unit.
fn is_global(action: Action) -> bool {
    matches!(
        action,
        Action::Glyph
            | Action::Scan(_)
            | Action::Buyback
            | Action::DropFromStash(_)
            | Action::Cheat(_)
    )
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
    fn issue<E>(
        &mut self,
        order: RoutedOrder,
        enqueue: impl FnOnce(OutgoingOrder) -> Result<(), E>,
    ) -> Result<Result<(), E>, Self::Error>;
    fn end_turn(&mut self) -> Option<Tick>;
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
    kills: VecDeque<KillRecord>,
    news: news::NewsDesk,
    known_heroes: BTreeMap<SlotId, (EntityId, HeroId, Team)>,
    death_watch: HeroDeathWatch,
    last_seen: last_seen::LastSeen,
    multikills: BTreeMap<SlotId, (GameTime, u8)>,
    reposition_target: Option<Tick>,
    world: Option<World>,
    squad: Squad,
    rules: OrderRules,
    rejection: Option<(u32, RejectReason)>,
    receipt: Option<(u32, Tick)>,
    last_consumed_raw: Option<Instant>,
    bumped_at: Option<(Instant, Instant)>,
    /// As whom the server was greeted, to greet it again on another connection.
    greeted_as: Option<(Role, String)>,
    /// The connection broke, and the server has not answered on another one yet.
    link_lost: bool,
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
            kills: VecDeque::with_capacity(KILL_FEED_HISTORY),
            news: news::NewsDesk::default(),
            known_heroes: BTreeMap::new(),
            death_watch: HeroDeathWatch::default(),
            last_seen: last_seen::LastSeen::default(),
            multikills: BTreeMap::new(),
            reposition_target: None,
            world: None,
            squad: Squad::default(),
            rules: OrderRules::default(),
            rejection: None,
            receipt: None,
            last_consumed_raw: None,
            bumped_at: None,
            greeted_as: None,
            link_lost: false,
        }
    }

    /// Reset per-session network/lobby/match state back to `Phase::Offline` while
    /// preserving mounted pack `Resources`.
    pub fn reset_session(&mut self, session: S) {
        self.session = session;
        self.queue = Queue::default();
        self.outbox.clear();
        self.reposition = None;
        self.phase = Phase::Offline;
        self.viewpoint = Viewpoint {
            perspective: Perspective::Spectator,
            focus: None,
        };
        self.chat.clear();
        self.kills.clear();
        self.news.clear();
        self.known_heroes.clear();
        self.death_watch.clear();
        self.last_seen.clear();
        self.multikills.clear();
        self.reposition_target = None;
        self.world = None;
        self.squad.put_down();
        self.rejection = None;
        self.receipt = None;
        self.last_consumed_raw = None;
        self.bumped_at = None;
        self.greeted_as = None;
        self.link_lost = false;
    }

    /// The connection broke and is being made again. What is on stays as it is until the server
    /// answers, and takes no orders: nobody could tell what became of them. Tells whether that is
    /// news.
    pub fn on_link_lost(&mut self) -> bool {
        let is_on = !matches!(
            self.phase,
            Phase::Offline | Phase::Ended(_) | Phase::Disconnected
        );
        let is_news = is_on && !self.link_lost;
        if is_news {
            self.link_lost = true;
            self.outbox.clear();
        }
        is_news
    }

    #[must_use]
    pub fn is_link_lost(&self) -> bool {
        self.link_lost
    }

    /// Say hello on a fresh connection, with the key of the seat that is taken back.
    pub fn greet(
        &mut self,
        at: Instant,
        role: Role,
        name: String,
        key: Option<SeatKey>,
    ) -> Result<(), AppError<S::Error>> {
        if dotaoss_core::name_fault(&name).is_some() {
            return Err(InputError::InvalidText.into());
        }
        self.enqueue(at, ClientMsg::hello(role, name.clone(), key))?;
        self.greeted_as = Some((role, name));
        if self.phase == Phase::Offline {
            self.phase = Phase::Connecting;
        }
        Ok(())
    }

    /// Greet the server again on a connection that takes the place of one that broke. A spectator
    /// asks for the eyes they had, which the server forgets with the connection.
    pub fn greet_again(
        &mut self,
        at: Instant,
        key: Option<SeatKey>,
    ) -> Result<(), AppError<S::Error>> {
        let (role, name) = self.greeted_as.clone().ok_or(InputError::WrongPhase)?;
        self.outbox.clear();
        self.greet(at, role, name, key)?;
        if let Perspective::Team(team) = self.viewpoint.perspective
            && self.session.authority().seat.is_none()
            && let Some(world) = &self.world
            && let Some(seat) = world
                .slot_for_team(team, self.viewpoint.focus)
                .and_then(SlotId::seat)
        {
            self.enqueue(at, ClientMsg::ViewAs { seat: Some(seat) })?;
        }
        Ok(())
    }

    /// Transition an active network session to `Phase::Disconnected` when the host
    /// transport closes unexpectedly.
    pub fn mark_disconnected(&mut self) {
        if matches!(self.phase, Phase::Offline | Phase::Ended(_)) {
            return;
        }
        self.disconnect();
    }

    fn disconnect(&mut self) {
        self.phase = Phase::Disconnected;
        self.world = None;
        self.squad.put_down();
        self.outbox.clear();
        self.reposition = None;
        self.link_lost = false;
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
            .authority
            .seat
            .or(snap.viewpoint.focus)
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

    pub fn pack(&self) -> Option<&gemdota_assets::Pack> {
        self.resources.pack()
    }

    pub fn assets(&self) -> Option<&gemdota_assets::Assets> {
        self.resources.active()
    }

    pub fn boot_descriptor(&self) -> Option<&gemdota_assets::BootDescriptor> {
        self.resources.boot_descriptor()
    }

    pub fn match_descriptor(&self) -> Option<&gemdota_assets::MatchDescriptor> {
        self.resources.match_descriptor()
    }

    /// Changes whenever anything but sounds has arrived, failed or left.
    pub fn residency_version(&self) -> u64 {
        self.resources.residency_version()
    }

    /// Changes whenever sounds have arrived, failed or left.
    pub fn sounds_version(&self) -> u64 {
        self.resources.sounds_version()
    }

    pub fn appearance_key_by_name(
        &self,
        key: &str,
    ) -> Option<gemdota_assets::AssetKey<gemdota_assets::Appearance>> {
        self.resources.appearance_key_by_name(key)
    }

    pub fn appearance_by_name(&self, key: &str) -> Option<&gemdota_assets::Appearance> {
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

    /// Queue an order that the world has routed.
    fn send(&mut self, at: Instant, routed: RoutedOrder) -> Result<(), AppError<S::Error>> {
        let outbox = &mut self.outbox;
        self.session
            .issue(routed, |outgoing| {
                if outbox.len() >= OUTBOX {
                    return Err(AppError::Backpressure);
                }
                outbox.push_back(Transmission {
                    at,
                    message: outgoing.message(),
                });
                Ok(())
            })
            .map_err(AppError::Session)?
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

    fn watch_pause(&mut self, at: Instant) {
        let players = news::Players {
            view: self.world.as_ref().and_then(World::latest_view),
            lobby: self.session.lobby(),
            known: &self.known_heroes,
        };
        self.news.watch_pause(at, self.session.pause(), players);
    }

    pub fn kills(&self) -> &VecDeque<KillRecord> {
        &self.kills
    }

    pub fn next_scene<'a>(
        &self,
        reader: &'a mut crate::api::SceneReader,
    ) -> Option<crate::api::SceneBatch<'a>> {
        reader.next(self.world.as_ref()?)
    }

    pub fn selected(&self) -> Option<EntityId> {
        self.squad.shown()
    }

    pub fn selected_units(&self) -> &[EntityId] {
        self.squad.shown_units()
    }

    /// What the settings of the player say, as it was told last.
    pub fn rules(&self) -> OrderRules {
        self.rules
    }

    pub fn squad(&self) -> &Squad {
        &self.squad
    }

    /// Changes what is in hand, given the units that obey this seat.
    fn change_squad(&mut self, seat: Option<SlotId>, change: impl FnOnce(&mut Squad, &[Own<'_>])) {
        let own = self.world.as_ref().zip(seat).map(|(world, seat)| {
            let scripts = self.resources.match_descriptor();
            world.own_units(seat, scripts.map_or(&[], |all| &all.unit_combat_meta))
        });
        change(&mut self.squad, &own.unwrap_or_default());
    }

    pub fn pause(&self) -> Option<dotaoss_proto::PauseView> {
        self.session.pause()
    }

    #[must_use]
    pub fn session(&self) -> &S {
        &self.session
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
        let frame = self
            .world
            .as_ref()
            .ok_or(WorldError::Timing(crate::api::TimingError::NoBaseline))?
            .sample(self.effective_instant(at))?;
        let placed = self.resources.placed_units(frame.map_id());
        Ok(frame.placed_by_map(placed))
    }

    pub fn snapshot(&self, at: Instant) -> MatchSnapshot<'_> {
        let effective = self.effective_instant(at);
        let frame = self.sample(at).ok();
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
            selected_unit: self.selected(),
            selected_units: self.selected_units(),
            squad: &self.squad,
            chat: &self.chat,
            kills: &self.kills,
            news: self.news.told(),
            deeds: self.news.deeds(),
            playback,
            pause: self.session.pause(),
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
                        self.disconnect();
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
        mut on_tick: impl FnMut(TickContext<'_>),
    ) -> Result<(), AppError<S::Error>> {
        if self.phase == Phase::Disconnected {
            return Err(InputError::WrongPhase.into());
        }
        match self.session.ingest(message).map_err(AppError::Session)? {
            Update::Lobby => {
                self.link_lost = false;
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
                    self.squad.enter(start.match_id);
                    self.death_watch.clear();
                    self.last_seen.clear();
                    self.world = Some(World::start(&start, at));
                    self.viewpoint.perspective = start.perspective;
                    self.phase = Phase::Starting;
                }
            }
            Update::Complete { view, events, scan } => {
                let allowed = self.session.authority().perspectives;
                let lobby = self.session.lobby();
                let world = self.world.as_mut().ok_or(InputError::WrongPhase)?;
                let placed = self.resources.placed_units(world.map_id());
                let prev_perspective = world.perspective();
                let known_heroes = &mut self.known_heroes;
                let death_watch = &mut self.death_watch;
                let last_seen = &mut self.last_seen;
                let multikills = &mut self.multikills;
                let news = &mut self.news;
                let reposition_target = &mut self.reposition_target;
                let mut new_kills = Vec::new();
                world
                    .ingest(at, view, &events, scan, allowed, |ctx| {
                        let mut feed = KillFeedState {
                            lobby,
                            known_heroes,
                            death_watch,
                            last_seen,
                            multikills,
                            reposition_target,
                        };
                        if observe_tick_kills(at, &ctx, &mut feed, &mut new_kills) {
                            news.read(at, &ctx, lobby, feed.known_heroes);
                        }
                        feed.death_watch.remember(ctx.view());
                        on_tick(ctx.placed_by_map(placed));
                    })
                    .map_err(AppError::World)?;
                let perspective = world.perspective();
                let own_hero = self
                    .session
                    .authority()
                    .seat
                    .and_then(|seat| world.hero_entity(seat));
                self.viewpoint.perspective = perspective;
                if perspective != prev_perspective {
                    self.squad.put_down();
                    self.kills.clear();
                    self.news.clear();
                    self.multikills.clear();
                    self.known_heroes.clear();
                    self.death_watch.clear();
                    self.last_seen.clear();
                }
                let scripts = self.resources.match_descriptor();
                let scripts = scripts.map_or(&[][..], |all| &all.unit_combat_meta);
                let world = self.world.as_ref().expect("world checked above");
                let seat = self.session.authority().seat;
                let own = seat.map_or_else(Vec::new, |seat| world.own_units(seat, scripts));
                self.squad
                    .watch(&own, own_hero, |id| world.still_visible(id));
                new_kills.sort_by_key(|&(told, _)| told);
                for (_, record) in new_kills {
                    if self.kills.len() == KILL_FEED_HISTORY {
                        self.kills.pop_front();
                    }
                    self.kills.push_back(record);
                }
                self.watch_pause(at);
                self.phase = Phase::Playing;
            }
            Update::Receipt { seq, earliest } => self.receipt = Some((seq, earliest)),
            Update::Rejected { seq, reason } => self.rejection = Some((seq, reason)),
            Update::Paused(tick) => {
                self.watch_pause(at);
                let world = self.world.as_mut().ok_or(InputError::WrongPhase)?;
                if world.latest_tick() == Some(tick) {
                    world.pause(tick).map_err(AppError::World)?;
                    // Whoever comes back within a pause has missed nothing.
                    if self.phase == Phase::Starting {
                        world.go_on();
                        self.phase = Phase::Playing;
                    }
                }
            }
            Update::Resume => {
                self.rejection = None;
                self.receipt = None;
                let world = self.world.as_mut().ok_or(InputError::WrongPhase)?;
                world.reconnect();
                // Kills in between are not told, so none of them follows on one before.
                self.death_watch.clear();
                self.multikills.clear();
                self.outbox.clear();
                self.link_lost = false;
                self.phase = Phase::Starting;
            }
            Update::End(outcome) => {
                self.link_lost = false;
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
        if self.link_lost && input.is_for_server() {
            return Err(InputError::LinkLost.into());
        }
        let egress = match input {
            Input::Connect { name, role } if self.phase == Phase::Offline => {
                return self.greet(at, role, name, None);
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
            Input::Ping(ping) if playing => {
                if auth.seat.is_none() || auth.seek.is_some() {
                    return Err(InputError::Unauthorized.into());
                }
                Egress::Send(ClientMsg::Say(Line {
                    to: Audience::Team,
                    body: Body::Ping(ping),
                }))
            }
            Input::Draft(action) if self.phase == Phase::Selecting => {
                if auth.seat.is_none() {
                    return Err(InputError::Unauthorized.into());
                }
                let msg = match action {
                    DraftAction::SetCaptain(slot) => {
                        ClientMsg::Draft(dotaoss_proto::DraftAction::SetCaptain(
                            slot.seat().ok_or(InputError::InvalidSlot)?,
                        ))
                    }
                    DraftAction::CmBan(hero) => {
                        ClientMsg::Draft(dotaoss_proto::DraftAction::Ban(hero))
                    }
                    DraftAction::CmPick(hero) => {
                        ClientMsg::Draft(dotaoss_proto::DraftAction::Draft(hero))
                    }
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
                self.enqueue(
                    at,
                    ClientMsg::Draft(dotaoss_proto::DraftAction::PickHero(hero)),
                )?;
                Egress::Send(ClientMsg::Draft(dotaoss_proto::DraftAction::SetReady(true)))
            }
            Input::Select(stamp, id) if playing => {
                self.world
                    .as_ref()
                    .ok_or(InputError::WrongPhase)?
                    .confirm_target(stamp, id)?;
                self.change_squad(auth.seat, |squad, own| squad.select(id, own));
                return Ok(());
            }
            Input::ToggleSelect(stamp, id) if playing => {
                let world = self.world.as_ref().ok_or(InputError::WrongPhase)?;
                world.confirm_target(stamp, id)?;
                self.change_squad(auth.seat, |squad, own| squad.toggle(id, own));
                return Ok(());
            }
            Input::SelectGroup(stamp, mut ids) if playing => {
                let world = self.world.as_ref().ok_or(InputError::WrongPhase)?;
                ids.retain(|&id| world.confirm_target(stamp, id).is_ok());
                self.change_squad(auth.seat, |squad, own| squad.take_own(&ids, own));
                return Ok(());
            }
            Input::SelectAll { with_hero } if playing => {
                self.change_squad(auth.seat, |squad, own| squad.take_all(own, with_hero));
                return Ok(());
            }
            Input::CycleSelected if playing => {
                self.change_squad(auth.seat, |squad, own| squad.step(own, true));
                return Ok(());
            }
            Input::CycleSelectedPrev if playing => {
                self.change_squad(auth.seat, |squad, own| squad.step(own, false));
                return Ok(());
            }
            Input::Group { number, act } if playing => {
                self.change_squad(auth.seat, |squad, own| squad.group(number, act, own));
                return Ok(());
            }
            Input::Rules(rules) => {
                self.rules = rules;
                self.squad.set_rules(rules.squad);
                return Ok(());
            }
            Input::Play(stamp, action)
            | Input::QueueOrder(stamp, action)
            | Input::PlayByAll(stamp, action)
                if playing =>
            {
                let slot = auth.seat.ok_or(InputError::Unauthorized)?;
                let queued = matches!(input, Input::QueueOrder(..));
                let by_all = matches!(input, Input::PlayByAll(..));
                let world = self.world.as_ref().ok_or(InputError::WrongPhase)?;
                let own_hero = world.hero_entity(slot);
                let mut targets = self.targets_of(world, slot, action, by_all);
                if !queued {
                    let is_held_back = |id| world.is_held_back(id, action, self.rules);
                    targets.retain(|&id| !id.or(own_hero).is_some_and(is_held_back));
                    if targets.is_empty() {
                        return Ok(());
                    }
                }
                let mut routed_orders = Vec::with_capacity(targets.len());
                let mut first_err: Option<InputError> = None;
                for unit in targets {
                    match world.route_for(stamp, slot, unit, action) {
                        Ok(mut routed) => {
                            if queued
                                && let dotaoss_proto::RecordedOrder::Unit { order, queue, .. } =
                                    &mut routed.order
                                && dotaoss_core::order_queues(order)
                            {
                                *queue = dotaoss_proto::QueueMode::Append;
                            }
                            routed_orders.push(routed);
                        }
                        Err(err) => {
                            if first_err.is_none() {
                                first_err = Some(err);
                            }
                        }
                    }
                }
                if routed_orders.is_empty() {
                    if let Some(err) = first_err {
                        return Err(err.into());
                    }
                    return Ok(());
                }
                if self.outbox.len() + routed_orders.len() > OUTBOX {
                    return Err(AppError::Backpressure);
                }
                let outbox = &mut self.outbox;
                for routed in routed_orders {
                    let is_to_unit =
                        matches!(routed.order, dotaoss_proto::RecordedOrder::Unit { .. });
                    self.session
                        .issue(routed, |outgoing| {
                            if outbox.len() >= OUTBOX {
                                return Err(AppError::Backpressure);
                            }
                            outbox.push_back(Transmission {
                                at,
                                message: outgoing.message(),
                            });
                            Ok(())
                        })
                        .map_err(AppError::Session)??;
                    // An order that a unit takes brings the interface back to those in hand. One
                    // that is turned down does not, and neither does a cheat or a glyph.
                    if is_to_unit {
                        self.squad.come_back();
                    }
                }
                return Ok(());
            }
            Input::Give(gift) if playing => {
                let seat = auth.seat.ok_or(InputError::Unauthorized)?;
                let world = self.world.as_ref().ok_or(InputError::WrongPhase)?;
                let action = Action::UnitCheat {
                    cheat: gift.cheat,
                    skip_own_hero: false,
                };
                let routed = world.route_for(gift.shown, seat, Some(gift.to), action)?;
                return self.send(at, routed);
            }
            Input::Buy(purchase) if playing => {
                let seat = auth.seat.ok_or(InputError::Unauthorized)?;
                let routed = self
                    .world
                    .as_ref()
                    .ok_or(InputError::WrongPhase)?
                    .purchase(purchase, seat, &self.session)?;
                return self.send(at, routed);
            }
            Input::Courier(stamp, command) if playing => {
                let seat = auth.seat.ok_or(InputError::Unauthorized)?;
                let routed = self
                    .world
                    .as_ref()
                    .ok_or(InputError::WrongPhase)?
                    .route_courier(stamp, seat, command)?;
                return self.send(at, routed);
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
                // Who only watches sees the player they turn to, and not whom they looked at before.
                let hero = slot.zip(self.world.as_ref());
                let hero = hero.and_then(|(slot, world)| world.hero_entity(slot));
                if auth.seat.is_none() && self.squad.shown() != hero {
                    self.squad.come_back();
                }
                return Ok(());
            }
            Input::Leave if playing || lobby => {
                if auth.seat.is_none() {
                    return Err(InputError::Unauthorized.into());
                }
                Egress::Send(ClientMsg::Match(dotaoss_proto::MatchAction::Leave))
            }
            _ => return Err(InputError::WrongPhase.into()),
        };
        self.emit(at, egress)
    }

    /// The units that an order goes to, each by itself: those in hand, whoever is looked at. An order
    /// that names nobody is for the hero of the seat.
    fn targets_of(
        &self,
        world: &World,
        slot: SlotId,
        action: Action,
        by_all: bool,
    ) -> Vec<Option<EntityId>> {
        let obeys = |id: EntityId| world.is_unit_controllable(id, slot);
        let hand = self.squad.units();
        if is_global(action) {
            return alloc::vec![None];
        }
        if by_all && action.is_for_group() {
            // Measured on live Dota (`dota_player_multipler_orders 1` in Hero Demo): Ctrl+order
            // moves all living owned non-courier units PLUS any controllable units currently in
            // hand (e.g. a directly selected or boxed Demo enemy/ally).
            let own = world.own_units(slot, &[]);
            let own = own.iter().filter(|unit| {
                unit.is_alive && ((unit.is_owned && !unit.is_courier) || hand.contains(&unit.id))
            });
            return own.map(|unit| Some(unit.id)).collect();
        }
        if !action.is_for_group() {
            return alloc::vec![self.squad.active().filter(|&id| obeys(id))];
        }
        let skips_own_hero = matches!(
            action,
            Action::UnitCheat {
                skip_own_hero: true,
                ..
            }
        );
        let own_hero = world.hero_entity(slot).filter(|_| skips_own_hero);
        let hand = hand.iter().copied();
        let hand = hand.filter(|&id| Some(id) != own_hero && obeys(id));
        let hand: Vec<_> = hand.map(Some).collect();
        if hand.is_empty() && !skips_own_hero {
            return alloc::vec![None];
        }
        hand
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
                        ClientMsg::Match(dotaoss_proto::MatchAction::Pause)
                    } else {
                        ClientMsg::Match(dotaoss_proto::MatchAction::Unpause)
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
                self.squad.put_down();
                self.chat.clear();
                self.kills.clear();
                self.news.clear();
                self.multikills.clear();
                self.known_heroes.clear();
                self.death_watch.clear();
                self.last_seen.clear();
                self.reposition_target = Some(clamped);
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
            self.squad.put_down();
            self.chat.clear();
            self.kills.clear();
            self.news.clear();
            self.multikills.clear();
            self.known_heroes.clear();
            self.death_watch.clear();
            self.last_seen.clear();
            self.reposition_target = Some(tick);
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
                Some(found.and_then(SlotId::seat).ok_or(InputError::WrongPhase)?)
            }
        };
        self.emit(at, Egress::Send(ClientMsg::ViewAs { seat }))
    }
}

fn seat_name(lobby: LobbyView<'_>, slot: SlotId) -> String {
    lobby
        .seats
        .iter()
        .find(|s| s.slot == slot)
        .map(|s| s.name.clone())
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| format!("Player {}", usize::from(slot.index()) + 1))
}

#[derive(Debug, Clone, Copy)]
struct SeenUnit {
    kind: UnitKind,
    team: Team,
    hero: Option<HeroId>,
    owner: Option<SlotId>,
    is_illusion: bool,
}

impl SeenUnit {
    fn matches_seat(self, player: &dotaoss_proto::PlayerView) -> bool {
        !self.is_illusion
            && self.team == player.team
            && self.hero == Some(player.hero)
            && self.owner.is_none_or(|slot| slot == player.slot)
    }
}

#[derive(Debug, Clone)]
struct SkippedFall {
    told: (Tick, usize),
    at: Instant,
    unit: EntityId,
    killer: Option<EntityId>,
    credited_hero: Option<EntityId>,
    denied: bool,
    bounty: Option<u32>,
    record: bool,
    victim: Option<(SlotId, HeroId, Team)>,
}

struct FallCandidate {
    body: EntityId,
    seen: Option<SeenUnit>,
    credited: bool,
    pending_index: Option<usize>,
}

/// Tracks prior tick's scoreboard counts and visible units so enemy hero deaths (and unseen
/// enemy killers) resolve accurately when `PlayerView.unit` is withheld for enemies, without
/// misidentifying dying enemy illusions or lane creeps as hero deaths.
#[derive(Debug, Default)]
struct HeroDeathWatch {
    last_tick: Option<Tick>,
    board: BTreeMap<SlotId, (u16, u16)>,
    seen: BTreeMap<EntityId, SeenUnit>,
    pending: Vec<SkippedFall>,
}

impl HeroDeathWatch {
    fn clear(&mut self) {
        self.last_tick = None;
        self.board.clear();
        self.seen.clear();
        self.pending.clear();
    }

    fn resolve_fallen(
        &mut self,
        at: Instant,
        ctx: &TickContext<'_>,
        known: &mut BTreeMap<SlotId, (EntityId, HeroId, Team)>,
        last_seen: &last_seen::LastSeen,
        record_skipped: bool,
    ) -> Vec<SkippedFall> {
        let Some(v) = ctx.view() else {
            self.buffer_skipped(at, ctx, known, last_seen, record_skipped);
            return Vec::new();
        };

        let mut pending = core::mem::take(&mut self.pending);
        let ticks_missing = self.has_missing_ticks(v);
        let mut lost = self.lost_seats(v);
        claim_known_falls(v, ctx, known, &mut pending, &mut lost);
        if !lost.is_empty() {
            let (ranked, unexplained) = self.collect_candidates(v, ctx, known, last_seen, &pending);
            match_remaining_falls(
                ranked,
                unexplained,
                ticks_missing,
                known,
                &mut pending,
                &mut lost,
            );
        }
        pending
    }

    fn buffer_skipped(
        &mut self,
        at: Instant,
        ctx: &TickContext<'_>,
        known: &BTreeMap<SlotId, (EntityId, HeroId, Team)>,
        last_seen: &last_seen::LastSeen,
        record_skipped: bool,
    ) {
        for (index, fact) in ctx.facts().enumerate() {
            if let EventKind::Died {
                unit,
                killer,
                credited_hero,
                denied,
                ..
            } = fact.event()
            {
                let victim = known
                    .iter()
                    .find(|(_, (id, _, _))| id == unit)
                    .map(|(&slot, &(_, hero, team))| (slot, hero, team));
                if victim.is_none()
                    && (last_seen.party(*unit).is_some()
                        || self
                            .seen
                            .get(unit)
                            .is_some_and(|u| u.hero.is_none() || u.is_illusion))
                {
                    continue;
                }
                self.pending.push(SkippedFall {
                    told: (ctx.tick(), index),
                    at,
                    unit: *unit,
                    killer: *killer,
                    credited_hero: credited_hero.as_deref().copied(),
                    denied: *denied,
                    bounty: kill_bounty(ctx, *unit),
                    record: record_skipped,
                    victim,
                });
            }
        }
    }

    fn has_missing_ticks(&self, v: &WorldView) -> bool {
        self.last_tick.is_none_or(|prev| {
            v.tick
                .since(prev)
                .is_none_or(|gap| (gap.count() as usize) > v.skipped_ticks.len() + 1)
        })
    }

    fn lost_seats<'a>(&self, v: &'a WorldView) -> Vec<(&'a dotaoss_proto::PlayerView, u16)> {
        v.players
            .iter()
            .filter_map(|p| {
                if p.unit.is_some() {
                    return None;
                }
                let &(_, prev_deaths) = self.board.get(&p.slot)?;
                let delta = p.deaths.saturating_sub(prev_deaths);
                (delta > 0).then_some((p, delta))
            })
            .collect()
    }

    fn classify_candidate(
        &self,
        v: &WorldView,
        last_seen: &last_seen::LastSeen,
        body: EntityId,
        credited: bool,
        pending_index: Option<usize>,
    ) -> Option<FallCandidate> {
        if v.unit(body).is_some()
            || last_seen.party(body).is_some()
            || v.players.iter().any(|p| p.unit == Some(body))
        {
            return None;
        }
        let seen = self.seen.get(&body).copied();
        if seen.is_some_and(|u| u.hero.is_none() || u.is_illusion) {
            return None;
        }
        Some(FallCandidate {
            body,
            seen,
            credited,
            pending_index,
        })
    }

    fn collect_candidates(
        &self,
        v: &WorldView,
        ctx: &TickContext<'_>,
        known: &BTreeMap<SlotId, (EntityId, HeroId, Team)>,
        last_seen: &last_seen::LastSeen,
        pending: &[SkippedFall],
    ) -> (Vec<FallCandidate>, Vec<FallCandidate>) {
        let mut ranked = Vec::new();
        let mut unexplained = Vec::new();
        let mut push = |cand: FallCandidate| {
            if cand.credited || cand.seen.is_some() {
                ranked.push(cand);
            } else {
                unexplained.push(cand);
            }
        };
        for (idx, fall) in pending.iter().enumerate() {
            if fall.victim.is_some() {
                continue;
            }
            if let Some(cand) = self.classify_candidate(
                v,
                last_seen,
                fall.unit,
                fall.credited_hero.is_some(),
                Some(idx),
            ) {
                push(cand);
            }
        }
        for fact in ctx.facts() {
            if let EventKind::Died {
                unit,
                credited_hero,
                ..
            } = fact.event()
                && known_seat(v, *unit, known).is_none()
                && let Some(cand) =
                    self.classify_candidate(v, last_seen, *unit, credited_hero.is_some(), None)
            {
                push(cand);
            }
        }
        (ranked, unexplained)
    }

    fn seen_party(
        &self,
        entity: EntityId,
        view: Option<&WorldView>,
        lobby: LobbyView<'_>,
    ) -> Option<KillParty> {
        let u = self.seen.get(&entity)?;
        if !u.is_illusion
            && let Some(hero) = u.hero
        {
            if let Some(slot) = u.owner {
                let matches_view = view.is_none_or(|v| {
                    v.player(slot)
                        .is_some_and(|p| p.hero == hero && p.team == u.team)
                });
                return matches_view.then(|| hero_party(lobby, slot, hero, u.team));
            }
            let v = view?;
            let mut matches = v
                .players
                .iter()
                .filter(|p| p.hero == hero && p.team == u.team);
            let p = matches.next()?;
            return matches
                .next()
                .is_none()
                .then(|| hero_party(lobby, p.slot, p.hero, p.team));
        }
        Some(unit_kill_party(
            u.kind,
            u.team,
            u.owner,
            u.hero,
            u.is_illusion,
        ))
    }

    fn scorer<'a>(
        &self,
        view: &'a WorldView,
        fallen_team: Team,
    ) -> Option<&'a dotaoss_proto::PlayerView> {
        let mut risen = view.players.iter().filter(|p| {
            p.team != fallen_team
                && p.unit.is_none()
                && self
                    .board
                    .get(&p.slot)
                    .is_some_and(|&(kills, _)| kills < p.kills)
        });
        let scorer = risen.next()?;
        risen.next().is_none().then_some(scorer)
    }

    fn remember(&mut self, view: Option<&WorldView>) {
        let Some(v) = view else { return };
        self.last_tick = Some(v.tick);
        self.board = v
            .players
            .iter()
            .map(|p| (p.slot, (p.kills, p.deaths)))
            .collect();
        self.seen = v
            .units
            .iter()
            .map(|u| {
                (
                    u.id,
                    SeenUnit {
                        kind: u.kind,
                        team: u.team,
                        hero: u.hero,
                        owner: u.owner,
                        is_illusion: u.is_illusion,
                    },
                )
            })
            .collect();
    }
}

fn known_seat(
    v: &WorldView,
    unit: EntityId,
    known: &BTreeMap<SlotId, (EntityId, HeroId, Team)>,
) -> Option<(SlotId, HeroId, Team)> {
    if let Some(u) = v.unit(unit) {
        return crate::world::seat_of(v, u).map(|p| (p.slot, p.hero, p.team));
    }
    if let Some(p) = v.players.iter().find(|p| p.unit == Some(unit)) {
        return Some((p.slot, p.hero, p.team));
    }
    known
        .iter()
        .find(|(_, (id, _, _))| *id == unit)
        .map(|(&slot, &(_, hero, team))| (slot, hero, team))
}

fn claim_lost(lost: &mut Vec<(&dotaoss_proto::PlayerView, u16)>, slot: SlotId) {
    if let Some(pos) = lost.iter().position(|(p, _)| p.slot == slot) {
        lost[pos].1 = lost[pos].1.saturating_sub(1);
        if lost[pos].1 == 0 {
            lost.remove(pos);
        }
    }
}

fn claim_known_falls(
    v: &WorldView,
    ctx: &TickContext<'_>,
    known: &BTreeMap<SlotId, (EntityId, HeroId, Team)>,
    pending: &mut [SkippedFall],
    lost: &mut Vec<(&dotaoss_proto::PlayerView, u16)>,
) {
    for fall in pending {
        if let Some((slot, _, _)) = fall.victim {
            claim_lost(lost, slot);
        } else if let Some((slot, hero, team)) = known_seat(v, fall.unit, known) {
            fall.victim = Some((slot, hero, team));
            claim_lost(lost, slot);
        }
    }
    for fact in ctx.facts() {
        if let EventKind::Died { unit, .. } = fact.event()
            && let Some((slot, _, _)) = known_seat(v, *unit, known)
        {
            claim_lost(lost, slot);
        }
    }
}

fn match_remaining_falls(
    mut ranked: Vec<FallCandidate>,
    unexplained: Vec<FallCandidate>,
    ticks_missing: bool,
    known: &mut BTreeMap<SlotId, (EntityId, HeroId, Team)>,
    pending: &mut [SkippedFall],
    lost: &mut Vec<(&dotaoss_proto::PlayerView, u16)>,
) {
    ranked.sort_by_key(|c| (!c.credited, c.seen.is_none(), c.pending_index.is_none()));
    let mut current_tick_claimed = Vec::new();
    let mut assign =
        |cand: &FallCandidate, pos: usize, lost: &mut Vec<(&dotaoss_proto::PlayerView, u16)>| {
            let player = lost[pos].0;
            if let Some(p_idx) = cand.pending_index {
                pending[p_idx].victim = Some((player.slot, player.hero, player.team));
                if !current_tick_claimed.contains(&player.slot) {
                    known.insert(player.slot, (cand.body, player.hero, player.team));
                }
            } else {
                known.insert(player.slot, (cand.body, player.hero, player.team));
                current_tick_claimed.push(player.slot);
            }
            lost[pos].1 = lost[pos].1.saturating_sub(1);
            if lost[pos].1 == 0 {
                lost.remove(pos);
            }
        };
    for idx in 0..ranked.len() {
        if lost.is_empty() {
            break;
        }
        let cand = &ranked[idx];
        let fits = |p: &dotaoss_proto::PlayerView| {
            cand.seen.map_or(cand.credited, |seen| seen.matches_seat(p))
        };
        let claimed_by_later_seen = |p: &dotaoss_proto::PlayerView| {
            ranked[idx + 1..]
                .iter()
                .any(|later| later.seen.is_some_and(|s| s.matches_seat(p)))
        };
        let chosen = if cand.seen.is_none() {
            lost.iter()
                .position(|(p, _)| fits(p) && !claimed_by_later_seen(p))
                .or_else(|| lost.iter().position(|(p, _)| fits(p)))
        } else {
            lost.iter().position(|(p, _)| fits(p))
        };
        if let Some(pos) = chosen {
            assign(cand, pos, lost);
        }
    }
    // Every hero's fall is told to both sides; when no ticks are missing and one seat's
    // remaining deaths equal the exact count of remaining unexplained falls, each belongs to it.
    if !ticks_missing && lost.len() == 1 && unexplained.len() == usize::from(lost[0].1) {
        for cand in &unexplained {
            assign(cand, 0, lost);
        }
    }
}

fn hero_party(lobby: LobbyView<'_>, slot: SlotId, hero: HeroId, team: Team) -> KillParty {
    KillParty {
        seat: Some(slot),
        hero: Some(hero),
        kind: KillPartyKind::Hero {
            name: seat_name(lobby, slot),
        },
        team: Some(team),
    }
}

fn update_known_heroes(
    view: Option<&WorldView>,
    known: &mut BTreeMap<SlotId, (EntityId, HeroId, Team)>,
) {
    let Some(v) = view else { return };
    for p in &v.players {
        if let Some(id) = p.unit {
            known.insert(p.slot, (id, p.hero, p.team));
        }
    }
}

fn resolve_hero_party(
    entity: EntityId,
    view: Option<&WorldView>,
    lobby: LobbyView<'_>,
    known: &BTreeMap<SlotId, (EntityId, HeroId, Team)>,
) -> Option<KillParty> {
    if let Some(v) = view {
        if let Some(u) = v.unit(entity) {
            return crate::world::seat_of(v, u).map(|p| hero_party(lobby, p.slot, p.hero, p.team));
        }
        if let Some(p) = v.players.iter().find(|p| p.unit == Some(entity)) {
            return Some(hero_party(lobby, p.slot, p.hero, p.team));
        }
    }
    let (&slot, &(_, hero, team)) = known.iter().find(|(_, (id, _, _))| *id == entity)?;
    Some(hero_party(lobby, slot, hero, team))
}

struct KillFeedState<'a> {
    lobby: LobbyView<'a>,
    known_heroes: &'a mut BTreeMap<SlotId, (EntityId, HeroId, Team)>,
    death_watch: &'a mut HeroDeathWatch,
    last_seen: &'a mut last_seen::LastSeen,
    multikills: &'a mut BTreeMap<SlotId, (GameTime, u8)>,
    reposition_target: &'a mut Option<Tick>,
}

fn observe_tick_kills(
    at: Instant,
    ctx: &TickContext<'_>,
    state: &mut KillFeedState<'_>,
    out: &mut Vec<((Tick, usize), KillRecord)>,
) -> bool {
    update_known_heroes(ctx.view(), state.known_heroes);
    state.last_seen.watch(ctx.view());
    let suppress = state
        .reposition_target
        .is_some_and(|target| ctx.tick() < target);
    let resolved_skipped =
        state
            .death_watch
            .resolve_fallen(at, ctx, state.known_heroes, state.last_seen, !suppress);
    if suppress {
        return false;
    }
    *state.reposition_target = None;
    let kill_env = KillRecordEnv {
        lobby: state.lobby,
        known_heroes: state.known_heroes,
        last_seen: state.last_seen,
        death_watch: state.death_watch,
    };
    for fall in resolved_skipped {
        if !fall.record || fall.denied {
            continue;
        }
        if let Some((slot, hero, team)) = fall.victim {
            push_kill_record(
                fall.at,
                ctx.view(),
                None,
                kill_env,
                state.multikills,
                out,
                FallRecord {
                    told: fall.told,
                    victim: hero_party(state.lobby, slot, hero, team),
                    killer: fall.killer,
                    credited_hero: fall.credited_hero,
                    bounty: fall.bounty,
                },
            );
        }
    }
    collect_kill_records(at, ctx, kill_env, state.multikills, out);
    true
}

#[derive(Clone, Copy)]
struct KillRecordEnv<'a> {
    lobby: LobbyView<'a>,
    known_heroes: &'a BTreeMap<SlotId, (EntityId, HeroId, Team)>,
    last_seen: &'a last_seen::LastSeen,
    death_watch: &'a HeroDeathWatch,
}

struct FallRecord {
    told: (Tick, usize),
    victim: KillParty,
    killer: Option<EntityId>,
    credited_hero: Option<EntityId>,
    bounty: Option<u32>,
}

fn kill_bounty(ctx: &TickContext<'_>, unit: EntityId) -> Option<u32> {
    let sum: i32 = ctx
        .facts()
        .filter_map(|other| match other.event() {
            EventKind::Paid {
                from,
                payment:
                    dotaoss_proto::Payment::Gold {
                        gross,
                        why: dotaoss_proto::GoldWhy::KillBounty,
                        ..
                    },
                ..
            } if *from == Some(unit) => Some((*gross).max(0)),
            _ => None,
        })
        .fold(0i32, i32::saturating_add);
    (sum > 0).then_some(sum as u32)
}

fn unit_kill_party(
    unit_kind: UnitKind,
    team: Team,
    owner: Option<SlotId>,
    hero: Option<HeroId>,
    is_illusion: bool,
) -> KillParty {
    let kind = match unit_kind {
        UnitKind::Roshan => KillPartyKind::Roshan,
        UnitKind::Courier => KillPartyKind::Courier(team),
        UnitKind::Tower => KillPartyKind::Tower { team, tier: None },
        UnitKind::Barracks => KillPartyKind::Barracks(team),
        UnitKind::Ancient => KillPartyKind::Ancient(team),
        UnitKind::Outpost => KillPartyKind::Outpost(team),
        _ => KillPartyKind::Team(team),
    };
    KillParty {
        seat: owner,
        hero: (!is_illusion).then_some(hero).flatten(),
        kind,
        team: Some(team),
    }
}

fn resolve_killer_party(
    fall: &FallRecord,
    view: Option<&WorldView>,
    env: KillRecordEnv<'_>,
) -> Option<KillParty> {
    fall.credited_hero
        .or(fall.killer)
        .and_then(|k| {
            resolve_hero_party(k, view, env.lobby, env.known_heroes)
                .or_else(|| {
                    let u = view?.unit(k)?;
                    Some(unit_kill_party(
                        u.kind,
                        u.team,
                        u.owner,
                        u.hero,
                        u.is_illusion,
                    ))
                })
                .or_else(|| env.death_watch.seen_party(k, view, env.lobby))
        })
        .or_else(|| {
            // A rise in kills names the killer only of a fall that was credited to a hero.
            fall.credited_hero?;
            let fallen_team = fall.victim.hero.and(fall.victim.team)?;
            let p = env.death_watch.scorer(view?, fallen_team)?;
            Some(hero_party(env.lobby, p.slot, p.hero, p.team))
        })
}

fn push_kill_record(
    at: Instant,
    view: Option<&WorldView>,
    game_time: Option<GameTime>,
    env: KillRecordEnv<'_>,
    multikills: &mut BTreeMap<SlotId, (GameTime, u8)>,
    out: &mut Vec<((Tick, usize), KillRecord)>,
    fall: FallRecord,
) {
    let killer_party = resolve_killer_party(&fall, view, env);
    let streak = if fall.victim.hero.is_some()
        && let (Some(seat), Some(gt)) = (killer_party.as_ref().and_then(|k| k.seat), game_time)
    {
        let next = match multikills.get(&seat).copied() {
            Some((prev_t, count))
                if gt.micros() >= prev_t.micros()
                    && gt.micros() - prev_t.micros() <= MULTIKILL_WINDOW_MICROS =>
            {
                count.saturating_add(1)
            }
            _ => 1,
        };
        multikills.insert(seat, (gt, next));
        next
    } else {
        0
    };
    out.push((
        fall.told,
        KillRecord {
            at,
            killer: killer_party,
            victim: fall.victim,
            bounty: fall.bounty,
            streak,
        },
    ));
}

fn collect_kill_records(
    at: Instant,
    ctx: &TickContext<'_>,
    env: KillRecordEnv<'_>,
    multikills: &mut BTreeMap<SlotId, (GameTime, u8)>,
    out: &mut Vec<((Tick, usize), KillRecord)>,
) {
    let view = ctx.view();
    let game_time = ctx.game_time();
    for (index, fact) in ctx.facts().enumerate() {
        let told = (ctx.tick(), index);
        match fact.event() {
            EventKind::Died {
                unit,
                killer,
                credited_hero,
                denied,
                ..
            } => {
                let bounty = kill_bounty(ctx, *unit);
                let victim = if let Some(hero) =
                    resolve_hero_party(*unit, view, env.lobby, env.known_heroes)
                {
                    // Skipped-tick hero falls wait for the next whole view so killers and
                    // chronological order resolve alongside withheld enemies; denials are told
                    // in words of their own.
                    if view.is_none() || *denied {
                        continue;
                    }
                    hero
                } else if let Some(fallen) = env.last_seen.party(*unit) {
                    // A ward that has stood its time has no killer.
                    let is_ward = matches!(fallen.kind, KillPartyKind::Ward { .. });
                    if is_ward && (killer.is_none() || *denied) {
                        continue;
                    }
                    fallen.clone()
                } else {
                    continue;
                };
                push_kill_record(
                    at,
                    view,
                    game_time,
                    env,
                    multikills,
                    out,
                    FallRecord {
                        told,
                        victim,
                        killer: *killer,
                        credited_hero: credited_hero.as_deref().copied(),
                        bounty,
                    },
                );
            }
            EventKind::StructureDestroyed {
                unit,
                team,
                kind,
                tier,
                ..
            } => {
                let is_denied = ctx.facts().any(|other| {
                    matches!(other.event(), EventKind::Died { unit: fallen, denied: true, .. } if fallen == unit)
                });
                let party_kind = match kind {
                    UnitKind::Tower if is_denied => continue,
                    UnitKind::Tower => KillPartyKind::Tower {
                        team: *team,
                        tier: *tier,
                    },
                    UnitKind::Barracks => KillPartyKind::Barracks(*team),
                    UnitKind::Ancient => KillPartyKind::Ancient(*team),
                    _ => continue,
                };
                out.push((
                    told,
                    KillRecord {
                        at,
                        killer: None,
                        victim: KillParty {
                            seat: None,
                            hero: None,
                            kind: party_kind,
                            team: Some(*team),
                        },
                        bounty: None,
                        streak: 0,
                    },
                ));
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod death_watch_tests {
    use super::*;
    use crate::api::{Clock, Manual};
    use alloc::vec;
    use dotaoss_proto::{
        ActivityView, Angle, Attributes, Fixed, GameSpan, GoldWhy, Payment, PlayerId, PlayerView,
        RulePreset, SkippedTick, StatusFlags, TickRate, Ticks, UnitUpgrades, UnitView, Vec2,
    };

    const OWN: u32 = 10;
    const ENEMY: u32 = 20;
    const CREEP: u32 = 30;
    const ILLUSION: u32 = 40;

    struct WatchHarness {
        world: World,
        known_heroes: BTreeMap<SlotId, (EntityId, HeroId, Team)>,
        death_watch: HeroDeathWatch,
        last_seen: last_seen::LastSeen,
        multikills: BTreeMap<SlotId, (GameTime, u8)>,
        reposition_target: Option<Tick>,
        kills: Vec<KillRecord>,
        pick: PickPhase,
    }

    impl WatchHarness {
        fn new(at: Instant) -> Self {
            let start = Start {
                match_id: 1,
                map: dotaoss_core::DOTA_ID,
                preset: RulePreset::Default,
                objectives: dotaoss_proto::ObjectiveSet::ALL,
                rate: TickRate::new(30).unwrap(),
                perspective: Perspective::Team(Team::Radiant),
                pregame: 1,
                timeline: Timeline::Arrival,
            };
            Self {
                world: World::start(&start, at),
                known_heroes: BTreeMap::new(),
                death_watch: HeroDeathWatch::default(),
                last_seen: last_seen::LastSeen::default(),
                multikills: BTreeMap::new(),
                reposition_target: None,
                kills: Vec::new(),
                pick: PickPhase::Waiting,
            }
        }

        fn push_tick(&mut self, at: Instant, view: WorldView, events: Vec<EventKind>) {
            let lobby = LobbyView {
                same_heroes: true,
                slot: Some(SlotId::of::<0>()),
                connection: Some(PlayerId(1)),
                seats: &[],
                heroes: &[],
                pick: &self.pick,
            };
            let known_heroes = &mut self.known_heroes;
            let death_watch = &mut self.death_watch;
            let last_seen = &mut self.last_seen;
            let multikills = &mut self.multikills;
            let reposition_target = &mut self.reposition_target;
            let mut new_kills = Vec::new();
            self.world
                .ingest(
                    at,
                    Arc::new(view),
                    &events,
                    None,
                    Perspectives::RADIANT,
                    |ctx| {
                        let mut feed = KillFeedState {
                            lobby,
                            known_heroes,
                            death_watch,
                            last_seen,
                            multikills,
                            reposition_target,
                        };
                        observe_tick_kills(at, &ctx, &mut feed, &mut new_kills);
                        feed.death_watch.remember(ctx.view());
                    },
                )
                .unwrap();
            new_kills.sort_by_key(|&(told, _)| told);
            self.kills
                .extend(new_kills.into_iter().map(|(_, record)| record));
        }

        fn victims(&self) -> Vec<Option<HeroId>> {
            self.kills.iter().map(|k| k.victim.hero).collect()
        }
    }

    fn unit(
        idx: u32,
        kind: UnitKind,
        team: Team,
        hero: Option<HeroId>,
        owner: Option<SlotId>,
    ) -> UnitView {
        UnitView {
            id: EntityId::new(idx, 1),
            kind,
            team,
            pos: Vec2::ZERO,
            facing: Angle::default(),
            hp: 700,
            max_hp: 1000,
            mana: 250,
            max_mana: 400,
            move_speed: Fixed::ZERO,
            attack_damage: 60,
            attack_range: Fixed::ZERO,
            attack_time: GameSpan::ZERO,
            attack_point: GameSpan::ZERO,
            attack_speed: Fixed::from_int(100),
            armor: Fixed::ZERO,
            magic_resist: Fixed::ZERO,
            collision: Fixed::ZERO,
            bound: Fixed::ZERO,
            statuses: StatusFlags::default(),
            attributes: Attributes::ZERO,
            primary: None,
            hero,
            owner,
            level: 6,
            abilities: vec![],
            items: vec![],
            effects: vec![],
            attack_damage_min: 55,
            attack_damage_max: 65,
            hp_regen: Fixed::ZERO,
            mana_regen: Fixed::ZERO,
            town_portal: None,
            neutral_creep: None,
            status_resist: Fixed::ZERO,
            evasion: Fixed::ZERO,
            seen_by: None,
            hit_health: None,
            vision_grant: None,
            gathering: None,
            lit_for: None,
            forced: None,
            creep_tier: None,
            action: None,
            neutral: None,
            is_illusion: false,
            barriers: vec![],
            activity: ActivityView::default(),
            summoned_by: None,
            host: None,
            template: None,
            objective_ready: None,
            look: 0,
            upgrades: UnitUpgrades::default(),
            own: None,
        }
    }

    fn player(
        slot: SlotId,
        team: Team,
        hero: HeroId,
        unit_idx: Option<u32>,
        deaths: u16,
    ) -> PlayerView {
        PlayerView {
            slot,
            team,
            hero,
            unit: unit_idx.map(|i| EntityId::new(i, 1)),
            level: 6,
            kills: 0,
            deaths,
            assists: 0,
            respawn_left: Ticks::ZERO,
            seen_at: None,
            bought_back_at: None,
            abandoned: false,
            connected: true,
            own: None,
        }
    }

    fn died(idx: u32, hero_kill: bool) -> EventKind {
        EventKind::Died {
            unit: EntityId::new(idx, 1),
            killer: Some(EntityId::new(OWN, 1)),
            denied: false,
            assists: 0,
            credited_hero: hero_kill.then(|| Box::new(EntityId::new(OWN, 1))),
            pose: None,
            audience: None,
        }
    }

    fn slots() -> (SlotId, SlotId) {
        (SlotId::of::<0>(), SlotId::of::<1>())
    }

    fn base_view(tick: u32, enemy_unit: Option<u32>) -> WorldView {
        let (own, foe) = slots();
        WorldView {
            tick: Tick::new(tick),
            viewer: Some(Team::Radiant),
            players: vec![
                player(own, Team::Radiant, HeroId::AXE, Some(OWN), 0),
                player(foe, Team::Dire, HeroId::GRIMSTROKE, enemy_unit, 0),
            ],
            units: vec![
                unit(
                    OWN,
                    UnitKind::Hero,
                    Team::Radiant,
                    Some(HeroId::AXE),
                    Some(own),
                ),
                unit(
                    ENEMY,
                    UnitKind::Hero,
                    Team::Dire,
                    Some(HeroId::GRIMSTROKE),
                    Some(foe),
                ),
            ],
            ..WorldView::default()
        }
    }

    fn after_death(tick: u32) -> WorldView {
        let mut view = base_view(tick, None);
        view.units.retain(|u| u.id.index() != ENEMY);
        view.players[1].deaths = 1;
        view.players[1].respawn_left = Ticks::new(200);
        view.players[0].kills = 1;
        view
    }

    fn at(t0: Instant, n: u64) -> Instant {
        let step_ns: u64 = 33_333_334;
        t0.after(Duration::from_nanos(n * step_ns)).unwrap()
    }

    fn killed_on_a_skipped_tick(enemy_unit: Option<u32>) -> Vec<(Option<HeroId>, Option<u32>)> {
        let t0 = Clock::new(Manual::default()).now().unwrap();
        let mut h = WatchHarness::new(t0);
        h.push_tick(at(t0, 1), base_view(2, enemy_unit), vec![]);
        let mut view = after_death(4);
        let (own, _) = slots();
        view.skipped_ticks.push(SkippedTick {
            tick: Tick::new(3),
            events: vec![
                died(ENEMY, true),
                EventKind::Paid {
                    to: own,
                    team: Team::Radiant,
                    payment: Payment::Gold {
                        amount: 225,
                        gross: 225,
                        why: GoldWhy::KillBounty,
                    },
                    from: Some(EntityId::new(ENEMY, 1)),
                },
            ],
        });
        h.push_tick(at(t0, 3), view, vec![]);
        h.kills.iter().map(|k| (k.victim.hero, k.bounty)).collect()
    }

    #[test]
    fn skipped_tick_death_disclosed_unit() {
        assert_eq!(
            killed_on_a_skipped_tick(Some(ENEMY)),
            [(Some(HeroId::GRIMSTROKE), Some(225))]
        );
    }

    #[test]
    fn skipped_tick_death_withheld_unit() {
        assert_eq!(
            killed_on_a_skipped_tick(None),
            [(Some(HeroId::GRIMSTROKE), Some(225))]
        );
    }

    #[test]
    fn whole_tick_death_withheld_unit() {
        let t0 = Clock::new(Manual::default()).now().unwrap();
        let mut h = WatchHarness::new(t0);
        h.push_tick(at(t0, 1), base_view(2, None), vec![]);
        h.push_tick(at(t0, 2), after_death(3), vec![died(ENEMY, true)]);
        assert_eq!(h.victims(), [Some(HeroId::GRIMSTROKE)]);
    }

    #[test]
    fn skipped_tick_death_then_unseen_creep_is_one_kill() {
        let t0 = Clock::new(Manual::default()).now().unwrap();
        let mut h = WatchHarness::new(t0);
        h.push_tick(at(t0, 1), base_view(2, Some(ENEMY)), vec![]);
        let mut view = after_death(4);
        view.skipped_ticks.push(SkippedTick {
            tick: Tick::new(3),
            events: vec![died(ENEMY, true)],
        });
        h.push_tick(at(t0, 3), view, vec![died(CREEP, false)]);
        assert_eq!(h.victims(), [Some(HeroId::GRIMSTROKE)]);
    }

    #[test]
    fn a_known_hero_keeps_its_seat_beside_an_unseen_creep() {
        let t0 = Clock::new(Manual::default()).now().unwrap();
        let mut h = WatchHarness::new(t0);
        h.push_tick(at(t0, 1), base_view(2, Some(ENEMY)), vec![]);
        let mut fogged = base_view(3, None);
        fogged.units.retain(|u| u.id.index() != ENEMY);
        h.push_tick(at(t0, 2), fogged, vec![]);
        let mut hero = died(ENEMY, false);
        if let EventKind::Died { killer, .. } = &mut hero {
            *killer = None;
        }
        let mut view = after_death(4);
        view.players[0].kills = 0;
        h.push_tick(at(t0, 3), view, vec![died(CREEP, false), hero]);
        let told: Vec<_> = h
            .kills
            .iter()
            .map(|k| (k.victim.hero, k.killer.as_ref().and_then(|p| p.hero)))
            .collect();
        assert_eq!(told, [(Some(HeroId::GRIMSTROKE), None)]);
    }

    #[test]
    fn credited_fogged_hero_beats_seen_camouflaged_illusion() {
        let t0 = Clock::new(Manual::default()).now().unwrap();
        let (_, foe) = slots();
        let mut h = WatchHarness::new(t0);
        // Only the camouflaged enemy illusion is visible on tick 2; the real hero is in fog.
        let mut view = base_view(2, None);
        view.units.retain(|u| u.id.index() != ENEMY);
        view.units.push(unit(
            ILLUSION,
            UnitKind::Hero,
            Team::Dire,
            Some(HeroId::GRIMSTROKE),
            Some(foe),
        ));
        h.push_tick(at(t0, 1), view, vec![]);
        // On tick 3, the illusion dies with no killer and the fogged real hero dies credited to Axe.
        let mut illusion_fall = died(ILLUSION, false);
        if let EventKind::Died { killer, .. } = &mut illusion_fall {
            *killer = None;
        }
        let hero_fall = died(ENEMY, true);
        h.push_tick(at(t0, 2), after_death(3), vec![illusion_fall, hero_fall]);
        let told: Vec<_> = h
            .kills
            .iter()
            .map(|k| (k.victim.hero, k.killer.as_ref().and_then(|p| p.hero)))
            .collect();
        assert_eq!(told, [(Some(HeroId::GRIMSTROKE), Some(HeroId::AXE))]);
    }

    #[test]
    fn skipped_unseen_creep_does_not_steal_whole_tick_hero_death() {
        let t0 = Clock::new(Manual::default()).now().unwrap();
        let mut h = WatchHarness::new(t0);
        h.push_tick(at(t0, 1), base_view(2, None), vec![]);
        let mut creep_fall = died(CREEP, false);
        if let EventKind::Died { killer, .. } = &mut creep_fall {
            *killer = None;
        }
        let mut view = after_death(4);
        view.skipped_ticks.push(SkippedTick {
            tick: Tick::new(3),
            events: vec![creep_fall],
        });
        h.push_tick(at(t0, 3), view, vec![died(ENEMY, true)]);
        let told: Vec<_> = h
            .kills
            .iter()
            .map(|k| (k.victim.hero, k.killer.as_ref().and_then(|p| p.hero)))
            .collect();
        assert_eq!(told, [(Some(HeroId::GRIMSTROKE), Some(HeroId::AXE))]);
    }

    fn died_by(victim: u32, killer: Option<u32>, credited_hero: Option<u32>) -> EventKind {
        EventKind::Died {
            unit: EntityId::new(victim, 1),
            killer: killer.map(|k| EntityId::new(k, 1)),
            denied: false,
            assists: 0,
            credited_hero: credited_hero.map(|k| Box::new(EntityId::new(k, 1))),
            pose: None,
            audience: None,
        }
    }

    fn after_own_death(tick: u32, enemy_unit: Option<u32>, enemy_visible: bool) -> WorldView {
        let mut view = base_view(tick, enemy_unit);
        view.units.retain(|u| u.id.index() != OWN);
        if !enemy_visible {
            view.units.retain(|u| u.id.index() != ENEMY);
        }
        view.players[0].deaths = 1;
        view.players[0].respawn_left = Ticks::new(200);
        view.players[1].kills = 1;
        view
    }

    fn own_killed_by_enemy(
        enemy_unit: Option<u32>,
        skipped: bool,
    ) -> Vec<(Option<HeroId>, Option<HeroId>)> {
        let t0 = Clock::new(Manual::default()).now().unwrap();
        let mut h = WatchHarness::new(t0);
        h.push_tick(at(t0, 1), base_view(2, enemy_unit), vec![]);
        let death = died_by(OWN, Some(ENEMY), Some(ENEMY));
        if skipped {
            let mut view = after_own_death(4, enemy_unit, true);
            view.skipped_ticks.push(SkippedTick {
                tick: Tick::new(3),
                events: vec![death],
            });
            h.push_tick(at(t0, 3), view, vec![]);
        } else {
            h.push_tick(at(t0, 2), after_own_death(3, enemy_unit, true), vec![death]);
        }
        h.kills
            .iter()
            .map(|k| (k.victim.hero, k.killer.as_ref().and_then(|p| p.hero)))
            .collect()
    }

    #[test]
    fn own_death_on_skipped_tick_preserves_visible_enemy_killer() {
        let expected = vec![(Some(HeroId::AXE), Some(HeroId::GRIMSTROKE))];
        assert_eq!(own_killed_by_enemy(Some(ENEMY), false), expected);
        assert_eq!(own_killed_by_enemy(None, false), expected);
        assert_eq!(own_killed_by_enemy(Some(ENEMY), true), expected);
        assert_eq!(own_killed_by_enemy(None, true), expected);

        // Even when Grimstroke leaves sight after the gap and a second enemy also scores
        // (making scoreboard-only `scorer` ambiguous), `seen` from the last whole view still
        // identifies Grimstroke as the killer.
        let t0 = Clock::new(Manual::default()).now().unwrap();
        let mut h = WatchHarness::new(t0);
        let foe2 = SlotId::of::<2>();
        let mut before = base_view(2, None);
        before
            .players
            .push(player(foe2, Team::Dire, HeroId::PUDGE, None, 0));
        h.push_tick(at(t0, 1), before, vec![]);

        let mut after = after_own_death(4, None, false);
        let mut pudge = player(foe2, Team::Dire, HeroId::PUDGE, None, 0);
        pudge.kills = 1;
        after.players.push(pudge);
        after.skipped_ticks.push(SkippedTick {
            tick: Tick::new(3),
            events: vec![died_by(OWN, Some(ENEMY), Some(ENEMY))],
        });
        h.push_tick(at(t0, 3), after, vec![]);
        let told: Vec<_> = h
            .kills
            .iter()
            .map(|k| (k.victim.hero, k.killer.as_ref().and_then(|p| p.hero)))
            .collect();
        assert_eq!(told, expected);
    }

    #[test]
    fn skipped_tick_enemy_death_then_own_death_preserves_order() {
        let t0 = Clock::new(Manual::default()).now().unwrap();
        let mut h = WatchHarness::new(t0);
        h.push_tick(at(t0, 1), base_view(2, None), vec![]);

        let mut after = base_view(4, None);
        after.units.clear();
        after.players[0].kills = 1;
        after.players[0].deaths = 1;
        after.players[0].respawn_left = Ticks::new(200);
        after.players[1].kills = 1;
        after.players[1].deaths = 1;
        after.players[1].respawn_left = Ticks::new(200);
        after.skipped_ticks.push(SkippedTick {
            tick: Tick::new(3),
            events: vec![
                died_by(ENEMY, Some(OWN), Some(OWN)),
                died_by(OWN, Some(ENEMY), Some(ENEMY)),
            ],
        });
        h.push_tick(at(t0, 3), after, vec![]);

        let told: Vec<_> = h
            .kills
            .iter()
            .map(|k| (k.victim.hero, k.killer.as_ref().and_then(|p| p.hero)))
            .collect();
        assert_eq!(
            told,
            [
                (Some(HeroId::GRIMSTROKE), Some(HeroId::AXE)),
                (Some(HeroId::AXE), Some(HeroId::GRIMSTROKE)),
            ]
        );
    }

    fn respawned_fogged(tick: u32, enemy_unit: Option<u32>, deaths: u16) -> WorldView {
        let mut view = base_view(tick, enemy_unit);
        view.units.retain(|u| u.id.index() != ENEMY);
        view.players[0].kills = 1;
        view.players[1].deaths = deaths;
        view
    }

    #[test]
    fn second_enemy_death_in_fog_under_rotated_handle_is_recorded() {
        const ENEMY_ROTATED: u32 = 21;
        let run = |disclosed: bool| {
            let t0 = Clock::new(Manual::default()).now().unwrap();
            let mut h = WatchHarness::new(t0);
            let first_unit = disclosed.then_some(ENEMY);
            let second_unit = disclosed.then_some(ENEMY_ROTATED);
            h.push_tick(at(t0, 1), base_view(2, first_unit), vec![]);
            let mut dead1 = after_death(3);
            dead1.players[1].unit = first_unit.map(|i| EntityId::new(i, 1));
            h.push_tick(at(t0, 2), dead1, vec![died(ENEMY, true)]);
            h.push_tick(at(t0, 3), respawned_fogged(4, second_unit, 1), vec![]);
            let mut dead2 = respawned_fogged(5, second_unit, 2);
            dead2.players[1].respawn_left = Ticks::new(200);
            h.push_tick(at(t0, 4), dead2, vec![died_by(ENEMY_ROTATED, None, None)]);
            h.kills
                .iter()
                .map(|k| (k.victim.hero, k.killer.as_ref().and_then(|p| p.hero)))
                .collect::<Vec<_>>()
        };

        let expected = vec![
            (Some(HeroId::GRIMSTROKE), Some(HeroId::AXE)),
            (Some(HeroId::GRIMSTROKE), None),
        ];
        assert_eq!(run(true), expected);
        assert_eq!(run(false), expected);
    }

    #[test]
    fn ambiguous_fog_falls_and_missing_tick_gaps_refuse_creep_attribution() {
        const ENEMY_ROTATED: u32 = 21;
        let after_first_life = |t0: Instant| {
            let mut h = WatchHarness::new(t0);
            h.push_tick(at(t0, 1), base_view(2, None), vec![]);
            h.push_tick(at(t0, 2), after_death(3), vec![died(ENEMY, true)]);
            h.push_tick(at(t0, 3), respawned_fogged(4, None, 1), vec![]);
            h
        };

        // 1. Multiple unseen uncredited falls on the same tick (in either order) remain ambiguous
        //    and must refuse attribution so a creep never impersonates the enemy hero.
        for events in [
            vec![died(CREEP, false), died_by(ENEMY_ROTATED, None, None)],
            vec![died_by(ENEMY_ROTATED, None, None), died(CREEP, false)],
        ] {
            let t0 = Clock::new(Manual::default()).now().unwrap();
            let mut h = after_first_life(t0);
            let mut dead2 = respawned_fogged(5, None, 2);
            dead2.players[1].respawn_left = Ticks::new(200);
            h.push_tick(at(t0, 4), dead2, events);
            assert_eq!(h.victims(), [Some(HeroId::GRIMSTROKE)]);
        }

        // 2. When ticks are missing between the last whole view and this tick (e.g. inbox eviction
        //    past 30 s dropped the hero's own Died event), a lone unseen creep fall is refused.
        let t0 = Clock::new(Manual::default()).now().unwrap();
        let mut h = after_first_life(t0);
        let mut after_gap = respawned_fogged(1000, None, 2);
        after_gap.players[1].respawn_left = Ticks::new(200);
        h.push_tick(at(t0, 4), after_gap, vec![died(CREEP, false)]);
        assert_eq!(h.victims(), [Some(HeroId::GRIMSTROKE)]);
    }

    /// Axe falls to nobody's credit, then Grimstroke kills Pudge, all before the next whole view.
    fn neutral_death_then_enemy_kill(
        enemy_unit: Option<u32>,
    ) -> Vec<(Option<HeroId>, Option<HeroId>)> {
        const ALLY: u32 = 11;
        let ally = SlotId::of::<2>();
        let t0 = Clock::new(Manual::default()).now().unwrap();
        let mut h = WatchHarness::new(t0);
        let mut before = base_view(2, enemy_unit);
        before
            .players
            .push(player(ally, Team::Radiant, HeroId::PUDGE, Some(ALLY), 0));
        before.units.push(unit(
            ALLY,
            UnitKind::Hero,
            Team::Radiant,
            Some(HeroId::PUDGE),
            Some(ally),
        ));
        h.push_tick(at(t0, 1), before, vec![]);
        let mut after = after_own_death(5, None, false);
        after
            .players
            .push(player(ally, Team::Radiant, HeroId::PUDGE, Some(ALLY), 1));
        for (tick, event) in [
            (3, died_by(OWN, None, None)),
            (4, died_by(ALLY, Some(ENEMY), Some(ENEMY))),
        ] {
            after.skipped_ticks.push(SkippedTick {
                tick: Tick::new(tick),
                events: vec![event],
            });
        }
        h.push_tick(at(t0, 4), after, vec![]);
        h.kills
            .iter()
            .map(|k| (k.victim.hero, k.killer.as_ref().and_then(|p| p.hero)))
            .collect()
    }

    #[test]
    fn uncredited_skipped_tick_death_names_no_killer() {
        let expected = vec![
            (Some(HeroId::AXE), None),
            (Some(HeroId::PUDGE), Some(HeroId::GRIMSTROKE)),
        ];
        assert_eq!(neutral_death_then_enemy_kill(Some(ENEMY)), expected);
        assert_eq!(neutral_death_then_enemy_kill(None), expected);
    }

    #[test]
    fn skipped_tick_hero_death_stays_ahead_of_a_later_tower() {
        let t0 = Clock::new(Manual::default()).now().unwrap();
        let mut h = WatchHarness::new(t0);
        h.push_tick(at(t0, 1), base_view(2, Some(ENEMY)), vec![]);
        let mut after = after_own_death(5, Some(ENEMY), true);
        let tower = EventKind::StructureDestroyed {
            unit: EntityId::new(5, 1),
            team: Team::Radiant,
            kind: UnitKind::Tower,
            lane: Some(0),
            tier: Some(1),
            ranged: None,
        };
        for (tick, event) in [(3, died_by(OWN, Some(ENEMY), Some(ENEMY))), (4, tower)] {
            after.skipped_ticks.push(SkippedTick {
                tick: Tick::new(tick),
                events: vec![event],
            });
        }
        h.push_tick(at(t0, 4), after, vec![]);
        assert_eq!(h.victims(), [Some(HeroId::AXE), None]);
    }
}
