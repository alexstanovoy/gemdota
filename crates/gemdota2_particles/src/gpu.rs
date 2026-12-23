//! Buffer contract for a compute evaluator. A [Program] is immutable, built once
//! from the exact stages the CPU visits. Node indices are preorder, preserving
//! repeated references. The same order is used for [State] at the readback seam.
//!
//! All offsets are element indices in the named buffer. All records use 16-byte
//! rows and scalar members, with u64 values split into low then high words. The
//! argument stream stores scalars inline and every aggregate as two header words
//! (tag, length including header) followed by its fields in declaration order.
//! Tags are arity, option presence, or enum index (see [Program::symbols]).
//! This layout is intra-build only. Do not persist it as an asset or wire format.

use crate::{
    ControlPoints, EndCapPhase, Phase, SystemInstance,
    bridge::{Stage, SystemDefinition},
};
use bytemuck::{Pod, Zeroable};
use serde::Serialize;
use std::collections::BTreeMap;

mod words;
pub use words::Error;

pub const ABSENT: u32 = u32::MAX;
fn pair(value: u64) -> [u32; 2] {
    [value as u32, (value >> 32) as u32]
}

#[repr(u32)]
#[derive(Clone, Copy, Debug)]
pub enum StageKind {
    Pre = 0,
    Emit = 1,
    Initialize = 2,
    Operate = 3,
    Force = 4,
    Constraint = 5,
    Render = 6,
}

#[repr(C, align(16))]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub struct System {
    pub parent: u32,
    pub declaration: u32,
    pub group: i32,
    pub end_cap: u32,
    pub delay_us: [u32; 2],
    pub max_step_us: [u32; 2],
    pub particle_base: u32,
    pub capacity: u32,
    pub initial: u32,
    pub defaults: u32,
    pub first_stage: u32,
    pub stage_count: u32,
    pub snapshot: u32,
    pub status: u32,
    pub snapshot_cp: u32,
    pub runnable: u32,
    pub subtree_end: u32,
    pub reserved: u32,
}

#[repr(C, align(16))]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub struct Instruction {
    pub kind: u32,
    pub ordinal: u32,
    /// 0 always, 1 before end cap, 2 during end cap.
    pub phase: u32,
    pub once: u32,
    pub needs: [u32; 2],
    pub gate: u32,
    pub argument: u32,
}

#[derive(Default, Debug)]
pub struct Program {
    pub systems: Vec<System>,
    pub stages: Vec<Instruction>,
    pub words: Vec<u32>,
    pub capacity: u32,
    /// Symbolic enum tags used by this program, keyed by type and variant.
    pub symbols: BTreeMap<String, u32>,
    /// Host metadata. String fields are indices, renderer resources are asset slots.
    pub strings: Vec<String>,
}

impl Program {
    pub fn compile(definition: &SystemDefinition) -> Result<Self, Error> {
        let mut program = Self::default();
        program.node(definition, ABSENT, 0, 0, false)?;
        Ok(program)
    }

    pub fn stages_for(&self, system: &System) -> &[Instruction] {
        &self.stages
            [system.first_stage as usize..(system.first_stage + system.stage_count) as usize]
    }

    /// Fields of a stage's outer aggregate, without the two header words.
    pub fn parameters(&self, stage: &Instruction) -> &[u32] {
        let start = stage.argument as usize;
        &self.words[start + 2..start + self.words[start + 1] as usize]
    }

    pub fn storage_bytes(&self) -> usize {
        self.systems.len() * size_of::<System>()
            + self.stages.len() * size_of::<Instruction>()
            + self.words.len() * 4
    }

