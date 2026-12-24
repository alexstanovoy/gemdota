//! The inputs that the format reader has no kind for. All it hands on of those is the name of their
//! kind, so before it reads a system each of them gets itself for that name, as text, and is read
//! here from it by its own keys.
use super::{attributes, undecoded};
use crate::{CpIndex, ScalarInput, ScalarSource, Vec3, VectorInput, VectorMeasure};
use heatel::{
    kv3::{Object, Value, parse_text},
    particle as source,
};

const VECTOR_SIDE: &str = "PF_TYPE_PARTICLE_VECTOR_COMPONENT";
const POINT_DIRECTION: &str = "PVEC_TYPE_CP_RELATIVE_DIR";
const POINT_OFFSET: &str = "PVEC_TYPE_CP_RELATIVE_POSITION";

/// What the kind of `input` has to be named for it to come through. None if the reader knows it, or
/// nobody does.
pub(super) fn name(input: &Value) -> Option<String> {
    let kind = input.get("m_nType")?.as_str()?;
    if ![VECTOR_SIDE, POINT_DIRECTION, POINT_OFFSET].contains(&kind) {
        return None;
    }
    let mut name = String::new();
    write(input, &mut name)?;
    Some(name)
}

/// A number that came through by the `name` of its kind.
pub(super) fn scalar(name: &str) -> Option<ScalarInput> {
    let input = read(name, &[VECTOR_SIDE])?;
    let axis = match number(&input, "m_nVectorComponent")? {
        0 => Vec3::X,
        1 => Vec3::Y,
        2 => Vec3::Z,
        _ => return None,
    };
    let color = i64::from(source::Field::COLOR.id());
    let field = match input.get("m_nVectorAttribute") {
        Some(field) => field.as_i64()?,
        None => color,
    };
    let vector = VectorInput::Attribute {
        field: attributes::vector_field(source::Field::from_id(field)?)?,
        initial: false,
        scale: Vec3::ONE,
    };
    // What becomes of the number is said as for any other.
    let mut other = input;
    other.insert("m_nType", "PF_TYPE_PARTICLE_FLOAT");
    let mapping = undecoded::scalar_input(&Object::from([("of", other)]).into(), "of", 0.)?.mapping;
    let sides = [vector, VectorInput::Literal(axis)];
    Some(ScalarInput {
        source: ScalarSource::Measured(Box::new((VectorMeasure::Dot, sides))),
        mapping,
    })
}

/// A vector that came through by the `name` of its kind.
pub(super) fn vector(name: &str) -> Option<VectorInput> {
    let input = read(name, &[POINT_DIRECTION, POINT_OFFSET])?;
    let point = number(&input, "m_nControlPoint")?;
    let cp = CpIndex::new(point.try_into().ok()?)?;
    if input.get("m_nType")?.as_str()? == POINT_OFFSET {
        let offset = sides(&input, "m_vCPRelativePosition", Vec3::ZERO)?;
        return Some(VectorInput::PointOffset { cp, offset });
    }
    let direction = sides(&input, "m_vCPRelativeDir", Vec3::X)?;
    Some(VectorInput::PointDirection { cp, direction })
}

fn read(name: &str, kinds: &[&str]) -> Option<Object> {
    if !name.starts_with('{') {
        return None;
    }
    let Value::Object(input) = parse_text(name.as_bytes()).ok()?.root else {
        return None;
    };
    let kind = input.get("m_nType")?.as_str()?;
    kinds.contains(&kind).then_some(input)
}

fn number(input: &Object, key: &str) -> Option<i64> {
    input.get(key).map_or(Some(0), Value::as_i64)
}

fn sides(input: &Object, key: &str, absent: Vec3) -> Option<Vec3> {
    let Some(vector) = input.get(key) else {
        return Some(absent);
    };
    let [x, y, z] = vector.as_array()? else {
        return None;
    };
    let side = |side: &Value| side.as_f64().map(|side| side as f32);
    let vector = Vec3::new(side(x)?, side(y)?, side(z)?);
    vector.is_finite().then_some(vector)
}

/// Writes `value` in the text form of the format. None if it has a part that no input has.
fn write(value: &Value, text: &mut String) -> Option<()> {
    match value {
        Value::Null => text.push_str("null"),
        Value::Bool(value) => text.push_str(if *value { "true" } else { "false" }),
        Value::Int(value) => text.push_str(&value.to_string()),
        Value::UInt(value) => text.push_str(&value.to_string()),
        Value::Float(value) if value.is_finite() => text.push_str(&format!("{value:?}")),
        Value::String(value) if !value.contains(['"', '\\', '\n']) => {
            text.push_str(&format!("\"{value}\""));
        }
        Value::Object(members) => {
            text.push_str("{ ");
            for (key, member) in members.iter() {
                text.push_str(&format!("\"{key}\" = "));
                write(member, text)?;
                text.push(' ');
            }
            text.push('}');
        }
        _ => {
            text.push_str("[ ");
            for item in value.as_array()? {
                write(item, text)?;
                text.push_str(", ");
            }
            text.push(']');
        }
    }
    Some(())
}
