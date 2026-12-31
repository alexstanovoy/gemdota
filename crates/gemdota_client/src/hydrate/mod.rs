//! Isolated pack-payload decoding and derived presentation caches watching
//! `ClientApp::residency_version()`.
//!
//! This module is the ONLY decoder boundary allowed to invoke `heatel::*`,
//! `read_layout`, or `SequenceGraph::read` inside `client`/`present`/`render`/`draw`/`native`/`web` (G26).
mod face;

use crate::{effects::lay_reach, face::Piece, overlay_pages::OverlayPageRegistry};
use dotaoss_proto::{AbilityId, HeroId, ItemId, UnitTemplateId};
pub(crate) use face::learn_face;
use gemdota_anim::{BonePose, Rotation, SequenceGraph};
use gemdota_assets::{
    Asset, AssetState, Assets, BodyPlace, BodyPoint, BootDescriptor, HeightField, Link, MapFrame,
    MatchDescriptor, MinimapIcon, Model, NamedParticle, Pack, Scale, SourceModel, SourcePanorama,
    SourceParticle, SourceSound, Texture, World,
    constants::SELECTION_HITBOX_SETS,
    model::Lod,
    texture::{Class, Role},
    world::WorldLighting,
};
use gemdota_audio::{
    Bindings, Catalog, Epoch as AudioEpoch, MapAmbience, Media, Perspective as AudioPerspective,
    Phonemes, Routing, Seed, SoundBank as AudioSoundBank, VoiceBank,
};
use gemdota_draw::{
    Blend, DecalShape, MAX_ROPE_PIECES, PageId, RopeShape, SheetPlayback, SheetRate, SpriteDraw,
    SpriteLook, SpriteOrientation, SpriteShape, TextureLayer, TextureMix, TrailShape,
    VisibilityProxy,
};
use gemdota_engine::api::{
    HeroMeta, Instant, ItemFaces, MatchHud, MinimapIcons, PaintRegion, PickMesh, SelectionScreen,
    Soundtrack, TickRate, compute_hero_inspect_stats,
};
use gemdota_particles::{
    CpIndex, Hitbox, ModelParts, Pick, Quat, Vec3,
    bridge::{self, AssetId, AssetKind, Decoded, Resources},
    turn_by,
};
use gemdota_ui::{
    DocumentId, Fonts, Image as UiImage, LayoutIndex, Locale, Stock, TextureId, Ui, UiTime,
    Viewport,
    draw::{DrawList, Source as DrawSource},
    hud::Hud,
    menu::{Dashboard, HeroRole, MAX_LOBBY_ROWS, Settings},
};
use heatel::particle::{self as source, FloatInput};
use std::{
    cell::{Cell, RefCell},
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, Mutex},
};

mod parts;
pub use parts::{ParticleTree, SystemPaint, SystemSprite};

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
    pub stock_cache: Arc<gemdota_ui::StockCache>,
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
    pub ready_check_hydrated: bool,
    pub settings_hydrated: bool,
    pub selection_hydrated: bool,
    pub hud_attempt_version: Option<u64>,
    pub world_bars_attempt_version: Option<u64>,
    pub boot_loading_attempt_version: Option<u64>,
    pub dashboard_attempt_version: Option<u64>,
    pub ready_check_attempt_version: Option<u64>,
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
    pub(crate) faces: BTreeMap<Link<Model>, Arc<[Piece]>>,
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
    /// Those of them that the interface draws with, whatever match is on.
    pub(crate) interface_textures: BTreeSet<Link<Texture>>,
    /// What status effects paint bodies with, which is read anew whenever one does.
    pub(crate) status_pictures: BTreeSet<Link<Texture>>,
    pub particle_models: BTreeSet<ParticleModel>,
}

impl Hydrated {
    /// Take the pictures of an effect that the interface plays for its own.
    pub(crate) fn keep_for_interface(&mut self, tree: &ParticleTree) {
        let textures = tree.textures();
        let textures = textures.filter(|link| self.particle_textures.contains(link));
        self.interface_textures.extend(textures);
    }

    /// Requests the textures that a screen has turned out to need, until they are there.
    pub fn await_ui_textures(&mut self, pack: &Pack, assets: &Assets) {
        let Some(shared) = self.panorama_shared.clone() else {
            return;
        };
        let is_pending = |link: Link<Texture>| {
            let key = pack.key(link);
            key.is_some_and(|key| matches!(assets.get(key), AssetState::Pending))
        };
        let wanted = shared.take_pending_textures().into_iter();
        let mut is_new = false;
        for link in wanted.filter(|&link| is_pending(link)) {
            is_new |= self.pending_ui_textures.insert(link);
        }
        self.pending_ui_textures.retain(|&link| is_pending(link));
        if is_new {
            self.bump_hud_links_rev();
        }
    }

    pub fn cache_for(&self, pack: &Pack) -> Option<&HydrationCache> {
        self.shared_cache
            .as_deref()
            .filter(|cache| cache.graph == pack.graph())
    }

    pub fn bump_hud_links_rev(&mut self) {
        self.hud_links_rev = self.hud_links_rev.wrapping_add(1);
    }
}

fn in_shape(mut graph: SequenceGraph, model: &Model) -> Option<SequenceGraph> {
    let bones = model.cloth.iter().flat_map(|cloth| &cloth.settled);
    let moves = bones.map(|settled| {
        let moved = BonePose {
            translation: settled.position.map(i64::from),
            rotation: Rotation::from_bits(settled.rotation)?,
            ..BonePose::IDENTITY
        };
        Some((usize::from(settled.bone), moved))
    });
    let moves = moves.collect::<Option<Vec<_>>>()?;
    graph.settle(moves).ok()?;
    Some(graph)
}

/// Decode and cache the `SequenceGraph` of a model by its content-addressed `Link<SourceModel>`.
/// Returns `None` without caching while the `SourceModel` is still `Pending`.
pub fn sequence_graph(
    hydrated: &mut Hydrated,
    pack: &Pack,
    assets: &Assets,
    model: &Model,
) -> Option<Arc<SequenceGraph>> {
    let source = model.source?;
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
        .and_then(|graph| in_shape(graph, model))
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

/// The boxes particles cover a body with, each in the space of its bone, at the size the model
/// is usually drawn, with the set it is in: the whole body, the hands or the feet. None when it has
/// none.
#[must_use]
pub fn hitboxes(
    model: &Model,
    graph: &SequenceGraph,
    lod: Lod,
    scale: f32,
) -> Option<crate::cast::BodyBoxes> {
    let boxes = model
        .visible(lod, model.default_mask)
        .flat_map(|mesh| &mesh.hitboxes)
        .filter_map(|hit| {
            let [min, max] = hit
                .ordered_corners()
                .map(|corner| Vec3::from_array(corner.map(|v| v as f32 / 65536.0)) * scale);
            let bone = u16::try_from(graph.bone(&hit.bone)?.index()).ok()?;
            Some((hit.set.as_str().into(), Hitbox { bone, min, max }))
        });
    crate::cast::BodyBoxes::new(boxes.collect())
}

/// Build or fetch a cached `PickMesh` for `(template, appearance.base.model, scale_q16)`.
pub fn pick_mesh(
    hydrated: &Hydrated,
    pack: &Pack,
    (template, link, scale): (UnitTemplateId, Link<Model>, Scale),
    model: &Model,
    graph: &SequenceGraph,
    lod: Lod,
) -> Option<PickMesh> {
    let scale_q16 = scale.q16();
    let cache_key = (template, link, scale_q16);
    if let Some(cache) = hydrated.cache_for(pack)
        && let Ok(state) = cache.state.lock()
        && let Some(cached) = state.pick_meshes.get(&cache_key)
    {
        return cached.clone();
    }
    let mask = model.default_mask;
    let built = SELECTION_HITBOX_SETS
        .iter()
        .copied()
        .chain(std::iter::once("select_high"))
        .find_map(|set| {
            PickMesh::from_model(template, scale_q16, model, graph, lod, mask, set).ok()
        });
    if let Some(cache) = hydrated.cache_for(pack)
        && let Ok(mut state) = cache.state.lock()
    {
        state.pick_meshes.insert(cache_key, built.clone());
    }
    built
}

/// Straight pieces a rope is cut into between two particles when its bounds leave the choice.
const ROPE_PIECES: u8 = 4;

/// How one renderer of a particle system draws its particles.
#[derive(Clone, Copy, Debug)]
pub struct RendererSprite<'a> {
    pub texture: &'a str,
    pub layer: Option<&'a str>,
    /// Everything but the pages, which the presenter resolves from the textures.
    pub draw: SpriteDraw,
}

