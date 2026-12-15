//! The animation lane owns the clip words, program and math. Its compute
//! destination is the very buffer read by the shadow and surface vertices.
use crate::{
    Delta, Epoch, Error, GameMicros, InstanceId, Renderer, device::RenderDevice, gpu::GpuBone,
};
use gemdota2_anim::{Animator, GameTime, gpu};
use wgpu::{BufferUsages as U, util::DeviceExt};

const _: () = assert!(size_of::<gpu::Bone>() == size_of::<GpuBone>());

/// One bone-merged wearable link copied on the GPU directly after `animate`.
#[derive(Clone, Copy, Debug)]
pub struct WearableMerge<'a> {
    pub wearable: InstanceId,
    pub parent: InstanceId,
    pub bone_merge: &'a [Option<u16>],
}

pub(crate) struct Animation {
    pipeline: wgpu::ComputePipeline,
    bindings: wgpu::BindGroup,
    sample: wgpu::Buffer,
    data: wgpu::Buffer,
    state: wgpu::Buffer,
    wearable: Option<WearablePass>,
    template: [u32; 4],
    window: std::ops::RangeInclusive<GameMicros>,
    previous: Option<GameMicros>,
    owners: Vec<InstanceId>,
    pub bytes: u64,
}

struct WearablePass {
    pipeline: wgpu::ComputePipeline,
    bindings: wgpu::BindGroup,
    links: wgpu::Buffer,
    workgroups: u32,
}

impl Renderer {
    /// Whether a GPU animation program is currently installed on this renderer.
    #[must_use]
    pub fn has_animation(&self) -> bool {
        self.animation.is_some()
    }

    /// Whether the currently installed GPU animation program accepts `time`.
    #[must_use]
    pub fn animation_accepts(&self, time: GameMicros) -> bool {
        self.animation
            .as_ref()
            .is_some_and(|a| a.window.contains(&time))
    }

