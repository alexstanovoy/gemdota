//! Cold conversion of validated pack records. A missing shader input excludes
//! the model. No registry paths, archive reads or texture decoding at draw time.
use crate::forest::{ForestSlots, PLANTED_TREES, planted_slot};
use crate::{
    Epoch, Error, Image, MaterialId, Model, ModelId, Part, ResidencyKey, Scene, StaticWorldHandle,
    Vertex, VertexFamily,
    device::Limits,
    geometry::face_rows,
    gpu::{GpuBone, GpuMaterial, GpuSlot, GpuVertex},
    material::{
        ResidentLookup, Surfaces, cube_texture_page, pack_cube_residency_key,
        pack_texture_residency_key, texture_page,
    },
    resident::{GeometryArena, Identity, WorldPartInput},
};
use gemdota2_assets::{
    self as asset, AssetState, Assets, Link, Material, Pack, StaticVertex, TerrainVertex,
    WorldChunkVertices, model::Lod,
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
    faces: u32,
    parts: Vec<Indexed<'a>>,
}

/// The materials a model is drawn with.
#[derive(Clone, Copy, Debug, Default)]
pub struct Dress {
    /// Which set of its own.
    pub skin: usize,
    /// One that covers all of it instead.
    pub material: Option<Link<Material>>,
    /// One can see through all of it, as far as its instances are not opaque.
    pub is_faint: bool,
}

impl Dress {
    const fn of(skin: usize) -> Self {
        Self {
            skin,
            material: None,
            is_faint: false,
        }
    }
}

/// Upload accounting for [`Upload::admit_world`] / [`Upload::admit_world_step`].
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
    /// Unbounded one-shot admission (used by `admit_world` and offscreen scene panels).
    pub const UNBOUNDED: Self = Self {
        max_bytes: u64::MAX,
        max_items: usize::MAX,
    };

    /// Bounded per-frame budget (`<= 64 MiB` newly uploaded bytes, capped at `1024` items)
    /// draining blocking transition uploads rapidly without stalling browser GPU IPC ring buffers.
    pub const TRANSITION_STEP: Self = Self {
        max_bytes: 64 << 20,
        max_items: 1024,
    };
}

/// Persistent cursor tracking multi-frame chunked GPU admission of one cooked `World`.
#[derive(Clone, Debug)]
struct WorldBudgetUpperBound {
    payload_bytes: u64,
    buckets: usize,
    visible: u64,
    group_slots: Vec<u32>,
}

pub struct WorldUploadCursor {
    target_link: Option<Link<asset::World>>,
    next_chunk: usize,
    next_group: usize,
    budget_verified_resident_bytes: Option<u64>,
    budget_upper_bound: Option<WorldBudgetUpperBound>,
    slot_ranges: Vec<std::ops::Range<u32>>,
    forest: ForestSlots,
    admitted_groups: Vec<ResidencyKey>,
    last_step_bytes: u64,
    stats: WorldUploadStats,
    terrain_mats: BTreeSet<Link<asset::Material>>,
    water_mats: BTreeSet<Link<asset::Material>>,
    prop_mats: BTreeSet<Link<asset::Material>>,
    all_mats: BTreeSet<Link<asset::Material>>,
}

impl WorldUploadCursor {
    #[must_use]
    pub fn new(world: &asset::World, target_link: Option<Link<asset::World>>) -> Self {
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
        let cap = world.chunks.len() + world.prop_groups.len();
        Self {
            target_link,
            next_chunk: 0,
            next_group: 0,
            budget_verified_resident_bytes: None,
            budget_upper_bound: None,
            slot_ranges: Vec::with_capacity(cap),
            forest: ForestSlots::new(world.trees.len()),
            admitted_groups: Vec::with_capacity(cap),
            last_step_bytes: 0,
            stats,
            terrain_mats: BTreeSet::new(),
            water_mats: BTreeSet::new(),
            prop_mats: BTreeSet::new(),
            all_mats: BTreeSet::new(),
        }
    }

    #[must_use]
    pub const fn target_link(&self) -> Option<Link<asset::World>> {
        self.target_link
    }

    #[must_use]
    pub fn admitted_groups(&self) -> &[ResidencyKey] {
        &self.admitted_groups
    }

    #[must_use]
    pub const fn last_step_bytes(&self) -> u64 {
        self.last_step_bytes
    }
}

