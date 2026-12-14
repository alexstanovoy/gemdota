//! Map authorized presented bodies to model pools. Receipt order and the
//! renderer's submission sequence are distinct when multiple frames sample a cut.
use crate::{Batch, Bone, Delta, Epoch, Error, Instance, InstanceId, ModelId, Sample, Scene};
use gemdota2_gpu_types::{FrameHeader, InstanceKey, Transform};

/// One resolved model of a visible entity. The asset resolver supplies the
/// elevation, scale, rotation, radius and tint. The engine owns XY and yaw.
#[derive(Clone, Copy)]
pub struct Body<'a> {
    pub key: InstanceKey,
    pub part: u32,
    pub model: ModelId,
    pub bracket: [Transform; 2],
    pub instance: Instance,
    pub palette: &'a [Bone],
}

type Key = (InstanceKey, u32);
impl Body<'_> {
    fn key(&self) -> Key {
        (self.key, self.part)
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
    key: Key,
    id: InstanceId,
    instance: Instance,
}

pub struct Projection {
    epoch: Epoch,
    next: u64,
    last: Option<u64>,
    pools: Vec<std::ops::Range<usize>>,
    live: Vec<Option<Resident>>,
    staged: Vec<Option<Resident>>,
    generations: Vec<Option<u32>>,
}

impl Projection {
    pub fn new(scene: &Scene<'_>, limits: &wgpu::Limits) -> Result<Self, Error> {
        let caps = crate::device::Limits::from_wgpu(limits);
        let mut size = 0usize;
        let mut pools = Vec::new();
        let mut live = Vec::new();
        for model in scene.models {
            let end = size
                .checked_add(model.capacity as usize)
                .ok_or(Error::Limit("projection slots"))?;
            crate::geometry::bounded::<crate::gpu::GpuSlot>(
                end as u64,
                caps.storage_cap(),
                "projection slots",
            )?;
            pools.push(size..end);
            size = end;
        }
        live.try_reserve_exact(size)
            .map_err(|_| Error::Limit("projection slots"))?;
        live.resize(size, None);
        Ok(Self {
            epoch: scene.epoch,
            next: scene.first_sequence,
            last: None,
            pools,
            staged: live.clone(),
            live,
            generations: vec![None; size],
        })
    }

    /// Re-anchor projection to a new viewer epoch and sequence without rebuilding GPU geometry.
    /// Clears all live instance tracking so the next `publish_with` spawns fresh instances.
    pub fn rebase(&mut self, epoch: Epoch, first_sequence: u64) {
        self.epoch = epoch;
        self.next = first_sequence;
        self.last = None;
        self.live.fill(None);
        self.staged.fill(None);
        self.generations.fill(None);
    }

    /// Return all currently live `InstanceId`s belonging to `key` (base model + wearables),
    /// sorted deterministically by `part`.
    #[must_use]
    pub fn instance_ids_for_key(&self, key: InstanceKey) -> Vec<InstanceId> {
        let mut found: Vec<(u32, InstanceId)> = self
            .live
            .iter()
            .flatten()
            .filter(|r| r.key.0 == key)
            .map(|r| (r.key.1, r.id))
            .collect();
        found.sort_by_key(|&(part, _)| part);
        found.into_iter().map(|(_, id)| id).collect()
    }

    /// Supply all currently visible parts in (entity, part) order and the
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
        for slot in &mut self.staged {
            let Some(prior) = *slot else { continue };
            let retained = bodies
                .binary_search_by_key(&prior.key, Body::key)
                .is_ok_and(|i| bodies[i].model == prior.id.model);
            if !retained {
                out.push(Delta::Despawn(prior.id));
                *slot = None;
            }
        }
        for body in bodies {
            self.place(body, out)?;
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
            for (generation, resident) in self.generations.iter_mut().zip(&self.live) {
                if let Some(active) = resident {
                    *generation = Some(active.id.generation);
                }
            }
        }
        self.last = Some(cut.sequence);
        Ok(Sample::from_q16(cut.fraction))
    }

    fn place<'a>(&mut self, body: &Body<'a>, out: &mut Vec<Delta<'a>>) -> Result<(), Error> {
        let pool = self
            .pools
            .get(body.model.get() as usize)
            .ok_or(Error::Invalid("model pool"))?
            .clone();
        let instance = body.placed();
        let key = body.key();
        let slots = &mut self.staged[pool.clone()];
        if let Some(current) = slots.iter_mut().flatten().find(|r| r.key == key) {
            if current.instance != instance {
                out.push(Delta::Keyframe(current.id, instance));
                current.instance = instance;
            }
            if !body.palette.is_empty() {
                out.push(Delta::Palette(current.id, body.palette));
            }
            return Ok(());
        }
        let slot = slots
            .iter()
            .position(Option::is_none)
            .ok_or(Error::Limit("model pool"))?;
        let generation = match self.generations[pool.start + slot] {
            None => 0,
            Some(old) => old.checked_add(1).ok_or(Error::Limit("model generation"))?,
        };
        let id = InstanceId {
            model: body.model,
            slot: slot as u32,
            generation,
        };
        slots[slot] = Some(Resident { key, id, instance });
        out.push(Delta::Spawn(id, instance, body.palette));
        Ok(())
    }
}
