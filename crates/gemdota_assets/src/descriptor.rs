//! Split Pack v13 descriptors (`BootDescriptor` in `boot` bucket, `MatchDescriptor` in
//! `match_core` bucket) and deterministic logical resource link derivation.
use crate::{
    Appearance, Asset, BodyChange, BodyLimit, Cue, CursorImage, DefaultKeymap, Error,
    GestureBinding, HeroArt, IconArt, ItemFaceArt, Link, MapFrame, MinimapArt, ParticleSet,
    PoseCue, Result, Scale, ShopCatalog, SoundBank, SourceMap, SourceModel, SourcePanorama,
    SourceParticle, SourceSnapshot, SourceSound, Texture, Tier, World,
    appearance::Portrait,
    schema::Id,
    texture::{Class, Role},
    wire::{tags, wire, wire_enum},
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
    let mut hash = blake3::Hasher::new_derive_key("gemdota logical resource v1");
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

impl Link<SoundBank> {
    /// The voice bank of one speaker, by its unit class. Absent from a pack that has none.
    pub fn voice(speaker: &str) -> Result<Self> {
        let path = format!("voice/{}.gd2vox", speaker.to_ascii_lowercase());
        Ok(logical_link(&path, &[])?.1)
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

// The two items of Aghanim that upgrade a hero.
tags! {
    pub enum Aghanim {
        Scepter = 1,
        Shard = 2,
    }
}

/// An ability that an item of Aghanim changes, or gives to its hero.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScriptUpgrade {
    pub aghanim: Aghanim,
    pub ability: String,
    pub granted: bool,
}
wire!(ScriptUpgrade {
    aghanim,
    ability,
    granted
});

/// What the script of a hero says of it beside the rules, so that a match never reads a script:
/// `HeroID`, `Complexity`, `Role`, `Rolelevels`, `SimilarHeroes` and what its texts need.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HeroScriptMeta {
    pub key: String,
    pub dota_id: u16,
    pub complexity: u8,
    pub role_names: String,
    pub role_levels: String,
    pub similar_dota_ids: Vec<u16>,
    /// In the order of the slots of its abilities.
    pub upgrades: Vec<ScriptUpgrade>,
}
wire!(HeroScriptMeta {
    key,
    dota_id,
    complexity,
    role_names,
    role_levels,
    similar_dota_ids,
    upgrades
});

/// A particle system of an ability or an item and what starts it.
#[derive(Clone, Debug, PartialEq)]
pub struct ParticleBinding {
    /// The ability or item whose doing it is. Empty for what no single one does.
    pub ability: String,
    pub path: String,
    pub set: Link<ParticleSet>,
    pub cue: Cue,
}
wire!(ParticleBinding {
    ability,
    path,
    set,
    cue
});

/// Unit/hero template name to cooked `Appearance` link for O(1) on-demand residency.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppearanceBinding {
    pub name: String,
    pub appearance: Link<Appearance>,
}
wire!(AppearanceBinding { name, appearance });

/// What gives a unit another look.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum FormCause {
    /// A modifier on it, for as long as that lasts.
    Modifier,
    /// An ability it has learned.
    Ability,
    /// An ability it has, at night.
    AbilityAtNight,
    /// That it is what it is.
    Unit,
}
wire_enum!(FormCause {
    0 => Modifier,
    1 => Ability,
    2 => AbilityAtNight,
    3 => Unit,
});

/// Whose units look so, where both sides have their own.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum FormSide {
    Radiant,
    Dire,
}
wire_enum!(FormSide {
    0 => Radiant,
    1 => Dire,
});

