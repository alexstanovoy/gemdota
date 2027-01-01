use super::*;
use crate::{
    Bias, BiasKind, CpIndex, Curve, Force, PointVector, PreEmission, ScalarInput, ScalarMapping,
    ScalarSource, VectorField, VectorInput, VectorMeasure,
};
use std::sync::Arc;

pub(crate) fn scalar(input: &source::FloatInput) -> Option<f32> {
    match input {
        source::FloatInput::Literal(value) if value.is_finite() => Some(*value),
        _ => None,
    }
}

/// A float input evaluated in the particle or collection context.
pub(crate) fn scalar_input(input: &source::FloatInput) -> Option<ScalarInput> {
    use source::FloatInput as I;
    let (source, mapping) = match input {
        I::Literal(value) if value.is_finite() => (ScalarSource::Literal(*value), None),
        I::Random {
            min,
            max,
            varying,
            bias,
            sign_flip,
        } if min.is_finite() && max.is_finite() && bias_is_finite(bias) => (
            ScalarSource::Random {
                range: [min.min(*max), min.max(*max)],
                sign_flip: *sign_flip,
                bias: bias.map(bias_curve),
                is_fresh: *varying,
            },
            None,
        ),
        I::CollectionAge(mapping) => (ScalarSource::SystemAge, Some(mapping)),
        I::EndCapAge(mapping) => (ScalarSource::EndCapAge, Some(mapping)),
        I::ParticleAge(mapping) => (ScalarSource::ParticleAge, Some(mapping)),
        I::ParticleAgeNormalized(mapping) => (ScalarSource::ParticleAgeNormalized, Some(mapping)),
        I::ParticleSpeed(mapping) => (ScalarSource::ParticleSpeed, Some(mapping)),
        I::ParticleNumber {
            reverse: false,
            mapping,
        } => (ScalarSource::ParticleNumber, Some(mapping)),
        I::ParticleNumberNormalized(mapping) => {
            (ScalarSource::ParticleNumberNormalized, Some(mapping))
        }
        I::ParticleFloat {
            field: source::Field::CREATION_TIME,
            mapping,
            ..
        } => (ScalarSource::CreationTime, Some(mapping)),
        I::ParticleFloat {
            field,
            initial,
            mapping,
        } if field.is_angle() => (
            ScalarSource::Degrees {
                field: super::attributes::scalar_field(*field)?,
                initial: *initial,
            },
            Some(mapping),
        ),
        I::ParticleFloat {
            field,
            initial,
            mapping,
        } => (
            ScalarSource::Attribute {
                field: super::attributes::scalar_field(*field)?,
                initial: *initial,
            },
            Some(mapping),
        ),
        I::ControlPointComponent {
            control_point,
            component,
            mapping,
        } => (
            ScalarSource::ControlPointComponent {
                cp: cp(*control_point),
                component: *component,
            },
            Some(mapping),
        ),
        I::ControlPointChangeAge {
            control_point,
            mapping,
        } => (
            ScalarSource::PointUnchanged(cp(*control_point)),
            Some(mapping),
        ),
        I::ControlPointIsSet {
            control_point,
            mapping,
        } => (ScalarSource::PointIsSet(cp(*control_point)), Some(mapping)),
        I::ParticleVectorComponent {
            field,
            component,
            mapping,
        } => {
            let axis = [Vec3::X, Vec3::Y, Vec3::Z][usize::from(*component)];
            let vector = VectorInput::Attribute {
                field: super::attributes::vector_field(*field)?,
                initial: false,
                scale: Vec3::ONE,
            };
            let sides = [vector, VectorInput::Literal(axis)];
            let along = ScalarSource::Measured(Box::new((VectorMeasure::Dot, sides)));
            (along, Some(mapping))
        }
        _ => return None,
    };
    Some(ScalarInput {
        source,
        mapping: mapping.map_or(Some(ScalarMapping::Direct), scalar_mapping)?,
    })
}

