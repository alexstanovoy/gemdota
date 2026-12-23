//! What a map itself sets going for as long as a match is on it, such as the foam along its river,
//! the flames of its lamps and what flies about by day or by night.
//! There is more of it than is worth keeping up at once, so only what is near the view runs.
use super::{EffectBinding, EffectStage};
use crate::fog::FogGrid;
use dotaoss_proto::Vec2;
use gemdota2_assets::{NamedParticle, World, world::Emitter};
use gemdota2_engine::api::GameTime;
use gemdota2_particles::{
    Action as FxAction, ControlPoint, ControlPoints, CpIndex, Quat, Vec3 as FxVec3,
};
use std::collections::BTreeSet;

/// Farther from what the camera looks at than anything it shows from its usual height.
pub(super) const STARTS_WITHIN: f32 = 2800.0;
/// Farther still, for a view that goes to and fro not to start the same effect over and over.
pub(super) const RUNS_WITHIN: f32 = 3400.0;
/// More than are that near to any one place of a map.
pub(super) const MAX_ACTIVE_AMBIENT: usize = 256;
/// As long as the parts of such an effect live: from then on it looks as if it always ran.
const SETTLES_MICROS: i64 = 4_000_000;
/// They start at multiples of this, for all who come to look at about the same time to see the same.
const STARTS_EVERY_MICROS: i64 = 4_000_000;
const TO_RADIANS: f32 = core::f32::consts::PI / 32768.0;

/// What of the map somebody looks at, and what of it they can see.
#[derive(Clone, Copy)]
pub struct MapView<'a> {
    pub focus: Vec2,
    pub fog: &'a FogGrid,
    /// What the fog lies over. None where there is none.
    pub bounds: Option<[f32; 4]>,
}

impl MapView<'_> {
    pub(super) fn is_near(&self, [x, y]: [f32; 2], reach: f32) -> bool {
        let focus = [self.focus.x, self.focus.y].map(|axis| axis.raw as f32 / 65536.0);
        (x - focus[0]).abs() <= reach && (y - focus[1]).abs() <= reach
    }
}

/// One place of the map with an effect of its own.
#[derive(Clone, Debug)]
struct Source {
    effect: NamedParticle,
    place: FxVec3,
    points: ControlPoints,
    by_day: bool,
    by_night: bool,
    in_fog: bool,
}

#[derive(Debug, Default)]
pub(super) struct Ambient {
    sources: Vec<Source>,
}

impl Ambient {
    fn of(world: &World) -> Self {
        let shift = world
            .map_frame
            .map_or([0.0; 2], |frame| frame.sim_offset_f32());
        let started = world.particles.iter().filter(|own| own.start_active);
        Self {
            sources: started.map(|own| Source::of(own, shift)).collect(),
        }
    }

    pub(super) fn effects(&self) -> impl Iterator<Item = &NamedParticle> {
        self.sources.iter().map(|source| &source.effect)
    }
}

impl Source {
    fn of(own: &Emitter, shift: [f32; 2]) -> Self {
        let [x, y, z] = own.origin.map(whole);
        let place = FxVec3::new(x + shift[0], y + shift[1], z);
        let mut points = ControlPoints::default();
        points.set_transform(CpIndex::ORIGIN, place, turned(own.angles));
        if let Some(control) = &own.control
            && let Some(index) = CpIndex::new(control.index as usize)
        {
            let pos = FxVec3::from_array(control.value.map(whole));
            let point = ControlPoint {
                pos,
                ..ControlPoint::default()
            };
            points.set(index, point);
        }
        Self {
            effect: own.effect.clone(),
            place,
            points,
            by_day: own.by_day,
            by_night: own.by_night,
            in_fog: own.in_fog,
        }
    }

    fn is_near(&self, view: MapView<'_>, reach: f32) -> bool {
        let [x, y, _] = self.place.to_array();
        view.is_near([x, y], reach)
    }

