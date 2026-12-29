use crate::{
    Batch, Batching, Config, CubePageId, Epoch, Error, FaceOffset, FrameStats, InstanceId,
    MAX_VISIBLE_POINT_LIGHTS, Material, MaterialId, Model, ModelId, Overlay, OverlayPageId, Page,
    PageId, PointLightDraw, ResidencyKey, Scene, StatusDraw, StatusPicture, Surface, Timing,
    VertexFamily, View, cull,
    device::{Limits, RenderDevice},
    films::{Change, FilmSlot},
    geometry::face_rows,
    gpu::*,
    offscreen::{self, Offscreen, OffscreenParticleBatch, OffscreenPlan, OffscreenPortraitBg},
    overlay::{self, Paint},
    pipeline::{self, Bindings, SurfacePass},
    projection::Projection,
    resident::{Identity, Kept, ResidencyBudget, Resident, ViewState, WorldPartInput},
    state::State,
    status, texture,
    timer::Timer,
};
use gemdota2_assets::{StaticVertex, TerrainVertex};
use std::{collections::BTreeSet, ops::Range};
use wgpu::{
    Buffer, BufferUsages as U, Device, Queue, TextureUsages as Usage, TextureView, util::DeviceExt,
};

/// One device, resident 3D arena, and resize-only viewport state for an active viewer epoch.
/// Assets admit incrementally into `Resident` without rebuilding pipelines or dropping GPU state.
pub struct Renderer {
    pub(crate) render_device: RenderDevice,
    pub(crate) device: Device,
    pub(crate) queue: Queue,
    pub(crate) config: Config,
    fixed: bool,
    pub(crate) state: State,
    pub(crate) buffers: Buffers,
    pub(crate) resident: Resident,
    pub(crate) view_state: ViewState,
    pub(crate) particles: Option<crate::particles::Particles>,
    surface: SurfacePass,
    offscreen: Option<Offscreen>,
    offscreen_plan: OffscreenPlan,
    films: [FilmSlot; gemdota2_draw::MAX_FILMS],
    offscreen_backgrounds: Vec<Option<OffscreenPortraitBg>>,
    offscreen_particles: Vec<OffscreenParticleBatch>,
    visibility: Visibility,
    /// Which buckets the last cull of each view left with an instance to draw, when the graphics
    /// card culls. It keeps the counts until the next cull, and so do these.
    occupied: Vec<bool>,
    reflect_occupied: Vec<bool>,
    reflect_culled: bool,
    point_lights: Vec<GpuPointLight>,
    point_lights_dirty: bool,
    underlay_visible: bool,
    pub(crate) previous: Option<GpuFrame>,
    frame: u64,
    pub(crate) resident_bytes: u64,
    world_lut_bytes: u64,
    world_sky_bytes: u64,
    external_particle_bytes: u64,
    particle_budget_drops: u64,
    pub(crate) animation: Option<crate::animation::Animation>,
    pub(crate) clips: crate::animation::ClipPage,
    pub(crate) refused_poses: Vec<crate::animation::RefusedPose>,
    timer: Option<Timer>,
}

pub(crate) struct Buffers {
    pub frame: Buffer,
    pub reflect_frame: Buffer,
    pub point_lights: Buffer,
    pub slots: Buffer,
    pub slots_cap: u32,
    pub bones: Buffer,
    pub bones_cap: u32,
    pub visible: Buffer,
    pub reflect_visible: Buffer,
    pub visible_cap: u32,
    pub draws: Buffer,
    pub reflect_draws: Buffer,
    pub draws_cap: usize,
}

fn storage(device: &Device, name: &str, bytes: u64, usage: U) -> Buffer {
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some(name),
        size: bytes,
        usage,
        mapped_at_creation: false,
    })
}

fn upload<T: bytemuck::Pod + Default>(device: &Device, name: &str, data: &[T], usage: U) -> Buffer {
    // A shader's runtime array binding must hold at least one element even
    // when no geometry, palette or draw is referenced.
    if data.is_empty() {
        return storage(device, name, size_of::<T>() as u64, usage);
    }
    device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some(name),
        contents: bytemuck::cast_slice(data),
        usage,
    })
}

/// One sequence of a sprite sheet.
#[derive(Clone, Debug, PartialEq)]
pub struct SheetSequence {
    /// It holds its last frame rather than starting over.
    pub clamp: bool,
    pub frames: Vec<SheetFrame>,
}

/// One frame of a sprite sheet, as texture coordinates `[u0, v0, u1, v1]`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SheetFrame {
    /// The cell a whole card stands for, which may reach over the edge of the texture.
    pub cell: [f32; 4],
    /// What is left of the cell without its empty borders. The rest of it is not drawn: another
    /// frame may lie there, or nothing.
    pub crop: [f32; 4],
}

impl SheetFrame {
    /// A frame that fills its cell.
    #[must_use]
    pub const fn whole(cell: [f32; 4]) -> Self {
        Self { cell, crop: cell }
    }

    fn is_valid(&self) -> bool {
        self.cell.iter().all(|v| v.is_finite()) && self.crop.iter().all(|v| (0.0..=1.0).contains(v))
    }

    /// The crop as shares of the cell.
    fn share(&self) -> [f32; 4] {
        std::array::from_fn(|side| {
            let axis = side % 2;
            let size = self.cell[axis + 2] - self.cell[axis];
            if size > 0.0 {
                ((self.crop[side] - self.cell[axis]) / size).clamp(0.0, 1.0)
            } else {
                (side / 2) as f32
            }
        })
    }
}

/// A row a sequence (its first frame's row, frames, clamped), then two a frame: its cell and the
/// share of it that is drawn.
fn sheet_rows(sequences: &[SheetSequence]) -> Vec<[f32; 4]> {
    let mut first = sequences.len();
    let mut rows: Vec<[f32; 4]> = sequences
        .iter()
        .map(|s| {
            let row = [
                first as f32,
                s.frames.len() as f32,
                f32::from(u8::from(s.clamp)),
                0.0,
            ];
            first += 2 * s.frames.len();
            row
        })
        .collect();
    let frames = sequences.iter().flat_map(|s| &s.frames);
    rows.extend(frames.flat_map(|frame| [frame.cell, frame.share()]));
    rows
}

pub(crate) fn readback() -> U {
    if cfg!(feature = "snapshot") {
        U::COPY_SRC
    } else {
        U::empty()
    }
}

impl Buffers {
    fn new(
        device: &Device,
        slots: u32,
        bones: u32,
        visible: u32,
        draws: &[GpuDraw],
        limits: &Limits,
    ) -> Result<Self, Error> {
        let slots_cap = slots.max(1);
        let bones_cap = bones.max(1);
        let visible_cap = visible.max(1);
        let draws_cap = draws.len().max(1);
        let max_slots =
            (limits.storage_cap() / size_of::<GpuSlot>() as u64).min(u64::from(u32::MAX)) as u32;
        let max_bones =
            (limits.storage_cap() / size_of::<GpuBone>() as u64).min(u64::from(u32::MAX)) as u32;
        let max_visible = (limits.storage_cap() / 8).min(u64::from(u32::MAX)) as u32;
        let max_draws = (limits.storage_cap() as usize / size_of::<GpuDraw>()).max(1);
        if slots_cap > max_slots {
            return Err(Error::Limit("instance table"));
        }
        if bones_cap > max_bones {
            return Err(Error::Limit("bone table"));
        }
        if visible_cap > max_visible {
            return Err(Error::Limit("visible instances"));
        }
        if draws_cap > max_draws {
            return Err(Error::Limit("indirect draw table"));
        }
        let table = |name, count: u32, stride| {
            storage(
                device,
                name,
                u64::from(count) * stride,
                U::STORAGE | U::COPY_DST | readback(),
            )
        };
        Ok(Self {
            frame: storage(
                device,
                "view",
                size_of::<GpuFrame>() as u64,
                U::UNIFORM | U::COPY_DST,
            ),
            reflect_frame: storage(
                device,
                "reflection view",
                size_of::<GpuFrame>() as u64,
                U::UNIFORM | U::COPY_DST,
            ),
            point_lights: storage(
                device,
                "point lights",
                (MAX_VISIBLE_POINT_LIGHTS * size_of::<GpuPointLight>()) as u64,
                U::STORAGE | U::COPY_DST,
            ),
            slots: table("instances", slots_cap, size_of::<GpuSlot>() as u64),
            slots_cap,
            bones: table("palettes", bones_cap, size_of::<GpuBone>() as u64),
            bones_cap,
            visible: storage(
                device,
                "visible",
                u64::from(visible_cap) * 8,
                U::STORAGE | U::VERTEX | U::COPY_DST | readback(),
            ),
            reflect_visible: storage(
                device,
                "reflect visible",
                u64::from(visible_cap) * 8,
                U::STORAGE | U::VERTEX | U::COPY_DST,
            ),
            visible_cap,
            draws: upload(
                device,
                "indirect",
                draws,
                U::STORAGE | U::INDIRECT | U::COPY_DST | readback(),
            ),
            reflect_draws: upload(
                device,
                "reflect indirect",
                draws,
                U::STORAGE | U::INDIRECT | U::COPY_DST,
            ),
            draws_cap,
        })
    }

    fn grow_slots(&mut self, device: &Device, needed: u32, limits: &Limits) -> Result<bool, Error> {
        if needed <= self.slots_cap {
            return Ok(false);
        }
        let max_cap =
            (limits.storage_cap() / size_of::<GpuSlot>() as u64).min(u64::from(u32::MAX)) as u32;
        if needed > max_cap {
            return Err(Error::Limit("instance table"));
        }
        self.slots_cap = needed.next_power_of_two().max(16).min(max_cap).max(needed);
        self.slots = storage(
            device,
            "instances",
            u64::from(self.slots_cap) * size_of::<GpuSlot>() as u64,
            U::STORAGE | U::COPY_DST | readback(),
        );
        Ok(true)
    }

    fn grow_bones(&mut self, device: &Device, needed: u32, limits: &Limits) -> Result<bool, Error> {
        if needed <= self.bones_cap {
            return Ok(false);
        }
        let max_cap =
            (limits.storage_cap() / size_of::<GpuBone>() as u64).min(u64::from(u32::MAX)) as u32;
        if needed > max_cap {
            return Err(Error::Limit("bone table"));
        }
        self.bones_cap = needed.next_power_of_two().max(16).min(max_cap).max(needed);
        self.bones = storage(
            device,
            "palettes",
            u64::from(self.bones_cap) * size_of::<GpuBone>() as u64,
            U::STORAGE | U::COPY_DST | readback(),
        );
        Ok(true)
    }

    fn sync_visible_and_draws(
        &mut self,
        device: &Device,
        queue: &Queue,
        visible_needed: u32,
        draws: &[GpuDraw],
        limits: &Limits,
    ) -> Result<bool, Error> {
        let mut rebind = false;
        if visible_needed > self.visible_cap {
            let max_cap = (limits.storage_cap() / 8).min(u64::from(u32::MAX)) as u32;
            if visible_needed > max_cap {
                return Err(Error::Limit("visible instances"));
            }
            self.visible_cap = visible_needed
                .next_power_of_two()
                .max(64)
                .min(max_cap)
                .max(visible_needed);
            self.visible = storage(
                device,
                "visible",
                u64::from(self.visible_cap) * 8,
                U::STORAGE | U::VERTEX | U::COPY_DST | readback(),
            );
            self.reflect_visible = storage(
                device,
                "reflect visible",
                u64::from(self.visible_cap) * 8,
                U::STORAGE | U::VERTEX | U::COPY_DST,
            );
            rebind = true;
        }
        if draws.len() > self.draws_cap {
            let max_cap = (limits.storage_cap() as usize / size_of::<GpuDraw>()).max(1);
            if draws.len() > max_cap {
                return Err(Error::Limit("indirect draw table"));
            }
            self.draws_cap = draws
                .len()
                .next_power_of_two()
                .max(16)
                .min(max_cap)
                .max(draws.len());
            self.draws = storage(
                device,
                "indirect",
                (self.draws_cap * size_of::<GpuDraw>()) as u64,
                U::STORAGE | U::INDIRECT | U::COPY_DST | readback(),
            );
            self.reflect_draws = storage(
                device,
                "reflect indirect",
                (self.draws_cap * size_of::<GpuDraw>()) as u64,
                U::STORAGE | U::INDIRECT | U::COPY_DST,
            );
            rebind = true;
        }
        if !draws.is_empty() {
            let bytes = bytemuck::cast_slice(draws);
            queue.write_buffer(&self.draws, 0, bytes);
            queue.write_buffer(&self.reflect_draws, 0, bytes);
        }
        Ok(rebind)
    }
}

enum Visibility {
    Direct {
        main: Vec<[u32; 2]>,
        reflect: Vec<[u32; 2]>,
        reflect_draws: Vec<GpuDraw>,
    },
    Indirect {
        pipeline: wgpu::ComputePipeline,
        main: wgpu::BindGroup,
        reflect: wgpu::BindGroup,
    },
}

impl Visibility {
    fn new(
        rd: &RenderDevice,
        mode: Batching,
        buffers: &Buffers,
        buckets: &[GpuBucket],
        draws: &[GpuDraw],
        visible_count: u32,
    ) -> Self {
        if mode == Batching::Direct {
            return Self::Direct {
                main: vec![[0; 2]; visible_count as usize],
                reflect: vec![[0; 2]; visible_count as usize],
                reflect_draws: draws.to_vec(),
            };
        }
        let device = rd.device();
        let bucket_buf = upload(device, "buckets", buckets, U::STORAGE);
        let main = Cull0 {
            frame: &buffers.frame,
            slots: &buffers.slots,
            buckets: &bucket_buf,
            draws: &buffers.draws,
            visible: &buffers.visible,
        }
        .bind(device, &rd.cull_layout);
        let reflect = Cull0 {
            frame: &buffers.reflect_frame,
            slots: &buffers.slots,
            buckets: &bucket_buf,
            draws: &buffers.reflect_draws,
            visible: &buffers.reflect_visible,
        }
        .bind(device, &rd.cull_layout);
        let pipeline = rd.cull_pipeline();
        Self::Indirect {
            pipeline,
            main,
            reflect,
        }
    }
}

