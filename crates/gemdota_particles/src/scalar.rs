//! The float inputs of particle functions: a source read for a particle, then mapped as the
//! definition says, and the methods that write the result into an attribute.

use std::sync::Arc;

use glam::Vec3;
use heatel::particle::ScalarExpression;

use crate::{
    cp::{ControlPoints, CpIndex, CpMask},
    math::{SplitMix64, fraction, lerp, lerp_vec, power},
    ops::{SCRATCH_FIELDS, ScalarField, VectorField},
    vector::VectorInput,
};

/// What an input reads before it maps the value.
#[derive(serde::Serialize, Clone, Debug, PartialEq)]
pub enum ScalarSource {
    Literal(f32),
    /// A draw in the range that the particle keeps, or one for each step if `is_fresh`, its sign
    /// flipped at random when asked. A bias bends the draw's distribution within the range.
    Random {
        range: [f32; 2],
        sign_flip: bool,
        bias: Option<Bias>,
        is_fresh: bool,
    },
    /// The system's age.
    SystemAge,
    /// The system's age when the particle was born.
    CreationTime,
    /// Seconds since the end cap began, 0 before it.
    EndCapAge,
    /// Seconds.
    ParticleAge,
    /// The age over the lifetime, 0..=1.
    ParticleAgeNormalized,
    /// The particle's number in emission order.
    ParticleNumber,
    /// Its slot over the count of particles, 0 to 1.
    ParticleNumberNormalized,
    ParticleSpeed,
    /// Seconds since a control point last moved or turned.
    PointUnchanged(CpIndex),
    /// 1 if a control point holds a value, 0 otherwise.
    PointIsSet(CpIndex),
    /// A component of a control point's position.
    ControlPointComponent {
        cp: CpIndex,
        component: u8,
    },
    /// A scalar attribute now, or as it was at birth.
    Attribute {
        field: ScalarField,
        initial: bool,
    },
    Degrees {
        field: ScalarField,
        initial: bool,
    },
    /// What two other inputs come to together.
    Combined(Box<(ScalarExpression, [ScalarInput; 2])>),
    /// A number two vectors come to.
    Measured(Box<(VectorMeasure, [VectorInput; 2])>),
}

/// What is measured of two vectors (`VectorFloatExpressionType_t`).
#[derive(serde::Serialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum VectorMeasure {
    Dot,
    Distance,
    DistanceSquared,
    /// Of the first alone.
    Length,
    LengthSquared,
}

impl VectorMeasure {
    fn of(self, first: Vec3, second: Vec3) -> f32 {
        match self {
            Self::Dot => first.dot(second),
            Self::Distance => first.distance(second),
            Self::DistanceSquared => first.distance_squared(second),
            Self::Length => first.length(),
            Self::LengthSquared => first.length_squared(),
        }
    }
}

/// The curve of a bias.
#[derive(serde::Serialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum BiasKind {
    Standard,
    Gain,
    Exponential,
}

/// Bends a value in 0..=1 that is the identity at a parameter of 0 (`m_flBiasParameter`, in
/// -1..=1). The exponential curve is a power of the value, the exponent 1 at 0, 20 at -1 and 0 at
/// 1; the others reshape it around a bias drawn from the parameter's range onto 0..=1.
#[derive(serde::Serialize, Clone, Copy, Debug, PartialEq)]
pub struct Bias {
    pub kind: BiasKind,
    pub parameter: f32,
}

impl Bias {
    /// The most the exponential curve raises the value to.
    const MAX_EXPONENT: f32 = 20.0;

