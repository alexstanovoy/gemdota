//! What particles take from one another, by their places among all of their system.

use glam::Vec3;

use crate::{
    attribute::Attribute,
    cp::CpMask,
    math::{fraction, lerp, lerp_vec, particle_random},
    ops::{OperatorContext, ParticleStep, ScalarField, VectorField},
    pool::ParticlePool,
    scalar::{ScalarContext, ScalarInput, SetMethod},
};

#[derive(serde::Serialize, Clone, Debug)]
pub enum Neighbor {
    /// The attribute of the particle so many places on, or of the last there is that way
    /// (`C_OP_ReadFromNeighboringParticle`). The game does not let it know how strong it is.
    Read {
        from: Attribute,
        into: Attribute,
        increment: i32,
        /// It is left alone while the other is farther away, unless this is 0.
        reach: ScalarInput,
        share: ScalarInput,
    },
    /// The way from each particle to the next (`C_OP_PointVectorAtNextParticle`). It does not know
    /// how strong it is either.
    AimAtNext {
        field: VectorField,
        share: ScalarInput,
    },
    /// The place of a particle mapped onto an attribute (`C_OP_RemapParticleCountToScalar`).
    Numbered {
        field: ScalarField,
        input: [ScalarInput; 2],
        output: [ScalarInput; 2],
        /// Leaves those whose places are not within the input as they are.
        is_within: bool,
        method: SetMethod,
    },
    /// Lets no more than so many live (`C_OP_DecayMaintainCount`).
    Keep(Keep),
}

#[derive(serde::Serialize, Clone, Debug)]
pub struct Keep {
    pub count: i32,
    pub scale: ScalarInput,
    /// Seconds that one that is too many still lives, and never less than none.
    pub delay: f32,
    /// Those that have lived for as long as they should go too.
    pub ends_lives: bool,
    pub newest_first: bool,
}

impl Neighbor {
    pub(crate) fn reads(&self) -> CpMask {
        match self {
            Self::Read { reach, share, .. } => reach.reads().union(share.reads()),
            Self::AimAtNext { share, .. } => share.reads(),
            Self::Numbered { input, output, .. } => input
                .iter()
                .chain(output)
                .fold(CpMask::EMPTY, |mask, input| mask.union(input.reads())),
            Self::Keep(keep) => keep.scale.reads(),
        }
    }

    pub(crate) fn kills(&self) -> bool {
        matches!(self, Self::Keep(_))
    }

    /// The attribute it writes.
    pub(crate) fn writes(&self) -> Attribute {
        match self {
            Self::Read { into, .. } => *into,
            Self::AimAtNext { field, .. } => Attribute::Vector(*field),
            Self::Numbered { field, .. } => Attribute::Scalar(*field),
            Self::Keep(_) => Attribute::Scalar(ScalarField::Lifetime),
        }
    }

    pub(crate) fn apply(
        &self,
        pool: &mut ParticlePool,
        context: &OperatorContext<'_>,
        ordinal: usize,
    ) {
        match self {
            Self::Read {
                from,
                into,
                increment,
                reach,
                share,
            } => {
                let last = pool.len() as i64 - 1;
                for index in 0..pool.len() {
                    let source = (index as i64 + i64::from(*increment)).clamp(0, last) as usize;
                    let [reach, share] = values([reach, share], pool, index, context, ordinal);
                    if reach > 0.0 && pool.pos[index].distance(pool.pos[source]) > reach {
                        continue;
                    }
                    from.blend(pool, [source, index], [*into; 2], share.clamp(0.0, 1.0));
                }
            }
            Self::AimAtNext { field, share } => aim(*field, share, pool, context, ordinal),
            Self::Numbered { field, method, .. } => {
                for (index, value) in self.numbers(pool.len(), context) {
                    let mut particle = ParticleStep::new(pool, index);
                    let next = method.apply(
                        particle.pool.attributes(index).get(*field),
                        particle.birth_value(*field),
                        value,
                        context.strength,
                        particle.pool.step_time[index],
                    );
                    particle.set_scalar(*field, next);
                }
            }
            Self::Keep(keep) => keep.apply(pool, context),
        }
    }

