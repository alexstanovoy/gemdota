//! Isolated pack-payload decoding and derived presentation caches watching
//! `ClientApp::residency_version()`.
//!
//! This module is the ONLY decoder boundary allowed to invoke `heatel::*`,
//! `read_layout`, or `SequenceGraph::read` inside `client`/`present`/`render`/`draw`/`native`/`web` (G26).
use crate::overlay_pages::OverlayPageRegistry;
use dotaoss_proto::{AbilityId, HeroId, ItemId, UnitTemplateId};
use gemdota2_anim::{AttackBinding, CastBindings, GestureSlots, SequenceGraph};
use gemdota2_assets::{
    AssetState, Assets, Descriptor, HeightField, Link, MapFrame, Model, Pack, SourceModel,
    SourcePanorama, SourceParticle, SourceSound, Texture, World,
    model::Lod,
    texture::{Class, Role},
    world::WorldLighting,
};
use gemdota2_audio::{
    Bindings, Catalog, Clip, ClipId, Cooker, Epoch as AudioEpoch, Media,
    Perspective as AudioPerspective, Routing, Seed,
};
use gemdota2_draw::Blend;
use gemdota2_engine::api::{
    HeroMeta, Instant, MatchHud, MinimapSprites, PaintRegion, PickMesh, SelectionScreen,
    Soundtrack, TickRate,
};
use gemdota2_particles::bridge::{self, AssetId, AssetKind, Decoded, Resources, SystemDefinition};
use gemdota2_ui::{
    DocumentId, Fonts, Image as UiImage, LayoutIndex, Locale, Stock, TextureId, Ui, UiTime,
    Viewport,
    draw::{DrawList, Source as DrawSource},
    hud::Hud,
    menu::{Dashboard, HeroRole, Settings},
};
use std::{
    cell::{Cell, RefCell},
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, Mutex},
};

/// Assertable hydration/parse failure counters surfaced through `MountStats`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HydrationErrors {
    pub keymap: u32,
    pub terrain: u32,
    pub hud_layout: u32,
    pub menu_layout: u32,
    pub font: u32,
    pub locale: u32,
    pub shop: u32,
    pub audio_manifest: u32,
    pub audio_script: u32,
    pub audio_clip: u32,
}

impl HydrationErrors {
    #[must_use]
    pub const fn total(self) -> u32 {
        self.keymap
            + self.terrain
            + self.hud_layout
            + self.menu_layout
            + self.font
            + self.locale
            + self.shop
            + self.audio_manifest
            + self.audio_script
            + self.audio_clip
    }

    pub fn merge(&mut self, other: Self) {
        self.keymap = self.keymap.saturating_add(other.keymap);
        self.terrain = self.terrain.saturating_add(other.terrain);
        self.hud_layout = self.hud_layout.saturating_add(other.hud_layout);
        self.menu_layout = self.menu_layout.saturating_add(other.menu_layout);
        self.font = self.font.saturating_add(other.font);
        self.locale = self.locale.saturating_add(other.locale);
        self.shop = self.shop.saturating_add(other.shop);
        self.audio_manifest = self.audio_manifest.saturating_add(other.audio_manifest);
        self.audio_script = self.audio_script.saturating_add(other.audio_script);
        self.audio_clip = self.audio_clip.saturating_add(other.audio_clip);
    }
}

/// Immutable pack-derived Panorama metadata (`LayoutIndex`, `Fonts`, `Locale`) plus a
/// pack-scoped display-dimension cache shared between Match HUD and Menu screens.
pub struct PanoramaShared {
    pub index: Arc<LayoutIndex>,
    pub fonts: Arc<Fonts>,
    pub locale: Arc<Locale>,
    pub errors: HydrationErrors,
    pub image_dimensions: Mutex<BTreeMap<String, [u16; 2]>>,
}

/// Immutable pack-derived compiled audio catalog, bindings, and decoded clips.
pub struct CompiledAudio {
    pub catalog: Arc<Catalog>,
    pub bindings: Arc<Bindings>,
    pub bound_abilities: Vec<AbilityId>,
    pub clips: Vec<(ClipId, Clip)>,
    pub errors: HydrationErrors,
}

/// Immutable pack-derived compiled particle definitions and texture links.
pub struct CompiledParticles {
    pub defs: BTreeMap<AbilityId, Arc<SystemDefinition>>,
    pub textures: BTreeSet<Link<Texture>>,
}

/// Parsed NPC KV scripts cached per pack graph for `CastBindings` and `AttackBinding`.
pub struct NpcScripts {
    abilities: Option<heatel::keyvalues::Kv>,
    heroes: BTreeMap<String, heatel::keyvalues::Kv>,
    units: Vec<heatel::keyvalues::Kv>,
    base_hero: Option<heatel::keyvalues::Kv>,
}

type PickMeshKey = (UnitTemplateId, Link<Model>, i32);

#[derive(Default)]
struct HydrationCacheState {
    panorama: Option<Result<Arc<PanoramaShared>, HydrationErrors>>,
    audio: Option<(Option<Arc<CompiledAudio>>, HydrationErrors)>,
    particles: Option<Arc<CompiledParticles>>,
    npc_scripts: Option<Arc<NpcScripts>>,
    sequence_graphs: BTreeMap<Link<SourceModel>, Option<Arc<SequenceGraph>>>,
    pick_meshes: BTreeMap<PickMeshKey, Option<PickMesh>>,
}

/// Immutable pack-graph-keyed CPU decode cache shared across `Client` instances mounted
/// against the same content-addressed `Pack::graph()`.
pub struct HydrationCache {
    graph: [u8; 32],
    state: Mutex<HydrationCacheState>,
}

impl HydrationCache {
    #[must_use]
    pub fn new(graph: [u8; 32]) -> Self {
        Self {
            graph,
            state: Mutex::new(HydrationCacheState::default()),
        }
    }

    #[must_use]
    pub const fn graph(&self) -> [u8; 32] {
        self.graph
    }

    #[must_use]
    pub fn is_panorama_warm(&self) -> bool {
        self.state.lock().ok().is_some_and(|s| s.panorama.is_some())
    }
}

/// Derived CPU presentation caches watching `ClientApp::residency_version()`.
/// Pack/asset residency itself lives exclusively in `engine::assets::Resources`.
#[derive(Default)]
pub struct Hydrated {
    pub last_residency_version: u64,
    pub keys_hydrated: bool,
    pub keys_failed: bool,
    pub terrain_hydrated: bool,
    pub terrain_failed: bool,
    pub hud_hydrated: bool,
    pub hud_failed: bool,
    pub dashboard_hydrated: bool,
    pub settings_hydrated: bool,
    pub selection_hydrated: bool,
    pub audio_hydrated: bool,
    pub particles_hydrated: bool,
    pub errors: HydrationErrors,
    pub shared_cache: Option<Arc<HydrationCache>>,
    pub panorama_shared: Option<Arc<PanoramaShared>>,
    pub npc_scripts: Option<(u64, Arc<NpcScripts>)>,
    pub sequence_graphs: BTreeMap<Link<SourceModel>, Option<Arc<SequenceGraph>>>,
    pub hud_image_links: BTreeMap<String, Link<Texture>>,
    pub hud_texture_links: Vec<Link<Texture>>,
    pub menu_texture_links: Vec<Link<Texture>>,
    pub particle_textures: BTreeSet<Link<Texture>>,
}

impl Hydrated {
    pub fn cache_for(&self, pack: &Pack) -> Option<&HydrationCache> {
        self.shared_cache
            .as_deref()
            .filter(|cache| cache.graph == pack.graph())
    }
}

/// Decode and cache a `SequenceGraph` by its content-addressed `Link<SourceModel>`.
/// Returns `None` without caching while the `SourceModel` is still `Pending`.
pub fn sequence_graph(
    hydrated: &mut Hydrated,
    pack: &Pack,
    assets: &Assets,
    source: Link<SourceModel>,
) -> Option<Arc<SequenceGraph>> {
    if let Some(cached) = hydrated.sequence_graphs.get(&source) {
        return cached.as_ref().map(Arc::clone);
    }
    let cached_hit = hydrated.cache_for(pack).and_then(|cache| {
        cache
            .state
            .lock()
            .ok()?
            .sequence_graphs
            .get(&source)
            .cloned()
    });
    if let Some(out) = cached_hit {
        hydrated.sequence_graphs.insert(source, out.clone());
        return out;
    }
    let key = pack.key(source)?;
    let AssetState::Ready(raw) = assets.get(key) else {
        return None;
    };
    let parsed = heatel::Resource::parse(&raw.bytes)
        .ok()
        .and_then(|resource| SequenceGraph::read(&resource).ok())
        .map(Arc::new);
    if let Some(cache) = hydrated.cache_for(pack)
        && let Ok(mut state) = cache.state.lock()
    {
        state.sequence_graphs.insert(source, parsed.clone());
    }
    hydrated.sequence_graphs.insert(source, parsed.clone());
    parsed
}

fn read_kv_file_checked(
    pack: &Pack,
    assets: &Assets,
    path: &str,
    saw_pending: &Cell<bool>,
) -> Option<heatel::keyvalues::Kv> {
    let bytes = read_sound_entry_checked(pack, assets, path, saw_pending).ok()?;
    let raw = heatel::keyvalues::text(&bytes).ok()?;
    heatel::keyvalues::parse_kv(raw).ok()
}

