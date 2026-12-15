//! Single-traversal cook-time world geometry chunker.
//!
//! Decodes each unique static `.vmdl_c` model once, classifies repeated rigid
//! props into hardware-instanced `StaticPropGroup`s referencing compact 32 B
//! `StaticVertex` chunks, tiles terrain into compact 40 B `TerrainVertex`
//! chunks, and packs water and remaining static props into compact 32 B
//! `StaticVertex` chunks (each strictly `<= 16 MiB` raw, tightly bounded for
//! GPU frustum culling).
use std::collections::BTreeMap;

use heatel::{
    Budget,
    world::{EntityLump, PlacementSource, WorldDescriptors},
};

use super::{Install, Plan, fields::wide, install::compiled};
use crate::{
    Link, Material, Model, Result, StaticPropGroup, StaticPropInstance, StaticVertex,
    TerrainVertex, WorldChunk, WorldChunkVertices, WorldCookStats,
    descriptor::logical_link,
    model::VertexBuffer,
    texture::Class,
    world::{
        MAX_WORLD_CHUNK_BYTES, Placement, encode_oct16, encode_tangent_oct16, linear_to_srgb_u8,
        unorm_u8,
    },
};

const INV_65536: f64 = 1.0 / 65536.0;
const INV_12_92: f64 = 0.077_399_380_804_953_56;
const INV_1_055: f64 = 0.947_867_298_578_199_1;
const BIAS_1_055: f64 = 0.052_132_701_421_800_95;
const INV_4096: f64 = 1.0 / 4096.0;
const INV_8192: f64 = 1.0 / 8192.0;
const INV_3: f64 = 1.0 / 3.0;
const CHUNK_SOFT_BYTES: usize = 12 << 20;
const MAX_CHUNK_RADIUS: f64 = 30_000.0;
const MIN_INSTANCED_SAVED_VERTS: usize = 4_000;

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

struct CachedModel {
    model: Model,
    mat_paths: BTreeMap<Link<Material>, String>,
}

pub(super) struct CookedChunks {
    pub chunks: Vec<Link<WorldChunk>>,
    pub prop_groups: Vec<StaticPropGroup>,
    pub stats: WorldCookStats,
    pub water_z: Option<f32>,
}

type InstKey = (String, Option<u64>, Option<u32>, Option<String>);
type RigidPose = ([i32; 3], [f32; 4], f32);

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
    mat_path: String,
    vertices: RawBucketVerts,
    indices: Vec<u32>,
}

