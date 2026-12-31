//! What a function does to its particles once, at a moment of their system or of their own lives.

use crate::{
    math::{fraction, lerp},
    ops::{OperatorContext, ParticleStep, ScalarField},
};

/// When the moment is.
#[derive(serde::Serialize, Clone, Copy, Debug, PartialEq)]
pub enum Moment {
    /// Once the system is older than this, or once a function of the end cap alone first runs, if
    /// it is older by then.
    SystemAge { after: f32, in_end_cap: bool },
    /// Once a particle has lived for more than this share of its life.
    ShareOfLife(f32),
    /// Once the end cap begins.
    EndCap,
}

impl Moment {
    /// Whether it has come within the step that just passed.
    pub(crate) fn has_come(
        self,
        particle: &ParticleStep<'_>,
        context: &OperatorContext<'_>,
    ) -> bool {
        let index = particle.index;
        match self {
            Self::SystemAge { after, in_end_cap } => {
                let is_first = context.system_age - context.step <= after;
                let begins = in_end_cap && context.begins_end_cap();
                context.system_age > after && (is_first || begins)
            }
            Self::ShareOfLife(share) => {
                let (age, life) = (particle.pool.age[index], particle.pool.lifetime[index]);
                let step = particle.pool.step_time[index];
                life > 0.0 && age / life > share && (age - step) / life <= share
            }
            Self::EndCap => context.begins_end_cap(),
        }
    }
}

/// An attribute mapped onto another once (`C_OP_RemapScalarOnceTimed`).
#[derive(serde::Serialize, Clone, Copy, Debug)]
pub struct Switch {
    pub at: Moment,
    pub from: ScalarField,
    pub into: ScalarField,
    pub input: [f32; 2],
    pub output: [f32; 2],
}

impl Switch {
    pub(crate) fn value(&self, particle: &ParticleStep<'_>) -> f32 {
        let held = particle.pool.attributes(particle.index).get(self.from);
        lerp(self.output, fraction(held, self.input))
    }

    pub(crate) fn apply(&self, particle: &mut ParticleStep<'_>, context: &OperatorContext<'_>) {
        if !self.at.has_come(particle, context) {
            return;
        }
        let held = particle.pool.attributes(particle.index).get(self.into);
        let value = lerp(
            [held, self.value(particle)],
            context.strength.clamp(0.0, 1.0),
        );
        particle.set_scalar(self.into, value);
    }
}