/// What a unit looks like for as long as something makes it so.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FormBinding {
    pub cause: FormCause,
    /// The modifier, the ability or the unit, by its name in the game.
    pub name: String,
    /// The least level of the ability. The form of the highest level reached counts.
    pub level: u8,
    /// None for both.
    pub side: Option<FormSide>,
    /// How many times as large it is as the unit is without it.
    pub scale: Scale,
    /// The radius of a ball that rolls, in world units.
    pub roll: Option<u16>,
    pub poses: Vec<PoseCue>,
    /// Whether the unit still looks this way when it is dead.
    pub outlasts_death: bool,
    /// Whether the portrait shows the unit itself, as the portrait of the form lights it, in the
    /// place of what it has become.
    pub shows_own_face: bool,
    pub appearance: Link<Appearance>,
}
wire!(FormBinding {
    cause,
    name,
    level,
    side,
    scale,
    roll,
    poses,
    outlasts_death,
    shows_own_face,
    appearance
});

impl FormBinding {
    /// By what the table of forms is in order.
    fn order(&self) -> (FormCause, &str, u8, Option<FormSide>) {
        (self.cause, &self.name, self.level, self.side)
    }
}

/// A mark that players set on the ground for each other, as the ping wheel of the game has it.
#[derive(Clone, Debug, PartialEq)]
pub struct PingLook {
    /// Its number on the wheel.
    pub number: u8,
    pub system: String,
    /// None for the colour of whose mark it is.
    pub colour: Option<[u8; 3]>,
    pub radius: f32,
    /// How long it stays.
    pub seconds: f32,
    /// How far over the ground its sign hangs, and how much farther over a unit.
    pub lift: f32,
    pub lift_over_unit: f32,
}
wire!(PingLook {
    number,
    system,
    colour,
    radius,
    seconds,
    lift,
    lift_over_unit
});

/// What an objective of the map is to those who may take it, as far as it shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ObjectiveState {
    /// The viewer is not told.
    Unseen,
    /// It is nobody's to take: before the horn, or spent.
    Closed,
    /// It waits to be taken.
    Ready,
    /// A side has it.
    Held,
    HeldAtNight,
}

impl ObjectiveState {
    pub const ALL: [Self; 5] = [
        Self::Unseen,
        Self::Closed,
        Self::Ready,
        Self::Held,
        Self::HeldAtNight,
    ];
}

/// An activity of a model and the modifier that picks among the sequences of that.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ObjectivePose {
    /// None for what plays nothing and stands as it was modelled.
    pub activity: Option<String>,
    pub modifier: Option<String>,
}
wire!(ObjectivePose { activity, modifier });