impl WorldBucket {
    fn new(priority: u8, mat_path: String) -> Self {
        let vertices = if priority == 0 {
            RawBucketVerts::Terrain(Vec::new())
        } else {
            RawBucketVerts::Static(Vec::new())
        };
        Self {
            priority,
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

    fn observe(&mut self, p0: [f64; 3], p1: [f64; 3], p2: [f64; 3]) {
        let dz01 = libm::fabs(fsub(p0[2], p1[2]));
        let dz02 = libm::fabs(fsub(p0[2], p2[2]));
        if dz01 > 1.0 || dz02 > 1.0 {
            return;
        }
        let ux = fsub(p1[0], p0[0]);
        let uy = fsub(p1[1], p0[1]);
        let vx = fsub(p2[0], p0[0]);
        let vy = fsub(p2[1], p0[1]);
        let area2 = libm::fabs(fsub(fmul(ux, vy), fmul(uy, vx)));
        if !area2.is_finite() || area2 <= 1.0 {
            return;
        }
        let z_avg = fmul(fadd(fadd(p0[2], p1[2]), p2[2]), INV_3);
        if !z_avg.is_finite() {
            return;
        }
        let bin = libm::round(fmul(z_avg, 2.0)) as i32;
        let entry = self.bins.entry(bin).or_insert(0.0);
        *entry = fadd(*entry, area2);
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

#[inline]
fn fadd(a: f64, b: f64) -> f64 {
    libm::fma(1.0, a, b)
}

#[inline]
fn fsub(a: f64, b: f64) -> f64 {
    libm::fma(-1.0, b, a)
}

#[inline]
fn fmul(a: f64, b: f64) -> f64 {
    libm::fma(a, b, 0.0)
}

#[inline]
fn fneg(a: f64) -> f64 {
    if a == 0.0 {
        0.0
    } else {
        f64::from_bits(a.to_bits() ^ (1_u64 << 63))
    }
}

#[inline]
fn fdiv(a: f64, b: f64) -> f64 {
    fmul(a, libm::copysign(libm::pow(libm::fabs(b), -1.0), b))
}

fn srgb_to_linear(v: f64) -> f64 {
    if !v.is_finite() || v <= 0.0 {
        return 0.0;
    }
    let c = v.min(1.0);
    if c <= 0.04045 {
        fmul(c, INV_12_92)
    } else {
        libm::pow(libm::fma(c, INV_1_055, BIAS_1_055), 2.4)
    }
}

/// Cook all static world geometry, terrain, water, and repeated rigid props
/// in a single placement traversal.
pub(super) fn cook_world_chunks(
    install: &Install,
    plan: &mut Plan,
    data: &WorldDescriptors,
    lumps: &[EntityLump],
    placements: &[Placement],
) -> Result<CookedChunks> {
    let mut stats = WorldCookStats {
        total_placements: u32::try_from(placements.len()).unwrap_or(u32::MAX),
        ..WorldCookStats::default()
    };
    if placements.is_empty() {
        return Ok(CookedChunks {
            chunks: Vec::new(),
            prop_groups: Vec::new(),
            stats,
            water_z: None,
        });
    }

    let mut models: BTreeMap<String, Option<CachedModel>> = BTreeMap::new();
    let mut mat_classes: BTreeMap<String, Option<MaterialClass>> = BTreeMap::new();

    // Lightweight transform-only pass to group repeated rigid prop placements.
    let mut rigid_groups: BTreeMap<InstKey, Vec<(usize, RigidPose)>> = BTreeMap::new();
    for (idx, (raw, placement)) in data
        .geometry
        .placements
        .iter()
        .zip(placements.iter())
        .enumerate()
    {
        if placement.overlay {
            stats.overlay_placements = stats.overlay_placements.saturating_add(1);
        }
        if placement.body.is_some() {
            stats.body_selected_placements = stats.body_selected_placements.saturating_add(1);
        }
        if placement.overrides.is_empty()
            && let Some(rigid) = rigid_transform(placement.transform)
        {
            rigid_groups
                .entry((
                    compiled(&raw.model),
                    placement.body,
                    placement.draw,
                    placement.skin.clone(),
                ))
                .or_default()
                .push((idx, rigid));
        }
    }

    let mut instanced_flag = vec![false; placements.len()];
    let mut prop_groups: Vec<StaticPropGroup> = Vec::new();

    for ((model_path, body, draw, skin_name), entries) in rigid_groups {
        if entries.len() < 2 {
            continue;
        }
        let Some(cached) = decode_model_cached(install, &mut models, &model_path) else {
            continue;
        };
        let model = &cached.model;
        let Some(lod) = model.levels().next() else {
            continue;
        };
        let skin = resolve_skin(model, skin_name.as_deref());
        let mask = model.body_mask(body).unwrap_or(model.default_mask);
        let max_scale = entries
            .iter()
            .map(|(_, (_, _, s))| f64::from(*s))
            .fold(0.0_f64, f64::max);

        struct LocalPart {
            mat_path: String,
            tint: [f32; 4],
            verts: Vec<StaticVertex>,
            indices: Vec<u32>,
        }
        let mut local_parts: Vec<LocalPart> = Vec::new();
        let mut local_verts = 0usize;
        let mut max_local_radius = 0.0_f64;
        let mut eligible = true;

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
                let Some(mat_link) = model.material(primitive, skin) else {
                    eligible = false;
                    break;
                };
                let Some(mat_path) = cached.mat_paths.get(&mat_link).cloned() else {
                    eligible = false;
                    break;
                };
                let Some(class) = classify_material(install, &mut mat_classes, &mat_path) else {
                    eligible = false;
                    break;
                };
                if class != MaterialClass::Static {
                    eligible = false;
                    break;
                }
                let Some(buffer) = mesh.buffers.get(usize::from(primitive.vertices)) else {
                    eligible = false;
                    break;
                };
                let Some((verts, indices, radius)) =
                    compact_local_primitive(buffer, &primitive.indices)
                else {
                    eligible = false;
                    break;
                };
                if indices.is_empty() {
                    continue;
                }
                local_verts = local_verts.saturating_add(verts.len());
                max_local_radius = max_local_radius.max(radius);
                local_parts.push(LocalPart {
                    mat_path,
                    tint: primitive.tint,
                    verts,
                    indices,
                });
            }
            if !eligible {
                break;
            }
        }
        if !eligible
            || local_parts.is_empty()
            || fmul(max_local_radius, max_scale) > 32_767.0
            || local_verts.saturating_mul(entries.len() - 1) < MIN_INSTANCED_SAVED_VERTS
        {
            continue;
        }
        let local_radius_u16 = libm::ceil(max_local_radius).clamp(1.0, 32_767.0) as u16;
        let mut part_links = Vec::with_capacity(local_parts.len());
        let mut part_ok = true;
        for part in local_parts {
            let mat_link = plan.material(&part.mat_path, Class::World)?;
            let chunk = WorldChunk {
                priority: MaterialClass::Static.priority(),
                material: mat_link,
                tint: part.tint,
                origin_q16: [0, 0, 0],
                radius: local_radius_u16,
                vertices: WorldChunkVertices::Static(part.verts),
                indices: part.indices,
            };
            if chunk.byte_len() > MAX_WORLD_CHUNK_BYTES {
                part_ok = false;
                break;
            }
            part_links.push(plan.world_chunk(chunk)?);
        }
        if !part_ok || part_links.is_empty() {
            continue;
        }

        let mut instances = Vec::with_capacity(entries.len());
        for (p_idx, (origin_q16, rotation, scale)) in entries {
            instanced_flag[p_idx] = true;
            let radius =
                libm::ceil(fmul(max_local_radius, f64::from(scale))).clamp(1.0, 32_767.0) as u16;
            instances.push(StaticPropInstance {
                origin_q16,
                rotation,
                scale,
                radius,
                tint: placements[p_idx].tint,
            });
        }
        stats.instanced_groups = stats.instanced_groups.saturating_add(1);
        stats.instanced_placements = stats
            .instanced_placements
            .saturating_add(u32::try_from(instances.len()).unwrap_or(u32::MAX));
        prop_groups.push(StaticPropGroup {
            parts: part_links,
            instances,
        });
    }

    // Main pass over remaining non-instanced placements (terrain, water, static props/overlays).
    let mut buckets: BTreeMap<(u8, Link<Material>, [i32; 2]), WorldBucket> = BTreeMap::new();
    let mut water_hist = WaterZHistogram::new();

    for (p_idx, (raw, placement)) in data
        .geometry
        .placements
        .iter()
        .zip(placements.iter())
        .enumerate()
    {
        if instanced_flag[p_idx] {
            stats.resolved_placements = stats.resolved_placements.saturating_add(1);
            continue;
        }
        let model_path = compiled(&raw.model);
        let Some(cached) = decode_model_cached(install, &mut models, &model_path) else {
            continue;
        };
        let model = &cached.model;
        let Some(lod) = model.levels().next() else {
            continue;
        };
        let skin = resolve_skin(model, placement.skin.as_deref());
        let body = entity_body(lumps, raw.source).or(placement.body);
        let mask = model.body_mask(body).unwrap_or(model.default_mask);
        let Some((normal_mat, flip)) = normal_matrix(placement.transform) else {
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
                if placement.draw.is_some_and(|d| mi != 0 || di != d as usize) {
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
                        continue;
                    };
                    let Some(path) = cached.mat_paths.get(&link) else {
                        continue;
                    };
                    path.clone()
                };
                let Some(class) = classify_material(install, &mut mat_classes, &mat_path) else {
                    stats.dropped_unsupported_shader =
                        stats.dropped_unsupported_shader.saturating_add(1);
                    continue;
                };
                let Some(buffer) = mesh.buffers.get(usize::from(primitive.vertices)) else {
                    continue;
                };
                let Ok((_, mat_link)) = logical_link::<Material>(&mat_path, &[Class::World as u8])
                else {
                    continue;
                };

                let mut tint = [
                    f64::from(placement.tint[0]),
                    f64::from(placement.tint[1]),
                    f64::from(placement.tint[2]),
                    f64::from(placement.tint[3]),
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
                    matrix: placement.transform,
                    normal: normal_mat,
                    flip,
                    tint,
                };
                append_world_primitive(
                    &mut buckets,
                    &mut water_hist,
                    PrimitiveEmit {
                        class,
                        mat_path: &mat_path,
                        mat_link,
                        data: buffer,
                        src_indices: &primitive.indices,
                        xform,
                    },
                );
            }
        }
    }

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
            bucket.priority,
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
                bucket.priority,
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
    priority: u8,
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
            WorldChunkVertices::Static(dst)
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
            WorldChunkVertices::Terrain(dst)
        }
    };
    let radius_u16 = libm::ceil(fadd(radius, 1.0)).clamp(1.0, 32_767.0) as u16;
    Ok(WorldChunk {
        priority,
        material: mat_link,
        tint: [1.0; 4],
        origin_q16,
        radius: radius_u16,
        vertices: packed_verts,
        indices,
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

fn decode_model_cached<'a>(
    install: &Install,
    cache: &'a mut BTreeMap<String, Option<CachedModel>>,
    compiled_path: &str,
) -> Option<&'a CachedModel> {
    if !cache.contains_key(compiled_path) {
        let decoded = decode_model(install, compiled_path);
        cache.insert(compiled_path.to_owned(), decoded);
    }
    cache.get(compiled_path).and_then(Option::as_ref)
}

