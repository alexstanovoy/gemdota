//! Cold conversion of validated pack records. A missing shader input excludes
//! the model. No registry paths, archive reads or texture decoding at draw time.
use crate::{
    Epoch, Error, Image, MaterialId, Model, ModelId, Part, ResidencyKey, Scene, StaticWorldHandle,
    Vertex, VertexFamily,
    device::Limits,
    gpu::{GpuBone, GpuMaterial, GpuSlot, GpuVertex},
    material::{Surfaces, cube_texture_page, texture_page},
    resident::{GeometryArena, WorldPartInput},
};
use gemdota2_assets::{
    self as asset, AssetState, Assets, Link, Pack, StaticVertex, TerrainVertex, WorldChunkVertices,
    model::Lod,
};
use gemdota2_gpu_types::FrameHeader;
use std::{borrow::Cow, collections::BTreeSet};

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

/// Upload accounting for [`Upload::admit_world`].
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
    pub total_chunks: usize,
    pub uploaded_chunks: usize,
    pub uploaded_materials: usize,
    pub uploaded_buckets: usize,
    pub uploaded_vertices: usize,
    pub uploaded_triangles: usize,
    pub dropped_unsupported_shader: usize,
    pub dropped_missing_model: usize,
    pub dropped_missing_material: usize,
    pub dropped_invalid_geometry: usize,
    pub dropped_unknown_lut_ops: usize,
    pub truncated_entities: usize,
    pub dropped_bind_error: usize,
    pub dropped_env_assets: usize,
    pub terrain_materials: usize,
    pub water_materials: usize,
    pub prop_materials: usize,
}

/// Parameters identifying a world admission into `Renderer`.
#[derive(Clone, Copy, Debug)]
pub struct WorldAdmissionSpec<'a> {
    pub world_tag: &'a [u8],
    pub world_link: Option<Link<asset::World>>,
    pub sim_offset_q16: [i32; 2],
    pub offscreen: bool,
}

/// Per-frame chunking bounds for incremental world admission during screen transitions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WorldUploadBudget {
    /// Maximum newly uploaded texture + geometry bytes per frame step.
    pub max_bytes: u64,
    /// Maximum chunks + prop groups admitted per frame step.
    pub max_items: usize,
}

impl WorldUploadBudget {
    /// Bounded per-frame budget (~16 MiB / 24 chunks) keeping live transitions responsive
    /// (`<= 4 ms` GPU staging per frame) while remaining 100% deterministic.
    pub const TRANSITION_STEP: Self = Self {
        max_bytes: 16 << 20,
        max_items: 24,
    };
}

/// Persistent cursor tracking multi-frame chunked GPU admission of one cooked `World`.
#[derive(Clone, Debug)]
pub struct WorldUploadCursor {
    world_link: Option<Link<asset::World>>,
    budget_checked: bool,
    next_chunk: usize,
    next_group: usize,
    slot_ranges: Vec<std::ops::Range<u32>>,
    stats: WorldUploadStats,
    terrain_mats: BTreeSet<Link<asset::Material>>,
    water_mats: BTreeSet<Link<asset::Material>>,
    prop_mats: BTreeSet<Link<asset::Material>>,
    all_mats: BTreeSet<Link<asset::Material>>,
}

impl WorldUploadCursor {
    #[must_use]
    pub fn new(world: &asset::World, world_link: Option<Link<asset::World>>) -> Self {
        let cs = world.cook_stats;
        let stats = WorldUploadStats {
            total_placements: cs.total_placements as usize,
            resolved_placements: cs.resolved_placements as usize,
            body_selected_placements: cs.body_selected_placements as usize,
            overlay_placements: cs.overlay_placements as usize,
            dropped_unsupported_shader: cs.dropped_unsupported_shader as usize,
            dropped_missing_model: cs.dropped_missing_model as usize,
            dropped_missing_material: cs.dropped_missing_material as usize,
            dropped_invalid_geometry: cs.dropped_invalid_geometry as usize,
            dropped_unknown_lut_ops: cs.dropped_unknown_lut_ops as usize,
            truncated_entities: cs.truncated_entities as usize,
            total_chunks: world.chunks.len(),
            ..WorldUploadStats::default()
        };
        Self {
            world_link,
            budget_checked: false,
            next_chunk: 0,
            next_group: 0,
            slot_ranges: Vec::with_capacity(world.chunks.len() + world.prop_groups.len()),
            stats,
            terrain_mats: BTreeSet::new(),
            water_mats: BTreeSet::new(),
            prop_mats: BTreeSet::new(),
            all_mats: BTreeSet::new(),
        }
    }

    #[must_use]
    pub const fn world_link(&self) -> Option<Link<asset::World>> {
        self.world_link
    }

    #[must_use]
    pub fn progress(&self, world: &asset::World) -> (usize, usize) {
        let total = world.chunks.len() + world.prop_groups.len() + 1;
        let done = self.next_chunk + self.next_group;
        (done.min(total), total)
    }
}

/// A host-owned staging plan. Release after device admission.
pub struct Upload<'a> {
    surfaces: Surfaces<'a>,
    pools: Vec<Pool<'a>>,
}

impl<'a> Upload<'a> {
    pub fn new(pack: &'a Pack, assets: &'a Assets, max_bytes: usize) -> Self {
        let mut surfaces = Surfaces::new(pack, assets);
        surfaces.remaining = max_bytes;
        Self {
            surfaces,
            pools: Vec::new(),
        }
    }

    /// Supply the world's flow map texture so water shaders compile cleanly.
    #[must_use]
    pub fn with_water_flow(mut self, flow: asset::Link<asset::Texture>) -> Self {
        self.surfaces = self.surfaces.with_water_flow(flow);
        self
    }

