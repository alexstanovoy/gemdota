//! Pack v13 unified Content-Addressed Store (`store/`) manifest (`.gd2m`), logical
//! buckets, cooked screen plans, direct lookup tables, and bundle decoding.
pub mod bundle;
#[cfg(test)]
mod tests;
mod writer;

pub use bundle::{
    BUNDLE_MAGIC, DecodedBundle, FLAT_HEADER_LEN, FrameRow, bundle_raw_digest, compress_frame_lz4,
    decode_bundle_wire, decompress_frame, encode_bundle, pack_decoded_bundle_flat,
    parse_flat_header, transcode_decoded_to_lz4_bundle, unpack_decoded_bundle_flat,
};
pub use writer::{BucketSpec, EncodedBundle, EncodedStore, PartitionLayout, Writer};

use std::{collections::BTreeSet, fmt, ops::Range};

use crate::{
    Asset, AssetKey, BootDescriptor, Completion, Epoch, Error, Link, MatchDescriptor, Result,
    SCHEMA_SHAPE, TemplateId, Tier,
    schema::{Id, Page},
    wire::{Reader, Shape, Wire, shape_combine, tags, wire},
};

pub const MANIFEST_MAGIC: &[u8; 8] = b"GD2MANI\0";
const LEGACY_PACK_MAGIC: &[u8; 8] = b"GD2PACK\0";
pub const FORMAT_VERSION: u16 = 13;
pub const SCHEMA_VERSION: u32 = 14;

pub const MAX_MANIFEST: usize = 4 << 20;
pub const MAX_MANIFEST_RAW: usize = 16 << 20;
pub const MAX_BUNDLE_STORED: usize = 96 << 20;
pub const MAX_BUNDLE_RAW: usize = 192 << 20;
pub const MAX_FRAME_RAW: usize = 64 << 20;
pub const MAX_ENTRIES: usize = 262_144;
pub const MAX_BUCKETS: usize = 16_384;
pub const MAX_FRAMES_PER_BUNDLE: usize = 8_192;
pub const MAX_FRAME_EXPANSION_RATIO: u64 = 1024;
pub const MAX_ZSTD_WINDOW: u64 = 8 << 20;
pub const MAX_TOTAL_RAW: u64 = 4 << 30;

/// Pack container + wire payload ABI checked immediately at manifest open.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Abi {
    pub format: u16,
    pub schema: u32,
    pub shape: [u8; 32],
}

/// Active client Pack v13 ABI.
pub const CLIENT_ABI: Abi = Abi {
    format: FORMAT_VERSION,
    schema: SCHEMA_VERSION,
    shape: SCHEMA_SHAPE,
};

impl Abi {
    /// Human-readable diagnostic formatted on mismatch.
    #[must_use]
    pub fn mismatch_message(found: Self, expected: Self) -> String {
        if found.schema != expected.schema {
            format!(
                "pack schema {} ≠ client {} — run gemdota2_cooker cook",
                found.schema, expected.schema
            )
        } else if found.format != expected.format {
            format!(
                "pack format {} ≠ client {} (schema {}) — run gemdota2_cooker cook",
                found.format, expected.format, expected.schema
            )
        } else {
            let expected_hex = blake3::Hash::from(expected.shape).to_hex();
            let found_hex = blake3::Hash::from(found.shape).to_hex();
            format!(
                "pack schema {} ABI shape mismatch (expected {}, found {}) — run gemdota2_cooker cook",
                expected.schema,
                &expected_hex.as_str()[..8],
                &found_hex.as_str()[..8],
            )
        }
    }
}

tags! {
    pub enum Codec {
        Raw = 0,
        Lz4 = 1,
        Zstd = 2,
    }
}

impl Codec {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Raw => "raw",
            Self::Lz4 => "lz4",
            Self::Zstd => "zstd",
        }
    }
}

tags! {
    pub enum BucketRole {
        Boot = 0,
        Menu = 1,
        Settings = 2,
        HudIcons = 3,
        FontsFallback = 4,
        MatchCore = 5,
        MapCommon = 6,
        MapDemo = 7,
        MapDota = 8,
        UnitsLane = 9,
        UnitsNeutrals = 10,
        UnitsRoshan = 11,
        UnitsCommon = 12,
        UnitsExtras = 13,
        Hero = 14,
        Scene = 15,
        UiParticle = 16,
        UiExtras = 17,
    }
}

tags! {
    pub enum Screen {
        Boot = 0,
        Menu = 1,
        Settings = 2,
        HudIcons = 3,
        Selection = 4,
        MatchCore = 5,
        FallbackFonts = 6,
    }
}

