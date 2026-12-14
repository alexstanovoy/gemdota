//! GPU rendering of birth-ordered particle-lane records. The caller owns
//! emission, authored forces and CP history. Only approved rows reach the GPU.
use crate::{
    Blend, Epoch, Error, ParticleRow, Renderer, device::Limits, gpu::*, pipeline, texture,
};
pub use gemdota2_draw::SpriteDraw;
pub use gemdota2_particles::gpu::Particle;
use gemdota2_particles::{EffectId, gpu::compute::Evaluator};
use wgpu::{BufferUsages as U, util::DeviceExt};

const _: () = {
    assert!(size_of::<GpuParticle>() == size_of::<Particle>());
    assert!(
        std::mem::offset_of!(Particle, position)
            == std::mem::offset_of!(GpuParticle, position_radius)
    );
    assert!(
        std::mem::offset_of!(Particle, previous)
            == std::mem::offset_of!(GpuParticle, previous_length)
    );
    assert!(
        std::mem::offset_of!(Particle, color) == std::mem::offset_of!(GpuParticle, color_alpha)
    );
    assert!(
        std::mem::offset_of!(Particle, alpha2)
            == std::mem::offset_of!(GpuParticle, normal_alpha2) + 12
    );
    assert!(std::mem::offset_of!(Particle, rotation) == std::mem::offset_of!(GpuParticle, angles));
};

/// One authorized and gated renderer run. The count must agree with
/// the evaluator's current occurrence and preorder system span.
#[derive(Clone, Copy, Debug)]
pub struct LiveSprite {
    pub effect: EffectId,
    pub system: u32,
    pub draw: SpriteDraw,
}

/// Borrowed through command submission, so dispatch cannot swap output
/// buffers between validating the spans and copying their data.
pub struct LiveParticles<'a> {
    pub epoch: Epoch,
    pub evaluator: &'a Evaluator,
    pub sprites: &'a [LiveSprite],
}

/// Particle compute & sprite render pipelines compiled ONCE at `Renderer` init.
pub(crate) struct ParticlePipelines {
    motion_layout: wgpu::BindGroupLayout,
    motion: wgpu::ComputePipeline,
    scene_layout: wgpu::BindGroupLayout,
    sheet_layout: wgpu::BindGroupLayout,
    clamp_sampler: wgpu::Sampler,
    alpha: wgpu::RenderPipeline,
    additive: wgpu::RenderPipeline,
    compiles: u64,
}

