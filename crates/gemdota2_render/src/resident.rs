//! Incremental 3D GPU residency (`Resident`, `GeometryArena`, `MaterialTable`, and
//! resize-only `ViewState`) decoupled from `RenderDevice` pipeline lifetime.
//!
//! All pages, materials, models, and cooked world chunks are admitted by content-addressed
//! BLAKE3 `ResidencyKey`, and their rows go to others once they are let go of. Geometry is partitioned into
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
    ranges::Ranges,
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

impl DrawEntry {
    /// Puts it under what effects lay on the ground, if one sees through it.
    fn lay(&mut self) {
        if self.key.stage == Stage::Transparent as u8 {
            self.key.stage = Stage::Laid as u8;
        }
    }
}

/// Rows of a table on the CPU, their copy on the GPU, and which of them are still to go there.
struct Column<T: bytemuck::Pod> {
    rows: Vec<T>,
    ranges: Ranges,
    buffer: Buffer,
    label: &'static str,
    usage: U,
    dirty: Vec<Range<u32>>,
}

impl<T: bytemuck::Pod> Column<T> {
    const LEAST_ROWS: usize = 64;

    fn new(device: &Device, label: &'static str, usage: U) -> Self {
        Self {
            rows: Vec::new(),
            ranges: Ranges::default(),
            buffer: Self::buffer(device, label, usage, Self::LEAST_ROWS),
            label,
            usage,
            dirty: Vec::new(),
        }
    }

    fn buffer(device: &Device, label: &'static str, usage: U, rows: usize) -> Buffer {
        device.create_buffer(&wgpu::BufferDescriptor {
            label: Some(label),
            size: (rows * size_of::<T>()) as u64,
            usage,
            mapped_at_creation: false,
        })
    }

    const fn most(chunk_bytes: u64) -> u64 {
        chunk_bytes / size_of::<T>() as u64
    }

    fn fits(&self, count: usize, chunk_bytes: u64) -> bool {
        u32::try_from(count).is_ok_and(|n| self.ranges.end_with(n) <= Self::most(chunk_bytes))
    }

    /// Room for `count` rows in a row, which [`Self::fits`].
    fn take(&mut self, count: usize) -> Range<u32> {
        let taken = self.ranges.take(count as u32).expect("rows that fit");
        let end = self.ranges.end() as usize;
        if end > self.rows.len() {
            self.rows.resize(end, T::zeroed());
        }
        self.dirty.push(taken.clone());
        taken
    }

    fn give(&mut self, rows: Range<u32>) {
        self.ranges.give(rows);
        let end = self.ranges.end();
        self.rows.truncate(end as usize);
        for dirty in &mut self.dirty {
            dirty.end = dirty.end.min(end);
        }
    }

    fn bytes(&self) -> u64 {
        u64::from(self.ranges.taken()) * size_of::<T>() as u64
    }

    fn flush(&mut self, device: &Device, queue: &Queue, chunk_bytes: u64) {
        if self.rows.len() * size_of::<T>() > self.buffer.size() as usize {
            let most = (Self::most(chunk_bytes) as usize).max(Self::LEAST_ROWS);
            let rows = self.rows.len().next_power_of_two().max(Self::LEAST_ROWS);
            self.buffer = Self::buffer(device, self.label, self.usage, rows.min(most));
            self.dirty.clear();
            queue.write_buffer(&self.buffer, 0, bytemuck::cast_slice(&self.rows));
            return;
        }
        for rows in self.dirty.drain(..).filter(|rows| !rows.is_empty()) {
            let offset = u64::from(rows.start) * size_of::<T>() as u64;
            let rows = &self.rows[rows.start as usize..rows.end as usize];
            queue.write_buffer(&self.buffer, offset, bytemuck::cast_slice(rows));
        }
    }
}

/// One `<= 64 MiB` vertex + index buffer pair for a single `VertexFamily`.
pub(crate) struct GeometryChunk<V: bytemuck::Pod> {
    vertices: Column<V>,
    indices: Column<u32>,
}

/// The rows a part of something takes in a chunk of an arena.
#[derive(Clone, Debug)]
pub(crate) struct GeometrySpan {
    chunk: u16,
    vertices: Range<u32>,
    indices: Range<u32>,
}