    /// Atomically admit a cooked `World` (`WorldChunk`s + instanced `StaticPropGroup`s) directly
    /// into `renderer`'s `<= 64 MiB` compact `Static` (32 B) / `Terrain` (40 B) arenas and static
    /// GPU slot table with zero per-frame re-staging. Checks total bucket, table, and GPU payload
    /// budgets before mutating `renderer` so a budget error never leaves a partial world resident.
    pub fn admit_world(
        &mut self,
        renderer: &mut crate::Renderer,
        world: &asset::World,
        world_tag: &[u8],
        world_link: Option<Link<asset::World>>,
        sim_offset_q16: [i32; 2],
        offscreen: bool,
    ) -> Result<StaticWorldHandle, Error> {
        let pack = self.surfaces.pack();
        let assets = self.surfaces.assets();
        let graph = pack.graph();
        let cs = world.cook_stats;
        let mut stats = WorldUploadStats {
            total_placements: cs.total_placements as usize,
            resolved_placements: cs.resolved_placements as usize,
            body_selected_placements: cs.body_selected_placements as usize,
            overlay_placements: cs.overlay_placements as usize,
            dropped_unsupported_shader: cs.dropped_unsupported_shader as usize,
            dropped_missing_model: cs.dropped_missing_model as usize,
            dropped_missing_material: cs.dropped_missing_material as usize,
            dropped_invalid_geometry: cs.dropped_invalid_geometry as usize,
            dropped_unknown_lut_ops: cs.dropped_unknown_lut_ops as usize,
            truncated_entities: cs.truncated_entities as usize,
            total_chunks: world.chunks.len(),
            ..WorldUploadStats::default()
        };

        struct StagedChunk<'b> {
            chunk: &'b asset::WorldChunk,
            local_mat: MaterialId,
            casts_shadow: bool,
            group_key: ResidencyKey,
        }
        struct StagedGroup<'b> {
            parts: Vec<(&'b asset::WorldChunk, MaterialId, bool)>,
            instances: &'b [asset::StaticPropInstance],
            group_key: ResidencyKey,
        }

        // Phase 1: stage all chunks, prop groups, and environment assets in host memory without
        // mutating `renderer` so any DrawBudget or payload error aborts cleanly with zero partial map.
        let limits = Limits::portable().with_max_bytes(renderer.max_bytes());
        let mut staged_chunks = Vec::with_capacity(world.chunks.len());
        let mut staged_groups = Vec::with_capacity(world.prop_groups.len());
        let mut needed_buckets = 0usize;
        let mut needed_slots = 0u64;
        let mut needed_visible = 0u64;
        let mut needed_payload = 0u64;
        let mut seen_groups = BTreeSet::<ResidencyKey>::new();

        for &chunk_link in &world.chunks {
            let Some(chunk_key) = pack.key(chunk_link) else {
                stats.dropped_bind_error += 1;
                continue;
            };
            let AssetState::Ready(chunk) = assets.get(chunk_key) else {
                stats.dropped_bind_error += 1;
                continue;
            };
            let before = self.surfaces.checkpoint();
            let Ok(local_mat) = self.surfaces.tinted(chunk.material, chunk.tint) else {
                self.surfaces.restore(before);
                stats.dropped_bind_error += 1;
                continue;
            };
            let casts_shadow = self.surfaces.material_at(local_mat).casts_shadow;
            let group_key = world_chunk_residency_key(
                world_tag,
                graph,
                world_link,
                chunk_link.digest(),
                0,
                offscreen,
            );
            if !renderer.has_world_group(group_key) && seen_groups.insert(group_key) {
                match &chunk.vertices {
                    WorldChunkVertices::Static(v) => {
                        GeometryArena::<StaticVertex>::validate_fit(
                            v.len(),
                            chunk.indices.len(),
                            &limits,
                        )?;
                    }
                    WorldChunkVertices::Terrain(v) => {
                        GeometryArena::<TerrainVertex>::validate_fit(
                            v.len(),
                            chunk.indices.len(),
                            &limits,
                        )?;
                    }
                }
                let cost = 1 + usize::from(casts_shadow);
                needed_buckets = needed_buckets.saturating_add(cost);
                needed_slots = needed_slots.saturating_add(1);
                needed_visible = needed_visible.saturating_add(cost as u64);
                needed_payload = needed_payload
                    .saturating_add(chunk.byte_len() as u64)
                    .saturating_add(size_of::<GpuSlot>() as u64);
            }
            staged_chunks.push(StagedChunk {
                chunk,
                local_mat,
                casts_shadow,
                group_key,
            });
        }

        for (group_idx, group) in world.prop_groups.iter().enumerate() {
            let before_group = self.surfaces.checkpoint();
            let mut parts = Vec::with_capacity(group.parts.len());
            let mut ok = true;
            for &part_link in &group.parts {
                let Some(pk) = pack.key(part_link) else {
                    ok = false;
                    break;
                };
                let AssetState::Ready(chunk) = assets.get(pk) else {
                    ok = false;
                    break;
                };
                if !matches!(chunk.vertices, WorldChunkVertices::Static(_)) {
                    ok = false;
                    break;
                }
                let Ok(local_mat) = self.surfaces.tinted(chunk.material, chunk.tint) else {
                    ok = false;
                    break;
                };
                let casts_shadow = self.surfaces.material_at(local_mat).casts_shadow;
                parts.push((chunk, local_mat, casts_shadow));
            }
            if !ok || parts.is_empty() {
                self.surfaces.restore(before_group);
                stats.dropped_bind_error += 1;
                continue;
            }
            let group_key = world_chunk_residency_key(
                world_tag,
                graph,
                world_link,
                group.parts[0].digest(),
                (group_idx + 1) as u32,
                offscreen,
            );
            if !renderer.has_world_group(group_key) && seen_groups.insert(group_key) {
                let inst_count = group.instances.len() as u64;
                let mut group_buckets = 0usize;
                for &(chunk, _, casts_shadow) in &parts {
                    if let WorldChunkVertices::Static(v) = &chunk.vertices {
                        GeometryArena::<StaticVertex>::validate_fit(
                            v.len(),
                            chunk.indices.len(),
                            &limits,
                        )?;
                    }
                    group_buckets += 1 + usize::from(casts_shadow);
                    needed_payload = needed_payload.saturating_add(chunk.byte_len() as u64);
                }
                needed_buckets = needed_buckets.saturating_add(group_buckets);
                needed_slots = needed_slots.saturating_add(inst_count);
                needed_visible = needed_visible
                    .saturating_add((group_buckets as u64).saturating_mul(inst_count));
                needed_payload = needed_payload
                    .saturating_add(inst_count.saturating_mul(size_of::<GpuSlot>() as u64));
            }
            staged_groups.push(StagedGroup {
                parts,
                instances: &group.instances,
                group_key,
            });
        }