fn load_kv_tree_files(
    pack: &Pack,
    assets: &Assets,
    root: &str,
    saw_pending: &Cell<bool>,
) -> Vec<heatel::keyvalues::Kv> {
    let mut visited = BTreeSet::new();
    let mut pending = vec![root.to_owned()];
    let mut out = Vec::new();
    while let Some(path) = pending.pop() {
        if !visited.insert(path.clone()) || visited.len() > 256 {
            continue;
        }
        let Ok(bytes) = read_sound_entry_checked(pack, assets, &path, saw_pending) else {
            continue;
        };
        let Ok(raw) = heatel::keyvalues::text(&bytes) else {
            continue;
        };
        if let Ok(ordered) = heatel::keyvalues::parse_ordered(raw) {
            let parent_dir = path.rsplit_once('/').map_or("", |(dir, _)| dir);
            for (key, value) in ordered.children() {
                if key == "#base"
                    && let Some(inc) = value.as_str()
                {
                    let child = if parent_dir.is_empty() {
                        inc.to_owned()
                    } else {
                        format!("{parent_dir}/{inc}")
                    };
                    if !visited.contains(&child) {
                        pending.push(child);
                    }
                }
            }
        }
        if let Ok(kv) = heatel::keyvalues::parse_kv(raw) {
            out.push(kv);
        }
    }
    out
}

fn load_npc_scripts(
    hydrated: &mut Hydrated,
    pack: &Pack,
    assets: &Assets,
    desc: Option<&Descriptor>,
    residency_version: u64,
) -> Option<Arc<NpcScripts>> {
    if let Some((ver, cached)) = &hydrated.npc_scripts
        && *ver == residency_version
    {
        return Some(Arc::clone(cached));
    }
    let cached_hit = (assets.census().pending == 0)
        .then(|| hydrated.cache_for(pack))
        .flatten()
        .and_then(|cache| cache.state.lock().ok()?.npc_scripts.clone());
    if let Some(cached) = cached_hit {
        hydrated.npc_scripts = Some((residency_version, Arc::clone(&cached)));
        return Some(cached);
    }
    let saw_pending = Cell::new(false);
    let abilities =
        read_kv_file_checked(pack, assets, "scripts/npc/npc_abilities.txt", &saw_pending);
    let base_hero = read_kv_file_checked(pack, assets, "scripts/npc/npc_heroes.txt", &saw_pending);
    let units = load_kv_tree_files(pack, assets, "scripts/npc/npc_units.txt", &saw_pending);
    let mut heroes = BTreeMap::new();
    if let Some(desc) = desc {
        for entry in &desc.hero_scripts {
            if let Some(kv) = read_kv_file_checked(pack, assets, &entry.path, &saw_pending) {
                heroes.insert(entry.name.clone(), kv);
            }
        }
    }
    if saw_pending.get() {
        return None;
    }
    let scripts = Arc::new(NpcScripts {
        abilities,
        heroes,
        units,
        base_hero,
    });
    if assets.census().pending == 0
        && let Some(cache) = hydrated.cache_for(pack)
        && let Ok(mut state) = cache.state.lock()
    {
        state.npc_scripts = Some(Arc::clone(&scripts));
    }
    hydrated.npc_scripts = Some((residency_version, Arc::clone(&scripts)));
    Some(scripts)
}

/// Resolve `CastBindings<'static>` and `AttackBinding<'static>` for one actor rig from
/// cooked NPC KV scripts in the pack. Returns `None` only while required scripts are pending.
pub fn rig_bindings(
    hydrated: &mut Hydrated,
    pack: &Pack,
    assets: &Assets,
    desc: Option<&Descriptor>,
    residency_version: u64,
    template: UnitTemplateId,
    graph: &Arc<SequenceGraph>,
) -> Option<(CastBindings<'static>, Option<AttackBinding<'static>>)> {
    let scripts = load_npc_scripts(hydrated, pack, assets, desc, residency_version)?;
    let slots = GestureSlots::new(0, 1, 2).expect("three distinct gesture overlay slots");
    let mut cast_bindings = CastBindings::new_shared(Arc::clone(graph), slots);

    let key = template.key();
    let saw_pending = Cell::new(false);
    let adhoc_hero_kv = key.and_then(|name| {
        if scripts.heroes.contains_key(name) {
            return None;
        }
        let path = format!("scripts/npc/heroes/{name}.txt");
        read_kv_file_checked(pack, assets, &path, &saw_pending)
    });
    if saw_pending.get() {
        return None;
    }

    let unit_kv: Option<&heatel::keyvalues::Kv> = key.and_then(|name| {
        scripts
            .heroes
            .get(name)
            .and_then(|doc| doc.get("DOTAHeroes")?.get(name))
            .or_else(|| {
                adhoc_hero_kv
                    .as_ref()
                    .and_then(|doc| doc.get("DOTAHeroes")?.get(name))
            })
            .or_else(|| {
                scripts
                    .base_hero
                    .as_ref()
                    .and_then(|doc| doc.get("DOTAHeroes")?.get(name))
            })
            .or_else(|| {
                scripts
                    .units
                    .iter()
                    .find_map(|doc| doc.get("DOTAUnits")?.get(name))
            })
    });
    let base_kv: Option<&heatel::keyvalues::Kv> = unit_kv
        .and_then(|u| u.get("BaseClass").and_then(heatel::keyvalues::Kv::as_str))
        .and_then(|base_name| {
            scripts
                .base_hero
                .as_ref()
                .and_then(|doc| doc.get("DOTAHeroes")?.get(base_name))
                .or_else(|| {
                    scripts
                        .units
                        .iter()
                        .find_map(|doc| doc.get("DOTAUnits")?.get(base_name))
                })
        })
        .or_else(|| {
            scripts.base_hero.as_ref().and_then(|doc| {
                doc.get("DOTAHeroes")?
                    .block()?
                    .iter()
                    .find(|(k, _)| k.ends_with("_hero_base"))
                    .map(|(_, v)| v)
            })
        });

    if let Some(global) = scripts
        .abilities
        .as_ref()
        .and_then(|doc| doc.get("DOTAAbilities"))
    {
        let fallback_unit = global;
        let owner_kv = unit_kv.unwrap_or(fallback_unit);
        let mut try_bind = |ab_id: AbilityId, ab_key: &str| {
            let key = gemdota2_engine::api::ability_key(ab_id);
            if cast_bindings.get(key).is_none() {
                cast_bindings.bind(key, global, owner_kv, ab_key).ok();
            }
        };
        if let Some(hero_id) = key.and_then(dotaoss_core::hero_by_key)
            && let Some(def) = dotaoss_core::hero_def(hero_id)
        {
            for &ab_id in def.abilities.iter().chain(&def.innate) {
                if let Some(ab_def) = dotaoss_core::ability_def(ab_id) {
                    try_bind(ab_id, ab_def.key);
                }
            }
        }
        if let Some(unit) = unit_kv {
            let find_ability = |name: &str| {
                dotaoss_core::ABILITIES
                    .iter()
                    .find(|def| !def.key.is_empty() && def.key.eq_ignore_ascii_case(name))
                    .map(|def| def.id)
            };
            for slot_idx in 1..=24 {
                let field = format!("Ability{slot_idx}");
                if let Some(ab_name) = unit
                    .get(&field)
                    .and_then(heatel::keyvalues::Kv::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    && let Some(ab_id) = find_ability(ab_name)
                {
                    try_bind(ab_id, ab_name);
                }
            }
            for (ab_name, _) in unit.children_of("AbilityDefinitions") {
                if let Some(ab_id) = find_ability(ab_name) {
                    try_bind(ab_id, ab_name);
                }
            }
        }
    }

    let attack_binding = graph.activity("ACT_DOTA_ATTACK").and_then(|attack_act| {
        unit_kv
            .and_then(|unit| {
                AttackBinding::read_shared(Arc::clone(graph), unit, base_kv, attack_act).ok()
            })
            .or_else(|| AttackBinding::default_shared(Arc::clone(graph), attack_act).ok())
    });

    Some((cast_bindings, attack_binding))
}

/// Build or fetch a cached `PickMesh` for `(template, appearance.base.model, scale_q16)`.
pub fn pick_mesh(
    hydrated: &Hydrated,
    pack: &Pack,
    template: UnitTemplateId,
    appearance: &gemdota2_assets::Appearance,
    model: &Model,
    graph: &SequenceGraph,
    lod: Lod,
) -> Option<PickMesh> {
    let scale_q16 = appearance.scale.q16();
    let cache_key = (template, appearance.base.model, scale_q16);
    if let Some(cache) = hydrated.cache_for(pack)
        && let Ok(state) = cache.state.lock()
        && let Some(cached) = state.pick_meshes.get(&cache_key)
    {
        return cached.clone();
    }
    let built = PickMesh::from_model(
        template,
        scale_q16,
        model,
        graph,
        lod,
        model.default_mask,
        "default",
    )
    .or_else(|_| {
        PickMesh::from_model(
            template,
            scale_q16,
            model,
            graph,
            lod,
            model.default_mask,
            "select_low",
        )
    })
    .ok();
    if let Some(cache) = hydrated.cache_for(pack)
        && let Ok(mut state) = cache.state.lock()
    {
        state.pick_meshes.insert(cache_key, built.clone());
    }
    built
}

/// Extract sprite texture path and draw blend mode from a particle renderer node.
pub fn sprite_renderer_info(renderer: &gemdota2_particles::Renderer) -> Option<(&str, Blend)> {
    let heatel::particle::Renderer::Sprites(sprite) = &renderer.class else {
        return None;
    };
    let path = sprite.look.texture.as_deref()?;
    let blend = match sprite.look.blend {
        heatel::particle::Blend::Add | heatel::particle::Blend::BlendAdd => Blend::Additive,
        _ => Blend::Alpha,
    };
    Some((path, blend))
}

#[must_use]
pub fn ready_world_link(
    pack: &Pack,
    assets: &Assets,
    descriptor: Option<&Descriptor>,
) -> Option<Link<World>> {
    if let Some(link) = descriptor.and_then(|d| d.map_world)
        && let Some(key) = pack.key(link)
        && matches!(assets.get(key), AssetState::Ready(_))
    {
        return Some(link);
    }
    None
}

#[must_use]
pub fn ready_world<'a>(
    pack: &'a Pack,
    assets: &'a Assets,
    descriptor: Option<&Descriptor>,
) -> Option<&'a World> {
    let key = descriptor
        .and_then(|d| d.map_world)
        .and_then(|link| pack.key(link))
        .or_else(|| pack.keys::<World>().next())?;
    match assets.get(key) {
        AssetState::Ready(world) => Some(world),
        _ => None,
    }
}