impl ParticlePipelines {
    pub(crate) fn new(device: &wgpu::Device) -> Self {
        let motion_layout = Motion0::layout(device);
        let motion = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("particle motion"),
            layout: Some(&pipeline::layout(device, &[Some(&motion_layout)])),
            module: &pipeline::shader(
                device,
                "particle motion",
                include_str!(concat!(env!("OUT_DIR"), "/motion.wgsl")),
            ),
            entry_point: Some("motion"),
            compilation_options: Default::default(),
            cache: None,
        });
        let scene_layout = Sprite0::layout(device);
        let sheet_layout = Sprite1::layout(device);
        let clamp_sampler = pipeline::sampler(device, false, false);
        let layout = pipeline::layout(device, &[Some(&scene_layout), Some(&sheet_layout)]);
        let module = pipeline::shader(
            device,
            "sprites",
            include_str!(concat!(env!("OUT_DIR"), "/sprite.wgsl")),
        );
        let variant = |blend| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("billboard"),
                layout: Some(&layout),
                vertex: wgpu::VertexState {
                    module: &module,
                    entry_point: Some("billboard"),
                    compilation_options: Default::default(),
                    buffers: &[],
                },
                fragment: Some(wgpu::FragmentState {
                    module: &module,
                    entry_point: Some("paint"),
                    compilation_options: Default::default(),
                    targets: &[
                        Some(pipeline::color(texture::HDR, blend)),
                        Some(pipeline::mask(false)),
                    ],
                }),
                primitive: Default::default(),
                depth_stencil: Some(wgpu::DepthStencilState {
                    format: texture::DEPTH,
                    depth_write_enabled: Some(false),
                    depth_compare: Some(wgpu::CompareFunction::LessEqual),
                    stencil: Default::default(),
                    bias: Default::default(),
                }),
                multisample: Default::default(),
                multiview_mask: None,
                cache: None,
            })
        };
        Self {
            motion_layout,
            motion,
            scene_layout,
            sheet_layout,
            clamp_sampler,
            alpha: variant(Blend::Alpha),
            additive: variant(Blend::Additive),
            compiles: 3,
        }
    }

    pub(crate) fn compiles(&self) -> u64 {
        self.compiles
    }

    /// Build a transient GPU particle batch bound to an offscreen `<DOTAParticleScenePanel>`
    /// uniform buffer, reusing the shared compiled compute & sprite pipelines (`compiles == 3`).
    pub(crate) fn prepare_offscreen(
        &self,
        device: &wgpu::Device,
        frame: &wgpu::Buffer,
        fog: &wgpu::TextureView,
        page_views: &[wgpu::TextureView],
        rows: &[ParticleRow],
        draws: &[SpriteDraw],
    ) -> Result<Option<(Particles, u64)>, Error> {
        if rows.is_empty() || draws.is_empty() {
            return Ok(None);
        }
        if draws.len() > gemdota2_draw::MAX_PARTICLE_DRAWS {
            return Err(Error::Limit("sprite draws"));
        }
        let count = draws.iter().try_fold(0_u32, |acc, g| {
            if g.count == 0
                || g.blend == Blend::Opaque
                || g.page.get() as usize >= page_views.len()
                || !g.uv.iter().all(|x| (0.0..=1.0).contains(x))
            {
                return Err(Error::Invalid("sprite group"));
            }
            acc.checked_add(g.count).ok_or(Error::Limit("sprite count"))
        })?;
        if count as usize != rows.len() {
            return Err(Error::Invalid("sprite ranges"));
        }
        let converted: Vec<Particle> = rows
            .iter()
            .map(|r| Particle {
                id: r.id,
                parent: r.parent,
                position: r.position,
                radius: r.radius,
                previous: r.previous,
                trail_length: r.trail_length,
                velocity: r.velocity,
                age: r.age,
                color: r.color,
                alpha: r.alpha,
                normal: r.normal,
                alpha2: r.alpha2,
                rotation: r.rotation,
                roll_speed: r.roll_speed,
                yaw: r.yaw,
                pitch: r.pitch,
                sequence: r.sequence,
                second_sequence: r.second_sequence,
                lifetime: r.lifetime,
                specular: r.specular,
            })
            .collect();
        validate(&converted)?;
        let input_bytes = u64::from(count) * size_of::<Particle>() as u64;
        let output_bytes = u64::from(count) * size_of::<GpuSprite>() as u64;
        let input = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("offscreen particle rows"),
            contents: bytemuck::cast_slice(&converted),
            usage: U::STORAGE | U::COPY_DST,
        });
        let sampled = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("offscreen particle sprites"),
            size: output_bytes,
            mapped_at_creation: false,
            usage: U::STORAGE,
        });
        let motion_bind = Motion0 {
            frame,
            rows: &input,
            sampled: &sampled,
        }
        .bind(device, &self.motion_layout);
        let draw_bind = Sprite0 {
            frame,
            rows: &input,
            sampled: &sampled,
            clamp_sampler: &self.clamp_sampler,
            sight: fog,
        }
        .bind(device, &self.scene_layout);
        let groups = draws
            .iter()
            .map(|&draw| {
                let bind = Sprite1 {
                    image: &page_views[draw.page.get() as usize],
                    rect: &device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                        label: Some("offscreen sheet rect"),
                        contents: bytemuck::bytes_of(&draw.uv),
                        usage: U::UNIFORM,
                    }),
                }
                .bind(device, &self.sheet_layout);
                (draw, bind)
            })
            .collect();
        let bytes = input_bytes + output_bytes + 16 * draws.len() as u64;
        Ok(Some((
            Particles {
                motion_bind,
                draw_bind,
                groups,
                input,
                count,
                bytes,
                live: false,
                dirty: true,
                #[cfg(feature = "snapshot")]
                sampled,
            },
            input_bytes + 16 * draws.len() as u64,
        )))
    }
}

pub(crate) struct Particles {
    motion_bind: wgpu::BindGroup,
    draw_bind: wgpu::BindGroup,
    groups: Vec<(SpriteDraw, wgpu::BindGroup)>,
    pub input: wgpu::Buffer,
    pub live: bool,
    #[cfg(feature = "snapshot")]
    pub sampled: wgpu::Buffer,
    pub bytes: u64,
    count: u32,
    pub dirty: bool,
}

fn validate(rows: &[Particle]) -> Result<(), Error> {
    let fits = |x: &f32| (-32768.0..32768.0).contains(x);
    for p in rows {
        if !p
            .position
            .iter()
            .chain(&p.previous)
            .chain([&p.radius])
            .all(fits)
            || p.radius < 0.
            || p.color
                .iter()
                .chain([&p.rotation, &p.alpha, &p.alpha2])
                .any(|x| !x.is_finite())
        {
            return Err(Error::Invalid("particle row"));
        }
    }
    Ok(())
}