fn bias_is_finite(bias: &Option<source::Bias>) -> bool {
    bias.is_none_or(|bias| bias.parameter.is_finite())
}

fn bias_curve(bias: source::Bias) -> Bias {
    Bias {
        kind: match bias.kind {
            source::BiasKind::Standard => BiasKind::Standard,
            source::BiasKind::Gain => BiasKind::Gain,
            source::BiasKind::Exponential => BiasKind::Exponential,
        },
        parameter: bias.parameter,
    }
}

pub(super) fn scalar_mapping(mapping: &source::Mapping) -> Option<ScalarMapping> {
    use source::Mapping as M;
    Some(match mapping {
        M::Direct => ScalarMapping::Direct,
        M::Mult(factor) if factor.is_finite() => ScalarMapping::Mult(*factor),
        M::Remap {
            input,
            output,
            looped,
            bias,
        } if input.iter().chain(output).all(|value| value.is_finite()) && bias_is_finite(bias) => {
            ScalarMapping::Remap {
                input: *input,
                output: *output,
                looped: *looped,
                bias: bias.map(bias_curve),
            }
        }
        M::Curve(curve) => ScalarMapping::Curve(Arc::new(Curve::new(
            &curve.keys,
            [curve.domain_min[1], curve.domain_max[1]],
            curve.looped,
        )?)),
        M::Notched {
            range,
            inside,
            outside,
        } => ScalarMapping::Notched {
            range: *range,
            inside: *inside,
            outside: *outside,
        },
        M::Round(mode) => ScalarMapping::Round(*mode),
        M::Mod(value) if *value != 0. => ScalarMapping::Mod(*value),
        M::Min(limit) if limit.is_finite() => ScalarMapping::Min(*limit),
        M::Max(limit) if limit.is_finite() => ScalarMapping::Max(*limit),
        _ => return None,
    })
}

pub(crate) fn vector(input: &source::VectorInput) -> Option<Vec3> {
    match input {
        source::VectorInput::Literal(value) if value.iter().all(|value| value.is_finite()) => {
            Some(Vec3::from_array(*value))
        }
        _ => None,
    }
}

/// A vector input the runtime reads for each particle.
pub(crate) fn vector_input(input: &source::VectorInput) -> Option<VectorInput> {
    use source::VectorInput as I;
    let finite = |values: &[f32; 3]| values.iter().all(|value| value.is_finite());
    Some(match input {
        I::Literal(value) if finite(value) => VectorInput::Literal(Vec3::from_array(*value)),
        I::Random { min, max } if finite(min) && finite(max) => VectorInput::Random {
            min: Vec3::from_array(*min),
            max: Vec3::from_array(*max),
        },
        I::RandomOffset {
            min,
            max,
            field,
            scale,
        } if finite(min) && finite(max) && finite(scale) => VectorInput::RandomOffset {
            min: Vec3::from_array(*min),
            max: Vec3::from_array(*max),
            field: super::attributes::vector_field(*field)?,
            scale: Vec3::from_array(*scale),
        },
        I::ParticleVector {
            field,
            initial,
            scale,
        } if finite(scale) => {
            let field = super::attributes::vector_field(*field)?;
            let kept = matches!(
                field,
                VectorField::Color | VectorField::Position | VectorField::Scratch(_)
            );
            if *initial && !kept {
                return None;
            }
            VectorInput::Attribute {
                field,
                initial: *initial,
                scale: Vec3::from_array(*scale),
            }
        }
        I::ParticleVelocity => VectorInput::Velocity,
        I::ControlPointValue {
            control_point,
            scale,
        } if finite(scale) => VectorInput::ControlPointValue {
            cp: cp(*control_point),
            scale: Vec3::from_array(*scale),
        },
        I::ControlPointDelta {
            control_point,
            delta,
        } => VectorInput::ControlPointDelta {
            cp: cp(*control_point),
            from: cp(*delta),
        },
        I::FloatInterp {
            input,
            range,
            output,
            clamped,
        } if range.iter().all(|value| value.is_finite()) && output.iter().all(finite) => {
            VectorInput::Interpolated {
                input: scalar_input(input)?,
                range: *range,
                output: [Vec3::from_array(output[0]), Vec3::from_array(output[1])],
                clamped: *clamped,
            }
        }
        I::Gradient {
            input,
            range,
            stops,
        } if !stops.is_empty()
            && range.iter().all(|value| value.is_finite())
            && stops.iter().flatten().all(|value| value.is_finite()) =>
        {
            VectorInput::Gradient {
                input: scalar_input(input)?,
                range: *range,
                stops: stops.as_slice().into(),
            }
        }
        I::Components(inputs) => VectorInput::Components(Box::new([
            scalar_input(&inputs[0])?,
            scalar_input(&inputs[1])?,
            scalar_input(&inputs[2])?,
        ])),
        I::ControlPointRelativePosition {
            control_point,
            offset,
        } if finite(offset) => VectorInput::PointOffset {
            cp: cp(*control_point),
            offset: Vec3::from_array(*offset),
        },
        I::ControlPointRelativeDirection {
            control_point,
            direction,
        } if finite(direction) => VectorInput::PointDirection {
            cp: cp(*control_point),
            direction: Vec3::from_array(*direction),
        },
        _ => return None,
    })
}