/// Zero-based logical bucket identifier inside a mounted [`Pack`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct BucketId(pub u16);
impl Wire for BucketId {
    fn write(&self, out: &mut Vec<u8>) {
        self.0.write(out);
    }
    fn read(input: &mut Reader<'_>) -> crate::wire::Result<Self> {
        Ok(Self(u16::read(input)?))
    }
}
impl Shape for BucketId {
    const SHAPE: [u8; 32] =
        crate::wire::shape_struct_typed("BucketId", &[("0", <u16 as Shape>::SHAPE)]);
}

impl BucketId {
    #[must_use]
    pub const fn index(self) -> usize {
        self.0 as usize
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Identity {
    cooker: [u8; 32],
    install: [u8; 32],
    recipe: [u8; 32],
    pub tier: Tier,
}
wire!(Identity {
    cooker,
    install,
    recipe,
    tier
});

impl Identity {
    pub const fn new(cooker: [u8; 32], install: [u8; 32], recipe: [u8; 32], tier: Tier) -> Self {
        Self {
            cooker,
            install,
            recipe,
            tier,
        }
    }

    pub const fn cooker_digest(self) -> [u8; 32] {
        self.cooker
    }
    pub const fn install_digest(self) -> [u8; 32] {
        self.install
    }
    pub const fn recipe_digest(self) -> [u8; 32] {
        self.recipe
    }

    pub fn digest(self) -> [u8; 32] {
        let mut bytes = FORMAT_VERSION.to_le_bytes().to_vec();
        SCHEMA_VERSION.write(&mut bytes);
        bytes.extend_from_slice(&SCHEMA_SHAPE);
        self.write(&mut bytes);
        *blake3::hash(&bytes).as_bytes()
    }
}

impl fmt::Display for Identity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?}/{}", self.tier, blake3::Hash::from(self.digest()))
    }
}

/// Logical bucket descriptor stored inside `.gd2m`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Bucket {
    pub role: BucketRole,
    pub name: String,
    pub deps: Vec<BucketId>,
    pub codec: Codec,
    pub bundle_b3: [u8; 32],
    pub stored_len: u32,
    pub raw_len: u32,
    pub raw_digest: [u8; 32],
    /// Contiguous primary entry slot range `[slot_start..slot_end)` owned by this bucket.
    pub slot_start: u32,
    pub slot_end: u32,
    /// Optional small shared entry slots duplicated into this bundle (capped by the cooker
    /// partition policy) so loading one hero/scene never drags in unrelated bundles (runtime
    /// deduplicates by `Id`).
    pub extra_slots: Vec<u32>,
}
wire!(Bucket {
    role,
    name,
    deps,
    codec,
    bundle_b3,
    stored_len,
    raw_len,
    raw_digest,
    slot_start,
    slot_end,
    extra_slots
});

impl Bucket {
    #[must_use]
    pub const fn slots(&self) -> Range<usize> {
        (self.slot_start as usize)..(self.slot_end as usize)
    }

    #[must_use]
    pub fn bundle_hex(&self) -> String {
        blake3::Hash::from(self.bundle_b3).to_hex().to_string()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Entry {
    pub(crate) id: Id,
    pub(crate) refs: Vec<Id>,
    pub(crate) bucket: Option<BucketId>,
}
wire!(Entry { id, refs, bucket });

/// Cooked screen-level bucket plan embedded in `.gd2m`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScreenPlan {
    pub screen: Screen,
    pub buckets: Vec<BucketId>,
}
wire!(ScreenPlan { screen, buckets });

/// Direct lookup entry mapping a `HeroId.0` to its logical bucket(s).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HeroBuckets {
    pub hero_id: u16,
    pub buckets: Vec<BucketId>,
}
wire!(HeroBuckets { hero_id, buckets });

/// Direct lookup entry mapping a unit `TemplateId` to all logical buckets covering its roots.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UnitBucket {
    pub template: TemplateId,
    pub buckets: Vec<BucketId>,
}
wire!(UnitBucket { template, buckets });

/// Direct lookup entry mapping a `<DOTAScenePanel>` normalized map stem to its bucket(s).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SceneBuckets {
    pub name: String,
    pub buckets: Vec<BucketId>,
}
wire!(SceneBuckets { name, buckets });

/// Direct lookup entry mapping a `<DOTAParticleScenePanel>` normalized path to its bucket.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UiParticleBucket {
    pub path: String,
    pub bucket: BucketId,
}
wire!(UiParticleBucket { path, bucket });

