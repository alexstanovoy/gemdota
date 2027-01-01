//! Cook policy. Roots and discovered dependencies share one ordered work list.
//! Importers enqueue children in lower graph strata, so each runs exactly once.
//!
//! The imports of one stratum do not wait for each other and run on all cores, as do the encoders of
//! bundles. What they make is put together in the order of the work list, so a pack is the same
//! whatever the number of threads.
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use rayon::prelude::*;

use super::{
    Install,
    install::compiled,
    parallel::in_order,
    textures::{Trim, texture_with_svg_size},
};
use crate::{COOK_FINGERPRINT, Error, Result};
use gemdota_assets::{
    Appearance, Asset, BootDescriptor, Codec, EncodedStore, Id, Identity, Kind, Link,
    MatchDescriptor, Material, Model, ParticleSet, PartitionLayout, PreparedEntry, SoundBank,
    SourceModel, SourcePanorama, SourceParticle, SourceSnapshot, SourceSound, Texture, Tier, World,
    WorldChunk, Writer,
    descriptor::logical_link,
    texture::{Class, Role},
};
use gemdota_wire::Wire;

pub struct Plan {
    tier: Tier,
    skip: u8,
    pending: BTreeMap<Id, Job>,
    ready: BTreeMap<Id, (Link<Appearance>, Appearance)>,
    boot_descriptor: Option<BootDescriptor>,
    match_descriptor: Option<MatchDescriptor>,
    overviews: Arc<BTreeMap<String, Vec<u8>>>,
    /// The units a world leaves out because they are drawn as units, by the world's path.
    units: Arc<BTreeMap<String, BTreeSet<String>>>,
    svg_sizes: BTreeMap<Id, [u32; 2]>,
    /// The skins that models are ever shown in, where it is known. The others bring no materials.
    worn_skins: BTreeMap<Id, BTreeSet<usize>>,
    /// Of whatever is asked for now.
    detail: Detail,
}

struct Job {
    path: String,
    task: Task,
    detail: Detail,
}

/// How much of a texture is ever seen. The most that anybody asks for counts.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
enum Detail {
    /// Of what plays on the small portrait of a match, and nowhere else.
    Portrait,
    /// Of a model that never fills a screen: what particles draw, and what a hero turns into, which
    /// no page of the menu shows.
    Distant,
    /// Of what particles draw by themselves, pictures on a sheet more often than not.
    Sheet,
    #[default]
    Full,
}

/// The longest side of a [`Detail::Distant`] texture. Seen from afar, or as a part of a hero, such a
/// model is some hundred pixels large, on the largest screens too.
const MAX_DISTANT_SIDE: u32 = 1024;
/// The longest side of a [`Detail::Sheet`] texture, but for one whose pictures would be smaller than
/// [`MIN_PICTURE_SIDE`] then. Most sprites of a spell are up to two hundred pixels large on a screen
/// and soft all over: smoke, fire and light.
const MAX_SHEET_SIDE: u32 = 1024;
const MIN_PICTURE_SIDE: u32 = 80;
/// The same two of a [`Detail::Portrait`] texture. The portrait is a sixth as high as a screen, so a
/// sprite on it is no larger than half of what it would be in the match.
const MAX_PORTRAIT_SIDE: u32 = MAX_SHEET_SIDE / 2;
const MIN_PORTRAIT_PICTURE_SIDE: u32 = MIN_PICTURE_SIDE / 2;

impl Detail {
    fn trim(self, levels: u8) -> Trim {
        let (longest, picture) = match self {
            Self::Portrait => (Some(MAX_PORTRAIT_SIDE), MIN_PORTRAIT_PICTURE_SIDE),
            Self::Distant => (Some(MAX_DISTANT_SIDE), 0),
            Self::Sheet => (Some(MAX_SHEET_SIDE), MIN_PICTURE_SIDE),
            Self::Full => (None, 0),
        };
        Trim {
            levels,
            longest,
            picture,
        }
    }
}

enum Task {
    World(Link<World>),
    WorldChunk(Link<WorldChunk>, Box<WorldChunk>),
    Model {
        key: Link<Model>,
        class: Class,
        keep_source: bool,
    },
    Original(Link<SourceModel>),
    Addon(Link<SourceSound>, SourceSound),
    SoundBank(Link<SoundBank>, SoundBank),
    Particle(Link<SourceParticle>),
    Snapshot(Link<SourceSnapshot>),
    Tree(Link<ParticleSet>, Class),
    Sound(Link<SourceSound>),
    Panorama(Link<SourcePanorama>),
    PanoramaBytes(Link<SourcePanorama>, SourcePanorama),
    Texture(Link<Texture>, Class, Role),
    TextureBytes(Link<Texture>, Box<Texture>),
    Material(Link<Material>, Class),
}