    /// The places that get a number of [`Self::Numbered`], and the number of each.
    pub(crate) fn numbers(&self, count: usize, context: &OperatorContext<'_>) -> Vec<(usize, f32)> {
        let Self::Numbered {
            input,
            output,
            is_within,
            ..
        } = self
        else {
            return Vec::new();
        };
        let at = of_system(context);
        let mut random = particle_random(context.seed, 0, 0);
        let mut eval = |input: &ScalarInput| input.eval(&at, &mut random);
        // A place below none counts from the last.
        let [first, last] = input.each_ref().map(|input| match eval(input).trunc() {
            place if place < 0.0 => count as f32 + place,
            place => place,
        });
        let output = output.each_ref().map(&mut eval);
        let places =
            (0..count).filter(|&place| !is_within || (first..last).contains(&(place as f32)));
        let number = |place: usize| lerp(output, fraction(place as f32, [first, last]));
        places.map(|place| (place, number(place))).collect()
    }
}

fn of_system<'a>(context: &'a OperatorContext<'a>) -> ScalarContext<'a> {
    let ended = context.end_cap_age.unwrap_or_default();
    ScalarContext::of_system(context.points, context.system_age, ended)
}

fn values<const COUNT: usize>(
    inputs: [&ScalarInput; COUNT],
    pool: &ParticlePool,
    index: usize,
    context: &OperatorContext<'_>,
    ordinal: usize,
) -> [f32; COUNT] {
    let at = pool.scalar_context(index, context);
    let mut random = particle_random(context.seed, pool.draw_key[index], ordinal);
    inputs.map(|input| input.eval(&at, &mut random))
}

/// The last one points the way of the one before it. One alone has nowhere to point.
fn aim(
    field: VectorField,
    share: &ScalarInput,
    pool: &mut ParticlePool,
    context: &OperatorContext<'_>,
    ordinal: usize,
) {
    let Some(last) = pool.len().checked_sub(1).filter(|last| *last > 0) else {
        return;
    };
    for index in 0..last {
        let [share] = values([share], pool, index, context, ordinal);
        let way = (pool.pos[index + 1] - pool.pos[index]).normalize_or_zero();
        let mut particle = ParticleStep::new(pool, index);
        let value = lerp_vec(particle.vector(field), way, share.clamp(0.0, 1.0));
        particle.set_vector(field, value);
    }
    let before: Vec3 = ParticleStep::new(pool, last - 1).vector(field);
    ParticleStep::new(pool, last).set_vector(field, before);
}

impl Keep {
    /// The game keeps when one that is too many has to go as a lifetime below none, and so does
    /// this: nothing that goes by the share of a life moves on in it from then on.
    fn apply(&self, pool: &mut ParticlePool, context: &OperatorContext<'_>) {
        let scale = self
            .scale
            .eval(&of_system(context), &mut particle_random(0, 0, 0));
        let most = (self.count as f32 * scale) as i64;
        let going = pool.lifetime.iter().filter(|life| **life < 0.0).count() as i64;
        let mut surplus = pool.len() as i64 - most.min(pool.capacity() as i64) - going;
        for place in 0..pool.len() {
            let index = if self.newest_first {
                pool.len() - 1 - place
            } else {
                place
            };
            let (age, life) = (pool.age[index], pool.lifetime[index]);
            let is_going = life < 0.0;
            if (is_going || self.ends_lives) && age > life.abs() {
                pool.dead[index] = true;
                surplus -= i64::from(!is_going);
            } else if surplus > 0 && !is_going {
                surplus -= 1;
                if self.delay > 0.0 {
                    pool.lifetime[index] = -(age + self.delay);
                } else {
                    pool.dead[index] = true;
                }
            }
        }
    }
}
