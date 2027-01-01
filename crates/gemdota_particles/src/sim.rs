//! Render-side state. Only the signed game timestamp advances the evaluator.
//! Clone a simulation at a checkpoint and replay the same ordered suffix to seek.

use crate::{
    Quat, Vec3,
    bridge::{Stage, SystemDefinition, Update},
    cp::*,
    emit::{Batch, EmitterState, EventSource, Mode},
    events::ParticleEvent,
    geometry::Constraint,
    math::particle_random,
    ops::*,
    pool::{Particle, ParticlePool},
    repulsion::Looks,
    scalar::{Place, ScalarContext},
};
use std::{collections::BTreeMap, sync::Arc};

pub use gemdota_gpu_types::effects::{EffectId, GameTime, Start};

/// Projected entity identity. Generation changes invalidate pose history.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EntityId {
    pub index: u32,
    pub generation: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    /// Stop ordinary births without entering the end-cap phase.
    StopEmission,
    /// Stop births and retire after the remaining live particles expire.
    Drain,
    /// Stop ordinary births and run the authored end-cap operators and children.
    EndCap,
    /// Remove this occurrence including pending children immediately.
    Destroy,
    /// Drop the caller's hold. Does not stop continuous emitters.
    Release,
    Freeze(bool),
}

/// What happens to an effect, and when.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cue {
    pub effect: EffectId,
    pub action: Action,
    pub at: GameTime,
}

/// The step build 7029 takes a system's first one to follow, in microseconds.
const STEP_BEFORE_THE_FIRST: u64 = 50_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AdvanceError {
    TimeReversed,
    /// Restore a checkpoint or supply shorter intervals. Time is never clamped.
    TooManySubsteps,
}

#[derive(Clone)]
pub struct CpuParticleSim {
    id: EffectId,
    at: GameTime,
    frozen: bool,
    pub(crate) step_limit: u64,
    pub(crate) root: SystemInstance,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Pending,
    Running,
    Stopped,
    Draining,
    EndCap,
    Dead,
}

#[derive(Clone)]
pub struct SystemInstance {
    definition: Arc<SystemDefinition>,
    pub(crate) pool: ParticlePool,
    points: Box<ControlPoints>,
    seed: u64,
    elapsed: u64,
    /// How long the step before took.
    previous_step: u64,
    pub(crate) end_time: Option<u64>,
    /// When its emitters last began, which a restart does anew.
    emitting_since: u64,
    /// When each function that restarts it last did, and how often it has.
    restarts: BTreeMap<usize, (u64, u64)>,
    /// How long the links of a rope were at the start, for each function that keeps them so.
    links: BTreeMap<usize, Option<f32>>,
    phase: Phase,
    held: bool,
    /// Whether it is, or is below, a child that waits for the end of its parent. The end is all it
    /// ever sees: it is in its end cap from its birth, and counts it from there.
    begins_at_the_end: bool,
    pub(crate) children: Vec<SystemInstance>,
    #[cfg(feature = "compute")]
    pub(crate) deferred: Option<crate::gpu::compute::Deferred>,
    pre: Vec<PreState>,
    pub(crate) emitters: Vec<EmitterState>,
    pending: Vec<Pending>,
    counts: Counts,
    fed: bool,
}

#[derive(Clone)]
struct Pending {
    emitter: usize,
    first: u64,
    batch: Batch,
    offset: u64,
    next: f64,
}