/// Optional bundle encoding, store-streaming, and reuse controls for [`Plan::cook_partitioned_with`].
#[derive(Default)]
pub struct EncodeOptions<'a> {
    /// Zstd compression level when `codec == Codec::Zstd` (defaults to [`crate::codec::DEFAULT_ZSTD_LEVEL`]).
    pub zstd_level: Option<i32>,
    /// When set, verify and write each encoded bundle to `blobs/` as workers finish, freeing its
    /// in-memory payload bytes immediately while holding a shared write lease against [`gemdota_assets::Cache::gc`].
    pub stream_to: Option<&'a gemdota_assets::Cache>,
    /// When set, reuse unchanged bundles from an earlier store published with the same encoder stamp.
    pub reuse_from: Option<&'a gemdota_assets::Previous>,
}

pub struct Cooked {
    pub identity: Identity,
    pub store: EncodedStore,
    /// Explicit absent entries, retained for the asset coverage report.
    pub missing: Vec<String>,
}

impl Cooked {
    /// What was cooked, for whoever is going to use it: an error if the install lacks any of it.
    pub fn complete(&self) -> Result<&EncodedStore> {
        if self.missing.is_empty() {
            return Ok(&self.store);
        }
        let first = self.missing.iter().take(8).cloned();
        Err(Error::Incomplete {
            count: self.missing.len(),
            first: first.collect(),
        })
    }
}

impl Plan {
    pub fn new(tier: Tier, skip_top_mips: u8) -> Self {
        Self {
            tier,
            skip: skip_top_mips,
            pending: BTreeMap::new(),
            ready: BTreeMap::new(),
            boot_descriptor: None,
            match_descriptor: None,
            overviews: Arc::default(),
            units: Arc::default(),
            svg_sizes: BTreeMap::new(),
            worn_skins: BTreeMap::new(),
            detail: Detail::Full,
        }
    }

    pub fn set_boot_descriptor(&mut self, desc: BootDescriptor) -> Link<BootDescriptor> {
        self.boot_descriptor = Some(desc);
        Link::boot_descriptor()
    }

    pub fn set_match_descriptor(&mut self, desc: MatchDescriptor) -> Link<MatchDescriptor> {
        self.match_descriptor = Some(desc);
        Link::match_descriptor()
    }

    /// Supply loose overview metadata (`resource/overviews/<map>.txt`) for an addon map
    /// whose overview file lives outside the VPK archive.
    pub fn set_overview(&mut self, world_path: &str, bytes: Vec<u8>) {
        Arc::make_mut(&mut self.overviews).insert(compiled(world_path), bytes);
    }

    pub(super) fn overview_for(&self, world_path: &str) -> Option<&[u8]> {
        self.overviews.get(&compiled(world_path)).map(Vec::as_slice)
    }

    /// Leave the units of these names out of a world.
    pub(super) fn leave_out(&mut self, world_path: &str, units: BTreeSet<String>) {
        Arc::make_mut(&mut self.units).insert(compiled(world_path), units);
    }

    pub(super) fn units_on(&self, world_path: &str) -> Option<&BTreeSet<String>> {
        self.units.get(&compiled(world_path))
    }

    pub(super) fn pending_path(&self, id: Id) -> Option<&str> {
        self.pending.get(&id).map(|job| job.path.as_str())
    }

    /// Bind an already resolved appearance to this plan. Its identity includes
    /// the selected gear, form, placement and every active modifier.
    pub fn appearance(&mut self, manifest: Appearance) -> Result<Link<Appearance>> {
        manifest.inspect(self.tier)?;
        let mut bytes = Vec::new();
        manifest.write(&mut bytes);
        let key = Link::from_digest(
            *blake3::hash(&bytes)
                .as_bytes()
                .first_chunk()
                .expect("128 bits"),
        );
        if self.ready.len() >= 1 << 18 {
            return Err(Error::Limit("appearances"));
        }
        self.ready.entry(key.id()).or_insert((key, manifest));
        Ok(key)
    }

    pub fn world(&mut self, path: &str) -> Result<Link<World>> {
        self.schedule(path, &[], Task::World)
    }
    pub(super) fn tier(&self) -> Tier {
        self.tier
    }

    pub(super) fn cooked_texture(&mut self, path: &str, texture: Texture) -> Result<Link<Texture>> {
        texture.inspect(self.tier)?;
        let digest = asset_content_digest(&texture)?;
        self.exact(path, &digest, |link| {
            Task::TextureBytes(link, Box::new(texture))
        })
    }

