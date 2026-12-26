use crate::{
    Bone, Delta, Epoch, Error, FACE_REACH, FaceOffset, Instance, InstanceId, ModelId, cull::with_w,
    geometry::Pool, gpu::*, texture::Patch,
};

/// What else than a finish the first number of a response may be. None is another one's.
const PAINTED: f32 = RESPONSE_PAINTED as f32;
const OWN_CUT: f32 = RESPONSE_CUT as f32;
const _: () = {
    assert!(RESPONSE_PAINTED > gemdota2_draw::Finish::Frozen as u32);
    assert!(RESPONSE_CUT > RESPONSE_PAINTED);
};

#[derive(Default, Clone, Copy)]
struct Life {
    generation: Option<u32>,
    live: bool,
}

/// Keep generation validation transactional even across despawn + same-slot
/// reuse in one batch. Nothing reaches the queue until the whole batch passes.
pub(crate) struct State {
    epoch: Epoch,
    sequence: u64,
    pools: Vec<Pool>,
    life: Vec<Life>,
    pending: Vec<Option<Life>>,
    touched: Vec<usize>,
    pub slots: Vec<GpuSlot>,
    pub bones: Vec<GpuBone>,
    is_static: Vec<bool>,
    dirty_slots: Vec<bool>,
    dirty_palettes: Vec<bool>,
    /// Palette rows of the faces that moved since the last flush.
    moved_faces: Vec<std::ops::Range<usize>>,
    pub dirty: bool,
    pub fog: wgpu::Texture,
    pub underlay: Option<crate::overlay::Paint>,
    pub paint: Option<crate::overlay::Paint>,
    pub queued_bytes: u64,
}

impl State {
    pub fn new(
        epoch: Epoch,
        sequence: u64,
        pools: Vec<Pool>,
        slots: u32,
        bones: u32,
        fog: wgpu::Texture,
        paint: Option<crate::overlay::Paint>,
    ) -> Self {
        let size = slots as usize;
        Self {
            epoch,
            sequence,
            pools,
            life: vec![Life::default(); size],
            pending: vec![None; size],
            touched: Vec::with_capacity(size),
            slots: vec![GpuSlot::default(); size],
            bones: vec![GpuBone::default(); bones as usize],
            is_static: vec![false; size],
            dirty_slots: vec![false; size],
            dirty_palettes: vec![false; size],
            moved_faces: Vec::new(),
            dirty: false,
            fog,
            underlay: None,
            paint,
            queued_bytes: 0,
        }
    }

    /// Make room for the slots up to `end`.
    fn grow_slots(&mut self, end: usize) {
        if end > self.slots.len() {
            self.life.resize(end, Life::default());
            self.pending.resize(end, None);
            self.slots.resize(end, GpuSlot::default());
            self.is_static.resize(end, false);
            self.dirty_slots.resize(end, false);
            self.dirty_palettes.resize(end, false);
        }
    }

    /// Take in a model with rows of its own, which others may have had before.
    pub(crate) fn insert_pool(&mut self, id: ModelId, pool: Pool) {
        let index = id.get() as usize;
        if index == self.pools.len() {
            self.pools.push(pool);
        } else {
            self.pools[index] = pool;
        }
        self.grow_slots(pool.slots().end as usize);
        let bones = pool.palettes().end as usize;
        if bones > self.bones.len() {
            self.bones.resize(bones, GpuBone::default());
        }
    }

    /// Update stored pool metadata after an in-place mesh replacement.
    pub(crate) fn update_pool(&mut self, id: ModelId, pool: Pool) {
        self.pools[id.get() as usize] = pool;
    }

    /// Let go of a model of which there is no instance any more.
    pub(crate) fn remove_pool(&mut self, id: ModelId, pool: Pool) {
        self.pools[id.get() as usize] = Pool::GONE;
        let slots = pool.slots().start as usize..pool.slots().end as usize;
        self.life[slots.clone()].fill(Life::default());
        self.pending[slots.clone()].fill(None);
        self.dirty_palettes[slots].fill(false);
        let palettes = pool.palettes();
        self.bones[palettes.start as usize..palettes.end as usize].fill(GpuBone::default());
        self.moved_faces
            .retain(|rows| !palettes.contains(&(rows.start as u32)));
    }

