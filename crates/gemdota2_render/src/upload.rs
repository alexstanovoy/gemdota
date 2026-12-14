//! Cold conversion of validated pack records. A missing shader input excludes
//! the model. No registry paths, archive reads or texture decoding at draw time.
use crate::{
    Epoch, Error, Image, MaterialId, Model, ModelId, Overlay, OverlayImage, OverlayPageId, Page,
    Part, Scene, Vertex, material::Surfaces,
};
use gemdota2_assets::{self as asset, AssetState, Assets, Link, Pack, model::Lod};
use gemdota2_gpu_types::FrameHeader;
use std::{borrow::Cow, collections::BTreeMap};

struct Indexed<'a> {
    vertices: Cow<'a, [Vertex]>,
    indices: Cow<'a, [u32]>,
    material: MaterialId,
}
struct Pool<'a> {
    capacity: u32,
    bones: u32,
    parts: Vec<Indexed<'a>>,
}

type InstKey = (Link<asset::Model>, Option<u64>, Option<u32>, Option<String>);
type RigidPose = ([i32; 3], [f32; 4], f32);
type RigidEntry = (usize, RigidPose);
type InstPart = (Link<asset::Material>, [f32; 4], Vec<Vertex>, Vec<u32>);

struct InstCandidate {
    saved_verts: usize,
    max_local_radius: f32,
    placements: Vec<RigidEntry>,
    parts: Vec<InstPart>,
}

struct WorldGroup {
    priority: u8,
    link: Link<asset::Material>,
    vertices: Vec<Vertex>,
    indices: Vec<u32>,
}

#[derive(Clone, Copy, Default)]
struct Pass3Counts {
    overlay_placements: usize,
    body_selected_placements: usize,
    resolved_placements: usize,
    dropped_unsupported_shader: usize,
}

type BaseWorldGroup = (Link<asset::Material>, (u8, Vec<Vertex>, Vec<u32>));

/// Reusable pre-baked world geometry (terrain, water, instanced prop candidates, and
/// non-instanced static prop groups) immutable for a fixed `(pack_graph, world)` pair.
pub struct PreparedWorld {
    total_placements: usize,
    base_ranked: Vec<BaseWorldGroup>,
    candidates: Vec<InstCandidate>,
    assumed_instanced_flag: Vec<bool>,
    pass3_ranked: Vec<WorldGroup>,
    pass3_counts: Pass3Counts,
}

impl PreparedWorld {
    /// Pre-bake immutable Pass 1/2/3 world geometry once for reuse across scene uploads.
    #[must_use]
    pub fn build(
        pack: &Pack,
        assets: &Assets,
        world: &asset::World,
        water_flow: Option<Link<asset::Texture>>,
        max_buckets: usize,
        max_buffer_bytes: u64,
        max_bytes: usize,
    ) -> Self {
        let base_ranked = collect_base_world_groups(pack, assets, world);
        let candidates = collect_instanced_candidates(pack, assets, world);
        let mut assumed_instanced_flag = vec![false; world.placements.len()];
        if max_buckets > 0 && !world.placements.is_empty() {
            let mut sim = Surfaces::new(pack, assets);
            sim.remaining = max_bytes;
            if let Some(flow) = water_flow {
                sim = sim.with_water_flow(flow);
            }
            let max_vertices =
                (max_buffer_bytes / size_of::<crate::gpu::GpuVertex>() as u64) as usize;
            let max_indices = (max_buffer_bytes / size_of::<u32>() as u64) as usize;
            let mut used_buckets = 0usize;
            let mut used_vertices = 0usize;
            let mut used_indices = 0usize;
            for (link, (_, vertices, indices)) in &base_ranked {
                if used_buckets >= max_buckets
                    || used_vertices.saturating_add(vertices.len()) > max_vertices
                    || used_indices.saturating_add(indices.len()) > max_indices
                {
                    continue;
                }
                let before = sim.checkpoint();
                let Ok(material) = sim.bind(*link) else {
                    sim.restore(before);
                    continue;
                };
                let cost = 1 + usize::from(sim.material_at(material).casts_shadow);
                let bytes = vertices
                    .len()
                    .saturating_mul(size_of::<crate::gpu::GpuVertex>())
                    .saturating_add(indices.len().saturating_mul(size_of::<u32>()));
                if used_buckets + cost > max_buckets || sim.charge(bytes).is_err() {
                    sim.restore(before);
                    continue;
                }
                used_buckets += cost;
                used_vertices += vertices.len();
                used_indices += indices.len();
            }
            let remaining_after_base = max_buckets.saturating_sub(used_buckets);
            let inst_bucket_cap = used_buckets + (remaining_after_base * 3) / 5;
            for cand in &candidates {
                if used_buckets >= inst_bucket_cap {
                    break;
                }
                let pool_verts: usize = cand.parts.iter().map(|p| p.2.len()).sum();
                let pool_indices: usize = cand.parts.iter().map(|p| p.3.len()).sum();
                if used_vertices.saturating_add(pool_verts) > max_vertices
                    || used_indices.saturating_add(pool_indices) > max_indices
                {
                    continue;
                }
                let before = sim.checkpoint();
                let mut cost = 0usize;
                let mut ok = true;
                for (mat_link, prim_tint, _, _) in &cand.parts {
                    let Ok(material) = sim.tinted(*mat_link, *prim_tint) else {
                        ok = false;
                        break;
                    };
                    cost += 1 + usize::from(sim.material_at(material).casts_shadow);
                }
                let bytes = pool_verts
                    .saturating_mul(size_of::<crate::gpu::GpuVertex>())
                    .saturating_add(pool_indices.saturating_mul(size_of::<u32>()));
                if !ok || used_buckets + cost > inst_bucket_cap || sim.charge(bytes).is_err() {
                    sim.restore(before);
                    continue;
                }
                used_buckets += cost;
                used_vertices += pool_verts;
                used_indices += pool_indices;
                for &(p_idx, _) in &cand.placements {
                    assumed_instanced_flag[p_idx] = true;
                }
            }
        }
        let (pass3_ranked, pass3_counts) =
            collect_static_prop_groups(pack, assets, world, &assumed_instanced_flag);
        Self {
            total_placements: world.placements.len(),
            base_ranked,
            candidates,
            assumed_instanced_flag,
            pass3_ranked,
            pass3_counts,
        }
    }
}

/// One hardware-instanced static world placement emitted by `Upload::world_scene`.
#[derive(Clone, Copy, Debug)]
pub struct WorldInstance {
    pub model: ModelId,
    pub transform: crate::Transform,
    pub radius: u16,
    pub tint: [f32; 4],
}

/// Complete uploaded world representation: one optional static baked `ModelId`
/// plus zero or more hardware-instanced static prop placements.
#[derive(Clone, Debug, Default)]
pub struct UploadedWorld {
    pub static_model: Option<ModelId>,
    pub instances: Vec<WorldInstance>,
    pub stats: WorldUploadStats,
}

/// Upload accounting for `Upload::world_with_stats` / `Upload::world_scene`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WorldUploadStats {
    pub total_placements: usize,
    pub resolved_placements: usize,
    pub body_selected_placements: usize,
    pub overlay_placements: usize,
    pub instanced_models: usize,
    pub instanced_placements: usize,
    pub instanced_buckets: usize,
    pub instanced_vertices: usize,
    pub instanced_triangles: usize,
    pub total_material_groups: usize,
    pub uploaded_materials: usize,
    pub uploaded_buckets: usize,
    pub uploaded_vertices: usize,
    pub uploaded_triangles: usize,
    pub dropped_unsupported_shader: usize,
    pub dropped_bind_error: usize,
    pub dropped_bucket_budget: usize,
    pub dropped_buffer_or_bytes: usize,
    pub terrain_materials: usize,
    pub water_materials: usize,
    pub prop_materials: usize,
}

/// A host-owned staging plan. Release after device admission.
pub struct Upload<'a> {
    surfaces: Surfaces<'a>,
    overlay_surfaces: Surfaces<'a>,
    pools: Vec<Pool<'a>>,
}

impl<'a> Upload<'a> {
    pub fn new(pack: &'a Pack, assets: &'a Assets, max_bytes: usize) -> Self {
        let mut surfaces = Surfaces::new(pack, assets);
        surfaces.remaining = max_bytes;
        let mut overlay_surfaces = Surfaces::new(pack, assets);
        overlay_surfaces.remaining = max_bytes;
        Self {
            surfaces,
            overlay_surfaces,
            pools: Vec::new(),
        }
    }