/// The link of a texture a particle renderer names. An effect draws with assets of one class.
#[must_use]
pub fn particle_texture(path: &str, class: Class) -> Option<Link<Texture>> {
    Link::<Texture>::texture(path, class, Role::Colour).ok()
}

/// A model particles draw.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct ParticleModel {
    pub link: Link<Model>,
    /// What all of it is drawn with instead of its own materials.
    pub material: Option<Link<gemdota_assets::Material>>,
    /// None stands for a number each particle has its own of.
    pub parts: ModelParts<Option<u32>>,
    /// It is under what effects lay on the ground.
    pub is_laid: bool,
}

impl ParticleModel {
    /// Every mask of mesh groups its particles may show. One that each particle holds for itself
    /// is not known before.
    #[must_use]
    pub fn masks(&self, model: &Model) -> BTreeSet<u64> {
        // No body group has more choices than the model has mesh groups.
        let all = 0..(model.groups.len() as u32).max(1);
        let numbers = |one: Option<u32>| one.map_or(all.clone(), |one| one..one.saturating_add(1));
        let picks: Vec<_> = match self.parts {
            ModelParts::Choice { group, choice } => numbers(group)
                .flat_map(|group| numbers(choice).map(move |choice| (group, choice)))
                .map(|(group, choice)| ModelParts::Choice { group, choice })
                .collect(),
            ModelParts::MeshGroup(index) => numbers(index).map(ModelParts::MeshGroup).collect(),
            ModelParts::Mask(mask) => mask.map(ModelParts::Mask).into_iter().collect(),
        };
        let shown = picks
            .into_iter()
            .filter_map(|pick| mesh_groups(model, pick));
        shown.collect()
    }
}

/// The mask of the mesh groups a particle that picked these parts shows of its model. None when
/// they are empty.
#[must_use]
pub fn mesh_groups(model: &Model, parts: ModelParts<u32>) -> Option<u64> {
    let usual = model.default_mask;
    let mask = match parts {
        ModelParts::Choice { group, choice } => model.with_choice(usual, group, choice),
        ModelParts::MeshGroup(index) => model.with_mesh_group(usual, index),
        ModelParts::Mask(mask) => u64::from(mask),
    };
    model.shows(mask).then_some(mask)
}

/// A model and the material that covers it, by their slots in the tree's asset table.
pub type ModelSlots = (AssetId, Option<AssetId>);

/// The models a renderer may draw.
pub fn renderer_models(
    renderer: &gemdota_particles::Renderer,
    class: Class,
) -> impl Iterator<Item = (ModelSlots, ParticleModel)> {
    let (paths, cover) = match &renderer.class {
        source::Renderer::Models(models) => (
            models.models.as_slice(),
            models.override_material.as_deref(),
        ),
        _ => (&[][..], None),
    };
    let cover_slot = renderer.override_material();
    let material = cover.and_then(|path| Link::material(path, class).ok());
    let slots = renderer
        .assets
        .iter()
        .filter(|(kind, _)| *kind == AssetKind::Model);
    let parts = renderer.extras.parts.map(Pick::always);
    paths
        .iter()
        .zip(slots)
        .filter_map(move |((path, _), &(_, id))| {
            let link = Link::<Model>::model(path, class).ok()?;
            let model = ParticleModel {
                link,
                material,
                parts,
                is_laid: renderer.extras.among_siblings,
            };
            Some(((id, cover_slot), model))
        })
}

/// The value of an input the renderer reads once a draw. Those that vary take their mean.
fn settled(input: &FloatInput, absent: f32) -> f32 {
    match *input {
        FloatInput::Literal(v) if v.is_finite() => v,
        FloatInput::Random { min, max, .. } if (min + max).is_finite() => (min + max) * 0.5,
        _ => absent,
    }
}

fn settled_scale(input: &FloatInput) -> f32 {
    settled(input, 1.0).max(0.0)
}

fn settled_tint(input: &source::VectorInput) -> Vec3 {
    match *input {
        source::VectorInput::Literal(v) if v.iter().all(|c| c.is_finite()) => Vec3::from_array(v),
        _ => Vec3::ONE,
    }
}

/// The draw of a `C_OP_RenderProjected` decal, whose cooked `.vmat_c` names its texture and blend.
pub fn projected_renderer_sprite(
    renderer: &gemdota_particles::Renderer,
    class: Class,
    pack: &Pack,
    assets: &Assets,
) -> Option<(Link<Texture>, SpriteDraw)> {
    let source::Renderer::Projected(projected) = &renderer.class else {
        return None;
    };
    let mat_path = projected.materials.first()?;
    let mat_link = Link::<gemdota_assets::Material>::material(mat_path, class).ok()?;
    let mat_key = pack.key(mat_link)?;
    let AssetState::Ready(material) = assets.surface(pack, mat_key) else {
        return None;
    };
    let texture = material.texture("g_tColor")?;
    let flag = |name| material.flag(name).unwrap_or(false);
    let blend = if flag("F_MOD_2X") {
        Blend::Mod2x
    } else if flag("F_ADDITIVE_BLENDING") {
        Blend::Additive
    } else {
        Blend::Alpha
    };
    let both = |names: [&str; 2]| match names.map(|name| material.scalar(name)) {
        [Some(first), Some(second)] => Some([first, second]),
        _ => None,
    };
    let slope = both(["g_flAlphaRange", "g_flSolidRange"]).filter(|_| flag("F_SLOPED"));
    // The stock shader shows a band of opacity about a middle that each particle tells. Its other
    // kind of falloff takes away only what is less opaque.
    let falloff = material.int("F_FALLOFF").unwrap_or(0);
    let rim = both(["g_flFalloffRange", "g_flFalloffFinal"]).filter(|_| falloff != 0);
    let overbright = material.scalar("g_flOverbrightFactor").unwrap_or(1.0);
    Some((
        texture,
        SpriteDraw {
            blend,
            look: SpriteLook {
                shape: if projected.orient_to_normal {
                    SpriteShape::Card
                } else {
                    SpriteShape::Decal(DecalShape {
                        reach: projected.projection_depth,
                        slope,
                        rim,
                        keeps_opaque: falloff == 2,
                    })
                },
                color_scale: settled_tint(&projected.look.color_scale).to_array(),
                gamma_colors: true,
                projected: true,
                ..SpriteLook::default()
            },
            orientation: if projected.orient_to_normal {
                SpriteOrientation::ParticleNormal
            } else {
                SpriteOrientation::WorldZ
            },
            uv: if projected.flip_horizontal {
                [1.0, 0.0, 0.0, 1.0]
            } else {
                [0.0, 0.0, 1.0, 1.0]
            },
            overbright: settled_scale(&projected.look.overbright) * overbright,
            radius_scale: settled_scale(&projected.look.radius_scale),
            alpha_scale: settled_scale(&projected.look.alpha_scale),
            ..SpriteDraw::default()
        },
    ))
}

