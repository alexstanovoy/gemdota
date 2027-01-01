use heatel::{
    Budget, Resource,
    material::{MaterialParameter as Input, Source2Material},
};

use super::{Plan, install::Install};
use crate::{Error, Result};
use gemdota_assets::{
    Material,
    material::{Parameter, Value},
    texture::{Class, Role},
};

pub(super) fn read(
    install: &Install,
    resource: &Resource<'_>,
    plan: &mut Plan,
    class: Class,
) -> Result<Material> {
    let data = Source2Material::read(resource, &mut Budget::new(16 << 20))?;
    // The game draws a surface whose wind it cannot find, and so do we.
    let is_there = |(name, input): &(&str, Input<'_>)| match input {
        Input::Texture(path) if is_wind(name) => install.contains_resource(path),
        _ => true,
    };
    let mut convert = |(name, input): (&str, Input<'_>)| {
        let value = match input {
            Input::Int(i) => Value::Int(i),
            Input::Float(f) => Value::Float(f),
            Input::Vector(v) => Value::Vector(v),
            Input::Texture(path) => Value::Texture(plan.texture(path, class, role(name))?),
            Input::String(text) => Value::Text(text.to_owned()),
            Input::Dynamic(code) => settled(code).unwrap_or_else(|| Value::Dynamic(code.to_vec())),
            Input::DynamicTexture(bytes) => Value::DynamicTexture(bytes.to_vec()),
            _ => return Err(Error::Invalid("material parameter type")),
        };
        Ok(Parameter {
            name: name.to_owned(),
            value,
        })
    };
    Ok(Material {
        shader: data.shader_name().to_owned(),
        parameters: data
            .parameters()
            .filter(is_there)
            .map(&mut convert)
            .collect::<Result<_>>()?,
        attributes: data.attributes().map(convert).collect::<Result<_>>()?,
        render_attributes: data.render_attributes_used().map(str::to_owned).collect(),
    })
}

/// Whether an input only sways a surface in the wind. The client has none, so nothing it draws
/// depends on such an input. Any other one has to be there.
fn is_wind(slot: &str) -> bool {
    matches!(slot, "g_tWindMask" | "g_tWindNoise")
}

// Source 2 shader semantics, including indexed terrain inputs (`g_tColor0..3`,
// `g_tSpecular0..3`). What the shaders' own files mark with `SrgbRead(true)` and the client
// samples is a colour: `g_tSpecular*` of `multiblend.vfx` and `global_lit_simple.vfx`, both
// pictures of `ice_surface_dota.vfx`, and the speed of a scrolling surface. The rest is linear data.
fn role(slot: &str) -> Role {
    match slot.trim_end_matches(|ch: char| ch.is_ascii_digit() || ch == '_') {
        "g_tColor"
        | "g_tDetail"
        | "g_tCubeMap"
        | "g_tCubeMapExterior"
        | "g_tCubeMapInterior"
        | "g_tSkyTexture"
        | "g_tAlbedo"
        | "g_tSelfIllum"
        | "g_tSpecular"
        | "g_tColorTranslucency"
        | "g_tEnvironmentMap"
        | "g_tScrollSpeed" => Role::Colour,
        "g_tNormal" | "g_tDetailNormal" => Role::Normal,
        "g_tDiffuseWarp"
        | "g_tFresnelWarp"
        | "g_tFresnelWarpColor"
        | "g_tFresnelWarpRim"
        | "g_tSpecularWarp" => Role::Lookup,
        _ => Role::Data,
    }
}