/// Multi-buffer `<= 64 MiB` geometry chunk arena for one `VertexFamily`.
pub(crate) struct GeometryArena<V: bytemuck::Pod> {
    chunks: Vec<GeometryChunk<V>>,
    label_v: &'static str,
    label_i: &'static str,
    vertex_usage: U,
}

impl GeometrySpan {
    /// Draws all of it.
    fn draw(&self) -> GpuDraw {
        GpuDraw {
            first_index: self.indices.start,
            index_count: self.indices.len() as u32,
            ..Default::default()
        }
    }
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
        if vertex_count as u64 > Column::<V>::most(cap)
            || index_count as u64 > Column::<u32>::most(cap)
        {
            return Err(Error::Limit("geometry chunk exceeds 64 MiB"));
        }
        Ok(())
    }

    fn new_chunk(&self, device: &Device) -> GeometryChunk<V> {
        GeometryChunk {
            vertices: Column::new(device, self.label_v, self.vertex_usage),
            indices: Column::new(device, self.label_i, U::INDEX | U::COPY_DST),
        }
    }

    /// Room for so many vertices and indices in one chunk, in a new one if no other has it.
    pub(crate) fn take(
        &mut self,
        device: &Device,
        vertex_count: usize,
        index_count: usize,
        limits: &Limits,
    ) -> Result<GeometrySpan, Error> {
        Self::validate_fit(vertex_count, index_count, limits)?;
        let cap = Self::chunk_cap(limits);
        let has_room = |chunk: &GeometryChunk<V>| {
            chunk.vertices.fits(vertex_count, cap) && chunk.indices.fits(index_count, cap)
        };
        let index = match self.chunks.iter().position(has_room) {
            Some(index) => index,
            None if self.chunks.len() >= usize::from(u16::MAX) => {
                return Err(Error::Limit("geometry chunk count"));
            }
            None => {
                self.chunks.push(self.new_chunk(device));
                self.chunks.len() - 1
            }
        };
        let chunk = &mut self.chunks[index];
        Ok(GeometrySpan {
            chunk: index as u16,
            vertices: chunk.vertices.take(vertex_count),
            indices: chunk.indices.take(index_count),
        })
    }

    /// Give back what was taken. A chunk that nothing is in any more gives its buffers back as well.
    pub(crate) fn give(&mut self, device: &Device, span: &GeometrySpan) {
        let chunk = &mut self.chunks[usize::from(span.chunk)];
        chunk.vertices.give(span.vertices.clone());
        chunk.indices.give(span.indices.clone());
        if chunk.vertices.ranges.end() == 0 {
            let empty = self.new_chunk(device);
            self.chunks[usize::from(span.chunk)] = empty;
        }
        while self
            .chunks
            .pop_if(|last| last.vertices.ranges.end() == 0)
            .is_some()
        {}
    }

    pub(crate) fn append_part(
        &mut self,
        device: &Device,
        verts: &[V],
        indices: &[u32],
        limits: &Limits,
    ) -> Result<GeometrySpan, Error> {
        let span = self.take(device, verts.len(), indices.len(), limits)?;
        self.write(&span, [0, 0], verts, indices);
        Ok(span)
    }

    /// Put a part into `span`, from this vertex and this index of it on. Returns the first index.
    fn write(
        &mut self,
        span: &GeometrySpan,
        [vertex, index]: [usize; 2],
        verts: &[V],
        indices: &[u32],
    ) -> u32 {
        let chunk = &mut self.chunks[usize::from(span.chunk)];
        let base = span.vertices.start as usize + vertex;
        let first = span.indices.start as usize + index;
        chunk.vertices.rows[base..base + verts.len()].copy_from_slice(verts);
        let rows = &mut chunk.indices.rows[first..first + indices.len()];
        for (row, index) in rows.iter_mut().zip(indices) {
            *row = index + base as u32;
        }
        first as u32
    }

    pub(crate) fn buffers(&self, chunk: u16) -> (&Buffer, &Buffer) {
        let chunk = &self.chunks[usize::from(chunk)];
        (&chunk.vertices.buffer, &chunk.indices.buffer)
    }

    pub(crate) fn vertex_used_bytes(&self) -> u64 {
        self.chunks.iter().map(|chunk| chunk.vertices.bytes()).sum()
    }

    pub(crate) fn index_used_bytes(&self) -> u64 {
        self.chunks.iter().map(|chunk| chunk.indices.bytes()).sum()
    }

    pub(crate) fn max_buffer_bytes(&self) -> u64 {
        let chunks = self.chunks.iter();
        let sizes = chunks.flat_map(|c| [c.vertices.buffer.size(), c.indices.buffer.size()]);
        sizes.max().unwrap_or(0)
    }

    pub(crate) fn flush(&mut self, device: &Device, queue: &Queue, limits: &Limits) {
        let cap = Self::chunk_cap(limits);
        for chunk in &mut self.chunks {
            chunk.vertices.flush(device, queue, cap);
            chunk.indices.flush(device, queue, cap);
        }
    }
}

