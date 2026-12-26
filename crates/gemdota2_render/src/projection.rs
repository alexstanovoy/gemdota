//! Map authorized presented bodies to model pools. Receipt order and the
//! renderer's submission sequence are distinct when multiple frames sample a cut.
use crate::ranges::Ranges;
use crate::{
    Batch, Bone, Delta, Epoch, Error, Instance, InstanceId, ModelId, Sample, Scene, Style,
};
use gemdota2_gpu_types::{FrameHeader, InstanceKey, Transform};

/// One resolved model of a visible entity. The asset resolver supplies the
/// elevation, scale, rotation, radius and tint. The engine owns XY and yaw.
#[derive(Clone, Copy)]
pub struct Body<'a> {
    pub key: InstanceKey,
    pub part: u32,
    pub model: ModelId,
    pub offscreen: bool,
    pub bracket: [Transform; 2],
    pub instance: Instance,
    pub palette: &'a [Bone],
    /// By its number, the look of the status effect that paints it.
    pub look: Option<u16>,
    /// Status finish style (such as invisibility translucency and shadow suppression).
    pub style: Style,
}

type Key = (bool, InstanceKey, u32);
impl Body<'_> {
    fn key(&self) -> Key {
        (self.offscreen, self.key, self.part)
    }
    fn placed(&self) -> Instance {
        let mut instance = self.instance;
        for (end, pose) in [&mut instance.from, &mut instance.to]
            .into_iter()
            .zip(self.bracket)
        {
            end.origin[..2].copy_from_slice(&pose.xy);
            end.facing = pose.facing;
        }
        instance
    }
}

#[derive(Clone, Copy)]
struct Resident {
    id: InstanceId,
    instance: Instance,
    look: Option<u16>,
    style: Style,
}

pub struct Projection {
    epoch: Epoch,
    next: u64,
    last: Option<u64>,
    pools: Vec<std::ops::Range<usize>>,
    slots: Ranges,
    live: Vec<Option<Resident>>,
    staged: Vec<Option<Resident>>,
    /// Sorted by `Key = (InstanceKey, part)` -> global slot index in `live`.
    live_by_key: Vec<(Key, usize)>,
    /// Scratch index matching `staged` during `publish_with`.
    staged_by_key: Vec<(Key, usize)>,
    /// Per-pool monotonic free-slot cursor used during a single `publish_with`.
    pool_free_cursor: Vec<usize>,
    /// Scratch buffer for despawned global slot indices (sorted to preserve slot order).
    despawn_slots: Vec<usize>,
    /// Scratch parallel to `bodies` recording retained global slot indices from the merge.
    retained_slots: Vec<Option<usize>>,
    generations: Vec<Option<u32>>,
}

fn take_slots(
    slots: &mut Ranges,
    capacity: u32,
    caps: &crate::device::Limits,
) -> Result<std::ops::Range<usize>, Error> {
    const FIELD: &str = "projection slots";
    crate::geometry::bounded::<crate::gpu::GpuSlot>(
        slots.end_with(capacity),
        caps.storage_cap(),
        FIELD,
    )?;
    let taken = slots.take(capacity).ok_or(Error::Limit(FIELD))?;
    Ok(taken.start as usize..taken.end as usize)
}

impl Projection {
    pub fn new(scene: &Scene<'_>, limits: &wgpu::Limits) -> Result<Self, Error> {
        let caps = crate::device::Limits::from_wgpu(limits);
        let mut slots = Ranges::default();
        let mut pools = Vec::new();
        let mut live = Vec::new();
        for model in scene.models {
            pools.push(take_slots(&mut slots, model.capacity, &caps)?);
        }
        let size = slots.end() as usize;
        live.try_reserve_exact(size)
            .map_err(|_| Error::Limit("projection slots"))?;
        live.resize(size, None);
        let pool_count = pools.len();
        Ok(Self {
            epoch: scene.epoch,
            next: scene.first_sequence,
            last: None,
            pools,
            slots,
            staged: live.clone(),
            live,
            live_by_key: Vec::new(),
            staged_by_key: Vec::new(),
            pool_free_cursor: vec![0; pool_count],
            despawn_slots: Vec::new(),
            retained_slots: Vec::new(),
            generations: vec![None; size],
        })
    }

    /// Take in the instances of a resident model, in the rows of ones that are gone if there are any,
    /// without disturbing live instances or generations.
    pub fn insert_pool(
        &mut self,
        model: ModelId,
        capacity: u32,
        limits: &wgpu::Limits,
    ) -> Result<(), Error> {
        let index = model.get() as usize;
        if index > self.pools.len() || self.pools.get(index).is_some_and(|pool| !pool.is_empty()) {
            return Err(Error::Invalid("projection model pool mismatch"));
        }
        let caps = crate::device::Limits::from_wgpu(limits);
        let pool = take_slots(&mut self.slots, capacity, &caps)?;
        if pool.end > self.live.len() {
            self.live.resize(pool.end, None);
            self.staged.resize(pool.end, None);
            self.generations.resize(pool.end, None);
        }
        if index == self.pools.len() {
            self.pool_free_cursor.push(pool.start);
            self.pools.push(pool);
        } else {
            self.pool_free_cursor[index] = pool.start;
            self.pools[index] = pool;
        }
        Ok(())
    }

