//! The random numbers of the game: what it scatters by a fixed seed comes out as it does there.
//! A Park-Miller generator whose numbers are shuffled, after Numerical Recipes.
use super::math::{fmul, mix};

const TABLE: usize = 32;
const FACTOR: i32 = 16_807;
const MODULUS: i32 = i32::MAX;
const QUOTIENT: i32 = 127_773;
const REMAINDER: i32 = 2_836;
const PER_SLOT: i32 = 1 + (MODULUS - 1) / TABLE as i32;
const INV_MODULUS: f64 = 1.0 / MODULUS as f64;
/// The greatest number under one that it gives.
const TOP: f64 = 1.0 - 1.2e-7;

pub(super) struct RandomStream {
    state: i32,
    last: i32,
    table: [i32; TABLE],
}

impl RandomStream {
    pub(super) fn new(seed: i32) -> Self {
        let mut stream = Self {
            state: seed.saturating_abs().max(1),
            last: 0,
            table: [0; TABLE],
        };
        // The first eight only warm it up.
        for _ in 0..8 {
            stream.step();
        }
        for slot in (0..TABLE).rev() {
            stream.step();
            stream.table[slot] = stream.state;
        }
        stream.last = stream.table[0];
        stream
    }

    fn step(&mut self) {
        let whole = self.state / QUOTIENT;
        let next = FACTOR * (self.state - whole * QUOTIENT) - REMAINDER * whole;
        self.state = if next < 0 { next + MODULUS } else { next };
    }

    fn next(&mut self) -> i32 {
        self.step();
        let slot = (self.last / PER_SLOT) as usize % TABLE;
        self.last = std::mem::replace(&mut self.table[slot], self.state);
        self.last
    }

    pub(super) fn float(&mut self, least: f64, most: f64) -> f64 {
        let share = fmul(f64::from(self.next()), INV_MODULUS).min(TOP);
        mix(least, most, share)
    }

    /// One of the whole numbers from `least` to `most`, both of them included.
    pub(super) fn int(&mut self, least: i32, most: i32) -> i32 {
        let count = most.saturating_sub(least).saturating_add(1);
        if count <= 1 {
            return least;
        }
        // What would favour the lower numbers is drawn again.
        let fair = i32::MAX - (1_u32 << 31).rem_euclid(count as u32) as i32;
        loop {
            let number = self.next();
            if number <= fair {
                return least + number % count;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_stream_is_the_one_every_public_build_of_the_engine_has() {
        // Park and Miller: from 1 the ten thousandth number is 1043618065.
        let mut plain = RandomStream {
            state: 1,
            last: 0,
            table: [0; TABLE],
        };
        (0..10_000).for_each(|_| plain.step());
        assert_eq!(plain.state, 1_043_618_065);
    }

    #[test]
    fn numbers_stay_between_their_bounds_and_reach_both() {
        let mut stream = RandomStream::new(123_456);
        let drawn: std::collections::BTreeSet<_> = (0..200).map(|_| stream.int(3, 6)).collect();
        assert_eq!(drawn.into_iter().collect::<Vec<_>>(), [3, 4, 5, 6]);
        assert!((0..200).all(|_| (-0.5..0.5).contains(&stream.float(-0.5, 0.5))));
    }
}
