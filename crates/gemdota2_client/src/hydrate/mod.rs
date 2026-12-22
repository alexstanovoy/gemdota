//! Isolated pack-payload decoding and derived presentation caches watching
//! `ClientApp::residency_version()`.
//!
//! This module is the ONLY decoder boundary allowed to invoke `heatel::*`,
//! `read_layout`, or `SequenceGraph::read` inside `client`/`present`/`render`/`draw`/`native`/`web` (G26).
mod face;

use crate::overlay_pages::OverlayPageRegistry;
use dotaoss_proto::{AbilityId, HeroId, ItemId, UnitTemplateId};
pub(crate) use face::face;
use gemdota2_anim::SequenceGraph;
use gemdota2_assets::{
    AssetState, Assets, BootDescriptor, HeightField, Link, MapFrame, MatchDescriptor, Model, Pack,
    SourceModel, SourcePanorama, SourceParticle, SourceSound, Texture, World,
    model::Lod,
    texture::{Class, Role},
    world::WorldLighting,
};
use gemdota2_audio::{
    Bindings, Catalog, Epoch as AudioEpoch, MapAmbience, Media, Perspective as AudioPerspective,
    Phonemes, Routing, Seed, SoundBank as AudioSoundBank, VoiceBank,
};
use gemdota2_draw::Blend;
use gemdota2_engine::api::{
    HeroMeta, Instant, MatchHud, MinimapSprites, PaintRegion, PickMesh, SelectionScreen,
    Soundtrack, TickRate, compute_hero_inspect_stats,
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
    pub rig: u32,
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
            + self.rig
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
        self.rig = self.rig.saturating_add(other.rig);
    }
}

/// Immutable pack-derived Panorama metadata (`LayoutIndex`, `Fonts`, `Locale`) plus a
/// pack-scoped display-dimension cache shared between Match HUD and Menu screens.
pub struct PanoramaShared {
    pub index: Arc<LayoutIndex>,
    pub fonts: Arc<Fonts>,
    pub locale: Arc<Locale>,
    pub stock_cache: Arc<gemdota2_ui::StockCache>,
    pub errors: HydrationErrors,
    pub fallback_fonts_loaded: bool,
    pub image_dimensions: Mutex<BTreeMap<String, [u16; 2]>>,
    pub pending_textures: Mutex<BTreeSet<Link<Texture>>>,
}

impl PanoramaShared {
    pub fn record_pending_texture(&self, link: Link<Texture>) {
        if let Ok(mut pending) = self.pending_textures.lock() {
            pending.insert(link);
        }
    }

    pub fn take_pending_textures(&self) -> Vec<Link<Texture>> {
        if let Ok(mut pending) = self.pending_textures.lock() {
            std::mem::take(&mut *pending).into_iter().collect()
        } else {
            Vec::new()
        }
    }
}

/// Returns `true` for large fallback Unicode font faces (`vgui/*`) that are deferred until a
/// mounted UI reports a missing glyph (keeping primary `panorama/fonts/*` fast at boot).
#[must_use]
pub fn is_fallback_font_path(path: &str) -> bool {
    path.starts_with("vgui/")
}

/// Immutable pack-derived pre-cooked audio catalog and bindings (clips decode lazily on demand).
pub struct CompiledAudio {
    pub catalog: Arc<Catalog>,
    pub bindings: Arc<Bindings>,
    /// The soundscapes of every cooked map, by map number.
    pub ambience: Arc<BTreeMap<u16, MapAmbience>>,
    pub phonemes: Arc<Phonemes>,
    pub errors: HydrationErrors,
}

type PickMeshKey = (UnitTemplateId, Link<Model>, i32);

#[derive(Default)]
struct HydrationCacheState {
    panorama: Option<Result<Arc<PanoramaShared>, HydrationErrors>>,
    audio: Option<(Option<Arc<CompiledAudio>>, HydrationErrors)>,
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
    pub hud_images_all_resolved: bool,
    pub boot_loading_hydrated: bool,
    pub dashboard_hydrated: bool,
    pub settings_hydrated: bool,
    pub selection_hydrated: bool,
    pub hud_attempt_version: Option<u64>,
    pub world_bars_attempt_version: Option<u64>,
    pub boot_loading_attempt_version: Option<u64>,
    pub dashboard_attempt_version: Option<u64>,
    pub settings_attempt_version: Option<u64>,
    pub selection_attempt_version: Option<u64>,
    pub audio_hydrated: bool,
    pub compiled_audio_attempted: bool,
    pub particles_hydrated: bool,
    pub compiled_fx_rev: u64,
    pub fallback_fonts_requested: bool,
    pub fallback_fonts_applied: bool,
    pub errors: HydrationErrors,
    pub shared_cache: Option<Arc<HydrationCache>>,
    pub panorama_shared: Option<Arc<PanoramaShared>>,
    pub compiled_audio: Option<Arc<CompiledAudio>>,
    pub sequence_graphs: BTreeMap<Link<SourceModel>, Option<Arc<SequenceGraph>>>,
    pub hud_image_links: BTreeMap<String, Link<Texture>>,
    pub hud_texture_links: Vec<Link<Texture>>,
    pub hud_initial_overlay_pages: Vec<usize>,
    pub menu_texture_links: Vec<Link<Texture>>,
    pub pending_ui_textures: BTreeSet<Link<Texture>>,
    pub needed_scene_worlds: BTreeSet<String>,
    pub needed_ui_particles: BTreeSet<String>,
    pub hud_scene_worlds: BTreeSet<String>,
    pub hud_ui_particles: BTreeSet<String>,
    pub hud_links_rev: u64,
    pub particle_textures: BTreeSet<Link<Texture>>,
}

impl Hydrated {
    pub fn cache_for(&self, pack: &Pack) -> Option<&HydrationCache> {
        self.shared_cache
            .as_deref()
            .filter(|cache| cache.graph == pack.graph())
    }

    pub fn bump_hud_links_rev(&mut self) {
        self.hud_links_rev = self.hud_links_rev.wrapping_add(1);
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
        if out.is_none() {
            hydrated.errors.rig = hydrated.errors.rig.saturating_add(1);
        }
        hydrated.sequence_graphs.insert(source, out.clone());
        return out;
    }
    let key = pack.key(source)?;
    let AssetState::Ready(raw) = assets.get(key) else {
        return None;
    };
    if raw.is_blob_released() {
        hydrated.errors.rig = hydrated.errors.rig.saturating_add(1);
        return None;
    }
    let parsed = match heatel::Resource::parse(&raw.bytes)
        .ok()
        .and_then(|resource| SequenceGraph::read_lazy(&resource).ok())
    {
        Some(graph) => Some(Arc::new(graph)),
        None => {
            hydrated.errors.rig = hydrated.errors.rig.saturating_add(1);
            None
        }
    };
    if let Some(cache) = hydrated.cache_for(pack)
        && let Ok(mut state) = cache.state.lock()
    {
        state.sequence_graphs.insert(source, parsed.clone());
    }
    hydrated.sequence_graphs.insert(source, parsed.clone());
    parsed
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

/// Resolved sprite renderer texture path, blend, orientation, and literal scale overrides.
#[derive(Clone, Copy, Debug)]
pub struct SpriteRendererInfo<'a> {
    pub path: &'a str,
    pub blend: Blend,
    pub orientation: gemdota2_draw::SpriteOrientation,
    pub overbright: f32,
    pub radius_scale: f32,
    pub alpha_scale: f32,
}

fn literal_scale(input: &heatel::particle::FloatInput) -> f32 {
    match *input {
        heatel::particle::FloatInput::Literal(v) if v.is_finite() => v.max(0.0),
        _ => 1.0,
    }
}

/// Resolved sprite/decal parameters for `C_OP_RenderProjected` using its cooked `.vmat_c`.
#[derive(Clone, Copy, Debug)]
pub struct ProjectedRendererSpec {
    pub texture: Link<Texture>,
    pub blend: Blend,
    pub orientation: gemdota2_draw::SpriteOrientation,
    pub flip_horizontal: bool,
    pub overbright: f32,
    pub radius_scale: f32,
    pub alpha_scale: f32,
}

/// Resolve a `C_OP_RenderProjected` particle decal renderer from its cooked `.vmat_c` material.
pub fn projected_renderer_spec(
    renderer: &gemdota2_particles::Renderer,
    pack: &Pack,
    assets: &Assets,
) -> Option<ProjectedRendererSpec> {
    let heatel::particle::Renderer::Projected(proj) = &renderer.class else {
        return None;
    };
    let mat_path = proj.materials.first()?;
    let mat_link = Link::<gemdota2_assets::Material>::material(mat_path, Class::Hero).ok()?;
    let mat_key = pack.key(mat_link)?;
    let AssetState::Ready(material) = assets.surface(pack, mat_key) else {
        return None;
    };
    let texture = material.texture("g_tColor")?;
    let blend = if material.flag("F_ADDITIVE_BLENDING").unwrap_or(false) {
        Blend::Additive
    } else {
        Blend::Alpha
    };
    let orientation = if proj.orient_to_normal {
        gemdota2_draw::SpriteOrientation::ParticleNormal
    } else {
        gemdota2_draw::SpriteOrientation::WorldZ
    };
    let mod_2x = if material.flag("F_MOD_2X").unwrap_or(false) {
        2.0
    } else {
        1.0
    };
    Some(ProjectedRendererSpec {
        texture,
        blend,
        orientation,
        flip_horizontal: proj.flip_horizontal,
        overbright: literal_scale(&proj.look.overbright) * mod_2x,
        radius_scale: literal_scale(&proj.look.radius_scale),
        alpha_scale: literal_scale(&proj.look.alpha_scale),
    })
}