fn validate_base_config(config: Config, fog_size: [u32; 2], limits: &Limits) -> Result<(), Error> {
    if !texture::dimensions(config.size, limits)
        || !texture::dimensions([config.shadow_size; 2], limits)
        || !texture::dimensions(fog_size, limits)
    {
        return Err(Error::Invalid("target, shadow or fog size"));
    }
    if !config.format.is_output_format() {
        return Err(Error::Invalid("output format"));
    }
    limits.validate_pipelines(config.batching)
}

fn validate_config(config: Config, device: &Device, scene: &Scene<'_>) -> Result<Limits, Error> {
    let limits = Limits::portable();
    validate_base_config(config, scene.fog_size, &limits)?;
    for (i, page) in scene.pages.iter().enumerate() {
        texture::validate_page(page, PageId::new(i as u32), device, &limits)?;
    }
    if let Some(overlay) = scene.overlay {
        overlay::validate_overlay(&overlay, device, &limits)?;
    }
    if payload_base(config, scene) > config.max_bytes {
        return Err(Error::Limit("GPU payload"));
    }
    // Bound the host staging buffers before assembling shared input slices.
    Ok(limits.with_max_bytes(config.max_bytes))
}

impl Renderer {
    #[cfg(any(test, feature = "snapshot", feature = "fixture"))]
    fn standalone_device(device: &Device, queue: &Queue) -> RenderDevice {
        RenderDevice::new(device.clone(), queue.clone())
    }

    #[cfg(any(test, feature = "snapshot", feature = "fixture"))]
    pub fn new(
        device: &Device,
        queue: &Queue,
        config: Config,
        scene: &Scene<'_>,
    ) -> Result<Self, Error> {
        let rd = Self::standalone_device(device, queue);
        Self::create_with_device(&rd, config, scene, cfg!(feature = "deterministic-render"))
    }

    /// Construct an empty persistent `Renderer` backed by `render_device` ready for
    /// incremental append-only admission (`admit_page`, `admit_material`, `admit_model`,
    /// `ensure_overlay`, `prepare`).
    pub fn empty(
        render_device: &RenderDevice,
        config: Config,
        epoch: Epoch,
        first_sequence: u64,
        fog_size: [u32; 2],
    ) -> Result<Self, Error> {
        let scene = Scene {
            epoch,
            first_sequence,
            pages: &[],
            materials: &[],
            models: &[],
            fog_size,
            overlay: None,
        };
        Self::create_with_device(
            render_device,
            config,
            &scene,
            cfg!(feature = "deterministic-render"),
        )
    }

    #[cfg(feature = "snapshot")]
    pub(crate) fn create(
        device: &Device,
        queue: &Queue,
        config: Config,
        scene: &Scene<'_>,
        fixed: bool,
    ) -> Result<Self, Error> {
        let rd = Self::standalone_device(device, queue);
        Self::create_with_device(&rd, config, scene, fixed)
    }

    pub(crate) fn create_with_device(
        rd: &RenderDevice,
        config: Config,
        scene: &Scene<'_>,
        fixed: bool,
    ) -> Result<Self, Error> {
        let device = rd.device();
        let queue = rd.queue();
        let limits = validate_config(config, device, scene)?;
        let mut resident = Resident::new(device);
        for (i, page) in scene.pages.iter().enumerate() {
            let key = Resident::ordinal_key(1, i);
            resident.admit_page(rd, key, None, page, &limits)?;
        }
        for (i, material) in scene.materials.iter().enumerate() {
            let key = Resident::ordinal_key(2, i);
            let _ = resident.admit_material(rd, key.into(), *material, &limits)?;
        }
        let mut init_pools = Vec::with_capacity(scene.models.len());
        for (i, model) in scene.models.iter().enumerate() {
            let key = Resident::ordinal_key(3, i);
            let (_, pool) = resident.admit_model(device, key.into(), model, &limits)?;
            if let Some(pool) = pool {
                init_pools.push(pool);
            }
        }
        resident.rebuild_sorted_draws(&limits)?;
        if config.batching == Batching::Indirect
            && (resident.buckets.len() > limits.max_workgroups_per_dim() as usize
                || size_of_val(resident.buckets.as_slice()) as u64 > limits.max_storage_binding())
        {
            return Err(Error::Limit("indirect bucket table"));
        }
        let resident_bytes = payload_resident(config, scene, &resident);
        if resident_bytes > config.max_bytes {
            return Err(Error::Limit("GPU payload"));
        }
        let _ = resident.flush_gpu(device, queue, &limits);

        let fog = texture::texture(
            device,
            "projected sight",
            scene.fog_size,
            wgpu::TextureFormat::R8Unorm,
            Usage::TEXTURE_BINDING | Usage::COPY_DST,
        );
        let buffers = Buffers::new(
            device,
            resident.slot_count(),
            resident.bone_count(),
            resident.visible_count,
            &resident.draws,
            &limits,
        )?;
        let view_state = ViewState::new(
            rd,
            &buffers.frame,
            &buffers.reflect_frame,
            &fog,
            config,
            resident.water.is_some(),
        );
        let inputs = Bindings {
            frame: &buffers.frame,
            reflect_frame: &buffers.reflect_frame,
            slots: &buffers.slots,
            bones: &buffers.bones,
            parameters: &resident.materials.buffer,
            point_lights: &buffers.point_lights,
            fog: &fog,
            clouds: &view_state.cloud_texture,
            targets: &view_state.targets,
        };
        let surface = SurfacePass::new(
            rd,
            inputs,
            &resident.materials.materials,
            &resident.entries,
            fixed,
        );
        let visibility = Visibility::new(
            rd,
            config.batching,
            &buffers,
            &resident.buckets,
            &resident.draws,
            resident.visible_count,
        );
        let mut paint = scene
            .overlay
            .map(|overlay| Paint::new(rd, config, &buffers.frame, overlay, &[]));
        let offscreen = if let Some(paint) = &mut paint {
            let (offscreen, views) = Offscreen::new(
                rd,
                &buffers.slots,
                &buffers.bones,
                &resident.materials.buffer,
                &surface,
            );
            paint.set_dynamic_page(OverlayPageId::BLUR, views.blur);
            paint.set_dynamic_page(OverlayPageId::SCENE_PORTRAIT, views.portrait);
            paint.set_dynamic_page(OverlayPageId::SCENE_PARTICLE, views.particle);
            Some(offscreen)
        } else {
            None
        };
        let state = State::new(
            scene.epoch,
            scene.first_sequence,
            init_pools,
            resident.slot_count(),
            resident.bone_count(),
            fog,
            paint,
        );
        Ok(Self {
            render_device: rd.clone(),
            device: device.clone(),
            queue: queue.clone(),
            config,
            fixed,
            state,
            buffers,
            resident,
            view_state,
            particles: None,
            surface,
            offscreen,
            offscreen_plan: OffscreenPlan::default(),
            films: Default::default(),
            offscreen_backgrounds: Vec::new(),
            offscreen_particles: Vec::new(),
            visibility,
            occupied: Vec::new(),
            reflect_occupied: Vec::new(),
            reflect_culled: false,
            point_lights: Vec::new(),
            point_lights_dirty: false,
            underlay_visible: false,
            previous: None,
            frame: 0,
            resident_bytes,
            world_lut_bytes: 0,
            world_sky_bytes: 0,
            external_particle_bytes: 0,
            particle_budget_drops: 0,
            animation: None,
            clips: Default::default(),
            refused_poses: Vec::new(),
            timer: if config.timestamps {
                Timer::new(device, queue)
            } else {
                None
            },
        })
    }

    /// Enable the Panorama overlay surface and dynamic offscreen targets in place without
    /// rebuilding pipelines or 3D GPU residency.
    pub fn ensure_overlay(&mut self, atlas: &Page<'_>, capacity: u32) -> Result<(), Error> {
        if self.state.paint.is_some() {
            return Ok(());
        }
        let dummy = [0u8; 4];
        let placeholder = Page {
            size: [1, 1],
            display: [1, 1],
            layers: 1,
            mips: 1,
            format: crate::PageFormat::Rgba8UnormSrgb,
            data: &dummy,
        };
        let mut pages = Vec::with_capacity(gemdota2_draw::OVERLAY_STATIC_PAGE_BASE as usize);
        pages.push(*atlas);
        while pages.len() < gemdota2_draw::OVERLAY_STATIC_PAGE_BASE as usize {
            pages.push(placeholder);
        }
        let keys = vec![None; pages.len()];
        let overlay = Overlay {
            pages: &pages,
            capacity,
        };
        let limits = Limits::portable().with_max_bytes(self.config.max_bytes);
        overlay::validate_overlay(&overlay, &self.device, &limits)?;
        let bytes = overlay::overlay_bytes(&overlay) + offscreen::total_bytes();
        if self.resident_bytes.saturating_add(bytes) > self.config.max_bytes {
            return Err(Error::Limit("GPU payload"));
        }
        let mut paint = Paint::new(
            &self.render_device,
            self.config,
            &self.buffers.frame,
            overlay,
            &keys,
        );
        let (offscreen, views) = Offscreen::new(
            &self.render_device,
            &self.buffers.slots,
            &self.buffers.bones,
            &self.resident.materials.buffer,
            &self.surface,
        );
        paint.set_dynamic_page(OverlayPageId::BLUR, views.blur);
        paint.set_dynamic_page(OverlayPageId::SCENE_PORTRAIT, views.portrait);
        paint.set_dynamic_page(OverlayPageId::SCENE_PARTICLE, views.particle);
        self.state.paint = Some(paint);
        self.offscreen = Some(offscreen);
        self.films = Default::default();
        self.resident_bytes = self.resident_bytes.saturating_add(bytes);
        Ok(())
    }

    /// Enable the dedicated world-space Panorama underlay surface (overhead healthbars &
    /// marquee selection box), composited underneath the main HUD overlay so `MatchHud`
    /// stays strictly incremental.
    pub fn ensure_underlay(&mut self, atlas: &Page<'_>, capacity: u32) -> Result<(), Error> {
        if self.state.underlay.is_some() {
            return Ok(());
        }
        let dummy = [0u8; 4];
        let placeholder = Page {
            size: [1, 1],
            display: [1, 1],
            layers: 1,
            mips: 1,
            format: crate::PageFormat::Rgba8UnormSrgb,
            data: &dummy,
        };
        let static_base = gemdota2_draw::OVERLAY_STATIC_PAGE_BASE as usize;
        let mut pages = Vec::with_capacity(static_base);
        pages.push(*atlas);
        while pages.len() < static_base {
            pages.push(placeholder);
        }
        let keys = vec![None; pages.len()];
        let overlay = Overlay {
            pages: &pages,
            capacity,
        };
        let limits = Limits::portable().with_max_bytes(self.config.max_bytes);
        overlay::validate_overlay(&overlay, &self.device, &limits)?;
        let bytes = overlay::overlay_bytes(&overlay);
        if self.resident_bytes.saturating_add(bytes) > self.config.max_bytes {
            return Err(Error::Limit("GPU payload"));
        }
        let mut underlay = Paint::new(
            &self.render_device,
            self.config,
            &self.buffers.frame,
            overlay,
            &keys,
        );
        if let Some(paint) = &self.state.paint {
            for idx in static_base..paint.page_count() {
                if let Some((sheet, view)) = paint.page_entry(idx) {
                    underlay.add_shared_page_view(sheet, view);
                }
            }
        }
        self.state.underlay = Some(underlay);
        self.resident_bytes = self.resident_bytes.saturating_add(bytes);
        Ok(())
    }