    /// Supply the world's flow map texture so water shaders compile cleanly.
    #[must_use]
    pub fn with_water_flow(mut self, flow: asset::Link<asset::Texture>) -> Self {
        self.surfaces = self.surfaces.with_water_flow(flow);
        self
    }

    /// Renderer draw-call ceiling (shadow + opaque + water + transparent + particles + overlay).
    #[must_use]
    pub const fn max_draws() -> usize {
        crate::geometry::MAX_DRAWS
    }

    /// Exact draw-bucket count across currently staged model pools (including shadow buckets).
    #[must_use]
    pub fn bucket_count(&self) -> usize {
        self.pools
            .iter()
            .flat_map(|pool| &pool.parts)
            .map(|part| 1 + usize::from(self.surfaces.material_at(part.material).casts_shadow))
            .sum()
    }

    /// Upload a cooked `World` reusing immutable pre-baked geometry from `prepared`,
    /// producing bit-exact buckets, materials, vertices, indices, and stats as `world_scene`.
    pub fn world_scene_prepared(
        &mut self,
        prepared: &'a PreparedWorld,
        world: &'a asset::World,
        max_buckets: usize,
        max_buffer_bytes: u64,
    ) -> Result<UploadedWorld, Error> {
        let mut stats = WorldUploadStats {
            total_placements: prepared.total_placements,
            ..WorldUploadStats::default()
        };
        if max_buckets == 0 || world.placements.is_empty() {
            return Ok(UploadedWorld {
                static_model: None,
                instances: Vec::new(),
                stats,
            });
        }
        let mut used_vertices: usize = self
            .pools
            .iter()
            .flat_map(|pool| &pool.parts)
            .map(|part| part.vertices.len())
            .sum();
        let mut used_indices: usize = self
            .pools
            .iter()
            .flat_map(|pool| &pool.parts)
            .map(|part| part.indices.len())
            .sum();
        let max_vertices = (max_buffer_bytes / size_of::<crate::gpu::GpuVertex>() as u64) as usize;
        let max_indices = (max_buffer_bytes / size_of::<u32>() as u64) as usize;

        let mut used_buckets = 0usize;
        let mut parts: Vec<Indexed<'a>> = Vec::new();
        stats.total_material_groups += prepared.base_ranked.len();
        for (link, (priority, vertices, indices)) in &prepared.base_ranked {
            if used_buckets >= max_buckets {
                stats.dropped_bucket_budget += 1;
                continue;
            }
            if used_vertices.saturating_add(vertices.len()) > max_vertices
                || used_indices.saturating_add(indices.len()) > max_indices
            {
                stats.dropped_buffer_or_bytes += 1;
                continue;
            }
            let before = self.surfaces.checkpoint();
            let Ok(material) = self.surfaces.bind(*link) else {
                self.surfaces.restore(before);
                stats.dropped_bind_error += 1;
                continue;
            };
            let cost = 1 + usize::from(self.surfaces.material_at(material).casts_shadow);
            if used_buckets + cost > max_buckets {
                self.surfaces.restore(before);
                stats.dropped_bucket_budget += 1;
                continue;
            }
            let bytes = vertices
                .len()
                .saturating_mul(size_of::<crate::gpu::GpuVertex>())
                .saturating_add(indices.len().saturating_mul(size_of::<u32>()));
            if self.surfaces.charge(bytes).is_err() {
                self.surfaces.restore(before);
                stats.dropped_buffer_or_bytes += 1;
                continue;
            }
            used_buckets += cost;
            used_vertices += vertices.len();
            used_indices += indices.len();
            stats.uploaded_materials += 1;
            stats.uploaded_buckets += cost;
            stats.uploaded_vertices += vertices.len();
            stats.uploaded_triangles += indices.len() / 3;
            if *priority == 0 {
                stats.terrain_materials += 1;
            } else {
                stats.water_materials += 1;
            }
            parts.push(Indexed {
                vertices: Cow::Borrowed(vertices.as_slice()),
                indices: Cow::Borrowed(indices.as_slice()),
                material,
            });
        }

        let remaining_after_base = max_buckets.saturating_sub(used_buckets);
        let inst_bucket_cap = used_buckets + (remaining_after_base * 3) / 5;
        let mut instanced_flag = vec![false; world.placements.len()];
        let mut instances = Vec::new();
        for cand in &prepared.candidates {
            if used_buckets >= inst_bucket_cap {
                break;
            }
            let pool_verts: usize = cand.parts.iter().map(|p| p.2.len()).sum();
            let pool_indices: usize = cand.parts.iter().map(|p| p.3.len()).sum();
            if used_vertices.saturating_add(pool_verts) > max_vertices
                || used_indices.saturating_add(pool_indices) > max_indices
            {
                continue;
            }
            let before = self.surfaces.checkpoint();
            let mut bound_parts = Vec::with_capacity(cand.parts.len());
            let mut cost = 0usize;
            let mut ok = true;
            for (mat_link, prim_tint, verts, indices) in &cand.parts {
                let Ok(material) = self.surfaces.tinted(*mat_link, *prim_tint) else {
                    ok = false;
                    break;
                };
                cost += 1 + usize::from(self.surfaces.material_at(material).casts_shadow);
                bound_parts.push(Indexed {
                    vertices: Cow::Borrowed(verts.as_slice()),
                    indices: Cow::Borrowed(indices.as_slice()),
                    material,
                });
            }
            if !ok || used_buckets + cost > inst_bucket_cap {
                self.surfaces.restore(before);
                continue;
            }
            let bytes = pool_verts
                .saturating_mul(size_of::<crate::gpu::GpuVertex>())
                .saturating_add(pool_indices.saturating_mul(size_of::<u32>()));
            if self.surfaces.charge(bytes).is_err() {
                self.surfaces.restore(before);
                continue;
            }
            let model_id = ModelId::new(self.pools.len() as u32);
            let capacity = cand.placements.len() as u32;
            self.pools.push(Pool {
                capacity,
                bones: 0,
                parts: bound_parts,
            });
            used_buckets += cost;
            used_vertices += pool_verts;
            used_indices += pool_indices;
            stats.instanced_models += 1;
            stats.instanced_placements += cand.placements.len();
            stats.instanced_buckets += cost;
            stats.instanced_vertices += pool_verts;
            stats.instanced_triangles += pool_indices / 3;
            for &(p_idx, (origin, rotation, scale)) in &cand.placements {
                instanced_flag[p_idx] = true;
                let radius = (cand.max_local_radius * scale).ceil().clamp(1.0, 32767.0) as u16;
                instances.push(WorldInstance {
                    model: model_id,
                    transform: crate::Transform {
                        origin,
                        facing: 0,
                        rotation,
                        scale,
                    },
                    radius,
                    tint: world.placements[p_idx].tint,
                });
            }
        }

        if instanced_flag == prepared.assumed_instanced_flag {
            stats.overlay_placements += prepared.pass3_counts.overlay_placements;
            stats.body_selected_placements += prepared.pass3_counts.body_selected_placements;
            stats.resolved_placements += prepared.pass3_counts.resolved_placements;
            stats.dropped_unsupported_shader += prepared.pass3_counts.dropped_unsupported_shader;
            stats.total_material_groups += prepared.pass3_ranked.len();
            for group in &prepared.pass3_ranked {
                if used_buckets >= max_buckets {
                    stats.dropped_bucket_budget += 1;
                    continue;
                }
                if used_vertices.saturating_add(group.vertices.len()) > max_vertices
                    || used_indices.saturating_add(group.indices.len()) > max_indices
                {
                    stats.dropped_buffer_or_bytes += 1;
                    continue;
                }
                let before = self.surfaces.checkpoint();
                let Ok(material) = self.surfaces.bind(group.link) else {
                    self.surfaces.restore(before);
                    stats.dropped_bind_error += 1;
                    continue;
                };
                let cost = 1 + usize::from(self.surfaces.material_at(material).casts_shadow);
                if used_buckets + cost > max_buckets {
                    self.surfaces.restore(before);
                    stats.dropped_bucket_budget += 1;
                    continue;
                }
                let bytes = group
                    .vertices
                    .len()
                    .saturating_mul(size_of::<crate::gpu::GpuVertex>())
                    .saturating_add(group.indices.len().saturating_mul(size_of::<u32>()));
                if self.surfaces.charge(bytes).is_err() {
                    self.surfaces.restore(before);
                    stats.dropped_buffer_or_bytes += 1;
                    continue;
                }
                used_buckets += cost;
                used_vertices += group.vertices.len();
                used_indices += group.indices.len();
                stats.uploaded_materials += 1;
                stats.uploaded_buckets += cost;
                stats.uploaded_vertices += group.vertices.len();
                stats.uploaded_triangles += group.indices.len() / 3;
                match group.priority {
                    0 => stats.terrain_materials += 1,
                    1 => stats.water_materials += 1,
                    _ => stats.prop_materials += 1,
                }
                parts.push(Indexed {
                    vertices: Cow::Borrowed(group.vertices.as_slice()),
                    indices: Cow::Borrowed(group.indices.as_slice()),
                    material,
                });
            }
        } else {
            let (ranked, counts) = collect_static_prop_groups(
                self.surfaces.pack(),
                self.surfaces.assets(),
                world,
                &instanced_flag,
            );
            stats.overlay_placements += counts.overlay_placements;
            stats.body_selected_placements += counts.body_selected_placements;
            stats.resolved_placements += counts.resolved_placements;
            stats.dropped_unsupported_shader += counts.dropped_unsupported_shader;
            stats.total_material_groups += ranked.len();
            for group in ranked {
                if used_buckets >= max_buckets {
                    stats.dropped_bucket_budget += 1;
                    continue;
                }
                if used_vertices.saturating_add(group.vertices.len()) > max_vertices
                    || used_indices.saturating_add(group.indices.len()) > max_indices
                {
                    stats.dropped_buffer_or_bytes += 1;
                    continue;
                }
                let before = self.surfaces.checkpoint();
                let Ok(material) = self.surfaces.bind(group.link) else {
                    self.surfaces.restore(before);
                    stats.dropped_bind_error += 1;
                    continue;
                };
                let cost = 1 + usize::from(self.surfaces.material_at(material).casts_shadow);
                if used_buckets + cost > max_buckets {
                    self.surfaces.restore(before);
                    stats.dropped_bucket_budget += 1;
                    continue;
                }
                let bytes = group
                    .vertices
                    .len()
                    .saturating_mul(size_of::<crate::gpu::GpuVertex>())
                    .saturating_add(group.indices.len().saturating_mul(size_of::<u32>()));
                if self.surfaces.charge(bytes).is_err() {
                    self.surfaces.restore(before);
                    stats.dropped_buffer_or_bytes += 1;
                    continue;
                }
                used_buckets += cost;
                used_vertices += group.vertices.len();
                used_indices += group.indices.len();
                stats.uploaded_materials += 1;
                stats.uploaded_buckets += cost;
                stats.uploaded_vertices += group.vertices.len();
                stats.uploaded_triangles += group.indices.len() / 3;
                match group.priority {
                    0 => stats.terrain_materials += 1,
                    1 => stats.water_materials += 1,
                    _ => stats.prop_materials += 1,
                }
                parts.push(Indexed {
                    vertices: Cow::Owned(group.vertices),
                    indices: Cow::Owned(group.indices),
                    material,
                });
            }
        }
        let static_model = if parts.is_empty() {
            None
        } else {
            let id = ModelId::new(self.pools.len() as u32);
            self.pools.push(Pool {
                capacity: 1,
                bones: 0,
                parts,
            });
            Some(id)
        };
        Ok(UploadedWorld {
            static_model,
            instances,
            stats,
        })
    }