    /// Whether any instance of a model is there.
    pub(crate) fn has_instances(&self, id: ModelId) -> bool {
        let slots = self.pools[id.get() as usize].slots();
        let mut lives = self.life[slots.start as usize..slots.end as usize].iter();
        lives.any(|life| life.live)
    }

    pub(crate) fn append_static_slots(&mut self, first: u32, static_slots: &[GpuSlot]) {
        let start = first as usize;
        let end = start + static_slots.len();
        self.grow_slots(end);
        self.slots[start..end].copy_from_slice(static_slots);
        self.is_static[start..end].fill(true);
        self.dirty_slots[start..end].fill(true);
    }

    /// Changes a slot of the world, which is not staged as those of units are.
    pub(crate) fn change_static_slot(&mut self, index: u32, change: impl FnOnce(&mut GpuSlot)) {
        let index = index as usize;
        debug_assert!(
            self.is_static[index],
            "slot {index} is not one of the world"
        );
        change(&mut self.slots[index]);
        self.dirty_slots[index] = true;
        self.dirty = true;
    }

    pub(crate) fn release_slots(
        &mut self,
        queue: &wgpu::Queue,
        slots_buf: &wgpu::Buffer,
        ranges: &[std::ops::Range<u32>],
    ) {
        let len = self.slots.len();
        let gpu_cap = (slots_buf.size() / size_of::<GpuSlot>() as u64) as usize;
        for range in ranges {
            let start = (range.start as usize).min(len);
            let end = (range.end as usize).min(len);
            if start < end {
                self.slots[start..end].fill(GpuSlot::default());
                self.is_static[start..end].fill(false);
                // Whoever has these rows next must not find the world of another match in them.
                let gpu_end = end.min(gpu_cap);
                if start < gpu_end {
                    queue.write_buffer(
                        slots_buf,
                        (start * size_of::<GpuSlot>()) as u64,
                        bytemuck::cast_slice(&self.slots[start..gpu_end]),
                    );
                    self.dirty_slots[start..gpu_end].fill(false);
                }
                if gpu_end < end {
                    self.dirty_slots[gpu_end..end].fill(true);
                }
            }
        }
    }

    /// Clear the palettes of models that are gone. A pose program may have written into them on the
    /// GPU, which the CPU knows nothing of, and whoever has these rows next must not find that there.
    pub(crate) fn release_palettes(
        &self,
        queue: &wgpu::Queue,
        bones: &wgpu::Buffer,
        ranges: &[std::ops::Range<u32>],
    ) {
        const ROW: u64 = size_of::<GpuBone>() as u64;
        let there = bones.size() / ROW;
        for range in ranges {
            let [start, end] = [range.start, range.end].map(|row| u64::from(row).min(there));
            if start < end {
                let clear = vec![0_u8; ((end - start) * ROW) as usize];
                queue.write_buffer(bones, start * ROW, &clear);
            }
        }
    }

    /// Drop the rows after the last that anything has.
    pub(crate) fn truncate(&mut self, slots: u32, bones: u32) {
        let slots = slots as usize;
        self.life.truncate(slots);
        self.pending.truncate(slots);
        self.slots.truncate(slots);
        self.is_static.truncate(slots);
        self.dirty_slots.truncate(slots);
        self.dirty_palettes.truncate(slots);
        self.bones.truncate(bones as usize);
    }

    /// Flush dirty static world slots directly to GPU during `Renderer::prepare`
    /// so frame 1 carries zero static world upload cost.
    pub(crate) fn flush_static_slots(&mut self, queue: &wgpu::Queue, slots: &wgpu::Buffer) {
        let mut index = 0usize;
        while index < self.dirty_slots.len() {
            if !(self.dirty_slots[index] && self.is_static[index]) {
                index += 1;
                continue;
            }
            let begin = index;
            while index < self.dirty_slots.len() && self.dirty_slots[index] && self.is_static[index]
            {
                self.dirty_slots[index] = false;
                index += 1;
            }
            let slice = bytemuck::cast_slice(&self.slots[begin..index]);
            queue.write_buffer(slots, (begin * size_of::<GpuSlot>()) as u64, slice);
        }
    }

