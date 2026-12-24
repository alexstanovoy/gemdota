//! Incremental 3D GPU residency (`Resident`, `GeometryArena`, `MaterialTable`, and
//! resize-only `ViewState`) decoupled from `RenderDevice` pipeline lifetime.
//!
//! All pages, materials, models, and cooked world chunks are admitted append-only
//! by content-addressed BLAKE3 `ResidencyKey`. Geometry is partitioned into
//! multi-buffer `<= 64 MiB` chunks per `VertexFamily` (`Skinned` 144 B, `Static` 32 B,
//! `Terrain` 40 B), staying strictly below WebGPU core `maxStorageBufferBindingSize`
//! (128 MiB) and `maxBufferSize` (256 MiB). Draw buckets are ordered strictly by
//! canonical `ResidentDrawKey` so GPU command streams and pixels are invariant to
//! asset/shard arrival order.
use crate::{
    Blend, Config, CubePageId, Error, Image, MAX_GEOMETRY_CHUNK_BYTES, Material, MaterialId, Model,
    ModelId, Page, PageId, ResidencyKey, Surface, VertexFamily,
    device::{Limits, RenderDevice},
    geometry::{
        MAX_DRAWS, PageMeta, Pool, Stage, bounded, face_rows, pack_material_meta,
        pack_static_vertex, pack_terrain_vertex, pack_vertex,
    },
    gpu::*,
    pipeline::{AtmospherePass, BloomPass, Composite, SkyPass, SurfacePass, Targets},
    texture,
};
use gemdota2_assets::{StaticVertex, TerrainVertex};
use std::{
    collections::{BTreeMap, BTreeSet},
    ops::Range,
};
use wgpu::{Buffer, BufferUsages as U, Device, Queue, TextureView, util::DeviceExt};

/// Remaining GPU residency headroom reported by [`crate::Renderer::available_budget`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ResidencyBudget {
    pub remaining_buckets: usize,
    pub remaining_payload_bytes: u64,
}

/// Handle returned when a cooked `World` (main map or offscreen `<DOTAScenePanel>`)
/// is admitted directly into `Resident` + static `State` slots.
#[derive(Clone, Debug, Default)]
pub struct StaticWorldHandle {
    pub(crate) slot_ranges: Vec<Range<u32>>,
    pub forest: crate::ForestSlots,
    pub group_keys: Vec<ResidencyKey>,
    pub stats: crate::WorldUploadStats,
}

impl StaticWorldHandle {
    #[must_use]
    pub fn slot_ranges(&self) -> &[Range<u32>] {
        &self.slot_ranges
    }
}

/// What a material, a model or a piece of the world is known by once it is resident.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Identity {
    /// Its content, which differs between packs that have it differently.
    pub key: ResidencyKey,
    /// Its place among whatever else is drawn. No pack may change that, or what is seen through
    /// what would change with it.
    pub order: ResidencyKey,
}

impl Identity {
    /// Of `what` in the pack with this root.
    #[must_use]
    pub fn in_pack(tag: &[u8], graph: [u8; 32], what: &[u8]) -> Self {
        Self {
            key: ResidencyKey::from_tagged(tag, &[&graph, what].concat()),
            order: ResidencyKey::from_tagged(tag, what),
        }
    }
}

impl From<ResidencyKey> for Identity {
    fn from(key: ResidencyKey) -> Self {
        Self { key, order: key }
    }
}

/// Canonical total-order draw sort key completely independent of GPU slot, chunk, arrival order
/// or pack.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct ResidentDrawKey {
    pub stage: u8,
    /// What lies over what, for all that is seen through.
    pub layer: u16,
    pub pipeline: (bool, u8, bool, u8),
    pub material: ResidencyKey,
    pub model: ResidencyKey,
    pub part: u32,
    pub near: u16,
    pub far: u16,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct DrawEntry {
    pub key: ResidentDrawKey,
    /// The content of the model or piece of the world that it draws.
    pub owner: ResidencyKey,
    pub vertex_family: VertexFamily,
    pub main_world: bool,
    /// Whether the image the water mirrors shows it.
    pub mirrored: bool,
    pub chunk_index: u16,
    pub bucket: GpuBucket,
    pub draw: GpuDraw,
}

/// One `<= 64 MiB` vertex + index buffer pair for a single `VertexFamily`.
pub(crate) struct GeometryChunk<V: bytemuck::Pod> {
    pub vertices: Vec<V>,
    pub indices: Vec<u32>,
    pub vertex_buffer: Buffer,
    pub index_buffer: Buffer,
    vertex_cap: usize,
    index_cap: usize,
    vertices_dirty_from: usize,
    indices_dirty_from: usize,
}

impl<V: bytemuck::Pod> GeometryChunk<V> {
    fn new(device: &Device, label_v: &'static str, label_i: &'static str, vertex_usage: U) -> Self {
        let vertex_cap = 64usize;
        let index_cap = 64usize;
        let vertex_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some(label_v),
            size: (vertex_cap * size_of::<V>()) as u64,
            usage: vertex_usage,
            mapped_at_creation: false,
        });
        let index_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some(label_i),
            size: (index_cap * size_of::<u32>()) as u64,
            usage: U::INDEX | U::COPY_DST,
            mapped_at_creation: false,
        });
        Self {
            vertices: Vec::new(),
            indices: Vec::new(),
            vertex_buffer,
            index_buffer,
            vertex_cap,
            index_cap,
            vertices_dirty_from: 0,
            indices_dirty_from: 0,
        }
    }

    fn flush(
        &mut self,
        device: &Device,
        queue: &Queue,
        max_chunk_bytes: u64,
        label_v: &'static str,
        label_i: &'static str,
        vertex_usage: U,
    ) {
        if !self.vertices.is_empty() {
            if self.vertices.len() > self.vertex_cap {
                let max_cap = (max_chunk_bytes as usize / size_of::<V>()).max(64);
                self.vertex_cap = self.vertices.len().next_power_of_two().max(64).min(max_cap);
                self.vertex_buffer = device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some(label_v),
                    size: (self.vertex_cap * size_of::<V>()) as u64,
                    usage: vertex_usage,
                    mapped_at_creation: false,
                });
                queue.write_buffer(&self.vertex_buffer, 0, bytemuck::cast_slice(&self.vertices));
                self.vertices_dirty_from = self.vertices.len();
            } else if self.vertices_dirty_from < self.vertices.len() {
                let start = self.vertices_dirty_from;
                queue.write_buffer(
                    &self.vertex_buffer,
                    (start * size_of::<V>()) as u64,
                    bytemuck::cast_slice(&self.vertices[start..]),
                );
                self.vertices_dirty_from = self.vertices.len();
            }
        }
        if !self.indices.is_empty() {
            if self.indices.len() > self.index_cap {
                let max_cap = (max_chunk_bytes as usize / size_of::<u32>()).max(64);
                self.index_cap = self.indices.len().next_power_of_two().max(64).min(max_cap);
                self.index_buffer = device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some(label_i),
                    size: (self.index_cap * size_of::<u32>()) as u64,
                    usage: U::INDEX | U::COPY_DST,
                    mapped_at_creation: false,
                });
                queue.write_buffer(&self.index_buffer, 0, bytemuck::cast_slice(&self.indices));
                self.indices_dirty_from = self.indices.len();
            } else if self.indices_dirty_from < self.indices.len() {
                let start = self.indices_dirty_from;
                queue.write_buffer(
                    &self.index_buffer,
                    (start * size_of::<u32>()) as u64,
                    bytemuck::cast_slice(&self.indices[start..]),
                );
                self.indices_dirty_from = self.indices.len();
            }
        }
    }
}

