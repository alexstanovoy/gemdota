use std::marker::PhantomData;

use crate::{
    Appearance, BootDescriptor, Error, MatchDescriptor, Material, Model, ParticleSet, Result,
    Texture, World, WorldChunk,
    aligned::{AlignedBuf, BulkBuilder, BulkBytes, BundleWire, ByteSpan, bundle_wire},
    wire::{Reader, Shape, ShapeHasher, Wire, shape_combine, tags, wire},
};

tags! {pub enum Tier { Bc = 1, Astc = 2, Etc2 = 3 }}

impl Tier {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Bc => "bc",
            Self::Astc => "astc",
            Self::Etc2 => "etc2",
        }
    }

    pub fn parse(s: &str) -> Result<Self> {
        match s {
            "bc" => Ok(Self::Bc),
            "astc" => Ok(Self::Astc),
            "etc2" => Ok(Self::Etc2),
            _ => Err(Error::Invalid("texture tier")),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Compression {
    pub bc: bool,
    pub astc: bool,
    pub etc2: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target {
    Desktop,
    Mobile,
}

impl Compression {
    /// Select once from the adapter's advertised features, before requesting
    /// the device and the URL. Mobile UI retains native-pixel resolution.
    pub fn tier(self, target: Target) -> Result<Tier> {
        self.select(match target {
            Target::Desktop => &[Tier::Bc],
            Target::Mobile => &[Tier::Astc, Tier::Etc2],
        })
    }

    /// Called before device creation or fetching a tier. Preferences are host policy.
    pub fn select(self, preferred: &[Tier]) -> Result<Tier> {
        preferred
            .iter()
            .copied()
            .find(|tier| match tier {
                Tier::Bc => self.bc,
                Tier::Astc => self.astc,
                Tier::Etc2 => self.etc2,
            })
            .ok_or(Error::Invalid("adapter has no supported texture tier"))
    }
}

/// A stable, typed name serialized in another resource. Resolution in a particular
/// validated graph produces the only handle accepted by `Assets::get`.
pub struct Link<T>([u8; 16], PhantomData<fn() -> T>);
impl<T> Copy for Link<T> {}
impl<T> Clone for Link<T> {
    fn clone(&self) -> Self {
        *self
    }
}
impl<T> PartialEq for Link<T> {
    fn eq(&self, other: &Self) -> bool {
        self.0 == other.0
    }
}
impl<T> Eq for Link<T> {}
impl<T> PartialOrd for Link<T> {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}
impl<T> Ord for Link<T> {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.0.cmp(&other.0)
    }
}
impl<T> std::fmt::Debug for Link<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}
impl<T> Link<T> {
    pub const fn from_digest(name: [u8; 16]) -> Self {
        Self(name, PhantomData)
    }

    #[must_use]
    pub const fn digest(self) -> [u8; 16] {
        self.0
    }
}
impl<T: Asset> Link<T> {
    #[must_use]
    pub const fn id(self) -> Id {
        Id {
            kind: T::KIND,
            name: self.0,
        }
    }
}
impl<T: Asset> Shape for Link<T> {
    const SHAPE: [u8; 32] = ShapeHasher::new()
        .update_str("Link")
        .update_u64(T::KIND as u64)
        .update_digest(&<[u8; 16] as Shape>::SHAPE)
        .finalize();
}
impl<T: Asset> Wire for Link<T> {
    fn read(input: &mut Reader<'_>) -> crate::wire::Result<Self> {
        Ok(Self::from_digest(Wire::read(input)?))
    }
    fn write(&self, out: &mut Vec<u8>) {
        self.0.write(out);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Id {
    pub(crate) kind: Kind,
    name: [u8; 16],
}
wire!(Id { kind, name });

impl Id {
    #[must_use]
    pub const fn kind(self) -> Kind {
        self.kind
    }

    #[must_use]
    pub const fn digest(self) -> [u8; 16] {
        self.name
    }

    #[must_use]
    pub const fn from_parts(kind: Kind, name: [u8; 16]) -> Self {
        Self { kind, name }
    }
}

pub trait Asset: Shape + Clone + Send + Sync + 'static {
    const KIND: Kind;
    /// Validate invariants for `tier` and return sorted, deduplicated dependency IDs.
    fn inspect(&self, tier: Tier) -> Result<Vec<Id>>;
    fn write_to_bundle(&self, meta: &mut Vec<u8>, bulk: &mut BulkBuilder) -> Result<()>;
    fn read_from_bundle(meta: &mut Reader<'_>, bulk: &AlignedBuf) -> Result<Self>
    where
        Self: Sized;
    #[doc(hidden)]
    fn to_page(&self) -> Page;
    #[doc(hidden)]
    fn borrow(page: &Page) -> Option<&Self>;
}

macro_rules! assets {
    ($($name:ident = $tag:literal $(=> $custom:ident)?),+ $(,)?) => {
        tags! {pub enum Kind { $($name = $tag),+ }}
        #[derive(Clone)]
        pub enum Page { $($name(Box<$name>)),+ }

        $(impl Asset for $name {
            const KIND: Kind = Kind::$name;
            fn inspect(&self, tier: Tier) -> Result<Vec<Id>> {
                let mut links = self.validate(tier)?;
                links.sort_unstable();
                links.dedup();
                Ok(links)
            }
            assets!(@codec $($custom)?);
            fn to_page(&self) -> Page {
                Page::$name(Box::new(self.clone()))
            }
            fn borrow(page: &Page) -> Option<&Self> {
                if let Page::$name(value) = page { Some(value) } else { None }
            }
        })+

        impl Page {
            pub(crate) fn raw_bytes_estimate(&self) -> u64 {
                match self {
                    Self::SourceModel(v) => v.bytes.len() as u64 + 16,
                    Self::SourceParticle(v) => v.bytes.len() as u64 + 16,
                    Self::SourceSound(v) => v.bytes.len() as u64 + 16,
                    Self::SourcePanorama(v) => v.bytes.len() as u64 + 16,
                    Self::SourceSnapshot(v) => v.bytes.len() as u64 + 16,
                    Self::SourceMap(v) => v.bytes.len() as u64 + 16,
                    Self::SoundBank(v) => {
                        (v.bytes.len() + size_of_val(v.clips.as_slice())) as u64 + 16
                    }
                    Self::Texture(v) => v.gpu_bytes() as u64 + 64,
                    Self::WorldChunk(v) => {
                        (v.vertices.byte_len() + v.indices.byte_len()) as u64 + 128
                    }
                    Self::Model(v) => {
                        let mut bytes = 128_u64
                            + (v.bones.len() as u64) * 160
                            + (v.attachments.len() as u64) * 96
                            + (v.skins.len() as u64) * 64;
                        for mesh in &v.meshes {
                            for vb in &mesh.buffers {
                                bytes += (vb.positions.byte_len()
                                    + vb.normals.byte_len()
                                    + vb.tangents.byte_len()
                                    + vb.skin.byte_len()
                                    + vb.secondary.byte_len())
                                    as u64;
                                for attr in &vb.attributes {
                                    bytes += attr.values.byte_len() as u64 + 32;
                                }
                            }
                            for prim in &mesh.primitives {
                                bytes += prim.indices.byte_len() as u64 + 64;
                            }
                            bytes += (mesh.hitboxes.len() as u64) * 64;
                        }
                        bytes
                    }
                    Self::Material(v) => {
                        64 + v.shader.len() as u64
                            + ((v.parameters.len() + v.attributes.len()) as u64) * 64
                    }
                    Self::ParticleSet(v) => {
                        64 + ((v.systems.len()
                            + v.textures.len()
                            + v.materials.len()
                            + v.models.len()
                            + v.snapshots.len()) as u64)
                            * 24
                    }
                    Self::Appearance(v) => {
                        let parts = v.equipment.len() + v.changes.len() + v.worn_effects.len();
                        128 + (parts as u64) * 64
                    }
                    Self::World(v) => {
                        256 + (v.chunks.len() as u64) * 24
                            + (v.prop_groups.len() as u64) * 128
                            + (v.trees.len() as u64) * 256
                            + (v.particles.len() as u64) * 64
                            + v.heightfield
                                .as_ref()
                                .map_or(0, |h| h.heights.len() as u64 * 4)
                    }
                    Self::BootDescriptor(v) => {
                        let mut buf = Vec::new();
                        v.write(&mut buf);
                        buf.len() as u64
                    }
                    Self::MatchDescriptor(v) => {
                        let mut buf = Vec::new();
                        v.write(&mut buf);
                        buf.len() as u64
                    }
                }
            }

            pub(crate) fn write_to_bundle(
                &self,
                meta: &mut Vec<u8>,
                bulk: &mut BulkBuilder,
            ) -> Result<()> {
                match self {
                    $(Self::$name(value) => <$name as Asset>::write_to_bundle(value, meta, bulk)),+
                }
            }

            pub(crate) fn decode_from_bundle(
                kind: Kind,
                tier: Tier,
                refs: &[Id],
                meta: &mut Reader<'_>,
                bulk: &AlignedBuf,
            ) -> Result<(Self, usize)> {
                let before_budget = meta.remaining_budget();
                let (page, size) = match kind {
                    $(Kind::$name => {
                        let value = <$name as Asset>::read_from_bundle(meta, bulk)?;
                        if value.inspect(tier)? != refs {
                            return Err(Error::Invalid("resource dependency list"));
                        }
                        (Self::$name(Box::new(value)), size_of::<$name>())
                    }),+
                };
                let heap_bytes = before_budget.saturating_sub(meta.remaining_budget()) + size;
                Ok((page, heap_bytes))
            }

            /// Whether this page still retains an unreleased GPU/rig bulk payload.
            pub(crate) fn has_unreleased_gpu_blob(&self) -> bool {
                match self {
                    Self::Texture(v) => v.has_unreleased_blob(),
                    Self::WorldChunk(v) => v.has_unreleased_blob(),
                    Self::Model(v) => v.has_unreleased_blob(),
                    Self::SourceModel(v) => !v.bytes.is_empty(),
                    _ => false,
                }
            }

            /// Whether this page had such a payload and has it no more.
            pub(crate) fn is_gpu_blob_released(&self) -> bool {
                match self {
                    Self::Texture(v) => v.is_blob_released(),
                    Self::WorldChunk(v) => !v.has_unreleased_blob(),
                    Self::Model(v) => v.is_blob_released(),
                    Self::SourceModel(v) => v.is_blob_released(),
                    _ => false,
                }
            }

            /// Clear large GPU/rig bulk payloads (`Texture`, `WorldChunk`, `Model`, `SourceModel`)
            /// while keeping metadata, audio, particles, and Panorama payloads intact.
            pub(crate) fn release_gpu_blobs(&mut self) -> usize {
                match self {
                    Self::Texture(v) => v.release_blobs(),
                    Self::WorldChunk(v) => v.release_blobs(),
                    Self::Model(v) => v.release_blobs(),
                    Self::SourceModel(v) => v.release_blobs(),
                    _ => 0,
                }
            }

            /// Collect mutable references to all retained [`BulkBytes`] spans (both non-GPU
            /// assets and any still-unconsumed GPU/rig assets) so a bucket can compact them into
            /// a fresh tiny [`AlignedBuf`] and free the original multi-MiB arena immediately.
            pub(crate) fn collect_retained_bulk<'a>(&'a mut self, out: &mut Vec<&'a mut BulkBytes>) {
                match self {
                    Self::Texture(v) => v.collect_bulk(out),
                    Self::WorldChunk(v) => v.collect_bulk(out),
                    Self::Model(v) => v.collect_bulk(out),
                    Self::SourceModel(v) => {
                        if !v.bytes.is_empty() {
                            out.push(&mut v.bytes);
                        }
                    }
                    Self::SourceParticle(v) => out.push(&mut v.bytes),
                    Self::SourceSound(v) => out.push(&mut v.bytes),
                    Self::SourcePanorama(v) => out.push(&mut v.bytes),
                    Self::SourceSnapshot(v) => out.push(&mut v.bytes),
                    Self::SourceMap(v) => out.push(&mut v.bytes),
                    Self::SoundBank(v) => out.push(&mut v.bytes),
                    _ => {}
                }
            }
        }
    };
    (@codec bulk) => {
        fn write_to_bundle(&self, meta: &mut Vec<u8>, bulk: &mut BulkBuilder) -> Result<()> {
            BundleWire::write_bundle(self, meta, bulk)
        }
        fn read_from_bundle(meta: &mut Reader<'_>, bulk: &AlignedBuf) -> Result<Self> {
            BundleWire::read_bundle(meta, bulk)
        }
    };
    (@codec) => {
        fn write_to_bundle(&self, meta: &mut Vec<u8>, _bulk: &mut BulkBuilder) -> Result<()> {
            Wire::write(self, meta);
            Ok(())
        }
        fn read_from_bundle(meta: &mut Reader<'_>, _bulk: &AlignedBuf) -> Result<Self> {
            Ok(Wire::read(meta)?)
        }
    };
}

// Lossless, original data for domain readers stored zero-copy in bundle `AlignedBuf`.
macro_rules! sources {
    ($($ty:ident),+) => {
        $(#[derive(Clone, Debug, PartialEq, Eq)]
        pub struct $ty { pub bytes: BulkBytes }
        bundle_wire!($ty { @bulk bytes });
        impl $ty {
            fn validate(&self, _: Tier) -> Result<Vec<Id>> {
                if self.bytes.is_empty() { return Err(Error::Invalid(stringify!($ty))); }
                Ok(Vec::new())
            }
        })+
    }
}
sources!(
    SourceModel,
    SourceParticle,
    SourceSound,
    SourcePanorama,
    SourceSnapshot,
    SourceMap
);

/// The cooked sounds of a match, or the voice of one speaker.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SoundBank {
    pub bytes: BulkBytes,
    /// Clips to fetch along with the bank, for a reader that cannot know them before it.
    pub clips: Vec<Link<SourceSound>>,
}
bundle_wire!(SoundBank { @bulk bytes, clips });
impl SoundBank {
    fn validate(&self, _: Tier) -> Result<Vec<Id>> {
        if self.bytes.is_empty() {
            return Err(Error::Invalid("SoundBank"));
        }
        Ok(self.clips.iter().map(|clip| clip.id()).collect())
    }
}

impl SourceModel {
    /// Whether this source model's CPU bytes have been released after rig/graph hydration.
    #[must_use]
    pub const fn is_blob_released(&self) -> bool {
        self.bytes.is_empty()
    }

    /// Release the backing bulk bytes.
    pub fn release_blobs(&mut self) -> usize {
        self.bytes.clear()
    }
}

assets! {
    SourceModel = 1 => bulk,
    SourceParticle = 2 => bulk,
    SourceSound = 3 => bulk,
    SourcePanorama = 4 => bulk,
    Texture = 5 => bulk,
    Material = 6,
    Model = 7 => bulk,
    SourceSnapshot = 8 => bulk,
    ParticleSet = 9,
    Appearance = 10,
    SourceMap = 11 => bulk,
    WorldChunk = 12 => bulk,
    World = 13,
    SoundBank = 14 => bulk,
    BootDescriptor = 15,
    MatchDescriptor = 16,
}

/// Compile-time recursive structural wire ABI shape across every serialized asset,
/// descriptor, manifest, and bundle payload type. Any field type/order/name change,
/// Pod vertex layout drift, or enum discriminant change mutates `SCHEMA_SHAPE` and
/// fails `G47` unless `SCHEMA_VERSION` is bumped intentionally.
pub const SCHEMA_SHAPE: [u8; 32] = shape_combine(
    "gemdota2.schema.v14",
    &[
        Tier::SHAPE,
        Kind::SHAPE,
        Id::SHAPE,
        ByteSpan::SHAPE,
        SourceModel::SHAPE,
        SourceParticle::SHAPE,
        SourceSound::SHAPE,
        SourcePanorama::SHAPE,
        Texture::SHAPE,
        Material::SHAPE,
        Model::SHAPE,
        SourceSnapshot::SHAPE,
        ParticleSet::SHAPE,
        Appearance::SHAPE,
        SourceMap::SHAPE,
        WorldChunk::SHAPE,
        World::SHAPE,
        SoundBank::SHAPE,
        BootDescriptor::SHAPE,
        MatchDescriptor::SHAPE,
        crate::pack::PACK_CONTAINER_SHAPE,
    ],
);
