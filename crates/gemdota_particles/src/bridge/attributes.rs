use super::stages::{cp, scalar, scalar_input, transform, vector, vector_input};
use super::undecoded::unit;
use super::*;
use crate::{
    FadeDuration, Initializer, Lineage, Operator, ParticleField, Relation, Rise, RiseCurve,
    ScalarField, ScalarInput, ScalarMapping, ScalarSource, ScratchField, ScratchVector,
    SequenceOrder, SetMethod, StatusLook, TimeRange, VectorField, VectorOscillation,
};

/// Angle input providers and their mappings are authored in degrees. A
/// multiplier stays unitless.
fn value_input(
    field: source::Field,
    value: &source::FloatInput,
    method: source::SetMethod,
) -> Option<ScalarInput> {
    let mut input = scalar_input(value)?;
    if field.is_angle() && method.takes_degrees() {
        input.mapping = ScalarMapping::Radians(Box::new(input.mapping));
    }
    Some(input)
}

fn status_look(effect: &source::StatusEffectInit) -> StatusLook {
    let color = |given: Option<[f32; 3]>| given.map_or(Vec3::ZERO, Vec3::from_array);
    StatusLook {
        detail_mode: effect.detail2_combo as u32,
        detail_scale: effect.detail2_scale,
        detail_turn: effect.detail2_rotation,
        detail_weight: effect.detail2_blend_factor,
        warp_weight: effect.color_warp_intensity,
        environment: effect.env_map_intensity,
        ambient: effect.ambient_scale,
        specular_scale: effect.specular_scale,
        specular_exponent: effect.specular_exponent,
        rim_scale: effect.rim_light_scale,
        least_diffuse_warp: effect.diffuse_warp_blend_to_full,
        least_exponent: effect.specular_exponent_blend_to_full,
        least_specular: effect.specular_blend_to_full,
        least_untinted: effect.reflections_tint_by_base_blend_to_none,
        least_metal: effect.metalness_blend_to_full,
        least_self_illum: effect.self_illum_blend_to_full,
        specular: color(effect.specular_color),
        rim: color(effect.rim_light_color),
    }
}

