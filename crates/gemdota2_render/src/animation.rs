//! The animation lane owns the clip words, program and math. Its compute
//! destination is the very buffer read by the shadow and surface vertices.
use crate::{
    Delta, Epoch, Error, GameTime, InstanceId, Renderer, device::RenderDevice, gpu::GpuBone,
};
use gemdota2_anim::{Animator, gpu};
use wgpu::{BufferUsages as U, util::DeviceExt};

const _: () = assert!(size_of::<gpu::Bone>() == size_of::<GpuBone>());

/// One bone-merged wearable link copied on the GPU directly after `animate`.
#[derive(Clone, Copy, Debug)]
pub struct WearableMerge<'a> {
    pub wearable: InstanceId,
    pub parent: InstanceId,
    pub bone_merge: &'a [Option<u16>],
    /// Optional per-wearable-bone Q16.16 bind-pose compensation
    /// `M_parent_bind[p] * M_wearable_inv_bind[w]` (`None` or empty = identity copy).
    pub bind_deltas: &'a [Option<[[i32; 4]; 3]>],
}

/// An actor the pose program leaves out, and why.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RefusedPose {
    pub instance: InstanceId,
    pub error: gpu::Error,
}

pub(crate) struct Animation {
    pipeline: wgpu::ComputePipeline,
    bindings: wgpu::BindGroup,
    sample: wgpu::Buffer,
    data: wgpu::Buffer,
    state: wgpu::Buffer,
    wearable: Option<WearablePass>,
    template: [u32; 4],
    window: std::ops::RangeInclusive<GameTime>,
    previous: Option<GameTime>,
    owners: Vec<InstanceId>,
    pub bytes: u64,
}

/// A page takes at most this many times what the units play. Then it starts over without the clips
/// that no one plays, which would keep the room from everything else on the GPU.
const LIVE_MULTIPLE: u64 = 2;

/// Skeletons and clips as the pose program reads them. What has been played stays packed and
/// uploaded for a while, so a unit that changes its action adds the clips it has not played yet and
/// no others.
#[derive(Default)]
pub(crate) struct ClipPage {
    batch: gpu::Batch<'static>,
    buffer: Option<wgpu::Buffer>,
    uploaded_words: usize,
    /// Everything ever uploaded, to tell how much of it was new.
    upload_bytes: u64,
}

impl ClipPage {
    pub fn bytes(&self) -> u64 {
        self.buffer.as_ref().map_or(0, wgpu::Buffer::size)
    }

    /// Bytes for the page as it is packed now, `free` at most: those it has, or half more than is
    /// packed, or just enough. Fails when the page has to start over. That uploads less than a
    /// larger page, which gets all of its words again.
    fn fit(&self, free: u64) -> Result<u64, Error> {
        let packed = size_of_val(self.batch.assets()) as u64;
        let live = (self.batch.live_words() * size_of::<u32>()) as u64;
        let bytes = if packed <= self.bytes() {
            self.bytes()
        } else {
            (packed + packed / 2).next_multiple_of(4)
        };
        [bytes, packed]
            .into_iter()
            .find(|&size| size <= free)
            .filter(|_| bytes <= live * LIVE_MULTIPLE)
            .ok_or(Error::Limit("animation pages"))
    }

