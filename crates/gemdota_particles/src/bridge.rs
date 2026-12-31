//! The cook boundary. The host owns the archive, snapshot decoding and asset registry.
//! Paths are the uncompiled names from the resource, including the extension.

use crate::{
    CpIndex, CpMask, CpOffset, CpSnapshot, CpWriter, CpWriterTarget, Emitter, EndCapPhase, Force,
    Gate, Initializer, Operator, ParticleDefaults, PreEmission, Renderer, ScalarInput, Vec3,
};
use heatel::particle as source;

pub(crate) mod attributes;
mod decode;
mod overridden;
mod room;
mod undecoded;
mod unread;
pub use decode::Decoded;
pub(crate) mod stages;
use std::{
    collections::{BTreeMap, BTreeSet},
    num::NonZeroU32,
    sync::Arc,
};

/// Lookup failures keep their path and cause. There is no substitute resource.
pub trait Resources {
    fn system(&self, path: &str) -> Result<Decoded, String>;
    /// Number of frames per authored sheet sequence, indexed by its sequence number.
    fn sequence_frames(&self, _texture: &str) -> Option<Vec<u32>> {
        None
    }
    /// ASEQ sequence numbers, in the requested candidate order, or None
    /// when the model or any of its named sequences could not be resolved.
    fn model_sequences(&self, _model: &str, _names: &[String]) -> Option<Vec<u32>> {
        None
    }
    fn resolve(&self, kind: AssetKind, path: &str) -> Option<AssetId>;
}

#[derive(serde::Serialize, Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum AssetKind {
    Texture,
    Material,
    Model,
}

/// A slot in the host's immutable asset table. Zero is reserved for absence.
#[derive(serde::Serialize, Clone, Copy, Debug, PartialEq, Eq)]
pub struct AssetId(NonZeroU32);

impl AssetId {
    pub const fn new(raw: u32) -> Option<Self> {
        match NonZeroU32::new(raw) {
            Some(id) => Some(Self(id)),
            None => None,
        }
    }
    pub const fn get(self) -> u32 {
        self.0.get()
    }
}

#[derive(Debug)]
pub struct CompiledEffect {
    pub definition: Arc<SystemDefinition>,
    pub coverage: Coverage,
}

/// Counts are over expanded declarations. A repeated child contributes again, even on
/// a delay or in the end cap. Nothing here attests to the trigger or the final image.
#[derive(Default, Debug)]
pub struct Coverage {
    pub systems: usize,
    pub unique: usize,
    pub capacity: usize,
    /// How many particles there can be of all systems at once.
    pub room: usize,
    pub delayed: usize,
    pub end_caps: usize,
    pub missing_children: BTreeMap<String, String>,
    pub missing_occurrences: usize,
    pub unsupported: BTreeMap<String, usize>,
    pub unresolved: BTreeMap<String, usize>,
    pub renderers: usize,
    pub renderer_gaps: BTreeMap<String, usize>,
    pub stages: usize,
}

impl Coverage {
    pub fn dependencies_resolved(&self) -> bool {
        self.missing_children.is_empty() && self.unresolved.is_empty()
    }

    pub fn program_complete(&self) -> bool {
        self.dependencies_resolved() && self.unsupported.is_empty() && self.renderer_gaps.is_empty()
    }
}

/// A stage and its schedule cannot get out of sync. Ordinals are original list
/// positions, including gaps, to key independent draws.
#[derive(Debug)]
pub struct Stage<T> {
    pub ordinal: usize,
    pub phase: EndCapPhase,
    pub gate: Gate,
    pub once: bool,
    pub function: T,
}

#[derive(serde::Serialize, Debug)]
pub enum Update {
    Particle(Box<Operator>),
    Write(CpWriter),
    Offset(CpOffset),
    /// Traces the terrain (or water surface when `stops_at_water`) below `input` and aligns
    /// `output`'s forward axis (`+X`) to the surface normal (`C_OP_SetCPOrientationToGroundNormal`).
    OrientToGround {
        input: CpIndex,
        output: CpIndex,
        trace_length: f32,
        trace_offset: f32,
        stops_at_water: bool,
    },
    /// Turns `output` to face the way `input` moved in the step (`C_OP_SetCPOrientationToDirection`).
    /// Keeps a point at what the particle at a place holds (`C_OP_RemapVectortoCP`).
    Hold {
        cp: CpIndex,
        field: crate::VectorField,
        place: usize,
    },
    OrientToTravel {
        input: CpIndex,
        output: CpIndex,
    },
    /// Starts the system and its children over once it has run for a time drawn anew each time,
    /// or only the children of a group (`C_OP_RestartAfterDuration`).
    Restart {
        after: [f32; 2],
        group: Option<i32>,
    },
    PerChild {
        group: i32,
        cp: CpIndex,
        first: ScalarInput,
        increment: ScalarInput,
        count: Option<usize>,
        orientation: bool,
    },
}

