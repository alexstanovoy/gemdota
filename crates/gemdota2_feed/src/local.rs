//! Embedded in-process `dotaoss_world::local::LocalMatch` driving the exact same
//! `ServerMsg -> Session -> ClientApp` pipeline as network and `.drp` replay matches.
//! Pure integer timing driven strictly by `EngineInstant` (zero wall clock, zero floats).
use crate::{MatchError, Session};
use dotaoss_proto::{
    Cheat, ClientMsg, HeroId, Line, MapId, MatchAction, OutgoingOrder, Pick, PlayerId, Role,
    RulePreset, SeatKey, ServerMsg, SideRecord, SlotId, Team, Tick, TickMode, TickRate,
};
use dotaoss_world::{
    LocalMatchKits as _, MatchConfig, Side,
    local::{LocalError, LocalMatch, MAX_LINES_PER_TICK},
};
use gemdota2_engine::api::{Action, ClientApp, Duration, Input, Instant, TickContext};

const MAX_STEPS_PER_ADVANCE: usize = 4;

pub(crate) fn splitmix64(mut x: u64) -> u64 {
    x = x.wrapping_add(0x9E37_79B9_7F4A_7C15);
    let mut z = x;
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// The seed of everything that begins at this moment.
pub(crate) fn seed_at(at: Instant) -> u64 {
    splitmix64(at.nanos() ^ 0x444F_5441_4F53_5331)
}

fn derive_local_seed(cfg: &LocalConfig, at: Instant) -> (u64, [u8; 32], u64) {
    let tag = (u64::from(cfg.map.0) << 48)
        | (u64::from(cfg.hero().0) << 32)
        | (u64::from(matches!(cfg.preset, RulePreset::HeroDemo)) << 24);
    let base = splitmix64(at.nanos() ^ tag ^ 0x444F_5441_4F53_5331);
    let match_id = base.max(1);
    let stream = splitmix64(base ^ 0xA5A5_5A5A_F0F0_0F0F).max(1);
    let mut master_key = [0u8; 32];
    for (i, chunk) in master_key.as_chunks_mut::<8>().0.iter_mut().enumerate() {
        let word =
            splitmix64(base.wrapping_add((i as u64 + 1).wrapping_mul(0x517C_C1B7_2722_0A95)));
        chunk.copy_from_slice(&word.to_le_bytes());
    }
    (match_id, master_key, stream)
}

/// Configuration for an embedded in-process match: `Hero Demo`, solo practice, or what a hosted
/// lobby has drafted.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LocalConfig {
    pub map: MapId,
    pub preset: RulePreset,
    /// Everybody who plays, by their seats.
    pub picks: Vec<Pick>,
    /// The seat of the person at this client.
    pub seat: SlotId,
    pub has_cheats: bool,
    /// What late picks cost of the gold to start with.
    pub gold_lost: Vec<(SlotId, i32)>,
    pub player_name: String,
}

impl LocalConfig {
    #[must_use]
    pub fn hero_demo(map: MapId, hero: HeroId, player_name: impl Into<String>) -> Self {
        Self {
            has_cheats: true,
            ..Self::alone(map, RulePreset::HeroDemo, hero, player_name.into())
        }
    }

    #[must_use]
    pub fn practice(hero: HeroId, player_name: impl Into<String>) -> Self {
        let map = dotaoss_core::DOTA_ID;
        Self::alone(map, RulePreset::Default, hero, player_name.into())
    }

    /// Full 5v5 10-hero All Pick match on the full `dota` map (5 Radiant + 5 Dire heroes).
    #[must_use]
    pub fn all_pick_5v5(heroes: [HeroId; 10], player_name: impl Into<String>) -> Self {
        let picks = SlotId::all().zip(heroes).map(|(slot, hero)| Pick {
            slot,
            team: if slot.index() < 5 {
                Team::Radiant
            } else {
                Team::Dire
            },
            hero,
        });
        Self {
            picks: picks.collect(),
            ..Self::practice(heroes[0], player_name)
        }
    }

