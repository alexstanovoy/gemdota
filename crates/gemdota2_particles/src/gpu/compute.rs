//! Persistent compute evaluator. The shared scheduler samples emitters, CPs,
//! field providers and lifetime predicates. An independent node either runs
//! its complete numerical update on the device or stays on the CPU. The latter
//! includes unknown data dependencies. Feedback rows mirror only those channels
//! needed by the scheduler for queries, child births or CP writes.
//!
//! Call [Evaluator::dispatch] once per presentation sample. Queue submission
//! orders it before the renderer. [Evaluator::output] contains dense
//! [Particle] records in occurrence/preorder/birth order, including non-drawing
//! systems. Select [Span]s with valid bindings and apply the camera and materials
//! separately. Each dispatch invalidates the previous spans.

use super::Particle;
use crate::{
    Action, ControlPoints, CpuParticleSim, EffectId, GameTime, Start, SystemInstance,
    bridge::SystemDefinition,
};
use bytemuck::{Pod, Zeroable};
use std::{collections::BTreeSet, sync::Arc};
use wgpu::{Buffer, BufferUsages as U, Device, Queue};

mod record;
pub(crate) use record::Deferred;

pub struct Launch<'a> {
    pub definition: Arc<SystemDefinition>,
    pub start: Start,
    pub points: &'a ControlPoints,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    EmptyScene,
    Duplicate(EffectId),
    Unknown(EffectId),
    InputCount,
    Reversed(EffectId),
    IntervalTooLong(EffectId),
    Capacity,
    InsufficientBindings,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Stats {
    pub rows: u32,
    pub device_rows: u32,
    /// Device rows that must also expose motion to the host scheduler.
    pub motion_feedback_rows: u32,
    pub motion_feedback_systems: u32,
    pub operations: usize,
    pub device_systems: u32,
    pub upload_bytes: usize,
}

/// Index into one occurrence's compiled preorder, valid until the next dispatch.
/// Renderer gates, resource bindings and visibility are the host's responsibility.
#[derive(Clone, Copy, Debug)]
pub struct Span {
    pub effect: EffectId,
    pub system: u32,
    pub first: u32,
    pub count: u32,
    pub drawable: bool,
    pub device: bool,
    pub motion_feedback: bool,
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Work {
    source: u32,
    first: u32,
    count: u32,
    total: u32,
    color: [f32; 3],
    radius: f32,
    alpha: f32,
    alpha2: f32,
    pad: [u32; 2],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Command {
    kind: u32,
    data: [f32; 7],
}

const _: () = {
    assert!(size_of::<Particle>() == 128);
    assert!(size_of::<Work>() == 48);
    assert!(size_of::<Command>() == 32);
};

#[derive(Default)]
struct Frame {
    seeds: Vec<Particle>,
    work: Vec<Work>,
    commands: Vec<Command>,
    spans: Vec<Span>,
    operations: usize,
}

impl Frame {
    fn clear(&mut self) {
        self.seeds.clear();
        self.work.clear();
        self.commands.clear();
        self.spans.clear();
        self.operations = 0;
    }
    fn upload(&mut self, row: Particle) -> u32 {
        let source = 0x8000_0000 | self.seeds.len() as u32;
        self.seeds.push(row);
        source
    }
    fn append(&mut self, effect: EffectId, base: usize, node: &mut SystemInstance) {
        let first = self.work.len() as u32;
        self.spans.push(Span {
            effect,
            system: (self.spans.len() - base) as u32,
            first,
            count: node.pool.len() as u32,
            drawable: node.drawable(),
            device: node.deferred.is_some(),
            motion_feedback: node.deferred.as_ref().is_some_and(|d| d.feedback.motion),
        });
        if let Some(deferred) = &mut node.deferred {
            deferred.append(&node.pool, self);
        } else {
            for i in 0..node.pool.len() {
                let source = self.upload(Particle::from_pool(&node.pool, i));
                self.work.push(Work {
                    source,
                    ..Work::zeroed()
                });
            }
        }
        for child in &mut node.children {
            self.append(effect, base, child);
        }
    }

    fn stats(&self) -> Stats {
        let mut stats = Stats {
            rows: self.work.len() as u32,
            operations: self.operations,
            upload_bytes: self.work.len() * size_of::<Work>()
                + self.commands.len() * size_of::<Command>()
                + self.seeds.len() * size_of::<Particle>(),
            ..Stats::default()
        };
        for span in &self.spans {
            if span.device {
                stats.device_rows += span.count;
                stats.device_systems += 1;
                if span.motion_feedback {
                    stats.motion_feedback_rows += span.count;
                    stats.motion_feedback_systems += 1;
                }
            }
        }
        stats
    }
}

/// End markers for host profiling. The caller supplies the timer.
#[derive(Debug, Clone, Copy)]
pub enum Phase {
    Simulate,
    Pack,
    Upload,
    Submit,
}

pub struct Evaluator {
    effects: Vec<CpuParticleSim>,
    frame: Frame,
    pipeline: wgpu::ComputePipeline,
    device: Device,
    queue: Queue,
    buffers: Buffers,
    bind: [wgpu::BindGroup; 2],
    current: usize,
    row_capacity: usize,
    max_rows: usize,
    command_budget: usize,
    max_bytes: Option<u64>,
    per_step: Vec<(usize, usize)>,
    pending_launch: Vec<bool>,
}

const INITIAL_EMPTY_ROWS: usize = 256;
const INITIAL_EMPTY_COMMANDS: usize = 256;

fn capacity(def: &SystemDefinition) -> usize {
    def.children.iter().fold(def.max_particles, |n, c| {
        n.saturating_add(capacity(&c.definition))
    })
}

pub fn create_pipeline(device: &Device) -> wgpu::ComputePipeline {
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("particle operator evaluator"),
        source: wgpu::ShaderSource::Wgsl(include_str!("compute/evaluate.wgsl").into()),
    });
    device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
        label: Some("particle operators"),
        layout: None,
        module: &module,
        entry_point: Some("evaluate"),
        compilation_options: wgpu::PipelineCompilationOptions {
            constants: &[(
                "exact",
                if cfg!(feature = "deterministic-render") {
                    1.
                } else {
                    0.
                },
            )],
            ..Default::default()
        },
        cache: None,
    })
}

