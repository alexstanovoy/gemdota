//! What goes on far from the view. A match is full of it, and none of it would be seen, so it rests:
//! it is followed as all the rest is, but nothing of it is worked out until the view comes near.
use super::{
    EffectBinding, LiveEffect,
    acts::MOST_MISSED_MICROS,
    ambient::{MapView, RUNS_WITHIN, STARTS_WITHIN},
    flight::{BODY, LANDING},
};
use gemdota2_engine::api::GameTime;
use gemdota2_particles::{Action as FxAction, CpIndex};

impl LiveEffect {
    /// Has it rest or go on. False for one that was over before anybody came to look.
    pub(super) fn follow_view(&mut self, view: MapView<'_>, micros: i64) -> bool {
        // What has not begun has no place yet.
        if self.last_sync_micros.is_none() {
            return true;
        }
        let reach = if self.rests {
            STARTS_WITHIN
        } else {
            RUNS_WITHIN
        };
        let rests = !self.is_within(view, reach);
        let rested = std::mem::replace(&mut self.rests, rests);
        if !rested {
            return true;
        }
        let since = micros - self.start.at.micros();
        let is_over = self.pending_actions.contains(&FxAction::Release)
            || !self.start.held && since >= MOST_MISSED_MICROS;
        if !is_over && !rests {
            self.go_on(micros);
        }
        !is_over
    }

    fn is_within(&self, view: MapView<'_>, reach: f32) -> bool {
        let is_near = |point: CpIndex| {
            let [x, y, _] = self.points[point].pos.to_array();
            view.is_near([x, y], reach)
        };
        match &self.binding {
            EffectBinding::Act(tie) => tie.places().any(is_near),
            EffectBinding::Projectile { homing, .. } => {
                let is_aimed_near = homing.is_some() && is_near(LANDING);
                is_near(CpIndex::ORIGIN) || is_near(BODY) || is_aimed_near
            }
            EffectBinding::Windup(_) | EffectBinding::Burst => is_near(CpIndex::ORIGIN),
            // These are asked for by who looks, or have a rule of their own.
            EffectBinding::Selection { .. }
            | EffectBinding::SelectionFlash { .. }
            | EffectBinding::Marker { .. }
            | EffectBinding::CastRange(_)
            | EffectBinding::Aim
            | EffectBinding::Ambient { .. } => true,
        }
    }

    /// Goes on as one that is first seen late. What flies has left nothing on the way that was not
    /// followed.
    fn go_on(&mut self, micros: i64) {
        let flies = match &self.binding {
            EffectBinding::Act(tie) => tie.flies(),
            EffectBinding::Projectile { .. } => true,
            _ => false,
        };
        let earliest = micros - if flies { 0 } else { MOST_MISSED_MICROS };
        if self.start.at.micros() < earliest {
            self.start.at = GameTime::from_micros(earliest);
            self.launch = None;
        }
    }
}