    /// Apply incremental overlay deltas to the world-space Panorama underlay surface.
    pub fn apply_underlay<'a>(
        &mut self,
        changes: impl Iterator<Item = crate::Delta<'a>> + Clone,
    ) -> Result<(), Error> {
        let available = self.overlay_budget();
        self.state.apply_underlay(&self.queue, changes, available)
    }

    /// Toggle visibility of the world-space Panorama underlay without disturbing its
    /// retained incremental delta buffer.
    pub fn set_underlay_visible(&mut self, visible: bool) {
        self.underlay_visible = visible;
    }

    /// Incrementally admit a 3D texture page by content-addressed `ResidencyKey`.
    pub fn admit_page(
        &mut self,
        key: ResidencyKey,
        cache_key: Option<ResidencyKey>,
        page: &Page<'_>,
    ) -> Result<PageId, Error> {
        if let Some(existing) = self.resident.page_id(key) {
            return Ok(existing);
        }
        let limits = Limits::portable().with_max_bytes(self.config.max_bytes);
        let bytes = page.data.len() as u64;
        if bytes > self.spare_bytes() {
            return Err(Error::Limit("GPU payload"));
        }
        let id = self
            .resident
            .admit_page(&self.render_device, key, cache_key, page, &limits)?;
        self.resident_bytes = self.resident_bytes.saturating_add(bytes);
        Ok(id)
    }

    /// Attach a cooked sprite sheet to an admitted particle texture page, so `sprite.wgsl` picks
    /// each particle's sequence and frame the same way for world particles and
    /// `<DOTAParticleScenePanel>` sprites.
    pub fn set_page_sheet(
        &mut self,
        page: PageId,
        sequences: &[SheetSequence],
    ) -> Result<(), Error> {
        let idx = page.get() as usize;
        if idx >= self.resident.page_views.len() {
            return Err(Error::Invalid("sprite sheet page"));
        }
        if sequences.is_empty()
            || self
                .resident
                .page_sheets
                .get(idx)
                .is_some_and(Option::is_some)
        {
            return Ok(());
        }
        let valid =
            |s: &SheetSequence| !s.frames.is_empty() && s.frames.iter().all(SheetFrame::is_valid);
        if !sequences.iter().all(valid) {
            return Err(Error::Invalid("sprite sheet uv"));
        }
        let rows = sheet_rows(sequences);
        let bytes = size_of_val(rows.as_slice()) as u64;
        if bytes > self.spare_bytes() {
            return Err(Error::Limit("GPU payload"));
        }
        let added = self
            .resident
            .set_page_sheet(&self.device, page, &rows, sequences.len() as u32);
        self.resident_bytes = self.resident_bytes.saturating_add(added);
        Ok(())
    }

    /// Incrementally admit a 6-face cubemap texture page by content-addressed `ResidencyKey`.
    pub fn admit_cube_page(
        &mut self,
        key: ResidencyKey,
        cache_key: Option<ResidencyKey>,
        page: &Page<'_>,
    ) -> Result<CubePageId, Error> {
        if let Some(existing) = self.resident.cube_page_id(key) {
            return Ok(existing);
        }
        let limits = Limits::portable().with_max_bytes(self.config.max_bytes);
        let bytes = page.data.len() as u64;
        if bytes > self.spare_bytes() {
            return Err(Error::Limit("GPU payload"));
        }
        let id =
            self.resident
                .admit_cube_page(&self.render_device, key, cache_key, page, &limits)?;
        self.resident_bytes = self.resident_bytes.saturating_add(bytes);
        Ok(id)
    }

    /// Incrementally admit a 3D material into the append-only `MaterialTable`.
    pub fn admit_material(
        &mut self,
        identity: impl Into<Identity>,
        material: Material,
    ) -> Result<MaterialId, Error> {
        let identity = identity.into();
        let limits = Limits::portable().with_max_bytes(self.config.max_bytes);
        let mat_bytes = size_of::<GpuMaterial>() as u64;
        if !self.resident.materials.contains(identity.key) && mat_bytes > self.spare_bytes() {
            return Err(Error::Limit("GPU payload"));
        }
        let (id, added) =
            self.resident
                .admit_material(&self.render_device, identity, material, &limits)?;
        if added {
            self.resident_bytes = self.resident_bytes.saturating_add(mat_bytes);
        }
        Ok(id)
    }

    /// Incrementally admit a 3D model pool into `Resident` + `State`.
    /// Returns `(ModelId, true)` when newly admitted, or `(ModelId, false)` if already resident.
    pub fn admit_model(
        &mut self,
        identity: impl Into<Identity>,
        model: &Model<'_>,
    ) -> Result<(ModelId, bool), Error> {
        let identity = identity.into();
        if let Some(existing) = self.resident.model_id(identity.key) {
            return Ok((existing, false));
        }
        let geom_bytes = model.parts.iter().fold(0_u64, |acc, p| {
            let v = (p.vertices.len() as u64).saturating_mul(size_of::<GpuVertex>() as u64);
            let i = (p.indices.len() as u64).saturating_mul(size_of::<u32>() as u64);
            acc.saturating_add(v).saturating_add(i)
        });
        let rows = u64::from(model.bones) + u64::from(face_rows(model.faces));
        let table_bytes = u64::from(model.capacity)
            .saturating_mul(size_of::<GpuSlot>() as u64)
            .saturating_add(
                u64::from(model.capacity)
                    .saturating_mul(rows)
                    .saturating_mul(size_of::<GpuBone>() as u64),
            );
        let added_bytes = geom_bytes.saturating_add(table_bytes);
        if added_bytes > self.spare_bytes() {
            return Err(Error::Limit("GPU payload"));
        }
        let limits = Limits::portable().with_max_bytes(self.config.max_bytes);
        let before = self.resident.table_bytes();
        let (id, pool) = self
            .resident
            .admit_model(&self.device, identity, model, &limits)?;
        if let Some(pool) = pool {
            self.state.insert_pool(id, pool);
            self.resident_bytes += self.resident.table_bytes() - before;
            Ok((id, true))
        } else {
            Ok((id, false))
        }
    }

    /// Replace the single skinned mesh of an already-resident procedural model in place without
    /// consuming a new model ID, instance slot, or draw bucket. Follow with [`Self::prepare`].
    pub fn update_model_mesh(
        &mut self,
        key: ResidencyKey,
        vertices: &[crate::Vertex],
        indices: &[u32],
    ) -> Result<(), Error> {
        let new_bytes = (vertices.len() as u64)
            .saturating_mul(size_of::<GpuVertex>() as u64)
            .saturating_add((indices.len() as u64).saturating_mul(size_of::<u32>() as u64));
        let old_bytes = self.resident.model_geometry_bytes(key);
        if new_bytes.saturating_sub(old_bytes) > self.spare_bytes() {
            return Err(Error::Limit("GPU payload"));
        }
        let limits = Limits::portable().with_max_bytes(self.config.max_bytes);
        let before = self.resident.table_bytes();
        let (id, pool) =
            self.resident
                .update_skinned_model(&self.device, key, vertices, indices, &limits)?;
        self.state.update_pool(id, pool);
        let after = self.resident.table_bytes();
        if after >= before {
            self.resident_bytes = self.resident_bytes.saturating_add(after - before);
        } else {
            self.resident_bytes = self.resident_bytes.saturating_sub(before - after);
        }
        self.previous = None;
        Ok(())
    }

    /// Release specific resident models that currently have no live instances, immediately
    /// reclaiming their geometry ranges, instance slots, and draw buckets. Follow with
    /// [`Self::prepare`].
    pub fn release_models(&mut self, projection: &mut Projection, models: &[ModelId]) -> u64 {
        let removable: BTreeSet<ModelId> = models
            .iter()
            .copied()
            .filter(|&id| self.is_model_resident(id) && !self.state.has_instances(id))
            .collect();
        if removable.is_empty() {
            return 0;
        }
        let before = self.resident.table_bytes();
        let (mut slots, mut palettes) = (Vec::new(), Vec::new());
        for (id, pool) in self
            .resident
            .release_specific_models(&self.device, &removable)
        {
            self.state.remove_pool(id, pool);
            projection.remove_pool(id);
            slots.push(pool.slots());
            palettes.push(pool.palettes());
        }
        self.state
            .release_slots(&self.queue, &self.buffers.slots, &slots);
        self.state
            .release_palettes(&self.queue, &self.buffers.bones, &palettes);
        self.state
            .truncate(self.resident.slot_count(), self.resident.bone_count());
        let freed = before.saturating_sub(self.resident.table_bytes());
        self.resident_bytes = self.resident_bytes.saturating_sub(freed);
        self.previous = None;
        freed
    }

    /// Leave a model out of the image the water mirrors, from the next [`Self::prepare`] on.
    pub fn hide_from_mirror(&mut self, key: ResidencyKey) {
        self.resident.hide_from_mirror(key);
    }

    /// Put a model of light under what effects lay on the ground, from the next [`Self::prepare`]
    /// on. One that hides the ground stays over that.
    pub fn lay_under_decals(&mut self, key: ResidencyKey) {
        self.resident.lay_under_decals(key);
    }

    pub(crate) fn admit_world_group(
        &mut self,
        identity: Identity,
        parts: &[WorldPartInput<'_>],
        static_slots: &[GpuSlot],
        main_world: bool,
    ) -> Result<(Range<u32>, bool), Error> {
        let geom_bytes = parts.iter().fold(0_u64, |acc, p| {
            let v =
                match p.family {
                    VertexFamily::Static => (p.static_verts.len() as u64)
                        .saturating_mul(size_of::<StaticVertex>() as u64),
                    VertexFamily::Terrain => (p.terrain_verts.len() as u64)
                        .saturating_mul(size_of::<TerrainVertex>() as u64),
                    VertexFamily::Skinned => 0,
                };
            let i = (p.indices.len() as u64).saturating_mul(size_of::<u32>() as u64);
            acc.saturating_add(v).saturating_add(i)
        });
        let projected_added = geom_bytes.saturating_add(size_of_val(static_slots) as u64);
        let limits = Limits::portable().with_max_bytes(self.config.max_bytes);
        if projected_added > self.spare_bytes() {
            return Err(Error::Limit("GPU payload"));
        }
        let before_bytes = self.resident.table_bytes();
        let (slot_range, added) = self.resident.admit_world_group(
            &self.device,
            identity,
            parts,
            static_slots.len() as u32,
            main_world,
            &limits,
        )?;
        if added {
            self.state
                .append_static_slots(slot_range.start, static_slots);
            let after_bytes = self.resident.table_bytes();
            self.resident_bytes = self
                .resident_bytes
                .saturating_add(after_bytes.saturating_sub(before_bytes));
        }
        Ok((slot_range, added))
    }

    /// Release a set of previously admitted static world groups without tearing down the
    /// `Renderer`, overlay pages, or unrelated offscreen scene-panel worlds.
    /// `resident_bytes` is decremented strictly by actual freed arena + slot bytes.
    pub fn release_world_groups(&mut self, groups: &[ResidencyKey]) -> u64 {
        let before_bytes = self.resident.table_bytes();
        let ranges = self.resident.release_world_groups(&self.device, groups);
        if ranges.is_empty() {
            return 0;
        }
        self.state
            .release_slots(&self.queue, &self.buffers.slots, &ranges);
        self.state
            .truncate(self.resident.slot_count(), self.resident.bone_count());
        let after_bytes = self.resident.table_bytes();
        let freed_bytes = before_bytes.saturating_sub(after_bytes);
        self.resident_bytes = self.resident_bytes.saturating_sub(freed_bytes);
        self.previous = None;
        freed_bytes
    }

    /// Let go of every model that is not `kept`, and of the materials and pictures that nothing left is
    /// drawn with. Nothing goes that an instance on the screen or the world of the match needs. Returns
    /// how many bytes there are for something else now. Follow it by [`Self::prepare`].
    pub fn release_unused(&mut self, projection: &mut Projection, kept: &Kept) -> u64 {
        let before = self.resident_bytes;
        let tables = self.resident.table_bytes();
        let pools = 0..self.resident.pools.len() as u32;
        let shown = pools.map(ModelId::new);
        let shown = shown.filter(|&id| self.state.has_instances(id));
        let models: BTreeSet<_> = shown.chain(kept.models.iter().copied()).collect();
        let (mut slots, mut palettes) = (Vec::new(), Vec::new());
        for (id, pool) in self.resident.release_models(&self.device, &models) {
            self.state.remove_pool(id, pool);
            projection.remove_pool(id);
            slots.push(pool.slots());
            palettes.push(pool.palettes());
        }
        self.state
            .release_slots(&self.queue, &self.buffers.slots, &slots);
        self.state
            .release_palettes(&self.queue, &self.buffers.bones, &palettes);
        self.state
            .truncate(self.resident.slot_count(), self.resident.bone_count());
        let gone = self
            .resident
            .release_unused(&self.render_device, &kept.pages, &self.view_state);
        self.render_device.forget_textures(&gone.pages);
        let materials = (gone.materials * size_of::<GpuMaterial>()) as u64;
        let tables = tables - self.resident.table_bytes();
        self.resident_bytes -= gone.bytes + materials + tables;
        self.previous = None;
        before - self.resident_bytes
    }

    /// Whether the picture of a status effect is there, which it then stays for this frame.
    pub fn has_status_picture(&mut self, of: StatusPicture, key: ResidencyKey) -> bool {
        self.surface.status.has(of, key)
    }

    /// Take in a picture of a status effect, whose colours may be packed. False when so many others
    /// are asked for in this frame that there is no place for it, or the budget has none for any.
    pub fn admit_status_picture(
        &mut self,
        of: StatusPicture,
        key: ResidencyKey,
        page: (&Page<'_>, bool),
    ) -> Result<bool, Error> {
        if !self.surface.status.has_shelves() {
            let resident_bytes = self.resident_bytes.saturating_add(status::SHELF_BYTES);
            if resident_bytes > self.config.max_bytes {
                return Ok(false);
            }
            self.resident_bytes = resident_bytes;
            self.surface.status.set_up_shelves(&self.device);
            self.rebind_tables(false);
        }
        let rd = &self.render_device;
        self.surface.status.admit(rd, of, key, page)
    }

    /// The looks [`Delta::Paint`] numbers from now on. Follows the pictures of a frame.
    pub fn set_status_looks(&mut self, looks: &[StatusDraw]) {
        if self.surface.status.show(&self.queue, looks) {
            self.previous = None;
        }
    }

    /// Whether `model` is still here. Another may have its number once it has gone.
    #[must_use]
    pub fn is_model_resident(&self, model: ModelId) -> bool {
        let pool = self.resident.pools.get(model.get() as usize);
        pool.is_some_and(|pool| *pool != crate::geometry::Pool::GONE)
    }

    /// Restore neutral main-world environment assets (LUT, atmosphere, cloud, sky, sim offset).
    pub fn clear_main_world_env(&mut self) -> Result<(), Error> {
        self.clear_world_color_lut();
        self.set_world_atmosphere_textures(None, None, None, None, None)?;
        self.set_world_cloud_texture(None)?;
        self.clear_world_sky_cubemap();
        self.set_world_sim_offset([0, 0]);
        Ok(())
    }

    /// Number of currently resident static world groups (main + offscreen).
    #[must_use]
    pub fn world_group_count(&self) -> usize {
        self.resident.world_group_count()
    }

    pub(crate) fn resident_pages(&self) -> &std::collections::BTreeMap<ResidencyKey, PageId> {
        self.resident.page_index()
    }

    pub(crate) fn resident_cube_pages(
        &self,
    ) -> &std::collections::BTreeMap<ResidencyKey, CubePageId> {
        self.resident.cube_page_index()
    }

    /// Look up an already-resident 2D GPU texture page by content-addressed `ResidencyKey`.
    #[must_use]
    pub fn resident_page_id(&self, key: ResidencyKey) -> Option<PageId> {
        self.resident.page_id(key)
    }

    pub(crate) fn has_page(&self, key: ResidencyKey) -> bool {
        self.resident.page_id(key).is_some()
    }

    pub(crate) fn has_cube_page(&self, key: ResidencyKey) -> bool {
        self.resident.cube_page_id(key).is_some()
    }

    /// Whether a cooked pack 2D or cubemap material texture is already GPU-resident.
    #[must_use]
    pub fn has_pack_texture_resident(
        &self,
        graph: [u8; 32],
        link: gemdota2_assets::Link<gemdota2_assets::Texture>,
    ) -> bool {
        self.has_page(crate::material::pack_texture_residency_key(graph, link))
            || self.has_cube_page(crate::material::pack_cube_residency_key(graph, link))
    }

    /// Whether a cooked pack world environment or sky cubemap texture is already GPU-resident.
    #[must_use]
    pub fn has_pack_env_or_sky_resident(
        &self,
        graph: [u8; 32],
        link: gemdota2_assets::Link<gemdota2_assets::Texture>,
    ) -> bool {
        self.has_page(crate::material::env_texture_residency_key(graph, link))
            || self.has_cube_page(crate::material::sky_cube_residency_key(graph, link))
    }

    /// Count of resident 2D + cubemap GPU pages (cheap steady-frame watermark).
    #[must_use]
    pub fn resident_page_count(&self) -> usize {
        self.resident
            .page_index()
            .len()
            .saturating_add(self.resident.cube_page_count())
    }

    pub(crate) fn has_material(&self, key: ResidencyKey) -> bool {
        self.resident.materials.contains(key)
    }

    pub(crate) fn has_model(&self, key: ResidencyKey) -> bool {
        self.resident.model_id(key).is_some()
    }

    pub(crate) fn has_world_group(&self, key: ResidencyKey) -> bool {
        self.resident.has_world_group(key)
    }

    pub(crate) fn check_world_table_capacity(
        &self,
        added_group_slots: &[u32],
        added_buckets: usize,
        added_visible: u64,
    ) -> Result<(), Error> {
        let limits = Limits::portable().with_max_bytes(self.config.max_bytes);
        self.resident.check_world_table_capacity(
            added_group_slots,
            added_buckets,
            added_visible,
            &limits,
        )
    }

    /// Nothing that is there already goes for want of room, however little is left.
    pub fn set_max_bytes(&mut self, max_bytes: u64) {
        self.config.max_bytes = max_bytes;
    }

    /// Remaining GPU residency capacity available for subsequent world/model/page admissions.
    #[must_use]
    pub fn available_budget(&self) -> ResidencyBudget {
        ResidencyBudget {
            remaining_buckets: self.resident.remaining_buckets(),
            remaining_payload_bytes: self.spare_bytes(),
        }
    }

    /// How much more of the world, of models and of their pictures there is room for. Poses keep
    /// theirs until they take it: with none left for them nobody on the screen would move.
    pub(crate) fn spare_bytes(&self) -> u64 {
        let most = POSE_BYTES.min(self.config.max_bytes / 16);
        let held_back = most.saturating_sub(self.pose_bytes());
        let taken = self.resident_bytes.saturating_add(held_back);
        self.config.max_bytes.saturating_sub(taken)
    }

    /// Whether newly admitted geometry/materials still need `prepare()` before drawing.
    #[must_use]
    pub fn needs_prepare(&self) -> bool {
        self.resident.draws_dirty
    }

    /// Grow the instance and bone tables on the GPU to all that is admitted and carry their rows
    /// over. The flags tell which of the two grew.
    fn grow_tables(&mut self, limits: &Limits) -> Result<(bool, bool), Error> {
        let slots_grew =
            self.buffers
                .grow_slots(&self.device, self.resident.slot_count(), limits)?;
        let bones_grew =
            self.buffers
                .grow_bones(&self.device, self.resident.bone_count(), limits)?;
        if slots_grew && !self.state.slots.is_empty() {
            self.queue.write_buffer(
                &self.buffers.slots,
                0,
                bytemuck::cast_slice(&self.state.slots),
            );
        }
        if bones_grew && !self.state.bones.is_empty() {
            self.queue.write_buffer(
                &self.buffers.bones,
                0,
                bytemuck::cast_slice(&self.state.bones),
            );
        }
        Ok((slots_grew, bones_grew))
    }

    /// Point everything that reads the instance, bone and material tables at their buffers.
    fn rebind_tables(&mut self, bones_grew: bool) {
        self.surface.rebind_scene(
            &self.device,
            crate::pipeline::SceneBuffers {
                frame: &self.buffers.frame,
                reflect_frame: &self.buffers.reflect_frame,
                slots: &self.buffers.slots,
                bones: &self.buffers.bones,
                parameters: &self.resident.materials.buffer,
                point_lights: &self.buffers.point_lights,
            },
        );
        if let Some(offscreen) = &mut self.offscreen {
            offscreen.rebind_scene(
                &self.render_device,
                &self.buffers.slots,
                &self.buffers.bones,
                &self.resident.materials.buffer,
                &self.surface,
            );
        }
        if bones_grew && let Some(animation) = &mut self.animation {
            animation.rebind_bones(&self.device, &self.render_device, &self.buffers.bones);
        }
    }

    /// Sync the instance and bone tables on GPU with any newly admitted CPU rows without
    /// flushing incomplete geometry arenas or rebuilding draw buckets (keeps `snapshot()`
    /// readback of both tables 100% coherent during held-Dashboard transition wait frames).
    pub fn sync_slots(&mut self) -> Result<(), Error> {
        let limits = Limits::portable().with_max_bytes(self.config.max_bytes);
        let (slots_grew, bones_grew) = self.grow_tables(&limits)?;
        if slots_grew || bones_grew {
            self.rebind_tables(bones_grew);
        }
        if slots_grew {
            self.visibility = Visibility::new(
                &self.render_device,
                self.config.batching,
                &self.buffers,
                &self.resident.buckets,
                &self.resident.draws,
                self.resident.visible_count,
            );
        }
        self.state
            .flush_static_slots(&self.queue, &self.buffers.slots);
        Ok(())
    }

    /// Flush completed main-world static & terrain vertex/index buffers and initialize water
    /// reflection targets once when world admission completes during a transition wait frame,
    /// overlapping map GPU upload behind remaining hero decoding with zero buffer reallocation
    /// and without exposing match world draws while the previous screen is still active.
    pub fn flush_completed_world(&mut self) {
        let limits = Limits::portable().with_max_bytes(self.config.max_bytes);
        self.resident
            .main_world_static
            .flush(&self.device, &self.queue, &limits);
        self.resident
            .main_world_terrain
            .flush(&self.device, &self.queue, &limits);
        if self.resident.water.is_some() && !self.view_state.has_water {
            let extra = viewport_bytes(self.config.size, true)
                .saturating_sub(viewport_bytes(self.config.size, false));
            self.resident_bytes = self.resident_bytes.saturating_add(extra);
            self.view_state.enable_water(
                &self.device,
                &self.buffers.frame,
                &self.buffers.reflect_frame,
                &self.state.fog,
                self.config,
            );
            self.surface.rebind_targets(
                &self.device,
                &self.state.fog,
                &self.view_state.cloud_texture,
                &self.view_state.targets,
            );
        }
    }

    /// Flush any appended `Resident` pages, materials, vertices, indices, pools, and canonical
    /// `ResidentDrawKey`-sorted draw buckets to the GPU.
    pub fn prepare(&mut self) -> Result<(), Error> {
        let limits = Limits::portable().with_max_bytes(self.config.max_bytes);
        let mut rebind_scene = self.resident.flush_gpu(&self.device, &self.queue, &limits);

        let (slots_grew, bones_grew) = self.grow_tables(&limits)?;
        rebind_scene |= slots_grew || bones_grew;
        let mut rebind_cull = slots_grew;
        self.state
            .flush_static_slots(&self.queue, &self.buffers.slots);

        if self.resident.draws_dirty {
            self.resident.rebuild_sorted_draws(&limits)?;
            if self.config.batching == Batching::Indirect
                && (self.resident.buckets.len() > limits.max_workgroups_per_dim() as usize
                    || size_of_val(self.resident.buckets.as_slice()) as u64
                        > limits.max_storage_binding())
            {
                return Err(Error::Limit("indirect bucket table"));
            }
            if self.resident.water.is_some() && !self.view_state.has_water {
                let extra = viewport_bytes(self.config.size, true)
                    .saturating_sub(viewport_bytes(self.config.size, false));
                self.resident_bytes = self.resident_bytes.saturating_add(extra);
                self.view_state.enable_water(
                    &self.device,
                    &self.buffers.frame,
                    &self.buffers.reflect_frame,
                    &self.state.fog,
                    self.config,
                );
                self.surface.rebind_targets(
                    &self.device,
                    &self.state.fog,
                    &self.view_state.cloud_texture,
                    &self.view_state.targets,
                );
            }
            self.surface.sync_draws(
                &self.render_device,
                &self.resident.materials.materials,
                &self.resident.entries,
                self.fixed,
            );
            let _ = self.buffers.sync_visible_and_draws(
                &self.device,
                &self.queue,
                self.resident.visible_count,
                &self.resident.draws,
                &limits,
            )?;
            rebind_cull = true;
            self.previous = None;
        }

        if rebind_scene {
            self.rebind_tables(bones_grew);
        }
        if rebind_cull {
            self.visibility = Visibility::new(
                &self.render_device,
                self.config.batching,
                &self.buffers,
                &self.resident.buckets,
                &self.resident.draws,
                self.resident.visible_count,
            );
            self.reflect_culled = false;
            self.previous = None;
        }
        Ok(())
    }

    #[must_use]
    pub fn resident_model_count(&self) -> usize {
        self.resident.model_count()
    }

    fn overlay_budget(&self) -> usize {
        crate::overlay::MAX_OVERLAY_DRAWS
    }

    /// Set the bounded offscreen Panorama pre-pass plan for subsequent `draw`/`draw_at` calls.
    pub fn set_offscreen(&mut self, plan: OffscreenPlan) {
        if let (Some(offscreen), Some(paint)) = (&mut self.offscreen, &mut self.state.paint) {
            let refitted = [
                (OverlayPageId::BLUR, offscreen.fit_blur_targets(&plan)),
                (
                    OverlayPageId::SCENE_PORTRAIT,
                    offscreen.fit_scene_targets(&plan),
                ),
            ];
            for (page, targets) in refitted {
                if let Some((atlas, change)) = targets {
                    paint.set_dynamic_page(page, atlas);
                    self.resident_bytes = self.resident_bytes.saturating_add_signed(change);
                }
            }
        }
        self.offscreen_plan = plan;
        self.offscreen_backgrounds.clear();
        self.offscreen_particles.clear();
    }

    /// Put a picture of a film in each of the slots of `OverlayPageId::FILMS`, or nothing.
    pub fn set_films(
        &mut self,
        pictures: &[Option<gemdota2_draw::FilmPicture>; gemdota2_draw::MAX_FILMS],
    ) -> Result<(), Error> {
        for (index, picture) in pictures.iter().enumerate() {
            let Some(paint) = &mut self.state.paint else {
                return Ok(());
            };
            let page = OverlayPageId::FILMS[index];
            let slot = &mut self.films[index];
            let change = match slot.show(&self.device, &self.queue, picture.as_ref())? {
                Change::None => continue,
                Change::View(view, change) => {
                    paint.set_dynamic_page(page, view);
                    change
                }
                Change::Empty(change) => {
                    self.set_overlay_page_placeholder_at(page.get() as usize)?;
                    change
                }
            };
            self.resident_bytes = self.resident_bytes.saturating_add_signed(change);
        }
        Ok(())
    }

    pub fn set_offscreen_backgrounds(&mut self, backgrounds: Vec<Option<OffscreenPortraitBg>>) {
        self.offscreen_backgrounds = backgrounds;
    }

    pub fn set_offscreen_particles(&mut self, batches: Vec<OffscreenParticleBatch>) {
        self.offscreen_particles = batches;
    }

    /// Set the active visible local deferred point lights (up to `MAX_VISIBLE_POINT_LIGHTS` = 64,
    /// canonical ascending ID order) for subsequent draws.
    pub fn set_point_lights(&mut self, lights: &[PointLightDraw]) -> Result<(), Error> {
        if lights.len() > MAX_VISIBLE_POINT_LIGHTS {
            return Err(Error::DrawBudget("visible point lights"));
        }
        let mut next = Vec::with_capacity(lights.len());
        for light in lights {
            if !light.origin.iter().all(|v| v.is_finite())
                || !light.color.iter().all(|v| v.is_finite())
                || !(light.radius > 0.0 && light.radius.is_finite())
                || !light.start_falloff.is_finite()
                || !(0.0..=1.0).contains(&light.start_falloff)
            {
                return Err(Error::Invalid("point light"));
            }
            next.push(GpuPointLight {
                origin_radius: [
                    light.origin[0],
                    light.origin[1],
                    light.origin[2],
                    light.radius,
                ],
                color_falloff: [
                    light.color[0],
                    light.color[1],
                    light.color[2],
                    (1.0 - light.start_falloff).max(1e-4),
                ],
            });
        }
        if next != self.point_lights {
            self.point_lights = next;
            self.point_lights_dirty = true;
            self.previous = None;
        }
        Ok(())
    }

    /// Bind cooked resident cloud-shadow texture (`light_clouds_00.vtex`) for sun shadow modulation.
    pub fn set_world_cloud_texture(&mut self, cloud: Option<PageId>) -> Result<(), Error> {
        self.view_state.cloud_texture = match cloud {
            Some(id) => self
                .resident
                .page_views
                .get(id.get() as usize)
                .cloned()
                .ok_or(Error::Invalid("cloud shadow texture page"))?,
            None => self.render_device.white_2d_array.clone(),
        };
        self.surface.rebind_targets(
            &self.device,
            &self.state.fog,
            &self.view_state.cloud_texture,
            &self.view_state.targets,
        );
        self.previous = None;
        Ok(())
    }

    /// Install a baked `16×16×16` RGBA8 3D color-correction LUT for post-processing.
    pub fn set_world_color_lut(&mut self, bytes: &[u8]) -> Result<(), Error> {
        let next_bytes = bytes.len() as u64;
        let base = self.resident_bytes.saturating_sub(self.world_lut_bytes);
        let total = base.saturating_add(next_bytes);
        if total > self.config.max_bytes {
            return Err(Error::Limit("GPU payload"));
        }
        let view = self.render_device.create_color_lut_3d(bytes)?;
        self.world_lut_bytes = next_bytes;
        self.resident_bytes = total;
        self.view_state.color_lut = view;
        self.view_state.rebind_passes(
            &self.device,
            &self.buffers.frame,
            &self.buffers.reflect_frame,
            &self.state.fog,
        );
        self.previous = None;
        Ok(())
    }

    /// Restore the identity 3D color-correction LUT and release any prior world LUT byte charge.
    pub fn clear_world_color_lut(&mut self) {
        self.resident_bytes = self.resident_bytes.saturating_sub(self.world_lut_bytes);
        self.world_lut_bytes = 0;
        self.view_state.color_lut = self.render_device.identity_lut.clone();
        self.view_state.rebind_passes(
            &self.device,
            &self.buffers.frame,
            &self.buffers.reflect_frame,
            &self.state.fog,
        );
        self.previous = None;
    }

    /// Install a cooked 6-face skybox cubemap for planar water reflections.
    pub fn set_world_sky_cubemap(
        &mut self,
        key: Option<ResidencyKey>,
        page: &Page<'_>,
    ) -> Result<(), Error> {
        let limits = Limits::portable();
        texture::validate_cube_page(page, &self.device, &limits)?;
        let next_bytes = page.data.len() as u64;
        let base = self.resident_bytes.saturating_sub(self.world_sky_bytes);
        let total = base.saturating_add(next_bytes);
        if total > self.config.max_bytes {
            return Err(Error::Limit("GPU payload"));
        }
        let view = self.render_device.upload_cached_cube_page(key, page);
        self.world_sky_bytes = next_bytes;
        self.resident_bytes = total;
        self.view_state.sky_cube = view;
        self.view_state.rebind_passes(
            &self.device,
            &self.buffers.frame,
            &self.buffers.reflect_frame,
            &self.state.fog,
        );
        self.previous = None;
        Ok(())
    }

    /// Bind a resident 6-face skybox cubemap page for planar water reflections without
    /// re-reading CPU bytes.
    pub fn set_world_sky_cube_page(&mut self, sky: Option<CubePageId>) -> Result<(), Error> {
        let view = match sky {
            Some(id) => self
                .resident
                .cube_views
                .get(id.get() as usize)
                .cloned()
                .ok_or(Error::Invalid("world sky cubemap page"))?,
            None => self.render_device.white_cube.clone(),
        };
        self.resident_bytes = self.resident_bytes.saturating_sub(self.world_sky_bytes);
        self.world_sky_bytes = 0;
        self.view_state.sky_cube = view;
        self.view_state.rebind_passes(
            &self.device,
            &self.buffers.frame,
            &self.buffers.reflect_frame,
            &self.state.fog,
        );
        self.previous = None;
        Ok(())
    }

    /// Restore the neutral fallback reflection sky cubemap and release any prior world sky byte charge.
    pub fn clear_world_sky_cubemap(&mut self) {
        self.resident_bytes = self.resident_bytes.saturating_sub(self.world_sky_bytes);
        self.world_sky_bytes = 0;
        self.view_state.sky_cube = self.render_device.white_cube.clone();
        self.view_state.rebind_passes(
            &self.device,
            &self.buffers.frame,
            &self.buffers.reflect_frame,
            &self.state.fog,
        );
        self.previous = None;
    }

    /// Bind cooked resident atmosphere textures (`height_fog_texture0/1`, `fog_opacity_map`,
    /// `fog_flow_map`, and dedicated `fow_clouds_01`) for the fullscreen post-water pass.
    pub fn set_world_atmosphere_textures(
        &mut self,
        hf_tex0: Option<PageId>,
        hf_tex1: Option<PageId>,
        fog_opacity: Option<PageId>,
        hf_flow: Option<PageId>,
        fow_clouds: Option<PageId>,
    ) -> Result<(), Error> {
        let resolve = |opt: Option<PageId>| -> Result<wgpu::TextureView, Error> {
            match opt {
                Some(id) => self
                    .resident
                    .page_views
                    .get(id.get() as usize)
                    .cloned()
                    .ok_or(Error::Invalid("atmosphere texture page")),
                None => Ok(self.render_device.white_2d_array.clone()),
            }
        };
        self.view_state.hf_tex0 = resolve(hf_tex0)?;
        self.view_state.hf_tex1 = resolve(hf_tex1)?;
        self.view_state.fog_opacity = resolve(fog_opacity)?;
        self.view_state.hf_flow = resolve(hf_flow)?;
        self.view_state.fow_clouds = resolve(fow_clouds)?;
        self.view_state.has_fow_clouds = fow_clouds.is_some();
        self.view_state.has_hf_flow = hf_flow.is_some();
        self.view_state.rebind_passes(
            &self.device,
            &self.buffers.frame,
            &self.buffers.reflect_frame,
            &self.state.fog,
        );
        self.previous = None;
        Ok(())
    }

    pub fn set_world_sim_offset(&mut self, sim_offset_q16: [i32; 2]) {
        self.view_state.sim_offset = [
            sim_offset_q16[0] as f32 / 65536.0,
            sim_offset_q16[1] as f32 / 65536.0,
        ];
        self.previous = None;
    }

    /// Re-anchor epoch/sequence and clear instances, particles, animations, and fog in place
    /// without recompiling pipelines or rebuilding geometry, world textures, or overlay pages.
    pub fn rebase(&mut self, epoch: Epoch, first_sequence: u64) {
        self.state.rebase(epoch, first_sequence, &self.queue);
        if let Some(particles) = self.particles.take() {
            self.resident_bytes = self.resident_bytes.saturating_sub(particles.bytes);
        }
        self.release_animation();
        self.offscreen_plan = OffscreenPlan::default();
        self.offscreen_backgrounds.clear();
        self.offscreen_particles.clear();
        self.point_lights.clear();
        self.point_lights_dirty = false;
        self.underlay_visible = false;
        self.particle_budget_drops = 0;
        self.reflect_culled = false;
        self.previous = None;
    }

    /// Cold-equivalent in-place reset for deterministic capture scene reuse: restores
    /// frame counters, dynamic buffers, fog, glyph atlas, offscreen targets, and appended
    /// overlay pages so the next capture produces bit-exact output and `FrameStats` identical
    /// to a freshly constructed `Renderer`.
    #[cfg(feature = "snapshot")]
    pub fn reset_for_capture(
        &mut self,
        epoch: Epoch,
        first_sequence: u64,
        size: [u32; 2],
        base_overlay_pages: usize,
    ) -> Result<(), Error> {
        if size != self.config.size {
            self.resize(size)?;
        }
        if let Some(particles) = self.particles.take() {
            self.resident_bytes = self.resident_bytes.saturating_sub(particles.bytes);
        }
        if let Some(animation) = self.animation.take() {
            self.resident_bytes = self.resident_bytes.saturating_sub(animation.bytes);
        }
        self.release_animation();
        self.offscreen_plan = OffscreenPlan::default();
        self.offscreen_backgrounds.clear();
        self.offscreen_particles.clear();
        self.point_lights.clear();
        self.point_lights_dirty = false;
        self.underlay_visible = false;
        self.particle_budget_drops = 0;
        self.reflect_culled = false;
        self.previous = None;
        self.frame = 0;
        for draw in &mut self.resident.draws {
            draw.instance_count = 0;
        }
        if let Visibility::Direct {
            main,
            reflect,
            reflect_draws,
        } = &mut self.visibility
        {
            main.fill([0; 2]);
            reflect.fill([0; 2]);
            for draw in reflect_draws {
                draw.instance_count = 0;
            }
        }
        let mut encoder = self.device.create_command_encoder(&Default::default());
        encoder.clear_buffer(&self.buffers.bones, 0, None);
        encoder.clear_buffer(&self.buffers.visible, 0, None);
        encoder.clear_buffer(&self.buffers.point_lights, 0, None);
        let removed_overlay_bytes = self.state.reset_for_capture(
            epoch,
            first_sequence,
            &self.render_device,
            &mut encoder,
            &self.buffers.frame,
            base_overlay_pages,
        );
        if self.state.slots.is_empty() {
            encoder.clear_buffer(&self.buffers.slots, 0, None);
        } else {
            self.queue.write_buffer(
                &self.buffers.slots,
                0,
                bytemuck::cast_slice(&self.state.slots),
            );
        }
        self.resident_bytes = self.resident_bytes.saturating_sub(removed_overlay_bytes);
        if let Some(offscreen) = &mut self.offscreen {
            offscreen.clear_for_capture(&mut encoder);
        }
        self.queue.submit([encoder.finish()]);
        Ok(())
    }

    /// Reset static overlay pages back to `OVERLAY_STATIC_PAGE_BASE` on an overlay registry
    /// generation mismatch (defense in depth), preserving glyph atlas & dynamic slots.
    /// Reset `Paint` and `Underlay` static overlay pages back to `OVERLAY_STATIC_PAGE_BASE`.
    pub fn reset_overlay_static_pages(&mut self) {
        let base = gemdota2_draw::OVERLAY_STATIC_PAGE_BASE as usize;
        let mut removed = 0u64;
        if let Some(paint) = self.state.paint.as_mut() {
            removed = removed.saturating_add(paint.truncate_pages(base));
        }
        if let Some(underlay) = self.state.underlay.as_mut() {
            removed = removed.saturating_add(underlay.truncate_pages(base));
        }
        self.resident_bytes = self.resident_bytes.saturating_sub(removed);
        self.previous = None;
    }

    /// Zero the primary overlay R8 glyph atlas before a newly active `UiSurface` uploads its
    /// fresh shelf-packed glyphs so bilinear filtering never bleeds stale pixels from a prior
    /// surface's 1-texel gutters.
    pub fn clear_overlay_glyph_atlas(&mut self) {
        if let Some(paint) = self.state.paint.as_ref() {
            self.render_device.zero_r8_texture(&paint.atlas);
        }
    }

    /// Reallocate the primary overlay R8 glyph atlas to `side × side` (zero-initialized),
    /// preserving all resident static and dynamic overlay pages.
    pub fn resize_overlay_glyph_atlas(&mut self, side: u32) -> Result<(), Error> {
        self.resize_paint_glyph_atlas(false, side)
    }

    /// Reallocate the world-space underlay R8 glyph atlas to `side × side` (zero-initialized).
    pub fn resize_underlay_glyph_atlas(&mut self, side: u32) -> Result<(), Error> {
        self.resize_paint_glyph_atlas(true, side)
    }

    fn resize_paint_glyph_atlas(&mut self, underlay: bool, side: u32) -> Result<(), Error> {
        let Some(current_width) = (if underlay {
            self.state.underlay.as_ref().map(|p| p.atlas.width())
        } else {
            self.state.paint.as_ref().map(|p| p.atlas.width())
        }) else {
            return Ok(());
        };
        if current_width == side {
            if underlay {
                if let Some(p) = self.state.underlay.as_ref() {
                    self.render_device.zero_r8_texture(&p.atlas);
                }
            } else if let Some(p) = self.state.paint.as_ref() {
                self.render_device.zero_r8_texture(&p.atlas);
            }
            return Ok(());
        }
        let bytes = u64::from(side) * u64::from(side);
        let prev_bytes = u64::from(current_width) * u64::from(current_width);
        let next_resident = self
            .resident_bytes
            .saturating_sub(prev_bytes)
            .saturating_add(bytes);
        if next_resident > self.config.max_bytes {
            return Err(Error::Limit("GPU payload"));
        }
        let zeros = vec![0u8; bytes as usize];
        let page = Page {
            size: [side, side],
            display: [side, side],
            layers: 1,
            mips: 1,
            format: crate::PageFormat::R8Unorm,
            data: &zeros,
        };
        let limits = Limits::portable().with_max_bytes(self.config.max_bytes);
        texture::validate_overlay_page(&page, OverlayPageId::ATLAS, &self.device, &limits)?;
        let view = self
            .render_device
            .upload_cached_overlay_page(None, &page, true);
        let replaced = if underlay {
            self.state
                .underlay
                .as_mut()
                .expect("validated underlay")
                .replace_glyph_atlas(view, bytes)
        } else {
            self.state
                .paint
                .as_mut()
                .expect("validated overlay")
                .replace_glyph_atlas(view, bytes)
        };
        self.resident_bytes = self
            .resident_bytes
            .saturating_sub(replaced)
            .saturating_add(bytes);
        self.previous = None;
        Ok(())
    }

    /// Sparsely populate static overlay page slot `index` on demand, reusing `RenderDevice`'s
    /// immutable overlay cache before invoking `make_page`. Returns `cache_hit`.
    pub fn set_overlay_page_cached_lazy<'a>(
        &mut self,
        index: usize,
        key: Option<ResidencyKey>,
        meta: Option<crate::TexturePageMeta>,
        make_page: impl FnOnce() -> Page<'a>,
    ) -> Result<bool, Error> {
        if self.state.paint.is_none() {
            return Err(Error::Invalid("no overlay"));
        }
        if let (Some(k), Some(m)) = (key, meta)
            && let Some((view, bytes)) = self
                .render_device
                .cached_overlay_texture(k, m.format, m.size, m.layers, m.mips)
        {
            if bytes > self.spare_bytes() {
                return Err(Error::Limit("GPU payload"));
            }
            let sheet = crate::overlay::Sheet {
                scale: std::array::from_fn(|i| m.display[i] as f32 / m.size[i] as f32),
                layers: m.layers,
            };
            let paint = self.state.paint.as_mut().expect("validated overlay");
            let prev = paint.set_page_at(index, sheet, bytes, view.clone());
            if let Some(underlay) = &mut self.state.underlay {
                let _ = underlay.set_page_at(index, sheet, 0, view);
            }
            self.resident_bytes = self
                .resident_bytes
                .saturating_sub(prev)
                .saturating_add(bytes);
            return Ok(true);
        }
        let page = make_page();
        let limits = Limits::portable();
        texture::validate_overlay_page(
            &page,
            OverlayPageId::new(index as u32),
            &self.device,
            &limits,
        )?;
        let bytes = page.data.len() as u64;
        if bytes > self.spare_bytes() {
            return Err(Error::Limit("GPU payload"));
        }
        let view = self
            .render_device
            .upload_cached_overlay_page(key, &page, false);
        let sheet = crate::overlay::Sheet {
            scale: std::array::from_fn(|i| page.display[i] as f32 / page.size[i] as f32),
            layers: page.layers,
        };
        let paint = self.state.paint.as_mut().expect("validated overlay");
        let prev = paint.set_page_at(index, sheet, bytes, view.clone());
        if let Some(underlay) = &mut self.state.underlay {
            let _ = underlay.set_page_at(index, sheet, 0, view);
        }
        self.resident_bytes = self
            .resident_bytes
            .saturating_sub(prev)
            .saturating_add(bytes);
        Ok(false)
    }

    /// Populate static overlay slot `index` with the shared 1×1 transparent placeholder without
    /// charging extra GPU budget.
    pub fn set_overlay_page_placeholder_at(&mut self, index: usize) -> Result<(), Error> {
        let dummy = [0u8; 4];
        let page = Page {
            size: [1, 1],
            display: [1, 1],
            layers: 1,
            mips: 1,
            format: crate::PageFormat::Rgba8UnormSrgb,
            data: &dummy,
        };
        let key = Some(ResidencyKey::from_bytes(b"render.overlay.placeholder"));
        let view = self
            .render_device
            .upload_cached_overlay_page(key, &page, false);
        let sheet = crate::overlay::Sheet {
            scale: [1.0, 1.0],
            layers: 1,
        };
        let paint = self
            .state
            .paint
            .as_mut()
            .ok_or(Error::Invalid("no overlay"))?;
        let prev = paint.set_page_at(index, sheet, 0, view.clone());
        if let Some(underlay) = &mut self.state.underlay {
            let _ = underlay.set_page_at(index, sheet, 0, view);
        }
        self.resident_bytes = self.resident_bytes.saturating_sub(prev);
        Ok(())
    }

    /// Publish a UI-only cut without collecting borrowed deltas. Mixed
    /// scene batches can instead extend their inputs with `cut.changes()`.
    pub fn apply_ui(
        &mut self,
        epoch: Epoch,
        sequence: u64,
        cut: &crate::panorama::Publication,
    ) -> Result<(), Error> {
        self.state.apply(
            &self.queue,
            epoch,
            sequence,
            cut.changes(),
            self.overlay_budget(),
        )
    }

    pub fn apply(&mut self, batch: Batch<'_>) -> Result<(), Error> {
        self.state.apply(
            &self.queue,
            batch.epoch,
            batch.sequence,
            batch.changes.iter().copied(),
            self.overlay_budget(),
        )?;
        if self
            .animation
            .as_ref()
            .is_some_and(|a| a.retires(batch.changes))
        {
            self.clear_animation();
        }
        Ok(())
    }

    /// Move the face of a live instance until the next call for it. See [`FaceOffset`].
    pub fn set_face(&mut self, id: InstanceId, face: &[FaceOffset]) -> Result<(), Error> {
        self.state.set_face(id, face)
    }

    /// Recreate only viewport-dependent `ViewState` render targets and bind groups while
    /// preserving `RenderDevice`, `Resident`, animations, particles, and the retained overlay.
    pub fn resize(&mut self, size: [u32; 2]) -> Result<(), Error> {
        if size == self.config.size {
            return Ok(());
        }
        let limits = Limits::portable();
        if !texture::dimensions(size, &limits) {
            return Err(Error::Invalid("target, shadow or fog size"));
        }
        let has_water = self.resident.water.is_some();
        let old_bytes = viewport_bytes(self.config.size, has_water);
        let new_bytes = viewport_bytes(size, has_water);
        let next_resident = self.resident_bytes - old_bytes + new_bytes;
        if next_resident > self.config.max_bytes {
            return Err(Error::Limit("GPU payload"));
        }
        self.config.size = size;
        self.resident_bytes = next_resident;
        self.view_state.resize(
            &self.device,
            &self.buffers.frame,
            &self.buffers.reflect_frame,
            &self.state.fog,
            self.config,
            has_water,
        );
        if has_water {
            self.surface.rebind_targets(
                &self.device,
                &self.state.fog,
                &self.view_state.cloud_texture,
                &self.view_state.targets,
            );
        }
        self.previous = None;
        Ok(())
    }

    #[must_use]
    pub fn size(&self) -> [u32; 2] {
        self.config.size
    }

    #[must_use]
    pub fn particle_pipeline_compiles(&self) -> u64 {
        self.render_device.particle_pipeline_compiles()
    }

    #[must_use]
    pub fn pipeline_compiles(&self) -> u64 {
        self.render_device.pipeline_compiles()
    }

    #[must_use]
    pub fn world_page_count(&self) -> usize {
        self.resident.page_views.len()
    }

    #[must_use]
    pub fn overlay_page_count(&self) -> usize {
        self.state.paint.as_ref().map_or(0, Paint::page_count)
    }

    #[must_use]
    pub fn resident_bytes(&self) -> u64 {
        self.resident_bytes
    }

    #[must_use]
    pub fn max_bytes(&self) -> u64 {
        self.config.max_bytes
    }

    /// Remaining resident GPU byte headroom under `config.max_bytes`.
    #[must_use]
    pub fn resident_remaining_bytes(&self) -> u64 {
        self.config.max_bytes.saturating_sub(self.resident_bytes)
    }

    /// Count of particle passes (live spells or offscreen HUD panels) gracefully skipped because
    /// growing their GPU buffers would exceed `config.max_bytes`.
    #[must_use]
    pub fn particle_budget_drops(&self) -> u64 {
        self.particle_budget_drops
    }

    /// Currently allocated bytes in the renderer's live/copied particle draw buffers.
    #[must_use]
    pub fn particle_draw_bytes(&self) -> u64 {
        self.particles.as_ref().map_or(0, |p| p.bytes)
    }

    /// Actual geometry vertex bytes currently uploaded across all `<= 64 MiB` vertex arenas.
    #[must_use]
    pub fn vertex_used_bytes(&self) -> u64 {
        self.resident.vertex_used_bytes()
    }

    /// Actual geometry index bytes currently uploaded across all `<= 64 MiB` index arenas.
    #[must_use]
    pub fn index_used_bytes(&self) -> u64 {
        self.resident.index_used_bytes()
    }

    /// Dedicated main-world vertex bytes (excluding actors and offscreen menu scene worlds).
    #[must_use]
    pub fn world_vertex_used_bytes(&self) -> u64 {
        self.resident.main_world_vertex_used_bytes()
    }

    /// Dedicated main-world index bytes (excluding actors and offscreen menu scene worlds).
    #[must_use]
    pub fn world_index_used_bytes(&self) -> u64 {
        self.resident.main_world_index_used_bytes()
    }

    /// High-water GPU instance slot count currently allocated in `Resident`.
    #[must_use]
    pub fn slot_count(&self) -> u32 {
        self.resident.slot_count()
    }

    /// GPU instance slots owned by append-only skinned actor pools.
    #[must_use]
    pub fn actor_slot_count(&self) -> u32 {
        self.resident.actor_slot_count()
    }

    /// Vertex bytes owned by append-only skinned actor meshes.
    #[must_use]
    pub fn skinned_vertex_used_bytes(&self) -> u64 {
        self.resident.skinned_vertex_used_bytes()
    }

    /// Remaining GPU payload headroom for additional vertex/geometry chunks.
    #[must_use]
    pub fn vertex_remaining_bytes(&self) -> u64 {
        self.config.max_bytes.saturating_sub(self.resident_bytes)
    }

    #[cfg(feature = "snapshot")]
    #[must_use]
    pub fn instance_slot(&self, id: crate::InstanceId) -> Option<u32> {
        self.state.instance_slot(id)
    }

    /// How many sets of pages the particles of its panels hold on to.
    #[cfg(feature = "snapshot")]
    #[must_use]
    pub fn sheets_held_by_panels(&self) -> usize {
        self.offscreen.as_ref().map_or(0, Offscreen::held_sheets)
    }

    /// Charge external GPU particle evaluator buffer bytes against `config.max_bytes`.
    pub fn set_external_particle_bytes(&mut self, bytes: u64) -> Result<(), Error> {
        let base = self
            .resident_bytes
            .saturating_sub(self.external_particle_bytes);
        let next = base.saturating_add(bytes);
        if next > self.config.max_bytes {
            return Err(Error::Limit("GPU particle storage"));
        }
        self.external_particle_bytes = bytes;
        self.resident_bytes = next;
        Ok(())
    }

    /// Largest single GPU buffer allocated by this `Renderer` (strictly `<= 64 MiB` per chunk).
    #[must_use]
    pub fn max_buffer_bytes(&self) -> u64 {
        self.resident
            .max_geometry_buffer_bytes()
            .max(self.max_storage_binding_bytes())
    }

    /// Largest single GPU storage-buffer binding allocated by this `Renderer` across world,
    /// animation, culling, particles, offscreen pools, and overlay buffers (WebGPU 128 MiB limit).
    #[must_use]
    pub fn max_storage_binding_bytes(&self) -> u64 {
        let cull_buckets = match self.visibility {
            Visibility::Indirect { .. } => {
                (self.resident.buckets.len().max(1) * size_of::<GpuBucket>()) as u64
            }
            Visibility::Direct { .. } => 0,
        };
        [
            self.buffers.slots.size(),
            self.buffers.bones.size(),
            self.buffers.visible.size(),
            self.buffers.draws.size(),
            self.resident.materials.buffer.size(),
            cull_buckets,
            self.particles
                .as_ref()
                .map_or(0, crate::particles::Particles::max_storage_binding_bytes),
            self.animation
                .as_ref()
                .map_or(0, crate::animation::Animation::max_storage_binding_bytes),
            self.offscreen
                .as_ref()
                .map_or(0, Offscreen::max_storage_binding_bytes),
            self.state
                .underlay
                .as_ref()
                .map_or(0, Paint::max_storage_binding_bytes),
            self.state
                .paint
                .as_ref()
                .map_or(0, Paint::max_storage_binding_bytes),
        ]
        .into_iter()
        .max()
        .unwrap_or(0)
    }

    #[must_use]
    pub fn timestamps_available(&self) -> bool {
        self.timer.is_some()
    }

    /// Poll the device from the host on native platforms. No waiting or
    /// timestamps are required to draw, including when a timing was lost.
    pub fn take_timing(&mut self) -> Option<Timing> {
        self.timer.as_mut()?.take()
    }

    /// Encode all passes and submit once. Skip this call entirely while idle.
    pub fn draw(&mut self, view: View, output: &TextureView) -> Result<FrameStats, Error> {
        self.draw_at(view, crate::GameTime::from_micros(0), output)
    }

    /// Use the game stamp from the same cut as the view. No frame delta.
    pub fn draw_at(
        &mut self,
        view: View,
        time: crate::GameTime,
        output: &TextureView,
    ) -> Result<FrameStats, Error> {
        self.render(view, time, output, None)
    }

    /// Draw the current particle evaluator output on its own render queue.
    /// Invoke immediately after dispatch, supplying only admitted renderer spans.
    pub fn draw_evaluated(
        &mut self,
        view: View,
        time: crate::GameTime,
        output: &TextureView,
        live: crate::particles::LiveParticles<'_>,
    ) -> Result<FrameStats, Error> {
        self.render(view, time, output, Some(live))
    }

    fn render(
        &mut self,
        view: View,
        time: crate::GameTime,
        output: &TextureView,
        live: Option<crate::particles::LiveParticles<'_>>,
    ) -> Result<FrameStats, Error> {
        let target = output.texture();
        let config_wgpu = texture::to_wgpu_format(self.config.format);
        if [target.width(), target.height()] != self.config.size
            || target.sample_count() != 1
            || target.format().remove_srgb_suffix() != config_wgpu.remove_srgb_suffix()
            || !target.usage().contains(Usage::RENDER_ATTACHMENT)
        {
            return Err(Error::Invalid("output attachment"));
        }
        let fow_clouds = self.view_state.has_fow_clouds
            && view.environment.is_none_or(|e| !e.suppress_fow_clouds);
        let mut frame = cull::view_uniform(view, self.config.size)?;
        frame.light[3] = f32::from(fow_clouds);
        frame.spec_sky[3] = f32::from(self.view_state.has_hf_flow);
        frame.counts[0] = self.point_lights.len().min(MAX_VISIBLE_POINT_LIGHTS) as u32;
        frame.sim_offset = [
            self.view_state.sim_offset[0],
            self.view_state.sim_offset[1],
            0.0,
            0.0,
        ];
        let time_secs = wrapped_time_secs(time);
        if self.resident.water.is_some()
            || self.resident.materials.scrolling
            || frame.height_fog_color[3] > 0.0
            || fow_clouds
            || frame.cloud_params[0] > 0.0
        {
            frame.time[0] = time_secs;
        }
        let mut encoder = self.device.create_command_encoder(&Default::default());
        if let Some(live) = live {
            match self.copy_live(live, &mut encoder) {
                Ok(()) => {}
                Err(Error::Limit(_)) => {
                    if let Some(old) = self.particles.take() {
                        self.resident_bytes = self.resident_bytes.saturating_sub(old.bytes);
                    }
                    self.particle_budget_drops = self.particle_budget_drops.saturating_add(1);
                }
                Err(err) => return Err(err),
            }
        } else if self.particles.as_ref().is_some_and(|p| p.live) {
            return Err(Error::Invalid("current particle spans required"));
        }
        let animated = if let Some(animation) = &mut self.animation {
            animation.sample(
                &self.queue,
                &mut encoder,
                time,
                self.timer.as_ref().map(|t| t.compute(0)),
            )?
        } else {
            false
        };
        self.frame = self
            .frame
            .checked_add(1)
            .ok_or(Error::Limit("frame number"))?;
        let changed = self.previous.as_ref() != Some(&frame);
        let recull = self.state.dirty || changed;
        let mut uploaded_bytes =
            self.state
                .flush(&self.queue, &self.buffers.slots, &self.buffers.bones);
        if self.point_lights_dirty {
            if !self.point_lights.is_empty() {
                let bytes = bytemuck::cast_slice(&self.point_lights);
                self.queue
                    .write_buffer(&self.buffers.point_lights, 0, bytes);
                uploaded_bytes += bytes.len() as u64;
            }
            self.point_lights_dirty = false;
        }
        let water_visible = self.resident.opaque_end < self.resident.transparent_start
            && cull::any_bucket_visible(
                &frame,
                &self.state.slots,
                &self.resident.buckets[self.resident.opaque_end..self.resident.transparent_start],
            );
        let refl_frame = if self.resident.water.is_some() {
            Some(cull::reflect_view_uniform(
                &frame,
                view,
                crate::pipeline::reflection_size(self.config.size),
            ))
        } else {
            None
        };
        if changed {
            self.queue
                .write_buffer(&self.buffers.frame, 0, bytemuck::bytes_of(&frame));
            uploaded_bytes += size_of::<GpuFrame>() as u64;
            if let Some(rf) = &refl_frame {
                self.queue
                    .write_buffer(&self.buffers.reflect_frame, 0, bytemuck::bytes_of(rf));
                uploaded_bytes += size_of::<GpuFrame>() as u64;
            }
            self.previous = Some(frame);
        }
        if animated {
            uploaded_bytes += 16;
        }
        let mut compute = false;
        let mut reflect_compute = false;
        if recull {
            self.reflect_culled = false;
        }
        let need_reflect_cull =
            water_visible && !self.reflect_culled && self.resident.opaque_end > 0;
        if (recull || need_reflect_cull) && !self.resident.buckets.is_empty() {
            match &mut self.visibility {
                Visibility::Direct {
                    main,
                    reflect,
                    reflect_draws,
                } => {
                    if recull {
                        cull::compact(
                            &frame,
                            &self.state.slots,
                            &self.resident.buckets,
                            &mut self.resident.draws,
                            main,
                        );
                        let bytes = bytemuck::cast_slice(main);
                        self.queue.write_buffer(&self.buffers.visible, 0, bytes);
                        uploaded_bytes += bytes.len() as u64;
                    }
                    if need_reflect_cull && let Some(rf) = &refl_frame {
                        let n = self.resident.opaque_end;
                        cull::compact(
                            rf,
                            &self.state.slots,
                            &self.resident.buckets[..n],
                            &mut reflect_draws[..n],
                            reflect,
                        );
                        let bytes = bytemuck::cast_slice(reflect);
                        self.queue
                            .write_buffer(&self.buffers.reflect_visible, 0, bytes);
                        uploaded_bytes += bytes.len() as u64;
                        self.reflect_culled = true;
                    }
                }
                Visibility::Indirect {
                    pipeline,
                    main,
                    reflect,
                } => {
                    if recull {
                        let buckets = &self.resident.buckets;
                        cull::mark_occupied(&frame, &self.state.slots, buckets, &mut self.occupied);
                        let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                            label: Some("visibility"),
                            timestamp_writes: self.timer.as_ref().map(|t| t.compute(1)),
                        });
                        pass.set_pipeline(pipeline);
                        pass.set_bind_group(0, &*main, &[]);
                        pass.dispatch_workgroups(self.resident.buckets.len() as u32, 1, 1);
                        compute = true;
                    }
                    if need_reflect_cull && let Some(rf) = &refl_frame {
                        let buckets = &self.resident.buckets[..self.resident.opaque_end];
                        let occupied = &mut self.reflect_occupied;
                        cull::mark_occupied(rf, &self.state.slots, buckets, occupied);
                        let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                            label: Some("reflection-visibility"),
                            timestamp_writes: None,
                        });
                        pass.set_pipeline(pipeline);
                        pass.set_bind_group(0, &*reflect, &[]);
                        pass.dispatch_workgroups(self.resident.opaque_end as u32, 1, 1);
                        reflect_compute = true;
                        self.reflect_culled = true;
                    }
                }
            }
        }
        let motion = self.particles.as_mut().is_some_and(|p| {
            let pipelines = self.render_device.particle_pipelines();
            p.dispatch(
                &pipelines,
                &self.queue,
                &mut encoder,
                changed,
                frame.fraction,
                self.timer.as_ref().map(|t| t.compute(2)),
            )
        });
        self.show_depth_to_particles();
        let shadows = self.geometry(&mut encoder, GeometryPass::Shadow, 0..self.resident.shadows);
        let mut main = self.geometry(
            &mut encoder,
            GeometryPass::Opaque,
            self.resident.shadows..self.resident.opaque_end,
        );
        if water_visible {
            for (source, destination) in [
                (
                    &self.view_state.targets.hdr,
                    &self.view_state.targets.background,
                ),
                (
                    &self.view_state.targets.depth,
                    &self.view_state.targets.floor,
                ),
            ] {
                encoder.copy_texture_to_texture(
                    source.texture().as_image_copy(),
                    destination.texture().as_image_copy(),
                    texture::extent(self.config.size, 1),
                );
            }
            main += self.reflection(&mut encoder);
            main += self.geometry(
                &mut encoder,
                GeometryPass::Water,
                self.resident.opaque_end..self.resident.transparent_start,
            );
        }
        let gauged = self.particles.as_ref().is_some_and(|particles| {
            particles.gauge(&self.render_device.particle_pipelines(), &mut encoder)
        });
        if !self.resident.buckets.is_empty() {
            if frame.ambient_unscaled[3] > 0.0 {
                main += self.bloom(&mut encoder);
            }
            main += self.atmosphere(&mut encoder);
        } else {
            encoder.copy_texture_to_texture(
                self.view_state.targets.hdr.texture().as_image_copy(),
                self.view_state.targets.hdr_atmo.texture().as_image_copy(),
                texture::extent(self.config.size, 1),
            );
        }
        if self.resident.transparent_start < self.resident.buckets.len() || self.particles.is_some()
        {
            let range = self.resident.transparent_start..self.resident.buckets.len();
            let particles = self.particles.as_ref();
            let bends = particles.and_then(|particles| particles.first_that_bends_the_view());
            if let Some(first) = bends {
                let behind = GeometryPass::Transparent(Layers::Before(first));
                main += self.geometry(&mut encoder, behind, range.clone());
                encoder.copy_texture_to_texture(
                    self.view_state.targets.hdr_atmo.texture().as_image_copy(),
                    self.view_state.targets.background.texture().as_image_copy(),
                    texture::extent(self.config.size, 1),
                );
                let rest = GeometryPass::Transparent(Layers::From(first));
                main += self.geometry(&mut encoder, rest, range);
            } else {
                let all = GeometryPass::Transparent(Layers::All);
                main += self.geometry(&mut encoder, all, range);
            }
        }
        let mut offscreen_draws = 0u32;
        let mut offscreen_dispatches = 0u32;
        if let Some(offscreen) = &mut self.offscreen {
            let offscreen_time_secs = time_secs;
            // Run 3D scene-panel & UI particle passes BEFORE per-panel blur so blurred
            // portrait layers (e.g. `.UnitSilenced #portraitHUD`, `.UnitDead #portraitHUDOverlay`)
            // sample the current frame's portrait deterministically.
            let panels = &self.offscreen_plan.scene_panels;
            let scenes = &self.offscreen_plan.particle_scenes;
            let has_effects = panels.iter().any(|panel| !panel.effect.draws.is_empty());
            let pipelines = (has_effects || !scenes.is_empty())
                .then(|| self.render_device.particle_pipelines());
            let mut room = self.config.max_bytes.saturating_sub(self.resident_bytes);
            let effects = |max_additional_bytes| {
                Some(offscreen::ParticleSceneContext {
                    device: &self.device,
                    queue: &self.queue,
                    pipelines: pipelines.as_ref()?,
                    fog_view: &self.render_device.unfogged_sight,
                    resident: &self.resident,
                    time_secs: offscreen_time_secs,
                    max_additional_bytes,
                })
            };
            let mut spent = Vec::with_capacity(2);
            if !panels.is_empty() {
                let ctx = offscreen::ScenePanelContext {
                    device: &self.device,
                    state: &self.state,
                    resident: &self.resident,
                    surface: &self.surface,
                    offscreen_lighting: &self.render_device.offscreen_lighting,
                    offscreen_terrain_lighting: &self.render_device.offscreen_terrain_lighting,
                    time_secs: offscreen_time_secs,
                    effects: effects(room),
                };
                let (draws, cost) = offscreen.execute_scene_panels(
                    &self.queue,
                    &mut encoder,
                    panels,
                    &self.offscreen_backgrounds,
                    &ctx,
                )?;
                room = room.saturating_sub(cost.added_bytes);
                spent.push((draws, cost));
            }
            if !scenes.is_empty()
                && let Some(ctx) = effects(room)
            {
                let batches = &self.offscreen_particles;
                spent.push(offscreen.execute_particle_scenes(
                    &mut encoder,
                    scenes,
                    batches,
                    &ctx,
                )?);
            }
            for (draws, cost) in spent {
                self.resident_bytes = self.resident_bytes.saturating_add(cost.added_bytes);
                self.particle_budget_drops =
                    self.particle_budget_drops.saturating_add(cost.dropped);
                offscreen_draws += draws;
                uploaded_bytes += cost.uploaded;
                offscreen_dispatches += cost.dispatches;
            }
            if let (Some(blur), Some(paint)) = (&self.offscreen_plan.blur, &mut self.state.paint) {
                let (d, b) =
                    offscreen.execute_blur(&self.device, &self.queue, &mut encoder, paint, blur);
                offscreen_draws += d;
                uploaded_bytes += b;
            }
        }
        if self.underlay_visible
            && let Some(underlay) = self.state.underlay.as_mut().filter(|p| p.len != 0)
        {
            underlay.prepare_draw_bind_groups(&self.device, &self.buffers.frame);
        }
        if let Some(paint) = self.state.paint.as_mut().filter(|p| p.len != 0) {
            paint.prepare_draw_bind_groups(&self.device, &self.buffers.frame);
        }
        let final_draws = self.composite(&mut encoder, output);
        let slot = self.timer.as_mut().and_then(|timer| {
            timer.resolve(
                &mut encoder,
                self.frame,
                [animated, compute, motion, water_visible],
            )
        });
        self.queue.submit([encoder.finish()]);
        if let (Some(timer), Some(index)) = (&self.timer, slot) {
            timer.submitted(index);
        }
        Ok(FrameStats {
            frame: self.frame,
            uploaded_bytes,
            draws: shadows + main + offscreen_draws + final_draws,
            compute_dispatches: u32::from(compute)
                + u32::from(reflect_compute)
                + u32::from(animated)
                + u32::from(motion)
                + u32::from(gauged)
                + offscreen_dispatches,
        })
    }

    fn geometry(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        stage: GeometryPass,
        range: std::ops::Range<usize>,
    ) -> u32 {
        let shadow = stage == GeometryPass::Shadow;
        let layers = match stage {
            GeometryPass::Transparent(layers) => Some(layers),
            _ => None,
        };
        let particles = self.particles.as_ref();
        let particles = particles
            .filter(|_| layers.is_some())
            .map(|particles| (particles, self.render_device.particle_pipelines()));
        let resume = stage == GeometryPass::Water || layers.is_some();
        let color_view = if layers.is_some() {
            &self.view_state.targets.hdr_atmo
        } else {
            &self.view_state.targets.hdr
        };
        let mut bloom_att = color_attachment(&self.view_state.targets.bloom_src);
        if layers.is_some() {
            bloom_att.ops.store = wgpu::StoreOp::Discard;
        }
        let mut targets = [
            Some(color_attachment(color_view)),
            Some(color_attachment(&self.view_state.targets.selection)),
            Some(bloom_att),
        ];
        if resume {
            for target in targets.iter_mut().flatten() {
                target.ops.load = wgpu::LoadOp::Load;
            }
        }
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some(match stage {
                GeometryPass::Shadow => "shadow",
                GeometryPass::Opaque => "world",
                GeometryPass::Water => "water",
                GeometryPass::Transparent(Layers::Before(_)) => "transparent-behind",
                GeometryPass::Transparent(_) => "transparent",
            }),
            color_attachments: if shadow { &[] } else { &targets },
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: if shadow {
                    &self.view_state.targets.shadow
                } else {
                    &self.view_state.targets.depth
                },
                // Nothing transparent hides anything, and particles look for themselves in the
                // depth they are drawn against.
                depth_ops: layers.is_none().then_some(wgpu::Operations {
                    load: if resume {
                        wgpu::LoadOp::Load
                    } else {
                        wgpu::LoadOp::Clear(1.)
                    },
                    store: wgpu::StoreOp::Store,
                }),
                stencil_ops: None,
            }),
            timestamp_writes: self.timer.as_ref().map(|t| {
                t.render(if shadow {
                    3
                } else if resume {
                    5
                } else {
                    4
                })
            }),
            ..Default::default()
        });
        pipeline::mark_units(&mut pass, pipeline::UNIT_ALPHA);
        if stage == GeometryPass::Water {
            pass.set_bind_group(0, &self.surface.water_scene, &[]);
            pass.set_bind_group(2, &self.surface.water_lighting, &[]);
        }
        let bindings = if stage == GeometryPass::Water {
            None
        } else {
            Some(BucketGroups {
                scene: &self.surface.scene,
                lighting: (!shadow).then_some(&self.surface.lighting),
                terrain_scene: &self.surface.terrain_scene,
                terrain_lighting: (!shadow).then_some(&self.surface.terrain_lighting),
            })
        };
        let draw_buckets = |pass: &mut wgpu::RenderPass<'_>, range: std::ops::Range<usize>| {
            draw_bucket_list(
                pass,
                &self.resident,
                &self.surface.variants,
                bindings,
                &self.buffers.visible,
                range.filter_map(|i| {
                    Some(BucketCall {
                        bucket_idx: i,
                        variant: self.surface.per_draw[i],
                        visible_offset: self.resident.buckets[i].output,
                        mode: match &self.visibility {
                            Visibility::Indirect { .. } => self.occupied[i]
                                .then_some(BucketDrawMode::Indirect(&self.buffers.draws))?,
                            Visibility::Direct { .. } => {
                                BucketDrawMode::Direct(self.resident.draws[i].instance_count)
                            }
                        },
                    })
                }),
            )
        };
        let over_decals = self.resident.over_decals.clamp(range.start, range.end);
        let mut calls = 0;
        if !matches!(layers, Some(Layers::From(_))) {
            calls += draw_buckets(&mut pass, range.start..over_decals);
            if let Some((particles, pipelines)) = &particles {
                calls += particles.draw_on_ground(pipelines, &mut pass);
            }
            calls += draw_buckets(&mut pass, over_decals..range.end);
        }
        if let Some((particles, pipelines)) = &particles {
            let places = layers.map_or(0..0, Layers::places_in_air);
            calls += particles.draw_in_air(pipelines, &mut pass, places);
        }
        calls
    }

    fn reflection(&self, encoder: &mut wgpu::CommandEncoder) -> u32 {
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("reflection"),
            color_attachments: &[Some(color_attachment(&self.view_state.targets.reflection))],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: &self.view_state.targets.reflection_depth,
                depth_ops: Some(wgpu::Operations {
                    load: wgpu::LoadOp::Clear(1.0),
                    store: wgpu::StoreOp::Discard,
                }),
                stencil_ops: None,
            }),
            ..Default::default()
        });
        let sky_pipeline = self.render_device.sky_pipeline();
        pass.set_pipeline(&sky_pipeline);
        pass.set_bind_group(0, &self.view_state.sky.bind, &[]);
        pass.draw(0..3, 0..1);
        let calls = draw_bucket_list(
            &mut pass,
            &self.resident,
            &self.surface.reflect_variants,
            Some(BucketGroups {
                scene: &self.surface.scene_reflect,
                lighting: Some(&self.surface.lighting),
                terrain_scene: &self.surface.terrain_scene_reflect,
                terrain_lighting: Some(&self.surface.terrain_lighting),
            }),
            &self.buffers.reflect_visible,
            (self.resident.shadows..self.resident.opaque_end).filter_map(|i| {
                let variant = self.surface.reflect_per_draw[i]?;
                Some(BucketCall {
                    bucket_idx: i,
                    variant,
                    visible_offset: self.resident.buckets[i].output,
                    mode: match &self.visibility {
                        Visibility::Indirect { .. } => self.reflect_occupied[i]
                            .then_some(BucketDrawMode::Indirect(&self.buffers.reflect_draws))?,
                        Visibility::Direct { reflect_draws, .. } => {
                            BucketDrawMode::Direct(reflect_draws[i].instance_count)
                        }
                    },
                })
            }),
        );
        1 + calls
    }

    fn atmosphere(&self, encoder: &mut wgpu::CommandEncoder) -> u32 {
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("atmosphere"),
            color_attachments: &[Some(color_attachment(&self.view_state.targets.hdr_atmo))],
            ..Default::default()
        });
        let atmosphere_pipeline = self.render_device.atmosphere_pipeline();
        pass.set_pipeline(&atmosphere_pipeline);
        pass.set_bind_group(0, &self.view_state.atmosphere.bind, &[]);
        pass.draw(0..3, 0..1);
        1
    }

    fn bloom(&self, encoder: &mut wgpu::CommandEncoder) -> u32 {
        let run = |encoder: &mut wgpu::CommandEncoder,
                   label: &'static str,
                   target: &TextureView,
                   pipeline: &wgpu::RenderPipeline,
                   bind: &wgpu::BindGroup| {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some(label),
                color_attachments: &[Some(color_attachment(target))],
                ..Default::default()
            });
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, bind, &[]);
            pass.draw(0..3, 0..1);
        };
        let effects = self.bloom_effects(encoder);
        let b = &self.view_state.bloom;
        let (extract, blur_h, blur_v) = self.render_device.bloom_pipelines();
        run(
            encoder,
            "bloom-extract",
            &self.view_state.targets.bloom_a,
            &extract,
            &b.bind_extract,
        );
        run(
            encoder,
            "bloom-blur-h",
            &self.view_state.targets.bloom_b,
            &blur_h,
            &b.bind_blur_h,
        );
        run(
            encoder,
            "bloom-blur-v",
            &self.view_state.targets.bloom_a,
            &blur_v,
            &b.bind_blur_v,
        );
        3 + effects
    }

    /// Gathers the particles that only feed the bloom in the half of its pair that the blur
    /// leaves idle until later.
    fn bloom_effects(&self, encoder: &mut wgpu::CommandEncoder) -> u32 {
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("bloom-effects"),
            color_attachments: &[Some(color_attachment(&self.view_state.targets.bloom_b))],
            ..Default::default()
        });
        match &self.particles {
            Some(particles) if particles.feeds_bloom() => {
                particles.feed_bloom(&self.render_device.bloom_effects_pipeline(), &mut pass)
            }
            _ => 0,
        }
    }

    fn composite(&self, encoder: &mut wgpu::CommandEncoder, output: &TextureView) -> u32 {
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("composite"),
            color_attachments: &[Some(color_attachment(output))],
            timestamp_writes: self.timer.as_ref().map(|t| t.render(6)),
            ..Default::default()
        });
        pass.set_pipeline(&self.view_state.composite.pipeline);
        pass.set_bind_group(0, &self.view_state.composite.bind, &[]);
        pass.draw(0..3, 0..1);
        let mut calls = 1;
        if self.underlay_visible
            && let Some(underlay) = self.state.underlay.as_ref().filter(|p| p.len != 0)
        {
            calls += underlay.draw(&mut pass);
        }
        if let Some(paint) = self.state.paint.as_ref().filter(|p| p.len != 0) {
            calls += paint.draw(&mut pass);
        }
        calls
    }
}