    /// Upload what was packed since the last call.
    fn upload(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, bytes: u64) -> wgpu::Buffer {
        let buffer = match self.buffer.take().filter(|buffer| buffer.size() == bytes) {
            Some(buffer) => buffer,
            None => {
                self.uploaded_words = 0;
                device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("animation words"),
                    size: bytes,
                    usage: U::STORAGE | U::COPY_DST,
                    mapped_at_creation: false,
                })
            }
        };
        let words = self.batch.assets();
        let tail = &words[self.uploaded_words..];
        if !tail.is_empty() {
            let offset = (self.uploaded_words * size_of::<u32>()) as u64;
            queue.write_buffer(&buffer, offset, bytemuck::cast_slice(tail));
            self.upload_bytes += size_of_val(tail) as u64;
        }
        self.uploaded_words = words.len();
        self.buffer.insert(buffer).clone()
    }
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

    /// Whether the installed program poses an instance.
    #[must_use]
    pub fn is_animated(&self, id: InstanceId) -> bool {
        let animation = self.animation.as_ref();
        animation.is_some_and(|animation| animation.owners.contains(&id))
    }

    /// What the installed program and the clips take of the GPU.
    pub(crate) fn pose_bytes(&self) -> u64 {
        let program = self.animation.as_ref();
        self.clips.bytes() + program.map_or(0, |program| program.bytes)
    }

    /// Bytes of skeletons and clips uploaded since they were last released.
    #[must_use]
    pub fn clip_upload_bytes(&self) -> u64 {
        self.clips.upload_bytes
    }

    /// Whether the currently installed GPU animation program accepts `time`.
    #[must_use]
    pub fn animation_accepts(&self, time: GameTime) -> bool {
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
        first: GameTime,
        actors: &[(InstanceId, &Animator<'static>)],
    ) -> Result<(), Error> {
        self.set_animation_with_wearables(epoch, first, actors, &[])
    }

    /// Replace the complete GPU pose program together with GPU bone-merged wearable
    /// links copied immediately after `animate` in a separate compute pass. An actor whose pose
    /// is refused keeps the palette it was published with, see [`Self::refused_poses`].
    pub fn set_animation_with_wearables(
        &mut self,
        epoch: Epoch,
        first: GameTime,
        actors: &[(InstanceId, &Animator<'static>)],
        wearables: &[WearableMerge<'_>],
    ) -> Result<(), Error> {
        self.state.check_epoch(epoch)?;
        self.refused_poses.clear();
        if actors.is_empty() {
            self.release_animation();
            return Ok(());
        }
        match self.install_animation(first, actors, wearables) {
            Err(Error::Limit(_) | Error::Animation(gpu::Error::Capacity)) => {
                // Start over without the clips that no one plays any more.
                self.release_animation();
                self.install_animation(first, actors, wearables)
            }
            done => done,
        }
    }

    fn install_animation(
        &mut self,
        first: GameTime,
        actors: &[(InstanceId, &Animator<'static>)],
        wearables: &[WearableMerge<'_>],
    ) -> Result<(), Error> {
        let limits = crate::device::Limits::portable();
        if actors.len() > limits.max_workgroups_per_dim() as usize {
            return Err(Error::Limit("animation workgroups"));
        }
        let mut inputs = Vec::with_capacity(actors.len());
        let mut posed = Vec::with_capacity(actors.len());
        let mut refused = Vec::new();
        for &(id, animator) in actors {
            let (base, count) = self.state.palette_range(id)?;
            let bones = animator.state(first).map(|at| at.graph().bind_pose().len());
            let error = match bones {
                None => gpu::Error::Stale,
                Some(bones) if bones != count as usize => gpu::Error::BoneCount,
                Some(_) => {
                    inputs.push(gpu::Instance {
                        animator,
                        palette: gpu::PaletteBase(base),
                    });
                    posed.push((id, base, count));
                    continue;
                }
            };
            refused.push(RefusedPose {
                instance: id,
                error,
            });
        }
        if !inputs.is_empty() {
            let packed = self.clips.batch.update(&inputs);
            packed.map_err(Error::Animation)?;
            for &gpu::Refusal { instance, error } in self.clips.batch.refused() {
                let (instance, ..) = posed[instance];
                refused.push(RefusedPose { instance, error });
            }
        }
        let is_refused = |id: InstanceId| refused.iter().any(|pose| pose.instance == id);
        posed.retain(|&(id, ..)| !is_refused(id));
        if posed.is_empty() {
            self.clear_animation();
            self.refused_poses = refused;
            return Ok(());
        }
        let mut owners: Vec<_> = posed.iter().map(|&(id, ..)| id).collect();

        let mut merge_links: Vec<crate::gpu::GpuWearableLink> = Vec::new();
        for link in wearables {
            if is_refused(link.parent) {
                continue;
            }
            let Some(&(_, parent_base, parent_count)) =
                posed.iter().find(|&&(id, _, _)| id == link.parent)
            else {
                return Err(Error::Invalid("wearable parent not animated"));
            };
            if link.wearable == link.parent || owners.contains(&link.wearable) {
                return Err(Error::Invalid("duplicate or aliased wearable target"));
            }
            let (w_base, w_count) = self.state.palette_range(link.wearable)?;
            if w_count == 0 {
                continue;
            }
            owners.push(link.wearable);
            for bone_idx in 0..w_count {
                let idx = bone_idx as usize;
                let src = link
                    .bone_merge
                    .get(idx)
                    .copied()
                    .flatten()
                    .filter(|&src_idx| u32::from(src_idx) < parent_count)
                    .map_or(u32::MAX, |src_idx| parent_base + u32::from(src_idx));
                let delta = if src != u32::MAX {
                    link.bind_deltas.get(idx).copied().flatten()
                } else {
                    None
                };
                let (has_delta, [delta_x, delta_y, delta_z]) = match delta {
                    Some(rows) => (1u32, rows),
                    None => (0u32, [[0; 4]; 3]),
                };
                merge_links.push(crate::gpu::GpuWearableLink {
                    header: [w_base + bone_idx, src, has_delta, 0],
                    delta_x,
                    delta_y,
                    delta_z,
                });
            }
        }
        let wearable_workgroups = (merge_links.len() as u32).div_ceil(64);
        if wearable_workgroups > limits.max_workgroups_per_dim() {
            return Err(Error::Limit("wearable merge workgroups"));
        }

        let batch = &self.clips.batch;
        let template = batch.sample(first).map_err(Error::Animation)?;
        // The batch is packed anew with every program, so the program keeps the time range that its
        // own instances are valid in.
        let (_, last) = batch.window().ok_or(Error::Animation(gpu::Error::Empty))?;
        let state_bytes = bytemuck::cast_slice(batch.instances());
        let links_bytes: &[u8] = bytemuck::cast_slice(&merge_links);
        let bytes = (state_bytes.len() + links_bytes.len() + 16) as u64;
        let kept = self.pose_bytes();
        if state_bytes.len().max(links_bytes.len()) as u64 > limits.storage_cap() {
            return Err(Error::Limit("animation pages"));
        }
        let taken = self.resident_bytes - kept + bytes;
        let free = self.config.max_bytes.saturating_sub(taken);
        let clip_bytes = self.clips.fit(free.min(limits.storage_cap()))?;
        let pipeline = self.render_device.animation_pipeline();
        let sample = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("pose time"),
            size: 16,
            usage: U::UNIFORM | U::COPY_DST,
            mapped_at_creation: false,
        });
        let upload = |label, contents: &[u8]| {
            self.device
                .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some(label),
                    contents,
                    usage: U::STORAGE,
                })
        };
        let state = upload("animation state", state_bytes);
        self.resident_bytes = self.resident_bytes - self.clips.bytes() + clip_bytes;
        let data = self.clips.upload(&self.device, &self.queue, clip_bytes);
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
        // The new program poses its units before they are drawn, so only those that it leaves out
        // need the palettes they were published with.
        self.retire_animation(&owners);
        self.refused_poses = refused;
        self.resident_bytes += bytes;
        self.animation = Some(Animation {
            pipeline,
            bindings,
            sample,
            data,
            state,
            wearable,
            template,
            window: first..=last,
            previous: None,
            bytes,
            owners,
        });
        Ok(())
    }

    /// The actors the last pose program leaves out, and why.
    #[must_use]
    pub fn refused_poses(&self) -> &[RefusedPose] {
        &self.refused_poses
    }

    /// Retire the pose program and let go of the clips packed for it.
    pub(crate) fn release_animation(&mut self) {
        self.clear_animation();
        self.resident_bytes -= self.clips.bytes();
        self.clips = ClipPage::default();
    }

    pub(crate) fn clear_animation(&mut self) {
        self.retire_animation(&[]);
    }

    /// Retire the pose program and restore the palettes of its units, except for the `posed`.
    fn retire_animation(&mut self, posed: &[InstanceId]) {
        if let Some(previous) = self.animation.take() {
            self.resident_bytes -= previous.bytes;
            for id in previous.owners {
                if !posed.contains(&id) {
                    self.state.restore_palette(id);
                }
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
        time: GameTime,
        timestamp_writes: Option<wgpu::ComputePassTimestampWrites<'_>>,
    ) -> Result<bool, Error> {
        if !self.window.contains(&time) {
            return Err(Error::Time);
        }
        if self.previous == Some(time) {
            return Ok(false);
        }
        let mut stamp = self.template;
        let micros = time.micros();
        stamp[0] = micros as u32;
        stamp[1] = (micros >> 32) as u32;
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

    pub(crate) fn max_storage_binding_bytes(&self) -> u64 {
        let wearable_bytes = self.wearable.as_ref().map_or(0, |w| w.links.size());
        self.data.size().max(self.state.size()).max(wearable_bytes)
    }
}
