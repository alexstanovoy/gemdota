//! Resolve the active graph at event time. Only time-dependent operations remain
//! in the GPU program. Every instruction operates on one joint at a time.
use super::*;
use crate::{Phase, PoseInputs, Segment, Slot, Source, Weight};

// Four words per instruction. Opcode, destination, source and clock share word 0.
const COPY: u32 = 0;
const FETCH: u32 = 1;
const APPLY: u32 = 2;
const MIX: u32 = 3;
const BASE: usize = 0;
const BIND: usize = 1;
const IDENTITY: usize = 2;
const ARM: usize = 3;
const ACCUM: usize = 4;
const TEMP: usize = 5;

#[derive(Default)]
pub(super) struct Program {
    clocks: Vec<[u32; 16]>,
    ops: Vec<[u32; 4]>,
    suppression: Vec<[u32; 2]>,
}

struct Lower<'a, 'rig> {
    p: &'a mut Program,
    rig: &'a mut Rig<'rig>,
    assets: &'a mut Vec<u32>,
    drivers: &'a PoseInputs,
}

impl Program {
    pub fn write(
        &mut self,
        instance: Instance<'_, '_>,
        rig: &mut Rig<'_>,
        assets: &mut Vec<u32>,
        state: &mut Vec<u32>,
    ) -> Result<(), Error> {
        self.clocks.clear();
        self.ops.clear();
        self.suppression.clear();
        let animator = instance.animator;
        let mut lower = Lower {
            p: self,
            rig,
            assets,
            drivers: animator.drivers(),
        };
        for slot in Slot::all() {
            let segments = animator.segments(slot);
            if segments.is_empty() {
                continue;
            }
            let multi = segments.len() > 1;
            if lower.p.clocks.len() + 1 + segments.len() > MAX_CLOCKS {
                return Err(Error::Capacity);
            }
            let slot_id = lower.p.clocks.len();
            let mut header = [0; 16];
            header[1] = segments.len() as u32;
            lower.p.clocks.push(header);
            for segment in segments {
                lower.p.arm(animator, segment);
            }
            for (i, segment) in segments.iter().enumerate() {
                let clock = slot_id + i + 1;
                let output = if multi { ARM } else { BASE };
                if multi {
                    lower.p.copy(ARM, BASE)?
                }
                lower.apply(Source::Sequence(segment.sequence), output, TEMP, clock)?;
                if multi {
                    lower
                        .p
                        .emit([MIX, ACCUM as u32, ARM as u32, clock as u32], [1, 0, 0])?
                }
            }
            if multi {
                lower
                    .p
                    .emit([MIX, BASE as u32, ACCUM as u32, slot_id as u32], [0, 0, 0])?
            }
        }
        let time = animator.suspended_at().map_or(0, |t| t.0);
        let bones = rig.graph.bind_pose().len();
        let end = state.len()
            + 8
            + self.clocks.len() * 16
            + self.ops.len() * 4
            + self.suppression.len() * 2;
        if end > PAGE_WORDS {
            return Err(Error::Capacity);
        }
        state.extend([
            rig.bones,
            bones as u32,
            instance.palette.0,
            self.clocks.len() as u32,
            self.ops.len() as u32,
            u32::from(animator.suspended_at().is_some()),
            time as u32,
            (time >> 32) as u32,
        ]);
        state.extend_from_slice(self.clocks.as_flattened());
        state.extend_from_slice(self.ops.as_flattened());
        state.extend_from_slice(self.suppression.as_flattened());
        Ok(())
    }

    fn arm(&mut self, animator: &Animator<'_>, segment: &Segment) {
        let timing = segment.timing;
        let age = timing.age.bits();
        let fade = segment.fade;
        let slot = segment.handle.slot();
        let first = self.suppression.len();
        if fade.to == Weight::ONE {
            self.suppression.extend(animator.suppression(slot))
        }
        let flags = 1
            | u32::from(segment.looping) << 1
            | u32::from(slot != Slot::Base) << 2
            | u32::from(segment.phase == Phase::Constant) << 3;
        self.clocks.push([
            flags,
            timing.at.0 as u32,
            (timing.at.0 >> 32) as u32,
            age as u32,
            (age >> 32) as u32,
            timing.rate.clip,
            timing.rate.game.get(),
            segment.duration.0,
            fade.start.0 as u32,
            (fade.start.0 >> 32) as u32,
            fade.duration.0,
            fade.from.bits(),
            fade.to.bits(),
            segment.fade_out.0,
            first as u32,
            (self.suppression.len() - first) as u32,
        ]);
    }

