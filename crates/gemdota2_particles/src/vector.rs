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
    /// A vector attribute now, or the colour as it was at birth, times a scale.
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
            Self::Literal(_)
            | Self::Random { .. }
            | Self::RandomOffset { .. }
            | Self::Attribute { .. }
            | Self::Velocity => CpMask::EMPTY,
        }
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
                let value = if *initial && *field == VectorField::Color {
                    at.initial_color
                } else {
                    at.vectors.get(*field)
                };
                value * *scale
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