const _: () = assert!((source::MAX_CONTROL_POINT as usize) < crate::MAX_CONTROL_POINTS);

pub(crate) fn cp(point: source::ControlPoint) -> CpIndex {
    CpIndex::new(point.index()).expect("Source and runtime control point bounds agree")
}

pub(crate) fn transform(input: source::Transform) -> Option<CpIndex> {
    match input {
        source::Transform::ControlPoint {
            control_point,
            range_max: None,
            ..
        } => Some(cp(control_point)),
        _ => None,
    }
}

/// A vector a pre-emission function reads each step.
fn point_vector(input: &source::VectorInput) -> Option<PointVector> {
    use source::VectorInput as V;
    match input {
        V::Literal(_) => vector(input).map(PointVector::Literal),
        V::Components(inputs) => {
            let [x, y, z] = inputs.each_ref().map(scalar_input);
            Some(PointVector::Components(Box::new([x?, y?, z?])))
        }
        V::Random { min, max } if min.iter().chain(max).all(|value| value.is_finite()) => {
            Some(PointVector::Random {
                min: Vec3::from_array(*min),
                max: Vec3::from_array(*max),
            })
        }
        V::ControlPointValue {
            control_point,
            scale,
        } if scale.iter().all(|value| value.is_finite()) => Some(PointVector::ControlPoint {
            cp: cp(*control_point),
            scale: Vec3::from_array(*scale),
        }),
        V::ControlPointDelta {
            control_point,
            delta,
        } => Some(PointVector::ControlPointDelta {
            cp: cp(*control_point),
            from: cp(*delta),
        }),
        other => Some(PointVector::Input(Box::new(vector_input(other)?))),
    }
}

/// Pitch, yaw and roll in radians from the degrees a system gives.
fn angles(degrees: [f32; 3]) -> Option<Vec3> {
    degrees
        .iter()
        .all(|angle| angle.is_finite())
        .then(|| Vec3::from_array(degrees.map(f32::to_radians)))
}

