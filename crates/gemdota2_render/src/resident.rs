//! Incremental 3D GPU residency (`Resident`, `MaterialTable`, `StagingRing`, `Readiness`,
//! and resize-only `ViewState`) decoupled from `RenderDevice` pipeline lifetime.
//!
//! All pages, materials, and models are admitted append-only by content-addressed
//! BLAKE3 `ResidencyKey`. Draw buckets are ordered strictly by canonical `ResidentDrawKey`
//! so GPU command streams and pixels are invariant to asset/shard arrival order.
use crate::{
    Blend, Config, Error, Image, Material, MaterialId, Model, ModelId, Page, PageId, ResidencyKey,
    Surface,
    device::{Limits, RenderDevice},
    geometry::{MAX_DRAWS, PageMeta, Pool, Stage, bounded, pack_material_meta, pack_vertex},
    gpu::*,
    pipeline::{Composite, SurfacePass, Targets},
    texture,
};
use std::collections::BTreeMap;
use wgpu::{Buffer, BufferUsages as U, Device, Queue, TextureView};

/// Bounded 16 MiB staging ring transfer budget for incremental GPU uploads.
pub const STAGING_RING_BYTES: u64 = 16 << 20;

/// Readiness barrier outcome returned by [`Resident::prepare_check`] / [`crate::Renderer::prepare`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Readiness {
    /// Every required content key is resident on the GPU.
    Ready,
    /// One or more required content keys are not yet resident; rendering proceeds deterministically
    /// with the currently resident subset.
    Pending { missing: usize },
}

/// Bounded 16 MiB incremental upload ring tracking staged CPU→GPU buffer writes.
pub struct StagingRing {
    capacity: u64,
    frame_bytes: u64,
    total_bytes: u64,
}

impl Default for StagingRing {
    fn default() -> Self {
        Self::new(STAGING_RING_BYTES)
    }
}

impl StagingRing {
    #[must_use]
    pub const fn new(capacity: u64) -> Self {
        Self {
            capacity: if capacity == 0 {
                STAGING_RING_BYTES
            } else {
                capacity
            },
            frame_bytes: 0,
            total_bytes: 0,
        }
    }

    #[must_use]
    pub const fn capacity(&self) -> u64 {
        self.capacity
    }

    #[must_use]
    pub const fn total_uploaded_bytes(&self) -> u64 {
        self.total_bytes
    }

    pub fn take_frame_bytes(&mut self) -> u64 {
        std::mem::take(&mut self.frame_bytes)
    }

    /// Write `bytes` to `buffer` at `offset` in bounded chunks not exceeding `self.capacity`.
    pub fn write_buffer(&mut self, queue: &Queue, buffer: &Buffer, mut offset: u64, bytes: &[u8]) {
        if bytes.is_empty() {
            return;
        }
        let chunk_max = (self.capacity as usize).max(4096) & !3;
        let mut cursor = 0usize;
        while cursor < bytes.len() {
            let end = (cursor + chunk_max).min(bytes.len());
            let slice = &bytes[cursor..end];
            queue.write_buffer(buffer, offset, slice);
            offset += slice.len() as u64;
            cursor = end;
        }
        let len = bytes.len() as u64;
        self.frame_bytes = self.frame_bytes.saturating_add(len);
        self.total_bytes = self.total_bytes.saturating_add(len);
    }
}

/// Canonical total-order draw sort key completely independent of GPU slot or arrival order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct ResidentDrawKey {
    pub stage: u8,
    pub pipeline: (bool, u8, bool),
    pub material_key: ResidencyKey,
    pub model_key: ResidencyKey,
    pub part: u32,
    pub near: u16,
    pub far: u16,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct DrawEntry {
    pub key: ResidentDrawKey,
    pub bucket: GpuBucket,
    pub draw: GpuDraw,
}

/// Append-only content-addressed GPU material storage table and per-material `Surface1` bind groups.
pub struct MaterialTable {
    index: BTreeMap<ResidencyKey, MaterialId>,
    pub(crate) materials: Vec<Material>,
    pub(crate) keys: Vec<ResidencyKey>,
    pub(crate) gpu: Vec<GpuMaterial>,
    pub(crate) bind_groups: Vec<wgpu::BindGroup>,
    pub(crate) buffer: Buffer,
    capacity: usize,
    dirty_from: usize,
    pub(crate) scrolling: bool,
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
            keys: Vec::new(),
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
    pub fn is_empty(&self) -> bool {
        self.materials.is_empty()
    }

