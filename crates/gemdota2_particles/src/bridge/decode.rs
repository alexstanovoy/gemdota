//! Keep values the format reader would otherwise reduce to a class name.
//! Normalization is confined to the cook. Runtime instructions never see KV3.

use super::{Operator, PreEmission, attributes};
use crate::{CpIndex, Vec3};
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
    pub(super) operators: BTreeMap<usize, Operator>,
}

impl From<source::System> for Decoded {
    fn from(system: source::System) -> Self {
        Self {
            system,
            pre: BTreeMap::new(),
            operators: BTreeMap::new(),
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
            if let source::PreEmission::Unsupported(name) = &stage.class
                && name == "C_OP_SetControlPointRotation"
                && let Some(op) = rotation(item)
            {
                decoded.pre.insert(ordinal, op);
            }
        }
        for (ordinal, (stage, item)) in decoded
            .system
            .operators
            .iter()
            .zip(raw("m_Operators"))
            .enumerate()
        {
            if let source::Operator::Unsupported(name) = &stage.class
                && name == "C_OP_DifferencePreviousParticle"
                && let Some(op) = difference(item)
            {
                decoded.operators.insert(ordinal, op);
            }
        }
        Ok(decoded)
    }
}

// Build 6997 uses both integers and directly mapped literal float inputs for
// child groups. A dynamic input is not a fixed group and must not be rounded.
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
        let literal = group
            .get("m_flLiteralValue")
            .and_then(Value::as_f64)
            .filter(|n| n.fract() == 0. && (-1.0..=65536.0).contains(n));
        if group.get("m_nType").and_then(Value::as_str) != Some("PF_TYPE_LITERAL")
            || group.get("m_nMapType").and_then(Value::as_str) != Some("PF_MAP_TYPE_DIRECT")
            || literal.is_none()
        {
            return Err(Error::malformed(
                "vpcf",
                "m_nChildGroupID requires a direct integral literal",
            ));
        }
        let edited = normalized.get_or_insert_with(|| items.to_vec());
        if let Value::Object(object) = &mut edited[i] {
            object.insert(FIELD, Value::Int(literal.expect("checked literal") as i64));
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

fn rotation(item: &Value) -> Option<PreEmission> {
    let axis = item.get("m_vecRotAxis")?.as_array()?;
    let [x, y, z] = axis else {
        return None;
    };
    let axis =
        Vec3::new(x.as_f64()? as f32, y.as_f64()? as f32, z.as_f64()? as f32).try_normalize()?;
    Some(PreEmission::Rotate {
        cp: CpIndex::new(item.get("m_nCP")?.as_usize()?)?,
        axis,
        rate: number(item, "m_flRotRate")?.to_radians(),
    })
}

fn difference(item: &Value) -> Option<Operator> {
    let field = source::Field::from_id(item.get("m_nFieldOutput")?.as_i64()?)?;
    if field.is_angle() || item.get("m_nFieldInput").is_some() || item.get("m_nSetMethod").is_some()
    {
        return None;
    }
    Some(Operator::PreviousDistance {
        field: attributes::scalar_field(field)?,
        previous: item.get("m_bSetPreviousParticle")?.as_bool()?,
        input: [number(item, "m_flInputMin")?, number(item, "m_flInputMax")?],
        output: [
            number(item, "m_flOutputMin")?,
            number(item, "m_flOutputMax")?,
        ],
    })
}