struct SliceChunk<'b> {
    chunk: &'b asset::WorldChunk,
    local_mat: MaterialId,
    casts_shadow: bool,
    group_identity: Identity,
}

/// What an instanced group of a world is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Role {
    Prop,
    /// Trees of the group with this place among those of the world.
    Standing(usize),
    /// The same trees felled.
    Stump(usize),
    Planted,
}

#[derive(Clone, Copy)]
struct InstancedGroup<'b> {
    role: Role,
    parts: &'b [Link<asset::WorldChunk>],
    /// None of trees put up during a match, which are nowhere yet.
    instances: &'b [asset::StaticPropInstance],
}

impl InstancedGroup<'_> {
    fn slots(&self) -> usize {
        match self.role {
            Role::Planted => PLANTED_TREES,
            _ => self.instances.len(),
        }
    }
}

/// Every instanced group of a world, in the order it is admitted. The trees put up during a match
/// have room in that of a match alone.
fn instanced_groups(world: &asset::World, offscreen: bool) -> Vec<InstancedGroup<'_>> {
    let props = world.prop_groups.iter().map(|group| InstancedGroup {
        role: Role::Prop,
        parts: &group.parts,
        instances: &group.instances,
    });
    let trees = world.trees.iter().enumerate().flat_map(|(index, tree)| {
        let standing = (Role::Standing(index), &tree.standing.parts);
        [standing, (Role::Stump(index), &tree.stump)].map(|(role, parts)| InstancedGroup {
            role,
            parts,
            instances: &tree.standing.instances,
        })
    });
    let planted = InstancedGroup {
        role: Role::Planted,
        parts: &world.planted_tree,
        instances: &[],
    };
    let is_drawn = |group: &InstancedGroup<'_>| match group.role {
        Role::Prop | Role::Standing(_) => true,
        Role::Stump(_) | Role::Planted => !offscreen && !group.parts.is_empty(),
    };
    props
        .chain(trees)
        .chain([planted])
        .filter(is_drawn)
        .collect()
}