    pub(crate) fn slot_index(&self, id: InstanceId) -> Option<u32> {
        let pool = self
            .pools
            .get(id.model.get() as usize)
            .filter(|pool| id.slot < pool.count)?;
        let index = pool.first + id.slot;
        let life = self.life[index as usize];
        (life.live && life.generation == Some(id.generation)).then_some(index)
    }

    pub fn palette_range(&self, id: InstanceId) -> Result<(u32, u32), Error> {
        let pool = self
            .pools
            .get(id.model.get() as usize)
            .filter(|pool| id.slot < pool.count)
            .ok_or(Error::Instance(id))?;
        let life = self.life[(pool.first + id.slot) as usize];
        if !life.live || life.generation != Some(id.generation) {
            return Err(Error::Instance(id));
        }
        Ok((pool.palette + id.slot * pool.rows(), pool.bones))
    }

    #[cfg(feature = "snapshot")]
    pub fn instance_slot(&self, id: InstanceId) -> Option<u32> {
        let pool = self
            .pools
            .get(id.model.get() as usize)
            .filter(|pool| id.slot < pool.count)?;
        let global = pool.first + id.slot;
        let life = self.life[global as usize];
        (life.live && life.generation == Some(id.generation)).then_some(global)
    }

    pub fn restore_palette(&mut self, id: InstanceId) {
        let pool = self.pools[id.model.get() as usize];
        self.dirty_palettes[(pool.first + id.slot) as usize] = true;
        self.dirty = true;
    }

    /// Re-anchor instance tracking and fog to a new viewer epoch/sequence while preserving
    /// geometry pools, pipelines, and the retained overlay surface.
    pub fn rebase(&mut self, epoch: Epoch, first_sequence: u64, queue: &wgpu::Queue) {
        self.epoch = epoch;
        self.sequence = first_sequence;
        self.life.fill(Life::default());
        self.pending.fill(None);
        self.touched.clear();
        for (idx, slot) in self.slots.iter_mut().enumerate() {
            if !self.is_static[idx] {
                *slot = GpuSlot::default();
                self.dirty_slots[idx] = true;
            }
        }
        self.bones.fill(GpuBone::default());
        self.dirty_palettes.fill(true);
        self.moved_faces.clear();
        self.dirty = true;
        let w = self.fog.width();
        let h = self.fog.height();
        let zeros = vec![0u8; (w * h) as usize];
        self.queued_bytes += Patch {
            texture: &self.fog,
            layer: 0,
            origin: [0, 0],
            size: [w, h],
            bytes: &zeros,
        }
        .upload(queue);
    }

    /// Cold-equivalent state reset for deterministic capture scene reuse: clears all
    /// CPU tables, fog, and overlay surfaces without polluting the next frame's `queued_bytes`
    /// or `dirty` flags.
    #[cfg(feature = "snapshot")]
    pub fn reset_for_capture(
        &mut self,
        epoch: Epoch,
        first_sequence: u64,
        rd: &crate::device::RenderDevice,
        encoder: &mut wgpu::CommandEncoder,
        frame: &wgpu::Buffer,
        base_overlay_pages: usize,
    ) -> u64 {
        self.epoch = epoch;
        self.sequence = first_sequence;
        self.life.fill(Life::default());
        self.pending.fill(None);
        self.touched.clear();
        for (idx, slot) in self.slots.iter_mut().enumerate() {
            if !self.is_static[idx] {
                *slot = GpuSlot::default();
            }
        }
        self.bones.fill(GpuBone::default());
        self.dirty_slots.fill(false);
        self.dirty_palettes.fill(false);
        self.moved_faces.clear();
        self.dirty = false;
        self.queued_bytes = 0;
        rd.zero_r8_texture(&self.fog);
        let mut removed = 0u64;
        if let Some(underlay) = &mut self.underlay {
            removed = removed.saturating_add(underlay.reset_for_capture(
                rd,
                encoder,
                frame,
                base_overlay_pages,
            ));
        }
        if let Some(paint) = &mut self.paint {
            removed = removed.saturating_add(paint.reset_for_capture(
                rd,
                encoder,
                frame,
                base_overlay_pages,
            ));
        }
        removed
    }