    /// Upload a cooked `World` using hardware GPU instancing for the highest-impact
    /// repeated rigid prop models (saving hundreds of MiB of vertex buffer memory
    /// and enabling per-instance frustum culling) while batching terrain, water,
    /// and remaining static placements by material into a single static `ModelId`.
    pub fn world_scene(
        &mut self,
        world: &'a asset::World,
        max_buckets: usize,
        max_buffer_bytes: u64,
    ) -> Result<UploadedWorld, Error> {
        let mut stats = WorldUploadStats {
            total_placements: world.placements.len(),
            ..WorldUploadStats::default()
        };
        if max_buckets == 0 || world.placements.is_empty() {
            return Ok(UploadedWorld {
                static_model: None,
                instances: Vec::new(),
                stats,
            });
        }
        let mut used_vertices: usize = self
            .pools
            .iter()
            .flat_map(|pool| &pool.parts)
            .map(|part| part.vertices.len())
            .sum();
        let mut used_indices: usize = self
            .pools
            .iter()
            .flat_map(|pool| &pool.parts)
            .map(|part| part.indices.len())
            .sum();
        let max_vertices = (max_buffer_bytes / size_of::<crate::gpu::GpuVertex>() as u64) as usize;
        let max_indices = (max_buffer_bytes / size_of::<u32>() as u64) as usize;

        let mut used_buckets = 0usize;
        let mut parts = Vec::new();

        // Pass 1: ALWAYS upload terrain (priority 0) and water (priority 1) first so
        // ground and river are never starved by prop instancing or tight bucket budgets.
        let base_ranked =
            collect_base_world_groups(self.surfaces.pack(), self.surfaces.assets(), world);
        stats.total_material_groups += base_ranked.len();
        for (link, (priority, vertices, indices)) in base_ranked {
            if used_buckets >= max_buckets {
                stats.dropped_bucket_budget += 1;
                continue;
            }
            if used_vertices.saturating_add(vertices.len()) > max_vertices
                || used_indices.saturating_add(indices.len()) > max_indices
            {
                stats.dropped_buffer_or_bytes += 1;
                continue;
            }
            let before = self.surfaces.checkpoint();
            let Ok(material) = self.surfaces.bind(link) else {
                self.surfaces.restore(before);
                stats.dropped_bind_error += 1;
                continue;
            };
            let cost = 1 + usize::from(self.surfaces.material_at(material).casts_shadow);
            if used_buckets + cost > max_buckets {
                self.surfaces.restore(before);
                stats.dropped_bucket_budget += 1;
                continue;
            }
            let bytes = vertices
                .len()
                .saturating_mul(size_of::<crate::gpu::GpuVertex>())
                .saturating_add(indices.len().saturating_mul(size_of::<u32>()));
            if self.surfaces.charge(bytes).is_err() {
                self.surfaces.restore(before);
                stats.dropped_buffer_or_bytes += 1;
                continue;
            }
            used_buckets += cost;
            used_vertices += vertices.len();
            used_indices += indices.len();
            stats.uploaded_materials += 1;
            stats.uploaded_buckets += cost;
            stats.uploaded_vertices += vertices.len();
            stats.uploaded_triangles += indices.len() / 3;
            if priority == 0 {
                stats.terrain_materials += 1;
            } else {
                stats.water_materials += 1;
            }
            parts.push(Indexed {
                vertices: Cow::Owned(vertices),
                indices: Cow::Owned(indices),
                material,
            });
        }

        // Pass 2: discover repeated rigid uniform-scale prop placements suitable for GPU instancing.
        let candidates =
            collect_instanced_candidates(self.surfaces.pack(), self.surfaces.assets(), world);

        let remaining_after_base = max_buckets.saturating_sub(used_buckets);
        let inst_bucket_cap = used_buckets + (remaining_after_base * 3) / 5;
        let mut instanced_flag = vec![false; world.placements.len()];
        let mut instances = Vec::new();

        for cand in candidates {
            if used_buckets >= inst_bucket_cap {
                break;
            }
            let pool_verts: usize = cand.parts.iter().map(|p| p.2.len()).sum();
            let pool_indices: usize = cand.parts.iter().map(|p| p.3.len()).sum();
            if used_vertices.saturating_add(pool_verts) > max_vertices
                || used_indices.saturating_add(pool_indices) > max_indices
            {
                continue;
            }
            let before = self.surfaces.checkpoint();
            let mut bound_parts = Vec::with_capacity(cand.parts.len());
            let mut cost = 0usize;
            let mut ok = true;
            for (mat_link, prim_tint, verts, indices) in cand.parts {
                let Ok(material) = self.surfaces.tinted(mat_link, prim_tint) else {
                    ok = false;
                    break;
                };
                cost += 1 + usize::from(self.surfaces.material_at(material).casts_shadow);
                bound_parts.push(Indexed {
                    vertices: Cow::Owned(verts),
                    indices: Cow::Owned(indices),
                    material,
                });
            }
            if !ok || used_buckets + cost > inst_bucket_cap {
                self.surfaces.restore(before);
                continue;
            }
            let bytes = pool_verts
                .saturating_mul(size_of::<crate::gpu::GpuVertex>())
                .saturating_add(pool_indices.saturating_mul(size_of::<u32>()));
            if self.surfaces.charge(bytes).is_err() {
                self.surfaces.restore(before);
                continue;
            }
            let model_id = ModelId::new(self.pools.len() as u32);
            let capacity = cand.placements.len() as u32;
            self.pools.push(Pool {
                capacity,
                bones: 0,
                parts: bound_parts,
            });
            used_buckets += cost;
            used_vertices += pool_verts;
            used_indices += pool_indices;
            stats.instanced_models += 1;
            stats.instanced_placements += cand.placements.len();
            stats.instanced_buckets += cost;
            stats.instanced_vertices += pool_verts;
            stats.instanced_triangles += pool_indices / 3;
            for (p_idx, (origin, rotation, scale)) in cand.placements {
                instanced_flag[p_idx] = true;
                let radius = (cand.max_local_radius * scale).ceil().clamp(1.0, 32767.0) as u16;
                instances.push(WorldInstance {
                    model: model_id,
                    transform: crate::Transform {
                        origin,
                        facing: 0,
                        rotation,
                        scale,
                    },
                    radius,
                    tint: world.placements[p_idx].tint,
                });
            }
        }

        // Pass 3: batch all remaining non-instanced prop placements (priority >= 2) by material.
        let (ranked, counts) = collect_static_prop_groups(
            self.surfaces.pack(),
            self.surfaces.assets(),
            world,
            &instanced_flag,
        );
        stats.overlay_placements += counts.overlay_placements;
        stats.body_selected_placements += counts.body_selected_placements;
        stats.resolved_placements += counts.resolved_placements;
        stats.dropped_unsupported_shader += counts.dropped_unsupported_shader;
        stats.total_material_groups += ranked.len();

        for group in ranked {
            if used_buckets >= max_buckets {
                stats.dropped_bucket_budget += 1;
                continue;
            }
            if used_vertices.saturating_add(group.vertices.len()) > max_vertices
                || used_indices.saturating_add(group.indices.len()) > max_indices
            {
                stats.dropped_buffer_or_bytes += 1;
                continue;
            }
            let before = self.surfaces.checkpoint();
            let Ok(material) = self.surfaces.bind(group.link) else {
                self.surfaces.restore(before);
                stats.dropped_bind_error += 1;
                continue;
            };
            let cost = 1 + usize::from(self.surfaces.material_at(material).casts_shadow);
            if used_buckets + cost > max_buckets {
                self.surfaces.restore(before);
                stats.dropped_bucket_budget += 1;
                continue;
            }
            let bytes = group
                .vertices
                .len()
                .saturating_mul(size_of::<crate::gpu::GpuVertex>())
                .saturating_add(group.indices.len().saturating_mul(size_of::<u32>()));
            if self.surfaces.charge(bytes).is_err() {
                self.surfaces.restore(before);
                stats.dropped_buffer_or_bytes += 1;
                continue;
            }
            used_buckets += cost;
            used_vertices += group.vertices.len();
            used_indices += group.indices.len();
            stats.uploaded_materials += 1;
            stats.uploaded_buckets += cost;
            stats.uploaded_vertices += group.vertices.len();
            stats.uploaded_triangles += group.indices.len() / 3;
            match group.priority {
                0 => stats.terrain_materials += 1,
                1 => stats.water_materials += 1,
                _ => stats.prop_materials += 1,
            }
            parts.push(Indexed {
                vertices: Cow::Owned(group.vertices),
                indices: Cow::Owned(group.indices),
                material,
            });
        }
        let static_model = if parts.is_empty() {
            None
        } else {
            let id = ModelId::new(self.pools.len() as u32);
            self.pools.push(Pool {
                capacity: 1,
                bones: 0,
                parts,
            });
            Some(id)
        };
        Ok(UploadedWorld {
            static_model,
            instances,
            stats,
        })
    }