    pub(super) fn world_chunk(&mut self, chunk: WorldChunk) -> Result<Link<WorldChunk>> {
        chunk.inspect(self.tier)?;
        let digest = asset_content_digest(&chunk)?;
        self.exact("world/chunk.gd2wc", &digest, |link| {
            Task::WorldChunk(link, Box::new(chunk))
        })
    }
    pub fn panorama_file(&mut self, path: &str) -> Result<Link<SourcePanorama>> {
        self.exact(path, &[], Task::Panorama)
    }
    pub fn panorama_bytes(&mut self, path: &str, bytes: Vec<u8>) -> Result<Link<SourcePanorama>> {
        self.exact(path, &[], |link| {
            Task::PanoramaBytes(
                link,
                SourcePanorama {
                    bytes: bytes.into(),
                },
            )
        })
    }
    pub fn sound_file(&mut self, path: &str) -> Result<Link<SourceSound>> {
        self.exact(path, &[], Task::Sound)
    }
    /// Store a pre-cooked binary `SoundBank` blob directly in the pack, keyed by its content hash.
    pub fn sound_bank(&mut self, bytes: Vec<u8>) -> Result<Link<SoundBank>> {
        let digest = blake3::hash(&bytes);
        self.exact("sound/bank.gd2snd", digest.as_bytes(), |link| {
            Task::SoundBank(
                link,
                SoundBank {
                    bytes: bytes.into(),
                    clips: Vec::new(),
                },
            )
        })
    }
    /// Store one speaker's cooked voice bank under the name its class alone gives. Whoever asks
    /// for it gets its clips as well.
    pub fn voice_bank(
        &mut self,
        speaker: &str,
        bytes: Vec<u8>,
        clips: Vec<Link<SourceSound>>,
    ) -> Result<Link<SoundBank>> {
        let link = Link::<SoundBank>::voice(speaker)?;
        let bank = SoundBank {
            bytes: bytes.into(),
            clips,
        };
        self.exact(
            &format!("voice/{}.gd2vox", speaker.to_ascii_lowercase()),
            &[],
            |key| {
                debug_assert_eq!(key, link);
                Task::SoundBank(key, bank)
            },
        )
    }
    pub fn particle(&mut self, path: &str, class: Class) -> Result<Link<ParticleSet>> {
        self.schedule(path, &[class as u8], |key| Task::Tree(key, class))
    }
    /// Schedule a particle system whose models are never large on a screen: one of a match, which its
    /// camera sees from afar, or one that a hero wears, whose parts are smaller than the hero.
    pub(super) fn distant_particle(
        &mut self,
        path: &str,
        class: Class,
    ) -> Result<Link<ParticleSet>> {
        let detail = std::mem::replace(&mut self.detail, Detail::Distant);
        let link = self.particle(path, class);
        self.detail = detail;
        link
    }

    /// Schedule a particle system that plays on the small portrait of a match.
    pub(super) fn portrait_particle(
        &mut self,
        path: &str,
        class: Class,
    ) -> Result<Link<ParticleSet>> {
        let detail = std::mem::replace(&mut self.detail, Detail::Portrait);
        let link = self.particle(path, class);
        self.detail = detail;
        link
    }

    /// Schedule a model that only a match ever shows, to its camera and on the small portrait.
    pub(super) fn distant_model(&mut self, path: &str, class: Class) -> Result<Link<Model>> {
        let detail = std::mem::replace(&mut self.detail, Detail::Distant);
        let link = self.model(path, class);
        self.detail = detail;
        link
    }

    /// Schedule a material whose textures need at most [`Detail::Distant`] resolution, such as a
    /// portrait backdrop behind a small HUD panel.
    pub(super) fn distant_material(&mut self, path: &str, class: Class) -> Result<Link<Material>> {
        let detail = std::mem::replace(&mut self.detail, Detail::Distant);
        let link = self.material(path, class);
        self.detail = detail;
        link
    }

    /// Schedule what a particle system draws by itself, a sheet of pictures more often than not.
    pub(super) fn sprite(&mut self, path: &str, class: Class) -> Result<Link<Texture>> {
        let least = match self.detail {
            Detail::Portrait => Detail::Portrait,
            _ => Detail::Sheet,
        };
        let detail = std::mem::replace(&mut self.detail, least);
        let link = self.texture(path, class, Role::Colour);
        self.detail = detail;
        link
    }

    pub fn source_snapshot(&mut self, path: &str) -> Result<Link<SourceSnapshot>> {
        self.schedule(path, &[], Task::Snapshot)
    }
    pub fn source_particle(&mut self, path: &str) -> Result<Link<SourceParticle>> {
        self.schedule(path, &[], Task::Particle)
    }
    pub(super) fn addon_clip(
        &mut self,
        path: &str,
        bank: &str,
        bytes: Vec<u8>,
    ) -> Result<Link<SourceSound>> {
        let mut variant = bank.as_bytes().to_vec();
        variant.extend(blake3::hash(&bytes).as_bytes());
        self.exact(path, &variant, |link| {
            Task::Addon(
                link,
                SourceSound {
                    bytes: bytes.into(),
                },
            )
        })
    }

    pub fn source_sound(&mut self, path: &str) -> Result<Link<SourceSound>> {
        self.schedule(path, &[], Task::Sound)
    }
    pub fn source_panorama(&mut self, path: &str) -> Result<Link<SourcePanorama>> {
        self.schedule(path, &[], Task::Panorama)
    }

    /// Schedule an actor/animated model whose `SourceModel` bytes are retained for
    /// runtime `SequenceGraph` / hitbox hydration.
    pub fn model(&mut self, path: &str, class: Class) -> Result<Link<Model>> {
        self.schedule_model(path, class, true)
    }

    /// Schedule a static model (world prop, wearable, or particle mesh) without packing
    /// dead `SourceModel` bytes. Upgrading to `keep_source = true` if also scheduled by
    /// `Plan::model` is order-independent.
    pub fn static_model(&mut self, path: &str, class: Class) -> Result<Link<Model>> {
        self.schedule_model(path, class, false)
    }