    /// Let go of a model that has no live instance.
    pub(crate) fn remove_pool(&mut self, model: ModelId) {
        let pool = std::mem::take(&mut self.pools[model.get() as usize]);
        debug_assert!(self.live[pool.clone()].iter().all(Option::is_none));
        self.generations[pool.clone()].fill(None);
        self.slots.give(pool.start as u32..pool.end as u32);
        let end = self.slots.end() as usize;
        self.live.truncate(end);
        self.staged.truncate(end);
        self.generations.truncate(end);
    }

    /// Re-anchor projection to a new viewer epoch and sequence without rebuilding GPU geometry.
    /// Clears all live instance tracking so the next `publish_with` spawns fresh instances.
    pub fn rebase(&mut self, epoch: Epoch, first_sequence: u64) {
        self.epoch = epoch;
        self.next = first_sequence;
        self.last = None;
        self.live.fill(None);
        self.staged.fill(None);
        self.live_by_key.clear();
        self.staged_by_key.clear();
        self.generations.fill(None);
    }

    /// Return all currently live `InstanceId`s belonging to `(offscreen, key)`
    /// (base model + wearables), sorted deterministically by `part`.
    #[must_use]
    pub fn instance_ids_for_key(&self, key: InstanceKey, offscreen: bool) -> Vec<InstanceId> {
        let start = self
            .live_by_key
            .partition_point(|&(k, _)| k < (offscreen, key, 0));
        let mut found = Vec::new();
        for &(k, slot) in &self.live_by_key[start..] {
            if k.0 != offscreen || k.1 != key {
                break;
            }
            if let Some(resident) = self.live[slot] {
                found.push(resident.id);
            }
        }
        found
    }

    /// Return whether `(offscreen, key, part)` is already resident on `model` in `live`.
    #[must_use]
    pub fn has_live_part(
        &self,
        offscreen: bool,
        key: InstanceKey,
        part: u32,
        model: ModelId,
    ) -> bool {
        self.instance_id_for_part(offscreen, key, part)
            .is_some_and(|id| id.model == model)
    }

    /// Look up the currently live `InstanceId` for `(offscreen, key, part)`.
    #[must_use]
    pub fn instance_id_for_part(
        &self,
        offscreen: bool,
        key: InstanceKey,
        part: u32,
    ) -> Option<InstanceId> {
        let idx = self
            .live_by_key
            .binary_search_by_key(&(offscreen, key, part), |&(k, _)| k)
            .ok()?;
        let slot = self.live_by_key[idx].1;
        self.live[slot].map(|r| r.id)
    }

