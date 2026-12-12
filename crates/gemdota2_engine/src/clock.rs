/// The only clock input. Hosts measure from process start or the browser time origin.
pub trait ClockPort {
    fn read(&self) -> core::time::Duration;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClockError {
    Regression,
    Exhausted,
}

/// A monotonic timestamp, in nanoseconds.
///
/// ```compile_fail,E0423
/// use gemdota2_engine::api::Instant;
/// let fabricated = Instant(7);
/// ```
/// ```compile_fail,E0369
/// fn wrong(t: gemdota2_engine::api::Instant) { let _ = t + t; }
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Instant(u64);

impl Instant {
    pub fn since(self, earlier: Self) -> Result<Duration, ClockError> {
        self.0
            .checked_sub(earlier.0)
            .map(Duration)
            .ok_or(ClockError::Regression)
    }

    pub fn after(self, wait: Duration) -> Result<Self, ClockError> {
        self.0
            .checked_add(wait.0)
            .map(Self)
            .ok_or(ClockError::Exhausted)
    }

    pub fn nanos(self) -> u64 {
        self.0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Duration(u64);

impl Duration {
    pub const fn from_nanos(nanos: u64) -> Self {
        Self(nanos)
    }
    pub fn nanos(self) -> u64 {
        self.0
    }
}

pub struct Clock<P> {
    port: P,
    last: Instant,
}

impl<P: ClockPort> Clock<P> {
    pub fn new(port: P) -> Self {
        Self {
            port,
            last: Instant(0),
        }
    }
    pub fn port_mut(&mut self) -> &mut P {
        &mut self.port
    }

    pub fn now(&mut self) -> Result<Instant, ClockError> {
        let nanos = self
            .port
            .read()
            .as_nanos()
            .try_into()
            .map_err(|_| ClockError::Exhausted)?;
        let now = Instant(nanos);
        now.since(self.last)?;
        self.last = now;
        Ok(now)
    }
}
