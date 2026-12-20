//! Worker completions enter the engine at the instant supplied by the host.
//! Supports per-bucket publication, shared-entry deduplication by `Id`, and retryable
//! transient bucket failures (`MissingReason::FetchFailed` -> `Ready`).
use std::{collections::BTreeSet, marker::PhantomData, ops::Range, sync::Arc};

use crate::{
    Asset, BootDescriptor, BucketId, Error, MatchDescriptor, Pack, Request, Result,
    aligned::repack_bulk_bytes,
    schema::Page,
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
    pub(crate) meta_heap_bytes: usize,
    pub(crate) heap_bytes: usize,
    pub(crate) pages: Arc<Vec<Page>>,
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
            meta_heap_bytes: self.meta_heap_bytes,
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
    Ready { bucket: usize, index: usize },
}

enum BucketResidency {
    Pending,
    Ready {
        pages: Box<[Page]>,
        slots: Arc<[usize]>,
        meta_heap_bytes: usize,
        heap_bytes: usize,
        blobs_released: bool,
        last_used: u64,
    },
    Failed { rejected: bool },
}

/// Per-feed residency. A handle from another pack graph cannot alias the same slot.
pub struct Assets {
    graph: [u8; 32],
    epoch: Epoch,
    access_clock: u64,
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
            access_clock: 0,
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

    #[must_use]
    pub fn is_bucket_blob_released(&self, bucket: BucketId) -> bool {
        matches!(
            self.buckets.get(bucket.index()),
            Some(BucketResidency::Ready {
                blobs_released: true,
                ..
            })
        )
    }

    #[must_use]
    pub fn bucket_resident_bytes(&self, bucket: BucketId) -> u64 {
        match self.buckets.get(bucket.index()) {
            Some(BucketResidency::Ready { heap_bytes, .. }) => *heap_bytes as u64,
            _ => 0,
        }
    }