    pub fn apply_underlay<'a>(
        &mut self,
        queue: &wgpu::Queue,
        changes: impl Iterator<Item = Delta<'a>> + Clone,
        available: usize,
    ) -> Result<(), Error> {
        let Some(underlay) = &mut self.underlay else {
            return Err(Error::Invalid("no underlay"));
        };
        let mut quads = underlay.len;
        let mut clips = underlay.clips_len;
        let mut gradients = underlay.gradients_len;
        for change in changes.clone() {
            validate_paint_delta(underlay, change, &mut quads, &mut clips, &mut gradients)?;
        }
        underlay.schedule(changes.clone(), available)?;
        for change in changes {
            self.queued_bytes += apply_paint_delta(underlay, queue, change);
        }
        Ok(())
    }

    pub fn check_epoch(&self, epoch: Epoch) -> Result<(), Error> {
        if epoch != self.epoch {
            return Err(Error::Epoch {
                expected: self.epoch,
                actual: epoch,
            });
        }
        Ok(())
    }

    pub fn apply<'a>(
        &mut self,
        queue: &wgpu::Queue,
        epoch: Epoch,
        sequence: u64,
        changes: impl Iterator<Item = Delta<'a>> + Clone,
        available: usize,
    ) -> Result<(), Error> {
        self.check_epoch(epoch)?;
        if sequence != self.sequence {
            return Err(Error::Sequence {
                expected: self.sequence,
                actual: sequence,
            });
        }
        let next = self
            .sequence
            .checked_add(1)
            .ok_or(Error::Limit("epoch sequence"))?;
        let mut quads = self.paint.as_ref().map_or(0, |p| p.len);
        let mut clips = self.paint.as_ref().map_or(0, |p| p.clips_len);
        let mut gradients = self.paint.as_ref().map_or(0, |p| p.gradients_len);
        let result = changes
            .clone()
            .try_for_each(|change| self.validate(change, &mut quads, &mut clips, &mut gradients))
            .and_then(|()| {
                self.paint
                    .as_mut()
                    .map_or(Ok(()), |p| p.schedule(changes.clone(), available))
            });
        for index in self.touched.drain(..) {
            let life = self.pending[index].take().expect("touched slot");
            if result.is_ok() {
                self.life[index] = life;
            }
        }
        result?;
        for change in changes {
            self.update(queue, change);
        }
        self.sequence = next;
        Ok(())
    }

    fn validate(
        &mut self,
        change: Delta<'_>,
        quads: &mut u32,
        clips: &mut u32,
        gradients: &mut u32,
    ) -> Result<(), Error> {
        let id = match change {
            Delta::Clips(_)
            | Delta::Gradients(_)
            | Delta::Quads { .. }
            | Delta::TruncateQuads(_)
            | Delta::Atlas { .. } => {
                let paint = self.paint.as_ref().ok_or(Error::Invalid("no overlay"))?;
                return validate_paint_delta(paint, change, quads, clips, gradients);
            }
            Delta::Fog {
                origin,
                size,
                visibility,
            } => {
                return Patch {
                    texture: &self.fog,
                    layer: 0,
                    origin,
                    size,
                    bytes: visibility,
                }
                .validate("fog rectangle");
            }
            Delta::Spawn(id, instance, _) | Delta::Keyframe(id, instance) => {
                validate_instance(instance)?;
                id
            }
            Delta::Style(id, s) => {
                if !s
                    .tint
                    .iter()
                    .chain(&s.outline)
                    .chain([&s.opacity, &s.rim, &s.exponent])
                    .all(|v| v.is_finite() && *v >= 0.)
                    || s.tint[3] > 1.
                    || s.outline[3] > 1.
                    || s.opacity > 1.
                {
                    return Err(Error::Invalid("status style"));
                }
                id
            }
            Delta::Paint(id, look) => {
                if look.is_some_and(|look| usize::from(look) >= crate::MAX_STATUS_LOOKS) {
                    return Err(Error::Invalid("status look"));
                }
                id
            }
            Delta::Palette(id, _) | Delta::Despawn(id) | Delta::Offscreen(id, _) => id,
        };
        let pool = self
            .pools
            .get(id.model.get() as usize)
            .filter(|pool| id.slot < pool.count)
            .ok_or(Error::Instance(id))?;
        let index = (pool.first + id.slot) as usize;
        if self.pending[index].is_none() {
            self.touched.push(index);
        }
        let life = self.pending[index].get_or_insert(self.life[index]);
        if matches!(change, Delta::Spawn(..)) {
            if life.live
                || life
                    .generation
                    .is_some_and(|previous| previous >= id.generation)
            {
                return Err(Error::Instance(id));
            }
            *life = Life {
                generation: Some(id.generation),
                live: true,
            };
        } else if !life.live || life.generation != Some(id.generation) {
            return Err(Error::Instance(id));
        }
        match change {
            Delta::Despawn(_) => life.live = false,
            Delta::Spawn(_, _, palette) | Delta::Palette(_, palette) => {
                validate_palette(pool, palette)?
            }
            _ => {}
        }
        Ok(())
    }

    fn update(&mut self, queue: &wgpu::Queue, change: Delta<'_>) {
        match change {
            Delta::Quads { .. }
            | Delta::TruncateQuads(_)
            | Delta::Clips(_)
            | Delta::Gradients(_)
            | Delta::Atlas { .. } => {
                let paint = self.paint.as_mut().expect("validated overlay");
                self.queued_bytes += apply_paint_delta(paint, queue, change);
            }
            Delta::Spawn(id, instance, palette) => {
                // The slot may have belonged to someone who was painted or styled.
                let index = (self.pools[id.model.get() as usize].first + id.slot) as usize;
                self.slots[index].response = Default::default();
                self.slots[index].status = Default::default();
                self.slots[index].outline = Default::default();
                self.set_slot(id, instance);
                self.set_palette(id, palette);
                // The slot may have belonged to someone who was speaking.
                self.move_face(id, &[]);
            }
            Delta::Style(id, s) => {
                let index = (self.pools[id.model.get() as usize].first + id.slot) as usize;
                let slot = &mut self.slots[index];
                slot.outline = s.outline;
                slot.status = s.tint;
                slot.response = [s.finish as u32 as f32, s.opacity, s.rim, s.exponent];
                self.dirty_slots[index] = true;
                self.dirty = true;
            }
            Delta::Paint(id, look) => {
                let index = (self.pools[id.model.get() as usize].first + id.slot) as usize;
                let painted = look.map(|look| [PAINTED, f32::from(look), 0.0, 0.0]);
                self.slots[index].response = painted.unwrap_or_default();
                self.dirty_slots[index] = true;
                self.dirty = true;
            }
            Delta::Offscreen(id, offscreen_only) => {
                let index = (self.pools[id.model.get() as usize].first + id.slot) as usize;
                let target = if offscreen_only { 2 } else { 1 };
                if self.slots[index].live != target {
                    self.slots[index].live = target;
                    self.dirty_slots[index] = true;
                    self.dirty = true;
                }
            }
            Delta::Keyframe(id, instance) => self.set_slot(id, instance),
            Delta::Palette(id, palette) => self.set_palette(id, palette),
            Delta::Despawn(id) => {
                let index = (self.pools[id.model.get() as usize].first + id.slot) as usize;
                self.slots[index] = GpuSlot::default();
                self.dirty_slots[index] = true;
                self.dirty = true;
            }
            Delta::Fog {
                origin,
                size,
                visibility,
            } => {
                self.queued_bytes += Patch {
                    texture: &self.fog,
                    layer: 0,
                    origin,
                    size,
                    bytes: visibility,
                }
                .upload(queue);
            }
        }
    }

    fn set_slot(&mut self, id: InstanceId, instance: Instance) {
        let pool = self.pools[id.model.get() as usize];
        let index = (pool.first + id.slot) as usize;
        let slot = record_instance(
            instance,
            pool.palette + pool.rows() * id.slot,
            self.slots[index],
        );
        if self.slots[index] != slot {
            self.slots[index] = slot;
            self.dirty_slots[index] = true;
            self.dirty = true;
        }
    }

    fn set_palette(&mut self, id: InstanceId, palette: &[Bone]) {
        let pool = self.pools[id.model.get() as usize];
        let start = (pool.palette + pool.rows() * id.slot) as usize;
        let mut changed = false;
        for (row, &Bone([x, y, z])) in self.bones[start..].iter_mut().zip(palette) {
            let new = GpuBone { x, y, z };
            changed |= *row != new;
            *row = new;
        }
        if changed {
            self.dirty_palettes[(pool.first + id.slot) as usize] = true;
            self.dirty = true;
        }
    }

    #[cfg(feature = "snapshot")]
    pub(crate) fn request(&self, id: InstanceId) -> Result<(u16, [u32; 4]), Error> {
        let pool = self
            .pools
            .get(id.model.get() as usize)
            .filter(|pool| id.slot < pool.count)
            .ok_or(Error::Instance(id))?;
        let index = pool.first + id.slot;
        let life = self.life[index as usize];
        if !life.live || life.generation != Some(id.generation) {
            return Err(Error::Instance(id));
        }
        Ok((
            pool.vertex_chunk,
            [index, pool.vertices[0], pool.vertices[1], 0],
        ))
    }

    pub fn flush(
        &mut self,
        queue: &wgpu::Queue,
        slots: &wgpu::Buffer,
        bones: &wgpu::Buffer,
    ) -> u64 {
        let mut bytes = std::mem::take(&mut self.queued_bytes);
        if !std::mem::take(&mut self.dirty) {
            return bytes;
        }
        bytes += flush(queue, slots, &self.slots, &mut self.dirty_slots, 0, 1);
        for pool in &self.pools {
            let range = pool.first as usize..(pool.first + pool.count) as usize;
            bytes += flush(
                queue,
                bones,
                &self.bones,
                &mut self.dirty_palettes[range],
                pool.palette as usize,
                pool.rows() as usize,
            );
        }
        for rows in self.moved_faces.drain(..) {
            let offset = (rows.start * size_of::<GpuBone>()) as u64;
            let moved = bytemuck::cast_slice(&self.bones[rows]);
            queue.write_buffer(bones, offset, moved);
            bytes += moved.len() as u64;
        }
        bytes
    }

    /// Give the face of a live instance these offsets, by the numbers its vertices carry. What
    /// the slice leaves out returns to rest.
    pub fn set_face(&mut self, id: InstanceId, face: &[FaceOffset]) -> Result<(), Error> {
        self.palette_range(id)?;
        let pool = self.pools[id.model.get() as usize];
        let far = |offset: &FaceOffset| {
            let mut axes = offset.position.iter();
            axes.any(|axis| axis.unsigned_abs() > FACE_REACH.unsigned_abs())
        };
        if face.len() > pool.faces as usize * 2 || face.iter().any(far) {
            return Err(Error::Invalid("face offsets"));
        }
        self.move_face(id, face);
        Ok(())
    }

    fn move_face(&mut self, id: InstanceId, face: &[FaceOffset]) {
        let pool = self.pools[id.model.get() as usize];
        let start = (pool.palette + pool.rows() * id.slot + pool.bones) as usize;
        let rows = start..start + pool.faces as usize;
        let mut changed = false;
        let mut offsets = face.iter().map(half_row);
        for row in &mut self.bones[rows.clone()] {
            let [a, b] = [(); 2].map(|()| offsets.next().unwrap_or_default());
            let new = GpuBone {
                x: [a[0], a[1], a[2], a[3]],
                y: [a[4], a[5], b[0], b[1]],
                z: [b[2], b[3], b[4], b[5]],
            };
            changed |= *row != new;
            *row = new;
        }
        if changed {
            self.moved_faces.push(rows);
            self.dirty = true;
        }
    }
}