/// Extract sprite texture path, draw blend mode, and card orientation from a particle
/// renderer node. Refraction normal-map sprites (`m_bRefract`) are skipped because the
/// color billboard pipeline does not perform screen-space refraction distortion.
pub fn sprite_renderer_info(
    renderer: &gemdota2_particles::Renderer,
) -> Option<SpriteRendererInfo<'_>> {
    let heatel::particle::Renderer::Sprites(sprite) = &renderer.class else {
        return None;
    };
    if sprite.look.refract {
        return None;
    }
    let path = sprite.look.texture.as_deref()?;
    let blend = match sprite.look.blend {
        heatel::particle::Blend::Add | heatel::particle::Blend::BlendAdd => Blend::Additive,
        _ => Blend::Alpha,
    };
    let orientation = gemdota2_particles::sprite_orientation(sprite.look.orientation);
    Some(SpriteRendererInfo {
        path,
        blend,
        orientation,
        overbright: literal_scale(&sprite.look.overbright),
        radius_scale: literal_scale(&sprite.look.radius_scale),
        alpha_scale: literal_scale(&sprite.look.alpha_scale),
    })
}

/// Extract closed-loop ribbon parameters for `C_OP_RenderRopes` systems (such as `selected_ring.vpcf`
/// core and shadow rings).
pub fn rope_loop_renderer_info(
    renderer: &gemdota2_particles::Renderer,
) -> Option<SpriteRendererInfo<'_>> {
    let heatel::particle::Renderer::Ropes(rope) = &renderer.class else {
        return None;
    };
    if rope.look.refract {
        return None;
    }
    let path = rope.look.texture.as_deref()?;
    let blend = match rope.look.blend {
        heatel::particle::Blend::Add | heatel::particle::Blend::BlendAdd => Blend::Additive,
        _ => Blend::Alpha,
    };
    let orientation = match rope.look.orientation {
        heatel::particle::Orientation::ParticleNormal | heatel::particle::Orientation::WorldZ => {
            gemdota2_draw::SpriteOrientation::RopeNormalLoop
        }
        _ => gemdota2_draw::SpriteOrientation::RopeCameraLoop,
    };
    Some(SpriteRendererInfo {
        path,
        blend,
        orientation,
        overbright: literal_scale(&rope.look.overbright),
        radius_scale: literal_scale(&rope.look.radius_scale),
        alpha_scale: literal_scale(&rope.look.alpha_scale),
    })
}

#[must_use]
pub fn active_map_assets(
    descriptor: Option<&BootDescriptor>,
    active_map: Option<dotaoss_proto::MapId>,
) -> Option<gemdota2_assets::MapAssets> {
    descriptor?.map_assets(active_map.map(|m| m.0), None)
}

#[must_use]
pub fn ready_world_link(
    pack: &Pack,
    assets: &Assets,
    descriptor: Option<&BootDescriptor>,
    active_map: Option<dotaoss_proto::MapId>,
) -> Option<Link<World>> {
    if let Some(link) = active_map_assets(descriptor, active_map).map(|m| m.world)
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
    descriptor: Option<&BootDescriptor>,
    active_map: Option<dotaoss_proto::MapId>,
) -> Option<&'a World> {
    let key = match descriptor {
        Some(desc) => pack.key(desc.map_assets(active_map.map(|m| m.0), None)?.world)?,
        None => pack.keys::<World>().next()?,
    };
    match assets.get(key) {
        AssetState::Ready(world) => Some(world),
        _ => None,
    }
}

fn register_ui_texture(
    pack: &Pack,
    assets: &Assets,
    shared: &PanoramaShared,
    texture_links: &mut Vec<Link<Texture>>,
    seen_links: &mut BTreeMap<Link<Texture>, (TextureId, [u16; 2])>,
    link: Link<Texture>,
) -> Result<Option<UiImage>, ()> {
    if let Some(&(id, display)) = seen_links.get(&link) {
        return Ok(UiImage::loaded(id, display));
    }
    let Some(key) = pack.key(link) else {
        return Ok(None);
    };
    let tex = match assets.get(key) {
        AssetState::Ready(tex) => tex,
        AssetState::Pending => {
            shared.record_pending_texture(link);
            return Err(());
        }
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
}

#[must_use]
pub fn ready_water_flow(
    pack: &Pack,
    assets: &Assets,
    descriptor: Option<&BootDescriptor>,
    active_map: Option<dotaoss_proto::MapId>,
) -> Option<Link<Texture>> {
    let link = active_map_assets(descriptor, active_map)?.water_flow?;
    let key = pack.key(link)?;
    matches!(assets.get(key), AssetState::Ready(_)).then_some(link)
}

#[must_use]
pub fn ready_lighting<'a>(
    pack: &'a Pack,
    assets: &'a Assets,
    descriptor: Option<&BootDescriptor>,
    active_map: Option<dotaoss_proto::MapId>,
) -> Option<&'a WorldLighting> {
    ready_world(pack, assets, descriptor, active_map)?
        .lighting
        .as_ref()
}

#[must_use]
pub fn ready_map_frame(
    pack: &Pack,
    assets: &Assets,
    descriptor: Option<&BootDescriptor>,
    active_map: Option<dotaoss_proto::MapId>,
) -> Option<MapFrame> {
    active_map_assets(descriptor, active_map)
        .and_then(|m| m.map_frame)
        .or_else(|| ready_world(pack, assets, descriptor, active_map)?.map_frame)
}

#[must_use]
pub fn ready_heightfield<'a>(
    pack: &'a Pack,
    assets: &'a Assets,
    descriptor: Option<&BootDescriptor>,
    active_map: Option<dotaoss_proto::MapId>,
) -> Option<&'a HeightField> {
    ready_world(pack, assets, descriptor, active_map)?
        .heightfield
        .as_ref()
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
            AssetState::Ready(src) => return Some(src.bytes.as_slice().to_vec()),
            AssetState::Pending => pending = true,
            AssetState::Missing(_) => {}
        }
    }
    if pending {
        saw_pending.set(true);
    }
    None
}

fn stock_texture_is_pending(
    pack: &Pack,
    assets: &Assets,
    raw: &str,
    shared: Option<&PanoramaShared>,
) -> bool {
    stock_texture_is_pending_filtered(pack, assets, raw, shared, false)
}

fn stock_texture_is_pending_filtered(
    pack: &Pack,
    assets: &Assets,
    raw: &str,
    shared: Option<&PanoramaShared>,
    skip_ui_extras: bool,
) -> bool {
    let norm = panorama_image_path(raw);
    let Ok(link) = Link::<Texture>::interface_texture(&norm) else {
        return false;
    };
    let Some(key) = pack.key(link) else {
        return false;
    };
    if matches!(assets.get(key), AssetState::Pending) {
        if skip_ui_extras
            && let Some(req) = pack.request(key, gemdota2_assets::Epoch::new(1))
            && pack
                .buckets()
                .get(req.ordinal())
                .is_some_and(|b| b.role == gemdota2_assets::BucketRole::UiExtras)
        {
            return false;
        }
        if let Some(shared) = shared {
            shared.record_pending_texture(link);
        }
        return true;
    }
    false
}

/// Scan mounted panels in `ui` for `<DOTAScenePanel>` / `<DOTAParticleScenePanel>` references
/// (`map`, `particleName`, `particle`) so only scene worlds and UI particles actually referenced
/// by mounted screens are requested from the pack.
pub fn collect_ui_scene_refs(
    ui: &Ui,
    scene_worlds: &mut BTreeSet<String>,
    ui_particles: &mut BTreeSet<String>,
) -> bool {
    let mut changed = false;
    for panel in ui.panels() {
        if panel.kind != "DOTAScenePanel" && panel.kind != "DOTAParticleScenePanel" {
            continue;
        }
        if !ui.is_panel_shown(panel.id) {
            continue;
        }
        if let Some(raw_map) = panel.attr("map")
            && let Some(norm) = gemdota2_assets::descriptor::normalize_scene_map_name(raw_map)
        {
            changed |= scene_worlds.insert(norm);
        }
        for attr in ["particleName", "particle"] {
            if let Some(raw) = panel.attr(attr) {
                if let Some(norm_p) = gemdota2_assets::descriptor::normalize_ui_particle_path(raw) {
                    changed |= ui_particles.insert(norm_p);
                }
                if let Some(norm_m) = gemdota2_assets::descriptor::normalize_scene_map_name(raw) {
                    changed |= scene_worlds.insert(norm_m);
                }
            }
        }
    }
    changed
}