#[must_use]
pub fn ready_water_flow(
    pack: &Pack,
    assets: &Assets,
    descriptor: Option<&Descriptor>,
) -> Option<Link<Texture>> {
    let link = descriptor?.water_flow?;
    let key = pack.key(link)?;
    matches!(assets.get(key), AssetState::Ready(_)).then_some(link)
}

#[must_use]
pub fn ready_lighting<'a>(
    pack: &'a Pack,
    assets: &'a Assets,
    descriptor: Option<&Descriptor>,
) -> Option<&'a WorldLighting> {
    ready_world(pack, assets, descriptor)?.lighting.as_ref()
}

#[must_use]
pub fn ready_map_frame(
    pack: &Pack,
    assets: &Assets,
    descriptor: Option<&Descriptor>,
) -> Option<MapFrame> {
    descriptor
        .and_then(|d| d.map_frame)
        .or_else(|| ready_world(pack, assets, descriptor)?.map_frame)
}

#[must_use]
pub fn ready_heightfield<'a>(
    pack: &'a Pack,
    assets: &'a Assets,
    descriptor: Option<&Descriptor>,
) -> Option<&'a HeightField> {
    ready_world(pack, assets, descriptor)?.heightfield.as_ref()
}

/// Normalize a Panorama image URI (`s2r://`, `file://`, `{images}/...png`) to its cooked `.vtex_c` path.
#[must_use]
pub fn panorama_image_path(path: &str) -> String {
    let path = path
        .strip_prefix("s2r://")
        .or_else(|| path.strip_prefix("file://"))
        .unwrap_or(path);
    let path =
        path.replacen("{images}/", "panorama/images/", 1)
            .replacen("{resources}/", "panorama/", 1);
    let stem = path.trim_end_matches("_c");
    match stem.rsplit_once('.') {
        Some((base, ext @ ("png" | "psd" | "tga" | "jpg"))) => format!("{base}_{ext}.vtex_c"),
        _ => format!("{stem}_c"),
    }
}

fn read_panorama_entry_checked(
    pack: &Pack,
    assets: &Assets,
    path: &str,
    saw_pending: &Cell<bool>,
) -> Option<Vec<u8>> {
    let mut pending = false;
    for link in [
        Link::<SourcePanorama>::panorama_file(path).ok(),
        Link::<SourcePanorama>::panorama(path).ok(),
    ]
    .into_iter()
    .flatten()
    {
        let Some(key) = pack.key(link) else {
            continue;
        };
        match assets.get(key) {
            AssetState::Ready(src) => return Some(src.bytes.clone()),
            AssetState::Pending => pending = true,
            AssetState::Missing(_) => {}
        }
    }
    if pending {
        saw_pending.set(true);
    }
    None
}

fn read_sound_entry_checked(
    pack: &Pack,
    assets: &Assets,
    path: &str,
    saw_pending: &Cell<bool>,
) -> Result<Vec<u8>, String> {
    let mut pending = false;
    for link in [
        Link::<SourceSound>::sound_file(path).ok(),
        Link::<SourceSound>::sound(path).ok(),
    ]
    .into_iter()
    .flatten()
    {
        let Some(key) = pack.key(link) else {
            continue;
        };
        match assets.get(key) {
            AssetState::Ready(src) => return Ok(src.bytes.clone()),
            AssetState::Pending => pending = true,
            AssetState::Missing(_) => {}
        }
    }
    if pending {
        saw_pending.set(true);
        return Err(format!("pending pack sound resource {path}"));
    }
    Err(format!("missing pack sound resource {path}"))
}

fn stock_texture_is_pending(pack: &Pack, assets: &Assets, raw: &str) -> bool {
    let norm = panorama_image_path(raw);
    Link::<Texture>::interface_texture(&norm)
        .ok()
        .and_then(|link| pack.key(link))
        .is_some_and(|key| matches!(assets.get(key), AssetState::Pending))
}

/// Parse shared immutable Panorama metadata (`LayoutIndex`, `Fonts`, `Locale`) once per pack.
/// Returns `None` while any required entry is still `Pending`.
pub fn build_panorama_shared(
    pack: &Pack,
    assets: &Assets,
    desc: &Descriptor,
) -> Option<Result<Arc<PanoramaShared>, HydrationErrors>> {
    if desc.hud_layouts.is_empty() || desc.fonts.is_empty() {
        return Some(Err(HydrationErrors::default()));
    }
    let mut local_errors = HydrationErrors::default();
    let mut index = LayoutIndex::default();
    let mut observed = 0usize;
    let use_manifest = !desc.hud_layout_manifest.is_empty();
    if use_manifest {
        for entry in &desc.hud_layout_manifest {
            match index.register(&entry.name, &entry.path) {
                Ok(()) => observed += 1,
                Err(_) => {
                    local_errors.hud_layout = local_errors.hud_layout.saturating_add(1);
                }
            }
        }
    }
    for path in &desc.hud_layouts {
        let Ok(link) = Link::<SourcePanorama>::panorama(path) else {
            local_errors.hud_layout = local_errors.hud_layout.saturating_add(1);
            continue;
        };
        let Some(key) = pack.key(link) else {
            local_errors.hud_layout = local_errors.hud_layout.saturating_add(1);
            continue;
        };
        match assets.get(key) {
            AssetState::Pending => return None,
            AssetState::Missing(_) => {
                local_errors.hud_layout = local_errors.hud_layout.saturating_add(1);
                continue;
            }
            AssetState::Ready(src) => {
                if !use_manifest {
                    match heatel::panorama::read_layout(&src.bytes) {
                        Ok(layout) => match index.observe(path, &layout) {
                            Ok(()) => observed += 1,
                            Err(_) => {
                                local_errors.hud_layout = local_errors.hud_layout.saturating_add(1);
                            }
                        },
                        Err(_) => {
                            local_errors.hud_layout = local_errors.hud_layout.saturating_add(1);
                        }
                    }
                }
            }
        }
    }
    if observed == 0 {
        return Some(Err(local_errors));
    }

    let mut fonts = Fonts::default();
    let mut loaded_fonts = 0usize;
    for path in &desc.fonts {
        let Ok(link) = Link::<SourcePanorama>::panorama_file(path) else {
            local_errors.font = local_errors.font.saturating_add(1);
            continue;
        };
        let Some(key) = pack.key(link) else {
            continue;
        };
        match assets.get(key) {
            AssetState::Pending => return None,
            AssetState::Missing(_) => continue,
            AssetState::Ready(src) => match fonts.add_opentype(src.bytes.clone().into()) {
                Ok(_) => loaded_fonts += 1,
                Err(_) => {
                    local_errors.font = local_errors.font.saturating_add(1);
                }
            },
        }
    }
    if loaded_fonts == 0 {
        return Some(Err(local_errors));
    }

    let saw_pending = Cell::new(false);
    let mut locale = Locale::new("en");
    let mut loc_ready = Vec::new();
    for path in &desc.locales {
        if let Ok(link) = Link::<SourcePanorama>::panorama_file(path)
            && let Some(key) = pack.key(link)
        {
            match assets.get(key) {
                AssetState::Pending => return None,
                AssetState::Missing(_) => continue,
                AssetState::Ready(_) => loc_ready.push(path.clone()),
            }
        }
    }
    if !loc_ready.is_empty()
        && locale
            .load_tables("english", loc_ready, |p| {
                read_panorama_entry_checked(pack, assets, p, &saw_pending)
            })
            .is_err()
    {
        if saw_pending.get() {
            return None;
        }
        local_errors.locale = local_errors.locale.saturating_add(1);
    }
    if saw_pending.get() {
        return None;
    }

    Some(Ok(Arc::new(PanoramaShared {
        index: Arc::new(index),
        fonts: Arc::new(fonts),
        locale: Arc::new(locale),
        errors: local_errors,
        image_dimensions: Mutex::new(BTreeMap::new()),
    })))
}

