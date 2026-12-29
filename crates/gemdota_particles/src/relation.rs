//! Functions of how a particle stands to a control point, or of what the point itself does.

use glam::Vec3;

use crate::{
    cp::{ControlPoints, CpIndex, CpMask},
    math::{SplitMix64, fraction, lerp_vec, normalize},
    ops::{DRAWN_FRAMES, OperatorContext, ParticleStep, ScalarField, VectorField},
    pool::{Particle, ParticlePool},
    scalar::{ScalarContext, ScalarInput, SetMethod},
};

/// How far each particle turns to the way all of them go, and how far it takes on their mean speed
/// (`C_OP_VelocityMatchingForce`).
#[derive(serde::Serialize, Clone, Copy, Debug)]
pub struct Flock {
    pub direction: f32,
    pub speed: f32,
}

impl Flock {
    /// The game goes by how all of them went on the step before, which this does not remember.
    pub(crate) fn apply(self, pool: &mut ParticlePool) {
        let step = |pool: &ParticlePool, index: usize| {
            let travel = pool.pos[index] - pool.prev_pos[index];
            (pool.step_time[index] > 0.0).then(|| travel / pool.step_time[index])
        };
        let steps: Vec<_> = (0..pool.len()).map(|index| step(pool, index)).collect();
        let moving = || steps.iter().flatten();
        let way = moving().sum::<Vec3>().normalize_or_zero();
        if way == Vec3::ZERO {
            return;
        }
        let pace =
            moving().map(|velocity| velocity.length()).sum::<f32>() / moving().count() as f32;
        for (index, velocity) in steps.iter().enumerate() {
            let Some(velocity) = velocity else {
                continue;
            };
            let own = velocity.normalize_or_zero();
            let speed = velocity.length();
            let speed = speed + (pace - speed) * self.speed;
            let velocity = own.lerp(way, self.direction).normalize_or_zero() * speed;
            pool.vel[index] = velocity;
            pool.pos[index] = pool.prev_pos[index] + velocity * pool.step_time[index];
        }
    }
}

/// What an operator does with it each step.
#[derive(serde::Serialize, Clone, Copy, Debug)]
pub enum Relation {
    /// How far a particle is on its way from one point to another, mapped onto a vector
    /// (`C_OP_PercentageBetweenCPsVector`).
    Between {
        field: VectorField,
        start: CpIndex,
        end: CpIndex,
        input: [f32; 2],
        output: [Vec3; 2],
        /// By the distance from the start rather than along the line.
        radial: bool,
        /// Leaves a particle outside the input's range as it is.
        active: bool,
        method: SetMethod,
    },
    /// The way a point moved in the step (`C_OP_RemapCPVelocityToVector`).
    Travel {
        cp: CpIndex,
        field: VectorField,
        scale: f32,
        unit: bool,
    },
    /// Where the particle is tied to a point, held in the vector `input`
    /// (`C_OP_MovementRigidAttachToCP`).
    Attached {
        cp: CpIndex,
        input: VectorField,
        output: VectorField,
        local: bool,
    },
    /// Kills what is more than `offset` behind the plane through a point (`C_OP_PlaneCull`).
    Behind {
        cp: CpIndex,
        normal: Vec3,
        offset: f32,
        local: bool,
    },
    /// Moves with the velocity a point holds (`C_OP_RemapTransformToVelocity`).
    Carried { cp: CpIndex },
    /// Is slowed down near a plane through a point, by `drag` on it and by nothing `reach` away
    /// (`C_OP_DragRelativeToPlane`).
    Dragged {
        cp: CpIndex,
        normal: Vec3,
        drag: f32,
        reach: f32,
        /// On everything behind the plane as on it, rather than alike on both of its sides.
        one_sided: bool,
    },
}

impl Relation {
    pub(crate) fn reads(self) -> CpMask {
        match self {
            Self::Between { start, end, .. } => CpMask::of(start).with(end),
            Self::Travel { cp, .. }
            | Self::Attached { cp, .. }
            | Self::Behind { cp, .. }
            | Self::Carried { cp }
            | Self::Dragged { cp, .. } => CpMask::of(cp),
        }
    }

    pub(crate) fn apply(self, particle: &mut ParticleStep<'_>, context: &OperatorContext<'_>) {
        let (index, points) = (particle.index, context.points);
        match self {
            Self::Between { .. } => self.map_between(particle, context),
            Self::Travel {
                cp,
                field,
                scale,
                unit,
            } => {
                let travel = points.displacement(cp);
                let way = if unit {
                    travel.normalize_or_zero()
                } else if context.step > 0.0 {
                    travel / context.step
                } else {
                    Vec3::ZERO
                };
                particle.set_vector(field, way * scale);
            }
            Self::Attached {
                cp,
                input,
                output,
                local,
            } => {
                let held = particle.vector(input);
                let place = if local {
                    points[cp].transform_point(held)
                } else {
                    points[cp].pos + held
                };
                particle.set_vector(output, place);
            }
            Self::Behind {
                cp,
                normal,
                offset,
                local,
            } => {
                let normal = if local {
                    points[cp].transform_direction(normal)
                } else {
                    normal
                };
                let ahead = (particle.pool.pos[index] - points[cp].pos).dot(normal);
                particle.pool.dead[index] |= ahead < -offset;
            }
            Self::Carried { cp } => particle.pool.vel[index] = points[cp].pos,
            Self::Dragged {
                cp,
                normal,
                drag,
                reach,
                one_sided,
            } => {
                let pool = &mut particle.pool;
                // The game takes the plane's height for how far from the middle of the world it is.
                let away = -normal.dot(pool.pos[index]) - points[cp].pos.z;
                let away = if one_sided { away } else { away.abs() };
                let away = if reach == 0.0 { away } else { away / reach };
                let lost = drag * context.strength * (1.0 - away.clamp(0.0, 1.0));
                if lost > 0.0 {
                    let from = pool.prev_pos[index];
                    pool.prev_pos[index] = from.lerp(pool.pos[index], lost);
                    pool.vel[index] *= 1.0 - lost;
                }
            }
        }
    }

