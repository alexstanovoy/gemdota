//! Functions the format reader knows only by name, and the inputs it reads for them. What the
//! authors leave out has the value the engine's own classes start with.

use super::{Operator, PreEmission, attributes, decode, source, stages};
use crate::geometry::{Constraint, Fall, Walls};
use crate::{
    Attribute, BirthRelation, Blend, CpIndex, Curve, Falloff, Flock, Force, Height, Impact,
    Initializer, Keep, Lineage, ModelPlacement, ModelSurface, Neighbor, ParticleEvent, PointLight,
    PointLights, PointVector, Relation, RepeatedTrigger, Repulsion, ScalarInput, ScalarMapping,
    ScalarSource, SetMethod, Signal, SpiralSphere, Spring, Switch, Vec3, VectorCombination,
    VectorExpression, VectorField, VectorInput, VectorMeasure,
};
use decode::{ends, field, literal, literal_input, method, point, vector};
use heatel::kv3::{Document, Object, Value};
use std::sync::Arc;

/// Reads one function of `class` that has these keys, as if a system had it alone.
fn read(list: &'static str, class: &'static str, mut keys: Object) -> Option<source::System> {
    keys.insert("_class", class);
    let mut root = Object::new();
    root.insert(list, Value::Array(vec![keys.into()]));
    let document = Document {
        format: [0; 16],
        root: root.into(),
    };
    source::System::from_document(&document).ok()
}