/// The draw of a sprite, trail or rope renderer. None for a normal map that bends the view, which
/// the colour pass has no use for.
pub fn renderer_sprite(renderer: &gemdota_particles::Renderer) -> Option<RendererSprite<'_>> {
    let (look, shape, limits) = match &renderer.class {
        source::Renderer::Sprites(sprites) => (
            &sprites.look,
            SpriteShape::Card,
            Some([
                settled(&sprites.min_size, 0.0),
                settled(&sprites.start_fade_size, f32::MAX),
                settled(&sprites.end_fade_size, f32::MAX),
                settled(&sprites.max_size, f32::MAX),
            ]),
        ),
        source::Renderer::Trails(trails) => (
            &trails.look,
            SpriteShape::Trail(trail_shape(renderer, trails)),
            None,
        ),
        source::Renderer::Ropes(ropes) => (
            &ropes.look,
            SpriteShape::Rope(rope_shape(renderer, ropes)),
            None,
        ),
        _ => return None,
    };
    let texture = look.texture.as_deref()?;
    let mut color_scale = settled_tint(&look.color_scale);
    if let SpriteShape::Trail(_) = shape {
        color_scale *= renderer.extras.head_color;
    }
    let layer = look.layers.first();
    let [zoom, layer_zoom] = renderer.extras.zoom;
    Some(RendererSprite {
        texture,
        layer: layer.map(|layer| layer.texture.as_str()),
        draw: SpriteDraw {
            blend: sprite_blend(look.blend),
            orientation: gemdota_particles::sprite_orientation(look.orientation),
            overbright: settled_scale(&look.overbright),
            radius_scale: settled_scale(&look.radius_scale),
            alpha_scale: settled_scale(&look.alpha_scale),
            look: SpriteLook {
                shape,
                color_scale: color_scale.to_array(),
                add_self: settled(&look.add_self, 0.0),
                saturate: look.saturate,
                gamma_colors: look.gamma_vertex_colors,
                projected: false,
                lit: renderer.extras.lit,
                ignore_depth: look.no_depth_test,
                bloom_only: renderer.extras.bloom_only,
                bend: renderer.extras.refraction,
                feather: feather(
                    look.feathering,
                    [&look.feathering_min_distance, &look.feathering_max_distance],
                ),
                depth_bias: settled(&look.depth_bias, 0.0) + renderer.extras.camera_bias,
                playback: SheetPlayback {
                    rate: if look.animate_in_fps {
                        SheetRate::Frames(look.animation_rate)
                    } else {
                        SheetRate::Sequences(look.animation_rate)
                    },
                    blend_frames: look.blend_frames,
                },
                size_limits: limits,
                visibility: renderer.extras.visibility.map(|inputs| VisibilityProxy {
                    center: [0.0; 3],
                    radius: inputs.radius,
                    strength: inputs.strength,
                    alpha: inputs.alpha,
                    size: inputs.size,
                }),
                base: texture_mix(look.channels, look.texture_transform, zoom),
                layer: layer.map(|layer| TextureLayer {
                    page: PageId::new(0),
                    mix: texture_mix(layer.channels, layer.transform, layer_zoom),
                    blend: layer.blend as u8,
                }),
            },
            ..SpriteDraw::default()
        },
    })
}

/// Depth is always at hand here, so it is all one whether an author asks for it only then.
fn feather(mode: source::DepthFeathering, ends: [&source::FloatInput; 2]) -> Option<[f32; 2]> {
    (mode != source::DepthFeathering::Off).then(|| ends.map(|end| settled(end, 0.0)))
}

fn trail_shape(renderer: &gemdota_particles::Renderer, trails: &source::Trails) -> TrailShape {
    TrailShape {
        least: trails.min_length.max(0.0),
        most: trails.max_length.max(0.0),
        length_scale: trails.length_scale,
        fade_in: trails.length_fade_in.max(0.0),
        per_step: trails.ignore_dt,
        radius_to_length: trails.radius_to_length.max(0.0),
        forward_shift: trails.forward_shift,
        head_radius: settled_scale(&trails.head_radius_scale),
        tail_radius: settled_scale(&trails.tail_radius_scale),
        tail_color: (settled_tint(&trails.look.color_scale) * renderer.extras.tail_color)
            .to_array(),
        tail_alpha: settled_scale(&trails.tail_alpha_scale),
    }
}

fn rope_shape(renderer: &gemdota_particles::Renderer, ropes: &source::Ropes) -> RopeShape {
    RopeShape {
        closed: renderer.extras.closed_loop,
        pieces: ROPE_PIECES
            .max(ropes.min_tessellation)
            .min(ropes.max_tessellation)
            .clamp(1, MAX_ROPE_PIECES),
        // A texture of no length repeats so often that its mean colour shows.
        texture_length: settled(&ropes.texture_v_world_size, 1.0).max(f32::EPSILON),
        texture_offset: settled(&ropes.texture_v_offset, 0.0),
        texture_scroll: settled(&ropes.texture_v_scroll_rate, 0.0),
    }
}

/// `Lighten`, which no unit's attack uses, draws over by its alpha.
fn sprite_blend(blend: source::Blend) -> Blend {
    match blend {
        source::Blend::Add => Blend::Additive,
        source::Blend::BlendAdd => Blend::BlendAdd,
        source::Blend::HalfBlendAdd => Blend::HalfBlendAdd,
        source::Blend::NegHalfBlendAdd => Blend::NegHalfBlendAdd,
        source::Blend::Mod2x => Blend::Mod2x,
        _ => Blend::Alpha,
    }
}

/// The stock enumerations are declared in the order of their numbers.
const _: () = {
    assert!(source::TextureChannels::BAlpha as u8 == gemdota_draw::LAST_TEXTURE_CHANNELS);
    assert!(source::LayerBlend::Luminance as u8 == gemdota_draw::LAST_LAYER_BLEND);
};

/// `transform` is the V scale and offset, then the U's.
fn texture_mix(channels: source::TextureChannels, transform: [f32; 4], zoom: f32) -> TextureMix {
    let [scale_v, offset_v, scale_u, offset_u] = transform;
    TextureMix {
        channels: channels as u8,
        scale: [scale_u * zoom, scale_v * zoom],
        offset: [offset_u, offset_v],
    }
}

