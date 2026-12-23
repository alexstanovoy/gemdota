//! The arithmetic decoder all of a VP8 frame is read with (RFC 6386, 7).

/// Reads bits by how likely each is to be zero. Past the end of its bytes it reads zeros, as the
/// standard wants.
pub struct Bits<'a> {
    bytes: core::slice::Iter<'a, u8>,
    value: u64,
    /// One less than the width of the interval.
    range: u32,
    /// How many bits of `value` are left beyond the eight that are compared.
    spare: i32,
}

impl<'a> Bits<'a> {
    pub fn new(bytes: &'a [u8]) -> Self {
        Self {
            bytes: bytes.iter(),
            value: 0,
            range: 254,
            spare: -8,
        }
    }

    /// Whether the next bit is one, where `chance` of 256 are for zero.
    pub fn bit(&mut self, chance: u8) -> bool {
        while self.spare < 0 {
            let byte = self.bytes.next().copied().unwrap_or(0);
            self.value = self.value << 8 | u64::from(byte);
            self.spare += 8;
        }
        let split = (self.range * u32::from(chance)) >> 8;
        let is_one = (self.value >> self.spare) as u32 > split;
        let range = if is_one {
            self.value -= u64::from(split + 1) << self.spare;
            self.range - split
        } else {
            split + 1
        };
        let shift = range.leading_zeros() - 24;
        self.range = (range << shift) - 1;
        self.spare -= shift as i32;
        is_one
    }

    pub fn flag(&mut self) -> bool {
        self.bit(128)
    }

    pub fn number(&mut self, bits: u32) -> u32 {
        (0..bits).fold(0, |number, _| number << 1 | u32::from(self.flag()))
    }

    /// A number of so many bits and its sign.
    pub fn signed(&mut self, bits: u32) -> i32 {
        let number = self.number(bits) as i32;
        if self.flag() { -number } else { number }
    }

    /// A signed number that is only there after a flag.
    pub fn optional(&mut self, bits: u32) -> Option<i32> {
        self.flag().then(|| self.signed(bits))
    }
}