    fn schedule_model(
        &mut self,
        path: &str,
        class: Class,
        keep_source: bool,
    ) -> Result<Link<Model>> {
        let compiled_path = compiled(path);
        let (normalized, key) = logical_link::<Model>(&compiled_path, &[class as u8])?;
        if self.pending.len() >= 1 << 18 && !self.pending.contains_key(&key.id()) {
            return Err(Error::Limit("cook queue"));
        }
        let task = Task::Model {
            key,
            class,
            keep_source,
        };
        self.enqueue(
            key.id(),
            Job {
                path: normalized,
                task,
                detail: self.detail,
            },
        );
        Ok(key)
    }

    /// Whoever asks first for an asset decides how it is imported, but the source of a model is kept
    /// if anybody needs it, and as much detail as anybody does.
    fn enqueue(&mut self, id: Id, job: Job) {
        let keeps = matches!(
            job.task,
            Task::Model {
                keep_source: true,
                ..
            }
        );
        let detail = job.detail;
        let known = self.pending.entry(id).or_insert(job);
        known.detail = known.detail.max(detail);
        if keeps && let Task::Model { keep_source, .. } = &mut known.task {
            *keep_source = true;
        }
    }

    pub fn source_model(&mut self, path: &str) -> Result<Link<SourceModel>> {
        self.schedule(path, &[], Task::Original)
    }

    pub fn texture(&mut self, path: &str, class: Class, role: Role) -> Result<Link<Texture>> {
        if path.ends_with(".png") {
            return self.exact(path, &[class as u8, role as u8], |key| {
                Task::Texture(key, class, role)
            });
        }
        self.schedule(path, &[class as u8, role as u8], |key| {
            Task::Texture(key, class, role)
        })
    }

    /// Schedule a texture with an explicit minimum SVG rasterization target extent
    /// (accumulating the maximum requested width and height across all XML references).
    pub fn texture_sized(
        &mut self,
        path: &str,
        class: Class,
        role: Role,
        svg_size: Option<[u32; 2]>,
    ) -> Result<Link<Texture>> {
        let link = self.texture(path, class, role)?;
        if let Some([w, h]) = svg_size
            && w > 0
            && h > 0
        {
            let clamped = [w.min(2048), h.min(2048)];
            self.widen_svg(link.id(), clamped);
        }
        Ok(link)
    }

    fn widen_svg(&mut self, id: Id, size: [u32; 2]) {
        let widest = self.svg_sizes.entry(id).or_insert(size);
        *widest = [widest[0].max(size[0]), widest[1].max(size[1])];
    }

    /// Tells that a model of a world is shown in this skin, and in no other than was told of. It must
    /// be before the model is imported.
    pub(super) fn wear(&mut self, model: &str, skin: usize) -> Result<()> {
        let (_, link) = logical_link::<Model>(&compiled(model), &[Class::World as u8])?;
        self.worn_skins.entry(link.id()).or_default().insert(skin);
        Ok(())
    }

    pub fn material(&mut self, path: &str, class: Class) -> Result<Link<Material>> {
        self.schedule(path, &[class as u8], |key| Task::Material(key, class))
    }

    fn schedule<T: Asset>(
        &mut self,
        path: &str,
        variant: &[u8],
        task: impl FnOnce(Link<T>) -> Task,
    ) -> Result<Link<T>> {
        self.exact(&compiled(path), variant, task)
    }

    fn exact<T: Asset>(
        &mut self,
        path: &str,
        variant: &[u8],
        task: impl FnOnce(Link<T>) -> Task,
    ) -> Result<Link<T>> {
        let (path, key) = logical_link(path, variant)?;
        if self.pending.len() >= 1 << 18 {
            return Err(Error::Limit("cook queue"));
        }
        let detail = self.detail;
        let known = self.pending.entry(key.id()).or_insert_with(|| Job {
            path,
            task: task(key),
            detail,
        });
        known.detail = known.detail.max(detail);
        Ok(key)
    }

    pub fn identity(&self, install: &Install, digest: [u8; 32]) -> Identity {
        self.identity_with_codec(install, digest, Codec::Lz4)
    }

    pub fn identity_with_codec(
        &self,
        install: &Install,
        digest: [u8; 32],
        codec: Codec,
    ) -> Identity {
        let mut bytes = vec![self.skip, codec as u8];
        let archives = install
            .packages()
            .map(|p| canonical_archive_label(p.dir_path()))
            .collect::<Vec<_>>();
        archives.write(&mut bytes);
        install.shared().is_some().write(&mut bytes);
        for id in self.pending.keys().chain(self.ready.keys()) {
            id.write(&mut bytes);
        }
        if self.boot_descriptor.is_some() {
            Link::boot_descriptor().id().write(&mut bytes);
        }
        if self.match_descriptor.is_some() {
            Link::match_descriptor().id().write(&mut bytes);
        }
        for (id, dims) in &self.svg_sizes {
            id.write(&mut bytes);
            dims[0].write(&mut bytes);
            dims[1].write(&mut bytes);
        }
        Identity::new(
            COOK_FINGERPRINT,
            digest,
            *blake3::hash(&bytes).as_bytes(),
            self.tier,
        )
    }