#[derive(Clone, Copy)]
pub(crate) struct BucketGroups<'a> {
    pub scene: &'a wgpu::BindGroup,
    pub lighting: Option<&'a wgpu::BindGroup>,
    pub terrain_scene: &'a wgpu::BindGroup,
    pub terrain_lighting: Option<&'a wgpu::BindGroup>,
}

#[derive(Clone, Copy)]
pub(crate) enum BucketDrawMode<'a> {
    Indirect(&'a Buffer),
    Direct(u32),
}

#[derive(Clone, Copy)]
pub(crate) struct BucketCall<'a> {
    pub bucket_idx: usize,
    pub variant: usize,
    pub visible_offset: u32,
    pub mode: BucketDrawMode<'a>,
}

/// Shared state-tracked bucket draw loop across main, shadow, reflection, and offscreen passes.
pub(crate) fn draw_bucket_list<'a>(
    pass: &mut wgpu::RenderPass<'_>,
    resident: &Resident,
    variants: &[wgpu::RenderPipeline],
    groups: Option<BucketGroups<'_>>,
    visible_buffer: &Buffer,
    calls_iter: impl IntoIterator<Item = BucketCall<'a>>,
) -> u32 {
    let mut calls = 0u32;
    let mut bound_terrain: Option<bool> = None;
    let mut bound_chunk: Option<(VertexFamily, bool, u16)> = None;
    let mut pipeline = None;
    let mut material = None;
    for call in calls_iter {
        if let BucketDrawMode::Direct(0) = call.mode {
            continue;
        }
        let i = call.bucket_idx;
        let entry = resident.entries[i];
        let bucket = resident.buckets[i];
        let draw = resident.draws[i];
        if let Some(g) = groups {
            let is_terrain = resident.materials.materials[bucket.material as usize].surface
                == Surface::MultiBlend;
            if bound_terrain != Some(is_terrain) {
                if is_terrain {
                    pass.set_bind_group(0, g.terrain_scene, &[]);
                    if let Some(light) = g.terrain_lighting {
                        pass.set_bind_group(2, light, &[]);
                    }
                } else {
                    pass.set_bind_group(0, g.scene, &[]);
                    if let Some(light) = g.lighting {
                        pass.set_bind_group(2, light, &[]);
                    }
                }
                bound_terrain = Some(is_terrain);
            }
        }
        let chunk_key = (entry.vertex_family, entry.main_world, entry.chunk_index);
        if bound_chunk != Some(chunk_key) {
            let (vb, ib) =
                resident.buffers_for(entry.vertex_family, entry.main_world, entry.chunk_index);
            pass.set_vertex_buffer(0, vb.slice(..));
            pass.set_index_buffer(ib.slice(..), wgpu::IndexFormat::Uint32);
            bound_chunk = Some(chunk_key);
        }
        if pipeline != Some(call.variant) {
            pass.set_pipeline(&variants[call.variant]);
            pipeline = Some(call.variant);
        }
        if material != Some(bucket.material) {
            let pages = resident.materials.bind_groups[bucket.material as usize].as_ref();
            pass.set_bind_group(1, pages, &[]);
            material = Some(bucket.material);
        }
        // Portable bucket base. A nonzero first_instance requires an optional WebGPU feature.
        pass.set_vertex_buffer(
            1,
            visible_buffer.slice(u64::from(call.visible_offset) * 8..),
        );
        match call.mode {
            BucketDrawMode::Indirect(draws_buf) => {
                pass.draw_indexed_indirect(draws_buf, (i * size_of::<GpuDraw>()) as u64);
            }
            BucketDrawMode::Direct(count) => {
                pass.draw_indexed(
                    draw.first_index..draw.first_index + draw.index_count,
                    0,
                    0..count,
                );
            }
        }
        calls += 1;
    }
    calls
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum GeometryPass {
    Shadow,
    Opaque,
    Water,
    Transparent(Layers),
}

/// What of the transparent pass is drawn at once. Particles in the air come last, and are told by
/// their place among the draws.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Layers {
    All,
    /// All that is behind this one.
    Before(usize),
    /// This one and what is in front of it.
    From(usize),
}

