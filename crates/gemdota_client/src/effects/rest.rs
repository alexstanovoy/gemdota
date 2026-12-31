//! What goes on far from the view. A match is full of it, and none of it would be seen, so it rests:
//! it is followed as all the rest is, but nothing of it is worked out until the view comes near.
use super::{
    EffectBinding, EffectStage, LiveEffect,
    acts::MOST_MISSED_MICROS,
    flags::RISES_MICROS,
    flight::{BODY, LANDING, place_unguided, velocity_of},
    missile::Path,
    view::MapView,
};
use gemdota_engine::api::GameTime;
use gemdota_particles::CpIndex;

impl EffectStage {
    /// What evaluates effects is gone, with all that it was told of them. Those that stand still go on
    /// as if they had been out of view.
    pub(crate) fn evaluate_anew(&mut self) {
        for effect in &mut self.active {
            effect.run.rests |= effect.run.is_frozen;
        }
    }
}

impl LiveEffect {
    /// Has it rest or go on. False for one that is over and that nobody looks at: started once more
    /// it would begin again, not go on to fade.
    pub(super) fn follow_view(&mut self, view: MapView<'_>, micros: i64) -> bool {
        // What has not begun has no place yet.
        if self.last_sync_micros.is_none() {
            return true;
        }
        // Of one that is not evaluated there is nothing left to fade.
        if self.run.is_let_go && !self.tree.definition.draws() {
            return false;
        }
        let rests = !self.is_near(view);
        let rested = std::mem::replace(&mut self.run.rests, rests);
        if !rested && !rests {
            return true;
        }
        let since = micros - self.start.at.micros();
        if self.run.is_let_go || !self.start.held && since >= MOST_MISSED_MICROS {
            return false;
        }
        if !rests {
            self.go_on(micros);
        }
        true
    }

    fn is_near(&self, view: MapView<'_>) -> bool {
        let is_near = |place| view.is_near(place, !self.run.rests);
        let is_there = |point: CpIndex| is_near(self.points[point].pos);
        match &self.binding {
            EffectBinding::Act(tie) => tie.places().any(is_there),
            // Where it was let go it has left a trail.
            EffectBinding::Projectile { path, .. } => {
                is_there(CpIndex::ORIGIN)
                    || match path {
                        Path::Homing(_) => is_there(BODY) || is_there(LANDING),
                        Path::Straight { place, .. } => is_near(*place),
                    }
            }
            EffectBinding::Windup(_)
            | EffectBinding::Burst
            | EffectBinding::GroundFlash
            | EffectBinding::Flag(_) => is_there(CpIndex::ORIGIN),
            EffectBinding::Worn(worn) => worn.places().any(is_there),
            // These are asked for by who looks, or have a rule of their own.
            EffectBinding::Selection { .. }
            | EffectBinding::SelectionFlash { .. }
            | EffectBinding::Marker { .. }
            | EffectBinding::WorldProp { .. }
            | EffectBinding::CastRange(_)
            | EffectBinding::Aim
            | EffectBinding::Ambient { .. } => true,
        }
    }

    /// Goes on as one that is first seen late. What flies has left nothing on the way that was not
    /// followed, and one that its system moves by itself sets out from where it is by now.
    fn go_on(&mut self, micros: i64) {
        let flies = match &self.binding {
            EffectBinding::Act(tie) => tie.flies(),
            EffectBinding::Projectile { .. } => true,
            _ => false,
        };
        let most_missed = if flies {
            0
        } else if self.is_flag() {
            // It stands as it did.
            RISES_MICROS
        } else {
            MOST_MISSED_MICROS
        };
        // What evaluates it has forgotten it meanwhile, and that it stands still.
        if std::mem::take(&mut self.run.is_frozen) {
            self.run.freeze(micros);
        }
        let earliest = micros - most_missed;
        if self.start.at.micros() >= earliest {
            return;
        }
        self.start.at = GameTime::from_micros(earliest);
        self.launch = None;
        if let EffectBinding::Projectile {
            path: Path::Straight { place, .. },
            ..
        } = &self.binding
        {
            let velocity = velocity_of(&self.points);
            place_unguided(*place, velocity, &mut self.points);
        }
    }
}
