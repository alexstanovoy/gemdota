//! Cook-time references to disclosed unit types and placed map models.
use crate::{
    Error, Result,
    wire::{Reader, Shape, Wire, shape_struct_typed, wire},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct HeroId(u16);
impl HeroId {
    pub const fn new(id: u16) -> Option<Self> {
        if id == 0 { None } else { Some(Self(id)) }
    }
    pub fn value(self) -> u16 {
        self.0
    }
}
impl Shape for HeroId {
    const SHAPE: [u8; 32] = shape_struct_typed("HeroId", &[("0", u16::SHAPE)]);
}

impl Wire for HeroId {
    fn write(&self, out: &mut Vec<u8>) {
        self.0.write(out);
    }
    fn read(input: &mut Reader<'_>) -> crate::wire::Result<Self> {
        Self::new(u16::read(input)?).ok_or(crate::wire::WireError::Invalid("hero id"))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TemplateId {
    pub(crate) digest: [u8; 16],
}
wire!(TemplateId { digest });

impl TemplateId {
    pub fn named(name: &str) -> Self {
        TemplateId {
            digest: *blake3::hash(name.as_bytes())
                .as_bytes()
                .first_chunk()
                .expect("128 bits"),
        }
    }

    /// Verify the disclosed registry key at binding, before any model is displayed.
    pub fn matches(self, name: &str) -> bool {
        self == Self::named(name)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Scale {
    q16: i32,
}
wire!(Scale { q16 });
impl Scale {
    pub const ONE: Self = Self { q16: 1 << 16 };

    pub fn from_q16(q16: i32) -> Result<Self> {
        if q16 <= 0 {
            return Err(Error::Invalid("model scale"));
        }
        Ok(Self { q16 })
    }

    pub const fn q16(self) -> i32 {
        self.q16
    }
}

/// Authored map entity placement. The host selects visible instances.
/// Map origins retain a wider range than gameplay world points. Euler angles
/// are brads, per-axis scales are Q16.16.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Placement {
    pub class: String,
    pub target: String,
    pub origin: [i64; 3],
    pub angles: [u16; 3],
    pub scales: [i32; 3],
    pub skin: String,
    pub body: Option<u64>,
}
wire!(Placement {
    class,
    target,
    origin,
    angles,
    scales,
    skin,
    body
});

impl Placement {
    pub fn world_origin(&self) -> Result<[i32; 3]> {
        let [x, y, z] = self.origin;
        let narrow =
            |v| i32::try_from(v).map_err(|_| Error::Invalid("map origin outside gameplay range"));
        Ok([narrow(x)?, narrow(y)?, narrow(z)?])
    }
}