#[derive(Debug)]
pub struct SystemDefinition {
    pub path: Arc<str>,
    pub children: Vec<ChildSystem>,
    /// As many as it may have, by what it declares.
    pub max_particles: usize,
    /// As many as it can have at once, by what it does. No more than it may.
    pub room: usize,
    pub max_step_us: u64,
    /// How long it has already run for when it starts.
    pub head_start_us: u64,
    pub initial_particles: usize,
    pub group: i32,
    pub defaults: ParticleDefaults,
    pub pre_emission: Vec<Stage<PreEmission>>,
    pub emitters: Vec<Stage<Emitter>>,
    pub initializers: Vec<Stage<Initializer>>,
    pub operators: Vec<Stage<Update>>,
    pub forces: Vec<Stage<Force>>,
    pub constraints: Vec<Stage<crate::geometry::Constraint>>,
    pub renderers: Vec<Stage<Renderer>>,
    pub snapshot: Option<(CpIndex, Arc<CpSnapshot>)>,
    /// Counts for this declaration alone. Coverage includes all descendants.
    pub unsupported: usize,
    pub unbound_renderers: usize,
    pub(crate) runnable: bool,
    /// Its particles have a number each, by which the game tells them apart.
    pub(crate) is_numbered: bool,
}

/// The most steps a system takes for its head start. Some of a scene's have half a minute of it.
const MOST_HEAD_STEPS: u64 = 64;

impl SystemDefinition {
    /// The steps it takes at once when it starts, for the time it has already run for.
    pub(crate) fn head_steps(&self) -> impl Iterator<Item = u64> + use<> {
        let whole = self.head_start_us;
        let step = self.max_step_us.max(whole.div_ceil(MOST_HEAD_STEPS));
        let steps = whole.div_ceil(step);
        (0..steps).map(move |index| step.min(whole - index * step))
    }

    /// Its particles move on by themselves (`C_OP_BasicMovement`).
    pub(crate) fn moves(&self) -> bool {
        self.operators.iter().any(|stage| {
            matches!(&stage.function, Update::Particle(op)
                if matches!(**op, Operator::BasicMovement { .. }))
        })
    }

    /// Whether something may kill its particles once it has ended. Those of the others are for who
    /// has it to take away.
    pub(crate) fn dies_in_end_cap(&self) -> bool {
        self.operators.iter().any(|stage| {
            stage.phase.runs(true) && matches!(&stage.function, Update::Particle(op) if op.kills())
        })
    }

    /// Whether any initializer or operator writes particle alpha or alternate alpha.
    #[must_use]
    pub fn writes_alpha(&self) -> bool {
        let alpha = crate::Pick::Scalar(crate::ScalarField::Alpha);
        let alt = crate::Pick::Scalar(crate::ScalarField::AlphaAlternate);
        self.initializers
            .iter()
            .any(|stage| stage.function.gives(alpha) || stage.function.gives(alt))
            || self.operators.iter().any(|stage| {
                matches!(&stage.function, Update::Particle(op) if op.gives(alpha) || op.gives(alt))
            })
    }

    /// Whether some of its particles, or of the systems below it, sit on the model at a point.
    #[must_use]
    pub fn covers_model(&self, point: CpIndex) -> bool {
        let born = self.initializers.iter().any(
            |stage| matches!(&stage.function, Initializer::OnModel(place) if place.cp == point),
        );
        let held = self.operators.iter().any(|stage| {
            matches!(&stage.function, Update::Particle(op)
                if matches!(**op, Operator::LockToBone { cp, .. } if cp == point))
        });
        let mut children = self.children.iter();
        born || held || children.any(|child| child.definition.covers_model(point))
    }

    /// Whether anything of it, or of the systems below it, can be seen. The game has many that were
    /// emptied and are started all the same.
    #[must_use]
    pub fn draws(&self) -> bool {
        let mut children = self.children.iter();
        !self.renderers.is_empty() || children.any(|child| child.definition.draws())
    }
}

