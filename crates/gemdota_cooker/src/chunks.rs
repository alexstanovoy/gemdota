//! Single-traversal cook-time world geometry chunker.
//!
//! Decodes each unique static `.vmdl_c` model once, classifies repeated rigid
//! props into hardware-instanced `StaticPropGroup`s referencing compact 32 B
//! `StaticVertex` chunks, tiles terrain into compact 40 B `TerrainVertex`
//! chunks, and packs water and remaining static props into compact 32 B
//! `StaticVertex` chunks (each strictly `<= 16 MiB` raw, tightly bounded for
//! GPU frustum culling).
use rayon::prelude::*;
use std::collections::{BTreeMap, BTreeSet, btree_map::Entry};

use heatel::{
    Budget,
    material::Source2Material,
    world::{EntityLump, GrassFile, PlacementSource, WorldDescriptors},
};

use super::{
    Install, Plan,
    fields::wide,
    grass::{self, Cut, Standing},
    install::compiled,
    math::{entity_body, fadd, fdiv, fmul, fneg, fsub, srgb_to_linear},
    standing::Placed,
};
use crate::{Error, Result};
use gemdota_assets::{
    Link, Material, Model, NamedParticle, StaticPropGroup, StaticPropInstance, StaticVertex,
    TerrainVertex, TreeFall, TreeGroup, WorldChunk, WorldChunkVertices, WorldCookStats,
    constants::PLANTED_TREE_MODEL,
    descriptor::logical_link,
    model::VertexBuffer,
    texture::Class,
    world::{
        MAX_WORLD_CHUNK_BYTES, encode_oct16, encode_tangent_oct16, linear_to_srgb_u8, unorm_u8,
    },
};

pub(super) const INV_65536: f64 = 1.0 / 65536.0;
const INV_4096: f64 = 1.0 / 4096.0;
const INV_8192: f64 = 1.0 / 8192.0;
const INV_3: f64 = 1.0 / 3.0;
const CHUNK_SOFT_BYTES: usize = 12 << 20;
const MAX_CHUNK_RADIUS: f64 = 8_192.0;
const MIN_INSTANCED_SAVED_VERTS: usize = 4_000;
/// The body group with a tree as it stands, and the one with what is left of it.
const TREE_BODY: &str = "default";
const TREE_STUMP_BODY: &str = "stump";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MaterialClass {
    Terrain,
    Water,
    Static,
}

impl MaterialClass {
    const fn priority(self) -> u8 {
        match self {
            Self::Terrain => 0,
            Self::Water => 1,
            Self::Static => 2,
        }
    }
}

pub(super) struct CachedModel {
    pub model: Model,
    mat_paths: BTreeMap<Link<Material>, String>,
}

pub(super) struct CookedChunks {
    pub chunks: Vec<Link<WorldChunk>>,
    pub prop_groups: Vec<StaticPropGroup>,
    pub trees: Vec<TreeGroup>,
    pub stats: WorldCookStats,
    pub water_z: Option<f32>,
}

/// What of a world that is seen through is drawn before what: first what lies on the ground, as
/// the map orders it, then the grass kind by kind, and last what stands there.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Lie {
    /// An overlay, by the order it is authored with.
    OnGround(i32),
    Standing,
}

const GRASS_LAYER: u16 = 0x8000;
const STANDING_LAYER: u16 = 0xc000;

/// Puts every bucket on the layer it is drawn in. Overlays of one order that are made of the same
/// material are one layer, which is where the map has the first of them.
fn lay(buckets: &mut BTreeMap<BucketKey, WorldBucket>) -> Result<()> {
    let mut firsts: BTreeMap<(i32, Link<Material>), usize> = BTreeMap::new();
    for (key, bucket) in &*buckets {
        if let Lie::OnGround(order) = key.lie {
            let first = firsts.entry((order, key.material)).or_insert(bucket.first);
            *first = (*first).min(bucket.first);
        }
    }
    let mut overlays: Vec<_> = firsts.into_iter().collect();
    overlays.sort_by_key(|&((order, _), first)| (order, first));
    if overlays.len() >= usize::from(GRASS_LAYER) {
        return Err(Error::Limit("ground overlays"));
    }
    let layers: BTreeMap<_, _> = (1..)
        .zip(overlays)
        .map(|(nth, (key, _))| (key, nth))
        .collect();
    for (key, bucket) in buckets {
        bucket.layer = match key.lie {
            Lie::OnGround(order) => layers[&(order, key.material)],
            Lie::Standing => STANDING_LAYER,
        };
    }
    Ok(())
}

/// What goes into one bucket of world geometry.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct BucketKey {
    priority: u8,
    lie: Lie,
    material: Link<Material>,
    cell: [i32; 2],
}

/// Placements with the same key differ by where they are and by their colour alone.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct InstKey {
    is_tree: bool,
    model: String,
    body: Option<u64>,
    draw: Option<u32>,
    skin: Option<String>,
}

pub(super) type RigidPose = ([i32; 3], [f32; 4], f32);

struct RawTerrainVertex {
    pos: [f64; 3],
    normal_oct: [i16; 2],
    tangent_oct: [i16; 2],
    uv: [f32; 2],
    color: [u8; 4],
    blend: [u8; 4],
    softness: [u8; 4],
}

struct RawStaticVertex {
    pos: [f64; 3],
    normal_oct: [i16; 2],
    tangent_oct: [i16; 2],
    uv: [f32; 2],
    color: [u8; 4],
}

enum RawBucketVerts {
    Static(Vec<RawStaticVertex>),
    Terrain(Vec<RawTerrainVertex>),
}

impl RawBucketVerts {
    fn append(&mut self, other: Self) {
        match (self, other) {
            (Self::Static(all), Self::Static(more)) => all.extend(more),
            (Self::Terrain(all), Self::Terrain(more)) => all.extend(more),
            _ => unreachable!("the priority in the key decides the kind"),
        }
    }

    fn len(&self) -> usize {
        match self {
            Self::Static(v) => v.len(),
            Self::Terrain(v) => v.len(),
        }
    }

    fn vertex_stride(&self) -> usize {
        match self {
            Self::Static(_) => size_of::<StaticVertex>(),
            Self::Terrain(_) => size_of::<TerrainVertex>(),
        }
    }

    fn pos_at(&self, index: usize) -> [f64; 3] {
        match self {
            Self::Static(v) => v[index].pos,
            Self::Terrain(v) => v[index].pos,
        }
    }
}

struct WorldBucket {
    priority: u8,
    /// See [`WorldChunk::layer`].
    layer: u16,
    /// The first placement in it, in the order of the map.
    first: usize,
    mat_path: String,
    vertices: RawBucketVerts,
    indices: Vec<u32>,
}

impl WorldBucket {
    fn new(priority: u8, first: usize, mat_path: String) -> Self {
        let vertices = if priority == 0 {
            RawBucketVerts::Terrain(Vec::new())
        } else {
            RawBucketVerts::Static(Vec::new())
        };
        Self {
            priority,
            layer: 0,
            first,
            mat_path,
            vertices,
            indices: Vec::new(),
        }
    }
}