/// Content-addressed GPU material storage table and per-material `Surface1` bind groups.
pub(crate) struct MaterialTable {
    index: BTreeMap<ResidencyKey, MaterialId>,
    /// The rows of those that are gone.
    free: Vec<MaterialId>,
    pub(crate) materials: Vec<Material>,
    /// Where each is among the others drawn.
    pub(crate) orders: Vec<ResidencyKey>,
    pub(crate) gpu: Vec<GpuMaterial>,
    /// None of those that are gone.
    pub(crate) bind_groups: Vec<Option<wgpu::BindGroup>>,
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
            free: Vec::new(),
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
        let id = match self.free.pop() {
            Some(id) => {
                let row = id.get() as usize;
                self.materials[row] = material;
                self.orders[row] = identity.order;
                self.gpu[row] = gpu_mat;
                self.bind_groups[row] = Some(bind_group);
                self.dirty_from = self.dirty_from.min(row);
                id
            }
            None => {
                self.materials.push(material);
                self.orders.push(identity.order);
                self.gpu.push(gpu_mat);
                self.bind_groups.push(Some(bind_group));
                MaterialId::new(self.materials.len() as u32 - 1)
            }
        };
        self.index.insert(key, id);
        Ok((id, true))
    }

    /// Let go of all but those `kept`. Returns how many went.
    fn retain(&mut self, kept: &BTreeSet<u32>) -> usize {
        let before = self.index.len();
        let Self {
            index,
            free,
            bind_groups,
            ..
        } = self;
        index.retain(|_, id| {
            let stays = kept.contains(&id.get());
            if !stays {
                bind_groups[id.get() as usize] = None;
                free.push(*id);
            }
            stays
        });
        before - self.index.len()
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

    /// Whether the world of the match is lit or veiled by this picture.
    pub fn uses(&self, view: &TextureView) -> bool {
        let used = [
            &self.sky_cube,
            &self.cloud_texture,
            &self.hf_tex0,
            &self.hf_tex1,
            &self.fog_opacity,
            &self.hf_flow,
            &self.fow_clouds,
        ];
        used.contains(&view)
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

/// The rows of a model or a piece of the world, for whoever comes once it is gone.
struct Holding {
    slots: Range<u32>,
    palettes: Range<u32>,
    geometry: Vec<(VertexFamily, bool, GeometrySpan)>,
}

/// What has to stay when the rest is let go of. The world and what is drawn with it stay by themselves.
#[derive(Clone, Debug, Default)]
pub struct Kept {
    pub models: BTreeSet<ModelId>,
    /// The pages that something else than materials draws with, such as particles.
    pub pages: BTreeSet<PageId>,
}

/// Content-addressed 3D GPU residency arena owned per active match/viewer session. It grows as things
/// are asked for, and gives back the room of what is let go of.
pub(crate) struct Resident {
    page_index: BTreeMap<ResidencyKey, PageId>,
    free_pages: Vec<PageId>,
    pub(crate) page_views: Vec<TextureView>,
    pub(crate) page_metas: Vec<PageMeta>,
    pub(crate) page_sheets: Vec<Option<(Buffer, u32)>>,
    /// What each page takes, with its sheet.
    page_sizes: Vec<u64>,
    pub(crate) default_sheet_rects: Buffer,
    cube_index: BTreeMap<ResidencyKey, CubePageId>,
    free_cubes: Vec<CubePageId>,
    pub(crate) cube_views: Vec<TextureView>,
    cube_sizes: Vec<u64>,
    pub(crate) materials: MaterialTable,
    model_index: BTreeMap<ResidencyKey, ModelId>,
    free_models: Vec<ModelId>,
    holdings: BTreeMap<ResidencyKey, Holding>,
    pub(crate) pools: Vec<Pool>,
    slots: Ranges,
    palettes: Ranges,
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
    /// Where all that is seen through begins.
    pub(crate) transparent_start: usize,
    /// Where of that what lies over the decals begins.
    pub(crate) over_decals: usize,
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
            free_pages: Vec::new(),
            page_views: Vec::new(),
            page_metas: Vec::new(),
            page_sheets: Vec::new(),
            page_sizes: Vec::new(),
            default_sheet_rects,
            cube_index: BTreeMap::new(),
            free_cubes: Vec::new(),
            cube_views: Vec::new(),
            cube_sizes: Vec::new(),
            materials: MaterialTable::new(device, 16),
            model_index: BTreeMap::new(),
            free_models: Vec::new(),
            holdings: BTreeMap::new(),
            pools: Vec::new(),
            slots: Ranges::default(),
            palettes: Ranges::default(),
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
            over_decals: 0,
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

    /// How many pieces of a world there are.
    #[must_use]
    pub fn world_group_count(&self) -> usize {
        self.holdings.len() - self.model_index.len()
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
        self.holdings.contains_key(&key)
    }

    #[must_use]
    pub fn model_count(&self) -> usize {
        self.model_index.len()
    }

    pub(crate) fn model_geometry_bytes(&self, key: ResidencyKey) -> u64 {
        let Some(holding) = self.holdings.get(&key) else {
            return 0;
        };
        holding
            .geometry
            .iter()
            .fold(0_u64, |acc, (family, _, span)| {
                let v_size = match family {
                    VertexFamily::Skinned => size_of::<GpuVertex>() as u64,
                    VertexFamily::Static => size_of::<StaticVertex>() as u64,
                    VertexFamily::Terrain => size_of::<TerrainVertex>() as u64,
                };
                let v = (span.vertices.len() as u64).saturating_mul(v_size);
                let i = (span.indices.len() as u64).saturating_mul(size_of::<u32>() as u64);
                acc.saturating_add(v).saturating_add(i)
            })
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
        let mut slots = self.slots.clone();
        let fits = added_group_slots
            .iter()
            .all(|&count| slots.take(count).is_some());
        if !fits {
            return Err(Error::Limit("instance table"));
        }
        let _ = bounded::<GpuSlot>(u64::from(slots.end()), storage, "instance table")?;
        self.check_budget_counts(added_buckets, added_visible, storage)
    }

    #[must_use]
    pub fn slot_count(&self) -> u32 {
        self.slots.end()
    }

    /// How many rows the bone table has to have.
    #[must_use]
    pub fn bone_count(&self) -> u32 {
        self.palettes.end()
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

    /// What all geometry and the rows of all instances and palettes take.
    #[must_use]
    pub fn table_bytes(&self) -> u64 {
        self.vertex_used_bytes()
            .saturating_add(self.index_used_bytes())
            .saturating_add(u64::from(self.slots.taken()) * size_of::<GpuSlot>() as u64)
            .saturating_add(u64::from(self.palettes.taken()) * size_of::<GpuBone>() as u64)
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
            (VertexFamily::Skinned, _) => self.skinned.buffers(chunk),
            (VertexFamily::Static, false) => self.static_geom.buffers(chunk),
            (VertexFamily::Static, true) => self.main_world_static.buffers(chunk),
            (VertexFamily::Terrain, false) => self.terrain_geom.buffers(chunk),
            (VertexFamily::Terrain, true) => self.main_world_terrain.buffers(chunk),
        }
    }

    /// Rows for `count` instances in a row.
    fn take_slots(&mut self, count: u32, storage: u64) -> Result<Range<u32>, Error> {
        let _ = bounded::<GpuSlot>(self.slots.end_with(count), storage, "instance table")?;
        self.slots.take(count).ok_or(Error::Limit("instance table"))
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
        let reused = self.free_pages.last().copied();
        let id = reused.unwrap_or(PageId::new(self.page_views.len() as u32));
        texture::validate_page(page, id, rd.device(), limits)?;
        let view = rd.upload_cached_world_page(cache_key.or(Some(key)), page);
        let (meta, bytes) = (PageMeta::from_page(page), page.data.len() as u64);
        if self.free_pages.pop().is_some() {
            let row = id.get() as usize;
            self.page_views[row] = view;
            self.page_metas[row] = meta;
            self.page_sizes[row] = bytes;
        } else {
            self.page_views.push(view);
            self.page_metas.push(meta);
            self.page_sheets.push(None);
            self.page_sizes.push(bytes);
        }
        self.page_index.insert(key, id);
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
        self.page_sizes[page.get() as usize] += added;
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
        let view = rd.upload_cached_cube_page(cache_key.or(Some(key)), page);
        let bytes = page.data.len() as u64;
        let id = match self.free_cubes.pop() {
            Some(id) => {
                self.cube_views[id.get() as usize] = view;
                self.cube_sizes[id.get() as usize] = bytes;
                id
            }
            None => {
                self.cube_views.push(view);
                self.cube_sizes.push(bytes);
                CubePageId::new(self.cube_views.len() as u32 - 1)
            }
        };
        self.cube_index.insert(key, id);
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

    /// Admit one skinned actor/wearable model by canonical `ResidencyKey` into a `<= 64 MiB`
    /// `Skinned` geometry chunk.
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
        let _ = bounded::<GpuSlot>(
            self.slots.end_with(model.capacity),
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
        let rows = bounded::<GpuBone>(rows * u64::from(model.capacity), storage, "bone table")?;
        let _ = bounded::<GpuBone>(self.palettes.end_with(rows), storage, "bone table")?;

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
            count: model.capacity,
            bones: model.bones,
            faces,
            ..Pool::GONE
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
        let mut geometry = Vec::new();
        pool.first = self.slots.take(model.capacity).expect("checked").start;
        pool.palette = self.palettes.take(rows).expect("checked").start;
        if skinned_verts > 0 {
            let span = self
                .skinned
                .take(device, skinned_verts, skinned_indices, limits)?;
            let mut index_cursor = 0usize;
            let mut model_buckets: Vec<(GpuBucket, GpuDraw, u32, u16, u16)> = Vec::new();
            let mut vert_cursor = 0usize;
            for (part_idx, part) in model.parts.iter().enumerate() {
                let mat = self.materials.materials[part.material.get() as usize];
                if matches!(mat.surface, Surface::MultiBlend | Surface::Water) {
                    continue;
                }
                let next_cursor = vert_cursor + part.vertices.len();
                let first_index = self.skinned.write(
                    &span,
                    [vert_cursor, index_cursor],
                    &packed_skinned[vert_cursor..next_cursor],
                    part.indices,
                );
                vert_cursor = next_cursor;
                index_cursor += part.indices.len();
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
                pool.vertex_chunk = span.chunk;
                pool.vertices = [span.vertices.start, skinned_verts as u32];
            }
            added_entries.extend(self.expand_entries(
                identity,
                0,
                VertexFamily::Skinned,
                false,
                span.chunk,
                model_buckets.into_iter(),
            ));
            geometry.push((VertexFamily::Skinned, false, span));
        }

        for (part_idx, verts) in packed_static {
            let part = &model.parts[part_idx];
            let span = self
                .static_geom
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
                span.chunk,
                std::iter::once((
                    bucket,
                    span.draw(),
                    part_idx as u32,
                    part.near,
                    part.far.unwrap_or(u16::MAX),
                )),
            ));
            geometry.push((VertexFamily::Static, false, span));
        }
        for (part_idx, verts) in packed_terrain {
            let part = &model.parts[part_idx];
            let span = self
                .terrain_geom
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
                span.chunk,
                std::iter::once((
                    bucket,
                    span.draw(),
                    part_idx as u32,
                    part.near,
                    part.far.unwrap_or(u16::MAX),
                )),
            ));
            geometry.push((VertexFamily::Terrain, false, span));
        }

        let id = match self.free_models.pop() {
            Some(id) => {
                self.pools[id.get() as usize] = pool;
                id
            }
            None => {
                self.pools.push(pool);
                ModelId::new(self.pools.len() as u32 - 1)
            }
        };
        self.model_index.insert(key, id);
        let holding = Holding {
            slots: pool.slots(),
            palettes: pool.palettes(),
            geometry,
        };
        self.holdings.insert(key, holding);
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

    pub(crate) fn lay_under_decals(&mut self, key: ResidencyKey) {
        // What hides the ground hides them as well: a Sun Strike of build 7029 scorches the ground
        // about its crater and not the crater.
        let adds_light = |entry: &&mut DrawEntry| entry.key.pipeline.1 == Blend::Additive as u8;
        let own = self.entries.iter_mut().filter(|entry| entry.owner == key);
        own.filter(adds_light).for_each(DrawEntry::lay);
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
        if let Some(existing) = self.holdings.get(&group_key) {
            return Ok((existing.slots.clone(), false));
        }
        if parts.is_empty() || instance_count == 0 {
            return Err(Error::Invalid("empty world group"));
        }
        let storage = limits.storage_cap();
        let _ = bounded::<GpuSlot>(
            self.slots.end_with(instance_count),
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

        let slot_range = self.take_slots(instance_count, storage)?;
        let first = slot_range.start;
        let mut added_entries = Vec::with_capacity(added_buckets);
        let mut geometry = Vec::with_capacity(parts.len());
        for part in parts {
            let span = match part.family {
                VertexFamily::Static => {
                    let arena = if main_world {
                        &mut self.main_world_static
                    } else {
                        &mut self.static_geom
                    };
                    arena.append_part(device, part.static_verts, part.indices, limits)?
                }
                VertexFamily::Terrain => {
                    let arena = if main_world {
                        &mut self.main_world_terrain
                    } else {
                        &mut self.terrain_geom
                    };
                    arena.append_part(device, part.terrain_verts, part.indices, limits)?
                }
                VertexFamily::Skinned => unreachable!(),
            };
            let bucket = GpuBucket {
                first,
                count: instance_count,
                material: part.material.get(),
                near_squared: 0,
                far_squared: u32::MAX,
                ..Default::default()
            };
            added_entries.extend(self.expand_entries(
                identity,
                part.layer,
                part.family,
                main_world,
                span.chunk,
                std::iter::once((bucket, span.draw(), part.part_idx, 0, u16::MAX)),
            ));
            geometry.push((part.family, main_world, span));
        }
        added_entries.iter_mut().for_each(DrawEntry::lay);

        let holding = Holding {
            slots: slot_range.clone(),
            palettes: 0..0,
            geometry,
        };
        self.holdings.insert(group_key, holding);
        self.entries.extend(added_entries);
        self.draws_dirty = true;
        Ok((slot_range, true))
    }

    /// Let go of models or pieces of a world, and give back the rows of the instance table they had.
    fn release(&mut self, device: &Device, owners: &BTreeSet<ResidencyKey>) -> Vec<Range<u32>> {
        let mut slots = Vec::new();
        for owner in owners {
            let Some(holding) = self.holdings.remove(owner) else {
                continue;
            };
            for (family, main_world, span) in &holding.geometry {
                match (family, main_world) {
                    (VertexFamily::Skinned, _) => self.skinned.give(device, span),
                    (VertexFamily::Static, false) => self.static_geom.give(device, span),
                    (VertexFamily::Static, true) => self.main_world_static.give(device, span),
                    (VertexFamily::Terrain, false) => self.terrain_geom.give(device, span),
                    (VertexFamily::Terrain, true) => self.main_world_terrain.give(device, span),
                }
            }
            self.slots.give(holding.slots.clone());
            self.palettes.give(holding.palettes);
            slots.push(holding.slots);
        }
        if !slots.is_empty() {
            self.entries.retain(|entry| !owners.contains(&entry.owner));
            self.draws_dirty = true;
        }
        slots
    }

    /// Release a previously admitted set of static world groups (e.g. on retarget, cancel,
    /// budget failure, or map switch) without tearing down the `Renderer`, overlay pages,
    /// or offscreen scene-panel worlds. Returns the rows of the instance table they had.
    pub(crate) fn release_world_groups(
        &mut self,
        device: &Device,
        groups: &[ResidencyKey],
    ) -> Vec<Range<u32>> {
        self.release(device, &groups.iter().copied().collect())
    }

    /// Let go of every model that is not among those `kept`. Returns them with the pools they had.
    pub(crate) fn release_models(
        &mut self,
        device: &Device,
        kept: &BTreeSet<ModelId>,
    ) -> Vec<(ModelId, Pool)> {
        let gone = self.model_index.iter().filter(|(_, id)| !kept.contains(id));
        let gone: BTreeMap<ResidencyKey, ModelId> = gone.map(|(&key, &id)| (key, id)).collect();
        if gone.is_empty() {
            return Vec::new();
        }
        let _ = self.release(device, &gone.keys().copied().collect());
        self.model_index.retain(|key, _| !gone.contains_key(key));
        let pools = gone.into_values().map(|id| {
            self.free_models.push(id);
            let pool = &mut self.pools[id.get() as usize];
            (id, std::mem::replace(pool, Pool::GONE))
        });
        pools.collect()
    }

    /// Replace the single skinned geometry part of an already-resident model in place, giving back
    /// its previous vertex/index ranges before allocating the new ones so moving procedural meshes
    /// hold a fixed pool, draw bucket, and bounded GPU footprint.
    pub(crate) fn update_skinned_model(
        &mut self,
        device: &Device,
        key: ResidencyKey,
        vertices: &[crate::Vertex],
        indices: &[u32],
        limits: &Limits,
    ) -> Result<(ModelId, Pool), Error> {
        let Some(&id) = self.model_index.get(&key) else {
            return Err(Error::Invalid("unknown resident model"));
        };
        if vertices.is_empty()
            || indices.is_empty()
            || !indices.len().is_multiple_of(3)
            || indices.iter().any(|&i| i as usize >= vertices.len())
        {
            return Err(Error::Invalid("triangle indices"));
        }
        let Some(holding) = self.holdings.get(&key) else {
            return Err(Error::Invalid("missing model holding"));
        };
        if holding.geometry.len() != 1 || holding.geometry[0].0 != VertexFamily::Skinned {
            return Err(Error::Invalid("model is not a single skinned part"));
        }
        GeometryArena::<GpuVertex>::validate_fit(vertices.len(), indices.len(), limits)?;
        let mut pool = self.pools[id.get() as usize];
        let mut packed = Vec::with_capacity(vertices.len());
        for &vertex in vertices {
            if vertex.face > 0 {
                return Err(Error::Invalid("face vertex number"));
            }
            packed.push(pack_vertex(vertex, &mut pool)?);
        }
        let old_span = self.holdings.get(&key).expect("checked").geometry[0]
            .2
            .clone();
        let cap = GeometryArena::<GpuVertex>::chunk_cap(limits);
        let fits_existing = self.skinned.chunks.iter().enumerate().any(|(i, chunk)| {
            if i == usize::from(old_span.chunk) {
                let mut vr = chunk.vertices.ranges.clone();
                vr.give(old_span.vertices.clone());
                let mut ir = chunk.indices.ranges.clone();
                ir.give(old_span.indices.clone());
                vr.end_with(packed.len() as u32) <= Column::<GpuVertex>::most(cap)
                    && ir.end_with(indices.len() as u32) <= Column::<u32>::most(cap)
            } else {
                chunk.vertices.fits(packed.len(), cap) && chunk.indices.fits(indices.len(), cap)
            }
        });
        if !fits_existing && self.skinned.chunks.len() >= usize::from(u16::MAX) {
            return Err(Error::Limit("geometry chunk count"));
        }
        self.skinned.give(device, &old_span);
        let span = self
            .skinned
            .take(device, packed.len(), indices.len(), limits)
            .expect("checked fit before freeing previous span");
        let first_index = self.skinned.write(&span, [0, 0], &packed, indices);
        #[cfg(feature = "snapshot")]
        {
            pool.vertex_chunk = span.chunk;
            pool.vertices = [span.vertices.start, packed.len() as u32];
        }
        self.pools[id.get() as usize] = pool;
        self.holdings.get_mut(&key).expect("checked").geometry[0].2 = span.clone();
        let draw = GpuDraw {
            first_index,
            index_count: indices.len() as u32,
            ..Default::default()
        };
        for entry in &mut self.entries {
            if entry.owner == key {
                entry.chunk_index = span.chunk;
                entry.draw = draw;
            }
        }
        self.draws_dirty = true;
        Ok((id, pool))
    }

    /// Let go of every model in `models`. Returns them with the pools they had.
    pub(crate) fn release_specific_models(
        &mut self,
        device: &Device,
        models: &BTreeSet<ModelId>,
    ) -> Vec<(ModelId, Pool)> {
        let gone = self
            .model_index
            .iter()
            .filter(|(_, id)| models.contains(id));
        let gone: BTreeMap<ResidencyKey, ModelId> = gone.map(|(&key, &id)| (key, id)).collect();
        if gone.is_empty() {
            return Vec::new();
        }
        let _ = self.release(device, &gone.keys().copied().collect());
        self.model_index.retain(|key, _| !gone.contains_key(key));
        let pools = gone.into_values().map(|id| {
            self.free_models.push(id);
            let pool = &mut self.pools[id.get() as usize];
            (id, std::mem::replace(pool, Pool::GONE))
        });
        pools.collect()
    }

    /// Let go of the materials that nothing is made of any more, and then of the pictures that neither
    /// they nor `kept` nor the light of the world need. Returns the keys of those with their sizes.
    pub(crate) fn release_unused(
        &mut self,
        rd: &RenderDevice,
        kept: &BTreeSet<PageId>,
        view: &ViewState,
    ) -> Released {
        let used = self.entries.iter().map(|entry| entry.bucket.material);
        let materials = self.materials.retain(&used.collect());
        let mut pages: BTreeSet<u32> = kept.iter().map(|page| page.get()).collect();
        let mut cubes = BTreeSet::new();
        for id in self.materials.index.values() {
            let mut material = self.materials.materials[id.get() as usize];
            for_each_page(
                &mut material,
                |image| {
                    pages.insert(image.page.get());
                },
                |cube| {
                    cubes.insert(cube.get());
                },
            );
        }
        let mut released = Released {
            materials,
            ..Released::default()
        };
        let views = &mut self.page_views;
        self.page_index.retain(|&key, id| {
            let row = id.get() as usize;
            if pages.contains(&id.get()) || view.uses(&views[row]) {
                return true;
            }
            views[row] = rd.white_2d_array.clone();
            self.page_sheets[row] = None;
            released.pages.push(key);
            released.bytes += std::mem::take(&mut self.page_sizes[row]);
            self.free_pages.push(*id);
            false
        });
        let views = &mut self.cube_views;
        self.cube_index.retain(|&key, id| {
            let row = id.get() as usize;
            if cubes.contains(&id.get()) || view.uses(&views[row]) {
                return true;
            }
            views[row] = rd.white_cube.clone();
            released.pages.push(key);
            released.bytes += std::mem::take(&mut self.cube_sizes[row]);
            self.free_cubes.push(*id);
            false
        });
        released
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
                    // Draw opaque terrain and static props (layer 0) before opaque skinned units
                    // (layer 1) so translucent unit finishes (e.g. Finish::Invisible via unit_color
                    // alpha blending) composite over the rendered ground instead of empty HDR clear.
                    layer: if stage == Stage::Transparent {
                        layer
                    } else if stage == Stage::Opaque {
                        u16::from(family == VertexFamily::Skinned)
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

    /// What all pictures and their sheets take.
    pub(crate) fn page_bytes(&self) -> u64 {
        self.page_sizes.iter().chain(&self.cube_sizes).sum()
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
        self.over_decals = 0;
        self.water = None;
        let mut visible = 0u32;
        let storage = limits.storage_cap();
        for entry in &self.entries {
            let idx = self.buckets.len();
            if entry.key.stage != Stage::Transparent as u8 {
                self.over_decals = idx + 1;
            }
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

/// What was let go of for want of anything that uses it.
#[derive(Debug, Default)]
pub(crate) struct Released {
    pub materials: usize,
    pub pages: Vec<ResidencyKey>,
    /// Of the pages.
    pub bytes: u64,
}

/// Every picture a material is painted with.
fn for_each_page(
    material: &mut Material,
    mut image: impl FnMut(&mut Image),
    mut cube: impl FnMut(&mut CubePageId),
) {
    image(&mut material.color);
    let masks = material.masks.iter_mut().flatten();
    let single = [
        &mut material.scroll_mask,
        &mut material.fresnel,
        &mut material.diffuse_warp,
        &mut material.detail,
    ];
    masks
        .chain(single.into_iter().flatten())
        .for_each(&mut image);
    if let Some((normal, _)) = &mut material.normal {
        image(normal);
    }
    for layer in material.terrain.iter_mut().flatten() {
        image(&mut layer.color);
        if let Some((normal, _)) = &mut layer.normal {
            image(normal);
        }
        layer.specular.iter_mut().for_each(&mut image);
    }
    material.cube_map_exterior.iter_mut().for_each(&mut cube);
    material.cube_map_interior.iter_mut().for_each(&mut cube);
}

/// Remap every local `PageId` and `CubePageId` inside `material` into resident IDs.
#[must_use]
pub(crate) fn remap_material_pages(
    mut material: Material,
    page_map: &[PageId],
    cube_map: &[CubePageId],
) -> Material {
    for_each_page(
        &mut material,
        |image| image.page = page_map[image.page.get() as usize],
        |cube| *cube = cube_map[cube.get() as usize],
    );
    material
}