    #[must_use]
    pub fn get(&self, key: ResidencyKey) -> Option<MaterialId> {
        self.index.get(&key).copied()
    }

    #[must_use]
    pub fn contains(&self, key: ResidencyKey) -> bool {
        self.index.contains_key(&key)
    }

    #[must_use]
    pub fn key_of(&self, id: MaterialId) -> ResidencyKey {
        self.keys[id.get() as usize]
    }

    pub(crate) fn admit(
        &mut self,
        rd: &RenderDevice,
        key: ResidencyKey,
        material: Material,
        page_metas: &[PageMeta],
        page_views: &[TextureView],
        limits: &Limits,
    ) -> Result<MaterialId, Error> {
        if let Some(&id) = self.index.get(&key) {
            return Ok(id);
        }
        bounded::<GpuMaterial>(
            (self.gpu.len() + 1) as u64,
            limits.storage_cap(),
            "material table",
        )?;
        let gpu_mat = pack_material_meta(material, page_metas)?;
        let bind_group =
            SurfacePass::bind_material(rd.device(), &rd.surface_page_layout, page_views, &material);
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
        self.keys.push(key);
        self.gpu.push(gpu_mat);
        self.bind_groups.push(bind_group);
        Ok(id)
    }

    /// Flush appended materials into GPU storage buffer, growing power-of-two only when needed.
    /// Returns `true` if the backing `wgpu::Buffer` was reallocated (requiring `Surface0` rebind).
    pub(crate) fn flush(
        &mut self,
        device: &Device,
        queue: &Queue,
        ring: &mut StagingRing,
        limits: &Limits,
    ) -> bool {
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
            ring.write_buffer(queue, &self.buffer, 0, bytemuck::cast_slice(&self.gpu));
            self.dirty_from = self.gpu.len();
            return true;
        }
        if self.dirty_from < self.gpu.len() {
            let start = self.dirty_from;
            let slice = bytemuck::cast_slice(&self.gpu[start..]);
            ring.write_buffer(
                queue,
                &self.buffer,
                (start * size_of::<GpuMaterial>()) as u64,
                slice,
            );
            self.dirty_from = self.gpu.len();
        }
        false
    }

    #[must_use]
    pub fn gpu_bytes(&self) -> u64 {
        (self.capacity * size_of::<GpuMaterial>()) as u64
    }
}

/// Resize-only viewport targets (`hdr`, `depth`, `selection`, `background`, `floor`, `shadow`)
/// and composite pass, decoupled from `RenderDevice` and `Resident`.
pub(crate) struct ViewState {
    pub targets: Targets,
    pub composite: Composite,
    pub has_water: bool,
}

impl ViewState {
    pub fn new(rd: &RenderDevice, frame: &Buffer, config: Config, has_water: bool) -> Self {
        let targets = Targets::new(rd.device(), config, has_water);
        let composite = Composite::new(rd, frame, &targets, config);
        Self {
            targets,
            composite,
            has_water,
        }
    }

    pub fn resize(&mut self, device: &Device, frame: &Buffer, config: Config, has_water: bool) {
        self.has_water = has_water;
        self.targets.resize(device, config, has_water);
        self.composite.rebind_targets(device, frame, &self.targets);
    }

    pub fn enable_water(&mut self, device: &Device, frame: &Buffer, config: Config) {
        if self.has_water {
            return;
        }
        self.has_water = true;
        self.targets.resize(device, config, true);
        self.composite.rebind_targets(device, frame, &self.targets);
    }
}

/// Monotonic, content-addressed 3D GPU residency arena owned per active match/viewer session.
pub struct Resident {
    pub(crate) ring: StagingRing,
    page_index: BTreeMap<ResidencyKey, PageId>,
    pub(crate) page_views: Vec<TextureView>,
    pub(crate) page_metas: Vec<PageMeta>,
    pub(crate) page_bytes: u64,
    pub(crate) materials: MaterialTable,
    model_index: BTreeMap<ResidencyKey, ModelId>,
    pub(crate) pools: Vec<Pool>,
    pub(crate) slots_count: u32,
    pub(crate) bones_count: u32,
    pub(crate) vertices: Vec<GpuVertex>,
    pub(crate) indices: Vec<u32>,
    pub(crate) vertex_buffer: Buffer,
    pub(crate) index_buffer: Buffer,
    vertex_cap: usize,
    index_cap: usize,
    vertices_dirty_from: usize,
    indices_dirty_from: usize,
    pub(crate) entries: Vec<DrawEntry>,
    pub(crate) buckets: Vec<GpuBucket>,
    pub(crate) draws: Vec<GpuDraw>,
    pub(crate) visible_count: u32,
    pub(crate) shadows: usize,
    pub(crate) water: Option<usize>,
    pub(crate) draws_dirty: bool,
    pub(crate) geometry_dirty: bool,
}

