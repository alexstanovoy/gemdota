use heatel::{
    Budget, Resource,
    material::{MaterialParameter as Input, Source2Material},
};

use super::{Plan, install::Install};
use crate::{Error, Result};
use gemdota2_assets::{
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
            Input::Dynamic(bytes) => Value::Dynamic(bytes.to_vec()),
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
// `g_tSpecular0..3`). `multiblend.vfx` and `global_lit_simple.vfx` mark
// `g_tSpecular*` with `SrgbRead(true)`. Other parameters are linear data.
fn role(slot: &str) -> Role {
    match slot.trim_end_matches(|ch: char| ch.is_ascii_digit() || ch == '_') {
        "g_tColor" | "g_tDetail" | "g_tCubeMap" | "g_tCubeMapExterior" | "g_tCubeMapInterior"
        | "g_tSkyTexture" | "g_tAlbedo" | "g_tSelfIllum" | "g_tSpecular" => Role::Colour,
        "g_tNormal" | "g_tDetailNormal" => Role::Normal,
        "g_tDiffuseWarp"
        | "g_tFresnelWarp"
        | "g_tFresnelWarpColor"
        | "g_tFresnelWarpRim"
        | "g_tSpecularWarp" => Role::Lookup,
        _ => Role::Data,
    }
}