    pub fn cook(self, install: &Install, digest: [u8; 32]) -> Result<Cooked> {
        let identity = self.identity(install, digest);
        let (writer, _, missing) = self.populate_writer(install, identity)?;
        Ok(Cooked {
            identity,
            store: writer.finish()?,
            missing,
        })
    }

    /// Cook and emit a Pack v13 unified CAS store using an explicit logical partition layout
    /// and deterministic frame codec (`Zstd`, `Lz4`, or `Raw`).
    pub fn cook_partitioned<F>(
        self,
        install: &Install,
        digest: [u8; 32],
        codec: Codec,
        build_layout: F,
    ) -> Result<Cooked>
    where
        F: FnOnce(&Writer, BTreeMap<Id, String>) -> Result<PartitionLayout>,
    {
        self.cook_partitioned_with(
            install,
            digest,
            codec,
            EncodeOptions::default(),
            build_layout,
        )
    }

    /// Like [`Self::cook_partitioned`], with explicit Zstd level, streaming bundle writes, and
    /// encoder-stamped incremental bundle reuse.
    pub fn cook_partitioned_with<F>(
        self,
        install: &Install,
        digest: [u8; 32],
        codec: Codec,
        encode: EncodeOptions<'_>,
        build_layout: F,
    ) -> Result<Cooked>
    where
        F: FnOnce(&Writer, BTreeMap<Id, String>) -> Result<PartitionLayout>,
    {
        let zstd_level = encode
            .zstd_level
            .unwrap_or(super::codec::DEFAULT_ZSTD_LEVEL);
        let identity = self.identity_with_codec(install, digest, codec);
        let (writer, entry_keys, missing) = self.populate_writer(install, identity)?;
        let layout = build_layout(&writer, entry_keys)?;
        let partition = writer.partition(layout)?;
        let _lease = encode
            .stream_to
            .map(gemdota_assets::Cache::write_lease)
            .transpose()?;
        let held = |digest: &[u8; 32], bucket: u16| encode.reuse_from?.bundle(digest, bucket);
        let previous = encode
            .reuse_from
            .map(|_| &held as &gemdota_assets::pack::Held<'_>);
        // The largest take longest, so they go first. Each has an encoder of its own, so that its
        // bytes do not depend on what the same thread encoded before.
        let mut order: Vec<usize> = (0..partition.bucket_count()).collect();
        order.sort_by_cached_key(|&ord| std::cmp::Reverse(partition.bucket_raw_bytes(ord)));
        let mut buckets = in_order(order.into_par_iter().with_max_len(1), |ord| {
            let mut encoder = super::codec::FrameEncoder::with_zstd_level(codec, zstd_level)?;
            let mut bucket =
                partition.encode_bucket_after(previous, ord, |raw| encoder.encode(raw))?;
            if let Some(cache) = encode.stream_to {
                cache.store_ahead(bucket.bundle_mut())?;
            }
            Ok((ord, bucket))
        })?;
        buckets.sort_unstable_by_key(|&(ord, _)| ord);
        let buckets = buckets.into_iter().map(|(_, bucket)| bucket).collect();
        let mut encoder = super::codec::FrameEncoder::with_zstd_level(codec, zstd_level)?;
        let store = partition.finish(buckets, |raw| encoder.encode(raw))?;
        Ok(Cooked {
            identity,
            store,
            missing,
        })
    }

    fn populate_writer(
        mut self,
        install: &Install,
        identity: Identity,
    ) -> Result<(Writer, BTreeMap<Id, String>, Vec<String>)> {
        let mut writer = Writer::new(identity, 8 << 20)?;
        let mut entry_keys = BTreeMap::new();
        let mut missing = Vec::new();
        if let Some(boot_desc) = self.boot_descriptor.take() {
            let link = Link::boot_descriptor();
            entry_keys.insert(link.id(), "descriptor/boot".to_owned());
            writer.insert(link, &boot_desc)?;
        }
        if let Some(match_desc) = self.match_descriptor.take() {
            let link = Link::match_descriptor();
            entry_keys.insert(link.id(), "descriptor/match".to_owned());
            writer.insert(link, &match_desc)?;
        }
        for (id, (key, appearance)) in std::mem::take(&mut self.ready) {
            entry_keys.insert(id, appearance_entry_key(&appearance));
            writer.insert(key, &appearance)?;
        }
        while let Some(stratum) = self.pop_stratum() {
            for (id, job) in &stratum {
                entry_keys.insert(*id, canonical_job_key(job));
            }
            let imports = in_order(stratum.into_par_iter().rev(), |(id, job)| {
                self.import_alone(install, id, job)
            })?;
            for import in imports {
                match import {
                    Import::Made { entry, children } => {
                        writer.insert_prepared(*entry)?;
                        self.absorb(*children)?;
                    }
                    Import::Absent { id, path } => {
                        entry_keys.remove(&id);
                        writer.absent(id)?;
                        missing.push(path);
                    }
                }
            }
        }
        Ok((writer, entry_keys, missing))
    }

    /// Take every job of the highest kind that is left. None of them can add another one to it.
    fn pop_stratum(&mut self) -> Option<Vec<(Id, Job)>> {
        let (&highest, _) = self.pending.last_key_value()?;
        let lowest = Id::from_parts(highest.kind(), [0; 16]);
        Some(self.pending.split_off(&lowest).into_iter().collect())
    }

    /// Import one asset with a work list of its own for what it needs.
    fn import_alone(&self, install: &Install, id: Id, job: Job) -> Result<Import> {
        let brings_its_bytes = matches!(
            job.task,
            Task::Addon(..)
                | Task::PanoramaBytes(..)
                | Task::SoundBank(..)
                | Task::WorldChunk(..)
                | Task::TextureBytes(..)
        );
        if !brings_its_bytes && !install.contains(&job.path) {
            if matches!(
                job.task,
                Task::Panorama(_) | Task::Texture(_, Class::Interface, _)
            ) {
                return Err(Error::MissingPanorama {
                    path: job.path,
                    origin: "cook plan".into(),
                });
            }
            return Ok(Import::Absent { id, path: job.path });
        }
        let mut children = Self {
            overviews: Arc::clone(&self.overviews),
            units: Arc::clone(&self.units),
            svg_sizes: self
                .svg_sizes
                .get(&id)
                .map(|&size| (id, size))
                .into_iter()
                .collect(),
            worn_skins: self
                .worn_skins
                .get(&id)
                .map(|skins| (id, skins.clone()))
                .into_iter()
                .collect(),
            detail: job.detail,
            ..Self::new(self.tier, self.skip)
        };
        let mut made = Prepare {
            tier: self.tier,
            entry: None,
        };
        children
            .import(install, &job, &mut made)
            .map_err(|source| Error::Import {
                path: job.path,
                source: Box::new(source),
            })?;
        let entry = made
            .entry
            .ok_or(Error::Invalid("import without an asset"))?;
        Ok(Import::Made {
            entry: Box::new(entry),
            children: Box::new(children),
        })
    }

    /// Add what an import needs to the work list.
    fn absorb(&mut self, children: Self) -> Result<()> {
        if self.pending.len() + children.pending.len() > 1 << 18 {
            return Err(Error::Limit("cook queue"));
        }
        for (id, job) in children.pending {
            self.enqueue(id, job);
        }
        for (id, size) in children.svg_sizes {
            self.widen_svg(id, size);
        }
        for (id, skins) in children.worn_skins {
            self.worn_skins.entry(id).or_default().extend(skins);
        }
        Ok(())
    }

    /// Run the real importers and typed validation without retaining a full
    /// installation in memory. Include failures from transitive dependencies.
    pub fn audit(mut self, install: &Install) -> Audit {
        let mut results = BTreeMap::new();
        for (id, (_, manifest)) in std::mem::take(&mut self.ready) {
            results.insert(
                id,
                (
                    String::new(),
                    manifest.inspect(self.tier).map_err(Error::from),
                ),
            );
        }
        while let Some((id, job)) = self.pending.pop_last() {
            let mut target = Inspect {
                tier: self.tier,
                refs: Vec::new(),
            };
            self.detail = job.detail;
            let result = self
                .import(install, &job, &mut target)
                .map(|()| target.refs);
            results.insert(id, (job.path, result));
        }
        let mut audit = Audit::default();
        for (id, (path, result)) in results {
            let problem = match result {
                Err(e) => Some(e.to_string()),
                Ok(refs) => refs
                    .into_iter()
                    .find_map(|child| match audit.rows.get(&child) {
                        Some((name, Some(_))) => Some(format!("dependency {name}")),
                        Some((_, None)) => None,
                        None => Some("undeclared dependency".to_owned()),
                    }),
            };
            audit.rows.insert(id, (path, problem));
        }
        audit
    }

    fn import(&mut self, install: &Install, job: &Job, writer: &mut impl Sink) -> Result<()> {
        match job.task {
            Task::World(key) => writer.insert(key, &self.place_world(install, &job.path)?),
            Task::WorldChunk(key, ref chunk) => writer.insert(key, chunk.as_ref()),
            Task::Tree(key, class) => writer.insert(
                key,
                &super::particle::read(install, self, &job.path, class)?,
            ),
            Task::Snapshot(key) => writer.insert(
                key,
                &SourceSnapshot {
                    bytes: install.read(&job.path)?.into(),
                },
            ),
            Task::Addon(key, ref clip) => writer.insert(key, clip),
            Task::SoundBank(key, ref bank) => writer.insert(key, bank),
            Task::Sound(key) => {
                let raw = install.read(&job.path)?;
                let cooked = gemdota_audio::qoa::transcode_vsnd_wav(&raw)
                    .map_err(|source| Error::Import {
                        path: job.path.clone(),
                        source: Box::new(Error::Audio(source)),
                    })?
                    .unwrap_or(raw);
                writer.insert(
                    key,
                    &SourceSound {
                        bytes: cooked.into(),
                    },
                )
            }
            Task::Particle(key) => writer.insert(
                key,
                &SourceParticle {
                    bytes: install.read(&job.path)?.into(),
                },
            ),
            Task::Panorama(key) => writer.insert(
                key,
                &SourcePanorama {
                    bytes: super::panorama::without_tool_data(install.read(&job.path)?).into(),
                },
            ),
            Task::PanoramaBytes(key, ref payload) => writer.insert(key, payload),
            Task::Original(key) => {
                let raw = install.read(&job.path)?;
                let stripped = super::models::strip_source_model(&raw);
                writer.insert(
                    key,
                    &SourceModel {
                        bytes: stripped.into(),
                    },
                )
            }
            Task::Model {
                key,
                class,
                keep_source,
            } => {
                let source = if keep_source {
                    Some(self.source_model(&job.path)?)
                } else {
                    None
                };
                let worn = self.worn_skins.get(&key.id()).cloned();
                let model = install.resource(&job.path, |r| {
                    super::models::read(install, r, source, class, worn.as_ref(), self)
                })?;
                writer.insert(key, &model)
            }
            Task::Texture(key, class, role) => {
                let source = install.read(&job.path)?;
                let svg_size = self.svg_sizes.get(&key.id()).copied();
                let trim = job.detail.trim(self.skip);
                writer.insert(
                    key,
                    &texture_with_svg_size(&source, self.tier, class, role, trim, svg_size)?,
                )
            }
            Task::TextureBytes(key, ref texture) => writer.insert(key, texture.as_ref()),
            Task::Material(key, class) => {
                let material = install.resource(&job.path, |r| {
                    super::materials::read(install, r, self, class)
                })?;
                writer.insert(key, &material)
            }
        }
    }
}

/// What came of one job.
enum Import {
    Made {
        entry: Box<PreparedEntry>,
        children: Box<Plan>,
    },
    Absent {
        id: Id,
        path: String,
    },
}

trait Sink {
    fn insert<T: Asset>(&mut self, key: Link<T>, value: &T) -> Result<()>;
}
/// Keeps the one asset that an import makes.
struct Prepare {
    tier: Tier,
    entry: Option<PreparedEntry>,
}
impl Sink for Prepare {
    fn insert<T: Asset>(&mut self, key: Link<T>, value: &T) -> Result<()> {
        self.entry = Some(PreparedEntry::new(self.tier, key, value)?);
        Ok(())
    }
}
struct Inspect {
    tier: Tier,
    refs: Vec<Id>,
}
impl Sink for Inspect {
    fn insert<T: Asset>(&mut self, _: Link<T>, value: &T) -> Result<()> {
        self.refs = value.inspect(self.tier)?;
        Ok(())
    }
}

#[derive(Default)]
pub struct Audit {
    rows: BTreeMap<Id, (String, Option<String>)>,
}
impl Audit {
    pub fn issue<T: Asset>(&self, key: Link<T>) -> Result<Option<String>> {
        Ok(self.rows.get(&key.id()).ok_or(Error::Dependency)?.1.clone())
    }
    pub fn rows(&self) -> impl Iterator<Item = (Kind, &str, Option<&str>)> {
        self.rows
            .iter()
            .map(|(id, (path, issue))| (id.kind(), path.as_str(), issue.as_deref()))
    }
}

/// Digest-free canonical key for an [`Appearance`] derived solely from its template identity
/// and hero id (independent of `logical_link` domain hashes).
fn appearance_entry_key(appearance: &Appearance) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut tpl_bytes = Vec::with_capacity(16);
    appearance.template.write(&mut tpl_bytes);
    let mut hex = String::with_capacity(tpl_bytes.len() * 2);
    for byte in tpl_bytes {
        hex.push(HEX[(byte >> 4) as usize] as char);
        hex.push(HEX[(byte & 0x0F) as usize] as char);
    }
    let hero = appearance.hero.map_or(0, |h| h.value());
    format!("appearance/{hex}:{hero}")
}

