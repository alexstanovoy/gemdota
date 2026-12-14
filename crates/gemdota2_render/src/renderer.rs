use crate::{
    Batch, Batching, Config, Error, FrameStats, OverlayPageId, ResidencyKey, Scene, Timing, View,
    cull,
    device::{DeviceShared, Limits, RenderDevice},
    geometry::Geometry,
    gpu::*,
    offscreen::{self, Offscreen, OffscreenPlan},
    overlay::{self, Paint},
    pipeline::{Bindings, Composite, SurfacePass, Targets},
    state::State,
    texture,
    timer::Timer,
};
use wgpu::{
    Buffer, BufferUsages as U, Device, Queue, TextureUsages as Usage, TextureView, util::DeviceExt,
};

/// One device, pack and authorized viewer epoch. Recreate from a complete
/// scene on an epoch change. The host owns surface acquisition and present.
pub struct Renderer {
    render_device: RenderDevice,
    pub(crate) device: Device,
    pub(crate) queue: Queue,
    pub(crate) config: Config,
    pub(crate) state: State,
    pub(crate) buffers: Buffers,
    pub(crate) targets: Targets,
    pub(crate) particle_pipelines: DeviceShared<crate::particles::ParticlePipelines>,
    pub(crate) particles: Option<crate::particles::Particles>,
    pub(crate) pages: Vec<TextureView>,
    surface: SurfacePass,
    composite: Composite,
    offscreen: Option<Offscreen>,
    offscreen_plan: OffscreenPlan,
    visibility: Visibility,
    pub(crate) buckets: Vec<GpuBucket>,
    pub(crate) draws: Vec<GpuDraw>,
    shadows: usize,
    water: Option<usize>,
    scrolling: bool,
    pub(crate) previous: Option<GpuFrame>,
    frame: u64,
    pub(crate) resident: u64,
    pub(crate) animation: Option<crate::animation::Animation>,
    timer: Option<Timer>,
}