/// Resolve `PanoramaShared` from the per-client cache or shared `HydrationCache`, building
/// it once when ready.
pub fn resolve_panorama_shared(
    hydrated: &mut Hydrated,
    pack: &Pack,
    assets: &Assets,
    desc: &Descriptor,
) -> Option<Result<Arc<PanoramaShared>, HydrationErrors>> {
    if let Some(shared) = &hydrated.panorama_shared {
        return Some(Ok(Arc::clone(shared)));
    }
    let cached_hit = if assets.census().pending == 0 {
        hydrated
            .cache_for(pack)
            .and_then(|cache| cache.state.lock().ok()?.panorama.clone())
    } else {
        None
    };
    if let Some(cached) = cached_hit {
        if let Ok(shared) = &cached {
            hydrated.panorama_shared = Some(Arc::clone(shared));
        }
        return Some(cached);
    }
    let result = build_panorama_shared(pack, assets, desc)?;
    if let Ok(shared) = &result {
        hydrated.panorama_shared = Some(Arc::clone(shared));
    }
    if assets.census().pending == 0
        && let Some(cache) = hydrated.cache_for(pack)
        && let Ok(mut state) = cache.state.lock()
    {
        state.panorama = Some(result.clone());
    }
    Some(result)
}

/// Mounted Panorama HUD plus its resolved texture link tables.
pub struct BuiltHud {
    pub hud: MatchHud,
    pub texture_links: Vec<Link<Texture>>,
    pub image_links: BTreeMap<String, Link<Texture>>,
}

/// Mount the stock Panorama HUD from cooked pack entries (layouts, stylesheets,
/// OpenType fonts, localization tables, cooked `ShopCatalog`, and `HudArt`).
pub fn build_hud_from_pack(
    pack: &Pack,
    assets: &Assets,
    desc: &Descriptor,
    viewport: [u32; 2],
    at: Instant,
    errors: &mut HydrationErrors,
) -> Option<BuiltHud> {
    let shared = match build_panorama_shared(pack, assets, desc)? {
        Ok(shared) => shared,
        Err(local_errors) => {
            errors.merge(local_errors);
            return None;
        }
    };
    build_hud_with_shared(pack, assets, desc, &shared, viewport, at, errors)
}

/// Mount the stock Panorama HUD reusing pre-parsed `PanoramaShared` metadata.
pub fn build_hud_with_shared(
    pack: &Pack,
    assets: &Assets,
    desc: &Descriptor,
    shared: &PanoramaShared,
    viewport: [u32; 2],
    at: Instant,
    errors: &mut HydrationErrors,
) -> Option<BuiltHud> {
    let mut local_errors = shared.errors;
    let saw_pending = Cell::new(false);

    // If the descriptor omits map_frame, wait for the World shard before capturing minimap_bounds.
    if desc.map_frame.is_none()
        && let Some(world_key) = desc
            .map_world
            .and_then(|link| pack.key(link))
            .or_else(|| pack.keys::<World>().next())
        && matches!(assets.get(world_key), AssetState::Pending)
    {
        return None;
    }

    let mut texture_links: Vec<Link<Texture>> = Vec::new();
    let mut seen_links: BTreeMap<Link<Texture>, (TextureId, [u16; 2])> = BTreeMap::new();
    let mut register_texture = |link: Link<Texture>| -> Result<Option<UiImage>, ()> {
        if let Some(&(id, display)) = seen_links.get(&link) {
            return Ok(UiImage::loaded(id, display));
        }
        let Some(key) = pack.key(link) else {
            return Ok(None);
        };
        let tex = match assets.get(key) {
            AssetState::Ready(tex) => tex,
            AssetState::Pending => return Err(()),
            AssetState::Missing(_) => return Ok(None),
        };
        let display = tex
            .display()
            .map(|v| u16::try_from(v.min(u32::from(u16::MAX))).unwrap_or(1));
        texture_links.push(link);
        let Some(id) = TextureId::new(texture_links.len() as u32) else {
            return Ok(None);
        };
        seen_links.insert(link, (id, display));
        Ok(UiImage::loaded(id, display))
    };

    let mut hero_portraits: BTreeMap<HeroId, UiImage> = BTreeMap::new();
    let mut hud_portraits: BTreeMap<HeroId, UiImage> = BTreeMap::new();
    let mut minimap_icons: BTreeMap<HeroId, UiImage> = BTreeMap::new();
    for entry in &desc.hud_art.heroes {
        let id = HeroId(entry.hero_id);
        if let Some(link) = entry.portrait
            && let Some(img) = register_texture(link).ok()?
        {
            hero_portraits.insert(id, img);
        }
        if let Some(link) = entry.selection_portrait
            && let Some(img) = register_texture(link).ok()?
        {
            hud_portraits.insert(id, img);
        }
        if let Some(link) = entry.minimap_icon
            && let Some(img) = register_texture(link).ok()?
        {
            minimap_icons.insert(id, img);
        }
    }

    let mut ability_icons: BTreeMap<AbilityId, UiImage> = BTreeMap::new();
    for entry in &desc.hud_art.abilities {
        if let Some(img) = register_texture(entry.texture).ok()? {
            ability_icons.insert(AbilityId(entry.id), img);
        }
    }

    let mut item_icons: BTreeMap<ItemId, UiImage> = BTreeMap::new();
    for entry in &desc.hud_art.items {
        if let Some(img) = register_texture(entry.texture).ok()? {
            item_icons.insert(ItemId(entry.id), img);
        }
    }

    let minimap = match desc.hud_art.minimap {
        Some(link) => register_texture(link).ok()?,
        None => None,
    };
    let ma = desc.hud_art.minimap_art;
    let mut reg_opt = |opt: Option<Link<Texture>>| -> Option<Option<UiImage>> {
        match opt {
            Some(link) => register_texture(link).ok(),
            None => Some(None),
        }
    };
    let minimap_sprites = MinimapSprites {
        tower: reg_opt(ma.tower)?,
        barracks: reg_opt(ma.barracks)?,
        ancient: reg_opt(ma.ancient)?,
        building: reg_opt(ma.building)?,
        ward_obs: reg_opt(ma.ward_obs)?,
        ward_sentry: reg_opt(ma.ward_sentry)?,
        courier: reg_opt(ma.courier)?,
        rune: reg_opt(ma.rune)?,
        ping: reg_opt(ma.ping)?,
    };

    let vp = Viewport::new(viewport[0].max(1) as i32, viewport[1].max(1) as i32)?;
    let ui_time = UiTime::from_micros(at.nanos() / 1000);
    let make_stock = || {
        Stock::new(
            DocumentId::new(1).expect("nonzero doc id"),
            vp,
            ui_time,
            &shared.index,
            Arc::clone(&shared.fonts),
            Arc::clone(&shared.locale),
            |p| read_panorama_entry_checked(pack, assets, p, &saw_pending),
        )
    };
    let mut match_hud = if !desc.shop_catalog.categories.is_empty() {
        match MatchHud::with_shop(make_stock(), 6, 8, &desc.shop_catalog, |id| {
            item_icons.get(&id).cloned()
        }) {
            Ok(hud) => hud,
            Err(_) => {
                if saw_pending.get() {
                    return None;
                }
                local_errors.shop = local_errors.shop.saturating_add(1);
                errors.merge(local_errors);
                return None;
            }
        }
    } else {
        match Hud::with_history(make_stock(), 6, &[], 8) {
            Ok(hud) => MatchHud::new(hud),
            Err(_) => {
                if saw_pending.get() {
                    return None;
                }
                local_errors.hud_layout = local_errors.hud_layout.saturating_add(1);
                errors.merge(local_errors);
                return None;
            }
        }
    };
    if saw_pending.get() {
        return None;
    }

    let map_bounds = ready_map_frame(pack, assets, Some(desc)).map(|f| f.minimap_bounds);
    match_hud.set_art(hero_portraits, ability_icons, minimap);
    match_hud.set_extra_art(hud_portraits, minimap_icons, item_icons, map_bounds);
    match_hud.set_minimap_sprites(minimap_sprites);
    match_hud.set_ability_specials(desc.ability_specials.clone());

    let stock_paths = match_hud.stock_image_paths();
    if stock_paths
        .iter()
        .any(|raw| stock_texture_is_pending(pack, assets, raw))
    {
        return None;
    }
    if register_ui_stock_image_sizes(pack, assets, match_hud.ui_mut(), Some(shared)) {
        match_hud.ui_mut().flush();
    }
    let initial_list = match_hud.ui().draw_list();
    if draw_list_has_pending_stock_images(pack, assets, &initial_list) {
        return None;
    }

    let mut image_links = BTreeMap::new();
    for raw in &stock_paths {
        register_stock_image_link(pack, assets, raw, &mut image_links, match_hud.ui_mut());
    }
    collect_stock_image_links(
        pack,
        assets,
        &initial_list,
        &mut image_links,
        Some(match_hud.ui_mut()),
        Some(shared),
    );

    errors.merge(local_errors);
    Some(BuiltHud {
        hud: match_hud,
        texture_links,
        image_links,
    })
}

/// Mounted Panorama `Dashboard` plus its resolved hero portraits and stock image links.
pub struct BuiltDashboard {
    pub dashboard: Dashboard,
    pub locale: Arc<Locale>,
    pub texture_links: Vec<Link<Texture>>,
    pub image_links: BTreeMap<String, Link<Texture>>,
}

/// Mounted Panorama `Settings` plus its resolved stock image links.
pub struct BuiltSettings {
    pub settings: Settings,
    pub locale: Arc<Locale>,
    pub image_links: BTreeMap<String, Link<Texture>>,
}

