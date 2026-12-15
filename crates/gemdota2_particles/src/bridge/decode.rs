//! Keep values the format reader would otherwise reduce to a class name.
//! Normalization is confined to the cook. Runtime instructions never see KV3.

use super::{Operator, PreEmission, attributes};
use crate::{CpIndex, Force, Initializer, ScalarInput, SetMethod, Vec3, geometry::Path};
use heatel::{
    Error, Resource, Result,
    kv3::{Document, Value},
    particle as source,
};
use std::collections::BTreeMap;

#[derive(Clone, Debug)]
pub struct Decoded {
    pub system: source::System,
    pub(super) pre: BTreeMap<usize, PreEmission>,
    pub(super) parent_bursts: BTreeMap<usize, (u32, f32)>,
    pub(super) initializers: BTreeMap<usize, Initializer>,
    pub(super) forces: BTreeMap<usize, Force>,
    pub(super) operators: BTreeMap<usize, Operator>,
    pub(super) ground_orientations: BTreeMap<usize, (CpIndex, CpIndex)>,
    pub(super) shakes: BTreeMap<usize, crate::ScreenShake>,
}

impl From<source::System> for Decoded {
    fn from(system: source::System) -> Self {
        Self {
            system,
            pre: BTreeMap::new(),
            parent_bursts: BTreeMap::new(),
            initializers: BTreeMap::new(),
            forces: BTreeMap::new(),
            operators: BTreeMap::new(),
            ground_orientations: BTreeMap::new(),
            shakes: BTreeMap::new(),
        }
    }
}

impl Decoded {
    pub fn read(resource: &Resource<'_>) -> Result<Self> {
        let document = resource
            .kv3(b"DATA")
            .ok_or_else(|| Error::malformed("vpcf", "missing KV3 DATA block"))??;
        Self::from_document(document)
    }

    pub fn from_document(mut document: Document) -> Result<Self> {
        for key in ["m_PreEmissionOperators", "m_Operators"] {
            normalize_groups(&mut document, key)?;
        }
        let mut decoded = Self::from(source::System::from_document(&document)?);
        let raw = |key: &str| {
            document
                .root
                .get(key)
                .and_then(Value::as_array)
                .unwrap_or_default()
                .iter()
                .filter(|item| {
                    !item
                        .get("m_bDisableOperator")
                        .and_then(Value::as_bool)
                        .unwrap_or(false)
                })
        };
        for (ordinal, (stage, item)) in decoded
            .system
            .pre_emission
            .iter()
            .zip(raw("m_PreEmissionOperators"))
            .enumerate()
        {
            if let source::PreEmission::Unsupported(name) = &stage.class {
                if name == "C_OP_SetControlPointRotation"
                    && let Some(op) = rotation(item)
                {
                    decoded.pre.insert(ordinal, op);
                } else if name == "C_OP_SetCPOrientationToGroundNormal"
                    && let Some(op) = ground_normal_orientation(item)
                {
                    decoded.pre.insert(ordinal, op);
                }
            }
        }
        for (ordinal, (stage, item)) in decoded
            .system
            .emitters
            .iter()
            .zip(raw("m_Emitters"))
            .enumerate()
        {
            if let source::Emitter::Unsupported(name) = &stage.class
                && name == "C_OP_InstantaneousEmitter"
                && number(item, "m_flInitFromKilledParentParticles") == Some(1.)
                && item.get("m_nMaxEmittedPerFrame").is_none()
                && let Some(count) = literal_input(item, "m_nParticlesToEmit", 100.)
                && (0.0..=u32::MAX as f32).contains(&count)
                && count.fract() == 0.
                && let Some(start) = literal_input(item, "m_flStartTime", 0.)
            {
                decoded.parent_bursts.insert(ordinal, (count as u32, start));
            }
        }
        for (ordinal, (stage, item)) in decoded
            .system
            .initializers
            .iter()
            .zip(raw("m_Initializers"))
            .enumerate()
        {
            if let source::Initializer::Unsupported(name) = &stage.class
                && let Some(init) = initializer(name, item)
            {
                decoded.initializers.insert(ordinal, init);
            }
        }
        for (ordinal, (stage, item)) in decoded
            .system
            .forces
            .iter()
            .zip(raw("m_ForceGenerators"))
            .enumerate()
        {
            if let source::Force::Unsupported(name) = &stage.class
                && let Some(f) = force(name, item)
            {
                decoded.forces.insert(ordinal, f);
            }
        }
        for (ordinal, (stage, item)) in decoded
            .system
            .operators
            .iter()
            .zip(raw("m_Operators"))
            .enumerate()
        {
            if let source::Operator::Unsupported(name) = &stage.class {
                if name == "C_OP_SetCPOrientationToGroundNormal"
                    && let Some((input, output)) = ground_normal_cps(item)
                {
                    decoded.ground_orientations.insert(ordinal, (input, output));
                } else if let Some(op) = operator(name, item) {
                    decoded.operators.insert(ordinal, op);
                }
            }
        }
        for (ordinal, (stage, item)) in decoded
            .system
            .renderers
            .iter()
            .zip(raw("m_Renderers"))
            .enumerate()
        {
            if let source::Renderer::Unsupported(name) = &stage.class
                && name == "C_OP_RenderScreenShake"
                && let Some(frequency) = literal(item, "m_flFrequencyScale", 1.)
                && let Some(amplitude) = literal(item, "m_flAmplitudeScale", 1.)
                && let Some(radius) = literal(item, "m_flRadiusScale", 1.)
            {
                decoded.shakes.insert(
                    ordinal,
                    crate::ScreenShake {
                        frequency,
                        amplitude,
                        radius,
                    },
                );
            }
        }
        Ok(decoded)
    }
}