    fn copy(&mut self, dst: usize, src: usize) -> Result<(), Error> {
        self.emit([COPY, dst as u32, src as u32, 0], [0; 3])
    }

    fn emit(
        &mut self,
        [code, dst, src, clock]: [u32; 4],
        [x, y, z]: [u32; 3],
    ) -> Result<(), Error> {
        if self.ops.len() >= MAX_OPS || dst as usize >= REGISTERS || src as usize >= REGISTERS {
            return Err(Error::Capacity);
        }
        self.ops
            .push([code | (dst << 8) | (src << 16) | (clock << 24), x, y, z]);
        Ok(())
    }
}

impl Lower<'_, '_> {
    fn apply(
        &mut self,
        source: Source,
        dst: usize,
        temp: usize,
        clock: usize,
    ) -> Result<(), Error> {
        let out = [APPLY, dst as u32, temp as u32, clock as u32];
        let graph = self.rig.graph;
        let id = match source {
            Source::Sequence(id) => id,
            Source::Clip(id) => {
                let flags = graph.clip(id).ok_or(Error::Range)?.flags;
                let delta = flags.additive || flags.delta;
                let base = if delta { IDENTITY } else { dst };
                let clip = self.rig.clip(id, self.assets)?;
                self.p.emit(
                    [FETCH, temp as u32, base as u32, clock as u32],
                    [clip, 65536, 0],
                )?;
                return self.p.emit(out, [0, u32::from(delta), 0]);
            }
        };
        let seq = graph.sequence(id).ok_or(Error::Range)?;
        // A world-space mask needs its parent pose before blending. Reject this batch
        // for CPU evaluation instead of silently changing it to a local-space mask.
        if seq.flags.worldspace {
            return Err(Error::Unsupported);
        }
        let delta = seq.flags.delta;
        let base = if delta {
            IDENTITY
        } else if seq.bind_pose {
            BIND
        } else {
            dst
        };
        let mut total = 0;
        for sample in seq.grid.samples(self.drivers) {
            total += u64::from(sample.weight.bits());
            let w = Weight::ratio(u64::from(sample.weight.bits()), total).bits();
            match sample.source {
                Source::Clip(id) => {
                    let clip = self.rig.clip(id, self.assets)?;
                    self.p.emit(
                        [FETCH, temp as u32, base as u32, clock as u32],
                        [clip, w, 0],
                    )?;
                }
                Source::Sequence(_) => {
                    self.p.copy(temp + 1, base)?;
                    self.apply(sample.source, temp + 1, temp + 2, clock)?;
                    self.p.emit(
                        [MIX, temp as u32, (temp + 1) as u32, clock as u32],
                        [2, w, 0],
                    )?;
                }
            }
        }
        if total == 0 {
            self.p.copy(temp, base)?
        }
        for l in seq.layers.iter().filter(|l| l.local) {
            self.layer(l, temp, temp + 1, clock)?
        }
        let mask = seq.mask.map_or(0, |i| self.rig.masks[i.index()]);
        self.p.emit(out, [mask, u32::from(delta), 0])?;
        for l in seq.layers.iter().filter(|l| !l.local) {
            self.layer(l, dst, temp, clock)?
        }
        Ok(())
    }

    fn layer(
        &mut self,
        layer: &crate::Layer,
        dst: usize,
        temp: usize,
        parent: usize,
    ) -> Result<(), Error> {
        let [a, b, c, d] = layer.envelope.0.map(|x| x.0);
        let mut clock = parent;
        if layer.local || a != d {
            if self.p.clocks.len() >= MAX_CLOCKS {
                return Err(Error::Capacity);
            }
            clock = self.p.clocks.len();
            let mut row = [0; 16];
            row[0] = 16;
            row[1] = parent as u32;
            row[2] = u32::from(layer.local);
            row[3] = 65536;
            if let Some(parameter) = layer.parameter {
                row[3] = layer
                    .envelope
                    .sample(crate::Cycle::ZERO, self.drivers.get(parameter))
                    .0
                    .bits();
            } else if a != d {
                if a < 0 || d - a >= 65536 {
                    return Err(Error::Unsupported);
                }
                row[4..8].copy_from_slice(&[a as u32, b as u32, c as u32, d as u32]);
            }
            self.p.clocks.push(row);
        }
        self.apply(layer.target, dst, temp, clock)
    }
}
