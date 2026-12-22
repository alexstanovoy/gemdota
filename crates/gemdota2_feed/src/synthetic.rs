//! Test-only synthetic session port compiled strictly under `feature = "snapshot"`.
//! Drives `ClientApp` with synthetic `WorldView` sequences without constructing `World` directly.
use dotaoss_proto::{
    EventKind, FullRecord, LobbySlot, OutgoingOrder, PickPhase, Role, ServerMsg, SlotId, Team,
    WorldView,
};
use gemdota2_engine::api::{
    AppError, Authority, ClientApp, Instant, LobbyView, Outcome, PauseRight, Perspective,
    Perspectives, PurchaseAvailability, Quote, QuoteParts, RoutedOrder, SessionPort, ShopAccess,
    Start, Tick, TickContext, TickRate, Timeline, Update,
};
use std::sync::Arc;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyntheticFault {
    IncompleteTick,
    NotSeated,
}

pub struct SyntheticSession {
    authority: Authority,
    start: Start,
    seats: Vec<LobbySlot>,
    heroes: Vec<dotaoss_proto::HeroId>,
    pick: PickPhase,
    same_heroes: bool,
    started: bool,
    has_tick: bool,
    last_tick: Tick,
    next_seq: u32,
    pause: Option<dotaoss_proto::PauseView>,
}

impl SyntheticSession {
    pub fn with_authority(authority: Authority, start: Start) -> Self {
        Self {
            authority,
            start,
            seats: Vec::new(),
            heroes: Vec::new(),
            pick: PickPhase::Waiting,
            same_heroes: true,
            started: false,
            has_tick: false,
            last_tick: Tick::ZERO,
            next_seq: 1,
            pause: None,
        }
    }

    pub fn live_seat(rate: TickRate, team: Team, pregame: u32) -> Self {
        Self::with_authority(
            Authority {
                seat: Some(SlotId(0)),
                pause: PauseRight::Request,
                rate: false,
                seek: None,
                perspectives: Perspectives::of(Perspective::Team(team)),
            },
            Start {
                match_id: 0,
                map: dotaoss_core::DOTA_ID,
                preset: dotaoss_proto::RulePreset::Default,
                objectives: dotaoss_proto::ObjectiveSet::ALL,
                rate,
                perspective: Perspective::Team(team),
                pregame,
                timeline: Timeline::Arrival,
            },
        )
    }

    pub fn live_spectator(rate: TickRate, pregame: u32) -> Self {
        Self::with_authority(
            Authority {
                seat: None,
                pause: PauseRight::Denied,
                rate: false,
                seek: None,
                perspectives: Perspectives::ALL,
            },
            Start {
                match_id: 0,
                map: dotaoss_core::DOTA_ID,
                preset: dotaoss_proto::RulePreset::Default,
                objectives: dotaoss_proto::ObjectiveSet::ALL,
                rate,
                perspective: Perspective::Spectator,
                pregame,
                timeline: Timeline::Arrival,
            },
        )
    }

    pub fn recorded(
        rate: TickRate,
        perspective: Perspective,
        pregame: u32,
        first: Tick,
        last: Tick,
    ) -> Self {
        Self::with_authority(
            Authority {
                seat: None,
                pause: PauseRight::Local,
                rate: true,
                seek: Some((first, last)),
                perspectives: Perspectives::ALL,
            },
            Start {
                match_id: 0,
                map: dotaoss_core::DOTA_ID,
                preset: dotaoss_proto::RulePreset::Default,
                objectives: dotaoss_proto::ObjectiveSet::ALL,
                rate,
                perspective,
                pregame,
                timeline: Timeline::Recorded { first, last },
            },
        )
    }

    /// The same match by the rules of `preset`.
    #[must_use]
    pub fn by_rules(mut self, preset: dotaoss_proto::RulePreset) -> Self {
        self.start.preset = preset;
        self
    }

    pub fn set_lobby(
        &mut self,
        seats: Vec<LobbySlot>,
        heroes: Vec<dotaoss_proto::HeroId>,
        pick: PickPhase,
    ) {
        self.seats = seats;
        self.heroes = heroes;
        self.pick = pick;
    }
}

/// Start a synthetic seated `ClientApp` ready to ingest ticks at `at`.
pub fn start_live_seat(
    rate: TickRate,
    team: Team,
    pregame: u32,
    at: Instant,
) -> ClientApp<SyntheticSession> {
    start_app(SyntheticSession::live_seat(rate, team, pregame), at)
}

/// Start any synthetic `ClientApp` into `Phase::Starting` at `at`.
pub fn start_app(session: SyntheticSession, at: Instant) -> ClientApp<SyntheticSession> {
    let mut app = ClientApp::new(session);
    app.push_server(at, ServerMsg::Echo { id: 0 })
        .expect("queue synthetic start");
    app.advance_to(at, |_| {}).expect("start synthetic world");
    app
}

