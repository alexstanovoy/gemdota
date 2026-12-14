//! Versioned, BLAKE3-verified pack descriptor and deterministic logical resource
//! link derivation shared between the offline cooker and native/browser players.
use crate::{
    AbilitySpecials, Asset, DefaultKeymap, Error, HudArt, Identity, Link, MapFrame, Material,
    Model, ParticleSet, Result, ShopCatalog, SourceMap, SourceModel, SourcePanorama,
    SourceParticle, SourceSnapshot, SourceSound, Texture, World,
    texture::{Class, Role},
    wire::{Reader, Wire, wire},
};

const MAGIC: &[u8; 8] = b"GD2DESC\0";
pub const DESCRIPTOR_VERSION: u16 = 4;
pub const MAX_DESCRIPTOR: usize = 8 << 20;
const MAX_TABLE: usize = 32_768;

/// Normalized compiled Source 2 path matching the cooker's lookup key.
pub fn compiled_path(path: &str) -> String {
    let mut path = path.replace('\\', "/").to_ascii_lowercase();
    if let Some(base) = path.strip_suffix("_c") {
        path.truncate(base.len());
    }
    if let Some(base) = path
        .strip_suffix(".wav")
        .or_else(|| path.strip_suffix(".mp3"))
    {
        path.truncate(base.len());
        path.push_str(".vsnd");
    }
    path.push_str("_c");
    path
}

/// Reject control characters, drive prefixes, backslashes, and path traversal.
pub fn validate_path(path: &str) -> Result<()> {
    if path.len() > 512
        || path
            .chars()
            .any(|c| c.is_control() || matches!(c, '\\' | ':'))
        || path.split('/').any(|s| matches!(s, "" | "." | ".."))
    {
        return Err(Error::Invalid("relative asset path"));
    }
    Ok(())
}

/// Derive the canonical logical `Link<T>` for an exact normalized path and variant.
pub fn logical_link<T: Asset>(path: &str, variant: &[u8]) -> Result<(String, Link<T>)> {
    let normalized = path.to_ascii_lowercase();
    validate_path(&normalized)?;
    let mut hash = blake3::Hasher::new_derive_key("gemdota2 logical resource v1");
    hash.update(normalized.as_bytes())
        .update(&[0])
        .update(variant);
    let key = Link::from_digest(*hash.finalize().as_bytes().first_chunk().expect("128 bits"));
    Ok((normalized, key))
}

impl Link<World> {
    pub fn world(path: &str) -> Result<Self> {
        Ok(logical_link(&compiled_path(path), &[])?.1)
    }
}

impl Link<SourceMap> {
    pub fn map_data(path: &str) -> Result<Self> {
        Ok(logical_link(path, &[])?.1)
    }
}

impl Link<SourcePanorama> {
    pub fn panorama(path: &str) -> Result<Self> {
        Ok(logical_link(&compiled_path(path), &[])?.1)
    }

    pub fn panorama_file(path: &str) -> Result<Self> {
        Ok(logical_link(path, &[])?.1)
    }
}

impl Link<SourceSound> {
    pub fn sound(path: &str) -> Result<Self> {
        Ok(logical_link(&compiled_path(path), &[])?.1)
    }

    pub fn sound_file(path: &str) -> Result<Self> {
        Ok(logical_link(path, &[])?.1)
    }
}

impl Link<SourceParticle> {
    pub fn source_particle(path: &str) -> Result<Self> {
        Ok(logical_link(&compiled_path(path), &[])?.1)
    }
}

impl Link<SourceSnapshot> {
    pub fn source_snapshot(path: &str) -> Result<Self> {
        Ok(logical_link(&compiled_path(path), &[])?.1)
    }
}

impl Link<SourceModel> {
    pub fn source_model(path: &str) -> Result<Self> {
        Ok(logical_link(&compiled_path(path), &[])?.1)
    }
}

impl Link<Model> {
    pub fn model(path: &str, class: Class) -> Result<Self> {
        Ok(logical_link(&compiled_path(path), &[class as u8])?.1)
    }
}

impl Link<Material> {
    pub fn material(path: &str, class: Class) -> Result<Self> {
        Ok(logical_link(&compiled_path(path), &[class as u8])?.1)
    }
}

impl Link<ParticleSet> {
    pub fn particle(path: &str, class: Class) -> Result<Self> {
        Ok(logical_link(&compiled_path(path), &[class as u8])?.1)
    }
}

impl Link<Texture> {
    pub fn texture(path: &str, class: Class, role: Role) -> Result<Self> {
        if path.to_ascii_lowercase().ends_with(".png") {
            Ok(logical_link(path, &[class as u8, role as u8])?.1)
        } else {
            Ok(logical_link(&compiled_path(path), &[class as u8, role as u8])?.1)
        }
    }