    /// Bake resident placements of a cooked `World` (terrain, water, static props)
    /// into a single static world `ModelId` grouped by material, staying within
    /// `max_buckets` and the device's `max_buffer_bytes` vertex/index buffer limit.
    /// Any missing model or unsupported material is skipped cleanly.
    pub fn world(
        &mut self,
        world: &'a asset::World,
        max_buckets: usize,
        max_buffer_bytes: u64,
    ) -> Result<Option<ModelId>, Error> {
        self.world_with_stats(world, max_buckets, max_buffer_bytes)
            .map(|(id, _)| id)
    }

    /// Like [`Self::world`], also returning exact placement, material, bucket,
    /// vertex, and triangle upload accounting.
    pub fn world_with_stats(
        &mut self,
        world: &'a asset::World,
        max_buckets: usize,
        max_buffer_bytes: u64,
    ) -> Result<(Option<ModelId>, WorldUploadStats), Error> {
        let mut stats = WorldUploadStats {
            total_placements: world.placements.len(),
            ..WorldUploadStats::default()
        };
        if max_buckets == 0 || world.placements.is_empty() {
            return Ok((None, stats));
        }
        let mut used_vertices: usize = self
            .pools
            .iter()
            .flat_map(|pool| &pool.parts)
            .map(|part| part.vertices.len())
            .sum();
        let mut used_indices: usize = self
            .pools
            .iter()
            .flat_map(|pool| &pool.parts)
            .map(|part| part.indices.len())
            .sum();
        let max_vertices = (max_buffer_bytes / size_of::<crate::gpu::GpuVertex>() as u64) as usize;
        let max_indices = (max_buffer_bytes / size_of::<u32>() as u64) as usize;

        let mut grouped: BTreeMap<Link<asset::Material>, (u8, Vec<Vertex>, Vec<u32>)> =
            BTreeMap::new();
        for placement in &world.placements {
            if placement.overlay {
                stats.overlay_placements += 1;
            }
            if placement.body.is_some() {
                stats.body_selected_placements += 1;
            }
            let Some(model_key) = self.surfaces.pack().key(placement.model) else {
                continue;
            };
            let AssetState::Ready(model) = self.surfaces.assets().get(model_key) else {
                continue;
            };
            let Some(lod) = model.levels().next() else {
                continue;
            };
            let skin = resolve_world_skin(model, placement.skin.as_deref());
            let mask = model
                .body_mask(placement.body)
                .unwrap_or(model.default_mask);
            let Some((normal_mat, flip)) = normal_matrix(placement.transform) else {
                continue;
            };
            stats.resolved_placements += 1;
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
                    let override_slot = placement
                        .overrides
                        .iter()
                        .find(|o| o.mesh == mi as u32 && o.draw.is_none_or(|d| d == di as u32));
                    let Some(mat_link) = override_slot
                        .map(|o| o.material)
                        .or_else(|| model.material(primitive, skin))
                    else {
                        continue;
                    };
                    let Some(priority) = world_material_priority(&self.surfaces, mat_link) else {
                        stats.dropped_unsupported_shader += 1;
                        continue;
                    };
                    let Some(buffer) = mesh.buffers.get(usize::from(primitive.vertices)) else {
                        continue;
                    };
                    let mut tint = placement.tint;
                    for (c, factor) in tint.iter_mut().zip(primitive.tint) {
                        *c *= factor;
                    }
                    if let Some(rgb) = override_slot.and_then(|o| o.tint) {
                        tint[..3].copy_from_slice(&rgb);
                    }
                    let entry = grouped
                        .entry(mat_link)
                        .or_insert_with(|| (priority, Vec::new(), Vec::new()));
                    let xform = PlacementTransform {
                        matrix: placement.transform,
                        normal: normal_mat,
                        flip,
                        tint,
                    };
                    append_world_primitive(
                        &mut entry.1,
                        &mut entry.2,
                        buffer,
                        &primitive.indices,
                        xform,
                    );
                }
            }
        }

        struct WorldGroup {
            priority: u8,
            link: Link<asset::Material>,
            vertices: Vec<Vertex>,
            indices: Vec<u32>,
        }
        // Prioritize terrain (MultiBlend) and river (Water), then props by triangle count.
        let mut ranked: Vec<WorldGroup> = grouped
            .into_iter()
            .filter(|(_, (_, _, idx))| !idx.is_empty())
            .map(|(link, (priority, vertices, indices))| WorldGroup {
                priority,
                link,
                vertices,
                indices,
            })
            .collect();
        stats.total_material_groups = ranked.len();
        ranked.sort_by(|a, b| {
            a.priority
                .cmp(&b.priority)
                .then_with(|| b.indices.len().cmp(&a.indices.len()))
                .then(a.link.cmp(&b.link))
        });

        let mut parts = Vec::new();
        let mut used_buckets = 0usize;
        for group in ranked {
            if used_buckets >= max_buckets {
                stats.dropped_bucket_budget += 1;
                continue;
            }
            if used_vertices.saturating_add(group.vertices.len()) > max_vertices
                || used_indices.saturating_add(group.indices.len()) > max_indices
            {
                stats.dropped_buffer_or_bytes += 1;
                continue;
            }
            let before = self.surfaces.checkpoint();
            let Ok(material) = self.surfaces.bind(group.link) else {
                self.surfaces.restore(before);
                stats.dropped_bind_error += 1;
                continue;
            };
            let cost = 1 + usize::from(self.surfaces.material_at(material).casts_shadow);
            if used_buckets + cost > max_buckets {
                self.surfaces.restore(before);
                stats.dropped_bucket_budget += 1;
                continue;
            }
            let bytes = group
                .vertices
                .len()
                .saturating_mul(size_of::<crate::gpu::GpuVertex>())
                .saturating_add(group.indices.len().saturating_mul(size_of::<u32>()));
            if self.surfaces.charge(bytes).is_err() {
                self.surfaces.restore(before);
                stats.dropped_buffer_or_bytes += 1;
                continue;
            }
            used_buckets += cost;
            used_vertices += group.vertices.len();
            used_indices += group.indices.len();
            stats.uploaded_materials += 1;
            stats.uploaded_buckets += cost;
            stats.uploaded_vertices += group.vertices.len();
            stats.uploaded_triangles += group.indices.len() / 3;
            match group.priority {
                0 => stats.terrain_materials += 1,
                1 => stats.water_materials += 1,
                _ => stats.prop_materials += 1,
            }
            parts.push(Indexed {
                vertices: Cow::Owned(group.vertices),
                indices: Cow::Owned(group.indices),
                material,
            });
        }
        if parts.is_empty() {
            return Ok((None, stats));
        }
        let id = ModelId::new(self.pools.len() as u32);
        self.pools.push(Pool {
            capacity: 1,
            bones: 0,
            parts,
        });
        Ok((Some(id), stats))
    }

    pub fn model(
        &mut self,
        model: &'a asset::Model,
        lod: Lod,
        mask: u64,
        skin: usize,
        capacity: u32,
    ) -> Result<ModelId, Error> {
        let before = self.surfaces.checkpoint();
        match self.pool(model, lod, mask, skin, capacity) {
            Ok(pool) => {
                let id = ModelId::new(self.pools.len() as u32);
                self.pools.push(pool);
                Ok(id)
            }
            Err(error) => {
                self.surfaces.restore(before);
                Err(error)
            }
        }
    }

    fn pool(
        &mut self,
        model: &'a asset::Model,
        lod: Lod,
        mask: u64,
        skin: usize,
        capacity: u32,
    ) -> Result<Pool<'a>, Error> {
        let mut parts = Vec::new();
        for mesh in model.visible(lod, mask) {
            for primitive in &mesh.primitives {
                let link = model
                    .material(primitive, skin)
                    .ok_or(Error::Invalid("model skin"))?;
                let material = self.surfaces.tinted(link, primitive.tint)?;
                let data = mesh
                    .buffers
                    .get(usize::from(primitive.vertices))
                    .ok_or(Error::Invalid("vertex buffer"))?;
                self.surfaces.charge(
                    data.positions
                        .len()
                        .checked_mul(size_of::<Vertex>())
                        .ok_or(Error::Limit("vertex bytes"))?,
                )?;
                let vertices = vertices(data)?;
                parts.push(Indexed {
                    vertices: Cow::Owned(vertices),
                    indices: Cow::Borrowed(&primitive.indices),
                    material,
                });
            }
        }
        if parts.is_empty() {
            return Err(Error::Invalid("no visible model parts"));
        }
        Ok(Pool {
            capacity,
            bones: model.bones.len() as u32,
            parts,
        })
    }

    /// Resolve a pack texture onto a 3D scene GPU page (e.g. particle sheets)
    /// without repacking or changing surface material order.
    pub fn image(
        &mut self,
        link: asset::Link<asset::Texture>,
    ) -> Result<(Image, asset::texture::Packing), Error> {
        self.surfaces.image(link)
    }

    /// Resolve a UI/HUD pack texture onto the isolated overlay page table.
    /// `OverlayPageId::ATLAS` (`0`) is permanently reserved for the mutable glyph
    /// atlas, so staged pack UI textures start at `OverlayPageId(1)`.
    pub fn overlay_image(
        &mut self,
        link: asset::Link<asset::Texture>,
    ) -> Result<(OverlayImage, asset::texture::Packing), Error> {
        self.overlay_surfaces.remaining = self.surfaces.remaining;
        let (image, packing) = self.overlay_surfaces.image(link)?;
        self.surfaces.remaining = self.overlay_surfaces.remaining;
        Ok((
            OverlayImage {
                page: OverlayPageId::new(1 + image.page.get()),
                layer: image.layer,
            },
            packing,
        ))
    }

    /// The supplied LOD has already been selected by the caller.
    pub fn scene<T>(
        &self,
        cut: FrameHeader,
        fog_size: [u32; 2],
        build: impl FnOnce(&Scene<'_>) -> T,
    ) -> T {
        self.scene_with_overlay(cut, fog_size, None, &[], build)
    }

    /// Build a scene with an optional isolated Panorama overlay.
    /// 3D `Scene::pages` never contains overlay pages, and `Overlay::pages`
    /// never contains 3D world pages (`Overlay::pages[0]` is always the mutable
    /// glyph atlas, followed by staged pack UI textures and `extra_overlay_pages`).
    pub fn scene_with_overlay<T>(
        &self,
        cut: FrameHeader,
        fog_size: [u32; 2],
        overlay_atlas: Option<(Page<'_>, u32)>,
        extra_overlay_pages: &[Page<'_>],
        build: impl FnOnce(&Scene<'_>) -> T,
    ) -> T {
        let pages = self.surfaces.pages().collect::<Vec<_>>();
        let mut overlay_pages = Vec::new();
        let overlay = overlay_atlas.map(|(atlas, capacity)| {
            overlay_pages.push(atlas);
            overlay_pages.extend(self.overlay_surfaces.pages());
            overlay_pages.extend_from_slice(extra_overlay_pages);
            Overlay {
                pages: &overlay_pages,
                capacity,
            }
        });
        let materials = self.surfaces.materials().collect::<Vec<_>>();
        let parts = self
            .pools
            .iter()
            .map(|pool| {
                pool.parts
                    .iter()
                    .map(|part| Part {
                        vertices: part.vertices.as_ref(),
                        indices: part.indices.as_ref(),
                        material: part.material,
                        near: 0,
                        far: None,
                    })
                    .collect::<Vec<_>>()
            })
            .collect::<Vec<_>>();
        let models = self
            .pools
            .iter()
            .zip(&parts)
            .map(|(pool, parts)| Model {
                capacity: pool.capacity,
                bones: pool.bones,
                parts,
            })
            .collect::<Vec<_>>();
        build(&Scene {
            epoch: Epoch::new(cut.epoch),
            first_sequence: cut.sequence,
            pages: &pages,
            materials: &materials,
            models: &models,
            fog_size,
            overlay,
        })
    }

    pub fn page_count(&self) -> u32 {
        self.surfaces.pages().count() as u32
    }

    /// Content-addressed GPU residency keys matching `Scene::pages` order 1:1.
    #[must_use]
    pub fn page_keys(&self) -> Vec<Option<crate::ResidencyKey>> {
        self.surfaces.page_keys()
    }

    pub fn overlay_page_count(&self) -> u32 {
        1 + self.overlay_surfaces.pages().count() as u32
    }
}

fn collect_base_world_groups(
    pack: &Pack,
    assets: &Assets,
    world: &asset::World,
) -> Vec<BaseWorldGroup> {
    let mut base_grouped: BTreeMap<Link<asset::Material>, (u8, Vec<Vertex>, Vec<u32>)> =
        BTreeMap::new();
    for placement in &world.placements {
        let Some(model_key) = pack.key(placement.model) else {
            continue;
        };
        let AssetState::Ready(model) = assets.get(model_key) else {
            continue;
        };
        let Some(lod) = model.levels().next() else {
            continue;
        };
        let skin = resolve_world_skin(model, placement.skin.as_deref());
        let mask = model
            .body_mask(placement.body)
            .unwrap_or(model.default_mask);
        let Some((normal_mat, flip)) = normal_matrix(placement.transform) else {
            continue;
        };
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
                let override_slot = placement
                    .overrides
                    .iter()
                    .find(|o| o.mesh == mi as u32 && o.draw.is_none_or(|d| d == di as u32));
                let Some(mat_link) = override_slot
                    .map(|o| o.material)
                    .or_else(|| model.material(primitive, skin))
                else {
                    continue;
                };
                let Some(priority) = world_material_priority_pack(pack, assets, mat_link) else {
                    continue;
                };
                if priority >= 2 {
                    continue;
                }
                let Some(buffer) = mesh.buffers.get(usize::from(primitive.vertices)) else {
                    continue;
                };
                let mut tint = placement.tint;
                for (c, factor) in tint.iter_mut().zip(primitive.tint) {
                    *c *= factor;
                }
                if let Some(rgb) = override_slot.and_then(|o| o.tint) {
                    tint[..3].copy_from_slice(&rgb);
                }
                let entry = base_grouped
                    .entry(mat_link)
                    .or_insert_with(|| (priority, Vec::new(), Vec::new()));
                let xform = PlacementTransform {
                    matrix: placement.transform,
                    normal: normal_mat,
                    flip,
                    tint,
                };
                append_world_primitive(
                    &mut entry.1,
                    &mut entry.2,
                    buffer,
                    &primitive.indices,
                    xform,
                );
            }
        }
    }
    let mut base_ranked: Vec<_> = base_grouped
        .into_iter()
        .filter(|(_, (_, _, idx))| !idx.is_empty())
        .collect();
    base_ranked.sort_by(|a, b| {
        a.1.0
            .cmp(&b.1.0)
            .then_with(|| b.1.2.len().cmp(&a.1.2.len()))
            .then(a.0.cmp(&b.0))
    });
    base_ranked
}

fn collect_instanced_candidates(
    pack: &Pack,
    assets: &Assets,
    world: &asset::World,
) -> Vec<InstCandidate> {
    let mut rigid_groups: BTreeMap<InstKey, Vec<RigidEntry>> = BTreeMap::new();
    for (idx, placement) in world.placements.iter().enumerate() {
        if placement.overrides.is_empty()
            && let Some(rigid) = rigid_transform(placement.transform)
        {
            rigid_groups
                .entry((
                    placement.model,
                    placement.body,
                    placement.draw,
                    placement.skin.clone(),
                ))
                .or_default()
                .push((idx, rigid));
        }
    }

    let mut candidates = Vec::new();
    for ((model_link, body, draw, skin_name), entries) in rigid_groups {
        if entries.len() < 2 {
            continue;
        }
        let Some(model_key) = pack.key(model_link) else {
            continue;
        };
        let AssetState::Ready(model) = assets.get(model_key) else {
            continue;
        };
        let Some(lod) = model.levels().next() else {
            continue;
        };
        let skin = resolve_world_skin(model, skin_name.as_deref());
        let mask = model.body_mask(body).unwrap_or(model.default_mask);
        let max_scale = entries
            .iter()
            .map(|(_, (_, _, s))| *s)
            .fold(0.0_f32, f32::max);
        let mut local_parts = Vec::new();
        let mut local_verts = 0usize;
        let mut max_local_radius = 0.0_f32;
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
                // Keep terrain (0) and water (1) in Pass 1.
                let Some(priority) = world_material_priority_pack(pack, assets, mat_link) else {
                    eligible = false;
                    break;
                };
                if priority < 2 {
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
                local_verts += verts.len();
                max_local_radius = max_local_radius.max(radius);
                local_parts.push((mat_link, primitive.tint, verts, indices));
            }
            if !eligible {
                break;
            }
        }
        if !eligible || local_parts.is_empty() || max_local_radius * max_scale > 32767.0 {
            continue;
        }
        let saved_verts = local_verts.saturating_mul(entries.len() - 1);
        // Only dedicate a hardware-instanced pool when it saves meaningful vertex memory.
        if saved_verts < 8_000 {
            continue;
        }
        candidates.push(InstCandidate {
            saved_verts,
            max_local_radius,
            placements: entries,
            parts: local_parts,
        });
    }
    candidates.sort_by_key(|a| std::cmp::Reverse(a.saved_verts));
    candidates
}

