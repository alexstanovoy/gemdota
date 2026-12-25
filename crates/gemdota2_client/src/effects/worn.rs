//! What bodies have about them for as long as they are drawn, such as the glow of eyes and the
//! flames on a blade.

use super::{
    ControlPoints, CpIndex, EffectBinding, EffectStage, FxAction, FxEffectId, FxStart, FxVec3,
    LiveEffect, Run,
    acts::{CUT, FADE, MOST_MISSED_MICROS},
    missile::Figures,
    view::MapView,
};
use crate::{
    cast::has_body,
    forms::Look,
    hydrate::{Anchor, AnchorPlace},
};
use dotaoss_proto::{EntityId, UnitView};
use gemdota2_engine::api::{GameTime, UnitSample};
use std::sync::Arc;

/// Room for all that ten heroes with a crowd of illusions have about them.
pub(super) const MAX_ACTIVE_WORN: usize = 256;

/// A particle system that a body has about it.
#[derive(Clone, Debug)]
pub struct WornSystem {
    pub system: String,
    pub anchors: Arc<[Anchor]>,
}

/// What holds one to its body.
#[derive(Clone, Debug)]
pub(super) struct Worn {
    unit: EntityId,
    /// A unit that turns into something else has another body.
    look: Look,
    /// Which of the systems of the body it is.
    ordinal: usize,
    anchors: Arc<[Anchor]>,
    /// The points that stand for all of the body. None that is loose does.
    covers: Vec<CpIndex>,
}

impl EffectStage {
    /// Starts all that the bodies near the view have about them and that does not go on yet.
    pub(super) fn sync_worn(&mut self, figures: Figures<'_>, view: MapView<'_>, micros: i64) {
        let mut known = std::mem::take(&mut self.worn_units);
        let mut met = std::collections::BTreeSet::new();
        for unit in figures.around.frame.units() {
            let seen = unit.observation();
            met.insert(seen.id);
            let [x, y] = [seen.pos.x, seen.pos.y].map(|axis| axis.to_f32());
            if !is_shown(seen) || !view.is_near(FxVec3::new(x, y, 0.0), false) {
                continue;
            }
            let Some((look, systems)) = figures.around.poses.cast().worn_by(seen.id) else {
                continue;
            };
            // One that was there before has had all of it going on for long.
            let is_new = !known.is_empty() && !known.contains(&seen.id);
            let since = micros - if is_new { 0 } else { MOST_MISSED_MICROS };
            for (ordinal, worn) in systems.iter().enumerate() {
                let goes_on = self.active.iter().any(|item| {
                    let own = item.worn().filter(|_| !item.is_let_go());
                    own.is_some_and(|own| {
                        own.unit == seen.id && own.look == look && own.ordinal == ordinal
                    })
                });
                if goes_on {
                    continue;
                }
                let Some(effect) = self.attached.get(&worn.system) else {
                    continue;
                };
                let tree = effect.tree.clone();
                self.next_worn_id = self.next_worn_id.saturating_add(1);
                let Some(id) = FxEffectId::new((5_u64 << 60) | self.next_worn_id) else {
                    continue;
                };
                let own = Worn {
                    unit: seen.id,
                    look,
                    ordinal,
                    anchors: Arc::clone(&worn.anchors),
                    covers: points_of(worn, |point| tree.definition.covers_model(point)),
                };
                let mut points = ControlPoints::default();
                own.attach(&mut points, &unit, figures, |_| true);
                points.complete();
                self.push_live_effect(LiveEffect {
                    ability: None,
                    template: seen.template.and_then(|template| template.key()),
                    start: FxStart {
                        at: GameTime::from_micros(since),
                        id,
                        variation: (u64::from(seen.id.generation()) << 40)
                            | (u64::from(seen.id.index()) << 8)
                            | ordinal as u64,
                        held: true,
                    },
                    tree,
                    launch: None,
                    points,
                    binding: EffectBinding::Worn(own),
                    last_sync_micros: None,
                    run: Run::default(),
                });
            }
        }
        std::mem::swap(&mut known, &mut met);
        self.worn_units = known;
    }
}

fn points_of(worn: &WornSystem, is_one: impl Fn(CpIndex) -> bool) -> Vec<CpIndex> {
    let anchors = worn.anchors.iter();
    let of_body = anchors.filter(|anchor| anchor.place != AnchorPlace::Loose);
    let points = of_body.map(|anchor| anchor.point);
    points.filter(|point| is_one(*point)).collect()
}

/// Whether a body is there to have anything about it.
fn is_shown(unit: &UnitView) -> bool {
    unit.hp > 0 && has_body(unit)
}

impl LiveEffect {
    pub(super) fn worn(&self) -> Option<&Worn> {
        match &self.binding {
            EffectBinding::Worn(worn) => Some(worn),
            _ => None,
        }
    }

    /// Whether it is about a body for as long as that is drawn.
    #[must_use]
    pub fn is_worn(&self) -> bool {
        self.worn().is_some()
    }
}

impl Worn {
    /// Its points that are places, as others are numbers.
    pub fn places(&self) -> impl Iterator<Item = CpIndex> {
        let anchors = self.anchors.iter();
        let places = anchors.filter(|anchor| anchor.place != AnchorPlace::World);
        places.map(|anchor| anchor.point)
    }

    /// Moves it on with its body, and tells how it ends once that is gone: with what falls it fades.
    pub fn follow(
        &self,
        points: &mut ControlPoints,
        figures: Figures<'_>,
    ) -> Option<[FxAction; 2]> {
        let Some(unit) = figures.around.frame.unit(self.unit) else {
            return Some(CUT);
        };
        let look = figures
            .around
            .poses
            .cast()
            .worn_by(self.unit)
            .map(|(look, _)| look);
        if look != Some(self.look) || !has_body(unit.observation()) {
            return Some(CUT);
        }
        self.attach(points, &unit, figures, |anchor| anchor.follows);
        (unit.observation().hp <= 0).then_some(FADE)
    }

    fn attach(
        &self,
        points: &mut ControlPoints,
        unit: &UnitSample<'_>,
        figures: Figures<'_>,
        is_moved: fn(&Anchor) -> bool,
    ) {
        for anchor in self.anchors.iter().filter(|anchor| is_moved(anchor)) {
            let point = anchor.point;
            points.set(point, anchor.on(unit, figures.around));
            if anchor.place != AnchorPlace::World {
                points.set_object_scale(point, figures.around.poses.scale(unit));
            }
            if self.covers.contains(&point) {
                figures.cover(point, unit, points);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gemdota2_particles::{Quat, Vec3};

    /// Else what a system scatters over the model at its point would lie on that of the unit.
    #[test]
    fn a_loose_point_does_not_stand_for_the_body() {
        let point = |index| CpIndex::new(index).expect("a point");
        let anchor = |index, place| Anchor {
            point: point(index),
            place,
            follows: false,
            upright: false,
            offset: Vec3::ZERO,
            turn: Quat::IDENTITY,
        };
        let worn = WornSystem {
            system: String::new(),
            anchors: [
                anchor(0, AnchorPlace::Loose),
                anchor(1, AnchorPlace::Origin),
                anchor(2, AnchorPlace::Attachment("hand".to_owned())),
            ]
            .into(),
        };
        assert_eq!(points_of(&worn, |_| true), [1, 2].map(point));
    }
}