impl Layers {
    const fn places_in_air(self) -> std::ops::Range<usize> {
        match self {
            Self::All => 0..usize::MAX,
            Self::Before(first) => 0..first,
            Self::From(first) => first..usize::MAX,
        }
    }
}

fn wrapped_time_secs(time: crate::GameTime) -> f32 {
    const PERIOD_MICROS: i64 = 4 * 3_600_000_000;
    (time.micros() % PERIOD_MICROS) as f32 / 1_000_000.0
}

fn color_attachment(view: &TextureView) -> wgpu::RenderPassColorAttachment<'_> {
    wgpu::RenderPassColorAttachment {
        view,
        depth_slice: None,
        resolve_target: None,
        ops: wgpu::Operations {
            load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
            store: wgpu::StoreOp::Store,
        },
    }
}

fn viewport_bytes(size: [u32; 2], water: bool) -> u64 {
    let area = u64::from(size[0]) * u64::from(size[1]);
    let b = crate::pipeline::bloom_size(size);
    let bloom_area = u64::from(b[0]) * u64::from(b[1]);
    let r = crate::pipeline::reflection_size(size);
    let refl_area = u64::from(r[0]) * u64::from(r[1]);
    area * 32
        + bloom_area * 16
        + if water {
            area * 12 + refl_area * 12
        } else {
            24
        }
}