pub(super) fn initializer(input: &source::Initializer) -> Option<Initializer> {
    use source::Initializer as S;
    match input {
        S::InitFloat {
            field,
            value,
            set_method,
            strength,
        } => Some(Initializer::Set {
            field: scalar_field(*field)?,
            method: set_method_of(*set_method),
            input: value_input(*field, value, *set_method)?,
            share: scalar_input(strength)?,
        }),
        S::RadiusFromCpObject { control_point } => {
            Some(Initializer::ObjectRadius(cp(*control_point)))
        }
        S::RandomYawFlip { percent } => Some(Initializer::YawFlip(*percent)),
        S::RandomSecondSequence { min, max } if *min >= 0 && *max >= 0 => {
            // Source 2 evaluates `min + trunc(rand * (max + 1 - min))`. When `min > max`
            // (e.g. `m_nSequenceMin: 2` with default `m_nSequenceMax: 0` in
            // `treant_overgrowth_trails.vpcf`), truncation toward zero yields `[(max+2).min(min), min]`.
            let lo = if min <= max {
                *min
            } else {
                (*max + 2).min(*min)
            };
            let hi = (*min).max(*max);
            Some(Initializer::SecondSequence([lo as u32, hi as u32]))
        }
        S::DistanceToCp(distance)
            if distance.bias.is_finite()
                && distance
                    .distance_scale
                    .iter()
                    .all(|scale| scale.is_finite()) =>
        {
            Some(Initializer::DistanceToCp {
                field: set_field(distance.field)?,
                cp: cp(distance.control_point),
                input: [
                    scalar_input(&distance.input[0])?,
                    scalar_input(&distance.input[1])?,
                ],
                output: [
                    scalar_input(&distance.output[0])?,
                    scalar_input(&distance.output[1])?,
                ],
                method: set_method_of(distance.set_method),
                active_range: distance.active_range,
                scale: Vec3::from_array(distance.distance_scale),
                bias: distance.bias,
            })
        }
        S::InitVec {
            field,
            value,
            set_method,
            normalized,
            write_previous,
        } if vector_field(*field).is_some() && vector_input(value).is_some() => {
            Some(Initializer::SetVector {
                field: vector_field(*field)?,
                method: set_method_of(*set_method),
                input: vector_input(value)
                    .map(|input| if *normalized { unit(input) } else { input })?,
                write_previous: *write_previous,
            })
        }
        S::StatusEffect(effect) => Some(Initializer::StatusEffect(Box::new(status_look(effect)))),
        S::RandomVectorComponent {
            field,
            component,
            min,
            max,
        } if min.is_finite() && max.is_finite() => Some(Initializer::RandomComponent {
            field: vector_field(*field)?,
            component: usize::from(*component).min(2),
            range: [*min, *max],
        }),
        S::RandomColor { min, max, field }
            if matches!(*field, source::Field::COLOR | source::Field::GLOW_RGB) =>
        {
            Some(Initializer::RandomColor {
                glow: *field == source::Field::GLOW_RGB,
                min: Vec3::from_array(*min),
                max: Vec3::from_array(*max),
            })
        }
        S::RandomSequence {
            min,
            max,
            shuffle,
            linear,
        } if *min >= 0 && *max >= 0 => {
            let range = [*min as u32, *max.max(min) as u32];
            let order = match (*shuffle, *linear) {
                (false, false) => SequenceOrder::Random,
                (false, true) => SequenceOrder::Linear,
                (true, _) if range[1] - range[0] < SequenceOrder::SHUFFLED_LIMIT => {
                    SequenceOrder::Shuffled
                }
                (true, _) => return None,
            };
            Some(Initializer::RandomSequence { range, order })
        }
        S::SequenceFromCp {
            control_point,
            kill_unused,
        } => Some(Initializer::SequenceFromCp {
            cp: cp(*control_point),
            kill_unused: *kill_unused,
        }),
        S::PositionOffset {
            min,
            max,
            transform: frame,
            local,
            proportional,
        } => Some(Initializer::PositionOffset {
            bounds: Box::new([vector_input(min)?, vector_input(max)?]),
            proportional: *proportional,
            local_to: if *local && *frame != source::Transform::Identity {
                Some(transform(*frame)?)
            } else {
                None
            },
        }),
        S::CreateWithinBox(value) if value.even.is_none() => Some(Initializer::CreateWithinBox {
            cp: cp(value.control_point),
            bounds: Box::new([vector_input(&value.min)?, vector_input(&value.max)?]),
            local: value.local,
        }),
        S::CreateWithinSphere(value) => sphere(value),
        S::CreateFromParentParticles {
            velocity_scale,
            increment,
            random,
            random_seed,
            sub_frame,
        } if velocity_scale.is_finite() && increment.is_finite() => {
            Some(Initializer::CreateFromParent {
                random_seed: *random_seed,
                sub_frame: *sub_frame,
                velocity_scale: *velocity_scale,
                increment: *increment,
                random: *random,
            })
        }
        S::InheritFromParentParticles {
            scale,
            field,
            increment,
            random,
            ..
        } => {
            let field = particle_field(*field)?;
            Some(Initializer::InheritFromParent {
                scale: inherited_scale(field, *scale)?,
                field,
                // By the same seed the game draws the parent that it was born from.
                lineage: if *random {
                    Lineage::Bound
                } else {
                    lineage(*increment as f32)?
                },
            })
        }
        S::RingWave(value) => ring_wave(value),
        S::InheritVelocity {
            control_point,
            scale,
        } => Some(Initializer::InheritVelocity {
            cp: cp(*control_point),
            scale: *scale,
        }),
        S::VelocityRandom {
            local_min,
            local_max,
            speed_min,
            speed_max,
            control_point,
            ignore_dt,
        } => Some(Initializer::VelocityRandom {
            cp: cp(*control_point),
            bounds: Box::new([vector_input(local_min)?, vector_input(local_max)?]),
            speed: [scalar_input(speed_min)?, scalar_input(speed_max)?],
            per_frame: *ignore_dt,
        }),
        S::CreateInEpitrochoid(value) => epitrochoid(value),
        S::RemapParticleCountToScalar {
            field,
            input,
            output,
            active_range,
            invert,
            wrap,
            bias,
            set_method,
        } if bias.is_finite() && output.iter().all(|value| value.is_finite()) => {
            Some(Initializer::ParticleNumberToScalar {
                field: scalar_field(*field)?,
                input: *input,
                output: *output,
                active_range: *active_range,
                invert: *invert,
                wrap: *wrap,
                bias: *bias,
                method: set_method_of(*set_method),
            })
        }
        S::AgeNoise {
            absolute,
            absolute_inverted,
            offset,
            age_min,
            age_max,
            scale,
            scale_location,
            offset_location,
        } => Some(Initializer::AgeNoise {
            range: [*age_min, *age_max],
            noise: crate::NoiseDomain {
                offset: *offset,
                scale: *scale,
                position_scale: *scale_location,
                position_offset: (*offset_location).into(),
            },
            absolute: *absolute,
            invert: *absolute_inverted,
        }),
        S::RemapInitialDirectionToTransformToVector {
            transform: frame,
            field: source::Field::NORMAL,
            scale,
            offset_rotation_degrees,
            offset_axis,
            normalize,
        } => Some(Initializer::InitialDirection {
            cp: transform(*frame)?,
            axis: (*offset_axis).into(),
            angle: offset_rotation_degrees.to_radians(),
            scale: *scale,
            unit: *normalize,
        }),
        S::CreationNoise(n) if n.world_time_scale == 0. => Some(Initializer::Noise {
            field: scalar_field(n.field)?,
            output: [n.output_min, n.output_max].map(|value| match n.field {
                field if field.is_angle() => value.to_radians(),
                _ => value,
            }),
            noise: crate::NoiseDomain {
                offset: n.offset,
                scale: n.scale,
                position_scale: n.scale_location,
                position_offset: n.offset_location.into(),
            },
            absolute: n.absolute,
            invert: n.absolute_inverted,
        }),
        S::InitialVelocityNoise {
            min,
            max,
            scale,
            scale_location,
            offset,
            offset_location,
            absolute,
            absolute_inverted,
            transform: frame,
            ignore_dt,
        } => {
            let local_to = match frame {
                source::Transform::Identity => None,
                _ => Some(transform(*frame)?),
            };
            Some(Initializer::VelocityNoise {
                bounds: Box::new([vector_input(min)?, vector_input(max)?]),
                local_to,
                noise: crate::NoiseDomain {
                    offset: scalar(offset)?,
                    scale: scalar(scale)?,
                    position_scale: scalar(scale_location)?,
                    position_offset: vector(offset_location)?,
                },
                absolute: *absolute,
                invert: *absolute_inverted,
                per_frame: *ignore_dt,
            })
        }
        S::SkinnedSnapshot(value) => Some(Initializer::InitSkinnedPositionFromCpSnapshot {
            cp: cp(value.snapshot_control_point),
            start: value.start,
            random: value.random,
            set_normal: value.set_normal,
            rigid: value.rigid,
        }),
        // `m_nForceInModel` is how often the game tries for a point within the model, and it takes
        // one of a hitbox however that goes.
        S::CreateOnModel(value) if value.bone_velocity == 0. => {
            let surface = if value.use_mesh {
                crate::ModelSurface::Mesh
            } else if value.use_bones {
                crate::ModelSurface::Bones
            } else {
                crate::ModelSurface::Hitboxes(value.set.as_str().into())
            };
            let selection = if let Some(point) = value.hitbox_from_control_point {
                ScalarInput {
                    source: ScalarSource::ControlPointComponent {
                        cp: cp(point),
                        component: 0,
                    },
                    mapping: ScalarMapping::Direct,
                }
            } else {
                scalar_input(&value.desired_hitbox)?
            };
            Some(Initializer::OnModel(Box::new(crate::ModelPlacement {
                cp: cp(value.model),
                surface,
                selection,
                scale: vector_input(&value.scale)?,
                bias: vector_input(&value.direction_bias)?,
                local: if value.local {
                    Some(transform(value.transform)?)
                } else {
                    None
                },
                shell: scalar_input(&value.shell_size)?,
                place: true,
                height: None,
            })))
        }
        S::SetHitboxToModel(value) => Some(Initializer::OnModel(Box::new(crate::ModelPlacement {
            cp: cp(value.control_point),
            surface: if value.use_bones {
                crate::ModelSurface::Bones
            } else {
                crate::ModelSurface::Hitboxes(value.set.as_str().into())
            },
            selection: ScalarInput::literal(value.desired as f32),
            scale: vector_input(&value.scale)?,
            bias: crate::VectorInput::Literal(value.direction_bias.into()),
            local: None,
            shell: scalar_input(&value.shell_size)?,
            place: false,
            height: None,
        }))),
        S::NormalAlignToCp {
            transform: frame,
            axis,
        } => Some(Initializer::NormalAlignToCp {
            cp: transform(*frame)?,
            axis: *axis,
        }),
        S::NormalOffset {
            offset,
            control_point,
            local,
            normalize,
        } => Some(Initializer::NormalOffsetVec {
            cp: cp(*control_point),
            min: Vec3::from_array(offset[0]),
            max: Vec3::from_array(offset[1]),
            local: *local,
            normalize: *normalize,
        }),
        S::RemapTransformToVector(value) => {
            let [input, output] = remap_corners(value)?;
            let method = set_method_of(value.set_method);
            // A rate has no step to act over at birth.
            if method == SetMethod::RampCurrent {
                return None;
            }
            Some(Initializer::RemapPointToVector {
                cp: transform(value.transform)?,
                field: vector_field(value.field)?,
                input,
                output,
                offset: value.offset,
                method,
            })
        }
        S::Orient2dRelToCp {
            control_point,
            field,
            offset_degrees,
        } if offset_degrees.is_finite() => {
            let target = match *field {
                source::Field::ROLL => ScalarField::Rotation,
                source::Field::YAW => ScalarField::Yaw,
                source::Field::PITCH => ScalarField::Pitch,
                _ => return None,
            };
            Some(Initializer::Orient2dRelToCp {
                cp: cp(*control_point),
                field: target,
                offset_rad: offset_degrees.to_radians(),
            })
        }
        S::VelocityFromCp {
            velocity,
            transform: frame,
            scale,
            direction_only,
        } => Some(Initializer::VelocityFromCp {
            cp: match frame {
                source::Transform::Identity => None,
                frame => Some(transform(*frame)?),
            },
            velocity: vector_input(velocity)
                .map(|input| if *direction_only { unit(input) } else { input })?,
            scale: *scale,
        }),
        S::PositionWarp(w) if w.radius_component.is_none_or(|i| i < 3) => {
            Some(Initializer::PositionWarp {
                cp: cp(w.control_point),
                scale: Box::new([vector_input(&w.min)?, vector_input(&w.max)?]),
                scale_cp: w.scale_control_point.map(cp),
                radius: w.radius_component,
                time: w.time,
                start: w.start_time,
                invert: w.invert,
                by_count: w.use_count,
                previous_scale: w.previous_scale,
            })
        }
        S::InitFromCpSnapshot(value)
            if value.output == source::Field::POSITION
                && value
                    .input
                    .is_none_or(|input| input == source::Field::POSITION)
                && !value.local_space_angles
                && value.subset.is_empty()
                && matches!(value.increment, source::FloatInput::Literal(step) if step == 1.0)
                && matches!(value.manual_index, source::FloatInput::Literal(index) if index < 0.0) =>
        {
            Some(Initializer::InitFromCpSnapshot {
                cp: cp(value.control_point?),
                local: value.local_control_point.map(cp),
                random: value.random,
                reverse: value.reverse,
            })
        }
        S::InitVec {
            field: source::Field::COLOR,
            value,
            set_method,
            ..
        } => match value {
            source::VectorInput::ControlPointValue {
                control_point,
                scale,
            } if scale.iter().all(|v| v.is_finite()) => Some(Initializer::InitColorFromCp {
                cp: cp(*control_point),
                scale: Vec3::from_array(*scale),
                method: set_method_of(*set_method),
            }),
            source::VectorInput::Literal(rgb) if rgb.iter().all(|v| v.is_finite()) => {
                let max_ch = rgb[0].max(rgb[1]).max(rgb[2]);
                let c = if max_ch > 1.0 {
                    Vec3::from_array(*rgb) / 255.0
                } else {
                    Vec3::from_array(*rgb)
                }
                .clamp(Vec3::ZERO, Vec3::ONE);
                Some(Initializer::RandomColor {
                    min: c,
                    max: c,
                    glow: false,
                })
            }
            _ => None,
        },
        S::PositionPlaceOnGround(p)
            if p.field == source::Field::POSITION
                && (!p.set_normal || p.normal == source::Field::NORMAL) =>
        {
            Some(Initializer::Ground(Box::new(crate::geometry::Ground {
                offset: scalar_input(&p.offset)?,
                direction: vector_input(&p.direction)?,
                distance: scalar_input(&p.max_trace_length)?,
                trace_offset: 0.,
                miss: p.miss,
                set_normal: p.set_normal,
                leans: false,
                radius_offset: p.offset_by_radius,
                scale_by_radius: false,
                previous_only: p.previous_only,
                lerp: 0.,
                references: [None; 2],
                tolerance: 0.,
                lerp_cp: None,
                preserve_offset: p.preserve_offset.map(cp),
                stops_at_water: false,
            })))
        }
        S::CreateSequentialPath(value) => Some(Initializer::CreateSequentialPath {
            pairs: value.pairs,
            save: value.save_offset,
            path: (&value.path).into(),
            count: scalar_input(&value.count)?,
            max_distance: scalar_input(&value.max_distance)?,
            looped: value.looped,
        }),
        _ => None,
    }
}