    fn is_shown(&self, view: MapView<'_>, is_night: bool) -> bool {
        let [x, y, _] = self.place.to_array();
        let is_its_time = if is_night { self.by_night } else { self.by_day };
        let bounds = view.bounds.filter(|_| !self.in_fog);
        is_its_time && bounds.is_none_or(|bounds| view.fog.shows(bounds, [x, y]))
    }
}

/// Of a number with sixteen bits behind the point.
fn whole(value: i64) -> f32 {
    value as f32 / 65536.0
}

/// By pitch, yaw and roll, as maps have it.
fn turned([pitch, yaw, roll]: [u16; 3]) -> Quat {
    let about = |axis, brads| gemdota2_particles::turn_about(axis, f32::from(brads) * TO_RADIANS);
    about(FxVec3::Z, yaw) * about(FxVec3::Y, pitch) * about(FxVec3::X, roll)
}

impl EffectStage {
    /// Takes over what `world` sets going instead of what the last map did.
    pub fn set_ambient(&mut self, world: &World) {
        self.active.retain(|item| !item.is_ambient());
        self.ambient = Ambient::of(world);
    }

    #[must_use]
    pub fn active_ambient_effect_count(&self) -> usize {
        self.active.iter().filter(|item| item.is_ambient()).count()
    }

    /// Runs what is near and to be seen, and nothing when there is no match. What goes out of
    /// reach is out of sight; what is not to be seen any more dies down.
    pub(super) fn sync_ambient(&mut self, seen: Option<(MapView<'_>, bool)>, now: GameTime) {
        let sources = &self.ambient.sources;
        let is_near = |source: u32, reach| {
            let source = sources.get(source as usize);
            source
                .zip(seen)
                .is_some_and(|(source, (view, _))| source.is_near(view, reach))
        };
        self.active.retain(|item| {
            item.source()
                .is_none_or(|source| is_near(source, RUNS_WITHIN))
        });
        let mut runs = BTreeSet::new();
        for item in &mut self.active {
            let EffectBinding::Ambient {
                source,
                ending_sent: ending_sent @ false,
            } = &mut item.binding
            else {
                continue;
            };
            let own = sources.get(*source as usize).zip(seen);
            if own.is_some_and(|(own, (view, is_night))| own.is_shown(view, is_night)) {
                runs.insert(*source);
            } else {
                *ending_sent = true;
                item.pending_actions
                    .extend([FxAction::EndCap, FxAction::Release]);
            }
        }
        let shown = |source: &Source| {
            seen.is_some_and(|(view, is_night)| {
                source.is_near(view, STARTS_WITHIN) && source.is_shown(view, is_night)
            })
        };
        let new = (0_u32..).zip(sources).filter(|(_, source)| shown(source));
        let new = new.filter(|(source, _)| !runs.contains(source));
        let new = new.take(MAX_ACTIVE_AMBIENT.saturating_sub(self.active_ambient_effect_count()));
        let new: Vec<_> = new
            .map(|(source, of)| (source, of.effect.path.clone(), of.points.clone()))
            .collect();
        let started = now.micros().div_euclid(STARTS_EVERY_MICROS) * STARTS_EVERY_MICROS;
        let started = GameTime::from_micros(started - SETTLES_MICROS);
        for (source, path, points) in new {
            let system = path.strip_suffix("_c").unwrap_or(&path);
            let binding = EffectBinding::Ambient {
                source,
                ending_sent: false,
            };
            self.start_named(system, started, source.into(), points, binding);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_place_is_turned_by_yaw_first_and_then_by_pitch() {
        const QUARTER: u16 = 16384;
        let ahead = |angles| turned(angles) * FxVec3::X;
        let is_at = |found: FxVec3, x, y, z| (found - FxVec3::new(x, y, z)).length() < 1e-5;
        assert!(is_at(ahead([0, QUARTER, 0]), 0.0, 1.0, 0.0));
        assert!(is_at(ahead([QUARTER, QUARTER, 0]), 0.0, 0.0, -1.0));
        assert!(is_at(ahead([0, 0, QUARTER]), 1.0, 0.0, 0.0));
    }
}