    fn map_between(self, particle: &mut ParticleStep<'_>, context: &OperatorContext<'_>) {
        let Self::Between {
            field,
            start,
            end,
            input,
            output: [low, high],
            radial,
            active,
            method,
        } = self
        else {
            return;
        };
        let origin = context.points[start].pos;
        let way = context.points[end].pos - origin;
        let offset = particle.pool.pos[particle.index] - origin;
        let length = way.length_squared();
        if length <= 0.0 {
            return;
        }
        let share = if radial {
            (offset.length_squared() / length).sqrt()
        } else {
            offset.dot(way) / length
        };
        if active && !(input[0].min(input[1])..=input[0].max(input[1])).contains(&share) {
            return;
        }
        particle.write_vector(
            field,
            method,
            lerp_vec(low, high, fraction(share, input)),
            1.0,
        );
    }
}

/// What an initializer does with it once.
#[derive(serde::Serialize, Clone, Debug)]
pub enum BirthRelation {
    /// An angle set by the way a point faces (`C_INIT_RemapInitialTransformDirectionToRotation`).
    Facing {
        cp: CpIndex,
        field: ScalarField,
        offset: f32,
        /// Which of the point's angles is taken from the offset. Systems from before there was a
        /// choice add the yaw to it instead, the oldest half a turn on.
        angle: Option<u8>,
        half_turn: bool,
    },
    /// Speed away from a point (`C_INIT_VelocityRadialRandom`).
    Away {
        cp: CpIndex,
        speed: Box<[ScalarInput; 2]>,
        /// Scales the way in the frame of the point.
        scale: Vec3,
        /// Given for each frame rather than each second.
        per_frame: bool,
    },
    /// Remembers where a particle is to a point, for [`Relation::Attached`]
    /// (`C_INIT_SetRigidAttachment`).
    Attach {
        cp: CpIndex,
        input: VectorField,
        output: VectorField,
        local: bool,
    },
    /// Particles start at one point after another (`C_INIT_CreateFromCPs`), and at the first of them
    /// again past the last of `room`, or of as many as `count` tells of that. All count when it is
    /// negative.
    InTurn {
        first: CpIndex,
        step: u8,
        room: u8,
        count: ScalarInput,
    },
}

impl BirthRelation {
    pub(crate) fn reads(&self) -> CpMask {
        match self {
            Self::Facing { cp, .. } | Self::Attach { cp, .. } => CpMask::of(*cp),
            Self::Away { cp, speed, .. } => CpMask::of(*cp)
                .union(speed[0].reads())
                .union(speed[1].reads()),
            Self::InTurn {
                first, room, count, ..
            } => {
                let told = count.reads();
                // Past the first, only the count tells which of them hold a place.
                let certain = if told.is_empty() { *room } else { 1 };
                (0..certain)
                    .filter_map(|turn| CpIndex::new(first.get() + usize::from(turn)))
                    .fold(told, CpMask::with)
            }
        }
    }

    pub(crate) fn apply(
        &self,
        particle: &mut Particle,
        at: &ScalarContext<'_>,
        rng: &mut SplitMix64,
    ) {
        let points: &ControlPoints = at.points;
        match *self {
            Self::Facing {
                cp,
                field,
                offset,
                angle,
                half_turn,
            } => {
                let angles = points[cp].angles();
                let turned = match angle {
                    Some(axis) => offset - angles[usize::from(axis)],
                    None if half_turn => offset + angles.y + std::f32::consts::PI,
                    None => offset + angles.y,
                };
                particle.write_scalar(field, turned);
            }
            Self::Away {
                cp,
                ref speed,
                scale,
                per_frame,
            } => {
                let point = &points[cp];
                let mut way = normalize(particle.pos - point.pos);
                if scale != Vec3::ONE {
                    let local = point.transform_point_inverse(point.pos + way);
                    way = point.transform_direction(local * scale);
                }
                let [low, high] = speed.each_ref().map(|input| input.eval(at, rng));
                let rate = if per_frame { DRAWN_FRAMES } else { 1.0 };
                particle.vel += way * rng.range([low.min(high), low.max(high)]) * rate;
            }
            Self::Attach {
                cp,
                input,
                output,
                local,
            } => {
                let held = at.vectors.get(input);
                let offset = if local {
                    points[cp].transform_point_inverse(held)
                } else {
                    held - points[cp].pos
                };
                particle.write_vector(output, offset);
            }
            Self::InTurn {
                first,
                step,
                room,
                ref count,
            } => {
                let count = count.eval(at, rng);
                let room = if count < 0.0 {
                    room
                } else {
                    room.min(count as u8)
                };
                let step = u64::from(step.max(1));
                let turns = u64::from(room.max(1)).div_ceil(step);
                let turn = (particle.id % turns * step) as usize;
                let point = CpIndex::new(first.get() + turn).expect("the bridge bounds the room");
                particle.pos = points[point].pos;
            }
        }
    }
}
