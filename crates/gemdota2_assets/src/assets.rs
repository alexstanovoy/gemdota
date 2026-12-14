//! Worker completions enter the engine at the instant supplied by the host.
use std::{marker::PhantomData, sync::Arc};

use crate::{Asset, Error, Pack, Request, Result, schema::Page};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Epoch(u64);
impl Epoch {
    /// The feed generation supplied by the engine. Never reuse after cancellation.
    pub const fn new(generation: u64) -> Self {
        Self(generation)
    }
}

pub struct AssetKey<T> {
    pub(crate) graph: [u8; 32],
    pub(crate) slot: usize,
    marker: PhantomData<fn() -> T>,
}

impl<T> Copy for AssetKey<T> {}
impl<T> Clone for AssetKey<T> {
    fn clone(&self) -> Self {
        *self
    }
}
impl<T> PartialEq for AssetKey<T> {
    fn eq(&self, other: &Self) -> bool {
        self.graph == other.graph && self.slot == other.slot
    }
}
impl<T> Eq for AssetKey<T> {}
impl<T> PartialOrd for AssetKey<T> {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}
impl<T> Ord for AssetKey<T> {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.graph
            .cmp(&other.graph)
            .then_with(|| self.slot.cmp(&other.slot))
    }
}
impl<T> AssetKey<T> {
    pub(crate) fn new(graph: [u8; 32], slot: usize) -> Self {
        Self {
            graph,
            slot,
            marker: PhantomData,
        }
    }
}

#[derive(Clone)]
pub struct Completion {
    pub(crate) request: Request,
    pub(crate) start: usize,
    pub(crate) heap_bytes: usize,
    pub(crate) pages: Arc<[Page]>,
}
impl Completion {
    pub fn request(&self) -> Request {
        self.request
    }

    /// Rebind an already-decoded shard completion to a fresh `Request` targeting
    /// the exact same pack graph, shard ordinal, byte length, and BLAKE3 digest.
    pub fn rebind(&self, request: Request) -> Result<Self> {
        if request.graph != self.request.graph
            || request.ordinal() != self.request.ordinal()
            || request.byte_len() != self.request.byte_len()
            || request.digest() != self.request.digest()
        {
            return Err(Error::Stale);
        }
        Ok(Self {
            request,
            start: self.start,
            heap_bytes: self.heap_bytes,
            pages: Arc::clone(&self.pages),
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MissingReason {
    Absent,
    ForeignGraph,
    FetchFailed,
    Rejected,
}

#[derive(Debug, PartialEq, Eq)]
pub enum AssetState<'a, T> {
    Ready(&'a T),
    Pending,
    Missing(MissingReason),
}

#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
pub struct Census {
    pub ready: usize,
    pub pending: usize,
    pub missing: usize,
    pub missing_textures: usize,
    /// Slot table and decoded payload allocations, excluding allocator overhead and index.
    pub resident_bytes: u64,
}

enum Slot {
    Pending,
    Missing(MissingReason),
    Ready { pages: Arc<[Page]>, index: usize },
}

/// Per-feed residency. A handle from another index cannot alias the same slot.
pub struct Assets {
    graph: [u8; 32],
    epoch: Epoch,
    slots: Vec<Slot>,
    census: Census,
}

impl Assets {
    pub fn new(pack: &Pack, epoch: Epoch) -> Self {
        let mut census = Census::default();
        let slots: Vec<_> = pack
            .slots()
            .map(|(kind, present)| {
                if present {
                    census.pending += 1;
                    Slot::Pending
                } else {
                    census.missing += 1;
                    census.missing_textures += usize::from(kind == crate::Kind::Texture);
                    Slot::Missing(MissingReason::Absent)
                }
            })
            .collect();
        census.resident_bytes = std::mem::size_of_val(slots.as_slice()) as u64;
        Self {
            graph: pack.graph(),
            epoch,
            slots,
            census,
        }
    }

    pub fn epoch(&self) -> Epoch {
        self.epoch
    }
    pub fn census(&self) -> Census {
        self.census
    }

    /// Call in the engine's event handler, after the recorded completion instant.
    /// Returns the newly published slot range `[start..end)` for O(shard) indexing.
    pub fn publish(&mut self, completion: Completion) -> Result<std::ops::Range<usize>> {
        let start = completion.start;
        let count = completion.pages.len();
        let slots = self.pending(completion.request, start, count)?;
        for (index, slot) in slots.iter_mut().enumerate() {
            *slot = Slot::Ready {
                pages: Arc::clone(&completion.pages),
                index,
            };
        }
        self.census.pending -= count;
        self.census.ready += count;
        self.census.resident_bytes += completion.heap_bytes as u64;
        Ok(start..start + count)
    }

    pub fn failed(&mut self, pack: &Pack, request: Request, rejected: bool) -> Result<()> {
        let range = pack.range(request)?;
        let slots = self.pending(request, range.start, range.len())?;
        let reason = if rejected {
            MissingReason::Rejected
        } else {
            MissingReason::FetchFailed
        };
        for slot in slots {
            *slot = Slot::Missing(reason);
        }
        self.census.pending -= range.len();
        self.census.missing += range.len();
        self.census.missing_textures += pack.texture_count(range);
        Ok(())
    }

    fn pending(&mut self, request: Request, start: usize, count: usize) -> Result<&mut [Slot]> {
        if request.graph != self.graph || request.epoch != self.epoch {
            return Err(Error::Stale);
        }
        let slots = &mut self.slots[start..start + count];
        if slots.iter().any(|slot| !matches!(slot, Slot::Pending)) {
            return Err(Error::Duplicate);
        }
        Ok(slots)
    }

    pub fn get<T: Asset>(&self, key: AssetKey<T>) -> AssetState<'_, T> {
        if key.graph != self.graph {
            return AssetState::Missing(MissingReason::ForeignGraph);
        }
        match &self.slots[key.slot] {
            Slot::Pending => AssetState::Pending,
            Slot::Missing(reason) => AssetState::Missing(*reason),
            Slot::Ready { pages, index } => {
                AssetState::Ready(T::borrow(&pages[*index]).expect("key type checked by index"))
            }
        }
    }

    /// True if any slot covered by `request` is still `Pending`.
    #[must_use]
    pub fn is_request_pending(&self, pack: &Pack, request: Request) -> bool {
        if request.graph != self.graph || request.epoch != self.epoch {
            return false;
        }
        pack.range(request).is_ok_and(|range| {
            self.slots[range]
                .iter()
                .any(|slot| matches!(slot, Slot::Pending))
        })
    }

    /// True if every shard in the transitive dependency closure of `key` is resolved
    /// (`Ready` or `Missing`, with zero `Pending` shards remaining).
    #[must_use]
    pub fn is_closure_resolved<T: Asset>(&self, pack: &Pack, key: AssetKey<T>) -> bool {
        pack.closure(key, self.epoch).is_ok_and(|reqs| {
            reqs.into_iter()
                .all(|req| !self.is_request_pending(pack, req))
        })
    }
}