impl Renderer {
    /// A replacement retires all prior rows. No particle is inferred from
    /// an unrelated system's lifetime, visibility or other game motion.
    pub fn set_particles(
        &mut self,
        epoch: Epoch,
        rows: &[Particle],
        groups: &[SpriteDraw],
    ) -> Result<(), Error> {
        self.state.check_epoch(epoch)?;
        self.install_particles(Some(rows), groups)
    }

    /// Upload pure `gemdota2_draw::ParticleRow`s without requiring callers to depend
    /// directly on `gemdota2_particles`.
    pub fn set_particle_rows(
        &mut self,
        epoch: Epoch,
        rows: &[ParticleRow],
        groups: &[SpriteDraw],
    ) -> Result<(), Error> {
        let converted: Vec<Particle> = rows
            .iter()
            .map(|r| Particle {
                id: r.id,
                parent: r.parent,
                position: r.position,
                radius: r.radius,
                previous: r.previous,
                trail_length: r.trail_length,
                velocity: r.velocity,
                age: r.age,
                color: r.color,
                alpha: r.alpha,
                normal: r.normal,
                alpha2: r.alpha2,
                rotation: r.rotation,
                roll_speed: r.roll_speed,
                yaw: r.yaw,
                pitch: r.pitch,
                sequence: r.sequence,
                second_sequence: r.second_sequence,
                lifetime: r.lifetime,
                specular: r.specular,
            })
            .collect();
        self.set_particles(epoch, &converted, groups)
    }

