//! Canonical Pack v13 unified CAS store writer emitting `.gd2m` manifest + `.gd2b` bundles.
use std::collections::{BTreeMap, BTreeSet};

use super::{
    Asset, Bucket, BucketId, BucketRole, Codec, Entry, Error, FORMAT_VERSION, HeroBuckets, Id,
    Identity, Link, MANIFEST_MAGIC, MAX_BUCKETS, MAX_ENTRIES, MAX_MANIFEST, MAX_TOTAL_RAW,
    ManifestBody, MapBuckets, Pack, Result, SCHEMA_VERSION, SceneBuckets, Screen, ScreenPlan,
    UiParticleBucket, UnitBucket,
    bundle::{compress_frame_lz4, encode_bundle},
};
use crate::{
    BootDescriptor, MatchDescriptor, SCHEMA_SHAPE,
    aligned::{BulkBuilder, BulkBytes},
    wire::Wire,
};

/// One encoded `.gd2b` bundle ready to write into `store/blobs/<bundle_b3>.gd2b`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EncodedBundle {
    pub bucket: BucketId,
    pub name: String,
    pub role: BucketRole,
    pub bundle_b3: [u8; 32],
    pub raw_digest: [u8; 32],
    pub stored_len: u32,
    pub raw_len: u32,
    pub codec: Codec,
    pub bytes: Vec<u8>,
}

/// Complete encoded Pack v13 CAS store output (`roots/<root_b3>.gd2m` + `blobs/<b3>.gd2b`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EncodedStore {
    pub identity: Identity,
    pub root_b3: [u8; 32],
    pub manifest: Vec<u8>,
    pub bundles: Vec<EncodedBundle>,
}

impl EncodedStore {
    #[must_use]
    pub fn bundle(&self, id: BucketId) -> Option<&EncodedBundle> {
        self.bundles.get(id.index())
    }

    #[must_use]
    pub fn total_stored_bytes(&self) -> u64 {
        (self.manifest.len() as u64)
            + self
                .bundles
                .iter()
                .map(|b| b.bytes.len() as u64)
                .sum::<u64>()
    }
}

/// Caller-supplied logical bucket partition specification for [`Writer::finish_partitioned`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BucketSpec {
    pub role: BucketRole,
    pub name: String,
    pub deps: Vec<BucketId>,
    /// Primary entries owned by this bucket (disjoint across all buckets).
    pub primary: Vec<Id>,
    /// Optional small (`< 1 MiB`) shared entries duplicated into this bucket's `.gd2b`.
    pub extra: Vec<Id>,
}

/// Full cooked partition metadata passed to [`Writer::finish_partitioned`].
#[derive(Clone, Debug, Default)]
pub struct PartitionLayout {
    pub buckets: Vec<BucketSpec>,
    pub plans: Vec<ScreenPlan>,
    pub heroes: Vec<HeroBuckets>,
    pub units: Vec<UnitBucket>,
    pub scenes: Vec<SceneBuckets>,
    pub ui_particles: Vec<UiParticleBucket>,
    pub maps: Vec<MapBuckets>,
    pub boot_descriptor: Option<Link<BootDescriptor>>,
    pub match_descriptor: Option<Link<MatchDescriptor>>,
}

struct StoredEntry {
    refs: Vec<Id>,
    /// Pre-serialized bundle metadata (using `ByteSpan`s relative to `local_bulk`).
    meta_bytes: Vec<u8>,
    local_bulk: crate::aligned::AlignedBuf,
    raw_estimate: u64,
}

/// Pack v13 format writer.
///
/// Entries may be inserted in any order; [`Self::finish`] (default single/per-kind buckets for
/// synthetic tests) and [`Self::finish_partitioned`] (logical buckets from `gemdota2_cooker`)
/// both produce canonical, deterministic, verified `.gd2m` + `.gd2b` bytes.
pub struct Writer {
    identity: Identity,
    target: usize,
    total_raw: u64,
    entries: BTreeMap<Id, Option<StoredEntry>>,
}

