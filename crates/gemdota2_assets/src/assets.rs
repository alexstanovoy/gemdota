//! Worker completions enter the engine at the instant supplied by the host.
//! Supports per-bucket publication, shared-entry deduplication by `Id`, and retryable
//! transient bucket failures (`MissingReason::FetchFailed` -> `Ready`).
use std::{
    collections::{BTreeMap, BTreeSet},
    marker::PhantomData,
    ops::Range,
    sync::Arc,
};

use crate::{
    Asset, BootDescriptor, BucketId, Error, MatchDescriptor, Pack, Request, Result,
    aligned::repack_bulk_bytes, schema::Page,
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

/// Minimum reclaimable bulk bytes inside one bucket before triggering an early arena repack.
const REPACK_MIN_RECLAIMABLE_BYTES: usize = 4 << 20;
/// Minimum reclaimable fraction (`1 / REPACK_MIN_FRACTION_DENOM` = 25%) of the bucket's current
/// bulk arena before triggering an early repack (otherwise deferred until threshold or final flush).
const REPACK_MIN_FRACTION_DENOM: usize = 4;

fn bucket_worth_repacking(
    pages: &[Page],
    bulk_arena_bytes: usize,
    reclaimable_bytes: usize,
) -> bool {
    let all_gpu_released = !pages.iter().any(Page::has_unreleased_gpu_blob);
    all_gpu_released
        || reclaimable_bytes >= REPACK_MIN_RECLAIMABLE_BYTES
        || reclaimable_bytes.saturating_mul(REPACK_MIN_FRACTION_DENOM) >= bulk_arena_bytes
}

enum BucketResidency {
    Pending,
    Ready {
        pages: Box<[Page]>,
        slots: Arc<[usize]>,
        meta_heap_bytes: usize,
        heap_bytes: usize,
        bulk_arena_bytes: usize,
        reclaimable_bytes: usize,
        blobs_released: bool,
        last_used: u64,
    },
    Failed {
        rejected: bool,
    },
}

/// Per-feed residency. A handle from another pack graph cannot alias the same slot.
pub struct Assets {
    graph: [u8; 32],
    epoch: Epoch,
    access_clock: u64,
    buckets: Vec<BucketResidency>,
    slots: Vec<Slot>,
    census: Census,
    repack_count: u64,
    repacked_bytes: u64,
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
            repack_count: 0,
            repacked_bytes: 0,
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

    /// Cumulative count of bulk-arena compaction repacks performed by `release_consumed_entries`.
    #[must_use]
    pub const fn repack_count(&self) -> u64 {
        self.repack_count
    }

    /// Cumulative retained bulk bytes copied across all arena compaction repacks.
    #[must_use]
    pub const fn repacked_bytes(&self) -> u64 {
        self.repacked_bytes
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

    fn page_of(&self, slot: usize) -> Option<&Page> {
        let Slot::Ready { bucket, index } = self.slots.get(slot)? else {
            return None;
        };
        match self.buckets.get(*bucket)? {
            BucketResidency::Ready { pages, .. } => pages.get(*index),
            _ => None,
        }
    }

    /// Whether the entry in `slot` still has the pixels, vertices or clips that a GPU or a rig takes.
    #[must_use]
    pub fn has_blob(&self, slot: usize) -> bool {
        self.page_of(slot)
            .is_some_and(Page::has_unreleased_gpu_blob)
    }

    /// Whether the entry in `slot` had them, and gave them up to whoever took them.
    #[must_use]
    pub fn is_blob_released(&self, slot: usize) -> bool {
        self.page_of(slot).is_some_and(Page::is_gpu_blob_released)
    }

    /// Iterate every entry slot in `bucket` (both primary range and `extra_slots`) whose
    /// CPU GPU/rig payload stored inside `bucket` has been released.
    pub fn released_slots_in_bucket(&self, bucket: BucketId) -> impl Iterator<Item = usize> + '_ {
        let pairs = match self.buckets.get(bucket.index()) {
            Some(BucketResidency::Ready {
                pages,
                slots,
                blobs_released: true,
                ..
            }) => Some(slots.iter().zip(pages.iter())),
            _ => None,
        };
        pairs
            .into_iter()
            .flatten()
            .filter_map(|(&slot, page)| page.is_gpu_blob_released().then_some(slot))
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

    /// True when at least one `Ready` bucket has cleared GPU blobs waiting for a paced
    /// arena compaction pass (`release_consumed_entries_budgeted`).
    #[must_use]
    pub fn has_pending_repacks(&self) -> bool {
        self.buckets.iter().any(|entry| {
            matches!(
                entry,
                BucketResidency::Ready {
                    pages,
                    bulk_arena_bytes,
                    reclaimable_bytes,
                    ..
                } if *reclaimable_bytes > 0
                    && bucket_worth_repacking(pages, *bulk_arena_bytes, *reclaimable_bytes)
            )
        })
    }

    /// Release CPU bulk payloads ONLY for individual consumed entry slots whose GPU upload or
    /// rig/graph decode has completed, repacking all remaining unconsumed GPU/rig entries and
    /// retained non-GPU payloads into a fresh compact `AlignedBuf` so the original multi-MiB
    /// bundle arena drops immediately without breaking late-spawned summons, neutrals, or creeps.
    ///
    /// Returns `(freed_bytes, touched_buckets)`.
    pub fn release_consumed_entries(
        &mut self,
        pack: &Pack,
        consumed_slots: &[usize],
    ) -> (u64, Vec<BucketId>) {
        self.release_consumed_entries_budgeted(pack, consumed_slots, usize::MAX)
    }

    /// Budgeted variant of [`Self::release_consumed_entries`] that marks all `consumed_slots`
    /// immediately (O(1) per slot, zero copies) and then compacts eligible `Ready` buckets
    /// up to `max_repack_bytes` of copied retained payloads (and `4 * max_repack_bytes` of
    /// dropped arena bytes) per call.
    ///
    /// Note that `max_repack_bytes` is a **soft cap with a single-bucket progress guarantee**:
    /// the first eligible bucket in a call is always repacked in full even if its retained
    /// payload exceeds `max_repack_bytes`, ensuring an oversized bucket can never starve
    /// drainage. Subsequent eligible buckets stay queued (`has_pending_repacks() == true`)
    /// and drain smoothly across subsequent steady frames.
    pub fn release_consumed_entries_budgeted(
        &mut self,
        pack: &Pack,
        consumed_slots: &[usize],
        max_repack_bytes: usize,
    ) -> (u64, Vec<BucketId>) {
        if pack.graph() != self.graph {
            return (0, Vec::new());
        }
        if !consumed_slots.is_empty() {
            let mut by_bucket: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
            for &slot_idx in consumed_slots {
                let Some(Slot::Ready { bucket, index }) = self.slots.get(slot_idx) else {
                    continue;
                };
                if let Some(BucketResidency::Ready { pages, .. }) = self.buckets.get(*bucket)
                    && pages.get(*index).is_some_and(Page::has_unreleased_gpu_blob)
                {
                    by_bucket.entry(*bucket).or_default().push(*index);
                }
            }
            for (b_idx, mut page_indices) in by_bucket {
                page_indices.sort_unstable();
                page_indices.dedup();
                let Some(BucketResidency::Ready {
                    pages,
                    reclaimable_bytes,
                    blobs_released,
                    ..
                }) = self.buckets.get_mut(b_idx)
                else {
                    continue;
                };
                let mut cleared = 0usize;
                for idx in page_indices {
                    if let Some(page) = pages.get_mut(idx) {
                        cleared = cleared.saturating_add(page.release_gpu_blobs());
                    }
                }
                if cleared > 0 {
                    *blobs_released = true;
                    *reclaimable_bytes = reclaimable_bytes.saturating_add(cleared);
                }
            }
        }

        let max_drop_bytes = if max_repack_bytes == usize::MAX {
            usize::MAX
        } else {
            max_repack_bytes.saturating_mul(4)
        };
        let mut total_freed = 0u64;
        let mut repacked_this_call = 0usize;
        let mut freed_this_call = 0usize;
        let mut repacked_buckets = 0usize;
        let mut touched = Vec::new();

        for b_idx in 0..self.buckets.len() {
            let Some(BucketResidency::Ready {
                pages,
                meta_heap_bytes,
                heap_bytes,
                bulk_arena_bytes,
                reclaimable_bytes,
                ..
            }) = self.buckets.get_mut(b_idx)
            else {
                continue;
            };
            if *reclaimable_bytes == 0
                || !bucket_worth_repacking(pages, *bulk_arena_bytes, *reclaimable_bytes)
            {
                continue;
            }
            let est_retained = bulk_arena_bytes.saturating_sub(*reclaimable_bytes);
            if repacked_buckets > 0
                && ((est_retained > 0
                    && repacked_this_call.saturating_add(est_retained) > max_repack_bytes)
                    || freed_this_call.saturating_add(*reclaimable_bytes) > max_drop_bytes)
            {
                continue;
            }
            let mut retained = Vec::new();
            for page in pages.iter_mut() {
                page.collect_retained_bulk(&mut retained);
            }
            let retained_bulk_bytes = repack_bulk_bytes(&mut retained);
            self.repack_count = self.repack_count.saturating_add(1);
            self.repacked_bytes = self
                .repacked_bytes
                .saturating_add(retained_bulk_bytes as u64);
            *bulk_arena_bytes = retained_bulk_bytes;
            *reclaimable_bytes = 0;
            let new_heap = meta_heap_bytes.saturating_add(retained_bulk_bytes);
            let old_heap = *heap_bytes;
            let freed = old_heap.saturating_sub(new_heap) as u64;
            *heap_bytes = new_heap;
            self.census.resident_bytes = self.census.resident_bytes.saturating_sub(freed);
            total_freed = total_freed.saturating_add(freed);
            repacked_this_call = repacked_this_call.saturating_add(retained_bulk_bytes);
            freed_this_call = freed_this_call.saturating_add(freed as usize);
            repacked_buckets = repacked_buckets.saturating_add(1);
            touched.push(BucketId(b_idx as u16));
        }
        (total_freed, touched)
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
            // Prefer an intact (unreleased) copy when rebinding to another Ready bucket so
            // evicting a bucket never degrades a live slot to a blob-released duplicate.
            let mut rebound_intact = None;
            let mut rebound_released = None;
            let candidates = pack
                .entry_bucket(slot_idx)
                .map(BucketId::index)
                .into_iter()
                .chain(
                    pack.buckets()
                        .iter()
                        .enumerate()
                        .filter_map(|(i, spec)| (!spec.extra_slots.is_empty()).then_some(i)),
                )
                .filter(|&other_idx| other_idx != b_idx);
            for other_idx in candidates {
                if let Some(BucketResidency::Ready {
                    slots: other_slots,
                    pages: other_pages,
                    ..
                }) = self.buckets.get(other_idx)
                    && let Some(pos) = other_slots.iter().position(|&s| s == slot_idx)
                {
                    if other_pages.get(pos).is_some_and(Page::is_gpu_blob_released) {
                        if rebound_released.is_none() {
                            rebound_released = Some((other_idx, pos));
                        }
                    } else {
                        rebound_intact = Some((other_idx, pos));
                        break;
                    }
                }
            }
            if let Some((other_bucket, other_index)) = rebound_intact.or(rebound_released) {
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

    /// Call in the engine's event handler, after the recorded completion instant.
    /// Accepts buckets in `Pending` or retryable `Failed { rejected: false }`, and returns
    /// the newly published primary slot range `[start..end)` for O(bucket) indexing.
    pub fn publish(&mut self, completion: Completion) -> Result<Range<usize>> {
        let req = completion.request;
        if req.graph != self.graph || req.epoch != self.epoch {
            return Err(Error::Stale);
        }
        let b_idx = req.ordinal();
        let Some(bucket_state) = self.buckets.get(b_idx) else {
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
            match self.slots[slot_idx] {
                Slot::Pending => {
                    self.slots[slot_idx] = Slot::Ready {
                        bucket: b_idx,
                        index,
                    };
                    self.census.pending -= 1;
                    self.census.ready += 1;
                }
                Slot::Ready {
                    bucket: old_bucket,
                    index: old_index,
                } => {
                    // Rebind when the previously deduplicated copy already released its GPU/rig
                    // payload and this freshly published bucket carries an intact copy.
                    let old_released = matches!(
                        self.buckets.get(old_bucket),
                        Some(BucketResidency::Ready {
                            pages: old_pages, ..
                        }) if old_pages
                            .get(old_index)
                            .is_some_and(Page::is_gpu_blob_released)
                    );
                    if old_released && !pages[index].is_gpu_blob_released() {
                        self.slots[slot_idx] = Slot::Ready {
                            bucket: b_idx,
                            index,
                        };
                    }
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
        let bulk_arena_bytes = completion
            .heap_bytes
            .saturating_sub(completion.meta_heap_bytes);
        self.buckets[b_idx] = BucketResidency::Ready {
            pages,
            slots,
            meta_heap_bytes: completion.meta_heap_bytes,
            heap_bytes: completion.heap_bytes,
            bulk_arena_bytes,
            reclaimable_bytes: 0,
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