/// Parse shared immutable Panorama metadata (`LayoutIndex`, `Fonts`, `Locale`) once per pack.
/// Returns `None` while any required entry is still `Pending`.
pub fn build_panorama_shared(
    pack: &Pack,
    assets: &Assets,
    desc: &BootDescriptor,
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

    let has_primary_fonts = desc.fonts.iter().any(|p| !is_fallback_font_path(p));
    let mut fonts = Fonts::default();
    let mut loaded_fonts = 0usize;
    for path in &desc.fonts {
        if has_primary_fonts && is_fallback_font_path(path) {
            continue;
        }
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
            AssetState::Ready(src) => {
                match fonts.add_opentype(src.bytes.as_slice().to_vec().into()) {
                    Ok(_) => loaded_fonts += 1,
                    Err(_) => {
                        local_errors.font = local_errors.font.saturating_add(1);
                    }
                }
            }
        }
    }
    if loaded_fonts == 0 {
        return Some(Err(local_errors));
    }

    let saw_pending = Cell::new(false);
    let mut locale = Locale::new("en");
    let mut loc_ready = Vec::new();
    let mut cooked_loaded = false;
    for path in &desc.locales {
        if let Ok(link) = Link::<SourcePanorama>::panorama_file(path)
            && let Some(key) = pack.key(link)
        {
            match assets.get(key) {
                AssetState::Pending => return None,
                AssetState::Missing(_) => continue,
                AssetState::Ready(pano) => {
                    if path.ends_with(".gd2loc") {
                        if locale.extend_cooked(pano.bytes.as_slice()).is_err() {
                            local_errors.locale = local_errors.locale.saturating_add(1);
                        }
                        cooked_loaded = true;
                    } else {
                        loc_ready.push(path.clone());
                    }
                }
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
    let _ = cooked_loaded;
    if saw_pending.get() {
        return None;
    }

    Some(Ok(Arc::new(PanoramaShared {
        index: Arc::new(index),
        fonts: Arc::new(fonts),
        locale: Arc::new(locale),
        stock_cache: Arc::new(gemdota2_ui::StockCache::default()),
        errors: local_errors,
        fallback_fonts_loaded: !has_primary_fonts,
        image_dimensions: Mutex::new(BTreeMap::new()),
        pending_textures: Mutex::new(BTreeSet::new()),
    })))
}

/// Append deferred `vgui/*` fallback fonts into a cloned `PanoramaShared` once every fallback
/// font shard in `desc.fonts` is resolved (returns `None` while any fallback font is `Pending`).
pub fn append_fallback_fonts(
    pack: &Pack,
    assets: &Assets,
    desc: &BootDescriptor,
    shared: &PanoramaShared,
    errors: &mut HydrationErrors,
) -> Option<Arc<PanoramaShared>> {
    let mut fonts = (*shared.fonts).clone();
    let mut extra = Fonts::default();
    for path in &desc.fonts {
        if !is_fallback_font_path(path) {
            continue;
        }
        let Ok(link) = Link::<SourcePanorama>::panorama_file(path) else {
            errors.font = errors.font.saturating_add(1);
            continue;
        };
        let Some(key) = pack.key(link) else {
            continue;
        };
        match assets.get(key) {
            AssetState::Pending => return None,
            AssetState::Missing(_) => continue,
            AssetState::Ready(src) => {
                if extra
                    .add_opentype(src.bytes.as_slice().to_vec().into())
                    .is_err()
                {
                    errors.font = errors.font.saturating_add(1);
                }
            }
        }
    }
    fonts.append(extra);
    let image_dimensions = shared
        .image_dimensions
        .lock()
        .map(|g| g.clone())
        .unwrap_or_default();
    Some(Arc::new(PanoramaShared {
        index: Arc::clone(&shared.index),
        fonts: Arc::new(fonts),
        locale: Arc::clone(&shared.locale),
        stock_cache: Arc::clone(&shared.stock_cache),
        errors: shared.errors,
        fallback_fonts_loaded: true,
        image_dimensions: Mutex::new(image_dimensions),
        pending_textures: Mutex::new(BTreeSet::new()),
    }))
}

/// Resolve `PanoramaShared` from the per-client cache or shared `HydrationCache`, building
/// it once when ready.
pub fn resolve_panorama_shared(
    hydrated: &mut Hydrated,
    pack: &Pack,
    assets: &Assets,
    desc: &BootDescriptor,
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
    pub initial_stock_keys: Vec<String>,
    pub initial_texture_indices: Vec<usize>,
    pub minimap_ready: bool,
}

/// Mount the stock Panorama HUD from cooked pack entries (layouts, stylesheets,
/// OpenType fonts, localization tables, cooked `ShopCatalog`, and `HudArt`).
pub fn build_hud_from_pack(
    pack: &Pack,
    assets: &Assets,
    boot: &BootDescriptor,
    match_desc: &MatchDescriptor,
    viewport: [u32; 2],
    at: Instant,
    errors: &mut HydrationErrors,
) -> Option<BuiltHud> {
    let shared = match build_panorama_shared(pack, assets, boot)? {
        Ok(shared) => shared,
        Err(local_errors) => {
            errors.merge(local_errors);
            return None;
        }
    };
    build_hud_with_shared(
        pack,
        assets,
        boot,
        match_desc,
        &shared,
        HudBuildContext {
            active_map: None,
            heroes: &[],
            viewport,
            at,
        },
        errors,
    )
}

/// Parameters controlling stock Panorama HUD mounting for an active map and viewport.
#[derive(Clone, Copy, Debug)]
pub struct HudBuildContext<'a> {
    pub active_map: Option<dotaoss_proto::MapId>,
    pub heroes: &'a [HeroId],
    pub viewport: [u32; 2],
    pub at: Instant,
}

/// Mount the stock Panorama HUD reusing pre-parsed `PanoramaShared` metadata.
pub fn build_hud_with_shared(
    pack: &Pack,
    assets: &Assets,
    boot: &BootDescriptor,
    match_desc: &MatchDescriptor,
    shared: &PanoramaShared,
    ctx: HudBuildContext<'_>,
    errors: &mut HydrationErrors,
) -> Option<BuiltHud> {
    let HudBuildContext {
        active_map,
        heroes,
        viewport,
        at,
    } = ctx;
    let mut local_errors = shared.errors;
    let saw_pending = Cell::new(false);
    let map_assets = active_map_assets(Some(boot), active_map);

    // Mount MatchHud immediately once Boot/HudIcons/MatchCore arrive instead of blocking on
    // the map's World/minimap shard; `resolve_map_minimap` patches in `minimap` + `map_bounds`
    // in place as soon as the map bucket lands.
    let world_frame_pending = map_assets.as_ref().is_some_and(|ma| {
        ma.map_frame.is_none()
            && pack
                .key(ma.world)
                .is_some_and(|world_key| matches!(assets.get(world_key), AssetState::Pending))
    });

    let mut texture_links: Vec<Link<Texture>> = Vec::new();
    let mut seen_links: BTreeMap<Link<Texture>, (TextureId, [u16; 2])> = BTreeMap::new();
    let mut register_texture = |link: Link<Texture>| {
        register_ui_texture(
            pack,
            assets,
            shared,
            &mut texture_links,
            &mut seen_links,
            link,
        )
    };

    let mut hero_portraits: BTreeMap<HeroId, UiImage> = BTreeMap::new();
    let mut hud_portraits: BTreeMap<HeroId, UiImage> = BTreeMap::new();
    let mut minimap_icons: BTreeMap<HeroId, UiImage> = BTreeMap::new();
    for entry in &boot.hero_art {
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
    for entry in &match_desc.ability_icons {
        if let Some(img) = register_texture(entry.texture).ok()? {
            ability_icons.insert(AbilityId(entry.id), img);
        }
    }

    let mut item_icons: BTreeMap<ItemId, UiImage> = BTreeMap::new();
    for entry in &match_desc.item_icons {
        if let Some(img) = register_texture(entry.texture).ok()? {
            item_icons.insert(ItemId(entry.id), img);
        }
    }

    let minimap_link = map_assets
        .as_ref()
        .and_then(|m| m.minimap)
        .or(match_desc.minimap);
    let minimap_tex_pending = minimap_link
        .and_then(|link| pack.key(link))
        .is_some_and(|key| matches!(assets.get(key), AssetState::Pending));
    let minimap = if minimap_tex_pending {
        None
    } else {
        match minimap_link {
            Some(link) => register_texture(link).ok()?,
            None => None,
        }
    };
    let minimap_ready = !world_frame_pending && !minimap_tex_pending;
    let ma = match_desc.minimap_art;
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
        .with_cache(&shared.stock_cache)
    };
    let mut match_hud = if !match_desc.shop_catalog.categories.is_empty() {
        match MatchHud::with_shop(make_stock(), 9, 8, &match_desc.shop_catalog, |id| {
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
        match Hud::with_history(make_stock(), 9, &[], 8) {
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

    let mut prewarm_tex_indices: BTreeSet<usize> = BTreeSet::new();
    let mut record_ui_image = |img: Option<&UiImage>| {
        if let Some(img) = img
            && let gemdota2_ui::ImageSource::Texture(tid) = img.source()
            && let Some(idx) = (tid.get() as usize).checked_sub(1)
        {
            prewarm_tex_indices.insert(idx);
        }
    };
    record_ui_image(minimap.as_ref());
    for opt in [
        minimap_sprites.tower.as_ref(),
        minimap_sprites.barracks.as_ref(),
        minimap_sprites.ancient.as_ref(),
        minimap_sprites.building.as_ref(),
        minimap_sprites.ward_obs.as_ref(),
        minimap_sprites.ward_sentry.as_ref(),
        minimap_sprites.courier.as_ref(),
        minimap_sprites.rune.as_ref(),
        minimap_sprites.ping.as_ref(),
    ] {
        record_ui_image(opt);
    }
    for &hero in heroes {
        record_ui_image(hero_portraits.get(&hero));
        record_ui_image(hud_portraits.get(&hero));
        record_ui_image(minimap_icons.get(&hero));
        if let Some(def) = dotaoss_core::hero_def(hero) {
            for &ab in def.abilities {
                record_ui_image(ability_icons.get(&ab));
            }
            if let Some(innate) = def.innate {
                record_ui_image(ability_icons.get(&innate));
            }
        }
    }

    let map_bounds =
        ready_map_frame(pack, assets, Some(boot), active_map).map(|f| f.minimap_bounds);
    match_hud.set_art(hero_portraits, ability_icons, minimap);
    match_hud.set_extra_art(hud_portraits, minimap_icons, item_icons, map_bounds);
    match_hud.set_minimap_sprites(minimap_sprites);
    let mut reg_path = |path: &str| -> Option<Option<UiImage>> {
        let Ok(link) = Link::<Texture>::interface_texture(path) else {
            return Some(None);
        };
        if pack.key(link).is_none() {
            return Some(None);
        }
        register_texture(link).ok()
    };
    let buff_icons = gemdota2_engine::api::BuffIcons {
        fountain: reg_path(gemdota2_assets::dota_7029_constants::MAP_RULE_FOUNTAIN_ICON_PATH)?,
        tower_guard: reg_path(
            gemdota2_assets::dota_7029_constants::MAP_RULE_TOWER_GUARD_ICON_PATH,
        )?,
        backdoor: reg_path(gemdota2_assets::dota_7029_constants::MAP_RULE_BACKDOOR_ICON_PATH)?,
        fortified: reg_path(gemdota2_assets::dota_7029_constants::MAP_RULE_FORTIFIED_ICON_PATH)?,
        outpost: reg_path(gemdota2_assets::dota_7029_constants::MAP_RULE_OUTPOST_ICON_PATH)?,
        innate: reg_path(gemdota2_assets::dota_7029_constants::INNATE_ABILITY_ICON_PATH)?,
    };
    for opt in [
        buff_icons.fountain.as_ref(),
        buff_icons.tower_guard.as_ref(),
        buff_icons.backdoor.as_ref(),
        buff_icons.fortified.as_ref(),
        buff_icons.outpost.as_ref(),
        buff_icons.innate.as_ref(),
    ] {
        record_ui_image(opt);
    }
    match_hud.set_buff_icons(buff_icons);

    let stock_paths = match_hud.stock_image_paths();
    for raw in &stock_paths {
        let _ = stock_texture_is_pending_filtered(pack, assets, raw, Some(shared), true);
    }
    if register_ui_stock_image_sizes_for_paths(
        pack,
        assets,
        match_hud.ui_mut(),
        &stock_paths,
        Some(shared),
    ) {
        match_hud.ui_mut().flush();
    }
    let initial_list = match_hud.ui().draw_list();
    let _ = draw_list_has_pending_stock_images(pack, assets, &initial_list, Some(shared));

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
    let mut initial_stock_set = BTreeSet::new();
    let mut initial_tex_set = prewarm_tex_indices;
    for quad in initial_list.quads().iter().chain(
        initial_list
            .blur_layers()
            .iter()
            .flat_map(|l| l.quads.iter()),
    ) {
        match &quad.source {
            DrawSource::Image(gemdota2_ui::ImageSource::Stock(raw)) => {
                initial_stock_set.insert(panorama_image_path(raw));
            }
            DrawSource::Image(gemdota2_ui::ImageSource::Texture(tid)) => {
                if let Some(idx) = (tid.get() as usize).checked_sub(1) {
                    initial_tex_set.insert(idx);
                }
            }
            _ => {}
        }
        if let Some((mask_path, _, _)) = &quad.opacity_mask {
            initial_stock_set.insert(panorama_image_path(mask_path));
        }
    }

    errors.merge(local_errors);
    Some(BuiltHud {
        hud: match_hud,
        texture_links,
        image_links,
        initial_stock_keys: initial_stock_set.into_iter().collect(),
        initial_texture_indices: initial_tex_set.into_iter().collect(),
        minimap_ready,
    })
}

/// Resolve only the map-specific minimap `UiImage` and `minimap_bounds` for an already-mounted
/// `MatchHud` so switching maps (`Demo` <-> `Practice`) never re-parses Panorama XML/CSS.
/// Returns `None` if a required minimap texture or world frame shard is still `Pending`.
pub fn resolve_map_minimap(
    pack: &Pack,
    assets: &Assets,
    boot: &BootDescriptor,
    match_desc: Option<&MatchDescriptor>,
    active_map: Option<dotaoss_proto::MapId>,
    texture_links: &mut Vec<Link<Texture>>,
) -> Option<(Option<UiImage>, Option<[i32; 4]>)> {
    let map_assets = active_map_assets(Some(boot), active_map);
    if let Some(ma) = map_assets.as_ref()
        && ma.map_frame.is_none()
        && let Some(world_key) = pack.key(ma.world)
        && matches!(assets.get(world_key), AssetState::Pending)
    {
        return None;
    }
    let minimap = match map_assets
        .as_ref()
        .and_then(|m| m.minimap)
        .or_else(|| match_desc.and_then(|m| m.minimap))
    {
        Some(link) => late_hud_image(pack, assets, texture_links, link)?,
        None => None,
    };
    let map_bounds =
        ready_map_frame(pack, assets, Some(boot), active_map).map(|f| f.minimap_bounds);
    Some((minimap, map_bounds))
}

/// Resolve the Hero Demo panel's icons for an already-mounted `MatchHud`. Their buckets decode
/// last, so a HUD build that waited for them would be thrown away and repeated for every shard
/// that lands before them. Returns `None` while any of them is still `Pending`.
pub fn resolve_hero_demo_art(
    pack: &Pack,
    assets: &Assets,
    addon: &gemdota2_assets::HeroDemoAddon,
    texture_links: &mut Vec<Link<Texture>>,
) -> Option<gemdota2_engine::api::HeroDemoArt> {
    let mut emoticons = Vec::with_capacity(addon.emoticons.len());
    for emoticon in &addon.emoticons {
        if let Some(strip) = late_hud_image(pack, assets, texture_links, emoticon.texture)? {
            emoticons.push((emoticon.alias.clone(), first_emoticon_frame(strip)));
        }
    }
    let mut unit_icons = BTreeMap::new();
    for spawner in addon
        .lane_creep_tiers
        .iter()
        .chain(&addon.neutral_camps)
        .flatten()
    {
        if !unit_icons.contains_key(&spawner.icon_unit)
            && let Some(link) = spawner.icon
            && let Some(icon) = late_hud_image(pack, assets, texture_links, link)?
        {
            unit_icons.insert(spawner.icon_unit.clone(), icon);
        }
    }
    Some(gemdota2_engine::api::HeroDemoArt {
        addon: addon.clone(),
        emoticons,
        unit_icons,
        resolve: resolve_hero_demo_addon_event,
    })
}

/// Emoticon textures are horizontal animated strips (`w > h`); crop frame 0 square.
fn first_emoticon_frame(strip: UiImage) -> UiImage {
    match (strip.source(), strip.dimensions()) {
        (gemdota2_ui::ImageSource::Texture(id), Some([w, h])) if w > h && h > 0 => {
            let u1 =
                (((u64::from(h) << 16) + u64::from(w) / 2) / u64::from(w)).clamp(1, 65536) as u32;
            UiImage::loaded_region(*id, [h, h], [0, 0, u1, 65536]).unwrap_or(strip)
        }
        _ => strip,
    }
}

/// Resolve one image for an already-mounted `MatchHud`, reusing its texture slot or appending one.
/// Returns `None` while the texture is still `Pending`.
fn late_hud_image(
    pack: &Pack,
    assets: &Assets,
    texture_links: &mut Vec<Link<Texture>>,
    link: Link<Texture>,
) -> Option<Option<UiImage>> {
    let Some(key) = pack.key(link) else {
        return Some(None);
    };
    let texture = match assets.get(key) {
        AssetState::Ready(texture) => texture,
        AssetState::Pending => return None,
        AssetState::Missing(_) => return Some(None),
    };
    let display = texture
        .display()
        .map(|v| u16::try_from(v.min(u32::from(u16::MAX))).unwrap_or(1));
    let slot = match texture_links.iter().position(|&existing| existing == link) {
        Some(slot) => slot,
        None => {
            texture_links.push(link);
            texture_links.len() - 1
        }
    };
    Some(TextureId::new((slot + 1) as u32).and_then(|id| UiImage::loaded(id, display)))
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

/// Shared visible primary abilities for Hero Pick and Hero Showcase (excludes hidden
/// sub-abilities and caps at `gemdota2_ui::menu::HERO_ABILITY_SLOTS`).
pub fn hero_visible_abilities(
    def: &dotaoss_core::HeroDef,
) -> impl Iterator<Item = dotaoss_proto::AbilityId> + '_ {
    let hidden_bits = dotaoss_core::Behavior::HIDDEN.bits();
    def.abilities
        .iter()
        .copied()
        .filter(move |&ab| {
            dotaoss_core::ability_def(ab).is_some_and(|d| {
                !d.hidden
                    && dotaoss_core::ability_data(d.key)
                        .is_none_or(|ad| ad.behavior.bits() & hidden_bits == 0)
            })
        })
        .take(gemdota2_ui::menu::HERO_ABILITY_SLOTS)
}

fn hero_complexity_and_roles(boot: &BootDescriptor, key: &str) -> (u8, [u8; HeroRole::COUNT]) {
    let mut complexity = 1;
    let mut roles = [0u8; HeroRole::COUNT];
    if let Ok(idx) = boot
        .hero_meta
        .binary_search_by(|entry| entry.key.as_str().cmp(key))
    {
        let cooked = &boot.hero_meta[idx];
        complexity = cooked.complexity;
        if !cooked.role_names.is_empty() {
            let mut level_iter = cooked.role_levels.split(',');
            for name in cooked.role_names.split(',') {
                let level = level_iter
                    .next()
                    .and_then(|s| s.trim().parse::<u8>().ok())
                    .unwrap_or(1);
                if let Some(role) = HeroRole::from_kv_name(name) {
                    roles[role as usize] = level;
                }
            }
        }
    }
    (complexity, roles)
}

/// Resolve all cooked `MatchDescriptor::ability_icons` into `texture_links` (preserving existing
/// `TextureId` indices) for Dashboard's `DOTAHeroPageNewV2` ability row & tooltips.
/// Returns `None` while any ability icon texture is still `Pending`.
pub fn resolve_dashboard_ability_icons(
    pack: &Pack,
    assets: &Assets,
    match_desc: &MatchDescriptor,
    shared: &PanoramaShared,
    texture_links: &mut Vec<Link<Texture>>,
) -> Option<BTreeMap<AbilityId, UiImage>> {
    let mut seen_links: BTreeMap<Link<Texture>, (TextureId, [u16; 2])> = BTreeMap::new();
    for (idx, &link) in texture_links.iter().enumerate() {
        if let Some(id) = TextureId::new((idx + 1) as u32) {
            let display = pack
                .key(link)
                .and_then(|k| match assets.get(k) {
                    AssetState::Ready(tex) => Some(
                        tex.display()
                            .map(|v| u16::try_from(v.min(u32::from(u16::MAX))).unwrap_or(1)),
                    ),
                    _ => None,
                })
                .unwrap_or([1, 1]);
            seen_links.insert(link, (id, display));
        }
    }
    let mut ability_icons = BTreeMap::new();
    for entry in &match_desc.ability_icons {
        let img = register_ui_texture(
            pack,
            assets,
            shared,
            texture_links,
            &mut seen_links,
            entry.texture,
        )
        .ok()?;
        if let Some(img) = img {
            ability_icons.insert(AbilityId(entry.id), img);
        }
    }
    Some(ability_icons)
}

/// Mount custom original-`gemdota` `Dashboard` reusing pre-parsed `PanoramaShared`.
/// Returns `None` while any required shard is still `Pending`, `Some(None)` if absent from pack
/// or if mounting fails (incrementing `errors.menu_layout` on mount failure).
pub fn build_dashboard_with_shared(
    pack: &Pack,
    assets: &Assets,
    desc: &BootDescriptor,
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
    let mut register_texture = |link: Link<Texture>| {
        register_ui_texture(
            pack,
            assets,
            shared,
            &mut texture_links,
            &mut seen_links,
            link,
        )
    };
    let mut hero_portraits: BTreeMap<HeroId, UiImage> = BTreeMap::new();
    let mut hero_mini_icons: BTreeMap<HeroId, UiImage> = BTreeMap::new();
    for entry in &desc.hero_art {
        let id = HeroId(entry.hero_id);
        let link = entry.selection_portrait.or(entry.portrait);
        if let Some(link) = link
            && let Some(img) = register_texture(link).ok()?
        {
            hero_portraits.insert(id, img);
        }
        if let Some(link) = entry.minimap_icon
            && let Some(img) = register_texture(link).ok()?
        {
            hero_mini_icons.insert(id, img);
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
        let (complexity, roles) = hero_complexity_and_roles(desc, def.key);
        let stats = compute_hero_inspect_stats(def.id, complexity, roles);
        heroes.push(gemdota2_ui::menu::Hero {
            id: key_id,
            attribute,
            name,
            portrait: hero_portraits.get(&def.id).cloned(),
            stats,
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
    )
    .with_cache(&shared.stock_cache);
    let mut dashboard = match Dashboard::mount_with_heroes(stock, 16, &heroes) {
        Ok(mut dash) => {
            for def in &dotaoss_core::HEROES {
                let Some(ui_id) = gemdota2_ui::hud::HeroId::new(u32::from(def.id.0) + 1) else {
                    continue;
                };
                if let Some(icon) = hero_mini_icons.get(&def.id).cloned() {
                    dash.set_hero_mini_icon(ui_id, icon);
                }
                let hype = shared.locale.token(&format!("{}_hype", def.key)).ok();
                let lore = shared.locale.token(&format!("{}_bio", def.key)).ok();
                dash.set_hero_bio(ui_id, hype, lore);
            }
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
    if draw_list_has_pending_stock_images(pack, assets, &list, Some(shared)) {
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

/// Mounted standalone boot-time shader precompilation screen (`BootLoading`), relying only
/// on `Screen::Boot` Panorama assets (`dotastyles.vcss_c` + `pre_loading_screen.vcss_c`).
pub struct BuiltBootLoading {
    pub boot_loading: gemdota2_ui::menu::BootLoading,
    pub image_links: BTreeMap<String, Link<Texture>>,
}

/// Mount standalone [`gemdota2_ui::menu::BootLoading`] reusing pre-parsed [`PanoramaShared`].
/// Returns `None` while any required shard is still `Pending`, `Some(None)` if unavailable.
pub fn build_boot_loading_with_shared(
    pack: &Pack,
    assets: &Assets,
    shared: &PanoramaShared,
    viewport: [u32; 2],
    at: Instant,
    errors: &mut HydrationErrors,
) -> Option<Option<BuiltBootLoading>> {
    let vp = Viewport::new(viewport[0].max(1) as i32, viewport[1].max(1) as i32)?;
    let ui_time = UiTime::from_micros(at.nanos() / 1000);
    let saw_pending = Cell::new(false);
    let stock = Stock::new(
        DocumentId::new(5).expect("nonzero doc id"),
        vp,
        ui_time,
        &shared.index,
        Arc::clone(&shared.fonts),
        Arc::clone(&shared.locale),
        |p| read_panorama_entry_checked(pack, assets, p, &saw_pending),
    )
    .with_cache(&shared.stock_cache);
    let mut boot_loading = match gemdota2_ui::menu::BootLoading::mount(stock) {
        Ok(screen) => screen,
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
    let list = boot_loading.ui().draw_list();
    if draw_list_has_pending_stock_images(pack, assets, &list, Some(shared)) {
        return None;
    }
    let sizes_changed =
        register_ui_stock_image_sizes(pack, assets, boot_loading.ui_mut(), Some(shared));
    let list = if sizes_changed {
        boot_loading.ui().draw_list()
    } else {
        list
    };
    let mut image_links = BTreeMap::new();
    collect_stock_image_links(
        pack,
        assets,
        &list,
        &mut image_links,
        Some(boot_loading.ui_mut()),
        Some(shared),
    );
    Some(Some(BuiltBootLoading {
        boot_loading,
        image_links,
    }))
}

/// Mounted native Dota 7029 world-space overhead healthbars plus resolved hero icons,
/// `healthbar_sheet.vtex` tick UV swatch, and stock creep SVG links.
pub struct BuiltWorldBars {
    pub bars: gemdota2_ui::hud::WorldBars,
    pub hero_icons: BTreeMap<HeroId, UiImage>,
    pub tick_sheet: Option<gemdota2_ui::HealthTickSheet>,
    pub tower_sprites: Option<gemdota2_ui::hud::TowerBarSprites>,
    pub texture_links: Vec<Link<Texture>>,
    pub image_links: BTreeMap<String, Link<Texture>>,
}

/// Mount Dota 7029's native world-space overhead healthbar + marquee box document
/// (`world_bars.xml`/`world_bars.css` + stock `selection_box.vcss_c` + `healthbar_sheet.vtex`
/// + creep SVGs + hero mini-icons), reusing `PanoramaShared`.
///
/// Returns `None` while any required shard is still pending; returns `Some(None)` if the pack
/// omits HUD layouts (e.g. minimal non-HUD test packs).
pub fn build_world_bars_with_shared(
    pack: &Pack,
    assets: &Assets,
    desc: &BootDescriptor,
    shared: &PanoramaShared,
    viewport: [u32; 2],
    at: Instant,
) -> Option<Option<BuiltWorldBars>> {
    let vp = Viewport::new(viewport[0].max(1) as i32, viewport[1].max(1) as i32)?;
    let ui_time = UiTime::from_micros(at.nanos() / 1000);
    let mut texture_links: Vec<Link<Texture>> = Vec::new();
    let mut seen_links: BTreeMap<Link<Texture>, (TextureId, [u16; 2])> = BTreeMap::new();
    let mut register_texture = |link: Link<Texture>| {
        register_ui_texture(
            pack,
            assets,
            shared,
            &mut texture_links,
            &mut seen_links,
            link,
        )
    };

    let mut hero_icons: BTreeMap<HeroId, UiImage> = BTreeMap::new();
    for entry in &desc.hero_art {
        if let Some(link) = entry.minimap_icon
            && let Some(img) = register_texture(link).ok()?
        {
            hero_icons.insert(HeroId(entry.hero_id), img);
        }
    }

    let mut tick_sheet = None;
    let mut tower_sprites = None;
    if let Ok(sheet_link) = Link::<Texture>::interface_texture(
        gemdota2_assets::dota_7029_constants::WORLD_HEALTHBAR_SHEET_PATH,
    ) && let Some(sheet_key) = pack.key(sheet_link)
    {
        match assets.get(sheet_key) {
            AssetState::Pending => return None,
            AssetState::Ready(tex) => {
                if let Some(img) = register_texture(sheet_link).ok()?
                    && let gemdota2_ui::ImageSource::Texture(tex_id) = *img.source()
                {
                    let seq_cropped = |name: &str| {
                        tex.sequences()
                            .iter()
                            .find(|s| s.name == name)
                            .and_then(|s| s.frames.first())
                            .and_then(|f| f.images.first())
                            .map(|sub| sub.cropped)
                    };
                    if let Some(c) = seq_cropped(
                        gemdota2_assets::dota_7029_constants::WORLD_HEALTHBAR_TICK_SEQUENCE,
                    ) {
                        // Sample the interior midpoint of `hbuv_black` so bilinear filtering never
                        // bleeds neighboring sprites on the 2048x2048 healthbar sheet.
                        let mid_u = ((c[0] + c[2]) * 0.5).clamp(0.0, 1.0);
                        let mid_v = ((c[1] + c[3]) * 0.5).clamp(0.0, 1.0);
                        let u_q16 = (mid_u * 65536.0 + 0.5) as u32;
                        let v_q16 = (mid_v * 65536.0 + 0.5) as u32;
                        let uv = [u_q16, v_q16, u_q16, v_q16];
                        tick_sheet = Some(gemdota2_ui::HealthTickSheet {
                            texture: tex_id,
                            minor_uv_q16: uv,
                            major_uv_q16: uv,
                        });
                    }
                    let [sheet_w, sheet_h] = tex.display();
                    let seq_image = |name: &str| {
                        let c = seq_cropped(name)?;
                        let u0 = (c[0].clamp(0.0, 1.0) * 65536.0 + 0.5) as u32;
                        let v0 = (c[1].clamp(0.0, 1.0) * 65536.0 + 0.5) as u32;
                        let u1 = (c[2].clamp(0.0, 1.0) * 65536.0 + 0.5) as u32;
                        let v1 = (c[3].clamp(0.0, 1.0) * 65536.0 + 0.5) as u32;
                        let w =
                            (((c[2] - c[0]).clamp(0.0, 1.0) * sheet_w as f32 + 0.5) as u16).max(1);
                        let h =
                            (((c[3] - c[1]).clamp(0.0, 1.0) * sheet_h as f32 + 0.5) as u16).max(1);
                        UiImage::loaded_region(tex_id, [w, h], [u0, v0, u1, v1])
                    };
                    if let (Some(frame), Some(empty), Some(fill)) = (
                        seq_image(
                            gemdota2_assets::dota_7029_constants::WORLD_HEALTHBAR_FORT_BG_SEQUENCE,
                        ),
                        seq_image(
                            gemdota2_assets::dota_7029_constants::WORLD_HEALTHBAR_LARGE_EMPTY_SEQUENCE,
                        ),
                        seq_image(
                            gemdota2_assets::dota_7029_constants::WORLD_HEALTHBAR_LARGE_FULL_SEQUENCE,
                        ),
                    ) {
                        tower_sprites = Some(gemdota2_ui::hud::TowerBarSprites {
                            frame,
                            empty,
                            fill,
                        });
                    }
                }
            }
            AssetState::Missing(_) => {}
        }
    }

    let saw_pending = Cell::new(false);
    let stock = Stock::new(
        DocumentId::new(9001).expect("nonzero doc id"),
        vp,
        ui_time,
        &shared.index,
        Arc::clone(&shared.fonts),
        Arc::clone(&shared.locale),
        |p| read_panorama_entry_checked(pack, assets, p, &saw_pending),
    )
    .with_cache(&shared.stock_cache);
    let mut bars = match gemdota2_ui::hud::WorldBars::mount(stock) {
        Ok(bars) => {
            if saw_pending.get() {
                return None;
            }
            bars
        }
        Err(_) => {
            return if saw_pending.get() { None } else { Some(None) };
        }
    };

    let stock_paths = bars.ui().stock_image_paths();
    let mut any_pending_stock = false;
    for raw in &stock_paths {
        any_pending_stock |=
            stock_texture_is_pending_filtered(pack, assets, raw, Some(shared), true);
    }
    if any_pending_stock {
        return None;
    }
    if register_ui_stock_image_sizes(pack, assets, bars.ui_mut(), Some(shared)) {
        bars.ui_mut().flush();
    }
    let mut image_links = BTreeMap::new();
    for raw in &stock_paths {
        register_stock_image_link(pack, assets, raw, &mut image_links, bars.ui_mut());
    }
    Some(Some(BuiltWorldBars {
        bars,
        hero_icons,
        tick_sheet,
        tower_sprites,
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
    )
    .with_cache(&shared.stock_cache);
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
    if draw_list_has_pending_stock_images(pack, assets, &list, Some(shared)) {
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

/// Borrowed split descriptors (`BootDescriptor` + optional `MatchDescriptor`).
#[derive(Clone, Copy)]
pub struct PackDescriptors<'a> {
    pub boot: &'a BootDescriptor,
    pub match_desc: Option<&'a MatchDescriptor>,
}

/// Mount stock `SelectionScreen` reusing pre-parsed `PanoramaShared`.
/// Returns `None` while any required shard is still `Pending`, `Some(None)` if absent from pack
/// or if mounting fails (incrementing `errors.menu_layout` on mount failure).
pub fn build_selection_with_shared(
    pack: &Pack,
    assets: &Assets,
    descs: PackDescriptors<'_>,
    shared: &PanoramaShared,
    viewport: [u32; 2],
    at: Instant,
    errors: &mut HydrationErrors,
) -> Option<Option<BuiltSelection>> {
    let boot = descs.boot;
    let match_desc = descs.match_desc;
    if shared.index.path("DOTAHudPreGame").is_err() || shared.index.path("DOTAHeroGridNew").is_err()
    {
        return Some(None);
    }
    if match_desc.is_none()
        && pack
            .match_descriptor_key()
            .is_some_and(|k| matches!(assets.get(k), AssetState::Pending))
    {
        return None;
    }
    let vp = Viewport::new(viewport[0].max(1) as i32, viewport[1].max(1) as i32)?;
    let ui_time = UiTime::from_micros(at.nanos() / 1000);
    let mut texture_links: Vec<Link<Texture>> = Vec::new();
    let mut seen_links: BTreeMap<Link<Texture>, (TextureId, [u16; 2])> = BTreeMap::new();
    let mut register_texture = |link: Link<Texture>| {
        register_ui_texture(
            pack,
            assets,
            shared,
            &mut texture_links,
            &mut seen_links,
            link,
        )
    };

    let mut selection_portraits: BTreeMap<HeroId, UiImage> = BTreeMap::new();
    let mut hero_minimap_icons: BTreeMap<HeroId, UiImage> = BTreeMap::new();
    for entry in &boot.hero_art {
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
    if let Some(md) = match_desc {
        for entry in &md.ability_icons {
            if let Some(img) = register_texture(entry.texture).ok()? {
                ability_icons.insert(AbilityId(entry.id), img);
            }
        }
    }

    let saw_pending = Cell::new(false);
    let mut hero_meta: BTreeMap<HeroId, HeroMeta> = BTreeMap::new();
    let mut dota_id_to_hero: BTreeMap<u16, HeroId> = BTreeMap::new();
    let mut cooked_similars: Vec<(HeroId, &[u16])> = Vec::new();
    for def in &dotaoss_core::HEROES {
        let mut meta = HeroMeta {
            description: shared.locale.token(&format!("{}_npedesc1", def.key)).ok(),
            abilities: hero_visible_abilities(def)
                .filter_map(|ab| ability_icons.get(&ab).cloned())
                .collect(),
            ..HeroMeta::default()
        };
        let (complexity, roles) = hero_complexity_and_roles(boot, def.key);
        meta.complexity = complexity;
        meta.roles = roles;
        if let Ok(idx) = boot
            .hero_meta
            .binary_search_by(|entry| entry.key.as_str().cmp(def.key))
        {
            let cooked = &boot.hero_meta[idx];
            dota_id_to_hero.insert(cooked.dota_id, def.id);
            if !cooked.similar_dota_ids.is_empty() {
                cooked_similars.push((def.id, &cooked.similar_dota_ids));
            }
        }
        hero_meta.insert(def.id, meta);
    }
    for (hero_id, ids) in cooked_similars {
        if let Some(meta) = hero_meta.get_mut(&hero_id) {
            for (slot, &dota_id) in meta.similar.iter_mut().zip(ids) {
                *slot = dota_id_to_hero
                    .get(&dota_id)
                    .copied()
                    .and_then(|hid| hero_minimap_icons.get(&hid).cloned());
            }
        }
    }

    let stock = Stock::new(
        DocumentId::new(4).expect("nonzero doc id"),
        vp,
        ui_time,
        &shared.index,
        Arc::clone(&shared.fonts),
        Arc::clone(&shared.locale),
        |p| read_panorama_entry_checked(pack, assets, p, &saw_pending),
    )
    .with_cache(&shared.stock_cache);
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
    if draw_list_has_pending_stock_images(pack, assets, &list, Some(shared)) {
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
    descs: PackDescriptors<'_>,
    options: MenuBuildOptions,
    accept_setting: impl Fn(&str) -> bool,
) -> Option<BuiltMenu> {
    let shared = build_panorama_shared(pack, assets, descs.boot)?.ok()?;
    let mut errors = HydrationErrors::default();
    build_menu_with_shared(
        pack,
        assets,
        descs,
        &shared,
        options,
        accept_setting,
        &mut errors,
    )
}

/// Mount stock Dashboard, Settings, and SelectionScreen reusing pre-parsed `PanoramaShared`.
pub fn build_menu_with_shared(
    pack: &Pack,
    assets: &Assets,
    descs: PackDescriptors<'_>,
    shared: &PanoramaShared,
    options: MenuBuildOptions,
    accept_setting: impl Fn(&str) -> bool,
    errors: &mut HydrationErrors,
) -> Option<BuiltMenu> {
    let viewport = options.viewport;
    let at = options.at;
    let dash = build_dashboard_with_shared(pack, assets, descs.boot, shared, options, errors)?;
    let set =
        build_settings_with_shared(pack, assets, shared, viewport, at, accept_setting, errors)?;
    let sel = build_selection_with_shared(pack, assets, descs, shared, viewport, at, errors)?;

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
    register_ui_stock_image_sizes_for_paths(pack, assets, ui, &paths, shared)
}

fn register_ui_stock_image_sizes_for_paths(
    pack: &Pack,
    assets: &Assets,
    ui: &mut Ui,
    paths: &[String],
    shared: Option<&PanoramaShared>,
) -> bool {
    if paths.is_empty() {
        return false;
    }
    let cache = shared;
    let mut resolved: Vec<(String, [u16; 2])> = Vec::with_capacity(paths.len());
    let mut missed: Vec<(String, String)> = Vec::new();
    if let Some(shared) = cache
        && let Ok(dims) = shared.image_dimensions.lock()
    {
        for raw in paths {
            let norm = panorama_image_path(raw);
            if let Some(&display) = dims.get(&norm) {
                resolved.push((raw.clone(), display));
            } else {
                missed.push((raw.clone(), norm));
            }
        }
    } else {
        for raw in paths {
            let norm = panorama_image_path(raw);
            missed.push((raw.clone(), norm));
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
    {
        // Always record the link independent of current bucket arrival order so late-arriving
        // optional buckets (e.g. `UiExtras`) register identically across shard permutations.
        out.entry(norm.clone()).or_insert(link);
        if let AssetState::Ready(tex) = assets.get(key) {
            let display = texture_display_u16(tex);
            ui.register_image_size(raw, display);
            ui.register_image_size(&norm, display);
        }
    }
}

/// Every stock image that `list` paints or masks with, as often as it does.
pub fn stock_images(list: &DrawList) -> impl Iterator<Item = &Arc<str>> + Clone {
    let blurred = list.blur_layers().iter().flat_map(|layer| &layer.quads);
    list.quads().iter().chain(blurred).flat_map(|quad| {
        let painted = match &quad.source {
            DrawSource::Image(gemdota2_ui::ImageSource::Stock(raw)) => Some(raw),
            _ => None,
        };
        let mask = quad.opacity_mask.as_ref().map(|(path, _, _)| path);
        painted.into_iter().chain(mask)
    })
}

pub(crate) fn count_pending_stock_images(
    pack: &Pack,
    assets: &Assets,
    list: &DrawList,
    shared: Option<&PanoramaShared>,
) -> usize {
    stock_images(list)
        .filter(|raw| stock_texture_is_pending(pack, assets, raw, shared))
        .count()
}

fn draw_list_has_pending_stock_images(
    pack: &Pack,
    assets: &Assets,
    list: &DrawList,
    shared: Option<&PanoramaShared>,
) -> bool {
    count_pending_stock_images(pack, assets, list, shared) > 0
}

pub fn collect_stock_image_links(
    pack: &Pack,
    assets: &Assets,
    list: &DrawList,
    out: &mut BTreeMap<String, Link<Texture>>,
    ui: Option<&mut Ui>,
    shared: Option<&PanoramaShared>,
) -> bool {
    collect_image_links(pack, assets, stock_images(list), out, ui, shared) == Some(true)
}

/// Link every one of `images` that the pack holds and tell `ui` its size. Returns whether that told
/// anything new, or `None` while any of them is still to load.
pub fn collect_image_links<'a>(
    pack: &Pack,
    assets: &Assets,
    images: impl Iterator<Item = &'a Arc<str>> + Clone,
    out: &mut BTreeMap<String, Link<Texture>>,
    ui: Option<&mut Ui>,
    shared: Option<&PanoramaShared>,
) -> Option<bool> {
    let mut pending = 0_usize;
    for raw in images.clone() {
        pending += usize::from(stock_texture_is_pending(pack, assets, raw, shared));
    }
    if pending > 0 {
        return None;
    }
    let before = out.len();
    let cache = (assets.census().pending == 0).then_some(shared).flatten();
    let mut dims: Vec<(&str, [u16; 2])> = Vec::new();
    let mut newly_cached: Vec<(String, [u16; 2])> = Vec::new();
    for raw in images {
        let norm = panorama_image_path(raw);
        if let Ok(link) = Link::<Texture>::interface_texture(&norm)
            && let Some(key) = pack.key(link)
            && let AssetState::Ready(tex) = assets.get(key)
        {
            let display = texture_display_u16(tex);
            dims.push((raw, display));
            newly_cached.push((norm.clone(), display));
            out.entry(norm).or_insert(link);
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
    Some(out.len() != before || sizes_changed)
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

/// Resolve and cache `CompiledAudio` (`Catalog` + `Bindings`) as soon as `SoundBank` is `Ready`,
/// independent of `SourceSound` clip residency. Returns `None` only while `SoundBank` is `Pending`.
pub fn resolve_compiled_audio(
    hydrated: &mut Hydrated,
    pack: &Pack,
    assets: &Assets,
    desc: &BootDescriptor,
) -> Option<Option<Arc<CompiledAudio>>> {
    if hydrated.compiled_audio_attempted {
        return Some(hydrated.compiled_audio.clone());
    }
    let cached_hit = if assets.census().pending == 0 {
        hydrated
            .cache_for(pack)
            .and_then(|cache| cache.state.lock().ok()?.audio.clone())
    } else {
        None
    };
    let (compiled, local_errors) = match cached_hit {
        Some(hit) => hit,
        None => {
            let pair = compile_audio_from_pack(pack, assets, desc)?;
            if assets.census().pending == 0
                && let Some(cache) = hydrated.cache_for(pack)
                && let Ok(mut state) = cache.state.lock()
            {
                state.audio = Some(pair.clone());
            }
            pair
        }
    };
    hydrated.errors.merge(local_errors);
    hydrated.compiled_audio = compiled.clone();
    hydrated.compiled_audio_attempted = true;
    Some(compiled)
}

fn compile_audio_from_pack(
    pack: &Pack,
    assets: &Assets,
    desc: &BootDescriptor,
) -> Option<(Option<Arc<CompiledAudio>>, HydrationErrors)> {
    let mut local_errors = HydrationErrors::default();
    let Some(bank_link) = desc.sound_bank else {
        return Some((None, local_errors));
    };
    let Some(bank_key) = pack.key(bank_link) else {
        local_errors.audio_manifest = local_errors.audio_manifest.saturating_add(1);
        return Some((None, local_errors));
    };
    let bank_asset = match assets.get(bank_key) {
        AssetState::Ready(asset) => asset,
        AssetState::Pending => return None,
        AssetState::Missing(_) => {
            local_errors.audio_manifest = local_errors.audio_manifest.saturating_add(1);
            return Some((None, local_errors));
        }
    };
    let bank = match AudioSoundBank::decode(&bank_asset.bytes) {
        Ok(bank) => bank,
        Err(_) => {
            local_errors.audio_manifest = local_errors.audio_manifest.saturating_add(1);
            return Some((None, local_errors));
        }
    };
    Some((
        Some(Arc::new(CompiledAudio {
            catalog: bank.catalog,
            bindings: Arc::new(bank.bindings),
            ambience: Arc::new(bank.ambience),
            phonemes: Arc::new(bank.phonemes),
            errors: local_errors,
        })),
        local_errors,
    ))
}

/// Errors produced when resolving or decoding a `.vsnd_c` audio clip from the mounted pack.
#[derive(Debug, thiserror::Error)]
pub enum AudioClipError {
    #[error("invalid sound path {path}: {source}")]
    InvalidPath {
        path: String,
        #[source]
        source: gemdota2_assets::Error,
    },
    #[error("missing sound link {path}")]
    MissingLink { path: String },
    #[error("missing sound asset {path}")]
    MissingAsset { path: String },
}

/// The link of a clip by the path its catalogue names.
pub(crate) fn sound_link(path: &str) -> Result<Link<SourceSound>, gemdota2_assets::Error> {
    Link::<SourceSound>::sound(path).or_else(|_| Link::<SourceSound>::sound_file(path))
}

/// The cooked bytes of one `.vsnd_c` clip, for a cue that needs it now.
/// Returns `Ok(None)` ONLY when the clip shard is still `Pending`; returns `Err` when the clip
/// is absent from the pack or marked `Missing`.
pub fn audio_clip_bytes<'a>(
    pack: &Pack,
    assets: &'a Assets,
    path: &str,
) -> Result<Option<&'a [u8]>, AudioClipError> {
    let link = sound_link(path).map_err(|source| AudioClipError::InvalidPath {
        path: path.to_owned(),
        source,
    })?;
    let key = pack.key(link).ok_or_else(|| AudioClipError::MissingLink {
        path: path.to_owned(),
    })?;
    match assets.get(key) {
        AssetState::Ready(sound) => Ok(Some(&sound.bytes)),
        AssetState::Pending => Ok(None),
        AssetState::Missing(_) => Err(AudioClipError::MissingAsset {
            path: path.to_owned(),
        }),
    }
}

/// How far one speaker's voice bank has come.
pub enum Voice {
    /// This pack has no bank of the speaker.
    Absent,
    Pending,
    Broken,
    Ready(VoiceBank),
}

pub fn voice_bank(pack: &Pack, assets: &Assets, speaker: &str) -> Voice {
    let link = Link::<gemdota2_assets::SoundBank>::voice(speaker);
    let Some(key) = link.ok().and_then(|link| pack.key(link)) else {
        return Voice::Absent;
    };
    match assets.get(key) {
        AssetState::Ready(bank) => {
            VoiceBank::decode(&bank.bytes).map_or(Voice::Broken, Voice::Ready)
        }
        AssetState::Pending => Voice::Pending,
        AssetState::Missing(_) => Voice::Broken,
    }
}

/// Instantiate `Routing`, `Media`, and `Soundtrack` directly from pre-decoded `CompiledAudio`
/// without blocking on `SourceSound` clip shards (clips decode lazily on demand).
pub fn instantiate_audio(
    compiled: &CompiledAudio,
    init: AudioInit,
) -> Option<(Arc<Routing>, Media, Soundtrack)> {
    let shared_routing = compiled.catalog.routing().clone();
    let media = crate::audio::media();
    let mut soundtrack = Soundtrack::new(
        Arc::clone(&compiled.catalog),
        init.epoch,
        init.perspective,
        init.seed,
        init.rate,
        init.game_tick,
    );
    soundtrack.bind(&compiled.bindings).ok()?;
    soundtrack.set_ambience(Arc::clone(&compiled.ambience));
    soundtrack.set_phonemes(Arc::clone(&compiled.phonemes));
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
        let mut decoded = Decoded::read(&resource).map_err(|e| e.to_string())?;
        if let Some(snap_path) = decoded.system.snapshot_file.clone()
            && let Ok(snap_link) =
                Link::<gemdota2_assets::SourceSnapshot>::source_snapshot(&snap_path)
            && let Some(snap_key) = self.pack.key(snap_link)
        {
            match self.assets.get(snap_key) {
                AssetState::Ready(snap_src) => {
                    if let Ok(snap_res) = heatel::Resource::parse(&snap_src.bytes) {
                        decoded.system.snapshot = heatel::particle::Snapshot::read(&snap_res).ok();
                    }
                }
                AssetState::Pending => {
                    self.saw_pending.set(true);
                    return Err(format!("snapshot pending {snap_path}"));
                }
                AssetState::Missing(_) => {}
            }
        }
        Ok(decoded)
    }

    fn resolve(&self, kind: AssetKind, path: &str) -> Option<AssetId> {
        match kind {
            AssetKind::Material => {
                let link = Link::<gemdota2_assets::Material>::material(path, Class::Hero).ok()?;
                let key = self.pack.key(link)?;
                match self.assets.surface(self.pack, key) {
                    AssetState::Ready(_) => {}
                    AssetState::Pending => {
                        self.saw_pending.set(true);
                        return None;
                    }
                    AssetState::Missing(_) => return None,
                }
            }
            _ => {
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
            }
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
    desc: &MatchDescriptor,
    compiled: &mut BTreeMap<AbilityId, Arc<SystemDefinition>>,
    textures_out: &mut BTreeSet<Link<Texture>>,
) -> bool {
    compile_ability_particles_scoped(pack, assets, desc, None, compiled, textures_out)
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
    if set.snapshots.iter().any(|&snap_link| {
        pack.key(snap_link)
            .is_some_and(|key| matches!(assets.get(key), AssetState::Pending))
    }) {
        return (None, true);
    }
    if set.textures.iter().any(|&tex_link| {
        pack.key(tex_link)
            .is_some_and(|key| matches!(assets.get(key), AssetState::Pending))
    }) {
        return (None, true);
    }
    for &mat_link in &set.materials {
        if let Some(key) = pack.key(mat_link)
            && matches!(assets.surface(pack, key), AssetState::Pending)
        {
            return (None, true);
        }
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
    for &mat_link in &set.materials {
        if let Some(key) = pack.key(mat_link)
            && let AssetState::Ready(material) = assets.surface(pack, key)
            && let Some(tex_link) = material.texture("g_tColor")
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

/// Compile cooked ability `ParticleSet`s strictly for `allowed_abilities` (or all abilities
/// when `None`), avoiding compiling all 715 heroes' abilities up front in Demo/Match.
pub fn compile_ability_particles_scoped(
    pack: &Pack,
    assets: &Assets,
    desc: &MatchDescriptor,
    allowed_abilities: Option<&BTreeSet<AbilityId>>,
    compiled: &mut BTreeMap<AbilityId, Arc<SystemDefinition>>,
    textures_out: &mut BTreeSet<Link<Texture>>,
) -> bool {
    if allowed_abilities.is_some_and(BTreeSet::is_empty) {
        return false;
    }
    let ability_by_key: BTreeMap<&'static str, AbilityId> = dotaoss_core::ABILITIES
        .iter()
        .filter(|def| {
            !def.retired
                && !def.key.is_empty()
                && allowed_abilities.is_none_or(|allowed| allowed.contains(&def.id))
        })
        .map(|def| (def.key, def.id))
        .collect();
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
    any_pending
}

/// Compile cooked per-template auto-attack `ProjectileModel` `.vpcf` particle sets strictly for
/// `allowed_units` (or all unit combat metadata when `None`).
pub fn compile_unit_projectiles_scoped(
    pack: &Pack,
    assets: &Assets,
    desc: &MatchDescriptor,
    allowed_units: Option<&BTreeSet<&str>>,
    compiled: &mut BTreeMap<String, Arc<SystemDefinition>>,
    textures_out: &mut BTreeSet<Link<Texture>>,
) -> bool {
    if allowed_units.is_some_and(BTreeSet::is_empty) {
        return false;
    }
    let mut any_pending = false;
    for meta in &desc.unit_combat_meta {
        if allowed_units.is_some_and(|allowed| !allowed.contains(meta.name.as_str())) {
            continue;
        }
        let (Some(path), Some(set)) = (meta.projectile_path.as_deref(), meta.projectile_set) else {
            continue;
        };
        if compiled.contains_key(&meta.name) {
            continue;
        }
        let (def, pending) = compile_particle_set(pack, assets, path, set, textures_out);
        if pending {
            any_pending = true;
            continue;
        }
        if let Some(def) = def {
            compiled.insert(meta.name.clone(), def);
        }
    }
    any_pending
}

/// Compile cooked Dota 7029 world selection & hover ring `.vpcf` particle sets from
/// `MatchDescriptor::selection_particles`, keyed by canonical uncompiled path (`particles/.../*.vpcf`).
pub fn compile_selection_particles(
    pack: &Pack,
    assets: &Assets,
    desc: &MatchDescriptor,
    compiled: &mut BTreeMap<String, Arc<SystemDefinition>>,
    textures_out: &mut BTreeSet<Link<Texture>>,
) -> bool {
    let mut any_pending = false;
    for entry in &desc.selection_particles {
        let key = entry
            .path
            .strip_suffix("_c")
            .unwrap_or(&entry.path)
            .to_owned();
        if compiled.contains_key(&key) {
            continue;
        }
        let (def, pending) =
            compile_particle_set(pack, assets, &entry.path, entry.set, textures_out);
        if pending {
            any_pending = true;
            continue;
        }
        if let Some(def) = def {
            compiled.insert(key, def);
        }
    }
    any_pending
}

impl Hydrated {
    /// Hydration error totals including lazy animation clip decode failures (`errors.rig`).
    #[must_use]
    pub fn total_errors(&self) -> HydrationErrors {
        let mut errors = self.errors;
        let lazy_clip_errors = self
            .sequence_graphs
            .values()
            .flatten()
            .map(|graph| graph.lazy_decode_errors())
            .fold(0_u32, u32::saturating_add);
        errors.rig = errors.rig.saturating_add(lazy_clip_errors);
        errors
    }
}

fn resolve_hero_demo_addon_event(
    addon: &gemdota2_assets::HeroDemoAddon,
    ctx: gemdota2_engine::api::DemoContext,
    event: &str,
    arg_kind: gemdota2_assets::HeroDemoArgKind,
    literal_arg: Option<&str>,
) -> gemdota2_engine::api::ResolvedDemoEvent {
    let handler = addon.handlers.iter().find(|h| h.event == event);
    let owned_arg: Option<String> = match arg_kind {
        gemdota2_assets::HeroDemoArgKind::None => literal_arg.map(str::to_owned),
        gemdota2_assets::HeroDemoArgKind::SelectedHeroIdFacet => {
            ctx.spawn_hero.map(|h| format!("{}:0", h.0))
        }
        gemdota2_assets::HeroDemoArgKind::SelectedHeroKey => ctx
            .spawn_hero
            .and_then(dotaoss_core::hero_def)
            .map(|def| def.key.to_owned()),
        gemdota2_assets::HeroDemoArgKind::SelectedEntity
        | gemdota2_assets::HeroDemoArgKind::SelectedNonOwnEntity => Some(String::from("0")),
    };
    let empty: [String; 0] = [];
    let effect = dotaoss_client::hero_demo::AddonEffect {
        event,
        calls: handler.map_or(&empty[..], |h| h.calls.as_slice()),
        strings: handler.map_or(&empty[..], |h| h.strings.as_slice()),
        constants: handler.map_or(&empty[..], |h| h.constants.as_slice()),
        other_team: handler.and_then(|h| h.other_team),
        argument: owned_arg.as_deref(),
    };
    let demo_state = dotaoss_client::hero_demo::DemoState {
        cheats: ctx.cheats,
        night: ctx.night,
        invulnerable: ctx.invulnerable,
        hero_at: ctx.hero_at,
    };
    let cheats = dotaoss_client::hero_demo::hero_demo_cheats(&effect, &demo_state);
    let host_command =
        dotaoss_client::hero_demo::hero_demo_host_command(&effect).map(|cmd| match cmd {
            dotaoss_client::hero_demo::HostCommand::Pause => {
                gemdota2_engine::api::DemoHostCommand::Pause
            }
            dotaoss_client::hero_demo::HostCommand::Disconnect => {
                gemdota2_engine::api::DemoHostCommand::Disconnect
            }
        });
    let switch_state = dotaoss_client::hero_demo::hero_demo_switch(&effect, &demo_state);
    let acts_on_entity = dotaoss_client::hero_demo::hero_demo_acts_on_entity(&effect);

    // Hide CreateUnitByName controls whose fixed target unit has no dotaoss registry template row
    // (cannot render a 3D mesh until dotaoss registers the template).
    let missing_unit_template = effect.argument.is_none()
        && effect.calls.iter().any(|c| c == "CreateUnitByName")
        && !effect
            .strings
            .iter()
            .any(|s| dotaoss_proto::UnitTemplateId::of_key(s).is_some());
    let supported = (!cheats.is_empty() || host_command.is_some()) && !missing_unit_template;
    gemdota2_engine::api::ResolvedDemoEvent {
        supported,
        cheats,
        host_command,
        switch_state,
        acts_on_entity,
    }
}

#[cfg(test)]
#[path = "../../../gemdota2_testkit/src/synthetic_vmdl.rs"]
mod synthetic_vmdl;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hydrated_total_errors_increments_errors_rig_on_lazy_clip_256_mib_overflow() {
        let bytes = super::synthetic_vmdl::synthetic_multi_clip_vmdl(9);
        let res = heatel::Resource::parse(&bytes).expect("parse synthetic VMDL");
        let graph = Arc::new(gemdota2_anim::SequenceGraph::read_lazy(&res).expect("read_lazy"));

        let mut hydrated = Hydrated::default();
        let dummy_link = Link::<SourceModel>::from_digest([0xAB; 16]);
        hydrated
            .sequence_graphs
            .insert(dummy_link, Some(Arc::clone(&graph)));
        assert_eq!(hydrated.total_errors().rig, 0);

        let decoded_count = graph.clips().count();
        assert_eq!(
            decoded_count, 8,
            "8 of 9 ~30.5 MiB clips fit in the 256 MiB aggregate cap; 9th must fail"
        );
        assert_eq!(
            hydrated.total_errors().rig,
            1,
            "9th clip 256 MiB aggregate cap failure must increment errors.rig"
        );
    }
}