/// Direct lookup entry mapping a `MapId.0` to its complete closed map + map-unit bucket set.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MapBuckets {
    pub map_id: u16,
    pub buckets: Vec<BucketId>,
}
wire!(MapBuckets { map_id, buckets });

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ManifestBody {
    pub(crate) identity: Identity,
    pub(crate) buckets: Vec<Bucket>,
    pub(crate) entries: Vec<Entry>,
    pub(crate) by_id: Vec<u32>,
    pub(crate) plans: Vec<ScreenPlan>,
    pub(crate) heroes: Vec<HeroBuckets>,
    pub(crate) units: Vec<UnitBucket>,
    pub(crate) scenes: Vec<SceneBuckets>,
    pub(crate) ui_particles: Vec<UiParticleBucket>,
    pub(crate) maps: Vec<MapBuckets>,
    pub(crate) boot_descriptor: Option<Link<BootDescriptor>>,
    pub(crate) match_descriptor: Option<Link<MatchDescriptor>>,
}
wire!(ManifestBody {
    identity,
    buckets,
    entries,
    by_id,
    plans,
    heroes,
    units,
    scenes,
    ui_particles,
    maps,
    boot_descriptor,
    match_descriptor,
});

pub(crate) const PACK_CONTAINER_SHAPE: [u8; 32] =
    shape_combine("gemdota2.pack.v13", &[FrameRow::SHAPE, ManifestBody::SHAPE]);

/// Verified Pack v13 manifest (`.gd2m`) metadata. Sharing `Arc<Pack>` across workers
/// retains zero asset payloads.
pub struct Pack {
    pub(crate) graph: [u8; 32],
    abi: Abi,
    identity: Identity,
    buckets: Vec<Bucket>,
    entries: Vec<Entry>,
    by_id: Vec<u32>,
    id_index: Vec<u32>,
    plans: Vec<ScreenPlan>,
    heroes: Vec<HeroBuckets>,
    units: Vec<UnitBucket>,
    scenes: Vec<SceneBuckets>,
    ui_particles: Vec<UiParticleBucket>,
    maps: Vec<MapBuckets>,
    boot_descriptor: Option<Link<BootDescriptor>>,
    match_descriptor: Option<Link<MatchDescriptor>>,
    raw_bytes: u64,
    stored_bytes: u64,
}

impl Pack {
    /// Open and validate a Pack v13 `.gd2m` manifest.
    ///
    /// Fails immediately with [`Error::Incompatible`] if format, schema, or `SCHEMA_SHAPE`
    /// disagrees with [`CLIENT_ABI`]. If `expected_root` is `Some`, verifies full BLAKE3 of
    /// `bytes` against it; if `expected_identity` is `Some`, verifies exact [`Identity`].
    pub fn open_manifest(
        bytes: &[u8],
        expected_root: Option<[u8; 32]>,
        expected_identity: Option<Identity>,
    ) -> Result<Self> {
        if bytes.len() > MAX_MANIFEST {
            return Err(Error::Limit("pack manifest"));
        }
        if bytes.len() < 10 {
            return Err(Error::Invalid("manifest header"));
        }
        // Explicitly report legacy v12 packs with an actionable incompatibility error.
        if &bytes[..8] == LEGACY_PACK_MAGIC {
            let legacy_ver = u16::from_le_bytes(bytes[8..10].try_into().expect("2 bytes"));
            return Err(Error::Incompatible {
                found: Abi {
                    format: legacy_ver,
                    schema: u32::from(legacy_ver),
                    shape: [0; 32],
                },
                expected: CLIENT_ABI,
            });
        }
        if bytes.len() < 56 + 32 {
            return Err(Error::Invalid("manifest header"));
        }
        if &bytes[..8] != MANIFEST_MAGIC {
            return Err(Error::Invalid("manifest magic"));
        }
        let format = u16::from_le_bytes(bytes[8..10].try_into().expect("2 bytes"));
        let schema = u32::from_le_bytes(bytes[10..14].try_into().expect("4 bytes"));
        let mut shape = [0_u8; 32];
        shape.copy_from_slice(&bytes[14..46]);
        let found = Abi {
            format,
            schema,
            shape,
        };
        if found != CLIENT_ABI {
            return Err(Error::Incompatible {
                found,
                expected: CLIENT_ABI,
            });
        }
        let root_b3 = *blake3::hash(bytes).as_bytes();
        if let Some(expected) = expected_root
            && root_b3 != expected
        {
            return Err(Error::Invalid("manifest digest"));
        }
        let payload_end = bytes.len() - 32;
        if blake3::hash(&bytes[..payload_end]).as_bytes() != &bytes[payload_end..] {
            return Err(Error::Invalid("manifest digest"));
        }
        let mut hdr = Reader::new(&bytes[46..56], 0);
        let tier = Tier::read(&mut hdr)?;
        let body_codec = Codec::read(&mut hdr)?;
        let body_stored = u32::read(&mut hdr)? as usize;
        let body_raw = u32::read(&mut hdr)? as usize;
        hdr.end()?;

        if body_stored != payload_end - 56 {
            return Err(Error::Invalid("manifest body length"));
        }
        if body_raw == 0 || body_raw > MAX_MANIFEST_RAW {
            return Err(Error::Limit("manifest raw bytes"));
        }
        FrameRow {
            codec: body_codec,
            stored: body_stored as u32,
            raw: body_raw as u32,
        }
        .validate()?;

        let mut decoded = vec![0_u8; body_raw];
        bundle::decompress_frame(body_codec, &bytes[56..payload_end], &mut decoded)?;

        let mut reader = Reader::new(&decoded, MAX_MANIFEST_RAW * 3);
        let body = ManifestBody::read(&mut reader)?;
        reader.end()?;

        if body.identity.tier != tier {
            return Err(Error::Invalid("manifest tier mismatch"));
        }
        if let Some(expected) = expected_identity
            && body.identity != expected
        {
            return Err(Error::Identity {
                found: Box::new(body.identity),
                expected: Box::new(expected),
            });
        }
        let mut pack = Self {
            graph: root_b3,
            abi: found,
            identity: body.identity,
            buckets: body.buckets,
            entries: body.entries,
            by_id: body.by_id,
            id_index: Vec::new(),
            plans: body.plans,
            heroes: body.heroes,
            units: body.units,
            scenes: body.scenes,
            ui_particles: body.ui_particles,
            maps: body.maps,
            boot_descriptor: body.boot_descriptor,
            match_descriptor: body.match_descriptor,
            raw_bytes: 0,
            stored_bytes: 0,
        };
        pack.validate()?;
        Ok(pack)
    }