fn collect_static_prop_groups(
    pack: &Pack,
    assets: &Assets,
    world: &asset::World,
    instanced_flag: &[bool],
) -> (Vec<WorldGroup>, Pass3Counts) {
    let mut counts = Pass3Counts::default();
    let mut grouped: BTreeMap<Link<asset::Material>, (u8, Vec<Vertex>, Vec<u32>)> = BTreeMap::new();
    for (p_idx, placement) in world.placements.iter().enumerate() {
        if placement.overlay {
            counts.overlay_placements += 1;
        }
        if placement.body.is_some() {
            counts.body_selected_placements += 1;
        }
        if instanced_flag[p_idx] {
            counts.resolved_placements += 1;
            continue;
        }
        let Some(model_key) = pack.key(placement.model) else {
            continue;
        };
        let AssetState::Ready(model) = assets.get(model_key) else {
            continue;
        };
        let Some(lod) = model.levels().next() else {
            continue;
        };
        let skin = resolve_world_skin(model, placement.skin.as_deref());
        let mask = model
            .body_mask(placement.body)
            .unwrap_or(model.default_mask);
        let Some((normal_mat, flip)) = normal_matrix(placement.transform) else {
            continue;
        };
        counts.resolved_placements += 1;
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
                let override_slot = placement
                    .overrides
                    .iter()
                    .find(|o| o.mesh == mi as u32 && o.draw.is_none_or(|d| d == di as u32));
                let Some(mat_link) = override_slot
                    .map(|o| o.material)
                    .or_else(|| model.material(primitive, skin))
                else {
                    continue;
                };
                let Some(priority) = world_material_priority_pack(pack, assets, mat_link) else {
                    counts.dropped_unsupported_shader += 1;
                    continue;
                };
                if priority < 2 {
                    continue;
                }
                let Some(buffer) = mesh.buffers.get(usize::from(primitive.vertices)) else {
                    continue;
                };
                let mut tint = placement.tint;
                for (c, factor) in tint.iter_mut().zip(primitive.tint) {
                    *c *= factor;
                }
                if let Some(rgb) = override_slot.and_then(|o| o.tint) {
                    tint[..3].copy_from_slice(&rgb);
                }
                let entry = grouped
                    .entry(mat_link)
                    .or_insert_with(|| (priority, Vec::new(), Vec::new()));
                let xform = PlacementTransform {
                    matrix: placement.transform,
                    normal: normal_mat,
                    flip,
                    tint,
                };
                append_world_primitive(
                    &mut entry.1,
                    &mut entry.2,
                    buffer,
                    &primitive.indices,
                    xform,
                );
            }
        }
    }

    let mut ranked: Vec<WorldGroup> = grouped
        .into_iter()
        .filter(|(_, (_, _, idx))| !idx.is_empty())
        .map(|(link, (priority, vertices, indices))| WorldGroup {
            priority,
            link,
            vertices,
            indices,
        })
        .collect();
    ranked.sort_by(|a, b| {
        a.priority
            .cmp(&b.priority)
            .then_with(|| b.indices.len().cmp(&a.indices.len()))
            .then(a.link.cmp(&b.link))
    });
    (ranked, counts)
}

