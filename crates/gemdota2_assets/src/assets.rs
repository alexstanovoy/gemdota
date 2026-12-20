//! Worker completions enter the engine at the instant supplied by the host.
//! Supports per-bucket publication, shared-entry deduplication by `Id`, and deterministic
//! bucket eviction (`Assets::evict`) at transition boundaries.
use std::{marker::PhantomData, ops::Range, sync::Arc};

use crate::{
    Asset, BootDescriptor, BucketId, Error, MatchDescriptor, Pack, Request, Result, schema::Page,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Epoch(u64);
impl Epoch {
    /// The feed generation supplied by the engine. Never reuse after cancellation.
    pub const fn new(generation: u64) -> Self {
        Self(generation)
    }

    #[must_use]
    pub const fn raw(self) -> u64 {
        self.0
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

    #[must_use]
    pub const fn slot(self) -> usize {
        self.slot
    }
}

#[derive(Clone)]
pub struct Completion {
    pub(crate) request: Request,
    pub(crate) primary_range: Range<usize>,
    pub(crate) slots: Arc<[usize]>,
    pub(crate) heap_bytes: usize,
    pub(crate) pages: Arc<[Page]>,
}

impl Completion {
    #[must_use]
    pub fn request(&self) -> Request {
        self.request
    }

    /// Rebind an already-decoded bundle completion to a fresh `Request` targeting
    /// the exact same pack graph, bucket ordinal, stored/raw lengths, and digests.
    pub fn rebind(&self, request: Request) -> Result<Self> {
        if request.graph != self.request.graph
            || request.ordinal() != self.request.ordinal()
            || request.byte_len() != self.request.byte_len()
            || request.raw_len() != self.request.raw_len()
            || request.digest() != self.request.digest()
            || request.raw_digest() != self.request.raw_digest()
        {
            return Err(Error::Stale);
        }
        Ok(Self {
            request,
            primary_range: self.primary_range.clone(),
            slots: Arc::clone(&self.slots),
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
    /// Slot table and decoded payload allocations (including `AlignedBuf`), excluding index.
    pub resident_bytes: u64,
}

enum Slot {
    Pending,
    Missing(MissingReason),
    Ready {
        pages: Arc<[Page]>,
        index: usize,
        refs: u16,
    },
}

enum BucketResidency {
    Pending,
    Ready {
        pages: Arc<[Page]>,
        slots: Arc<[usize]>,
        heap_bytes: usize,
    },
    Failed,
}

/// Per-feed residency. A handle from another pack graph cannot alias the same slot.
pub struct Assets {
    graph: [u8; 32],
    epoch: Epoch,
    buckets: Vec<BucketResidency>,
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
        let buckets = (0..pack.bucket_count())
            .map(|_| BucketResidency::Pending)
            .collect();
        census.resident_bytes = std::mem::size_of_val(slots.as_slice()) as u64;
        Self {
            graph: pack.graph(),
            epoch,
            buckets,
            slots,
            census,
        }
    }

    #[must_use]
    pub const fn epoch(&self) -> Epoch {
        self.epoch
    }

    #[must_use]
    pub const fn census(&self) -> Census {
        self.census
    }

    #[must_use]
    pub fn is_bucket_ready(&self, bucket: BucketId) -> bool {
        matches!(
            self.buckets.get(bucket.index()),
            Some(BucketResidency::Ready { .. })
        )
    }

    /// Borrow the hydrated `BootDescriptor` once the `boot` bucket is published.
    #[must_use]
    pub fn boot_descriptor(&self, pack: &Pack) -> Option<&BootDescriptor> {
        let key = pack.boot_descriptor_key()?;
        match self.get(key) {
            AssetState::Ready(desc) => Some(desc),
            _ => None,
        }
    }

    /// Borrow the hydrated `MatchDescriptor` once the `match_core` bucket is published.
    #[must_use]
    pub fn match_descriptor(&self, pack: &Pack) -> Option<&MatchDescriptor> {
        let key = pack.match_descriptor_key()?;
        match self.get(key) {
            AssetState::Ready(desc) => Some(desc),
            _ => None,
        }
    }

    /// Call in the engine's event handler, after the recorded completion instant.
    /// Returns the newly published primary slot range `[start..end)` for O(bucket) indexing.
    pub fn publish(&mut self, completion: Completion) -> Result<Range<usize>> {
        let req = completion.request;
        if req.graph != self.graph || req.epoch != self.epoch {
            return Err(Error::Stale);
        }
        let b_idx = req.ordinal();
        let Some(bucket_state) = self.buckets.get_mut(b_idx) else {
            return Err(Error::Invalid("bucket ordinal"));
        };
        if !matches!(bucket_state, BucketResidency::Pending) {
            return Err(Error::Duplicate);
        }
        *bucket_state = BucketResidency::Ready {
            pages: Arc::clone(&completion.pages),
            slots: Arc::clone(&completion.slots),
            heap_bytes: completion.heap_bytes,
        };
        for (index, &slot_idx) in completion.slots.iter().enumerate() {
            match &mut self.slots[slot_idx] {
                Slot::Pending => {
                    self.slots[slot_idx] = Slot::Ready {
                        pages: Arc::clone(&completion.pages),
                        index,
                        refs: 1,
                    };
                    self.census.pending -= 1;
                    self.census.ready += 1;
                }
                Slot::Ready { refs, .. } => {
                    // Runtime deduplication for small shared entries duplicated across 2-3 hero buckets.
                    *refs = refs.saturating_add(1);
                }
                Slot::Missing(_) => {
                    // A primary bucket previously failed while an extra-copy bucket succeeded.
                    self.slots[slot_idx] = Slot::Ready {
                        pages: Arc::clone(&completion.pages),
                        index,
                        refs: 1,
                    };
                    self.census.missing -= 1;
                    self.census.ready += 1;
                }
            }
        }
        self.census.resident_bytes = self
            .census
            .resident_bytes
            .saturating_add(completion.heap_bytes as u64);
        Ok(completion.primary_range)
    }

    /// Evict a resident bucket deterministically at a transition boundary, returning its
    /// unshared slots from `Ready -> Pending`, dropping its `AlignedBuf`, and returning the
    /// list of slot indices that transitioned back to `Pending`.
    pub fn evict(&mut self, pack: &Pack, bucket: BucketId) -> Result<Vec<usize>> {
        if pack.graph() != self.graph {
            return Err(Error::Stale);
        }
        let b_idx = bucket.index();
        let Some(state) = self.buckets.get_mut(b_idx) else {
            return Err(Error::Invalid("bucket ordinal"));
        };
        let (_evicted_pages, slots, heap_bytes) =
            match std::mem::replace(state, BucketResidency::Pending) {
                BucketResidency::Ready {
                    pages,
                    slots,
                    heap_bytes,
                } => (pages, slots, heap_bytes),
                other => {
                    *state = other;
                    return Err(Error::Invalid("bucket not resident"));
                }
            };
        self.census.resident_bytes = self.census.resident_bytes.saturating_sub(heap_bytes as u64);
        let mut evicted = Vec::new();
        for &slot_idx in slots.iter() {
            let remaining_refs = match &self.slots[slot_idx] {
                Slot::Ready { refs, .. } if *refs > 1 => Some(*refs - 1),
                Slot::Ready { .. } => Some(0),
                _ => None,
            };
            match remaining_refs {
                Some(0) => {
                    self.slots[slot_idx] = Slot::Pending;
                    self.census.ready -= 1;
                    self.census.pending += 1;
                    evicted.push(slot_idx);
                }
                Some(new_refs) => {
                    // Rebind to a surviving resident bucket so the evicted bucket's `AlignedBuf`
                    // drops immediately with zero lingering references.
                    let replacement = self.buckets.iter().find_map(|bucket_res| match bucket_res {
                        BucketResidency::Ready {
                            pages,
                            slots: other_slots,
                            ..
                        } => other_slots
                            .iter()
                            .position(|&s| s == slot_idx)
                            .map(|index| (Arc::clone(pages), index)),
                        _ => None,
                    });
                    if let Some((pages, index)) = replacement {
                        self.slots[slot_idx] = Slot::Ready {
                            pages,
                            index,
                            refs: new_refs,
                        };
                    } else if let Slot::Ready { refs, .. } = &mut self.slots[slot_idx] {
                        *refs = new_refs;
                    }
                }
                None => {}
            }
        }
        Ok(evicted)
    }

    pub fn failed(&mut self, pack: &Pack, request: Request, rejected: bool) -> Result<()> {
        if request.graph != self.graph || request.epoch != self.epoch {
            return Err(Error::Stale);
        }
        let bucket = pack.bucket_for_request(request)?;
        let b_idx = request.ordinal();
        let Some(state) = self.buckets.get_mut(b_idx) else {
            return Err(Error::Invalid("bucket ordinal"));
        };
        if !matches!(state, BucketResidency::Pending) {
            return Err(Error::Duplicate);
        }
        let reason = if rejected {
            MissingReason::Rejected
        } else {
            MissingReason::FetchFailed
        };
        *state = BucketResidency::Failed;
        for slot_idx in bucket.slots() {
            if matches!(self.slots[slot_idx], Slot::Pending) {
                self.slots[slot_idx] = Slot::Missing(reason);
                self.census.pending -= 1;
                self.census.missing += 1;
                if pack.entry_kind(slot_idx) == Some(crate::Kind::Texture) {
                    self.census.missing_textures += 1;
                }
            }
        }
        Ok(())
    }

    pub fn get<T: Asset>(&self, key: AssetKey<T>) -> AssetState<'_, T> {
        if key.graph != self.graph {
            return AssetState::Missing(MissingReason::ForeignGraph);
        }
        match &self.slots[key.slot] {
            Slot::Pending => AssetState::Pending,
            Slot::Missing(reason) => AssetState::Missing(*reason),
            Slot::Ready { pages, index, .. } => {
                AssetState::Ready(T::borrow(&pages[*index]).expect("key type checked by index"))
            }
        }
    }

    /// O(1) check whether `request`'s bucket is still `Pending`.
    #[must_use]
    pub fn is_request_pending(&self, _pack: &Pack, request: Request) -> bool {
        if request.graph != self.graph || request.epoch != self.epoch {
            return false;
        }
        matches!(
            self.buckets.get(request.ordinal()),
            Some(BucketResidency::Pending)
        )
    }

    /// True if every entry in the transitive dependency closure of `key` is resolved
    /// (`Ready` or `Missing`, with zero `Pending` slots remaining — accounting cleanly for
    /// entries published via `Bucket::extra_slots` without requiring unrelated primary buckets).
    #[must_use]
    pub fn is_closure_resolved<T: Asset>(&self, pack: &Pack, key: AssetKey<T>) -> bool {
        if key.graph != self.graph || pack.graph() != self.graph {
            return false;
        }
        pack.all_closure_slots(key.slot, |slot| !matches!(self.slots[slot], Slot::Pending))
            .unwrap_or(false)
    }
}