fn epitrochoid(value: &source::Epitrochoid) -> Option<Initializer> {
    Some(Initializer::CreateInEpitrochoid {
        cp: transform(value.transform)?,
        components: value.components,
        density: scalar_input(&value.density)?,
        offset: scalar_input(&value.offset)?,
        radius: Box::new([scalar_input(&value.radius1)?, scalar_input(&value.radius2)?]),
        by_count: value.use_count,
        local: value.local,
        add_to_position: value.offset_existing,
    })
}

fn ring_wave(value: &source::Ring) -> Option<Initializer> {
    let per_orbit = scalar_input(&value.per_orbit)?;
    let [pitch, yaw, roll] = value.angles.each_ref().map(scalar_input);
    Some(Initializer::RingWave {
        cp: transform(value.transform)?,
        even_per_turn: value.even.then_some(per_orbit),
        radius: scalar_input(&value.radius)?,
        thickness: scalar_input(&value.thickness)?,
        speed: [
            scalar_input(&value.speed_min)?,
            scalar_input(&value.speed_max)?,
        ],
        angles: Box::new([pitch?, yaw?, roll?]),
        level_velocity: value.xy_velocity_only,
    })
}

fn sphere(s: &source::Sphere) -> Option<Initializer> {
    if s.output != source::Field::POSITION
        || s.velocity != source::Field::POSITION_PREVIOUS
        || s.speed_exponent < 0.
    {
        return None;
    }
    let (point, orientation) = match s.transform {
        source::Transform::Identity => (None, false),
        source::Transform::ControlPoint {
            control_point,
            orientation,
            range_max: None,
        } => (Some(cp(control_point)), orientation),
        _ => return None,
    };
    Some(Initializer::Sphere(Box::new(crate::Sphere {
        point,
        orientation,
        local: s.local,
        exponent: s.speed_exponent,
        radius: [scalar_input(&s.radius_min)?, scalar_input(&s.radius_max)?],
        speed: [scalar_input(&s.speed_min)?, scalar_input(&s.speed_max)?],
        velocity: [
            vector_input(&s.local_speed_min)?,
            vector_input(&s.local_speed_max)?,
        ],
        bias: vector_input(&s.distance_bias)?,
        absolute: s.distance_bias_absolute,
    })))
}