#[derive(Debug)]
pub struct ChildSystem {
    pub definition: Arc<SystemDefinition>,
    pub ordinal: usize,
    pub delay: f32,
    pub end_cap: bool,
}

// Bounds on untrusted expanded graphs. Reject oversize definitions before allocation,
// without changing the declared particle count or silently truncating descendants.
const MAX_DEPTH: usize = 32;
const MAX_SYSTEMS: usize = 1024;
const MAX_TREE_CAPACITY: usize = 262_144;

pub fn compile(path: &str, resources: &impl Resources) -> Result<CompiledEffect, String> {
    let effect = compile_tree(path, resources, false)?;
    if starts_others_over(&effect.definition) {
        return compile_tree(path, resources, true);
    }
    Ok(effect)
}

/// Whether some system of the tree does. No tree is deeper than `MAX_DEPTH`.
fn starts_others_over(system: &SystemDefinition) -> bool {
    let mut operators = system.operators.iter();
    let mut children = system.children.iter();
    operators.any(|stage| matches!(stage.function, Update::Restart { .. }))
        || children.any(|child| starts_others_over(&child.definition))
}

fn compile_tree(
    path: &str,
    resources: &impl Resources,
    restarts: bool,
) -> Result<CompiledEffect, String> {
    let mut compiler = Compiler {
        resources,
        coverage: Coverage::default(),
        names: BTreeSet::new(),
        ancestors: Vec::new(),
        remaining: MAX_SYSTEMS,
        restarts,
    };
    let system = resources
        .system(path)
        .map_err(|error| format!("{path}: {error}"))?;
    let definition = compiler.expand(path, &system)?;
    compiler.coverage.unique = compiler.names.len();
    Ok(CompiledEffect {
        definition,
        coverage: compiler.coverage,
    })
}

struct Compiler<'a, R> {
    resources: &'a R,
    coverage: Coverage,
    names: BTreeSet<Arc<str>>,
    ancestors: Vec<Arc<str>>,
    remaining: usize,
    /// Whether some system of the tree starts others over.
    restarts: bool,
}

impl<R: Resources> Compiler<'_, R> {
    fn expand(&mut self, path: &str, decoded: &Decoded) -> Result<Arc<SystemDefinition>, String> {
        let system = &decoded.system;
        system
            .validate()
            .map_err(|error| format!("{path}: {error}"))?;
        let path = Arc::<str>::from(path);
        if self.ancestors.contains(&path) {
            return Err(format!("cycle in particle tree at {path}"));
        }
        if self.ancestors.len() == MAX_DEPTH {
            return Err(format!("particle tree deeper than {MAX_DEPTH} at {path}"));
        }
        self.ancestors.push(path.clone());
        self.names.insert(path.clone());
        self.coverage.systems += 1;
        self.coverage.capacity += system.max_particles as usize;
        if self.coverage.capacity > MAX_TREE_CAPACITY {
            return Err(format!(
                "particle tree capacity exceeds {MAX_TREE_CAPACITY} at {path}"
            ));
        }
        let mut children = Vec::with_capacity(system.children.len());
        for (ordinal, child) in system.children.iter().enumerate() {
            self.remaining -= 1;
            if self.remaining == 0 {
                return Err(format!(
                    "particle tree exceeds {MAX_SYSTEMS} systems at {path}"
                ));
            }
            self.coverage.delayed += usize::from(child.delay > 0.);
            self.coverage.end_caps += usize::from(child.end_cap);
            let source = match self.resources.system(&child.path) {
                Ok(source) => source,
                Err(error) => {
                    self.coverage.missing_occurrences += 1;
                    self.coverage
                        .missing_children
                        .insert(child.path.clone(), error);
                    continue;
                }
            };
            let definition = self.expand(&child.path, &source)?;
            children.push(ChildSystem {
                definition,
                ordinal,
                delay: child.delay,
                end_cap: child.end_cap,
            });
        }
        self.ancestors.pop();
        let mut program = self.lower(path, children, decoded)?;
        if let Some(most) = room::most_alive(&program, self.restarts) {
            // One without any may still have others below it that go by its age.
            program.room = most.max(1).min(program.max_particles);
        }
        self.coverage.room += program.room;
        Ok(Arc::new(program))
    }
}

