//! Which emitters the listener may hear. The latest tick grants them, since it alone says what
//! the viewer sees now. The frame on screen, which is older, only moves them.
use super::{
    Soundtrack,
    scene::{Digest, name},
};
use crate::api::TickContext;
use alloc::{collections::BTreeMap, sync::Arc};
use dotaoss_proto::{EntityId, Fixed, SlotId, UnitView, Vec2};
use gemdota2_audio::{Emitter, Error, Listener, Point, View};

/// How long a fallen unit can still be heard where it was seen to fall. Neither the blow that
/// felled it nor its last words are cut short by its body leaving the view.
const BODY_SECONDS: i64 = 10;

/// Where a unit was seen to fall.
struct Body {
    until: i64,
    /// The seat whose hero it was.
    seat: Option<SlotId>,
    emitter: Emitter,
}

#[derive(Default)]
pub(super) struct Grants {
    emitters: BTreeMap<EntityId, Emitter>,
    bodies: BTreeMap<EntityId, Body>,
    classes: BTreeMap<&'static str, Arc<str>>,
    selected: Option<EntityId>,
}

impl Grants {
    fn view(&self, listener: Listener) -> View {
        let bodies = self.bodies.iter().map(|(id, body)| (id, &body.emitter));
        let emitters = bodies
            .chain(&self.emitters)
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

/// A place in the thousandths of a map unit that the audio crate measures the world in.
pub(super) fn point(at: Vec2, elevation: &mut dyn FnMut(Vec2) -> Option<Fixed>) -> Option<Point> {
    let z = elevation(at)?;
    Some(Point(
        [at.x, at.y, z].map(|v| ((i64::from(v.raw) * 1000) >> 16) as i32),
    ))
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
        mut elevation: impl FnMut(Vec2) -> Option<Fixed>,
    ) -> Result<(), Error> {
        let (Some(game_tick), Some(view)) = (context.game_tick(), context.view()) else {
            return Ok(());
        };
        let seat = self.seat();
        let digest = Digest::read(context, view, &self.scene);
        let mut emitters = BTreeMap::new();
        for unit in &view.units {
            let before = self.scene.before(unit.id).map(|seen| seen.at);
            if let Some(at) = point(unit.pos, &mut elevation) {
                emitters.insert(unit.id, self.grants.emitter(unit, before, seat, at));
            }
        }
        let until = game_tick + BODY_SECONDS * i64::from(self.hz.get());
        for (id, at) in &digest.poses {
            let last = self.grants.emitters.get(id).cloned();
            if let (Some(last), Some(point)) = (last, point(*at, &mut elevation)) {
                let fallen = digest.heroes.get(id).copied();
                let seat = fallen.or_else(|| self.scene.seat_of(view, *id));
                let body = Body {
                    until,
                    seat: seat.map(|(slot, _)| slot),
                    emitter: Emitter {
                        point,
                        speed_milli: 0,
                        ..last
                    },
                };
                self.grants.bodies.insert(*id, body);
            }
        }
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

    /// Move granted emitters to where the frame on screen draws them. A unit the frame does not
    /// draw yet keeps its place, and one no longer granted stays silent.
    pub fn project_frame(
        &mut self,
        shown: impl Iterator<Item = (EntityId, Vec2)>,
        listener: Listener,
        mut elevation: impl FnMut(Vec2) -> Option<Fixed>,
    ) -> Result<(), Error> {
        for (id, at) in shown {
            if let Some(emitter) = self.grants.emitters.get_mut(&id)
                && let Some(point) = point(at, &mut elevation)
            {
                emitter.point = point;
            }
        }
        let view = self.grants.view(listener);
        self.project(view)
    }
}