/// A pre-emission function in the end-cap `phase` its timing names: one that stops the system
/// keeps its phase, any other runs always or is a gap.
pub(super) fn pre_emission(input: &source::PreEmission, phase: EndCapPhase) -> Option<PreEmission> {
    if let source::PreEmission::StopAfterDuration {
        duration,
        destroy,
        play_end_cap,
    } = input
    {
        return Some(PreEmission::StopAfter {
            duration: scalar_input(duration)?,
            destroy: *destroy,
            play_end_cap: *play_end_cap,
            phase,
        });
    }
    match input {
        source::PreEmission::SetControlPointFieldToScalarExpression(e) => {
            Some(PreEmission::Expression {
                cp: cp(e.control_point),
                axis: e.component.filter(|axis| *axis < 3)?,
                operation: e.expression,
                values: [scalar_input(&e.input1)?, scalar_input(&e.input2)?],
                interpolation: scalar_input(&e.interpolation)?,
                mapping: e
                    .output_remap
                    .as_ref()
                    .map_or(Some(ScalarMapping::Direct), scalar_mapping)?,
            })
        }
        source::PreEmission::SetControlPointFromObjectScale { input, output } => {
            Some(PreEmission::ObjectScale {
                input: cp(*input),
                output: cp(*output),
            })
        }
        source::PreEmission::RemapControlPoint(r) => Some(PreEmission::Remap(*r.clone())),
        source::PreEmission::DistanceBetweenCpsToCp(d) if d.component < 3 => {
            Some(PreEmission::Distance(*d.clone()))
        }
        source::PreEmission::SetControlPointToCenter {
            control_point,
            offset,
            average,
            target: source::ParentSet::Own,
        } => Some(PreEmission::Center {
            target: cp(*control_point),
            offset: (*offset).into(),
            average: *average,
        }),
        source::PreEmission::SetControlPointPositions(value) => {
            Some(PreEmission::SetControlPointPositions {
                once: value.set_once,
                orient: value.orient.then(|| cp(value.head)),
                relative_to: (!value.world).then(|| cp(value.head)),
                positions: value
                    .points
                    .map(|(point, position)| Some((cp(point), Vec3::from_array(position)))),
            })
        }
        source::PreEmission::SetSingleControlPointPosition {
            control_point,
            position,
            transform: frame,
            set_once,
        } => Some(PreEmission::SetSingleControlPointPosition {
            cp: cp(*control_point),
            position: point_vector(position)?,
            relative_to: if *frame == source::Transform::Identity {
                None
            } else {
                Some(transform(*frame)?)
            },
            once: *set_once,
        }),
        source::PreEmission::SetControlPointOrientation {
            control_point,
            head,
            rotation,
            interpolation,
            world,
            randomize,
            set_once,
        } => Some(PreEmission::SetControlPointOrientation {
            cp: cp(*control_point),
            rotation: [angles(rotation[0])?, angles(rotation[1])?],
            random: *randomize,
            head: (!*world).then(|| cp(*head)),
            share: scalar_input(interpolation)?,
            once: *set_once,
        }),
        source::PreEmission::RemapSpeedToCp(value) if !value.use_delta_velocity => {
            Some(PreEmission::RemapSpeedToCp {
                source: cp(value.input),
                target: cp(value.output?),
                axis: value.component.index(),
                input: value.input_range,
                output: value.output_range,
            })
        }
        source::PreEmission::HsvShiftToCp {
            color,
            enable,
            output,
            default_color,
        } => Some(PreEmission::HsvShiftToCp {
            color: cp(*color),
            enable: cp(*enable),
            output: cp(*output),
            default_color: Vec3::from_array(*default_color),
        }),
        source::PreEmission::SetParentControlPointsToChildCp {
            group,
            child_control_point,
            count,
            first_source,
            orientation,
        } => Some(PreEmission::SetParentControlPointsToChildCp {
            group: *group,
            child_cp: cp(*child_control_point),
            count: *count,
            first_source: cp(*first_source),
            orientation: *orientation,
        }),
        source::PreEmission::SelectivelyEnableChildren {
            group,
            first_child,
            count,
            ..
        } => Some(PreEmission::SelectivelyEnableChildren {
            group: *group,
            first: scalar_input(first_child)?,
            count: scalar_input(count)?,
        }),
        source::PreEmission::SetCpOrientationToPointAtCp {
            input,
            output,
            flat,
            point_away,
            interpolation,
            avoid_singularity,
        } => Some(PreEmission::SetCpOrientationToPointAtCp {
            interpolation: scalar_input(interpolation)?,
            avoid_singularity: *avoid_singularity,
            input: cp(*input),
            output: cp(*output),
            flat: *flat,
            point_away: *point_away,
        }),
        _ => None,
    }
}