struct SliceGroup<'b> {
    parts: Vec<(&'b asset::WorldChunk, MaterialId, bool)>,
    group: InstancedGroup<'b>,
    group_identity: Identity,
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

    /// Atomically admit a cooked `World` in a single unbounded pass via [`Self::admit_world_step`].
    pub fn admit_world(
        &mut self,
        renderer: &mut crate::Renderer,
        world: &asset::World,
        world_tag: &[u8],
        world_link: Option<Link<asset::World>>,
        sim_offset_q16: [i32; 2],
        offscreen: bool,
    ) -> Result<StaticWorldHandle, Error> {
        let mut cursor = WorldUploadCursor::new(world, world_link);
        self.admit_world_step(
            renderer,
            world,
            WorldAdmissionSpec {
                world_tag,
                world_link,
                sim_offset_q16,
                offscreen,
            },
            &mut cursor,
            WorldUploadBudget::UNBOUNDED,
        )?
        .ok_or(Error::Invalid("unbounded world admission incomplete"))
    }

    /// Incrementally admit a cooked `World` into `renderer` within `budget`, re-checking
    /// remaining GPU budgets on every step, skipping already-resident texture concatenations,
    /// and producing canonical `ResidencyKey`s identical to one-shot admission.
    pub fn admit_world_step(
        &mut self,
        renderer: &mut crate::Renderer,
        world: &asset::World,
        spec: WorldAdmissionSpec<'_>,
        cursor: &mut WorldUploadCursor,
        budget: WorldUploadBudget,
    ) -> Result<Option<StaticWorldHandle>, Error> {
        let pack = self.surfaces.pack();
        let assets = self.surfaces.assets();
        let limits = Limits::portable().with_max_bytes(renderer.max_bytes());
        if cursor.budget_verified_resident_bytes != Some(renderer.resident_bytes()) {
            let fast_ok = cursor.budget_upper_bound.as_ref().is_some_and(|bound| {
                let avail = renderer.available_budget();
                avail.remaining_payload_bytes >= bound.payload_bytes
                    && avail.remaining_buckets >= bound.buckets
                    && renderer
                        .check_world_table_capacity(
                            &bound.group_slots,
                            bound.buckets,
                            bound.visible,
                        )
                        .is_ok()
            });
            if !fast_ok {
                cursor.budget_upper_bound = Some(precheck_remaining_world_budget(
                    pack, assets, renderer, world, spec, cursor, &limits,
                )?);
            }
        }

        let (slice_chunks, slice_groups, step_bytes) =
            self.stage_world_slice(renderer, world, spec, cursor, budget);
        cursor.last_step_bytes = step_bytes;

        // Atomic step budget check BEFORE admitting any pages/cubes/materials so an oversized
        // world never leaks partial world textures into `renderer` on `Error::Limit("GPU payload")`.
        let mut step_total_bytes = self
            .surfaces
            .pending_page_bytes(renderer)?
            .saturating_add(self.surfaces.pending_cube_bytes(renderer)?);
        for known in self.surfaces.material_identities() {
            if !renderer.has_material(known.key) {
                step_total_bytes = step_total_bytes.saturating_add(size_of::<GpuMaterial>() as u64);
            }
        }
        for item in &slice_chunks {
            step_total_bytes = step_total_bytes
                .saturating_add(item.chunk.byte_len() as u64)
                .saturating_add(size_of::<GpuSlot>() as u64);
        }
        for item in &slice_groups {
            for &(chunk, _, _) in &item.parts {
                step_total_bytes = step_total_bytes.saturating_add(chunk.byte_len() as u64);
            }
            step_total_bytes = step_total_bytes.saturating_add(
                (item.group.slots() as u64).saturating_mul(size_of::<GpuSlot>() as u64),
            );
        }
        if step_total_bytes > renderer.available_budget().remaining_payload_bytes {
            return Err(Error::Limit("GPU payload"));
        }

        let page_map = self.surfaces.admit_pages(renderer)?;
        let cube_map = self.surfaces.admit_cubes(renderer)?;
        let known = self.surfaces.material_identities();
        let mut mat_map = Vec::with_capacity(known.len());
        for (idx, &known) in known.iter().enumerate() {
            let mat = *self.surfaces.material_at(MaterialId::new(idx as u32));
            let remapped = crate::resident::remap_material_pages(mat, &page_map, &cube_map);
            mat_map.push(renderer.admit_material(known, remapped)?);
        }

        commit_world_slice(renderer, spec, cursor, &mat_map, slice_chunks, slice_groups)?;
        cursor.budget_verified_resident_bytes = Some(renderer.resident_bytes());

        let groups = instanced_groups(world, spec.offscreen).len();
        if cursor.next_chunk < world.chunks.len() || cursor.next_group < groups {
            return Ok(None);
        }

        if !spec.offscreen {
            admit_world_environment(pack, assets, renderer, world, cursor)?;
        }
        renderer.set_world_sim_offset(spec.sim_offset_q16);
        cursor.stats.uploaded_materials = cursor.all_mats.len();
        cursor.stats.terrain_materials = cursor.terrain_mats.len();
        cursor.stats.water_materials = cursor.water_mats.len();
        cursor.stats.prop_materials = cursor.prop_mats.len();
        Ok(Some(StaticWorldHandle {
            slot_ranges: std::mem::take(&mut cursor.slot_ranges),
            forest: std::mem::take(&mut cursor.forest),
            group_keys: std::mem::take(&mut cursor.admitted_groups),
            stats: cursor.stats,
        }))
    }

    fn stage_world_slice<'b>(
        &mut self,
        renderer: &crate::Renderer,
        world: &'b asset::World,
        spec: WorldAdmissionSpec<'_>,
        cursor: &mut WorldUploadCursor,
        budget: WorldUploadBudget,
    ) -> (Vec<SliceChunk<'b>>, Vec<SliceGroup<'b>>, u64)
    where
        'a: 'b,
    {
        let pack = self.surfaces.pack();
        let assets = self.surfaces.assets();
        let graph = pack.graph();
        let resident = Some(ResidentLookup {
            pages: renderer.resident_pages(),
            cubes: renderer.resident_cube_pages(),
        });
        let max_bytes = budget.max_bytes.max(1);
        let max_items = budget.max_items.max(1);
        let mut step_bytes = 0u64;
        let mut step_items = 0usize;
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
            let before_pages = self.surfaces.page_count();
            let before_cubes = self.surfaces.cube_count();
            let Ok(local_mat) =
                self.surfaces
                    .tinted_with_resident(chunk.material, chunk.tint, false, resident)
            else {
                self.surfaces.restore(before);
                cursor.stats.dropped_bind_error += 1;
                continue;
            };
            let casts_shadow = self.surfaces.material_at(local_mat).casts_shadow;
            let group_identity = world_chunk_identity(
                spec.world_tag,
                graph,
                spec.world_link,
                chunk_link.digest(),
                0,
                spec.offscreen,
            );
            let added_tex_bytes = self
                .surfaces
                .staged_page_bytes(before_pages)
                .saturating_add(self.surfaces.staged_cube_bytes(before_cubes));
            step_bytes = step_bytes
                .saturating_add(chunk.byte_len() as u64)
                .saturating_add(added_tex_bytes);
            step_items += 1;
            slice_chunks.push(SliceChunk {
                chunk,
                local_mat,
                casts_shadow,
                group_identity,
            });
        }

        let groups = instanced_groups(world, spec.offscreen);
        while cursor.next_chunk >= world.chunks.len()
            && cursor.next_group < groups.len()
            && step_items < max_items
            && (step_items == 0 || step_bytes < max_bytes)
        {
            let group_idx = cursor.next_group;
            let group = groups[group_idx];
            cursor.next_group += 1;
            let before_group = self.surfaces.checkpoint();
            let before_pages = self.surfaces.page_count();
            let before_cubes = self.surfaces.cube_count();
            let mut parts = Vec::with_capacity(group.parts.len());
            let mut ok = true;
            for &part_link in group.parts {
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
                let Ok(local_mat) =
                    self.surfaces
                        .tinted_with_resident(chunk.material, chunk.tint, false, resident)
                else {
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
            let group_identity = world_chunk_identity(
                spec.world_tag,
                graph,
                spec.world_link,
                group.parts[0].digest(),
                (group_idx + 1) as u32,
                spec.offscreen,
            );
            let geom_bytes: u64 = parts.iter().map(|(c, _, _)| c.byte_len() as u64).sum();
            let added_tex_bytes = self
                .surfaces
                .staged_page_bytes(before_pages)
                .saturating_add(self.surfaces.staged_cube_bytes(before_cubes));
            step_bytes = step_bytes
                .saturating_add(geom_bytes)
                .saturating_add(added_tex_bytes);
            step_items += 1;
            slice_groups.push(SliceGroup {
                parts,
                group,
                group_identity,
            });
        }

        (slice_chunks, slice_groups, step_bytes)
    }

    pub fn model(
        &mut self,
        model: &'a asset::Model,
        lod: Lod,
        mask: u64,
        skin: usize,
        capacity: u32,
    ) -> Result<ModelId, Error> {
        self.model_with_resident(model, lod, mask, Dress::of(skin), capacity, None)
    }

    pub fn model_for_renderer(
        &mut self,
        renderer: &crate::Renderer,
        model: &'a asset::Model,
        lod: Lod,
        mask: u64,
        dress: Dress,
        capacity: u32,
    ) -> Result<ModelId, Error> {
        self.model_with_resident(
            model,
            lod,
            mask,
            dress,
            capacity,
            Some(ResidentLookup {
                pages: renderer.resident_pages(),
                cubes: renderer.resident_cube_pages(),
            }),
        )
    }

    /// Stage a procedural unskinned triangle mesh (such as a `C_OP_RenderBlobs` isosurface)
    /// dressed with `material` for admission into `renderer`.
    pub fn mesh_for_renderer(
        &mut self,
        renderer: &crate::Renderer,
        vertices: Vec<Vertex>,
        indices: Vec<u32>,
        material: Link<asset::Material>,
        is_faint: bool,
        capacity: u32,
    ) -> Result<ModelId, Error> {
        let resident = Some(ResidentLookup {
            pages: renderer.resident_pages(),
            cubes: renderer.resident_cube_pages(),
        });
        let before = self.surfaces.checkpoint();
        let built = (|| {
            let mat_id = self
                .surfaces
                .tinted_with_resident(material, [1.0; 4], is_faint, resident)?;
            self.surfaces.charge(
                vertices
                    .len()
                    .checked_mul(size_of::<Vertex>())
                    .ok_or(Error::Limit("vertex bytes"))?,
            )?;
            self.surfaces.charge(
                indices
                    .len()
                    .checked_mul(size_of::<u32>())
                    .ok_or(Error::Limit("index bytes"))?,
            )?;
            Ok(Pool {
                capacity,
                bones: 0,
                faces: 0,
                parts: vec![Indexed {
                    vertices: Cow::Owned(vertices),
                    indices: Cow::Owned(indices),
                    material: mat_id,
                }],
            })
        })();
        match built {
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

    fn model_with_resident(
        &mut self,
        model: &'a asset::Model,
        lod: Lod,
        mask: u64,
        dress: Dress,
        capacity: u32,
        resident: Option<ResidentLookup<'_>>,
    ) -> Result<ModelId, Error> {
        let before = self.surfaces.checkpoint();
        match self.pool(model, lod, mask, dress, capacity, resident) {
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
        dress: Dress,
        capacity: u32,
        resident: Option<ResidentLookup<'_>>,
    ) -> Result<Pool<'a>, Error> {
        let mut parts = Vec::new();
        let mut faces = 0;
        for (mesh, moved, before) in model.visible_faces(lod, mask) {
            for primitive in &mesh.primitives {
                let own = || model.material(primitive, dress.skin);
                let link = dress
                    .material
                    .or_else(own)
                    .ok_or(Error::Invalid("model skin"))?;
                let material = self.surfaces.tinted_with_resident(
                    link,
                    primitive.tint,
                    dress.is_faint,
                    resident,
                )?;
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
                let mut vertices = vertices(data)?;
                if !moved.is_empty() {
                    let first = mesh.first_vertex(primitive);
                    for (vertex, number) in vertices.iter_mut().zip(first..) {
                        let place = moved.binary_search(&number);
                        vertex.face = place.map_or(0, |place| before + place as u32 + 1);
                    }
                }
                parts.push(Indexed {
                    vertices: Cow::Owned(vertices),
                    indices: Cow::Borrowed(&primitive.indices),
                    material,
                });
            }
            faces = before + moved.len() as u32;
        }
        if parts.is_empty() {
            return Err(Error::Invalid("no visible model parts"));
        }
        Ok(Pool {
            capacity,
            bones: model.bones.len() as u32,
            faces,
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
                faces: pool.faces,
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
    pub fn admit_into(
        &self,
        renderer: &mut crate::Renderer,
        projection: &mut crate::Projection,
        limits: &wgpu::Limits,
        known: &[Identity],
    ) -> Result<Vec<ModelId>, Error> {
        if known.len() != self.pools.len() {
            return Err(Error::Invalid("model residency key count"));
        }
        let avail = renderer.available_budget();
        let materials = self.surfaces.material_identities();
        let mut needed_payload = self
            .surfaces
            .pending_page_bytes(renderer)?
            .saturating_add(self.surfaces.pending_cube_bytes(renderer)?);
        let mut needed_buckets = 0_usize;
        for known in &materials {
            if !renderer.has_material(known.key) {
                needed_payload = needed_payload.saturating_add(size_of::<GpuMaterial>() as u64);
            }
        }
        for (idx, pool) in self.pools.iter().enumerate() {
            if !renderer.has_model(known[idx].key) {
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
                            .saturating_mul(u64::from(pool.bones + face_rows(pool.faces)))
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

        let page_map = self.surfaces.admit_pages(renderer)?;
        let cube_map = self.surfaces.admit_cubes(renderer)?;
        let mut mat_map = Vec::with_capacity(materials.len());
        for (idx, material) in self.surfaces.materials().enumerate() {
            let remapped = crate::resident::remap_material_pages(material, &page_map, &cube_map);
            let id = renderer.admit_material(materials[idx], remapped)?;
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
                faces: pool.faces,
                parts: &parts,
            };
            let (id, added) = renderer.admit_model(known[idx], &model)?;
            if added {
                projection.insert_pool(id, pool.capacity, limits)?;
            }
            model_map.push(id);
        }
        Ok(model_map)
    }
}

/// Metadata-only atomic GPU budget pre-check across all remaining chunks & prop groups.
fn precheck_remaining_world_budget(
    pack: &Pack,
    assets: &Assets,
    renderer: &crate::Renderer,
    world: &asset::World,
    spec: WorldAdmissionSpec<'_>,
    cursor: &WorldUploadCursor,
    limits: &Limits,
) -> Result<WorldBudgetUpperBound, Error> {
    let graph = pack.graph();
    let mut needed_buckets = 0usize;
    let mut needed_group_slots = Vec::<u32>::new();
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
                let resident = if tex.cube() {
                    renderer.has_cube_page(pack_cube_residency_key(graph, tlink))
                } else {
                    renderer.has_page(pack_texture_residency_key(graph, tlink))
                };
                if !resident {
                    added = added.saturating_add(tex.gpu_bytes() as u64);
                }
            }
        }
        added
    };

    for &chunk_link in &world.chunks[cursor.next_chunk..] {
        let Some(ck) = pack.key(chunk_link) else {
            continue;
        };
        let AssetState::Ready(chunk) = assets.get(ck) else {
            continue;
        };
        needed_payload = needed_payload.saturating_add(account_material(chunk.material));
        let group_key = world_chunk_identity(
            spec.world_tag,
            graph,
            spec.world_link,
            chunk_link.digest(),
            0,
            spec.offscreen,
        )
        .key;
        if !renderer.has_world_group(group_key) && seen_groups.insert(group_key) {
            match &chunk.vertices {
                WorldChunkVertices::Static(v) => {
                    GeometryArena::<StaticVertex>::validate_fit(
                        v.len(),
                        chunk.indices.len(),
                        limits,
                    )?;
                }
                WorldChunkVertices::Terrain(v) => {
                    GeometryArena::<TerrainVertex>::validate_fit(
                        v.len(),
                        chunk.indices.len(),
                        limits,
                    )?;
                }
            }
            let casts_shadow = material_casts_shadow(pack, assets, chunk.material);
            let cost = 1 + usize::from(casts_shadow);
            needed_buckets = needed_buckets.saturating_add(cost);
            needed_group_slots.push(1);
            needed_visible = needed_visible.saturating_add(cost as u64);
            needed_payload = needed_payload
                .saturating_add(chunk.byte_len() as u64)
                .saturating_add(size_of::<GpuSlot>() as u64);
        }
    }

    let groups = instanced_groups(world, spec.offscreen);
    for (offset, group) in groups[cursor.next_group..].iter().enumerate() {
        let group_idx = cursor.next_group + offset;
        if group.parts.is_empty() {
            continue;
        }
        let group_key = world_chunk_identity(
            spec.world_tag,
            graph,
            spec.world_link,
            group.parts[0].digest(),
            (group_idx + 1) as u32,
            spec.offscreen,
        )
        .key;
        if !renderer.has_world_group(group_key) && seen_groups.insert(group_key) {
            let inst_count = group.slots() as u64;
            let mut group_buckets = 0usize;
            for &part_link in group.parts {
                let Some(pk) = pack.key(part_link) else {
                    continue;
                };
                let AssetState::Ready(chunk) = assets.get(pk) else {
                    continue;
                };
                needed_payload = needed_payload.saturating_add(account_material(chunk.material));
                if let WorldChunkVertices::Static(v) = &chunk.vertices {
                    GeometryArena::<StaticVertex>::validate_fit(
                        v.len(),
                        chunk.indices.len(),
                        limits,
                    )?;
                }
                group_buckets +=
                    1 + usize::from(material_casts_shadow(pack, assets, chunk.material));
                needed_payload = needed_payload.saturating_add(chunk.byte_len() as u64);
            }
            needed_buckets = needed_buckets.saturating_add(group_buckets);
            needed_group_slots.push(u32::try_from(inst_count).unwrap_or(u32::MAX));
            needed_visible =
                needed_visible.saturating_add((group_buckets as u64).saturating_mul(inst_count));
            needed_payload = needed_payload
                .saturating_add(inst_count.saturating_mul(size_of::<GpuSlot>() as u64));
        }
    }

    if !spec.offscreen {
        let mut account_env_tex = |link: Option<Link<asset::Texture>>| {
            if let Some(tlink) = link
                && let Some(tk) = pack.key(tlink)
                && let AssetState::Ready(tex) = assets.get(tk)
            {
                let key = crate::material::env_texture_residency_key(graph, tlink);
                if !renderer.has_page(key) {
                    needed_payload = needed_payload.saturating_add(tex.data().len() as u64);
                }
            }
        };
        if let Some(lighting) = &world.lighting {
            account_env_tex(lighting.height_fog_texture0);
            account_env_tex(lighting.height_fog_texture1);
            account_env_tex(lighting.height_fog_opacity_map);
            account_env_tex(lighting.height_fog_flow_map);
            account_env_tex(lighting.fow_clouds_texture);
            account_env_tex(lighting.cloud_texture);
        }
        if let Some(sky_link) = world.sky
            && let Some(sk) = pack.key(sky_link)
            && let AssetState::Ready(tex) = assets.get(sk)
        {
            let key = crate::material::sky_cube_residency_key(graph, sky_link);
            if !renderer.has_cube_page(key) {
                needed_payload = needed_payload.saturating_add(tex.data().len() as u64);
            }
        }
    }

    let avail = renderer.available_budget();
    if needed_payload > avail.remaining_payload_bytes {
        return Err(Error::Limit("GPU payload"));
    }
    if needed_buckets > avail.remaining_buckets {
        return Err(Error::DrawBudget("surface draw buckets"));
    }
    renderer.check_world_table_capacity(&needed_group_slots, needed_buckets, needed_visible)?;
    Ok(WorldBudgetUpperBound {
        payload_bytes: needed_payload,
        buckets: needed_buckets,
        visible: needed_visible,
        group_slots: needed_group_slots,
    })
}

fn material_casts_shadow(pack: &Pack, assets: &Assets, mat_link: Link<asset::Material>) -> bool {
    pack.key(mat_link)
        .and_then(|mk| match assets.surface(pack, mk) {
            AssetState::Ready(mat) => Some(!mat.flag("F_DO_NOT_CAST_SHADOWS").unwrap_or(false)),
            _ => None,
        })
        .unwrap_or(true)
}

fn commit_world_slice(
    renderer: &mut crate::Renderer,
    spec: WorldAdmissionSpec<'_>,
    cursor: &mut WorldUploadCursor,
    mat_map: &[MaterialId],
    slice_chunks: Vec<SliceChunk<'_>>,
    slice_groups: Vec<SliceGroup<'_>>,
) -> Result<(), Error> {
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
            item.chunk.origin_q16[0].saturating_add(spec.sim_offset_q16[0]),
            item.chunk.origin_q16[1].saturating_add(spec.sim_offset_q16[1]),
            item.chunk.origin_q16[2],
        ];
        let slot = static_slot(
            origin,
            [0.0, 0.0, 0.0, 1.0],
            1.0,
            item.chunk.radius,
            [1.0; 4],
            spec.offscreen,
        );
        let part = WorldPartInput {
            family,
            static_verts,
            terrain_verts,
            indices: &item.chunk.indices,
            material: mat_id,
            layer: item.chunk.layer,
            part_idx: 0,
        };
        let (range, added) =
            renderer.admit_world_group(item.group_identity, &[part], &[slot], !spec.offscreen)?;
        cursor.slot_ranges.push(range);
        if added {
            cursor.admitted_groups.push(item.group_identity.key);
        }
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
                    layer: chunk.layer,
                    part_idx: pi as u32,
                }
            })
            .collect();
        let role = item.group.role;
        let placed = item.group.instances.iter().map(|inst| {
            let origin = [
                inst.origin_q16[0].saturating_add(spec.sim_offset_q16[0]),
                inst.origin_q16[1].saturating_add(spec.sim_offset_q16[1]),
                inst.origin_q16[2],
            ];
            let slot = static_slot(
                origin,
                inst.rotation,
                inst.scale,
                inst.radius,
                inst.tint,
                spec.offscreen,
            );
            GpuSlot {
                live: if matches!(role, Role::Stump(_)) {
                    0
                } else {
                    slot.live
                },
                ..slot
            }
        });
        let mut slots: Vec<GpuSlot> = placed.collect();
        slots.resize(item.group.slots(), planted_slot(None));
        let (range, added) = renderer.admit_world_group(
            item.group_identity,
            &part_inputs,
            &slots,
            !spec.offscreen,
        )?;
        match role {
            Role::Prop => {}
            Role::Standing(group) => cursor.forest.standing[group] = range.clone(),
            Role::Stump(group) => cursor.forest.stumps[group] = range.clone(),
            Role::Planted => cursor.forest.planted = range.clone(),
        }
        cursor.slot_ranges.push(range);
        if added {
            cursor.admitted_groups.push(item.group_identity.key);
        }
        cursor.stats.instanced_models += 1;
        if matches!(role, Role::Prop | Role::Standing(_)) {
            cursor.stats.instanced_placements += item.group.instances.len();
        }
        for &(chunk, _, casts_shadow) in &item.parts {
            let cost = 1 + usize::from(casts_shadow);
            cursor.stats.instanced_buckets += cost;
            cursor.stats.instanced_vertices += chunk.vertices.len();
            cursor.stats.instanced_triangles += chunk.indices.len() / 3;
            cursor.all_mats.insert(chunk.material);
            cursor.prop_mats.insert(chunk.material);
        }
    }
    Ok(())
}