/// Multi-buffer `<= 64 MiB` geometry chunk arena for one `VertexFamily`.
pub(crate) struct GeometryArena<V: bytemuck::Pod> {
    chunks: Vec<GeometryChunk<V>>,
    label_v: &'static str,
    label_i: &'static str,
    vertex_usage: U,
}

impl<V: bytemuck::Pod> GeometryArena<V> {
    pub(crate) fn new(label_v: &'static str, label_i: &'static str, vertex_usage: U) -> Self {
        Self {
            chunks: Vec::new(),
            label_v,
            label_i,
            vertex_usage,
        }
    }

    pub(crate) fn chunk_cap(limits: &Limits) -> u64 {
        limits
            .buffer_cap()
            .min(limits.max_storage_binding())
            .min(MAX_GEOMETRY_CHUNK_BYTES)
    }

    pub(crate) fn validate_fit(
        vertex_count: usize,
        index_count: usize,
        limits: &Limits,
    ) -> Result<(), Error> {
        let cap = Self::chunk_cap(limits);
        let max_v = (cap / size_of::<V>() as u64) as usize;
        let max_i = (cap / size_of::<u32>() as u64) as usize;
        if vertex_count > max_v || index_count > max_i {
            return Err(Error::Limit("geometry chunk exceeds 64 MiB"));
        }
        Ok(())
    }

    /// Select or allocate a `<= 64 MiB` chunk able to hold `vertex_count` vertices and
    /// `index_count` indices contiguously.
    pub(crate) fn ensure_chunk(
        &mut self,
        device: &Device,
        vertex_count: usize,
        index_count: usize,
        limits: &Limits,
    ) -> Result<u16, Error> {
        Self::validate_fit(vertex_count, index_count, limits)?;
        let cap = Self::chunk_cap(limits);
        let max_v = (cap / size_of::<V>() as u64) as usize;
        let max_i = (cap / size_of::<u32>() as u64) as usize;
        if let Some(last) = self.chunks.last()
            && last.vertices.len().saturating_add(vertex_count) <= max_v
            && last.indices.len().saturating_add(index_count) <= max_i
        {
            return Ok((self.chunks.len() - 1) as u16);
        }
        if self.chunks.len() >= usize::from(u16::MAX) {
            return Err(Error::Limit("geometry chunk count"));
        }
        self.chunks.push(GeometryChunk::new(
            device,
            self.label_v,
            self.label_i,
            self.vertex_usage,
        ));
        Ok((self.chunks.len() - 1) as u16)
    }

    pub(crate) fn append_part(
        &mut self,
        device: &Device,
        verts: &[V],
        indices: &[u32],
        limits: &Limits,
    ) -> Result<(u16, u32, u32), Error> {
        let cidx = self.ensure_chunk(device, verts.len(), indices.len(), limits)?;
        let chunk = self.chunk_mut(cidx);
        let base = chunk.vertices.len() as u32;
        let first_index = chunk.indices.len() as u32;
        chunk.vertices.extend_from_slice(verts);
        chunk.indices.extend(indices.iter().map(|i| i + base));
        Ok((cidx, first_index, indices.len() as u32))
    }

    pub(crate) fn chunk(&self, index: u16) -> &GeometryChunk<V> {
        &self.chunks[usize::from(index)]
    }

    pub(crate) fn chunk_mut(&mut self, index: u16) -> &mut GeometryChunk<V> {
        &mut self.chunks[usize::from(index)]
    }

    pub(crate) fn clear(&mut self) {
        self.chunks.clear();
    }

    pub(crate) fn vertex_used_bytes(&self) -> u64 {
        self.chunks.iter().fold(0_u64, |acc, c| {
            acc.saturating_add((c.vertices.len() * size_of::<V>()) as u64)
        })
    }

    pub(crate) fn index_used_bytes(&self) -> u64 {
        self.chunks.iter().fold(0_u64, |acc, c| {
            acc.saturating_add((c.indices.len() * size_of::<u32>()) as u64)
        })
    }

    pub(crate) fn max_buffer_bytes(&self) -> u64 {
        self.chunks
            .iter()
            .flat_map(|c| [c.vertex_buffer.size(), c.index_buffer.size()])
            .max()
            .unwrap_or(0)
    }

    pub(crate) fn flush(&mut self, device: &Device, queue: &Queue, limits: &Limits) {
        let cap = Self::chunk_cap(limits);
        for chunk in &mut self.chunks {
            chunk.flush(
                device,
                queue,
                cap,
                self.label_v,
                self.label_i,
                self.vertex_usage,
            );
        }
    }
}

/// Append-only content-addressed GPU material storage table and per-material `Surface1` bind groups.
pub(crate) struct MaterialTable {
    index: BTreeMap<ResidencyKey, MaterialId>,
    pub(crate) materials: Vec<Material>,
    /// Where each is among the others drawn.
    pub(crate) orders: Vec<ResidencyKey>,
    pub(crate) gpu: Vec<GpuMaterial>,
    pub(crate) bind_groups: Vec<wgpu::BindGroup>,
    pub(crate) buffer: Buffer,
    capacity: usize,
    dirty_from: usize,
    pub(crate) scrolling: bool,
}

pub(crate) struct MaterialPages<'a> {
    pub(crate) metas: &'a [PageMeta],
    pub(crate) views: &'a [TextureView],
    pub(crate) cubes: &'a [TextureView],
}

impl MaterialTable {
    pub(crate) fn new(device: &Device, initial_cap: usize) -> Self {
        let capacity = initial_cap.max(16);
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("parameters"),
            size: (capacity * size_of::<GpuMaterial>()) as u64,
            usage: U::STORAGE | U::COPY_DST,
            mapped_at_creation: false,
        });
        Self {
            index: BTreeMap::new(),
            materials: Vec::new(),
            orders: Vec::new(),
            gpu: Vec::new(),
            bind_groups: Vec::new(),
            buffer,
            capacity,
            dirty_from: 0,
            scrolling: false,
        }
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.materials.len()
    }

    #[must_use]
    pub fn contains(&self, key: ResidencyKey) -> bool {
        self.index.contains_key(&key)
    }

    pub(crate) fn admit(
        &mut self,
        rd: &RenderDevice,
        identity: Identity,
        material: Material,
        pages: MaterialPages<'_>,
        limits: &Limits,
    ) -> Result<(MaterialId, bool), Error> {
        let key = identity.key;
        if let Some(&id) = self.index.get(&key) {
            return Ok((id, false));
        }
        bounded::<GpuMaterial>(
            (self.gpu.len() + 1) as u64,
            limits.storage_cap(),
            "material table",
        )?;
        let gpu_mat = pack_material_meta(material, pages.metas)?;
        let bind_group = SurfacePass::bind_material(rd, pages.views, pages.cubes, &material);
        let id = MaterialId::new(self.materials.len() as u32);
        if material
            .terrain
            .iter()
            .flatten()
            .any(|l| l.scroll != [0.0; 2])
            || material.scroll_uv[0] != 0.0
            || material.scroll_uv[1] != 0.0
        {
            self.scrolling = true;
        }
        self.index.insert(key, id);
        self.materials.push(material);
        self.orders.push(identity.order);
        self.gpu.push(gpu_mat);
        self.bind_groups.push(bind_group);
        Ok((id, true))
    }

    /// Flush appended materials into GPU storage buffer, growing power-of-two only when needed.
    /// Returns `true` if the backing `wgpu::Buffer` was reallocated (requiring `Surface0` rebind).
    pub(crate) fn flush(&mut self, device: &Device, queue: &Queue, limits: &Limits) -> bool {
        if self.gpu.is_empty() {
            return false;
        }
        if self.gpu.len() > self.capacity {
            let max_cap = (limits.storage_cap() as usize / size_of::<GpuMaterial>()).max(16);
            self.capacity = self.gpu.len().next_power_of_two().max(16).min(max_cap);
            self.buffer = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("parameters"),
                size: (self.capacity * size_of::<GpuMaterial>()) as u64,
                usage: U::STORAGE | U::COPY_DST,
                mapped_at_creation: false,
            });
            queue.write_buffer(&self.buffer, 0, bytemuck::cast_slice(&self.gpu));
            self.dirty_from = self.gpu.len();
            return true;
        }
        if self.dirty_from < self.gpu.len() {
            let start = self.dirty_from;
            queue.write_buffer(
                &self.buffer,
                (start * size_of::<GpuMaterial>()) as u64,
                bytemuck::cast_slice(&self.gpu[start..]),
            );
            self.dirty_from = self.gpu.len();
        }
        false
    }
}