    /// Convenience wrapper verifying an exact expected [`Identity`].
    pub fn open(bytes: &[u8], expected: Identity) -> Result<Self> {
        Self::open_manifest(bytes, None, Some(expected))
    }

    fn validate(&mut self) -> Result<()> {
        if self.entries.len() > MAX_ENTRIES {
            return Err(Error::Limit("entries"));
        }
        if self.buckets.len() > MAX_BUCKETS {
            return Err(Error::Limit("buckets"));
        }
        if self.by_id.len() != self.entries.len() {
            return Err(Error::Invalid("by_id table length"));
        }
        // Validate `by_id` is a strict permutation sorted by `entries[slot].id`.
        let mut seen_slot = vec![false; self.entries.len()];
        let mut prev_id: Option<Id> = None;
        for &slot_u32 in &self.by_id {
            let slot = slot_u32 as usize;
            let entry = self
                .entries
                .get(slot)
                .ok_or(Error::Invalid("by_id slot bounds"))?;
            if seen_slot[slot] {
                return Err(Error::Invalid("duplicate by_id slot"));
            }
            seen_slot[slot] = true;
            if prev_id.is_some_and(|p| p >= entry.id) {
                return Err(Error::Invalid("by_id sort order"));
            }
            prev_id = Some(entry.id);
        }
        self.build_id_index();

        // Validate contiguous bucket slot ranges, bucket deps, sizes, and entry membership.
        let mut cursor = 0usize;
        let bucket_count = self.buckets.len();
        for (ord, bucket) in self.buckets.iter().enumerate() {
            if bucket.name.is_empty()
                || bucket.name.len() > 128
                || bucket.name.chars().any(char::is_control)
            {
                return Err(Error::Invalid("bucket name"));
            }
            if bucket.stored_len == 0
                || bucket.stored_len as usize > MAX_BUNDLE_STORED
                || bucket.raw_len as usize > MAX_BUNDLE_RAW
            {
                return Err(Error::Limit("bucket size"));
            }
            let start = bucket.slot_start as usize;
            let end = bucket.slot_end as usize;
            if start != cursor || end < start || end > self.entries.len() {
                return Err(Error::Invalid("discontiguous bucket slots"));
            }
            if start == end && bucket.extra_slots.is_empty() {
                return Err(Error::Invalid("empty bucket"));
            }
            let expected_bid = BucketId(ord as u16);
            for entry in &self.entries[start..end] {
                if entry.bucket != Some(expected_bid) {
                    return Err(Error::Invalid("entry bucket assignment"));
                }
            }
            if !self.entries[start..end]
                .windows(2)
                .all(|pair| pair[0].id < pair[1].id)
            {
                return Err(Error::Invalid("bucket entry order"));
            }
            for &extra in &bucket.extra_slots {
                let s = extra as usize;
                let entry = self
                    .entries
                    .get(s)
                    .ok_or(Error::Invalid("extra slot bounds"))?;
                if entry.bucket.is_none() || (start..end).contains(&s) {
                    return Err(Error::Invalid("extra slot target"));
                }
            }
            if !bucket.extra_slots.windows(2).all(|w| w[0] < w[1]) {
                return Err(Error::Invalid("extra slot order"));
            }
            for &dep in &bucket.deps {
                if dep.index() >= bucket_count {
                    return Err(Error::Dependency);
                }
            }
            cursor = end;
            self.raw_bytes = self.raw_bytes.saturating_add(u64::from(bucket.raw_len));
            self.stored_bytes = self
                .stored_bytes
                .saturating_add(u64::from(bucket.stored_len));
            if self.raw_bytes > MAX_TOTAL_RAW {
                return Err(Error::Limit("decoded pack"));
            }
        }
        // Remaining tail slots (if any) must be absent (`bucket == None`) sorted by `Id`.
        for entry in &self.entries[cursor..] {
            if entry.bucket.is_some() {
                return Err(Error::Invalid("unassigned present entry"));
            }
        }
        if !self.entries[cursor..]
            .windows(2)
            .all(|pair| pair[0].id < pair[1].id)
        {
            return Err(Error::Invalid("absent entry order"));
        }

        // Validate dependency DAG (strictly lower `Kind` guarantees acyclicity).
        for entry in &self.entries {
            if (entry.bucket.is_none() && !entry.refs.is_empty())
                || !entry.refs.windows(2).all(|pair| pair[0] < pair[1])
                || entry
                    .refs
                    .iter()
                    .any(|id| id.kind >= entry.id.kind || self.lookup(*id).is_none())
            {
                return Err(Error::Dependency);
            }
        }

        // Validate cooked plans and lookup tables.
        let check_bids = |bids: &[BucketId]| -> Result<()> {
            if bids.iter().any(|b| b.index() >= bucket_count) {
                return Err(Error::Invalid("plan bucket id"));
            }
            Ok(())
        };
        for plan in &self.plans {
            check_bids(&plan.buckets)?;
        }
        if !self.heroes.windows(2).all(|w| w[0].hero_id < w[1].hero_id) {
            return Err(Error::Invalid("hero lookup order"));
        }
        for row in &self.heroes {
            check_bids(&row.buckets)?;
        }
        if !self.units.windows(2).all(|w| w[0].template < w[1].template) {
            return Err(Error::Invalid("unit lookup order"));
        }
        for row in &self.units {
            check_bids(&row.buckets)?;
        }
        if !self.scenes.windows(2).all(|w| w[0].name < w[1].name) {
            return Err(Error::Invalid("scene lookup order"));
        }
        for row in &self.scenes {
            check_bids(&row.buckets)?;
        }
        if !self.ui_particles.windows(2).all(|w| w[0].path < w[1].path) {
            return Err(Error::Invalid("ui particle lookup order"));
        }
        for row in &self.ui_particles {
            if row.bucket.index() >= bucket_count {
                return Err(Error::Invalid("ui particle bucket id"));
            }
        }
        if !self.maps.windows(2).all(|w| w[0].map_id < w[1].map_id) {
            return Err(Error::Invalid("map lookup order"));
        }
        for row in &self.maps {
            check_bids(&row.buckets)?;
        }
        if let Some(link) = self.boot_descriptor
            && self.lookup(link.id()).is_none()
        {
            return Err(Error::Dependency);
        }
        if let Some(link) = self.match_descriptor
            && self.lookup(link.id()).is_none()
        {
            return Err(Error::Dependency);
        }
        Ok(())
    }