/// The attribute of a particle that a field names, for copying between two particles.
pub(super) fn particle_field(field: source::Field) -> Option<ParticleField> {
    Some(match field {
        source::Field::CREATION_TIME => ParticleField::CreationTime,
        source::Field::POSITION => ParticleField::Position,
        source::Field::POSITION_PREVIOUS => ParticleField::PreviousPosition,
        source::Field::COLOR => ParticleField::Color,
        source::Field::SEQUENCE_NUMBER => ParticleField::Sequence,
        source::Field::NORMAL => ParticleField::Normal,
        source::Field::HITBOX_INDEX | source::Field::HITBOX_OFFSET_POSITION => ParticleField::Bone,
        field => match vector_field(field) {
            Some(field) => ParticleField::Vector(field),
            None => ParticleField::Scalar(scalar_field(field)?),
        },
    })
}

/// The parent particle a child takes after: the one it is bound to, as all are one after another
/// in birth order, or one every so many.
fn lineage(increment: f32) -> Option<Lineage> {
    if increment == 1.0 {
        return Some(Lineage::Bound);
    }
    increment.is_finite().then_some(Lineage::Stride(increment))
}

/// The scale of an inherited value. What only says which of several something is takes none.
fn inherited_scale(field: ParticleField, scale: f32) -> Option<f32> {
    let is_a_name = matches!(
        field,
        ParticleField::Sequence | ParticleField::Bone | ParticleField::CreationTime
    );
    (scale.is_finite() && (scale == 1.0 || !is_a_name)).then_some(scale)
}

/// Whether a fade's duration range is one a particle can live out: shares stay within the
/// lifetime, seconds are not negative.
fn fade_duration_fits(range: [f32; 2], proportional: bool) -> bool {
    let top = if proportional { 1.0 } else { f32::MAX };
    range.iter().all(|length| (0.0..=top).contains(length))
}

/// The fade times of a function, which the lifetime-share fades here do not move or stretch. A
/// stored scale of zero is how an absent one reads.
fn fade_time_unmodified(modifiers: &source::FadeTimeModifiers) -> bool {
    modifiers.offset == [0.0; 2]
        && matches!(modifiers.scale, [0.0, 0.0] | [1.0, 1.0])
        && !modifiers.normalize_to_stop_time
}

