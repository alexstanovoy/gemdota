//! Version 1. FNV-1a over little endian fields, then SplitMix's final avalanche.
//! Adding a cue never advances the draws of an unrelated occurrence.
use crate::Key;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Seed {
    pub match_id: u64,
    pub perspective: u64,
}

impl Seed {
    pub fn draw(self, key: Key, path: u64, purpose: u64) -> u64 {
        let mut hash = 0xcbf29ce484222325;
        for value in [
            1,
            self.match_id,
            self.perspective,
            key.occurrence,
            u64::from(key.role),
            u64::from(key.marker),
            u64::from(key.layer),
            path,
            purpose,
        ] {
            hash = extend(hash, &value.to_le_bytes());
        }
        hash = (hash ^ (hash >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
        hash = (hash ^ (hash >> 27)).wrapping_mul(0x94d049bb133111eb);
        hash ^ (hash >> 31)
    }
}
pub(crate) fn extend(hash: u64, suffix: &[u8]) -> u64 {
    suffix
        .iter()
        .fold(hash, |n, b| (n ^ u64::from(*b)).wrapping_mul(0x100000001b3))
}
pub(crate) fn select(draw: u64, total: u64) -> u64 {
    ((u128::from(draw) * u128::from(total)) >> 64) as u64
}
