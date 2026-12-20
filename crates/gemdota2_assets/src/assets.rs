//! Worker completions enter the engine at the instant supplied by the host.
//! Supports per-bucket publication, shared-entry deduplication by `Id`, and retryable
//! transient bucket failures (`MissingReason::FetchFailed` -> `Ready`).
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
    Ready { pages: Arc<[Page]>, index: usize },
}

enum BucketResidency {
    Pending,
    Ready,
    Failed { rejected: bool },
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
            Some(BucketResidency::Ready)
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
    /// Accepts buckets in `Pending` or retryable `Failed { rejected: false }`, and returns
    /// the newly published primary slot range `[start..end)` for O(bucket) indexing.
    pub fn publish(&mut self, completion: Completion) -> Result<Range<usize>> {
        let req = completion.request;
        if req.graph != self.graph || req.epoch != self.epoch {
            return Err(Error::Stale);
        }
        let b_idx = req.ordinal();
        let Some(bucket_state) = self.buckets.get_mut(b_idx) else {
            return Err(Error::Invalid("bucket ordinal"));
        };
        if !matches!(
            bucket_state,
            BucketResidency::Pending | BucketResidency::Failed { rejected: false }
        ) {
            return Err(Error::Duplicate);
        }
        *bucket_state = BucketResidency::Ready;
        for (index, &slot_idx) in completion.slots.iter().enumerate() {
            match &mut self.slots[slot_idx] {
                Slot::Pending => {
                    self.slots[slot_idx] = Slot::Ready {
                        pages: Arc::clone(&completion.pages),
                        index,
                    };
                    self.census.pending -= 1;
                    self.census.ready += 1;
                }
                Slot::Ready { .. } => {
                    // Runtime deduplication for small shared entries duplicated across buckets.
                }
                Slot::Missing(_) => {
                    // Transiently failed primary bucket recovered, or an extra-copy bucket succeeded.
                    if matches!(completion.pages[index], Page::Texture(_)) {
                        self.census.missing_textures =
                            self.census.missing_textures.saturating_sub(1);
                    }
                    self.slots[slot_idx] = Slot::Ready {
                        pages: Arc::clone(&completion.pages),
                        index,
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

    pub fn failed(&mut self, pack: &Pack, request: Request, rejected: bool) -> Result<()> {
        if request.graph != self.graph || request.epoch != self.epoch {
            return Err(Error::Stale);
        }
        let bucket = pack.bucket_for_request(request)?;
        let b_idx = request.ordinal();
        let Some(state) = self.buckets.get_mut(b_idx) else {
            return Err(Error::Invalid("bucket ordinal"));
        };
        if !matches!(
            state,
            BucketResidency::Pending | BucketResidency::Failed { rejected: false }
        ) {
            return Err(Error::Duplicate);
        }
        let reason = if rejected {
            MissingReason::Rejected
        } else {
            MissingReason::FetchFailed
        };
        *state = BucketResidency::Failed { rejected };
        for slot_idx in bucket.slots() {
            match self.slots[slot_idx] {
                Slot::Pending => {
                    self.slots[slot_idx] = Slot::Missing(reason);
                    self.census.pending -= 1;
                    self.census.missing += 1;
                    if pack.entry_kind(slot_idx) == Some(crate::Kind::Texture) {
                        self.census.missing_textures += 1;
                    }
                }
                Slot::Missing(MissingReason::FetchFailed) if rejected => {
                    self.slots[slot_idx] = Slot::Missing(MissingReason::Rejected);
                }
                _ => {}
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
            Slot::Ready { pages, index } => {
                AssetState::Ready(T::borrow(&pages[*index]).expect("key type checked by index"))
            }
        }
    }

    /// O(1) check whether `request`'s bucket is still `Pending`.
    #[must_use]
    pub fn is_request_pending(&self, request: Request) -> bool {
        if request.graph != self.graph || request.epoch != self.epoch {
            return false;
        }
        matches!(
            self.buckets.get(request.ordinal()),
            Some(BucketResidency::Pending)
        )
    }

    /// O(1) check whether `request`'s bucket has been published as `Ready`.
    #[must_use]
    pub fn is_request_ready(&self, request: Request) -> bool {
        if request.graph != self.graph || request.epoch != self.epoch {
            return false;
        }
        matches!(
            self.buckets.get(request.ordinal()),
            Some(BucketResidency::Ready)
        )
    }

    /// Return the failure reason if `request`'s bucket is currently failed.
    #[must_use]
    pub fn request_failure(&self, request: Request) -> Option<MissingReason> {
        if request.graph != self.graph || request.epoch != self.epoch {
            return None;
        }
        match self.buckets.get(request.ordinal()) {
            Some(BucketResidency::Failed { rejected: true }) => Some(MissingReason::Rejected),
            Some(BucketResidency::Failed { rejected: false }) => Some(MissingReason::FetchFailed),
            _ => None,
        }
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
