//! The ring that shows how far a unit reaches while its cast waits for an aim.
use super::{
    ControlPoint, ControlPoints, EffectBinding, EffectStage, FxEffectId, FxStart, FxVec3,
    LiveEffect, Quat, root_of, windup::Surroundings,
};
use crate::hydrate::ParticleTree;
use dotaoss_proto::EntityId;
use gemdota2_assets::dota_7029_constants::CAST_RANGE_PARTICLE;
use gemdota2_engine::api::GameTime;
use gemdota2_particles::{CpIndex, Initializer, Operator, ScalarInput, bridge::Update, emit::Mode};
use std::sync::Arc;

/// How many straight pieces a ring on the ground is made of. Stock makes it of 23, which on a wide ring are
/// so long that they run through the edges of the high ground.
const RING_PIECES: u32 = 96;

/// Whose reach is marked, and how far it goes in world units.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CastRange {
    pub unit: EntityId,
    pub range: i32,
}

/// Where the unit of `marks` stands, unless it is out of sight or dead.
fn foot(marks: CastRange, around: Surroundings<'_>) -> Option<FxVec3> {
    let unit = around.frame.unit(marks.unit)?;
    let alive = unit.observation().hp > 0;
    alive.then(|| root_of(&unit, around.terrain).position)
}

/// Have the stock ring of a reach follow the ground under it. Its points are a third of the way there on the
/// first step, and go on only while the unit moves.
pub(crate) fn lay_reach(ring: &mut ParticleTree) {
    let Some(system) = Arc::get_mut(&mut ring.definition) else {
        return;
    };
    // The last point closes the ring where the first one is.
    let points = RING_PIECES + 1;
    system.max_particles = points as usize;
    for stage in &mut system.emitters {
        if let Mode::Burst { count, .. } = &mut stage.function.mode {
            *count = ScalarInput::literal(points as f32);
        }
    }
    for stage in &mut system.initializers {
        if let Initializer::RingWave { even_per_turn, .. } = &mut stage.function {
            *even_per_turn = Some(ScalarInput::literal(RING_PIECES as f32));
        }
    }
    for stage in &mut system.operators {
        if let Update::Particle(operator) = &mut stage.function
            && let Operator::Ground(ground) = &mut **operator
        {
            ground.lerp = 0.0;
            ground.lerp_cp = None;
            ground.tolerance = 0.0;
        }
    }
}

impl EffectStage {
    /// Keep the ring of `wanted` under its unit, and take any other away. That does not wait for
    /// the game time, which stands still in a pause.
    pub(super) fn sync_cast_range(
        &mut self,
        wanted: Option<CastRange>,
        around: Option<Surroundings<'_>>,
        game_micros: i64,
    ) {
        let wanted = wanted.zip(around);
        let wanted = wanted.and_then(|(marks, around)| Some((marks, foot(marks, around)?)));
        let mut shown = false;
        let mut over = Vec::new();
        for effect in &mut self.active {
            let EffectBinding::CastRange(marked) = effect.binding else {
                continue;
            };
            match wanted {
                Some((marks, foot)) if marks == marked => {
                    let points = &mut effect.points;
                    points.set_transform(CpIndex::ORIGIN, foot, Quat::IDENTITY);
                    shown = true;
                }
                _ => over.push(effect.start.id),
            }
        }
        self.retire_effects(&over);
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
            binding: EffectBinding::CastRange(marks),
            last_sync_micros: Some(game_micros),
            rests: false,
            pending_actions: Vec::new(),
        });
    }
}
