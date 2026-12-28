//! The same ordered shader parameters for every pass, including authored
//! switches, attributes and dynamic expression bytecode.
use crate::{
    AssetKey, AssetState, Assets, Error, Link, MissingReason, Pack, Result, Texture, Tier,
    schema::Id,
    wire::{wire, wire_enum},
};

/// Source 2 material dynamic-expression VM opcodes (`VMat` bytecode).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum ExprOpcode {
    Return = 0x00,
    Jump = 0x02,
    Branch = 0x04,
    Function = 0x06,
    Float = 0x07,
    Add = 0x13,
    Subtract = 0x14,
    Multiply = 0x15,
    Divide = 0x16,
    Negate = 0x18,
    ReadVariable = 0x19,
    Exists = 0x1F,
}

impl ExprOpcode {
    #[must_use]
    pub const fn from_byte(byte: u8) -> Option<Self> {
        match byte {
            0x00 => Some(Self::Return),
            0x02 => Some(Self::Jump),
            0x04 => Some(Self::Branch),
            0x06 => Some(Self::Function),
            0x07 => Some(Self::Float),
            0x13 => Some(Self::Add),
            0x14 => Some(Self::Subtract),
            0x15 => Some(Self::Multiply),
            0x16 => Some(Self::Divide),
            0x18 => Some(Self::Negate),
            0x19 => Some(Self::ReadVariable),
            0x1F => Some(Self::Exists),
            _ => None,
        }
    }
}

/// Source 2 material dynamic-expression VM built-in function indices.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u16)]
pub enum ExprFunction {
    Frac = 0x03,
    Float4 = 0x18,
    Float3 = 0x19,
    Float2 = 0x1A,
    Time = 0x1B,
}

impl ExprFunction {
    #[must_use]
    pub const fn from_u16(code: u16) -> Option<Self> {
        match code {
            0x03 => Some(Self::Frac),
            0x18 => Some(Self::Float4),
            0x19 => Some(Self::Float3),
            0x1A => Some(Self::Float2),
            0x1B => Some(Self::Time),
            _ => None,
        }
    }
}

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

wire_enum!(Value {
    0 => Int(v),
    1 => Float(v),
    2 => Vector(v),
    3 => Texture(v),
    4 => Text(v),
    5 => Dynamic(v),
    6 => DynamicTexture(v),
});

impl Material {
    pub fn texture(&self, slot: &str) -> Option<Link<Texture>> {
        self.parameters.iter().rev().find_map(|p| match p.value {
            Value::Texture(link) if p.name == slot => Some(link),
            _ => None,
        })
    }

    pub fn flag(&self, name: &str) -> Option<bool> {
        self.int(name).map(|number| number != 0)
    }

    #[must_use]
    pub fn int(&self, name: &str) -> Option<i64> {
        self.parameters.iter().rev().find_map(|p| match p.value {
            Value::Int(number) if p.name == name => Some(number),
            _ => None,
        })
    }

    #[must_use]
    pub fn scalar(&self, name: &str) -> Option<f32> {
        self.parameters.iter().rev().find_map(|p| match p.value {
            Value::Float(number) if p.name == name => Some(number),
            _ => None,
        })
    }

    /// The token of the variable that whoever draws with it tells this parameter by. None for one
    /// that is reckoned from what it is told.
    #[must_use]
    pub fn variable(&self, name: &str) -> Option<u32> {
        const READ: u8 = ExprOpcode::ReadVariable as u8;
        const END: u8 = ExprOpcode::Return as u8;
        self.parameters.iter().rev().find_map(|p| match p.value {
            Value::Dynamic(ref code) if p.name == name => match code[..] {
                [READ, a, b, c, d, END] => Some(u32::from_le_bytes([a, b, c, d])),
                _ => None,
            },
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