/// Cooked per-template combat presentation metadata from Dota NPC KV scripts and `.vmdl_c`
/// rigs (`HealthBarOffset`, `RingRadius`, `attach_attack1`, `attach_hitloc`, hitbox bounds,
/// `ProjectileCollisionSize` and `ProjectileModel`), zero per-hero hardcoding.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct UnitCombatMeta {
    pub name: String,
    /// Positive world-space Z height above ground (`HealthBarOffset` KV; `None` if auto/`-1`).
    pub health_bar_offset: Option<i16>,
    /// Selection ring world radius (`RingRadius` KV; `None` if absent).
    pub ring_radius: Option<i16>,
    /// Which icon of the minimap's sheet marks it (`MinimapIcon` KV).
    pub minimap_icon: Option<String>,
    /// How many world units that icon is wide (`MinimapIconSize` KV).
    pub minimap_icon_size: Option<i16>,
    /// The level its script gives it (`Level` KV), of a tower the tier.
    pub level: Option<i16>,
    /// Whether the game treats it as a hero (`ConsideredHero` KV).
    pub considered_hero: bool,
    /// Whether it has a bag of its own (`HasInventory` KV).
    pub has_inventory: bool,
    /// The units it is selected together with, by the name they share (`SelectionGroup` KV).
    pub selection_group: Option<String>,
    /// Whether it does not join what is selected as it is summoned (`IgnoreAddSummonedToSelection`
    /// KV).
    pub stays_out_of_selection: bool,
    /// World-space Z height of `attach_attack1` (or `attach_attack2`) scaled by `ModelScale`.
    pub attack_attach_z: Option<i16>,
    /// World-space Z height of `attach_hitloc` scaled by `ModelScale`.
    pub hitloc_z: Option<i16>,
    /// Scaled `.vmdl_c` hitbox upper Z extent in world units.
    pub bounds_height: Option<i16>,
    /// Scaled `.vmdl_c` hitbox horizontal radius in world units.
    pub bounds_radius: Option<i16>,
    /// From one corner of the box around the meshes of its model to the opposite one, which
    /// `ModelScale` has no part in.
    pub model_diagonal: Option<i16>,
    /// How near its hit point, over the ground, a missile homing on it is done
    /// (`ProjectileCollisionSize` KV; `None` if absent, when its hull says).
    pub projectile_collision_size: Option<i16>,
    /// `.vpcf` systems its class starts with every windup, whatever its animation starts.
    pub windup_particles: Vec<String>,
    /// How its class rests in each of [`ObjectiveState::ALL`]. Empty for what is no objective.
    pub objective_poses: Vec<ObjectivePose>,
    /// Compiled auto-attack projectile `.vpcf_c` path (`ProjectileModel` KV).
    pub projectile_path: Option<String>,
    /// Cooked auto-attack projectile `ParticleSet` link.
    pub projectile_set: Option<Link<ParticleSet>>,
}
wire!(UnitCombatMeta {
    name,
    health_bar_offset,
    ring_radius,
    minimap_icon,
    minimap_icon_size,
    level,
    considered_hero,
    has_inventory,
    selection_group,
    stays_out_of_selection,
    attack_attach_z,
    hitloc_z,
    bounds_height,
    bounds_radius,
    model_diagonal,
    projectile_collision_size,
    windup_particles,
    objective_poses,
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
    /// What the panel of the scene starts it by.
    pub name: String,
    /// Whether it plays without being started.
    pub active: bool,
}
wire!(SceneParticleEmitter {
    path,
    set,
    origin,
    name,
    active
});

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

/// A unit the map itself places, such as a tower, and what it says of its looks.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlacedUnit {
    /// Dota's name of the unit.
    pub name: String,
    /// Where it stands, in whole simulation units.
    pub at: [i32; 2],
    /// How high it stands, which need not be on the ground, in 65536ths of a unit.
    pub z: i32,
    /// Which way it faces, in 65536ths of a turn.
    pub facing: u16,
    /// What its own colours are multiplied by (`rendercolor`, sRGB).
    pub colour: [u8; 3],
}
wire!(PlacedUnit {
    name,
    at,
    z,
    facing,
    colour
});

/// Cooked per-map world, water flow, spatial bounds, and minimap assets keyed by `MapId::0`.
#[derive(Clone, Debug, PartialEq)]
pub struct MapAssets {
    pub map_id: u16,
    pub world: Link<World>,
    pub water_flow: Option<Link<Texture>>,
    pub map_frame: Option<MapFrame>,
    pub minimap: Option<Link<Texture>>,
    /// The picture for those who want the minimap to look like the ground, where there is one.
    pub realistic_minimap: Option<Link<Texture>>,
    /// The units standing on it from the start that are drawn as units, by their place: the world
    /// has no copy of them.
    pub placed_units: Vec<PlacedUnit>,
}
wire!(MapAssets {
    map_id,
    world,
    water_flow,
    map_frame,
    minimap,
    realistic_minimap,
    placed_units
});

/// Logical pack scene-bucket key hosting on-demand hero loadout pedestal models discovered
/// from `scripts/npc/portraits_full_body_loadout.txt`.
pub const HERO_LOADOUT_SCENE_BUCKET: &str = "hero_loadout_pedestal";