fn half_row(offset: &FaceOffset) -> [i32; 6] {
    let [x, y, z] = offset.position;
    let [nx, ny, nz] = offset.normal;
    [x, y, z, nx, ny, nz]
}

fn validate_paint_delta(
    paint: &crate::overlay::Paint,
    change: Delta<'_>,
    quads: &mut u32,
    clips: &mut u32,
    gradients: &mut u32,
) -> Result<(), Error> {
    match change {
        Delta::Clips(items) => {
            *clips = paint.validate_clips(items)?;
            Ok(())
        }
        Delta::Gradients(items) => {
            *gradients = paint.validate_gradients(items)?;
            Ok(())
        }
        Delta::Quads { first, items } => {
            *quads = paint.validate(first.get(), items, *quads, *clips, *gradients)?;
            Ok(())
        }
        Delta::TruncateQuads(len) => {
            if len > *quads {
                return Err(Error::Invalid("quad count"));
            }
            *quads = len;
            Ok(())
        }
        Delta::Atlas {
            layer,
            origin,
            size,
            bytes,
        } => Patch {
            texture: &paint.atlas,
            layer,
            origin,
            size,
            bytes,
        }
        .validate("atlas rectangle"),
        _ => Err(Error::Invalid("non-overlay delta on underlay")),
    }
}

