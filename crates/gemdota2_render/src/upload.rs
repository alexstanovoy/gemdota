//! Cold conversion of validated pack records. A missing shader input excludes
//! the model. No registry paths, archive reads or texture decoding at draw time.
use crate::{
    Epoch, Error, Image, MaterialId, Model, ModelId, Part, ResidencyKey, Scene, StaticWorldHandle,
    Vertex, VertexFamily,
    geometry::{GpuStaticVertex, GpuTerrainVertex},
    gpu::{GpuBone, GpuMaterial, GpuSlot, GpuVertex},
    material::{Surfaces, cube_texture_page, texture_page},
    resident::WorldPartInput,
};
use gemdota2_assets::{
    self as asset, AssetState, Assets, Link, Pack, WorldChunkVertices, model::Lod,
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

    /// Renderer 3D surface draw-bucket ceiling.
    #[must_use]
    pub const fn max_draws() -> usize {
        crate::geometry::MAX_DRAWS
    }

    /// Admit a cooked `World` (`WorldChunk`s + instanced `StaticPropGroup`s) directly into
    /// `renderer`'s `<= 64 MiB` compact `Static` (32 B) / `Terrain` (40 B) arenas and static
    /// GPU slot table with zero per-frame re-staging.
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
            total_chunks: world.chunks.len(),
            ..WorldUploadStats::default()
        };
        let mut slot_ranges = Vec::new();
        let mut terrain_mats = BTreeSet::<Link<asset::Material>>::new();
        let mut water_mats = BTreeSet::<Link<asset::Material>>::new();
        let mut prop_mats = BTreeSet::<Link<asset::Material>>::new();
        let mut all_mats = BTreeSet::<Link<asset::Material>>::new();
        let mut page_map: Vec<crate::PageId> = Vec::new();
        let mut cube_map: Vec<crate::CubePageId> = Vec::new();

        // 1. Admit non-instanced static / terrain / water WorldChunks directly.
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
            let mat_id =
                self.admit_bound_material(renderer, local_mat, &mut page_map, &mut cube_map)?;
            let casts_shadow = self.surfaces.material_at(local_mat).casts_shadow;
            let bucket_cost = 1 + usize::from(casts_shadow);

            let (family, static_verts, terrain_verts, vert_count) = match &chunk.vertices {
                WorldChunkVertices::Static(verts) => {
                    let converted: Vec<GpuStaticVertex> =
                        verts.iter().copied().map(GpuStaticVertex::from).collect();
                    let n = converted.len();
                    (VertexFamily::Static, converted, Vec::new(), n)
                }
                WorldChunkVertices::Terrain(verts) => {
                    let converted: Vec<GpuTerrainVertex> =
                        verts.iter().copied().map(GpuTerrainVertex::from).collect();
                    let n = converted.len();
                    (VertexFamily::Terrain, Vec::new(), converted, n)
                }
            };
            let origin = [
                chunk.origin_q16[0].saturating_add(sim_offset_q16[0]),
                chunk.origin_q16[1].saturating_add(sim_offset_q16[1]),
                chunk.origin_q16[2],
            ];
            let slot = static_slot(
                origin,
                [0.0, 0.0, 0.0, 1.0],
                1.0,
                chunk.radius,
                [1.0; 4],
                offscreen,
            );
            let group_key = world_chunk_residency_key(
                world_tag,
                graph,
                world_link,
                chunk_link.digest(),
                0,
                offscreen,
            );
            let part = WorldPartInput {
                family,
                static_verts: &static_verts,
                terrain_verts: &terrain_verts,
                indices: &chunk.indices,
                material: mat_id,
                part_idx: 0,
            };
            let (range, _) = renderer.admit_world_group(group_key, &[part], &[slot])?;
            slot_ranges.push(range);

            stats.uploaded_chunks += 1;
            stats.uploaded_buckets += bucket_cost;
            stats.uploaded_vertices += vert_count;
            stats.uploaded_triangles += chunk.indices.len() / 3;
            all_mats.insert(chunk.material);
            match chunk.priority {
                0 => {
                    terrain_mats.insert(chunk.material);
                }
                1 => {
                    water_mats.insert(chunk.material);
                }
                _ => {
                    prop_mats.insert(chunk.material);
                }
            }
        }

        // 2. Admit hardware-instanced StaticPropGroups referencing compact 32 B local chunks.
        for (group_idx, group) in world.prop_groups.iter().enumerate() {
            let mut bound_parts: Vec<(MaterialId, bool, Vec<GpuStaticVertex>, &[u32])> =
                Vec::with_capacity(group.parts.len());
            let mut group_mats: Vec<Link<asset::Material>> = Vec::with_capacity(group.parts.len());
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
                let WorldChunkVertices::Static(verts) = &chunk.vertices else {
                    ok = false;
                    break;
                };
                let before = self.surfaces.checkpoint();
                let Ok(local_mat) = self.surfaces.tinted(chunk.material, chunk.tint) else {
                    self.surfaces.restore(before);
                    ok = false;
                    break;
                };
                let mat_id =
                    self.admit_bound_material(renderer, local_mat, &mut page_map, &mut cube_map)?;
                let casts_shadow = self.surfaces.material_at(local_mat).casts_shadow;
                let converted: Vec<GpuStaticVertex> =
                    verts.iter().copied().map(GpuStaticVertex::from).collect();
                bound_parts.push((mat_id, casts_shadow, converted, chunk.indices.as_slice()));
                group_mats.push(chunk.material);
            }
            if !ok || bound_parts.is_empty() {
                stats.dropped_bind_error += 1;
                continue;
            }
            let part_inputs: Vec<WorldPartInput<'_>> = bound_parts
                .iter()
                .enumerate()
                .map(|(pi, (mat_id, _, verts, indices))| WorldPartInput {
                    family: VertexFamily::Static,
                    static_verts: verts.as_slice(),
                    terrain_verts: &[],
                    indices,
                    material: *mat_id,
                    part_idx: pi as u32,
                })
                .collect();
            let slots: Vec<GpuSlot> = group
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
            let group_key = world_chunk_residency_key(
                world_tag,
                graph,
                world_link,
                group.parts[0].digest(),
                (group_idx + 1) as u32,
                offscreen,
            );
            let (range, _) = renderer.admit_world_group(group_key, &part_inputs, &slots)?;
            slot_ranges.push(range);

            stats.instanced_models += 1;
            stats.instanced_placements += group.instances.len();
            for (i, (_, casts_shadow, verts, indices)) in bound_parts.iter().enumerate() {
                let cost = 1 + usize::from(*casts_shadow);
                stats.instanced_buckets += cost;
                stats.instanced_vertices += verts.len();
                stats.instanced_triangles += indices.len() / 3;
                all_mats.insert(group_mats[i]);
                prop_mats.insert(group_mats[i]);
            }
        }

        if !offscreen && let Some(lighting) = &world.lighting {
            if let Some(lut) = &lighting.color_lut {
                renderer.set_world_color_lut(lut)?;
            }
            let mut admit_env_tex =
                |link: Option<Link<asset::Texture>>| -> Result<Option<crate::PageId>, Error> {
                    let Some(link) = link else {
                        return Ok(None);
                    };
                    let Ok(owned) = texture_page(pack, assets, link) else {
                        return Ok(None);
                    };
                    let mut buf = [0u8; 48];
                    buf[..32].copy_from_slice(&graph);
                    buf[32..].copy_from_slice(&link.digest());
                    let key = ResidencyKey::from_tagged(b"render.env_tex.", &buf);
                    let id = renderer.admit_page(key, Some(key), &owned.as_page())?;
                    Ok(Some(id))
                };
            let fow0 = admit_env_tex(lighting.height_fog_texture0)?;
            let fow1 = admit_env_tex(lighting.height_fog_texture1)?;
            let op = admit_env_tex(lighting.height_fog_opacity_map)?;
            let cloud = admit_env_tex(lighting.cloud_texture)?;
            renderer.set_world_atmosphere_textures(fow0, fow1, op)?;
            renderer.set_world_cloud_texture(cloud)?;
        }
        if !offscreen
            && let Some(sky_link) = world.sky
            && let Some(sky_key) = pack.key(sky_link)
            && let AssetState::Ready(sky_mat) = assets.get(sky_key)
            && let Some(tex_link) = sky_mat.texture("g_tSkyTexture")
            && let Ok(owned) = cube_texture_page(pack, assets, tex_link)
        {
            let mut buf = [0u8; 48];
            buf[..32].copy_from_slice(&graph);
            buf[32..].copy_from_slice(&tex_link.digest());
            let key = ResidencyKey::from_tagged(b"render.sky_cube.", &buf);
            renderer.set_world_sky_cubemap(Some(key), &owned.as_page())?;
        }

        stats.uploaded_materials = all_mats.len();
        stats.terrain_materials = terrain_mats.len();
        stats.water_materials = water_mats.len();
        stats.prop_materials = prop_mats.len();
        Ok(StaticWorldHandle { slot_ranges, stats })
    }

    fn admit_bound_material(
        &self,
        renderer: &mut crate::Renderer,
        local_mat: MaterialId,
        page_map: &mut Vec<crate::PageId>,
        cube_map: &mut Vec<crate::CubePageId>,
    ) -> Result<MaterialId, Error> {
        let page_keys = self.surfaces.page_keys();
        if page_map.len() < page_keys.len() {
            let start = page_map.len();
            for (idx, page) in self.surfaces.pages().enumerate().skip(start) {
                let key = page_keys[idx]
                    .unwrap_or_else(|| ResidencyKey::from_tagged(b"render.page.", page.data));
                let id = renderer.admit_page(key, Some(key), &page)?;
                page_map.push(id);
            }
        }
        let cube_keys = self.surfaces.cube_keys();
        if cube_map.len() < cube_keys.len() {
            let start = cube_map.len();
            for (idx, page) in self.surfaces.cube_pages().enumerate().skip(start) {
                let key = cube_keys[idx];
                let id = renderer.admit_cube_page(key, Some(key), &page)?;
                cube_map.push(id);
            }
        }
        let mat_keys = self.surfaces.material_keys();
        let idx = local_mat.get() as usize;
        let mat = *self.surfaces.material_at(local_mat);
        let remapped = crate::resident::remap_material_pages(mat, page_map, cube_map);
        renderer.admit_material(mat_keys[idx], remapped)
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

    pub fn page_count(&self) -> u32 {
        self.surfaces.pages().count() as u32
    }

    /// Number of staged model pools currently held in this `Upload`.
    #[must_use]
    pub fn pool_count(&self) -> usize {
        self.pools.len()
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
