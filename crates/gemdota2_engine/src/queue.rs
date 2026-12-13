use crate::clock::Instant;
use alloc::vec::Vec;

/// A cancellation at the marker's instant wins. Ingress precedes local decisions.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Source {
    Control,
    Server,
    Asset,
    Input,
    Deadline,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QueueError {
    Late,
    Full,
    Exhausted,
}

type Key = (Instant, Source, u64);
pub struct Event<T> {
    key: Key,
    payload: T,
}

impl<T> Event<T> {
    pub fn at(&self) -> Instant {
        self.key.0
    }
    pub fn into_payload(self) -> T {
        self.payload
    }
}

/// Descending keys keep the next due event at the end. A batch is bounded by N.
/// A late producer must explicitly resubmit or request a new baseline.
pub struct Queue<T, const N: usize> {
    waiting: Vec<Event<T>>,
    sequence: u64,
    consumed: Option<(Instant, Source)>,
    overflow: u64,
}

impl<T, const N: usize> Default for Queue<T, N> {
    fn default() -> Self {
        Self {
            waiting: Vec::with_capacity(N),
            sequence: 0,
            consumed: None,
            overflow: 0,
        }
    }
}

impl<T, const N: usize> Queue<T, N> {
    pub fn wakeup(&self) -> Option<Instant> {
        self.waiting.last().map(Event::at)
    }
    pub(crate) fn consumed(&self) -> Option<(Instant, Source)> {
        self.consumed
    }
    pub fn overflow_count(&self) -> u64 {
        self.overflow
    }

    pub fn push(&mut self, at: Instant, rank: Source, payload: T) -> Result<(), QueueError> {
        if self.consumed.is_some_and(|previous| (at, rank) < previous) {
            return Err(QueueError::Late);
        }
        if self.waiting.len() == N {
            self.overflow = self.overflow.saturating_add(1);
            return Err(QueueError::Full);
        }
        self.sequence = self.sequence.checked_add(1).ok_or(QueueError::Exhausted)?;
        let key = (at, rank, self.sequence);
        let index = self.waiting.partition_point(|event| event.key > key);
        self.waiting.insert(index, Event { key, payload });
        Ok(())
    }

    pub fn pop_due(&mut self, now: Instant) -> Result<Option<Event<T>>, QueueError> {
        if self.consumed.is_some_and(|(last, _)| now < last) {
            return Err(QueueError::Late);
        }
        if self.wakeup().is_some_and(|at| at <= now) {
            let event = self.waiting.pop().expect("wakeup requires a pending event");
            self.consumed = Some((event.at(), event.key.1));
            return Ok(Some(event));
        }
        if self.consumed.is_none_or(|(last, _)| now > last) {
            self.consumed = Some((now, Source::Control));
        }
        Ok(None)
    }
}
