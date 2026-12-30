//! Which emitters the listener may hear. The latest tick grants them, since it alone says what
//! the viewer sees now. The frame on screen, which is older, only moves them.
use super::{
    Soundtrack,
    scene::{Course, Digest, name},
};
use crate::api::{TerrainGrid, TickContext, WorldFrame, WorldPoint};
use crate::values::Growth;
use alloc::{collections::BTreeMap, sync::Arc};
use dotaoss_proto::{EntityId, EventKind, Fixed, SlotId, UnitView, Vec2, WorldView};
use gemdota_audio::{Emitter, Error, Follow, Listener, Point, Subject, View};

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
    /// What no view shows on its way.
    courses: BTreeMap<Follow, Emitter>,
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
            .map(|(&id, emitter)| (Soundtrack::emitter(id, 0), emitter.clone()));
        let courses = self.courses.iter();
        let courses = courses.map(|(&follow, emitter)| (follow, emitter.clone()));
        let emitters = emitters.chain(courses).collect();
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

/// What follows the course that one row of a cast sends. No entity has the name of a cast, whose
/// upper half is its tick, for that of an entity has 32 bits.
fn on_course(cast: u64, row: u16) -> Follow {
    Follow {
        subject: Subject {
            name: cast,
            generation: 0,
        },
        attachment: row,
    }
}

pub(super) fn point(at: Vec2, elevation: &mut dyn FnMut(Vec2) -> Option<Fixed>) -> Option<Point> {
    Some(thousandths(WorldPoint::at(at, elevation(at)?)))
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
            let at = thousandths(WorldPoint::at(unit.pos, context.elevation(unit, terrain)));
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
        self.grant_courses(context, view, terrain, game_tick);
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

    /// Grant what the casts of this tick send on its way, and all that is still under way. One that
    /// is over fades where it came to. The server does not tell the other side yet where a cast is
    /// aimed, so an enemy does not hear one go on, though it would in the game.
    fn grant_courses(
        &mut self,
        context: &TickContext<'_>,
        view: &WorldView,
        terrain: &TerrainGrid,
        game_tick: i64,
    ) {
        let Some(desk) = &self.desk else {
            return;
        };
        let second = i64::from(self.hz.get());
        let aftermath = &mut self.scene.aftermath;
        for cast in context.casts() {
            let EventKind::AbilityCast { facing, .. } = cast.fact().event() else {
                continue;
            };
            let Some(from) = cast.point() else {
                continue;
            };
            let stands = view.unit(cast.caster()).map_or(from, |caster| caster.pos);
            // The way he looks, for one that is aimed at his own feet.
            let heading = if from == stands {
                facing.map_or(Vec2::ZERO, dotaoss_core::heading_of)
            } else {
                Vec2 {
                    x: from.x - stands.x,
                    y: from.y - stands.y,
                }
            };
            let growth = Growth::of(view, cast.caster());
            for (later, row) in desk.sequels(cast.ability()).iter().zip(0..) {
                let Some([wait, distance, speed]) = later.way(&growth, cast.level()) else {
                    continue;
                };
                let begins = game_tick + wait * second / 1000;
                let speed = speed.max(1);
                let course = Course {
                    sent: game_tick,
                    hook: later.hook,
                    from,
                    heading: [heading.x, heading.y].map(|along| i64::from(along.raw)),
                    begins,
                    ends: begins + (distance * second + speed - 1) / speed,
                    speed,
                };
                aftermath.send(on_course(cast.fact().occurrence().id(), row), course);
            }
        }
        let courses = aftermath.courses(game_tick, BODY_SECONDS * second);
        let courses = courses.map(|(follow, course)| {
            let at = course.at(game_tick << 16, second);
            let emitter = Emitter {
                point: thousandths(WorldPoint::at(at, terrain.height_at(at))),
                ..Emitter::default()
            };
            (follow, emitter)
        });
        self.grants.courses = courses.collect();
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
                let at = WorldPoint::at(unit.position(), unit.elevation(terrain));
                emitter.point = thousandths(at);
            }
        }
        let on_ground = |at| thousandths(WorldPoint::at(at, terrain.height_at(at)));
        for missile in frame.projectiles() {
            if let Some(emitter) = self.grants.flights.get_mut(&missile.id) {
                let at = frame.projectile_between(missile).unwrap_or(missile.pos);
                emitter.point = on_ground(at);
            }
        }
        let now = (frame.game_tick() << 16) + i64::from(frame.since_snapshot_q16());
        for (follow, emitter) in &mut self.grants.courses {
            if let Some(course) = self.scene.aftermath.course(*follow) {
                emitter.point = on_ground(course.at(now, i64::from(self.hz.get())));
            }
        }
        let view = self.grants.view(listener);
        self.project(view)
    }
}