// Build 6997 uses both integers and literal float inputs for child groups.
// PF_TYPE_LITERAL reads m_flLiteralValue regardless of inactive mapping fields,
// like the typed float-input reader. Never truncate a dynamic or fractional group.
fn normalize_groups(document: &mut Document, key: &str) -> Result<()> {
    const FIELD: &str = "m_nChildGroupID";
    let Value::Object(root) = &mut document.root else {
        return Ok(());
    };
    let Some(items) = root.get(key).and_then(Value::as_array) else {
        return Ok(());
    };
    let mut normalized = None;
    for (i, item) in items.iter().enumerate() {
        let Some(group) = item.get(FIELD).and_then(Value::as_object) else {
            continue;
        };
        if item.get("m_bDisableOperator").and_then(Value::as_bool) == Some(true) {
            continue;
        }
        let constant = group
            .get("m_nType")
            .is_none_or(|t| t.as_str() == Some("PF_TYPE_LITERAL"));
        let literal = group
            .get("m_flLiteralValue")
            .map_or(Some(0.), Value::as_f64)
            .filter(|n| constant && n.fract() == 0. && (-1.0..=65536.0).contains(n))
            .ok_or_else(|| {
                Error::malformed("vpcf", "m_nChildGroupID requires an integral literal")
            })?;
        let edited = normalized.get_or_insert_with(|| items.to_vec());
        if let Value::Object(object) = &mut edited[i] {
            object.insert(FIELD, Value::Int(literal as i64));
        }
    }
    if let Some(items) = normalized {
        root.insert(key, Value::Array(items));
    }
    Ok(())
}

fn number(item: &Value, key: &str) -> Option<f32> {
    let n = item.get(key)?.as_f64()? as f32;
    n.is_finite().then_some(n)
}

fn literal_input(item: &Value, key: &str, default: f32) -> Option<f32> {
    let Some(value) = item.get(key) else {
        return Some(default);
    };
    if value.as_object().is_none() {
        return number(item, key);
    }
    if value
        .get("m_nType")
        .is_some_and(|t| t.as_str() != Some("PF_TYPE_LITERAL"))
    {
        return None;
    }
    literal(value, "m_flLiteralValue", 0.)
}

fn literal(item: &Value, key: &str, absent: f32) -> Option<f32> {
    if item.get(key).is_some() {
        number(item, key)
    } else {
        Some(absent)
    }
}

fn vector(item: &Value, key: &str, absent: Vec3) -> Option<Vec3> {
    let Some(raw) = item.get(key) else {
        return Some(absent);
    };
    let [x, y, z] = raw.as_array()? else {
        return None;
    };
    let value = Vec3::new(x.as_f64()? as f32, y.as_f64()? as f32, z.as_f64()? as f32);
    value.is_finite().then_some(value)
}