impl<R: Resources> Compiler<'_, R> {
    fn lower(
        &mut self,
        path: Arc<str>,
        children: Vec<ChildSystem>,
        decoded: &Decoded,
    ) -> Result<SystemDefinition, String> {
        let system = &decoded.system;
        let max_step_us = (f64::from(system.max_time_step) * 1_000_000.).round() as u64;
        if max_step_us == 0 {
            return Err(format!(
                "{path}: maximum step is below one game microsecond"
            ));
        }
        let mut missing = BTreeMap::new();
        let snapshot = if let Some(snapshot) = &system.snapshot {
            match CpSnapshot::try_from(snapshot) {
                Ok(snapshot) => Some((
                    stages::cp(system.snapshot_control_point),
                    Arc::new(snapshot),
                )),
                Err(cause) => {
                    missing.insert(format!("snapshot ({cause})"), 1);
                    None
                }
            }
        } else {
            if let Some(file) = &system.snapshot_file {
                *self.coverage.unresolved.entry(file.clone()).or_default() += 1;
            }
            None
        };
        let pre_emission = lower_list(
            &system.pre_emission,
            &mut missing,
            |ordinal, class, phase| {
                let op = decoded
                    .pre
                    .get(&ordinal)
                    .cloned()
                    .or_else(|| stages::pre_emission(class, phase))?;
                Some((
                    op.reads(),
                    matches!(op, PreEmission::SetSingleControlPointPosition { .. }),
                    op,
                ))
            },
        );
        let emitters = lower_emitters(&system.emitters, &mut missing, |index, class, _| {
            let emitter = if let Some(keys) = decoded.event_births.get(&index) {
                Emitter::compile(&keys.steady)?.at_events(keys.event, keys.share)?
            } else if let Some(keys) = decoded.shared_rates.get(&index) {
                Emitter {
                    per_parent: keys.1,
                    ..Emitter::compile(&keys.0)?
                }
            } else {
                Emitter::compile(class)?
            };
            Some((emitter.reads(), emitter.continuous(), emitter))
        });
        let mut initializers = Vec::new();
        for (ordinal, init) in system.initializers.iter().enumerate() {
            let op = match &init.class {
                source::Initializer::RandomNamedModelSequence(named) => {
                    self.named_sequence(system, named)
                }
                source::Initializer::SequenceLifetime { framerate } if *framerate > 0. => {
                    self.sequence_lifetime(system, *framerate)
                }
                source::Initializer::Unsupported(_)
                    if let Some(counted) = decoded.counted_sequences.get(&ordinal) =>
                {
                    self.counted_sequence(system, counted)
                }
                _ => decoded
                    .initializers
                    .get(&ordinal)
                    .cloned()
                    .or_else(|| attributes::initializer(&init.class)),
            };
            let Some(op) = op else {
                record(&mut missing, &init.class);
                continue;
            };
            let Some(stage) = schedule(
                ordinal,
                &init.timing,
                op.reads(),
                // The game tells none of them how strong it is: they run whole at any strength.
                true,
                op,
            ) else {
                record_timing(&mut missing, &init.class, &init.timing);
                continue;
            };
            initializers.push(stage);
        }
        let mut operators = lower_list(&system.operators, &mut missing, |ordinal, class, _| {
            if let Some(op) = decoded.operators.get(&ordinal) {
                return Some((
                    op.reads(),
                    op.scales_with_strength(),
                    Update::Particle(Box::new(op.clone())),
                ));
            }
            if let Some(switch) = decoded.sequence_switches.get(&ordinal) {
                let op = self.sequence_switch(system, switch)?;
                return Some((op.reads(), false, Update::Particle(Box::new(op))));
            }
            if let Some(&(cp, field, place)) = decoded.holds.get(&ordinal) {
                return Some((CpMask::EMPTY, false, Update::Hold { cp, field, place }));
            }
            if let Some(&(input, output)) = decoded.headings.get(&ordinal) {
                return Some((
                    CpMask::of(input),
                    false,
                    Update::OrientToTravel { input, output },
                ));
            }
            if let Some(&ground) = decoded.ground_orientations.get(&ordinal) {
                return Some((
                    CpMask::of(ground.input),
                    false,
                    Update::OrientToGround {
                        input: ground.input,
                        output: ground.output,
                        trace_length: ground.trace_length,
                        trace_offset: ground.trace_offset,
                        stops_at_water: ground.stops_at_water,
                    },
                ));
            }
            update(class)
        });
        settle_color_shifts(&mut operators);
        let forces = lower_list(&system.forces, &mut missing, |ordinal, class, _| {
            let force = decoded
                .forces
                .get(&ordinal)
                .cloned()
                .or_else(|| stages::force_of(class))?;
            Some((force.reads(), true, force))
        });
        let constraints = lower_list(&system.constraints, &mut missing, |ordinal, class, _| {
            let constraint = decoded
                .constraints
                .get(&ordinal)
                .cloned()
                .or_else(|| crate::geometry::Constraint::compile(class))?;
            Some((constraint.reads(), false, constraint))
        });
        let constant = &system.constants;
        let defaults = ParticleDefaults {
            color_rgb: Vec3::new(constant.color[0], constant.color[1], constant.color[2]),
            alpha: constant.color[3],
            radius: constant.radius,
            lifetime: constant.lifetime,
            rotation: constant.rotation,
            rot_speed: constant.rotation_speed,
            sequence: constant.sequence.max(0.) as u32,
            second_sequence: decoded.second_sequence,
            normal: Vec3::from_array(constant.normal),
            trail_length: 0.1,
            last_slot_is_one: system.behavior_version >= 12,
            ..ParticleDefaults::default()
        };
        let given = |pick| {
            initializers.iter().any(|init| init.function.gives(pick))
                || operators.iter().any(
                    |update| matches!(&update.function, Update::Particle(op) if op.gives(pick)),
                )
        };
        let never_whole = system.operators.iter().any(leaves_a_trace_of_its_fade);
        let renderers = lower_list(
            &system.renderers,
            &mut self.coverage.renderer_gaps,
            |i, class, _| {
                let mut extras = decoded.renderer_extras.get(&i).copied().unwrap_or_default();
                extras.parts = extras.parts.settled(given, defaults);
                extras.shadeless |= never_whole;
                let renderer = Renderer::compile(
                    class,
                    decoded.shakes.get(&i).copied(),
                    decoded.blobs.get(&i).cloned(),
                    extras,
                    self.resources,
                    &mut self.coverage.unresolved,
                )?;
                Some((renderer.needs, true, renderer))
            },
        );
        let reads_no_point = children.is_empty()
            && emitters
                .iter()
                .all(|stage| stage.function.reads().is_empty())
            && initializers
                .iter()
                .all(|stage| stage.function.reads().is_empty())
            && operators.iter().all(|stage| match &stage.function {
                Update::Particle(op) => op.reads().is_empty(),
                _ => false,
            });
        if reads_no_point {
            // It only says where a point is.
            missing.remove("C_OP_SetControlPointToPlayer");
        }
        let unsupported = missing.values().sum();
        let unbound_renderers = system.renderers.len() - renderers.len();
        let runnable = missing.is_empty() && (system.snapshot_file.is_none() || snapshot.is_some());
        for (class, count) in missing {
            *self.coverage.unsupported.entry(class).or_default() += count;
        }
        self.coverage.stages += system.pre_emission.len()
            + system.emitters.len()
            + system.initializers.len()
            + system.operators.len()
            + system.forces.len()
            + system.constraints.len();
        self.coverage.renderers += system.renderers.len();
        Ok(SystemDefinition {
            path,
            children,
            max_particles: system.max_particles as usize,
            room: system.max_particles as usize,
            initial_particles: system.initial_particles as usize,
            max_step_us,
            head_start_us: (f64::from(decoded.head_start) * 1_000_000.).round() as u64,
            group: system.group,
            defaults,
            pre_emission,
            emitters,
            initializers,
            operators,
            forces,
            constraints,
            renderers,
            snapshot,
            runnable,
            unsupported,
            unbound_renderers,
            is_numbered: decoded.is_numbered,
        })
    }

    fn named_sequence(
        &mut self,
        system: &source::System,
        named: &source::NamedModelSequence,
    ) -> Option<Initializer> {
        use crate::{ScalarField, SequenceOrder};
        // One that names no field is read as if it named the position, which holds no sequence.
        // Build 7029 leaves the field out 259 times and never names the first sequence, by which 248
        // of those systems draw.
        let field = match named.field {
            source::Field::POSITION => ScalarField::Sequence,
            field => attributes::scalar_field(field)?,
        };
        if named.names.is_empty() {
            return Some(Initializer::NamedSequence {
                indices: [0].into(),
                field,
                order: SequenceOrder::Random,
            });
        }
        let path = if named.model_from_renderer {
            drawn_model(system)?
        } else {
            named.model.as_ref()?
        };
        let order = if named.shuffle {
            if named.names.len() > SequenceOrder::SHUFFLED_LIMIT as usize {
                return None;
            }
            SequenceOrder::Shuffled
        } else if named.linear {
            SequenceOrder::Linear
        } else {
            SequenceOrder::Random
        };
        Some(Initializer::NamedSequence {
            indices: self.sequences(path, &named.names)?.into(),
            field,
            order,
        })
    }

    fn counted_sequence(
        &mut self,
        system: &source::System,
        (counted, names): &(Initializer, [String; 2]),
    ) -> Option<Initializer> {
        let indices = self.sequences(drawn_model(system)?, names)?;
        let mut counted = counted.clone();
        if let Initializer::ParticleNumberToScalar { output, .. } = &mut counted {
            *output = [indices[0] as f32, indices[1] as f32];
        }
        Some(counted)
    }

    fn sequence_switch(
        &mut self,
        system: &source::System,
        switch: &decode::SequenceSwitch,
    ) -> Option<Operator> {
        let path = drawn_model(system)?;
        let [from, into] = &switch.names;
        let from = self.sequences(path, from)?;
        let pairs = from.into_iter().zip(self.sequences(path, into)?);
        let [from, into] = switch.fields;
        Some(Operator::SwitchSequence {
            at: switch.at,
            pairs: pairs.collect(),
            from,
            into,
        })
    }

    /// The places of sequences in the list of their model.
    fn sequences(&mut self, model: &str, names: &[String]) -> Option<Vec<u32>> {
        let indices = self.resources.model_sequences(model, names);
        let indices = indices.filter(|indices| indices.len() == names.len());
        if indices.is_none() {
            let unresolved = &mut self.coverage.unresolved;
            *unresolved.entry(format!("{model} sequences")).or_default() += 1;
        }
        indices
    }

    fn sequence_lifetime(&self, system: &source::System, fps: f32) -> Option<Initializer> {
        let texture = system
            .renderers
            .iter()
            .find_map(|stage| match &stage.class {
                source::Renderer::Sprites(sprite) => sprite.look.texture.as_deref(),
                source::Renderer::Trails(trail) => trail.look.texture.as_deref(),
                _ => None,
            })?;
        let lengths = self.resources.sequence_frames(texture).unwrap_or_default();
        if lengths.contains(&0) {
            return None;
        }
        Some(Initializer::SequenceLifeTime {
            durations: lengths.iter().map(|&count| count as f32 / fps).collect(),
        })
    }
}

