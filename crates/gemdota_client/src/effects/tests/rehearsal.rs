//! A match made by hand and told tick by tick, with the effects that it sets off.
use super::{EffectStage, EffectSyncContext, MapView, SelectionRingInputs};
use crate::{
    cast::{ActorPoses, Cast},
    fog::FogGrid,
};
use dotaoss_proto::{
    EntityId, EventKind, Fixed, HeroId, MatchClock, PlayerView, SlotId, Team, Tick, Ticks,
    UnitView, Vec2, WorldView,
};
use gemdota_engine::api::{
    ClientApp, Duration, GameTime, Instant, Manual, Perspective, TerrainGrid, TickRate,
};
use gemdota_feed::synthetic::{SyntheticSession, ingest_tick, start_app};
use std::collections::BTreeMap;

/// The hero of the seat that looks on.
pub(super) const HERO: EntityId = EntityId::new(10, 0);
const SEAT: SlotId = SlotId::of::<0>();

pub(super) struct Rehearsal {
    pub app: ClientApp<SyntheticSession>,
    pub stage: EffectStage,
    pub terrain: TerrainGrid,
    pub ticks: u32,
    /// Ticks that the match was not paused for.
    game_ticks: i32,
}

impl Rehearsal {
    /// A recording of a side.
    pub fn of(stage: EffectStage) -> Self {
        let [first, last] = [1, 600].map(Tick::new);
        let radiant = Perspective::Team(Team::Radiant);
        let session = SyntheticSession::recorded(rate(), radiant, 0, first, last);
        Self::over(session, stage)
    }

    /// A match that a player is in.
    pub fn played() -> Self {
        let session = SyntheticSession::live_seat(rate(), Team::Radiant, 0);
        Self::over(session, EffectStage::default())
    }

    fn over(session: SyntheticSession, stage: EffectStage) -> Self {
        Self {
            app: start_app(session, Manual::instant(0)),
            stage,
            terrain: TerrainGrid::flat(Fixed::from_int(128)),
            ticks: 0,
            game_ticks: 0,
        }
    }

    pub fn time_of(tick: u32) -> Instant {
        let passed = Duration::from_nanos(u64::from(tick - 1) * 33_400_000);
        Manual::instant(0).after(passed).expect("a time")
    }

    /// Goes on by a tick, of the match as well unless that is paused.
    pub fn tick(&mut self, units: Vec<UnitView>, events: Vec<EventKind>, is_paused: bool) {
        self.ticks += 1;
        self.game_ticks += i32::from(!is_paused);
        let world = WorldView {
            tick: Tick::new(self.ticks),
            clock: MatchClock {
                game: self.game_ticks,
                day: Ticks::new(self.game_ticks.unsigned_abs()),
                paused: is_paused,
                ..MatchClock::default()
            },
            viewer: Some(Team::Radiant),
            units,
            players: vec![PlayerView {
                slot: SEAT,
                team: Team::Radiant,
                hero: HeroId::AXE,
                unit: Some(HERO),
                level: 1,
                kills: 0,
                deaths: 0,
                assists: 0,
                respawn_left: Ticks::new(0),
                seen_at: None,
                bought_back_at: None,
                abandoned: false,
                connected: true,
                own: None,
            }],
            ..WorldView::default()
        };
        let Self {
            app,
            stage,
            terrain,
            ticks,
            ..
        } = self;
        let told = ingest_tick(app, Self::time_of(*ticks), world, events, |ctx| {
            stage.observe_tick(terrain, &ctx);
        });
        told.expect("a tick");
    }

    /// Draws the frame of a tick for who looks at `focus`, and tells what time of the match it is.
    pub fn show(&mut self, tick: u32, focus: Vec2) -> i64 {
        let frame = self.app.sample(Self::time_of(tick)).expect("a frame");
        let game_micros = frame.game_time().micros();
        let (cast, fog, combat_meta) = (Cast::default(), FogGrid::new(1), BTreeMap::new());
        let poses = ActorPoses::new(&cast, GameTime::from_micros(game_micros));
        self.stage.sync_frame(EffectSyncContext {
            frame: Some(&frame),
            terrain: &self.terrain,
            game_micros,
            selection: looks_on(&combat_meta),
            cast_range: None,
            cast_aims: Vec::new(),
            poses: &poses,
            cues: Vec::new(),
            markers: Vec::new(),
            world_props: Vec::new(),
            view: MapView {
                focus,
                fog: &fog,
                bounds: None,
            },
            falls: Vec::new(),
            pings: Vec::new(),
        });
        game_micros
    }
}

fn rate() -> TickRate {
    TickRate::new(30).expect("a rate")
}

/// A player with nothing in hand.
pub(super) fn looks_on(
    combat_meta: &BTreeMap<String, gemdota_assets::UnitCombatMeta>,
) -> SelectionRingInputs<'_> {
    SelectionRingInputs {
        seat: None,
        viewer_team: None,
        primary_unit: None,
        selected_units: &[],
        hovered_unit: None,
        combat_meta,
    }
}
