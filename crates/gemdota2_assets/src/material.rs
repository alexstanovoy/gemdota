//! The same ordered shader parameters for every pass, including authored
//! switches, attributes and dynamic expression bytecode.
use crate::{
    AssetKey, AssetState, Assets, Error, Link, MissingReason, Pack, Result, Texture, Tier,
    schema::Id,
    wire::{Reader, Shape, Wire, shape_enum, wire},
};

#[derive(Clone, Debug, PartialEq)]
pub struct Material {
    pub shader: String,
    pub parameters: Vec<Parameter>,
    pub attributes: Vec<Parameter>,
    pub render_attributes: Vec<String>,
}
wire!(Material {
    shader,
    parameters,
    attributes,
    render_attributes
});

#[derive(Clone, Debug, PartialEq)]
pub struct Parameter {
    pub name: String,
    pub value: Value,
}
wire!(Parameter { name, value });

#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Int(i64),
    Float(f32),
    Vector([f32; 4]),
    Texture(Link<Texture>),
    Text(String),
    Dynamic(Vec<u8>),
    DynamicTexture(Vec<u8>),
}

impl Shape for Value {
    const SHAPE: [u8; 32] = shape_enum(
        "material::Value",
        &[
            ("Int", 0, i64::SHAPE),
            ("Float", 1, f32::SHAPE),
            ("Vector", 2, <[f32; 4]>::SHAPE),
            ("Texture", 3, Link::<Texture>::SHAPE),
            ("Text", 4, String::SHAPE),
            ("Dynamic", 5, Vec::<u8>::SHAPE),
            ("DynamicTexture", 6, Vec::<u8>::SHAPE),
        ],
    );
}

impl Wire for Value {
    fn write(&self, out: &mut Vec<u8>) {
        match self {
            Self::Int(v) => {
                out.push(0);
                v.write(out);
            }
            Self::Float(v) => {
                out.push(1);
                v.write(out);
            }
            Self::Vector(v) => {
                out.push(2);
                v.write(out);
            }
            Self::Texture(v) => {
                out.push(3);
                v.write(out);
            }
            Self::Text(v) => {
                out.push(4);
                v.write(out);
            }
            Self::Dynamic(v) => {
                out.push(5);
                v.write(out);
            }
            Self::DynamicTexture(v) => {
                out.push(6);
                v.write(out);
            }
        }
    }
    fn read(input: &mut Reader<'_>) -> crate::wire::Result<Self> {
        match u8::read(input)? {
            0 => Ok(Self::Int(Wire::read(input)?)),
            1 => Ok(Self::Float(Wire::read(input)?)),
            2 => Ok(Self::Vector(Wire::read(input)?)),
            3 => Ok(Self::Texture(Wire::read(input)?)),
            4 => Ok(Self::Text(Wire::read(input)?)),
            5 => Ok(Self::Dynamic(Wire::read(input)?)),
            6 => Ok(Self::DynamicTexture(Wire::read(input)?)),
            _ => Err(crate::wire::WireError::Invalid("material parameter")),
        }
    }
}

impl Material {
    pub fn texture(&self, slot: &str) -> Option<Link<Texture>> {
        self.parameters.iter().rev().find_map(|p| match p.value {
            Value::Texture(link) if p.name == slot => Some(link),
            _ => None,
        })
    }

    pub fn flag(&self, name: &str) -> Option<bool> {
        self.parameters.iter().rev().find_map(|p| match p.value {
            Value::Int(i) if p.name == name => Some(i != 0),
            _ => None,
        })
    }

    pub(crate) fn validate(&self, _: Tier) -> Result<Vec<Id>> {
        if self.shader.is_empty()
            || self.shader.len() > 256
            || self
                .parameters
                .len()
                .saturating_add(self.attributes.len())
                .saturating_add(self.render_attributes.len())
                > 8192
        {
            return Err(Error::Invalid("material header"));
        }
        let mut links = Vec::new();
        for param in self.parameters.iter().chain(&self.attributes) {
            if param.name.is_empty() || param.name.len() > 256 {
                return Err(Error::Invalid("parameter name"));
            }
            match &param.value {
                Value::Float(v) if !v.is_finite() => return Err(Error::Invalid("material scalar")),
                Value::Vector(v) if v.iter().any(|x| !x.is_finite()) => {
                    return Err(Error::Invalid("material vector"));
                }
                Value::Texture(link) => links.push(link.id()),
                _ => (),
            }
        }
        Ok(links)
    }
}

impl Assets {
    /// Resolve once at a loading event. A surface with an absent binding has
    /// zero coverage, even if the shader and every other input are resident.
    pub fn surface(&self, pack: &Pack, key: AssetKey<Material>) -> AssetState<'_, Material> {
        let state = self.get(key);
        let AssetState::Ready(material) = state else {
            return state;
        };
        if pack.graph() != key.graph {
            return AssetState::Missing(MissingReason::ForeignGraph);
        }
        let mut pending = false;
        for param in &material.parameters {
            if let Value::Texture(link) = param.value {
                match self.get(pack.key(link).expect("validated dependency")) {
                    AssetState::Missing(reason) => return AssetState::Missing(reason),
                    AssetState::Pending => pending = true,
                    AssetState::Ready(_) => (),
                }
            }
        }
        if pending { AssetState::Pending } else { state }
    }
}