    fn node(
        &mut self,
        definition: &SystemDefinition,
        parent: u32,
        declaration: u32,
        delay: u64,
        cap: bool,
    ) -> Result<(), Error> {
        let index = self.systems.len();
        let first = self.stages.len() as u32;
        let defaults = self.argument(&definition.defaults)?;
        let (snapshot_cp, snapshot) = if let Some((cp, points)) = &definition.snapshot {
            (cp.get() as u32, self.argument(points)?)
        } else {
            (ABSENT, ABSENT)
        };
        let status = if let Some(status) = &definition.status {
            self.argument(status)?
        } else {
            ABSENT
        };
        self.list(StageKind::Pre, &definition.pre_emission)?;
        self.list(StageKind::Emit, &definition.emitters)?;
        self.list(StageKind::Initialize, &definition.initializers)?;
        self.list(StageKind::Operate, &definition.operators)?;
        self.list(StageKind::Force, &definition.forces)?;
        self.list(StageKind::Constraint, &definition.constraints)?;
        self.list(StageKind::Render, &definition.renderers)?;
        let capacity = definition.room as u32;
        self.systems.push(System {
            parent,
            declaration,
            group: definition.group,
            end_cap: cap.into(),
            delay_us: pair(delay),
            max_step_us: pair(definition.max_step_us),
            particle_base: self.capacity,
            capacity,
            initial: definition.initial_particles as u32,
            defaults,
            first_stage: first,
            stage_count: self.stages.len() as u32 - first,
            snapshot,
            status,
            snapshot_cp,
            runnable: definition.runnable.into(),
            subtree_end: 0,
            reserved: 0,
        });
        self.capacity += capacity;
        for child in &definition.children {
            self.node(
                &child.definition,
                index as u32,
                child.ordinal as u32,
                crate::sim::micros(child.delay),
                child.end_cap,
            )?;
        }
        self.systems[index].subtree_end = self.systems.len() as u32;
        Ok(())
    }

    fn list<T: Serialize>(&mut self, kind: StageKind, entries: &[Stage<T>]) -> Result<(), Error> {
        for entry in entries {
            let gate = self.argument(&entry.gate)?;
            let argument = self.argument(&entry.function)?;
            self.stages.push(Instruction {
                kind: kind as u32,
                ordinal: entry.ordinal as u32,
                phase: match entry.phase {
                    EndCapPhase::Always => 0,
                    EndCapPhase::BeforeEndCap => 1,
                    EndCapPhase::InEndCap => 2,
                },
                once: entry.once.into(),
                needs: pair(entry.gate.needs.bits()),
                gate,
                argument,
            });
        }
        Ok(())
    }
}

/// Dynamic records for one disclosure. The shader keeps particle slots stable by
/// a birth-ordered exclusive scan. `live` is the dense prefix of the reservation.
#[repr(C, align(16))]
#[derive(Clone, Copy, Debug, Pod, Zeroable, PartialEq)]
pub struct Instance {
    pub seed: [u32; 2],
    pub age_us: [u32; 2],
    pub emitted: [u32; 2],
    pub written: [u32; 2],
    pub phase: u32,
    pub live: u32,
    pub first_cp: u32,
    pub first_particle: u32,
    pub first_emitter: u32,
    pub emitter_count: u32,
    pub end_cap_us: [u32; 2],
}

#[repr(C, align(16))]
#[derive(Clone, Copy, Debug, Pod, Zeroable, PartialEq)]
pub struct Control {
    pub position: [f32; 3],
    pub index: u32,
    pub rotation: [f32; 4],
    pub velocity: [f32; 3],
    pub model: u32,
    pub entity: [u32; 2],
    /// Bit 0 means bound entity. Bit 1 cuts pose interpolation.
    pub flags: u32,
    /// How large the object is drawn against its model, 1 where there is none.
    pub object_scale: f32,
}