/// Ingest one complete synthetic `(WorldView, events)` tick into `app` at `at`.
pub fn ingest_tick(
    app: &mut ClientApp<SyntheticSession>,
    at: Instant,
    view: WorldView,
    events: Vec<EventKind>,
    on_tick: impl FnMut(TickContext<'_>),
) -> Result<(), AppError<SyntheticFault>> {
    let tick = view.tick;
    app.push_server(
        at,
        ServerMsg::Spectate(Box::new(FullRecord::new(tick, view, events))),
    )?;
    app.advance_to(at, on_tick)
}

/// Trigger a live reconnect (`Update::Resume`) on a synthetic `ClientApp`.
pub fn reconnect_app(
    app: &mut ClientApp<SyntheticSession>,
    at: Instant,
) -> Result<(), AppError<SyntheticFault>> {
    app.push_server(
        at,
        ServerMsg::Welcome {
            player_id: dotaoss_proto::PlayerId(2),
            slot: app.authority().seat,
            tick_rate: app.rate().map_or(20, TickRate::per_second),
            mode: dotaoss_proto::TickMode::Lockstep,
            rejoin: dotaoss_proto::SeatKey([0; 32]),
        },
    )?;
    app.advance_to(at, |_| {})
}

impl SessionPort for SyntheticSession {
    type Error = SyntheticFault;

    fn authority(&self) -> Authority {
        self.authority
    }

    fn lobby(&self) -> LobbyView<'_> {
        LobbyView {
            same_heroes: self.same_heroes,
            slot: self.authority.seat,
            connection: self.authority.seat.map(|_| dotaoss_proto::PlayerId(1)),
            seats: &self.seats,
            heroes: &self.heroes,
            pick: &self.pick,
        }
    }

    fn ingest(&mut self, message: ServerMsg) -> Result<Update, Self::Error> {
        match message {
            ServerMsg::Welcome { .. } => {
                if self.started {
                    Ok(Update::Resume)
                } else {
                    Ok(Update::Lobby)
                }
            }
            ServerMsg::LobbyState {
                slots,
                same_heroes,
                pick,
                heroes,
                ..
            } => {
                self.seats = slots;
                self.same_heroes = same_heroes;
                self.pick = *pick;
                self.heroes = heroes;
                Ok(Update::Lobby)
            }
            ServerMsg::Echo { id: 0 } if !self.started => {
                self.started = true;
                Ok(Update::Start(self.start))
            }
            ServerMsg::MatchStart { info } => {
                self.start.map = info.map;
                self.start.objectives = info.rules.objectives;
                for pick in &info.picks {
                    if !self.seats.iter().any(|s| s.slot == pick.slot) {
                        self.seats.push(LobbySlot {
                            slot: pick.slot,
                            team: pick.team,
                            name: format!("Player {}", usize::from(pick.slot.0) + 1),
                            role: Some(Role::Player),
                            hero: Some(pick.hero),
                            ready: true,
                        });
                    }
                }
                self.started = true;
                Ok(Update::Start(self.start))
            }
            ServerMsg::Tick(rec) => self.fold_record(rec.tick, rec.view, rec.events),
            ServerMsg::Spectate(rec) => self.fold_record(rec.tick, rec.view, rec.events),
            ServerMsg::Heard(heard) => Ok(Update::Heard(heard)),
            ServerMsg::MatchOver { winner, .. } => Ok(Update::End(Outcome::Finished(winner))),
            ServerMsg::MatchAborted { reason, .. } => Ok(Update::End(Outcome::Aborted(reason))),
            ServerMsg::Ping => Ok(Update::Ping),
            _ => Ok(Update::Other),
        }
    }

    fn quotes<'a>(
        &'a self,
        _view: &'a WorldView,
        seat: SlotId,
    ) -> Option<impl Fn(dotaoss_proto::ItemId) -> Quote + 'a> {
        if self.authority.seat != Some(seat) {
            return None;
        }
        Some(|_| Quote {
            gold: 100,
            recipe_gold: 100,
            parts: QuoteParts::EMPTY,
            access: ShopAccess {
                base: true,
                secret: true,
            },
            availability: PurchaseAvailability::Available,
            stock: None,
            owned: false,
        })
    }

    fn issue<E>(
        &mut self,
        order: RoutedOrder,
        enqueue: impl FnOnce(OutgoingOrder) -> Result<(), E>,
    ) -> Result<Result<(), E>, Self::Error> {
        if self.authority.seat.is_none() {
            return Err(SyntheticFault::NotSeated);
        }
        let seq = self.next_seq;
        let outgoing = OutgoingOrder {
            seq,
            unit: order.unit(),
            seen: Tick::new(order.seen()),
            queue: order.queued(),
            order: order.into_order(),
        };
        if let Err(err) = enqueue(outgoing) {
            return Ok(Err(err));
        }
        self.next_seq = self.next_seq.saturating_add(1);
        Ok(Ok(()))
    }

    fn end_turn(&mut self) -> Option<Tick> {
        self.authority.seat.map(|_| self.last_tick)
    }

    fn pause(&self) -> Option<dotaoss_proto::PauseView> {
        self.pause
    }

    fn reset_watching(&mut self) -> Result<(), Self::Error> {
        Ok(())
    }
}

impl SyntheticSession {
    fn fold_record(
        &mut self,
        tick: Tick,
        view: WorldView,
        events: Vec<EventKind>,
    ) -> Result<Update, SyntheticFault> {
        if view.tick != tick {
            return Err(SyntheticFault::IncompleteTick);
        }
        if self.has_tick
            && tick == self.last_tick
            && events.is_empty()
            && (view.pause.is_some() || self.pause.is_some())
        {
            self.pause = view.pause;
            return Ok(Update::Paused(tick));
        }
        self.has_tick = true;
        self.last_tick = tick;
        self.pause = view.pause;
        Ok(Update::Complete {
            scan: None,
            view: Arc::new(view),
            events,
        })
    }
}