fn update(class: &source::Operator) -> Option<(CpMask, bool, Update)> {
    if let Some(writer) = stages::cp_writer(class) {
        return Some((CpMask::EMPTY, false, Update::Write(writer)));
    }
    if let Some(offset) = stages::cp_offset(class) {
        return Some((offset.reads(), false, Update::Offset(offset)));
    }
    if let source::Operator::SetPerChildControlPoint {
        group,
        control_point,
        count,
        first,
        increment,
        per_particle,
        orientation,
    } = class
    {
        let first = stages::scalar_input(first)?;
        let increment = stages::scalar_input(increment)?;
        return Some((
            first.reads().union(increment.reads()),
            false,
            Update::PerChild {
                group: *group,
                cp: stages::cp(*control_point),
                first,
                increment,
                count: (!*per_particle).then_some((*count).max(0) as usize),
                orientation: *orientation,
            },
        ));
    }
    if let source::Operator::RestartAfterDuration {
        duration,
        control_point: None,
        group,
        only_children,
    } = class
    {
        let restart = Update::Restart {
            after: *duration,
            group: only_children.then_some(*group),
        };
        return Some((CpMask::EMPTY, false, restart));
    }
    let op = attributes::operator(class)?;
    Some((
        op.reads(),
        op.scales_with_strength(),
        Update::Particle(Box::new(op)),
    ))
}