/// The function that sets control points from the particles, if the operator is one.
pub(super) fn cp_writer(input: &source::Operator) -> Option<CpWriter> {
    if let source::Operator::SetControlPointsToModelParticles(value) = input {
        return Some(CpWriter {
            target: CpWriterTarget::Own,
            first_cp: cp(value.first_control_point),
            count: value.count,
            first_source: value.first_source.max(0) as u32,
            reverse: false,
            orientation: false,
            from_yaw: true,
        });
    }
    let (target, value) = match input {
        source::Operator::SetChildControlPoints(value) => {
            (CpWriterTarget::Children { group: value.group }, value)
        }
        source::Operator::SetControlPointsToParticle(value) => (CpWriterTarget::Own, value),
        _ => return None,
    };
    let source::FloatInput::Literal(first) = value.first_source else {
        return None;
    };
    first.is_finite().then(|| CpWriter {
        target,
        first_cp: cp(value.first_control_point),
        count: value.count,
        first_source: first.max(0.0) as u32,
        reverse: value.reverse,
        orientation: value.orientation,
        from_yaw: false,
    })
}

/// The function that sets a control point off from another, if the operator is one.
pub(super) fn cp_offset(input: &source::Operator) -> Option<CpOffset> {
    let source::Operator::CpOffsetToPercentage(value) = input else {
        return None;
    };
    let finite = value.input_range.iter().all(|share| share.is_finite())
        && value.bias.is_finite()
        && value.offset.iter().all(|component| component.is_finite());
    let offset = CpOffset {
        start: cp(value.start),
        end: cp(value.end),
        input: cp(value.input),
        origin: cp(value.origin),
        output: cp(value.output),
        input_range: value.input_range,
        bias: value.bias,
        radial: value.radial,
        scale_offset: value.scale_offset,
        offset: Vec3::from_array(value.offset),
    };
    finite.then_some(offset)
}

pub(super) fn force_of(force: &source::Force) -> Option<Force> {
    Some(match force {
        source::Force::CurlNoise(n) => Force::Noise {
            kind: n.kind,
            frequency: vector(&n.frequency)?,
            scale: vector(&n.scale)?,
            offset: vector(&n.offset)?,
            rate: vector(&n.offset_rate)?,
            seed: scalar(&n.worley_seed)? as i32,
            jitter: scalar(&n.worley_jitter)?,
        },
        source::Force::RandomForce { min, max } if min == max => {
            Force::Constant(Vec3::from_array(*min))
        }
        source::Force::RandomForce { min, max } => Force::Random {
            min: Vec3::from_array(*min),
            max: Vec3::from_array(*max),
        },
        source::Force::TwistAroundAxis {
            amount,
            axis,
            local,
            control_point,
            axis_control_point,
        } => Force::Twist {
            cp: cp(*control_point),
            axis: (*axis).into(),
            local: local.then(|| cp(*axis_control_point)),
            amount: *amount,
        },
        source::Force::AttractToControlPoint {
            transform: frame,
            amount,
            falloff,
            min_distance,
            component_scale,
        } => {
            let cp = transform(*frame)?;
            let scale = Vec3::from_array(*component_scale);
            let falloff = *falloff;
            if let (Some(amount), Some(min_distance)) = (scalar(amount), scalar(min_distance)) {
                Force::Attract {
                    cp,
                    amount,
                    min_distance,
                    scale,
                    falloff,
                }
            } else {
                Force::DrivenAttract {
                    cp,
                    inputs: Box::new([scalar_input(amount)?, scalar_input(min_distance)?]),
                    scale,
                    falloff,
                }
            }
        }
        _ => return None,
    })
}