pub(crate) struct Buffers {
    pub frame: Buffer,
    pub slots: Buffer,
    pub bones: Buffer,
    pub parameters: Buffer,
    pub vertices: Buffer,
    indices: Buffer,
    pub visible: Buffer,
    pub draws: Buffer,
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

pub(crate) fn readback() -> U {
    if cfg!(feature = "snapshot") {
        U::COPY_SRC
    } else {
        U::empty()
    }
}

impl Buffers {
    fn new(device: &Device, g: &Geometry) -> Self {
        let table = |name, count: u32, stride| {
            storage(
                device,
                name,
                u64::from(count.max(1)) * stride,
                U::STORAGE | U::COPY_DST | readback(),
            )
        };
        let vertex = if cfg!(feature = "snapshot") {
            U::VERTEX | U::STORAGE
        } else {
            U::VERTEX
        };
        Self {
            frame: storage(
                device,
                "view",
                size_of::<GpuFrame>() as u64,
                U::UNIFORM | U::COPY_DST,
            ),
            slots: table("instances", g.slots, size_of::<GpuSlot>() as u64),
            bones: table("palettes", g.bones, size_of::<GpuBone>() as u64),
            parameters: upload(device, "parameters", &g.materials, U::STORAGE),
            vertices: upload(device, "geometry", &g.vertices, vertex),
            indices: upload(device, "triangles", &g.indices, U::INDEX),
            visible: storage(
                device,
                "visible",
                u64::from(g.visible.max(1)) * 8,
                U::STORAGE | U::VERTEX | U::COPY_DST | readback(),
            ),
            draws: upload(
                device,
                "indirect",
                &g.draws,
                U::STORAGE | U::INDIRECT | readback(),
            ),
        }
    }
}

enum Visibility {
    Direct(Vec<[u32; 2]>),
    Indirect(wgpu::ComputePipeline, wgpu::BindGroup),
}

impl Visibility {
    fn new(rd: &RenderDevice, mode: Batching, buffers: &Buffers, g: &Geometry) -> Self {
        if mode == Batching::Direct {
            return Self::Direct(vec![[0; 2]; g.visible as usize]);
        }
        let device = rd.device();
        let bind = Cull0 {
            frame: &buffers.frame,
            slots: &buffers.slots,
            buckets: &upload(device, "buckets", &g.buckets, U::STORAGE),
            draws: &buffers.draws,
            visible: &buffers.visible,
        }
        .bind(device, &rd.cull_layout);
        let pipeline = rd.cull_pipeline();
        Self::Indirect(pipeline, bind)
    }
}

fn validate_config(config: Config, device: &Device, scene: &Scene<'_>) -> Result<Limits, Error> {
    let limits = Limits::portable();
    if !texture::dimensions(config.size, &limits)
        || !texture::dimensions([config.shadow_size; 2], &limits)
        || !texture::dimensions(scene.fog_size, &limits)
    {
        return Err(Error::Invalid("target, shadow or fog size"));
    }
    if !config.format.is_output_format() {
        return Err(Error::Invalid("output format"));
    }
    for (i, page) in scene.pages.iter().enumerate() {
        texture::validate_page(page, crate::PageId::new(i as u32), device, &limits)?;
    }
    if let Some(overlay) = scene.overlay {
        overlay::validate_overlay(&overlay, device, &limits)?;
    }
    limits.validate_pipelines(config.batching)?;
    if payload(config, scene, &Geometry::default()) > config.max_bytes {
        return Err(Error::Limit("GPU payload"));
    }
    // Bound the host staging buffers before assembling shared input slices.
    Ok(limits.with_max_bytes(config.max_bytes))
}

impl Renderer {
    pub fn new(
        device: &Device,
        queue: &Queue,
        config: Config,
        scene: &Scene<'_>,
    ) -> Result<Self, Error> {
        let rd = RenderDevice::new(device.clone(), queue.clone());
        Self::create_with_device(
            &rd,
            config,
            scene,
            &[],
            &[],
            cfg!(feature = "deterministic-render"),
        )
    }

    /// Construct a `Renderer` reusing compiled shaders, layouts, samplers, and pipelines
    /// owned by `render_device`.
    pub fn with_device(
        render_device: &RenderDevice,
        config: Config,
        scene: &Scene<'_>,
    ) -> Result<Self, Error> {
        Self::create_with_device(
            render_device,
            config,
            scene,
            &[],
            &[],
            cfg!(feature = "deterministic-render"),
        )
    }