    pub fn interface_texture(path: &str) -> Result<Self> {
        Self::texture(path, Class::Interface, Role::Colour)
    }
}

/// Pair of logical keys serialized inside a `Descriptor`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NamedPath {
    pub name: String,
    pub path: String,
}
wire!(NamedPath { name, path });

/// Ability-to-cooked-particle binding derived from installed ability definitions.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParticleBinding {
    pub ability: String,
    pub path: String,
    pub set: Link<ParticleSet>,
}
wire!(ParticleBinding { ability, path, set });

/// Verified pack entrypoint metadata binding a cooked `Pack` index graph and
/// its root world, map spatial frame, HUD, shop, keymap, specials, fonts,
/// locales, audio, and particle resources.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Descriptor {
    pub identity: Identity,
    pub graph: [u8; 32],
    pub map_world: Option<Link<World>>,
    pub water_flow: Option<Link<Texture>>,
    pub map_frame: Option<MapFrame>,
    pub hud_layouts: Vec<String>,
    /// Resolved `tag -> layout_path` manifest cooked from the full Panorama closure
    /// (including aliases where tag name differs from layout root element name).
    pub hud_layout_manifest: Vec<NamedPath>,
    pub fonts: Vec<String>,
    pub locales: Vec<String>,
    pub hud_art: HudArt,
    pub shop_catalog: ShopCatalog,
    pub default_keymap: DefaultKeymap,
    pub ability_specials: AbilitySpecials,
    pub sound_manifests: Vec<String>,
    pub sound_mixers: Option<String>,
    pub sound_vmix: Option<String>,
    pub ability_scripts: Vec<String>,
    pub hero_scripts: Vec<NamedPath>,
    pub ability_particles: Vec<ParticleBinding>,
}
wire!(Descriptor {
    identity,
    graph,
    map_world,
    water_flow,
    map_frame,
    hud_layouts,
    hud_layout_manifest,
    fonts,
    locales,
    hud_art,
    shop_catalog,
    default_keymap,
    ability_specials,
    sound_manifests,
    sound_mixers,
    sound_vmix,
    ability_scripts,
    hero_scripts,
    ability_particles,
});

impl Descriptor {
    pub fn encode(&self) -> Vec<u8> {
        let mut bytes = MAGIC.to_vec();
        DESCRIPTOR_VERSION.write(&mut bytes);
        self.write(&mut bytes);
        let digest = blake3::hash(&bytes);
        bytes.extend_from_slice(digest.as_bytes());
        bytes
    }

    pub fn decode(bytes: &[u8]) -> Result<Self> {
        if bytes.len() > MAX_DESCRIPTOR {
            return Err(Error::Limit("pack descriptor"));
        }
        let (body, digest) = bytes
            .split_last_chunk::<32>()
            .ok_or(Error::Invalid("descriptor header"))?;
        if blake3::hash(body).as_bytes() != digest {
            return Err(Error::Invalid("descriptor digest"));
        }
        let mut reader = Reader::new(body, MAX_DESCRIPTOR * 2);
        if reader.take(MAGIC.len())? != MAGIC {
            return Err(Error::Invalid("descriptor magic"));
        }
        let version = u16::read(&mut reader)?;
        if version != DESCRIPTOR_VERSION {
            return Err(Error::DescriptorVersion(version));
        }
        let desc = Self::read(&mut reader)?;
        reader.end()?;
        desc.validate()?;
        Ok(desc)
    }

    fn validate(&self) -> Result<()> {
        let counts = [
            self.hud_layouts.len(),
            self.hud_layout_manifest.len(),
            self.fonts.len(),
            self.locales.len(),
            self.sound_manifests.len(),
            self.ability_scripts.len(),
            self.hero_scripts.len(),
            self.ability_particles.len(),
        ];
        if counts.into_iter().any(|n| n > MAX_TABLE) {
            return Err(Error::Limit("descriptor table"));
        }
        if let Some(frame) = &self.map_frame {
            frame.validate()?;
        }
        self.hud_art.validate()?;
        self.shop_catalog.validate()?;
        self.default_keymap.validate()?;
        self.ability_specials.validate()?;
        for path in self
            .hud_layouts
            .iter()
            .chain(self.hud_layout_manifest.iter().map(|entry| &entry.path))
            .chain(&self.fonts)
            .chain(&self.locales)
            .chain(&self.sound_manifests)
            .chain(&self.sound_mixers)
            .chain(&self.sound_vmix)
            .chain(&self.ability_scripts)
            .chain(self.hero_scripts.iter().map(|entry| &entry.path))
            .chain(self.ability_particles.iter().map(|entry| &entry.path))
        {
            validate_path(path)?;
        }
        Ok(())
    }
}