    pub fn apply(self, value: f32) -> f32 {
        let parameter = self.parameter;
        if self.kind == BiasKind::Exponential {
            let exponent = if parameter >= 0.0 {
                1.0 - parameter.clamp(0.0, 1.0)
            } else {
                Self::MAX_EXPONENT - (parameter + 1.0).clamp(0.0, 1.0) * (Self::MAX_EXPONENT - 1.0)
            };
            return if exponent <= 0.0 || value >= 1.0 {
                1.0
            } else if value <= 0.0 {
                0.0
            } else {
                power(value, exponent.min(Self::MAX_EXPONENT))
            };
        }
        let bias = ((parameter + 1.0) * 0.5).clamp(0.0, 1.0);
        match self.kind {
            BiasKind::Gain if bias > 0.0 && bias < 1.0 => {
                if value < 0.5 {
                    Self::standard(value + value, bias) * 0.5
                } else {
                    1.0 - Self::standard(2.0 - value - value, bias) * 0.5
                }
            }
            _ => Self::standard(value, bias),
        }
    }

    /// `value / ((1 - value) (1 / bias - 2) + 1)`: 0.5 leaves the value as it is, less pulls it
    /// toward 0, more toward 1.
    pub(crate) fn standard(value: f32, bias: f32) -> f32 {
        if bias <= 0.0 {
            0.0
        } else if bias >= 1.0 {
            1.0
        } else {
            value / ((1.0 - value) * (1.0 / bias - 2.0) + 1.0)
        }
    }
}

/// A piecewise cubic Hermite curve: keys `[x, y, slope in, slope out]` by increasing `x`.
#[derive(serde::Serialize, Clone, Debug, PartialEq)]
pub struct Curve {
    keys: Box<[[f32; 4]]>,
    /// The output is held within these.
    output: [f32; 2],
    /// The input wraps at the last key's `x`.
    looped: bool,
}

impl Curve {
    /// `None` for no keys, keys out of order or numbers that are not finite.
    pub fn new(keys: &[[f32; 4]], output: [f32; 2], looped: bool) -> Option<Self> {
        let ordered = keys.windows(2).all(|pair| pair[0][0] < pair[1][0]);
        let finite = keys
            .iter()
            .flatten()
            .chain(&output)
            .all(|value| value.is_finite());
        (!keys.is_empty() && ordered && finite && output[0] <= output[1]).then(|| Self {
            keys: keys.into(),
            output,
            looped,
        })
    }

    fn sample(&self, input: f32) -> f32 {
        let (Some(first), Some(last)) = (self.keys.first(), self.keys.last()) else {
            return self.output[0];
        };
        let mut at = input;
        if self.looped && last[0] > 0.0 {
            at = at.rem_euclid(last[0]);
        }
        let value = if at <= first[0] {
            first[1]
        } else if at >= last[0] {
            last[1]
        } else {
            let upper = self.keys.partition_point(|key| key[0] <= at);
            hermite(self.keys[upper - 1], self.keys[upper], at)
        };
        value.clamp(self.output[0], self.output[1])
    }
}

fn hermite(from: [f32; 4], to: [f32; 4], at: f32) -> f32 {
    let span = to[0] - from[0];
    let t = (at - from[0]) / span;
    let (t2, t3) = (t * t, t * t * t);
    let slope_out = from[3] * span;
    let slope_in = to[2] * span;
    (2.0 * t3 - 3.0 * t2 + 1.0) * from[1]
        + (t3 - 2.0 * t2 + t) * slope_out
        + (3.0 * t2 - 2.0 * t3) * to[1]
        + (t3 - t2) * slope_in
}

/// How a source's value becomes the input's.
#[derive(serde::Serialize, Clone, Debug, PartialEq)]
pub enum ScalarMapping {
    Direct,
    Mult(f32),
    /// `input` mapped onto `output` and held at its ends; a looped input wraps at its end.
    Remap {
        input: [f32; 2],
        output: [f32; 2],
        looped: bool,
        bias: Option<Bias>,
    },
    Curve(Arc<Curve>),
    Min(f32),
    Max(f32),
    Mod(f32),
    Round(i8),
    Notched {
        range: [f32; 2],
        inside: f32,
        outside: f32,
    },
    Radians(Box<ScalarMapping>),
}