impl Control {
    pub fn from_points(points: &ControlPoints) -> impl Iterator<Item = Self> + '_ {
        points.written().indices().map(|cp| {
            let point = &points[cp];
            Self {
                position: point.pos.to_array(),
                index: cp.get() as u32,
                rotation: point.orientation.to_array(),
                velocity: point.entity_velocity.to_array(),
                model: point.model.map_or(0, |id| id.get()),
                entity: point
                    .entity_tag
                    .map_or([0; 2], |id| [id.index, id.generation]),
                flags: u32::from(point.entity_tag.is_some()) | (u32::from(points.is_cut(cp)) << 1),
                object_scale: point.object_scale.unwrap_or(1.),
            }
        })
    }
}

/// Active attributes at the renderer seam. `parent` is all ones when unbound.
#[repr(C, align(16))]
#[derive(Clone, Copy, Debug, Pod, Zeroable, PartialEq)]
pub struct Particle {
    pub id: [u32; 2],
    pub parent: [u32; 2],
    pub position: [f32; 3],
    pub radius: f32,
    pub previous: [f32; 3],
    pub trail_length: f32,
    pub velocity: [f32; 3],
    pub age: f32,
    pub color: [f32; 3],
    pub alpha: f32,
    pub normal: [f32; 3],
    pub alpha2: f32,
    pub rotation: f32,
    pub roll_speed: f32,
    pub yaw: f32,
    pub pitch: f32,
    pub sequence: u32,
    pub second_sequence: u32,
    pub lifetime: f32,
    pub specular: f32,
}

/// Emitter counters have their own persistent rows. The fractional credit is
/// split into two floats for the shader. CPU checkpoint clones retain full precision.
#[repr(C, align(16))]
#[derive(Clone, Copy, Debug, Pod, Zeroable, PartialEq)]
pub struct Emitter {
    pub requested: [u32; 2],
    pub pending: [u32; 2],
    pub credit: [f32; 2],
    pub finished: u32,
    pub reserved: u32,
}

/// Persistent simulation attributes, separate from the rows fetched by the
/// raster pass. A particle and its history compact to the same dense index.
#[repr(C, align(16))]
#[derive(Clone, Copy, Debug, Pod, Zeroable, PartialEq)]
pub struct History {
    pub draw_key: [u32; 2],
    pub birth_us: [u32; 2],
    pub color: [f32; 3],
    pub radius: f32,
    pub alpha: f32,
    pub alpha2: f32,
    pub lifetime: f32,
    pub trail_length: f32,
    pub rotation: f32,
    pub roll_speed: f32,
    pub yaw: f32,
    pub pitch: f32,
    pub specular: f32,
    pub slot: u32,
    pub count: u32,
    pub unfaded_alpha: f32,
    pub bone_local_position: [f32; 3],
    pub bone: u32,
    pub bone_local_normal: [f32; 3],
    pub bone_cp: u32,
    pub snapshot: u32,
    pub snapshot_cp: u32,
    pub normal_offset: f32,
    pub step_time: f32,
    pub scratch: [f32; crate::SCRATCH_FIELDS],
    pub initial_scratch: [f32; crate::SCRATCH_FIELDS],
    pub reserved: [u32; 2],
    pub path_position: [f32; 3],
    pub path_fraction: f32,
    pub glow: [f32; 3],
    pub padding: u32,
}

/// Test/readback state, never a required per-frame upload. Replaying also
/// needs the authorized model/terrain tables and ordered CP sample history.
#[derive(Default, Debug, PartialEq)]
pub struct State {
    pub systems: Vec<Instance>,
    pub controls: Vec<Control>,
    pub particles: Vec<Particle>,
    pub history: Vec<History>,
    pub emitters: Vec<Emitter>,
}

impl State {
    pub fn capture(&mut self, root: &SystemInstance) {
        self.systems.clear();
        self.controls.clear();
        self.particles.clear();
        self.history.clear();
        self.emitters.clear();
        self.node(root);
    }

