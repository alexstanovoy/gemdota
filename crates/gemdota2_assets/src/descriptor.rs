//! Versioned, BLAKE3-verified pack descriptor and deterministic logical resource
//! link derivation shared between the offline cooker and native/browser players.
use crate::{
    AbilitySpecials, Appearance, Asset, DefaultKeymap, Error, HudArt, Identity, Link, MapFrame,
    Material, Model, ParticleSet, Result, ShopCatalog, SoundBank, SourceMap, SourceModel,
    SourcePanorama, SourceParticle, SourceSnapshot, SourceSound, Texture, World,
    appearance::Portrait,
    texture::{Class, Role},
    wire::{Reader, Wire, wire},
};

const MAGIC: &[u8; 8] = b"GD2DESC\0";
pub const DESCRIPTOR_VERSION: u16 = 12;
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

/// Canonical lowercase scene-map stem for `<DOTAScenePanel map=...>` references.
#[must_use]
pub fn normalize_scene_map_name(raw: &str) -> Option<String> {
    let mut s = raw.trim().replace('\\', "/").to_ascii_lowercase();
    for prefix in ["maps/", "file://{resources}/maps/", "s2r://maps/"] {
        if let Some(rest) = s.strip_prefix(prefix) {
            s = rest.to_owned();
        }
    }
    for suffix in [".vpk", ".vmap", ".vwrld_c", ".vwrld"] {
        if let Some(rest) = s.strip_suffix(suffix) {
            s = rest.to_owned();
        }
    }
    let s = s.trim_matches('/').to_owned();
    if s.is_empty() || validate_path(&s).is_err() {
        return None;
    }
    Some(s)
}

/// Canonical lowercase uncompiled `.vpcf` path for `<DOTAParticleScenePanel>` references.
#[must_use]
pub fn normalize_ui_particle_path(raw: &str) -> Option<String> {
    let mut s = raw.trim().replace('\\', "/").to_ascii_lowercase();
    for prefix in ["file://{resources}/", "s2r://"] {
        if let Some(rest) = s.strip_prefix(prefix) {
            s = rest.to_owned();
        }
    }
    let s = s.trim_start_matches('/').to_owned();
    if !s.ends_with(".vpcf") && !s.ends_with(".vpcf_c") {
        return None;
    }
    let trimmed = s.strip_suffix("_c").unwrap_or(&s).to_owned();
    if validate_path(&trimmed).is_err() {
        return None;
    }
    Some(trimmed)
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

/// Cooked hero selection metadata (`HeroID`, `Complexity`, `Role`, `Rolelevels`, `SimilarHeroes`)
/// extracted from Valve hero scripts at cook time so runtime never parses raw NPC scripts.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HeroScriptMeta {
    pub key: String,
    pub dota_id: u16,
    pub complexity: u8,
    pub role_names: String,
    pub role_levels: String,
    pub similar_dota_ids: Vec<u16>,
}
wire!(HeroScriptMeta {
    key,
    dota_id,
    complexity,
    role_names,
    role_levels,
    similar_dota_ids
});

/// Ability-to-cooked-particle binding derived from installed ability definitions.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParticleBinding {
    pub ability: String,
    pub path: String,
    pub set: Link<ParticleSet>,
}
wire!(ParticleBinding { ability, path, set });

/// Cooked per-ability spatial and duration parameters derived from Dota KV metadata
/// (`affected_by_aoe_increase`, `AbilityDuration`, `AbilityChannelTime`), preserving
/// exact per-level index alignment (`None` for zero/non-positive levels).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AbilityFxParams {
    pub ability: String,
    pub radius: Vec<Option<f32>>,
    pub duration_secs: Vec<Option<f32>>,
}
wire!(AbilityFxParams {
    ability,
    radius,
    duration_secs
});

impl AbilityFxParams {
    #[must_use]
    pub fn radius_for(&self, level: Option<u8>) -> Option<f32> {
        level_value(&self.radius, level)
    }