#[must_use]
pub fn active_map_assets(
    descriptor: Option<&BootDescriptor>,
    active_map: Option<dotaoss_proto::MapId>,
) -> Option<gemdota_assets::MapAssets> {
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

/// Whether a texture is one a particle can be drawn with. A cube map or a volume lights a model,
/// whose material brings it along.
pub(crate) fn is_page(pack: &Pack, assets: &Assets, link: Link<Texture>) -> bool {
    let texture = pack.key(link).map(|key| assets.get(key));
    matches!(texture, Some(AssetState::Ready(texture)) if !texture.cube() && !texture.volume())
}

pub(crate) fn is_loaded<T: Asset>(pack: &Pack, assets: &Assets, link: Link<T>) -> bool {
    let state = pack.key(link).map(|key| assets.get(key));
    matches!(state, Some(AssetState::Ready(_)))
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

/// The icons of a sheet, each a part of its picture.
fn sheet_icons(sheet: Option<&UiImage>, icons: &[MinimapIcon]) -> BTreeMap<String, UiImage> {
    let part = |icon: &MinimapIcon| {
        let gemdota_ui::ImageSource::Texture(texture) = sheet?.source() else {
            return None;
        };
        let whole = sheet?.dimensions()?.map(u32::from);
        let [x, y, width, height] = icon.region.map(u32::from);
        let at = |edge: u32, axis: usize| (edge << 16) / whole[axis].max(1);
        let corners = [at(x, 0), at(y, 1), at(x + width, 0), at(y + height, 1)];
        let image = UiImage::loaded_region(*texture, [icon.region[2], icon.region[3]], corners)?;
        Some((icon.name.clone(), image))
    };
    icons.iter().filter_map(part).collect()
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
            && let Some(req) = pack.request(key, gemdota_assets::Epoch::new(1))
            && pack
                .buckets()
                .get(req.ordinal())
                .is_some_and(|b| b.role == gemdota_assets::BucketRole::UiExtras)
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
            && let Some(norm) = gemdota_assets::descriptor::normalize_scene_map_name(raw_map)
        {
            changed |= scene_worlds.insert(norm);
        }
        for attr in ["particleName", "particle"] {
            if let Some(raw) = panel.attr(attr) {
                if let Some(norm_p) = gemdota_assets::descriptor::normalize_ui_particle_path(raw) {
                    changed |= ui_particles.insert(norm_p);
                }
                if let Some(norm_m) = gemdota_assets::descriptor::normalize_scene_map_name(raw) {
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
        stock_cache: Arc::new(gemdota_ui::StockCache::default()),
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

    let mut item_faces = ItemFaces::new();
    for entry in &match_desc.item_faces {
        if let Some(img) = register_texture(entry.texture).ok()? {
            item_faces.insert((ItemId(entry.id), entry.face), img);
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
    let sheet = match match_desc.minimap_art.sheet {
        Some(link) => register_texture(link).ok()?,
        None => None,
    };
    let camera = match match_desc.minimap_art.camera {
        Some(link) => register_texture(link).ok()?,
        None => None,
    };
    let marks = MinimapIcons {
        camera,
        icons: sheet_icons(sheet.as_ref(), &match_desc.minimap_art.icons),
        units: (match_desc.unit_combat_meta.iter())
            .map(|unit| (unit.name.clone(), unit.clone()))
            .collect(),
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
            && let gemdota_ui::ImageSource::Texture(tid) = img.source()
            && let Some(idx) = (tid.get() as usize).checked_sub(1)
        {
            prewarm_tex_indices.insert(idx);
        }
    };
    record_ui_image(minimap.as_ref());
    record_ui_image(sheet.as_ref());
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
    match_hud.set_item_faces(item_faces);
    match_hud.set_minimap_marks(marks);
    match_hud.set_stat_parts(crate::stats::parts);
    let mut reg_path = |path: &str| -> Option<Option<UiImage>> {
        let Ok(link) = Link::<Texture>::interface_texture(path) else {
            return Some(None);
        };
        if pack.key(link).is_none() {
            return Some(None);
        }
        register_texture(link).ok()
    };
    let buff_icons = gemdota_engine::api::BuffIcons {
        fountain: reg_path(gemdota_assets::constants::MAP_RULE_FOUNTAIN_ICON_PATH)?,
        tower_guard: reg_path(gemdota_assets::constants::MAP_RULE_TOWER_GUARD_ICON_PATH)?,
        backdoor: reg_path(gemdota_assets::constants::MAP_RULE_BACKDOOR_ICON_PATH)?,
        fortified: reg_path(gemdota_assets::constants::MAP_RULE_FORTIFIED_ICON_PATH)?,
        outpost: reg_path(gemdota_assets::constants::MAP_RULE_OUTPOST_ICON_PATH)?,
        innate: reg_path(gemdota_assets::constants::INNATE_ABILITY_ICON_PATH)?,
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
    let mut placeholders = BTreeMap::new();
    for hero in dotaoss_core::HEROES.iter().map(|hero| hero.id) {
        let slots = dotaoss_core::hero_data(hero).map_or(0, |hero| hero.abilities.len());
        let empty =
            (0..slots).filter_map(|slot| gemdota_engine::api::placeholder(Some(hero), slot));
        for key in empty {
            if let Some(icon) = reg_path(&gemdota_assets::ability_icon_path(key))? {
                placeholders.insert(key, icon);
            }
        }
    }
    match_hud.set_placeholder_icons(placeholders);
    match_hud.set_hero_scripts(&boot.hero_meta);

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
            DrawSource::Image(gemdota_ui::ImageSource::Stock(raw)) => {
                initial_stock_set.insert(panorama_image_path(raw));
            }
            DrawSource::Image(gemdota_ui::ImageSource::Texture(tid)) => {
                if let Some(idx) = (tid.get() as usize).checked_sub(1) {
                    initial_tex_set.insert(idx);
                }
            }
            _ => {}
        }
        if let Some(mask) = &quad.opacity_mask {
            match &mask.source {
                gemdota_ui::ImageSource::Stock(raw) => {
                    initial_stock_set.insert(panorama_image_path(raw));
                }
                gemdota_ui::ImageSource::Texture(tid) => {
                    if let Some(idx) = (tid.get() as usize).checked_sub(1) {
                        initial_tex_set.insert(idx);
                    }
                }
                gemdota_ui::ImageSource::Live(_) => {}
            }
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
    (active_map, is_realistic): (Option<dotaoss_proto::MapId>, bool),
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
    let realistic = map_assets.as_ref().and_then(|m| m.realistic_minimap);
    let minimap = match realistic
        .filter(|_| is_realistic)
        .or_else(|| map_assets.as_ref()?.minimap)
        .or_else(|| match_desc?.minimap)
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
    addon: &gemdota_assets::HeroDemoAddon,
    texture_links: &mut Vec<Link<Texture>>,
) -> Option<gemdota_engine::api::HeroDemoArt> {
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
    Some(gemdota_engine::api::HeroDemoArt {
        addon: addon.clone(),
        emoticons,
        unit_icons,
        resolve: resolve_hero_demo_addon_event,
    })
}

/// Emoticon textures are horizontal animated strips (`w > h`); crop frame 0 square.
fn first_emoticon_frame(strip: UiImage) -> UiImage {
    match (strip.source(), strip.dimensions()) {
        (gemdota_ui::ImageSource::Texture(id), Some([w, h])) if w > h && h > 0 => {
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

/// Mounted Panorama `ReadyCheck` modal plus its resolved stock image links.
pub struct BuiltReadyCheck {
    pub ready_check: gemdota_ui::menu::ReadyCheck,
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
/// sub-abilities and caps at `gemdota_ui::menu::HERO_ABILITY_SLOTS`).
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
        .take(gemdota_ui::menu::HERO_ABILITY_SLOTS)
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
            Some(dotaoss_proto::Attribute::Agility) => gemdota_ui::menu::Attribute::Agility,
            Some(dotaoss_proto::Attribute::Intelligence) => {
                gemdota_ui::menu::Attribute::Intelligence
            }
            Some(dotaoss_proto::Attribute::Strength) => gemdota_ui::menu::Attribute::Strength,
            None => gemdota_ui::menu::Attribute::Universal,
        };
        let Some(key_id) = gemdota_ui::hud::HeroId::new(u32::from(def.id.0) + 1) else {
            continue;
        };
        let (complexity, roles) = hero_complexity_and_roles(desc, def.key);
        let stats = compute_hero_inspect_stats(def.id, complexity, roles);
        heroes.push(gemdota_ui::menu::Hero {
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
    let mut dashboard = match Dashboard::mount_with_heroes(stock, MAX_LOBBY_ROWS, &heroes) {
        Ok(mut dash) => {
            for def in &dotaoss_core::HEROES {
                let Some(ui_id) = gemdota_ui::hud::HeroId::new(u32::from(def.id.0) + 1) else {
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
    pub boot_loading: gemdota_ui::menu::BootLoading,
    pub image_links: BTreeMap<String, Link<Texture>>,
}

/// Mount standalone [`gemdota_ui::menu::BootLoading`] reusing pre-parsed [`PanoramaShared`].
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
    let mut boot_loading = match gemdota_ui::menu::BootLoading::mount(stock) {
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
    pub bars: gemdota_ui::hud::WorldBars,
    pub art: crate::world_overlay::WorldOverlayArt,
    pub texture_links: Vec<Link<Texture>>,
    pub image_links: BTreeMap<String, Link<Texture>>,
}

/// Mount Dota 7029's native world-space overhead healthbar + marquee box document
/// (`world_bars.xml`/`world_bars.css` + `healthbar_sheet.vtex`
/// + creep SVGs + hero mini-icons), reusing `PanoramaShared`.
///
/// Returns `None` while any required shard is still pending; returns `Some(None)` if the pack
/// omits HUD layouts (e.g. minimal non-HUD test packs).
pub fn build_world_bars_with_shared(
    pack: &Pack,
    assets: &Assets,
    desc: &BootDescriptor,
    match_desc: &MatchDescriptor,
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

    let faces = match match_desc.unit_icons.sheet {
        Some(link) => register_texture(link).ok()?,
        None => None,
    };
    let mut art = crate::world_overlay::WorldOverlayArt {
        hero_icons,
        unit_icons: sheet_icons(faces.as_ref(), &match_desc.unit_icons.icons),
        ..Default::default()
    };
    if let Ok(sheet_link) =
        Link::<Texture>::interface_texture(gemdota_assets::constants::WORLD_HEALTHBAR_SHEET_PATH)
        && let Some(sheet_key) = pack.key(sheet_link)
    {
        match assets.get(sheet_key) {
            AssetState::Pending => return None,
            AssetState::Ready(tex) => {
                if let Some(img) = register_texture(sheet_link).ok()?
                    && let gemdota_ui::ImageSource::Texture(tex_id) = *img.source()
                {
                    let seq_cropped = |name: &str| {
                        tex.sequences()
                            .iter()
                            .find(|s| s.name == name)
                            .and_then(|s| s.frames.first())
                            .and_then(|f| f.images.first())
                            .map(|sub| sub.cropped)
                    };
                    if let Some(c) =
                        seq_cropped(gemdota_assets::constants::WORLD_HEALTHBAR_TICK_SEQUENCE)
                    {
                        // Sample the interior midpoint of `hbuv_black` so bilinear filtering never
                        // bleeds neighboring sprites on the 2048x2048 healthbar sheet.
                        let mid_u = ((c[0] + c[2]) * 0.5).clamp(0.0, 1.0);
                        let mid_v = ((c[1] + c[3]) * 0.5).clamp(0.0, 1.0);
                        let u_q16 = (mid_u * 65536.0 + 0.5) as u32;
                        let v_q16 = (mid_v * 65536.0 + 0.5) as u32;
                        let uv = [u_q16, v_q16, u_q16, v_q16];
                        art.tick_sheet = Some(gemdota_ui::HealthTickSheet {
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
                    use gemdota_assets::constants::*;
                    let bar = |[frame, empty, fill]: [&str; 3]| {
                        Some(gemdota_ui::hud::BarSprites {
                            frame: seq_image(frame)?,
                            empty: seq_image(empty)?,
                            fill: seq_image(fill)?,
                        })
                    };
                    art.bars = gemdota_ui::hud::BarArt {
                        tower: bar([
                            WORLD_HEALTHBAR_TOWER_BG_SEQUENCE,
                            WORLD_HEALTHBAR_TOWER_EMPTY_SEQUENCE,
                            WORLD_HEALTHBAR_TOWER_FULL_SEQUENCE,
                        ]),
                        boss: bar([
                            WORLD_HEALTHBAR_LARGE_BG_SEQUENCE,
                            WORLD_HEALTHBAR_LARGE_EMPTY_SEQUENCE,
                            WORLD_HEALTHBAR_LARGE_FULL_SEQUENCE,
                        ]),
                        ancient: bar([
                            WORLD_HEALTHBAR_FORT_BG_SEQUENCE,
                            WORLD_HEALTHBAR_LARGE_EMPTY_SEQUENCE,
                            WORLD_HEALTHBAR_LARGE_FULL_SEQUENCE,
                        ]),
                    };
                    art.pips = seq_image(WORLD_HEALTHBAR_PIP_SEQUENCE)
                        .zip(seq_image(WORLD_HEALTHBAR_PIP_EMPTY_SEQUENCE));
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
    let mut bars = match gemdota_ui::hud::WorldBars::mount(stock) {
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
        art,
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

/// Mount stock `ReadyCheck` modal reusing pre-parsed `PanoramaShared`.
/// Returns `None` while any required shard is still `Pending`, `Some(None)` if absent from pack
/// or if mounting fails (incrementing `errors.menu_layout` on mount failure).
pub fn build_ready_check_with_shared(
    pack: &Pack,
    assets: &Assets,
    shared: &PanoramaShared,
    viewport: [u32; 2],
    at: Instant,
    errors: &mut HydrationErrors,
) -> Option<Option<BuiltReadyCheck>> {
    let vp = Viewport::new(viewport[0].max(1) as i32, viewport[1].max(1) as i32)?;
    let ui_time = UiTime::from_micros(at.nanos() / 1000);
    if shared.index.path("PopupLobbyPassword").is_err() {
        return Some(None);
    }
    let saw_pending = Cell::new(false);
    let stock = Stock::new(
        DocumentId::new(6).expect("nonzero doc id"),
        vp,
        ui_time,
        &shared.index,
        Arc::clone(&shared.fonts),
        Arc::clone(&shared.locale),
        |p| read_panorama_entry_checked(pack, assets, p, &saw_pending),
    )
    .with_cache(&shared.stock_cache);
    let mut ready_check = match gemdota_ui::menu::ReadyCheck::mount(stock) {
        Ok(rc) => rc,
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
    let list = ready_check.ui.draw_list();
    if draw_list_has_pending_stock_images(pack, assets, &list, Some(shared)) {
        return None;
    }
    let sizes_changed =
        register_ui_stock_image_sizes(pack, assets, &mut ready_check.ui, Some(shared));
    let list = if sizes_changed {
        ready_check.ui.draw_list()
    } else {
        list
    };
    let mut image_links = BTreeMap::new();
    collect_stock_image_links(
        pack,
        assets,
        &list,
        &mut image_links,
        Some(&mut ready_check.ui),
        Some(shared),
    );
    Some(Some(BuiltReadyCheck {
        ready_check,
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
            DrawSource::Image(gemdota_ui::ImageSource::Stock(raw)) => Some(raw),
            _ => None,
        };
        let mask = quad
            .opacity_mask
            .as_ref()
            .and_then(|mask| match &mask.source {
                gemdota_ui::ImageSource::Stock(raw) => Some(raw),
                _ => None,
            });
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
    // Asks for those that are not there. Whatever is there must not wait for them, or one missing
    // backdrop would take the icons and the masks of its page with it.
    count_pending_stock_images(pack, assets, list, shared);
    link_ready_images(pack, assets, stock_images(list), out, ui, shared)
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
    (pending == 0).then(|| link_ready_images(pack, assets, images, out, ui, shared))
}

/// Link those of `images` that are loaded and tell `ui` their sizes. Returns whether that told
/// anything new.
fn link_ready_images<'a>(
    pack: &Pack,
    assets: &Assets,
    images: impl Iterator<Item = &'a Arc<str>>,
    out: &mut BTreeMap<String, Link<Texture>>,
    ui: Option<&mut Ui>,
    shared: Option<&PanoramaShared>,
) -> bool {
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
        source: gemdota_assets::Error,
    },
    #[error("missing sound link {path}")]
    MissingLink { path: String },
    #[error("missing sound asset {path}")]
    MissingAsset { path: String },
}

/// The link of a clip by the path its catalogue names.
pub(crate) fn sound_link(path: &str) -> Result<Link<SourceSound>, gemdota_assets::Error> {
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
    let link = Link::<gemdota_assets::SoundBank>::voice(speaker);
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
    /// Of everything the effect draws with.
    class: Class,
    pack: &'a Pack,
    assets: &'a Assets,
    hydrated: RefCell<&'a mut Hydrated>,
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
                Link::<gemdota_assets::SourceSnapshot>::source_snapshot(&snap_path)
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
                let link = Link::<gemdota_assets::Material>::material(path, self.class).ok()?;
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
            AssetKind::Model => {
                let key = self
                    .pack
                    .key(Link::<Model>::model(path, self.class).ok()?)?;
                match self.assets.get(key) {
                    AssetState::Ready(_) => {}
                    AssetState::Pending => {
                        self.saw_pending.set(true);
                        return None;
                    }
                    AssetState::Missing(_) => return None,
                }
            }
            AssetKind::Texture => {
                let link = Link::<Texture>::texture(path, self.class, Role::Colour).ok()?;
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
        let link = Link::<Texture>::texture(path, self.class, Role::Colour).ok()?;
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

    fn model_sequences(&self, model: &str, names: &[String]) -> Option<Vec<u32>> {
        let link = Link::<Model>::model(model, self.class).ok()?;
        let model = match self.assets.get(self.pack.key(link)?) {
            AssetState::Ready(model) => model,
            AssetState::Pending => {
                self.saw_pending.set(true);
                return None;
            }
            AssetState::Missing(_) => return None,
        };
        let Some(graph) = sequence_graph(
            &mut self.hydrated.borrow_mut(),
            self.pack,
            self.assets,
            model,
        ) else {
            let key = self.pack.key(model.source?)?;
            if matches!(self.assets.get(key), AssetState::Pending) {
                self.saw_pending.set(true);
            }
            return None;
        };
        let place = |name: &String| u32::try_from(graph.sequence_named(name)?.index()).ok();
        names.iter().map(place).collect()
    }
}

/// Compile a single cooked `ParticleSet` into an immutable `ParticleTree` and register
/// every ready sprite texture it references. Returns `(tree, saw_pending)`.
pub fn compile_particle_set(
    pack: &Pack,
    assets: &Assets,
    path: &str,
    class: Class,
    set_link: Link<gemdota_assets::ParticleSet>,
    hydrated: &mut Hydrated,
) -> (Option<ParticleTree>, bool) {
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
        class,
        pack,
        assets,
        hydrated: RefCell::new(&mut *hydrated),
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
    let tree = ParticleTree::new(program.definition, class, pack, assets);
    // No more than it draws with, for that is all it asks for once it is compiled.
    let pages = tree.textures().filter(|&link| is_page(pack, assets, link));
    hydrated.particle_textures.extend(pages);
    hydrated.status_pictures.extend(tree.status_pictures());
    (Some(tree), false)
}

/// Compile cooked per-template auto-attack `ProjectileModel` `.vpcf` particle sets strictly for
/// `allowed_units` (or all unit combat metadata when `None`).
pub fn compile_unit_projectiles_scoped(
    pack: &Pack,
    assets: &Assets,
    desc: &MatchDescriptor,
    allowed_units: Option<&BTreeSet<&str>>,
    compiled: &mut BTreeMap<String, ParticleTree>,
    hydrated: &mut Hydrated,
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
        let (tree, pending) = compile_particle_set(pack, assets, path, Class::Hero, set, hydrated);
        any_pending |= pending;
        compiled.extend(tree.map(|tree| (meta.name.clone(), tree)));
    }
    any_pending
}

/// Where a control point of an effect on a unit is.
#[derive(Clone, Debug, PartialEq)]
pub struct Anchor {
    pub point: CpIndex,
    pub place: AnchorPlace,
    /// It moves on with its unit.
    pub follows: bool,
    /// It keeps the world's axes whichever way its place is turned.
    pub upright: bool,
    /// From its place, along the place's axes.
    pub offset: Vec3,
    pub turn: Quat,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AnchorPlace {
    World,
    /// The unit's origin.
    Origin,
    /// The unit's origin as well, for the system to put it elsewhere. The unit's model is not there.
    Loose,
    /// An attachment of the unit's model.
    Attachment(String),
    /// A bone of the unit's model.
    Bone(String),
}

impl Anchor {
    /// On the unit's origin and moving with it.
    pub const ORIGIN: Self = Self {
        point: CpIndex::ORIGIN,
        place: AnchorPlace::Origin,
        follows: true,
        upright: false,
        offset: Vec3::ZERO,
        turn: Quat::IDENTITY,
    };

    /// As the cooker has it. None for a point there is no such number of.
    #[must_use]
    pub fn cooked(point: &BodyPoint) -> Option<Self> {
        let place = match &point.place {
            BodyPlace::World => AnchorPlace::World,
            BodyPlace::Origin => AnchorPlace::Origin,
            BodyPlace::Loose => AnchorPlace::Loose,
            BodyPlace::Attachment(name) => AnchorPlace::Attachment(name.clone()),
            BodyPlace::Bone(name) => AnchorPlace::Bone(name.clone()),
        };
        Some(Self {
            point: CpIndex::new(usize::from(point.index))?,
            place,
            follows: point.follows,
            upright: false,
            offset: Vec3::from_array(point.offset),
            turn: Quat::from_array(point.turn),
        })
    }

    /// As Dota's attach type says, which a particle system spells `PATTACH_POINT_FOLLOW` and an
    /// animation `point_follow`. One that names none means `absorigin_follow`.
    #[must_use]
    pub fn attached(point: CpIndex, attach_type: Option<&str>, attachment: Option<&str>) -> Self {
        let kind = attach_type.unwrap_or("absorigin_follow");
        let kind = kind.to_ascii_lowercase();
        let kind = kind.trim_start_matches("pattach_");
        let place = match attachment {
            _ if kind.starts_with("worldorigin") => AnchorPlace::World,
            _ if kind.starts_with("customorigin") => AnchorPlace::Loose,
            Some(name) if kind.starts_with("point") => AnchorPlace::Attachment(name.to_owned()),
            _ => AnchorPlace::Origin,
        };
        Self {
            point,
            place,
            follows: kind.ends_with("_follow"),
            ..Self::ORIGIN
        }
    }
}

/// A compiled particle system that holds on to a body, such as one a windup starts.
#[derive(Clone, Debug)]
pub struct AttachedEffect {
    pub tree: ParticleTree,
    /// Its control point configurations, which an animation picks from by name.
    pub configs: BTreeMap<String, Arc<[Anchor]>>,
}

/// Compile a particle system that holds on to a body. The flag tells that it still waits for its
/// assets.
pub fn compile_attached_effect(
    pack: &Pack,
    assets: &Assets,
    system: &str,
    hydrated: &mut Hydrated,
) -> (Option<AttachedEffect>, bool) {
    let (Ok(set), Ok(root)) = (
        Link::<gemdota_assets::ParticleSet>::particle(system, Class::Hero),
        Link::<SourceParticle>::source_particle(system),
    ) else {
        return (None, false);
    };
    let (tree, pending) = compile_particle_set(pack, assets, system, Class::Hero, set, hydrated);
    let Some(tree) = tree else {
        return (None, pending);
    };
    let configs = match pack.key(root).map(|key| assets.get(key)) {
        Some(AssetState::Ready(source)) => anchor_configs(&source.bytes),
        _ => BTreeMap::new(),
    };
    (Some(AttachedEffect { tree, configs }), false)
}

fn anchor_configs(resource: &[u8]) -> BTreeMap<String, Arc<[Anchor]>> {
    let configs = heatel::Resource::parse(resource)
        .and_then(|resource| source::control_point_configurations(&resource))
        .unwrap_or_default();
    configs
        .into_iter()
        .map(|config| {
            let anchors = config.drivers.iter().filter_map(anchor).collect();
            (config.name, anchors)
        })
        .collect()
}

fn anchor(driver: &source::ControlPointDriver) -> Option<Anchor> {
    let point = CpIndex::new(usize::from(driver.control_point))?;
    let [attach_type, attachment] =
        [&driver.attach_type, &driver.attachment].map(|text| text.as_deref());
    Some(Anchor {
        offset: Vec3::from_array(driver.offset),
        turn: turn_by(driver.angles.map(f32::to_radians)),
        ..Anchor::attached(point, attach_type, attachment)
    })
}

/// Compile cooked particle sets that the client starts by name, such as those of
/// `MatchDescriptor::selection_particles`, keyed by canonical uncompiled path
/// (`particles/.../*.vpcf`). Tells whether some are still to be loaded.
pub fn compile_named_particles<'a>(
    pack: &Pack,
    assets: &Assets,
    entries: impl IntoIterator<Item = &'a NamedParticle>,
    class: Class,
    compiled: &mut BTreeMap<String, ParticleTree>,
    hydrated: &mut Hydrated,
) -> bool {
    let mut any_pending = false;
    for entry in entries {
        let key = entry
            .path
            .strip_suffix("_c")
            .unwrap_or(&entry.path)
            .to_owned();
        if compiled.contains_key(&key) {
            continue;
        }
        let (tree, pending) =
            compile_particle_set(pack, assets, &entry.path, class, entry.set, hydrated);
        any_pending |= pending;
        compiled.extend(tree.map(|mut tree| {
            if key == gemdota_assets::constants::CAST_RANGE_PARTICLE {
                lay_reach(&mut tree);
            }
            (key, tree)
        }));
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

/// Whether an item is only Madstone on its way to a player: a hero takes it up without being told
/// to, and has nothing to use or to carry of it.
fn is_madstone(key: &str) -> bool {
    let item = dotaoss_core::item_by_key(key).and_then(dotaoss_core::item_def);
    item.is_some_and(|item| {
        item.auto_pickup_radius > 0 && matches!(item.effect, dotaoss_core::UseSpec::None)
    })
}

fn resolve_hero_demo_addon_event(
    addon: &gemdota_assets::HeroDemoAddon,
    ctx: gemdota_engine::api::DemoContext,
    event: &str,
    arg_kind: gemdota_assets::HeroDemoArgKind,
    literal_arg: Option<&str>,
) -> gemdota_engine::api::ResolvedDemoEvent {
    let handler = addon.handlers.iter().find(|h| h.event == event);
    let owned_arg: Option<String> = match arg_kind {
        gemdota_assets::HeroDemoArgKind::None => literal_arg.map(str::to_owned),
        gemdota_assets::HeroDemoArgKind::SelectedHeroIdFacet => {
            ctx.spawn_hero.map(|h| format!("{}:0", h.0))
        }
        gemdota_assets::HeroDemoArgKind::SelectedHeroKey => ctx
            .spawn_hero
            .and_then(dotaoss_core::hero_def)
            .map(|def| def.key.to_owned()),
        gemdota_assets::HeroDemoArgKind::SelectedEntity
        | gemdota_assets::HeroDemoArgKind::SelectedNonOwnEntity => Some(String::from("0")),
    };
    let empty: [String; 0] = [];
    let effect = dotaoss_client_sdk::hero_demo::AddonEffect {
        event,
        calls: handler.map_or(&empty[..], |h| h.calls.as_slice()),
        strings: handler.map_or(&empty[..], |h| h.strings.as_slice()),
        constants: handler.map_or(&empty[..], |h| h.constants.as_slice()),
        other_team: handler.and_then(|h| h.other_team),
        argument: owned_arg.as_deref(),
    };
    let demo_state = dotaoss_client_sdk::hero_demo::DemoState {
        cheats: ctx.cheats,
        night: ctx.night,
        invulnerable: ctx.invulnerable,
        hero_at: ctx.hero_at,
    };
    let mut cheats = dotaoss_client_sdk::hero_demo::hero_demo_cheats(&effect, &demo_state);
    let gives_madstone = effect.strings.iter().any(|string| is_madstone(string));
    if !cheats
        .iter()
        .any(|c| matches!(c, dotaoss_proto::Cheat::Madstone { .. }))
        && effect.calls.iter().any(|call| call == "AddItemByName")
        && gives_madstone
    {
        // The rules count it on the player instead of giving the item.
        let bundle = dotaoss_core::NEUTRAL_CRAFTING.bundle.normal.first();
        cheats.extend(bundle.and_then(|award| {
            let amount = dotaoss_proto::CheatMadstone::new(u16::from(award.primary))?;
            Some(dotaoss_proto::Cheat::Madstone { amount })
        }));
    }
    for cheat in &mut cheats {
        // The rules grant the upgrade at once. In Dota the hero gets the item, and one that chooses
        // what it does uses the item for that.
        match *cheat {
            dotaoss_proto::Cheat::ToggleUpgrade { scepter } => {
                let (is_to_get, item) = if scepter {
                    (ctx.upgrades_to_get[0], dotaoss_core::SCEPTER_ITEM)
                } else {
                    (ctx.upgrades_to_get[1], dotaoss_core::SHARD_ITEM)
                };
                if is_to_get {
                    *cheat = dotaoss_proto::Cheat::Item { item };
                }
            }
            dotaoss_proto::Cheat::Item { item }
                if ctx.upgrades_to_get[0]
                    && dotaoss_core::item_def(item)
                        .and_then(|def| def.permanent)
                        .is_some_and(|grant| {
                            grant.upgrade == dotaoss_core::HeroUpgrade::Scepter
                                && grant.on == dotaoss_core::UpgradeOn::Assemble
                        }) =>
            {
                *cheat = dotaoss_proto::Cheat::Item {
                    item: dotaoss_core::SCEPTER_ITEM,
                };
            }
            _ => {}
        }
    }
    let host_command =
        dotaoss_client_sdk::hero_demo::hero_demo_host_command(&effect).map(|cmd| match cmd {
            dotaoss_client_sdk::hero_demo::HostCommand::Pause => {
                gemdota_engine::api::DemoHostCommand::Pause
            }
            dotaoss_client_sdk::hero_demo::HostCommand::Disconnect => {
                gemdota_engine::api::DemoHostCommand::Disconnect
            }
        });
    let switch_state = dotaoss_client_sdk::hero_demo::hero_demo_switch(&effect, &demo_state);
    let acts_on_entity = dotaoss_client_sdk::hero_demo::hero_demo_acts_on_entity(&effect);

    // Hide CreateUnitByName controls whose fixed target unit has no dotaoss registry template row
    // (cannot render a 3D mesh until dotaoss registers the template).
    let missing_unit_template = effect.argument.is_none()
        && effect.calls.iter().any(|c| c == "CreateUnitByName")
        && !effect
            .strings
            .iter()
            .any(|s| dotaoss_proto::UnitTemplateId::of_key(s).is_some());
    let supported = (!cheats.is_empty() || host_command.is_some()) && !missing_unit_template;
    gemdota_engine::api::ResolvedDemoEvent {
        supported,
        cheats,
        host_command,
        switch_state,
        acts_on_entity,
    }
}

#[cfg(test)]
#[path = "../../../gemdota_testkit/src/synthetic_vmdl.rs"]
mod synthetic_vmdl;

/// The graph of a model of one bone that has these sequences: a name, an activity, the frames at 30
/// a second, and whether it goes on for ever.
#[cfg(test)]
pub(crate) fn synthetic_graph(
    sequences: &[(&'static str, &'static str, u32, bool)],
) -> SequenceGraph {
    let sequence = |&(name, activity, frames, looping)| synthetic_vmdl::SyntheticSequence {
        name,
        activity,
        frames,
        looping,
    };
    let sequences: Vec<_> = sequences.iter().map(sequence).collect();
    let bytes = synthetic_vmdl::synthetic_sequences_vmdl(&sequences);
    let resource = heatel::Resource::parse(&bytes).expect("the model");
    SequenceGraph::read_lazy(&resource).expect("its sequences")
}

/// A minimal compiled particle tree for unit tests with `C_INIT_CreateOnModel` on
/// `on_model_cp` and an instantaneous emitter of `emit_count` particles.
#[cfg(test)]
pub(crate) fn synthetic_particle_tree(on_model_cp: u32, emit_count: i64) -> ParticleTree {
    use gemdota_particles::bridge::{self, AssetId, AssetKind, Decoded};
    use heatel::kv3::{Document, Object, Value};

    struct SingleSystem(Object);
    impl bridge::Resources for SingleSystem {
        fn system(&self, _: &str) -> Result<Decoded, String> {
            Decoded::from_document(Document {
                format: [0; 16],
                root: self.0.clone().into(),
            })
            .map_err(|e| e.to_string())
        }
        fn resolve(&self, _: AssetKind, _: &str) -> Option<AssetId> {
            AssetId::new(1)
        }
    }

    let emitter: Object = [
        ("_class", Value::from("C_OP_InstantaneousEmitter")),
        ("m_nParticlesToEmit", Value::Int(emit_count)),
    ]
    .into();
    let on_model: Object = [
        ("_class", Value::from("C_INIT_CreateOnModel")),
        ("m_nControlPointNumber", Value::Int(i64::from(on_model_cp))),
        ("m_HitboxSetName", Value::from("default")),
    ]
    .into();
    let sprites: Object = [("_class", Value::from("C_OP_RenderSprites"))].into();
    let root: Object = [
        ("m_flConstantLifespan", Value::Float(10.0)),
        ("m_flMaximumTimeStep", Value::Float(10.0)),
        ("m_nBehaviorVersion", Value::Int(12)),
        ("m_Emitters", Value::Array(vec![emitter.into()])),
        ("m_Initializers", Value::Array(vec![on_model.into()])),
        ("m_Renderers", Value::Array(vec![sprites.into()])),
    ]
    .into();
    let compiled =
        bridge::compile("synthetic.vpcf", &SingleSystem(root)).expect("compile synthetic system");
    ParticleTree {
        definition: compiled.definition,
        sprites: Arc::from([]),
        models: Arc::from([]),
        blob_materials: Arc::from([]),
        paints: Arc::from([]),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_bundle_that_neutral_creeps_drop_is_madstone() {
        let items =
            (0..u16::MAX).filter_map(|id| dotaoss_core::item_def(dotaoss_proto::ItemId(id)));
        let madstone: Vec<_> = items
            .map(|item| item.key)
            .filter(|key| is_madstone(key))
            .collect();
        assert_eq!(madstone, ["item_madstone_bundle"]);
    }

    /// Every renderer has the two distances, and most of them do not fade.
    #[test]
    fn a_card_fades_near_what_is_behind_it_only_if_its_author_wants_that() {
        use source::DepthFeathering::{Off, Optional, Required};
        let ends = [3.0, 15.0].map(source::FloatInput::Literal);
        let ends = ends.each_ref();
        let fades = [Off, Optional, Required].map(|mode| feather(mode, ends));
        assert_eq!(fades, [None, Some([3.0, 15.0]), Some([3.0, 15.0])]);
    }

    /// What particles that pick their parts so may show of a model with the mesh groups, of which
    /// those named `empty` have no mesh.
    fn may_show(groups: &[&str], default_mask: u64, parts: ModelParts<Option<u32>>) -> Vec<u64> {
        let mesh = |group_mask| gemdota_assets::model::Mesh {
            name: String::new(),
            lod_mask: 1,
            group_mask,
            bindings: Vec::new(),
            buffers: Vec::new(),
            primitives: Vec::new(),
            hitboxes: Vec::new(),
            face: None,
        };
        let filled = groups
            .iter()
            .enumerate()
            .filter(|(_, name)| !name.ends_with("empty"));
        let mut meshes: Vec<_> = filled.map(|(bit, _)| mesh(1 << bit)).collect();
        if groups.is_empty() {
            meshes.push(mesh(0));
        }
        let model = Model {
            source: None,
            bones: Vec::new(),
            attachments: Vec::new(),
            groups: groups.iter().map(|&name| name.to_owned()).collect(),
            default_mask,
            skins: Vec::new(),
            switch_distances: Vec::new(),
            meshes,
            cloth: None,
        };
        let link = Link::model("models/debris.vmdl", Class::Hero).unwrap();
        let drawn = ParticleModel {
            link,
            material: None,
            parts,
            is_laid: false,
        };
        let masks = drawn.masks(&model);
        masks.into_iter().collect()
    }

    #[test]
    fn a_model_may_show_every_part_its_particles_pick_from() {
        let debris = |parts| {
            let groups = [
                "rock_@0_#&round",
                "rock_@1_#&flat",
                "rock_@2_#&sharp",
                "moss_@0_#&empty",
                "moss_@1_#&thick",
            ];
            may_show(&groups, 0b01001, parts)
        };
        let choice = |choice| ModelParts::Choice {
            group: Some(0),
            choice,
        };
        assert_eq!(debris(choice(Some(1))), [0b01010]);
        assert_eq!(debris(choice(None)), [0b01001, 0b01010, 0b01100]);
        let any = ModelParts::MeshGroup(None);
        assert_eq!(debris(any), [0b01001, 0b01010, 0b01100, 0b10001]);
        assert_eq!(debris(ModelParts::Mask(Some(0b10))), [0b10]);
    }

    #[test]
    fn a_choice_left_empty_shows_nothing() {
        let spear = |choice| {
            let group = Some(0);
            let groups = ["spear_@0_#&empty", "spear_@1_#&weapon"];
            may_show(&groups, 0b01, ModelParts::Choice { group, choice })
        };
        assert!(spear(Some(0)).is_empty());
        assert_eq!(spear(None), [0b10]);
    }

    #[test]
    fn a_model_without_choices_shows_as_it_is() {
        for number in [None, Some(1)] {
            let (group, choice) = (number, number);
            let parts = [
                ModelParts::Choice { group, choice },
                ModelParts::MeshGroup(number),
            ];
            for parts in parts {
                assert_eq!(may_show(&[], 1, parts), [1], "{parts:?}");
            }
        }
    }

    #[test]
    fn a_control_point_goes_where_its_attach_type_says() {
        let hand = "attach_attack1";
        let on_hand = || AnchorPlace::Attachment(hand.to_owned());
        let placed = |attach_type, attachment| {
            let anchor = Anchor::attached(CpIndex::ORIGIN, attach_type, attachment);
            (anchor.place, anchor.follows)
        };
        for (attach_type, place, follows) in [
            (None, AnchorPlace::Origin, true),
            (Some("PATTACH_ABSORIGIN"), AnchorPlace::Origin, false),
            (Some("PATTACH_POINT"), on_hand(), false),
            (Some("PATTACH_POINT_FOLLOW"), on_hand(), true),
            (Some("point_follow"), on_hand(), true),
            (Some("PATTACH_WORLDORIGIN"), AnchorPlace::World, false),
            (Some("PATTACH_CUSTOMORIGIN"), AnchorPlace::Loose, false),
        ] {
            assert_eq!(
                placed(attach_type, Some(hand)),
                (place, follows),
                "{attach_type:?}"
            );
        }
        // Dawnbreaker's sweeps go on a point they do not name.
        assert_eq!(
            placed(Some("point_follow"), None),
            (AnchorPlace::Origin, true)
        );
    }

    #[test]
    fn hydrated_total_errors_increments_errors_rig_on_lazy_clip_256_mib_overflow() {
        let bytes = super::synthetic_vmdl::synthetic_multi_clip_vmdl(9);
        let res = heatel::Resource::parse(&bytes).expect("parse synthetic VMDL");
        let graph = Arc::new(gemdota_anim::SequenceGraph::read_lazy(&res).expect("read_lazy"));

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