/// Mounted Panorama `SelectionScreen` plus its resolved portrait and stock image links.
pub struct BuiltSelection {
    pub selection: SelectionScreen,
    pub locale: Arc<Locale>,
    pub texture_links: Vec<Link<Texture>>,
    pub image_links: BTreeMap<String, Link<Texture>>,
}

/// Mounted Panorama menu screens (`Dashboard`, `Settings`, `SelectionScreen`) plus resolved texture links.
pub struct BuiltMenu {
    pub dashboard: Option<Dashboard>,
    pub settings: Option<Settings>,
    pub selection: Option<SelectionScreen>,
    pub locale: Arc<Locale>,
    pub texture_links: Vec<Link<Texture>>,
    pub image_links: BTreeMap<String, Link<Texture>>,
}

/// Parameters for mounting Panorama menu screens from a pack.
pub struct MenuBuildOptions {
    pub viewport: [u32; 2],
    pub at: Instant,
    pub can_quit: bool,
}

/// Mount custom original-`gemdota` `Dashboard` reusing pre-parsed `PanoramaShared`.
/// Returns `None` while any required shard is still `Pending`, `Some(None)` if absent from pack
/// or if mounting fails (incrementing `errors.menu_layout` on mount failure).
pub fn build_dashboard_with_shared(
    pack: &Pack,
    assets: &Assets,
    desc: &Descriptor,
    shared: &PanoramaShared,
    options: MenuBuildOptions,
    errors: &mut HydrationErrors,
) -> Option<Option<BuiltDashboard>> {
    let vp = Viewport::new(
        options.viewport[0].max(1) as i32,
        options.viewport[1].max(1) as i32,
    )?;
    let ui_time = UiTime::from_micros(options.at.nanos() / 1000);
    if shared.index.path("DOTADashboard").is_err() {
        return Some(None);
    }
    let mut texture_links: Vec<Link<Texture>> = Vec::new();
    let mut seen_links: BTreeMap<Link<Texture>, (TextureId, [u16; 2])> = BTreeMap::new();
    let mut register_texture = |link: Link<Texture>| -> Result<Option<UiImage>, ()> {
        if let Some(&(id, display)) = seen_links.get(&link) {
            return Ok(UiImage::loaded(id, display));
        }
        let Some(key) = pack.key(link) else {
            return Ok(None);
        };
        let tex = match assets.get(key) {
            AssetState::Ready(tex) => tex,
            AssetState::Pending => return Err(()),
            AssetState::Missing(_) => return Ok(None),
        };
        let display = tex
            .display()
            .map(|v| u16::try_from(v.min(u32::from(u16::MAX))).unwrap_or(1));
        texture_links.push(link);
        let Some(id) = TextureId::new(texture_links.len() as u32) else {
            return Ok(None);
        };
        seen_links.insert(link, (id, display));
        Ok(UiImage::loaded(id, display))
    };
    let mut hero_portraits: BTreeMap<HeroId, UiImage> = BTreeMap::new();
    for entry in &desc.hud_art.heroes {
        let id = HeroId(entry.hero_id);
        let link = entry.selection_portrait.or(entry.portrait);
        if let Some(link) = link
            && let Some(img) = register_texture(link).ok()?
        {
            hero_portraits.insert(id, img);
        }
    }
    let mut heroes = Vec::with_capacity(dotaoss_core::HEROES.len());
    for def in &dotaoss_core::HEROES {
        let Ok(name) = shared.locale.token(def.key) else {
            continue;
        };
        let attribute = match def.unit.primary {
            Some(dotaoss_proto::Attribute::Agility) => gemdota2_ui::menu::Attribute::Agility,
            Some(dotaoss_proto::Attribute::Intelligence) => {
                gemdota2_ui::menu::Attribute::Intelligence
            }
            Some(dotaoss_proto::Attribute::Strength) => gemdota2_ui::menu::Attribute::Strength,
            None => gemdota2_ui::menu::Attribute::Universal,
        };
        let Some(key_id) = gemdota2_ui::hud::HeroId::new(u32::from(def.id.0) + 1) else {
            continue;
        };
        heroes.push(gemdota2_ui::menu::Hero {
            id: key_id,
            attribute,
            name,
            portrait: hero_portraits.get(&def.id).cloned(),
            stats: None,
        });
    }

    let saw_pending = Cell::new(false);
    let stock = Stock::new(
        DocumentId::new(2).expect("nonzero doc id"),
        vp,
        ui_time,
        &shared.index,
        Arc::clone(&shared.fonts),
        Arc::clone(&shared.locale),
        |p| read_panorama_entry_checked(pack, assets, p, &saw_pending),
    );
    let mut dashboard = match Dashboard::mount_with_heroes(stock, 16, &heroes) {
        Ok(mut dash) => {
            if dash.set_can_quit(options.can_quit).is_ok() {
                dash.ui.flush();
            }
            dash
        }
        Err(_) => {
            if saw_pending.get() {
                return None;
            }
            errors.menu_layout = errors.menu_layout.saturating_add(1);
            return Some(None);
        }
    };
    if saw_pending.get() {
        return None;
    }
    let list = dashboard.ui.draw_list();
    if draw_list_has_pending_stock_images(pack, assets, &list) {
        return None;
    }
    let sizes_changed =
        register_ui_stock_image_sizes(pack, assets, &mut dashboard.ui, Some(shared));
    let list = if sizes_changed {
        dashboard.ui.draw_list()
    } else {
        list
    };
    let mut image_links = BTreeMap::new();
    collect_stock_image_links(
        pack,
        assets,
        &list,
        &mut image_links,
        Some(&mut dashboard.ui),
        Some(shared),
    );
    Some(Some(BuiltDashboard {
        dashboard,
        locale: Arc::clone(&shared.locale),
        texture_links,
        image_links,
    }))
}

/// Mount stock `Settings` reusing pre-parsed `PanoramaShared`.
/// Returns `None` while any required shard is still `Pending`, `Some(None)` if absent from pack
/// or if mounting fails (incrementing `errors.menu_layout` on mount failure).
pub fn build_settings_with_shared(
    pack: &Pack,
    assets: &Assets,
    shared: &PanoramaShared,
    viewport: [u32; 2],
    at: Instant,
    accept_setting: impl Fn(&str) -> bool,
    errors: &mut HydrationErrors,
) -> Option<Option<BuiltSettings>> {
    let vp = Viewport::new(viewport[0].max(1) as i32, viewport[1].max(1) as i32)?;
    let ui_time = UiTime::from_micros(at.nanos() / 1000);
    if shared.index.path("PopupSettingsReborn").is_err() {
        return Some(None);
    }
    let saw_pending = Cell::new(false);
    let stock = Stock::new(
        DocumentId::new(3).expect("nonzero doc id"),
        vp,
        ui_time,
        &shared.index,
        Arc::clone(&shared.fonts),
        Arc::clone(&shared.locale),
        |p| read_panorama_entry_checked(pack, assets, p, &saw_pending),
    );
    let mut settings = match Settings::mount(stock, accept_setting) {
        Ok(s) => s,
        Err(_) => {
            if saw_pending.get() {
                return None;
            }
            errors.menu_layout = errors.menu_layout.saturating_add(1);
            return Some(None);
        }
    };
    if saw_pending.get() {
        return None;
    }
    let list = settings.ui.draw_list();
    if draw_list_has_pending_stock_images(pack, assets, &list) {
        return None;
    }
    let sizes_changed = register_ui_stock_image_sizes(pack, assets, &mut settings.ui, Some(shared));
    let list = if sizes_changed {
        settings.ui.draw_list()
    } else {
        list
    };
    let mut image_links = BTreeMap::new();
    collect_stock_image_links(
        pack,
        assets,
        &list,
        &mut image_links,
        Some(&mut settings.ui),
        Some(shared),
    );
    Some(Some(BuiltSettings {
        settings,
        locale: Arc::clone(&shared.locale),
        image_links,
    }))
}

