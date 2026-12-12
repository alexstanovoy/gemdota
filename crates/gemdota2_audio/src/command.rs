//! The only engine → mixer protocol. Commands carry no file names or device state.
use crate::{GroupId, MixId, Rate, SAMPLE_RATE, Sample, Time, time::UNIT};

macro_rules! id {
    ($($name:ident),*) => {$(
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
        pub struct $name(pub(crate) u32);
        impl $name {
            pub fn index(self)->usize { self.0 as usize }
        }
    )*};
}
id!(EventId, ClipId, BookId, RuleId);

#[derive(Clone, Copy, Default, Debug, Eq, PartialEq)]
pub struct Epoch {
    pub feed: u64,
    pub playout: u64,
}

/// The engine assigns this from public event order, scoped to the feed.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Ord, PartialOrd)]
pub struct Key {
    pub occurrence: u64,
    pub role: u16,
    pub marker: u16,
    pub layer: u16,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub struct VoiceId(pub u64);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ControlId(pub(crate) u64);

/// Side-local handle, never an authoritative entity index.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub struct Subject {
    pub name: u64,
    pub generation: u32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub struct Follow {
    pub subject: Subject,
    pub attachment: u16,
}

/// World coordinates in thousandths of a map unit.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Point(pub [i32; 3]);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Source {
    Listener,
    WorldPoint(Point),
    Follow(Follow),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Header {
    pub epoch: Epoch,
    pub at: Sample,
    pub logical: Time,
    pub sequence: u64,
    pub key: Key,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum End {
    Finished,
    Cancelled,
    Interrupted,
    Stolen,
    Limit,
    VisibilityLost,
    OutOfRange,
    Seek,
    Reset,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Command {
    pub header: Header,
    pub action: Action,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Action {
    Start(Start),
    Stop { id: VoiceId, reason: End, fade: u32 },
    Change { id: VoiceId, gain: Gain, ramp: u32 },
    Control { id: ControlId, millionths: i64 },
    Rate(Rate),
    Mix(MixId),
    Reset(End),
}

/// Linear amplitudes in millionths. Trigger is the stack's pre-bus activity.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Gain {
    pub stereo: [i32; 2],
    pub trigger: u32,
}
impl Gain {
    pub const UNITY: Self = Self {
        stereo: [UNIT as i32; 2],
        trigger: UNIT as u32,
    };
    pub const SILENT: Self = Self {
        stereo: [0; 2],
        trigger: 0,
    };
    pub fn peak(self) -> u32 {
        self.stereo[0]
            .unsigned_abs()
            .max(self.stereo[1].unsigned_abs())
    }
}

/// Exact source phase. The denominator retains both pitch and playout fractions.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Cursor(pub(crate) u128);
const FRAME: u128 = SAMPLE_RATE as u128 * UNIT as u128 * UNIT as u128;
impl Cursor {
    pub const fn at(frame: u32) -> Self {
        Self(frame as u128 * FRAME)
    }
    pub fn frame(self) -> u32 {
        (self.0 / FRAME).min(u128::from(u32::MAX)) as u32
    }
    pub fn micros(self, rate: u32) -> u64 {
        (self.0 * UNIT as u128 / (FRAME * u128::from(rate.max(1)))) as u64
    }
    pub(crate) fn fraction(self) -> u64 {
        (self.0 % FRAME) as u64
    }
    pub(crate) const DENOMINATOR: u64 = FRAME as u64;
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Speech {
    pub speaker: crate::Speaker,
    pub book: BookId,
    pub rule: RuleId,
    pub response: u16,
    pub priority: u8,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Start {
    pub id: VoiceId,
    pub parent: Option<VoiceId>,
    pub event: EventId,
    pub clip: ClipId,
    pub variant: u16,
    pub source: Source,
    pub group: GroupId,
    pub priority: i32,
    pub cursor: Cursor,
    pub rate: u32,
    /// Half-open interval of source frames.
    pub looping: Option<[u32; 2]>,
    pub pitch: Rate,
    /// Linear ramp from onset to gain in domain frames. Stops fade in output frames.
    pub onset: Gain,
    pub gain: Gain,
    pub fade_in: u32,
    pub fade_out: u32,
    pub speech: Option<Speech>,
    pub has_lips: bool,
}

impl Start {
    pub(crate) fn step(self, speed: Rate) -> u128 {
        u128::from(self.rate) * u128::from(self.pitch.0) * u128::from(speed.0)
    }
    pub(crate) fn advance(self, cursor: Cursor, step: u128, frames: u64) -> Cursor {
        let mut n = cursor
            .0
            .saturating_add(step.saturating_mul(u128::from(frames)));
        if let Some([first, end]) = self.looping {
            let start = Cursor::at(first).0;
            let stop = Cursor::at(end).0;
            if n >= stop && stop > start {
                n = start + (n - start) % (stop - start);
            }
        }
        Cursor(n)
    }
    pub fn until_end(self, cursor: Cursor, speed: Rate, frames: u32) -> Option<u64> {
        let step = self.step(speed);
        if step == 0 || self.looping.is_some() {
            return None;
        }
        u64::try_from(Cursor::at(frames).0.saturating_sub(cursor.0).div_ceil(step)).ok()
    }
}
