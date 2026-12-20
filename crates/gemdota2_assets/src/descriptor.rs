//! Split Pack v13 descriptors (`BootDescriptor` in `boot` bucket, `MatchDescriptor` in
//! `match_core` bucket) and deterministic logical resource link derivation.
use crate::{
    AbilitySpecials, Appearance, Asset, DefaultKeymap, Error, HeroArt, IconArt, Link, MapFrame,
    MinimapArt, ParticleSet, Result, ShopCatalog, SoundBank, SourceMap, SourceModel,
    SourcePanorama, SourceParticle, SourceSnapshot, SourceSound, Texture, Tier, World,
    appearance::Portrait,
    schema::Id,
    texture::{Class, Role},
    wire::wire,
};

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

impl Link<crate::Model> {
    pub fn model(path: &str, class: Class) -> Result<Self> {
        Ok(logical_link(&compiled_path(path), &[class as u8])?.1)
    }
}

impl Link<crate::Material> {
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

impl Link<BootDescriptor> {
    /// Canonical singleton link for a pack's `BootDescriptor` stored inside the `boot` bucket.
    #[must_use]
    pub fn boot_descriptor() -> Self {
        logical_link("meta/boot_descriptor.gd2d", &[])
            .expect("static descriptor path")
            .1
    }
}

impl Link<MatchDescriptor> {
    /// Canonical singleton link for a pack's `MatchDescriptor` stored inside `match_core`.
    #[must_use]
    pub fn match_descriptor() -> Self {
        logical_link("meta/match_descriptor.gd2d", &[])
            .expect("static descriptor path")
            .1
    }
}

/// Pair of logical keys serialized inside a descriptor.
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

/// Unit/hero template name to cooked `Appearance` link for O(1) on-demand residency.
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
    /// Cooked auto-attack projectile `ParticleSet` link.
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

/// Slim descriptor stored inside the `boot` bucket — ZERO match-only tables (`ability_specials`,
/// `ability_fx_params`, `unit_combat_meta`, `shop_catalog`, `ability_particles`, or item icons).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct BootDescriptor {
    /// Primary map ID (`MapId::0`) cooked into this pack.
    pub primary_map_id: u16,
    /// Playable maps cooked into this pack (primary map first, followed by secondary maps).
    pub maps: Vec<MapAssets>,
    pub hud_layouts: Vec<String>,
    /// Resolved `tag -> layout_path` manifest cooked from the full Panorama closure.
    pub hud_layout_manifest: Vec<NamedPath>,
    pub fonts: Vec<String>,
    pub locales: Vec<String>,
    pub default_keymap: DefaultKeymap,
    /// Pre-cooked audio `Routing` + `Catalog` + `Bindings` blob (clips decode lazily on demand).
    pub sound_bank: Option<Link<SoundBank>>,
    /// Cooked hero portrait & minimap icon links for Menu Heroes grid & Hero Pick.
    pub hero_art: Vec<HeroArt>,
    /// Cooked hero roster metadata (complexity, roles, similar heroes) for hero selection UI.
    pub hero_meta: Vec<HeroScriptMeta>,
    /// Template-key (`npc_dota_*`) to cooked `Appearance` link index.
    pub appearances: Vec<AppearanceBinding>,
    /// Stock `"default"` framing cooked directly from `scripts/npc/portraits.txt`.
    pub default_portrait: Option<Portrait>,
    /// Standalone `<DOTAScenePanel map=...>` worlds, cameras, and map particle emitters.
    pub scene_worlds: Vec<SceneWorldEntry>,
    /// Standalone `<DOTAParticleScenePanel>` cooked `.vpcf` particle systems.
    pub ui_particles: Vec<NamedParticle>,
}
wire!(BootDescriptor {
    primary_map_id,
    maps,
    hud_layouts,
    hud_layout_manifest,
    fonts,
    locales,
    default_keymap,
    sound_bank,
    hero_art,
    hero_meta,
    appearances,
    default_portrait,
    scene_worlds,
    ui_particles,
});