    #[must_use]
    pub fn ready_bucket_ids(&self) -> Vec<BucketId> {
        self.buckets
            .iter()
            .enumerate()
            .filter_map(|(i, st)| {
                matches!(st, BucketResidency::Ready { .. }).then(|| BucketId(i as u16))
            })
            .collect()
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

    /// Advance the deterministic LRU clock and mark `buckets` as recently used.
    pub fn touch_buckets(&mut self, buckets: impl IntoIterator<Item = BucketId>) {
        self.access_clock = self.access_clock.saturating_add(1);
        let stamp = self.access_clock;
        for bid in buckets {
            if let Some(BucketResidency::Ready { last_used, .. }) =
                self.buckets.get_mut(bid.index())
            {
                *last_used = stamp;
            }
        }
    }

    /// Release GPU/rig bulk arenas (`Texture`, `WorldChunk`, `Model`, `SourceModel`) for one
    /// uploaded `Ready` bucket, compacting any retained audio/particle/Panorama blobs into a
    /// fresh tiny `AlignedBuf` so the original multi-MiB arena drops immediately.
    pub fn release_bucket_blobs(&mut self, bucket: BucketId) -> u64 {
        let Some(BucketResidency::Ready {
            pages,
            meta_heap_bytes,
            heap_bytes,
            blobs_released,
            ..
        }) = self.buckets.get_mut(bucket.index())
        else {
            return 0;
        };
        if *blobs_released {
            return 0;
        }
        let mut cleared = 0usize;
        for page in pages.iter_mut() {
            cleared = cleared.saturating_add(page.release_gpu_blobs());
        }
        let mut retained = Vec::new();
        for page in pages.iter_mut() {
            page.collect_retained_bulk(&mut retained);
        }
        let retained_bulk_bytes = repack_bulk_bytes(&mut retained);
        let new_heap = meta_heap_bytes.saturating_add(retained_bulk_bytes);
        let old_heap = *heap_bytes;
        let freed = old_heap.saturating_sub(new_heap) as u64;
        *heap_bytes = new_heap;
        *blobs_released = true;
        self.census.resident_bytes = self.census.resident_bytes.saturating_sub(freed);
        let _ = cleared;
        freed
    }

    /// Release GPU/rig bulk arenas across multiple uploaded `Ready` buckets, returning total
    /// freed CPU RAM bytes.
    pub fn release_blobs(&mut self, buckets: impl IntoIterator<Item = BucketId>) -> u64 {
        let mut freed = 0u64;
        for bid in buckets {
            freed = freed.saturating_add(self.release_bucket_blobs(bid));
        }
        freed
    }

    /// Evict a `Ready` bucket completely, returning freed CPU RAM bytes and resetting any
    /// slots exclusively owned by `bucket` back to `Pending` so `Loader` can re-hydrate it
    /// cleanly on re-entry.
    pub fn evict_bucket(&mut self, pack: &Pack, bucket: BucketId) -> u64 {
        if pack.graph() != self.graph {
            return 0;
        }
        let b_idx = bucket.index();
        let Some(entry) = self.buckets.get_mut(b_idx) else {
            return 0;
        };
        if !matches!(entry, BucketResidency::Ready { .. }) {
            return 0;
        }
        let BucketResidency::Ready {
            slots, heap_bytes, ..
        } = std::mem::replace(entry, BucketResidency::Pending)
        else {
            unreachable!();
        };
        let freed = heap_bytes as u64;
        self.census.resident_bytes = self.census.resident_bytes.saturating_sub(freed);

        for &slot_idx in slots.iter() {
            let owned_here = matches!(
                self.slots.get(slot_idx),
                Some(Slot::Ready { bucket: owner, .. }) if *owner == b_idx
            );
            if !owned_here {
                continue;
            }
            // Fast path: check primary bucket first, then any other Ready bucket with extra_slots.
            let mut rebound = None;
            if let Some(primary) = pack.entry_bucket(slot_idx) {
                let p_idx = primary.index();
                if p_idx != b_idx
                    && let Some(BucketResidency::Ready { slots: p_slots, .. }) =
                        self.buckets.get(p_idx)
                    && let Some(pos) = p_slots.iter().position(|&s| s == slot_idx)
                {
                    rebound = Some((p_idx, pos));
                }
            }
            if rebound.is_none() {
                for (other_idx, spec) in pack.buckets().iter().enumerate() {
                    if other_idx == b_idx || spec.extra_slots.is_empty() {
                        continue;
                    }
                    if let Some(BucketResidency::Ready {
                        slots: other_slots, ..
                    }) = self.buckets.get(other_idx)
                        && let Some(pos) = other_slots.iter().position(|&s| s == slot_idx)
                    {
                        rebound = Some((other_idx, pos));
                        break;
                    }
                }
            }
            if let Some((other_bucket, other_index)) = rebound {
                self.slots[slot_idx] = Slot::Ready {
                    bucket: other_bucket,
                    index: other_index,
                };
            } else {
                self.slots[slot_idx] = Slot::Pending;
                self.census.ready = self.census.ready.saturating_sub(1);
                self.census.pending = self.census.pending.saturating_add(1);
            }
        }
        freed
    }

    /// Plan which unpinned `Ready` buckets would be evicted least-recently-used to bring
    /// `census.resident_bytes` down to `max_resident_bytes` without mutating residency yet.
    #[must_use]
    pub fn plan_lru_evictions(
        &self,
        pinned: &BTreeSet<BucketId>,
        max_resident_bytes: u64,
    ) -> Vec<BucketId> {
        if self.census.resident_bytes <= max_resident_bytes {
            return Vec::new();
        }
        let mut candidates: Vec<(u64, usize, BucketId, u64)> = self
            .buckets
            .iter()
            .enumerate()
            .filter_map(|(i, st)| {
                let bid = BucketId(i as u16);
                if pinned.contains(&bid) {
                    return None;
                }
                match st {
                    BucketResidency::Ready {
                        last_used,
                        heap_bytes,
                        ..
                    } => Some((*last_used, i, bid, *heap_bytes as u64)),
                    _ => None,
                }
            })
            .collect();
        candidates.sort_by_key(|&(stamp, idx, _, _)| (stamp, idx));
        let mut remaining = self.census.resident_bytes;
        let mut out = Vec::new();
        for (_, _, bid, bytes) in candidates {
            if remaining <= max_resident_bytes {
                break;
            }
            remaining = remaining.saturating_sub(bytes);
            out.push(bid);
        }
        out
    }

    /// Evict least-recently-used unpinned `Ready` buckets deterministically until
    /// `census.resident_bytes <= max_resident_bytes` (or no unpinned buckets remain).
    /// Returns the list of evicted [`BucketId`]s so the host can call `Loader::mark_evicted`.
    pub fn evict_lru_to_budget(
        &mut self,
        pack: &Pack,
        pinned: &BTreeSet<BucketId>,
        max_resident_bytes: u64,
    ) -> Vec<BucketId> {
        let mut evicted = Vec::new();
        while self.census.resident_bytes > max_resident_bytes {
            let candidate = self
                .buckets
                .iter()
                .enumerate()
                .filter_map(|(i, st)| {
                    let bid = BucketId(i as u16);
                    if pinned.contains(&bid) {
                        return None;
                    }
                    match st {
                        BucketResidency::Ready { last_used, .. } => Some((*last_used, i, bid)),
                        _ => None,
                    }
                })
                .min_by_key(|&(stamp, idx, _)| (stamp, idx))
                .map(|(_, _, bid)| bid);
            let Some(bid) = candidate else {
                break;
            };
            let _ = self.evict_bucket(pack, bid);
            evicted.push(bid);
        }
        evicted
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
        self.access_clock = self.access_clock.saturating_add(1);
        let pages: Box<[Page]> = Arc::try_unwrap(completion.pages)
            .unwrap_or_else(|arc| (*arc).clone())
            .into_boxed_slice();
        let slots = completion.slots;
        for (index, &slot_idx) in slots.iter().enumerate() {
            match &mut self.slots[slot_idx] {
                Slot::Pending => {
                    self.slots[slot_idx] = Slot::Ready {
                        bucket: b_idx,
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
                    if matches!(pages[index], Page::Texture(_)) {
                        self.census.missing_textures =
                            self.census.missing_textures.saturating_sub(1);
                    }
                    self.slots[slot_idx] = Slot::Ready {
                        bucket: b_idx,
                        index,
                    };
                    self.census.missing -= 1;
                    self.census.ready += 1;
                }
            }
        }
        *bucket_state = BucketResidency::Ready {
            pages,
            slots,
            meta_heap_bytes: completion.meta_heap_bytes,
            heap_bytes: completion.heap_bytes,
            blobs_released: false,
            last_used: self.access_clock,
        };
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
            Slot::Ready { bucket, index } => {
                let BucketResidency::Ready { pages, .. } = &self.buckets[*bucket] else {
                    return AssetState::Pending;
                };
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
            Some(BucketResidency::Ready { .. })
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