fn point(item: &Value, key: &str, default: usize) -> Option<CpIndex> {
    CpIndex::new(match item.get(key) {
        Some(index) => index.as_usize()?,
        None => default,
    })
}

fn field(item: &Value, key: &str, default: source::Field) -> Option<source::Field> {
    match item.get(key) {
        Some(value) => source::Field::from_id(value.as_i64()?),
        None => Some(default),
    }
}

fn method(item: &Value) -> Option<SetMethod> {
    match item
        .get("m_nSetMethod")
        .map_or(Some("PARTICLE_SET_REPLACE_VALUE"), Value::as_str)?
    {
        "PARTICLE_SET_REPLACE_VALUE" => Some(SetMethod::Replace),
        "PARTICLE_SET_SCALE_INITIAL_VALUE" => Some(SetMethod::ScaleInitial),
        "PARTICLE_SET_SCALE_CURRENT_VALUE" => Some(SetMethod::ScaleCurrent),
        "PARTICLE_SET_ADD_TO_INITIAL_VALUE" => Some(SetMethod::AddToInitial),
        "PARTICLE_SET_ADD_TO_CURRENT_VALUE" => Some(SetMethod::AddToCurrent),
        "PARTICLE_SET_RAMP_CURRENT_VALUE" => Some(SetMethod::RampCurrent),
        _ => None,
    }
}

fn rotation(item: &Value) -> Option<PreEmission> {
    Some(PreEmission::Rotate {
        cp: point(item, "m_nCP", 0)?,
        axis: vector(item, "m_vecRotAxis", Vec3::Z)?.try_normalize()?,
        rate: number(item, "m_flRotRate")?.to_radians(),
    })
}

/// Source 2 `C_OP_SetCPOrientationToGroundNormal` control-point binding:
/// schema defaults are `m_nCPInput` = 0 and `m_nCPOutput` = 1.
fn ground_normal_cps(item: &Value) -> Option<(CpIndex, CpIndex)> {
    let input = if item.get("m_nCPInput").is_some() {
        point(item, "m_nCPInput", 0)?
    } else {
        point(item, "m_nInputCP", 0)?
    };
    let output = if item.get("m_nCPOutput").is_some() {
        point(item, "m_nCPOutput", 1)?
    } else {
        point(item, "m_nOutputCP", 1)?
    };
    Some((input, output))
}

/// Source 2 `C_OP_SetCPOrientationToGroundNormal`: copies the host-supplied ground-normal
/// orientation from `m_nCPInput` (default 0) onto `m_nCPOutput` (default 1).
fn ground_normal_orientation(item: &Value) -> Option<PreEmission> {
    let (input, output) = ground_normal_cps(item)?;
    Some(PreEmission::SetControlPointOrientation {
        cp: output,
        rotation: [Vec3::ZERO; 2],
        random: false,
        head: Some(input),
        share: ScalarInput::literal(1.0),
        once: false,
    })
}

fn operator(name: &str, item: &Value) -> Option<Operator> {
    let scalar = |key, default| attributes::scalar_field(field(item, key, default)?);
    let input = |high| {
        Some([
            literal(item, "m_flInputMin", 0.)?,
            literal(item, "m_flInputMax", high)?,
        ])
    };
    let output = || {
        Some([
            literal(item, "m_flOutputMin", 0.)?,
            literal(item, "m_flOutputMax", 1.)?,
        ])
    };
    Some(match name {
        "C_OP_DifferencePreviousParticle" if item.get("m_nFieldInput").is_none() => {
            let field = scalar("m_nFieldOutput", source::Field::ALPHA)?;
            let previous = item
                .get("m_bSetPreviousParticle")
                .map_or(Some(false), Value::as_bool)?;
            let (input, output) = (input(1.)?, output()?);
            match method(item)? {
                SetMethod::Replace => Operator::PreviousDistance {
                    field,
                    previous,
                    input,
                    output,
                },
                method => Operator::ScalePreviousDistance {
                    field,
                    previous,
                    input,
                    output,
                    method,
                },
            }
        }
        "C_OP_RemapVisibilityScalar" => Operator::Visibility {
            field: scalar("m_nFieldOutput", source::Field::ALPHA)?,
            radius_field: scalar("m_nFieldInput", source::Field::RADIUS)?,
            radius_scale: literal(item, "m_flRadiusScale", 1.)?,
            input: input(1.)?,
            output: output()?,
        },
        "C_OP_DistanceBetweenCPs" => Operator::ControlDistance {
            start: point(item, "m_nStartCP", 0)?,
            end: point(item, "m_nEndCP", 1)?,
            field: scalar("m_nFieldOutput", source::Field::RADIUS)?,
            input: input(128.)?,
            output: output()?,
            method: method(item)?,
        },
        "C_OP_RotateVector" => Operator::RotateVector {
            field: attributes::vector_field(field(item, "m_nFieldOutput", source::Field::NORMAL)?)?,
            axes: [
                vector(item, "m_vecRotAxisMin", Vec3::Z)?,
                vector(item, "m_vecRotAxisMax", Vec3::Z)?,
            ],
            rates: [
                literal(item, "m_flRotRateMin", 180.)?,
                literal(item, "m_flRotRateMax", 180.)?,
            ]
            .map(f32::to_radians),
            normalize: item
                .get("m_bNormalize")
                .map_or(Some(true), Value::as_bool)?,
        },
        _ => return None,
    })
}