    /// Replace the complete pose program at a segment boundary. Supplying an
    /// empty set restores CPU palettes. A revoke or explicit palette change
    /// also retires the affected program before it can write to reused slots.
    pub fn set_animation(
        &mut self,
        epoch: Epoch,
        first: GameMicros,
        actors: &[(InstanceId, &Animator<'_>)],
    ) -> Result<(), Error> {
        self.set_animation_with_wearables(epoch, first, actors, &[])
    }

    /// Replace the complete GPU pose program together with GPU bone-merged wearable
    /// links copied immediately after `animate` in a separate compute pass.
    pub fn set_animation_with_wearables(
        &mut self,
        epoch: Epoch,
        first: GameMicros,
        actors: &[(InstanceId, &Animator<'_>)],
        wearables: &[WearableMerge<'_>],
    ) -> Result<(), Error> {
        self.state.check_epoch(epoch)?;
        if actors.is_empty() {
            self.clear_animation();
            return Ok(());
        }
        let limits = crate::device::Limits::portable();
        if actors.len() > limits.max_workgroups_per_dim() as usize {
            return Err(Error::Limit("animation workgroups"));
        }
        let mut inputs = Vec::with_capacity(actors.len());
        let mut owners = Vec::with_capacity(actors.len() + wearables.len());
        let mut parent_ranges = Vec::with_capacity(actors.len());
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
            owners.push(id);
            parent_ranges.push((id, base, count));
        }

        let mut merge_links: Vec<[u32; 2]> = Vec::new();
        for link in wearables {
            let Some(&(_, parent_base, parent_count)) =
                parent_ranges.iter().find(|&&(id, _, _)| id == link.parent)
            else {
                return Err(Error::Invalid("wearable parent not animated"));
            };
            if link.wearable == link.parent {
                return Err(Error::Invalid("wearable aliases parent"));
            }
            let (w_base, w_count) = self.state.palette_range(link.wearable)?;
            if w_count == 0 {
                continue;
            }
            if !owners.contains(&link.wearable) {
                owners.push(link.wearable);
            }
            for bone_idx in 0..w_count {
                let src = link
                    .bone_merge
                    .get(bone_idx as usize)
                    .copied()
                    .flatten()
                    .filter(|&src_idx| u32::from(src_idx) < parent_count)
                    .map_or(u32::MAX, |src_idx| parent_base + u32::from(src_idx));
                merge_links.push([w_base + bone_idx, src]);
            }
        }
        let wearable_workgroups = (merge_links.len() as u32).div_ceil(64);
        if wearable_workgroups > limits.max_workgroups_per_dim() {
            return Err(Error::Limit("wearable merge workgroups"));
        }

        let mut batch = gpu::Batch::default();
        batch.update(&inputs).map_err(Error::Animation)?;
        let template = batch
            .sample(GameTime(first.get()))
            .map_err(Error::Animation)?;
        // The batch borrows the animators, whereas the GPU program outlives
        // them. Retain its validated time range as well as its packed words.
        let mut last = first.get();
        let mut high = i64::MAX;
        for _ in 0..64 {
            if last == high {
                break;
            }
            let probe = high.midpoint(last);
            let probe = if probe == last { high } else { probe };
            if batch.sample(GameTime(probe)).is_ok() {
                last = probe;
            } else {
                high = probe - 1;
            }
        }
        let data_bytes = bytemuck::cast_slice(batch.assets());
        let state_bytes = bytemuck::cast_slice(batch.instances());
        let links_bytes: &[u8] = bytemuck::cast_slice(&merge_links);
        let bytes = (data_bytes.len() + state_bytes.len() + links_bytes.len() + 16) as u64;
        let old = self.animation.as_ref().map_or(0, |a| a.bytes);
        if data_bytes
            .len()
            .max(state_bytes.len())
            .max(links_bytes.len()) as u64
            > limits.storage_cap()
            || self.resident_bytes - old + bytes > self.config.max_bytes
        {
            return Err(Error::Limit("animation pages"));
        }
        let pipeline = self.render_device.animation_pipeline();
        let sample = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("pose time"),
            size: 16,
            usage: U::UNIFORM | U::COPY_DST,
            mapped_at_creation: false,
        });
        let upload = |label, contents| {
            self.device
                .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some(label),
                    contents,
                    usage: U::STORAGE,
                })
        };
        let data = upload("animation words", data_bytes);
        let state = upload("animation state", state_bytes);
        let bindings = crate::gpu::Animation0 {
            sample_time: &sample,
            data: &data,
            state: &state,
            palette: &self.buffers.bones,
        }
        .bind(&self.device, &self.render_device.animation_layout);
        let wearable = (!merge_links.is_empty()).then(|| {
            let links = upload("wearable merge links", links_bytes);
            let w_bindings = crate::gpu::WearableMerge0 {
                links: &links,
                palette: &self.buffers.bones,
            }
            .bind(&self.device, &self.render_device.wearable_merge_layout);
            WearablePass {
                pipeline: self.render_device.wearable_merge_pipeline(),
                bindings: w_bindings,
                links,
                workgroups: wearable_workgroups,
            }
        });
        self.clear_animation();
        self.resident_bytes += bytes;
        self.animation = Some(Animation {
            pipeline,
            bindings,
            sample,
            data,
            state,
            wearable,
            template,
            window: first..=GameMicros::new(last),
            previous: None,
            bytes,
            owners,
        });
        Ok(())
    }

    pub(crate) fn clear_animation(&mut self) {
        if let Some(previous) = self.animation.take() {
            self.resident_bytes -= previous.bytes;
            for id in previous.owners {
                self.state.restore_palette(id);
            }
        }
    }
}

impl Animation {
    pub fn rebind_bones(&mut self, device: &wgpu::Device, rd: &RenderDevice, bones: &wgpu::Buffer) {
        self.bindings = crate::gpu::Animation0 {
            sample_time: &self.sample,
            data: &self.data,
            state: &self.state,
            palette: bones,
        }
        .bind(device, &rd.animation_layout);
        if let Some(wearable) = &mut self.wearable {
            wearable.bindings = crate::gpu::WearableMerge0 {
                links: &wearable.links,
                palette: bones,
            }
            .bind(device, &rd.wearable_merge_layout);
        }
        self.previous = None;
    }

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
        if !self.window.contains(&time) {
            return Err(Error::Time);
        }
        if self.previous == Some(time) {
            return Ok(false);
        }
        let mut stamp = self.template;
        stamp[0] = time.get() as u32;
        stamp[1] = (time.get() >> 32) as u32;
        queue.write_buffer(&self.sample, 0, bytemuck::bytes_of(&stamp));
        {
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("animation"),
                timestamp_writes,
            });
            pass.set_pipeline(&self.pipeline);
            pass.set_bind_group(0, &self.bindings, &[]);
            pass.dispatch_workgroups(stamp[2], 1, 1);
        }
        if let Some(wearable) = &self.wearable {
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("wearable-merge"),
                timestamp_writes: None,
            });
            pass.set_pipeline(&wearable.pipeline);
            pass.set_bind_group(0, &wearable.bindings, &[]);
            pass.dispatch_workgroups(wearable.workgroups, 1, 1);
        }
        self.previous = Some(time);
        Ok(true)
    }
}