    #[must_use]
    pub fn duration_secs_for(&self, level: Option<u8>) -> Option<f32> {
        level_value(&self.duration_secs, level)
    }
}

fn level_value(values: &[Option<f32>], level: Option<u8>) -> Option<f32> {
    if values.is_empty() {
        return None;
    }
    let idx = level
        .and_then(|l| usize::from(l).checked_sub(1))
        .unwrap_or(0);
    if idx < values.len() {
        values[idx]
    } else {
        values.last().copied().flatten()
    }
}

/// Unit/hero template name to cooked `Appearance` link for O(1) on-demand shard residency.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppearanceBinding {
    pub name: String,
    pub appearance: Link<Appearance>,
}
wire!(AppearanceBinding { name, appearance });

/// Cooked per-template combat presentation metadata from Dota NPC KV scripts and `.vmdl_c`
/// rigs (`HealthBarOffset`, `RingRadius`, `attach_attack1`, `attach_hitloc`, hitbox bounds,
/// and `ProjectileModel`), zero per-hero hardcoding.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct UnitCombatMeta {
    pub name: String,
    /// Positive world-space Z height above ground (`HealthBarOffset` KV; `None` if auto/`-1`).
    pub health_bar_offset: Option<i16>,
    /// Selection ring world radius (`RingRadius` KV; `None` if absent).
    pub ring_radius: Option<i16>,
    /// World-space Z height of `attach_attack1` (or `attach_attack2`) scaled by `ModelScale`.
    pub attack_attach_z: Option<i16>,
    /// World-space Z height of `attach_hitloc` scaled by `ModelScale`.
    pub hitloc_z: Option<i16>,
    /// Scaled `.vmdl_c` hitbox upper Z extent in world units.
    pub bounds_height: Option<i16>,
    /// Scaled `.vmdl_c` hitbox horizontal radius in world units.
    pub bounds_radius: Option<i16>,
    /// Compiled auto-attack projectile `.vpcf_c` path (`ProjectileModel` KV).
    pub projectile_path: Option<String>,
    /// Cooked auto-attack projectile `ParticleSet` shard link.
    pub projectile_set: Option<Link<ParticleSet>>,
}
wire!(UnitCombatMeta {
    name,
    health_bar_offset,
    ring_radius,
    attack_attach_z,
    hitloc_z,
    bounds_height,
    bounds_radius,
    projectile_path,
    projectile_set
});

/// Cooked `point_camera` entity from a `<DOTAScenePanel map=...>` world archive.
#[derive(Clone, Debug, PartialEq)]
pub struct SceneCamera {
    pub name: String,
    pub origin: [f32; 3],
    pub angles: [f32; 3],
    pub fov: f32,
    pub near: f32,
    pub far: f32,
    pub use_screen_aspect: bool,
}
wire!(SceneCamera {
    name,
    origin,
    angles,
    fov,
    near,
    far,
    use_screen_aspect
});

/// Cooked `info_particle_system` emitter inside a `<DOTAScenePanel map=...>` world archive.
#[derive(Clone, Debug, PartialEq)]
pub struct SceneParticleEmitter {
    pub path: String,
    pub set: Link<ParticleSet>,
    pub origin: [f32; 3],
}
wire!(SceneParticleEmitter { path, set, origin });

/// Cooked standalone scene-panel world (`maps/<name>.vpk`) referenced by `<DOTAScenePanel map=...>`.
#[derive(Clone, Debug, PartialEq)]
pub struct SceneWorldEntry {
    pub name: String,
    pub world: Link<World>,
    pub cameras: Vec<SceneCamera>,
    pub particles: Vec<SceneParticleEmitter>,
}
wire!(SceneWorldEntry {
    name,
    world,
    cameras,
    particles
});

/// Cooked UI particle system referenced by `<DOTAParticleScenePanel>` layouts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NamedParticle {
    pub path: String,
    pub set: Link<ParticleSet>,
}
wire!(NamedParticle { path, set });