fn initializer(name: &str, item: &Value) -> Option<Initializer> {
    Some(match name {
        "C_INIT_CreateAlongPath" => {
            let params = item.get("m_PathParams")?;
            let mid = params
                .get("m_nMidControlPointNumber")
                .map_or(Some(-1), Value::as_i64)?;
            let path = Path {
                start: point(params, "m_nStartControlPointNumber", 0)?,
                end: point(params, "m_nEndControlPointNumber", 0)?,
                mid: if mid == -1 {
                    None
                } else {
                    Some(CpIndex::new(usize::try_from(mid).ok()?)?)
                },
                offsets: [
                    vector(params, "m_vStartPointOffset", Vec3::ZERO)?,
                    vector(params, "m_vMidPointOffset", Vec3::ZERO)?,
                    vector(params, "m_vEndOffset", Vec3::ZERO)?,
                ],
                midpoint: literal(params, "m_flMidPoint", 0.5)?,
                bulge: literal(params, "m_flBulge", 0.)?,
                bulge_control: u8::try_from(
                    params
                        .get("m_nBulgeControl")
                        .map_or(Some(0), Value::as_usize)?,
                )
                .ok()?
                .min(2),
            };
            Initializer::AlongPath {
                path,
                spread: literal(item, "m_fMaxDistance", 0.)?.max(0.),
            }
        }
        "C_INIT_CreateSpiralSphere" => {
            let control = item.get("m_nOverrideCP").map_or(Some(-1), Value::as_i64)?;
            let radius_cp = if control == -1 {
                None
            } else {
                Some(CpIndex::new(usize::try_from(control).ok()?)?)
            };
            let density = item.get("m_nDensity").map_or(Some(1), Value::as_usize)?;
            Initializer::SpiralSphere {
                origin: point(item, "m_nControlPointNumber", 0)?,
                radius_cp,
                radius: literal(item, "m_flInitialRadius", 1.)?,
                density: u32::try_from(density).ok()?.max(1),
                speed: [
                    literal(item, "m_flInitialSpeedMin", 0.)?,
                    literal(item, "m_flInitialSpeedMax", 0.)?,
                ],
            }
        }
        _ => return None,
    })
}

fn force(name: &str, item: &Value) -> Option<Force> {
    Some(match name {
        "C_OP_TurbulenceForce" => {
            let mut octaves = [(0., Vec3::ZERO); 4];
            for (index, octave) in octaves.iter_mut().enumerate() {
                let scale = literal(
                    item,
                    &format!("m_flNoiseCoordScale{index}"),
                    if index == 0 { 1. } else { 0. },
                )?;
                let amount = vector(
                    item,
                    &format!("m_vecNoiseAmount{index}"),
                    Vec3::splat(1. / (1u32 << index) as f32),
                )?;
                *octave = (scale, amount);
            }
            Force::Turbulence { octaves }
        }
        "C_OP_TimeVaryingForce" => Force::Varying {
            window: [
                literal(item, "m_flStartLerpTime", 0.)?,
                literal(item, "m_flEndLerpTime", 1.)?,
            ],
            start: vector(item, "m_StartingForce", Vec3::ZERO)?,
            end: vector(item, "m_EndingForce", Vec3::ZERO)?,
        },
        _ => return None,
    })
}