/// What the code of a parameter comes to in the game if nothing can change it: numbers, and what it
/// has instead of an attribute that is not there, for nothing gives a body any. As in
/// `exists($color) ? $color : float3(0.3, 0.7, 1)`.
fn settled(code: &[u8]) -> Option<Value> {
    use gemdota_assets::material::{ExprFunction, ExprOpcode};
    let short = |at: usize| Some(u16::from_le_bytes(*code.get(at..)?.first_chunk()?));
    let mut numbers = Vec::new();
    let mut vector = None;
    let mut at = 0;
    // Its jumps go on only, so no code has more steps than bytes.
    for _ in 0..code.len() {
        match ExprOpcode::from_byte(*code.get(at)?)? {
            ExprOpcode::Return => {
                return vector.or_else(|| match numbers[..] {
                    [number] => Some(Value::Float(number)),
                    _ => None,
                });
            }
            _ if vector.is_some() => return None,
            ExprOpcode::Float => {
                let bytes = code.get(at + 1..)?.first_chunk()?;
                numbers.push(f32::from_le_bytes(*bytes));
                at += 5;
            }
            // The name of the attribute, and then where to go on if it is there and if not.
            ExprOpcode::Exists if code.get(at + 5) == Some(&(ExprOpcode::Branch as u8)) => {
                at = short(at + 8)?.into();
            }
            ExprOpcode::Jump => at = short(at + 1)?.into(),
            ExprOpcode::Function => {
                let wanted = match ExprFunction::from_u16(short(at + 1)?)? {
                    ExprFunction::Float2 => 2,
                    ExprFunction::Float3 => 3,
                    ExprFunction::Float4 => 4,
                    _ => return None,
                };
                if numbers.len() != wanted {
                    return None;
                }
                let mut all = [0.0; 4];
                all[..wanted].copy_from_slice(&numbers);
                vector = Some(Value::Vector(all));
                at += 3;
            }
            _ => return None,
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn number(value: f32) -> Vec<u8> {
        [&[7][..], &value.to_le_bytes()].concat()
    }

    /// `exists($a) ? $a : float3(0.25, 0.5, 1)`, as the materials of Terrorblade have it.
    fn blue_or_an_attribute() -> Vec<u8> {
        let attribute = [0xE6, 0x16, 0x46, 0x51];
        let told = [&[0x19][..], &attribute, &[2, 36, 0]].concat();
        let own = [number(0.25), number(0.5), number(1.0), vec![6, 0x19, 0]].concat();
        [
            &[0x1F][..],
            &attribute,
            &[4, 10, 0, 18, 0],
            &told,
            &own,
            &[0],
        ]
        .concat()
    }

    #[test]
    fn a_colour_is_that_of_the_material_where_no_attribute_gives_another() {
        let settled = settled(&blue_or_an_attribute());
        assert_eq!(settled, Some(Value::Vector([0.25, 0.5, 1.0, 0.0])));
    }

    #[test]
    fn plain_numbers_are_taken_as_they_are() {
        let alone = [number(3.0), vec![0]].concat();
        assert_eq!(settled(&alone), Some(Value::Float(3.0)));
        let pair = [number(3.0), number(4.0), vec![6, 0x1A, 0, 0]].concat();
        assert_eq!(settled(&pair), Some(Value::Vector([3.0, 4.0, 0.0, 0.0])));
    }

    #[test]
    fn what_changes_with_time_or_ends_too_soon_is_left_as_it_is() {
        // frac(float2(0.2, 0.85) * time())
        let scroll = [
            7, 205, 204, 76, 62, 7, 154, 153, 89, 63, 6, 26, 0, 6, 27, 0, 21, 6, 3, 0, 0,
        ];
        assert_eq!(settled(&scroll), None);
        let whole = blue_or_an_attribute();
        for end in 0..whole.len() {
            assert_eq!(settled(&whole[..end]), None, "cut after {end} bytes");
        }
        // It goes back to its start without an end.
        assert_eq!(settled(&[2, 0, 0]), None);
    }

    #[test]
    fn shader_srgb_slots_are_classified_as_colour() {
        for slot in [
            "g_tColor",
            "g_tColor0",
            "g_tSpecular0",
            "g_tColorTranslucency",
            "g_tEnvironmentMap",
            "g_tScrollSpeed",
        ] {
            assert_eq!(role(slot), Role::Colour, "{slot} should be Role::Colour");
        }
        assert_eq!(role("g_tNormal"), Role::Normal);
        assert_eq!(role("g_tFresnelWarp"), Role::Lookup);
        assert_eq!(role("g_tMasks1"), Role::Data);
    }
}