fn device_caps(device: &Device) -> Result<(usize, usize), Error> {
    let limits = device.limits();
    if limits.max_storage_buffers_per_shader_stage < 6 {
        return Err(Error::InsufficientBindings);
    }
    let max_bytes = limits
        .max_storage_buffer_binding_size
        .min(limits.max_buffer_size);
    let max_rows_by_bytes = (max_bytes / size_of::<Particle>() as u64) as usize;
    let max_rows_by_workgroups =
        (limits.max_compute_workgroups_per_dimension as usize).saturating_mul(64);
    let max_rows = max_rows_by_bytes
        .min(max_rows_by_workgroups)
        .min(0x7fff_ffff);
    let command_budget = (max_bytes / size_of::<Command>() as u64) as usize;
    Ok((max_rows, command_budget))
}

fn projected_buffer_bytes(rows: usize, commands: usize) -> u64 {
    let row_bytes = (size_of::<Particle>() * 3 + size_of::<Work>() + size_of::<f32>() * 2) as u64;
    (rows as u64)
        .saturating_mul(row_bytes)
        .saturating_add((commands as u64).saturating_mul(size_of::<Command>() as u64))
}

impl Evaluator {
    /// Minimum GPU storage bytes needed to initialize an empty `Evaluator` on `device`.
    pub fn initial_empty_bytes(device: &Device) -> Result<u64, Error> {
        let (max_rows, command_budget) = device_caps(device)?;
        let rows = INITIAL_EMPTY_ROWS.min(max_rows).max(1);
        let reserve = INITIAL_EMPTY_COMMANDS.min(command_budget).max(1);
        Ok(projected_buffer_bytes(rows, reserve))
    }

    /// Allocate an empty persistent GPU particle evaluator using a precompiled `evaluate.wgsl`
    /// pipeline (shared via `RenderDevice`), avoiding redundant per-scene shader compilation.
    pub fn empty_with_pipeline(
        device: &Device,
        queue: &Queue,
        pipeline: wgpu::ComputePipeline,
    ) -> Result<Self, Error> {
        let (max_rows, command_budget) = device_caps(device)?;
        let rows = INITIAL_EMPTY_ROWS.min(max_rows).max(1);
        let reserve = INITIAL_EMPTY_COMMANDS.min(command_budget).max(1);
        let buffers = Buffers::new(device, rows, reserve);
        let bind = buffers.bind(device, &pipeline);
        let frame = Frame {
            work: Vec::with_capacity(rows),
            seeds: Vec::with_capacity(rows),
            commands: Vec::with_capacity(reserve),
            ..Frame::default()
        };
        Ok(Self {
            device: device.clone(),
            queue: queue.clone(),
            buffers,
            pipeline,
            bind,
            effects: Vec::new(),
            current: 0,
            row_capacity: rows,
            max_rows,
            command_budget,
            max_bytes: None,
            per_step: Vec::new(),
            pending_launch: Vec::new(),
            frame,
        })
    }

