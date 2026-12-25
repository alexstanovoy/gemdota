//! Effects the windup of an attack starts, attached to the unit that winds up.

use super::{
    ControlPoint, ControlPoints, EffectBinding, EffectStage, FxAction, FxEffectId, FxStart, FxVec3,
    LiveEffect, Quat, Run,
    acts::{CUT, FADE},
};
use crate::{
    cast::{ActorPoses, AttachmentPose, SwingState, WindupCue, WindupPlacement, root_of},
    hydrate::{Anchor, AnchorPlace, AttachedEffect},
};
use dotaoss_proto::EntityId;
use gemdota2_engine::api::{TerrainGrid, UnitSample, WorldFrame};
use std::sync::Arc;

/// What holds a windup's effect to its unit and its swing.
#[derive(Clone, Debug)]
pub(super) struct Windup {
    unit: EntityId,
    /// The tick its swing began on.
    swing: i64,
    anchors: Arc<[Anchor]>,
    life: Life,
}

/// How far an effect is through its swing, and how it ends.
#[derive(Clone, Copy, Debug)]
struct Life {
    stage: Stage,
    /// It ends when the swing's animation does, `at_once` without fading out.
    ends_with_sequence: bool,
    at_once: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Stage {
    /// The swing still winds up.
    Held,
    /// It has let go. The effect runs out by itself.
    Released,
    Ended,
}

/// What a frame's windup effects read.
#[derive(Clone, Copy)]
pub(super) struct Surroundings<'a> {
    pub frame: &'a WorldFrame<'a>,
    pub terrain: &'a TerrainGrid,
    pub poses: &'a ActorPoses<'a>,
}

impl EffectStage {
    /// Start what the windups on screen have cued.
    pub(super) fn start_windups(&mut self, cues: &[WindupCue], around: Surroundings<'_>) {
        for cue in cues {
            let Some(effect) = self.attached.get(&cue.effect.system) else {
                continue;
            };
            let Some(id) = effect_id(cue).filter(|id| !self.runs(*id)) else {
                continue;
            };
            let windup = Windup::new(cue, effect);
            let tree = effect.tree.clone();
            let mut points = ControlPoints::default();
            windup.attach(&mut points, around);
            // Its configuration names every point it is given.
            points.complete();
            let unit = around.frame.unit(cue.unit);
            let template = unit.and_then(|unit| unit.observation().template?.key());
            self.push_live_effect(LiveEffect {
                ability: None,
                template,
                start: FxStart {
                    at: cue.at,
                    id,
                    variation: (u64::from(cue.unit.generation()) << 32)
                        | u64::from(cue.unit.index()),
                    held: true,
                },
                tree,
                launch: None,
                points,
                binding: EffectBinding::Windup(windup),
                last_sync_micros: None,
                run: Run::default(),
            });
        }
    }
}

/// A windup's effect has the same id, and so the same random numbers, whenever it comes into view.
fn effect_id(cue: &WindupCue) -> Option<FxEffectId> {
    let low_bits = |value: u64, count: u32| value & ((1 << count) - 1);
    let unit = low_bits(cue.unit.index().into(), 24);
    let swing = low_bits(cue.swing.cast_unsigned(), 30);
    FxEffectId::new((1 << 60) | (unit << 36) | (swing << 6) | low_bits(cue.ordinal, 6))
}

impl Windup {
    pub fn new(cue: &WindupCue, effect: &AttachedEffect) -> Self {
        let anchors = match &cue.effect.placement {
            WindupPlacement::Config(name) => effect.configs.get(name).cloned(),
            WindupPlacement::Anchors(anchors) => Some(Arc::clone(anchors)),
        };
        Self {
            unit: cue.unit,
            swing: cue.swing,
            anchors: anchors.unwrap_or_else(|| Arc::from([Anchor::ORIGIN])),
            life: Life {
                stage: Stage::Held,
                ends_with_sequence: cue.effect.ends_with_sequence,
                at_once: cue.effect.at_once,
            },
        }
    }

    /// Put every control point in its place at the start.
    pub fn attach(&self, points: &mut ControlPoints, around: Surroundings<'_>) {
        if let Some(unit) = around.frame.unit(self.unit) {
            for anchor in &*self.anchors {
                points.set(anchor.point, anchor.on(&unit, around));
            }
        }
    }