fn decode_model(install: &Install, compiled_path: &str) -> Option<CachedModel> {
    let mut scratch = Plan::new(crate::Tier::Bc, 0);
    let model = install
        .resource(compiled_path, |resource| {
            super::models::read(install, resource, None, Class::World, &mut scratch)
        })
        .ok()?;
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
    Some(CachedModel { model, mat_paths })
}

fn classify_material(
    install: &Install,
    cache: &mut BTreeMap<String, Option<MaterialClass>>,
    compiled_path: &str,
) -> Option<MaterialClass> {
    if let Some(&hit) = cache.get(compiled_path) {
        return hit;
    }
    let class = install
        .resource(compiled_path, |resource| {
            let mat = heatel::material::Source2Material::read(resource, &mut Budget::new(4 << 20))?;
            let shader = mat.shader_name().trim_end_matches(".vfx");
            let class = match shader {
                "multiblend" | "dota_terrain" => Some(MaterialClass::Terrain),
                "water_dota" => Some(MaterialClass::Water),
                "global_lit_simple" | "hero" | "hero_fluid" | "crystal" => {
                    Some(MaterialClass::Static)
                }
                _ => None,
            };
            Ok(class)
        })
        .ok()
        .flatten();
    cache.insert(compiled_path.to_owned(), class);
    class
}