    fn id_hash(id: Id) -> usize {
        let low = u64::from_le_bytes(id.digest()[0..8].try_into().expect("8 bytes"));
        let mixed = low ^ ((id.kind as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15));
        (mixed ^ (mixed >> 32)) as usize
    }

    fn build_id_index(&mut self) {
        if self.entries.is_empty() {
            self.id_index.clear();
            return;
        }
        let cap = (self.entries.len().saturating_mul(2))
            .next_power_of_two()
            .max(16);
        let mask = cap - 1;
        let mut table = vec![u32::MAX; cap];
        for (slot, entry) in self.entries.iter().enumerate() {
            let mut idx = Self::id_hash(entry.id) & mask;
            while table[idx] != u32::MAX {
                idx = (idx + 1) & mask;
            }
            table[idx] = slot as u32;
        }
        self.id_index = table;
    }

    #[must_use]
    pub fn lookup(&self, id: Id) -> Option<usize> {
        if self.id_index.is_empty() {
            return None;
        }
        let mask = self.id_index.len() - 1;
        let mut idx = Self::id_hash(id) & mask;
        loop {
            let slot = self.id_index[idx];
            if slot == u32::MAX {
                return None;
            }
            let slot_usize = slot as usize;
            if self.entries[slot_usize].id == id {
                return Some(slot_usize);
            }
            idx = (idx + 1) & mask;
        }
    }

    #[must_use]
    pub fn abi(&self) -> Abi {
        self.abi
    }

    #[must_use]
    pub fn identity(&self) -> Identity {
        self.identity
    }

    #[must_use]
    pub fn raw_bytes(&self) -> u64 {
        self.raw_bytes
    }

    #[must_use]
    pub fn stored_bytes(&self) -> u64 {
        self.stored_bytes
    }

