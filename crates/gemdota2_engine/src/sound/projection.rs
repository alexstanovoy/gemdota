//! Which emitters the listener may hear. The latest tick grants them, since it alone says what
//! the viewer sees now. The frame on screen, which is older, only moves them.
use super::{
    Soundtrack,
    scene::{Digest, name},
};
use crate::api::{TerrainGrid, TickContext, WorldFrame, WorldPoint};
use alloc::{collections::BTreeMap, sync::Arc};
use dotaoss_proto::{EntityId, Fixed, SlotId, UnitView, Vec2, WorldView};
use gemdota2_audio::{Emitter, Error, Listener, Point, View};

/// How long a fallen unit can still be heard where it was seen to fall, and a missile where it was
/// seen last. Neither the blow that felled it nor its last words are cut short by its body leaving
/// the view, and the sound of a flight can fade.
const BODY_SECONDS: i64 = 10;

/// Where a unit was seen to fall, or a missile to fly last.
struct Body {
    until: i64,
    /// The seat whose hero it was.
    seat: Option<SlotId>,
    emitter: Emitter,
}

#[derive(Default)]
pub(super) struct Grants {
    emitters: BTreeMap<EntityId, Emitter>,
    /// Missiles that are heard as they fly.
    flights: BTreeMap<EntityId, Emitter>,
    bodies: BTreeMap<EntityId, Body>,
    classes: BTreeMap<&'static str, Arc<str>>,
    selected: Option<EntityId>,
}

impl Grants {
    fn view(&self, listener: Listener) -> View {
        let bodies = self.bodies.iter().map(|(id, body)| (id, &body.emitter));
        let emitters = bodies
            .chain(&self.emitters)
            .chain(&self.flights)
            .map(|(&id, emitter)| (Soundtrack::emitter(id, 0), emitter.clone()))
            .collect();
        View { listener, emitters }
    }

    fn class(&mut self, name: &'static str) -> Arc<str> {
        Arc::clone(self.classes.entry(name).or_insert_with(|| name.into()))
    }

    fn emitter(
        &mut self,
        unit: &UnitView,
        before: Option<Vec2>,
        seat: Option<SlotId>,
        point: Point,
    ) -> Emitter {
        let class = name(unit).map(|name| self.class(name)).unwrap_or_default();
        let moved = before.is_some_and(|before| before != unit.pos);
        let speed = (i64::from(unit.move_speed.raw.max(0)) * 1000) >> Fixed::FRAC_BITS;
        Emitter {
            point,
            local: seat.is_some() && unit.owner == seat,
            player: unit.hero.is_some() && !unit.is_illusion,
            selected: self.selected == Some(unit.id),
            speed_milli: if moved { speed as u32 } else { 0 },
            class,
            ..Emitter::default()
        }
    }
}

pub(super) fn point(at: Vec2, elevation: &mut dyn FnMut(Vec2) -> Option<Fixed>) -> Option<Point> {
    Some(thousandths(WorldPoint::at(at, elevation(at)?)))
}

/// Where something is that goes from one place to the next, `elapsed` of `whole` after the first.
fn part_way([from, to]: [Vec2; 2], elapsed: i64, whole: i64) -> Vec2 {
    let whole = whole.max(1);
    let along = |from: Fixed, to: Fixed| {
        let way = i64::from(to.raw) - i64::from(from.raw);
        let gone = way * elapsed.clamp(0, whole) / whole;
        Fixed {
            raw: (i64::from(from.raw) + gone) as i32,
        }
    };
    Vec2 {
        x: along(from.x, to.x),
        y: along(from.y, to.y),
    }
}

/// A place in the thousandths of a map unit that the audio crate measures the world in.
fn thousandths(at: WorldPoint) -> Point {
    Point(at.raw().map(|v| ((v * 1000) >> 16) as i32))
}

impl Soundtrack {
    /// The unit whose sounds the mix brings forward.
    pub fn select(&mut self, unit: Option<EntityId>) {
        self.grants.selected = unit;
    }