fn entity_body(lumps: &[EntityLump], source: PlacementSource) -> Option<u64> {
    let PlacementSource::Entity { lump, entity } = source else {
        return None;
    };
    let value = lumps.get(lump)?.entities.get(entity)?.get("body")?;
    value.as_u64().or_else(|| value.as_str()?.parse().ok())
}

fn resolve_skin(model: &Model, skin: Option<&str>) -> usize {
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

fn rigid_transform(m: [[f32; 4]; 3]) -> Option<RigidPose> {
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
    mat_path: &'a str,
    mat_link: Link<Material>,
    data: &'a VertexBuffer,
    src_indices: &'a [u32],
    xform: PlacementTransform,
}

fn append_world_primitive(
    buckets: &mut BTreeMap<(u8, Link<Material>, [i32; 2]), WorldBucket>,
    water_hist: &mut WaterZHistogram,
    emit: PrimitiveEmit<'_>,
) {
    let PrimitiveEmit {
        class,
        mat_path,
        mat_link,
        data,
        src_indices,
        xform,
    } = emit;
    let Some(uv) = data
        .attributes
        .iter()
        .find(|a| a.semantic == "TEXCOORD" && a.index == 0)
        .map(|a| &a.values)
    else {
        return;
    };
    let n = data.positions.len();
    if uv.len() != n || data.normals.len() != n || data.tangents.len() != n {
        return;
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
    let is_terrain = class == MaterialClass::Terrain;
    let is_water = class == MaterialClass::Water;

    // For non-terrain buckets (single cell `(0, 0)`), reuse a per-primitive remap table.
    let mut cell_remaps: BTreeMap<[i32; 2], BTreeMap<usize, u32>> = BTreeMap::new();
    let mut flat_remap = if is_terrain {
        Vec::new()
    } else {
        vec![u32::MAX; n]
    };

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
            water_hist.observe(world_pos[0], world_pos[1], world_pos[2]);
        }
        let cell = if is_terrain {
            let cx = fmul(
                fadd(fadd(world_pos[0][0], world_pos[1][0]), world_pos[2][0]),
                INV_3,
            );
            let cy = fmul(
                fadd(fadd(world_pos[0][1], world_pos[1][1]), world_pos[2][1]),
                INV_3,
            );
            [
                libm::floor(fmul(cx, INV_4096)) as i32,
                libm::floor(fmul(cy, INV_4096)) as i32,
            ]
        } else {
            [0, 0]
        };

        let bucket = buckets
            .entry((priority, mat_link, cell))
            .or_insert_with(|| WorldBucket::new(priority, mat_path.to_owned()));

        for (idx, pos) in tri.into_iter().zip(world_pos) {
            let i = idx as usize;
            let mapped = if is_terrain {
                cell_remaps.entry(cell).or_default().get(&i).copied()
            } else if flat_remap[i] != u32::MAX {
                Some(flat_remap[i])
            } else {
                None
            };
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
                        lin[k] = fmul(lin[k], srgb_to_linear(f64::from(p[i][k])));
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
                            softness.map_or([128_u8; 4], |a| a[i].map(|v| unorm_u8(f64::from(v))));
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
                if is_terrain {
                    cell_remaps.entry(cell).or_default().insert(i, next);
                } else {
                    flat_remap[i] = next;
                }
                next
            };
            bucket.indices.push(out_idx);
        }
    }
}