    fn install_particles(
        &mut self,
        rows: Option<&[Particle]>,
        groups: &[SpriteDraw],
    ) -> Result<(), Error> {
        let old = self.particles.as_ref().map_or(0, |p| p.bytes);
        if rows.is_none_or(<[Particle]>::is_empty) && groups.is_empty() {
            self.particles = None;
            self.resident_bytes -= old;
            return Ok(());
        }
        if groups.len() > gemdota2_draw::MAX_PARTICLE_DRAWS {
            return Err(Error::Limit("sprite draws"));
        }
        let count = groups.iter().try_fold(0_u32, |count, g| {
            if g.count == 0
                || g.blend == Blend::Opaque
                || g.page.get() as usize >= self.resident.page_views.len()
                || !g.uv.iter().all(|x| (0.0..=1.0).contains(x))
            {
                return Err(Error::Invalid("sprite group"));
            }
            count
                .checked_add(g.count)
                .ok_or(Error::Limit("sprite count"))
        })?;
        if rows.is_some_and(|r| count as usize != r.len()) || count == 0 {
            return Err(Error::Invalid("sprite ranges"));
        }
        let input_bytes = u64::from(count) * size_of::<Particle>() as u64;
        let output_bytes = u64::from(count) * size_of::<GpuSprite>() as u64;
        let bytes = input_bytes + output_bytes + 16 * groups.len() as u64;
        let limits = Limits::portable();
        if count.div_ceil(64) > limits.max_workgroups_per_dim()
            || input_bytes > limits.storage_cap()
            || self.resident_bytes - old + bytes > self.config.max_bytes
        {
            return Err(Error::Limit("GPU particle storage"));
        }
        if let Some(rows) = rows {
            validate(rows)?;
        }
        let device = &self.device;
        let pipelines = &self.particle_pipelines;
        let build_groups = |groups: &[SpriteDraw]| -> Vec<(SpriteDraw, wgpu::BindGroup)> {
            groups
                .iter()
                .map(|&draw| {
                    let bind = Sprite1 {
                        image: &self.resident.page_views[draw.page.get() as usize],
                        rect: &device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                            label: Some("sheet rect"),
                            contents: bytemuck::bytes_of(&draw.uv),
                            usage: U::UNIFORM,
                        }),
                    }
                    .bind(device, &pipelines.sheet_layout);
                    (draw, bind)
                })
                .collect()
        };
        if let Some(existing) = &mut self.particles
            && existing.count == count
        {
            if let Some(rows) = rows {
                self.queue
                    .write_buffer(&existing.input, 0, bytemuck::cast_slice(rows));
            }
            if !existing
                .groups
                .iter()
                .map(|g| g.0)
                .eq(groups.iter().copied())
            {
                existing.groups = build_groups(groups);
            }
            existing.bytes = bytes;
            existing.live = rows.is_none();
            existing.dirty = true;
            self.resident_bytes = self.resident_bytes - old + bytes;
            return Ok(());
        }
        let usage = U::STORAGE | U::COPY_DST | super::renderer::readback();
        let input = if let Some(rows) = rows {
            device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("particle lane rows"),
                contents: bytemuck::cast_slice(rows),
                usage,
            })
        } else {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("drawable particle spans"),
                size: input_bytes,
                usage,
                mapped_at_creation: false,
            })
        };
        let sampled = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("interpolated particles"),
            size: output_bytes,
            mapped_at_creation: false,
            usage: U::STORAGE | super::renderer::readback(),
        });
        let motion_bind = Motion0 {
            frame: &self.buffers.frame,
            rows: &input,
            sampled: &sampled,
        }
        .bind(device, &pipelines.motion_layout);
        let draw_bind = Sprite0 {
            frame: &self.buffers.frame,
            rows: &input,
            sampled: &sampled,
            clamp_sampler: &pipelines.clamp_sampler,
            sight: &self.state.fog.create_view(&Default::default()),
        }
        .bind(device, &pipelines.scene_layout);
        let groups = build_groups(groups);
        self.particles = Some(Particles {
            motion_bind,
            draw_bind,
            groups,
            input,
            count,
            bytes,
            live: rows.is_none(),
            dirty: true,
            #[cfg(feature = "snapshot")]
            sampled,
        });
        self.resident_bytes = self.resident_bytes - old + bytes;
        Ok(())
    }

    pub(crate) fn copy_live(
        &mut self,
        frame: LiveParticles<'_>,
        encoder: &mut wgpu::CommandEncoder,
    ) -> Result<(), Error> {
        self.state.check_epoch(frame.epoch)?;
        if frame.sprites.len() > gemdota2_draw::MAX_PARTICLE_DRAWS {
            return Err(Error::Limit("sprite draws"));
        }
        let mut offsets = [0u32; gemdota2_draw::MAX_PARTICLE_DRAWS];
        for (dst, sprite) in offsets.iter_mut().zip(frame.sprites) {
            let span = frame
                .evaluator
                .spans()
                .iter()
                .find(|span| span.effect == sprite.effect && span.system == sprite.system)
                .filter(|span| span.drawable && span.count == sprite.draw.count && span.count > 0)
                .ok_or(Error::Invalid("particle span unavailable or changed"))?;
            *dst = span.first;
        }
        let reusable = self.particles.as_ref().is_some_and(|p| {
            p.groups
                .iter()
                .map(|g| g.0)
                .eq(frame.sprites.iter().map(|s| s.draw))
        });
        if !reusable {
            let groups: Vec<_> = frame.sprites.iter().map(|s| s.draw).collect();
            self.install_particles(None, &groups)?;
        }
        let Some(p) = &mut self.particles else {
            return Ok(());
        };
        let stride = size_of::<Particle>() as u64;
        let mut destination = 0;
        for (first, sprite) in offsets.iter().zip(frame.sprites) {
            let bytes = u64::from(sprite.draw.count) * stride;
            encoder.copy_buffer_to_buffer(
                frame.evaluator.output(),
                u64::from(*first) * stride,
                &p.input,
                destination,
                bytes,
            );
            destination += bytes;
        }
        p.dirty = true;
        p.live = true;
        Ok(())
    }

    /// Replace just the attributes when the live counts and sheet runs agree.
    pub fn update_particles(&mut self, epoch: Epoch, rows: &[Particle]) -> Result<(), Error> {
        self.state.check_epoch(epoch)?;
        let particles = self
            .particles
            .as_mut()
            .ok_or(Error::Invalid("no particle program"))?;
        if rows.len() != particles.count as usize {
            return Err(Error::Invalid("particle count"));
        }
        validate(rows)?;
        self.queue
            .write_buffer(&particles.input, 0, bytemuck::cast_slice(rows));
        particles.dirty = true;
        particles.live = false;
        self.state.queued_bytes += size_of_val(rows) as u64;
        Ok(())
    }
}

impl Particles {
    pub fn dispatch(
        &mut self,
        pipelines: &ParticlePipelines,
        encoder: &mut wgpu::CommandEncoder,
        changed: bool,
        timestamp_writes: Option<wgpu::ComputePassTimestampWrites<'_>>,
    ) -> bool {
        if !self.dirty && !changed {
            return false;
        }
        let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("particle motion"),
            timestamp_writes,
        });
        pass.set_pipeline(&pipelines.motion);
        pass.set_bind_group(0, &self.motion_bind, &[]);
        pass.dispatch_workgroups(self.count.div_ceil(64), 1, 1);
        self.dirty = false;
        true
    }

    pub fn draw(&self, pipelines: &ParticlePipelines, pass: &mut wgpu::RenderPass<'_>) -> u32 {
        pass.set_bind_group(0, &self.draw_bind, &[]);
        let mut first = 0;
        for (group, bind) in &self.groups {
            pass.set_pipeline(if group.blend == Blend::Alpha {
                &pipelines.alpha
            } else {
                &pipelines.additive
            });
            pass.set_bind_group(1, bind, &[]);
            pass.draw(0..6, first..first + group.count);
            first += group.count;
        }
        self.groups.len() as u32
    }
}