/// Resize-only viewport targets (`hdr`, `hdr_atmo`, `bloom_a`, `bloom_b`, `depth`,
/// `selection`, `background`, `floor`, `shadow`), atmosphere/bloom/composite passes,
/// and world-scoped LUT/cloud views decoupled from `RenderDevice` and `Resident`.
pub(crate) struct ViewState {
    pub targets: Targets,
    pub sky: SkyPass,
    pub atmosphere: AtmospherePass,
    pub bloom: BloomPass,
    pub composite: Composite,
    pub has_water: bool,
    pub sky_cube: TextureView,
    pub cloud_texture: TextureView,
    pub hf_tex0: TextureView,
    pub hf_tex1: TextureView,
    pub fog_opacity: TextureView,
    pub hf_flow: TextureView,
    pub fow_clouds: TextureView,
    pub has_fow_clouds: bool,
    pub has_hf_flow: bool,
    pub sim_offset: [f32; 2],
    pub color_lut: TextureView,
}

impl ViewState {
    pub fn new(
        rd: &RenderDevice,
        frame: &Buffer,
        reflect_frame: &Buffer,
        fog: &wgpu::Texture,
        config: Config,
        has_water: bool,
    ) -> Self {
        let targets = Targets::new(rd.device(), config, has_water);
        let sight = fog.create_view(&Default::default());
        let sky_cube = rd.white_cube.clone();
        let cloud_texture = rd.white_2d_array.clone();
        let hf_tex0 = rd.white_2d_array.clone();
        let hf_tex1 = rd.white_2d_array.clone();
        let fog_opacity = rd.white_2d_array.clone();
        let hf_flow = rd.white_2d_array.clone();
        let fow_clouds = rd.white_2d_array.clone();
        let color_lut = rd.identity_lut.clone();
        let sky = SkyPass::new(rd, reflect_frame, &sky_cube);
        let atmosphere = AtmospherePass::new(
            rd,
            frame,
            &targets,
            crate::pipeline::AtmosphereTextures {
                sight: &sight,
                hf_tex0: &hf_tex0,
                hf_tex1: &hf_tex1,
                fog_opacity: &fog_opacity,
                hf_flow: &hf_flow,
                fow_clouds: &fow_clouds,
            },
        );
        let bloom = BloomPass::new(rd, frame, &targets);
        let composite = Composite::new(rd, frame, &targets, &color_lut, config);
        Self {
            targets,
            sky,
            atmosphere,
            bloom,
            composite,
            has_water,
            sky_cube,
            cloud_texture,
            hf_tex0,
            hf_tex1,
            fog_opacity,
            hf_flow,
            fow_clouds,
            has_fow_clouds: false,
            has_hf_flow: false,
            sim_offset: [0.0, 0.0],
            color_lut,
        }
    }

    pub fn rebind_passes(
        &mut self,
        device: &Device,
        frame: &Buffer,
        reflect_frame: &Buffer,
        fog: &wgpu::Texture,
    ) {
        let sight = fog.create_view(&Default::default());
        self.sky.rebind(device, reflect_frame, &self.sky_cube);
        self.atmosphere.rebind(
            device,
            frame,
            &self.targets,
            crate::pipeline::AtmosphereTextures {
                sight: &sight,
                hf_tex0: &self.hf_tex0,
                hf_tex1: &self.hf_tex1,
                fog_opacity: &self.fog_opacity,
                hf_flow: &self.hf_flow,
                fow_clouds: &self.fow_clouds,
            },
        );
        self.bloom.rebind(device, frame, &self.targets);
        self.composite
            .rebind_targets(device, frame, &self.targets, &self.color_lut);
    }

    pub fn resize(
        &mut self,
        device: &Device,
        frame: &Buffer,
        reflect_frame: &Buffer,
        fog: &wgpu::Texture,
        config: Config,
        has_water: bool,
    ) {
        self.has_water = has_water;
        self.targets.resize(device, config, has_water);
        self.rebind_passes(device, frame, reflect_frame, fog);
    }

    pub fn enable_water(
        &mut self,
        device: &Device,
        frame: &Buffer,
        reflect_frame: &Buffer,
        fog: &wgpu::Texture,
        config: Config,
    ) {
        if self.has_water {
            return;
        }
        self.has_water = true;
        self.targets.resize(device, config, true);
        self.rebind_passes(device, frame, reflect_frame, fog);
    }
}

/// One compact static or terrain part to admit into a resident static world group.
pub(crate) struct WorldPartInput<'a> {
    pub family: VertexFamily,
    pub static_verts: &'a [StaticVertex],
    pub terrain_verts: &'a [TerrainVertex],
    pub indices: &'a [u32],
    pub material: MaterialId,
    /// What it lies over, as [`WorldChunk::layer`](gemdota2_assets::WorldChunk) has it.
    pub layer: u16,
    pub part_idx: u32,
}

/// Monotonic, content-addressed 3D GPU residency arena owned per active match/viewer session.
pub(crate) struct Resident {
    page_index: BTreeMap<ResidencyKey, PageId>,
    pub(crate) page_views: Vec<TextureView>,
    pub(crate) page_metas: Vec<PageMeta>,
    pub(crate) page_sheets: Vec<Option<(Buffer, u32)>>,
    pub(crate) default_sheet_rects: Buffer,
    cube_index: BTreeMap<ResidencyKey, CubePageId>,
    pub(crate) cube_views: Vec<TextureView>,
    pub(crate) page_bytes: u64,
    pub(crate) materials: MaterialTable,
    model_index: BTreeMap<ResidencyKey, ModelId>,
    world_group_index: BTreeMap<ResidencyKey, Range<u32>>,
    free_slot_ranges: Vec<Range<u32>>,
    pub(crate) pools: Vec<Pool>,
    pub(crate) slots_count: u32,
    pub(crate) bones_count: u32,
    pub(crate) skinned: GeometryArena<GpuVertex>,
    pub(crate) static_geom: GeometryArena<StaticVertex>,
    pub(crate) terrain_geom: GeometryArena<TerrainVertex>,
    pub(crate) main_world_static: GeometryArena<StaticVertex>,
    pub(crate) main_world_terrain: GeometryArena<TerrainVertex>,
    pub(crate) entries: Vec<DrawEntry>,
    pub(crate) buckets: Vec<GpuBucket>,
    pub(crate) draws: Vec<GpuDraw>,
    pub(crate) visible_count: u32,
    pub(crate) shadows: usize,
    pub(crate) opaque_end: usize,
    pub(crate) transparent_start: usize,
    pub(crate) water: Option<usize>,
    pub(crate) draws_dirty: bool,
}

