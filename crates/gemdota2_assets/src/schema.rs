use std::marker::PhantomData;

use crate::{
    Appearance, Error, Material, Model, ParticleSet, Result, Texture, World, WorldChunk,
    wire::{Reader, Wire, tags, wire},
};

tags! {pub enum Tier { Bc = 1, Astc = 2, Etc2 = 3 }}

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

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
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
}

pub trait Asset: Wire + Send + Sync + 'static {
    const KIND: Kind;
    /// Validate invariants for `tier` and return sorted, deduplicated dependency IDs.
    fn inspect(&self, tier: Tier) -> Result<Vec<Id>>;
    #[doc(hidden)]
    fn borrow(page: &Page) -> Option<&Self>;
}

macro_rules! assets {
    ($($name:ident = $tag:literal),+ $(,)?) => {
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
            fn borrow(page: &Page) -> Option<&Self> {
                if let Page::$name(value) = page { Some(value) } else { None }
            }
        })+

        impl Page {
            pub(crate) fn decode(kind: Kind, tier: Tier, refs: &[Id], bytes: &[u8]) -> Result<(Self,usize)> {
                // Fixed-width fields, at most 4x expansion for Vec/String headers.
                let budget=bytes.len()*4+4096;
                let mut input = Reader::new(bytes, budget);
                let (page,size) = match kind {
                    $(Kind::$name => {
                        let value = $name::read(&mut input)?;
                        if value.inspect(tier)? != refs {
                            return Err(Error::Invalid("resource dependency list"));
                        }
                        (Self::$name(Box::new(value)),size_of::<$name>())
                    }),+
                };
                let heap_bytes=budget-input.remaining_budget()+size;
                input.end()?;
                Ok((page,heap_bytes))
            }
        }
    }
}

// Lossless, original data for domain readers. Codecs for the **contents** of
// these files belong to the consuming subsystem.
macro_rules! sources {
    ($($ty:ident),+) => {
        $(#[derive(Debug, PartialEq, Eq)]
        pub struct $ty { pub bytes: Vec<u8> }
        wire!($ty { bytes });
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
    SourceMap,
    SoundBank
);

assets! {
    SourceModel = 1,
    SourceParticle = 2,
    SourceSound = 3,
    SourcePanorama = 4,
    Texture = 5,
    Material = 6,
    Model = 7,
    SourceSnapshot = 8,
    ParticleSet = 9,
    Appearance = 10,
    SourceMap = 11,
    WorldChunk = 12,
    World = 13,
    SoundBank = 14,
}