    /// Allocate an empty persistent GPU particle evaluator that compiles `evaluate.wgsl`
    /// once and supports dynamic `spawn`/`retire` without rebuilding pipelines.
    pub fn empty(device: &Device, queue: &Queue) -> Result<Self, Error> {
        let pipeline = create_pipeline(device);
        Self::empty_with_pipeline(device, queue, pipeline)
    }

    /// Set a strict byte ceiling for this evaluator's GPU storage buffers.
    pub fn set_max_bytes(&mut self, limit: u64) {
        self.max_bytes = Some(limit);
    }

    pub fn new(device: &Device, queue: &Queue, launches: &[Launch<'_>]) -> Result<Self, Error> {
        let (max_rows, command_budget) = device_caps(device)?;
        let mut ids = BTreeSet::new();
        let mut rows = 0usize;
        for launch in launches {
            if !ids.insert(launch.start.id) {
                return Err(Error::Duplicate(launch.start.id));
            }
            rows = rows.saturating_add(capacity(&launch.definition));
        }
        if rows == 0 {
            return Err(Error::EmptyScene);
        }
        if rows > max_rows {
            return Err(Error::Capacity);
        }
        let per_step: Vec<_> = launches
            .iter()
            .map(|l| Deferred::max_commands(&l.definition))
            .collect();
        let reserve = per_step.iter().fold(0usize, |sum, (a, b)| {
            sum.saturating_add(*a).saturating_add(*b)
        });
        if reserve > command_budget {
            return Err(Error::Capacity);
        }
        let effects = launches
            .iter()
            .map(|launch| {
                CpuParticleSim::start(
                    launch.definition.clone(),
                    launch.start,
                    launch.points,
                    Deferred::configure,
                )
            })
            .collect();
        let pipeline = create_pipeline(device);
        let buffers = Buffers::new(device, rows, reserve.max(1));
        let bind = buffers.bind(device, &pipeline);
        let frame = Frame {
            work: Vec::with_capacity(rows),
            seeds: Vec::with_capacity(rows),
            commands: Vec::with_capacity(reserve),
            ..Frame::default()
        };
        Ok(Self {
            device: device.clone(),
            queue: queue.clone(),
            buffers,
            pipeline,
            bind,
            effects,
            current: 0,
            row_capacity: rows,
            max_rows,
            command_budget,
            max_bytes: None,
            per_step,
            pending_launch: vec![true; launches.len()],
            frame,
        })
    }

    /// Dynamically launch a new effect without discarding already-running GPU particle state.
    pub fn spawn(&mut self, launch: Launch<'_>) -> Result<(), Error> {
        if self.effects.iter().any(|e| e.id() == launch.start.id) {
            return Err(Error::Duplicate(launch.start.id));
        }
        let added_rows = capacity(&launch.definition);
        if added_rows == 0 {
            return Err(Error::EmptyScene);
        }
        let existing_rows: usize = self.effects.iter().fold(0usize, |sum, e| {
            sum.saturating_add(capacity(e.root().definition()))
        });
        let needed_rows = existing_rows.saturating_add(added_rows);
        if needed_rows > self.max_rows {
            return Err(Error::Capacity);
        }
        let step_budget = Deferred::max_commands(&launch.definition);
        let total_reserve = self
            .per_step
            .iter()
            .chain(std::iter::once(&step_budget))
            .fold(0usize, |sum, (a, b)| {
                sum.saturating_add(*a).saturating_add(*b)
            });
        if total_reserve > self.command_budget {
            return Err(Error::Capacity);
        }
        if needed_rows > self.row_capacity {
            let new_rows = needed_rows
                .next_power_of_two()
                .min(self.max_rows)
                .max(needed_rows);
            let cmd_cap = (self.buffers.commands.size() / size_of::<Command>() as u64) as usize;
            let new_cmds = total_reserve.max(cmd_cap).max(1).min(self.command_budget);
            if self
                .max_bytes
                .is_some_and(|cap| projected_buffer_bytes(new_rows, new_cmds) > cap)
            {
                return Err(Error::Capacity);
            }
            let new_buffers = Buffers::new(&self.device, new_rows, new_cmds);
            if !self.effects.is_empty() {
                let old_cap = self.row_capacity;
                let mut encoder =
                    self.device
                        .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                            label: Some("particle evaluator grow"),
                        });
                encoder.copy_buffer_to_buffer(
                    &self.buffers.particles[self.current],
                    0,
                    &new_buffers.particles[self.current],
                    0,
                    (old_cap * size_of::<Particle>()) as u64,
                );
                encoder.copy_buffer_to_buffer(
                    &self.buffers.raw_alpha,
                    (self.current * old_cap * size_of::<f32>()) as u64,
                    &new_buffers.raw_alpha,
                    (self.current * new_rows * size_of::<f32>()) as u64,
                    (old_cap * size_of::<f32>()) as u64,
                );
                self.queue.submit([encoder.finish()]);
            }
            self.buffers = new_buffers;
            self.bind = self.buffers.bind(&self.device, &self.pipeline);
            self.row_capacity = new_rows;
        }
        self.effects.push(CpuParticleSim::start(
            launch.definition,
            launch.start,
            launch.points,
            Deferred::configure,
        ));
        self.per_step.push(step_budget);
        self.pending_launch.push(true);
        Ok(())
    }

    /// Retire one effect by ID while keeping all remaining effects' live GPU particle slots intact.
    pub fn retire(&mut self, id: EffectId) -> bool {
        let Some(pos) = self.effects.iter().position(|e| e.id() == id) else {
            return false;
        };
        self.effects.remove(pos);
        self.per_step.remove(pos);
        self.pending_launch.remove(pos);
        true
    }

    /// Clear all active effects while retaining compiled pipelines and allocated GPU buffers.
    pub fn clear(&mut self) {
        self.effects.clear();
        self.per_step.clear();
        self.pending_launch.clear();
        self.frame.clear();
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.effects.is_empty()
    }

    pub fn effect_ids(&self) -> impl Iterator<Item = EffectId> + '_ {
        self.effects.iter().map(CpuParticleSim::id)
    }

    /// Effect IDs whose authored lifecycle has reached `Phase::Dead`.
    #[must_use]
    pub fn finished_effects(&self) -> Vec<EffectId> {
        self.effects
            .iter()
            .filter(|e| !e.is_alive())
            .map(CpuParticleSim::id)
            .collect()
    }

    pub fn output(&self) -> &Buffer {
        &self.buffers.particles[self.current]
    }
    pub fn spans(&self) -> &[Span] {
        &self.frame.spans
    }
    pub fn storage_bytes(&self) -> u64 {
        self.buffers.bytes()
    }
    pub fn max_buffer_bytes(&self) -> u64 {
        self.buffers.max_buffer_bytes()
    }

    /// `points` is in launch order. Lifecycle actions are applied in order at
    /// `at`. No wait or device readback occurs on this path.
    pub fn dispatch(
        &mut self,
        at: GameTime,
        points: &[ControlPoints],
        actions: &[(EffectId, Action)],
        timestamps: Option<wgpu::ComputePassTimestampWrites<'_>>,
    ) -> Result<Stats, Error> {
        self.dispatch_profiled(at, points, actions, timestamps, |_| {})
    }

    /// Same command stream as dispatch, with one marker after each host phase.
    pub fn dispatch_profiled(
        &mut self,
        at: GameTime,
        points: &[ControlPoints],
        actions: &[(EffectId, Action)],
        timestamps: Option<wgpu::ComputePassTimestampWrites<'_>>,
        mut mark: impl FnMut(Phase),
    ) -> Result<Stats, Error> {
        self.validate(at, points, actions)?;
        self.pending_launch.fill(false);
        if self.effects.is_empty() {
            self.frame.clear();
            return Ok(Stats::default());
        }
        for (effect, sample) in self.effects.iter_mut().zip(points) {
            effect.advance(at, sample).expect("validated time interval");
        }
        for &(id, action) in actions {
            self.effects
                .iter_mut()
                .find(|effect| effect.id() == id)
                .expect("validated id")
                .apply(action);
        }
        mark(Phase::Simulate);
        self.frame.clear();
        for effect in &mut self.effects {
            self.frame
                .append(effect.id(), self.frame.spans.len(), &mut effect.root);
        }
        let stats = self.frame.stats();
        mark(Phase::Pack);
        if stats.rows == 0 {
            return Ok(stats);
        }
        // Row capacity is limited to 31 bits. The top bit selects the
        // current half of the parallel unfaded-alpha array.
        self.frame.work[0].total = stats.rows | ((self.current as u32) << 31);
        let count = self.frame.commands.len();
        assert!(count <= self.command_budget, "validated command budget");
        if count as u64 * size_of::<Command>() as u64 > self.buffers.commands.size() {
            let capacity = count.next_power_of_two().min(self.command_budget);
            let next_bytes = self
                .buffers
                .bytes()
                .saturating_sub(self.buffers.commands.size())
                .saturating_add((capacity as u64).saturating_mul(size_of::<Command>() as u64));
            if self.max_bytes.is_some_and(|cap| next_bytes > cap) {
                return Err(Error::Capacity);
            }
            self.buffers.commands =
                allocate::<Command>(&self.device, "particle commands", capacity);
            self.bind = self.buffers.bind(&self.device, &self.pipeline);
        }
        self.buffers.upload(&self.queue, &self.frame);
        mark(Phase::Upload);
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("particle step"),
            });
        {
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("particle update"),
                timestamp_writes: timestamps,
            });
            pass.set_pipeline(&self.pipeline);
            pass.set_bind_group(0, &self.bind[self.current], &[]);
            pass.dispatch_workgroups(stats.rows.div_ceil(64), 1, 1);
        }
        self.queue.submit([encoder.finish()]);
        self.current = 1 - self.current;
        mark(Phase::Submit);
        Ok(stats)
    }

    fn validate(
        &self,
        at: GameTime,
        points: &[ControlPoints],
        actions: &[(EffectId, Action)],
    ) -> Result<(), Error> {
        if points.len() != self.effects.len() {
            return Err(Error::InputCount);
        }
        let mut available = self.command_budget;
        for ((effect, limit), &pending) in self
            .effects
            .iter()
            .zip(&self.per_step)
            .zip(&self.pending_launch)
        {
            if at < effect.at() {
                return Err(Error::Reversed(effect.id()));
            }
            let steps = at
                .micros()
                .abs_diff(effect.at().micros())
                .div_ceil(effect.step_limit);
            if steps > 4096 {
                return Err(Error::IntervalTooLong(effect.id()));
            }
            let n = steps as usize + usize::from(pending);
            let required = limit
                .0
                .saturating_add(limit.1.saturating_mul(n))
                .saturating_mul(n);
            available = available
                .checked_sub(required)
                .ok_or(Error::IntervalTooLong(effect.id()))?;
        }
        for &(id, _) in actions {
            if !self.effects.iter().any(|e| e.id() == id) {
                return Err(Error::Unknown(id));
            }
        }
        Ok(())
    }
}

