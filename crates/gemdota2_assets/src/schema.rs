use std::marker::PhantomData;

use crate::{
    Appearance, BootDescriptor, Error, MatchDescriptor, Material, Model, ParticleSet, Result,
    Texture, World, WorldChunk,
    aligned::{AlignedBuf, BulkBuilder, BulkBytes, ByteSpan},
    wire::{Reader, Shape, Wire, shape_combine, shape_struct, tags, wire},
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
impl<T> Wire for Link<T> {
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

pub trait Asset: Wire + Shape + Send + Sync + 'static {
    const KIND: Kind;
    /// Validate invariants for `tier` and return sorted, deduplicated dependency IDs.
    fn inspect(&self, tier: Tier) -> Result<Vec<Id>>;
    fn write_to_bundle(&self, meta: &mut Vec<u8>, _bulk: &mut BulkBuilder) -> Result<()> {
        self.write(meta);
        Ok(())
    }
    fn read_from_bundle(meta: &mut Reader<'_>, _bulk: &AlignedBuf) -> Result<Self> {
        Ok(Self::read(meta)?)
    }
    #[doc(hidden)]
    fn borrow(page: &Page) -> Option<&Self>;
}

macro_rules! assets {
    ($($name:ident = $tag:literal $(=> $custom:ident)?),+ $(,)?) => {
        tags! {pub enum Kind { $($name = $tag),+ }}
        pub enum Page { $($name(Box<$name>)),+ }

        $(impl Asset for $name {
            const KIND: Kind = Kind::$name;
            fn inspect(&self, tier: Tier) -> Result<Vec<Id>> {
                let mut links = self.validate(tier)?;
                links.sort_unstable();
                links.dedup();
                Ok(links)
            }
            $(
                assets!(@bundle $custom);
            )?
            fn borrow(page: &Page) -> Option<&Self> {
                if let Page::$name(value) = page { Some(value) } else { None }
            }
        })+

        impl Page {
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
        }
    };
    (@bundle bulk) => {
        fn write_to_bundle(&self, meta: &mut Vec<u8>, bulk: &mut BulkBuilder) -> Result<()> {
            self.write_bundle(meta, bulk)
        }
        fn read_from_bundle(meta: &mut Reader<'_>, bulk: &AlignedBuf) -> Result<Self> {
            Self::read_bundle(meta, bulk)
        }
    };
}

// Lossless, original data for domain readers stored zero-copy in bundle `AlignedBuf`.
macro_rules! sources {
    ($($ty:ident),+) => {
        $(#[derive(Clone, Debug, PartialEq, Eq)]
        pub struct $ty { pub bytes: BulkBytes }
        wire!($ty { bytes });
        impl $ty {
            pub(crate) fn write_bundle(&self, meta: &mut Vec<u8>, bulk: &mut BulkBuilder) -> Result<()> {
                self.bytes.write_bundle(meta, bulk)
            }
            pub(crate) fn read_bundle(meta: &mut Reader<'_>, bulk: &AlignedBuf) -> Result<Self> {
                Ok(Self { bytes: BulkBytes::read_bundle(meta, bulk)? })
            }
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
    SourceMap,
    SoundBank
);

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

/// Compile-time structural wire ABI shape across every serialized asset, descriptor,
/// manifest, and bundle payload type. Any field addition/reordering/renaming or enum
/// discriminant drift mutates `SCHEMA_SHAPE` and fails the `G47` golden ABI test unless
/// `SCHEMA_VERSION` is bumped intentionally.
pub const SCHEMA_SHAPE: [u8; 32] = shape_combine(
    "gemdota2.schema.v13",
    &[
        Tier::SHAPE,
        Kind::SHAPE,
        Id::SHAPE,
        ByteSpan::SHAPE,
        SourceModel::SHAPE,
        SourceParticle::SHAPE,
        SourceSound::SHAPE,
        SourcePanorama::SHAPE,
        SourceSnapshot::SHAPE,
        SourceMap::SHAPE,
        SoundBank::SHAPE,
        crate::texture::TEXTURE_FAMILY_SHAPE,
        crate::material::Material::SHAPE,
        crate::material::Parameter::SHAPE,
        crate::model::MODEL_FAMILY_SHAPE,
        crate::deform::Cloth::SHAPE,
        crate::deform::Face::SHAPE,
        crate::deform::Controller::SHAPE,
        crate::deform::Target::SHAPE,
        crate::deform::Delta::SHAPE,
        crate::deform::Rule::SHAPE,
        ParticleSet::SHAPE,
        Appearance::SHAPE,
        crate::appearance::StyleId::SHAPE,
        crate::appearance::Selection::SHAPE,
        crate::appearance::ModifierTier::SHAPE,
        crate::appearance::AttackAnimData::SHAPE,
        crate::appearance::CastAnimData::SHAPE,
        crate::appearance::AnimBindings::SHAPE,
        crate::appearance::Equipment::SHAPE,
        crate::appearance::Part::SHAPE,
        crate::appearance::Choice::SHAPE,
        crate::appearance::Visual::SHAPE,
        crate::appearance::Field::SHAPE,
        crate::appearance::Portrait::SHAPE,
        crate::appearance::Light::SHAPE,
        crate::appearance::Background::SHAPE,
        crate::template::TemplateId::SHAPE,
        crate::template::Scale::SHAPE,
        crate::template::Placement::SHAPE,
        crate::world::WORLD_FAMILY_SHAPE,
        crate::hud::ShopTab::SHAPE,
        crate::hud::ShopItem::SHAPE,
        crate::hud::ShopCategory::SHAPE,
        crate::hud::ShopCatalog::SHAPE,
        crate::hud::HeroArt::SHAPE,
        crate::hud::IconArt::SHAPE,
        crate::hud::MinimapArt::SHAPE,
        crate::hud::KeyBinding::SHAPE,
        crate::hud::KeymapTemplate::SHAPE,
        crate::hud::DefaultKeymap::SHAPE,
        crate::hud::SpecialValue::SHAPE,
        crate::hud::AbilitySpecialEntry::SHAPE,
        crate::hud::AbilitySpecials::SHAPE,
        crate::descriptor::DESCRIPTOR_FAMILY_SHAPE,
        crate::pack::PACK_CONTAINER_SHAPE,
        shape_struct("SourceBundle", &["bulk_bytes_span"]),
    ],
);
