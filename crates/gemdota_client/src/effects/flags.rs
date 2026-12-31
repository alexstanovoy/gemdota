//! Flags where orders lead that wait for others. In the game a flag fades after two seconds, and
//! nothing tells where a long way leads. Here it stands for as long as somebody is to come to it.
use super::{
    CpIndex, EffectBinding, EffectStage, FADE, FxVec3, LiveEffect,
    clicks::{ClickScene, ground_points},
};
use dotaoss_core::control::{Act, observed_control};
use dotaoss_proto::{ActivityFlags, AttackTarget, EntityId, NavTarget, Order, UnitView, Vec2};
use gemdota_assets::constants::{CLICK_MOVE_CP1, CLICK_WAYPOINT_PARTICLE};
use gemdota_engine::api::WorldFrame;

/// How long a flag takes to come up in full. The game has it fade from there on.
pub(super) const RISES_MICROS: i64 = 1_000_000;
/// For how long a unit does nothing at all before it is taken to have given up, and after how long
/// the match has heard of an order.
const PATIENCE_MICROS: i64 = 500_000;
/// How near its flag a unit has come to where it was sent, along an axis.
const REACHED: f32 = 64.0;

/// Who is still to come to a flag.
#[derive(Clone, Debug)]
pub(super) struct Flag(Vec<Walker>);

/// A unit on its way to a flag, or with others to go before.
#[derive(Clone, Copy, Debug)]
struct Walker {
    unit: EntityId,
    /// Its order was seen to wait. When it does no more, the unit has set out.
    has_waited: bool,
    /// It was where it is sent, though the match may not have heard of the order by then.
    was_there: bool,
    idle_since: Option<i64>,
}

impl Walker {
    const fn new(unit: EntityId) -> Self {
        Self {
            unit,
            has_waited: false,
            was_there: false,
            idle_since: None,
        }
    }

    /// Whether it is still to come to `place`, where a flag was put up so long ago.
    fn comes(&mut self, place: FxVec3, frame: &WorldFrame<'_>, micros: i64, age: i64) -> bool {
        let unit = frame.unit(self.unit);
        let Some(unit) = unit.filter(|unit| unit.observation().hp > 0) else {
            return false;
        };
        let seen = unit.observation();
        if queue_of(seen).any(|order| leads_to(order, place)) {
            *self = Self {
                has_waited: true,
                ..Self::new(self.unit)
            };
            return true;
        }
        self.was_there |= is_within(unit.position(), place, REACHED);
        if self.was_there && (self.has_waited || age >= PATIENCE_MICROS) {
            return false;
        }
        if is_busy(seen) {
            self.idle_since = None;
            return true;
        }
        let idle = micros - *self.idle_since.get_or_insert(micros);
        // Who attacks on the way does nothing between two swings either.
        let swing = i64::from(seen.attack_time.millis()) * 1000;
        age < RISES_MICROS || idle < PATIENCE_MICROS.max(swing)
    }
}

fn queue_of(unit: &UnitView) -> impl Iterator<Item = &Order> {
    unit.own.iter().flat_map(|own| &own.queue)
}

/// Whether a unit does something, or would if nothing held it. The match has one that turns, or that
/// another body blocks, on its way like any that walks.
fn is_busy(unit: &UnitView) -> bool {
    let moves = unit.activity.modifiers.bits & ActivityFlags::MOVING != 0;
    let is_held = !observed_control(unit).allows(Act::Walk) || unit.forced.is_some();
    moves || is_held || unit.action.is_some() || queue_of(unit).next().is_some()
}

fn is_within(at: Vec2, place: FxVec3, reach: f32) -> bool {
    let aside = [at.x.to_f32() - place.x, at.y.to_f32() - place.y];
    aside.iter().all(|aside| aside.abs() <= reach)
}

/// Whether an order leads to a place on the ground.
fn leads_to(order: &Order, place: FxVec3) -> bool {
    match *order {
        Order::Move {
            target: NavTarget::Pos(at),
        }
        | Order::Attack {
            target: AttackTarget::Pos(at),
        }
        | Order::MoveDirection { toward: at }
        | Order::Patrol { to: at } => is_within(at, place, 1.0),
        _ => false,
    }
}

impl EffectStage {
    /// Puts up a flag for units that are to go there after all else they were told.
    pub(super) fn raise_flag(&mut self, at: Vec2, units: &[EntityId], scene: ClickScene<'_>) {
        // That of an attack is as green as any.
        let (began, points) = ground_points(at, CLICK_MOVE_CP1, scene);
        let flag = Flag(units.iter().copied().map(Walker::new).collect());
        let binding = EffectBinding::Flag(flag);
        let variation = self.next_selection_id;
        self.start_click_flash(CLICK_WAYPOINT_PARTICLE, began, variation, points, binding);
    }

    pub(super) fn keep_flags(&mut self, frame: &WorldFrame<'_>, micros: i64) {
        for effect in &mut self.active {
            effect.keep_flag(frame, micros);
        }
    }

    /// Lets go of the flags that nobody comes to now that these units were told something else.
    pub(super) fn call_off(&mut self, units: &[EntityId], micros: i64) {
        for effect in &mut self.active {
            if let EffectBinding::Flag(Flag(walkers)) = &mut effect.binding {
                walkers.retain(|walker| !units.contains(&walker.unit));
                if walkers.is_empty() {
                    effect.run.let_go(FADE, micros);
                }
            }
        }
    }
}

impl LiveEffect {
    #[must_use]
    pub(super) fn is_flag(&self) -> bool {
        matches!(self.binding, EffectBinding::Flag(_))
    }

    /// Has a flag that is up stand as it is until everyone is there or comes no more.
    fn keep_flag(&mut self, frame: &WorldFrame<'_>, micros: i64) {
        let EffectBinding::Flag(Flag(walkers)) = &mut self.binding else {
            return;
        };
        let place = self.points[CpIndex::ORIGIN].pos;
        let began = self.start.at.micros();
        walkers.retain_mut(|walker| walker.comes(place, frame, micros, micros - began));
        let is_up = micros - began >= RISES_MICROS;
        if is_up && walkers.is_empty() {
            self.run.let_go(FADE, micros);
        } else if is_up {
            self.run.freeze(began + RISES_MICROS);
        }
    }
}