struct WaterZHistogram {
    bins: BTreeMap<i32, f64>,
}

impl WaterZHistogram {
    fn new() -> Self {
        Self {
            bins: BTreeMap::new(),
        }
    }

    /// The bin of a triangle of water and how much it weighs, unless it is no flat one.
    fn observe(p0: [f64; 3], p1: [f64; 3], p2: [f64; 3]) -> Option<(i32, f64)> {
        let dz01 = libm::fabs(fsub(p0[2], p1[2]));
        let dz02 = libm::fabs(fsub(p0[2], p2[2]));
        if dz01 > 1.0 || dz02 > 1.0 {
            return None;
        }
        let ux = fsub(p1[0], p0[0]);
        let uy = fsub(p1[1], p0[1]);
        let vx = fsub(p2[0], p0[0]);
        let vy = fsub(p2[1], p0[1]);
        let area2 = libm::fabs(fsub(fmul(ux, vy), fmul(uy, vx)));
        if !area2.is_finite() || area2 <= 1.0 {
            return None;
        }
        let z_avg = fmul(fadd(fadd(p0[2], p1[2]), p2[2]), INV_3);
        z_avg
            .is_finite()
            .then(|| (libm::round(fmul(z_avg, 2.0)) as i32, area2))
    }

    fn add(&mut self, (bin, weight): (i32, f64)) {
        let entry = self.bins.entry(bin).or_insert(0.0);
        *entry = fadd(*entry, weight);
    }

    fn resolve(&self) -> Option<f32> {
        let mut best: Option<(i32, f64)> = None;
        for (&bin, &weight) in &self.bins {
            let better = match best {
                None => true,
                Some((_, best_w)) => weight > best_w,
            };
            if better {
                best = Some((bin, weight));
            }
        }
        best.map(|(bin, _)| fmul(f64::from(bin), 0.5) as f32)
    }
}

struct LocalPart {
    mat_path: String,
    tint: [f32; 4],
    verts: Vec<StaticVertex>,
    indices: Vec<u32>,
}

/// What a model is drawn with, the same wherever it is placed.
struct RigidParts {
    parts: Vec<LocalPart>,
    vertices: usize,
    /// How far it reaches from where it is placed.
    reach: f64,
}

/// None for a model that has nothing to draw or cannot be drawn many times at once.
fn rigid_parts(
    install: &Install,
    mat_classes: &mut BTreeMap<String, Option<MaterialClass>>,
    cached: &CachedModel,
    skin: usize,
    mask: u64,
    draw: Option<u32>,
) -> Result<Option<RigidParts>> {
    let model = &cached.model;
    let Some(lod) = model.levels().next() else {
        return Ok(None);
    };
    let mut rigid = RigidParts {
        parts: Vec::new(),
        vertices: 0,
        reach: 0.0,
    };
    for (mi, mesh) in model.meshes.iter().enumerate() {
        if mesh.lod_mask & (1_u64 << lod.bit()) == 0
            || (mesh.group_mask != 0 && mesh.group_mask & mask == 0)
        {
            continue;
        }
        for (di, primitive) in mesh.primitives.iter().enumerate() {
            if draw.is_some_and(|d| mi != 0 || di != d as usize) {
                continue;
            }
            let Some(link) = model.material(primitive, skin) else {
                return Ok(None);
            };
            let Some(mat_path) = cached.mat_paths.get(&link).cloned() else {
                return Ok(None);
            };
            if classify_material(install, mat_classes, &mat_path)? != Some(MaterialClass::Static) {
                return Ok(None);
            }
            let Some(buffer) = mesh.buffers.get(usize::from(primitive.vertices)) else {
                return Ok(None);
            };
            let Some((verts, indices, reach)) = compact_local_primitive(buffer, &primitive.indices)
            else {
                return Ok(None);
            };
            if indices.is_empty() {
                continue;
            }
            rigid.vertices = rigid.vertices.saturating_add(verts.len());
            rigid.reach = rigid.reach.max(reach);
            rigid.parts.push(LocalPart {
                mat_path,
                tint: primitive.tint,
                verts,
                indices,
            });
        }
    }
    Ok((!rigid.parts.is_empty()).then_some(rigid))
}

impl RigidParts {
    /// None if a part is too large for a chunk.
    fn link(self, plan: &mut Plan) -> Result<Option<Vec<Link<WorldChunk>>>> {
        let radius = libm::ceil(self.reach).clamp(1.0, 32_767.0) as u16;
        let mut links = Vec::with_capacity(self.parts.len());
        for part in self.parts {
            let chunk = WorldChunk {
                priority: MaterialClass::Static.priority(),
                layer: STANDING_LAYER,
                material: plan.material(&part.mat_path, Class::World)?,
                tint: part.tint,
                origin_q16: [0, 0, 0],
                radius,
                vertices: WorldChunkVertices::Static(part.verts.into()),
                indices: part.indices.into(),
            };
            if chunk.byte_len() > MAX_WORLD_CHUNK_BYTES {
                return Ok(None);
            }
            links.push(plan.world_chunk(chunk)?);
        }
        Ok(Some(links))
    }
}

/// What a tree put up during a match is drawn with.
pub(super) fn cook_planted_tree(
    install: &Install,
    plan: &mut Plan,
) -> Result<Vec<Link<WorldChunk>>> {
    let cached = decode_model(install, &compiled(PLANTED_TREE_MODEL))?;
    let mask = cached.model.turned(cached.model.default_mask, TREE_BODY, 1);
    let rigid = rigid_parts(install, &mut BTreeMap::new(), &cached, 0, mask, None)?;
    let parts = rigid.map(|rigid| rigid.link(plan)).transpose()?;
    Ok(parts.flatten().unwrap_or_default())
}

/// The mesh groups of a tree of which only the stump is left. None for one that leaves nothing.
fn stump_mask(model: &Model) -> Option<u64> {
    let felled = model.turned(model.default_mask, TREE_BODY, 0);
    let stump = model.turned(felled, TREE_STUMP_BODY, 1);
    (stump != felled).then_some(stump)
}

/// How a tree of this model breaks up, which the game has under the name of the model.
fn cook_fall(
    install: &Install,
    plan: &mut Plan,
    model: &str,
    skin: usize,
) -> Result<Option<TreeFall>> {
    let name = model.rsplit('/').next().unwrap_or(model);
    let stem = name.split('.').next().unwrap_or(name);
    let path = format!("particles/world_destruction_fx/{stem}_destruction.vpcf");
    let Some(effect) = cook_world_effect(install, plan, &path)? else {
        return Ok(None);
    };
    let pieces = install.resource(&path, |effect| Ok(effect.external_refs()?))?;
    for piece in pieces.iter().filter(|piece| piece.name.ends_with(".vmdl")) {
        plan.wear(&piece.name, skin)?;
    }
    Ok(Some(TreeFall {
        effect,
        skin: u32::try_from(skin).map_err(|_| Error::Limit("skin of a tree"))?,
    }))
}

