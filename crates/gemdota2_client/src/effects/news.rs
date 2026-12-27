//! Effects of what a match tells in passing: coins that fly from a last hit, and the marks players
//! set on the ground for each other.
use super::{ControlPoints, EffectBinding, EffectStage, FxVec3, set_points, world_pos};
use dotaoss_proto::{EntityId, EventKind, Ping, PingAt, PingKind, SlotId, Tick, UnitKind, Vec2};
use gemdota2_assets::{
    PingLook,
    dota_7029_constants::{LAST_HIT_COINS_PARTICLE, PLAYER_RGBA},
};
use gemdota2_engine::api::{GameTime, TerrainGrid, TickContext, WorldFrame, WorldPoint};

/// A mark somebody has set.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HeardPing {
    pub ping: Ping,
    /// The seat it comes from. None for a spectator.
    pub from: Option<SlotId>,
    /// The tick it was set on, if the server has told.
    pub tick: Option<Tick>,
}

/// Whose last hits throw coins up: one player's, or everybody's for those who only watch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hitters {
    One(SlotId),
    All,
}

/// What fell, and where.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Fallen {
    pub kind: UnitKind,
    pub at: Vec2,
}

/// The number that the ping wheel of the game has for a kind.
const fn wheel_number(kind: PingKind) -> u8 {
    match kind {
        PingKind::Regular => 0,
        PingKind::Danger => 1,
        PingKind::OnMyWay => 2,
        PingKind::Attack => 4,
        PingKind::EnemyVision => 5,
        PingKind::NeedVision => 6,
        PingKind::Gather => 7,
        PingKind::Defend => 8,
    }
}

/// Whether the game throws coins up for the last hit on one of these.
const fn pays_in_coins(kind: UnitKind) -> bool {
    matches!(
        kind,
        UnitKind::CreepMelee
            | UnitKind::CreepFlagbearer
            | UnitKind::CreepRanged
            | UnitKind::CreepSiege
            | UnitKind::CreepNeutral
    )
}

impl EffectStage {
    /// Throws coins up where creeps fell to the last hit of `hitters` on this tick.
    pub(crate) fn observe_last_hits(
        &mut self,
        terrain: &TerrainGrid,
        ctx: &TickContext<'_>,
        hitters: Hitters,
        fallen: impl Fn(EntityId) -> Option<Fallen>,
    ) {
        let (Some(view), Some(at)) = (ctx.view(), ctx.game_time()) else {
            return;
        };
        for fact in ctx.facts() {
            let EventKind::Died {
                unit,
                killer: Some(killer),
                denied: false,
                ..
            } = fact.event()
            else {
                continue;
            };
            let owner = view.unit(*killer).and_then(|unit| unit.owner);
            let counts = match hitters {
                Hitters::One(seat) => owner == Some(seat),
                Hitters::All => owner.is_some(),
            };
            let Some(body) = fallen(*unit).filter(|body| counts && pays_in_coins(body.kind)) else {
                continue;
            };
            let place = world_pos(WorldPoint::at(body.at, terrain.height_at(body.at)));
            let mut points = ControlPoints::default();
            set_points(&mut points, &[(0, place.to_array()), (1, place.to_array())]);
            let variation = u64::from(unit.generation()) << 32 | u64::from(unit.index());
            let binding = EffectBinding::Burst;
            self.start_named(LAST_HIT_COINS_PARTICLE, at, variation, points, binding);
        }
    }

    /// Sets the marks heard since the last frame on the ground they point at.
    pub(super) fn start_pings(
        &mut self,
        pings: &[HeardPing],
        frame: &WorldFrame<'_>,
        terrain: &TerrainGrid,
        now: GameTime,
    ) {
        for heard in pings {
            let number = wheel_number(heard.ping.kind);
            let Some(look) = self
                .pings
                .iter()
                .find(|look| look.number == number)
                .cloned()
            else {
                continue;
            };
            let Some(points) = ping_points(&look, *heard, frame, terrain) else {
                continue;
            };
            let shown = frame.header().tick;
            let late = heard
                .tick
                .map_or(0, |tick| shown.saturating_sub(tick.index()));
            let late = i64::from(late) * 1_000_000 / i64::from(frame.rate().per_second());
            let at = GameTime::from_micros(now.micros() - late);
            self.pings_set = self.pings_set.wrapping_add(1);
            let binding = EffectBinding::Burst;
            self.start_named(&look.system, at, self.pings_set, points, binding);
        }
    }
}

/// The points of a mark for what only some players have on theirs, such as how well they know their
/// hero, and the one its cross would move with. The game shows nothing of that on a plain one, but
/// its signs wait for them.
const PLAIN: [u8; 6] = [3, 5, 10, 13, 14, 21];

/// CP0 is the mark on the ground and CP1 what hangs over it. CP2 has its size and how long it
/// stays, CP7 its colour.
fn ping_points(
    look: &PingLook,
    heard: HeardPing,
    frame: &WorldFrame<'_>,
    terrain: &TerrainGrid,
) -> Option<ControlPoints> {
    let (place, lift) = match heard.ping.at {
        PingAt::Spot(at) => (WorldPoint::at(at, terrain.height_at(at)), look.lift),
        PingAt::Unit(unit) => {
            let unit = frame.unit(unit)?;
            let place = WorldPoint::at(unit.position(), unit.ground(terrain));
            (place, look.lift + look.lift_over_unit)
        }
    };
    let ground = world_pos(place);
    let over = ground + FxVec3::new(0.0, 0.0, lift);
    let colour = look.colour.unwrap_or_else(|| {
        let seat = heard.from.map(|seat| usize::from(seat.index()));
        let [red, green, blue, _] = seat
            .and_then(|seat| PLAYER_RGBA.get(seat).copied())
            .unwrap_or([u8::MAX; 4]);
        [red, green, blue]
    });
    let mut points = ControlPoints::default();
    set_points(&mut points, &PLAIN.map(|index| (index, [0.0; 3])));
    set_points(
        &mut points,
        &[
            (0, ground.to_array()),
            (1, over.to_array()),
            (2, [look.radius, look.seconds, 0.0]),
            (7, colour.map(|part| f32::from(part) / 255.0)),
        ],
    );
    Some(points)
}
