//! An attribute of a particle, whichever of them that is.

use crate::{
    cp::CpMask,
    math::{lerp, lerp_vec, particle_random},
    ops::{OperatorContext, ParticleStep, ScalarField, VectorField},
    pool::ParticlePool,
    render::Pick,
    scalar::ScalarInput,
};

/// An attribute that a particle may take over from another, or from another of its own.
#[derive(serde::Serialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum Attribute {
    Scalar(ScalarField),
    Vector(VectorField),
}

impl Attribute {
    /// Whether a value of `self` can be written to `other`.
    pub(crate) fn fits(self, other: Self) -> bool {
        matches!(
            (self, other),
            (Self::Scalar(_), Self::Scalar(_)) | (Self::Vector(_), Self::Vector(_))
        )
    }

    pub(crate) fn is(self, pick: Pick) -> bool {
        matches!((self, pick), (Self::Scalar(held), Pick::Scalar(wanted)) if held == wanted)
    }

    /// Gives the second of `fields` of the particle at `index` what is a share of the way from the
    /// first to this one of the particle at `source`.
    pub(crate) fn blend(
        self,
        pool: &mut ParticlePool,
        [source, index]: [usize; 2],
        fields: [Self; 2],
        share: f32,
    ) {
        match (self, fields) {
            (Self::Scalar(from), [Self::Scalar(start), Self::Scalar(into)]) => {
                let target = pool.attributes(source).get(from);
                let value = lerp([pool.attributes(index).get(start), target], share);
                ParticleStep::new(pool, index).set_scalar(into, value);
            }
            (Self::Vector(from), [Self::Vector(start), Self::Vector(into)]) => {
                let target = ParticleStep::new(pool, source).vector(from);
                let mut particle = ParticleStep::new(pool, index);
                let value = lerp_vec(particle.vector(start), target, share);
                particle.set_vector(into, value);
            }
            _ => unreachable!("the bridge pairs attributes of one kind"),
        }
    }
}

/// Gives one attribute what is a share of the way from a second to a third
/// (`C_OP_LerpToOtherAttribute`).
#[derive(serde::Serialize, Clone, Debug)]
pub struct Blend {
    pub start: Attribute,
    pub from: Attribute,
    pub into: Attribute,
    pub share: ScalarInput,
}

impl Blend {
    pub(crate) fn reads(&self) -> CpMask {
        self.share.reads()
    }

    pub(crate) fn share(
        &self,
        particle: &ParticleStep<'_>,
        context: &OperatorContext<'_>,
        ordinal: usize,
    ) -> f32 {
        let key = particle.pool.draw_key[particle.index];
        let mut random = particle_random(context.seed, key, ordinal);
        let share = self
            .share
            .eval(&particle.scalar_context(context), &mut random);
        (share * context.strength).clamp(0.0, 1.0)
    }

    pub(crate) fn apply(
        &self,
        particle: &mut ParticleStep<'_>,
        context: &OperatorContext<'_>,
        ordinal: usize,
    ) {
        let share = self.share(particle, context, ordinal);
        let (index, fields) = (particle.index, [self.start, self.into]);
        self.from.blend(particle.pool, [index; 2], fields, share);
    }
}