/// An effect made of what the world is made of. None if the game has none of this name.
pub(super) fn cook_world_effect(
    install: &Install,
    plan: &mut Plan,
    path: &str,
) -> Result<Option<NamedParticle>> {
    if !install.contains_resource(path) {
        return Ok(None);
    }
    let set = plan.distant_particle(path, Class::World)?;
    let path = compiled(path);
    Ok(Some(NamedParticle { path, set }))
}

/// Cooks the grass of a map into chunks of their own.
pub(super) fn cook_grass(
    install: &Install,
    plan: &mut Plan,
    path: &str,
    lumps: &[EntityLump],
) -> Result<Vec<Link<WorldChunk>>> {
    let bytes = install.read(path)?;
    let file = GrassFile::read(&bytes, &mut Budget::new(128 << 20))?;
    let materials = file.materials.as_flattened();
    let mut cuts = vec![Cut::default(); materials.len()];
    for (cut, material) in cuts.iter_mut().zip(materials) {
        if let Some(material) = material {
            *cut = install.resource(&compiled(material), read_cut)?;
        }
    }
    let mut chunks = Vec::new();
    for ((kind, _), cards) in grass::stand(&file, lumps, &cuts) {
        let Some(material) = &materials[kind] else {
            continue;
        };
        let link = plan.material(material, Class::World)?;
        let mut bucket = card_bucket(material, &cards);
        bucket.layer = GRASS_LAYER + kind as u16;
        let cooked = finalize_bucket(plan, bucket, link)?;
        chunks.extend(cooked.into_iter().map(|(_, chunk)| chunk));
    }
    Ok(chunks)
}

fn read_cut(resource: &heatel::Resource) -> Result<Cut> {
    let material = Source2Material::read(resource, &mut Budget::new(4 << 20))?;
    let size = |name| f64::from(material.scalar(name).unwrap_or(0.0));
    Ok(Cut {
        width: size("g_flGrassWidth"),
        height: [size("g_flGrassHeightMin"), size("g_flGrassHeightMax")],
        mirrors: !material
            .flag("F_DISABLE_TEXTURE_MIRRORING")
            .unwrap_or(false),
    })
}

fn card_bucket(material: &str, cards: &[Standing]) -> WorldBucket {
    let mut bucket = WorldBucket::new(MaterialClass::Static.priority(), 0, material.to_owned());
    let mut vertices = Vec::with_capacity(cards.len() * 4);
    for card in cards {
        let first = vertices.len() as u32;
        let [x, y, z] = grass::along(card).map(|part| part as f32);
        let tangent = [x, y, z, 1.0];
        let [r, g, b] = card.tint.map(linear_to_srgb_u8);
        let picture: [[f32; 2]; 4] = if card.mirrored {
            [[1.0, 1.0], [0.0, 1.0], [0.0, 0.0], [1.0, 0.0]]
        } else {
            [[0.0, 1.0], [1.0, 1.0], [1.0, 0.0], [0.0, 0.0]]
        };
        vertices.extend(card.corners.into_iter().zip(picture).map(|(pos, uv)| {
            RawStaticVertex {
                pos,
                // It is lit as the ground it stands on.
                normal_oct: encode_oct16([0.0, 0.0, 1.0]),
                tangent_oct: encode_tangent_oct16(tangent),
                uv,
                color: [r, g, b, u8::MAX],
            }
        }));
        // The back of a surface is lit from behind, and grass is lit alike on both of its sides.
        let corners = if grass::is_turned_away(card) {
            [0, 2, 1, 0, 3, 2]
        } else {
            [0, 1, 2, 0, 2, 3]
        };
        bucket.indices.extend(corners.map(|corner| first + corner));
    }
    bucket.vertices = RawBucketVerts::Static(vertices);
    bucket
}