impl ScalarMapping {
    pub(crate) fn map(&self, value: f32) -> f32 {
        match self {
            Self::Radians(source) => source.map(value).to_radians(),
            Self::Direct => value,
            Self::Mult(factor) => value * factor,
            Self::Remap {
                input: input @ [start, end],
                output,
                looped,
                bias,
            } => {
                let value = if *looped && end > start {
                    start + (value - start).rem_euclid(end - start)
                } else {
                    value
                };
                let along = fraction(value, *input);
                lerp(*output, bias.map_or(along, |bias| bias.apply(along)))
            }
            Self::Curve(curve) => curve.sample(value),
            Self::Min(limit) => value.min(*limit),
            Self::Max(limit) => value.max(*limit),
            Self::Mod(divisor) => value % divisor,
            Self::Round(mode) => match mode {
                -1 => value.floor(),
                1 => value.ceil(),
                _ => value.round(),
            },
            Self::Notched {
                range: [start, end],
                inside,
                outside,
            } => {
                if (*start..=*end).contains(&value) {
                    *inside
                } else {
                    *outside
                }
            }
        }
    }
}

#[derive(serde::Serialize, Clone, Debug, PartialEq)]
pub struct ScalarInput {
    pub source: ScalarSource,
    pub mapping: ScalarMapping,
}

impl ScalarInput {
    pub fn literal(value: f32) -> Self {
        Self {
            source: ScalarSource::Literal(value),
            mapping: ScalarMapping::Direct,
        }
    }

    /// A component of a control point's position, as it is.
    pub(crate) fn control_point(cp: CpIndex, component: u8) -> Self {
        Self {
            source: ScalarSource::ControlPointComponent { cp, component },
            mapping: ScalarMapping::Direct,
        }
    }

    pub(crate) fn constant(&self) -> Option<f32> {
        match self.source {
            ScalarSource::Literal(v) => Some(self.mapping.map(v)),
            _ => None,
        }
    }

    /// Whether the value is the same for every particle at every age.
    pub fn is_constant(&self) -> bool {
        matches!(self.source, ScalarSource::Literal(_))
    }

    /// The control points the value is read from.
    pub(crate) fn reads(&self) -> CpMask {
        match &self.source {
            ScalarSource::ControlPointComponent { cp, .. } | ScalarSource::PointUnchanged(cp) => {
                CpMask::of(*cp)
            }
            ScalarSource::Combined(both) => both.1[0].reads().union(both.1[1].reads()),
            ScalarSource::Measured(both) => both.1[0].reads().union(both.1[1].reads()),
            _ => CpMask::EMPTY,
        }
    }

    /// Whether every particle finds the same, which changes with the system or its points alone.
    pub(crate) fn is_of_system(&self) -> bool {
        match &self.source {
            ScalarSource::ControlPointComponent { .. }
            | ScalarSource::PointUnchanged(_)
            | ScalarSource::PointIsSet(_)
            | ScalarSource::SystemAge
            | ScalarSource::EndCapAge => true,
            ScalarSource::Combined(both) => {
                let is_steady = |input: &Self| {
                    input.is_of_system() || matches!(input.source, ScalarSource::Literal(_))
                };
                both.1.iter().all(is_steady)
            }
            _ => false,
        }
    }