fn skinned_vertex_usage() -> U {
    if cfg!(feature = "snapshot") {
        U::VERTEX | U::STORAGE | U::COPY_DST
    } else {
        U::VERTEX | U::COPY_DST
    }
}

impl Resident {
    pub(crate) fn new(device: &Device) -> Self {
        let default_rect: [[f32; 4]; 1] = [[0.0, 0.0, 1.0, 1.0]];
        let default_sheet_rects = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("default-sprite-sheet-rects"),
            contents: bytemuck::cast_slice(&default_rect),
            usage: U::STORAGE,
        });
        Self {
            page_index: BTreeMap::new(),
            page_views: Vec::new(),
            page_metas: Vec::new(),
            page_sheets: Vec::new(),
            default_sheet_rects,
            cube_index: BTreeMap::new(),
            cube_views: Vec::new(),
            page_bytes: 0,
            materials: MaterialTable::new(device, 16),
            model_index: BTreeMap::new(),
            world_group_index: BTreeMap::new(),
            free_slot_ranges: Vec::new(),
            pools: Vec::new(),
            slots_count: 0,
            bones_count: 0,
            skinned: GeometryArena::new(
                "skinned-geometry",
                "skinned-indices",
                skinned_vertex_usage(),
            ),
            static_geom: GeometryArena::new(
                "static-geometry",
                "static-indices",
                U::VERTEX | U::COPY_DST,
            ),
            terrain_geom: GeometryArena::new(
                "terrain-geometry",
                "terrain-indices",
                U::VERTEX | U::COPY_DST,
            ),
            main_world_static: GeometryArena::new(
                "main-world-static-geometry",
                "main-world-static-indices",
                U::VERTEX | U::COPY_DST,
            ),
            main_world_terrain: GeometryArena::new(
                "main-world-terrain-geometry",
                "main-world-terrain-indices",
                U::VERTEX | U::COPY_DST,
            ),
            entries: Vec::new(),
            buckets: Vec::new(),
            draws: Vec::new(),
            visible_count: 0,
            shadows: 0,
            opaque_end: 0,
            transparent_start: 0,
            water: None,
            draws_dirty: false,
        }
    }

    #[must_use]
    pub fn page_id(&self, key: ResidencyKey) -> Option<PageId> {
        self.page_index.get(&key).copied()
    }

    pub(crate) fn page_index(&self) -> &BTreeMap<ResidencyKey, PageId> {
        &self.page_index
    }

    #[must_use]
    pub fn world_group_count(&self) -> usize {
        self.world_group_index.len()
    }

    #[must_use]
    pub fn cube_page_id(&self, key: ResidencyKey) -> Option<CubePageId> {
        self.cube_index.get(&key).copied()
    }

    pub(crate) fn cube_page_index(&self) -> &BTreeMap<ResidencyKey, CubePageId> {
        &self.cube_index
    }

    pub(crate) fn cube_page_count(&self) -> usize {
        self.cube_index.len()
    }

    #[must_use]
    pub fn model_id(&self, key: ResidencyKey) -> Option<ModelId> {
        self.model_index.get(&key).copied()
    }

    #[must_use]
    pub fn has_world_group(&self, key: ResidencyKey) -> bool {
        self.world_group_index.contains_key(&key)
    }

    #[must_use]
    pub fn model_count(&self) -> usize {
        self.pools.len()
    }

    #[must_use]
    pub fn remaining_buckets(&self) -> usize {
        MAX_DRAWS.saturating_sub(self.entries.len())
    }

    pub(crate) fn check_world_table_capacity(
        &self,
        added_group_slots: &[u32],
        added_buckets: usize,
        added_visible: u64,
        limits: &Limits,
    ) -> Result<(), Error> {
        let storage = limits.storage_cap();
        let next_tail =
            simulate_static_slot_tail(self.slots_count, &self.free_slot_ranges, added_group_slots);
        let _ = bounded::<GpuSlot>(next_tail, storage, "instance table")?;
        self.check_budget_counts(added_buckets, added_visible, storage)
    }

    #[must_use]
    pub fn slot_count(&self) -> u32 {
        self.slots_count
    }

    #[must_use]
    pub fn actor_slot_count(&self) -> u32 {
        self.pools
            .iter()
            .fold(0_u32, |acc, p| acc.saturating_add(p.count))
    }

    #[must_use]
    pub fn skinned_vertex_used_bytes(&self) -> u64 {
        self.skinned.vertex_used_bytes()
    }

    #[must_use]
    pub fn main_world_vertex_used_bytes(&self) -> u64 {
        self.main_world_static
            .vertex_used_bytes()
            .saturating_add(self.main_world_terrain.vertex_used_bytes())
    }

    #[must_use]
    pub fn main_world_index_used_bytes(&self) -> u64 {
        self.main_world_static
            .index_used_bytes()
            .saturating_add(self.main_world_terrain.index_used_bytes())
    }

    #[must_use]
    pub fn vertex_used_bytes(&self) -> u64 {
        self.skinned
            .vertex_used_bytes()
            .saturating_add(self.static_geom.vertex_used_bytes())
            .saturating_add(self.terrain_geom.vertex_used_bytes())
            .saturating_add(self.main_world_static.vertex_used_bytes())
            .saturating_add(self.main_world_terrain.vertex_used_bytes())
    }

    #[must_use]
    pub fn index_used_bytes(&self) -> u64 {
        self.skinned
            .index_used_bytes()
            .saturating_add(self.static_geom.index_used_bytes())
            .saturating_add(self.terrain_geom.index_used_bytes())
            .saturating_add(self.main_world_static.index_used_bytes())
            .saturating_add(self.main_world_terrain.index_used_bytes())
    }

    #[must_use]
    pub fn geometry_and_slot_bytes(&self) -> u64 {
        self.vertex_used_bytes()
            .saturating_add(self.index_used_bytes())
            .saturating_add(u64::from(self.slots_count).saturating_mul(size_of::<GpuSlot>() as u64))
    }

    #[must_use]
    pub fn max_geometry_buffer_bytes(&self) -> u64 {
        self.skinned
            .max_buffer_bytes()
            .max(self.static_geom.max_buffer_bytes())
            .max(self.terrain_geom.max_buffer_bytes())
            .max(self.main_world_static.max_buffer_bytes())
            .max(self.main_world_terrain.max_buffer_bytes())
    }

    pub(crate) fn buffers_for(
        &self,
        family: VertexFamily,
        main_world: bool,
        chunk: u16,
    ) -> (&Buffer, &Buffer) {
        match (family, main_world) {
            (VertexFamily::Skinned, _) => {
                let c = self.skinned.chunk(chunk);
                (&c.vertex_buffer, &c.index_buffer)
            }
            (VertexFamily::Static, false) => {
                let c = self.static_geom.chunk(chunk);
                (&c.vertex_buffer, &c.index_buffer)
            }
            (VertexFamily::Static, true) => {
                let c = self.main_world_static.chunk(chunk);
                (&c.vertex_buffer, &c.index_buffer)
            }
            (VertexFamily::Terrain, false) => {
                let c = self.terrain_geom.chunk(chunk);
                (&c.vertex_buffer, &c.index_buffer)
            }
            (VertexFamily::Terrain, true) => {
                let c = self.main_world_terrain.chunk(chunk);
                (&c.vertex_buffer, &c.index_buffer)
            }
        }
    }

    pub(crate) fn peek_new_slots_needed(&self, count: u32) -> u32 {
        if self
            .free_slot_ranges
            .iter()
            .any(|r| r.end.saturating_sub(r.start) >= count)
        {
            0
        } else {
            count
        }
    }

    fn allocate_static_slots(&mut self, count: u32, storage: u64) -> Result<Range<u32>, Error> {
        if let Some(idx) = self
            .free_slot_ranges
            .iter()
            .position(|r| r.end.saturating_sub(r.start) >= count)
        {
            let first = self.free_slot_ranges[idx].start;
            let end = first + count;
            if end == self.free_slot_ranges[idx].end {
                self.free_slot_ranges.remove(idx);
            } else {
                self.free_slot_ranges[idx].start = end;
            }
            return Ok(first..end);
        }
        let next_slots = bounded::<GpuSlot>(
            u64::from(self.slots_count) + u64::from(count),
            storage,
            "instance table",
        )?;
        let first = self.slots_count;
        self.slots_count = next_slots;
        Ok(first..next_slots)
    }

    pub(crate) fn admit_page(
        &mut self,
        rd: &RenderDevice,
        key: ResidencyKey,
        cache_key: Option<ResidencyKey>,
        page: &Page<'_>,
        limits: &Limits,
    ) -> Result<PageId, Error> {
        if let Some(&id) = self.page_index.get(&key) {
            return Ok(id);
        }
        let id = PageId::new(self.page_views.len() as u32);
        texture::validate_page(page, id, rd.device(), limits)?;
        let view = rd.upload_cached_world_page(cache_key.or(Some(key)), page);
        self.page_index.insert(key, id);
        self.page_views.push(view);
        self.page_metas.push(PageMeta::from_page(page));
        self.page_sheets.push(None);
        self.page_bytes = self.page_bytes.saturating_add(page.data.len() as u64);
        Ok(id)
    }

    /// Keep `rows` as the sheet of `sequences` sequences on `page`.
    pub(crate) fn set_page_sheet(
        &mut self,
        device: &Device,
        page: PageId,
        rows: &[[f32; 4]],
        sequences: u32,
    ) -> u64 {
        let Some(slot) = self.page_sheets.get_mut(page.get() as usize) else {
            return 0;
        };
        if slot.is_some() || rows.is_empty() {
            return 0;
        }
        let bytes = bytemuck::cast_slice(rows);
        let buf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("sprite sheet"),
            contents: bytes,
            usage: U::STORAGE,
        });
        *slot = Some((buf, sequences));
        let added = bytes.len() as u64;
        self.page_bytes = self.page_bytes.saturating_add(added);
        added
    }

    pub(crate) fn page_sheet(&self, page: PageId) -> (&Buffer, u32) {
        self.page_sheets
            .get(page.get() as usize)
            .and_then(|s| s.as_ref())
            .map_or((&self.default_sheet_rects, 0), |(buf, count)| (buf, *count))
    }

    pub(crate) fn admit_cube_page(
        &mut self,
        rd: &RenderDevice,
        key: ResidencyKey,
        cache_key: Option<ResidencyKey>,
        page: &Page<'_>,
        limits: &Limits,
    ) -> Result<CubePageId, Error> {
        if let Some(&id) = self.cube_index.get(&key) {
            return Ok(id);
        }
        texture::validate_cube_page(page, rd.device(), limits)?;
        let id = CubePageId::new(self.cube_views.len() as u32);
        let view = rd.upload_cached_cube_page(cache_key.or(Some(key)), page);
        self.cube_index.insert(key, id);
        self.cube_views.push(view);
        self.page_bytes = self.page_bytes.saturating_add(page.data.len() as u64);
        Ok(id)
    }

    pub(crate) fn admit_material(
        &mut self,
        rd: &RenderDevice,
        identity: Identity,
        material: Material,
        limits: &Limits,
    ) -> Result<(MaterialId, bool), Error> {
        self.materials.admit(
            rd,
            identity,
            material,
            MaterialPages {
                metas: &self.page_metas,
                views: &self.page_views,
                cubes: &self.cube_views,
            },
            limits,
        )
    }

    /// Admit one skinned actor/wearable model append-only by canonical `ResidencyKey`
    /// into a `<= 64 MiB` `Skinned` geometry chunk.
    pub(crate) fn admit_model(
        &mut self,
        device: &Device,
        identity: Identity,
        model: &Model<'_>,
        limits: &Limits,
    ) -> Result<(ModelId, Option<Pool>), Error> {
        let key = identity.key;
        if let Some(&id) = self.model_index.get(&key) {
            return Ok((id, None));
        }
        if model.capacity == 0 || model.parts.is_empty() || model.bones > 65536 {
            return Err(Error::Invalid("model pool or joint count"));
        }
        let storage = limits.storage_cap();
        let next_slots = bounded::<GpuSlot>(
            u64::from(self.slots_count) + u64::from(model.capacity),
            storage,
            "instance table",
        )?;
        if model.faces > 1 << 16 {
            return Err(Error::Limit("face vertices"));
        }
        let mut vertices = model.parts.iter().flat_map(|part| part.vertices);
        if vertices.any(|vertex| vertex.face > model.faces) {
            return Err(Error::Invalid("face vertex number"));
        }
        let faces = face_rows(model.faces);
        let rows = u64::from(model.bones) + u64::from(faces);
        let next_bones = bounded::<GpuBone>(
            u64::from(self.bones_count) + rows * u64::from(model.capacity),
            storage,
            "bone table",
        )?;

        let mut skinned_verts = 0usize;
        let mut skinned_indices = 0usize;
        let mut static_verts = 0usize;
        let mut static_indices = 0usize;
        let mut terrain_verts = 0usize;
        let mut terrain_indices = 0usize;
        let mut added_buckets = 0usize;
        for part in model.parts {
            let mat_idx = part.material.get() as usize;
            if mat_idx >= self.materials.len()
                || part.near > 32768
                || part.far.is_some_and(|far| far <= part.near || far > 32768)
            {
                return Err(Error::Invalid("part material or LOD interval"));
            }
            if part.indices.is_empty()
                || !part.indices.len().is_multiple_of(3)
                || part
                    .indices
                    .iter()
                    .any(|&i| i as usize >= part.vertices.len())
            {
                return Err(Error::Invalid("triangle indices"));
            }
            let mat = self.materials.materials[mat_idx];
            match mat.surface {
                Surface::MultiBlend => {
                    terrain_verts = terrain_verts.saturating_add(part.vertices.len());
                    terrain_indices = terrain_indices.saturating_add(part.indices.len());
                }
                Surface::Water => {
                    static_verts = static_verts.saturating_add(part.vertices.len());
                    static_indices = static_indices.saturating_add(part.indices.len());
                }
                _ => {
                    skinned_verts = skinned_verts.saturating_add(part.vertices.len());
                    skinned_indices = skinned_indices.saturating_add(part.indices.len());
                }
            }
            added_buckets += 1 + usize::from(mat.casts_shadow);
        }
        GeometryArena::<GpuVertex>::validate_fit(skinned_verts, skinned_indices, limits)?;
        GeometryArena::<StaticVertex>::validate_fit(static_verts, static_indices, limits)?;
        GeometryArena::<TerrainVertex>::validate_fit(terrain_verts, terrain_indices, limits)?;

        let mut pool = Pool {
            first: self.slots_count,
            count: model.capacity,
            palette: self.bones_count,
            bones: model.bones,
            faces,
            extent: [0; 3],
            #[cfg(feature = "snapshot")]
            vertex_chunk: 0,
            #[cfg(feature = "snapshot")]
            vertices: [0, 0],
        };

        let mut packed_skinned = Vec::with_capacity(skinned_verts);
        let mut packed_static: Vec<(usize, Vec<StaticVertex>)> = Vec::new();
        let mut packed_terrain: Vec<(usize, Vec<TerrainVertex>)> = Vec::new();
        for (part_idx, part) in model.parts.iter().enumerate() {
            match self.materials.materials[part.material.get() as usize].surface {
                Surface::MultiBlend => {
                    let verts = part
                        .vertices
                        .iter()
                        .map(|v| pack_terrain_vertex(*v))
                        .collect::<Result<Vec<_>, _>>()?;
                    packed_terrain.push((part_idx, verts));
                }
                Surface::Water => {
                    let verts = part
                        .vertices
                        .iter()
                        .map(|v| pack_static_vertex(*v))
                        .collect::<Result<Vec<_>, _>>()?;
                    packed_static.push((part_idx, verts));
                }
                _ => {
                    for vertex in part.vertices {
                        packed_skinned.push(pack_vertex(*vertex, &mut pool)?);
                    }
                }
            }
        }

        let added_visible = (added_buckets as u64).saturating_mul(u64::from(model.capacity));
        self.check_budget_counts(added_buckets, added_visible, storage)?;

        let mut added_entries = Vec::with_capacity(added_buckets);
        if skinned_verts > 0 {
            let chunk_idx =
                self.skinned
                    .ensure_chunk(device, skinned_verts, skinned_indices, limits)?;
            let chunk = self.skinned.chunk_mut(chunk_idx);
            #[cfg(feature = "snapshot")]
            let start_vertices = chunk.vertices.len();
            let mut model_buckets: Vec<(GpuBucket, GpuDraw, u32, u16, u16)> = Vec::new();
            let mut vert_cursor = 0usize;
            for (part_idx, part) in model.parts.iter().enumerate() {
                let mat = self.materials.materials[part.material.get() as usize];
                if matches!(mat.surface, Surface::MultiBlend | Surface::Water) {
                    continue;
                }
                let base = chunk.vertices.len() as u32;
                let first_index = chunk.indices.len() as u32;
                let next_cursor = vert_cursor + part.vertices.len();
                chunk
                    .vertices
                    .extend_from_slice(&packed_skinned[vert_cursor..next_cursor]);
                vert_cursor = next_cursor;
                chunk
                    .indices
                    .extend(part.indices.iter().map(|index| index + base));
                let bucket = GpuBucket {
                    first: pool.first,
                    count: pool.count,
                    material: part.material.get(),
                    near_squared: u32::from(part.near).pow(2),
                    far_squared: part.far.map_or(u32::MAX, |far| u32::from(far).pow(2)),
                    ..Default::default()
                };
                let index_count = part.indices.len() as u32;
                if mat.blend == Blend::Opaque
                    && model_buckets
                        .last()
                        .is_some_and(|(b, _, _, _, _)| *b == bucket)
                {
                    model_buckets
                        .last_mut()
                        .expect("checked non-empty")
                        .1
                        .index_count += index_count;
                } else {
                    model_buckets.push((
                        bucket,
                        GpuDraw {
                            first_index,
                            index_count,
                            ..Default::default()
                        },
                        part_idx as u32,
                        part.near,
                        part.far.unwrap_or(u16::MAX),
                    ));
                }
            }
            #[cfg(feature = "snapshot")]
            {
                pool.vertex_chunk = chunk_idx;
                pool.vertices = [start_vertices as u32, skinned_verts as u32];
            }
            added_entries.extend(self.expand_entries(
                identity,
                0,
                VertexFamily::Skinned,
                false,
                chunk_idx,
                model_buckets.into_iter(),
            ));
        }

        for (part_idx, verts) in packed_static {
            let part = &model.parts[part_idx];
            let (chunk_idx, first_index, index_count) =
                self.static_geom
                    .append_part(device, &verts, part.indices, limits)?;
            let bucket = GpuBucket {
                first: pool.first,
                count: pool.count,
                material: part.material.get(),
                near_squared: u32::from(part.near).pow(2),
                far_squared: part.far.map_or(u32::MAX, |far| u32::from(far).pow(2)),
                ..Default::default()
            };
            added_entries.extend(self.expand_entries(
                identity,
                0,
                VertexFamily::Static,
                false,
                chunk_idx,
                std::iter::once((
                    bucket,
                    GpuDraw {
                        first_index,
                        index_count,
                        ..Default::default()
                    },
                    part_idx as u32,
                    part.near,
                    part.far.unwrap_or(u16::MAX),
                )),
            ));
        }
        for (part_idx, verts) in packed_terrain {
            let part = &model.parts[part_idx];
            let (chunk_idx, first_index, index_count) =
                self.terrain_geom
                    .append_part(device, &verts, part.indices, limits)?;
            let bucket = GpuBucket {
                first: pool.first,
                count: pool.count,
                material: part.material.get(),
                near_squared: u32::from(part.near).pow(2),
                far_squared: part.far.map_or(u32::MAX, |far| u32::from(far).pow(2)),
                ..Default::default()
            };
            added_entries.extend(self.expand_entries(
                identity,
                0,
                VertexFamily::Terrain,
                false,
                chunk_idx,
                std::iter::once((
                    bucket,
                    GpuDraw {
                        first_index,
                        index_count,
                        ..Default::default()
                    },
                    part_idx as u32,
                    part.near,
                    part.far.unwrap_or(u16::MAX),
                )),
            ));
        }

        let id = ModelId::new(self.pools.len() as u32);
        self.model_index.insert(key, id);
        self.pools.push(pool);
        self.slots_count = next_slots;
        self.bones_count = next_bones;
        self.entries.extend(added_entries);
        self.draws_dirty = true;
        Ok((id, Some(pool)))
    }

    pub(crate) fn hide_from_mirror(&mut self, key: ResidencyKey) {
        for entry in &mut self.entries {
            if entry.owner == key {
                entry.mirrored = false;
            }
        }
        self.draws_dirty = true;
    }

    /// Admit one static world chunk or hardware-instanced `StaticPropGroup` directly into
    /// `Static` (32 B) or `Terrain` (40 B) `<= 64 MiB` arenas without touching `Projection`.
    /// Main-world geometry (`main_world == true`) uses dedicated arenas so releasing the main
    /// world frees 100% of its vertex/index buffers even while offscreen scene worlds stay live.
    /// Returns `Ok((slot_range, newly_added))`.
    pub(crate) fn admit_world_group(
        &mut self,
        device: &Device,
        identity: Identity,
        parts: &[WorldPartInput<'_>],
        instance_count: u32,
        main_world: bool,
        limits: &Limits,
    ) -> Result<(Range<u32>, bool), Error> {
        let group_key = identity.key;
        if let Some(existing) = self.world_group_index.get(&group_key) {
            return Ok((existing.clone(), false));
        }
        if parts.is_empty() || instance_count == 0 {
            return Err(Error::Invalid("empty world group"));
        }
        let storage = limits.storage_cap();
        let new_slots_needed = self.peek_new_slots_needed(instance_count);
        let _ = bounded::<GpuSlot>(
            u64::from(self.slots_count) + u64::from(new_slots_needed),
            storage,
            "instance table",
        )?;

        let mut added_buckets = 0usize;
        for part in parts {
            let mat_idx = part.material.get() as usize;
            if mat_idx >= self.materials.len() {
                return Err(Error::Invalid("world part material"));
            }
            let vlen = match part.family {
                VertexFamily::Static => {
                    GeometryArena::<StaticVertex>::validate_fit(
                        part.static_verts.len(),
                        part.indices.len(),
                        limits,
                    )?;
                    part.static_verts.len()
                }
                VertexFamily::Terrain => {
                    GeometryArena::<TerrainVertex>::validate_fit(
                        part.terrain_verts.len(),
                        part.indices.len(),
                        limits,
                    )?;
                    part.terrain_verts.len()
                }
                VertexFamily::Skinned => return Err(Error::Invalid("skinned world chunk")),
            };
            if vlen == 0
                || part.indices.is_empty()
                || !part.indices.len().is_multiple_of(3)
                || part.indices.iter().any(|&i| i as usize >= vlen)
            {
                return Err(Error::Invalid("world part indices"));
            }
            let mat = self.materials.materials[mat_idx];
            added_buckets += 1 + usize::from(mat.casts_shadow);
        }

        let added_visible = (added_buckets as u64).saturating_mul(u64::from(instance_count));
        self.check_budget_counts(added_buckets, added_visible, storage)?;

        let slot_range = self.allocate_static_slots(instance_count, storage)?;
        let first = slot_range.start;
        let mut added_entries = Vec::with_capacity(added_buckets);
        for part in parts {
            let (chunk_idx, first_index, index_count) = match (part.family, main_world) {
                (VertexFamily::Static, false) => {
                    self.static_geom
                        .append_part(device, part.static_verts, part.indices, limits)?
                }
                (VertexFamily::Static, true) => self.main_world_static.append_part(
                    device,
                    part.static_verts,
                    part.indices,
                    limits,
                )?,
                (VertexFamily::Terrain, false) => self.terrain_geom.append_part(
                    device,
                    part.terrain_verts,
                    part.indices,
                    limits,
                )?,
                (VertexFamily::Terrain, true) => self.main_world_terrain.append_part(
                    device,
                    part.terrain_verts,
                    part.indices,
                    limits,
                )?,
                (VertexFamily::Skinned, _) => unreachable!(),
            };
            let bucket = GpuBucket {
                first,
                count: instance_count,
                material: part.material.get(),
                near_squared: 0,
                far_squared: u32::MAX,
                ..Default::default()
            };
            let draw = GpuDraw {
                first_index,
                index_count,
                ..Default::default()
            };
            added_entries.extend(self.expand_entries(
                identity,
                part.layer,
                part.family,
                main_world,
                chunk_idx,
                std::iter::once((bucket, draw, part.part_idx, 0, u16::MAX)),
            ));
        }

        self.world_group_index.insert(group_key, slot_range.clone());
        self.entries.extend(added_entries);
        self.draws_dirty = true;
        Ok((slot_range, true))
    }

    /// Release a previously admitted set of static world groups (e.g. on retarget, cancel,
    /// budget failure, or map switch) without tearing down the `Renderer`, overlay pages,
    /// or offscreen scene-panel worlds. Frees dedicated main-world geometry arenas and
    /// returns reclaimed slot ranges to the coalesced free-list / tail.
    pub(crate) fn release_world_groups(
        &mut self,
        groups: &[ResidencyKey],
    ) -> (Vec<Range<u32>>, u32) {
        let mut removed_keys = BTreeSet::new();
        let mut removed_ranges = Vec::new();
        for &key in groups {
            if let Some(range) = self.world_group_index.remove(&key) {
                removed_keys.insert(key);
                removed_ranges.push(range);
            }
        }
        if removed_keys.is_empty() {
            return (Vec::new(), self.slots_count);
        }
        self.entries
            .retain(|entry| !removed_keys.contains(&entry.owner));
        self.draws_dirty = true;
        if !self
            .entries
            .iter()
            .any(|e| e.main_world && e.vertex_family == VertexFamily::Terrain)
        {
            self.main_world_terrain.clear();
        }
        if !self
            .entries
            .iter()
            .any(|e| e.main_world && e.vertex_family == VertexFamily::Static)
        {
            self.main_world_static.clear();
        }
        if !self
            .entries
            .iter()
            .any(|e| !e.main_world && e.vertex_family == VertexFamily::Terrain)
        {
            self.terrain_geom.clear();
        }
        if !self
            .entries
            .iter()
            .any(|e| !e.main_world && e.vertex_family == VertexFamily::Static)
        {
            self.static_geom.clear();
        }
        self.free_slot_ranges.extend(removed_ranges.iter().cloned());
        self.free_slot_ranges.sort_by_key(|r| r.start);
        let mut merged: Vec<Range<u32>> = Vec::with_capacity(self.free_slot_ranges.len());
        for range in self.free_slot_ranges.drain(..) {
            if let Some(last) = merged.last_mut()
                && last.end >= range.start
            {
                last.end = last.end.max(range.end);
            } else if range.start < range.end {
                merged.push(range);
            }
        }
        while let Some(last) = merged.last() {
            if last.end == self.slots_count {
                self.slots_count = last.start;
                merged.pop();
            } else {
                break;
            }
        }
        self.free_slot_ranges = merged;
        (removed_ranges, self.slots_count)
    }

    fn expand_entries(
        &self,
        owner: Identity,
        layer: u16,
        family: VertexFamily,
        main_world: bool,
        chunk_index: u16,
        buckets: impl Iterator<Item = (GpuBucket, GpuDraw, u32, u16, u16)>,
    ) -> Vec<DrawEntry> {
        let mut added = Vec::new();
        for (bucket, draw, part_idx, near, far) in buckets {
            let mat = self.materials.materials[bucket.material as usize];
            let material = self.materials.orders[bucket.material as usize];
            if mat.casts_shadow {
                added.push(DrawEntry {
                    key: ResidentDrawKey {
                        stage: Stage::Shadow as u8,
                        layer: 0,
                        pipeline: (true, mat.blend as u8, mat.double_sided, family as u8),
                        material,
                        model: owner.order,
                        part: part_idx,
                        near,
                        far,
                    },
                    owner: owner.key,
                    vertex_family: family,
                    main_world,
                    mirrored: false,
                    chunk_index,
                    bucket: GpuBucket {
                        plane_base: 6,
                        ..bucket
                    },
                    draw,
                });
            }
            let stage = if mat.surface == Surface::Water {
                Stage::Water
            } else if mat.blend == Blend::Opaque {
                Stage::Opaque
            } else {
                Stage::Transparent
            };
            added.push(DrawEntry {
                key: ResidentDrawKey {
                    stage: stage as u8,
                    layer: if stage == Stage::Transparent {
                        layer
                    } else {
                        0
                    },
                    pipeline: (false, mat.blend as u8, mat.double_sided, family as u8),
                    material,
                    model: owner.order,
                    part: part_idx,
                    near,
                    far,
                },
                owner: owner.key,
                vertex_family: family,
                main_world,
                mirrored: stage == Stage::Opaque,
                chunk_index,
                bucket: GpuBucket {
                    plane_base: 0,
                    ..bucket
                },
                draw,
            });
        }
        added
    }

    fn check_budget_counts(
        &self,
        added_buckets: usize,
        added_visible: u64,
        storage: u64,
    ) -> Result<(), Error> {
        if self.entries.len() + added_buckets > MAX_DRAWS {
            return Err(Error::DrawBudget("surface draw buckets"));
        }
        let existing_visible = self.entries.iter().fold(0_u64, |acc, e| {
            acc.saturating_add(u64::from(e.bucket.count))
        });
        bounded::<[u32; 2]>(
            existing_visible.saturating_add(added_visible),
            storage,
            "visible instances",
        )?;
        Ok(())
    }

    /// Sort all resident draw entries by canonical `ResidentDrawKey` and recompute stage ranges.
    pub(crate) fn rebuild_sorted_draws(&mut self, limits: &Limits) -> Result<(), Error> {
        self.entries.sort_by_key(|e| e.key);
        self.buckets.clear();
        self.draws.clear();
        self.buckets.reserve(self.entries.len());
        self.draws.reserve(self.entries.len());
        self.shadows = 0;
        self.opaque_end = 0;
        self.transparent_start = 0;
        self.water = None;
        let mut visible = 0u32;
        let storage = limits.storage_cap();
        for entry in &self.entries {
            let idx = self.buckets.len();
            if entry.key.stage == Stage::Shadow as u8 {
                self.shadows = idx + 1;
                self.opaque_end = idx + 1;
                self.transparent_start = idx + 1;
            } else if entry.key.stage == Stage::Opaque as u8 {
                self.opaque_end = idx + 1;
                self.transparent_start = idx + 1;
            } else if entry.key.stage == Stage::Water as u8 {
                if self.water.is_none() {
                    self.water = Some(idx);
                }
                self.transparent_start = idx + 1;
            }
            let mut bucket = entry.bucket;
            bucket.output = visible;
            visible = bounded::<[u32; 2]>(
                u64::from(visible) + u64::from(bucket.count),
                storage,
                "visible instances",
            )?;
            self.buckets.push(bucket);
            self.draws.push(entry.draw);
        }
        self.visible_count = visible;
        self.draws_dirty = false;
        Ok(())
    }

    /// Flush appended geometry chunks and material buffers directly to GPU buffers.
    /// Returns `true` if the material buffer was reallocated (requiring `Surface0` rebind).
    pub(crate) fn flush_gpu(&mut self, device: &Device, queue: &Queue, limits: &Limits) -> bool {
        let materials_rebound = self.materials.flush(device, queue, limits);
        self.skinned.flush(device, queue, limits);
        self.static_geom.flush(device, queue, limits);
        self.terrain_geom.flush(device, queue, limits);
        self.main_world_static.flush(device, queue, limits);
        self.main_world_terrain.flush(device, queue, limits);
        materials_rebound
    }

    /// Monotonic fallback key preserving declaration order for synthetic unnamed `Scene`s.
    pub(crate) fn ordinal_key(tag: u8, idx: usize) -> ResidencyKey {
        let mut bytes = [0u8; 32];
        bytes[0] = tag;
        bytes[24..32].copy_from_slice(&(idx as u64).to_be_bytes());
        ResidencyKey(bytes)
    }
}