fn apply_paint_delta(
    paint: &mut crate::overlay::Paint,
    queue: &wgpu::Queue,
    change: Delta<'_>,
) -> u64 {
    match change {
        Delta::Atlas {
            layer,
            origin,
            size,
            bytes,
        } => Patch {
            texture: &paint.atlas,
            layer,
            origin,
            size,
            bytes,
        }
        .upload(queue),
        other => paint.update(queue, other),
    }
}

fn flush<T: bytemuck::Pod>(
    queue: &wgpu::Queue,
    buffer: &wgpu::Buffer,
    data: &[T],
    dirty: &mut [bool],
    base: usize,
    stride: usize,
) -> u64 {
    let mut bytes = 0;
    let mut index = 0;
    while index < dirty.len() {
        if !dirty[index] {
            index += 1;
            continue;
        }
        let begin = base + stride * index;
        while index < dirty.len() && dirty[index] {
            dirty[index] = false;
            index += 1;
        }
        let slice = bytemuck::cast_slice(&data[begin..base + stride * index]);
        queue.write_buffer(buffer, (begin * size_of::<T>()) as u64, slice);
        bytes += slice.len() as u64;
    }
    bytes
}

fn validate_palette(pool: &Pool, palette: &[Bone]) -> Result<(), Error> {
    if palette.len() != pool.bones as usize {
        return Err(Error::Invalid("palette length"));
    }
    // Bound each row against the whole model's skinned AABB. Three floored
    // products and eight floored weight terms may cost up to eleven raw units.
    for row in palette.iter().flat_map(|b| &b.0) {
        let mut bound = u64::from(row[3].unsigned_abs()) + 11;
        for (coefficient, extent) in row.iter().zip(pool.extent) {
            bound += (u64::from(coefficient.unsigned_abs()) * u64::from(extent)) >> 16;
        }
        if bound > i32::MAX as u64 {
            return Err(Error::Invalid("skin matrix range"));
        }
    }
    Ok(())
}

