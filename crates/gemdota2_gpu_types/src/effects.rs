use core::num::NonZeroU64;

/// Signed presented game microseconds (zero at horn). Paused ticks must pass an unchanged instant.
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct GameTime(pub i64);

impl GameTime {
    #[must_use]
    pub const fn from_micros(value: i64) -> Self {
        Self(value)
    }
    #[must_use]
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

/// Particle quad orientation (`ParticleOrientationChoiceList_t`).
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[derive(Clone, Copy, Debug, Default, Eq, Hash, Ord, PartialEq, PartialOrd)]
#[repr(u8)]
pub enum SpriteOrientation {
    /// Facing the camera in clip space.
    #[default]
    Screen = 0,
    /// Facing the camera, rotated around world Z.
    ScreenZ = 1,
    /// Lying flat in the world XY plane (normal = +Z).
    WorldZ = 2,
    /// Oriented perpendicular to each particle's authored normal vector.
    ParticleNormal = 3,
    /// Facing the camera, rotated around each particle's authored normal vector.
    ScreenToNormal = 4,
    /// Closed-loop ribbon connecting consecutive particles in a span, aligned to each particle's normal.
    RopeNormalLoop = 5,
    /// Closed-loop ribbon connecting consecutive particles in a span, facing the camera.
    RopeCameraLoop = 6,
}