    #[must_use]
    pub fn graph(&self) -> [u8; 32] {
        self.graph
    }

    #[must_use]
    pub fn buckets(&self) -> &[Bucket] {
        &self.buckets
    }

    #[must_use]
    pub fn bucket(&self, id: BucketId) -> Option<&Bucket> {
        self.buckets.get(id.index())
    }

    #[must_use]
    pub fn bucket_count(&self) -> usize {
        self.buckets.len()
    }

    #[must_use]
    pub fn entry_count(&self) -> usize {
        self.entries.len()
    }

    #[must_use]
    pub fn plans(&self) -> &[ScreenPlan] {
        &self.plans
    }

    #[must_use]
    pub fn plan_buckets(&self, screen: Screen) -> &[BucketId] {
        self.plans
            .iter()
            .find(|p| p.screen == screen)
            .map_or(&[], |p| p.buckets.as_slice())
    }

    #[must_use]
    pub fn has_map(&self, map_id: u16) -> bool {
        self.maps
            .binary_search_by_key(&map_id, |m| m.map_id)
            .is_ok()
    }

    #[must_use]
    pub fn map_buckets(&self, map_id: u16) -> &[BucketId] {
        self.maps
            .binary_search_by_key(&map_id, |m| m.map_id)
            .ok()
            .map_or(&[], |i| self.maps[i].buckets.as_slice())
    }

    #[must_use]
    pub fn maps(&self) -> &[MapBuckets] {
        &self.maps
    }

    #[must_use]
    pub fn hero_buckets(&self, hero_id: u16) -> &[BucketId] {
        self.heroes
            .binary_search_by_key(&hero_id, |h| h.hero_id)
            .ok()
            .map_or(&[], |i| self.heroes[i].buckets.as_slice())
    }

    #[must_use]
    pub fn heroes(&self) -> &[HeroBuckets] {
        &self.heroes
    }

    #[must_use]
    pub fn unit_buckets(&self, template: TemplateId) -> &[BucketId] {
        self.units
            .binary_search_by_key(&template, |u| u.template)
            .ok()
            .map_or(&[], |i| self.units[i].buckets.as_slice())
    }

    #[must_use]
    pub fn units(&self) -> &[UnitBucket] {
        &self.units
    }

    #[must_use]
    pub fn scene_buckets(&self, name: &str) -> &[BucketId] {
        let lower = name.to_ascii_lowercase();
        self.scenes
            .binary_search_by(|s| s.name.as_str().cmp(lower.as_str()))
            .ok()
            .map_or(&[], |i| self.scenes[i].buckets.as_slice())
    }

    #[must_use]
    pub fn scenes(&self) -> &[SceneBuckets] {
        &self.scenes
    }

    #[must_use]
    pub fn ui_particle_bucket(&self, path: &str) -> Option<BucketId> {
        let lower = path.to_ascii_lowercase();
        self.ui_particles
            .binary_search_by(|p| p.path.as_str().cmp(lower.as_str()))
            .ok()
            .map(|i| self.ui_particles[i].bucket)
    }

    #[must_use]
    pub fn ui_particles(&self) -> &[UiParticleBucket] {
        &self.ui_particles
    }

    #[must_use]
    pub fn boot_descriptor_link(&self) -> Option<Link<BootDescriptor>> {
        self.boot_descriptor
    }

    #[must_use]
    pub fn match_descriptor_link(&self) -> Option<Link<MatchDescriptor>> {
        self.match_descriptor
    }

    #[must_use]
    pub fn boot_descriptor_key(&self) -> Option<AssetKey<BootDescriptor>> {
        self.key(self.boot_descriptor?)
    }

    #[must_use]
    pub fn match_descriptor_key(&self) -> Option<AssetKey<MatchDescriptor>> {
        self.key(self.match_descriptor?)
    }

    pub fn key<T: Asset>(&self, link: Link<T>) -> Option<AssetKey<T>> {
        Some(AssetKey::new(self.graph, self.lookup(link.id())?))
    }