/// The keys of `item` that a function of another class reads, by the names it has for them.
fn keys(item: &Value, names: &[(&str, &'static str)]) -> Object {
    let mut keys = Object::new();
    for (from, to) in names {
        if let Some(value) = item.get(from) {
            keys.insert(*to, value.clone());
        }
    }
    keys
}

pub(super) fn scalar_input(item: &Value, key: &str, absent: f32) -> Option<ScalarInput> {
    if item.get(key).is_none() {
        return Some(ScalarInput::literal(absent));
    }
    let keys = keys(item, &[(key, "m_InputValue")]);
    match read("m_Operators", "C_OP_SetFloat", keys)?
        .operators
        .pop()?
        .class
    {
        source::Operator::SetFloat { value, .. } => stages::scalar_input(&value),
        _ => None,
    }
}

fn vector_input(item: &Value, key: &str, absent: Vec3) -> Option<VectorInput> {
    if item.get(key).is_none() {
        return Some(VectorInput::Literal(absent));
    }
    let keys = keys(item, &[(key, "m_InputValue")]);
    match read("m_Operators", "C_OP_SetVec", keys)?
        .operators
        .pop()?
        .class
    {
        source::Operator::SetVec { value, .. } => stages::vector_input(&value),
        _ => None,
    }
}

/// A vector that is one constant, whether or not it may be an input.
fn constant(item: &Value, key: &str, absent: Vec3) -> Option<Vec3> {
    if item
        .get(key)
        .is_some_and(|value| value.as_array().is_some())
    {
        return vector(item, key, absent);
    }
    match vector_input(item, key, absent)? {
        VectorInput::Literal(value) => Some(value),
        _ => None,
    }
}

fn flag(item: &Value, key: &str, absent: bool) -> bool {
    item.get(key).and_then(Value::as_bool).unwrap_or(absent)
}

/// The control point of a transform a function reads.
fn frame(item: &Value, key: &str) -> Option<CpIndex> {
    let Some(input) = item.get(key) else {
        return Some(CpIndex::ORIGIN);
    };
    let kind = input.get("m_nType").and_then(Value::as_str);
    if kind.is_some_and(|kind| kind != "PT_TYPE_CONTROL_POINT") {
        return None;
    }
    point(input, "m_nControlPoint", 0)
}

fn scalar_field(item: &Value, key: &str, absent: source::Field) -> Option<crate::ScalarField> {
    attributes::scalar_field(field(item, key, absent)?)
}

fn vector_field(item: &Value, key: &str, absent: source::Field) -> Option<VectorField> {
    attributes::vector_field(field(item, key, absent)?)
}

/// Two numbers put together, and what the result is then mapped to.
fn combined(item: &Value) -> Option<ScalarInput> {
    let names = [
        ("m_nExpression", "m_nExpression"),
        ("m_flInput1", "m_flInput1"),
        ("m_flInput2", "m_flInput2"),
        ("m_flOutputRemap", "m_flOutputRemap"),
    ];
    let expression = expression(keys(item, &names))?;
    let inputs = [&expression.input1, &expression.input2].map(stages::scalar_input);
    let [first, second] = inputs;
    Some(ScalarInput {
        source: ScalarSource::Combined(Box::new((expression.expression, [first?, second?]))),
        mapping: output_remap(&expression)?,
    })
}

fn expression(keys: Object) -> Option<source::ScalarExpressionToCp> {
    const CLASS: &str = "C_OP_SetControlPointFieldToScalarExpression";
    let mut system = read("m_PreEmissionOperators", CLASS, keys)?;
    match system.pre_emission.pop()?.class {
        source::PreEmission::SetControlPointFieldToScalarExpression(expression) => {
            Some(*expression)
        }
        _ => None,
    }
}

fn output_remap(expression: &source::ScalarExpressionToCp) -> Option<ScalarMapping> {
    let remap = expression.output_remap.as_ref();
    remap.map_or(Some(ScalarMapping::Direct), stages::scalar_mapping)
}

/// A number two vectors come to, and what it is then mapped to.
fn measured(item: &Value) -> Option<ScalarInput> {
    let measure = match item.get("m_nExpression").map(Value::as_str) {
        None => VectorMeasure::Dot,
        Some(Some("VECTOR_FLOAT_EXPRESSION_DOTPRODUCT")) => VectorMeasure::Dot,
        Some(Some("VECTOR_FLOAT_EXPRESSION_DISTANCE")) => VectorMeasure::Distance,
        Some(Some("VECTOR_FLOAT_EXPRESSION_DISTANCESQR")) => VectorMeasure::DistanceSquared,
        Some(Some("VECTOR_FLOAT_EXPRESSION_INPUT1_LENGTH")) => VectorMeasure::Length,
        Some(Some("VECTOR_FLOAT_EXPRESSION_INPUT1_LENGTHSQR")) => VectorMeasure::LengthSquared,
        Some(_) => return None,
    };
    let inputs = ["m_vInput1", "m_vInput2"].map(|key| vector_input(item, key, Vec3::ZERO));
    let [first, second] = inputs;
    let remap = expression(keys(item, &[("m_flOutputRemap", "m_flOutputRemap")]))?;
    Some(ScalarInput {
        source: ScalarSource::Measured(Box::new((measure, [first?, second?]))),
        mapping: output_remap(&remap)?,
    })
}

/// Two vectors put together.
fn joined(item: &Value) -> Option<VectorInput> {
    let expression = match item.get("m_nExpression").map(Value::as_str) {
        None => VectorExpression::Add,
        Some(Some(name)) => match name.strip_prefix("VECTOR_EXPRESSION_")? {
            "ADD" => VectorExpression::Add,
            "SUBTRACT" => VectorExpression::Subtract,
            "MUL" => VectorExpression::Multiply,
            "DIVIDE" => VectorExpression::Divide,
            "INPUT_1" => VectorExpression::First,
            "MIN" => VectorExpression::Min,
            "MAX" => VectorExpression::Max,
            "CROSSPRODUCT" => VectorExpression::Cross,
            "LERP" => VectorExpression::Lerp,
            _ => return None,
        },
        Some(None) => return None,
    };
    let inputs = ["m_vInput1", "m_vInput2"].map(|key| vector_input(item, key, Vec3::ZERO));
    let [first, second] = inputs;
    Some(VectorInput::Combined(Box::new(VectorCombination {
        expression,
        inputs: [first?, second?],
        share: scalar_input(item, "m_flLerp", 0.0)?,
        unit: flag(item, "m_bNormalizedOutput", false),
    })))
}

/// A number written into an attribute. The unit of an expression of angles is not known.
fn number_written(item: &Value) -> Option<crate::ScalarField> {
    let output = field(item, "m_nOutputField", source::Field::RADIUS)?;
    attributes::scalar_field(output).filter(|_| !output.is_angle())
}

pub(super) fn operator(name: &str, item: &Value) -> Option<Operator> {
    let whole = ScalarInput::literal(1.0);
    Some(match name {
        "C_OP_SetAttributeToScalarExpression" | "C_OP_SetFloatAttributeToVectorExpression" => {
            Operator::Set {
                field: number_written(item)?,
                method: method(item)?,
                input: if name == "C_OP_SetAttributeToScalarExpression" {
                    combined(item)?
                } else {
                    measured(item)?
                },
                share: 1.0,
            }
        }
        "C_OP_SetVectorAttributeToVectorExpression" => Operator::SetVector {
            field: vector_field(item, "m_nOutputField", source::Field::NORMAL)?,
            method: method(item)?,
            input: joined(item)?,
            share: whole,
        },
        "C_OP_NormalizeVector" if item.get("m_flScale").is_none() => {
            let field = vector_field(item, "m_nFieldOutput", source::Field::POSITION)?;
            Operator::SetVector {
                field,
                method: SetMethod::Replace,
                input: unit(VectorInput::Attribute {
                    field,
                    initial: false,
                    scale: Vec3::ONE,
                }),
                share: whole,
            }
        }
        "C_OP_RemapControlPointDirectionToVector" => Operator::SetVector {
            field: vector_field(item, "m_nFieldOutput", source::Field::POSITION)?,
            method: SetMethod::Replace,
            input: VectorInput::PointDirection {
                cp: point(item, "m_nControlPointNumber", 0)?,
                direction: Vec3::X * literal(item, "m_flScale", 1.0)?,
            },
            share: whole,
        },
        "C_OP_SetUserEvent" => {
            let input = |key| scalar_input(item, key, 0.0);
            let rising = event(item, "m_nRisingEventType", Some(ParticleEvent::User(1)))?;
            Operator::Signal(Box::new(Signal {
                input: input("m_flInput")?,
                rising: (input("m_flRisingEdge")?, rising),
                falling: (
                    input("m_flFallingEdge")?,
                    event(item, "m_nFallingEventType", None)?,
                ),
                is_first: false,
            }))
        }
        "C_OP_PercentageBetweenCPsVector" => Operator::Relation(Relation::Between {
            field: vector_field(item, "m_nFieldOutput", source::Field::COLOR)?,
            start: point(item, "m_nStartCP", 0)?,
            end: point(item, "m_nEndCP", 1)?,
            input: ends(item, "m_flInput", 1.0)?,
            output: [
                vector(item, "m_vecOutputMin", Vec3::ZERO)?,
                vector(item, "m_vecOutputMax", Vec3::ONE)?,
            ],
            radial: flag(item, "m_bRadialCheck", true),
            active: flag(item, "m_bActiveRange", false),
            method: method(item)?,
        }),
        "C_OP_DistanceBetweenTransforms" if !flag(item, "m_bLOS", false) => {
            Operator::ControlDistance {
                start: frame(item, "m_TransformStart")?,
                end: frame(item, "m_TransformEnd")?,
                field: scalar_field(item, "m_nFieldOutput", source::Field::RADIUS)?,
                input: [
                    literal_input(item, "m_flInputMin", 0.0)?,
                    literal_input(item, "m_flInputMax", 128.0)?,
                ],
                output: [
                    literal_input(item, "m_flOutputMin", 0.0)?,
                    literal_input(item, "m_flOutputMax", 1.0)?,
                ],
                method: method(item)?,
            }
        }
        "C_OP_RemapTransformOrientationToYaw" => Operator::PointYaw {
            cp: frame(item, "m_TransformInput")?,
            field: scalar_field(item, "m_nFieldOutput", source::Field::YAW)?,
            offset: literal(item, "m_flRotOffset", 0.0)?.to_radians(),
            strength: literal(item, "m_flSpinStrength", 1.0)?,
        },
        "C_OP_LockToSavedSequentialPathV2"
            if item.get("m_flFadeStart").is_none() && item.get("m_flFadeEnd").is_none() =>
        {
            Operator::LockPath {
                pairs: flag(item, "m_bCPPairs", false),
                path: decode::path(item.get("m_PathParams")?)?,
            }
        }
        "C_OP_CycleScalar" if item.get("m_nCPScale").is_none() => Operator::Set {
            field: scalar_field(item, "m_nDestField", source::Field::ALPHA)?,
            method: method(item)?,
            input: cycle(item)?,
            share: 1.0,
        },
        "C_OP_PlaneCull" => Operator::Relation(Relation::Behind {
            cp: point(item, "m_nPlaneControlPoint", 0)?,
            normal: constant(item, "m_vecPlaneDirection", Vec3::Z)?.try_normalize()?,
            offset: literal(item, "m_flPlaneOffset", 0.0)?,
            local: flag(item, "m_bLocalSpace", false),
        }),
        "C_OP_RemapTransformToVelocity" => Operator::Relation(Relation::Carried {
            cp: frame(item, "m_TransformInput")?,
        }),
        "C_OP_DragRelativeToPlane" => Operator::Relation(Relation::Dragged {
            cp: point(item, "m_nControlPointNumber", 0)?,
            normal: constant(item, "m_vecPlaneNormal", Vec3::Z)?.try_normalize()?,
            drag: literal_input(item, "m_flDragAtPlane", 1.0)?,
            reach: literal_input(item, "m_flFalloff", 1.0)?,
            one_sided: flag(item, "m_bDirectional", true),
        }),
        "C_OP_VelocityMatchingForce"
            if literal(item, "m_flNeighborDistance", -1.0)? < 0.0
                && item.get("m_nCPBroadcast").is_none() =>
        {
            Operator::Flock(Flock {
                direction: literal(item, "m_flDirScale", 0.25)?,
                speed: literal(item, "m_flSpdScale", 0.25)?,
            })
        }
        "C_OP_EndCapDecay" => Operator::EndCapDecay,
        "C_OP_ControlpointLight" => Operator::Lights(Box::new(point_lights(item)?)),
        "C_OP_ColorAdjustHSL" => Operator::ShiftColor {
            by: Box::new([
                scalar_input(item, "m_flHueAdjust", 0.0)?,
                scalar_input(item, "m_flSaturationAdjust", 0.0)?,
                scalar_input(item, "m_flLightnessAdjust", 0.0)?,
            ]),
            is_given: false,
        },
        "C_OP_PinParticleToCP" => pin(item)?,
        "C_OP_RemapTransformVisibilityToScalar" => {
            point_visibility(item, frame(item, "m_TransformInput")?)?
        }
        // What the same function was called before.
        "C_OP_RemapCPVisibilityToScalar" => {
            point_visibility(item, point(item, "m_nControlPoint", 0)?)?
        }
        "C_OP_RemapScalarOnceTimed" => Operator::Switch(Box::new(Switch {
            at: decode::once_at(item)?,
            from: scalar_field(item, "m_nFieldInput", source::Field::ALPHA)?,
            into: scalar_field(item, "m_nFieldOutput", source::Field::RADIUS)?,
            input: ends(item, "m_flInput", 1.0)?,
            output: ends(item, "m_flOutput", 1.0)?,
        })),
        "C_OP_LerpToOtherAttribute" => Operator::Blend(Box::new(blend(item)?)),
        _ => Operator::Neighbor(Box::new(neighbor(name, item)?)),
    })
}

fn point_visibility(item: &Value, cp: CpIndex) -> Option<Operator> {
    Some(Operator::PointVisibility {
        cp,
        radius: literal(item, "m_flRadius", 1.0)?,
        field: scalar_field(item, "m_nFieldOutput", source::Field::RADIUS)?,
        input: ends(item, "m_flInput", 1.0)?,
        output: ends(item, "m_flOutput", 1.0)?,
        method: method(item)?,
    })
}

/// An attribute of either kind.
fn attribute(item: &Value, key: &str, absent: source::Field) -> Option<Attribute> {
    let field = field(item, key, absent)?;
    let scalar = attributes::scalar_field(field).map(Attribute::Scalar);
    scalar.or_else(|| attributes::vector_field(field).map(Attribute::Vector))
}

fn blend(item: &Value) -> Option<Blend> {
    const START: &str = "m_nFieldInputFrom";
    let from = attribute(item, "m_nFieldInput", source::Field::POSITION)?;
    let into = attribute(item, "m_nFieldOutput", source::Field::POSITION)?;
    let start = match field(item, START, source::Field::DISABLED)? {
        source::Field::DISABLED => into,
        named => attribute(item, START, named)?,
    };
    (from.fits(into) && start.fits(into)).then_some(Blend {
        start,
        from,
        into,
        share: scalar_input(item, "m_flInterpolation", 1.0)?,
    })
}

/// Functions that go by the places of particles among all of their system.
fn neighbor(name: &str, item: &Value) -> Option<Neighbor> {
    let input = |key, absent| scalar_input(item, key, absent);
    Some(match name {
        "C_OP_ReadFromNeighboringParticle" => {
            let from = attribute(item, "m_nFieldInput", source::Field::RADIUS)?;
            let into = attribute(item, "m_nFieldOutput", source::Field::RADIUS)?;
            from.fits(into).then_some(Neighbor::Read {
                from,
                into,
                increment: whole(item, "m_nIncrement", 1)?,
                reach: input("m_DistanceCheck", 0.0)?,
                share: input("m_flInterpolation", 1.0)?,
            })?
        }
        "C_OP_PointVectorAtNextParticle" if !flag(item, "m_bPrevious", false) => {
            Neighbor::AimAtNext {
                field: vector_field(item, "m_nFieldOutput", source::Field::NORMAL)?,
                share: input("m_flInterpolation", 1.0)?,
            }
        }
        "C_OP_RemapParticleCountToScalar" => Neighbor::Numbered {
            field: scalar_field(item, "m_nFieldOutput", source::Field::RADIUS)?,
            input: [input("m_nInputMin", 0.0)?, input("m_nInputMax", 1.0)?],
            output: [input("m_flOutputMin", 0.0)?, input("m_flOutputMax", 1.0)?],
            is_within: flag(item, "m_bActiveRange", false),
            method: method(item)?,
        },
        "C_OP_DecayMaintainCount" if whole(item, "m_nSnapshotControlPoint", -1)? < 0 => {
            Neighbor::Keep(Keep {
                count: whole(item, "m_nParticlesToMaintain", 100)?,
                scale: input("m_flScale", 1.0)?,
                delay: literal(item, "m_flDecayDelay", 0.0)?.max(0.0),
                ends_lives: flag(item, "m_bLifespanDecay", true),
                newest_first: flag(item, "m_bKillNewest", false),
            })
        }
        _ => return None,
    })
}

/// The point that stays at a vector of one particle, which vector, and the place of the particle.
pub(super) fn hold(item: &Value) -> Option<(CpIndex, VectorField, usize)> {
    Some((
        point(item, "m_nOutControlPointNumber", usize::MAX)?,
        vector_field(item, "m_nFieldInput", source::Field::POSITION)?,
        usize::try_from(whole(item, "m_nParticleNumber", 0)?).ok()?,
    ))
}

/// Lights take what surrounds them for their colour only in systems the game does not have.
fn point_lights(item: &Value) -> Option<PointLights> {
    let is_sided = flag(item, "m_bUseNormal", false);
    let is_plain = |number: usize| {
        let keys = [
            format!("m_bLightType{number}"),
            format!("m_bLightDynamic{number}"),
        ];
        !keys.iter().any(|key| flag(item, key, false))
    };
    if !(1..=4).all(is_plain) {
        return None;
    }
    let numbers = (1..=4).filter(|number| item.get(&format!("m_LightColor{number}")).is_some());
    let light = |number: usize| {
        let distance = |key: &str, absent| literal(item, &format!("{key}{number}"), absent);
        let half = distance("m_LightFiftyDist", 100.0)?;
        Some(PointLight {
            cp: point(item, &format!("m_nControlPoint{number}"), 0)?,
            offset: vector(item, &format!("m_vecCPOffset{number}"), Vec3::ZERO)?,
            color: decode::color(item, &format!("m_LightColor{number}"))?,
            falloff: Falloff::between(half, distance("m_LightZeroDist", 200.0)?)?,
        })
    };
    Some(PointLights {
        lights: numbers.map(light).collect::<Option<_>>()?,
        kept: literal(item, "m_flScale", 0.0)?,
        no_darker: flag(item, "m_bClampLowerRange", false),
        no_brighter: flag(item, "m_bClampUpperRange", false),
        is_sided,
        half_lambert: flag(item, "m_bUseHLambert", true),
    })
}

/// The direction of a vector.
pub(super) fn unit(own: VectorInput) -> VectorInput {
    VectorInput::Combined(Box::new(VectorCombination {
        expression: VectorExpression::First,
        inputs: [own, VectorInput::Literal(Vec3::ZERO)],
        share: ScalarInput::literal(0.0),
        unit: true,
    }))
}

/// A number that goes from one end to the other in half the time and back in the rest, over and
/// over, or that goes there once.
fn cycle(item: &Value) -> Option<ScalarInput> {
    let start = literal(item, "m_flStartValue", 0.0)?;
    let end = literal(item, "m_flEndValue", 1.0)?;
    let time = literal(item, "m_flCycleTime", 1.0)?.max(f32::EPSILON);
    let once = flag(item, "m_bDoNotRepeatCycle", false);
    let mapping = if once {
        ScalarMapping::Remap {
            input: [0.0, time],
            output: [start, end],
            looped: false,
            bias: None,
        }
    } else {
        let half = time * 0.5;
        let slope = (end - start) / half;
        let keys = [
            [0.0, start, slope, slope],
            [half, end, slope, -slope],
            [time, start, -slope, -slope],
        ];
        let bounds = [start.min(end), start.max(end)];
        ScalarMapping::Curve(Arc::new(Curve::new(&keys, bounds, true)?))
    };
    Some(ScalarInput {
        source: if flag(item, "m_bSynchronizeParticles", false) {
            ScalarSource::SystemAge
        } else {
            ScalarSource::ParticleAge
        },
        mapping,
    })
}

/// None for one that lets go of its particle.
fn pin(item: &Value) -> Option<Operator> {
    let holds = |key: &str, absent: f32| literal_input(item, key, absent) == Some(absent);
    if item.get("m_nPinBreakType").is_some()
        || flag(item, "m_bRetainInitialVelocity", false)
        || !holds("m_flAge", 0.0)
        || !holds("m_flInterpolation", 1.0)
        || item.get("m_nBreakControlPointNumber").is_some()
    {
        return None;
    }
    let selection = item.get("m_nParticleSelection").map(Value::as_str);
    let place = match selection {
        None | Some(Some("PARTICLE_SELECTION_FIRST")) => Some(0),
        Some(Some("PARTICLE_SELECTION_LAST")) => None,
        Some(Some("PARTICLE_SELECTION_NUMBER")) => {
            Some(literal_input(item, "m_nParticleNumber", 0.0)? as u32)
        }
        Some(_) => return None,
    };
    Some(Operator::PinToPoint {
        cp: point(item, "m_nControlPointNumber", 0)?,
        offset: constant(item, "m_vecOffset", Vec3::ZERO)?,
        local: flag(item, "m_bOffsetLocal", true),
        place,
    })
}

/// `version` is that of the system's behaviour, which some functions go by.
/// The names of the ways a status effect lays its picture over a body, by their places.
const DETAIL_MODES: [&str; 6] = [
    "DETAIL_2_COMBO_OFF",
    "DETAIL_2_COMBO_ADD",
    "DETAIL_2_COMBO_ADD_SELF_ILLUM",
    "DETAIL_2_COMBO_MOD2X",
    "DETAIL_2_COMBO_MUL",
    "DETAIL_2_COMBO_CROSSFADE",
];

/// The format reader takes what a status effect leaves out for nothing, which is not the same.
pub(super) fn status_look(item: &Value) -> Option<crate::StatusLook> {
    let number = |key| literal(item, key, -1.0);
    let color = |key| match item.get(key) {
        Some(_) => decode::color(item, key),
        None => Some(Vec3::ZERO),
    };
    let mode = item.get("m_nDetail2Combo").and_then(Value::as_str);
    let mode = mode.and_then(|name| DETAIL_MODES.iter().position(|own| *own == name));
    Some(crate::StatusLook {
        detail_mode: mode.unwrap_or_default() as u32,
        detail_scale: number("m_flDetail2Scale")?,
        detail_turn: number("m_flDetail2Rotation")?,
        detail_weight: number("m_flDetail2BlendFactor")?,
        warp_weight: number("m_flColorWarpIntensity")?,
        environment: number("m_flEnvMapIntensity")?,
        ambient: number("m_flAmbientScale")?,
        specular_scale: number("m_flSpecularScale")?,
        specular_exponent: number("m_flSpecularExponent")?,
        rim_scale: number("m_flRimLightScale")?,
        least_diffuse_warp: number("m_flDiffuseWarpBlendToFull")?,
        least_exponent: number("m_flSpecularExponentBlendToFull")?,
        least_specular: number("m_flSpecularBlendToFull")?,
        least_untinted: number("m_flReflectionsTintByBaseBlendToNone")?,
        least_metal: number("m_flMetalnessBlendToFull")?,
        least_self_illum: number("m_flSelfIllumBlendToFull")?,
        specular: color("m_specularColor")?,
        rim: color("m_rimLightColor")?,
    })
}

pub(super) fn initializer(name: &str, item: &Value, version: i32) -> Option<Initializer> {
    let at_birth = || method(item).filter(|method| *method != SetMethod::RampCurrent);
    Some(match name {
        "C_INIT_SetAttributeToScalarExpression" | "C_INIT_SetFloatAttributeToVectorExpression" => {
            Initializer::Set {
                field: number_written(item)?,
                method: at_birth()?,
                input: if name == "C_INIT_SetAttributeToScalarExpression" {
                    combined(item)?
                } else {
                    measured(item)?
                },
                share: ScalarInput::literal(1.0),
            }
        }
        "C_INIT_SetVectorAttributeToVectorExpression" => Initializer::SetVector {
            field: vector_field(item, "m_nOutputField", source::Field::NORMAL)?,
            method: at_birth()?,
            input: joined(item)?,
            write_previous: false,
        },
        "C_INIT_PositionOffsetToCP" if !flag(item, "m_bLocalCoords", false) => {
            Initializer::SetVector {
                field: VectorField::Position,
                method: SetMethod::AddToCurrent,
                input: VectorInput::ControlPointDelta {
                    cp: point(item, "m_nControlPointNumberEnd", 1)?,
                    from: point(item, "m_nControlPointNumberStart", 0)?,
                },
                write_previous: false,
            }
        }
        "C_INIT_CreateSpiralSphere" => {
            let density = if item.get("m_nDensity").is_some() {
                "m_nDensity"
            } else {
                "m_flDensity"
            };
            Initializer::SpiralSphere(Box::new(SpiralSphere {
                origin: match item.get("m_nControlPointNumber") {
                    Some(_) => point(item, "m_nControlPointNumber", 0)?,
                    None => frame(item, "m_TransformInput")?,
                },
                scales: match item.get("m_nOverrideCP").map_or(Some(-1), Value::as_i64)? {
                    -1 => None,
                    index => Some(CpIndex::new(usize::try_from(index).ok()?)?),
                },
                radius: scalar_input(item, "m_flInitialRadius", 1.0)?,
                density: scalar_input(item, density, 1.0)?,
                by_count: flag(item, "m_bUseParticleCount", false),
                speed: [
                    scalar_input(item, "m_flInitialSpeedMin", 0.0)?,
                    scalar_input(item, "m_flInitialSpeedMax", 0.0)?,
                ],
            }))
        }
        "C_INIT_RemapInitialCPDirectionToRotation" => {
            Initializer::Relation(facing(item, point(item, "m_nCP", 0)?, version)?)
        }
        "C_INIT_RemapInitialTransformDirectionToRotation" => {
            Initializer::Relation(facing(item, frame(item, "m_TransformInput")?, version)?)
        }
        "C_INIT_RemapCPOrientationToRotations" => point_angles(item, point(item, "m_nCP", 0)?)?,
        "C_INIT_RemapTransformOrientationToRotations" => {
            point_angles(item, frame(item, "m_TransformInput")?)?
        }
        "C_INIT_VelocityRadialRandom" if !flag(item, "m_bPerParticleCenter", false) => {
            Initializer::Relation(BirthRelation::Away {
                cp: point(item, "m_nControlPointNumber", 0)?,
                speed: Box::new([
                    scalar_input(item, "m_fSpeedMin", 0.0)?,
                    scalar_input(item, "m_fSpeedMax", 0.0)?,
                ]),
                scale: vector(item, "m_vecLocalCoordinateSystemSpeedScale", Vec3::ONE)?,
                per_frame: flag(item, "m_bIgnoreDelta", false),
            })
        }
        "C_INIT_SetRigidAttachment" => Initializer::Relation(BirthRelation::Attach {
            cp: point(item, "m_nControlPointNumber", 0)?,
            input: vector_field(item, "m_nFieldInput", source::Field::POSITION)?,
            output: vector_field(item, "m_nFieldOutput", source::Field::POSITION_PREVIOUS)?,
            local: flag(item, "m_bLocalSpace", true),
        }),
        "C_INIT_CreateFromCPs" => in_turn(item)?,
        "C_INIT_LifespanFromVelocity" => Initializer::LiveUntilLanded(Fall {
            scale: vector(item, "m_vecComponentScale", Vec3::ONE)?,
            offset: literal(item, "m_flTraceOffset", 0.0)?,
            reach: literal(item, "m_flMaxTraceLength", 1024.0)?,
            remembered: item.get("m_nMaxPlanes").map_or(Some(64), Value::as_usize)?,
        }),
        "C_INIT_CreateFromPlaneCache" => Initializer::CreateWhereLanded {
            bounds: [
                vector(item, "m_vecOffsetMin", Vec3::ZERO)?,
                vector(item, "m_vecOffsetMax", Vec3::ZERO)?,
            ],
            on_normal: flag(item, "m_bUseNormal", false),
        },
        // It copies from what its emitter was told of, whichever event it names itself.
        "C_INIT_InitFromParentKilled" => {
            let field = item
                .get("m_nAttributeToCopy")
                .map_or(Some(0), Value::as_i64)?;
            Initializer::InheritFromParent {
                field: attributes::particle_field(source::Field::from_id(field)?)?,
                scale: 1.0,
                lineage: Lineage::Event,
            }
        }
        "C_INIT_SetHitboxToClosest" => nearest_hitbox(item)?,
        "C_INIT_CreateOnModelAtHeight" => at_height(item)?,
        "C_INIT_InitialVelocityFromHitbox" => Initializer::LeaveBox {
            speed: [
                literal(item, "m_flVelocityMin", 0.0)?,
                literal(item, "m_flVelocityMax", 0.0)?,
            ],
        },
        "C_INIT_InitialRepulsionVelocity" => Initializer::Repulsion(repulsion(item)?),
        "C_INIT_RandomSequence" => weighted_sequence(item)?,
        _ => return None,
    })
}

/// A height that is not forced on its particles does nothing.
fn at_height(item: &Value) -> Option<Initializer> {
    let is_carried = literal_input(item, "m_flHitboxVelocityScale", 0.0)? != 0.0;
    let is_turned = item.get("m_nBiasType").is_some_and(|kind| {
        kind.as_str() != Some("PARTICLE_HITBOX_BIAS_ENTITY")
            && item.get("m_vecDirectionBias").is_some()
    });
    if is_carried || is_turned {
        return None;
    }
    let cp = point(item, "m_nControlPointNumber", 0)?;
    let set = item
        .get("m_HitboxSetName")
        .map_or(Some("default"), Value::as_str)?;
    let from = match usize::try_from(whole(item, "m_nHeightCP", -1)?) {
        Ok(cp) => Some(CpIndex::new(cp)?),
        Err(_) => None,
    };
    let height = Height {
        above: scalar_input(item, "m_flDesiredHeight", 0.0)?,
        from,
        from_water: flag(item, "m_bUseWaterHeight", false),
    };
    Some(Initializer::OnModel(Box::new(ModelPlacement {
        cp,
        surface: if flag(item, "m_bUseBones", false) {
            ModelSurface::Bones
        } else {
            ModelSurface::Hitboxes(set.into())
        },
        selection: ScalarInput::literal(-1.0),
        scale: vector_input(item, "m_vecHitBoxScale", Vec3::ONE)?,
        bias: vector_input(item, "m_vecDirectionBias", Vec3::ZERO)?,
        local: flag(item, "m_bLocalCoords", false).then_some(cp),
        shell: ScalarInput::literal(0.0),
        place: true,
        height: flag(item, "m_bForceZ", false).then_some(height),
    })))
}

/// None for one that looks around itself rather than around a point, or that only moves its
/// particles aside. No stock system has any such.
fn repulsion(item: &Value) -> Option<Repulsion> {
    let others = ["m_bPerParticle", "m_bPerParticleTR", "m_bTranslate"];
    if others.iter().any(|key| flag(item, key, false)) {
        return None;
    }
    let child = usize::try_from(whole(item, "m_nChildCP", -1)?);
    Some(Repulsion {
        cp: point(item, "m_nControlPointNumber", 0)?,
        bounds: [
            vector(item, "m_vecOutputMin", Vec3::ZERO)?,
            vector(item, "m_vecOutputMax", Vec3::ONE)?,
        ],
        reach: literal(item, "m_flTraceLength", 64.0)?,
        is_proportional: flag(item, "m_bProportional", false),
        is_inherited: flag(item, "m_bInherit", false),
        children: match child {
            Ok(cp) => Some((whole(item, "m_nChildGroupID", 0)?, CpIndex::new(cp)?)),
            Err(_) => None,
        },
    })
}

/// The list goes before all else that the function says about sequences.
fn weighted_sequence(item: &Value) -> Option<Initializer> {
    let entry = |entry: &Value| {
        let sequence = u32::try_from(whole(entry, "m_nSequence", 0)?).ok()?;
        let weight = literal(entry, "m_flRelativeWeight", 1.0)?;
        (weight >= 0.0).then_some((sequence, weight))
    };
    let entries = item.get("m_WeightedList")?.as_array()?.iter();
    let sequences: Vec<_> = entries.map(entry).collect::<Option<_>>()?;
    let whole: f32 = sequences.iter().map(|(_, weight)| weight).sum();
    let is_a_sum = whole > 0.0 && whole.is_finite();
    is_a_sum.then_some(Initializer::WeightedSequence {
        sequences: sequences.into(),
        is_linear: flag(item, "m_bLinear", false),
    })
}

/// Gives particles sequences of the model that their system draws by their numbers. The sequences
/// are only known by the names of those at the two ends.
pub(super) fn counted_sequence(name: &str, item: &Value) -> Option<(Initializer, [String; 2])> {
    const LEFT_OUT: [&str; 5] = [
        "m_hModel",
        "m_bModelFromRenderer",
        "m_outputMinName",
        "m_outputMaxName",
        "m_nScaleControlPoint",
    ];
    if name != "C_INIT_RemapParticleCountToNamedModelSequenceScalar"
        || !flag(item, "m_bModelFromRenderer", false)
        || item.get("m_nScaleControlPoint").is_some()
    {
        return None;
    }
    let keys = without(item, &LEFT_OUT)?;
    let mut system = read("m_Initializers", "C_INIT_RemapParticleCountToScalar", keys)?;
    let counted = attributes::initializer(&system.initializers.pop()?.class)?;
    let name = |key: &str| Some(item.get(key)?.as_str()?.to_owned());
    Some((
        counted,
        [name("m_outputMinName")?, name("m_outputMaxName")?],
    ))
}

fn facing(item: &Value, cp: CpIndex, version: i32) -> Option<BirthRelation> {
    let axis = item.get("m_nComponent").map_or(Some(1), Value::as_usize)?;
    let axis = u8::try_from(axis).ok().filter(|axis| *axis < 3)?;
    Some(BirthRelation::Facing {
        cp,
        field: scalar_field(item, "m_nFieldOutput", source::Field::YAW)?,
        offset: literal(item, "m_flOffsetRot", 0.0)?.to_radians(),
        angle: (version > 6).then_some(axis),
        half_turn: version <= 3,
    })
}

fn point_angles(item: &Value, cp: CpIndex) -> Option<Initializer> {
    let plain = !flag(item, "m_bUseQuat", false) && !flag(item, "m_bWriteNormal", false);
    let degrees = vector(item, "m_vecRotation", Vec3::ZERO)?;
    plain.then(|| Initializer::PointAngles {
        cp,
        offset: degrees * std::f32::consts::PI / 180.0,
    })
}

fn in_turn(item: &Value) -> Option<Initializer> {
    let first = point(item, "m_nMinCP", 0)?;
    let last = point(item, "m_nMaxCP", 0)?;
    let step = item.get("m_nIncrement").map_or(Some(1), Value::as_usize)?;
    // One past the last starts over, and so does every one when the last is before the first.
    let room = match last.get().checked_sub(first.get()) {
        Some(span) if step > 0 => span + 1,
        _ => 1,
    };
    Some(Initializer::Relation(BirthRelation::InTurn {
        first,
        step: u8::try_from(step).ok()?,
        room: u8::try_from(room).ok()?,
        count: scalar_input(item, "m_nDynamicCPCount", -1.0)?,
    }))
}

fn nearest_hitbox(item: &Value) -> Option<Initializer> {
    let any = item
        .get("m_nDesiredHitbox")
        .is_none_or(|n| n.as_i64() == Some(-1));
    let moves = [
        "m_bUseBones",
        "m_bUseClosestPointOnHitbox",
        "m_bUpdatePosition",
    ]
    .iter()
    .any(|key| flag(item, key, false));
    if !any || moves {
        return None;
    }
    let set = item
        .get("m_HitboxSetName")
        .map_or(Some("default"), Value::as_str)?;
    Some(Initializer::OnModel(Box::new(ModelPlacement {
        cp: point(item, "m_nControlPointNumber", 0)?,
        surface: ModelSurface::NearestHitbox(set.into()),
        selection: ScalarInput::literal(-1.0),
        scale: vector_input(item, "m_vecHitBoxScale", Vec3::ONE)?,
        bias: VectorInput::Literal(Vec3::ZERO),
        local: None,
        shell: ScalarInput::literal(0.0),
        place: false,
        height: None,
    })))
}

pub(super) fn pre_emission(name: &str, item: &Value) -> Option<PreEmission> {
    Some(match name {
        "C_OP_SetControlPointToVectorExpression" => PreEmission::SetSingleControlPointPosition {
            cp: point(item, "m_nOutputCP", 2)?,
            position: PointVector::Input(Box::new(joined(item)?)),
            relative_to: None,
            once: false,
        },
        "C_OP_SetRandomControlPointPosition"
            if literal_input(item, "m_flInterpolation", 1.0)? == 1.0 =>
        {
            let head = point(item, "m_nHeadLocation", 0)?;
            let every = literal_input(item, "m_flReRandomRate", -1.0)?;
            PreEmission::Scatter {
                cp: point(item, "m_nCP1", 1)?,
                head: (!flag(item, "m_bUseWorldLocation", false)).then_some(head),
                bounds: [
                    vector(item, "m_vecCPMinPos", Vec3::ZERO)?,
                    vector(item, "m_vecCPMaxPos", Vec3::ZERO)?,
                ],
                every: (every > 0.0).then_some(every),
                orient: flag(item, "m_bOrient", false),
            }
        }
        "C_OP_EnableChildrenFromParentParticleCount" => {
            let group = whole(item, "m_nChildGroupID", 0)?;
            let first = item
                .get("m_nFirstChild")
                .map_or(Some(0), Value::as_i64)
                .map(|first| first.max(0) as usize)?;
            PreEmission::EnableChildrenFromParentCount {
                group,
                first,
                count: scalar_input(item, "m_nNumChildrenToEnable", -1.0)?,
                disable_children: flag(item, "m_bDisableChildren", false),
                play_end_cap: flag(item, "m_bPlayEndcapOnStop", true),
                destroy_immediately: flag(item, "m_bDestroyImmediately", false),
            }
        }
        "C_OP_RepeatedTriggerChildGroup" => {
            let input = |key| scalar_input(item, key, 0.0);
            PreEmission::RepeatedTrigger(Box::new(RepeatedTrigger {
                group: whole(item, "m_nChildGroupID", 1)?,
                refire: input("m_flClusterRefireTime")?,
                cluster: input("m_flClusterSize")?,
                cooldown: input("m_flClusterCooldown")?,
                is_limited: flag(item, "m_bLimitChildCount", false),
            }))
        }
        "C_OP_PlayEndCapWhenFinished" => PreEmission::EndWhenFinished {
            on_emission_end: flag(item, "m_bFireOnEmissionEnd", false),
            with_children: flag(item, "m_bIncludeChildren", true),
        },
        // The nearest surface all around is another question, which no stock system asks.
        "C_OP_SetControlPointToImpactPoint" if !flag(item, "m_bTraceToClosestSurface", false) => {
            let direction = constant(item, "m_vecTraceDir", Vec3::ZERO)?;
            let every = literal(item, "m_flUpdateRate", 0.5)?;
            PreEmission::Impact(Box::new(Impact {
                input: point(item, "m_nCPIn", 1)?,
                output: point(item, "m_nCPOut", 1)?,
                direction: (direction != Vec3::ZERO).then_some(direction),
                length: scalar_input(item, "m_flTraceLength", 1024.0)?,
                start_offset: literal(item, "m_flStartOffset", 0.0)?,
                offset: literal(item, "m_flOffset", 0.0)?,
                every: (every >= 0.0).then_some(every),
                is_put_at_end: flag(item, "m_bSetToEndpoint", false),
                stops_at_water: flag(item, "m_bIncludeWater", false),
            }))
        }
        "C_OP_SetControlPointRotation" => {
            let local = item.get("m_nLocalCP").map_or(Some(-1), Value::as_i64)?;
            PreEmission::Rotate {
                cp: point(item, "m_nCP", 0)?,
                axis: constant(item, "m_vecRotAxis", Vec3::Z)?.try_normalize()?,
                rate: literal_input(item, "m_flRotRate", 180.0)?.to_radians(),
                local: match usize::try_from(local) {
                    Ok(point) => Some(CpIndex::new(point)?),
                    Err(_) => None,
                },
            }
        }
        _ => return None,
    })
}

pub(super) fn force(name: &str, item: &Value) -> Option<Force> {
    Some(match name {
        "C_OP_LocalAccelerationForce" if item.get("m_nScaleCP").is_none() => Force::Local {
            cp: point(item, "m_nCP", 0)?,
            push: Box::new(vector_input(item, "m_vecAccel", Vec3::ZERO)?),
        },
        "C_OP_ForceBasedOnDistanceToPlane" => Force::Plane {
            cp: point(item, "m_nControlPointNumber", 0)?,
            normal: vector(item, "m_vecPlaneNormal", Vec3::Z)?,
            reach: [
                literal(item, "m_flMinDist", 0.0)?,
                literal(item, "m_flMaxDist", 1.0)?,
            ],
            push: [
                vector(item, "m_vecForceAtMinDist", Vec3::ZERO)?,
                vector(item, "m_vecForceAtMaxDist", Vec3::ZERO)?,
            ],
            exponent: literal(item, "m_flExponent", 1.0)?,
        },
        "C_OP_ParentVortices" => Force::Vortices {
            axis: vector(item, "m_vecTwistAxis", Vec3::Z)?.try_normalize()?,
            amount: literal(item, "m_flForceScale", 0.0)?,
            flips: flag(item, "m_bFlipBasedOnYaw", false),
        },
        "C_OP_PerParticleForce" => Force::Own {
            amount: Box::new(scalar_input(item, "m_flForceScale", 1.0)?),
            push: Box::new(vector_input(item, "m_vForce", Vec3::ZERO)?),
            cp: match usize::try_from(whole(item, "m_nCP", -1)?) {
                Ok(cp) => Some(CpIndex::new(cp)?),
                Err(_) => None,
            },
        },
        _ => return None,
    })
}

pub(super) fn constraint(name: &str, item: &Value) -> Option<Constraint> {
    let input = |key, absent| scalar_input(item, key, absent);
    Some(match name {
        "C_OP_RopeSpringConstraint" => Constraint::Spring(Box::new(Spring {
            rest: input("m_flRestLength", 1.0)?,
            bounds: [
                input("m_flMinDistance", 0.9)?,
                input("m_flMaxDistance", 1.1)?,
            ],
            speed: literal(item, "m_flAdjustmentScale", 15.0)?,
            length: input("m_flInitialRestingLength", -1.0)?,
        })),
        "C_OP_BoxConstraint"
            if !flag(item, "m_bLocalSpace", false) && !flag(item, "m_bAccountForRadius", false) =>
        {
            Constraint::Walls(Box::new(Walls {
                cp: point(item, "m_nCP", 0)?,
                bounds: [
                    vector_input(item, "m_vecMin", Vec3::ZERO)?,
                    vector_input(item, "m_vecMax", Vec3::ZERO)?,
                ],
            }))
        }
        _ => return None,
    })
}

/// An emitter whose particles are born where something happens to those of the system above.
#[derive(Clone, Debug)]
pub(super) struct EventBirths {
    /// What it would be without them.
    pub(super) steady: source::Emitter,
    pub(super) event: ParticleEvent,
    /// How many of its burst come of each event. None for the one of a steady rate.
    pub(super) share: Option<f32>,
}

pub(super) fn event_births(class: &source::Emitter, item: &Value) -> Option<EventBirths> {
    const SHARE: &str = "m_flInitFromKilledParentParticles";
    const SWITCH: &str = "m_bInitFromKilledParentParticles";
    let source::Emitter::Unsupported(name) = class else {
        return None;
    };
    let (name, share) = match name.as_str() {
        "C_OP_InstantaneousEmitter" if item.get("m_nMaxEmittedPerFrame").is_none() => {
            let share = decode::number(item, SHARE).filter(|share| *share > 0.0)?;
            ("C_OP_InstantaneousEmitter", Some(share))
        }
        "C_OP_ContinuousEmitter" if flag(item, SWITCH, false) => ("C_OP_ContinuousEmitter", None),
        _ => return None,
    };
    let kept = without(
        item,
        &[SHARE, SWITCH, "m_nEventType", "m_flScalePerParentParticle"],
    )?;
    let steady = read("m_Emitters", name, kept)?.emitters.pop()?.class;
    Some(EventBirths {
        steady,
        event: event(item, "m_nEventType", Some(ParticleEvent::Killed))??,
        share,
    })
}

fn whole(item: &Value, key: &str, absent: i32) -> Option<i32> {
    let Some(value) = item.get(key) else {
        return Some(absent);
    };
    let number = value.as_i64().or_else(|| {
        let number = value.as_f64().filter(|number| number.fract() == 0.0);
        number.map(|number| number as i64)
    });
    i32::try_from(number?).ok()
}

/// The event a key names, `absent` where it says nothing. None if it is one nobody tells of.
fn event(item: &Value, key: &str, absent: Option<ParticleEvent>) -> Option<Option<ParticleEvent>> {
    match item.get(key).map(Value::as_str) {
        Some(Some("PARTICLE_EVENT_TYPE_MASK_NONE")) => Some(None),
        Some(name) => ParticleEvent::named(name?).map(Some),
        None => Some(absent),
    }
}

fn without(item: &Value, left_out: &[&str]) -> Option<Object> {
    let keys = item.as_object()?.iter();
    let keys = keys.filter(|(key, _)| !left_out.contains(key));
    Some(
        keys.map(|(key, value)| (key.to_owned(), value.clone()))
            .collect(),
    )
}

/// A steady emitter that gives its rate for each particle of the system above, as the reader has
/// one without that, and how much of it each gives.
pub(super) fn shared_rate(class: &source::Emitter, item: &Value) -> Option<(source::Emitter, f32)> {
    let source::Emitter::Unsupported(name) = class else {
        return None;
    };
    let share = decode::number(item, "m_flScalePerParentParticle").filter(|share| *share > 0.0)?;
    let keys = without(item, &["m_flScalePerParentParticle"])?;
    let steady = (name == "C_OP_ContinuousEmitter").then_some("C_OP_ContinuousEmitter")?;
    let emitter = read("m_Emitters", steady, keys)?.emitters.pop()?.class;
    (!matches!(emitter, source::Emitter::Unsupported(_))).then_some((emitter, share))
}