fn admit_world_environment(
    pack: &Pack,
    assets: &Assets,
    renderer: &mut crate::Renderer,
    world: &asset::World,
    cursor: &mut WorldUploadCursor,
) -> Result<(), Error> {
    let graph = pack.graph();
    let mut admit_env_tex = |r: &mut crate::Renderer,
                             link: Option<Link<asset::Texture>>|
     -> Result<Option<crate::PageId>, Error> {
        let Some(link) = link else {
            return Ok(None);
        };
        let key = crate::material::env_texture_residency_key(graph, link);
        if let Some(&existing) = r.resident_pages().get(&key) {
            return Ok(Some(existing));
        }
        let Ok(page) = texture_page(pack, assets, link) else {
            cursor.stats.dropped_env_assets += 1;
            return Ok(None);
        };
        Ok(Some(r.admit_page(key, Some(key), &page)?))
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
        renderer.set_world_atmosphere_textures(hf0_id, hf1_id, op_id, hf_flow_id, fow_clouds_id)?;
        renderer.set_world_cloud_texture(cloud_id)?;
    } else {
        renderer.clear_world_color_lut();
        renderer.set_world_atmosphere_textures(None, None, None, None, None)?;
        renderer.set_world_cloud_texture(None)?;
    }
    if let Some(sky_link) = world.sky {
        let key = crate::material::sky_cube_residency_key(graph, sky_link);
        if let Some(&existing) = renderer.resident_cube_pages().get(&key) {
            renderer.set_world_sky_cube_page(Some(existing))?;
        } else if let Ok(page) = cube_texture_page(pack, assets, sky_link) {
            let cube_id = renderer.admit_cube_page(key, Some(key), &page)?;
            renderer.set_world_sky_cube_page(Some(cube_id))?;
        } else {
            cursor.stats.dropped_env_assets += 1;
            renderer.clear_world_sky_cubemap();
        }
    } else {
        renderer.clear_world_sky_cubemap();
    }
    Ok(())
}