    pub fn keys<T: Asset>(&self) -> impl Iterator<Item = AssetKey<T>> + '_ {
        self.entries
            .iter()
            .enumerate()
            .filter(|(_, e)| e.id.kind == T::KIND)
            .map(|(slot, _)| AssetKey::new(self.graph, slot))
    }

    /// Yield only keys of type `T` within the slot slice `range` (O(range.len())).
    pub fn keys_in<T: Asset>(&self, range: Range<usize>) -> impl Iterator<Item = AssetKey<T>> + '_ {
        let end = range.end.min(self.entries.len());
        let start = range.start.min(end);
        self.entries[start..end]
            .iter()
            .enumerate()
            .filter(|(_, e)| e.id.kind == T::KIND)
            .map(move |(offset, _)| AssetKey::new(self.graph, start + offset))
    }

    pub fn slots(&self) -> impl Iterator<Item = (crate::Kind, bool)> + '_ {
        self.entries
            .iter()
            .map(|entry| (entry.id.kind, entry.bucket.is_some()))
    }

    pub fn request_for_bucket(&self, bucket: BucketId, epoch: Epoch) -> Option<Request> {
        if bucket.index() >= self.buckets.len() {
            return None;
        }
        Some(self.request_at(bucket.index(), epoch))
    }

    /// Expand a set of requested buckets to include their transitive `Bucket::deps` in
    /// canonical `BucketId` order.
    #[must_use]
    pub fn expand_bucket_requests(&self, roots: &[BucketId], epoch: Epoch) -> Vec<Request> {
        let mut seen = BTreeSet::new();
        let mut stack: Vec<BucketId> = roots.to_vec();
        while let Some(bid) = stack.pop() {
            if bid.index() >= self.buckets.len() || !seen.insert(bid) {
                continue;
            }
            for &dep in &self.buckets[bid.index()].deps {
                if !seen.contains(&dep) {
                    stack.push(dep);
                }
            }
        }
        seen.into_iter()
            .map(|bid| self.request_at(bid.index(), epoch))
            .collect()
    }

    pub fn request<T: Asset>(&self, key: AssetKey<T>, epoch: Epoch) -> Option<Request> {
        if key.graph != self.graph {
            return None;
        }
        let bid = self.entries.get(key.slot)?.bucket?;
        Some(self.request_at(bid.index(), epoch))
    }

    /// Distinct bucket requests for the transitive asset closure of `key`, in bucket order.
    /// Respects `extra_slots` on already-selected buckets so entries duplicated via `extra_slots`
    /// never pull unrelated hero/map buckets while guaranteeing every transitive `ref` is covered.
    pub fn closure<T: Asset>(&self, key: AssetKey<T>, epoch: Epoch) -> Result<Vec<Request>> {
        if key.graph != self.graph {
            return Err(Error::Stale);
        }
        let mut pending = BTreeSet::from([key.slot]);
        let mut visited = BTreeSet::new();
        let mut buckets = BTreeSet::new();
        let mut extra_covered = BTreeSet::new();
        while let Some(slot) = pending.pop_first() {
            if !visited.insert(slot) {
                continue;
            }
            let entry = &self.entries[slot];
            if let Some(bid) = entry.bucket
                && !buckets.contains(&bid.index())
                && !extra_covered.contains(&slot)
            {
                buckets.insert(bid.index());
                let b = &self.buckets[bid.index()];
                for &s in &b.extra_slots {
                    extra_covered.insert(s as usize);
                }
            }
            for id in &entry.refs {
                let child = self.lookup(*id).ok_or(Error::Dependency)?;
                if !visited.contains(&child) {
                    pending.insert(child);
                }
            }
        }
        Ok(buckets
            .into_iter()
            .map(|i| self.request_at(i, epoch))
            .collect())
    }

    /// Visit every slot in the transitive dependency closure of `root_slot`, returning
    /// `Ok(false)` early as soon as `predicate(slot)` returns `false`.
    pub(crate) fn all_closure_slots(
        &self,
        root_slot: usize,
        mut predicate: impl FnMut(usize) -> bool,
    ) -> Result<bool> {
        if root_slot >= self.entries.len() {
            return Err(Error::Invalid("slot index"));
        }
        let mut stack = vec![root_slot];
        let mut visited = BTreeSet::from([root_slot]);
        while let Some(slot) = stack.pop() {
            if !predicate(slot) {
                return Ok(false);
            }
            let entry = &self.entries[slot];
            for id in &entry.refs {
                let child = self.lookup(*id).ok_or(Error::Dependency)?;
                if visited.insert(child) {
                    stack.push(child);
                }
            }
        }
        Ok(true)
    }

    pub(crate) fn entry_kind(&self, slot: usize) -> Option<crate::Kind> {
        self.entries.get(slot).map(|e| e.id.kind)
    }

    pub(crate) fn entry_bucket(&self, slot: usize) -> Option<BucketId> {
        self.entries.get(slot).and_then(|e| e.bucket)
    }

    #[must_use]
    pub fn entry_refs(&self, slot: usize) -> Option<&[Id]> {
        self.entries.get(slot).map(|e| e.refs.as_slice())
    }

    pub fn requests(&self, epoch: Epoch) -> impl ExactSizeIterator<Item = Request> + '_ {
        (0..self.buckets.len()).map(move |slot| self.request_at(slot, epoch))
    }

    fn request_at(&self, ordinal: usize, epoch: Epoch) -> Request {
        let bucket = &self.buckets[ordinal];
        Request {
            ordinal,
            epoch,
            graph: self.graph,
            codec: bucket.codec,
            stored_len: bucket.stored_len,
            raw_len: bucket.raw_len,
            digest: bucket.bundle_b3,
            raw_digest: bucket.raw_digest,
        }
    }

    pub(crate) fn bucket_for_request(&self, request: Request) -> Result<&Bucket> {
        if request.graph != self.graph {
            return Err(Error::Stale);
        }
        self.buckets
            .get(request.ordinal)
            .ok_or(Error::Invalid("bucket ordinal"))
    }

    /// Worker-side decode of raw wire/disk `.gd2b` bundle bytes into a validated [`Completion`].
    pub fn decode(&self, request: Request, bytes: &[u8]) -> Result<Completion> {
        let bucket = self.bucket_for_request(request)?;
        if bytes.len() != request.byte_len() {
            return Err(Error::Invalid("bundle size"));
        }
        let decoded = bundle::decode_bundle_wire(
            request.ordinal as u16,
            Some(request.digest),
            request.raw_len,
            request.raw_digest,
            bytes,
        )?;
        self.materialize_completion(request, bucket, &decoded.meta, decoded.bulk)
    }

    /// Main-thread materialization of a flat decoded buffer transferred zero-copy from a
    /// browser Web Worker (skipping wire BLAKE3 and decompression on the main thread).
    pub fn decode_flat(&self, request: Request, flat: &[u8]) -> Result<Completion> {
        let (meta, bulk) =
            bundle::unpack_decoded_bundle_flat(request.ordinal as u16, request.raw_len, flat)?;
        self.decode_parts(request, meta, bulk)
    }

    /// Main-thread materialization from already-separated `(meta, AlignedBuf)` (used on `wasm32`
    /// when `bulk` was copied directly from a JS `Uint8Array` into `AlignedBufMut`).
    pub fn decode_parts(
        &self,
        request: Request,
        meta: &[u8],
        bulk: crate::aligned::AlignedBuf,
    ) -> Result<Completion> {
        let bucket = self.bucket_for_request(request)?;
        let total = meta
            .len()
            .checked_add(bulk.len())
            .ok_or(Error::Limit("bundle raw bytes"))?;
        if total != request.raw_len as usize {
            return Err(Error::Invalid("bundle raw length"));
        }
        self.materialize_completion(request, bucket, meta, bulk)
    }

    fn materialize_completion(
        &self,
        request: Request,
        bucket: &Bucket,
        meta: &[u8],
        bulk: crate::aligned::AlignedBuf,
    ) -> Result<Completion> {
        let primary_range = bucket.slots();
        let total_entries = primary_range.len() + bucket.extra_slots.len();
        let budget = meta.len().saturating_mul(6).saturating_add(8192);
        let mut reader = Reader::new(meta, budget);
        let count = u32::read(&mut reader)? as usize;
        if count != total_entries {
            return Err(Error::Invalid("bundle entry count"));
        }
        let mut pages = Vec::with_capacity(total_entries);
        let mut slots = Vec::with_capacity(total_entries);
        let mut meta_heap = 0usize;

        for slot in primary_range
            .clone()
            .chain(bucket.extra_slots.iter().map(|&s| s as usize))
        {
            let entry = &self.entries[slot];
            let (page, used) = Page::decode_from_bundle(
                entry.id.kind,
                self.identity.tier,
                &entry.refs,
                &mut reader,
                &bulk,
            )?;
            meta_heap += used;
            slots.push(slot);
            pages.push(page);
        }
        reader.end()?;
        let heap_bytes = meta_heap.saturating_add(bulk.len());
        Ok(Completion {
            request,
            primary_range,
            slots: slots.into(),
            meta_heap_bytes: meta_heap,
            heap_bytes,
            pages: std::sync::Arc::new(pages),
        })
    }
}

/// Content-addressed logical bundle fetch request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Request {
    pub(crate) epoch: Epoch,
    pub(crate) graph: [u8; 32],
    ordinal: usize,
    codec: Codec,
    stored_len: u32,
    raw_len: u32,
    digest: [u8; 32],
    raw_digest: [u8; 32],
}

impl Request {
    #[must_use]
    pub const fn ordinal(self) -> usize {
        self.ordinal
    }

    #[must_use]
    pub const fn bucket(self) -> BucketId {
        BucketId(self.ordinal as u16)
    }

    #[must_use]
    pub const fn codec(self) -> Codec {
        self.codec
    }

    #[must_use]
    pub const fn byte_len(self) -> usize {
        self.stored_len as usize
    }

    #[must_use]
    pub const fn raw_len(self) -> u32 {
        self.raw_len
    }

    #[must_use]
    pub const fn digest(self) -> [u8; 32] {
        self.digest
    }

    #[must_use]
    pub const fn raw_digest(self) -> [u8; 32] {
        self.raw_digest
    }

    #[must_use]
    pub const fn epoch(self) -> Epoch {
        self.epoch
    }
}