fn vertices(data: &asset::model::VertexBuffer) -> Result<Vec<Vertex>, Error> {
    let uv = &data
        .attributes
        .iter()
        .find(|a| a.semantic == "TEXCOORD" && a.index == 0)
        .ok_or(Error::Invalid("missing texture coordinates"))?
        .values;
    let n = data.positions.len();
    if [uv.len(), data.normals.len(), data.tangents.len()]
        .into_iter()
        .any(|m| m != n)
    {
        return Err(Error::Invalid("incomplete surface vertex"));
    }
    let channel = |semantic: &str, index| {
        data.attributes
            .iter()
            .find(|a| a.semantic == semantic && a.index == index)
    };
    let blend = channel("TEXCOORD", 1);
    let softness = channel("TEXCOORD", 2);
    let paint = channel("TEXCOORD", 3).or_else(|| channel("COLOR", 0));
    if [blend, softness, paint]
        .into_iter()
        .flatten()
        .any(|a| a.values.len() != n)
    {
        return Err(Error::Invalid("incomplete vertex paint channel"));
    }
    let mut output = Vec::with_capacity(n);
    for i in 0..n {
        let mut joints = [0; 8];
        let mut weights = [0; 8];
        for (set, skin) in [&data.skin, &data.secondary].into_iter().enumerate() {
            if let Some(row) = skin.get(i) {
                let start = set * 4;
                joints[start..start + 4].copy_from_slice(&row.joints);
                weights[start..start + 4].copy_from_slice(&row.weights);
            }
        }
        let mut color = [1.0_f32; 4];
        if let Some(p) = paint {
            for (k, c) in color[..3].iter_mut().enumerate() {
                *c = crate::material::linear(p.values[i][k]);
            }
            color[3] = p.values[i][3];
        }
        output.push(Vertex {
            position: data
                .position_q16(i)
                .ok_or(Error::Limit("model vertex requires world scaling"))?,
            normal: data.normals[i],
            tangent: data.tangents[i],
            uv: [uv[i][0], uv[i][1]],
            joints,
            weights,
            blend: blend.map_or([0.; 4], |a| a.values[i]),
            softness: softness.map_or([0.5; 4], |a| a.values[i]),
            paint: color,
        });
    }
    Ok(output)
}