/// Mount stock `SelectionScreen` reusing pre-parsed `PanoramaShared`.
/// Returns `None` while any required shard is still `Pending`, `Some(None)` if absent from pack
/// or if mounting fails (incrementing `errors.menu_layout` on mount failure).
pub fn build_selection_with_shared(
    pack: &Pack,
    assets: &Assets,
    desc: &Descriptor,
    shared: &PanoramaShared,
    viewport: [u32; 2],
    at: Instant,
    errors: &mut HydrationErrors,
) -> Option<Option<BuiltSelection>> {
    if shared.index.path("DOTAHudPreGame").is_err() || shared.index.path("DOTAHeroGridNew").is_err()
    {
        return Some(None);
    }
    let vp = Viewport::new(viewport[0].max(1) as i32, viewport[1].max(1) as i32)?;
    let ui_time = UiTime::from_micros(at.nanos() / 1000);
    let mut texture_links: Vec<Link<Texture>> = Vec::new();
    let mut seen_links: BTreeMap<Link<Texture>, (TextureId, [u16; 2])> = BTreeMap::new();
    let mut register_texture = |link: Link<Texture>| -> Result<Option<UiImage>, ()> {
        if let Some(&(id, display)) = seen_links.get(&link) {
            return Ok(UiImage::loaded(id, display));
        }
        let Some(key) = pack.key(link) else {
            return Ok(None);
        };
        let tex = match assets.get(key) {
            AssetState::Ready(tex) => tex,
            AssetState::Pending => return Err(()),
            AssetState::Missing(_) => return Ok(None),
        };
        let display = tex
            .display()
            .map(|v| u16::try_from(v.min(u32::from(u16::MAX))).unwrap_or(1));
        texture_links.push(link);
        let Some(id) = TextureId::new(texture_links.len() as u32) else {
            return Ok(None);
        };
        seen_links.insert(link, (id, display));
        Ok(UiImage::loaded(id, display))
    };

    let mut selection_portraits: BTreeMap<HeroId, UiImage> = BTreeMap::new();
    let mut hero_minimap_icons: BTreeMap<HeroId, UiImage> = BTreeMap::new();
    for entry in &desc.hud_art.heroes {
        let id = HeroId(entry.hero_id);
        let link = entry.selection_portrait.or(entry.portrait);
        if let Some(link) = link
            && let Some(img) = register_texture(link).ok()?
        {
            selection_portraits.insert(id, img);
        }
        if let Some(link) = entry.minimap_icon
            && let Some(img) = register_texture(link).ok()?
        {
            hero_minimap_icons.insert(id, img);
        }
    }
    let mut ability_icons: BTreeMap<AbilityId, UiImage> = BTreeMap::new();
    for entry in &desc.hud_art.abilities {
        if let Some(img) = register_texture(entry.texture).ok()? {
            ability_icons.insert(AbilityId(entry.id), img);
        }
    }

    let saw_pending = Cell::new(false);
    let mut hero_meta: BTreeMap<HeroId, HeroMeta> = BTreeMap::new();
    let mut dota_id_to_hero: BTreeMap<u16, HeroId> = BTreeMap::new();
    let mut raw_similars: Vec<(HeroId, String)> = Vec::new();
    for def in &dotaoss_core::HEROES {
        let mut meta = HeroMeta {
            description: shared.locale.token(&format!("{}_npedesc1", def.key)).ok(),
            abilities: def
                .abilities
                .iter()
                .filter_map(|ab| ability_icons.get(ab).cloned())
                .take(6)
                .collect(),
            ..HeroMeta::default()
        };
        let script_path = format!("scripts/npc/heroes/{}.txt", def.key);
        if let Ok(bytes) = read_sound_entry_checked(pack, assets, &script_path, &saw_pending)
            && let Ok(raw) = heatel::keyvalues::text(&bytes)
            && let Ok(tree) = heatel::keyvalues::parse_ordered(raw)
            && let Some(block) = tree.get("DOTAHeroes").and_then(|v| v.get(def.key))
        {
            let mut role_str: Option<&str> = None;
            let mut levels_str: Option<&str> = None;
            for (k, v) in block.children() {
                let Some(val) = v.as_str() else {
                    continue;
                };
                if k.eq_ignore_ascii_case("HeroID") {
                    if let Ok(dota_id) = val.trim().parse::<u16>() {
                        dota_id_to_hero.insert(dota_id, def.id);
                    }
                } else if k.eq_ignore_ascii_case("Complexity") {
                    meta.complexity = val.trim().parse::<u8>().unwrap_or(0);
                } else if k.eq_ignore_ascii_case("Role") {
                    role_str = Some(val);
                } else if k.eq_ignore_ascii_case("Rolelevels") {
                    levels_str = Some(val);
                } else if k.eq_ignore_ascii_case("SimilarHeroes") {
                    raw_similars.push((def.id, val.to_owned()));
                }
            }
            if let Some(names) = role_str {
                let mut level_iter = levels_str.into_iter().flat_map(|s| s.split(','));
                for name in names.split(',') {
                    let level = level_iter
                        .next()
                        .and_then(|s| s.trim().parse::<u8>().ok())
                        .unwrap_or(1);
                    if let Some(role) = HeroRole::from_kv_name(name) {
                        meta.roles[role as usize] = level;
                    }
                }
            }
        }
        hero_meta.insert(def.id, meta);
    }
    for (hero_id, raw) in raw_similars {
        if let Some(meta) = hero_meta.get_mut(&hero_id) {
            let mut iter = raw.split(',');
            for slot in &mut meta.similar {
                *slot = iter
                    .next()
                    .and_then(|s| s.trim().parse::<u16>().ok())
                    .and_then(|dota_id| dota_id_to_hero.get(&dota_id).copied())
                    .and_then(|hid| hero_minimap_icons.get(&hid).cloned());
            }
        }
    }
    if saw_pending.get() {
        return None;
    }

    let stock = Stock::new(
        DocumentId::new(4).expect("nonzero doc id"),
        vp,
        ui_time,
        &shared.index,
        Arc::clone(&shared.fonts),
        Arc::clone(&shared.locale),
        |p| read_panorama_entry_checked(pack, assets, p, &saw_pending),
    );
    let roster: Vec<HeroId> = dotaoss_core::HEROES.iter().map(|h| h.id).collect();
    let mut selection = match SelectionScreen::mount_with_meta(
        stock,
        &shared.locale,
        &roster,
        |id| selection_portraits.get(&id).cloned(),
        |id| hero_meta.remove(&id).unwrap_or_default(),
    ) {
        Ok(sel) => sel,
        Err(_) => {
            if saw_pending.get() {
                return None;
            }
            errors.menu_layout = errors.menu_layout.saturating_add(1);
            return Some(None);
        }
    };
    if saw_pending.get() {
        return None;
    }
    let list = selection.ui().draw_list();
    if draw_list_has_pending_stock_images(pack, assets, &list) {
        return None;
    }
    let sizes_changed =
        register_ui_stock_image_sizes(pack, assets, selection.ui_mut(), Some(shared));
    let list = if sizes_changed {
        selection.ui().draw_list()
    } else {
        list
    };
    let mut image_links = BTreeMap::new();
    collect_stock_image_links(
        pack,
        assets,
        &list,
        &mut image_links,
        Some(selection.ui_mut()),
        Some(shared),
    );
    Some(Some(BuiltSelection {
        selection,
        locale: Arc::clone(&shared.locale),
        texture_links,
        image_links,
    }))
}

/// Mount stock Dashboard, Settings, and SelectionScreen from cooked pack entries.
/// Gracefully skips any screen whose optional stock layouts are absent in a minimal pack.
pub fn build_menu_from_pack(
    pack: &Pack,
    assets: &Assets,
    desc: &Descriptor,
    viewport: [u32; 2],
    at: Instant,
    can_quit: bool,
    accept_setting: impl Fn(&str) -> bool,
) -> Option<BuiltMenu> {
    let shared = build_panorama_shared(pack, assets, desc)?.ok()?;
    let mut errors = HydrationErrors::default();
    build_menu_with_shared(
        pack,
        assets,
        desc,
        &shared,
        MenuBuildOptions {
            viewport,
            at,
            can_quit,
        },
        accept_setting,
        &mut errors,
    )
}

/// Mount stock Dashboard, Settings, and SelectionScreen reusing pre-parsed `PanoramaShared`.
pub fn build_menu_with_shared(
    pack: &Pack,
    assets: &Assets,
    desc: &Descriptor,
    shared: &PanoramaShared,
    options: MenuBuildOptions,
    accept_setting: impl Fn(&str) -> bool,
    errors: &mut HydrationErrors,
) -> Option<BuiltMenu> {
    let viewport = options.viewport;
    let at = options.at;
    let dash = build_dashboard_with_shared(pack, assets, desc, shared, options, errors)?;
    let set =
        build_settings_with_shared(pack, assets, shared, viewport, at, accept_setting, errors)?;
    let sel = build_selection_with_shared(pack, assets, desc, shared, viewport, at, errors)?;

    let mut image_links = BTreeMap::new();
    let dashboard = dash.map(|b| {
        image_links.extend(b.image_links);
        b.dashboard
    });
    let settings = set.map(|b| {
        image_links.extend(b.image_links);
        b.settings
    });
    let mut texture_links = Vec::new();
    let selection = sel.map(|b| {
        image_links.extend(b.image_links);
        texture_links = b.texture_links;
        b.selection
    });

    Some(BuiltMenu {
        dashboard,
        settings,
        selection,
        locale: Arc::clone(&shared.locale),
        texture_links,
        image_links,
    })
}

fn texture_display_u16(tex: &Texture) -> [u16; 2] {
    tex.display()
        .map(|v| u16::try_from(v.min(u32::from(u16::MAX))).unwrap_or(1))
}

/// Populate display dimensions for every ready pack texture referenced by `ui`
/// (stylesheets, inline styles, XML `src`, opacity masks, and inline label images).
/// Returns `true` if any stored dimension on `ui` changed.
pub fn register_ui_stock_image_sizes(
    pack: &Pack,
    assets: &Assets,
    ui: &mut Ui,
    shared: Option<&PanoramaShared>,
) -> bool {
    let paths = ui.stock_image_paths();
    if paths.is_empty() {
        return false;
    }
    let cache = (assets.census().pending == 0).then_some(shared).flatten();
    let mut resolved: Vec<(String, [u16; 2])> = Vec::with_capacity(paths.len());
    let mut missed: Vec<(String, String)> = Vec::new();
    if let Some(shared) = cache
        && let Ok(dims) = shared.image_dimensions.lock()
    {
        for raw in paths {
            let norm = panorama_image_path(&raw);
            if let Some(&display) = dims.get(&norm) {
                resolved.push((raw, display));
            } else {
                missed.push((raw, norm));
            }
        }
    } else {
        for raw in paths {
            let norm = panorama_image_path(&raw);
            missed.push((raw, norm));
        }
    }
    let mut newly_cached: Vec<(String, [u16; 2])> = Vec::new();
    for (raw, norm) in missed {
        if let Ok(link) = Link::<Texture>::interface_texture(&norm)
            && let Some(key) = pack.key(link)
            && let AssetState::Ready(tex) = assets.get(key)
        {
            let display = texture_display_u16(tex);
            resolved.push((raw, display));
            newly_cached.push((norm, display));
        }
    }
    if !newly_cached.is_empty()
        && let Some(shared) = cache
        && let Ok(mut dims) = shared.image_dimensions.lock()
    {
        for (norm, display) in newly_cached {
            dims.insert(norm, display);
        }
    }
    ui.register_image_sizes(resolved)
}