        // Resolve cached page / cube / material keys once for both pre-check and commit.
        let page_keys = self.surfaces.page_keys();
        let resolved_page_keys: Vec<ResidencyKey> = self
            .surfaces
            .pages()
            .enumerate()
            .map(|(idx, page)| {
                let key = page_keys[idx]
                    .unwrap_or_else(|| ResidencyKey::from_tagged(b"render.page.", page.data));
                if !renderer.has_page(key) {
                    needed_payload = needed_payload.saturating_add(page.data.len() as u64);
                }
                key
            })
            .collect();
        let cube_keys = self.surfaces.cube_keys();
        for (idx, page) in self.surfaces.cube_pages().enumerate() {
            if !renderer.has_cube_page(cube_keys[idx]) {
                needed_payload = needed_payload.saturating_add(page.data.len() as u64);
            }
        }
        let mat_keys = self.surfaces.material_keys();
        for &key in &mat_keys {
            if !renderer.has_material(key) {
                needed_payload = needed_payload.saturating_add(size_of::<GpuMaterial>() as u64);
            }
        }

        // Stage optional world environment textures, LUT, and sky cubemap into budget accounting.
        let mut stage_env_tex =
            |link: Option<Link<asset::Texture>>| -> Option<(ResidencyKey, crate::OwnedPage)> {
                let link = link?;
                let Ok(owned) = texture_page(pack, assets, link) else {
                    stats.dropped_env_assets += 1;
                    return None;
                };
                let mut buf = [0u8; 48];
                buf[..32].copy_from_slice(&graph);
                buf[32..].copy_from_slice(&link.digest());
                let key = ResidencyKey::from_tagged(b"render.env_tex.", &buf);
                if !renderer.has_page(key) {
                    needed_payload =
                        needed_payload.saturating_add(owned.as_page().data.len() as u64);
                }
                Some((key, owned))
            };
        let env_stage = if !offscreen {
            let (hf0, hf1, op, hf_flow, fow_clouds, cloud, lut) =
                if let Some(lighting) = &world.lighting {
                    let hf0 = stage_env_tex(lighting.height_fog_texture0);
                    let hf1 = stage_env_tex(lighting.height_fog_texture1);
                    let op = stage_env_tex(lighting.height_fog_opacity_map);
                    let hf_flow = stage_env_tex(lighting.height_fog_flow_map);
                    let fow_clouds = stage_env_tex(lighting.fow_clouds_texture);
                    let cloud = stage_env_tex(lighting.cloud_texture);
                    if let Some(lut_bytes) = &lighting.color_lut {
                        needed_payload = needed_payload.saturating_add(lut_bytes.len() as u64);
                    }
                    (
                        hf0,
                        hf1,
                        op,
                        hf_flow,
                        fow_clouds,
                        cloud,
                        lighting.color_lut.as_deref(),
                    )
                } else {
                    (None, None, None, None, None, None, None)
                };
            let sky = if let Some(sky_link) = world.sky {
                if let Ok(owned) = cube_texture_page(pack, assets, sky_link) {
                    let mut buf = [0u8; 48];
                    buf[..32].copy_from_slice(&graph);
                    buf[32..].copy_from_slice(&sky_link.digest());
                    let key = ResidencyKey::from_tagged(b"render.sky_cube.", &buf);
                    needed_payload =
                        needed_payload.saturating_add(owned.as_page().data.len() as u64);
                    Some((key, owned))
                } else {
                    stats.dropped_env_assets += 1;
                    None
                }
            } else {
                None
            };
            Some((hf0, hf1, op, hf_flow, fow_clouds, cloud, lut, sky))
        } else {
            None
        };

        // Atomic budget & table capacity check BEFORE mutating `renderer`.
        let avail = renderer.available_budget();
        if needed_payload > avail.remaining_payload_bytes {
            return Err(Error::Limit("GPU payload"));
        }
        if needed_buckets > avail.remaining_buckets {
            return Err(Error::DrawBudget("surface draw buckets"));
        }
        renderer.check_world_table_capacity(needed_slots, needed_buckets, needed_visible)?;

        // Phase 2: commit pages, cube pages, materials, world chunks, prop groups, and env assets.
        let mut page_map = Vec::with_capacity(resolved_page_keys.len());
        for (idx, page) in self.surfaces.pages().enumerate() {
            let key = resolved_page_keys[idx];
            page_map.push(renderer.admit_page(key, Some(key), &page)?);
        }
        let mut cube_map = Vec::with_capacity(cube_keys.len());
        for (idx, page) in self.surfaces.cube_pages().enumerate() {
            let key = cube_keys[idx];
            cube_map.push(renderer.admit_cube_page(key, Some(key), &page)?);
        }
        let mut mat_map = Vec::with_capacity(mat_keys.len());
        for (idx, &key) in mat_keys.iter().enumerate() {
            let mat = *self.surfaces.material_at(MaterialId::new(idx as u32));
            let remapped = crate::resident::remap_material_pages(mat, &page_map, &cube_map);
            mat_map.push(renderer.admit_material(key, remapped)?);
        }

        let mut slot_ranges = Vec::with_capacity(staged_chunks.len() + staged_groups.len());
        let mut terrain_mats = BTreeSet::<Link<asset::Material>>::new();
        let mut water_mats = BTreeSet::<Link<asset::Material>>::new();
        let mut prop_mats = BTreeSet::<Link<asset::Material>>::new();
        let mut all_mats = BTreeSet::<Link<asset::Material>>::new();