pub(super) fn operator(input: &source::Operator) -> Option<Operator> {
    use source::Operator as S;
    Some(match input {
        S::BasicMovement {
            gravity,
            drag,
            max_constraint_passes,
        } => {
            let fixed = vector(gravity).zip(scalar(drag));
            if fixed.is_some_and(|(_, drag)| !(0.0..=1.0).contains(&drag)) {
                return None;
            }
            Operator::BasicMovement {
                gravity: fixed.map_or(Vec3::ZERO, |fixed| fixed.0),
                drag: fixed.map_or(0.0, |fixed| fixed.1),
                passes: *max_constraint_passes,
                driven: match fixed {
                    Some(_) => None,
                    None => Some(Box::new((vector_input(gravity)?, scalar_input(drag)?))),
                },
            }
        }
        S::AlphaDecay { min_alpha } => Operator::AlphaDecay {
            threshold: *min_alpha,
        },
        S::RadiusDecay { min_radius } => Operator::RadiusDecay {
            threshold: *min_radius,
        },
        S::FadeInSimple {
            time,
            field: source::Field::ALPHA_ALTERNATE,
        }
        | S::FadeOutSimple {
            time,
            field: source::Field::ALPHA_ALTERNATE,
        } => Operator::FadeAlternate {
            duration: *time,
            fade_in: matches!(input, S::FadeInSimple { .. }),
        },
        S::FadeInSimple {
            time,
            field: source::Field::ALPHA,
        } => Operator::FadeIn {
            duration: FadeDuration::fixed(*time, true),
        },
        S::FadeOutSimple {
            time,
            field: source::Field::ALPHA,
        } => Operator::FadeOut {
            duration: FadeDuration::fixed(*time, true),
            ease: true,
        },
        S::FadeIn {
            time,
            exponent,
            proportional,
            fade_time,
        } if fade_time_unmodified(fade_time) && fade_duration_fits(*time, *proportional) => {
            Operator::FadeIn {
                duration: FadeDuration {
                    range: *time,
                    exponent: *exponent,
                    proportional: *proportional,
                },
            }
        }
        S::FadeOut {
            min,
            max,
            exponent,
            proportional,
            ease,
            bias: _,
        } if fade_duration_fits([*min, *max], *proportional) => Operator::FadeOut {
            duration: FadeDuration {
                range: [*min, *max],
                exponent: *exponent,
                proportional: *proportional,
            },
            ease: *ease,
        },
        S::FadeAndKill {
            fade_in,
            fade_out,
            start_alpha,
            end_alpha,
        } => Operator::FadeAndKill {
            fade_in: TimeRange::Lifetime(*fade_in),
            fade_out: TimeRange::Lifetime(*fade_out),
            start_alpha: *start_alpha,
            end_alpha: *end_alpha,
        },
        S::InterpolateRadius {
            time,
            start_scale,
            end_scale,
            ease,
            bias,
        } if bias.is_finite() => Operator::InterpolateRadius {
            time: TimeRange::Lifetime(*time),
            scale: [scalar_input(start_scale)?, scalar_input(end_scale)?],
            ease: *ease,
            bias: *bias,
        },
        S::ColorInterpolate {
            fade,
            time,
            field: field @ (source::Field::COLOR | source::Field::GLOW_RGB),
            ease,
        } => Operator::ColorFade {
            field: vector_field(*field)?,
            time: TimeRange::Lifetime(*time),
            colors: [Vec3::from_array(*fade); 2],
            ease: *ease,
        },
        S::SetFloat {
            field,
            value,
            set_method,
            lerp,
        } => Operator::Set {
            field: scalar_field(*field)?,
            method: set_method_of(*set_method),
            input: value_input(*field, value, *set_method)?,
            share: scalar(lerp)?,
        },
        // A component of a point remapped onto an attribute each step. A window of the system's age
        // to read in is a gap. The time it takes to come to the value is one that the function fades
        // in: see `Decoded::read`.
        S::RemapCpToScalar(remap)
            if remap.time == [-1.0, -1.0]
                && remap.interpolation == 0.0
                && remap
                    .input_range
                    .iter()
                    .chain(&remap.output_range)
                    .all(|value| value.is_finite()) =>
        {
            let output = if remap.field == source::Field::ALPHA {
                remap.output_range.map(|value| value.clamp(0.0, 1.0))
            } else {
                remap.output_range
            };
            Operator::Set {
                // Build 7029 has an angle here in radians.
                field: scalar_field(remap.field)?,
                method: set_method_of(remap.set_method),
                input: ScalarInput {
                    source: ScalarSource::ControlPointComponent {
                        cp: cp(remap.control_point),
                        component: match remap.component {
                            source::VectorComponent::X => 0,
                            source::VectorComponent::Y => 1,
                            source::VectorComponent::Z => 2,
                        },
                    },
                    mapping: ScalarMapping::Remap {
                        input: remap.input_range,
                        output,
                        looped: false,
                        bias: None,
                    },
                },
                share: 1.0,
            }
        }
        S::RampScalarLinearSimple { rate, time, field } => Operator::RampScalar {
            rise: None,
            field: scalar_field(*field)?,
            rate: [*rate; 2],
            start: [time[0]; 2],
            end: [time[1]; 2],
            proportional: true,
        },
        S::RampScalarSplineSimple {
            rate,
            time,
            field,
            ease_out,
        } => Operator::RampScalar {
            rise: Some(Rise {
                curve: RiseCurve::Smooth,
                falls_back: *ease_out,
            }),
            field: scalar_field(*field)?,
            rate: [*rate; 2],
            start: [time[0]; 2],
            end: [time[1]; 2],
            proportional: true,
        },
        S::RampScalarSpline {
            rate,
            start,
            end,
            proportional,
            field,
            bias,
            ease_out,
        } => Operator::RampScalar {
            field: scalar_field(*field)?,
            rate: *rate,
            start: *start,
            end: *end,
            proportional: *proportional,
            rise: Some(Rise {
                curve: RiseCurve::Biased(*bias),
                falls_back: *ease_out,
            }),
        },
        S::RampScalarLinear {
            rate,
            start,
            end,
            proportional,
            field,
        } => {
            // Over the whole life means for as long as the particle is there, which may be longer.
            let is_endless = *proportional && *start == [0.0; 2] && *end == [1.0; 2];
            Operator::RampScalar {
                rise: None,
                field: scalar_field(*field)?,
                rate: *rate,
                start: *start,
                end: if is_endless { [f32::MAX; 2] } else { *end },
                proportional: *proportional,
            }
        }
        S::LerpEndCapScalar {
            field,
            output,
            lerp_time,
        } => Operator::LerpToInEndCap {
            // Its target is in attribute units, as that of LerpScalar.
            field: scalar_field(*field)?,
            value: *output,
            time: *lerp_time,
        },
        S::DistanceToTransform(distance) if !distance.additive => Operator::DistanceToCp {
            field: scaled_field(distance.field, distance.set_method)?,
            cp: transform(distance.transform)?,
            input: [
                scalar_input(&distance.input[0])?,
                scalar_input(&distance.input[1])?,
            ],
            output: [
                scalar_input(&distance.output[0])?,
                scalar_input(&distance.output[1])?,
            ],
            method: set_method_of(distance.set_method),
            active_range: distance.active_range,
            scale: vector_input(&distance.component_scale)?,
        },
        S::MovementRotateParticleAroundAxis {
            axis,
            rate,
            transform: frame,
            local,
        } => Operator::RotateAroundAxis {
            cp: transform(*frame)?,
            axis: vector_input(axis)?,
            rate: scalar_input(rate)?,
            local: *local,
        },
        S::ClampScalar { field, min, max } => Operator::ClampScalar {
            field: scalar_field(*field)?,
            bounds: Box::new([scalar_input(min)?, scalar_input(max)?]),
        },
        S::LerpScalar {
            field,
            target,
            time,
        } => Operator::LerpScalar {
            // LerpScalar targets are already stored in attribute units, including radians.
            field: scalar_field(*field)?,
            target: scalar(target)?,
            time: TimeRange::Seconds(*time),
        },
        S::LerpVector {
            field,
            target,
            time,
        } => Operator::LerpVector {
            field: vector_field(*field)?,
            target: Vec3::from_array(*target),
            time: TimeRange::Seconds(*time),
        },
        S::OscillateScalarSimple {
            field,
            rate,
            frequency,
            multiplier,
            offset,
        } => Operator::OscillateScalarSimple {
            field: scalar_field(*field)?,
            rate: *rate,
            frequency: *frequency,
            multiplier: *multiplier,
            offset: *offset,
        },
        S::OscillateVectorSimple {
            field,
            rate,
            frequency,
            multiplier,
            offset,
        } => Operator::OscillateVector(Box::new(VectorOscillation {
            field: vector_field(*field)?,
            rate: [Vec3::from_array(*rate); 2],
            frequency: [Vec3::from_array(*frequency); 2],
            multiplier: ScalarInput::literal(*multiplier),
            offset: ScalarInput::literal(*offset),
            rate_scale: ScalarInput::literal(1.0),
            proportional: false,
            window_in_lifetime: false,
            start: [0.0; 2],
            end: [f32::MAX; 2],
            moves_previous: false,
        })),
        S::ClampVector { field, min, max } => Operator::ClampVector {
            field: vector_field(*field)?,
            min: Vec3::from_array(*min),
            max: Vec3::from_array(*max),
        },
        S::LerpEndCapVector {
            field,
            output,
            lerp_time,
        } => Operator::LerpToVectorInEndCap {
            field: vector_field(*field)?,
            value: Vec3::from_array(*output),
            time: *lerp_time,
        },
        _ => return operator_motion(input),
    })
}