    /// Construct a `Renderer` reusing `render_device` pipelines plus content-addressed
    /// immutable GPU texture views keyed by `page_keys` and `overlay_keys`.
    pub fn with_device_cached(
        render_device: &RenderDevice,
        config: Config,
        scene: &Scene<'_>,
        page_keys: &[Option<ResidencyKey>],
        overlay_keys: &[Option<ResidencyKey>],
    ) -> Result<Self, Error> {
        Self::create_with_device(
            render_device,
            config,
            scene,
            page_keys,
            overlay_keys,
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
        let rd = RenderDevice::new(device.clone(), queue.clone());
        Self::create_with_device(&rd, config, scene, &[], &[], fixed)
    }

    pub(crate) fn create_with_device(
        rd: &RenderDevice,
        config: Config,
        scene: &Scene<'_>,
        page_keys: &[Option<ResidencyKey>],
        overlay_keys: &[Option<ResidencyKey>],
        fixed: bool,
    ) -> Result<Self, Error> {
        let device = rd.device();
        let queue = rd.queue();
        let limits = validate_config(config, device, scene)?;
        let mut g = Geometry::new(scene, &limits)?;
        if config.batching == Batching::Indirect
            && (g.buckets.len() > limits.max_workgroups_per_dim() as usize
                || size_of_val(g.buckets.as_slice()) as u64 > limits.max_storage_binding())
        {
            return Err(Error::Limit("indirect bucket table"));
        }
        let resident = payload(config, scene, &g);
        if resident > config.max_bytes {
            return Err(Error::Limit("GPU payload"));
        }
        let pages: Vec<_> = scene
            .pages
            .iter()
            .enumerate()
            .map(|(i, p)| {
                let key = page_keys.get(i).copied().flatten();
                rd.upload_cached_world_page(key, p)
            })
            .collect();
        let fog = texture::texture(
            device,
            "projected sight",
            scene.fog_size,
            wgpu::TextureFormat::R8Unorm,
            Usage::TEXTURE_BINDING | Usage::COPY_DST,
        );
        let buffers = Buffers::new(device, &g);
        let targets = Targets::new(device, config, g.water.is_some());
        let inputs = Bindings {
            frame: &buffers.frame,
            slots: &buffers.slots,
            bones: &buffers.bones,
            parameters: &buffers.parameters,
            pages: &pages,
            fog: &fog,
            targets: &targets,
        };
        let surface = SurfacePass::new(rd, inputs, scene.materials, &g.buckets, fixed);
        let composite = Composite::new(rd, &buffers.frame, &targets, config);
        let visibility = Visibility::new(rd, config.batching, &buffers, &g);
        let particle_pipelines = DeviceShared::clone(&rd.particle_pipelines);
        let mut paint = scene
            .overlay
            .map(|overlay| Paint::new(rd, config, &buffers.frame, overlay, overlay_keys));
        let offscreen = if let Some(paint) = &mut paint {
            let (offscreen, views) = Offscreen::new(
                rd,
                &buffers.slots,
                &buffers.bones,
                &buffers.parameters,
                &surface,
            );
            paint.set_dynamic_page(device, &buffers.frame, OverlayPageId::BLUR, views.blur);
            paint.set_dynamic_page(
                device,
                &buffers.frame,
                OverlayPageId::SCENE_PORTRAIT,
                views.portrait,
            );
            paint.set_dynamic_page(
                device,
                &buffers.frame,
                OverlayPageId::SCENE_PARTICLE,
                views.particle,
            );
            Some(offscreen)
        } else {
            None
        };
        let state = State::new(scene.epoch, scene.first_sequence, &mut g, fog, paint);
        Ok(Self {
            render_device: rd.clone(),
            device: device.clone(),
            queue: queue.clone(),
            config,
            state,
            buffers,
            targets,
            particle_pipelines,
            particles: None,
            pages,
            surface,
            composite,
            offscreen,
            offscreen_plan: OffscreenPlan::default(),
            visibility,
            buckets: g.buckets,
            draws: g.draws,
            shadows: g.shadows,
            water: g.water,
            scrolling: scene
                .materials
                .iter()
                .filter_map(|m| m.terrain)
                .flatten()
                .any(|l| l.scroll != [0.; 2]),
            previous: None,
            frame: 0,
            resident,
            animation: None,
            timer: if config.timestamps {
                Timer::new(device, queue)
            } else {
                None
            },
        })
    }

    fn overlay_budget(&self) -> usize {
        crate::overlay::MAX_OVERLAY_DRAWS
    }

    /// Set the bounded offscreen Panorama pre-pass plan for subsequent `draw`/`draw_at` calls.
    pub fn set_offscreen(&mut self, plan: OffscreenPlan) {
        self.offscreen_plan = plan;
    }

    /// Re-anchor epoch/sequence and clear instances, particles, animations, and fog in place
    /// without recompiling pipelines or rebuilding geometry, world textures, or overlay pages.
    pub fn rebase(&mut self, epoch: crate::Epoch, first_sequence: u64) {
        self.state.rebase(epoch, first_sequence, &self.queue);
        if let Some(particles) = self.particles.take() {
            self.resident = self.resident.saturating_sub(particles.bytes);
        }
        self.clear_animation();
        self.offscreen_plan = OffscreenPlan::default();
        self.previous = None;
    }

    /// Cold-equivalent in-place reset for deterministic capture scene reuse: restores
    /// frame counters, dynamic buffers, fog, glyph atlas, offscreen targets, and appended
    /// overlay pages so the next capture produces bit-exact output and `FrameStats` identical
    /// to a freshly constructed `Renderer`.
    #[cfg(feature = "snapshot")]
    pub fn reset_for_capture(
        &mut self,
        epoch: crate::Epoch,
        first_sequence: u64,
        size: [u32; 2],
        base_overlay_pages: usize,
    ) -> Result<(), Error> {
        if size != self.config.size {
            self.resize(size)?;
        }
        if let Some(particles) = self.particles.take() {
            self.resident = self.resident.saturating_sub(particles.bytes);
        }
        if let Some(animation) = self.animation.take() {
            self.resident = self.resident.saturating_sub(animation.bytes);
        }
        self.offscreen_plan = OffscreenPlan::default();
        self.previous = None;
        self.frame = 0;
        for draw in &mut self.draws {
            draw.instance_count = 0;
        }
        if let Visibility::Direct(indices) = &mut self.visibility {
            indices.fill([0; 2]);
        }
        let mut encoder = self.device.create_command_encoder(&Default::default());
        encoder.clear_buffer(&self.buffers.slots, 0, None);
        encoder.clear_buffer(&self.buffers.bones, 0, None);
        encoder.clear_buffer(&self.buffers.visible, 0, None);
        let removed_overlay_bytes = self.state.reset_for_capture(
            epoch,
            first_sequence,
            &self.render_device,
            &mut encoder,
            &self.buffers.frame,
            base_overlay_pages,
        );
        self.resident = self.resident.saturating_sub(removed_overlay_bytes);
        if let Some(offscreen) = &mut self.offscreen {
            offscreen.clear_for_capture(&mut encoder);
        }
        self.queue.submit([encoder.finish()]);
        Ok(())
    }

    /// Incrementally append one overlay texture page without rebuilding the GPU scene.
    pub fn add_overlay_page(
        &mut self,
        page: &crate::Page<'_>,
    ) -> Result<crate::OverlayPageId, Error> {
        self.add_overlay_page_cached(None, page)
    }

    /// Incrementally append one overlay texture page, sharing immutable GPU texture
    /// residency through `RenderDevice` when `key` is provided.
    pub fn add_overlay_page_cached(
        &mut self,
        key: Option<ResidencyKey>,
        page: &crate::Page<'_>,
    ) -> Result<crate::OverlayPageId, Error> {
        let next_id = {
            let paint = self
                .state
                .paint
                .as_ref()
                .ok_or(Error::Invalid("no overlay"))?;
            crate::OverlayPageId::new(paint.page_count() as u32)
        };
        let limits = Limits::portable();
        texture::validate_overlay_page(page, next_id, &self.device, &limits)?;
        let bytes = page.data.len() as u64;
        if self.resident.saturating_add(bytes) > self.config.max_bytes {
            return Err(Error::Limit("GPU payload"));
        }
        let paint = self
            .state
            .paint
            .as_mut()
            .expect("validated overlay present");
        let id = paint.add_page(&self.render_device, &self.buffers.frame, key, page);
        self.resident = self.resident.saturating_add(bytes);
        Ok(id)
    }

    /// Publish a UI-only cut without collecting borrowed deltas. Mixed
    /// scene batches can instead extend their inputs with `cut.changes()`.
    pub fn apply_ui(
        &mut self,
        epoch: crate::Epoch,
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

    /// Recreate only viewport-dependent render targets and bind groups while
    /// preserving all geometry, pages, pipelines, animations, particles, and the
    /// retained overlay / mutable glyph atlas.
    pub fn resize(&mut self, size: [u32; 2]) -> Result<(), Error> {
        if size == self.config.size {
            return Ok(());
        }
        let limits = Limits::portable();
        if !texture::dimensions(size, &limits) {
            return Err(Error::Invalid("target, shadow or fog size"));
        }
        let has_water = self.water.is_some();
        let old_bytes = viewport_bytes(self.config.size, has_water);
        let new_bytes = viewport_bytes(size, has_water);
        let next_resident = self.resident - old_bytes + new_bytes;
        if next_resident > self.config.max_bytes {
            return Err(Error::Limit("GPU payload"));
        }
        self.config.size = size;
        self.resident = next_resident;
        self.targets.resize(&self.device, self.config, has_water);
        if has_water {
            self.surface
                .rebind_targets(&self.device, &self.state.fog, &self.targets);
        }
        self.composite
            .rebind_targets(&self.device, &self.buffers.frame, &self.targets);
        self.previous = None;
        Ok(())
    }

    #[must_use]
    pub fn size(&self) -> [u32; 2] {
        self.config.size
    }

    #[must_use]
    pub fn particle_pipeline_compiles(&self) -> u64 {
        self.particle_pipelines.compiles()
    }

    #[must_use]
    pub fn world_page_count(&self) -> usize {
        self.pages.len()
    }

    #[must_use]
    pub fn overlay_page_count(&self) -> usize {
        self.state.paint.as_ref().map_or(0, Paint::page_count)
    }

    #[must_use]
    pub fn resident_bytes(&self) -> u64 {
        self.resident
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
        self.draw_at(view, crate::GameMicros::new(0), output)
    }

    /// Use the game stamp from the same cut as the view. No frame delta.
    pub fn draw_at(
        &mut self,
        view: View,
        time: crate::GameMicros,
        output: &TextureView,
    ) -> Result<FrameStats, Error> {
        self.render(view, time, output, None)
    }

    /// Draw the current particle evaluator output on its own render queue.
    /// Invoke immediately after dispatch, supplying only admitted renderer spans.
    pub fn draw_evaluated(
        &mut self,
        view: View,
        time: crate::GameMicros,
        output: &TextureView,
        live: crate::particles::LiveParticles<'_>,
    ) -> Result<FrameStats, Error> {
        self.render(view, time, output, Some(live))
    }

    fn render(
        &mut self,
        view: View,
        time: crate::GameMicros,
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
        let encode = !self.config.format.is_srgb() && config_wgpu != texture::HDR;
        let mut frame = cull::view_uniform(view, self.config.size, encode)?;
        if self.water.is_some() || self.scrolling {
            frame.time[0] = time.get() as f32 / 1_000_000.;
        }
        let mut encoder = self.device.create_command_encoder(&Default::default());
        if let Some(live) = live {
            self.copy_live(live, &mut encoder)?;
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
        if changed {
            self.queue
                .write_buffer(&self.buffers.frame, 0, bytemuck::bytes_of(&frame));
            uploaded_bytes += size_of::<GpuFrame>() as u64;
            self.previous = Some(frame);
        }
        if animated {
            uploaded_bytes += 16;
        }
        let mut compute = false;
        if recull && !self.buckets.is_empty() {
            match &mut self.visibility {
                Visibility::Direct(indices) => {
                    cull::compact(
                        &frame,
                        &self.state.slots,
                        &self.buckets,
                        &mut self.draws,
                        indices,
                    );
                    let bytes = bytemuck::cast_slice(indices);
                    self.queue.write_buffer(&self.buffers.visible, 0, bytes);
                    uploaded_bytes += bytes.len() as u64;
                }
                Visibility::Indirect(pipeline, group) => {
                    let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                        label: Some("visibility"),
                        timestamp_writes: self.timer.as_ref().map(|t| t.compute(1)),
                    });
                    pass.set_pipeline(pipeline);
                    pass.set_bind_group(0, &*group, &[]);
                    pass.dispatch_workgroups(self.buckets.len() as u32, 1, 1);
                    compute = true;
                }
            }
        }
        let motion = self.particles.as_mut().is_some_and(|p| {
            p.dispatch(
                &self.particle_pipelines,
                &mut encoder,
                changed,
                self.timer.as_ref().map(|t| t.compute(2)),
            )
        });
        let shadows = self.geometry(&mut encoder, true, false, 0..self.shadows);
        let split = self.water.unwrap_or(self.buckets.len());
        let mut main = self.geometry(&mut encoder, false, false, self.shadows..split);
        if let Some(water) = self.water {
            for (source, destination) in [
                (&self.targets.hdr, &self.targets.background),
                (&self.targets.depth, &self.targets.floor),
            ] {
                encoder.copy_texture_to_texture(
                    source.texture().as_image_copy(),
                    destination.texture().as_image_copy(),
                    texture::extent(self.config.size, 1),
                );
            }
            main += self.geometry(&mut encoder, false, true, water..self.buckets.len());
        }
        let mut offscreen_draws = 0u32;
        if let Some(offscreen) = &mut self.offscreen {
            // Run 3D scene-panel & UI particle passes BEFORE per-panel blur so blurred
            // portrait layers (e.g. `.UnitSilenced #portraitHUD`, `.UnitDead #portraitHUDOverlay`)
            // sample the current frame's portrait deterministically.
            if !self.offscreen_plan.scene_panels.is_empty() {
                let ctx = offscreen::ScenePanelContext {
                    state: &self.state,
                    vertices: &self.buffers.vertices,
                    indices: &self.buffers.indices,
                    surface: &self.surface,
                    buckets: &self.buckets,
                    draws_table: &self.draws,
                    shadows: self.shadows,
                    water: self.water,
                };
                let (d, b) = offscreen.execute_scene_panels(
                    &self.queue,
                    &mut encoder,
                    &self.offscreen_plan.scene_panels,
                    &ctx,
                )?;
                offscreen_draws += d;
                uploaded_bytes += b;
            }
            if !self.offscreen_plan.particle_scenes.is_empty() {
                let (d, b) = offscreen.execute_particle_scenes(
                    &self.queue,
                    &mut encoder,
                    &self.offscreen_plan.particle_scenes,
                )?;
                offscreen_draws += d;
                uploaded_bytes += b;
            }
            if let (Some(blur), Some(paint)) = (&self.offscreen_plan.blur, &mut self.state.paint) {
                let (d, b) = offscreen.execute_blur(&self.queue, &mut encoder, paint, blur);
                offscreen_draws += d;
                uploaded_bytes += b;
            }
        }
        let final_draws = self.composite(&mut encoder, output);
        let slot = self.timer.as_mut().and_then(|timer| {
            timer.resolve(
                &mut encoder,
                self.frame,
                [animated, compute, motion, self.water.is_some()],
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
            compute_dispatches: u32::from(compute) + u32::from(animated) + u32::from(motion),
        })
    }

    fn geometry(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        shadow: bool,
        resume: bool,
        range: std::ops::Range<usize>,
    ) -> u32 {
        let mut targets = [
            Some(color_attachment(&self.targets.hdr)),
            Some(color_attachment(&self.targets.selection)),
        ];
        if resume {
            for target in targets.iter_mut().flatten() {
                target.ops.load = wgpu::LoadOp::Load;
            }
        }
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some(if shadow { "shadow" } else { "world" }),
            color_attachments: if shadow { &[] } else { &targets },
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: if shadow {
                    &self.targets.shadow
                } else {
                    &self.targets.depth
                },
                depth_ops: Some(wgpu::Operations {
                    load: if resume {
                        wgpu::LoadOp::Load
                    } else {
                        wgpu::LoadOp::Clear(1.)
                    },
                    store: if shadow || self.water.is_some() || cfg!(feature = "snapshot") {
                        wgpu::StoreOp::Store
                    } else {
                        wgpu::StoreOp::Discard
                    },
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
        pass.set_vertex_buffer(0, self.buffers.vertices.slice(..));
        pass.set_index_buffer(self.buffers.indices.slice(..), wgpu::IndexFormat::Uint32);
        pass.set_bind_group(0, &self.surface.scene, &[]);
        if !shadow {
            pass.set_bind_group(2, &self.surface.lighting, &[]);
        }
        let mut calls = 0;
        let mut pipeline = None;
        let mut material = None;
        for i in range {
            let bucket = self.buckets[i];
            let draw = self.draws[i];
            if self.config.batching == Batching::Direct && draw.instance_count == 0 {
                continue;
            }
            let variant = self.surface.per_draw[i];
            if pipeline != Some(variant) {
                pass.set_pipeline(&self.surface.variants[variant]);
                pipeline = Some(variant);
            }
            if material != Some(bucket.material) {
                pass.set_bind_group(1, &self.surface.pages[bucket.material as usize], &[]);
                material = Some(bucket.material);
            }
            // Portable bucket base. A nonzero first_instance requires an
            // optional WebGPU feature even for a single indirect draw.
            pass.set_vertex_buffer(
                1,
                self.buffers.visible.slice(u64::from(bucket.output) * 8..),
            );
            match self.config.batching {
                Batching::Indirect => pass
                    .draw_indexed_indirect(&self.buffers.draws, (i * size_of::<GpuDraw>()) as u64),
                Batching::Direct => pass.draw_indexed(
                    draw.first_index..draw.first_index + draw.index_count,
                    0,
                    0..draw.instance_count,
                ),
            }
            calls += 1;
        }
        if !shadow
            && (resume || self.water.is_none())
            && let Some(particles) = &self.particles
        {
            calls += particles.draw(&self.particle_pipelines, &mut pass);
        }
        calls
    }

    fn composite(&self, encoder: &mut wgpu::CommandEncoder, output: &TextureView) -> u32 {
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("composite"),
            color_attachments: &[Some(color_attachment(output))],
            timestamp_writes: self.timer.as_ref().map(|t| t.render(6)),
            ..Default::default()
        });
        pass.set_pipeline(&self.composite.pipeline);
        pass.set_bind_group(0, &self.composite.bind, &[]);
        pass.draw(0..3, 0..1);
        let Some(paint) = self.state.paint.as_ref().filter(|p| p.len != 0) else {
            return 1;
        };
        1 + paint.draw(&mut pass)
    }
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
    area * 16 + if water { area * 12 } else { 12 }
}

fn payload(config: Config, scene: &Scene<'_>, g: &Geometry) -> u64 {
    let area = |[w, h]: [u32; 2]| u64::from(w) * u64::from(h);
    let table = |n: u32, stride: usize| u64::from(n.max(1)) * stride as u64;
    let fixed = viewport_bytes(config.size, g.water.is_some())
        + area([config.shadow_size; 2]) * 4
        + area(scene.fog_size)
        + size_of::<GpuFrame>() as u64
        + scene
            .overlay
            .map_or(0, |o| overlay::overlay_bytes(&o) + offscreen::total_bytes())
        + table(g.slots, size_of::<GpuSlot>())
        + table(g.bones, size_of::<GpuBone>())
        + table(g.vertices.len() as u32, size_of::<GpuVertex>())
        + table(g.indices.len() as u32, 4)
        + table(g.materials.len() as u32, size_of::<GpuMaterial>())
        + table(g.visible, 8)
        + table(g.draws.len() as u32, size_of::<GpuDraw>())
        + if config.batching == Batching::Direct {
            0
        } else {
            table(g.buckets.len() as u32, size_of::<GpuBucket>())
        };
    scene.pages.iter().fold(fixed, |bytes, page| {
        bytes.saturating_add(page.data.len() as u64)
    })
}