/// Digest-free canonical key for a scheduled [`Job`] used for deterministic, `logical_link`-
/// invariant bucket partitioning and sub-bundle splitting.
fn canonical_job_key(job: &Job) -> String {
    match &job.task {
        Task::WorldChunk(_, chunk) => format!(
            "{}#{}:{}:{},{},{}:{}:{}",
            job.path,
            chunk.priority,
            chunk.layer,
            chunk.origin_q16[0],
            chunk.origin_q16[1],
            chunk.origin_q16[2],
            chunk.radius,
            chunk.byte_len(),
        ),
        Task::Model { class, .. } | Task::Tree(_, class) | Task::Material(_, class) => {
            format!("{}#{}", job.path, *class as u8)
        }
        Task::Texture(_, class, role) => format!("{}#{}:{}", job.path, *class as u8, *role as u8),
        Task::Addon(_, clip) => {
            let hash = blake3::hash(&clip.bytes);
            format!("{}#{}", job.path, &hash.to_hex()[..16])
        }
        Task::SoundBank(_, bank) => {
            let hash = blake3::hash(&bank.bytes);
            format!("{}#{}", job.path, &hash.to_hex()[..16])
        }
        Task::TextureBytes(_, tex) => {
            let hash = blake3::hash(tex.data());
            let extent = tex.extent();
            format!(
                "{}#{}x{}:{}",
                job.path,
                extent[0],
                extent[1],
                &hash.to_hex()[..16]
            )
        }
        Task::World(_)
        | Task::Original(_)
        | Task::Particle(_)
        | Task::Snapshot(_)
        | Task::Sound(_)
        | Task::Panorama(_)
        | Task::PanoramaBytes(_, _) => job.path.clone(),
    }
}

