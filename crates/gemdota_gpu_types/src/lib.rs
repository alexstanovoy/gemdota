#![deny(clippy::float_arithmetic)]
//! Semantic keys on the CPU / GPU boundary. A slot can be reused only in a new lifetime.
#![no_std]

pub mod effects;
pub mod glyph;
pub mod overlay;

pub use effects::GameTime;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct InstanceKey {
    pub slot: u32,
    pub generation: u32,
}

/// Q16.16 map coordinates and a full turn modulo 2^16.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Transform {
    pub xy: [i32; 2],
    pub facing: u16,
}

/// Interpolation is half-open. Equality starts the next record at fraction zero.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FrameHeader {
    pub epoch: u64,
    pub sequence: u64,
    pub tick: u32,
    pub fraction: u16,
}

impl Transform {
    /// Arithmetic shift rounds toward negative infinity. An exact half turn
    /// takes the negative arc. Only angular arithmetic wraps.
    pub fn interpolate(self, end: Self, fraction: u16) -> Self {
        let lerp = |start: i32, finish: i32| {
            let distance = i64::from(finish) - i64::from(start);
            (i64::from(start) + ((distance * i64::from(fraction)) >> 16)) as i32
        };
        let turn = end.facing.wrapping_sub(self.facing) as i16;
        Self {
            xy: [lerp(self.xy[0], end.xy[0]), lerp(self.xy[1], end.xy[1])],
            facing: self.facing.wrapping_add(lerp(0, i32::from(turn)) as u16),
        }
    }
}

/// Registry identity from the authorized observation. No runtime path lookup.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct TemplateId(pub u16);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Instance {
    pub key: InstanceKey,
    pub template: Option<TemplateId>,
    pub transform: Transform,
    pub discontinuity: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SceneChange {
    Spawn(Instance),
    Update(Instance),
    Revoke(InstanceKey),
}