/// Remap every local `PageId` and `CubePageId` inside `material` into resident IDs.
#[must_use]
pub(crate) fn remap_material_pages(
    mut material: Material,
    page_map: &[PageId],
    cube_map: &[CubePageId],
) -> Material {
    let map_img = |img: Image| Image {
        page: page_map[img.page.get() as usize],
        layer: img.layer,
    };
    let map_cube = |id: CubePageId| cube_map[id.get() as usize];
    material.color = map_img(material.color);
    material.normal = material.normal.map(|(img, pack)| (map_img(img), pack));
    material.masks = material.masks.map(|m| m.map(map_img));
    material.scroll_mask = material.scroll_mask.map(map_img);
    material.fresnel = material.fresnel.map(map_img);
    material.diffuse_warp = material.diffuse_warp.map(map_img);
    material.detail = material.detail.map(map_img);
    material.cube_map_exterior = material.cube_map_exterior.map(map_cube);
    material.cube_map_interior = material.cube_map_interior.map(map_cube);
    if let Some(ref mut layers) = material.terrain {
        for layer in layers.iter_mut() {
            layer.color = map_img(layer.color);
            layer.normal = layer.normal.map(|(img, pack)| (map_img(img), pack));
            layer.specular = layer.specular.map(map_img);
        }
    }
    material
}