        for item in staged_chunks {
            let mat_id = mat_map[item.local_mat.get() as usize];
            let bucket_cost = 1 + usize::from(item.casts_shadow);
            let (family, static_verts, terrain_verts, vert_count): (
                VertexFamily,
                &[StaticVertex],
                &[TerrainVertex],
                usize,
            ) = match &item.chunk.vertices {
                WorldChunkVertices::Static(v) => (VertexFamily::Static, v, &[], v.len()),
                WorldChunkVertices::Terrain(v) => (VertexFamily::Terrain, &[], v, v.len()),
            };
            let origin = [
                item.chunk.origin_q16[0].saturating_add(sim_offset_q16[0]),
                item.chunk.origin_q16[1].saturating_add(sim_offset_q16[1]),
                item.chunk.origin_q16[2],
            ];
            let slot = static_slot(
                origin,
                [0.0, 0.0, 0.0, 1.0],
                1.0,
                item.chunk.radius,
                [1.0; 4],
                offscreen,
            );
            let part = WorldPartInput {
                family,
                static_verts,
                terrain_verts,
                indices: &item.chunk.indices,
                material: mat_id,
                part_idx: 0,
            };
            let (range, _) = renderer.admit_world_group(item.group_key, &[part], &[slot])?;
            slot_ranges.push(range);

            stats.uploaded_chunks += 1;
            stats.uploaded_buckets += bucket_cost;
            stats.uploaded_vertices += vert_count;
            stats.uploaded_triangles += item.chunk.indices.len() / 3;
            all_mats.insert(item.chunk.material);
            match item.chunk.priority {
                0 => {
                    terrain_mats.insert(item.chunk.material);
                }
                1 => {
                    water_mats.insert(item.chunk.material);
                }
                _ => {
                    prop_mats.insert(item.chunk.material);
                }
            }
        }

        for item in staged_groups {
            let part_inputs: Vec<WorldPartInput<'_>> = item
                .parts
                .iter()
                .enumerate()
                .map(|(pi, &(chunk, local_mat, _))| {
                    let WorldChunkVertices::Static(verts) = &chunk.vertices else {
                        unreachable!();
                    };
                    WorldPartInput {
                        family: VertexFamily::Static,
                        static_verts: verts,
                        terrain_verts: &[],
                        indices: &chunk.indices,
                        material: mat_map[local_mat.get() as usize],
                        part_idx: pi as u32,
                    }
                })
                .collect();
            let slots: Vec<GpuSlot> = item
                .instances
                .iter()
                .map(|inst| {
                    let origin = [
                        inst.origin_q16[0].saturating_add(sim_offset_q16[0]),
                        inst.origin_q16[1].saturating_add(sim_offset_q16[1]),
                        inst.origin_q16[2],
                    ];
                    static_slot(
                        origin,
                        inst.rotation,
                        inst.scale,
                        inst.radius,
                        inst.tint,
                        offscreen,
                    )
                })
                .collect();
            let (range, _) = renderer.admit_world_group(item.group_key, &part_inputs, &slots)?;
            slot_ranges.push(range);

            stats.instanced_models += 1;
            stats.instanced_placements += item.instances.len();
            for &(chunk, _, casts_shadow) in &item.parts {
                let cost = 1 + usize::from(casts_shadow);
                stats.instanced_buckets += cost;
                stats.instanced_vertices += chunk.vertices.len();
                stats.instanced_triangles += chunk.indices.len() / 3;
                all_mats.insert(chunk.material);
                prop_mats.insert(chunk.material);
            }
        }

        if let Some((hf0, hf1, op, hf_flow, fow_clouds, cloud, lut, sky)) = env_stage {
            if let Some(lut_bytes) = lut {
                renderer.set_world_color_lut(lut_bytes)?;
            } else {
                renderer.clear_world_color_lut();
            }
            let admit_opt = |r: &mut crate::Renderer,
                             opt: Option<(ResidencyKey, crate::OwnedPage)>|
             -> Result<Option<crate::PageId>, Error> {
                match opt {
                    Some((key, owned)) => {
                        Ok(Some(r.admit_page(key, Some(key), &owned.as_page())?))
                    }
                    None => Ok(None),
                }
            };
            let hf0_id = admit_opt(renderer, hf0)?;
            let hf1_id = admit_opt(renderer, hf1)?;
            let op_id = admit_opt(renderer, op)?;
            let hf_flow_id = admit_opt(renderer, hf_flow)?;
            let fow_clouds_id = admit_opt(renderer, fow_clouds)?;
            let cloud_id = admit_opt(renderer, cloud)?;
            renderer.set_world_atmosphere_textures(
                hf0_id,
                hf1_id,
                op_id,
                hf_flow_id,
                fow_clouds_id,
            )?;
            renderer.set_world_cloud_texture(cloud_id)?;
            if let Some((key, owned)) = sky {
                renderer.set_world_sky_cubemap(Some(key), &owned.as_page())?;
            } else {
                renderer.clear_world_sky_cubemap();
            }
        }

