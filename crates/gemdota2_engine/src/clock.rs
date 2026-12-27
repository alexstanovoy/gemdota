mod sealed {
    pub trait Port {}
}

/// The port is sealed. Only hosts import readings into the event loop.
///
/// ```compile_fail,E0277
/// use gemdota2_engine::api::ClockPort;
/// struct Invented;
/// impl ClockPort for Invented {
///     fn read(&self) -> core::time::Duration { core::time::Duration::ZERO }
/// }
/// ```
pub trait ClockPort: sealed::Port {
    fn read(&self) -> core::time::Duration;
}

/// A host reading, checked for regression by the clock before dispatch.
/// G1 restricts measurement import to the native and browser hosts.
pub struct HostTime(core::time::Duration);
impl HostTime {
    pub fn measured(value: core::time::Duration) -> Self {
        Self(value)
    }
}

impl sealed::Port for HostTime {}
impl ClockPort for HostTime {
    fn read(&self) -> core::time::Duration {
        self.0
    }
}

#[cfg(feature = "snapshot")]
#[derive(Default)]
pub struct Manual {
    pub nanos: u64,
}
#[cfg(feature = "snapshot")]
impl Manual {
    pub fn instant(nanos: u64) -> Instant {
        Instant(nanos)
    }
}
#[cfg(feature = "snapshot")]
impl sealed::Port for Manual {}
#[cfg(feature = "snapshot")]
impl ClockPort for Manual {
    fn read(&self) -> core::time::Duration {
        core::time::Duration::from_nanos(self.nanos)
    }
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