/// Cooked per-map world, water flow, spatial bounds, and minimap assets keyed by `MapId::0`.
#[derive(Clone, Debug, PartialEq)]
pub struct MapAssets {
    pub map_id: u16,
    pub world: Link<World>,
    pub water_flow: Option<Link<Texture>>,
    pub map_frame: Option<MapFrame>,
    pub minimap: Option<Link<Texture>>,
}
wire!(MapAssets {
    map_id,
    world,
    water_flow,
    map_frame,
    minimap
});

/// Verified pack entrypoint metadata binding a cooked `Pack` index graph and
/// its root world, map spatial frame, HUD, shop, keymap, specials, fonts,
/// locales, audio, appearances, portrait defaults, scene worlds, and particle resources.
#[derive(Clone, Debug, PartialEq)]
pub struct Descriptor {
    pub identity: Identity,
    pub graph: [u8; 32],
    /// Primary map ID (`MapId::0`) cooked into this pack.
    pub primary_map_id: u16,
    /// Playable maps cooked into this pack (primary map first, followed by any embedded
    /// secondary maps such as `MapId::Demo` inside a `dota` pack).
    pub maps: Vec<MapAssets>,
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
    /// Pre-cooked audio `Routing` + `Catalog` + `Bindings` blob (clips decode lazily on demand).
    pub sound_bank: Option<Link<SoundBank>>,
    /// Cooked hero roster metadata (complexity, roles, similar heroes) for hero selection UI.
    pub hero_meta: Vec<HeroScriptMeta>,
    pub ability_particles: Vec<ParticleBinding>,
    /// Typed per-ability AoE radius and duration parameters cooked from KV metadata.
    pub ability_fx_params: Vec<AbilityFxParams>,
    /// Template-key (`npc_dota_*`) to cooked `Appearance` link index for on-demand shard fetching.
    pub appearances: Vec<AppearanceBinding>,
    /// Per-template `HealthBarOffset` and auto-attack `ProjectileModel` metadata from Dota NPC KV.
    pub unit_combat_meta: Vec<UnitCombatMeta>,
    /// Stock `"default"` framing cooked directly from `scripts/npc/portraits.txt`.
    pub default_portrait: Option<Portrait>,
    /// Standalone `<DOTAScenePanel map=...>` worlds, cameras, and map particle emitters.
    pub scene_worlds: Vec<SceneWorldEntry>,
    /// Standalone `<DOTAParticleScenePanel>` cooked `.vpcf` particle systems.
    pub ui_particles: Vec<NamedParticle>,
    /// Stock Dota 7029 world selection & hover ring `.vpcf` particle systems.
    pub selection_particles: Vec<NamedParticle>,
}
wire!(Descriptor {
    identity,
    graph,
    primary_map_id,
    maps,
    hud_layouts,
    hud_layout_manifest,
    fonts,
    locales,
    hud_art,
    shop_catalog,
    default_keymap,
    ability_specials,
    sound_bank,
    hero_meta,
    ability_particles,
    ability_fx_params,
    appearances,
    unit_combat_meta,
    default_portrait,
    scene_worlds,
    ui_particles,
    selection_particles,
});

impl Descriptor {
    /// Resolve cooked world/water/frame/minimap assets for `map_id`.
    /// When `Some(target)` is given, matches `target` strictly (`None` if absent);
    /// when `None`, resolves `primary_map_id` (falling back to the first map entry).
    #[must_use]
    pub fn map_assets(&self, map_id: Option<u16>) -> Option<MapAssets> {
        let entry = match map_id {
            Some(target) => self.maps.iter().find(|m| m.map_id == target)?,
            None => self
                .maps
                .iter()
                .find(|m| m.map_id == self.primary_map_id)
                .or_else(|| self.maps.first())?,
        };
        let mut out = entry.clone();
        if out.minimap.is_none() && out.map_id == self.primary_map_id {
            out.minimap = self.hud_art.minimap;
        }
        Some(out)
    }