fn phase_of(phase: source::EndCap) -> EndCapPhase {
    match phase {
        source::EndCap::Always => EndCapPhase::Always,
        source::EndCap::Off => EndCapPhase::BeforeEndCap,
        source::EndCap::On => EndCapPhase::InEndCap,
    }
}

fn lower_list<S: Class, T>(
    functions: &[source::Function<S>],
    missing: &mut BTreeMap<String, usize>,
    mut lower: impl FnMut(usize, &S, EndCapPhase) -> Option<(CpMask, bool, T)>,
) -> Vec<Stage<T>> {
    functions
        .iter()
        .enumerate()
        .filter_map(|(ordinal, f)| {
            let Some((reads, scales, op)) = lower(ordinal, &f.class, phase_of(f.timing.end_cap))
            else {
                record(missing, &f.class);
                return None;
            };
            let stage = schedule(ordinal, &f.timing, reads, scales, op);
            if stage.is_none() {
                record_timing(missing, &f.class, &f.timing);
            }
            stage
        })
        .collect()
}

fn lower_emitters<S: Class>(
    functions: &[source::Function<S>],
    missing: &mut BTreeMap<String, usize>,
    mut lower: impl FnMut(usize, &S, EndCapPhase) -> Option<(CpMask, bool, Emitter)>,
) -> Vec<Stage<Emitter>> {
    functions
        .iter()
        .enumerate()
        .filter_map(|(ordinal, f)| {
            let Some((reads, scales, op)) = lower(ordinal, &f.class, phase_of(f.timing.end_cap))
            else {
                record(missing, &f.class);
                return None;
            };
            // Continuous emission integrates the gate analytically via `Gate::area`, which only
            // covers piecewise-linear fade/window envelopes (not arbitrary collection-age curves).
            let stage = schedule(ordinal, &f.timing, reads, scales, op)
                .filter(|stage| stage.gate.strength_age.is_none());
            if stage.is_none() {
                record_timing(missing, &f.class, &f.timing);
            }
            stage
        })
        .collect()
}