    fn node(&mut self, instance: &SystemInstance) {
        let points = instance.control_points();
        let p = instance.particles();
        self.systems.push(Instance {
            seed: pair(instance.seed()),
            age_us: pair(instance.age_micros()),
            emitted: pair(p.emitted()),
            written: pair(points.written().bits()),
            phase: match instance.phase() {
                Phase::Pending => 0,
                Phase::Running => 1,
                Phase::Stopped => 2,
                Phase::Draining => 3,
                Phase::EndCap => 4,
                Phase::Dead => 5,
            },
            live: p.len() as u32,
            first_cp: self.controls.len() as u32,
            first_particle: self.particles.len() as u32,
            first_emitter: self.emitters.len() as u32,
            emitter_count: instance.emitters.len() as u32,
            end_cap_us: pair(instance.end_time.unwrap_or(u64::MAX)),
        });
        self.controls.extend(Control::from_points(points));
        self.emitters.extend(instance.emitters.iter().map(|state| {
            let hi = state.credit as f32;
            Emitter {
                requested: pair(state.requested),
                pending: pair(state.pending.unwrap_or(u64::MAX)),
                credit: [hi, (state.credit - f64::from(hi)) as f32],
                finished: state.finished.into(),
                reserved: 0,
            }
        }));
        self.history.extend((0..p.len()).map(|i| History {
            draw_key: pair(p.draw_key[i]),
            birth_us: pair((p.birth[i] * 1_000_000.).round() as u64),
            color: p.start_color[i].to_array(),
            radius: p.start_radius[i],
            alpha: p.start_alpha[i],
            alpha2: p.start_alpha2[i],
            lifetime: p.start_lifetime[i],
            trail_length: p.start_trail_length[i],
            rotation: p.start_rotation[i],
            roll_speed: p.start_rot_speed[i],
            yaw: p.start_yaw[i],
            pitch: p.start_pitch[i],
            specular: p.start_spec_exp[i],
            slot: p.birth_place[i].slot,
            count: p.birth_place[i].count,
            unfaded_alpha: p.unfaded_alpha[i],
            bone_local_position: p.bone_local_pos[i].to_array(),
            bone: p.bone_index[i].map_or(ABSENT, u32::from),
            bone_local_normal: p.bone_local_normal[i].to_array(),
            bone_cp: p.bone_cp[i].map_or(ABSENT, |cp| cp.get() as u32),
            snapshot: p.snapshot_index[i].map_or(ABSENT, |i| i as u32),
            snapshot_cp: p.snapshot_cp[i].map_or(ABSENT, |cp| cp.get() as u32),
            normal_offset: p.normal_offset[i],
            step_time: p.step_time[i],
            scratch: p.scratch[i],
            initial_scratch: p.start_scratch[i],
            reserved: [0; 2],
            path_position: p.path_position[i].to_array(),
            path_fraction: p.path_fraction[i].unwrap_or(-1.),
            glow: p.glow[i].to_array(),
            padding: 0,
        }));
        self.particles
            .extend((0..p.len()).map(|i| Particle::from_pool(p, i)));
        for child in instance.children() {
            self.node(child);
        }
    }
}

#[cfg(feature = "compute")]
pub mod compute;
impl Particle {
    pub(crate) fn from_pool(p: &crate::ParticlePool, i: usize) -> Self {
        Self {
            id: pair(p.id[i]),
            parent: pair(p.parent_index[i].unwrap_or(u64::MAX)),
            position: p.pos[i].to_array(),
            radius: p.radius[i],
            previous: p.prev_pos[i].to_array(),
            trail_length: p.trail_length[i],
            velocity: p.vel[i].to_array(),
            age: p.age[i],
            color: p.color_rgb[i].to_array(),
            alpha: p.alpha[i],
            normal: p.normal[i].to_array(),
            alpha2: p.alpha2[i],
            rotation: p.rotation[i],
            roll_speed: p.rot_speed[i],
            yaw: p.yaw[i],
            pitch: p.pitch[i],
            sequence: p.sequence[i],
            second_sequence: p.second_sequence[i],
            lifetime: p.lifetime[i],
            specular: p.spec_exp[i],
        }
    }
}