impl BootDescriptor {
    /// Resolve cooked world/water/frame/minimap assets for `map_id`.
    #[must_use]
    pub fn map_assets(
        &self,
        map_id: Option<u16>,
        fallback_minimap: Option<Link<Texture>>,
    ) -> Option<MapAssets> {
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
            out.minimap = fallback_minimap;
        }
        Some(out)
    }

    #[must_use]
    pub fn has_map(&self, map_id: u16) -> bool {
        self.maps.iter().any(|m| m.map_id == map_id)
    }

    /// Every `Link<T>` referenced by this descriptor, used at cook time to reject dangling links.
    #[must_use]
    pub fn referenced_links(&self) -> Vec<Id> {
        let mut out = Vec::new();
        for m in &self.maps {
            out.push(m.world.id());
            if let Some(wf) = m.water_flow {
                out.push(wf.id());
            }
            if let Some(mm) = m.minimap {
                out.push(mm.id());
            }
        }
        if let Some(sb) = self.sound_bank {
            out.push(sb.id());
        }
        for ha in &self.hero_art {
            if let Some(p) = ha.portrait {
                out.push(p.id());
            }
            if let Some(sp) = ha.selection_portrait {
                out.push(sp.id());
            }
            if let Some(mi) = ha.minimap_icon {
                out.push(mi.id());
            }
        }
        for app in &self.appearances {
            out.push(app.appearance.id());
        }
        if let Some(portrait) = &self.default_portrait
            && let Some(bg) = &portrait.background
        {
            out.push(bg.material.id());
        }
        for sw in &self.scene_worlds {
            out.push(sw.world.id());
            for em in &sw.particles {
                out.push(em.set.id());
            }
        }
        for p in &self.ui_particles {
            out.push(p.set.id());
        }
        out
    }

    pub(crate) fn validate(&self, _: Tier) -> Result<Vec<Id>> {
        let counts = [
            self.hud_layouts.len(),
            self.hud_layout_manifest.len(),
            self.fonts.len(),
            self.locales.len(),
            self.hero_art.len(),
            self.hero_meta.len(),
            self.appearances.len(),
            self.scene_worlds.len(),
            self.ui_particles.len(),
        ];
        if counts.into_iter().any(|n| n > MAX_TABLE) {
            return Err(Error::Limit("boot descriptor table"));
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
        if !self
            .hero_art
            .windows(2)
            .all(|w| w[0].hero_id < w[1].hero_id)
        {
            return Err(Error::Invalid("hero art order"));
        }
        if let Some(portrait) = &self.default_portrait {
            let _ = portrait.validate()?;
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
        self.default_keymap.validate()?;
        for path in self
            .hud_layouts
            .iter()
            .chain(self.hud_layout_manifest.iter().map(|entry| &entry.path))
            .chain(&self.fonts)
            .chain(&self.locales)
            .chain(self.ui_particles.iter().map(|entry| &entry.path))
        {
            validate_path(path)?;
        }
        // Bucket plans carry the explicit dependency closure so boot metadata does not force
        // every world/hero/scene into the boot closure.
        Ok(Vec::new())
    }
}

/// Match-only descriptor stored inside the `match_core` bucket — never fetched or parsed on Menu boot!
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MatchDescriptor {
    pub minimap: Option<Link<Texture>>,
    pub minimap_art: MinimapArt,
    pub ability_icons: Vec<IconArt>,
    pub item_icons: Vec<IconArt>,
    pub shop_catalog: ShopCatalog,
    pub ability_specials: AbilitySpecials,
    pub ability_particles: Vec<ParticleBinding>,
    pub ability_fx_params: Vec<AbilityFxParams>,
    pub unit_combat_meta: Vec<UnitCombatMeta>,
    pub selection_particles: Vec<NamedParticle>,
}
wire!(MatchDescriptor {
    minimap,
    minimap_art,
    ability_icons,
    item_icons,
    shop_catalog,
    ability_specials,
    ability_particles,
    ability_fx_params,
    unit_combat_meta,
    selection_particles,
});

impl MatchDescriptor {
    /// Every `Link<T>` referenced by this descriptor, used at cook time to reject dangling links.
    #[must_use]
    pub fn referenced_links(&self) -> Vec<Id> {
        let mut out = Vec::new();
        if let Some(mm) = self.minimap {
            out.push(mm.id());
        }
        for opt in [
            self.minimap_art.tower,
            self.minimap_art.barracks,
            self.minimap_art.ancient,
            self.minimap_art.building,
            self.minimap_art.ward_obs,
            self.minimap_art.ward_sentry,
            self.minimap_art.courier,
            self.minimap_art.rune,
            self.minimap_art.ping,
        ]
        .into_iter()
        .flatten()
        {
            out.push(opt.id());
        }
        for icon in &self.ability_icons {
            out.push(icon.texture.id());
        }
        for icon in &self.item_icons {
            out.push(icon.texture.id());
        }
        for p in &self.ability_particles {
            out.push(p.set.id());
        }
        for meta in &self.unit_combat_meta {
            if let Some(set) = meta.projectile_set {
                out.push(set.id());
            }
        }
        for p in &self.selection_particles {
            out.push(p.set.id());
        }
        out
    }

    pub(crate) fn validate(&self, _: Tier) -> Result<Vec<Id>> {
        let counts = [
            self.ability_icons.len(),
            self.item_icons.len(),
            self.ability_particles.len(),
            self.ability_fx_params.len(),
            self.unit_combat_meta.len(),
            self.selection_particles.len(),
        ];
        if counts.into_iter().any(|n| n > MAX_TABLE) {
            return Err(Error::Limit("match descriptor table"));
        }
        if !self.ability_icons.windows(2).all(|w| w[0].id < w[1].id)
            || !self.item_icons.windows(2).all(|w| w[0].id < w[1].id)
        {
            return Err(Error::Invalid("match hud art order"));
        }
        for meta in &self.unit_combat_meta {
            if let Some(path) = &meta.projectile_path {
                validate_path(path)?;
            }
        }
        for sel in &self.selection_particles {
            validate_path(&sel.path)?;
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
        self.shop_catalog.validate()?;
        self.ability_specials.validate()?;
        for path in self.ability_particles.iter().map(|entry| &entry.path) {
            validate_path(path)?;
        }
        Ok(Vec::new())
    }
}