    fn alone(map: MapId, preset: RulePreset, hero: HeroId, player_name: String) -> Self {
        let (slot, team) = (SlotId::of::<0>(), Team::Radiant);
        Self {
            map,
            preset,
            picks: vec![Pick { slot, team, hero }],
            seat: slot,
            has_cheats: false,
            gold_lost: Vec::new(),
            player_name,
        }
    }

    /// The hero of the person at this client.
    #[must_use]
    pub fn hero(&self) -> HeroId {
        let own = self.picks.iter().find(|pick| pick.slot == self.seat);
        own.map_or(HeroId(0), |pick| pick.hero)
    }

    /// Every hero of the match.
    #[must_use]
    pub fn all_heroes(&self) -> Vec<HeroId> {
        self.picks.iter().map(|pick| pick.hero).collect()
    }
}

/// Pre-initialized `dotaoss_world` local match state built off the commit frame while
/// transition assets stream in the background.
pub struct PreparedLocalMatch {
    local: LocalMatch,
    seat_opening: Vec<ServerMsg>,
    seat: Pick,
    /// Which of the seats that play it is, in their order.
    seat_index: usize,
    player_name: String,
    /// What the seat orders before anything else.
    start: Option<Cheat>,
    tick_rate: TickRate,
    seat_count: usize,
    step_period_ns: u64,
}

impl PreparedLocalMatch {
    /// Unlike in the stock Hero Demo, a hero is tried out in peace until its player asks for creeps.
    const DEMO_START: Cheat = Cheat::DemoCreeps { on: false };

    pub fn build(cfg: LocalConfig, at: Instant) -> Result<Self, MatchError> {
        let tick_rate = TickRate::DOTA;
        let step_period_ns = 1_000_000_000_u64 / u64::from(tick_rate.per_second());
        let (match_id, master_key, stream) = derive_local_seed(&cfg, at);
        let seat_index = cfg.picks.iter().position(|pick| pick.slot == cfg.seat);
        let no_seat = || MatchError::Local("nobody has the seat of the player".to_owned());
        let seat_index = seat_index.ok_or_else(no_seat)?;
        let seat = cfg.picks[seat_index];
        let seat_count = cfg.picks.len();
        // The game's own demo has neutral items, whatever its map.
        let neutral_items = cfg.preset == RulePreset::HeroDemo
            || MatchConfig::default_neutral_items(cfg.map, cfg.preset);
        let match_cfg = MatchConfig {
            match_id,
            master_key,
            stream,
            picks: cfg.picks,
            map: cfg.map,
            mode: TickMode::Realtime,
            ack_timeout_ticks: 0,
            cheats: cfg.has_cheats,
            spawn_modifiers: Vec::new(),
            immortal_structures: false,
            immortal_heroes: false,
            starting_gold_lost: cfg.gold_lost,
            rules: dotaoss_core::rules_for_rate(cfg.map, cfg.preset, tick_rate),
            catalogue: dotaoss_core::Catalogue::FULL,
            economy_events: Vec::new(),
            neutral_items,
            death_limit_override: None,
            fixed_respawn_override: None,
            skip_fountain_linger: false,
        };
        let (local, mut opening) =
            LocalMatch::new(&match_cfg, &[]).map_err(|e| MatchError::Local(e.to_string()))?;
        let seat_opening = if seat_index < opening.len() {
            opening.swap_remove(seat_index)
        } else {
            Vec::new()
        };
        Ok(Self {
            local,
            seat_opening,
            seat,
            seat_index,
            player_name: cfg.player_name,
            start: (cfg.preset == RulePreset::HeroDemo).then_some(Self::DEMO_START),
            tick_rate,
            seat_count,
            step_period_ns,
        })
    }

    /// The seat of the person at this client.
    #[must_use]
    pub fn seat(&self) -> SlotId {
        self.seat.slot
    }