/// Cook all static world geometry, terrain, water, and repeated rigid props
/// in a single placement traversal.
pub(super) fn cook_world_chunks(
    install: &Install,
    plan: &mut Plan,
    data: &WorldDescriptors,
    lumps: &[EntityLump],
) -> Result<CookedChunks> {
    let raw_placements = &data.geometry.placements;
    let mut stats = WorldCookStats {
        total_placements: u32::try_from(raw_placements.len()).unwrap_or(u32::MAX),
        ..WorldCookStats::default()
    };
    if raw_placements.is_empty() {
        return Ok(CookedChunks {
            chunks: Vec::new(),
            prop_groups: Vec::new(),
            trees: Vec::new(),
            stats,
            water_z: None,
        });
    }

    let paths: BTreeSet<String> = raw_placements
        .iter()
        .map(|raw| compiled(&raw.model))
        .collect();
    let models: BTreeMap<String, CachedModel> = paths
        .into_par_iter()
        .map(|path| decode_model(install, &path).map(|model| (path, model)))
        .collect::<Result<BTreeMap<_, _>>>()?;
    let model_at = |path: &str| models.get(path);
    let mut mat_classes: BTreeMap<String, Option<MaterialClass>> = BTreeMap::new();

    let lie_of = |source| match source {
        PlacementSource::SceneObject {
            overlay: Some(order),
            ..
        } => Lie::OnGround(order),
        _ => Lie::Standing,
    };

    // Lightweight transform-only pass to group repeated rigid prop placements.
    let mut rigid_groups: BTreeMap<InstKey, Vec<(usize, RigidPose)>> = BTreeMap::new();
    for (idx, raw) in raw_placements.iter().enumerate() {
        if lie_of(raw.source) != Lie::Standing {
            // Instances of one group are drawn at once, and other overlays may lie between them.
            stats.overlay_placements = stats.overlay_placements.saturating_add(1);
            continue;
        }
        let body = entity_body(lumps, raw.source);
        if body.is_some() {
            stats.body_selected_placements = stats.body_selected_placements.saturating_add(1);
        }
        let draw = raw.draw_call.and_then(|d| u32::try_from(d).ok());
        if raw.material_overrides.is_empty()
            && let Some(rigid) = rigid_transform(raw.transform)
        {
            let key = InstKey {
                is_tree: Placed::at(lumps, raw.source, &BTreeSet::new()) == Placed::Tree,
                model: compiled(&raw.model),
                body,
                draw,
                skin: raw.skin.clone(),
            };
            rigid_groups.entry(key).or_default().push((idx, rigid));
        }
    }

    let mut instanced_flag = vec![false; raw_placements.len()];
    let mut prop_groups: Vec<StaticPropGroup> = Vec::new();
    let mut trees: Vec<TreeGroup> = Vec::new();

    for (
        InstKey {
            is_tree,
            model: model_path,
            body,
            draw,
            skin: skin_name,
        },
        entries,
    ) in rigid_groups
    {
        if entries.len() < 2 && !is_tree {
            continue;
        }
        let Some(cached) = model_at(&model_path) else {
            continue;
        };
        let model = &cached.model;
        let skin = resolve_skin(model, skin_name.as_deref());
        let mask = model.body_mask(body).unwrap_or(model.default_mask);
        let max_scale = entries
            .iter()
            .map(|(_, (_, _, s))| f64::from(*s))
            .fold(0.0_f64, f64::max);
        let mut cook = |mask| rigid_parts(install, &mut mat_classes, cached, skin, mask, draw);
        let Some(rigid) = cook(mask)? else {
            continue;
        };
        if fmul(rigid.reach, max_scale) > 32_767.0
            || !is_tree
                && rigid.vertices.saturating_mul(entries.len() - 1) < MIN_INSTANCED_SAVED_VERTS
        {
            continue;
        }
        let stump = match is_tree.then(|| stump_mask(model)).flatten() {
            Some(stump_mask) => cook(stump_mask)?,
            None => None,
        };
        let reach = rigid.reach;
        let Some(parts) = rigid.link(plan)? else {
            continue;
        };

        let mut instances = Vec::with_capacity(entries.len());
        for (p_idx, (origin_q16, rotation, scale)) in entries {
            instanced_flag[p_idx] = true;
            let radius = libm::ceil(fmul(reach, f64::from(scale))).clamp(1.0, 32_767.0) as u16;
            instances.push(StaticPropInstance {
                origin_q16,
                rotation,
                scale,
                radius,
                tint: raw_placements[p_idx].tint,
            });
        }
        stats.instanced_groups = stats.instanced_groups.saturating_add(1);
        stats.instanced_placements = stats
            .instanced_placements
            .saturating_add(u32::try_from(instances.len()).unwrap_or(u32::MAX));
        let group = StaticPropGroup { parts, instances };
        if !is_tree {
            prop_groups.push(group);
            continue;
        }
        let stump = stump.map(|stump| stump.link(plan)).transpose()?.flatten();
        trees.push(TreeGroup {
            standing: group,
            stump: stump.unwrap_or_default(),
            fall: cook_fall(install, plan, &model_path, skin)?,
        });
    }

    // Main pass over remaining non-instanced placements (terrain, water, static props/overlays).
    let mut emits = Vec::new();

    for (p_idx, raw) in raw_placements.iter().enumerate() {
        if instanced_flag[p_idx] {
            stats.resolved_placements = stats.resolved_placements.saturating_add(1);
            continue;
        }
        let model_path = compiled(&raw.model);
        let Some(cached) = model_at(&model_path) else {
            stats.dropped_missing_model = stats.dropped_missing_model.saturating_add(1);
            continue;
        };
        let model = &cached.model;
        let Some(lod) = model.levels().next() else {
            stats.dropped_missing_model = stats.dropped_missing_model.saturating_add(1);
            continue;
        };
        let skin = resolve_skin(model, raw.skin.as_deref());
        let body = entity_body(lumps, raw.source);
        let mask = model.body_mask(body).unwrap_or(model.default_mask);
        let Some((normal_mat, flip)) = normal_matrix(raw.transform) else {
            stats.dropped_invalid_geometry = stats.dropped_invalid_geometry.saturating_add(1);
            continue;
        };
        stats.resolved_placements = stats.resolved_placements.saturating_add(1);

        for (mi, mesh) in model.meshes.iter().enumerate() {
            if mesh.lod_mask & (1_u64 << lod.bit()) == 0
                || (mesh.group_mask != 0 && mesh.group_mask & mask == 0)
            {
                continue;
            }
            for (di, primitive) in mesh.primitives.iter().enumerate() {
                if raw.draw_call.is_some_and(|d| mi != 0 || di != d) {
                    continue;
                }
                let override_raw = raw
                    .material_overrides
                    .iter()
                    .find(|o| o.mesh == mi && o.draw_call.is_none_or(|d| d == di));
                let mat_path = if let Some(ov) = override_raw {
                    compiled(&ov.material)
                } else {
                    let Some(link) = model.material(primitive, skin) else {
                        stats.dropped_missing_material =
                            stats.dropped_missing_material.saturating_add(1);
                        continue;
                    };
                    let Some(path) = cached.mat_paths.get(&link) else {
                        stats.dropped_missing_material =
                            stats.dropped_missing_material.saturating_add(1);
                        continue;
                    };
                    path.clone()
                };
                let Some(class) = classify_material(install, &mut mat_classes, &mat_path)? else {
                    stats.dropped_unsupported_shader =
                        stats.dropped_unsupported_shader.saturating_add(1);
                    continue;
                };
                let Some(buffer) = mesh.buffers.get(usize::from(primitive.vertices)) else {
                    stats.dropped_invalid_geometry =
                        stats.dropped_invalid_geometry.saturating_add(1);
                    continue;
                };
                let (_, mat_link) = logical_link::<Material>(&mat_path, &[Class::World as u8])?;

                let mut tint = [
                    f64::from(raw.tint[0]),
                    f64::from(raw.tint[1]),
                    f64::from(raw.tint[2]),
                    f64::from(raw.tint[3]),
                ];
                for (c, factor) in tint.iter_mut().zip(primitive.tint) {
                    *c = fmul(*c, f64::from(factor));
                }
                if let Some(rgb) = override_raw.and_then(|o| o.linear_tint) {
                    tint[0] = f64::from(rgb[0]);
                    tint[1] = f64::from(rgb[1]);
                    tint[2] = f64::from(rgb[2]);
                }

                let xform = PlacementTransform {
                    matrix: raw.transform,
                    normal: normal_mat,
                    flip,
                    tint,
                };
                emits.push(PrimitiveEmit {
                    class,
                    lie: lie_of(raw.source),
                    nth: p_idx,
                    mat_path,
                    mat_link,
                    data: buffer,
                    src_indices: &primitive.indices,
                    xform,
                });
            }
        }
    }

    let made = crate::parallel::in_order(&emits, |emit| Ok(world_primitive(emit)))?;
    let mut buckets: BTreeMap<BucketKey, WorldBucket> = BTreeMap::new();
    let mut water_hist = WaterZHistogram::new();
    for primitive in made {
        let Some((parts, water)) = primitive else {
            stats.dropped_invalid_geometry = stats.dropped_invalid_geometry.saturating_add(1);
            continue;
        };
        water.into_iter().for_each(|seen| water_hist.add(seen));
        for (key, part) in parts {
            match buckets.entry(key) {
                Entry::Vacant(place) => {
                    place.insert(part);
                }
                Entry::Occupied(place) => {
                    let bucket = place.into_mut();
                    let base = bucket.vertices.len() as u32;
                    bucket.vertices.append(part.vertices);
                    bucket.indices.extend(part.indices.iter().map(|i| i + base));
                }
            }
        }
    }

    lay(&mut buckets)?;

    // Finalize buckets into bounded `<= 12 MiB` (max `<= 16 MiB`) `WorldChunk`s with tight AABBs.
    let mut chunk_links: Vec<Link<WorldChunk>> = Vec::new();
    for bucket in buckets.into_values() {
        if bucket.indices.is_empty() {
            continue;
        }
        let mat_link = plan.material(&bucket.mat_path, Class::World)?;
        let produced = finalize_bucket(plan, bucket, mat_link)?;
        let count = u32::try_from(produced.len()).unwrap_or(u32::MAX);
        match produced.first().map(|(pri, _)| *pri) {
            Some(0) => stats.terrain_chunks = stats.terrain_chunks.saturating_add(count),
            Some(1) => stats.water_chunks = stats.water_chunks.saturating_add(count),
            Some(_) => stats.prop_chunks = stats.prop_chunks.saturating_add(count),
            None => {}
        }
        for (_, link) in produced {
            chunk_links.push(link);
        }
    }

    prop_groups.sort_by(|a, b| a.parts.cmp(&b.parts));

    Ok(CookedChunks {
        chunks: chunk_links,
        prop_groups,
        trees,
        stats,
        water_z: water_hist.resolve(),
    })
}

