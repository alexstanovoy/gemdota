//! Semantic keys on the CPU / GPU boundary. A slot can be reused only in a new lifetime.
#![no_std]

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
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