pub fn collect_stock_image_links_for_ui(
    pack: &Pack,
    assets: &Assets,
    ui: &mut Ui,
    out: &mut BTreeMap<String, Link<Texture>>,
    shared: Option<&PanoramaShared>,
) -> bool {
    let list = ui.draw_list();
    collect_stock_image_links(pack, assets, &list, out, Some(ui), shared)
}

fn register_stock_image_link(
    pack: &Pack,
    assets: &Assets,
    raw: &str,
    out: &mut BTreeMap<String, Link<Texture>>,
    ui: &mut Ui,
) {
    let norm = panorama_image_path(raw);
    if let Ok(link) = Link::<Texture>::interface_texture(&norm)
        && let Some(key) = pack.key(link)
        && let AssetState::Ready(tex) = assets.get(key)
    {
        let display = texture_display_u16(tex);
        ui.register_image_size(raw, display);
        ui.register_image_size(&norm, display);
        out.entry(norm).or_insert(link);
    }
}

fn draw_list_has_pending_stock_images(pack: &Pack, assets: &Assets, list: &DrawList) -> bool {
    for quad in list
        .quads()
        .iter()
        .chain(list.blur_layers().iter().flat_map(|l| l.quads.iter()))
    {
        if let DrawSource::Image(gemdota2_ui::ImageSource::Stock(raw)) = &quad.source
            && stock_texture_is_pending(pack, assets, raw)
        {
            return true;
        }
        if let Some((mask_path, _, _)) = &quad.opacity_mask
            && stock_texture_is_pending(pack, assets, mask_path)
        {
            return true;
        }
    }
    false
}

pub fn collect_stock_image_links(
    pack: &Pack,
    assets: &Assets,
    list: &DrawList,
    out: &mut BTreeMap<String, Link<Texture>>,
    ui: Option<&mut Ui>,
    shared: Option<&PanoramaShared>,
) -> bool {
    if draw_list_has_pending_stock_images(pack, assets, list) {
        return false;
    }
    let before = out.len();
    let cache = (assets.census().pending == 0).then_some(shared).flatten();
    let mut dims: Vec<(String, [u16; 2])> = Vec::new();
    let mut newly_cached: Vec<(String, [u16; 2])> = Vec::new();
    let mut record = |raw: &str| {
        let norm = panorama_image_path(raw);
        if let Ok(link) = Link::<Texture>::interface_texture(&norm)
            && let Some(key) = pack.key(link)
            && let AssetState::Ready(tex) = assets.get(key)
        {
            let display = texture_display_u16(tex);
            dims.push((raw.to_owned(), display));
            newly_cached.push((norm.clone(), display));
            out.entry(norm).or_insert(link);
        }
    };
    for quad in list
        .quads()
        .iter()
        .chain(list.blur_layers().iter().flat_map(|l| l.quads.iter()))
    {
        if let DrawSource::Image(gemdota2_ui::ImageSource::Stock(raw)) = &quad.source {
            record(raw);
        }
        if let Some((mask_path, _, _)) = &quad.opacity_mask {
            record(mask_path);
        }
    }
    if !newly_cached.is_empty()
        && let Some(shared) = cache
        && let Ok(mut cached) = shared.image_dimensions.lock()
    {
        for (norm, display) in newly_cached {
            cached.entry(norm).or_insert(display);
        }
    }
    let sizes_changed = ui.is_some_and(|u| u.register_image_sizes(dims));
    out.len() != before || sizes_changed
}

/// Register HUD texture links and stock image links into the client-wide append-only
/// `OverlayPageRegistry`, returning resolved `PaintRegion` mappings without renumbering
/// any previously assigned page.
pub fn register_overlay_textures(
    registry: &mut OverlayPageRegistry,
    pack: &Pack,
    assets: &Assets,
    hud_texture_links: &[Link<Texture>],
    hud_image_links: &BTreeMap<String, Link<Texture>>,
) -> (Vec<Option<PaintRegion>>, BTreeMap<String, PaintRegion>) {
    let texture_regions = hud_texture_links
        .iter()
        .map(|&link| registry.register_pack_texture(pack, assets, link))
        .collect();
    let mut regions = BTreeMap::new();
    for (path, &link) in hud_image_links {
        if let Some(region) = registry.register_pack_texture(pack, assets, link) {
            regions.insert(path.clone(), region);
        }
    }
    (texture_regions, regions)
}

pub struct AudioInit {
    pub rate: TickRate,
    pub epoch: AudioEpoch,
    pub perspective: AudioPerspective,
    pub seed: Seed,
    pub game_tick: i64,
}

/// Hydrate `Routing`, `Catalog`, `Media`, and `Soundtrack` strictly from a mounted pack.
/// Returns `None` while any required sound resource in the pack is still `Pending`.
pub fn build_audio_from_pack(
    pack: &Pack,
    assets: &Assets,
    desc: &Descriptor,
    init: AudioInit,
    errors: &mut HydrationErrors,
) -> Option<(Arc<Routing>, Media, Soundtrack)> {
    build_audio_cached(pack, assets, desc, init, None, errors)
}

/// Hydrate `Routing`, `Catalog`, `Media`, and `Soundtrack`, sharing compiled sound
/// catalogs, bindings, and decoded clips through `cache` when available.
pub fn build_audio_cached(
    pack: &Pack,
    assets: &Assets,
    desc: &Descriptor,
    init: AudioInit,
    cache: Option<&HydrationCache>,
    errors: &mut HydrationErrors,
) -> Option<(Arc<Routing>, Media, Soundtrack)> {
    if let Some(cache) = cache
        && cache.graph == pack.graph()
        && assets.census().pending == 0
        && let Ok(state) = cache.state.lock()
        && let Some((compiled, local_errors)) = &state.audio
    {
        errors.merge(*local_errors);
        return compiled.as_ref().and_then(|c| instantiate_audio(c, init));
    }
    let (compiled, local_errors) = compile_audio_from_pack(pack, assets, desc)?;
    if let Some(cache) = cache
        && cache.graph == pack.graph()
        && assets.census().pending == 0
        && let Ok(mut state) = cache.state.lock()
    {
        state.audio = Some((compiled.clone(), local_errors));
    }
    errors.merge(local_errors);
    compiled.and_then(|c| instantiate_audio(&c, init))
}

fn compile_audio_from_pack(
    pack: &Pack,
    assets: &Assets,
    desc: &Descriptor,
) -> Option<(Option<Arc<CompiledAudio>>, HydrationErrors)> {
    if pack
        .keys::<SourceSound>()
        .any(|key| matches!(assets.get(key), AssetState::Pending))
    {
        return None;
    }
    let mut local_errors = HydrationErrors::default();
    let saw_pending = Cell::new(false);
    let Some(mixers_path) = desc.sound_mixers.as_deref() else {
        return Some((None, local_errors));
    };
    let mixers_bytes = match read_sound_entry_checked(pack, assets, mixers_path, &saw_pending) {
        Ok(b) => b,
        Err(_) if saw_pending.get() => return None,
        Err(_) => return Some((None, local_errors)),
    };
    let vmix_bytes = desc
        .sound_vmix
        .as_deref()
        .and_then(|p| read_sound_entry_checked(pack, assets, p, &saw_pending).ok());
    if saw_pending.get() {
        return None;
    }
    let Ok(routing) = Routing::read(&mixers_bytes, vmix_bytes.as_deref()) else {
        return Some((None, local_errors));
    };

    let mut read = |path: &str| read_sound_entry_checked(pack, assets, path, &saw_pending);
    let mut cooker = Cooker::default();
    for manifest in &desc.sound_manifests {
        if cooker.load(&mut read, manifest).is_err() {
            if saw_pending.get() {
                return None;
            }
            local_errors.audio_manifest = local_errors.audio_manifest.saturating_add(1);
            continue;
        }
    }
    for hero in &desc.hero_scripts {
        if cooker.npc(&mut read, &hero.path, &hero.name).is_err() {
            if saw_pending.get() {
                return None;
            }
            local_errors.audio_script = local_errors.audio_script.saturating_add(1);
            continue;
        }
    }

    let Ok(mut bindings) = Bindings::read(&mut read) else {
        if saw_pending.get() {
            return None;
        }
        return Some((None, local_errors));
    };
    if saw_pending.get() {
        return None;
    }
    bindings.resolve(&cooker);

    let known_events: BTreeSet<String> = cooker.graph.event_names().map(str::to_owned).collect();
    let mut bound_abilities = Vec::new();
    let mut event_names = BTreeSet::new();
    for def in &dotaoss_core::HEROES {
        for &ab in def.abilities.iter().chain(&def.innate) {
            if let Some(ab_def) = dotaoss_core::ability_def(ab) {
                let mut found = false;
                for name in bindings.events(gemdota2_audio::Trigger::AbilityCast, ab_def.key) {
                    if known_events.contains(name) {
                        event_names.insert(name.to_owned());
                        found = true;
                    }
                }
                if found && !bound_abilities.contains(&ab) {
                    bound_abilities.push(ab);
                }
            }
        }
    }
    if event_names.is_empty() {
        return Some((None, local_errors));
    }

    let roots: Vec<&str> = event_names.iter().map(String::as_str).collect();
    let Ok(catalog) = Catalog::compile(&cooker.graph, routing, roots) else {
        return Some((None, local_errors));
    };
    let catalog = Arc::new(catalog);
    let mut used_pcm = 0usize;
    let pcm_limit = 64 << 20;
    let mut clips = Vec::new();
    for clip_id in catalog.clips() {
        match read_sound_entry_checked(pack, assets, catalog.path(clip_id), &saw_pending) {
            Ok(bytes) => match Clip::decode(&bytes) {
                Ok(clip) => {
                    let bytes_len = size_of_val(clip.samples());
                    if bytes_len > pcm_limit - used_pcm {
                        local_errors.audio_clip = local_errors.audio_clip.saturating_add(1);
                        break;
                    }
                    used_pcm += bytes_len;
                    clips.push((clip_id, clip));
                }
                Err(_) => {
                    local_errors.audio_clip = local_errors.audio_clip.saturating_add(1);
                }
            },
            Err(_) if saw_pending.get() => return None,
            Err(_) => {
                local_errors.audio_clip = local_errors.audio_clip.saturating_add(1);
            }
        }
    }
    if saw_pending.get() {
        return None;
    }
    Some((
        Some(Arc::new(CompiledAudio {
            catalog,
            bindings: Arc::new(bindings),
            bound_abilities,
            clips,
            errors: local_errors,
        })),
        local_errors,
    ))
}