fn finalize_bucket(
    plan: &mut Plan,
    bucket: WorldBucket,
    mat_link: Link<Material>,
) -> Result<Vec<(u8, Link<WorldChunk>)>> {
    let raw_bytes = bucket
        .vertices
        .len()
        .saturating_mul(bucket.vertices.vertex_stride())
        .saturating_add(bucket.indices.len().saturating_mul(size_of::<u32>()));
    let (center, radius) = bounds_for_indices(&bucket.vertices, &bucket.indices);

    if raw_bytes <= CHUNK_SOFT_BYTES && radius <= MAX_CHUNK_RADIUS {
        let chunk = build_world_chunk(
            (bucket.priority, bucket.layer),
            mat_link,
            &bucket.vertices,
            &bucket.indices,
            center,
            radius,
        )?;
        return Ok(vec![(bucket.priority, plan.world_chunk(chunk)?)]);
    }

    // Split spatially by 8192u cells and sub-chunk by `CHUNK_SOFT_BYTES`.
    let mut cells: BTreeMap<[i32; 2], Vec<u32>> = BTreeMap::new();
    for &[a, b, c] in bucket.indices.as_chunks::<3>().0 {
        let pa = bucket.vertices.pos_at(a as usize);
        let pb = bucket.vertices.pos_at(b as usize);
        let pc = bucket.vertices.pos_at(c as usize);
        let cx = fmul(fadd(fadd(pa[0], pb[0]), pc[0]), INV_3);
        let cy = fmul(fadd(fadd(pa[1], pb[1]), pc[1]), INV_3);
        let cell = [
            libm::floor(fmul(cx, INV_8192)) as i32,
            libm::floor(fmul(cy, INV_8192)) as i32,
        ];
        cells.entry(cell).or_default().extend_from_slice(&[a, b, c]);
    }

    let stride = bucket.vertices.vertex_stride();
    let max_tris_per_sub =
        (CHUNK_SOFT_BYTES / (stride.saturating_mul(3).saturating_add(12))).max(1024);
    let mut out = Vec::new();
    for cell_indices in cells.into_values() {
        for sub in cell_indices.chunks(max_tris_per_sub * 3) {
            let (sub_center, sub_radius) = bounds_for_indices(&bucket.vertices, sub);
            let chunk = build_world_chunk(
                (bucket.priority, bucket.layer),
                mat_link,
                &bucket.vertices,
                sub,
                sub_center,
                sub_radius,
            )?;
            out.push((bucket.priority, plan.world_chunk(chunk)?));
        }
    }
    Ok(out)
}

fn bounds_for_indices(vertices: &RawBucketVerts, indices: &[u32]) -> ([f64; 3], f64) {
    let mut min_p = [f64::INFINITY; 3];
    let mut max_p = [f64::NEG_INFINITY; 3];
    for &idx in indices {
        let p = vertices.pos_at(idx as usize);
        for k in 0..3 {
            min_p[k] = min_p[k].min(p[k]);
            max_p[k] = max_p[k].max(p[k]);
        }
    }
    let center = [
        fmul(fadd(min_p[0], max_p[0]), 0.5),
        fmul(fadd(min_p[1], max_p[1]), 0.5),
        fmul(fadd(min_p[2], max_p[2]), 0.5),
    ];
    let mut max_r2 = 0.0_f64;
    for &idx in indices {
        let p = vertices.pos_at(idx as usize);
        let dx = fsub(p[0], center[0]);
        let dy = fsub(p[1], center[1]);
        let dz = fsub(p[2], center[2]);
        let r2 = fadd(fadd(fmul(dx, dx), fmul(dy, dy)), fmul(dz, dz));
        max_r2 = max_r2.max(r2);
    }
    (center, libm::sqrt(max_r2))
}

fn build_world_chunk(
    (priority, layer): (u8, u16),
    mat_link: Link<Material>,
    vertices: &RawBucketVerts,
    src_indices: &[u32],
    center: [f64; 3],
    radius: f64,
) -> Result<WorldChunk> {
    let origin_q16 = [
        wide_clamp(center[0]),
        wide_clamp(center[1]),
        wide_clamp(center[2]),
    ];
    let origin_exact = [
        fmul(f64::from(origin_q16[0]), INV_65536),
        fmul(f64::from(origin_q16[1]), INV_65536),
        fmul(f64::from(origin_q16[2]), INV_65536),
    ];
    let mut remap = vec![u32::MAX; vertices.len()];
    let mut indices = Vec::with_capacity(src_indices.len());
    let packed_verts = match vertices {
        RawBucketVerts::Static(src) => {
            let mut dst = Vec::new();
            for &idx in src_indices {
                let i = idx as usize;
                if remap[i] == u32::MAX {
                    let v = &src[i];
                    remap[i] = dst.len() as u32;
                    dst.push(StaticVertex {
                        position: [
                            fsub(v.pos[0], origin_exact[0]) as f32,
                            fsub(v.pos[1], origin_exact[1]) as f32,
                            fsub(v.pos[2], origin_exact[2]) as f32,
                        ],
                        normal_oct: v.normal_oct,
                        tangent_oct: v.tangent_oct,
                        uv: v.uv,
                        color: v.color,
                    });
                }
                indices.push(remap[i]);
            }
            WorldChunkVertices::Static(dst.into())
        }
        RawBucketVerts::Terrain(src) => {
            let mut dst = Vec::new();
            for &idx in src_indices {
                let i = idx as usize;
                if remap[i] == u32::MAX {
                    let v = &src[i];
                    remap[i] = dst.len() as u32;
                    dst.push(TerrainVertex {
                        base: StaticVertex {
                            position: [
                                fsub(v.pos[0], origin_exact[0]) as f32,
                                fsub(v.pos[1], origin_exact[1]) as f32,
                                fsub(v.pos[2], origin_exact[2]) as f32,
                            ],
                            normal_oct: v.normal_oct,
                            tangent_oct: v.tangent_oct,
                            uv: v.uv,
                            color: v.color,
                        },
                        blend: v.blend,
                        softness: v.softness,
                    });
                }
                indices.push(remap[i]);
            }
            WorldChunkVertices::Terrain(dst.into())
        }
    };
    let radius_u16 = libm::ceil(fadd(radius, 1.0)).clamp(1.0, 32_767.0) as u16;
    Ok(WorldChunk {
        priority,
        layer,
        material: mat_link,
        tint: [1.0; 4],
        origin_q16,
        radius: radius_u16,
        vertices: packed_verts,
        indices: indices.into(),
    })
}