/// The input and output corners of a remap of a transform to a vector, if it is a plain one: the
/// transform's position as it is, the output not turned.
fn remap_corners(value: &source::TransformToVector) -> Option<[[Vec3; 2]; 2]> {
    if value.local.is_some() || value.window.is_some() || value.accelerate || value.bias != 0.5 {
        return None;
    }
    let pair = |corners: [[f32; 3]; 2]| {
        corners
            .iter()
            .all(|corner| corner.iter().all(|value| value.is_finite()))
            .then(|| corners.map(Vec3::from_array))
    };
    Some([pair(value.input)?, pair(value.output)?])
}

/// The vector attributes the runtime carries.
pub(crate) fn vector_field(field: source::Field) -> Option<VectorField> {
    match field {
        source::Field::POSITION => Some(VectorField::Position),
        source::Field::POSITION_PREVIOUS => Some(VectorField::PreviousPosition),
        source::Field::COLOR => Some(VectorField::Color),
        source::Field::NORMAL => Some(VectorField::Normal),
        source::Field::GLOW_RGB => Some(VectorField::Glow),
        source::Field::SCRATCH_VECTOR => Some(VectorField::Scratch(ScratchVector::First)),
        source::Field::SCRATCH_VECTOR_2 => Some(VectorField::Scratch(ScratchVector::Second)),
        source::Field::HITBOX_OFFSET_POSITION => {
            Some(VectorField::Scratch(ScratchVector::HitboxOffset))
        }
        _ => None,
    }
}

/// A lock on a control point's moves, held until the share of the lifetime its window starts at
/// (drawn for each particle) and let go by the share it ends at. A fade over a distance and a lock
/// on anything but the position are not read yet.
fn position_lock(lock: &source::PositionLock) -> Option<Operator> {
    if lock.output != source::Field::POSITION
        || lock.output_previous != source::Field::POSITION_PREVIOUS
        || !(lock.range >= 0.0 && lock.range.is_finite())
        || !lock.jump_threshold.is_finite()
    {
        return None;
    }
    if [lock.start, lock.end]
        .iter()
        .flatten()
        .any(|value| !value.is_finite())
    {
        return None;
    }
    Some(Operator::PositionLock {
        cp: transform(lock.transform)?,
        scale: vector(&lock.scale)?,
        rotate: lock.lock_rotation,
        previous_scale: lock.previous_scale,
        window: [lock.start, lock.end],
        jump: lock.jump_threshold.max(0.0),
        range: lock.range,
        bias: scalar(&lock.range_bias)?,
    })
}

/// Radians a second of a spin. Build 7029 takes the radians that it declares for whole turns, so a
/// hook that is to spin by 80 degrees a second goes round one and a half times in one.
fn spin_rate(degrees: i32) -> f32 {
    (degrees as f32).to_radians() * core::f32::consts::TAU
}