    /// Exact authoritative `t = 0` unit template keys spawned by `dotaoss_world` for this match.
    #[must_use]
    pub fn initial_spawn_templates(&self) -> std::collections::BTreeSet<String> {
        let mut names = std::collections::BTreeSet::new();
        for unit in &self.local.full_view().units {
            if let Some(key) = unit.template.and_then(|t| t.key()) {
                names.insert(key.to_owned());
            }
        }
        names
    }
}

pub(crate) struct LocalSession {
    local: LocalMatch,
    seat: Pick,
    seat_index: usize,
    seat_count: usize,
    step_period_ns: u64,
    next_step_at: Instant,
    pending_orders: Vec<OutgoingOrder>,
    pending_lines: Vec<Line>,
    ended: bool,
}

impl LocalSession {
    pub(crate) fn open(
        app: &mut ClientApp<Session>,
        cfg: LocalConfig,
        at: Instant,
        on_tick: &mut impl FnMut(TickContext<'_>),
    ) -> Result<Self, MatchError> {
        let prepared = PreparedLocalMatch::build(cfg, at)?;
        Self::open_prepared(app, prepared, at, on_tick)
    }

    pub(crate) fn open_prepared(
        app: &mut ClientApp<Session>,
        prepared: PreparedLocalMatch,
        at: Instant,
        on_tick: &mut impl FnMut(TickContext<'_>),
    ) -> Result<Self, MatchError> {
        let PreparedLocalMatch {
            local,
            seat_opening,
            seat,
            seat_index,
            player_name,
            start,
            tick_rate,
            seat_count,
            step_period_ns,
        } = prepared;

        app.reset_session(Session::network());
        app.push_input(
            at,
            Input::Connect {
                name: player_name,
                role: Role::Player,
            },
        )?;
        app.advance_to(at, &mut *on_tick)?;
        // Consume the connecting ClientMsg::Hello internally.
        while app.send_next(|_| Ok::<(), MatchError>(()))?.is_some() {}

        app.push_server(
            at,
            ServerMsg::Welcome {
                player_id: PlayerId(1),
                slot: Some(seat.slot),
                tick_rate: tick_rate.per_second(),
                mode: TickMode::Realtime,
                rejoin: SeatKey([0; 32]),
            },
        )?;
        for msg in seat_opening {
            app.push_server(at, msg)?;
        }
        app.advance_to(at, &mut *on_tick)?;
        if let Some(cheat) = start {
            let stamp = app.sample(at)?.presented();
            app.push_input(at, Input::Play(stamp, Action::Cheat(cheat)))?;
            app.advance_to(at, &mut *on_tick)?;
        }

        let next_step_at = at.after(Duration::from_nanos(step_period_ns)).unwrap_or(at);
        Ok(Self {
            local,
            seat,
            seat_index,
            seat_count,
            step_period_ns,
            next_step_at,
            pending_orders: Vec::new(),
            pending_lines: Vec::new(),
            ended: false,
        })
    }

    pub(crate) fn drain_outgoing(
        &mut self,
        app: &mut ClientApp<Session>,
        at: Instant,
        on_tick: &mut impl FnMut(TickContext<'_>),
    ) -> Result<(), MatchError> {
        let mut pause_req: Option<bool> = None;
        loop {
            let drained = app.send_next(|out| {
                match out.message() {
                    ClientMsg::Order {
                        seq,
                        unit,
                        order,
                        seen,
                        queue,
                        layout,
                    } if self.pending_orders.len() < dotaoss_proto::limits::MAX_ORDERS_PER_TICK => {
                        let mut outgoing = OutgoingOrder::unit(
                            *seq,
                            *unit,
                            *order,
                            seen.unwrap_or(Tick::ZERO),
                            *queue,
                        );
                        outgoing.layout = *layout;
                        self.pending_orders.push(outgoing);
                    }
                    ClientMsg::SeatOrder { seq, order, seen }
                        if self.pending_orders.len()
                            < dotaoss_proto::limits::MAX_ORDERS_PER_TICK =>
                    {
                        self.pending_orders.push(OutgoingOrder::seat(
                            *seq,
                            *order,
                            seen.unwrap_or(Tick::ZERO),
                        ));
                    }
                    ClientMsg::Cheat {
                        seq,
                        unit,
                        cheat,
                        seen,
                    } if self.pending_orders.len() < dotaoss_proto::limits::MAX_ORDERS_PER_TICK => {
                        self.pending_orders.push(OutgoingOrder::cheat(
                            *seq,
                            *unit,
                            **cheat,
                            seen.unwrap_or(Tick::ZERO),
                        ));
                    }
                    ClientMsg::Say(line) if self.pending_lines.len() < MAX_LINES_PER_TICK => {
                        self.pending_lines.push(line.clone());
                    }
                    ClientMsg::Match(MatchAction::Pause) => pause_req = Some(true),
                    ClientMsg::Match(MatchAction::Unpause) => pause_req = Some(false),
                    _ => {}
                }
                Ok::<(), ()>(())
            });
            match drained {
                Ok(Some(())) => continue,
                Ok(None) | Err(()) => break,
            }
        }
        if let Some(want_pause) = pause_req {
            if want_pause {
                if self.local.machine().pause().is_none()
                    && self.local.machine_mut().debug_pause(self.seat.slot).is_ok()
                    && self.local.machine().pause().is_some()
                {
                    let side = match self.seat.team {
                        Team::Dire => Side::Dire,
                        _ => Side::Radiant,
                    };
                    let (side_rec, _, _) = self.local.machine_mut().project_side(side, false);
                    let pause_record = SideRecord::new(
                        side_rec.tick,
                        self.seat.team,
                        side_rec.view.clone(),
                        Vec::new(),
                        Vec::new(),
                    );
                    app.push_server(at, ServerMsg::Tick(Box::new(pause_record)))?;
                    app.advance_to(at, &mut *on_tick)?;
                }
            } else if self.local.machine().pause().is_some() {
                self.local.resume_debug_pause();
                self.next_step_at = at;
            }
        }
        Ok(())
    }

    pub(crate) fn advance(
        &mut self,
        app: &mut ClientApp<Session>,
        at: Instant,
        on_tick: &mut impl FnMut(TickContext<'_>),
    ) -> Result<(), MatchError> {
        self.drain_outgoing(app, at, on_tick)?;
        if self.ended {
            return Ok(());
        }
        let mut stepped = 0usize;
        while !self.ended && at >= self.next_step_at && stepped < MAX_STEPS_PER_ADVANCE {
            let mut order_slices: [&[OutgoingOrder]; 10] = [&[]; 10];
            order_slices[self.seat_index] = &self.pending_orders;
            let mut line_slices: [&[Line]; 10] = [&[]; 10];
            line_slices[self.seat_index] = &self.pending_lines;
            let seats = self.seat_count.min(order_slices.len());
            let lines_arg: &[&[Line]] = if self.pending_lines.is_empty() {
                &[]
            } else {
                &line_slices[..seats]
            };
            let result = self
                .local
                .step_with_lines(&order_slices[..seats], lines_arg);
            self.pending_orders.clear();
            self.pending_lines.clear();
            match result {
                Ok(mut step) => {
                    if self.seat_index < step.streams.len() {
                        for msg in step.streams.swap_remove(self.seat_index) {
                            app.push_server(at, msg)?;
                        }
                    }
                    app.advance_to(at, &mut *on_tick)?;
                    self.drain_outgoing(app, at, on_tick)?;
                }
                Err(LocalError::MatchOver) => {
                    self.ended = true;
                    break;
                }
                Err(err) => return Err(MatchError::Local(err.to_string())),
            }
            self.next_step_at = self
                .next_step_at
                .after(Duration::from_nanos(self.step_period_ns))
                .unwrap_or(at);
            stepped += 1;
        }
        if !self.ended && at >= self.next_step_at {
            self.next_step_at = at
                .after(Duration::from_nanos(self.step_period_ns))
                .unwrap_or(at);
        }
        Ok(())
    }
}