fn wide_clamp(value: f64) -> i32 {
    let scaled = libm::round(fmul(value, 65536.0));
    if !scaled.is_finite() {
        0
    } else {
        scaled.clamp(f64::from(i32::MIN), f64::from(i32::MAX)) as i32
    }
}

pub(super) fn decode_model(install: &Install, compiled_path: &str) -> Result<CachedModel> {
    let mut scratch = Plan::new(gemdota_assets::Tier::Bc, 0);
    let model = install.resource(compiled_path, |resource| {
        super::models::read(install, resource, None, Class::World, None, &mut scratch)
    })?;
    let mut mat_paths = BTreeMap::new();
    for skin in &model.skins {
        for &link in &skin.materials {
            if let Some(p) = scratch.pending_path(link.id()) {
                mat_paths.insert(link, p.to_owned());
            }
        }
    }
    for mesh in &model.meshes {
        for prim in &mesh.primitives {
            if let Some(p) = scratch.pending_path(prim.material.id()) {
                mat_paths.insert(prim.material, p.to_owned());
            }
        }
    }
    Ok(CachedModel { model, mat_paths })
}

fn classify_material(
    install: &Install,
    cache: &mut BTreeMap<String, Option<MaterialClass>>,
    compiled_path: &str,
) -> Result<Option<MaterialClass>> {
    if let Some(&hit) = cache.get(compiled_path) {
        return Ok(hit);
    }
    let class = install.resource(compiled_path, |resource| {
        let mat = heatel::material::Source2Material::read(resource, &mut Budget::new(4 << 20))?;
        let shader = mat.shader_name().trim_end_matches(".vfx");
        let class = match shader {
            "multiblend" | "dota_terrain" => Some(MaterialClass::Terrain),
            "water_dota" => Some(MaterialClass::Water),
            "global_lit_simple" | "hero" | "hero_fluid" | "crystal" => Some(MaterialClass::Static),
            _ => None,
        };
        Ok(class)
    })?;
    cache.insert(compiled_path.to_owned(), class);
    Ok(class)
}

pub(super) fn resolve_skin(model: &Model, skin: Option<&str>) -> usize {
    let Some(name) = skin else {
        return 0;
    };
    model
        .skins
        .iter()
        .position(|s| s.name == name)
        .or_else(|| {
            name.parse::<usize>()
                .ok()
                .filter(|&i| i < model.skins.len())
        })
        .unwrap_or(0)
}

#[derive(Clone, Copy)]
struct PlacementTransform {
    matrix: [[f32; 4]; 3],
    normal: [[f64; 3]; 3],
    flip: bool,
    tint: [f64; 4],
}

fn dot3(a: [f64; 3], b: [f64; 3]) -> f64 {
    fadd(fadd(fmul(a[0], b[0]), fmul(a[1], b[1])), fmul(a[2], b[2]))
}

fn mul_mat3(m: [[f64; 3]; 3], v: [f32; 3]) -> [f64; 3] {
    let x = f64::from(v[0]);
    let y = f64::from(v[1]);
    let z = f64::from(v[2]);
    [
        dot3(m[0], [x, y, z]),
        dot3(m[1], [x, y, z]),
        dot3(m[2], [x, y, z]),
    ]
}

fn normalize_or(v: [f64; 3], fallback: [f32; 3]) -> [f32; 3] {
    let len2 = dot3(v, v);
    if len2 > 1e-12 && len2.is_finite() {
        let inv = libm::pow(libm::sqrt(len2), -1.0);
        [
            fmul(v[0], inv) as f32,
            fmul(v[1], inv) as f32,
            fmul(v[2], inv) as f32,
        ]
    } else {
        fallback
    }
}

fn normal_matrix(m: [[f32; 4]; 3]) -> Option<([[f64; 3]; 3], bool)> {
    let [a, b, c, _] = m[0].map(f64::from);
    let [d, e, f, _] = m[1].map(f64::from);
    let [g, h, i, _] = m[2].map(f64::from);
    let c00 = fsub(fmul(e, i), fmul(f, h));
    let c01 = fneg(fsub(fmul(d, i), fmul(f, g)));
    let c02 = fsub(fmul(d, h), fmul(e, g));
    let det = fadd(fadd(fmul(a, c00), fmul(b, c01)), fmul(c, c02));
    if !det.is_finite() || libm::fabs(det) < 1e-12 {
        return None;
    }
    let sign = if det < 0.0 { -1.0 } else { 1.0 };
    let cof = [
        [fmul(c00, sign), fmul(c01, sign), fmul(c02, sign)],
        [
            fmul(fneg(fsub(fmul(b, i), fmul(c, h))), sign),
            fmul(fsub(fmul(a, i), fmul(c, g)), sign),
            fmul(fneg(fsub(fmul(a, h), fmul(b, g))), sign),
        ],
        [
            fmul(fsub(fmul(b, f), fmul(c, e)), sign),
            fmul(fneg(fsub(fmul(a, f), fmul(c, d))), sign),
            fmul(fsub(fmul(a, e), fmul(b, d)), sign),
        ],
    ];
    Some((cof, det < 0.0))
}

pub(super) fn rigid_transform(m: [[f32; 4]; 3]) -> Option<RigidPose> {
    let c0 = [f64::from(m[0][0]), f64::from(m[1][0]), f64::from(m[2][0])];
    let c1 = [f64::from(m[0][1]), f64::from(m[1][1]), f64::from(m[2][1])];
    let c2 = [f64::from(m[0][2]), f64::from(m[1][2]), f64::from(m[2][2])];
    let s0 = libm::sqrt(dot3(c0, c0));
    let s1 = libm::sqrt(dot3(c1, c1));
    let s2 = libm::sqrt(dot3(c2, c2));
    if !(s0.is_finite() && s1.is_finite() && s2.is_finite()) {
        return None;
    }
    let smin = s0.min(s1).min(s2);
    let smax = s0.max(s1).max(s2);
    if smin <= 1e-4 || fdiv(fsub(smax, smin), smax) > 0.02 {
        return None;
    }
    let r0 = [fdiv(c0[0], s0), fdiv(c0[1], s0), fdiv(c0[2], s0)];
    let r1 = [fdiv(c1[0], s1), fdiv(c1[1], s1), fdiv(c1[2], s1)];
    let r2 = [fdiv(c2[0], s2), fdiv(c2[1], s2), fdiv(c2[2], s2)];
    if libm::fabs(dot3(r0, r1)) > 0.02
        || libm::fabs(dot3(r0, r2)) > 0.02
        || libm::fabs(dot3(r1, r2)) > 0.02
    {
        return None;
    }
    let det = fadd(
        fsub(
            fmul(r0[0], fsub(fmul(r1[1], r2[2]), fmul(r1[2], r2[1]))),
            fmul(r1[0], fsub(fmul(r0[1], r2[2]), fmul(r0[2], r2[1]))),
        ),
        fmul(r2[0], fsub(fmul(r0[1], r1[2]), fmul(r0[2], r1[1]))),
    );
    if !det.is_finite() || det <= 0.5 {
        return None;
    }
    let rows = [
        [r0[0], r1[0], r2[0]],
        [r0[1], r1[1], r2[1]],
        [r0[2], r1[2], r2[2]],
    ];
    let quat = mat3_to_quat(rows)?;
    let scale = fmul(fadd(fadd(s0, s1), s2), INV_3) as f32;
    let mut origin = [0_i32; 3];
    for (dst, t) in origin.iter_mut().zip([m[0][3], m[1][3], m[2][3]]) {
        let w = wide(t, 16).ok()?;
        *dst = i32::try_from(w).ok()?;
    }
    Some((origin, quat, scale))
}