fn validate_instance(instance: Instance) -> Result<(), Error> {
    for transform in [instance.from, instance.to] {
        let norm = transform.rotation.map(|x| x * x).into_iter().sum::<f32>();
        if !norm.is_finite()
            || norm <= f32::MIN_POSITIVE
            || !transform.scale.is_finite()
            || transform.scale <= 0.
        {
            return Err(Error::Invalid("instance transform"));
        }
    }
    if instance.tint.iter().any(|n| !n.is_finite()) {
        return Err(Error::Invalid("instance tint"));
    }
    if instance.cut.is_some_and(|cut| !cut.is_finite()) {
        return Err(Error::Invalid("instance cut"));
    }
    Ok(())
}

fn record_instance(instance: Instance, palette: u32, previous: GpuSlot) -> GpuSlot {
    let rotation_from = instance.from.rotation;
    let mut rotation_to = instance.to.rotation;
    if rotation_from
        .iter()
        .zip(rotation_to)
        .map(|(a, b)| a * b)
        .sum::<f32>()
        < 0.
    {
        rotation_to = rotation_to.map(|x| -x);
    }
    let live = if previous.live == 2 { 2 } else { 1 };
    // A finish and a cut are never of the same instance: one is of units, the other of what effects
    // draw.
    let response = match instance.cut {
        Some(cut) => [OWN_CUT, cut, 0.0, 0.0],
        None if previous.response[0] == OWN_CUT => [0.0; 4],
        None => previous.response,
    };
    GpuSlot {
        start_pos: with_w(instance.from.origin, i32::from(instance.radius)),
        end_pos: with_w(
            instance.to.origin,
            i32::from(instance.from.facing) | (i32::from(instance.to.facing) << 16),
        ),
        rotation_from,
        rotation_to,
        scale: [instance.from.scale, instance.to.scale],
        palette,
        live,
        tint: instance.tint,
        response,
        ..previous
    }
}