fn allocate<T>(device: &Device, label: &str, capacity: usize) -> Buffer {
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some(label),
        size: capacity as u64 * size_of::<T>() as u64,
        usage: U::STORAGE | U::COPY_DST | U::COPY_SRC,
        mapped_at_creation: false,
    })
}

struct Buffers {
    particles: [Buffer; 2],
    seeds: Buffer,
    work: Buffer,
    commands: Buffer,
    raw_alpha: Buffer,
}

impl Buffers {
    fn new(device: &Device, rows: usize, commands: usize) -> Self {
        Self {
            particles: std::array::from_fn(|_| allocate::<Particle>(device, "particle rows", rows)),
            seeds: allocate::<Particle>(device, "particle births", rows),
            work: allocate::<Work>(device, "particle indices", rows),
            raw_alpha: allocate::<f32>(device, "particle unfaded alpha", 2 * rows),
            commands: allocate::<Command>(device, "particle commands", commands),
        }
    }
    fn bytes(&self) -> u64 {
        self.particles[0].size() * 2
            + self.seeds.size()
            + self.work.size()
            + self.commands.size()
            + self.raw_alpha.size()
    }
    fn max_buffer_bytes(&self) -> u64 {
        [
            self.particles[0].size(),
            self.seeds.size(),
            self.work.size(),
            self.commands.size(),
            self.raw_alpha.size(),
        ]
        .into_iter()
        .max()
        .unwrap_or(0)
    }
    fn bind(&self, device: &Device, pipeline: &wgpu::ComputePipeline) -> [wgpu::BindGroup; 2] {
        let layout = pipeline.get_bind_group_layout(0);
        std::array::from_fn(|i| {
            let buffers = [
                &self.particles[i],
                &self.seeds,
                &self.work,
                &self.commands,
                &self.particles[1 - i],
                &self.raw_alpha,
            ];
            let entries = std::array::from_fn::<_, 6, _>(|binding| wgpu::BindGroupEntry {
                binding: binding as u32,
                resource: buffers[binding].as_entire_binding(),
            });
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("particle ping pong"),
                layout: &layout,
                entries: &entries,
            })
        })
    }
    fn upload(&self, queue: &Queue, frame: &Frame) {
        for (buffer, bytes) in [
            (&self.seeds, bytemuck::cast_slice(&frame.seeds)),
            (&self.work, bytemuck::cast_slice(&frame.work)),
            (&self.commands, bytemuck::cast_slice(&frame.commands)),
        ] {
            if !bytes.is_empty() {
                queue.write_buffer(buffer, 0, bytes);
            }
        }
    }
}
