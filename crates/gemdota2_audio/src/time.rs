//! One integer clock map per playout epoch. A sample counts stereo frames.
use std::num::NonZeroU32;

use crate::SAMPLE_RATE;

pub(crate) const UNIT: i64 = 1_000_000;

#[derive(Clone, Copy, Default, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub struct Sample(pub u64);

/// Signed gameplay time in millionths of a 48 kHz sample, including prehorn.
#[derive(Clone, Copy, Default, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub struct AudioTime(pub(crate) i128);

impl AudioTime {
    /// Absolute game tick and Q0.16 phase, relative to the same anchor as the clock.
    pub fn ticks(tick: i64, phase: u16, hz: NonZeroU32) -> Self {
        let ticks = i128::from(tick) * 65536 + i128::from(phase);
        Self(
            (ticks * i128::from(SAMPLE_RATE) * i128::from(UNIT))
                .div_euclid(i128::from(hz.get()) * 65536),
        )
    }
    pub fn micros(us: i64) -> Self {
        Self(i128::from(us) * i128::from(SAMPLE_RATE))
    }
    /// Whole microseconds, rounded down.
    pub fn as_micros(self) -> i64 {
        let us = self.0.div_euclid(i128::from(SAMPLE_RATE));
        us.clamp(i128::from(i64::MIN), i128::from(i64::MAX)) as i64
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Time {
    Game(AudioTime),
    Ui(Sample),
}

impl Time {
    #[must_use]
    pub fn offset(self, frames: u64) -> Self {
        match self {
            Self::Game(t) => Self::Game(AudioTime(t.0 + i128::from(frames) * i128::from(UNIT))),
            Self::Ui(t) => Self::Ui(Sample(t.0.saturating_add(frames))),
        }
    }
}

/// Gameplay samples advanced per output sample, in millionths.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Rate(pub(crate) u32);
impl Rate {
    pub const NORMAL: Self = Self(UNIT as u32);
    pub const PAUSED: Self = Self(0);
    pub const fn from_millionths(value: u32) -> Self {
        Self(value)
    }
    pub const fn millionths(self) -> u32 {
        self.0
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Clock {
    anchor: Sample,
    game: AudioTime,
    pub(crate) rate: Rate,
}
impl Default for Clock {
    fn default() -> Self {
        Self::new(Sample(0), AudioTime::default(), Rate::NORMAL)
    }
}
impl Clock {
    pub fn new(anchor: Sample, game: AudioTime, rate: Rate) -> Self {
        Self { anchor, game, rate }
    }
    pub fn game_at(self, at: Sample) -> AudioTime {
        let frames = i128::from(at.0) - i128::from(self.anchor.0);
        AudioTime(self.game.0 + frames * i128::from(self.rate.0))
    }
    /// Map through this segment only. Future game deadlines stay pending during pause.
    pub fn sample(self, at: Time) -> Option<Sample> {
        let t = match at {
            Time::Game(t) => t,
            Time::Ui(s) => return Some(s),
        };
        if self.rate == Rate::PAUSED {
            return None;
        }
        let delta = (t.0 - self.game.0).div_euclid(i128::from(self.rate.0));
        Some(Sample(
            (i128::from(self.anchor.0) + delta).clamp(0, i128::from(u64::MAX)) as u64,
        ))
    }
    pub fn set_rate(&mut self, at: Sample, rate: Rate) {
        *self = Self::new(at, self.game_at(at), rate);
    }
}
