//! Embedded in-process `dotaoss_world::local::LocalMatch` driving the exact same
//! `ServerMsg -> Session -> ClientApp` pipeline as network and `.drp` replay matches.
//! Pure integer timing driven strictly by `EngineInstant` (zero wall clock, zero floats).
use crate::{MatchError, Session};
use dotaoss_proto::{
    ClientMsg, HeroId, Line, MapId, OutgoingOrder, Pick, PlayerId, Role, RulePreset, SeatKey,
    ServerMsg, SlotId, Team, TickMode, TickRate,
};
use dotaoss_world::{
    MatchAction, MatchCommand, MatchConfig,
    local::{LocalError, LocalMatch, MAX_LINES_PER_TICK},
};
use gemdota2_engine::api::{ClientApp, Duration, Input, Instant, TickContext};

const MAX_STEPS_PER_ADVANCE: usize = 4;

fn splitmix64(mut x: u64) -> u64 {
    x = x.wrapping_add(0x9E37_79B9_7F4A_7C15);
    let mut z = x;
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

fn derive_local_seed(cfg: &LocalConfig, at: Instant) -> (u64, [u8; 32], u64) {
    let tag = (u64::from(cfg.map.0) << 48)
        | (u64::from(cfg.hero.0) << 32)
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

/// Configuration for an embedded in-process match (`Hero Demo` or solo local practice).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LocalConfig {
    pub map: MapId,
    pub preset: RulePreset,
    pub hero: HeroId,
    pub player_name: String,
}

impl LocalConfig {
    #[must_use]
    pub fn hero_demo(map: MapId, hero: HeroId, player_name: impl Into<String>) -> Self {
        Self {
            map,
            preset: RulePreset::HeroDemo,
            hero,
            player_name: player_name.into(),
        }
    }

    #[must_use]
    pub fn practice(hero: HeroId, player_name: impl Into<String>) -> Self {
        Self {
            map: dotaoss_core::DOTA_ID,
            preset: RulePreset::Default,
            hero,
            player_name: player_name.into(),
        }
    }
}

pub(crate) struct LocalSession {
    local: LocalMatch,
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
        let (match_id, master_key, stream) = derive_local_seed(&cfg, at);
        let picks = vec![Pick {
            slot: SlotId(0),
            team: Team::Radiant,
            hero: cfg.hero,
        }];
        let match_cfg = MatchConfig {
            match_id,
            master_key,
            stream,
            picks,
            map: cfg.map,
            mode: TickMode::Realtime,
            ack_timeout_ticks: 0,
            cheats: cfg.preset == RulePreset::HeroDemo,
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
                    ClientMsg::Pause => pause_req = Some(true),
                    ClientMsg::Unpause => pause_req = Some(false),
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
                    && self
                        .local
                        .machine_mut()
                        .submit(
                            SlotId(0),
                            0,
                            None,
                            MatchCommand::Match(MatchAction::DebugPause),
                        )
                        .is_ok()
                    && let Some(pause) = self.local.machine().pause()
                {
                    app.push_server(
                        at,
                        ServerMsg::PauseChanged {
                            tick: self.local.tick(),
                            pause,
                        },
                    )?;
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
            let order_slices: [&[OutgoingOrder]; 1] = [&self.pending_orders];
            let line_slices: [&[Line]; 1] = [&self.pending_lines];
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