/// What poses may take before anything else has the room: more than those of ten heroes with all
/// their creeps, summons and buildings.
const POSE_BYTES: u64 = 64 << 20;

/// What a renderer takes whatever it draws.
fn payload_fixed(config: Config, scene: &Scene<'_>, has_water: bool) -> u64 {
    let area = |[w, h]: [u32; 2]| u64::from(w) * u64::from(h);
    viewport_bytes(config.size, has_water)
        + area([config.shadow_size; 2]) * 4
        + area(scene.fog_size)
        + size_of::<GpuFrame>() as u64
        + status::LOOK_BYTES
        + scene
            .overlay
            .map_or(0, |o| overlay::overlay_bytes(&o) + offscreen::total_bytes())
}

fn payload_base(config: Config, scene: &Scene<'_>) -> u64 {
    let fixed = payload_fixed(config, scene, false);
    scene.pages.iter().fold(fixed, |bytes, page| {
        bytes.saturating_add(page.data.len() as u64)
    })
}

fn payload_resident(config: Config, scene: &Scene<'_>, r: &Resident) -> u64 {
    let table = |n: u32, stride: usize| u64::from(n.max(1)) * stride as u64;
    payload_fixed(config, scene, r.water.is_some())
        + table(r.slot_count(), size_of::<GpuSlot>())
        + table(r.bone_count(), size_of::<GpuBone>())
        + r.vertex_used_bytes()
        + r.index_used_bytes()
        + table(r.materials.len() as u32, size_of::<GpuMaterial>())
        + table(r.visible_count, 8)
        + table(r.draws.len() as u32, size_of::<GpuDraw>())
        + if config.batching == Batching::Direct {
            0
        } else {
            table(r.buckets.len() as u32, size_of::<GpuBucket>())
        }
        + r.page_bytes()
}