/// Simulate exact first-fit contiguous static-slot placement across `free_ranges` so the
/// world-admission precheck never under-estimates slot demand under fragmentation.
fn simulate_static_slot_tail(
    slots_count: u32,
    free_ranges: &[Range<u32>],
    group_slots: &[u32],
) -> u64 {
    let mut free = free_ranges.to_vec();
    let mut tail = u64::from(slots_count);
    for &count in group_slots {
        if count == 0 {
            continue;
        }
        if let Some(pos) = free
            .iter()
            .position(|r| r.end.saturating_sub(r.start) >= count)
        {
            free[pos].start += count;
            if free[pos].start == free[pos].end {
                free.remove(pos);
            }
        } else {
            tail = tail.saturating_add(u64::from(count));
        }
    }
    tail
}

#[cfg(test)]
mod tests {
    use super::simulate_static_slot_tail;

    #[test]
    fn contiguous_slot_precheck_accounts_for_fragmentation() {
        // Two non-adjacent 1-slot holes cannot satisfy a single 2-slot contiguous group.
        let free = [2..3, 5..6];
        assert_eq!(simulate_static_slot_tail(10, &free, &[2]), 12);
        // Two separate 1-slot groups DO fit into the two 1-slot holes with zero tail growth.
        assert_eq!(simulate_static_slot_tail(10, &free, &[1, 1]), 10);
        // One 2-slot group fits inside a 3-slot hole, leaving 1 slot for a subsequent 1-slot group.
        let bigger = 2..5;
        assert_eq!(
            simulate_static_slot_tail(10, std::slice::from_ref(&bigger), &[2, 1]),
            10
        );
        assert_eq!(
            simulate_static_slot_tail(10, std::slice::from_ref(&bigger), &[2, 2]),
            12
        );
    }
}