fn operator_motion(input: &source::Operator) -> Option<Operator> {
    use source::Operator as S;
    Some(match input {
        S::SpinUpdate => Operator::SpinUpdate,
        S::InheritFromParentParticles {
            scale,
            field,
            increment,
            random,
        } => {
            let field = particle_field(*field)?;
            Operator::InheritFromParentParticlesV2 {
                scale: inherited_scale(field, *scale)?,
                field,
                lineage: if *random {
                    Lineage::Drawn
                } else {
                    lineage(*increment as f32)?
                },
                share: Box::new(ScalarInput::literal(1.0)),
                orphans_die: false,
            }
        }
        S::InheritFromParentParticlesV2(value)
            if !value.random
                && !value.reverse
                && !value.subsample
                && matches!(
                    value.missing_parent,
                    source::MissingParentBehavior::DoNothing | source::MissingParentBehavior::Kill
                ) =>
        {
            let field = particle_field(value.field)?;
            Operator::InheritFromParentParticlesV2 {
                scale: inherited_scale(field, scalar(&value.scale)?)?,
                field,
                lineage: lineage(scalar(&value.increment)?)?,
                share: Box::new(scalar_input(&value.interpolation)?),
                orphans_die: value.missing_parent == source::MissingParentBehavior::Kill,
            }
        }
        S::RigidAttachToControlPoint {
            control_point,
            scale: None,
            input,
            output,
            local,
        } => Operator::Relation(Relation::Attached {
            cp: cp(*control_point),
            input: vector_field(*input)?,
            output: vector_field(*output)?,
            local: *local,
        }),
        S::RemapCpVelocityToVector {
            control_point,
            field,
            scale,
            normalize,
        } if scale.is_finite() => Operator::Relation(Relation::Travel {
            cp: cp(*control_point),
            field: vector_field(*field)?,
            scale: *scale,
            unit: *normalize,
        }),
        S::SetVec {
            field,
            value,
            set_method,
            lerp,
            normalized,
        } => Operator::SetVector {
            field: vector_field(*field)?,
            method: set_method_of(*set_method),
            input: vector_input(value)
                .map(|input| if *normalized { unit(input) } else { input })?,
            share: scalar_input(lerp)?,
        },
        S::DampenToCp {
            control_point,
            range,
            scale,
        } if range.is_finite() && scale.is_finite() => Operator::DampenToCp {
            cp: cp(*control_point),
            range: *range,
            scale: *scale,
        },
        S::Spin {
            rate_degrees,
            min_rate_degrees,
            stop_time,
        }
        | S::SpinYaw {
            rate_degrees,
            min_rate_degrees,
            stop_time,
        } => Operator::Spin {
            rate: spin_rate(*rate_degrees),
            minimum: spin_rate(*min_rate_degrees),
            stop: *stop_time,
            yaw: matches!(input, S::SpinYaw { .. }),
        },
        S::Decay { rope: false } => Operator::Decay,
        S::Decay { rope: true } => Operator::RopeDecay,
        S::MovementPlaceOnGround(p) => Operator::Ground(Box::new(crate::geometry::Ground {
            offset: scalar_input(&p.offset)?,
            direction: vector_input(&p.direction)?,
            distance: ScalarInput::literal(p.max_trace_length),
            trace_offset: p.trace_offset,
            miss: p.miss,
            set_normal: p.set_normal,
            leans: p.set_normal,
            radius_offset: 0.,
            scale_by_radius: p.scale_offset,
            previous_only: false,
            lerp: p.lerp_rate,
            references: p.references.map(|c| c.map(cp)),
            tolerance: p.tolerance,
            lerp_cp: p.lerp_control_point.map(cp),
            preserve_offset: p.preserve_offset.map(cp),
            stops_at_water: false,
        })),
        S::LockToSavedSequentialPath { pairs, path } => Operator::LockPath {
            pairs: *pairs,
            path: path.into(),
        },
        S::Noise {
            field,
            min,
            max,
            scale,
            time_scale,
            additive,
        } => Operator::Noise {
            field: scalar_field(*field)?,
            range: [scalar_input(min)?, scalar_input(max)?],
            scale: *scale,
            time_scale: *time_scale,
            additive: *additive,
            angle: field.is_angle(),
        },
        S::PercentageBetweenTransforms(value) => Operator::Percentage {
            field: scalar_field(value.field)?,
            input: value.input,
            output: value.output.map(ScalarInput::literal),
            start: transform(value.start)?,
            end: transform(value.end)?,
            radial: value.radial,
            active: value.active_range,
            method: set_method_of(value.set_method),
        },
        // Its tolerance only spares the game the work for a path that has hardly moved.
        S::MaintainSequentialPath(p) => Operator::MaintainPath {
            path: (&p.path).into(),
            count: scalar_input(&p.count)?,
            max_distance: scalar_input(&p.max_distance)?,
            cohesion: scalar_input(&p.cohesion)?,
            looped: p.looped,
            live_count: p.use_particle_count,
        },
        S::MovementMaintainOffset {
            offset,
            control_point,
            radius_scale,
        } => Operator::MaintainOffset {
            offset: Vec3::from_array(*offset),
            cp: control_point.map(cp),
            radius_scale: *radius_scale,
        },
        S::RemapTransformToVector(value)
            if !value.offset && matches!(value.set_method, source::SetMethod::Replace) =>
        {
            let [input, output] = remap_corners(value)?;
            Operator::RemapPointToVector {
                cp: transform(value.transform)?,
                field: vector_field(value.field)?,
                input,
                output,
            }
        }
        S::Orient2dRelToCp {
            control_point,
            field,
            offset_degrees,
            spin_strength,
        } if field.is_angle() => Operator::Orient2dRelToCp {
            field: scalar_field(*field)?,
            cp: Some(cp(*control_point)),
            offset: offset_degrees.to_radians(),
            strength: *spin_strength,
        },
        S::OrientTo2dDirection {
            offset_degrees,
            strength,
            field,
        } if field.is_angle() => Operator::Orient2dRelToCp {
            cp: None,
            field: scalar_field(*field)?,
            offset: offset_degrees.to_radians(),
            strength: *strength,
        },
        S::RemapOrientationToRotations {
            transform: frame,
            rotation_offset,
            use_quaternion: false,
            write_normal: false,
        } => Operator::PointAngles {
            cp: transform(*frame)?,
            offset: Vec3::from_array(rotation_offset.map(f32::to_radians)),
        },
        S::RemapParticleCountOnScalarEndCap {
            field,
            input,
            output,
            backwards,
            set_method,
        } => Operator::CountAtEndCap {
            field: scalar_field(*field)?,
            input: *input,
            output: *output,
            backwards: *backwards,
            method: set_method_of(*set_method),
        },
        S::SetToControlPoint {
            control_point,
            offset,
            local,
        } => Operator::SetToControlPoint {
            cp: cp(*control_point),
            offset: (*offset).into(),
            local: *local,
        },
        S::RemapDirectionToTransformToVector {
            transform: frame,
            field,
            scale,
            offset_rotation_degrees,
            offset_axis,
            normalize,
        } => Operator::Direction {
            cp: transform(*frame)?,
            field: vector_field(*field)?,
            scale: *scale,
            angle: offset_rotation_degrees.to_radians(),
            axis: (*offset_axis).into(),
            normalize: *normalize,
        },
        S::RemapSpeed {
            field,
            input,
            output,
            set_method: _,
        } => Operator::RemapSpeed {
            field: scalar_field(*field)?,
            input: *input,
            output: *output,
        },
        S::MaxVelocity { max, min } => Operator::MaxVelocity {
            min: scalar_input(min)?,
            max: scalar_input(max)?,
        },
        S::VectorNoise {
            field,
            min,
            max,
            scale,
            time_scale,
            additive,
        } if scale.is_finite() && time_scale.is_finite() => Operator::VectorNoise {
            field: vector_field(*field)?,
            min: Vec3::from_array(*min),
            max: Vec3::from_array(*max),
            scale: *scale,
            time_scale: *time_scale,
            additive: *additive,
        },
        S::PositionLock(lock) => position_lock(lock)?,
        S::EndCapTimedDecay { decay_time } => Operator::EndCapTimedDecay {
            decay: scalar_input(decay_time)?,
        },
        S::LerpEndCapScalar {
            field: source::Field::ALPHA,
            output,
            lerp_time,
        } if output.is_finite() && lerp_time.is_finite() => Operator::LerpEndCapAlpha {
            target: *output,
            duration: lerp_time.max(0.0),
        },
        S::DistanceCull {
            control_point,
            offset,
            distance,
            inside,
            field: source::Field::POSITION,
        } if offset.iter().all(|value| value.is_finite()) => Operator::DistanceCull {
            cp: cp(*control_point),
            offset: Vec3::from_array(*offset),
            distance: scalar(distance)?,
            cull_inside: *inside,
        },
        S::SnapshotRigidSkinToBones { control_point, .. } => Operator::SnapshotRigidSkinToBones {
            cp: cp(*control_point),
        },
        S::SnapshotSkinToBones { control_point, .. } => Operator::SnapshotSkinToBones {
            cp: cp(*control_point),
        },
        S::LockToBone(lock) if lock.output == source::Field::POSITION => Operator::LockToBone {
            cp: cp(lock.model),
            fade: lock.fade,
            previous_scale: if lock.previous_scale.is_finite() {
                lock.previous_scale
            } else {
                1.0
            },
            rigid: lock.rigid,
            use_bones: lock.use_bones,
            rotation: lock.rotation,
        },
        S::MoveToHitbox {
            control_point,
            lifetime,
            previous_scale,
            constant,
            interpolation,
        } => Operator::MoveToHitbox {
            cp: cp(*control_point),
            lifetime: *lifetime,
            previous_scale: if previous_scale.is_finite() {
                *previous_scale
            } else {
                1.0
            },
            constant: *constant,
            interpolation: scalar_input(interpolation)?,
        },
        S::NormalLock { control_point } => Operator::NormalLock {
            cp: cp(*control_point),
        },
        S::RemapVelocityToVector {
            field,
            scale,
            normalize,
        } if scale.is_finite() => Operator::RemapVelocityToVector {
            field: vector_field(*field)?,
            scale: *scale,
            normalize: *normalize,
        },
        S::OscillateVector(value) => Operator::OscillateVector(Box::new(VectorOscillation {
            field: vector_field(value.field)?,
            rate: [
                Vec3::from_array(value.rate_min),
                Vec3::from_array(value.rate_max),
            ],
            frequency: [
                Vec3::from_array(value.frequency_min),
                Vec3::from_array(value.frequency_max),
            ],
            multiplier: scalar_input(&value.multiplier)?,
            offset: scalar_input(&value.offset)?,
            rate_scale: scalar_input(&value.rate_scale)?,
            proportional: value.proportional,
            window_in_lifetime: value.proportional_window,
            start: value.start,
            end: value.end,
            moves_previous: value.offset_position,
        })),
        S::OscillateScalar(value) if fade_time_unmodified(&value.fade_time) => {
            Operator::OscillateScalar {
                field: scalar_field(value.field)?,
                rate: value.rate,
                frequency: value.frequency,
                phase: value.phase,
                multiplier: value.multiplier,
                start: value.start,
                end: value.end,
                normalized: value.proportional_window,
                proportional: value.proportional,
            }
        }
        _ => return None,
    })
}

