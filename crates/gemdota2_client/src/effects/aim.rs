//! What a cast that is aimed by a drag will cover, drawn on the ground while the drag goes on.
use super::{
    ControlPoint, ControlPoints, EffectBinding, EffectStage, FxEffectId, FxStart, FxVec3,
    LiveEffect,
};
use crate::hydrate::ParticleTree;
use dotaoss_proto::Vec2;
use gemdota2_assets::dota_7029_constants::{
    AIM_CONE_CP4, AIM_CONE_LONG_FROM, AIM_CONE_LONG_PARTICLE, AIM_CONE_PARTICLE,
    AIM_LANDING_PARTICLE, AIM_WALL_PARTICLE,
};
use gemdota2_engine::api::{AimShape, CastAim, GameTime, TerrainGrid};
use gemdota2_particles::{
    CpIndex, Operator, ScalarField,
    bridge::{SystemDefinition, Update},
};
use std::sync::Arc;

/// The systems that lie on the ground and are turned toward one end of the drag.
const TURNED: [&str; 3] = [AIM_CONE_PARTICLE, AIM_CONE_LONG_PARTICLE, AIM_WALL_PARTICLE];

/// Have the top of each picture of the preview `system` face the end that it is turned toward, as
/// build 7029 draws it. Here a card without a roll has its top a quarter turn on from there.
pub(crate) fn face_the_ends(system: &str, tree: &mut ParticleTree) {
    if !TURNED.contains(&system) {
        return;
    }
    let mut open: Vec<_> = Arc::get_mut(&mut tree.definition).into_iter().collect();
    while let Some(SystemDefinition {
        operators,
        children,
        ..
    }) = open.pop()
    {
        for stage in operators {
            if let Update::Particle(operator) = &mut stage.function
                && let Operator::Orient2dRelToCp { field, offset, .. } = &mut **operator
                && *field == ScalarField::Rotation
            {
                *offset -= std::f32::consts::FRAC_PI_2;
            }
        }
        let children = children.iter_mut();
        open.extend(children.filter_map(|child| Arc::get_mut(&mut child.definition)));
    }
}

/// The stock system that shows an aim, with its control points by number.
fn preview(aim: CastAim, terrain: &TerrainGrid) -> (&'static str, Vec<(u8, FxVec3)>) {
    let ground = |at: Vec2| {
        let raws = [at.x, at.y, terrain.height_at(at)];
        FxVec3::from(raws.map(|side| side.raw as f32 / 65536.0))
    };
    let look = |radii: [i32; 2]| {
        let [near, far] = radii.map(|radius| radius as f32);
        let [red, green, blue] = AIM_CONE_CP4;
        [
            (3, FxVec3::new(near, far, 0.0)),
            (4, FxVec3::new(red, green, blue)),
            (6, FxVec3::new(1.0, 1.0, 1.0)),
        ]
    };
    let start = ground(aim.start);
    match aim.shape {
        AimShape::Cone { end, length, radii } => {
            let is_long = length >= AIM_CONE_LONG_FROM;
            let system = if is_long {
                AIM_CONE_LONG_PARTICLE
            } else {
                AIM_CONE_PARTICLE
            };
            let ends = [(1, start), (2, ground(end))];
            (system, ends.into_iter().chain(look(radii)).collect())
        }
        AimShape::Wall { ends, radii } => {
            let [left, right] = ends.map(ground);
            let ends = [(1, start), (7, left), (8, right)];
            let points = ends.into_iter().chain(look(radii));
            (AIM_WALL_PARTICLE, points.collect())
        }
        AimShape::Landing { at, radius } => {
            let radius = FxVec3::new(radius as f32, 0.0, 0.0);
            let points = [
                (0, ground(aim.caster)),
                (1, start),
                (2, ground(at)),
                (3, radius),
            ];
            (AIM_LANDING_PARTICLE, points.to_vec())
        }
    }
}

fn set_points(points: &mut ControlPoints, places: Vec<(u8, FxVec3)>) {
    for (number, pos) in places {
        if let Some(index) = CpIndex::new(usize::from(number)) {
            let point = ControlPoint {
                pos,
                ..ControlPoint::default()
            };
            points.set(index, point);
        }
    }
}

impl EffectStage {
    /// Keep the preview of `aim` where the drag has it, and take away any other. That does not
    /// wait for the game time, which stands still in a pause.
    pub(super) fn sync_cast_aim(
        &mut self,
        aim: Option<CastAim>,
        terrain: &TerrainGrid,
        game_micros: i64,
    ) {
        let mut wanted = aim.map(|aim| preview(aim, terrain));
        let mut over = Vec::new();
        for effect in &mut self.active {
            if !matches!(effect.binding, EffectBinding::Aim) {
                continue;
            }
            match wanted.take_if(|(system, _)| effect.template == Some(*system)) {
                Some((_, places)) => set_points(&mut effect.points, places),
                None => over.push(effect.start.id),
            }
        }
        self.retire_effects(&over);
        if let Some((system, places)) = wanted {
            self.start_cast_aim(system, places, game_micros);
        }
    }

    fn start_cast_aim(
        &mut self,
        system: &'static str,
        places: Vec<(u8, FxVec3)>,
        game_micros: i64,
    ) {
        let Some(tree) = self.selection_defs.get(system).cloned() else {
            return;
        };
        self.next_selection_id = self.next_selection_id.saturating_add(1);
        let Some(id) = FxEffectId::new((1 << 61) | self.next_selection_id) else {
            return;
        };
        let mut points = ControlPoints::default();
        set_points(&mut points, places);
        self.push_live_effect(LiveEffect {
            ability: None,
            template: Some(system),
            start: FxStart {
                at: GameTime::from_micros(game_micros),
                id,
                variation: 0,
                held: true,
            },
            tree,
            launch: None,
            points,
            binding: EffectBinding::Aim,
            last_sync_micros: Some(game_micros),
            rests: false,
            pending_actions: Vec::new(),
        });
    }
}