    pub(crate) fn eval(&self, at: &ScalarContext<'_>, rng: &mut SplitMix64) -> f32 {
        let raw = match self.source {
            ScalarSource::Combined(ref both) => {
                let [first, second] = both.1.each_ref().map(|input| input.eval(at, rng));
                both.0.evaluate(first, second)
            }
            ScalarSource::Measured(ref both) => {
                let [first, second] = both.1.each_ref().map(|input| input.eval(at, rng));
                both.0.of(first, second)
            }
            ScalarSource::Literal(value) => value,
            ScalarSource::Random {
                range,
                sign_flip,
                bias,
                is_fresh,
            } => {
                let mut fresh;
                let rng = if is_fresh {
                    let step = u64::from(at.system_age.to_bits());
                    fresh = SplitMix64::new(rng.next() ^ step.rotate_left(32));
                    &mut fresh
                } else {
                    rng
                };
                let draw = rng.unit();
                let value = lerp(range, bias.map_or(draw, |bias| bias.apply(draw)));
                if sign_flip && rng.unit() < 0.5 {
                    -value
                } else {
                    value
                }
            }
            ScalarSource::SystemAge => at.system_age,
            ScalarSource::CreationTime => at.system_age - at.age,
            ScalarSource::EndCapAge => at.end_cap_age,
            ScalarSource::ParticleAge => at.age,
            ScalarSource::ParticleAgeNormalized if at.lifetime > 0.0 => {
                (at.age / at.lifetime).clamp(0.0, 1.0)
            }
            ScalarSource::ParticleAgeNormalized => 1.0,
            ScalarSource::ParticleNumber => at.id as f32,
            ScalarSource::ParticleNumberNormalized => at.place.normalized(),
            ScalarSource::ParticleSpeed => at.speed,
            ScalarSource::PointUnchanged(cp) => at.points.unchanged(cp),
            ScalarSource::PointIsSet(cp) => f32::from(at.points.hold(CpMask::of(cp))),
            ScalarSource::ControlPointComponent { cp, component } => at.points[cp]
                .pos
                .to_array()
                .get(usize::from(component))
                .copied()
                .unwrap_or(0.0),
            ScalarSource::Degrees { field, initial } => if initial {
                at.initial.get(field)
            } else {
                at.current.get(field)
            }
            .to_degrees(),
            ScalarSource::Attribute { field, initial } => {
                if initial {
                    at.initial.get(field)
                } else {
                    at.current.get(field)
                }
            }
        };
        self.mapping.map(raw)
    }
}

/// The scalar attributes of a particle.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Attributes {
    pub(crate) alpha: f32,
    pub(crate) alpha_alternate: f32,
    pub(crate) radius: f32,
    pub(crate) rotation: f32,
    pub(crate) rot_speed: f32,
    pub(crate) yaw: f32,
    pub(crate) pitch: f32,
    pub(crate) lifetime: f32,
    pub(crate) trail_length: f32,
    pub(crate) scratch: [f32; SCRATCH_FIELDS],
    pub(crate) sequence: f32,
    pub(crate) second_sequence: f32,
}

impl Attributes {
    pub(crate) fn get(self, field: ScalarField) -> f32 {
        match field {
            ScalarField::Alpha => self.alpha,
            ScalarField::AlphaAlternate => self.alpha_alternate,
            ScalarField::Radius => self.radius,
            ScalarField::Rotation => self.rotation,
            ScalarField::RotationSpeed => self.rot_speed,
            ScalarField::Yaw => self.yaw,
            ScalarField::Pitch => self.pitch,
            ScalarField::Lifetime => self.lifetime,
            ScalarField::TrailLength => self.trail_length,
            ScalarField::Scratch(slot) => self.scratch[slot.index()],
            ScalarField::Sequence => self.sequence,
            ScalarField::SecondSequence => self.second_sequence,
        }
    }
}

impl Attributes {
    const ZERO: Self = Self {
        alpha: 0.0,
        alpha_alternate: 0.0,
        radius: 0.0,
        rotation: 0.0,
        rot_speed: 0.0,
        yaw: 0.0,
        pitch: 0.0,
        lifetime: 0.0,
        trail_length: 0.0,
        scratch: [0.0; SCRATCH_FIELDS],
        sequence: 0.0,
        second_sequence: 0.0,
    };
}

/// The vector attributes of a particle.
#[derive(Clone, Copy, Debug)]
pub(crate) struct VectorAttributes {
    pub(crate) position: Vec3,
    pub(crate) previous_position: Vec3,
    pub(crate) color: Vec3,
    pub(crate) normal: Vec3,
    pub(crate) velocity: Vec3,
    pub(crate) glow: Vec3,
    pub(crate) scratch: [Vec3; crate::SCRATCH_VECTORS],
}

impl VectorAttributes {
    pub(crate) const ZERO: Self = Self {
        position: Vec3::ZERO,
        previous_position: Vec3::ZERO,
        color: Vec3::ZERO,
        normal: Vec3::ZERO,
        velocity: Vec3::ZERO,
        glow: Vec3::ZERO,
        scratch: [Vec3::ZERO; crate::SCRATCH_VECTORS],
    };

