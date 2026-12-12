//! GPU rendering of birth-ordered particle-lane records. The caller owns
//! emission, authored forces and CP history. Only approved rows reach the GPU.
use crate::{Blend, Epoch, Error, PageId, Renderer, gpu::*, pipeline, texture};
pub use gemdota2_particles::gpu::Particle;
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

/// A contiguous span in renderer declaration order. UVs are physical page
/// coordinates for the selected sheet frame. Spans must cover the input once.
#[cfg_attr(feature = "fixture", derive(serde::Serialize, serde::Deserialize))]
#[derive(Clone, Copy, Debug)]
pub struct SpriteDraw {
    pub page: PageId,
    pub count: u32,
    pub blend: Blend,
    pub uv: [f32; 4],
}

pub(crate) struct Particles {
    motion: wgpu::ComputePipeline,
    motion_bind: wgpu::BindGroup,
    alpha: wgpu::RenderPipeline,
    additive: wgpu::RenderPipeline,
    draw_bind: wgpu::BindGroup,
    groups: Vec<(SpriteDraw, wgpu::BindGroup)>,
    input: wgpu::Buffer,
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
        let old = self.particles.as_ref().map_or(0, |p| p.bytes);
        if rows.is_empty() && groups.is_empty() {
            self.particles = None;
            self.resident -= old;
            return Ok(());
        }
        if self.buckets.len() + groups.len() + 1 + usize::from(self.state.paint.is_some())
            > crate::geometry::MAX_DRAWS
        {
            return Err(Error::Limit("sprite draws"));
        }
        let count = groups.iter().try_fold(0_u32, |count, g| {
            if g.count == 0
                || g.blend == Blend::Opaque
                || g.page.get() as usize >= self.pages.len()
                || !g.uv.iter().all(|x| (0.0..=1.0).contains(x))
            {
                return Err(Error::Invalid("sprite group"));
            }
            count
                .checked_add(g.count)
                .ok_or(Error::Limit("sprite count"))
        })?;
        if count as usize != rows.len() || count == 0 {
            return Err(Error::Invalid("sprite ranges"));
        }
        let input_bytes = size_of_val(rows) as u64;
        let output_bytes = u64::from(count) * size_of::<GpuSprite>() as u64;
        let bytes = input_bytes + output_bytes + 16 * groups.len() as u64;
        let limits = self.device.limits();
        if count.div_ceil(64) > limits.max_compute_workgroups_per_dimension
            || input_bytes
                > limits
                    .max_storage_buffer_binding_size
                    .min(limits.max_buffer_size)
            || self.resident - old + bytes > self.config.max_bytes
        {
            return Err(Error::Limit("GPU particle storage"));
        }
        validate(rows)?;
        let device = &self.device;
        let input = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("particle lane rows"),
            contents: bytemuck::cast_slice(rows),
            usage: U::STORAGE | U::COPY_DST,
        });
        let sampled = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("interpolated particles"),
            size: output_bytes,
            mapped_at_creation: false,
            usage: U::STORAGE | super::renderer::readback(),
        });
        let compute = Motion0::layout(device);
        let motion_bind = Motion0 {
            frame: &self.buffers.frame,
            rows: &input,
            sampled: &sampled,
        }
        .bind(device, &compute);
        let motion = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("particle motion"),
            layout: Some(&pipeline::layout(device, &[Some(&compute)])),
            module: &pipeline::shader(
                device,
                "particle motion",
                include_str!(concat!(env!("OUT_DIR"), "/motion.wgsl")),
            ),
            entry_point: Some("motion"),
            compilation_options: Default::default(),
            cache: None,
        });
        let scene = Sprite0::layout(device);
        let sheet = Sprite1::layout(device);
        let draw_bind = Sprite0 {
            frame: &self.buffers.frame,
            rows: &input,
            sampled: &sampled,
            clamp_sampler: &pipeline::sampler(device, false, false),
            sight: &self.state.fog.create_view(&Default::default()),
        }
        .bind(device, &scene);
        let groups = groups
            .iter()
            .map(|&draw| {
                let bind = Sprite1 {
                    image: &self.pages[draw.page.get() as usize],
                    rect: &device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                        label: Some("sheet rect"),
                        contents: bytemuck::bytes_of(&draw.uv),
                        usage: U::UNIFORM,
                    }),
                }
                .bind(device, &sheet);
                (draw, bind)
            })
            .collect();
        let layout = pipeline::layout(device, &[Some(&scene), Some(&sheet)]);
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
        self.particles = Some(Particles {
            motion,
            motion_bind,
            draw_bind,
            groups,
            input,
            alpha: variant(Blend::Alpha),
            additive: variant(Blend::Additive),
            count,
            bytes,
            dirty: true,
            #[cfg(feature = "snapshot")]
            sampled,
        });
        self.resident = self.resident - old + bytes;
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
        self.state.queued_bytes += size_of_val(rows) as u64;
        Ok(())
    }
}

impl Particles {
    pub fn dispatch(
        &mut self,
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
        pass.set_pipeline(&self.motion);
        pass.set_bind_group(0, &self.motion_bind, &[]);
        pass.dispatch_workgroups(self.count.div_ceil(64), 1, 1);
        self.dirty = false;
        true
    }

    pub fn draw(&self, pass: &mut wgpu::RenderPass<'_>) -> u32 {
        pass.set_bind_group(0, &self.draw_bind, &[]);
        let mut first = 0;
        for (group, bind) in &self.groups {
            pass.set_pipeline(if group.blend == Blend::Alpha {
                &self.alpha
            } else {
                &self.additive
            });
            pass.set_bind_group(1, bind, &[]);
            pass.draw(0..6, first..first + group.count);
            first += group.count;
        }
        self.groups.len() as u32
    }
}