fn vertex_usage() -> U {
    if cfg!(feature = "snapshot") {
        U::VERTEX | U::STORAGE | U::COPY_DST
    } else {
        U::VERTEX | U::COPY_DST
    }
}

impl Resident {
    pub(crate) fn new(device: &Device) -> Self {
        let vertex_cap = 64usize;
        let index_cap = 64usize;
        let vertex_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("geometry"),
            size: (vertex_cap * size_of::<GpuVertex>()) as u64,
            usage: vertex_usage(),
            mapped_at_creation: false,
        });
        let index_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("triangles"),
            size: (index_cap * size_of::<u32>()) as u64,
            usage: U::INDEX | U::COPY_DST,
            mapped_at_creation: false,
        });
        Self {
            ring: StagingRing::default(),
            page_index: BTreeMap::new(),
            page_views: Vec::new(),
            page_metas: Vec::new(),
            page_bytes: 0,
            materials: MaterialTable::new(device, 16),
            model_index: BTreeMap::new(),
            pools: Vec::new(),
            slots_count: 0,
            bones_count: 0,
            vertices: Vec::new(),
            indices: Vec::new(),
            vertex_buffer,
            index_buffer,
            vertex_cap,
            index_cap,
            vertices_dirty_from: 0,
            indices_dirty_from: 0,
            entries: Vec::new(),
            buckets: Vec::new(),
            draws: Vec::new(),
            visible_count: 0,
            shadows: 0,
            water: None,
            draws_dirty: false,
            geometry_dirty: false,
        }
    }

    #[must_use]
    pub fn has_key(&self, key: ResidencyKey) -> bool {
        self.page_index.contains_key(&key)
            || self.materials.contains(key)
            || self.model_index.contains_key(&key)
    }

    #[must_use]
    pub fn page_id(&self, key: ResidencyKey) -> Option<PageId> {
        self.page_index.get(&key).copied()
    }

    #[must_use]
    pub fn model_id(&self, key: ResidencyKey) -> Option<ModelId> {
        self.model_index.get(&key).copied()
    }

    #[must_use]
    pub fn model_count(&self) -> usize {
        self.pools.len()
    }

    #[must_use]
    pub fn page_count(&self) -> usize {
        self.page_views.len()
    }

    #[must_use]
    pub fn material_count(&self) -> usize {
        self.materials.len()
    }

    #[must_use]
    pub fn prepare_check(&self, required: &[ResidencyKey]) -> Readiness {
        let missing = required.iter().filter(|&&k| !self.has_key(k)).count();
        if missing == 0 {
            Readiness::Ready
        } else {
            Readiness::Pending { missing }
        }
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
        self.page_bytes = self.page_bytes.saturating_add(page.data.len() as u64);
        Ok(id)
    }

    pub(crate) fn admit_material(
        &mut self,
        rd: &RenderDevice,
        key: ResidencyKey,
        material: Material,
        limits: &Limits,
    ) -> Result<MaterialId, Error> {
        self.materials.admit(
            rd,
            key,
            material,
            &self.page_metas,
            &self.page_views,
            limits,
        )
    }

    /// Admit one model append-only by canonical `ResidencyKey`.
    /// Returns `(ModelId, Some(Pool))` when newly admitted, or `(ModelId, None)` if already resident.
    pub(crate) fn admit_model(
        &mut self,
        key: ResidencyKey,
        model: &Model<'_>,
        limits: &Limits,
    ) -> Result<(ModelId, Option<Pool>), Error> {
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
        let next_bones = bounded::<GpuBone>(
            u64::from(self.bones_count) + u64::from(model.bones) * u64::from(model.capacity),
            storage,
            "bone table",
        )?;

        let mut pool = Pool {
            first: self.slots_count,
            count: model.capacity,
            palette: self.bones_count,
            bones: model.bones,
            extent: [0; 3],
            #[cfg(feature = "snapshot")]
            vertices: [self.vertices.len() as u32, 0],
        };

        let start_vertices = self.vertices.len();
        let start_indices = self.indices.len();
        let mut model_buckets: Vec<(GpuBucket, GpuDraw, u32, u16, u16)> = Vec::new();

        for (part_idx, part) in model.parts.iter().enumerate() {
            let mat_idx = part.material.get() as usize;
            if mat_idx >= self.materials.len()
                || part.near > 32768
                || part.far.is_some_and(|far| far <= part.near || far > 32768)
            {
                self.vertices.truncate(start_vertices);
                self.indices.truncate(start_indices);
                return Err(Error::Invalid("part material or LOD interval"));
            }
            if part.indices.is_empty()
                || !part.indices.len().is_multiple_of(3)
                || part
                    .indices
                    .iter()
                    .any(|&i| i as usize >= part.vertices.len())
            {
                self.vertices.truncate(start_vertices);
                self.indices.truncate(start_indices);
                return Err(Error::Invalid("triangle indices"));
            }
            if bounded::<GpuVertex>(
                self.vertices.len() as u64 + part.vertices.len() as u64,
                limits.buffer_cap(),
                "vertex buffer",
            )
            .is_err()
                || bounded::<u32>(
                    self.indices.len() as u64 + part.indices.len() as u64,
                    limits.buffer_cap(),
                    "index buffer",
                )
                .is_err()
            {
                self.vertices.truncate(start_vertices);
                self.indices.truncate(start_indices);
                return Err(Error::Limit("vertex or index buffer"));
            }
            let base = self.vertices.len() as u32;
            let first_index = self.indices.len() as u32;
            for vertex in part.vertices {
                match pack_vertex(*vertex, &mut pool) {
                    Ok(v) => self.vertices.push(v),
                    Err(err) => {
                        self.vertices.truncate(start_vertices);
                        self.indices.truncate(start_indices);
                        return Err(err);
                    }
                }
            }
            self.indices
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
            if self.materials.materials[mat_idx].blend == Blend::Opaque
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

        // Expand each model bucket into stage-specific canonical `DrawEntry`s.
        let mut added_entries = Vec::with_capacity(model_buckets.len() * 2);
        for (bucket, draw, part_idx, near, far) in model_buckets {
            let mat = self.materials.materials[bucket.material as usize];
            let mat_key = self.materials.keys[bucket.material as usize];
            if mat.casts_shadow {
                added_entries.push(DrawEntry {
                    key: ResidentDrawKey {
                        stage: Stage::Shadow as u8,
                        pipeline: (true, mat.blend as u8, mat.double_sided),
                        material_key: mat_key,
                        model_key: key,
                        part: part_idx,
                        near,
                        far,
                    },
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
            added_entries.push(DrawEntry {
                key: ResidentDrawKey {
                    stage: stage as u8,
                    pipeline: (false, mat.blend as u8, mat.double_sided),
                    material_key: mat_key,
                    model_key: key,
                    part: part_idx,
                    near,
                    far,
                },
                bucket: GpuBucket {
                    plane_base: 0,
                    ..bucket
                },
                draw,
            });
        }

        if self.entries.len() + added_entries.len() > MAX_DRAWS {
            self.vertices.truncate(start_vertices);
            self.indices.truncate(start_indices);
            return Err(Error::Limit("world and actor draws"));
        }

        #[cfg(feature = "snapshot")]
        {
            pool.vertices[1] = self.vertices.len() as u32 - pool.vertices[0];
        }

        let id = ModelId::new(self.pools.len() as u32);
        self.model_index.insert(key, id);
        self.pools.push(pool);
        self.slots_count = next_slots;
        self.bones_count = next_bones;
        self.entries.extend(added_entries);
        self.draws_dirty = true;
        self.geometry_dirty = true;
        Ok((id, Some(pool)))
    }

    /// Sort all resident draw entries by canonical `ResidentDrawKey` and recompute stage ranges.
    pub(crate) fn rebuild_sorted_draws(&mut self, limits: &Limits) -> Result<(), Error> {
        self.entries.sort_by_key(|e| e.key);
        self.buckets.clear();
        self.draws.clear();
        self.buckets.reserve(self.entries.len());
        self.draws.reserve(self.entries.len());
        self.shadows = 0;
        self.water = None;
        let mut visible = 0u32;
        let storage = limits.storage_cap();
        for entry in &self.entries {
            if entry.key.stage == Stage::Shadow as u8 {
                self.shadows += 1;
            }
            if entry.key.stage == Stage::Water as u8 && self.water.is_none() {
                self.water = Some(self.buckets.len());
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

    /// Flush appended geometry and material buffers via `StagingRing`.
    /// Returns `true` if the material buffer was reallocated (requiring `Surface0` rebind).
    pub(crate) fn flush_gpu(&mut self, device: &Device, queue: &Queue, limits: &Limits) -> bool {
        let materials_rebound = self.materials.flush(device, queue, &mut self.ring, limits);
        if !self.vertices.is_empty() {
            if self.vertices.len() > self.vertex_cap {
                let max_cap = (limits.buffer_cap() as usize / size_of::<GpuVertex>()).max(64);
                self.vertex_cap = self.vertices.len().next_power_of_two().max(64).min(max_cap);
                self.vertex_buffer = device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("geometry"),
                    size: (self.vertex_cap * size_of::<GpuVertex>()) as u64,
                    usage: vertex_usage(),
                    mapped_at_creation: false,
                });
                self.ring.write_buffer(
                    queue,
                    &self.vertex_buffer,
                    0,
                    bytemuck::cast_slice(&self.vertices),
                );
                self.vertices_dirty_from = self.vertices.len();
            } else if self.vertices_dirty_from < self.vertices.len() {
                let start = self.vertices_dirty_from;
                self.ring.write_buffer(
                    queue,
                    &self.vertex_buffer,
                    (start * size_of::<GpuVertex>()) as u64,
                    bytemuck::cast_slice(&self.vertices[start..]),
                );
                self.vertices_dirty_from = self.vertices.len();
            }
        }
        if !self.indices.is_empty() {
            if self.indices.len() > self.index_cap {
                let max_cap = (limits.buffer_cap() as usize / size_of::<u32>()).max(64);
                self.index_cap = self.indices.len().next_power_of_two().max(64).min(max_cap);
                self.index_buffer = device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("triangles"),
                    size: (self.index_cap * size_of::<u32>()) as u64,
                    usage: U::INDEX | U::COPY_DST,
                    mapped_at_creation: false,
                });
                self.ring.write_buffer(
                    queue,
                    &self.index_buffer,
                    0,
                    bytemuck::cast_slice(&self.indices),
                );
                self.indices_dirty_from = self.indices.len();
            } else if self.indices_dirty_from < self.indices.len() {
                let start = self.indices_dirty_from;
                self.ring.write_buffer(
                    queue,
                    &self.index_buffer,
                    (start * size_of::<u32>()) as u64,
                    bytemuck::cast_slice(&self.indices[start..]),
                );
                self.indices_dirty_from = self.indices.len();
            }
        }
        self.geometry_dirty = false;
        materials_rebound
    }

    #[must_use]
    pub fn geometry_bytes(&self) -> u64 {
        self.page_bytes
            .saturating_add(self.materials.gpu_bytes())
            .saturating_add((self.vertex_cap * size_of::<GpuVertex>()) as u64)
            .saturating_add((self.index_cap * size_of::<u32>()) as u64)
    }

    /// Monotonic fallback key preserving declaration order for synthetic unnamed `Scene`s.
    pub(crate) fn ordinal_key(tag: u8, idx: usize) -> ResidencyKey {
        let mut bytes = [0u8; 32];
        bytes[0] = tag;
        bytes[24..32].copy_from_slice(&(idx as u64).to_be_bytes());
        ResidencyKey(bytes)
    }
}

/// Remap every local `PageId` inside `material` through `page_map` into resident `PageId`s.
#[must_use]
pub fn remap_material_pages(mut material: Material, page_map: &[PageId]) -> Material {
    let map_img = |img: Image| Image {
        page: page_map[img.page.get() as usize],
        layer: img.layer,
    };
    material.color = map_img(material.color);
    material.normal = material.normal.map(|(img, pack)| (map_img(img), pack));
    material.masks = material.masks.map(|m| m.map(map_img));
    material.scroll_mask = material.scroll_mask.map(map_img);
    material.fresnel = material.fresnel.map(map_img);
    material.diffuse_warp = material.diffuse_warp.map(map_img);
    if let Some(ref mut layers) = material.terrain {
        for layer in layers.iter_mut() {
            layer.color = map_img(layer.color);
            layer.normal = layer.normal.map(|(img, pack)| (map_img(img), pack));
        }
    }
    material
}
