//! The animation lane owns the clip words, program and math. Its compute
//! destination is the very buffer read by the shadow and surface vertices.
use crate::{Delta, Epoch, Error, GameMicros, InstanceId, Renderer, gpu::GpuBone, pipeline};
use gemdota2_anim::{Animator, GameTime, gpu};
use wgpu::{BufferUsages as U, util::DeviceExt};

const _: () = assert!(size_of::<gpu::Bone>() == size_of::<GpuBone>());

pub(crate) struct Animation {
    pipeline: wgpu::ComputePipeline,
    bindings: wgpu::BindGroup,
    sample: wgpu::Buffer,
    template: [u32; 4],
    first: GameMicros,
    previous: Option<GameMicros>,
    owners: Vec<InstanceId>,
    pub bytes: u64,
}

impl Renderer {
    /// Replace the complete pose program at a segment boundary. Supplying an
    /// empty set restores CPU palettes. A revoke or explicit palette change
    /// also retires the affected program before it can write to reused slots.
    pub fn set_animation(
        &mut self,
        epoch: Epoch,
        first: GameMicros,
        actors: &[(InstanceId, &Animator<'_>)],
    ) -> Result<(), Error> {
        self.state.check_epoch(epoch)?;
        if actors.is_empty() {
            self.clear_animation();
            return Ok(());
        }
        let limits = self.device.limits();
        if actors.len() > limits.max_compute_workgroups_per_dimension as usize {
            return Err(Error::Limit("animation workgroups"));
        }
        let mut inputs = Vec::with_capacity(actors.len());
        for &(id, animator) in actors {
            let (base, count) = self.state.palette_range(id)?;
            if animator
                .state(GameTime(first.get()))
                .ok_or(Error::Time)?
                .graph()
                .bind_pose()
                .len()
                != count as usize
            {
                return Err(Error::Invalid("animator skeleton length"));
            }
            inputs.push(gpu::Instance {
                animator,
                palette: gpu::PaletteBase(base),
            });
        }
        let mut batch = gpu::Batch::default();
        batch.update(&inputs).map_err(Error::Animation)?;
        let template = batch
            .sample(GameTime(first.get()))
            .map_err(Error::Animation)?;
        let data = bytemuck::cast_slice(batch.assets());
        let state = bytemuck::cast_slice(batch.instances());
        let bytes = (data.len() + state.len() + 16) as u64;
        let old = self.animation.as_ref().map_or(0, |a| a.bytes);
        if data.len().max(state.len()) as u64
            > limits
                .max_storage_buffer_binding_size
                .min(limits.max_buffer_size)
            || self.resident - old + bytes > self.config.max_bytes
        {
            return Err(Error::Limit("animation pages"));
        }
        let pipeline = self
            .device
            .create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some("sample authored pose"),
                layout: None,
                module: &pipeline::shader(&self.device, "animation", gpu::SHADER),
                entry_point: Some("animate"),
                compilation_options: Default::default(),
                cache: None,
            });
        let sample = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("pose time"),
            size: 16,
            usage: U::UNIFORM | U::COPY_DST,
            mapped_at_creation: false,
        });
        let upload = |contents| {
            self.device
                .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some("animation words"),
                    contents,
                    usage: U::STORAGE,
                })
        };
        let data = upload(data);
        let state = upload(state);
        let bindings = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("pose"),
            layout: &pipeline.get_bind_group_layout(0),
            entries: &[&sample, &data, &state, &self.buffers.bones]
                .into_iter()
                .enumerate()
                .map(|(i, b)| wgpu::BindGroupEntry {
                    binding: i as u32,
                    resource: b.as_entire_binding(),
                })
                .collect::<Vec<_>>(),
        });
        self.clear_animation();
        self.resident += bytes;
        self.animation = Some(Animation {
            pipeline,
            bindings,
            sample,
            template,
            first,
            previous: None,
            bytes,
            owners: actors.iter().map(|a| a.0).collect(),
        });
        Ok(())
    }

    pub(crate) fn clear_animation(&mut self) {
        if let Some(previous) = self.animation.take() {
            self.resident -= previous.bytes;
            for id in previous.owners {
                self.state.restore_palette(id);
            }
        }
    }
}

impl Animation {
    pub fn retires(&self, changes: &[Delta<'_>]) -> bool {
        changes.iter().any(|d| match d {
            Delta::Despawn(id) | Delta::Palette(id, _) => self.owners.contains(id),
            _ => false,
        })
    }

    pub fn sample(
        &mut self,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        time: GameMicros,
        timestamp_writes: Option<wgpu::ComputePassTimestampWrites<'_>>,
    ) -> Result<bool, Error> {
        if time < self.first {
            return Err(Error::Time);
        }
        if self.previous == Some(time) {
            return Ok(false);
        }
        let mut stamp = self.template;
        stamp[0] = time.get() as u32;
        stamp[1] = (time.get() >> 32) as u32;
        queue.write_buffer(&self.sample, 0, bytemuck::bytes_of(&stamp));
        let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("animation"),
            timestamp_writes,
        });
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &self.bindings, &[]);
        pass.dispatch_workgroups(stamp[2], 1, 1);
        self.previous = Some(time);
        Ok(true)
    }
}