fn rigid_transform(m: [[f32; 4]; 3]) -> Option<([i32; 3], [f32; 4], f32)> {
    let c0 = [m[0][0], m[1][0], m[2][0]];
    let c1 = [m[0][1], m[1][1], m[2][1]];
    let c2 = [m[0][2], m[1][2], m[2][2]];
    let dot = |a: [f32; 3], b: [f32; 3]| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
    let s0 = dot(c0, c0).sqrt();
    let s1 = dot(c1, c1).sqrt();
    let s2 = dot(c2, c2).sqrt();
    if !(s0.is_finite() && s1.is_finite() && s2.is_finite()) {
        return None;
    }
    let smin = s0.min(s1).min(s2);
    let smax = s0.max(s1).max(s2);
    if smin <= 1e-4 || (smax - smin) / smax > 0.02 {
        return None;
    }
    let r0 = [c0[0] / s0, c0[1] / s0, c0[2] / s0];
    let r1 = [c1[0] / s1, c1[1] / s1, c1[2] / s1];
    let r2 = [c2[0] / s2, c2[1] / s2, c2[2] / s2];
    if dot(r0, r1).abs() > 0.02 || dot(r0, r2).abs() > 0.02 || dot(r1, r2).abs() > 0.02 {
        return None;
    }
    let det = r0[0] * (r1[1] * r2[2] - r1[2] * r2[1]) - r1[0] * (r0[1] * r2[2] - r0[2] * r2[1])
        + r2[0] * (r0[1] * r1[2] - r0[2] * r1[1]);
    if !det.is_finite() || det <= 0.5 {
        return None;
    }
    let rows = [
        [r0[0], r1[0], r2[0]],
        [r0[1], r1[1], r2[1]],
        [r0[2], r1[2], r2[2]],
    ];
    let quat = mat3_to_quat(rows)?;
    let scale = (s0 + s1 + s2) / 3.0;
    let mut origin = [0_i32; 3];
    for (dst, t) in origin.iter_mut().zip([m[0][3], m[1][3], m[2][3]]) {
        let scaled = (f64::from(t) * 65536.0).round();
        if !scaled.is_finite() || !(f64::from(i32::MIN)..=f64::from(i32::MAX)).contains(&scaled) {
            return None;
        }
        *dst = scaled as i32;
    }
    Some((origin, quat, scale))
}

fn mat3_to_quat(r: [[f32; 3]; 3]) -> Option<[f32; 4]> {
    let [m00, m01, m02] = r[0];
    let [m10, m11, m12] = r[1];
    let [m20, m21, m22] = r[2];
    let trace = m00 + m11 + m22;
    let (x, y, z, w) = if trace > 0.0 {
        let s = (trace + 1.0).sqrt() * 2.0;
        ((m21 - m12) / s, (m02 - m20) / s, (m10 - m01) / s, 0.25 * s)
    } else if m00 > m11 && m00 > m22 {
        let s = (1.0 + m00 - m11 - m22).sqrt() * 2.0;
        (0.25 * s, (m01 + m10) / s, (m02 + m20) / s, (m21 - m12) / s)
    } else if m11 > m22 {
        let s = (1.0 + m11 - m00 - m22).sqrt() * 2.0;
        ((m01 + m10) / s, 0.25 * s, (m12 + m21) / s, (m02 - m20) / s)
    } else {
        let s = (1.0 + m22 - m00 - m11).sqrt() * 2.0;
        ((m02 + m20) / s, (m12 + m21) / s, 0.25 * s, (m10 - m01) / s)
    };
    let len = (x * x + y * y + z * z + w * w).sqrt();
    if !len.is_finite() || len <= 1e-6 {
        return None;
    }
    Some([x / len, y / len, z / len, w / len])
}

fn compact_local_primitive(
    data: &asset::model::VertexBuffer,
    src_indices: &[u32],
) -> Option<(Vec<Vertex>, Vec<u32>, f32)> {
    let uv = &data
        .attributes
        .iter()
        .find(|a| a.semantic == "TEXCOORD" && a.index == 0)?
        .values;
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

    let mut remap = vec![u32::MAX; n];
    let mut verts = Vec::new();
    let mut indices = Vec::with_capacity(src_indices.len());
    let mut max_radius_sq = 0.0_f32;
    for &[a, b, c] in src_indices.as_chunks::<3>().0 {
        for idx in [a, b, c] {
            let i = idx as usize;
            if i >= n {
                return None;
            }
            if remap[i] == u32::MAX {
                let pos = data.position_q16(i)?;
                let px = pos[0] as f32 / 65536.0;
                let py = pos[1] as f32 / 65536.0;
                let pz = pos[2] as f32 / 65536.0;
                max_radius_sq = max_radius_sq.max(px * px + py * py + pz * pz);
                let mut color = [1.0_f32; 4];
                if let Some(p) = paint {
                    for (k, c) in color[..3].iter_mut().enumerate() {
                        *c = crate::material::linear(p[i][k]);
                    }
                    color[3] = p[i][3];
                }
                remap[i] = verts.len() as u32;
                verts.push(Vertex {
                    position: pos,
                    normal: data.normals[i],
                    tangent: data.tangents[i],
                    uv: [uv[i][0], uv[i][1]],
                    joints: [0; 8],
                    weights: [0; 8],
                    blend: blend.map_or([0.0; 4], |a| a[i]),
                    softness: softness.map_or([0.5; 4], |a| a[i]),
                    paint: color,
                });
            }
            indices.push(remap[i]);
        }
    }
    Some((verts, indices, max_radius_sq.sqrt()))
}