fn mat3_to_quat(r: [[f64; 3]; 3]) -> Option<[f32; 4]> {
    let [m00, m01, m02] = r[0];
    let [m10, m11, m12] = r[1];
    let [m20, m21, m22] = r[2];
    let trace = fadd(fadd(m00, m11), m22);
    let (x, y, z, w) = if trace > 0.0 {
        let s = fmul(libm::sqrt(fadd(trace, 1.0)), 2.0);
        (
            fdiv(fsub(m21, m12), s),
            fdiv(fsub(m02, m20), s),
            fdiv(fsub(m10, m01), s),
            fmul(0.25, s),
        )
    } else if m00 > m11 && m00 > m22 {
        let s = fmul(libm::sqrt(fsub(fsub(fadd(1.0, m00), m11), m22)), 2.0);
        (
            fmul(0.25, s),
            fdiv(fadd(m01, m10), s),
            fdiv(fadd(m02, m20), s),
            fdiv(fsub(m21, m12), s),
        )
    } else if m11 > m22 {
        let s = fmul(libm::sqrt(fsub(fsub(fadd(1.0, m11), m00), m22)), 2.0);
        (
            fdiv(fadd(m01, m10), s),
            fmul(0.25, s),
            fdiv(fadd(m12, m21), s),
            fdiv(fsub(m02, m20), s),
        )
    } else {
        let s = fmul(libm::sqrt(fsub(fsub(fadd(1.0, m22), m00), m11)), 2.0);
        (
            fdiv(fadd(m02, m20), s),
            fdiv(fadd(m12, m21), s),
            fmul(0.25, s),
            fdiv(fsub(m10, m01), s),
        )
    };
    let len = libm::sqrt(fadd(
        fadd(fmul(x, x), fmul(y, y)),
        fadd(fmul(z, z), fmul(w, w)),
    ));
    if !len.is_finite() || len <= 1e-6 {
        return None;
    }
    Some([
        fdiv(x, len) as f32,
        fdiv(y, len) as f32,
        fdiv(z, len) as f32,
        fdiv(w, len) as f32,
    ])
}

fn transform_point_f64(m: [[f32; 4]; 3], pos: [i64; 3]) -> Option<[f64; 3]> {
    let x = fmul(pos[0] as f64, INV_65536);
    let y = fmul(pos[1] as f64, INV_65536);
    let z = fmul(pos[2] as f64, INV_65536);
    let mut out = [0.0_f64; 3];
    for (dst, row) in out.iter_mut().zip(m) {
        let v = fadd(
            fadd(fmul(f64::from(row[0]), x), fmul(f64::from(row[1]), y)),
            fadd(fmul(f64::from(row[2]), z), f64::from(row[3])),
        );
        if !v.is_finite() {
            return None;
        }
        *dst = v;
    }
    Some(out)
}

fn compact_local_primitive(
    data: &VertexBuffer,
    src_indices: &[u32],
) -> Option<(Vec<StaticVertex>, Vec<u32>, f64)> {
    let uv = &data
        .attributes
        .iter()
        .find(|a| a.semantic == "TEXCOORD" && a.index == 0)?
        .values;
    let n = data.positions.len();
    if uv.len() != n || data.normals.len() != n || data.tangents.len() != n {
        return None;
    }
    let paint = data
        .attributes
        .iter()
        .find(|a| a.semantic == "TEXCOORD" && a.index == 3 && a.values.len() == n)
        .or_else(|| {
            data.attributes
                .iter()
                .find(|a| a.semantic == "COLOR" && a.index == 0 && a.values.len() == n)
        })
        .map(|a| &a.values);

    let mut remap = vec![u32::MAX; n];
    let mut verts = Vec::new();
    let mut indices = Vec::with_capacity(src_indices.len());
    let mut max_r2 = 0.0_f64;
    for &[a, b, c] in src_indices.as_chunks::<3>().0 {
        for idx in [a, b, c] {
            let i = idx as usize;
            if i >= n {
                return None;
            }
            if remap[i] == u32::MAX {
                let raw = data.positions.get(i)?;
                let px = fmul(raw[0] as f64, INV_65536);
                let py = fmul(raw[1] as f64, INV_65536);
                let pz = fmul(raw[2] as f64, INV_65536);
                let r2 = fadd(fadd(fmul(px, px), fmul(py, py)), fmul(pz, pz));
                max_r2 = max_r2.max(r2);
                let color = if let Some(p) = paint {
                    [
                        unorm_u8(f64::from(p[i][0])),
                        unorm_u8(f64::from(p[i][1])),
                        unorm_u8(f64::from(p[i][2])),
                        unorm_u8(f64::from(p[i][3])),
                    ]
                } else {
                    [255; 4]
                };
                remap[i] = verts.len() as u32;
                verts.push(StaticVertex {
                    position: [px as f32, py as f32, pz as f32],
                    normal_oct: encode_oct16(data.normals[i]),
                    tangent_oct: encode_tangent_oct16(data.tangents[i]),
                    uv: [uv[i][0], uv[i][1]],
                    color,
                });
            }
            indices.push(remap[i]);
        }
    }
    Some((verts, indices, libm::sqrt(max_r2)))
}

struct PrimitiveEmit<'a> {
    class: MaterialClass,
    lie: Lie,
    /// Which placement of the map it is of.
    nth: usize,
    mat_path: String,
    mat_link: Link<Material>,
    data: &'a VertexBuffer,
    src_indices: &'a [u32],
    xform: PlacementTransform,
}

/// The buckets that one primitive fills alone, and the water it shows.
type MadePrimitive = (BTreeMap<BucketKey, WorldBucket>, Vec<(i32, f64)>);