        renderer.set_world_sim_offset(sim_offset_q16);
        stats.uploaded_materials = all_mats.len();
        stats.terrain_materials = terrain_mats.len();
        stats.water_materials = water_mats.len();
        stats.prop_materials = prop_mats.len();
        Ok(StaticWorldHandle { slot_ranges, stats })
    }

    /// Incrementally admit a cooked `World` into `renderer` within `budget`, preserving
    /// atomic pre-flight GPU budget checks and identical canonical `ResidencyKey`s to
    /// [`Upload::admit_world`]. Returns `Ok(Some(handle))` once the entire world (chunks,
    /// prop groups, and environment assets) is GPU-resident, or `Ok(None)` when more frame
    /// steps remain.
    pub fn admit_world_step(
        &mut self,
        renderer: &mut crate::Renderer,
        world: &asset::World,
        spec: WorldAdmissionSpec<'_>,
        cursor: &mut WorldUploadCursor,
        budget: WorldUploadBudget,
    ) -> Result<Option<StaticWorldHandle>, Error> {
        let WorldAdmissionSpec {
            world_tag,
            world_link,
            sim_offset_q16,
            offscreen,
        } = spec;
        let pack = self.surfaces.pack();
        let assets = self.surfaces.assets();
        let graph = pack.graph();
        let limits = Limits::portable().with_max_bytes(renderer.max_bytes());

        // Atomic metadata-only pre-check before mutating `renderer` on the first step
        // (zero `levels().concat()` allocations).
        if !cursor.budget_checked {
            let mut needed_buckets = 0usize;
            let mut needed_slots = 0u64;
            let mut needed_visible = 0u64;
            let mut needed_payload = 0u64;
            let mut seen_groups = BTreeSet::<ResidencyKey>::new();
            let mut seen_tex = BTreeSet::<Link<asset::Texture>>::new();
            let mut seen_mats = BTreeSet::<Link<asset::Material>>::new();
            let mut account_material = |mat_link: Link<asset::Material>| -> u64 {
                if !seen_mats.insert(mat_link) {
                    return 0;
                }
                let mut added = size_of::<GpuMaterial>() as u64;
                let Some(mk) = pack.key(mat_link) else {
                    return added;
                };
                let AssetState::Ready(mat) = assets.surface(pack, mk) else {
                    return added;
                };
                for param in &mat.parameters {
                    if let asset::material::Value::Texture(tlink) = param.value
                        && seen_tex.insert(tlink)
                        && let Some(tk) = pack.key(tlink)
                        && let AssetState::Ready(tex) = assets.get(tk)
                    {
                        let mut buf = [0u8; 48];
                        buf[..32].copy_from_slice(&graph);
                        buf[32..].copy_from_slice(&tlink.digest());
                        let rkey = ResidencyKey::from_tagged(b"render.pack_tex.", &buf);
                        if !renderer.has_page(rkey) {
                            let bytes: u64 = tex.levels().iter().map(|lvl| lvl.len() as u64).sum();
                            added = added.saturating_add(bytes);
                        }
                    }
                }
                added
            };
            for &chunk_link in &world.chunks {
                let Some(ck) = pack.key(chunk_link) else {
                    continue;
                };
                let AssetState::Ready(chunk) = assets.get(ck) else {
                    continue;
                };
                needed_payload = needed_payload.saturating_add(account_material(chunk.material));
                let group_key = world_chunk_residency_key(
                    world_tag,
                    graph,
                    world_link,
                    chunk_link.digest(),
                    0,
                    offscreen,
                );
                if !renderer.has_world_group(group_key) && seen_groups.insert(group_key) {
                    match &chunk.vertices {
                        WorldChunkVertices::Static(v) => {
                            GeometryArena::<StaticVertex>::validate_fit(
                                v.len(),
                                chunk.indices.len(),
                                &limits,
                            )?;
                        }
                        WorldChunkVertices::Terrain(v) => {
                            GeometryArena::<TerrainVertex>::validate_fit(
                                v.len(),
                                chunk.indices.len(),
                                &limits,
                            )?;
                        }
                    }
                    let casts_shadow = pack
                        .key(chunk.material)
                        .and_then(|mk| match assets.surface(pack, mk) {
                            AssetState::Ready(mat) => {
                                Some(!mat.flag("F_DO_NOT_CAST_SHADOWS").unwrap_or(false))
                            }
                            _ => None,
                        })
                        .unwrap_or(true);
                    let cost = 1 + usize::from(casts_shadow);
                    needed_buckets = needed_buckets.saturating_add(cost);
                    needed_slots = needed_slots.saturating_add(1);
                    needed_visible = needed_visible.saturating_add(cost as u64);
                    needed_payload = needed_payload
                        .saturating_add(chunk.byte_len() as u64)
                        .saturating_add(size_of::<GpuSlot>() as u64);
                }
            }
            for (group_idx, group) in world.prop_groups.iter().enumerate() {
                if group.parts.is_empty() {
                    continue;
                }
                let group_key = world_chunk_residency_key(
                    world_tag,
                    graph,
                    world_link,
                    group.parts[0].digest(),
                    (group_idx + 1) as u32,
                    offscreen,
                );
                if !renderer.has_world_group(group_key) && seen_groups.insert(group_key) {
                    let inst_count = group.instances.len() as u64;
                    let mut group_buckets = 0usize;
                    for &part_link in &group.parts {
                        let Some(pk) = pack.key(part_link) else {
                            continue;
                        };
                        let AssetState::Ready(chunk) = assets.get(pk) else {
                            continue;
                        };
                        needed_payload =
                            needed_payload.saturating_add(account_material(chunk.material));
                        if let WorldChunkVertices::Static(v) = &chunk.vertices {
                            GeometryArena::<StaticVertex>::validate_fit(
                                v.len(),
                                chunk.indices.len(),
                                &limits,
                            )?;
                        }
                        let casts_shadow = pack
                            .key(chunk.material)
                            .and_then(|mk| match assets.surface(pack, mk) {
                                AssetState::Ready(mat) => {
                                    Some(!mat.flag("F_DO_NOT_CAST_SHADOWS").unwrap_or(false))
                                }
                                _ => None,
                            })
                            .unwrap_or(true);
                        group_buckets += 1 + usize::from(casts_shadow);
                        needed_payload = needed_payload.saturating_add(chunk.byte_len() as u64);
                    }
                    needed_buckets = needed_buckets.saturating_add(group_buckets);
                    needed_slots = needed_slots.saturating_add(inst_count);
                    needed_visible = needed_visible
                        .saturating_add((group_buckets as u64).saturating_mul(inst_count));
                    needed_payload = needed_payload
                        .saturating_add(inst_count.saturating_mul(size_of::<GpuSlot>() as u64));
                }
            }
            let avail = renderer.available_budget();
            if needed_payload > avail.remaining_payload_bytes {
                return Err(Error::Limit("GPU payload"));
            }
            if needed_buckets > avail.remaining_buckets {
                return Err(Error::DrawBudget("surface draw buckets"));
            }
            renderer.check_world_table_capacity(needed_slots, needed_buckets, needed_visible)?;
            cursor.budget_checked = true;
        }

        let max_bytes = budget.max_bytes.max(1);
        let max_items = budget.max_items.max(1);
        let mut step_bytes = 0u64;
        let mut step_items = 0usize;

        struct SliceChunk<'b> {
            chunk: &'b asset::WorldChunk,
            local_mat: MaterialId,
            casts_shadow: bool,
            group_key: ResidencyKey,
        }
        struct SliceGroup<'b> {
            parts: Vec<(&'b asset::WorldChunk, MaterialId, bool)>,
            instances: &'b [asset::StaticPropInstance],
            group_key: ResidencyKey,
        }
        let mut slice_chunks = Vec::new();
        let mut slice_groups = Vec::new();

        while cursor.next_chunk < world.chunks.len()
            && step_items < max_items
            && (step_items == 0 || step_bytes < max_bytes)
        {
            let chunk_link = world.chunks[cursor.next_chunk];
            cursor.next_chunk += 1;
            let Some(chunk_key) = pack.key(chunk_link) else {
                cursor.stats.dropped_bind_error += 1;
                continue;
            };
            let AssetState::Ready(chunk) = assets.get(chunk_key) else {
                cursor.stats.dropped_bind_error += 1;
                continue;
            };
            let before = self.surfaces.checkpoint();
            let before_pages = self.surfaces.pages().count();
            let Ok(local_mat) = self.surfaces.tinted(chunk.material, chunk.tint) else {
                self.surfaces.restore(before);
                cursor.stats.dropped_bind_error += 1;
                continue;
            };
            let casts_shadow = self.surfaces.material_at(local_mat).casts_shadow;
            let group_key = world_chunk_residency_key(
                world_tag,
                graph,
                world_link,
                chunk_link.digest(),
                0,
                offscreen,
            );
            let added_tex_bytes: u64 = self
                .surfaces
                .pages()
                .skip(before_pages)
                .map(|p| p.data.len() as u64)
                .sum();
            step_bytes = step_bytes
                .saturating_add(chunk.byte_len() as u64)
                .saturating_add(added_tex_bytes);
            step_items += 1;
            slice_chunks.push(SliceChunk {
                chunk,
                local_mat,
                casts_shadow,
                group_key,
            });
        }

        while cursor.next_chunk >= world.chunks.len()
            && cursor.next_group < world.prop_groups.len()
            && step_items < max_items
            && (step_items == 0 || step_bytes < max_bytes)
        {
            let group_idx = cursor.next_group;
            let group = &world.prop_groups[group_idx];
            cursor.next_group += 1;
            let before_group = self.surfaces.checkpoint();
            let before_pages = self.surfaces.pages().count();
            let mut parts = Vec::with_capacity(group.parts.len());
            let mut ok = true;
            for &part_link in &group.parts {
                let Some(pk) = pack.key(part_link) else {
                    ok = false;
                    break;
                };
                let AssetState::Ready(chunk) = assets.get(pk) else {
                    ok = false;
                    break;
                };
                if !matches!(chunk.vertices, WorldChunkVertices::Static(_)) {
                    ok = false;
                    break;
                }
                let Ok(local_mat) = self.surfaces.tinted(chunk.material, chunk.tint) else {
                    ok = false;
                    break;
                };
                let casts_shadow = self.surfaces.material_at(local_mat).casts_shadow;
                parts.push((chunk, local_mat, casts_shadow));
            }
            if !ok || parts.is_empty() {
                self.surfaces.restore(before_group);
                cursor.stats.dropped_bind_error += 1;
                continue;
            }
            let group_key = world_chunk_residency_key(
                world_tag,
                graph,
                world_link,
                group.parts[0].digest(),
                (group_idx + 1) as u32,
                offscreen,
            );
            let geom_bytes: u64 = parts.iter().map(|(c, _, _)| c.byte_len() as u64).sum();
            let added_tex_bytes: u64 = self
                .surfaces
                .pages()
                .skip(before_pages)
                .map(|p| p.data.len() as u64)
                .sum();
            step_bytes = step_bytes
                .saturating_add(geom_bytes)
                .saturating_add(added_tex_bytes);
            step_items += 1;
            slice_groups.push(SliceGroup {
                parts,
                instances: &group.instances,
                group_key,
            });
        }

        // Commit pages, cube pages, materials, and chunk/group geometry for this slice.
        let page_keys = self.surfaces.page_keys();
        let mut page_map = Vec::with_capacity(page_keys.len());
        for (idx, page) in self.surfaces.pages().enumerate() {
            let key = page_keys[idx]
                .unwrap_or_else(|| ResidencyKey::from_tagged(b"render.page.", page.data));
            page_map.push(renderer.admit_page(key, Some(key), &page)?);
        }
        let cube_keys = self.surfaces.cube_keys();
        let mut cube_map = Vec::with_capacity(cube_keys.len());
        for (idx, page) in self.surfaces.cube_pages().enumerate() {
            let key = cube_keys[idx];
            cube_map.push(renderer.admit_cube_page(key, Some(key), &page)?);
        }
        let mat_keys = self.surfaces.material_keys();
        let mut mat_map = Vec::with_capacity(mat_keys.len());
        for (idx, &key) in mat_keys.iter().enumerate() {
            let mat = *self.surfaces.material_at(MaterialId::new(idx as u32));
            let remapped = crate::resident::remap_material_pages(mat, &page_map, &cube_map);
            mat_map.push(renderer.admit_material(key, remapped)?);
        }

        for item in slice_chunks {
            let mat_id = mat_map[item.local_mat.get() as usize];
            let bucket_cost = 1 + usize::from(item.casts_shadow);
            let (family, static_verts, terrain_verts, vert_count): (
                VertexFamily,
                &[StaticVertex],
                &[TerrainVertex],
                usize,
            ) = match &item.chunk.vertices {
                WorldChunkVertices::Static(v) => (VertexFamily::Static, v, &[], v.len()),
                WorldChunkVertices::Terrain(v) => (VertexFamily::Terrain, &[], v, v.len()),
            };
            let origin = [
                item.chunk.origin_q16[0].saturating_add(sim_offset_q16[0]),
                item.chunk.origin_q16[1].saturating_add(sim_offset_q16[1]),
                item.chunk.origin_q16[2],
            ];
            let slot = static_slot(
                origin,
                [0.0, 0.0, 0.0, 1.0],
                1.0,
                item.chunk.radius,
                [1.0; 4],
                offscreen,
            );
            let part = WorldPartInput {
                family,
                static_verts,
                terrain_verts,
                indices: &item.chunk.indices,
                material: mat_id,
                part_idx: 0,
            };
            let (range, _) = renderer.admit_world_group(item.group_key, &[part], &[slot])?;
            cursor.slot_ranges.push(range);
            cursor.stats.uploaded_chunks += 1;
            cursor.stats.uploaded_buckets += bucket_cost;
            cursor.stats.uploaded_vertices += vert_count;
            cursor.stats.uploaded_triangles += item.chunk.indices.len() / 3;
            cursor.all_mats.insert(item.chunk.material);
            match item.chunk.priority {
                0 => {
                    cursor.terrain_mats.insert(item.chunk.material);
                }
                1 => {
                    cursor.water_mats.insert(item.chunk.material);
                }
                _ => {
                    cursor.prop_mats.insert(item.chunk.material);
                }
            }
        }

        for item in slice_groups {
            let part_inputs: Vec<WorldPartInput<'_>> = item
                .parts
                .iter()
                .enumerate()
                .map(|(pi, &(chunk, local_mat, _))| {
                    let WorldChunkVertices::Static(verts) = &chunk.vertices else {
                        unreachable!();
                    };
                    WorldPartInput {
                        family: VertexFamily::Static,
                        static_verts: verts,
                        terrain_verts: &[],
                        indices: &chunk.indices,
                        material: mat_map[local_mat.get() as usize],
                        part_idx: pi as u32,
                    }
                })
                .collect();
            let slots: Vec<GpuSlot> = item
                .instances
                .iter()
                .map(|inst| {
                    let origin = [
                        inst.origin_q16[0].saturating_add(sim_offset_q16[0]),
                        inst.origin_q16[1].saturating_add(sim_offset_q16[1]),
                        inst.origin_q16[2],
                    ];
                    static_slot(
                        origin,
                        inst.rotation,
                        inst.scale,
                        inst.radius,
                        inst.tint,
                        offscreen,
                    )
                })
                .collect();
            let (range, _) = renderer.admit_world_group(item.group_key, &part_inputs, &slots)?;
            cursor.slot_ranges.push(range);
            cursor.stats.instanced_models += 1;
            cursor.stats.instanced_placements += item.instances.len();
            for &(chunk, _, casts_shadow) in &item.parts {
                let cost = 1 + usize::from(casts_shadow);
                cursor.stats.instanced_buckets += cost;
                cursor.stats.instanced_vertices += chunk.vertices.len();
                cursor.stats.instanced_triangles += chunk.indices.len() / 3;
                cursor.all_mats.insert(chunk.material);
                cursor.prop_mats.insert(chunk.material);
            }
        }

        if cursor.next_chunk < world.chunks.len() || cursor.next_group < world.prop_groups.len() {
            return Ok(None);
        }

        // Final step: environment textures, LUT, sky cubemap, and sim offset.
        if !offscreen {
            let mut admit_env_tex = |r: &mut crate::Renderer,
                                     link: Option<Link<asset::Texture>>|
             -> Result<Option<crate::PageId>, Error> {
                let Some(link) = link else {
                    return Ok(None);
                };
                let Ok(owned) = texture_page(pack, assets, link) else {
                    cursor.stats.dropped_env_assets += 1;
                    return Ok(None);
                };
                let mut buf = [0u8; 48];
                buf[..32].copy_from_slice(&graph);
                buf[32..].copy_from_slice(&link.digest());
                let key = ResidencyKey::from_tagged(b"render.env_tex.", &buf);
                Ok(Some(r.admit_page(key, Some(key), &owned.as_page())?))
            };
            if let Some(lighting) = &world.lighting {
                if let Some(lut_bytes) = &lighting.color_lut {
                    renderer.set_world_color_lut(lut_bytes)?;
                } else {
                    renderer.clear_world_color_lut();
                }
                let hf0_id = admit_env_tex(renderer, lighting.height_fog_texture0)?;
                let hf1_id = admit_env_tex(renderer, lighting.height_fog_texture1)?;
                let op_id = admit_env_tex(renderer, lighting.height_fog_opacity_map)?;
                let hf_flow_id = admit_env_tex(renderer, lighting.height_fog_flow_map)?;
                let fow_clouds_id = admit_env_tex(renderer, lighting.fow_clouds_texture)?;
                let cloud_id = admit_env_tex(renderer, lighting.cloud_texture)?;
                renderer.set_world_atmosphere_textures(
                    hf0_id,
                    hf1_id,
                    op_id,
                    hf_flow_id,
                    fow_clouds_id,
                )?;
                renderer.set_world_cloud_texture(cloud_id)?;
            } else {
                renderer.clear_world_color_lut();
                renderer.set_world_atmosphere_textures(None, None, None, None, None)?;
                renderer.set_world_cloud_texture(None)?;
            }
            if let Some(sky_link) = world.sky {
                if let Ok(owned) = cube_texture_page(pack, assets, sky_link) {
                    let mut buf = [0u8; 48];
                    buf[..32].copy_from_slice(&graph);
                    buf[32..].copy_from_slice(&sky_link.digest());
                    let key = ResidencyKey::from_tagged(b"render.sky_cube.", &buf);
                    renderer.set_world_sky_cubemap(Some(key), &owned.as_page())?;
                } else {
                    cursor.stats.dropped_env_assets += 1;
                    renderer.clear_world_sky_cubemap();
                }
            } else {
                renderer.clear_world_sky_cubemap();
            }
        }

        renderer.set_world_sim_offset(sim_offset_q16);
        cursor.stats.uploaded_materials = cursor.all_mats.len();
        cursor.stats.terrain_materials = cursor.terrain_mats.len();
        cursor.stats.water_materials = cursor.water_mats.len();
        cursor.stats.prop_materials = cursor.prop_mats.len();
        Ok(Some(StaticWorldHandle {
            slot_ranges: std::mem::take(&mut cursor.slot_ranges),
            stats: cursor.stats,
        }))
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

    /// The supplied LOD has already been selected by the caller.
    pub fn scene<T>(
        &self,
        cut: FrameHeader,
        fog_size: [u32; 2],
        build: impl FnOnce(&Scene<'_>) -> T,
    ) -> T {
        let pages = self.surfaces.pages().collect::<Vec<_>>();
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
            overlay: None,
        })
    }

    /// Incrementally admit all staged pages, materials, and model pools into `renderer`
    /// and `projection`, returning a mapping from each local `ModelId` (`0..pools.len()`)
    /// to its persistent resident `ModelId`.
    ///
    /// `model_keys` must supply one content-addressed `ResidencyKey` per staged pool
    /// (in `ModelId` order). Pages and materials are deduplicated by content key.
    pub fn admit_into(
        &self,
        renderer: &mut crate::Renderer,
        projection: &mut crate::Projection,
        limits: &wgpu::Limits,
        model_keys: &[ResidencyKey],
    ) -> Result<Vec<ModelId>, Error> {
        if model_keys.len() != self.pools.len() {
            return Err(Error::Invalid("model residency key count"));
        }
        // Atomic pre-check: ensure all new pages, materials, and models fit within remaining
        // GPU payload and bucket budgets before mutating `Resident`.
        let avail = renderer.available_budget();
        let page_keys = self.surfaces.page_keys();
        let mat_keys = self.surfaces.material_keys();
        let mut needed_payload = 0_u64;
        let mut needed_buckets = 0_usize;
        for (idx, page) in self.surfaces.pages().enumerate() {
            let key = page_keys[idx]
                .unwrap_or_else(|| ResidencyKey::from_tagged(b"render.page.", page.data));
            if !renderer.has_page(key) {
                needed_payload = needed_payload.saturating_add(page.data.len() as u64);
            }
        }
        for &key in &mat_keys {
            if !renderer.has_material(key) {
                needed_payload = needed_payload.saturating_add(size_of::<GpuMaterial>() as u64);
            }
        }
        for (idx, pool) in self.pools.iter().enumerate() {
            if !renderer.has_model(model_keys[idx]) {
                let mut v_bytes = 0_u64;
                let mut i_bytes = 0_u64;
                for part in &pool.parts {
                    v_bytes = v_bytes.saturating_add(
                        (part.vertices.len() as u64).saturating_mul(size_of::<GpuVertex>() as u64),
                    );
                    i_bytes = i_bytes.saturating_add((part.indices.len() as u64).saturating_mul(4));
                    let mat = self.surfaces.material_at(part.material);
                    needed_buckets =
                        needed_buckets.saturating_add(1 + usize::from(mat.casts_shadow));
                }
                let table_bytes = u64::from(pool.capacity)
                    .saturating_mul(size_of::<GpuSlot>() as u64)
                    .saturating_add(
                        u64::from(pool.capacity)
                            .saturating_mul(u64::from(pool.bones))
                            .saturating_mul(size_of::<GpuBone>() as u64),
                    );
                needed_payload = needed_payload
                    .saturating_add(v_bytes)
                    .saturating_add(i_bytes)
                    .saturating_add(table_bytes);
            }
        }
        if needed_payload > avail.remaining_payload_bytes {
            return Err(Error::Limit("GPU payload"));
        }
        if needed_buckets > avail.remaining_buckets {
            return Err(Error::DrawBudget("surface draw buckets"));
        }

        let mut page_map = Vec::with_capacity(page_keys.len());
        for (idx, page) in self.surfaces.pages().enumerate() {
            let key = page_keys[idx]
                .unwrap_or_else(|| ResidencyKey::from_tagged(b"render.page.", page.data));
            let id = renderer.admit_page(key, Some(key), &page)?;
            page_map.push(id);
        }
        let cube_keys = self.surfaces.cube_keys();
        let mut cube_map = Vec::with_capacity(cube_keys.len());
        for (idx, page) in self.surfaces.cube_pages().enumerate() {
            let key = cube_keys[idx];
            let id = renderer.admit_cube_page(key, Some(key), &page)?;
            cube_map.push(id);
        }
        let mut mat_map = Vec::with_capacity(mat_keys.len());
        for (idx, material) in self.surfaces.materials().enumerate() {
            let remapped = crate::resident::remap_material_pages(material, &page_map, &cube_map);
            let id = renderer.admit_material(mat_keys[idx], remapped)?;
            mat_map.push(id);
        }
        let mut model_map = Vec::with_capacity(self.pools.len());
        for (idx, pool) in self.pools.iter().enumerate() {
            let parts: Vec<Part<'_>> = pool
                .parts
                .iter()
                .map(|part| Part {
                    vertices: part.vertices.as_ref(),
                    indices: part.indices.as_ref(),
                    material: mat_map[part.material.get() as usize],
                    near: 0,
                    far: None,
                })
                .collect();
            let model = Model {
                capacity: pool.capacity,
                bones: pool.bones,
                parts: &parts,
            };
            let (id, added) = renderer.admit_model(model_keys[idx], &model)?;
            if added {
                let proj_id = projection.append_pool(pool.capacity, limits)?;
                if proj_id != id {
                    return Err(Error::Invalid("projection model pool mismatch"));
                }
            }
            model_map.push(id);
        }
        Ok(model_map)
    }
}