fn schedule<T>(
    ordinal: usize,
    timing: &source::Timing,
    reads: CpMask,
    scales: bool,
    function: T,
) -> Option<Stage<T>> {
    let mut gate = gate_of(timing)?;
    if !scales && !gate.is_step() {
        return None;
    }
    gate.needs = gate.needs.union(reads);
    Some(Stage {
        ordinal,
        phase: phase_of(timing.end_cap),
        gate,
        once: timing.run_once,
        function,
    })
}

fn gate_of(timing: &source::Timing) -> Option<Gate> {
    use source::{FloatInput, Mapping};
    let mut within = None;
    let mut strength_cp = None;
    let mut strength_age = None;
    match &timing.strength {
        FloatInput::Literal(strength) if *strength >= 1.0 => {}
        FloatInput::Random { min, max, .. } if min.min(*max) >= 1.0 => {}
        FloatInput::CollectionAge(mapping) => match mapping {
            Mapping::Notched {
                range,
                inside: 1.0,
                outside: 0.0,
            } => within = Some(*range),
            Mapping::Curve(curve) => {
                if let Some(span) = span_of(curve) {
                    if span != [f32::MIN, f32::MAX] {
                        within = Some(span);
                    }
                } else {
                    strength_age = Some(Arc::new(stages::scalar_mapping(mapping)?));
                }
            }
            other => {
                strength_age = Some(Arc::new(stages::scalar_mapping(other)?));
            }
        },
        FloatInput::ControlPointComponent {
            control_point,
            component,
            mapping,
        } => {
            let notched = matches!(mapping, Mapping::Notched { .. } | Mapping::Curve(_));
            let (input, output) = match mapping {
                Mapping::Curve(curve) => (span_of(curve)?, [0.0, 1.0]),
                Mapping::Direct => ([0.0, 1.0], [0.0, 1.0]),
                Mapping::Mult(factor) if factor.is_finite() => ([0.0, 1.0], [0.0, *factor]),
                Mapping::Remap {
                    input,
                    output,
                    looped: false,
                    bias: None,
                } if input.iter().chain(output).all(|v| v.is_finite()) => (*input, *output),
                Mapping::Notched {
                    range,
                    inside,
                    outside,
                } if range.iter().chain([inside, outside]).all(|v| v.is_finite()) => {
                    (*range, [*outside, *inside])
                }
                _ => return None,
            };
            strength_cp = Some(crate::gate::CpStrength {
                cp: stages::cp(*control_point),
                component: *component,
                input,
                output,
                notched,
            });
        }
        _ => return None,
    };
    if timing.oscillate < 0.0 {
        return None;
    }
    Some(Gate {
        fade_in: timing.fade_in,
        fade_out: timing.fade_out,
        within,
        strength_cp,
        strength_age,
        period: timing.oscillate,
        needs: CpMask::EMPTY,
    })
}

