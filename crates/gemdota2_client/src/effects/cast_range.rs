//! The ring that shows how far a unit reaches while its cast waits for an aim.
use super::{
    ControlPoint, ControlPoints, EffectBinding, EffectStage, FxAction, FxEffectId, FxStart, FxVec3,
    LiveEffect, Quat, root_of, windup::Surroundings,
};
use dotaoss_proto::EntityId;
use gemdota2_assets::dota_7029_constants::CAST_RANGE_PARTICLE;
use gemdota2_engine::api::GameTime;
use gemdota2_particles::CpIndex;

/// Whose reach is marked, and how far it goes in world units.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CastRange {
    pub unit: EntityId,
    pub range: i32,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Ring {
    marks: CastRange,
    leaves: bool,
}

/// Where the unit of `marks` stands, unless it is out of sight or dead.
fn foot(marks: CastRange, around: Surroundings<'_>) -> Option<FxVec3> {
    let unit = around.frame.unit(marks.unit)?;
    let alive = unit.observation().hp > 0;
    alive.then(|| root_of(&unit, around.terrain).position)
}

impl EffectStage {
    /// Keep the ring of `wanted` under its unit, and end any other.
    pub(super) fn sync_cast_range(
        &mut self,
        wanted: Option<CastRange>,
        around: Option<Surroundings<'_>>,
        game_micros: i64,
    ) {
        let wanted = wanted.zip(around);
        let wanted = wanted.and_then(|(marks, around)| Some((marks, foot(marks, around)?)));
        let mut shown = false;
        for effect in &mut self.active {
            let EffectBinding::CastRange(ring) = &mut effect.binding else {
                continue;
            };
            if ring.leaves {
                continue;
            }
            match wanted {
                Some((marks, foot)) if marks == ring.marks => {
                    let points = &mut effect.points;
                    points.set_transform(CpIndex::ORIGIN, foot, Quat::IDENTITY);
                    shown = true;
                }
                _ => {
                    ring.leaves = true;
                    let end = [FxAction::EndCap, FxAction::Release];
                    effect.pending_actions.extend(end);
                }
            }
        }
        if let Some((marks, foot)) = wanted
            && !shown
        {
            self.start_cast_range(marks, foot, game_micros);
        }
    }

    fn start_cast_range(&mut self, marks: CastRange, foot: FxVec3, game_micros: i64) {
        let Some(tree) = self.selection_defs.get(CAST_RANGE_PARTICLE).cloned() else {
            return;
        };
        self.next_selection_id = self.next_selection_id.saturating_add(1);
        let Some(id) = FxEffectId::new((1 << 61) | self.next_selection_id) else {
            return;
        };
        let mut points = ControlPoints::default();
        points.set_transform(CpIndex::ORIGIN, foot, Quat::IDENTITY);
        if let Some(look) = CpIndex::new(1) {
            let opacity = 1.0;
            let radius_and_opacity = ControlPoint {
                pos: FxVec3::new(marks.range as f32, opacity, 0.0),
                ..ControlPoint::default()
            };
            points.set(look, radius_and_opacity);
        }
        let ring = Ring {
            marks,
            leaves: false,
        };
        self.push_live_effect(LiveEffect {
            ability: None,
            template: Some(CAST_RANGE_PARTICLE),
            start: FxStart {
                at: GameTime::from_micros(game_micros),
                id,
                variation: u64::from(marks.unit.index()),
                held: true,
            },
            tree,
            launch: None,
            points,
            binding: EffectBinding::CastRange(ring),
            last_sync_micros: Some(game_micros),
            pending_actions: Vec::new(),
        });
    }
}
