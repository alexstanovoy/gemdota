//! The vector inputs of particle functions: a vector read for a particle from a draw, an
//! attribute, a control point or a float input, and the colour gradients that float inputs map to.

use std::sync::Arc;

use glam::Vec3;

use crate::{
    cp::{CpIndex, CpMask},
    math::{SplitMix64, fraction, lerp_vec, sample_box},
    ops::VectorField,
    scalar::{ScalarContext, ScalarInput},
};

/// A vector input the runtime reads for each particle.
#[derive(serde::Serialize, Clone, Debug, PartialEq)]
pub enum VectorInput {
    Literal(Vec3),
    /// A draw per axis in the box, that the particle keeps.
    Random {
        min: Vec3,
        max: Vec3,
    },
    /// A draw in the box added to a vector attribute times a scale.
    RandomOffset {
        min: Vec3,
        max: Vec3,
        field: VectorField,
        scale: Vec3,
    },
    /// A vector attribute now, or as it was at birth, times a scale.
    Attribute {
        field: VectorField,
        initial: bool,
        scale: Vec3,
    },
    Velocity,
    /// A control point's position times a scale.
    ControlPointValue {
        cp: CpIndex,
        scale: Vec3,
    },
    /// One control point's position less another's.
    ControlPointDelta {
        cp: CpIndex,
        from: CpIndex,
    },
    /// `input` mapped from `range` onto the vectors `output`, held at them when `clamped`.
    Interpolated {
        input: ScalarInput,
        range: [f32; 2],
        output: [Vec3; 2],
        clamped: bool,
    },
    /// `input` mapped from `range` onto 0..1 and through colour stops `[position, r, g, b]`.
    Gradient {
        input: ScalarInput,
        range: [f32; 2],
        stops: Arc<[[f32; 4]]>,
    },
    /// An input for each axis.
    Components(Box<[ScalarInput; 3]>),
    /// A direction in the frame of a control point.
    PointDirection {
        cp: CpIndex,
        direction: Vec3,
    },
    /// A place in the frame of a control point.
    PointOffset {
        cp: CpIndex,
        offset: Vec3,
    },
    Combined(Box<VectorCombination>),
}

/// What two vectors come to together (`VectorExpressionType_t`).
#[derive(serde::Serialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum VectorExpression {
    Add,
    Subtract,
    Multiply,
    Divide,
    First,
    Min,
    Max,
    Cross,
    Lerp,
}

#[derive(serde::Serialize, Clone, Debug, PartialEq)]
pub struct VectorCombination {
    pub expression: VectorExpression,
    pub inputs: [VectorInput; 2],
    /// How far a lerp is from the first to the second.
    pub share: ScalarInput,
    /// Leaves only the direction of what it comes to.
    pub unit: bool,
}

impl VectorCombination {
    fn eval(&self, at: &ScalarContext<'_>, rng: &mut SplitMix64) -> Vec3 {
        let [first, second] = self.inputs.each_ref().map(|input| input.eval(at, rng));
        let value = match self.expression {
            VectorExpression::Add => first + second,
            VectorExpression::Subtract => first - second,
            VectorExpression::Multiply => first * second,
            VectorExpression::Divide => Vec3::from_array(std::array::from_fn(|axis| {
                if second[axis] == 0.0 {
                    0.0
                } else {
                    first[axis] / second[axis]
                }
            })),
            VectorExpression::First => first,
            VectorExpression::Min => first.min(second),
            VectorExpression::Max => first.max(second),
            VectorExpression::Cross => first.cross(second),
            VectorExpression::Lerp => lerp_vec(first, second, self.share.eval(at, rng)),
        };
        if self.unit {
            value.normalize_or_zero()
        } else {
            value
        }
    }
}

impl VectorInput {
    /// The control points the value is read from.
    pub(crate) fn reads(&self) -> CpMask {
        match self {
            Self::ControlPointValue { cp, .. } => CpMask::of(*cp),
            Self::ControlPointDelta { cp, from } => CpMask::of(*cp).with(*from),
            Self::Interpolated { input, .. } | Self::Gradient { input, .. } => input.reads(),
            Self::Components(inputs) => inputs
                .iter()
                .fold(CpMask::EMPTY, |mask, input| mask.union(input.reads())),
            Self::PointDirection { cp, .. } | Self::PointOffset { cp, .. } => CpMask::of(*cp),
            Self::Combined(both) => both.inputs[0]
                .reads()
                .union(both.inputs[1].reads())
                .union(both.share.reads()),
            Self::Literal(_)
            | Self::Random { .. }
            | Self::RandomOffset { .. }
            | Self::Attribute { .. }
            | Self::Velocity => CpMask::EMPTY,
        }
    }

    /// Whether every particle finds the same, which changes with the points alone.
    pub(crate) fn is_of_points(&self) -> bool {
        matches!(self, Self::ControlPointValue { .. })
    }

    pub(crate) fn eval(&self, at: &ScalarContext<'_>, rng: &mut SplitMix64) -> Vec3 {
        match self {
            Self::Literal(value) => *value,
            Self::Random { min, max } => sample_box(rng, *min, *max),
            Self::RandomOffset {
                min,
                max,
                field,
                scale,
            } => sample_box(rng, *min, *max) + at.vectors.get(*field) * *scale,
            Self::Attribute {
                field,
                initial,
                scale,
            } => {
                let from = if *initial {
                    at.initial_vectors
                } else {
                    at.vectors
                };
                from.get(*field) * *scale
            }
            Self::Velocity => at.vectors.velocity,
            Self::ControlPointValue { cp, scale } => at.points[*cp].pos * *scale,
            Self::ControlPointDelta { cp, from } => at.points[*cp].pos - at.points[*from].pos,
            Self::Interpolated {
                input,
                range,
                output,
                clamped,
            } => {
                let value = input.eval(at, rng);
                let along = if *clamped {
                    fraction(value, *range)
                } else {
                    open_fraction(value, *range)
                };
                output[0] + (output[1] - output[0]) * along
            }
            Self::Gradient {
                input,
                range,
                stops,
            } => gradient_color(stops, fraction(input.eval(at, rng), *range)),
            Self::PointDirection { cp, direction } => {
                at.points[*cp].transform_direction(*direction)
            }
            Self::PointOffset { cp, offset } => at.points[*cp].transform_point(*offset),
            Self::Combined(both) => both.eval(at, rng),
            Self::Components(inputs) => {
                Vec3::from_array(std::array::from_fn(|axis| inputs[axis].eval(at, rng)))
            }
        }
    }
}

/// How far `value` is from the start of the range, in widths of it, beyond the ends too.
fn open_fraction(value: f32, [start, end]: [f32; 2]) -> f32 {
    if start == end {
        return f32::from(value >= end);
    }
    let ratio = (f64::from(value) - f64::from(start)) / (f64::from(end) - f64::from(start));
    if ratio.is_finite() { ratio as f32 } else { 0.0 }
}

/// The colour of a gradient at a position, held at the first and last stops.
pub(crate) fn gradient_color(stops: &[[f32; 4]], at: f32) -> Vec3 {
    let color = |stop: &[f32; 4]| Vec3::new(stop[1], stop[2], stop[3]);
    let (Some(first), Some(last)) = (stops.first(), stops.last()) else {
        return Vec3::ONE;
    };
    if at <= first[0] {
        return color(first);
    }
    let Some(upper) = stops.iter().position(|stop| stop[0] >= at) else {
        return color(last);
    };
    let (before, after) = (&stops[upper - 1], &stops[upper]);
    lerp_vec(
        color(before),
        color(after),
        fraction(at, [before[0], after[0]]),
    )
}