impl Writer {
    pub fn new(identity: Identity, target_bytes: usize) -> Result<Self> {
        if !(1..=super::MAX_BUNDLE_STORED).contains(&target_bytes) {
            return Err(Error::Limit("bundle target"));
        }
        Ok(Self {
            identity,
            target: target_bytes,
            total_raw: 0,
            entries: BTreeMap::new(),
        })
    }

    pub fn insert<T: Asset>(&mut self, link: Link<T>, value: &T) -> Result<()> {
        let id = link.id();
        self.check(id)?;
        let refs = value.inspect(self.identity.tier)?;
        let mut meta_bytes = Vec::new();
        let mut temp_bulk = BulkBuilder::new();
        value.write_to_bundle(&mut meta_bytes, &mut temp_bulk)?;
        let frames = temp_bulk.into_frames();
        let bulk_total: usize = frames.iter().map(Vec::len).sum();
        let raw_estimate = (meta_bytes.len() + bulk_total) as u64;
        if raw_estimate == 0
            || raw_estimate as usize > super::MAX_BUNDLE_RAW
            || self.total_raw + raw_estimate > MAX_TOTAL_RAW
        {
            return Err(Error::Limit("raw payload"));
        }
        let local_bulk = if bulk_total == 0 {
            crate::aligned::AlignedBuf::empty()
        } else if frames.len() == 1 {
            crate::aligned::AlignedBuf::from_bytes(&frames[0])
        } else {
            let mut flat = Vec::with_capacity(bulk_total);
            for frame in &frames {
                flat.extend_from_slice(frame);
            }
            crate::aligned::AlignedBuf::from_bytes(&flat)
        };
        self.total_raw += raw_estimate;
        self.entries.insert(
            id,
            Some(StoredEntry {
                refs,
                meta_bytes,
                local_bulk,
                raw_estimate,
            }),
        );
        Ok(())
    }

    /// Raw estimated size of an inserted entry (for cooker partition sizing before final encoding).
    #[must_use]
    pub fn entry_raw_bytes(&self, id: Id) -> Option<u64> {
        self.entries.get(&id)?.as_ref().map(|e| e.raw_estimate)
    }