/// Slim descriptor stored inside the `boot` bucket — ZERO match-only tables (`unit_combat_meta`,
/// `shop_catalog`, `ability_particles`, or item icons).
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
    /// The mouse cursors in every size of theirs.
    pub cursors: Vec<CursorImage>,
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
    cursors,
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
            let minimaps = [m.minimap, m.realistic_minimap].into_iter().flatten();
            out.extend(minimaps.map(|minimap| minimap.id()));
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
            if let Some(film) = ha.film {
                out.push(film.id());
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
        let effect = self
            .default_portrait
            .iter()
            .filter_map(|p| p.effect.as_ref());
        out.extend(effect.map(|effect| effect.set.id()));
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
            if entry.placed_units.len() > MAX_TABLE {
                return Err(Error::Limit("placed units"));
            }
            if !entry.placed_units.is_sorted_by_key(|unit| unit.at) {
                return Err(Error::Invalid("placed unit order"));
            }
        }
        if !self
            .hero_art
            .windows(2)
            .all(|w| w[0].hero_id < w[1].hero_id)
        {
            return Err(Error::Invalid("hero art order"));
        }
        for entry in &self.hero_art {
            if let Some(loadout) = &entry.loadout {
                loadout.validate()?;
            }
        }
        if let Some(portrait) = &self.default_portrait {
            let _ = portrait.validate()?;
        }
        self.cursors.iter().try_for_each(CursorImage::validate)?;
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

/// Argument shape passed by a Hero Demo Panorama JS wrapper when firing an addon event.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum HeroDemoArgKind {
    #[default]
    None,
    /// `"<hero_id>:<facet>"` (e.g. `SpawnAlly` / `SpawnEnemy`).
    SelectedHeroIdFacet,
    /// `"npc_dota_hero_<name>"` (e.g. `SpawnSelf` / `DOTADemoHeroEquippedItems`).
    SelectedHeroKey,
    /// Selected entity index (e.g. `LevelUpSelectedHeroes`, `ChangeTeam`).
    SelectedEntity,
    /// Selected entity index excluding the local player's own real hero (`RemoveSelectedHeroes`).
    SelectedNonOwnEntity,
}
wire_enum!(HeroDemoArgKind {
    0 => None,
    1 => SelectedHeroIdFacet,
    2 => SelectedHeroKey,
    3 => SelectedEntity,
    4 => SelectedNonOwnEntity,
});

/// Cooked server-side `events.lua` handler metadata for one Hero Demo custom game event.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HeroDemoHandler {
    pub event: String,
    pub calls: Vec<String>,
    pub strings: Vec<String>,
    pub constants: Vec<String>,
    pub other_team: Option<bool>,
}
wire!(HeroDemoHandler {
    event,
    calls,
    strings,
    constants,
    other_team,
});

/// Cooked client-side `hud_hero_demo.vjs_c` JS wrapper metadata mapping `onactivate` -> event.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HeroDemoJsAction {
    pub js_fn: String,
    pub event: String,
    pub argument_kind: HeroDemoArgKind,
}
wire!(HeroDemoJsAction {
    js_fn,
    event,
    argument_kind,
});

/// Cooked unit spawner entry (lane creep or neutral camp unit) from `hud_hero_demo.vjs_c`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HeroDemoUnitSpawner {
    /// Unit key whose portrait is displayed (e.g. `"npc_dota_creep_goodguys_melee"`).
    pub icon_unit: String,
    /// Unit key dispatched to `SpawnUnitButtonPressed` (e.g. `"npc_dota_creep_goodguys_melee_upgraded"`).
    pub spawn_unit: String,
    /// Cooked portrait texture (`panorama/images/heroes/<icon_unit>_png.vtex_c`), if present.
    pub icon: Option<Link<Texture>>,
}
wire!(HeroDemoUnitSpawner {
    icon_unit,
    spawn_unit,
    icon,
});

/// Cooked stock emoticon texture resolved via `scripts/emoticons.txt` for `<DOTAEmoticon>`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HeroDemoEmoticon {
    pub alias: String,
    pub texture: Link<Texture>,
}
wire!(HeroDemoEmoticon { alias, texture });

