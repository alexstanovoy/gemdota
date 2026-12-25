//! What a cast will cover, drawn on the ground while it waits for its aim.
use super::{
    ControlPoint, ControlPoints, EffectBinding, EffectStage, FxEffectId, FxStart, FxVec3,
    LiveEffect, Run,
};
use dotaoss_proto::Vec2;
use gemdota2_assets::dota_7029_constants::{
    AIM_AREA_PARTICLE, AIM_CONE_CP4, AIM_CONE_LONG_FROM, AIM_CONE_LONG_PARTICLE, AIM_CONE_PARTICLE,
    AIM_LANDING_PARTICLE, AIM_LINE_CP15, AIM_LINE_PARTICLE, AIM_TARGET_PARTICLE, AIM_WALL_PARTICLE,
};
use gemdota2_engine::api::{AimShape, CastAim, GameTime, TerrainGrid};
use gemdota2_particles::CpIndex;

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
        AimShape::Line { end, radii } => {
            let [near, far] = radii.map(|radius| radius as f32);
            let widths = FxVec3::new(0.0, near, far);
            let color = FxVec3::from(AIM_LINE_CP15);
            let points = [(0, start), (1, ground(end)), (2, widths), (15, color)];
            (AIM_LINE_PARTICLE, points.to_vec())
        }
        AimShape::Area { at, radius } | AimShape::Around { at, radius } => {
            let system = match aim.shape {
                AimShape::Around { .. } => AIM_TARGET_PARTICLE,
                _ => AIM_AREA_PARTICLE,
            };
            let radius = FxVec3::new(radius as f32, 0.0, 0.0);
            let reach_tint = if aim.in_range {
                FxVec3::ONE
            } else {
                FxVec3::ZERO
            };
            (system, vec![(2, ground(at)), (3, radius), (6, reach_tint)])
        }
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
    /// Keep the previews of `aims` where the hand has them, and take away any other. That does not
    /// wait for the game time, which stands still in a pause.
    pub(super) fn sync_cast_aims(
        &mut self,
        aims: &[CastAim],
        terrain: &TerrainGrid,
        game_micros: i64,
    ) {
        let mut wanted: Vec<_> = aims.iter().map(|aim| preview(*aim, terrain)).collect();
        let mut over = Vec::new();
        for effect in &mut self.active {
            if !matches!(effect.binding, EffectBinding::Aim) {
                continue;
            }
            let same = |(system, _): &(_, _)| effect.template == Some(*system);
            match wanted.iter().position(same) {
                Some(index) => set_points(&mut effect.points, wanted.remove(index).1),
                None => over.push(effect.start.id),
            }
        }
        self.retire_effects(&over);
        for (system, places) in wanted {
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
        points.complete();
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
            run: Run::default(),
        });
    }
}
