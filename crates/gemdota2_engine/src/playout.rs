//! Nominal stream pacing. Match time is a separate, signed observation on a record.
//! Internally a tick has 10^9 parts, so multiplying nanoseconds by Hz is exact.
use crate::clock::{Duration, Instant};
use alloc::{collections::VecDeque, vec::Vec};
use core::num::NonZeroU16;

const TICK: i64 = 1_000_000_000;
const MS: i64 = TICK / 1000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TimingError {
    UnsupportedRate(u16),
    OutOfOrder,
    Late,
    NoBaseline,
    Exhausted,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TickRate(NonZeroU16);

impl TickRate {
    pub fn announced(info: &dotaoss_proto::MatchInfo) -> Result<Self, TimingError> {
        Self::checked(info.tick_rate)
    }

    #[cfg(feature = "snapshot")]
    pub fn synthetic(hz: u16) -> Result<Self, TimingError> {
        Self::checked(hz)
    }

    fn checked(hz: u16) -> Result<Self, TimingError> {
        NonZeroU16::new(hz)
            .filter(|n| (10..=240).contains(&n.get()))
            .map(Self)
            .ok_or(TimingError::UnsupportedRate(hz))
    }

    pub fn hz(self) -> u16 {
        self.0.get()
    }

    fn scale(self, nanos: i64) -> i64 {
        i64::from(self.hz()) * nanos
    }

    pub fn time_of(self, tick: Tick) -> Duration {
        Duration::from_nanos((tick.units() / i64::from(self.hz())) as u64)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Tick(u32);

impl Tick {
    pub const fn from_record(tick: u32) -> Self {
        Self(tick)
    }
    pub fn index(self) -> u32 {
        self.0
    }
    fn units(self) -> i64 {
        i64::from(self.0) * TICK
    }
}

/// A nominal location in the delivered stream. Has no knowledge of the horn or pauses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StreamTime {
    units: i64,
    rate: TickRate,
}

impl StreamTime {
    fn checked(units: i64, rate: TickRate) -> Result<Self, TimingError> {
        if units / TICK > i64::from(u32::MAX) {
            return Err(TimingError::Exhausted);
        }
        Ok(Self {
            units: units.max(0),
            rate,
        })
    }

    pub fn tick(self) -> Tick {
        Tick((self.units / TICK) as u32)
    }
    pub(crate) fn phase(self) -> i64 {
        self.units % TICK
    }
    pub fn fraction(self) -> u16 {
        ((self.phase() << 16) / TICK) as u16
    }
    pub fn nanos_since_start(self) -> u64 {
        (self.units / i64::from(self.rate.hz())) as u64
    }
}

#[derive(Debug, Clone, Copy)]
struct Segment {
    at: Instant,
    start: i64,
    cap: i64,
    correction: i64,
    catching_up: bool,
}

impl Segment {
    fn sample(self, at: Instant, rate: TickRate) -> Result<i64, TimingError> {
        let elapsed = at.since(self.at).map_err(|_| TimingError::Late)?.nanos();
        // Even the slowest slew has reached the cap after twice this distance.
        let distance = self.cap - self.start;
        let elapsed = elapsed.saturating_mul(u64::from(rate.hz()));
        if elapsed >= 2 * distance as u64 {
            return Ok(self.cap);
        }
        let elapsed = elapsed as i64;
        let limit = if self.catching_up {
            elapsed
        } else {
            elapsed / 20
        };
        let slew = self.correction.clamp(-limit, limit);
        Ok(self.start + elapsed.saturating_add(slew).min(distance))
    }
}

pub struct Live {
    rate: TickRate,
    last: Option<(Tick, Segment)>,
    offsets: VecDeque<i128>,
    sorted: Vec<i128>,
    delay: i64,
    reconnecting: bool,
    resync: Option<Instant>,
}

impl Live {
    pub fn new(rate: TickRate) -> Self {
        let window = usize::from(rate.hz()) * 3;
        Self {
            rate,
            last: None,
            offsets: VecDeque::with_capacity(window),
            sorted: Vec::with_capacity(window),
            delay: TICK + rate.scale(MS),
            reconnecting: false,
            resync: None,
        }
    }

    /// The pinned server stops transport ticks while paused. Its next
    /// receipt has a new offset, so comparing it to pre-pause samples would
    /// turn every long pause into a spurious network stall.
    pub fn pause(&mut self, tick: Tick) -> Result<(), TimingError> {
        let (last, segment) = self.last.as_mut().ok_or(TimingError::NoBaseline)?;
        if *last != tick {
            return Err(TimingError::OutOfOrder);
        }
        segment.cap = tick.units();
        self.offsets.clear();
        Ok(())
    }

    pub fn reconnect(&mut self) {
        self.last = None;
        self.resync = None;
        self.offsets.clear();
        self.reconnecting = true;
        self.delay = TICK + self.rate.scale(50 * MS);
    }

    pub fn delay(&self) -> Duration {
        Duration::from_nanos((self.delay / i64::from(self.rate.hz())) as u64)
    }

    fn target(&mut self, at: Instant, tick: Tick) -> i64 {
        let offset = i128::from(at.nanos()) * i128::from(self.rate.hz()) - i128::from(tick.units());
        if self.offsets.len() == usize::from(self.rate.hz()) * 3 {
            self.offsets.pop_front();
        }
        self.offsets.push_back(offset);
        self.sorted.clear();
        self.sorted.extend(&self.offsets);
        self.sorted.sort_unstable();
        let min = self.sorted[0];
        let spread = self.sorted[(self.sorted.len() * 95).div_ceil(100) - 1] - min;
        // Rounding a rational packet timestamp to a nanosecond is not network jitter.
        let jitter = if spread < i128::from(self.rate.hz()) {
            0
        } else {
            spread.min(i128::from(self.rate.scale(199 * MS))) as i64
        };
        self.reconnecting &= self.offsets.len() < usize::from(self.rate.hz());
        if !self.reconnecting {
            self.delay = TICK + self.rate.scale(MS) + jitter;
        }
        let target = i128::from(tick.units()) + offset - min - i128::from(self.delay);
        target.min(i128::from(tick.units())) as i64
    }

    /// Returns whether the caller must replace its history with a new baseline.
    pub fn arrive(&mut self, at: Instant, tick: Tick) -> Result<bool, TimingError> {
        if self.last.is_some_and(|(last, _)| tick <= last) {
            return Err(TimingError::OutOfOrder);
        }
        let previous = self
            .last
            .map(|(_, s)| s.sample(at, self.rate))
            .transpose()?;
        let target = self.target(at, tick);
        let mut start = previous.unwrap_or(target);
        // Multiple records can be delivered at the same instant. Once lag
        // requires a cut, the whole batch belongs to that one new epoch.
        let reset = self.resync != Some(at) && target - start > self.rate.scale(3 * TICK);
        if reset || self.resync == Some(at) {
            self.resync = Some(at);
            start = target;
        }
        let catching_up = self
            .last
            .is_some_and(|(_, s)| start == s.cap || s.catching_up)
            && target > start;
        self.last = Some((
            tick,
            Segment {
                at,
                start,
                correction: target - start,
                catching_up,
                cap: tick.units() + TICK.min(self.rate.scale(250 * MS)),
            },
        ));
        Ok(reset)
    }

    pub fn mapping(&self) -> Result<PlayoutMap, TimingError> {
        let (authority, segment) = self.last.ok_or(TimingError::NoBaseline)?;
        Ok(PlayoutMap {
            rate: self.rate,
            authority,
            segment,
        })
    }

    pub fn sample(&self, at: Instant) -> Result<StreamTime, TimingError> {
        self.mapping()?.sample(at)
    }
}

/// Copy of the transport map valid from the receipt through the next anchor.
#[derive(Debug, Clone, Copy)]
pub struct PlayoutMap {
    rate: TickRate,
    authority: Tick,
    segment: Segment,
}
impl PlayoutMap {
    pub fn authority(self) -> Tick {
        self.authority
    }
    pub fn received(self) -> Instant {
        self.segment.at
    }
    pub fn sample(self, at: Instant) -> Result<StreamTime, TimingError> {
        StreamTime::checked(self.segment.sample(at, self.rate)?, self.rate)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Timeline {
    Arrival,
    Recorded { first: Tick, last: Tick },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Speed {
    Quarter,
    Half,
    Normal,
    Double,
    Four,
    Eight,
}

impl Speed {
    pub const ALL: [Self; 6] = [
        Self::Quarter,
        Self::Half,
        Self::Normal,
        Self::Double,
        Self::Four,
        Self::Eight,
    ];

    #[must_use]
    pub const fn quarters(self) -> u8 {
        match self {
            Self::Quarter => 1,
            Self::Half => 2,
            Self::Normal => 4,
            Self::Double => 8,
            Self::Four => 16,
            Self::Eight => 32,
        }
    }

    #[must_use]
    pub const fn from_quarters(quarters: u8) -> Option<Self> {
        match quarters {
            1 => Some(Self::Quarter),
            2 => Some(Self::Half),
            4 => Some(Self::Normal),
            8 => Some(Self::Double),
            16 => Some(Self::Four),
            32 => Some(Self::Eight),
            _ => None,
        }
    }

    #[must_use]
    pub const fn slower(self) -> Self {
        match self {
            Self::Quarter | Self::Half => Self::Quarter,
            Self::Normal => Self::Half,
            Self::Double => Self::Normal,
            Self::Four => Self::Double,
            Self::Eight => Self::Four,
        }
    }

    #[must_use]
    pub const fn faster(self) -> Self {
        match self {
            Self::Quarter => Self::Half,
            Self::Half => Self::Normal,
            Self::Normal => Self::Double,
            Self::Double => Self::Four,
            Self::Four | Self::Eight => Self::Eight,
        }
    }

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Quarter => "0.25x",
            Self::Half => "0.5x",
            Self::Normal => "1x",
            Self::Double => "2x",
            Self::Four => "4x",
            Self::Eight => "8x",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Control {
    Rate(Speed),
    Pause,
    Resume,
    Seek(Tick),
}

/// File reads do not enter the live estimator. A control re-anchors the exact phase.
pub struct Playback {
    rate: TickRate,
    at: Instant,
    origin: i64,
    remainder: u8,
    speed: Speed,
    paused: bool,
}

impl Playback {
    pub fn new(rate: TickRate, at: Instant, tick: Tick) -> Self {
        Self {
            rate,
            at,
            origin: tick.units(),
            remainder: 0,
            speed: Speed::Normal,
            paused: false,
        }
    }

    fn phase(&self, at: Instant) -> Result<(StreamTime, u8), TimingError> {
        let elapsed = at.since(self.at).map_err(|_| TimingError::Late)?.nanos();
        let velocity = if self.paused {
            0
        } else {
            u64::from(self.speed.quarters()) * u64::from(self.rate.hz())
        };
        let advance = elapsed
            .checked_mul(velocity)
            .and_then(|n| n.checked_add(u64::from(self.remainder)))
            .ok_or(TimingError::Exhausted)?;
        let units = self.origin + (advance / 4) as i64;
        Ok((StreamTime::checked(units, self.rate)?, (advance % 4) as u8))
    }

    pub fn sample(&self, at: Instant) -> Result<StreamTime, TimingError> {
        Ok(self.phase(at)?.0)
    }

    #[must_use]
    pub fn paused(&self) -> bool {
        self.paused
    }

    #[must_use]
    pub fn speed(&self) -> Speed {
        self.speed
    }

    pub fn record(&mut self, at: Instant, control: Control) -> Result<(), TimingError> {
        let (position, remainder) = self.phase(at)?;
        self.at = at;
        self.origin = position.units;
        self.remainder = remainder;
        match control {
            Control::Pause => self.paused = true,
            Control::Resume => self.paused = false,
            Control::Rate(speed) => self.speed = speed,
            Control::Seek(tick) => {
                self.origin = tick.units();
                self.remainder = 0;
            }
        }
        Ok(())
    }
}