/// Cooked Hero Demo addon script metadata parsed from `dota_addons/hero_demo/` at cook time,
/// feeding `dotaoss_client_sdk::hero_demo` without hard-coding button mappings or unit lists.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HeroDemoAddon {
    pub handlers: Vec<HeroDemoHandler>,
    pub js_actions: Vec<HeroDemoJsAction>,
    /// `[Normal, Super, Mega]` lane creep spawner tiers from `OnCreepTypeSelected`.
    pub lane_creep_tiers: Vec<Vec<HeroDemoUnitSpawner>>,
    /// `[Small, Medium, Large, Ancient]` neutral camp lists from `CreateNeutralSpawningButtons`.
    pub neutral_camps: Vec<Vec<HeroDemoUnitSpawner>>,
    /// Stock emoticon textures used by `<DOTAEmoticon>` nodes inside `hud_hero_demo.vxml_c`.
    pub emoticons: Vec<HeroDemoEmoticon>,
}
wire!(HeroDemoAddon {
    handlers,
    js_actions,
    lane_creep_tiers,
    neutral_camps,
    emoticons,
});

impl HeroDemoAddon {
    pub(crate) fn referenced_links(&self, out: &mut Vec<Id>) {
        for tier in &self.lane_creep_tiers {
            for sp in tier {
                if let Some(icon) = sp.icon {
                    out.push(icon.id());
                }
            }
        }
        for camp in &self.neutral_camps {
            for sp in camp {
                if let Some(icon) = sp.icon {
                    out.push(icon.id());
                }
            }
        }
        for emo in &self.emoticons {
            out.push(emo.texture.id());
        }
    }

    pub(crate) fn validate(&self) -> Result<()> {
        if self.handlers.len() > 256 || self.js_actions.len() > 256 || self.emoticons.len() > 256 {
            return Err(Error::Limit("hero demo addon table"));
        }
        for h in &self.handlers {
            if h.event.is_empty()
                || h.calls.len() > 256
                || h.strings.len() > 256
                || h.constants.len() > 256
            {
                return Err(Error::Invalid("hero demo handler"));
            }
        }
        for js in &self.js_actions {
            if js.js_fn.is_empty() || js.event.is_empty() {
                return Err(Error::Invalid("hero demo js action"));
            }
        }
        if self.lane_creep_tiers.len() > 8 || self.neutral_camps.len() > 8 {
            return Err(Error::Limit("hero demo spawner group count"));
        }
        for tier in &self.lane_creep_tiers {
            if tier.len() > 64 {
                return Err(Error::Limit("hero demo lane creep tier"));
            }
        }
        for camp in &self.neutral_camps {
            if camp.len() > 64 {
                return Err(Error::Limit("hero demo neutral camp"));
            }
        }
        Ok(())
    }
}

/// Match-only descriptor stored inside the `match_core` bucket — never fetched or parsed on Menu boot!
/// Carries strictly media, icons, shop layout, and presentation metadata (zero gameplay values;
/// gameplay rules and tooltip numbers come directly from `dotaoss_core`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MatchDescriptor {
    pub minimap: Option<Link<Texture>>,
    pub minimap_art: MinimapArt,
    /// The faces of units that are no heroes but are shown as one, by the name of the unit.
    pub unit_icons: MinimapArt,
    pub ability_icons: Vec<IconArt>,
    pub item_icons: Vec<IconArt>,
    /// In the order of the items, and of the faces of each.
    pub item_faces: Vec<ItemFaceArt>,
    pub shop_catalog: ShopCatalog,
    pub ability_particles: Vec<ParticleBinding>,
    pub unit_combat_meta: Vec<UnitCombatMeta>,
    pub selection_particles: Vec<NamedParticle>,
    /// In the order of what gives them, and of the levels of each.
    pub forms: Vec<FormBinding>,
    /// In the order of what starts them, and of the moments of each.
    pub gestures: Vec<GestureBinding>,
    pub body_changes: Vec<BodyChange>,
    pub body_limits: Vec<BodyLimit>,
    pub pings: Vec<PingLook>,
    pub hero_demo: Option<HeroDemoAddon>,
}
wire!(MatchDescriptor {
    minimap,
    minimap_art,
    unit_icons,
    ability_icons,
    item_icons,
    item_faces,
    shop_catalog,
    ability_particles,
    unit_combat_meta,
    selection_particles,
    forms,
    gestures,
    body_changes,
    body_limits,
    pings,
    hero_demo,
});