fn static_slot(
    origin: [i32; 3],
    rotation: [f32; 4],
    scale: f32,
    radius: u16,
    tint: [f32; 4],
    offscreen: bool,
) -> GpuSlot {
    GpuSlot {
        start_pos: [origin[0], origin[1], origin[2], i32::from(radius)],
        end_pos: [origin[0], origin[1], origin[2], 0],
        rotation_from: rotation,
        rotation_to: rotation,
        scale: [scale, scale],
        palette: 0,
        live: if offscreen { 2 } else { 1 },
        outline: [0.0; 4],
        status: [0.0; 4],
        response: [0.0; 4],
        tint,
    }
}

fn world_chunk_residency_key(
    tag: &[u8],
    graph: [u8; 32],
    world_link: Option<Link<asset::World>>,
    chunk_digest: [u8; 16],
    ordinal: u32,
    offscreen: bool,
) -> ResidencyKey {
    let mut payload = Vec::with_capacity(32 + 16 + 16 + 5);
    payload.extend_from_slice(&graph);
    if let Some(link) = world_link {
        payload.extend_from_slice(&link.digest());
    }
    payload.extend_from_slice(&chunk_digest);
    payload.extend_from_slice(&ordinal.to_le_bytes());
    payload.push(u8::from(offscreen));
    ResidencyKey::from_tagged(tag, &payload)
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