    pub(crate) fn get(self, field: VectorField) -> Vec3 {
        match field {
            VectorField::Position => self.position,
            VectorField::PreviousPosition => self.previous_position,
            VectorField::Color => self.color,
            VectorField::Normal => self.normal,
            VectorField::Glow => self.glow,
            VectorField::Scratch(slot) => self.scratch[slot.index()],
        }
    }
}

/// Where a particle stands among those of its system: its slot, and how many there are. At birth
/// they are the slot it will take and the count the batch it is born in will make.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Place {
    pub(crate) slot: u32,
    pub(crate) count: u32,
    /// The last slot is 1 rather than short of it (behaviour version 12 and on).
    pub(crate) last_is_one: bool,
}

impl Place {
    fn normalized(self) -> f32 {
        let end = self
            .count
            .saturating_sub(u32::from(self.last_is_one))
            .max(1);
        self.slot as f32 / end as f32
    }
}

/// What an input may read about the particle and its system.
pub(crate) struct ScalarContext<'a> {
    pub(crate) points: &'a ControlPoints,
    pub(crate) system_age: f32,
    pub(crate) end_cap_age: f32,
    pub(crate) age: f32,
    pub(crate) lifetime: f32,
    pub(crate) id: u64,
    pub(crate) place: Place,
    pub(crate) speed: f32,
    pub(crate) current: Attributes,
    pub(crate) initial: Attributes,
    pub(crate) vectors: VectorAttributes,
    /// As they were at birth, or as they are for those a particle does not keep its first value of.
    pub(crate) initial_vectors: VectorAttributes,
}

impl<'a> ScalarContext<'a> {
    /// What a function that runs before any particle exists may read: the system and its points.
    pub(crate) fn of_system(points: &'a ControlPoints, system_age: f32, end_cap_age: f32) -> Self {
        Self {
            points,
            system_age,
            end_cap_age,
            age: 0.0,
            lifetime: 0.0,
            id: 0,
            place: Place::default(),
            speed: 0.0,
            current: Attributes::ZERO,
            initial: Attributes::ZERO,
            vectors: VectorAttributes::ZERO,
            initial_vectors: VectorAttributes::ZERO,
        }
    }
}

/// How the value an input gives is written into an attribute (`m_nSetMethod`).
#[derive(serde::Serialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum SetMethod {
    Replace,
    ScaleInitial,
    AddToInitial,
    /// The value is a rate per second.
    RampCurrent,
    ScaleCurrent,
    AddToCurrent,
}

impl SetMethod {
    /// What the method makes of `value` for an attribute that holds `current` and began as
    /// `initial`.
    fn target(self, current: f32, initial: f32, value: f32, step_time: f32) -> f32 {
        match self {
            Self::Replace => value,
            Self::ScaleInitial => value * initial,
            Self::AddToInitial => value + initial,
            Self::RampCurrent => current + value * step_time,
            Self::ScaleCurrent => value * current,
            Self::AddToCurrent => value + current,
        }
    }

    /// The attribute's new value, `share` of the way from `current` to what the method gives.
    pub(crate) fn apply(
        self,
        current: f32,
        initial: f32,
        value: f32,
        share: f32,
        step_time: f32,
    ) -> f32 {
        let target = self.target(current, initial, value, step_time);
        lerp([current, target], share.clamp(0.0, 1.0))
    }

    /// The same for a vector attribute, each axis on its own.
    pub(crate) fn apply_vector(
        self,
        current: Vec3,
        initial: Vec3,
        value: Vec3,
        share: f32,
        step_time: f32,
    ) -> Vec3 {
        let target = Vec3::from_array(std::array::from_fn(|axis| {
            self.target(current[axis], initial[axis], value[axis], step_time)
        }));
        lerp_vec(current, target, share.clamp(0.0, 1.0))
    }
}