    /// Grant what this tick shows and revoke what it does not.
    pub fn project_tick(
        &mut self,
        context: &TickContext<'_>,
        listener: Listener,
        terrain: &TerrainGrid,
    ) -> Result<(), Error> {
        let (Some(game_tick), Some(view)) = (context.game_tick(), context.view()) else {
            return Ok(());
        };
        let seat = self.seat();
        let digest = Digest::read(context, view, &self.scene);
        let mut emitters = BTreeMap::new();
        for unit in &view.units {
            let before = self.scene.before(unit.id).map(|seen| seen.at);
            let at = thousandths(WorldPoint::at(unit.pos, context.ground(unit, terrain)));
            emitters.insert(unit.id, self.grants.emitter(unit, before, seat, at));
        }
        let until = game_tick + BODY_SECONDS * i64::from(self.hz.get());
        for (id, at) in &digest.poses {
            if let Some(last) = self.grants.emitters.get(id).cloned() {
                let fallen = digest.heroes.get(id).copied();
                let seat = fallen.or_else(|| self.scene.seat_of(view, *id));
                let body = Body {
                    until,
                    seat: seat.map(|(slot, _)| slot),
                    emitter: Emitter {
                        point: thousandths(WorldPoint::at(*at, terrain.height_at(*at))),
                        speed_milli: 0,
                        ..last
                    },
                };
                self.grants.bodies.insert(*id, body);
            }
        }
        self.grant_flights(view, terrain, until);
        // Both sides are told that a hero stands again. From then on it is heard where it is seen.
        let returned = |slot| digest.returned.contains(&slot) || self.scene.rose(view, slot);
        self.grants.bodies.retain(|id, body| {
            let lies = body.until > game_tick && !emitters.contains_key(id);
            lies && !body.seat.is_some_and(returned)
        });
        self.grants.emitters = emitters;
        let view = self.grants.view(listener);
        self.project(view)
    }

    /// Grant the missiles that are heard as they fly. One that is gone fades where it was.
    fn grant_flights(&mut self, view: &WorldView, terrain: &TerrainGrid, until: i64) {
        let Some(desk) = &self.desk else {
            return;
        };
        let heard = view.projectiles.iter();
        let heard = heard.filter(|missile| desk.flight(missile).is_some());
        let flights = heard.map(|missile| {
            let point = thousandths(WorldPoint::at(missile.pos, terrain.height_at(missile.pos)));
            let emitter = Emitter {
                point,
                ..Emitter::default()
            };
            (missile.id, emitter)
        });
        let flown = core::mem::replace(&mut self.grants.flights, flights.collect());
        let flown = flown.into_iter().map(|(id, emitter)| {
            let body = Body {
                until,
                seat: None,
                emitter,
            };
            (id, body)
        });
        let gone = flown.filter(|(id, _)| !self.grants.flights.contains_key(id));
        self.grants.bodies.extend(gone);
    }

    /// Move granted emitters to where the frame on screen draws them, which is between two ticks. A
    /// unit or a missile that the frame does not draw yet keeps its place, and one no longer
    /// granted stays silent.
    pub fn project_frame(
        &mut self,
        frame: &WorldFrame<'_>,
        terrain: &TerrainGrid,
        listener: Listener,
    ) -> Result<(), Error> {
        for unit in frame.units() {
            if let Some(emitter) = self.grants.emitters.get_mut(&unit.observation().id) {
                let at = WorldPoint::at(unit.position(), unit.ground(terrain));
                emitter.point = thousandths(at);
            }
        }
        let on_ground = |at| thousandths(WorldPoint::at(at, terrain.height_at(at)));
        let elapsed = i64::from(frame.since_snapshot_q16());
        for missile in frame.projectiles() {
            if let Some(emitter) = self.grants.flights.get_mut(&missile.id) {
                let next = frame.projectile_next(missile.id);
                let at = next.map_or(missile.pos, |(next, ticks)| {
                    part_way([missile.pos, next], elapsed, i64::from(ticks) << 16)
                });
                emitter.point = on_ground(at);
            }
        }
        let view = self.grants.view(listener);
        self.project(view)
    }
}