impl Pending {
    fn new(emitter: usize, first: u64, batch: Batch) -> Self {
        let next = batch.birth(0);
        Self {
            emitter,
            first,
            batch,
            offset: 0,
            next,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Counts {
    pub emitted: u64,
    pub culled: u64,
    pub dropped: u64,
    pub skipped: u64,
    pub invocations: u64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Bounds {
    pub min: Vec3,
    pub max: Vec3,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Metrics {
    pub counts: Counts,
    pub systems: usize,
    pub active_systems: usize,
    pub live: usize,
    pub reserved: usize,
    pub bounds: Option<Bounds>,
    /// Owned state plus vector backing storage. Excludes shared programs and host poses.
    pub state_bytes: usize,
}

impl CpuParticleSim {
    pub fn new(program: Arc<SystemDefinition>, start: Start, points: &ControlPoints) -> Self {
        Self::start(program, start, points, |_| {})
    }

    pub(crate) fn start(
        program: Arc<SystemDefinition>,
        start: Start,
        points: &ControlPoints,
        configure: impl FnOnce(&mut SystemInstance),
    ) -> Self {
        // Not of the id, which tells how much a viewer has seen before.
        let seed = particle_random(start.variation, 0, 0).next();
        let mut step_limit = u64::MAX;
        let mut root = SystemInstance::new(program, seed, false, &mut step_limit);
        configure(&mut root);
        root.held = start.held;
        root.points.sample_frame(points, 1.);
        root.points.rest();
        root.step(0, None);
        Self {
            id: start.id,
            at: start.at,
            frozen: false,
            step_limit,
            root,
        }
    }

    pub fn id(&self) -> EffectId {
        self.id
    }
    pub fn at(&self) -> GameTime {
        self.at
    }
    pub fn root(&self) -> &SystemInstance {
        &self.root
    }
    pub fn is_alive(&self) -> bool {
        self.root.phase != Phase::Dead
    }

    /// The CP set is the complete authorized sample at the end of the interval.
    /// Repeated instants and frozen intervals do no work.
    pub fn advance(&mut self, to: GameTime, points: &ControlPoints) -> Result<(), AdvanceError> {
        if to < self.at {
            return Err(AdvanceError::TimeReversed);
        }
        let elapsed = to.micros().abs_diff(self.at.micros());
        if !self.frozen && self.is_alive() && elapsed != 0 {
            let steps = elapsed.div_ceil(self.step_limit);
            if steps > 4096 {
                return Err(AdvanceError::TooManySubsteps);
            }
            let mut left = elapsed;
            for _ in 0..steps {
                let step = left.min(self.step_limit);
                self.root
                    .points
                    .sample_frame(points, step as f32 / left as f32);
                self.root.step(step, None);
                left -= step;
                if !self.is_alive() {
                    break;
                }
            }
            self.end_if_spent();
        }
        self.at = to;
        Ok(())
    }

    /// Many systems keep what has faded until they are told to end. Nobody tells one that nobody has.
    fn end_if_spent(&mut self) {
        if self.root.held || !self.root.is_spent() {
            return;
        }
        match self.root.phase {
            Phase::Running => {
                self.root.stop(Phase::EndCap, None);
                self.root.clear_what_cannot_die();
            }
            // It has stopped without an end cap, and none is to come.
            Phase::Draining => self.root.destroy(),
            _ => {}
        }
    }

    /// Apply at the current instant, in cue order, after advancing to its timestamp.
    pub fn apply(&mut self, action: Action) {
        if !self.is_alive() {
            return;
        }
        match action {
            Action::Freeze(frozen) => self.frozen = frozen,
            Action::Release => {
                self.root.held = false;
                if self.root.phase == Phase::Stopped {
                    self.root.stop(Phase::Draining, None);
                } else {
                    self.root.finish(None);
                }
                self.root.clear_what_cannot_die();
            }
            Action::Destroy => self.root.destroy(),
            Action::EndCap => self.root.stop(Phase::EndCap, None),
            Action::Drain => self.root.stop(Phase::Draining, None),
            Action::StopEmission => self.root.stop(Phase::Stopped, None),
        }
    }

    pub fn metrics(&self) -> Metrics {
        let mut metrics = Metrics {
            state_bytes: size_of::<Self>(),
            ..Metrics::default()
        };
        self.root.accumulate(&mut metrics);
        metrics
    }
}

fn seconds(time: u64) -> f64 {
    time as f64 / 1_000_000.
}
pub(crate) fn micros(time: f32) -> u64 {
    (f64::from(time) * 1_000_000.).round() as u64
}

impl<T> Stage<T> {
    fn enabled(&self, first: bool, age: f32, ended: bool) -> bool {
        (first || !self.once) && self.phase.runs(ended) && self.gate.is_open(age)
    }
}

impl SystemDefinition {
    /// Whether the children of a group start when something other than their delay says so.
    fn is_gated_group(&self, group: i32) -> bool {
        let mut functions = self.pre_emission.iter();
        functions.any(|stage| match &stage.function {
            PreEmission::EnableChildrenFromParentCount {
                group: selected, ..
            } => *selected == group,
            PreEmission::RepeatedTrigger(trigger) => trigger.group == group,
            _ => false,
        })
    }

    fn has_trigger(&self, group: i32) -> bool {
        let mut functions = self.pre_emission.iter();
        functions.any(|stage| match &stage.function {
            PreEmission::RepeatedTrigger(trigger) => trigger.group == group,
            _ => false,
        })
    }
}

impl SystemInstance {
    fn new(
        definition: Arc<SystemDefinition>,
        seed: u64,
        begins_at_the_end: bool,
        step_limit: &mut u64,
    ) -> Self {
        *step_limit = (*step_limit).min(definition.max_step_us);
        let children = definition
            .children
            .iter()
            .map(|child| {
                let seed = particle_random(seed, child.ordinal as u64, 1).next();
                let at_the_end = begins_at_the_end || child.end_cap;
                Self::new(child.definition.clone(), seed, at_the_end, step_limit)
            })
            .collect();
        let mut pool = ParticlePool::new(definition.room);
        let below = definition.children.iter();
        for emitter in below.flat_map(|child| &child.definition.emitters) {
            if let Mode::OnEvent(births) = &emitter.function.mode {
                pool.listen(births.event);
            }
        }
        Self {
            children,
            #[cfg(feature = "compute")]
            deferred: None,
            pool,
            points: Box::default(),
            seed,
            elapsed: 0,
            previous_step: STEP_BEFORE_THE_FIRST,
            end_time: begins_at_the_end.then_some(0),
            emitting_since: 0,
            restarts: BTreeMap::new(),
            links: BTreeMap::new(),
            phase: Phase::Pending,
            held: false,
            begins_at_the_end,
            pre: vec![PreState::default(); definition.pre_emission.len()],
            emitters: (definition.emitters.iter())
                .map(|stage| EmitterState::new(&stage.function))
                .collect(),
            pending: Vec::with_capacity(
                definition.emitters.len() + usize::from(definition.initial_particles > 0),
            ),
            definition,
            counts: Counts::default(),
            fed: true,
        }
    }

    pub fn definition(&self) -> &SystemDefinition {
        &self.definition
    }
    pub fn particles(&self) -> &ParticlePool {
        &self.pool
    }
    pub fn control_points(&self) -> &ControlPoints {
        &self.points
    }
    pub fn children(&self) -> &[Self] {
        &self.children
    }
    pub fn phase(&self) -> Phase {
        self.phase
    }
    pub fn age_micros(&self) -> u64 {
        self.elapsed
    }
    pub fn counts(&self) -> Counts {
        self.counts
    }
    pub fn active(&self) -> bool {
        !matches!(self.phase, Phase::Dead | Phase::Pending)
    }
    pub(crate) fn drawable(&self) -> bool {
        self.active() && self.definition.runnable && self.fed
    }
    pub(crate) fn seed(&self) -> u64 {
        self.seed
    }
    pub(crate) fn end_age(&self) -> Option<f32> {
        self.end_time.map(|t| seconds(self.elapsed - t) as f32)
    }

    fn destroy(&mut self) {
        self.counts.culled += self.pool.len() as u64;
        self.pool.truncate(0);
        self.phase = Phase::Dead;
        for child in &mut self.children {
            child.destroy();
        }
    }

    /// Takes all particles away, those below it too.
    fn clear(&mut self) {
        self.counts.culled += self.pool.len() as u64;
        self.pool.truncate(0);
        for child in &mut self.children {
            child.clear();
        }
    }

    /// Whether nothing is to come any more, and all there is has lived for as long as it should.
    fn is_spent(&self) -> bool {
        let pool = &self.pool;
        let mut ages = pool.age.iter().zip(&pool.lifetime);
        let mut children = self.children.iter().zip(&self.definition.children);
        let is_to_come = self.phase != Phase::Draining && self.pending_emission(false);
        !is_to_come
            && ages.all(|(age, lifetime)| age >= lifetime)
            && children.all(|(child, spec)| match child.phase {
                Phase::Dead => true,
                Phase::Pending => spec.end_cap,
                _ => child.is_spent(),
            })
    }

    /// Takes away what has ended and would stay for good: nobody has it any more.
    fn clear_what_cannot_die(&mut self) {
        for child in &mut self.children {
            child.clear_what_cannot_die();
        }
        let has_ended = matches!(self.phase, Phase::EndCap | Phase::Draining);
        if has_ended && !self.definition.dies_in_end_cap() {
            self.counts.culled += self.pool.len() as u64;
            self.pool.truncate(0);
            self.finish(None);
        }
    }

    /// Has the emitters begin again, here and below, or only below in the children of a group. What
    /// lives stays, and what has died starts over.
    fn restart(&mut self, group: Option<i32>) {
        if group.is_none() {
            self.begin_emission(self.elapsed);
        }
        for child in &mut self.children {
            if group.is_some_and(|group| child.definition.group != group) {
                continue;
            }
            if child.phase == Phase::Dead {
                child.revive();
            } else if child.phase == Phase::Running {
                child.restart(None);
            }
        }
    }

    /// What was drawn for the particles before is not drawn again.
    fn begin_emission(&mut self, at: u64) {
        self.emitting_since = at;
        for (state, stage) in self.emitters.iter_mut().zip(&self.definition.emitters) {
            let requested = state.requested;
            *state = EmitterState {
                requested,
                ..EmitterState::new(&stage.function)
            };
        }
    }

    fn revive(&mut self) {
        self.elapsed = 0;
        self.end_time = self.begins_at_the_end.then_some(0);
        self.phase = Phase::Pending;
        self.previous_step = STEP_BEFORE_THE_FIRST;
        self.restarts.clear();
        self.links.clear();
        self.pre.fill(PreState::default());
        self.begin_emission(0);
        for child in &mut self.children {
            child.revive();
        }
    }

    fn stop(&mut self, phase: Phase, parent: Option<&ParticlePool>) {
        if !self.active() || self.phase == phase {
            return;
        }
        if phase == Phase::Stopped && self.phase != Phase::Running {
            return;
        }
        if phase == Phase::EndCap {
            self.end_time = Some(self.elapsed);
        }
        if phase != Phase::Stopped {
            self.held = false;
        }
        self.phase = phase;
        for (child, spec) in self.children.iter_mut().zip(&self.definition.children) {
            if child.active() {
                child.stop(phase, Some(&self.pool));
            } else if child.phase == Phase::Pending && (!spec.end_cap || phase == Phase::Draining) {
                child.phase = Phase::Dead;
            }
        }
        if phase == Phase::EndCap {
            self.emit([0., 0.], true, parent);
            self.step_children(0, false);
        }
        self.finish(parent);
    }

    /// Whether an emitter is one of those before the stop, or of those that begin with it.
    fn emits(&self, phase: EndCapPhase, stopped: bool) -> bool {
        if stopped {
            !self.begins_at_the_end && phase == EndCapPhase::InEndCap
        } else {
            phase.runs(self.begins_at_the_end)
        }
    }

    fn pending_emission(&self, stopped: bool) -> bool {
        self.emitters
            .iter()
            .zip(&self.definition.emitters)
            .any(|(state, stage)| !state.finished && self.emits(stage.phase, stopped))
    }

    /// Whether it emits no more, and what it emitted would be gone after another `step`.
    fn has_finished(&self, on_emission_end: bool, with_children: bool, step: f32) -> bool {
        let mut ages = self.pool.age.iter().zip(&self.pool.lifetime);
        let mut children = self.children.iter().zip(&self.definition.children);
        !self.pending_emission(false)
            && (on_emission_end || ages.all(|(age, lifetime)| age + step > *lifetime))
            && (!with_children
                || children.all(|(child, spec)| match child.phase {
                    Phase::Dead => true,
                    Phase::Pending => spec.end_cap,
                    _ => child.has_finished(on_emission_end, true, step),
                }))
    }

    /// Wakes the children that a repeated trigger starts now, and tells which.
    fn trigger_children(&mut self, first: bool) -> Vec<usize> {
        let mut woken = Vec::new();
        if self.phase != Phase::Running {
            return woken;
        }
        let definition = self.definition.clone();
        let (age, end) = (seconds(self.elapsed) as f32, self.end_age());
        for (stage, state) in definition.pre_emission.iter().zip(&mut self.pre) {
            let PreEmission::RepeatedTrigger(trigger) = &stage.function else {
                continue;
            };
            if !stage.enabled(first, age, end.is_some())
                || stage.gate.strength_at(age, &self.points) <= 0.
                || !stage.gate.is_fed(&self.points)
            {
                continue;
            }
            let children = self.children.iter().zip(&definition.children).enumerate();
            let asleep = children.filter(|(_, (child, spec))| {
                let sleeps = matches!(child.phase, Phase::Pending | Phase::Dead);
                sleeps && !spec.end_cap && child.definition.group == trigger.group
            });
            let most = if trigger.is_limited {
                self.pool.len()
            } else {
                usize::MAX
            };
            let asleep: Vec<_> = asleep.map(|(index, _)| index).take(most).collect();
            let at = ScalarContext::of_system(&self.points, age, end.unwrap_or_default());
            let mut random = particle_random(self.seed ^ 0x54524947, state.round, stage.ordinal);
            state.round += 1;
            if let Some(child) = trigger.fire(state, &asleep, &at, &mut random) {
                if self.children[child].phase == Phase::Dead {
                    self.children[child].revive();
                }
                woken.push(child);
            }
        }
        woken
    }

    fn finish(&mut self, parent: Option<&ParticlePool>) {
        if self.held || !self.pool.is_empty() || self.children.iter().any(|c| c.active()) {
            return;
        }
        if self.phase == Phase::Running {
            if self.pending_emission(false)
                || self
                    .children
                    .iter()
                    .zip(&self.definition.children)
                    .any(|(c, s)| {
                        c.phase == Phase::Pending
                            && !s.end_cap
                            && !self.definition.is_gated_group(c.definition.group)
                    })
            {
                return;
            }
            self.stop(Phase::EndCap, parent);
        } else if self.phase == Phase::Draining
            || (self.phase == Phase::EndCap
                && !self.pending_emission(true)
                && self.children.iter().all(|c| c.phase == Phase::Dead))
        {
            self.phase = Phase::Dead;
        }
    }

    fn step(&mut self, step: u64, parent: Option<&ParticlePool>) {
        if self.phase == Phase::Pending && self.definition.head_start_us > 0 {
            self.bounded_step(0, parent);
            for ahead in self.definition.head_steps() {
                if !self.active() {
                    return;
                }
                self.bounded_step(ahead, parent);
            }
            if step == 0 {
                return;
            }
        }
        self.bounded_step(step, parent);
    }

    fn bounded_step(&mut self, step: u64, parent: Option<&ParticlePool>) {
        if step > 0
            && let Some(boundary) = self.stop_boundary(step)
        {
            let end = self.points.frame_end();
            self.points
                .place_between_steps(&end, boundary as f32 / step as f32);
            self.interval(boundary, parent);
            if self.active() {
                self.points.place_between_steps(&end, 1.);
                self.interval(step - boundary, parent);
            }
        } else {
            self.interval(step, parent);
        }
    }

    /// An authored stop is an event. Births up to that instant must survive a
    /// sample that also crosses a delayed end-cap child or emitter.
    fn stop_boundary(&self, step: u64) -> Option<u64> {
        let age = seconds(self.elapsed) as f32;
        let end = self.end_age();
        let at = ScalarContext::of_system(&self.points, age, end.unwrap_or(0.));
        self.definition
            .pre_emission
            .iter()
            .filter_map(|stage| {
                let PreEmission::StopAfter {
                    duration, phase, ..
                } = &stage.function
                else {
                    return None;
                };
                if !stage.phase.runs(end.is_some()) || !stage.gate.is_fed(&self.points) {
                    return None;
                }
                let origin = if *phase == EndCapPhase::InEndCap {
                    self.end_time?
                } else {
                    0
                };
                let mut rng = particle_random(self.seed, 2, stage.ordinal);
                let deadline = origin.saturating_add(micros(duration.eval(&at, &mut rng)));
                let distance = deadline.checked_sub(self.elapsed)?;
                (distance > 0 && distance < step).then_some(distance)
            })
            .min()
    }

    fn interval(&mut self, step: u64, parent: Option<&ParticlePool>) {
        let first = self.phase == Phase::Pending;
        if first {
            self.phase = Phase::Running;
            if parent.is_none() {
                self.points.remember_positions();
            }
        }
        let start = self.elapsed;
        self.elapsed += step;
        self.fed = true;
        if let Some((cp, snapshot)) = &self.definition.snapshot
            && self.points[*cp].snapshot.is_none()
        {
            self.points.set_snapshot(*cp, snapshot.clone());
        }
        self.points.count_unchanged(seconds(step) as f32);
        let stop = self.pre_emission(first, seconds(step) as f32);
        self.pool.begin_step(
            seconds(step) as f32,
            seconds(self.elapsed),
            self.definition.moves(),
        );
        if self.phase == Phase::Running {
            let since = self.emitting_since;
            self.emit(
                [seconds(start - since), seconds(self.elapsed - since)],
                first,
                parent,
            );
        } else if self.phase == Phase::EndCap
            && let Some(origin) = self.end_time
            && origin < self.elapsed
        {
            self.emit(
                [
                    seconds(start.saturating_sub(origin)),
                    seconds(self.elapsed - origin),
                ],
                false,
                parent,
            );
        }
        self.update(first, seconds(step) as f32, parent);
        self.pool.exhausted = self.pool.is_empty() && !self.pending_emission(false);
        self.step_children(step, first);
        self.points.remember_positions();
        if step > 0 {
            self.previous_step = step;
        }
        if let Some((destroy, cap)) = stop {
            if destroy {
                self.clear();
            }
            self.stop(if cap { Phase::EndCap } else { Phase::Draining }, parent);
        }
        self.finish(parent);
    }

    fn pre_emission(&mut self, first: bool, interval: f32) -> Option<(bool, bool)> {
        let age = seconds(self.elapsed) as f32;
        let end = self.end_age();
        let mut stop = None;
        let has_finished = self.phase == Phase::Running
            && self.definition.pre_emission.iter().any(|stage| {
                let PreEmission::EndWhenFinished {
                    on_emission_end,
                    with_children,
                } = stage.function
                else {
                    return false;
                };
                self.has_finished(on_emission_end, with_children, interval)
            });
        for (stage, state) in self.definition.pre_emission.iter().zip(&mut self.pre) {
            if !stage.enabled(first, age, end.is_some()) {
                continue;
            }
            let strength = stage.gate.strength_at(age, &self.points);
            if strength <= 0. {
                continue;
            }
            if !stage.gate.is_fed(&self.points) {
                self.counts.skipped += 1;
                self.fed = false;
                continue;
            }
            let mut context = PreContext {
                interval,
                pool: &self.pool,
                strength,
                system_age: age,
                end_cap_age: end.unwrap_or_default(),
                in_end_cap: end.is_some(),
                has_finished,
                rng: &mut particle_random(self.seed, 2, stage.ordinal),
            };
            match stage.function.apply(&mut self.points, state, &mut context) {
                Applied::Unwritten => {
                    self.counts.skipped += 1;
                    self.fed = false;
                }
                Applied::Stop {
                    destroy,
                    play_end_cap,
                } => stop = Some((destroy, play_end_cap)),
                Applied::Ran => self.counts.invocations += 1,
                Applied::Done => {}
            }
        }
        stop
    }

    fn emit(&mut self, times: [f64; 2], first: bool, parent: Option<&ParticlePool>) {
        let cap = self.phase == Phase::EndCap;
        self.pending.clear();
        let mut requested = 0_u64;
        if first && !cap && self.definition.initial_particles > 0 {
            requested = self.definition.initial_particles as u64;
            self.pending
                .push(Pending::new(0, 0, Batch::burst(requested, 0.)));
        }
        for i in 0..self.emitters.len() {
            let stage = &self.definition.emitters[i];
            if !self.emits(stage.phase, cap) || self.emitters[i].finished {
                continue;
            }
            if stage.once && !first {
                self.emitters[i].finished = true;
                continue;
            }
            if !stage.gate.is_fed(&self.points) {
                self.counts.skipped += 1;
                self.fed = false;
                continue;
            }
            let at = ScalarContext::of_system(
                &self.points,
                seconds(self.elapsed) as f32,
                self.end_age().unwrap_or(0.),
            );
            let live = self.pool.len() + requested.min(self.pool.capacity() as u64) as usize;
            let emitter = &mut self.emitters[i];
            let batch = emitter.sample(stage, times, &at, live, self.seed, parent);
            self.counts.invocations += 1;
            if batch.count > 0 {
                let count = batch.count;
                self.pending
                    .push(Pending::new(stage.ordinal + 1, emitter.requested, batch));
                emitter.requested = emitter.requested.saturating_add(count);
                requested = requested.saturating_add(count);
            }
        }
        self.births(requested, times, parent);
    }

    fn births(&mut self, requested: u64, [start, end]: [f64; 2], parent: Option<&ParticlePool>) {
        let first = self.pool.len();
        let stopped = self.phase == Phase::EndCap;
        let since = seconds(match self.end_time {
            Some(end) if stopped => end,
            _ => self.emitting_since,
        });
        let births = requested.min((self.pool.capacity() - first) as u64);
        self.counts.dropped = self.counts.dropped.saturating_add(requested - births);
        if births == 0 {
            return;
        }
        let positions = self.points.frame_end();
        // Particles that move on leave their place of birth at once. Others stay on the way they
        // came, and keep the length of it.
        let flown = if self.definition.moves() {
            0.
        } else {
            seconds(self.previous_step) as f32
        };
        let mut looks = Looks::default();
        // Merge the sorted emitter sequences. Equal times keep declaration order.
        for slot in 0..births {
            let next = self
                .pending
                .iter_mut()
                .min_by(|a, b| a.next.total_cmp(&b.next))
                .expect("pending births");
            let birth = next.next;
            let offset = next.offset;
            let draw_key =
                particle_random(self.seed, next.first.saturating_add(offset), next.emitter).next();
            next.offset += 1;
            next.next = if next.offset == next.batch.count {
                f64::INFINITY
            } else {
                next.batch.birth(next.offset)
            };
            let subframe = if end > start {
                ((birth - start) / (end - start)).clamp(0., 1.) as f32
            } else {
                1.
            };
            if end > start {
                self.points.place_between_steps(&positions, subframe);
            }
            let id = self
                .pool
                .allocate_id()
                .expect("reservation covers this batch");
            let mut particle = Particle::new(
                self.definition.defaults,
                self.points[CpIndex::ORIGIN].pos,
                id,
            );
            let event = next.batch.event_of(offset, parent);
            if let Some(EventSource { origin, .. }) = event {
                particle.parent_index = Some(origin.id);
                particle.pos = origin.position;
                particle.age = next.batch.late as f32;
            } else if let Some(parent) = parent.filter(|p| !p.is_empty()) {
                particle.parent_index = Some(parent.id[(id % parent.len() as u64) as usize]);
            }
            particle.step_time = (end - birth).max(0.) as f32;
            particle.draw_key = draw_key;
            // The end cap counts its own time.
            let clock = if stopped { birth } else { since + birth } - next.batch.late;
            particle.birth_place = Place {
                slot: first as u32 + slot as u32,
                count: first as u32 + births as u32,
                last_is_one: self.definition.defaults.last_slot_is_one,
            };
            for stage in &self.definition.initializers {
                if !stage.enabled(end == 0., clock as f32, self.end_time.is_some()) {
                    continue;
                }
                // The game does not tell them how strong they are.
                if stage.gate.strength_at(clock as f32, &self.points) <= 0. {
                    continue;
                }
                if !stage.gate.is_fed(&self.points) {
                    particle.missing_input = true;
                    break;
                }
                self.counts.invocations += 1;
                if let Initializer::Repulsion(repulsion) = &stage.function {
                    repulsion.apply(&mut particle, looks.push(repulsion, &self.points));
                    continue;
                }
                stage.function.apply(
                    &mut particle,
                    &self.points,
                    parent,
                    &mut particle_random(self.seed ^ 0x494e4954, draw_key, stage.ordinal),
                    Birth {
                        creation_time: clock as f32,
                        event,
                        batch_index: offset as usize,
                        births,
                        seed: self.seed,
                        subframe,
                    },
                );
            }
            particle.birth = since + birth;
            particle.record_birth(particle.step_time, flown);
            let lives = particle.lifetime > 0.;
            self.pool.push(particle);
            if lives {
                self.pool.tell(ParticleEvent::Spawned, self.pool.len() - 1);
            }
            self.counts.emitted += 1;
        }
        self.points.place_between_steps(&positions, 1.);
        self.leave_pushes(&mut looks);
    }

    /// Leaves the pushes that its initializers found to the children that go on with them.
    fn leave_pushes(&mut self, looks: &mut Looks) {
        for stage in &self.definition.initializers {
            let Initializer::Repulsion(repulsion) = &stage.function else {
                continue;
            };
            let Some((group, cp)) = repulsion.children else {
                continue;
            };
            let (way, strength) = looks.push(repulsion, &self.points);
            for child in &mut self.children {
                if child.definition.group == group {
                    child.points.write_position(cp, way);
                    if let Some(next) = cp.next() {
                        child.points.write_position(next, Vec3::X * strength);
                    }
                }
            }
        }
    }

    fn update(&mut self, first: bool, interval: f32, parent: Option<&ParticlePool>) {
        #[cfg(feature = "compute")]
        if let Some(device) = &mut self.deferred {
            device.begin(&self.pool, self.definition.moves());
        }
        let age = seconds(self.elapsed) as f32;
        let end = self.end_age();
        let mut restart = None;
        for stage in &self.definition.operators {
            if !stage.enabled(first, age, end.is_some()) {
                continue;
            }
            let strength = stage.gate.strength_at(age, &self.points);
            if strength <= 0. {
                continue;
            }
            if !stage.gate.is_fed(&self.points) {
                self.counts.skipped += 1;
                self.fed = false;
                continue;
            }
            let at = ScalarContext::of_system(&self.points, age, end.unwrap_or_default());
            self.counts.invocations += 1;
            match &stage.function {
                Update::Restart { after, group } => {
                    let (last, times) = self.restarts.entry(stage.ordinal).or_default();
                    let mut random = particle_random(self.seed, *times, stage.ordinal);
                    if end.is_none() && self.elapsed > *last + micros(random.range(*after)) {
                        (*last, *times) = (self.elapsed, *times + 1);
                        restart = Some(*group);
                    }
                }
                Update::Offset(offset) => {
                    let position = offset.place(&self.points);
                    self.points.write_position(offset.output, position);
                }
                Update::OrientToGround {
                    input,
                    output,
                    trace_length,
                    trace_offset,
                    stops_at_water,
                } => {
                    // Source 2 `C_OP_SetCPOrientationToGroundNormal` traces downward from
                    // `pos.z + m_flTraceOffset` by `m_flMaxTraceLength` (optionally stopping on
                    // water) and aligns `output`'s forward axis (`+X`) to the hit surface normal.
                    let pos = self.points[*input].pos;
                    let traced = self.points.terrain().and_then(|terrain| {
                        let start = pos + Vec3::Z * *trace_offset;
                        let end = start - Vec3::Z * *trace_length;
                        let trace = if *stops_at_water {
                            terrain.trace_to_water(start, end)
                        } else {
                            terrain.trace(start, end)
                        };
                        match trace {
                            crate::geometry::Trace::Hit { normal, .. } => normal.try_normalize(),
                            crate::geometry::Trace::Beside { .. }
                            | crate::geometry::Trace::Miss
                            | crate::geometry::Trace::Unavailable => None,
                        }
                    });
                    let normal = traced.unwrap_or(self.points[*input].up);
                    self.points.update_facing(*output, normal);
                }
                Update::Hold { cp, field, place } => {
                    if *place < self.pool.len() {
                        let held = ParticleStep::new(&mut self.pool, *place).vector(*field);
                        self.points.write_position(*cp, held);
                    }
                }
                Update::OrientToTravel { input, output } => {
                    let travel = self.points.displacement(*input);
                    let ahead = travel.try_normalize().unwrap_or(Vec3::X);
                    self.points.write_facing(*output, ahead);
                }
                Update::Write(writer) => match writer.target {
                    CpWriterTarget::Own => {
                        write_points(&self.pool, &mut self.points, writer, writer.from_yaw);
                    }
                    CpWriterTarget::Children { group } => {
                        for child in &mut self.children {
                            if child.definition.group == group {
                                write_points(&self.pool, &mut child.points, writer, false);
                            }
                        }
                    }
                },
                Update::PerChild {
                    group,
                    cp,
                    first,
                    increment,
                    count,
                    orientation,
                } => {
                    let mut rng = particle_random(self.seed, 3, stage.ordinal);
                    let first = first.eval(&at, &mut rng);
                    let stride = increment.eval(&at, &mut rng);
                    let group = self
                        .children
                        .iter_mut()
                        .filter(|c| c.definition.group == *group);
                    for (ordinal, child) in group.take(count.unwrap_or(self.pool.len())).enumerate()
                    {
                        let index = first + ordinal as f32 * stride;
                        if index >= 0. && index < self.pool.len() as f32 {
                            write_point(
                                &self.pool,
                                index as usize,
                                &mut child.points,
                                *cp,
                                *orientation,
                                false,
                            );
                        }
                    }
                }
                Update::Particle(operator) => {
                    if matches!(operator.as_ref(), Operator::Visibility { .. })
                        && self.points.visibility.is_none()
                    {
                        self.fed = false;
                        self.counts.skipped += 1;
                        continue;
                    }
                    let step = self.pool.step_time.first().copied().unwrap_or_default();
                    let context = OperatorContext {
                        coefficients: crate::ops::Coefficients::prepare(
                            operator,
                            &self.points,
                            strength,
                            step,
                        ),
                        points: &self.points,
                        parent,
                        seed: self.seed,
                        system_age: age,
                        step: interval,
                        end_cap_age: end,
                        strength,
                    };
                    if operator.acts_on_pool() {
                        #[cfg(feature = "compute")]
                        if let Some(device) = &mut self.deferred
                            && !operator.kills()
                        {
                            device.neighbors(operator, &self.pool, &context);
                            continue;
                        }
                        operator.apply_to_pool(&mut self.pool, &context, stage.ordinal);
                        continue;
                    }
                    if matches!(operator.as_ref(), Operator::BasicMovement { .. }) {
                        for force in &self.definition.forces {
                            if !force.enabled(first, age, end.is_some()) {
                                continue;
                            }
                            let scale = force.gate.strength_at(age, &self.points);
                            if scale <= 0. {
                                continue;
                            }
                            if !force.gate.is_fed(&self.points) {
                                self.counts.skipped += 1;
                                self.fed = false;
                                continue;
                            }
                            for index in 0..self.pool.len() {
                                if self.pool.dead[index] {
                                    continue;
                                }
                                let particle = ParticleStep::new(&mut self.pool, index);
                                let step = particle.pool.step_time[index];
                                #[cfg(feature = "compute")]
                                if let Some(device) = &mut self.deferred {
                                    device.impulse(
                                        &force.function,
                                        &particle,
                                        &context,
                                        force.ordinal,
                                        step * scale,
                                    );
                                    if !device.feedback.motion {
                                        self.counts.invocations += 1;
                                        continue;
                                    }
                                }
                                let push = force.function.at(&particle, &context, force.ordinal);
                                self.pool.vel[index] += push * (step * scale);
                                self.counts.invocations += 1;
                            }
                        }
                    }
                    for index in 0..self.pool.len() {
                        if !self.pool.dead[index] && !self.pool.missing_input[index] {
                            #[cfg(feature = "compute")]
                            if let Some(device) = &mut self.deferred {
                                device.record(
                                    operator,
                                    &mut ParticleStep::new(&mut self.pool, index),
                                    &context,
                                    stage.ordinal,
                                );
                                self.counts.invocations += 1;
                                continue;
                            }
                            operator.apply(
                                &mut ParticleStep::new(&mut self.pool, index),
                                &context,
                                stage.ordinal,
                            );
                            self.counts.invocations += 1;
                        }
                    }
                    if let Operator::BasicMovement { passes, .. } = operator.as_ref() {
                        for pass in 0..*passes {
                            let mut moved = false;
                            for stage in &self.definition.constraints {
                                if !stage.enabled(first, age, end.is_some()) {
                                    continue;
                                }
                                if !stage.gate.is_fed(&self.points) {
                                    self.counts.skipped += 1;
                                    self.fed = false;
                                    continue;
                                }
                                if let Constraint::Spring(spring) = &stage.function {
                                    let start = self.links.entry(stage.ordinal).or_default();
                                    spring.solve(&mut self.pool, &context, stage.ordinal, start);
                                    self.counts.invocations += 1;
                                    moved = true;
                                    continue;
                                }
                                for index in 0..self.pool.len() {
                                    if self.pool.dead[index] {
                                        continue;
                                    }
                                    let mut particle = ParticleStep::new(&mut self.pool, index);
                                    #[cfg(feature = "compute")]
                                    if let Some(device) = &mut self.deferred {
                                        let shell = self.definition.constraints.len() == 1
                                            && stage.function.is_shell();
                                        if !shell || pass == 0 {
                                            device.constraint(
                                                &stage.function,
                                                &particle,
                                                &context,
                                                stage.ordinal,
                                                if shell { *passes } else { 1 },
                                            );
                                        }
                                        if !device.feedback.motion {
                                            moved |= !shell;
                                            self.counts.invocations += 1;
                                            continue;
                                        }
                                    }
                                    moved |= stage.function.solve(
                                        &mut particle,
                                        &context,
                                        stage.ordinal,
                                        pass,
                                    );
                                    self.counts.invocations += 1;
                                }
                            }
                            if !moved {
                                break;
                            }
                        }
                    }
                }
            }
        }
        if let Some(group) = restart {
            self.restart(group);
        }
        for index in 0..self.pool.len() {
            if self.pool.missing_input[index] || !self.pool.is_valid(index) {
                self.pool.dead[index] = true;
                self.counts.skipped += 1;
            }
        }
        #[cfg(feature = "compute")]
        if let Some(device) = &mut self.deferred {
            device.compact(&self.pool.dead);
        }
        self.counts.culled += self.pool.retain_live() as u64;
    }

    fn step_children(&mut self, step: u64, parent_first: bool) {
        let end = self.end_age();
        let age = seconds(self.elapsed) as f32;
        let woken = self.trigger_children(parent_first);
        let at = ScalarContext::of_system(&self.points, age, end.unwrap_or_default());
        let mut model_overrides = Vec::new();
        for stage in &self.definition.operators {
            let Update::Write(writer) = &stage.function else {
                continue;
            };
            if !writer.from_yaw || !matches!(writer.target, CpWriterTarget::Own) {
                continue;
            }
            if !stage.enabled(parent_first, age, end.is_some())
                || stage.gate.strength_at(age, &self.points) <= 0.
                || !stage.gate.is_fed(&self.points)
            {
                continue;
            }
            for offset in 0..usize::from(writer.count) {
                let Some(index) = (writer.first_source as usize)
                    .checked_add(offset)
                    .filter(|&i| i < self.pool.len())
                else {
                    break;
                };
                let Some(cp) = CpIndex::new(writer.first_cp.get() + offset) else {
                    break;
                };
                if !self.points.is_driven(cp) {
                    continue;
                }
                let source = if writer.reverse {
                    self.pool.len() - 1 - index
                } else {
                    index
                };
                if self.pool.dead[source] || self.pool.missing_input[source] {
                    continue;
                }
                model_overrides.push((
                    cp,
                    self.pool.pos[source],
                    self.pool.prev_pos[source],
                    Quat::from_rotation_z(self.pool.yaw[source]),
                ));
            }
        }
        for (index, (child, spec)) in self
            .children
            .iter_mut()
            .zip(&self.definition.children)
            .enumerate()
        {
            if child.phase == Phase::Dead {
                continue;
            }
            let first = child.phase == Phase::Pending;
            let mut interval = step;
            let group = child.definition.group;
            let count_gate = (!spec.end_cap)
                .then(|| {
                    self.definition.pre_emission.iter().find_map(|stage| {
                        let PreEmission::EnableChildrenFromParentCount {
                            group: selected,
                            first,
                            count,
                            disable_children,
                            play_end_cap,
                            destroy_immediately,
                        } = &stage.function
                        else {
                            return None;
                        };
                        (*selected == group).then_some((
                            stage,
                            *first,
                            count,
                            *disable_children,
                            *play_end_cap,
                            *destroy_immediately,
                        ))
                    })
                })
                .flatten();
            if let Some((
                gate_stage,
                first_child,
                count,
                disable_children,
                play_end_cap,
                destroy_immediately,
            )) = count_gate
            {
                if !gate_stage.enabled(parent_first, age, end.is_some())
                    || gate_stage.gate.strength_at(age, &self.points) <= 0.
                {
                    if first || step == 0 {
                        continue;
                    }
                } else if !gate_stage.gate.is_fed(&self.points) {
                    self.counts.skipped += 1;
                    if first || step == 0 {
                        continue;
                    }
                } else {
                    let ordinal = self.definition.children[..index]
                        .iter()
                        .filter(|c| c.definition.group == group)
                        .count();
                    let mut random = particle_random(self.seed, 2, gate_stage.ordinal);
                    let limit = count.eval(&at, &mut random).floor() as i32;
                    let cap = if limit < 0 {
                        usize::MAX
                    } else {
                        limit as usize
                    };
                    let enabled = self.pool.len().min(cap);
                    let wanted = ordinal >= first_child && ordinal - first_child < enabled;
                    if first {
                        if !wanted {
                            continue;
                        }
                        // Starts when its enabling parent particle arrives, overriding `spec.delay`.
                        interval = 0;
                    } else if !wanted && disable_children && child.phase == Phase::Running {
                        if destroy_immediately {
                            child.clear();
                        }
                        child.stop(
                            if play_end_cap {
                                Phase::EndCap
                            } else {
                                Phase::Draining
                            },
                            Some(&self.pool),
                        );
                        continue;
                    } else if step == 0 {
                        continue;
                    }
                }
            } else if first && !spec.end_cap && self.definition.has_trigger(group) {
                if !woken.contains(&index) {
                    continue;
                }
                interval = 0;
            } else if first {
                let origin = if spec.end_cap {
                    let Some(origin) = self.end_time else {
                        continue;
                    };
                    origin
                } else {
                    self.emitting_since
                };
                let birth = origin.saturating_add(micros(spec.delay));
                if birth > self.elapsed {
                    continue;
                }
                interval = interval.min(self.elapsed - birth);
            } else if step == 0 {
                continue;
            }
            let prev_orientations: Vec<Quat> = if first || model_overrides.is_empty() {
                Vec::new()
            } else {
                model_overrides
                    .iter()
                    .map(|&(cp, _, _, _)| child.points[cp].orientation)
                    .collect()
            };
            child.points.inherit(&self.points);
            for (i, &(cp, pos, prev_pos, orient)) in model_overrides.iter().enumerate() {
                let prev_orient = prev_orientations.get(i).copied().unwrap_or(orient);
                child
                    .points
                    .override_inherited(cp, pos, prev_pos, Some((orient, prev_orient)));
            }
            for stage in &self.definition.pre_emission {
                if !stage.enabled(first, age, end.is_some()) {
                    continue;
                }
                let group = child.definition.group;
                let ordinal = || {
                    self.definition.children[..index]
                        .iter()
                        .filter(|c| c.definition.group == group)
                        .count()
                };
                match &stage.function {
                    PreEmission::SelectivelyEnableChildren {
                        group: selected,
                        first: offset,
                        count,
                    } if first && *selected == group => {
                        if !stage.gate.is_fed(&self.points) {
                            child.phase = Phase::Dead;
                            self.counts.skipped += 1;
                            break;
                        }
                        let mut random = particle_random(self.seed, 2, stage.ordinal);
                        let begin = offset.eval(&at, &mut random).floor();
                        let end = begin + count.eval(&at, &mut random).floor();
                        if !(begin..end).contains(&(ordinal() as f32)) {
                            child.phase = Phase::Dead;
                            break;
                        }
                    }
                    PreEmission::SetParentControlPointsToChildCp {
                        group: selected,
                        child_cp,
                        count,
                        first_source,
                        orientation,
                    } if *selected == group => {
                        let n = ordinal();
                        if n >= usize::from(*count) {
                            continue;
                        }
                        if let Some(cp) = CpIndex::new(first_source.get() + n)
                            && self.points.hold(CpMask::of(cp))
                        {
                            child.points.write_position(*child_cp, self.points[cp].pos);
                            if *orientation {
                                child
                                    .points
                                    .write_orientation(*child_cp, self.points[cp].orientation);
                            }
                        } else {
                            self.counts.skipped += 1;
                        }
                    }
                    _ => {}
                }
            }
            if child.phase != Phase::Dead {
                if first {
                    child.points.start_child(if step == 0 {
                        1.
                    } else {
                        1. - interval as f32 / step as f32
                    });
                }
                child.step(interval, Some(&self.pool));
            }
        }
    }

    fn accumulate(&self, metrics: &mut Metrics) {
        metrics.systems += 1;
        metrics.active_systems += usize::from(self.active());
        metrics.reserved += self.pool.capacity();
        metrics.state_bytes += self.pool.storage_bytes()
            + size_of::<ControlPoints>()
            + self.children.capacity() * size_of::<Self>()
            + self.pre.capacity() * size_of::<PreState>()
            + self.emitters.capacity() * size_of::<EmitterState>()
            + self.pending.capacity() * size_of::<Pending>();
        metrics.live += self.pool.len();
        metrics.counts.emitted += self.counts.emitted;
        metrics.counts.culled += self.counts.culled;
        metrics.counts.dropped = metrics.counts.dropped.saturating_add(self.counts.dropped);
        metrics.counts.skipped += self.counts.skipped;
        metrics.counts.invocations += self.counts.invocations;
        for (&position, &radius) in self.pool.pos.iter().zip(&self.pool.radius) {
            let extent = Vec3::splat(radius.max(0.));
            let min = position - extent;
            let max = position + extent;
            metrics.bounds = Some(metrics.bounds.map_or(Bounds { min, max }, |old| Bounds {
                min: min.min(old.min),
                max: max.max(old.max),
            }));
        }
        for child in &self.children {
            child.accumulate(metrics);
        }
    }
}

fn write_points(
    pool: &ParticlePool,
    points: &mut ControlPoints,
    writer: &CpWriter,
    skip_driven: bool,
) {
    for offset in 0..usize::from(writer.count) {
        let Some(index) = (writer.first_source as usize)
            .checked_add(offset)
            .filter(|&i| i < pool.len())
        else {
            break;
        };
        let Some(cp) = CpIndex::new(writer.first_cp.get() + offset) else {
            break;
        };
        if skip_driven && points.is_driven(cp) {
            continue;
        }
        let source = if writer.reverse {
            pool.len() - 1 - index
        } else {
            index
        };
        write_point(
            pool,
            source,
            points,
            cp,
            writer.orientation,
            writer.from_yaw,
        );
    }
}

fn write_point(
    pool: &ParticlePool,
    index: usize,
    points: &mut ControlPoints,
    cp: CpIndex,
    orientation: bool,
    yaw: bool,
) {
    if pool.dead[index] || pool.missing_input[index] {
        return;
    }
    points.write_position(cp, pool.pos[index]);
    if yaw {
        points.write_orientation(cp, Quat::from_rotation_z(pool.yaw[index]));
    } else if orientation
        && let Some(direction) = (pool.pos[index] - pool.prev_pos[index]).try_normalize()
    {
        points.write_facing(cp, direction);
    }
}