    /// Immutable access to all inserted entry IDs and their validated dependency IDs.
    pub fn entries_graph(&self) -> impl Iterator<Item = (Id, Option<&[Id]>)> + '_ {
        self.entries
            .iter()
            .map(|(&id, opt)| (id, opt.as_ref().map(|e| e.refs.as_slice())))
    }

    pub fn missing<T: Asset>(&mut self, link: Link<T>) -> Result<()> {
        self.absent(link.id())
    }

    pub fn absent(&mut self, id: Id) -> Result<()> {
        self.check(id)?;
        self.entries.insert(id, None);
        Ok(())
    }

    fn check(&self, id: Id) -> Result<()> {
        if self.entries.len() >= MAX_ENTRIES {
            return Err(Error::Limit("entries"));
        }
        if self.entries.contains_key(&id) {
            return Err(Error::Duplicate);
        }
        Ok(())
    }

    /// Default finish for simple/synthetic packs: partitions present entries deterministically by
    /// `Kind` and `target_bytes` using built-in `lz4_flex` compression.
    pub fn finish(self) -> Result<EncodedStore> {
        self.finish_with_encoder(compress_frame_lz4)
    }

    /// Default finish using a caller-provided frame encoder (e.g. cooker C `zstd` or `lz4_flex`).
    pub fn finish_with_encoder<F>(self, encode_frame: F) -> Result<EncodedStore>
    where
        F: FnMut(&[u8]) -> Result<(Codec, Vec<u8>)>,
    {
        let mut buckets: Vec<BucketSpec> = Vec::new();
        let mut cur_kind = None;
        let mut cur_bytes = 0usize;
        let mut cur_ids: Vec<Id> = Vec::new();
        let mut boot_desc = None;
        let mut match_desc = None;

        for (&id, opt) in &self.entries {
            let Some(entry) = opt else {
                continue;
            };
            if id.kind() == crate::Kind::BootDescriptor {
                boot_desc = Some(Link::from_digest(id.digest()));
            } else if id.kind() == crate::Kind::MatchDescriptor {
                match_desc = Some(Link::from_digest(id.digest()));
            }
            let size = entry.raw_estimate as usize;
            if cur_kind != Some(id.kind())
                || (!cur_ids.is_empty() && cur_bytes.saturating_add(size) > self.target)
            {
                if !cur_ids.is_empty() {
                    let idx = buckets.len();
                    buckets.push(BucketSpec {
                        role: BucketRole::Boot,
                        name: format!("bucket_{idx:04}"),
                        deps: Vec::new(),
                        primary: std::mem::take(&mut cur_ids),
                        extra: Vec::new(),
                    });
                }
                cur_kind = Some(id.kind());
                cur_bytes = 0;
            }
            cur_ids.push(id);
            cur_bytes = cur_bytes.saturating_add(size);
        }
        if !cur_ids.is_empty() {
            let idx = buckets.len();
            buckets.push(BucketSpec {
                role: BucketRole::Boot,
                name: format!("bucket_{idx:04}"),
                deps: Vec::new(),
                primary: cur_ids,
                extra: Vec::new(),
            });
        }
        let mut owner_of: BTreeMap<Id, BucketId> = BTreeMap::new();
        for (ord, bucket) in buckets.iter().enumerate() {
            let bid = BucketId(ord as u16);
            for &id in &bucket.primary {
                owner_of.insert(id, bid);
            }
        }
        for (ord, bucket) in buckets.iter_mut().enumerate() {
            let self_bid = BucketId(ord as u16);
            let mut deps = BTreeSet::new();
            for &id in &bucket.primary {
                if let Some(Some(entry)) = self.entries.get(&id) {
                    for &dep_id in &entry.refs {
                        if let Some(&dep_bid) = owner_of.get(&dep_id)
                            && dep_bid != self_bid
                        {
                            deps.insert(dep_bid);
                        }
                    }
                }
            }
            bucket.deps = deps.into_iter().collect();
        }
        let all_bids: Vec<BucketId> = (0..buckets.len()).map(|i| BucketId(i as u16)).collect();
        let layout = PartitionLayout {
            buckets,
            plans: if all_bids.is_empty() {
                Vec::new()
            } else {
                vec![ScreenPlan {
                    screen: Screen::Boot,
                    buckets: all_bids,
                }]
            },
            boot_descriptor: boot_desc,
            match_descriptor: match_desc,
            ..PartitionLayout::default()
        };
        self.finish_partitioned(layout, encode_frame)
    }

    /// Finish using an explicit logical [`PartitionLayout`] and frame compressor closure.
    ///
    /// Every present entry in `self` must appear as a primary entry in exactly one bucket
    /// (`0` orphans enforced at write time).
    pub fn finish_partitioned<F>(
        self,
        layout: PartitionLayout,
        mut encode_frame: F,
    ) -> Result<EncodedStore>
    where
        F: FnMut(&[u8]) -> Result<(Codec, Vec<u8>)>,
    {
        if layout.buckets.len() > MAX_BUCKETS {
            return Err(Error::Limit("buckets"));
        }
        let mut present_remaining: BTreeSet<Id> = self
            .entries
            .iter()
            .filter_map(|(&id, opt)| opt.is_some().then_some(id))
            .collect();

        let mut ordered_entries: Vec<Entry> = Vec::with_capacity(self.entries.len());
        let mut id_to_slot: BTreeMap<Id, u32> = BTreeMap::new();
        let mut primary_ranges: Vec<(usize, usize)> = Vec::with_capacity(layout.buckets.len());

        // 1. Lay out primary entries contiguously per bucket, sorted by `Id` within each bucket.
        for (ord, spec) in layout.buckets.iter().enumerate() {
            let bid = BucketId(ord as u16);
            let mut primary = spec.primary.clone();
            primary.sort_unstable();
            primary.dedup();
            let start = ordered_entries.len();
            for id in primary {
                if !present_remaining.remove(&id) {
                    return Err(Error::Invalid("duplicate or unknown primary bucket entry"));
                }
                let entry = self
                    .entries
                    .get(&id)
                    .and_then(Option::as_ref)
                    .ok_or(Error::Invalid("missing primary entry payload"))?;
                let slot = ordered_entries.len() as u32;
                id_to_slot.insert(id, slot);
                ordered_entries.push(Entry {
                    id,
                    refs: entry.refs.clone(),
                    bucket: Some(bid),
                });
            }
            let end = ordered_entries.len();
            primary_ranges.push((start, end));
        }

        // Enforce 0 unassigned present entries (0 orphans at container level!).
        if !present_remaining.is_empty() {
            return Err(Error::Invalid("unassigned present entry"));
        }

        // 2. Append absent entries (`None`) sorted by `Id` at the tail.
        for (&id, opt) in &self.entries {
            if opt.is_none() {
                let slot = ordered_entries.len() as u32;
                id_to_slot.insert(id, slot);
                ordered_entries.push(Entry {
                    id,
                    refs: Vec::new(),
                    bucket: None,
                });
            }
        }

        // 3. Build `by_id` sorted lookup index.
        let by_id: Vec<u32> = id_to_slot.values().copied().collect();

        // 4. Encode each logical bucket into its `.gd2b` bundle (Frame 0 = solid metadata,
        //    Frames 1..N = 16-byte-aligned bulk blobs with relocated `ByteSpan` offsets).
        let mut manifest_buckets: Vec<Bucket> = Vec::with_capacity(layout.buckets.len());
        let mut encoded_bundles: Vec<EncodedBundle> = Vec::with_capacity(layout.buckets.len());

        for (ord, spec) in layout.buckets.iter().enumerate() {
            let bid = BucketId(ord as u16);
            let (start, end) = primary_ranges[ord];
            let mut extra_slots: Vec<u32> = Vec::with_capacity(spec.extra.len());
            for &id in &spec.extra {
                let &slot = id_to_slot
                    .get(&id)
                    .ok_or(Error::Invalid("unknown extra slot entry"))?;
                if (start..end).contains(&(slot as usize)) {
                    continue;
                }
                if ordered_entries[slot as usize].bucket.is_none() {
                    return Err(Error::Invalid("absent extra slot entry"));
                }
                extra_slots.push(slot);
            }
            extra_slots.sort_unstable();
            extra_slots.dedup();

            let total_in_bundle = (end - start) + extra_slots.len();
            let mut meta_frame = Vec::new();
            u32::try_from(total_in_bundle)
                .map_err(|_| Error::Limit("bundle entry count"))?
                .write(&mut meta_frame);
            let mut bulk_builder = BulkBuilder::new();

            for slot in (start..end).chain(extra_slots.iter().map(|&s| s as usize)) {
                let id = ordered_entries[slot].id;
                let stored = self
                    .entries
                    .get(&id)
                    .and_then(Option::as_ref)
                    .ok_or(Error::Invalid("missing bundle payload"))?;
                relocate_entry_into_bundle(id.kind(), stored, &mut meta_frame, &mut bulk_builder)?;
            }

            let bulk_frames = bulk_builder.into_frames();
            let (wire, raw_len, raw_digest, codec) =
                encode_bundle(bid.0, &meta_frame, &bulk_frames, &mut encode_frame)?;
            let bundle_b3 = *blake3::hash(&wire).as_bytes();
            let stored_len = wire.len() as u32;

            let mut deps = spec.deps.clone();
            deps.sort_unstable();
            deps.dedup();
            manifest_buckets.push(Bucket {
                role: spec.role,
                name: spec.name.clone(),
                deps,
                codec,
                bundle_b3,
                stored_len,
                raw_len,
                raw_digest,
                slot_start: start as u32,
                slot_end: end as u32,
                extra_slots,
            });
            encoded_bundles.push(EncodedBundle {
                bucket: bid,
                name: spec.name.clone(),
                role: spec.role,
                bundle_b3,
                raw_digest,
                stored_len,
                raw_len,
                codec,
                bytes: wire,
            });
        }

        // 5. Sort lookup tables canonically and encode `.gd2m` manifest.
        let mut heroes = layout.heroes;
        heroes.sort_by_key(|h| h.hero_id);
        let mut units = layout.units;
        units.sort_by_key(|u| u.template);
        let mut scenes = layout.scenes;
        scenes.sort_by(|a, b| a.name.cmp(&b.name));
        let mut ui_particles = layout.ui_particles;
        ui_particles.sort_by(|a, b| a.path.cmp(&b.path));
        let mut maps = layout.maps;
        maps.sort_by_key(|m| m.map_id);

        let body = ManifestBody {
            identity: self.identity,
            buckets: manifest_buckets,
            entries: ordered_entries,
            by_id,
            plans: layout.plans,
            heroes,
            units,
            scenes,
            ui_particles,
            maps,
            boot_descriptor: layout.boot_descriptor,
            match_descriptor: layout.match_descriptor,
        };
        let mut raw_body = Vec::new();
        body.write(&mut raw_body);
        if raw_body.len() > super::MAX_MANIFEST_RAW {
            return Err(Error::Limit("manifest raw bytes"));
        }
        let (body_codec, stored_body) = encode_frame(&raw_body)?;
        let mut manifest = Vec::with_capacity(56 + stored_body.len() + 32);
        manifest.extend_from_slice(MANIFEST_MAGIC);
        FORMAT_VERSION.write(&mut manifest);
        SCHEMA_VERSION.write(&mut manifest);
        manifest.extend_from_slice(&SCHEMA_SHAPE);
        self.identity.tier.write(&mut manifest);
        body_codec.write(&mut manifest);
        u32::try_from(stored_body.len())
            .map_err(|_| Error::Limit("pack manifest"))?
            .write(&mut manifest);
        u32::try_from(raw_body.len())
            .map_err(|_| Error::Limit("manifest raw bytes"))?
            .write(&mut manifest);
        manifest.extend_from_slice(&stored_body);
        let trailer = blake3::hash(&manifest);
        manifest.extend_from_slice(trailer.as_bytes());
        if manifest.len() > MAX_MANIFEST {
            return Err(Error::Limit("pack manifest"));
        }
        let root_b3 = *blake3::hash(&manifest).as_bytes();

        // Self-verify manifest open before returning!
        Pack::open_manifest(&manifest, Some(root_b3), Some(self.identity))?;
        Ok(EncodedStore {
            identity: self.identity,
            root_b3,
            manifest,
            bundles: encoded_bundles,
        })
    }
}

