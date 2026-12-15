//! Embedded in-process `dotaoss_world::local::LocalMatch` driving the exact same
//! `ServerMsg -> Session -> ClientApp` pipeline as network and `.drp` replay matches.
//! Pure integer timing driven strictly by `EngineInstant` (zero wall clock, zero floats).
use crate::{MatchError, Session};
use dotaoss_proto::{
    ClientMsg, HeroId, Line, MapId, OutgoingOrder, Pick, PlayerId, Role, RulePreset, SeatKey,
    ServerMsg, SlotId, Team, TickMode, TickRate,
};
use dotaoss_world::{
    MatchConfig,
    local::{LocalError, LocalMatch, MAX_LINES_PER_TICK},
};
use gemdota2_engine::api::{ClientApp, Duration, Input, Instant, TickContext};

const MAX_STEPS_PER_ADVANCE: usize = 4;

/// Configuration for an embedded in-process match (`Hero Demo` or solo local practice).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LocalConfig {
    pub map: MapId,
    pub preset: RulePreset,
    pub hero: HeroId,
    pub player_name: String,
    pub enemy_hero: Option<HeroId>,
}

impl LocalConfig {
    #[must_use]
    pub fn hero_demo(map: MapId, hero: HeroId, player_name: impl Into<String>) -> Self {
        Self {
            map,
            preset: RulePreset::HeroDemo,
            hero,
            player_name: player_name.into(),
            enemy_hero: None,
        }
    }

    #[must_use]
    pub fn practice(hero: HeroId, player_name: impl Into<String>) -> Self {
        Self {
            map: dotaoss_core::DOTA_ID,
            preset: RulePreset::Default,
            hero,
            player_name: player_name.into(),
            enemy_hero: None,
        }
    }
}

pub(crate) struct LocalSession {
    local: LocalMatch,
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
        let tick_rate = TickRate::DOTA;
        let step_period_ns = 1_000_000_000_u64 / u64::from(tick_rate.per_second());
        let mut picks = vec![Pick {
            slot: SlotId(0),
            team: Team::Radiant,
            hero: cfg.hero,
        }];
        if let Some(enemy) = cfg.enemy_hero {
            picks.push(Pick {
                slot: SlotId(5),
                team: Team::Dire,
                hero: enemy,
            });
        }
        let seat_count = picks.len();
        let match_cfg = MatchConfig {
            match_id: 1,
            master_key: [0x5A; 32],
            stream: 1,
            picks,
            map: cfg.map,
            mode: TickMode::Realtime,
            ack_timeout_ticks: 0,
            cheats: true,
            spawn_modifiers: Vec::new(),
            immortal_structures: false,
            immortal_heroes: false,
            starting_gold_lost: Vec::new(),
            rules: dotaoss_core::rules_for_rate(cfg.map, cfg.preset, tick_rate),
            catalogue: dotaoss_core::Catalogue::FULL,
            economy_events: Vec::new(),
            neutral_items: MatchConfig::default_neutral_items(cfg.map, cfg.preset),
            death_limit_override: None,
            fixed_respawn_override: None,
            skip_fountain_linger: false,
        };
        let (local, mut opening) =
            LocalMatch::new(&match_cfg, &[]).map_err(|e| MatchError::Local(e.to_string()))?;
        let seat_opening = if opening.is_empty() {
            Vec::new()
        } else {
            opening.remove(0)
        };

        app.reset_session(Session::network());
        app.push_input(
            at,
            Input::Connect {
                name: cfg.player_name,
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
                slot: Some(SlotId(0)),
                tick_rate: tick_rate.per_second(),
                mode: TickMode::Realtime,
                rejoin: SeatKey([0; 32]),
            },
        )?;
        for msg in seat_opening {
            app.push_server(at, msg)?;
        }
        app.advance_to(at, &mut *on_tick)?;

        let next_step_at = at.after(Duration::from_nanos(step_period_ns)).unwrap_or(at);
        Ok(Self {
            local,
            seat_count,
            step_period_ns,
            next_step_at,
            pending_orders: Vec::new(),
            pending_lines: Vec::new(),
            ended: false,
        })
    }

    pub(crate) fn drain_outgoing(&mut self, app: &mut ClientApp<Session>) {
        loop {
            let drained = app.send_next(|out| {
                match out.message() {
                    ClientMsg::Order {
                        seq,
                        unit,
                        order,
                        seen,
                        queue,
                    } if self.pending_orders.len() < dotaoss_proto::limits::MAX_ORDERS_PER_TICK => {
                        self.pending_orders.push(OutgoingOrder {
                            seq: *seq,
                            unit: *unit,
                            order: *order,
                            seen: seen.unwrap_or(0),
                            queue: *queue,
                        });
                    }
                    ClientMsg::Say(line) if self.pending_lines.len() < MAX_LINES_PER_TICK => {
                        self.pending_lines.push(line.clone());
                    }
                    _ => {}
                }
                Ok::<(), ()>(())
            });
            match drained {
                Ok(Some(())) => continue,
                Ok(None) | Err(()) => break,
            }
        }
    }

    pub(crate) fn advance(
        &mut self,
        app: &mut ClientApp<Session>,
        at: Instant,
        on_tick: &mut impl FnMut(TickContext<'_>),
    ) -> Result<(), MatchError> {
        self.drain_outgoing(app);
        if self.ended {
            return Ok(());
        }
        let mut stepped = 0usize;
        while !self.ended && at >= self.next_step_at && stepped < MAX_STEPS_PER_ADVANCE {
            let mut order_slices: Vec<&[OutgoingOrder]> = Vec::with_capacity(self.seat_count);
            let mut line_slices: Vec<&[Line]> = Vec::with_capacity(self.seat_count);
            for seat_idx in 0..self.seat_count {
                if seat_idx == 0 {
                    order_slices.push(&self.pending_orders);
                    line_slices.push(&self.pending_lines);
                } else {
                    order_slices.push(&[]);
                    line_slices.push(&[]);
                }
            }
            let lines_arg: &[&[Line]] = if self.pending_lines.is_empty() {
                &[]
            } else {
                &line_slices
            };
            let result = self.local.step_with_lines(&order_slices, lines_arg);
            self.pending_orders.clear();
            self.pending_lines.clear();
            match result {
                Ok(mut step) => {
                    if !step.streams.is_empty() {
                        for msg in step.streams.remove(0) {
                            app.push_server(at, msg)?;
                        }
                    }
                    app.advance_to(at, &mut *on_tick)?;
                    self.drain_outgoing(app);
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
