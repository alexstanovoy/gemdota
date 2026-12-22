//! A stateless public draw. Changing the encoding, hash or bucket rule changes the version.
use std::num::NonZeroU64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MatchId(pub u64);
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Perspective(pub u32);
/// Viewer-local lifetime, including its generation. Never the hidden owner of a disguise.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InstanceId(pub u64);
/// A disclosed action lifetime or an ordered standalone event.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OccurrenceId(pub u64);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DrawKey {
    pub match_id: MatchId,
    pub perspective: Perspective,
    pub instance: InstanceId,
    pub occurrence: OccurrenceId,
    /// Stable presentation role, independent of the instance pool.
    pub role: u32,
    /// Semantic layer or child path supplied by the hook.
    pub path: u64,
    /// Cycle or birth ordinal, independent of render count.
    pub ordinal: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Purpose(pub u32);

impl Purpose {
    pub const VARIANT: Self = Self(1);
    /// Which of a model's two attacks a swing plays.
    pub const SWING: Self = Self(3);
}

impl DrawKey {
    /// v1 hashes the domain and fields in declaration order, then purpose, little endian,
    /// by FNV-1a-64 followed by the SplitMix64 finalizer. No shared stream.
    pub fn draw(self, purpose: Purpose) -> u64 {
        let mut h = 0xcbf2_9ce4_8422_2325_u64;
        for field in [
            b"DOTAOSS/anim\x01".as_slice(),
            &self.match_id.0.to_le_bytes(),
            &self.perspective.0.to_le_bytes(),
            &self.instance.0.to_le_bytes(),
            &self.occurrence.0.to_le_bytes(),
            &self.role.to_le_bytes(),
            &self.path.to_le_bytes(),
            &self.ordinal.to_le_bytes(),
            &purpose.0.to_le_bytes(),
        ] {
            for &byte in field {
                h = (h ^ u64::from(byte)).wrapping_mul(0x100_0000_01b3);
            }
        }
        h = (h ^ (h >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        h = (h ^ (h >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        h ^ (h >> 31)
    }

    /// Integer bucket in [0,total). Cumulative half-open intervals follow file order.
    pub fn bucket(self, purpose: Purpose, total: NonZeroU64) -> u64 {
        ((u128::from(self.draw(purpose)) * u128::from(total.get())) >> 64) as u64
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn v1_vectors_and_unrelated_draws_are_independent() {
        // Independent byte packing with Python struct.pack('<QIQQIQII', ...).
        let mut key = DrawKey {
            match_id: MatchId(9_107_999_222),
            perspective: Perspective(2),
            instance: InstanceId(0x10027),
            occurrence: OccurrenceId(711),
            role: 4,
            path: 1,
            ordinal: 3,
        };
        assert_eq!(key.draw(Purpose::VARIANT), 0x00d9_fae5_0b0c_a751);
        key.ordinal = 4;
        assert_eq!(key.draw(Purpose(2)), 0x1990_a3a5_76fe_0183);
        assert_eq!(key.draw(Purpose::VARIANT), 0x2598_7eb9_2041_b04c);
        assert_eq!(key.bucket(Purpose::VARIANT, NonZeroU64::new(7).unwrap()), 1);
    }
}