fn world_primitive(emit: &PrimitiveEmit<'_>) -> Option<MadePrimitive> {
    let &PrimitiveEmit {
        class,
        lie,
        nth,
        ref mat_path,
        mat_link,
        data,
        src_indices,
        xform,
    } = emit;
    let mut buckets: BTreeMap<BucketKey, WorldBucket> = BTreeMap::new();
    let mut water = Vec::new();
    let uv = data
        .attributes
        .iter()
        .find(|a| a.semantic == "TEXCOORD" && a.index == 0)
        .map(|a| &a.values)?;
    let n = data.positions.len();
    if uv.len() != n || data.normals.len() != n || data.tangents.len() != n {
        return None;
    }
    let channel = |semantic: &str, index| {
        data.attributes
            .iter()
            .find(|a| a.semantic == semantic && a.index == index && a.values.len() == n)
            .map(|a| &a.values)
    };
    let blend = channel("TEXCOORD", 1);
    let softness = channel("TEXCOORD", 2);
    let paint = channel("TEXCOORD", 3).or_else(|| channel("COLOR", 0));

    let priority = class.priority();
    let is_water = class == MaterialClass::Water;

    // Partition every world surface (terrain, water, and static props) into spatial 4096u cells
    // so GPU frustum culling skips off-screen chunks across shadow, main, and reflection passes.
    let mut cell_remaps: BTreeMap<[i32; 2], BTreeMap<usize, u32>> = BTreeMap::new();

    for &[a, b, c] in src_indices.as_chunks::<3>().0 {
        let tri = if xform.flip { [a, c, b] } else { [a, b, c] };
        let mut world_pos = [[0.0_f64; 3]; 3];
        let mut valid = true;
        for (slot, &idx) in tri.iter().enumerate() {
            let Some(raw) = data.positions.get(idx as usize) else {
                valid = false;
                break;
            };
            let Some(p) = transform_point_f64(xform.matrix, raw) else {
                valid = false;
                break;
            };
            world_pos[slot] = p;
        }
        if !valid {
            continue;
        }
        if is_water {
            water.extend(WaterZHistogram::observe(
                world_pos[0],
                world_pos[1],
                world_pos[2],
            ));
        }
        let cx = fmul(
            fadd(fadd(world_pos[0][0], world_pos[1][0]), world_pos[2][0]),
            INV_3,
        );
        let cy = fmul(
            fadd(fadd(world_pos[0][1], world_pos[1][1]), world_pos[2][1]),
            INV_3,
        );
        let cell = [
            libm::floor(fmul(cx, INV_4096)) as i32,
            libm::floor(fmul(cy, INV_4096)) as i32,
        ];

        let bucket = buckets
            .entry(BucketKey {
                priority,
                lie,
                material: mat_link,
                cell,
            })
            .or_insert_with(|| WorldBucket::new(priority, nth, mat_path.clone()));

        for (idx, pos) in tri.into_iter().zip(world_pos) {
            let i = idx as usize;
            let mapped = cell_remaps.entry(cell).or_default().get(&i).copied();
            let out_idx = if let Some(existing) = mapped {
                existing
            } else {
                let nrm = normalize_or(mul_mat3(xform.normal, data.normals[i]), [0.0, 0.0, 1.0]);
                let t = data.tangents[i];
                let tan = normalize_or(mul_mat3(xform.normal, [t[0], t[1], t[2]]), [1.0, 0.0, 0.0]);
                let hand = if xform.flip {
                    fneg(f64::from(t[3])) as f32
                } else {
                    t[3]
                };
                let mut lin = xform.tint;
                if let Some(p) = paint {
                    for k in 0..3 {
                        lin[k] = fmul(lin[k], srgb_to_linear(f64::from(p[i][k]).min(1.0)));
                    }
                    lin[3] = fmul(lin[3], f64::from(p[i][3]));
                }
                let color = [
                    linear_to_srgb_u8(lin[0]),
                    linear_to_srgb_u8(lin[1]),
                    linear_to_srgb_u8(lin[2]),
                    unorm_u8(lin[3]),
                ];
                let normal_oct = encode_oct16(nrm);
                let tangent_oct = encode_tangent_oct16([tan[0], tan[1], tan[2], hand]);
                let uv0 = [uv[i][0], uv[i][1]];
                let next = match &mut bucket.vertices {
                    RawBucketVerts::Static(verts) => {
                        let next = verts.len() as u32;
                        verts.push(RawStaticVertex {
                            pos,
                            normal_oct,
                            tangent_oct,
                            uv: uv0,
                            color,
                        });
                        next
                    }
                    RawBucketVerts::Terrain(verts) => {
                        let b_val =
                            blend.map_or([0_u8; 4], |a| a[i].map(|v| unorm_u8(f64::from(v))));
                        let s_val =
                            softness.map_or([0_u8; 4], |a| a[i].map(|v| unorm_u8(f64::from(v))));
                        let next = verts.len() as u32;
                        verts.push(RawTerrainVertex {
                            pos,
                            normal_oct,
                            tangent_oct,
                            uv: uv0,
                            color,
                            blend: b_val,
                            softness: s_val,
                        });
                        next
                    }
                };
                cell_remaps.entry(cell).or_default().insert(i, next);
                next
            };
            bucket.indices.push(out_idx);
        }
    }
    Some((buckets, water))
}

#[cfg(test)]
mod tests {
    use super::*;

    const DIRT: [u8; 16] = [3; 16];
    const PETALS: [u8; 16] = [2; 16];
    const STONES: [u8; 16] = [1; 16];

    /// The layers of buckets that hold something of a material and first came up at that place of
    /// the map, each in a cell of its own.
    fn layers<const N: usize>(buckets: [(Lie, [u8; 16], usize); N]) -> [u16; N] {
        let key = |cell: usize| {
            let (lie, material, _) = buckets[cell];
            BucketKey {
                priority: 1,
                lie,
                material: Link::from_digest(material),
                cell: [cell as i32, 0],
            }
        };
        let mut laid: BTreeMap<_, _> = (0..N)
            .map(|cell| {
                (
                    key(cell),
                    WorldBucket::new(1, buckets[cell].2, String::new()),
                )
            })
            .collect();
        lay(&mut laid).expect("few enough overlays");
        std::array::from_fn(|cell| laid[&key(cell)].layer)
    }

    #[test]
    fn overlays_lie_by_the_order_they_are_authored_with() {
        let [stones, petals, dirt] = layers([
            (Lie::OnGround(2), STONES, 0),
            (Lie::OnGround(-1), PETALS, 1),
            (Lie::OnGround(1), DIRT, 2),
        ]);
        assert!(petals < dirt);
        assert!(dirt < stones);
    }

    #[test]
    fn overlays_of_one_order_lie_as_the_map_has_them_whatever_they_are_made_of() {
        let [stones, dirt] = layers([(Lie::OnGround(0), STONES, 8), (Lie::OnGround(0), DIRT, 3)]);
        assert!(dirt < stones);
    }

    /// Or the seam between two cells would show.
    #[test]
    fn overlays_of_one_kind_are_on_one_layer_in_all_cells() {
        let [here, stones, there] = layers([
            (Lie::OnGround(0), DIRT, 1),
            (Lie::OnGround(0), STONES, 4),
            (Lie::OnGround(0), DIRT, 9),
        ]);
        assert_eq!(here, there);
        assert!(here < stones);
    }

    #[test]
    fn grass_grows_over_all_that_lies_on_the_ground_and_under_all_that_stands() {
        let [dirt, tree] = layers([
            (Lie::OnGround(i32::MAX), DIRT, 0),
            (Lie::Standing, STONES, 1),
        ]);
        assert!(dirt < GRASS_LAYER);
        let kinds = heatel::world::GRASS_MATERIALS * usize::from(u8::MAX);
        assert!(usize::from(GRASS_LAYER) + kinds < usize::from(tree));
    }
}