/// Re-emit one stored entry's metadata + bulk blobs into a target bundle's `(meta, BulkBuilder)`
/// by offsetting every `ByteSpan` into the target bundle's combined `BulkBuilder`.
fn relocate_entry_into_bundle(
    kind: crate::Kind,
    stored: &StoredEntry,
    meta_out: &mut Vec<u8>,
    bulk_out: &mut BulkBuilder,
) -> Result<()> {
    if stored.local_bulk.is_empty() {
        meta_out.extend_from_slice(&stored.meta_bytes);
        return Ok(());
    }
    let local_buf = &stored.local_bulk;
    let mut reader =
        crate::wire::Reader::new(&stored.meta_bytes, stored.meta_bytes.len() * 6 + 8192);
    match kind {
        crate::Kind::SourceModel
        | crate::Kind::SourceParticle
        | crate::Kind::SourceSound
        | crate::Kind::SourcePanorama
        | crate::Kind::SourceSnapshot
        | crate::Kind::SourceMap
        | crate::Kind::SoundBank => {
            let bytes = BulkBytes::read_bundle(&mut reader, local_buf)?;
            bytes.write_bundle(meta_out, bulk_out)?;
        }
        crate::Kind::Texture => {
            let tex = crate::Texture::read_bundle(&mut reader, local_buf)?;
            tex.write_bundle(meta_out, bulk_out)?;
        }
        crate::Kind::WorldChunk => {
            let chunk = crate::WorldChunk::read_bundle(&mut reader, local_buf)?;
            chunk.write_bundle(meta_out, bulk_out)?;
        }
        crate::Kind::Model => {
            let model = crate::Model::read_bundle(&mut reader, local_buf)?;
            model.write_bundle(meta_out, bulk_out)?;
        }
        _ => {
            meta_out.extend_from_slice(&stored.meta_bytes);
            return Ok(());
        }
    }
    reader.end()?;
    Ok(())
}