#[cfg(test)]
mod tests {
    use super::wrapped_time_secs;
    use crate::GameTime;

    #[test]
    fn wrapped_time_secs_preserves_short_times_and_wraps_long_uptimes() {
        assert_eq!(wrapped_time_secs(GameTime::from_micros(0)), 0.0);
        assert_eq!(wrapped_time_secs(GameTime::from_micros(12_500_000)), 12.5);
        // 100 hours + 42.125 seconds wraps cleanly modulo 4 hours without f32 mantissa degradation.
        let long_us = 100 * 3_600_000_000 + 42_125_000;
        let wrapped = wrapped_time_secs(GameTime::from_micros(long_us));
        assert!((-14_400.0..14_400.0).contains(&wrapped));
        assert!((wrapped - 42.125).abs() < 1e-4, "got {wrapped}");
        // Negative pre-horn timestamps preserve sign and stay continuous across 0:00.
        assert_eq!(wrapped_time_secs(GameTime::from_micros(-500_000)), -0.5);
        let pre_horn = wrapped_time_secs(GameTime::from_micros(-29_033_333));
        assert!((pre_horn - (-29.033_333)).abs() < 1e-4, "got {pre_horn}");
        let just_before = wrapped_time_secs(GameTime::from_micros(-1_000));
        let just_after = wrapped_time_secs(GameTime::from_micros(1_000));
        assert!(just_before < 0.0 && just_after > 0.0);
        assert!((just_after - just_before - 0.002).abs() < 1e-6);
    }
}