fn resolve_world_skin(model: &asset::Model, skin: Option<&str>) -> usize {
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

fn normal_matrix(m: [[f32; 4]; 3]) -> Option<([[f32; 3]; 3], bool)> {
    let [a, b, c, _] = m[0];
    let [d, e, f, _] = m[1];
    let [g, h, i, _] = m[2];
    let c00 = e * i - f * h;
    let c01 = -(d * i - f * g);
    let c02 = d * h - e * g;
    let det = a * c00 + b * c01 + c * c02;
    if !det.is_finite() || det.abs() < 1e-12 {
        return None;
    }
    let sign = if det < 0.0 { -1.0 } else { 1.0 };
    let cof = [
        [c00 * sign, c01 * sign, c02 * sign],
        [
            -(b * i - c * h) * sign,
            (a * i - c * g) * sign,
            -(a * h - b * g) * sign,
        ],
        [
            (b * f - c * e) * sign,
            -(a * f - c * d) * sign,
            (a * e - b * d) * sign,
        ],
    ];
    Some((cof, det < 0.0))
}

fn mul_mat3(m: [[f32; 3]; 3], v: [f32; 3]) -> [f32; 3] {
    [
        m[0][0] * v[0] + m[0][1] * v[1] + m[0][2] * v[2],
        m[1][0] * v[0] + m[1][1] * v[1] + m[1][2] * v[2],
        m[2][0] * v[0] + m[2][1] * v[1] + m[2][2] * v[2],
    ]
}

fn normalize_or(v: [f32; 3], fallback: [f32; 3]) -> [f32; 3] {
    let len2 = v[0] * v[0] + v[1] * v[1] + v[2] * v[2];
    if len2 > 1e-12 && len2.is_finite() {
        let inv = len2.sqrt().recip();
        [v[0] * inv, v[1] * inv, v[2] * inv]
    } else {
        fallback
    }
}

#[derive(Clone, Copy)]
struct PlacementTransform {
    matrix: [[f32; 4]; 3],
    normal: [[f32; 3]; 3],
    flip: bool,
    tint: [f32; 4],
}

fn transform_q16(m: [[f32; 4]; 3], pos: [i64; 3]) -> Option<[i32; 3]> {
    let x = pos[0] as f64 / 65536.0;
    let y = pos[1] as f64 / 65536.0;
    let z = pos[2] as f64 / 65536.0;
    let mut out = [0_i32; 3];
    for (dst, row) in out.iter_mut().zip(m) {
        let w = (f64::from(row[0]) * x
            + f64::from(row[1]) * y
            + f64::from(row[2]) * z
            + f64::from(row[3]))
            * 65536.0;
        let r = w.round();
        if !r.is_finite() || !(f64::from(i32::MIN)..=f64::from(i32::MAX)).contains(&r) {
            return None;
        }
        *dst = r as i32;
    }
    Some(out)
}

fn append_world_primitive(
    verts: &mut Vec<Vertex>,
    indices: &mut Vec<u32>,
    data: &asset::model::VertexBuffer,
    src_indices: &[u32],
    xform: PlacementTransform,
) {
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

    let mut remap = vec![u32::MAX; n];
    for &[a, b, c] in src_indices.as_chunks::<3>().0 {
        let tri = if xform.flip { [a, c, b] } else { [a, b, c] };
        let mut world_pos = [[0_i32; 3]; 3];
        let mut valid = true;
        for (slot, &idx) in tri.iter().enumerate() {
            let Some(raw) = data.positions.get(idx as usize) else {
                valid = false;
                break;
            };
            let Some(p) = transform_q16(xform.matrix, raw) else {
                valid = false;
                break;
            };
            world_pos[slot] = p;
        }
        if !valid {
            continue;
        }
        for (idx, pos) in tri.into_iter().zip(world_pos) {
            let i = idx as usize;
            if remap[i] == u32::MAX {
                let nrm = normalize_or(mul_mat3(xform.normal, data.normals[i]), [0.0, 0.0, 1.0]);
                let t = data.tangents[i];
                let tan = normalize_or(mul_mat3(xform.normal, [t[0], t[1], t[2]]), [1.0, 0.0, 0.0]);
                let mut color = xform.tint;
                if let Some(p) = paint {
                    for (k, c) in color[..3].iter_mut().enumerate() {
                        *c *= crate::material::linear(p[i][k]);
                    }
                    color[3] *= p[i][3];
                }
                let next_idx = verts.len() as u32;
                remap[i] = next_idx;
                verts.push(Vertex {
                    position: pos,
                    normal: nrm,
                    tangent: [
                        tan[0],
                        tan[1],
                        tan[2],
                        if xform.flip { -t[3] } else { t[3] },
                    ],
                    uv: [uv[i][0], uv[i][1]],
                    joints: [0; 8],
                    weights: [0; 8],
                    blend: blend.map_or([0.0; 4], |a| a[i]),
                    softness: softness.map_or([0.5; 4], |a| a[i]),
                    paint: color,
                });
            }
            indices.push(remap[i]);
        }
    }
}

fn world_material_priority(surfaces: &Surfaces<'_>, link: Link<asset::Material>) -> Option<u8> {
    world_material_priority_pack(surfaces.pack(), surfaces.assets(), link)
}

fn world_material_priority_pack(
    pack: &Pack,
    assets: &Assets,
    link: Link<asset::Material>,
) -> Option<u8> {
    let key = pack.key(link)?;
    let AssetState::Ready(material) = assets.surface(pack, key) else {
        return None;
    };
    match material.shader.trim_end_matches(".vfx") {
        "multiblend" | "dota_terrain" => Some(0),
        "water_dota" => Some(1),
        "global_lit_simple" | "hero" | "hero_fluid" => Some(2),
        _ => None,
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;
    use gemdota2_assets::{cook, texture::Class};

    #[test]
    fn rigid_transform_quaternion_matches_matrix_rotation() {
        let q = glam::Quat::from_euler(glam::EulerRot::XYZ, 0.37, -0.82, 1.94).normalize();
        let rot = glam::Mat3::from_quat(q);
        let scale = 1.35_f32;
        let t = glam::Vec3::new(-1420.5, 882.25, 128.0);
        let m = [
            [
                rot.x_axis.x * scale,
                rot.y_axis.x * scale,
                rot.z_axis.x * scale,
                t.x,
            ],
            [
                rot.x_axis.y * scale,
                rot.y_axis.y * scale,
                rot.z_axis.y * scale,
                t.y,
            ],
            [
                rot.x_axis.z * scale,
                rot.y_axis.z * scale,
                rot.z_axis.z * scale,
                t.z,
            ],
        ];
        let (origin, quat, out_scale) = rigid_transform(m).expect("valid rigid transform");
        assert!((out_scale - scale).abs() < 1e-4);
        assert!((origin[0] as f32 / 65536.0 - t.x).abs() < 1e-3);
        let q_out = glam::Quat::from_array(quat);
        for v in [
            glam::Vec3::X,
            glam::Vec3::Y,
            glam::Vec3::Z,
            glam::Vec3::new(3.0, -2.0, 5.0),
        ] {
            let expected = rot * (v * scale) + t;
            let got = q_out * (v * out_scale)
                + glam::Vec3::new(
                    origin[0] as f32 / 65536.0,
                    origin[1] as f32 / 65536.0,
                    origin[2] as f32 / 65536.0,
                );
            assert!(
                (expected - got).length() < 1e-3,
                "expected={expected} got={got}"
            );
        }
    }

    #[test]
    fn off_map_card_vertices_are_rejected_before_narrowing() {
        let install = cook::Install::open(std::env::var_os("DOTA_DIR").unwrap()).unwrap();
        for (path, maximum) in [
            ("models/ui/exclamation/questionmark.vmdl", 10402016256_i64),
            (
                "models/ui/exclamation/questionmark_fall2022_deny.vmdl",
                10402016256,
            ),
            (
                "models/heroes/dawnbreaker/debut/models/cards/bm_sky1.vmdl",
                30811383808,
            ),
        ] {
            let model = cook::model(&install, path, Class::World).unwrap();
            let data = &model.meshes[0].buffers[0];
            let z = (0..data.positions.len())
                .map(|i| data.positions.get(i).unwrap()[2])
                .max()
                .unwrap();
            assert_eq!(z, maximum);
            assert_eq!(
                vertices(data).unwrap_err(),
                Error::Limit("model vertex requires world scaling"),
                "{path}"
            );
        }
    }

    #[test]
    fn actor_vertices_linearize_vertex_paint_rgb_and_preserve_alpha() {
        let data = asset::model::VertexBuffer {
            positions: asset::model::Positions::Compact(vec![[0, 0, 0]]),
            normals: vec![[0.0, 0.0, 1.0]],
            tangents: vec![[1.0, 0.0, 0.0, 1.0]],
            attributes: vec![
                asset::model::Attribute {
                    semantic: "TEXCOORD".to_owned(),
                    index: 0,
                    values: vec![[0.5, 0.5, 0.0, 0.0]],
                },
                asset::model::Attribute {
                    semantic: "COLOR".to_owned(),
                    index: 0,
                    values: vec![[0.5, 0.25, 1.0, 0.5]],
                },
            ],
            skin: Vec::new(),
            secondary: Vec::new(),
        };
        let out = vertices(&data).expect("valid actor vertex");
        assert_eq!(out.len(), 1);
        let paint = out[0].paint;
        assert!((paint[0] - crate::material::linear(0.5)).abs() < 1e-6);
        assert!((paint[1] - crate::material::linear(0.25)).abs() < 1e-6);
        assert!((paint[2] - 1.0).abs() < 1e-6);
        assert_eq!(paint[3], 0.5);
        assert!(paint[0] < 0.25, "sRGB 0.5 must linearize to ~0.214");
    }
}
