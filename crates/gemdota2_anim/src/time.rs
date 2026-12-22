//! Time is supplied by the engine. No transport ticks or frame intervals enter a segment.
pub use gemdota2_gpu_types::GameTime;
use std::num::NonZeroU32;

/// A clip interval in microseconds.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct Span(pub u32);

/// Unwrapped clip time, in microseconds with 16 fractional bits.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct Age(u64);

impl Age {
    pub(crate) fn bits(self) -> u64 {
        self.0
    }
    pub const ZERO: Self = Self(0);

    pub fn from_micros(micros: u64) -> Option<Self> {
        micros.checked_mul(1 << 16).map(Self)
    }

    pub(crate) fn rescale(self, from: Span, to: Span) -> Option<Self> {
        if from == to {
            return Some(self);
        }
        if from.0 == 0 {
            return Some(Self::ZERO);
        }
        u64::try_from(u128::from(self.0) * u128::from(to.0) / u128::from(from.0))
            .ok()
            .map(Self)
    }

    pub fn micros(self) -> u64 {
        self.0 >> 16
    }

    /// One-shot completion is distinct from zero at an exact loop boundary.
    pub fn cycle(self, duration: Span, looping: bool) -> Cycle {
        let period = u64::from(duration.0) << 16;
        if period == 0 {
            return if looping { Cycle::ZERO } else { Cycle::END };
        }
        if !looping && self.0 >= period {
            return Cycle::END;
        }
        Cycle(((u128::from(self.0 % period) << 32) / u128::from(period)) as u64)
    }
}

/// Q0.32 plus a distinct exact 1.0.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct Cycle(pub(crate) u64);

impl Cycle {
    pub const ZERO: Self = Self(0);
    pub const END: Self = Self(1 << 32);

    pub const fn fraction(bits: u32) -> Self {
        Self(bits as u64)
    }

    pub const fn bits(self) -> u64 {
        self.0
    }
}

/// Clip microseconds per game microsecond. Retain the integer ratio so an effective
/// point lands exactly on its authored point even for non-binary rates.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rate {
    pub clip: u32,
    pub game: NonZeroU32,
}

impl Rate {
    pub const NORMAL: Self = Self {
        clip: 1,
        game: NonZeroU32::MIN,
    };
    pub const HOLD: Self = Self {
        clip: 0,
        game: NonZeroU32::MIN,
    };

    pub fn ratio(clip: u64, game: u64) -> Option<Self> {
        if game == 0 {
            return None;
        }
        let (mut a, mut b) = (clip, game);
        while b != 0 {
            (a, b) = (b, a % b);
        }
        Some(Self {
            clip: u32::try_from(clip / a).ok()?,
            game: NonZeroU32::new(u32::try_from(game / a).ok()?)?,
        })
    }

    /// Effective point already includes speed. A zero-length phase needs an explicit edge.
    pub fn fit(authored: Span, effective: Span) -> Option<Self> {
        Some(Self {
            clip: authored.0,
            game: NonZeroU32::new(effective.0)?,
        })
    }
}

/// One constant-rate interval. Re-anchor on a reported change of gain or phase.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Timing {
    pub at: GameTime,
    pub age: Age,
    pub rate: Rate,
}

impl Timing {
    /// Last representable instant of the unwrapped age, used to reject an
    /// overflowing GPU sample once per batch without scanning actors per frame.
    pub(crate) fn last_instant(self) -> GameTime {
        if self.rate.clip == 0 {
            return GameTime(i64::MAX);
        }
        let remaining = u128::from(u64::MAX - self.age.bits()) + 1;
        let elapsed =
            (remaining * u128::from(self.rate.game.get()) - 1) / (u128::from(self.rate.clip) << 16);
        GameTime(
            self.at
                .0
                .saturating_add_unsigned(u64::try_from(elapsed).unwrap_or(u64::MAX)),
        )
    }

    pub fn age_at(self, time: GameTime) -> Option<Age> {
        if time < self.at {
            return None;
        }
        let elapsed = time.0.abs_diff(self.at.0);
        let advance = ((u128::from(elapsed) * u128::from(self.rate.clip)) << 16)
            / u128::from(self.rate.game.get());
        self.age
            .0
            .checked_add(u64::try_from(advance).ok()?)
            .map(Age)
    }

    /// Scale both a revealed phase and future progress by the same authored factor.
    pub(crate) fn scaled(self, factor: Rate) -> Option<Self> {
        if factor == Rate::NORMAL {
            return Some(self);
        }
        let age =
            u128::from(self.age.bits()) * u128::from(factor.clip) / u128::from(factor.game.get());
        let rate = Rate::ratio(
            u64::from(self.rate.clip) * u64::from(factor.clip),
            u64::from(self.rate.game.get()) * u64::from(factor.game.get()),
        )?;
        Some(Self {
            at: self.at,
            age: Age(u64::try_from(age).ok()?),
            rate,
        })
    }

    /// Keep the sub-microsecond phase if no new progress was reported.
    pub fn retime(self, at: GameTime, rate: Rate) -> Option<Self> {
        Some(Self {
            at,
            age: self.age_at(at)?,
            rate,
        })
    }