/// Where a curve lets a function act at all, for one that switches it on and off again once: it is
/// up beyond half of its way from nothing to full.
fn span_of(curve: &source::Curve) -> Option<[f32; 2]> {
    let is_up = |key: &[f32; 4]| key[1] >= 1.0;
    let is_level = |key: &[f32; 4]| is_up(key) || key[1] <= 0.0;
    let keys = &curve.keys;
    if curve.looped || !keys.iter().all(is_level) {
        return None;
    }
    let first = keys.iter().position(is_up)?;
    let last = keys.iter().rposition(is_up)?;
    if !keys[first..=last].iter().all(is_up) {
        return None;
    }
    let halfway = |one: usize, other: usize| f32::midpoint(keys[one][0], keys[other][0]);
    let from = first.checked_sub(1).map(|below| halfway(below, first));
    let to = keys.get(last + 1).map(|_| halfway(last, last + 1));
    Some([from.unwrap_or(f32::MIN), to.unwrap_or(f32::MAX)])
}

fn timing_gap(timing: &source::Timing) -> &'static str {
    use source::{FloatInput, Mapping};
    match &timing.strength {
        FloatInput::Literal(strength) if *strength == 1.0 => {}
        FloatInput::CollectionAge(Mapping::Notched {
            inside: 1.0,
            outside: 0.0,
            ..
        }) => {}
        _ => return "strength",
    }
    if timing.run_once {
        "run_once"
    } else if timing.oscillate != 0.0 {
        "oscillate"
    } else if timing.fade_in != [0.0; 2] || timing.fade_out != [0.0; 2] {
        "fade"
    } else {
        "limit"
    }
}

/// [`record`] under the name of a gap in the function's timing, such as `InitFloat@end_cap`.
fn record_timing(
    unsupported: &mut BTreeMap<String, usize>,
    class: &impl Class,
    timing: &source::Timing,
) {
    let mut gaps = BTreeMap::new();
    record(&mut gaps, class);
    for (name, count) in gaps {
        let key: String = format!("{name}@{}", timing_gap(timing))
            .chars()
            .take(128)
            .collect();
        *unsupported.entry(key).or_default() += count;
    }
}

fn record(unsupported: &mut BTreeMap<String, usize>, class: &impl Class) {
    use std::fmt::Write;
    if let Some(name) = class.unsupported_name() {
        *unsupported
            .entry(name.chars().take(128).collect())
            .or_default() += 1;
        return;
    }
    struct Name {
        text: String,
        done: bool,
    }
    impl Write for Name {
        fn write_str(&mut self, text: &str) -> std::fmt::Result {
            if self.done {
                return Ok(());
            }
            for character in text.chars() {
                if matches!(character, '(' | '{' | ' ') || self.text.len() >= 128 {
                    self.done = true;
                    break;
                }
                self.text.push(character);
            }
            Ok(())
        }
    }
    let mut name = Name {
        text: String::new(),
        done: false,
    };
    write!(&mut name, "{class:?}").expect("Name::write_str is infallible");
    *unsupported.entry(name.text).or_default() += 1;
}

trait Class: std::fmt::Debug {
    fn unsupported_name(&self) -> Option<&str>;
}

/// Has each shift of a colour start from what the functions before it give, where any does.
fn settle_color_shifts(operators: &mut [Stage<Update>]) {
    let mut has_color = false;
    for stage in operators {
        let Update::Particle(operator) = &mut stage.function else {
            continue;
        };
        if let Operator::ShiftColor { is_given, .. } = &mut **operator {
            *is_given = has_color;
        }
        has_color |= operator.gives_color();
    }
}

/// Whether it fades particles in and stops short of the end. Stock writes the alpha only while the
/// fade lasts, so what the last step before its end left stays.
fn leaves_a_trace_of_its_fade(operator: &source::Function<source::Operator>) -> bool {
    let fades_in = matches!(
        operator.class,
        source::Operator::FadeInSimple { time, field: source::Field::ALPHA } if time > 0.0
    );
    fades_in && operator.timing.end_cap != source::EndCap::On
}

/// The model that a system names the sequences of: the first that the first of its renderers of
/// models lists, whatever model a control point has it draw instead.
fn drawn_model(system: &source::System) -> Option<&str> {
    let mut renderers = system.renderers.iter();
    let models = renderers.find_map(|renderer| match &renderer.class {
        source::Renderer::Models(models) => Some(&models.models),
        _ => None,
    });
    let (path, _) = models?.first()?;
    Some(path)
}

macro_rules! classes {
    ($($class:ty),+ $(,)?) => { $(
        impl Class for $class {
            fn unsupported_name(&self) -> Option<&str> {
                match self { Self::Unsupported(name) => Some(name), _ => None }
            }
        }
    )+ };
}

classes!(
    source::PreEmission,
    source::Emitter,
    source::Initializer,
    source::Operator,
    source::Force,
    source::Renderer,
    source::Constraint
);
