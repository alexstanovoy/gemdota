use core::num::NonZeroU64;

/// Signed game microseconds. Paused ticks must pass an unchanged instant.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct GameTime(i64);

impl GameTime {
    pub const fn from_micros(value: i64) -> Self {
        Self(value)
    }
    pub const fn micros(self) -> i64 {
        self.0
    }
}

/// Public occurrence, unique within the dispatcher's current perspective and generation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct EffectId(NonZeroU64);
impl EffectId {
    pub const fn new(value: u64) -> Option<Self> {
        match NonZeroU64::new(value) {
            Some(value) => Some(Self(value)),
            None => None,
        }
    }
    pub const fn get(self) -> u64 {
        self.0.get()
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Start {
    pub at: GameTime,
    pub id: EffectId,
    /// A stable key from the public match, perspective and effect role only.
    pub variation: u64,
    /// Keep the root until explicitly released even if empty.
    pub held: bool,
}