/// The attributes that set operators write. Angles are left out, for they are authored in degrees
/// and held in radians.
fn set_field(field: source::Field) -> Option<ScalarField> {
    scalar_field(field).filter(|_| !field.is_angle())
}

/// The attributes a function that measures something may write by `method`. What scales an angle
/// has no unit.
fn scaled_field(field: source::Field, method: source::SetMethod) -> Option<ScalarField> {
    if method.takes_degrees() {
        set_field(field)
    } else {
        scalar_field(field)
    }
}

fn set_method_of(method: source::SetMethod) -> SetMethod {
    match method {
        source::SetMethod::Replace => SetMethod::Replace,
        source::SetMethod::ScaleInitial => SetMethod::ScaleInitial,
        source::SetMethod::AddToInitial => SetMethod::AddToInitial,
        source::SetMethod::RampCurrent => SetMethod::RampCurrent,
        source::SetMethod::ScaleCurrent => SetMethod::ScaleCurrent,
        source::SetMethod::AddToCurrent => SetMethod::AddToCurrent,
        _ => SetMethod::Replace,
    }
}

pub(crate) fn scalar_field(field: source::Field) -> Option<ScalarField> {
    Some(match field {
        source::Field::ALPHA_ALTERNATE => ScalarField::AlphaAlternate,
        source::Field::ALPHA => ScalarField::Alpha,
        source::Field::RADIUS => ScalarField::Radius,
        source::Field::ROLL => ScalarField::Rotation,
        source::Field::ROLL_SPEED => ScalarField::RotationSpeed,
        source::Field::YAW => ScalarField::Yaw,
        source::Field::PITCH => ScalarField::Pitch,
        source::Field::LIFE_DURATION => ScalarField::Lifetime,
        source::Field::TRAIL_LENGTH => ScalarField::TrailLength,
        source::Field::SCRATCH_FLOAT => ScalarField::Scratch(ScratchField::Float),
        source::Field::SCRATCH_FLOAT_1 => ScalarField::Scratch(ScratchField::Float1),
        source::Field::SCRATCH_FLOAT_2 => ScalarField::Scratch(ScratchField::Float2),
        source::Field::SHADER_EXTRA_DATA_1 => ScalarField::Scratch(ScratchField::ShaderData1),
        source::Field::SHADER_EXTRA_DATA_2 => ScalarField::Scratch(ScratchField::ShaderData2),
        source::Field::SEQUENCE_NUMBER => ScalarField::Sequence,
        source::Field::SECOND_SEQUENCE_NUMBER => ScalarField::SecondSequence,
        _ => return None,
    })
}