    /// Supply all currently visible parts in `(offscreen, entity, part)` order and the
    /// scratch delta vector. Advance slot generations only after acceptance.
    pub fn publish<'a>(
        &mut self,
        cut: FrameHeader,
        bodies: &[Body<'a>],
        out: &mut Vec<Delta<'a>>,
        accept: impl FnOnce(Batch<'_>) -> Result<(), Error>,
    ) -> Result<Sample, Error> {
        self.publish_with(cut, bodies, std::iter::empty(), out, accept)
    }

    /// Atomically publish visible body updates together with extra scene deltas
    /// (such as retained Panorama UI cuts or fog updates) on one renderer sequence.
    /// Any body with `body.offscreen == true` is marked `Delta::Offscreen(id, true)` so
    /// it renders exclusively inside `<DOTAPortrait>` / `<DOTAScenePanel>` passes.
    pub fn publish_with<'a>(
        &mut self,
        cut: FrameHeader,
        bodies: &[Body<'a>],
        extra: impl IntoIterator<Item = Delta<'a>>,
        out: &mut Vec<Delta<'a>>,
        accept: impl FnOnce(Batch<'_>) -> Result<(), Error>,
    ) -> Result<Sample, Error> {
        if cut.epoch != self.epoch.get() {
            return Err(Error::Epoch {
                expected: self.epoch,
                actual: Epoch::new(cut.epoch),
            });
        }
        if self.last.is_some_and(|last| cut.sequence < last) {
            return Err(Error::Invalid("stale presentation cut"));
        }
        if bodies.len() > self.live.len() {
            return Err(Error::Limit("presentation bodies"));
        }
        if !bodies.windows(2).all(|pair| pair[0].key() < pair[1].key()) {
            return Err(Error::Invalid("presentation order"));
        }
        out.clear();
        self.staged.copy_from_slice(&self.live);
        self.despawn_slots.clear();
        self.retained_slots.clear();
        self.retained_slots.resize(bodies.len(), None);

        // Two-pointer merge over sorted `live_by_key` and sorted `bodies` in O(N).
        let mut li = 0usize;
        let mut bi = 0usize;
        while li < self.live_by_key.len() && bi < bodies.len() {
            let (lkey, lslot) = self.live_by_key[li];
            let bkey = bodies[bi].key();
            match lkey.cmp(&bkey) {
                std::cmp::Ordering::Less => {
                    self.despawn_slots.push(lslot);
                    li += 1;
                }
                std::cmp::Ordering::Equal => {
                    let same_model =
                        self.staged[lslot].is_some_and(|prior| prior.id.model == bodies[bi].model);
                    if same_model {
                        self.retained_slots[bi] = Some(lslot);
                    } else {
                        self.despawn_slots.push(lslot);
                    }
                    li += 1;
                    bi += 1;
                }
                std::cmp::Ordering::Greater => {
                    bi += 1;
                }
            }
        }
        while li < self.live_by_key.len() {
            self.despawn_slots.push(self.live_by_key[li].1);
            li += 1;
        }
        if self.despawn_slots.len() > 1 {
            self.despawn_slots.sort_unstable();
        }
        for &slot in &self.despawn_slots {
            if let Some(prior) = self.staged[slot].take() {
                out.push(Delta::Despawn(prior.id));
            }
        }

        for (cursor, pool) in self.pool_free_cursor.iter_mut().zip(&self.pools) {
            *cursor = pool.start;
        }
        self.staged_by_key.clear();
        self.staged_by_key.reserve(bodies.len());
        for (idx, body) in bodies.iter().enumerate() {
            let existing = self.retained_slots[idx];
            let placed_slot = self.place(body, existing, body.offscreen, out)?;
            self.staged_by_key.push((body.key(), placed_slot));
        }
        out.extend(extra);
        if !out.is_empty() {
            let next = self
                .next
                .checked_add(1)
                .ok_or(Error::Limit("projection sequence"))?;
            accept(Batch {
                epoch: self.epoch,
                sequence: self.next,
                changes: out,
            })?;
            self.next = next;
            std::mem::swap(&mut self.live, &mut self.staged);
            std::mem::swap(&mut self.live_by_key, &mut self.staged_by_key);
            for &(_, global_slot) in &self.live_by_key {
                if let Some(active) = self.live[global_slot] {
                    self.generations[global_slot] = Some(active.id.generation);
                }
            }
        }
        self.last = Some(cut.sequence);
        Ok(Sample::from_q16(cut.fraction))
    }

    fn place<'a>(
        &mut self,
        body: &Body<'a>,
        existing_slot: Option<usize>,
        offscreen_only: bool,
        out: &mut Vec<Delta<'a>>,
    ) -> Result<usize, Error> {
        let model_idx = body.model.get() as usize;
        let pool = self
            .pools
            .get(model_idx)
            .ok_or(Error::Invalid("model pool"))?
            .clone();
        let instance = body.placed();
        if let Some(global_slot) = existing_slot
            && let Some(current) = self.staged[global_slot].as_mut()
        {
            if current.instance != instance {
                out.push(Delta::Keyframe(current.id, instance));
                current.instance = instance;
            }
            if !body.palette.is_empty() {
                out.push(Delta::Palette(current.id, body.palette));
            }
            if current.look != body.look || current.style != body.style {
                if body.style != Style::default() {
                    out.push(Delta::Style(current.id, body.style));
                } else if body.look.is_some() {
                    if current.style != Style::default() {
                        out.push(Delta::Style(current.id, Style::default()));
                    }
                    out.push(Delta::Paint(current.id, body.look));
                } else if current.style != Style::default() {
                    out.push(Delta::Style(current.id, Style::default()));
                } else {
                    out.push(Delta::Paint(current.id, None));
                }
                current.look = body.look;
                current.style = body.style;
            }
            return Ok(global_slot);
        }
        let mut cursor = self.pool_free_cursor[model_idx];
        while cursor < pool.end && self.staged[cursor].is_some() {
            cursor += 1;
        }
        if cursor >= pool.end {
            return Err(Error::Limit("model pool"));
        }
        self.pool_free_cursor[model_idx] = cursor + 1;
        let slot = cursor - pool.start;
        let generation = match self.generations[cursor] {
            None => 0,
            Some(old) => old.checked_add(1).ok_or(Error::Limit("model generation"))?,
        };
        let id = InstanceId {
            model: body.model,
            slot: slot as u32,
            generation,
        };
        self.staged[cursor] = Some(Resident {
            id,
            instance,
            look: body.look,
            style: body.style,
        });
        out.push(Delta::Spawn(id, instance, body.palette));
        if body.style != Style::default() {
            out.push(Delta::Style(id, body.style));
        } else if body.look.is_some() {
            out.push(Delta::Paint(id, body.look));
        }
        if offscreen_only {
            out.push(Delta::Offscreen(id, true));
        }
        Ok(cursor)
    }
}