    /// Whether this pack explicitly contains cooked world assets for `map_id`.
    #[must_use]
    pub fn has_map(&self, map_id: u16) -> bool {
        self.maps.iter().any(|m| m.map_id == map_id)
    }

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
            self.hero_meta.len(),
            self.ability_particles.len(),
            self.ability_fx_params.len(),
            self.appearances.len(),
            self.unit_combat_meta.len(),
            self.scene_worlds.len(),
            self.ui_particles.len(),
            self.selection_particles.len(),
        ];
        if counts.into_iter().any(|n| n > MAX_TABLE) {
            return Err(Error::Limit("descriptor table"));
        }
        if self.maps.len() > 16 {
            return Err(Error::Limit("maps"));
        }
        for (idx, entry) in self.maps.iter().enumerate() {
            if self.maps[..idx].iter().any(|m| m.map_id == entry.map_id) {
                return Err(Error::Invalid("duplicate map id"));
            }
            if let Some(frame) = &entry.map_frame {
                frame.validate()?;
            }
        }
        if let Some(portrait) = &self.default_portrait {
            let _ = portrait.validate()?;
        }
        for meta in &self.unit_combat_meta {
            if let Some(path) = &meta.projectile_path {
                validate_path(path)?;
            }
        }
        for sel in &self.selection_particles {
            validate_path(&sel.path)?;
        }
        for sw in &self.scene_worlds {
            validate_path(&sw.name)?;
            if sw.cameras.len() > 256 || sw.particles.len() > 1024 {
                return Err(Error::Limit("scene world entities"));
            }
            for cam in &sw.cameras {
                if cam.name.len() > 128
                    || cam.name.chars().any(char::is_control)
                    || cam.origin.iter().chain(&cam.angles).any(|v| !v.is_finite())
                    || !cam.fov.is_finite()
                    || !(1.0..180.0).contains(&cam.fov)
                    || !cam.near.is_finite()
                    || cam.near <= 0.0
                    || !cam.far.is_finite()
                    || cam.far <= cam.near
                {
                    return Err(Error::Invalid("scene camera"));
                }
            }
            for em in &sw.particles {
                validate_path(&em.path)?;
                if em.origin.iter().any(|v| !v.is_finite()) {
                    return Err(Error::Invalid("scene particle emitter"));
                }
            }
        }
        for app in &self.appearances {
            if app.name.is_empty() || app.name.len() > 256 || app.name.chars().any(char::is_control)
            {
                return Err(Error::Invalid("appearance binding"));
            }
        }
        if !self.appearances.windows(2).all(|w| w[0].name < w[1].name) {
            return Err(Error::Invalid("appearance bindings order"));
        }
        for fx in &self.ability_fx_params {
            if fx.ability.is_empty()
                || fx.ability.len() > 256
                || fx.ability.chars().any(char::is_control)
                || fx.radius.len() > 32
                || fx.duration_secs.len() > 32
                || fx
                    .radius
                    .iter()
                    .chain(&fx.duration_secs)
                    .flatten()
                    .any(|&v| !v.is_finite() || v <= 0.0)
            {
                return Err(Error::Invalid("ability fx params"));
            }
        }
        if !self
            .ability_fx_params
            .windows(2)
            .all(|w| w[0].ability < w[1].ability)
        {
            return Err(Error::Invalid("ability fx params order"));
        }
        for meta in &self.hero_meta {
            if meta.key.is_empty()
                || meta.key.len() > 256
                || meta.key.chars().any(char::is_control)
                || meta.similar_dota_ids.len() > 32
            {
                return Err(Error::Invalid("hero metadata"));
            }
        }
        if !self.hero_meta.windows(2).all(|w| w[0].key < w[1].key) {
            return Err(Error::Invalid("hero metadata order"));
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
            .chain(self.ability_particles.iter().map(|entry| &entry.path))
            .chain(self.ui_particles.iter().map(|entry| &entry.path))
        {
            validate_path(path)?;
        }
        Ok(())
    }
}