/// Canonical content digest for a bundle-encoded asset (metadata + aligned bulk frames).
fn asset_content_digest<T: Asset>(asset: &T) -> Result<[u8; 32]> {
    let mut meta = Vec::new();
    let mut bulk = gemdota_assets::aligned::BulkBuilder::new();
    asset.write_to_bundle(&mut meta, &mut bulk)?;
    let frames = bulk.into_frames();
    let refs: Vec<&[u8]> = frames.iter().map(Vec::as_slice).collect();
    Ok(gemdota_assets::pack::bundle_raw_digest(&meta, &refs))
}

/// Normalize a mounted VPK archive path into a machine-independent relative label so
/// `Plan::identity_with_codec` produces identical digests regardless of install location.
fn canonical_archive_label(raw: &str) -> String {
    let normalized = raw.replace('\\', "/");
    let path = std::path::Path::new(&normalized);
    if path.is_absolute() {
        let comps: Vec<&str> = normalized.split('/').filter(|c| !c.is_empty()).collect();
        if comps.len() >= 2 {
            return format!("{}/{}", comps[comps.len() - 2], comps[comps.len() - 1]);
        }
        return comps.last().copied().unwrap_or_default().to_owned();
    }
    normalized
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Asks for a model.
    type Ask = fn(&mut Plan) -> Result<Link<Model>>;

    /// How detailed the texture both models have is when they are asked for in this order.
    fn detail(asks: &[Ask]) -> Detail {
        let mut plan = Plan::new(Tier::Bc, 0);
        for ask in asks {
            ask(&mut plan).unwrap();
        }
        let (_, job) = plan.pop_stratum().unwrap().pop().unwrap();
        plan.detail = job.detail;
        let texture = plan.texture("a.vtex", Class::Hero, Role::Colour).unwrap();
        plan.pending[&texture.id()].detail
    }

    #[test]
    fn a_texture_has_less_detail_only_if_nothing_but_distant_effects_draw_its_model() {
        let of_particle = |plan: &mut Plan| {
            plan.detail = Detail::Distant;
            let link = plan.static_model("a.vmdl", Class::Hero);
            plan.detail = Detail::Full;
            link
        };
        let of_unit = |plan: &mut Plan| plan.model("a.vmdl", Class::Hero);
        assert_eq!(detail(&[of_particle]), Detail::Distant);
        assert_eq!(detail(&[of_particle, of_unit]), Detail::Full);
        assert_eq!(detail(&[of_unit, of_particle]), Detail::Full);
    }

    #[test]
    fn a_picture_only_sprites_draw_is_a_sheet_and_whole_for_whoever_else_draws_it() {
        let mut plan = Plan::new(Tier::Bc, 0);
        let sheet = plan.sprite("a.vtex", Class::Hero).unwrap();
        assert_eq!(plan.pending[&sheet.id()].detail, Detail::Sheet);
        let whole = plan.texture("a.vtex", Class::Hero, Role::Colour).unwrap();
        assert_eq!(sheet, whole);
        plan.sprite("a.vtex", Class::Hero).unwrap();
        assert_eq!(plan.pending[&sheet.id()].detail, Detail::Full);
    }

    #[test]
    fn a_sheet_that_only_a_portrait_shows_is_smaller_than_one_that_a_match_shows_too() {
        let mut plan = Plan::new(Tier::Bc, 0);
        let detail = |plan: &mut Plan, own: Detail| {
            plan.detail = own;
            let sheet = plan.sprite("a.vtex", Class::Hero).unwrap();
            plan.pending[&sheet.id()].detail
        };
        assert_eq!(detail(&mut plan, Detail::Portrait), Detail::Portrait);
        assert_eq!(detail(&mut plan, Detail::Full), Detail::Sheet);
        assert_eq!(detail(&mut plan, Detail::Portrait), Detail::Sheet);
        let first = |detail: Detail| detail.trim(0).first_level_of(2048, 255, 12);
        assert_eq!([Detail::Sheet, Detail::Portrait].map(first), [1, 2]);
    }

    #[test]
    fn a_large_sheet_is_halved_unless_its_pictures_would_be_too_small() {
        let first = |detail: Detail, longest, picture| {
            let levels = 12;
            detail.trim(0).first_level_of(longest, picture, levels)
        };
        // Eight by eight pictures of smoke, and one picture over all of it.
        assert_eq!(first(Detail::Sheet, 2048, 255), 1);
        assert_eq!(first(Detail::Sheet, 2048, 2048), 1);
        assert_eq!(first(Detail::Sheet, 4096, 511), 2);
        // Sparks, which would be blurs of forty texels, stop short of the longest side.
        assert_eq!(first(Detail::Sheet, 2048, 84), 0);
        assert_eq!(first(Detail::Sheet, 4096, 255), 1);
        assert_eq!(first(Detail::Sheet, 1024, 511), 0);
        assert_eq!(first(Detail::Full, 4096, 511), 0);
    }
}