fn instantiate_audio(
    compiled: &CompiledAudio,
    init: AudioInit,
) -> Option<(Arc<Routing>, Media, Soundtrack)> {
    let shared_routing = compiled.catalog.routing().clone();
    let mut media = Media::new(64 << 20);
    for (clip_id, clip) in &compiled.clips {
        if media.insert(*clip_id, clip.clone()).is_err() {
            break;
        }
    }
    let mut soundtrack = Soundtrack::new(
        Arc::clone(&compiled.catalog),
        init.epoch,
        init.perspective,
        init.seed,
        init.rate,
        init.game_tick,
    );
    soundtrack
        .bind_casts(&compiled.bindings, &compiled.bound_abilities)
        .ok()?;
    Some((shared_routing, media, soundtrack))
}

struct PackParticleResources<'a> {
    pack: &'a Pack,
    assets: &'a Assets,
    table: RefCell<Vec<String>>,
    saw_pending: Cell<bool>,
}

impl Resources for PackParticleResources<'_> {
    fn system(&self, path: &str) -> Result<Decoded, String> {
        let link = Link::<SourceParticle>::source_particle(path).map_err(|e| e.to_string())?;
        let key = self
            .pack
            .key(link)
            .ok_or_else(|| format!("unknown particle {path}"))?;
        let src = match self.assets.get(key) {
            AssetState::Ready(src) => src,
            AssetState::Pending => {
                self.saw_pending.set(true);
                return Err(format!("particle pending {path}"));
            }
            AssetState::Missing(_) => return Err(format!("particle missing {path}")),
        };
        let resource = heatel::Resource::parse(&src.bytes).map_err(|e| e.to_string())?;
        Decoded::read(&resource).map_err(|e| e.to_string())
    }

    fn resolve(&self, _kind: AssetKind, path: &str) -> Option<AssetId> {
        let link = Link::<Texture>::texture(path, Class::Hero, Role::Colour).ok()?;
        let key = self.pack.key(link)?;
        match self.assets.get(key) {
            AssetState::Ready(_) => {}
            AssetState::Pending => {
                self.saw_pending.set(true);
                return None;
            }
            AssetState::Missing(_) => return None,
        }
        let mut table = self.table.borrow_mut();
        let idx = table.iter().position(|p| p == path).unwrap_or_else(|| {
            table.push(path.to_owned());
            table.len() - 1
        });
        AssetId::new(idx as u32 + 1)
    }

    fn sequence_frames(&self, path: &str) -> Option<Vec<u32>> {
        let link = Link::<Texture>::texture(path, Class::Hero, Role::Colour).ok()?;
        let key = self.pack.key(link)?;
        let tex = match self.assets.get(key) {
            AssetState::Ready(tex) => tex,
            AssetState::Pending => {
                self.saw_pending.set(true);
                return None;
            }
            AssetState::Missing(_) => return None,
        };
        Some(
            tex.sequences()
                .iter()
                .map(|s| s.frames.len() as u32)
                .collect(),
        )
    }
}

/// Compile any newly-ready ability `ParticleSet`s from the mounted pack and track
/// sprite textures needed for rendering. Never seals an ability set while any of
/// its particle definitions or sprite textures is still `Pending`. Returns `true`
/// if any binding still awaits pending assets.
pub fn compile_ability_particles(
    pack: &Pack,
    assets: &Assets,
    desc: &Descriptor,
    compiled: &mut BTreeMap<AbilityId, Arc<SystemDefinition>>,
    textures_out: &mut BTreeSet<Link<Texture>>,
) -> bool {
    compile_ability_particles_cached(pack, assets, desc, None, compiled, textures_out)
}

/// Compile a single cooked `ParticleSet` into an immutable `SystemDefinition` and register
/// every ready sprite texture it references. Returns `(definition, saw_pending)`.
pub fn compile_particle_set(
    pack: &Pack,
    assets: &Assets,
    path: &str,
    set_link: Link<gemdota2_assets::ParticleSet>,
    textures_out: &mut BTreeSet<Link<Texture>>,
) -> (Option<Arc<SystemDefinition>>, bool) {
    let Some(set_key) = pack.key(set_link) else {
        return (None, false);
    };
    let set = match assets.get(set_key) {
        AssetState::Ready(set) => set,
        AssetState::Pending => return (None, true),
        AssetState::Missing(_) => return (None, false),
    };
    if set.textures.iter().any(|&tex_link| {
        pack.key(tex_link)
            .is_some_and(|key| matches!(assets.get(key), AssetState::Pending))
    }) {
        return (None, true);
    }
    let bridge_res = PackParticleResources {
        pack,
        assets,
        table: RefCell::new(Vec::new()),
        saw_pending: Cell::new(false),
    };
    let root_path = path.trim_end_matches("_c");
    let program = bridge::compile(root_path, &bridge_res);
    if bridge_res.saw_pending.get() {
        return (None, true);
    }
    let Ok(program) = program else {
        return (None, false);
    };
    for &tex_link in &set.textures {
        if let Some(key) = pack.key(tex_link)
            && matches!(assets.get(key), AssetState::Ready(_))
        {
            textures_out.insert(tex_link);
        }
    }
    for tex_path in bridge_res.table.borrow().iter() {
        if let Ok(link) = Link::<Texture>::texture(tex_path, Class::Hero, Role::Colour)
            && let Some(key) = pack.key(link)
            && matches!(assets.get(key), AssetState::Ready(_))
        {
            textures_out.insert(link);
        }
    }
    (Some(program.definition), false)
}

/// Like `compile_ability_particles`, sharing compiled immutable `SystemDefinition`s
/// and texture sets through `cache` when the full pack is resident.
pub fn compile_ability_particles_cached(
    pack: &Pack,
    assets: &Assets,
    desc: &Descriptor,
    cache: Option<&HydrationCache>,
    compiled: &mut BTreeMap<AbilityId, Arc<SystemDefinition>>,
    textures_out: &mut BTreeSet<Link<Texture>>,
) -> bool {
    if let Some(cache) = cache
        && cache.graph == pack.graph()
        && assets.census().pending == 0
        && let Ok(state) = cache.state.lock()
        && let Some(cached) = &state.particles
    {
        for (&ab_id, def) in &cached.defs {
            compiled.entry(ab_id).or_insert_with(|| Arc::clone(def));
        }
        textures_out.extend(cached.textures.iter().copied());
        return false;
    }
    let mut ability_by_key: BTreeMap<&'static str, AbilityId> = BTreeMap::new();
    for def in &dotaoss_core::HEROES {
        for &ab in def.abilities.iter().chain(&def.innate) {
            if let Some(ab_def) = dotaoss_core::ability_def(ab) {
                ability_by_key.insert(ab_def.key, ab);
            }
        }
    }
    let mut any_pending = false;
    for binding in &desc.ability_particles {
        let Some(&ab_id) = ability_by_key.get(binding.ability.as_str()) else {
            continue;
        };
        if compiled.contains_key(&ab_id) {
            continue;
        }
        let (def, pending) =
            compile_particle_set(pack, assets, &binding.path, binding.set, textures_out);
        if pending {
            any_pending = true;
            continue;
        }
        if let Some(def) = def {
            compiled.insert(ab_id, def);
        }
    }
    if !any_pending
        && assets.census().pending == 0
        && let Some(cache) = cache
        && cache.graph == pack.graph()
        && let Ok(mut state) = cache.state.lock()
    {
        state.particles = Some(Arc::new(CompiledParticles {
            defs: compiled.clone(),
            textures: textures_out.clone(),
        }));
    }
    any_pending
}