pub(crate) fn static_slot(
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

fn world_chunk_identity(
    tag: &[u8],
    graph: [u8; 32],
    world_link: Option<Link<asset::World>>,
    chunk_digest: [u8; 16],
    ordinal: u32,
    offscreen: bool,
) -> Identity {
    let mut payload = Vec::with_capacity(16 + 16 + 5);
    if let Some(link) = world_link {
        payload.extend_from_slice(&link.digest());
    }
    payload.extend_from_slice(&chunk_digest);
    payload.extend_from_slice(&ordinal.to_le_bytes());
    payload.push(u8::from(offscreen));
    Identity::in_pack(tag, graph, &payload)
}

/// How often a texture that is laid by place repeats in a unit.
const TEXTURES_A_UNIT: f32 = 0.01;

fn vertices(data: &asset::model::VertexBuffer) -> Result<Vec<Vertex>, Error> {
    let n = data.positions.len();
    let channel = |semantic: &str, index| {
        data.attributes
            .iter()
            .find(|a| a.semantic == semantic && a.index == index)
    };
    let uv = channel("TEXCOORD", 0);
    if [data.normals.len(), data.tangents.len()]
        .into_iter()
        .chain(uv.map(|uv| uv.values.len()))
        .any(|m| m != n)
    {
        return Err(Error::Invalid("incomplete surface vertex"));
    }
    // A mesh has none if its material lays the texture by place.
    let uv = |i: usize, [x, y, _]: [i32; 3]| {
        uv.map_or_else(
            || [x, y].map(|at| at as f32 / 65536.0 * TEXTURES_A_UNIT),
            |uv| [uv.values[i][0], uv.values[i][1]],
        )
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
        let position = data
            .position_q16(i)
            .ok_or(Error::Limit("model vertex requires world scaling"))?;
        output.push(Vertex {
            position,
            normal: data.normals[i],
            tangent: data.tangents[i],
            uv: uv(i, position),
            joints,
            weights,
            blend: blend.map_or([0.; 4], |a| a.values[i]),
            softness: softness.map_or([0.5; 4], |a| a.values[i]),
            paint: color,
            face: 0,
        });
    }
    Ok(output)
}