impl MatchDescriptor {
    /// Every `Link<T>` referenced by this descriptor, used at cook time to reject dangling links.
    #[must_use]
    pub fn referenced_links(&self) -> Vec<Id> {
        let mut out = Vec::new();
        if let Some(mm) = self.minimap {
            out.push(mm.id());
        }
        let sheets = [&self.minimap_art, &self.unit_icons].map(|art| art.sheet);
        out.extend(sheets.into_iter().flatten().map(|sheet| sheet.id()));
        for icon in &self.ability_icons {
            out.push(icon.texture.id());
        }
        for icon in &self.item_icons {
            out.push(icon.texture.id());
        }
        out.extend(self.item_faces.iter().map(|icon| icon.texture.id()));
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
        out.extend(self.forms.iter().map(|form| form.appearance.id()));
        if let Some(addon) = &self.hero_demo {
            addon.referenced_links(&mut out);
        }
        out
    }

    pub(crate) fn validate(&self, _: Tier) -> Result<Vec<Id>> {
        let counts = [
            self.ability_icons.len(),
            self.item_icons.len(),
            self.item_faces.len(),
            self.ability_particles.len(),
            self.unit_combat_meta.len(),
            self.selection_particles.len(),
            self.forms.len(),
            self.gestures.len(),
            self.body_changes.len(),
            self.body_limits.len(),
            self.pings.len(),
        ];
        if counts.into_iter().any(|n| n > MAX_TABLE) {
            return Err(Error::Limit("match descriptor table"));
        }
        if !self.ability_icons.windows(2).all(|w| w[0].id < w[1].id)
            || !self.item_icons.windows(2).all(|w| w[0].id < w[1].id)
            || !self
                .item_faces
                .windows(2)
                .all(|w| (w[0].id, w[0].face) < (w[1].id, w[1].face))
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
        self.validate_bodies()?;
        for ping in &self.pings {
            validate_path(&ping.system)?;
            let sizes = [ping.radius, ping.seconds, ping.lift, ping.lift_over_unit];
            if !sizes.iter().all(|size| size.is_finite()) {
                return Err(Error::Invalid("ping size"));
            }
        }
        self.shop_catalog.validate()?;
        for binding in &self.ability_particles {
            validate_path(&binding.path)?;
            binding.cue.validate()?;
        }
        if let Some(addon) = &self.hero_demo {
            addon.validate()?;
        }
        Ok(Vec::new())
    }

    /// What bodies look like and do. Sizes are divided by, and all of it is told once and in order.
    fn validate_bodies(&self) -> Result<()> {
        let is_sized = |form: &FormBinding| form.scale.q16() > 0 && form.roll != Some(0);
        if !self.forms.iter().all(is_sized) {
            return Err(Error::Invalid("size of a form"));
        }
        if self.forms.iter().any(|form| form.poses.len() > MAX_TABLE) {
            return Err(Error::Limit("poses of a form"));
        }
        let takes_time = |change: &BodyChange| change.millis != Some(0);
        if !self.body_limits.iter().all(|limit| limit.most.q16() > 0)
            || !self.body_changes.iter().all(takes_time)
        {
            return Err(Error::Invalid("size of a body"));
        }
        let forms = &self.forms;
        if !forms.is_sorted_by(|one, other| one.order() < other.order()) {
            return Err(Error::Invalid("form order"));
        }
        let gestures = &self.gestures;
        if !gestures.is_sorted_by(|one, other| one.order() < other.order()) {
            return Err(Error::Invalid("gesture order"));
        }
        let changes = &self.body_changes;
        if !changes.is_sorted_by(|one, other| one.order() < other.order()) {
            return Err(Error::Invalid("body change order"));
        }
        let limits = &self.body_limits;
        if !limits.is_sorted_by(|one, other| one.unit < other.unit) {
            return Err(Error::Invalid("body limit order"));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