    /// When the segment would have been at this earlier age, had it always played at its rate.
    pub fn passed(self, target: Age) -> Option<GameTime> {
        let since = self.age.0.checked_sub(target.0)?;
        if self.rate.clip == 0 {
            return None;
        }
        let elapsed = u128::from(since) * u128::from(self.rate.game.get())
            / (u128::from(self.rate.clip) << 16);
        self.at
            .0
            .checked_sub_unsigned(u64::try_from(elapsed).ok()?)
            .map(GameTime)
    }

    /// Earliest integral game time at which the segment has reached this age.
    pub fn reaches(self, target: Age) -> Option<GameTime> {
        let remaining = target.0.checked_sub(self.age.0)?;
        if remaining == 0 {
            return Some(self.at);
        }
        if self.rate.clip == 0 {
            return None;
        }
        let elapsed = (u128::from(remaining) * u128::from(self.rate.game.get()))
            .div_ceil(u128::from(self.rate.clip) << 16);
        self.at
            .0
            .checked_add_unsigned(u64::try_from(elapsed).ok()?)
            .map(GameTime)
    }
}

/// Simulator progress units, never a duration. A match defines their scale.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Beats(pub u32);

/// Disclosed progress from the start of a swing or cast, through recovery.
/// Supply the current gain, including any cap, slow or facing penalty, exactly once.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ActionProgress {
    pub elapsed: Beats,
    pub point: Beats,
    pub per_second: Beats,
}

impl ActionProgress {
    /// The point in the original animation maps to the gameplay point. The same
    /// rule handles a cast, an attack and a rate change during either one.
    pub fn timing(self, at: GameTime, authored: Span) -> Option<Timing> {
        if authored.0 == 0 {
            return None;
        }
        let threshold = NonZeroU32::new(self.point.0)?;
        let phase = (u128::from(self.elapsed.0) * u128::from(authored.0)) << 16;
        // Round up by at most one fractional bit so adding the floor of the
        // remaining advance still lands exactly on an integral marker.
        let age = Age(u64::try_from(phase.div_ceil(u128::from(threshold.get()))).ok()?);
        let rate = Rate::ratio(
            u64::from(self.per_second.0) * u64::from(authored.0),
            u64::from(threshold.get()) * 1_000_000,
        )?;
        Some(Timing { at, age, rate })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loop_wrap_and_one_shot_end_differ_at_equality() {
        let period = Span(250_000);
        let age = Age::from_micros(2_220_000_000).unwrap();
        assert_eq!(age.cycle(period, true), Cycle::ZERO);
        assert_eq!(age.cycle(period, false), Cycle::END);
        assert_eq!(
            Age::from_micros(125_000)
                .unwrap()
                .cycle(period, false)
                .bits(),
            1 << 31
        );
    }

    #[test]
    fn signed_start_and_rate_fit_hit_the_exact_point() {
        let timing = Timing {
            at: GameTime(-150_000),
            age: Age::ZERO,
            rate: Rate::fit(Span(400_000), Span(300_000)).unwrap(),
        };
        let point = Age::from_micros(400_000).unwrap();
        assert_eq!(timing.reaches(point), Some(GameTime(150_000)));
        assert_eq!(timing.age_at(GameTime(150_000)), Some(point));
        assert!(timing.age_at(GameTime(149_999)).unwrap() < point);
        assert_eq!(timing.age_at(GameTime(-150_001)), None);
        assert_eq!(Rate::fit(Span(1), Span(0)), None);
    }

    #[test]
    fn hold_and_resume_keep_fractional_progress() {
        let initial = Timing {
            at: GameTime(0),
            age: Age::ZERO,
            rate: Rate::fit(Span(1), Span(2)).unwrap(),
        };
        let target = Age::from_micros(1).unwrap();
        let hold = initial.retime(GameTime(1), Rate::HOLD).unwrap();
        assert_eq!(hold.reaches(target), None);
        let resume = hold.retime(GameTime(123), initial.rate).unwrap();
        assert_eq!(resume.reaches(target), Some(GameTime(124)));
        assert_eq!(resume.age_at(GameTime(124)), Some(target));
    }

    #[test]
    fn progress_with_non_integral_anchor_hits_the_disclosed_point() {
        let progress = ActionProgress {
            elapsed: Beats(100),
            point: Beats(300),
            per_second: Beats(1000),
        };
        assert_eq!(progress.timing(GameTime(5), Span(0)), None);
        let timing = progress.timing(GameTime(5), Span(400_000)).unwrap();
        let release = Age::from_micros(400_000).unwrap();
        assert_eq!(timing.reaches(release), Some(GameTime(200_005)));
        assert_eq!(timing.age_at(GameTime(200_005)), Some(release));
        let held = ActionProgress {
            per_second: Beats(0),
            ..progress
        }
        .timing(GameTime(5), Span(400_000))
        .unwrap();
        assert_eq!(held.rate, Rate::HOLD);
        assert_eq!(held.reaches(release), None);
    }
}