    /// Move the control points that follow the unit, and end the effect with what it belongs to.
    /// The death of its unit cuts the swing short. A unit out of sight takes the effect along.
    pub fn follow(
        &mut self,
        points: &mut ControlPoints,
        around: Surroundings<'_>,
    ) -> &'static [FxAction] {
        if self.life.stage == Stage::Ended {
            return &[];
        }
        let Some(unit) = around.frame.unit(self.unit) else {
            self.life.stage = Stage::Ended;
            return &CUT;
        };
        for anchor in self.anchors.iter().filter(|anchor| anchor.follows) {
            points.set(anchor.point, anchor.on(&unit, around));
        }
        let swing = around.poses.cast().swing(self.unit);
        let alive = unit.observation().hp > 0;
        let own = swing.filter(|SwingState { began, .. }| *began == self.swing && alive);
        self.life.advance(own.map(|state| state.released))
    }
}

impl Life {
    /// `released` tells whether the swing has let go. None when there is no such swing any more.
    fn advance(&mut self, released: Option<bool>) -> &'static [FxAction] {
        match (self.stage, released) {
            (Stage::Held, Some(true)) => {
                self.stage = Stage::Released;
                &[FxAction::Release]
            }
            (Stage::Held, None) => self.stop(),
            (Stage::Released, None) if self.ends_with_sequence => self.stop(),
            _ => &[],
        }
    }

    fn stop(&mut self) -> &'static [FxAction] {
        self.stage = Stage::Ended;
        if self.at_once { &CUT } else { &FADE }
    }
}

impl Anchor {
    pub(super) fn on(&self, unit: &UnitSample<'_>, around: Surroundings<'_>) -> ControlPoint {
        let terrain = around.terrain;
        let place = match &self.place {
            AnchorPlace::World => AttachmentPose {
                position: FxVec3::ZERO,
                rotation: Quat::IDENTITY,
            },
            AnchorPlace::Origin | AnchorPlace::Loose => root_of(unit, terrain),
            AnchorPlace::Attachment(name) => around
                .poses
                .attachment(unit, terrain, name)
                .unwrap_or_else(|| root_of(unit, terrain)),
            AnchorPlace::Bone(name) => around
                .poses
                .bone(unit, terrain, name)
                .unwrap_or_else(|| root_of(unit, terrain)),
        };
        let rotation = if self.upright {
            Quat::IDENTITY
        } else {
            place.rotation
        };
        ControlPoint {
            pos: place.position + rotation * self.offset,
            orientation: rotation * self.turn,
            ..ControlPoint::default()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn held(ends_with_sequence: bool, at_once: bool) -> Life {
        Life {
            stage: Stage::Held,
            ends_with_sequence,
            at_once,
        }
    }

    /// What `life` asks for as its swing goes through `states`.
    fn asked(mut life: Life, states: &[Option<bool>]) -> Vec<&'static [FxAction]> {
        states.iter().map(|&state| life.advance(state)).collect()
    }

    #[test]
    fn an_effect_runs_out_by_itself_once_its_swing_has_let_go() {
        let swing = [Some(false), Some(true), Some(true), None];
        let release: &[FxAction] = &[FxAction::Release];
        assert_eq!(asked(held(false, false), &swing), [&[], release, &[], &[]]);
    }

    #[test]
    fn a_windup_called_off_stops_its_effect_once() {
        assert_eq!(
            asked(held(false, false), &[Some(false), None, None]),
            [&[][..], &FADE, &[]]
        );
    }

    #[test]
    fn an_effect_of_the_whole_animation_ends_with_it() {
        let release: &[FxAction] = &[FxAction::Release];
        assert_eq!(
            asked(held(true, false), &[Some(true), None, None]),
            [release, &FADE, &[]]
        );
    }

    #[test]
    fn an_effect_told_to_stop_at_once_leaves_nothing_to_fade() {
        assert_eq!(asked(held(false, true), &[None]), [&CUT]);
        assert_eq!(asked(held(true, true), &[Some(true), None])[1], &CUT);
    }
}
