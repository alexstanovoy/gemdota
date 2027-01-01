//! Ordered pre-emission, initialization and update functions.

use std::sync::Arc;

use glam::{Quat, Vec3};
use heatel::particle as source;

use crate::{
    attribute::Attribute,
    cp::{ControlPoints, CpIndex, CpMask, Skin},
    emit::EventSource,
    geometry::{Fall, Ground, Projection, Trace},
    math::{
        SplitMix64, atan2, fraction, lattice_noise, length_squared, lerp, lerp_vec, nonnegative,
        normalize, particle_random, power, rotate, sample_box, sine_cycles, smoothstep, turn_about,
        turn_by, value_noise,
    },
    pool::{Departure, Particle, ParticlePool},
    render::Pick,
    repulsion::Repulsion,
    scalar::{Attributes, Bias, Place, ScalarContext, ScalarInput, SetMethod, VectorAttributes},
    vector::VectorInput,
};

/// A vector that a pre-emission function reads each step.
#[derive(serde::Serialize, Clone, Debug)]
pub enum PointVector {
    Literal(Vec3),
    /// One input per component, read with the system's age.
    Components(Box<[ScalarInput; 3]>),
    /// A new draw in the box each time it is read.
    Random {
        min: Vec3,
        max: Vec3,
    },
    /// A control point's position times a scale.
    ControlPoint {
        cp: CpIndex,
        scale: Vec3,
    },
    /// A control point's position less another's.
    ControlPointDelta {
        cp: CpIndex,
        from: CpIndex,
    },
    Input(Box<VectorInput>),
}

impl PointVector {
    fn reads(&self) -> CpMask {
        match self {
            Self::Literal(_) | Self::Random { .. } => CpMask::EMPTY,
            Self::Components(inputs) => inputs
                .iter()
                .fold(CpMask::EMPTY, |mask, input| mask.union(input.reads())),
            Self::ControlPoint { cp, .. } => CpMask::of(*cp),
            Self::ControlPointDelta { cp, from } => CpMask::of(*cp).with(*from),
            Self::Input(input) => input.reads(),
        }
    }

    fn at(&self, points: &ControlPoints, cx: &mut PreContext<'_>) -> Vec3 {
        match self {
            Self::Literal(value) => *value,
            Self::Components(inputs) => {
                let at = cx.scalars(points);
                Vec3::new(
                    inputs[0].eval(&at, cx.rng),
                    inputs[1].eval(&at, cx.rng),
                    inputs[2].eval(&at, cx.rng),
                )
            }
            Self::Random { min, max } => sample_box(cx.rng, *min, *max),
            Self::ControlPoint { cp, scale } => points[*cp].pos * *scale,
            Self::ControlPointDelta { cp, from } => points[*cp].pos - points[*from].pos,
            Self::Input(input) => {
                let at = cx.scalars(points);
                input.eval(&at, cx.rng)
            }
        }
    }
}

/// The way of [`PreEmission::Impact`], by the numbers its function is authored with.
#[derive(serde::Serialize, Clone, Debug)]
pub struct Impact {
    pub input: CpIndex,
    pub output: CpIndex,
    /// None goes where the input faces.
    pub direction: Option<Vec3>,
    pub length: ScalarInput,
    pub start_offset: f32,
    /// How far back along the way from where it ends the output is.
    pub offset: f32,
    /// How many seconds pass until it looks again. None looks once.
    pub every: Option<f32>,
    /// The output goes to the end of a way that meets nothing. Otherwise it stays where it is.
    pub is_put_at_end: bool,
    pub stops_at_water: bool,
}

impl Impact {
    fn apply(
        &self,
        points: &mut ControlPoints,
        state: &mut PreState,
        cx: &mut PreContext<'_>,
    ) -> Applied {
        if cx.system_age < state.due {
            return Applied::Done;
        }
        let Some(terrain) = points.terrain() else {
            return Applied::Unwritten;
        };
        let from = &points[self.input];
        let direction = self.direction.unwrap_or(from.forward);
        let start = from.pos + direction * self.start_offset;
        let length = self.length.eval(&cx.scalars(points), cx.rng);
        let end = start + direction * length;
        let trace = if self.stops_at_water {
            terrain.trace_to_water(start, end)
        } else {
            terrain.trace(start, end)
        };
        let (place, normal) = match trace {
            Trace::Unavailable => return Applied::Unwritten,
            Trace::Hit { position, normal } => (Some(position), normal),
            // The ground is over the start, or out of reach.
            Trace::Beside { position, normal } if (position - end).dot(direction) <= 0. => {
                (Some(position), normal)
            }
            Trace::Beside { .. } | Trace::Miss => (self.is_put_at_end.then_some(end), -direction),
        };
        state.due = self
            .every
            .map_or(f32::INFINITY, |every| cx.system_age + every);
        points.write_facing(self.output, normal);
        if let Some(place) = place {
            points.write_position(self.output, place - direction * self.offset);
        }
        Applied::Ran
    }
}

#[derive(serde::Serialize, Clone, Debug)]
pub enum PreEmission {
    /// Puts a point at a place in a box about another, and leaves it there or draws another place
    /// `every` some seconds (`C_OP_SetRandomControlPointPosition`).
    Scatter {
        cp: CpIndex,
        head: Option<CpIndex>,
        bounds: [Vec3; 2],
        every: Option<f32>,
        orient: bool,
    },
    /// Puts a point where a way from another meets the ground, facing off it
    /// (`C_OP_SetControlPointToImpactPoint`).
    Impact(Box<Impact>),
    /// The scale of the object at one point as the place of another
    /// (`C_OP_SetControlPointFromObjectScale`).
    ObjectScale {
        input: CpIndex,
        output: CpIndex,
    },
    Distance(source::DistanceBetweenCps),
    Remap(source::ControlPointRemap),
    Expression {
        cp: CpIndex,
        axis: u8,
        operation: source::ScalarExpression,
        values: [ScalarInput; 2],
        interpolation: ScalarInput,
        mapping: crate::ScalarMapping,
    },
    Rotate {
        cp: CpIndex,
        axis: Vec3,
        rate: f32,
        /// The point in whose frame the axis is.
        local: Option<CpIndex>,
    },
    Center {
        target: CpIndex,
        offset: Vec3,
        average: bool,
    },
    /// Positions up to four points in the same frame. `None` selects world space.
    SetControlPointPositions {
        relative_to: Option<CpIndex>,
        positions: [Option<(CpIndex, Vec3)>; 4],
        once: bool,
        orient: Option<CpIndex>,
    },
    /// Turns a point to an orientation of pitch, yaw and roll (radians) from the head point's, or
    /// from the world's when there is none. A system with `random` draws the angles once, between
    /// the two sets.
    SetControlPointOrientation {
        cp: CpIndex,
        rotation: [Vec3; 2],
        random: bool,
        head: Option<CpIndex>,
        /// How far the point turns toward the result each step, 1 being all the way. Not read
        /// by a function that runs once.
        share: ScalarInput,
        once: bool,
    },
    /// One component of a point from the mean of an attribute over the particles
    /// (`C_OP_RemapAverageScalarValuetoCP`), mapped from `input` onto `output`. Without particles
    /// the point stays as it is.
    Average {
        field: ScalarField,
        cp: CpIndex,
        axis: usize,
        input: [f32; 2],
        output: [f32; 2],
    },
    /// Maps the source entity's speed to one component of the target position.
    RemapSpeedToCp {
        source: CpIndex,
        target: CpIndex,
        axis: usize,
        input: [f32; 2],
        output: [f32; 2],
    },
    SetSingleControlPointPosition {
        cp: CpIndex,
        relative_to: Option<CpIndex>,
        position: PointVector,
        once: bool,
    },
    /// The shift in hue, saturation and value of a colour point (0..255 a channel) from the
    /// system's own colour, written to another point as `(hue, saturation, value)` when the
    /// enable point's X is set, and as no shift when it is not (`C_OP_HSVShiftToCP`).
    HsvShiftToCp {
        color: CpIndex,
        enable: CpIndex,
        output: CpIndex,
        default_color: Vec3,
    },
    /// Stops the system once it is older than `duration`: it emits no more, and its particles go
    /// at once when `destroy`, its end cap playing when `play_end_cap` (`C_OP_StopAfterCPDuration`).
    /// In the end-cap phase the age is the end cap's, and stopping a stopped system leaves only
    /// its particles to go.
    StopAfter {
        duration: ScalarInput,
        destroy: bool,
        play_end_cap: bool,
        phase: EndCapPhase,
    },
    /// Copies consecutive parent control points (`first_source + k`) onto `child_cp` of the
    /// `k`-th child belonging to `group` (`C_OP_SetParentControlPointsToChildCP`).
    SetParentControlPointsToChildCp {
        group: i32,
        child_cp: CpIndex,
        count: u8,
        first_source: CpIndex,
        orientation: bool,
    },
    /// Runs only `count` of the children of `group`, from the `first`-th of the group on, chosen
    /// as each is born (`C_OP_SelectivelyEnableChildren`); the other children of the group are
    /// never started. A system with one child per case reads its case from a control point.
    SelectivelyEnableChildren {
        group: i32,
        first: ScalarInput,
        count: ScalarInput,
    },
    /// Enables children of `group` starting at `first` as the parent's live particle count grows,
    /// overriding child delays, and optionally stops active children when the count drops
    /// (`C_OP_EnableChildrenFromParentParticleCount`).
    EnableChildrenFromParentCount {
        group: i32,
        first: usize,
        count: ScalarInput,
        disable_children: bool,
        play_end_cap: bool,
        destroy_immediately: bool,
    },
    RepeatedTrigger(Box<crate::RepeatedTrigger>),
    /// Begins the end cap once the system emits no more and what it emitted has lived, or only the
    /// first where `on_emission_end`, for its children as well where `with_children`
    /// (`C_OP_PlayEndCapWhenFinished`).
    EndWhenFinished {
        on_emission_end: bool,
        with_children: bool,
    },
    /// Turns `output`'s forward vector to face `input` (or away from it when `point_away`)
    /// (`C_OP_SetCPOrientationToPointAtCP`).
    SetCpOrientationToPointAtCp {
        input: CpIndex,
        output: CpIndex,
        flat: bool,
        point_away: bool,
        interpolation: ScalarInput,
        avoid_singularity: bool,
    },
}

/// What a pre-emission function keeps from one step to the next.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct PreState {
    ran: bool,
    drawn: Option<Vec3>,
    /// How many times it was due to draw anew.
    pub(crate) round: u64,
    /// The age of the system at which it looks again.
    pub(crate) due: f32,
    /// How many children were started in this cluster, and how many are to follow the first.
    pub(crate) started: i32,
    pub(crate) cluster: Option<i32>,
}

pub(crate) struct PreContext<'a> {
    pub(crate) system_age: f32,
    pub(crate) end_cap_age: f32,
    pub(crate) in_end_cap: bool,
    /// Whether a function that waits for the system to finish has nothing more to wait for.
    pub(crate) has_finished: bool,
    pub(crate) interval: f32,
    pub(crate) pool: &'a ParticlePool,
    pub(crate) strength: f32,
    pub(crate) rng: &'a mut SplitMix64,
}

impl PreContext<'_> {
    /// What of a particle is asked for is that of the eldest, and it is at its beginning before any
    /// is born.
    fn scalars<'a>(&self, points: &'a ControlPoints) -> ScalarContext<'a> {
        let system = ScalarContext::of_system(points, self.system_age, self.end_cap_age);
        let eldest = self.pool.age.first().zip(self.pool.lifetime.first());
        match eldest {
            Some((age, lifetime)) => ScalarContext {
                age: age + self.interval,
                lifetime: *lifetime,
                ..system
            },
            None if self.pool.emitted() == 0 => ScalarContext {
                lifetime: f32::INFINITY,
                ..system
            },
            None => system,
        }
    }
}

impl PreEmission {
    /// The control points it reads, which must hold a value for it to run.
    pub(crate) fn reads(&self) -> CpMask {
        match self {
            Self::SetControlPointPositions {
                relative_to,
                orient,
                ..
            } => relative_to
                .map_or(CpMask::EMPTY, CpMask::of)
                .union(orient.map_or(CpMask::EMPTY, CpMask::of)),
            Self::SetControlPointOrientation { head, share, .. } => {
                head.map_or(CpMask::EMPTY, CpMask::of).union(share.reads())
            }
            Self::Distance(d) => CpMask::of(crate::bridge::stages::cp(d.start))
                .with(crate::bridge::stages::cp(d.end)),
            Self::Remap(r) => CpMask::of(crate::bridge::stages::cp(r.input)),
            Self::Expression {
                values,
                interpolation,
                ..
            } => reads_of(values).union(interpolation.reads()),
            Self::RemapSpeedToCp { source, .. } => CpMask::of(*source),
            Self::Scatter { head, .. } => head.map_or(CpMask::EMPTY, CpMask::of),
            Self::Impact(impact) => CpMask::of(impact.input).union(impact.length.reads()),
            Self::ObjectScale { input, .. } => CpMask::of(*input),
            Self::Rotate { local, .. } => local.map_or(CpMask::EMPTY, CpMask::of),
            Self::SetSingleControlPointPosition {
                relative_to,
                position,
                ..
            } => relative_to
                .map_or(CpMask::EMPTY, CpMask::of)
                .union(position.reads()),
            // A point nobody wrote is no shift, not a gap: most heroes carry no gem colour.
            Self::HsvShiftToCp { .. } => CpMask::EMPTY,
            Self::StopAfter { duration, .. } => duration.reads(),
            Self::Center { .. }
            | Self::Average { .. }
            | Self::EndWhenFinished { .. }
            | Self::SetParentControlPointsToChildCp { .. } => CpMask::EMPTY,
            Self::RepeatedTrigger(trigger) => trigger.reads(),
            Self::SelectivelyEnableChildren { first, count, .. } => {
                first.reads().union(count.reads())
            }
            Self::EnableChildrenFromParentCount { count, .. } => count.reads(),
            Self::SetCpOrientationToPointAtCp {
                input,
                output,
                interpolation,
                ..
            } => CpMask::of(*input)
                .with(*output)
                .union(interpolation.reads()),
        }
    }

    /// Whether it ran: not when a point it reads has no value yet, nor when it runs once and has.
    pub(crate) fn apply(
        &self,
        points: &mut ControlPoints,
        state: &mut PreState,
        cx: &mut PreContext<'_>,
    ) -> Applied {
        if !points.hold(self.reads()) {
            return Applied::Unwritten;
        }
        if self.once() && state.ran {
            return Applied::Done;
        }
        state.ran = true;
        match self {
            Self::Distance(d) => {
                let start = crate::bridge::stages::cp(d.start);
                let end = crate::bridge::stages::cp(d.end);
                let target = crate::bridge::stages::cp(d.output);
                let t = fraction(points[start].pos.distance(points[end].pos), d.input);
                let mut pos = points[target].pos;
                pos[d.component as usize] = lerp(d.output_range, t);
                points.write_position(target, pos);
            }
            Self::Remap(r) => {
                let input = crate::bridge::stages::cp(r.input);
                let output = crate::bridge::stages::cp(r.output);
                let axis = r.input_component.index();
                let value = if r.derivative {
                    if cx.interval == 0. {
                        return Applied::Done;
                    }
                    points.displacement(input)[axis] / cx.interval
                } else {
                    points[input].pos[axis]
                };
                let mapped = lerp(r.output_range, fraction(value, r.input_range));
                let mut pos = points[output].pos;
                pos[r.output_component.index()] =
                    lerp([pos[axis], mapped], r.interpolation.clamp(0., 1.));
                points.write_position(output, pos);
            }
            Self::Expression {
                cp,
                axis,
                operation,
                values,
                interpolation,
                mapping,
            } => {
                let at = cx.scalars(points);
                let [a, b] = values.each_ref().map(|v| v.eval(&at, cx.rng));
                let value = mapping.map(operation.evaluate(a, b));
                let mut pos = points[*cp].pos;
                let axis = *axis as usize;
                pos[axis] = lerp(
                    [pos[axis], value],
                    interpolation.eval(&at, cx.rng).clamp(0., 1.),
                );
                points.write_position(*cp, pos);
            }
            Self::Rotate {
                cp,
                axis,
                rate,
                local,
            } => {
                let axis = local.map_or(*axis, |cp| points[cp].transform_direction(*axis));
                points.write_orientation(*cp, turn_about(axis, cx.system_age * rate))
            }
            Self::Scatter {
                cp,
                head,
                bounds: [low, high],
                every,
                orient,
            } => {
                let round = every.map_or(0, |every| (cx.system_age / every) as u64);
                if state.drawn.is_none() || state.round != round {
                    let mut rng = particle_random(cx.rng.next(), round, 0);
                    state.drawn = Some(sample_box(&mut rng, *low, *high));
                    state.round = round;
                }
                let place = state.drawn.unwrap_or(*low);
                let place = head.map_or(place, |head| points[head].transform_point(place));
                points.write_position(*cp, place);
                if *orient && let Some(head) = *head {
                    points.write_orientation(*cp, points[head].orientation);
                }
            }
            Self::Impact(impact) => return impact.apply(points, state, cx),
            Self::ObjectScale { input, output } => {
                let scale = points[*input].object_scale.unwrap_or(1.0);
                points.write_position(*output, Vec3::splat(scale));
            }
            Self::Center {
                target,
                offset,
                average,
            } => {
                if !cx.pool.is_empty() {
                    let center = if *average {
                        cx.pool.pos.iter().copied().sum::<Vec3>() / cx.pool.len() as f32
                    } else {
                        cx.pool.bounds_center().expect("nonempty particle pool")
                    };
                    points.write_position(*target, center + *offset);
                }
            }
            Self::Average {
                field,
                cp,
                axis,
                input,
                output,
            } => {
                let count = cx.pool.len();
                if count > 0 {
                    let values = (0..count).map(|index| cx.pool.attributes(index).get(*field));
                    let mean = values.sum::<f32>() / count as f32;
                    let mut position = points[*cp].pos;
                    position[*axis] = lerp(*output, fraction(mean, *input));
                    points.write_position(*cp, position);
                }
            }
            Self::SetControlPointPositions {
                relative_to,
                positions,
                orient,
                ..
            } => {
                let world = positions.map(|entry| {
                    entry.map(|(cp, local)| {
                        (
                            cp,
                            relative_to.map_or(local, |frame| points[frame].transform_point(local)),
                        )
                    })
                });
                let turn = orient.map(|point| points[point].orientation);
                for (cp, position) in world.into_iter().flatten() {
                    points.write_position(cp, position);
                    if let Some(turn) = turn {
                        points.write_orientation(cp, turn);
                    }
                }
            }
            Self::SetControlPointOrientation {
                cp,
                rotation: [first, second],
                random,
                head,
                share,
                once,
            } => {
                let angles = if *random {
                    *state.drawn.get_or_insert_with(|| {
                        let draw = Vec3::new(cx.rng.unit(), cx.rng.unit(), cx.rng.unit());
                        *first + (*second - *first) * draw
                    })
                } else {
                    *first
                };
                let turn = turn_by(angles.to_array());
                let target = head.map_or(turn, |head| points[head].orientation * turn);
                let at = cx.scalars(points);
                let share = if *once {
                    1.0
                } else {
                    share.eval(&at, cx.rng).clamp(0.0, 1.0)
                };
                let turned = if share == 1.0 {
                    target
                } else {
                    points[*cp].orientation.slerp(target, share)
                };
                points.write_orientation(*cp, turned);
            }
            Self::RemapSpeedToCp {
                source,
                target,
                axis,
                input,
                output,
            } => {
                let speed = length_squared(points[*source].entity_velocity).sqrt() as f32;
                let mut position = points[*target].pos.to_array();
                if let Some(component) = position.get_mut(*axis) {
                    *component = lerp(*output, fraction(speed, *input));
                    points.write_position(*target, Vec3::from_array(position));
                }
            }
            Self::SetSingleControlPointPosition {
                cp,
                relative_to,
                position,
                ..
            } => {
                let position = position.at(points, cx);
                let world =
                    relative_to.map_or(position, |frame| points[frame].transform_point(position));
                points.write_position(*cp, lerp_vec(points[*cp].pos, world, cx.strength));
            }
            Self::HsvShiftToCp {
                color,
                enable,
                output,
                default_color,
            } => {
                let written = points.written();
                let enabled = written.contains_all(CpMask::of(*enable))
                    && written.contains_all(CpMask::of(*color))
                    && points[*enable].pos.x != 0.0;
                let shift = if enabled {
                    let shifted = hsv(points[*color].pos / 255.0);
                    let own = hsv(*default_color);
                    Vec3::new(shifted.x - own.x, shifted.y - own.y, shifted.z - own.z)
                } else {
                    Vec3::ZERO
                };
                points.write_position(*output, shift);
            }
            Self::StopAfter {
                duration,
                destroy,
                play_end_cap,
                phase,
            } => {
                if !phase.runs(cx.in_end_cap) {
                    return Applied::Ran;
                }
                let age = match phase {
                    EndCapPhase::InEndCap => cx.end_cap_age,
                    EndCapPhase::Always | EndCapPhase::BeforeEndCap => cx.system_age,
                };
                let at = cx.scalars(points);
                if age >= duration.eval(&at, cx.rng) {
                    return Applied::Stop {
                        destroy: *destroy,
                        play_end_cap: *play_end_cap,
                    };
                }
            }
            // Applied per-child in `SystemInstance::step_children` after all pre-emission ops run.
            Self::SetParentControlPointsToChildCp { .. } => {}
            // Read as each child is born, in `SystemInstance::step_children`.
            Self::EndWhenFinished { .. } if cx.has_finished => {
                return Applied::Stop {
                    destroy: false,
                    play_end_cap: true,
                };
            }
            Self::SelectivelyEnableChildren { .. }
            | Self::EnableChildrenFromParentCount { .. }
            | Self::RepeatedTrigger(_)
            | Self::EndWhenFinished { .. } => {}
            Self::SetCpOrientationToPointAtCp {
                input,
                output,
                flat,
                point_away,
                interpolation,
                avoid_singularity,
            } => {
                let mut delta = points[*input].pos - points[*output].pos;
                if *point_away {
                    delta = -delta;
                }
                if *flat {
                    delta.z = 0.0;
                }
                if let Some(dir) = delta.try_normalize() {
                    let at = cx.scalars(points);
                    let t = interpolation.eval(&at, cx.rng).clamp(0., 1.);
                    let old = points[*output].orientation;
                    if *avoid_singularity
                        && let Some(right) = points[*output].up.cross(dir).try_normalize()
                    {
                        points.write_orientation(
                            *output,
                            Quat::from_mat3(&glam::Mat3::from_cols(dir, right, dir.cross(right))),
                        );
                    } else {
                        points.write_facing(*output, dir);
                    }
                    if t < 1. {
                        points
                            .write_orientation(*output, old.slerp(points[*output].orientation, t));
                    }
                }
            }
        }
        Applied::Ran
    }

    fn once(&self) -> bool {
        match self {
            Self::SetControlPointOrientation { once, .. }
            | Self::SetSingleControlPointPosition { once, .. } => *once,
            Self::SetControlPointPositions { once, .. } => *once,
            Self::Distance(d) => d.set_once,
            Self::Remap(_) | Self::Expression { .. } => false,
            Self::Rotate { .. }
            | Self::Scatter { .. }
            | Self::Impact(_)
            | Self::ObjectScale { .. }
            | Self::Center { .. }
            | Self::Average { .. }
            | Self::RemapSpeedToCp { .. }
            | Self::HsvShiftToCp { .. }
            | Self::StopAfter { .. }
            | Self::SetParentControlPointsToChildCp { .. }
            | Self::SelectivelyEnableChildren { .. }
            | Self::EnableChildrenFromParentCount { .. }
            | Self::RepeatedTrigger(_)
            | Self::EndWhenFinished { .. }
            | Self::SetCpOrientationToPointAtCp { .. } => false,
        }
    }
}

/// What came of applying a pre-emission function.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Applied {
    Ran,
    /// It runs once, and has.
    Done,
    /// A point it reads has no value: a gap.
    Unwritten,
    /// The system is to stop (`C_OP_StopAfterCPDuration`).
    Stop {
        destroy: bool,
        play_end_cap: bool,
    },
}

/// In which phase of a system an operator runs (`m_nOpEndCapState`).
#[derive(serde::Serialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum EndCapPhase {
    #[default]
    Always,
    /// Until the system stops.
    BeforeEndCap,
    /// From the moment it stops.
    InEndCap,
}

impl EndCapPhase {
    pub(crate) fn runs(self, in_end_cap: bool) -> bool {
        match self {
            Self::Always => true,
            Self::BeforeEndCap => !in_end_cap,
            Self::InEndCap => in_end_cap,
        }
    }
}

/// Where a system's particles put the control points they set.
#[derive(serde::Serialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum CpWriterTarget {
    /// The system's own points, which its children take with theirs.
    Own,
    /// The points of the children whose group this is.
    Children { group: i32 },
}

/// A function that sets control points to where the particles of a system are
/// (`C_OP_SetChildControlPoints`, `C_OP_SetControlPointsToParticle`).
#[derive(serde::Serialize, Clone, Debug)]
pub struct CpWriter {
    pub target: CpWriterTarget,
    pub first_cp: CpIndex,
    pub count: u8,
    /// The particle the first point takes, in birth order.
    pub first_source: u32,
    /// Counted from the last particle.
    pub reverse: bool,
    /// Each point faces where its particle is heading.
    pub orientation: bool,
    /// Each point takes its yaw orientation directly from the particle's `yaw` attribute.
    pub from_yaw: bool,
}

/// A control point set off from another by how far a third has come along the way between two
/// more (`C_OP_CPOffsetToPercentageBetweenCPs`): a missile that flies at such a point arcs over
/// to its target, the arc flattening as it nears.
#[derive(serde::Serialize, Clone, Debug)]
pub struct CpOffset {
    pub start: CpIndex,
    pub end: CpIndex,
    /// The point whose share of the way is measured.
    pub input: CpIndex,
    /// The point the output is set off from.
    pub origin: CpIndex,
    pub output: CpIndex,
    /// The shares of the way that map to 0 and 1 (may run backwards).
    pub input_range: [f32; 2],
    /// The bias of that mapping (0.5 leaves it linear).
    pub bias: f32,
    /// The share is the distance from the start over the way's length, not the projection on it.
    pub radial: bool,
    /// The offset is in lengths of the way.
    pub scale_offset: bool,
    /// The offset at a mapped share of 1.
    pub offset: Vec3,
}

impl CpOffset {
    /// The control points it reads.
    #[must_use]
    pub fn reads(&self) -> CpMask {
        CpMask::of(self.start)
            .with(self.end)
            .with(self.input)
            .with(self.origin)
    }

    /// The output point's place, from the points' places now.
    #[must_use]
    pub fn place(&self, points: &ControlPoints) -> Vec3 {
        let start = points[self.start].pos;
        let way = points[self.end].pos - start;
        let length = way.length();
        let along = points[self.input].pos - start;
        // A way of no length has been come along all of it.
        let share = if length <= f32::EPSILON {
            1.0
        } else if self.radial {
            along.length() / length
        } else {
            along.dot(way) / (length * length)
        };
        let [low, high] = self.input_range;
        let mapped = if (high - low).abs() <= f32::EPSILON {
            f32::from(share >= high)
        } else {
            ((share - low) / (high - low)).clamp(0.0, 1.0)
        };
        let scale = Bias::standard(mapped, self.bias);
        let offset = self.offset
            * if self.scale_offset {
                scale * length
            } else {
                scale
            };
        points[self.origin].pos + offset
    }
}

#[derive(serde::Serialize, Clone, Debug)]
pub struct Sphere {
    pub point: Option<CpIndex>,
    pub orientation: bool,
    pub local: bool,
    pub exponent: f32,
    pub radius: [ScalarInput; 2],
    pub speed: [ScalarInput; 2],
    pub velocity: [VectorInput; 2],
    pub bias: VectorInput,
    pub absolute: [bool; 3],
}

impl Sphere {
    fn reads(&self) -> CpMask {
        self.point
            .map_or(CpMask::EMPTY, CpMask::of)
            .union(reads_of(&self.radius))
            .union(reads_of(&self.speed))
            .union(self.velocity[0].reads())
            .union(self.velocity[1].reads())
            .union(self.bias.reads())
    }

    fn initialize(
        &self,
        particle: &mut Particle,
        points: &ControlPoints,
        time: f32,
        rng: &mut SplitMix64,
    ) {
        let at = birth_context(points, particle, time);
        let radius = self.radius.each_ref().map(|v| v.eval(&at, rng));
        let speed = self.speed.each_ref().map(|v| v.eval(&at, rng));
        let bias = self.bias.eval(&at, rng);
        let [min, max] = self.velocity.each_ref().map(|v| v.eval(&at, rng));
        let (mut direction, reach) = sample_ball(rng);
        for (i, positive) in self.absolute.iter().enumerate() {
            if *positive {
                direction[i] = direction[i].abs();
            }
        }
        let turn = |v| {
            self.point
                .filter(|_| self.orientation)
                .map_or(v, |cp| points[cp].transform_direction(v))
        };
        // The bias turns the direction. It changes neither how far out along it the particle is
        // nor how fast it leaves, which holds with no radius too.
        let direction = normalize(direction * bias);
        let direction = if self.local {
            turn(direction)
        } else {
            direction
        };
        let center = self.point.map_or(Vec3::ZERO, |cp| points[cp].pos);
        particle.pos = center + direction * lerp(radius, reach);
        let speed = lerp(speed, power(rng.unit(), self.exponent));
        particle.vel += direction * speed + turn(sample_box(rng, min, max));
    }
}

#[derive(serde::Serialize, Clone, Debug)]
pub enum Initializer {
    AgeNoise {
        range: [f32; 2],
        noise: NoiseDomain,
        absolute: bool,
        invert: bool,
    },
    InitialDirection {
        cp: CpIndex,
        axis: Vec3,
        angle: f32,
        scale: f32,
        unit: bool,
    },
    ObjectRadius(CpIndex),
    Ground(Box<Ground>),
    /// Uniform volume within a shell, with optional outward speed in world units per second.
    Sphere(Box<Sphere>),
    InheritVelocity {
        cp: CpIndex,
        scale: f32,
    },
    /// The place of a parent particle, bound to it from then on: the `increment`th one after the
    /// last such child's, or any at random, with its velocity kept by `velocity_scale`.
    CreateFromParent {
        velocity_scale: f32,
        random_seed: i32,
        sub_frame: bool,
        increment: f32,
        random: bool,
    },
    /// A lifetime that lasts until it comes down.
    LiveUntilLanded(Fall),
    /// One of the places where particles of the parent come down, and a random step from there
    /// between two corners, by the ground's normal if `on_normal`. While there is no such place
    /// yet, nothing is born (`C_INIT_CreateFromPlaneCache`).
    CreateWhereLanded {
        bounds: [Vec3; 2],
        on_normal: bool,
    },
    /// A field of the parent particle this one is bound to, copied as it is born.
    InheritFromParent {
        field: ParticleField,
        scale: f32,
        lineage: Lineage,
    },
    CreateWithinBox {
        cp: CpIndex,
        bounds: Box<[VectorInput; 2]>,
        local: bool,
    },
    PositionOffset {
        bounds: Box<[VectorInput; 2]>,
        local_to: Option<CpIndex>,
        proportional: bool,
    },
    /// A position on an epitrochoid, the curve a point of a circle rolling around another draws,
    /// in the plane of two axes of a control point.
    CreateInEpitrochoid {
        cp: CpIndex,
        components: [Option<u8>; 2],
        /// Radians along the curve per second of creation time, or per particle if `by_count`.
        density: ScalarInput,
        offset: ScalarInput,
        radius: Box<[ScalarInput; 2]>,
        by_count: bool,
        local: bool,
        /// Added to the position the particle has, not set from the control point's.
        add_to_position: bool,
    },
    /// Positions on a ring about a control point, moving out of it. The ring lies in the point's
    /// XY plane, turned by `angles` (pitch about Y, yaw about Z, roll about X).
    RingWave {
        cp: CpIndex,
        /// Particles per turn when they are spaced evenly in birth order, `None` at random. At -1
        /// all the particles of the system make one turn.
        even_per_turn: Option<ScalarInput>,
        radius: ScalarInput,
        /// A random offset of the radius, between nothing and this.
        thickness: ScalarInput,
        /// The two ends of the speed out; a particle's speed is drawn between them.
        speed: [ScalarInput; 2],
        /// In degrees.
        angles: Box<[ScalarInput; 3]>,
        /// The speed out has no part along the ring's normal.
        level_velocity: bool,
    },
    /// A velocity drawn between two corners in a control point's frame, and a speed in a random
    /// direction drawn between the two ends of `speed`.
    VelocityRandom {
        cp: CpIndex,
        bounds: Box<[VectorInput; 2]>,
        speed: [ScalarInput; 2],
        /// Given for each frame rather than each second.
        per_frame: bool,
    },
    /// A vector attribute from a control point's position, mapped per axis from `input` to
    /// `output` and held between the output's corners (`C_INIT_RemapCPtoVector`), added to what
    /// it holds when `offset` and written by `method`.
    RemapPointToVector {
        cp: CpIndex,
        field: VectorField,
        input: [Vec3; 2],
        output: [Vec3; 2],
        offset: bool,
        method: SetMethod,
    },
    /// A velocity that a control point's orientation turns, times `scale`
    /// (`C_INIT_VelocityFromCP`).
    VelocityFromCp {
        /// The frame the velocity is in, the world's when none.
        cp: Option<CpIndex>,
        velocity: VectorInput,
        scale: f32,
    },
    /// The position stretched in a control point's frame by a factor drawn between two corners,
    /// the previous position by `previous_scale` of it (`C_INIT_PositionWarp`).
    PositionWarp {
        cp: CpIndex,
        scale: Box<[VectorInput; 2]>,
        scale_cp: Option<CpIndex>,
        radius: Option<u8>,
        time: f32,
        start: f32,
        invert: bool,
        by_count: bool,
        previous_scale: f32,
    },
    /// An attribute from an input (`C_INIT_InitFloat`): `share` of the way from what it holds to
    /// what `method` makes of the input's value.
    Set {
        field: ScalarField,
        method: SetMethod,
        input: ScalarInput,
        share: ScalarInput,
    },
    /// An attribute from how far the particle is born from a control point
    /// (`C_INIT_DistanceToCPInit`): the distance, scaled per axis, mapped from `input` onto
    /// `output` with `bias` (0.5 linear) and written by `method`; `active_range` leaves a particle
    /// born outside `input` as it is.
    DistanceToCp {
        field: ScalarField,
        cp: CpIndex,
        input: [ScalarInput; 2],
        output: [ScalarInput; 2],
        method: SetMethod,
        active_range: bool,
        scale: Vec3,
        bias: f32,
    },
    /// A vector attribute from an input (`C_INIT_InitVec`): what `method` makes of the input's
    /// value. A position may be given to the previous position too.
    SetVector {
        field: VectorField,
        method: SetMethod,
        input: VectorInput,
        write_previous: bool,
    },
    /// An attribute from the particle's number in emission order: `input` mapped onto `output`,
    /// a particle outside the input range skipped (`active_range`) or held at its end.
    ParticleNumberToScalar {
        field: ScalarField,
        input: [i64; 2],
        output: [f32; 2],
        active_range: bool,
        /// The input counts from the last of the batch's particles.
        invert: bool,
        /// The number counts again from the start past the input's end.
        wrap: bool,
        /// Bends the output, which is in 0..=1 then; 0.5 leaves it as it is.
        bias: f32,
        method: SetMethod,
    },
    YawFlip(f32),
    SecondSequence([u32; 2]),
    RandomColor {
        glow: bool,
        min: Vec3,
        max: Vec3,
    },
    Noise {
        field: ScalarField,
        output: [f32; 2],
        noise: NoiseDomain,
        absolute: bool,
        invert: bool,
    },
    VelocityNoise {
        bounds: Box<[VectorInput; 2]>,
        noise: NoiseDomain,
        absolute: [bool; 3],
        invert: [bool; 3],
        local_to: Option<CpIndex>,
        /// Given for each frame rather than each second.
        per_frame: bool,
    },
    /// Turns a particle as a control point is turned (`C_INIT_RemapQAnglesToRotation`).
    PointAngles {
        cp: CpIndex,
        offset: Vec3,
    },
    Relation(crate::BirthRelation),
    NamedSequence {
        field: ScalarField,
        indices: Arc<[u32]>,
        order: SequenceOrder,
    },
    /// One of a list of sequences, each as likely as its weight, or one after another for as many
    /// particles as its weight when `is_linear`.
    WeightedSequence {
        sequences: Arc<[(u32, f32)]>,
        is_linear: bool,
    },
    /// A speed out of the middle of the box that the particle was placed in
    /// (`C_INIT_InitialVelocityFromHitbox`).
    LeaveBox {
        speed: [f32; 2],
    },
    Repulsion(Repulsion),
    /// Inclusive sequence indices.
    RandomSequence {
        range: [u32; 2],
        order: SequenceOrder,
    },
    /// Sequence-indexed lifetimes in seconds. A missing sequence is an input error.
    SequenceLifeTime {
        durations: Arc<[f32]>,
    },
    /// Offsets `particle.normal` by a random 3D vector (`C_INIT_NormalOffset`).
    NormalOffsetVec {
        cp: CpIndex,
        min: Vec3,
        max: Vec3,
        local: bool,
        normalize: bool,
    },
    /// Sets `particle.normal` along an axis (`0..2` = `+X/+Y/+Z`, `3..5` = `-X/-Y/-Z`) of `cp`.
    NormalAlignToCp {
        cp: CpIndex,
        axis: u8,
    },
    /// Position or bind a particle using the actual geometry on the point.
    OnModel(Box<ModelPlacement>),
    /// Binds a position and normal. Samples cycle in birth order, or are drawn at random, or
    /// counted from the last; `local` is the control point whose space the points are in.
    InitFromCpSnapshot {
        cp: CpIndex,
        local: Option<CpIndex>,
        random: bool,
        reverse: bool,
    },
    InitSkinnedPositionFromCpSnapshot {
        cp: CpIndex,
        start: u32,
        random: bool,
        set_normal: bool,
        rigid: bool,
    },
    /// All that a status effect paints its bearer with (`C_INIT_StatusEffect`).
    StatusEffect(Box<crate::StatusLook>),
    /// One component of a vector, drawn between two numbers (`C_INIT_RandomVectorComponent`).
    RandomComponent {
        field: VectorField,
        component: usize,
        range: [f32; 2],
    },
    /// Orients an angle attribute (`ROLL` or `YAW`) to face `cp` on the ground plane.
    Orient2dRelToCp {
        cp: CpIndex,
        field: ScalarField,
        offset_rad: f32,
    },
    /// Initializes particle RGB color from a control point's XYZ (`C_INIT_InitVec` on `COLOR`).
    /// Accepts both normalized `[0, 1]` and `[0, 255]` RGB encodings.
    InitColorFromCp {
        cp: CpIndex,
        scale: Vec3,
        method: SetMethod,
    },
    /// Places particles sequentially along the path between `start` and `end` control points
    /// (`C_INIT_CreateSequentialPath` / `C_INIT_CreateSequentialPathV2`).
    CreateSequentialPath {
        pairs: bool,
        save: bool,
        path: crate::geometry::Path,
        count: ScalarInput,
        max_distance: ScalarInput,
        looped: bool,
    },
    /// The sprite sequence of a glyph of a message spelled by the components of `cp`'s position
    /// (`C_INIT_SequenceFromCP`): the birth's particles take the digits of the highest component
    /// first, least significant digit first, each as `10 * component + digit`. A component below
    /// one spells nothing; a particle past the message keeps its sequence, or is killed.
    SequenceFromCp {
        cp: CpIndex,
        kill_unused: bool,
    },
    AlongPath {
        path: crate::geometry::Path,
        spread: f32,
    },
    SpiralSphere(Box<SpiralSphere>),
    /// The seeds of a sunflower on the ground plane about a control point
    /// (`C_INIT_CreatePhyllotaxis`): each particle stands `turn` radians on from the last and
    /// further out, the last ones `(core + size) * scale` away, and its radius grows by its number.
    Phyllotaxis {
        cp: CpIndex,
        /// On the ground of the point rather than of the world.
        local: bool,
        /// Bends how far out the numbers are; 0.5 leaves it as it is.
        bias: f32,
        scale_cp: Option<CpIndex>,
        core: f32,
        size: f32,
        turn: f32,
        smallest: f32,
        growth: f32,
        growth_to: Option<f32>,
    },
}

/// The frames a second that a velocity given for each frame is for. The game takes what it draws,
/// so there such a velocity depends on the screen.
pub(crate) const DRAWN_FRAMES: f32 = 60.0;

/// Particles laid down a sphere from its top to its bottom (`C_INIT_CreateSpiralSphere`).
#[derive(serde::Serialize, Clone, Debug)]
pub struct SpiralSphere {
    pub origin: CpIndex,
    /// The point whose X, Y and Z scale the radius, the density and the speed.
    pub scales: Option<CpIndex>,
    pub radius: ScalarInput,
    /// How many there are from the top to the bottom.
    pub density: ScalarInput,
    /// The density is for each of the particles born together.
    pub by_count: bool,
    pub speed: [ScalarInput; 2],
}

impl SpiralSphere {
    fn reads(&self) -> CpMask {
        let own = CpMask::of(self.origin)
            .union(self.radius.reads())
            .union(self.density.reads())
            .union(reads_of(&self.speed));
        self.scales.map_or(own, |cp| own.with(cp))
    }
}

/// The way from the middle to a particle by its number: each stands a golden angle on from the last
/// and a step lower. After the last step, which is below the bottom, the next is at the top again.
fn spiral_down(number: u64, density: f32) -> Vec3 {
    const GOLDEN_ANGLE: f32 = 2.399_963_1;
    let number = (number % (density.max(0.) as u64 + 1)) as f32;
    let height = 1. - (2. * number + 1.) / density.max(1.);
    let across = (1. - height * height).max(0.).sqrt();
    let (sin, cos) = libm::sincosf(number * GOLDEN_ANGLE);
    Vec3::new(across * cos, across * sin, height)
}

pub(crate) struct Birth<'a> {
    pub creation_time: f32,
    /// What it is born of, if that is an event.
    pub event: Option<EventSource<'a>>,
    pub batch_index: usize,
    /// How many are born with it.
    pub births: u64,
    pub seed: u64,
    pub subframe: f32,
}

impl Initializer {
    /// Whether it gives its particles a number of their own to pick by.
    pub(crate) fn gives(&self, pick: Pick) -> bool {
        match (self, pick) {
            (
                Self::Set { field, .. }
                | Self::DistanceToCp { field, .. }
                | Self::ParticleNumberToScalar { field, .. }
                | Self::Noise { field, .. }
                | Self::Orient2dRelToCp { field, .. }
                | Self::NamedSequence { field, .. }
                | Self::Relation(crate::BirthRelation::Facing { field, .. }),
                Pick::Scalar(wanted),
            ) => *field == wanted,
            (Self::InheritFromParent { field, .. }, _) => field.is(pick),
            (
                Self::RandomSequence { .. }
                | Self::WeightedSequence { .. }
                | Self::SequenceFromCp { .. },
                _,
            ) => pick == Pick::SEQUENCE,
            (Self::SecondSequence(_), _) => pick == Pick::SECOND_SEQUENCE,
            (Self::YawFlip(_), _) => pick == Pick::Scalar(ScalarField::Yaw),
            (Self::PointAngles { .. }, Pick::Scalar(wanted)) => matches!(
                wanted,
                ScalarField::Pitch | ScalarField::Yaw | ScalarField::Rotation
            ),
            (Self::SequenceLifeTime { .. }, _) => pick == Pick::Scalar(ScalarField::Lifetime),
            (Self::ObjectRadius(_) | Self::Phyllotaxis { .. }, _) => {
                pick == Pick::Scalar(ScalarField::Radius)
            }
            _ => false,
        }
    }

    /// The control points it reads, which must hold a value for it to run.
    pub(crate) fn reads(&self) -> CpMask {
        match self {
            Self::AlongPath { path, .. } => path.reads(),
            Self::SpiralSphere(spiral) => spiral.reads(),
            Self::Relation(relation) => relation.reads(),
            Self::CreateInEpitrochoid {
                cp,
                density,
                offset,
                radius,
                ..
            } => CpMask::of(*cp)
                .union(density.reads())
                .union(offset.reads())
                .union(reads_of(radius.as_ref())),
            Self::InitialDirection { cp, .. }
            | Self::InheritVelocity { cp, .. }
            | Self::InitSkinnedPositionFromCpSnapshot { cp, .. }
            | Self::NormalAlignToCp { cp, .. }
            | Self::NormalOffsetVec { cp, .. }
            | Self::Orient2dRelToCp { cp, .. }
            | Self::InitColorFromCp { cp, .. }
            | Self::SequenceFromCp { cp, .. } => CpMask::of(*cp),
            Self::Phyllotaxis { cp, scale_cp, .. } => {
                scale_cp.map_or(CpMask::of(*cp), |scale| CpMask::of(*cp).with(scale))
            }
            Self::InitFromCpSnapshot { cp, local, .. } => {
                local.map_or(CpMask::of(*cp), |local| CpMask::of(*cp).with(local))
            }
            Self::CreateSequentialPath {
                path,
                count,
                max_distance,
                pairs,
                ..
            } => path
                .points_read(*pairs)
                .union(count.reads())
                .union(max_distance.reads()),
            Self::OnModel(m) => m.reads(),
            Self::Repulsion(repulsion) => repulsion.reads(),
            Self::Sphere(s) => s.reads(),
            Self::RingWave {
                cp,
                even_per_turn,
                radius,
                thickness,
                speed,
                angles,
                ..
            } => CpMask::of(*cp)
                .union(reads_of(even_per_turn.as_slice()))
                .union(reads_of(angles.as_ref()))
                .union(radius.reads())
                .union(thickness.reads())
                .union(reads_of(speed)),
            Self::VelocityRandom {
                cp, bounds, speed, ..
            } => CpMask::of(*cp)
                .union(bounds[0].reads())
                .union(bounds[1].reads())
                .union(reads_of(speed)),
            Self::RemapPointToVector { cp, .. } => CpMask::of(*cp),
            Self::PositionWarp {
                cp,
                scale,
                scale_cp,
                ..
            } => scale_cp
                .map_or(CpMask::of(*cp), |other| CpMask::of(*cp).with(other))
                .union(scale[0].reads())
                .union(scale[1].reads()),
            Self::VelocityFromCp { cp, velocity, .. } => {
                cp.map_or(CpMask::EMPTY, CpMask::of).union(velocity.reads())
            }
            Self::PositionOffset {
                local_to, bounds, ..
            } => local_to
                .map_or(CpMask::EMPTY, CpMask::of)
                .union(bounds[0].reads())
                .union(bounds[1].reads()),
            Self::CreateWithinBox { cp, bounds, .. } => CpMask::of(*cp)
                .union(bounds[0].reads())
                .union(bounds[1].reads()),
            Self::VelocityNoise {
                local_to, bounds, ..
            } => local_to
                .map_or(CpMask::EMPTY, CpMask::of)
                .union(bounds[0].reads())
                .union(bounds[1].reads()),
            Self::ObjectRadius(cp) | Self::PointAngles { cp, .. } => CpMask::of(*cp),
            Self::Ground(ground) => ground.reads(),
            Self::Set { input, .. } => input.reads(),
            Self::SetVector { input, .. } => input.reads(),
            Self::DistanceToCp {
                cp, input, output, ..
            } => input
                .iter()
                .chain(output)
                .fold(CpMask::of(*cp), |mask, value| mask.union(value.reads())),
            Self::CreateFromParent { .. }
            | Self::LiveUntilLanded(_)
            | Self::CreateWhereLanded { .. }
            | Self::InheritFromParent { .. }
            | Self::ParticleNumberToScalar { .. }
            | Self::AgeNoise { .. }
            | Self::YawFlip(_)
            | Self::SecondSequence(_)
            | Self::RandomColor { .. }
            | Self::Noise { .. }
            | Self::NamedSequence { .. }
            | Self::WeightedSequence { .. }
            | Self::LeaveBox { .. }
            | Self::RandomSequence { .. }
            | Self::SequenceLifeTime { .. }
            | Self::StatusEffect(_)
            | Self::RandomComponent { .. } => CpMask::EMPTY,
        }
    }

    /// `creation_time` is the system's age when the particle is born, and `batch_index` its place
    /// among the particles born with it.
    pub(crate) fn apply(
        &self,
        particle: &mut Particle,
        points: &ControlPoints,
        parent: Option<&ParticlePool>,
        rng: &mut SplitMix64,
        birth: Birth<'_>,
    ) {
        let Birth {
            creation_time,
            event,
            batch_index,
            births,
            seed,
            subframe,
        } = birth;
        match *self {
            Self::AlongPath { path, spread } => {
                let extent = Vec3::splat(spread);
                particle.pos =
                    path.evaluate(points, rng.unit(), seed) + sample_box(rng, -extent, extent);
            }
            Self::SpiralSphere(ref spiral) => {
                let mut value = |input| birth_value(input, points, particle, rng, creation_time);
                let (radius, density) = (value(&spiral.radius), value(&spiral.density));
                let speed = spiral.speed.each_ref().map(value);
                let [wide, dense, fast] = spiral
                    .scales
                    .map_or([1.; 3], |cp| points[cp].pos.to_array());
                let together = if spiral.by_count { births as f32 } else { 1. };
                let way = spiral_down(particle.id, density * dense * together);
                let place = points[spiral.origin].transform_point(way * radius * wide);
                let away = (place - points[spiral.origin].pos).normalize_or_zero();
                particle.pos = place;
                particle.vel += away * rng.range(speed) * fast;
            }
            Self::Phyllotaxis {
                cp,
                local,
                bias,
                scale_cp,
                core,
                size,
                turn,
                smallest,
                growth,
                growth_to,
            } => {
                let count = particle.birth_place.count.max(1) as f32;
                let number = particle.birth_place.slot as f32;
                let frac = number / count;
                let (sin, cos) = libm::sincosf(number * turn);
                let scale = scale_cp.map_or(1.0, |scale_cp| points[scale_cp].pos.x);
                let distance = (core + size * Bias::standard(frac.sqrt(), bias)) * scale;
                let step = Vec3::new(cos, sin, 0.) * distance;
                particle.pos = if local {
                    points[cp].transform_point(step)
                } else {
                    points[cp].pos + step
                };
                let scale_radius = match growth_to {
                    Some(to) => smallest + growth + (to - growth) * frac,
                    None => smallest + growth * (std::f32::consts::TAU * 0.1 * number).sqrt(),
                };
                particle.radius *= scale_radius;
            }
            Self::InitialDirection {
                cp,
                axis,
                angle,
                scale,
                unit,
            } => {
                let mut direction = particle.pos - points[cp].pos;
                if unit {
                    direction = crate::math::radial_normal(direction);
                }
                if angle != 0.
                    && let Some(axis) = axis.try_normalize()
                {
                    direction = rotate(turn_about(axis, angle), direction);
                }
                particle.normal = direction * scale;
            }
            Self::AgeNoise {
                range,
                noise,
                absolute,
                invert,
            } => {
                let v = noise.sample(particle.pos, creation_time, 0, absolute, invert);
                particle.age = particle.lifetime * lerp(range, v).clamp(0., 1.);
            }
            // The game asks how large the object is drawn, and an unknown one is as large as its model.
            Self::ObjectRadius(cp) => particle.radius = points[cp].object_scale.unwrap_or(1.0),
            Self::Ground(ref ground) => {
                let at = birth_context(points, particle, creation_time);
                match ground.project(&at, rng) {
                    Projection::Missing => particle.missing_input = true,
                    Projection::Kill => particle.dead = true,
                    Projection::Keep => {}
                    Projection::Place(position, normal) => {
                        if ground.previous_only {
                            particle.prev_pos = position;
                            particle.previous_given = true;
                        } else {
                            particle.prev_pos += position - particle.pos;
                            particle.pos = position;
                        }
                        if let Some(value) = normal {
                            particle.normal = value;
                        }
                    }
                }
            }
            Self::LiveUntilLanded(ref fall) => {
                let terrain = points.terrain();
                let landed =
                    terrain.and_then(|terrain| fall.land(terrain, particle.pos, particle.vel));
                let Some((seconds, landing)) = landed else {
                    particle.missing_input = true;
                    return;
                };
                particle.lifetime = seconds;
                particle.landing = landing.map(|landing| (landing, fall.remembered));
            }
            Self::CreateWhereLanded { bounds, on_normal } => {
                let step = sample_box(rng, bounds[0], bounds[1]);
                let draw = rng.next();
                let Some(landing) = parent.and_then(|parent| parent.landing(draw)) else {
                    particle.dead = true;
                    return;
                };
                let mut turn = Quat::IDENTITY;
                if on_normal {
                    turn = Quat::from_rotation_arc(Vec3::Z, landing.normal);
                    particle.normal = landing.normal;
                }
                particle.pos = landing.position + turn * step;
            }
            Self::CreateFromParent {
                velocity_scale,
                random_seed,
                sub_frame,
                increment,
                random,
            } => {
                // What an event brought forth is already bound to its parent. Compaction must not
                // reassign it to a survivor or strand it.
                if let Some(EventSource { origin: sample, .. }) = event {
                    particle.pos = if sub_frame {
                        sample.previous.lerp(sample.position, subframe)
                    } else {
                        sample.position
                    };
                    particle.vel += sample.velocity * velocity_scale;
                    return;
                }
                let Some(parent) = parent.filter(|pool| !pool.is_empty()) else {
                    particle.missing_input = true;
                    return;
                };
                let slots = parent.len();
                let slot = if random {
                    let draw = if random_seed == 0 {
                        rng.next()
                    } else {
                        particle_random(random_seed as u64, particle.id, 0).next()
                    };
                    (((draw >> 32) * slots as u64) >> 32) as usize
                } else {
                    ((particle.id as f64 * f64::from(increment)).floor() as i64)
                        .rem_euclid(slots as i64) as usize
                };
                particle.parent_index = Some(parent.id[slot]);
                particle.pos = if sub_frame {
                    parent.prev_pos[slot].lerp(parent.pos[slot], subframe)
                } else {
                    parent.pos[slot]
                };
                particle.vel += parent.vel[slot] * velocity_scale;
            }
            Self::Relation(ref relation) => {
                relation.apply(
                    particle,
                    &birth_context(points, particle, creation_time),
                    rng,
                );
            }
            Self::InheritFromParent {
                field,
                scale,
                lineage,
            } => {
                if let Some(parent) = parent {
                    let event = event.map(|event| event.model);
                    inherit_at_birth(particle, parent, event, field, scale, lineage);
                } else {
                    particle.missing_input = true;
                }
            }
            Self::CreateInEpitrochoid {
                cp,
                components,
                ref density,
                ref offset,
                ref radius,
                by_count,
                local,
                add_to_position,
            } => {
                let mut value = |input| birth_value(input, points, particle, rng, creation_time);
                let (density, offset) = (value(density), value(offset));
                let [fixed, rolling] = [value(&radius[0]), value(&radius[1])];
                let along = density
                    * if by_count {
                        particle.id as f32
                    } else {
                        creation_time
                    };
                let sum = fixed + rolling;
                let turns = if rolling == 0.0 { 1.0 } else { sum / rolling };
                let plane = [
                    sum * libm::cosf(along) + offset * libm::cosf(turns * along),
                    sum * libm::sinf(along) + offset * libm::sinf(turns * along),
                ];
                let mut curve = Vec3::ZERO;
                for (component, value) in components.into_iter().zip(plane) {
                    if let Some(axis) = component {
                        curve[usize::from(axis)] = value;
                    }
                }
                let curve = if local {
                    points[cp].transform_direction(curve)
                } else {
                    curve
                };
                let base = if add_to_position {
                    particle.pos
                } else {
                    points[cp].pos
                };
                particle.pos = base + curve;
            }
            Self::Sphere(ref sphere) => sphere.initialize(particle, points, creation_time, rng),
            Self::InheritVelocity { cp, scale } => {
                particle.vel += points[cp].entity_velocity * scale
            }
            Self::CreateWithinBox {
                cp,
                ref bounds,
                local,
            } => {
                let at = birth_context(points, particle, creation_time);
                let [min, max] = bounds.each_ref().map(|v| v.eval(&at, rng));
                let offset = sample_box(rng, min, max);
                particle.pos = if local {
                    points[cp].transform_point(offset)
                } else {
                    points[cp].pos + offset
                };
            }
            Self::PositionOffset {
                ref bounds,
                local_to,
                proportional,
            } => {
                let at = birth_context(points, particle, creation_time);
                let [min, max] = bounds.each_ref().map(|v| v.eval(&at, rng));
                let offset =
                    sample_box(rng, min, max) * if proportional { particle.radius } else { 1. };
                particle.pos +=
                    local_to.map_or(offset, |cp| points[cp].transform_direction(offset));
            }
            Self::Set {
                field,
                method,
                ref input,
                ref share,
            } => {
                let current = particle.attributes();
                let value = birth_value(input, points, particle, rng, creation_time);
                let share = birth_value(share, points, particle, rng, creation_time);
                let next = method.apply(current.get(field), current.get(field), value, share, 0.0);
                particle.write_scalar(field, next);
            }
            Self::DistanceToCp {
                field,
                cp,
                ref input,
                ref output,
                method,
                active_range,
                scale,
                bias,
            } => {
                let [low, high] = input
                    .each_ref()
                    .map(|value| birth_value(value, points, particle, rng, creation_time));
                let [from, to] = output
                    .each_ref()
                    .map(|value| birth_value(value, points, particle, rng, creation_time));
                let distance = ((particle.pos - points[cp].pos) * scale).length();
                if active_range && !(low <= distance && distance <= high) {
                    return;
                }
                let share = Bias::standard(fraction(distance, [low, high]), bias);
                let current = particle.attributes();
                let value = lerp([from, to], share);
                let next = method.apply(current.get(field), current.get(field), value, 1.0, 0.0);
                particle.write_scalar(field, next);
            }
            Self::SetVector {
                field,
                method,
                ref input,
                write_previous,
            } => {
                let at = birth_context(points, particle, creation_time);
                let value = input.eval(&at, rng);
                let current = at.vectors.get(field);
                let next = method.apply_vector(current, current, value, 1.0, 0.0);
                particle.write_vector(field, next);
                if field == VectorField::Position {
                    if write_previous {
                        particle.write_vector(VectorField::PreviousPosition, next);
                    } else {
                        // It is taken from where it was, which a trail then reaches back to.
                        particle.previous_offset += current - next;
                    }
                }
            }
            Self::ParticleNumberToScalar {
                field,
                input,
                output: [low, high],
                active_range,
                invert,
                wrap,
                bias,
                method,
            } => {
                let [first, last] = if invert {
                    let count = i64::from(particle.birth_place.count);
                    [count - input[1] - 1, count - input[0] - 1]
                } else {
                    input
                };
                let span = last - first;
                let mut number = particle.id as i64;
                if wrap && span >= 0 {
                    number = first + (number - first).rem_euclid(span + 1);
                } else if active_range && !(first..=last).contains(&number) {
                    return;
                }
                let along = if span > 0 {
                    (number.clamp(first, last) - first) as f32 / span as f32
                } else {
                    1.0
                };
                let mut value = lerp([low, high], along);
                if bias != 0.5 {
                    value = Bias::standard(value.clamp(0.0, 1.0), bias);
                }
                let current = particle.attributes().get(field);
                particle.write_scalar(field, method.apply(current, current, value, 1.0, 0.0));
            }
            Self::RingWave {
                cp,
                ref even_per_turn,
                ref radius,
                ref thickness,
                ref speed,
                ref angles,
                level_velocity,
            } => {
                let turns = even_per_turn.as_ref().map(|input| {
                    let asked = birth_value(input, points, particle, rng, creation_time);
                    let per_turn = if asked == -1.0 {
                        f64::from(particle.birth_place.count)
                    } else {
                        f64::from(asked)
                    };
                    (particle.id as f64 / per_turn.max(1.0)).fract()
                });
                let turns = turns.unwrap_or_else(|| f64::from(rng.unit()));
                let [pitch, yaw, roll] = angles.each_ref().map(|input| {
                    birth_value(input, points, particle, rng, creation_time).to_radians()
                });
                let ring = Vec3::new(sine_cycles(turns + 0.25), sine_cycles(turns), 0.0);
                let tilt = Quat::from_euler(glam::EulerRot::ZYX, yaw, pitch, roll);
                let outward = points[cp].transform_direction(tilt * ring);
                let mut radius = birth_value(radius, points, particle, rng, creation_time);
                let thickness = birth_value(thickness, points, particle, rng, creation_time);
                if thickness > 0.0 {
                    radius += rng.unit() * thickness;
                }
                particle.pos = points[cp].pos + outward * nonnegative(radius);
                let [low, high] = speed
                    .each_ref()
                    .map(|input| birth_value(input, points, particle, rng, creation_time));
                let mut velocity = outward * rng.range([low.min(high), low.max(high)]);
                if level_velocity {
                    velocity.z = 0.0;
                }
                particle.vel += velocity;
            }
            Self::VelocityRandom {
                cp,
                ref bounds,
                ref speed,
                per_frame,
            } => {
                let rate = if per_frame { DRAWN_FRAMES } else { 1.0 };
                let at = birth_context(points, particle, creation_time);
                let [min, max] = bounds.each_ref().map(|v| v.eval(&at, rng));
                let local = sample_box(rng, min, max);
                particle.vel += points[cp].transform_direction(local) * rate;
                let [low, high] = speed
                    .each_ref()
                    .map(|input| birth_value(input, points, particle, rng, creation_time));
                if low != 0.0 || high != 0.0 {
                    let (direction, _) = sample_ball(rng);
                    particle.vel += direction * rng.range([low.min(high), low.max(high)]) * rate;
                }
            }
            Self::RemapPointToVector {
                cp,
                field,
                input,
                output,
                offset,
                method,
            } => {
                let mapped = remap_point(points[cp].pos, input, output);
                let held = particle.vector_attributes().get(field);
                let value = if offset { held + mapped } else { mapped };
                let next = method.apply_vector(held, held, value, 1.0, 0.0);
                particle.write_vector(field, next);
            }
            Self::VelocityFromCp {
                cp,
                ref velocity,
                scale,
            } => {
                let at = birth_context(points, particle, creation_time);
                let velocity = velocity.eval(&at, rng);
                let velocity = cp.map_or(velocity, |cp| points[cp].transform_direction(velocity));
                particle.vel += velocity * scale;
            }
            Self::PositionWarp {
                cp,
                ref scale,
                scale_cp,
                radius,
                time,
                start,
                invert,
                by_count,
                previous_scale,
            } => {
                let at = birth_context(points, particle, creation_time);
                let [low, high] = scale.each_ref().map(|v| v.eval(&at, rng));
                let clock = if by_count {
                    particle.id as f32
                } else {
                    creation_time
                };
                let t = if time > 0. {
                    fraction(clock, [start, start + time])
                } else {
                    rng.unit()
                };
                let mut factor = lerp_vec(low, high, if invert { 1. - t } else { t });
                if let Some(scale) = scale_cp {
                    factor *= points[scale].pos;
                }
                if let Some(axis) = radius {
                    particle.radius *= factor[axis as usize].abs();
                }
                let frame = &points[cp];
                let warp = |position: Vec3, factor: Vec3| {
                    let local = frame.transform_point_inverse(position);
                    frame.transform_point(local * factor)
                };
                particle.pos = warp(particle.pos, factor);
                let factor = Vec3::ONE + (factor - Vec3::ONE) * previous_scale;
                particle.prev_pos = warp(particle.prev_pos, factor);
                // Stock keeps a speed as the way from one position to the next, so that is
                // stretched along with them.
                particle.vel = warp(frame.pos + particle.vel, factor) - frame.pos;
            }
            Self::NormalOffsetVec {
                cp,
                min,
                max,
                local,
                normalize: norm,
            } => {
                let mut offset = sample_box(rng, min, max);
                if local {
                    offset = points[cp].transform_direction(offset);
                }
                let updated = particle.normal + offset;
                particle.normal = if norm { normalize(updated) } else { updated };
            }
            Self::NormalAlignToCp { cp, axis } => {
                let frame = &points[cp];
                let dir = match axis {
                    0 => frame.forward,
                    1 => frame.right,
                    2 => frame.up,
                    3 => -frame.forward,
                    4 => -frame.right,
                    5 => -frame.up,
                    _ => frame.forward,
                };
                particle.normal = normalize(dir);
            }
            Self::OnModel(ref placement) => {
                if placement
                    .apply(particle, points, rng, creation_time)
                    .is_none()
                {
                    particle.missing_input = true;
                }
            }
            Self::InitFromCpSnapshot {
                cp,
                local,
                random,
                reverse,
            } => {
                let pick = SnapshotPick {
                    skin: Skin::Static,
                    start: 0,
                    random,
                    reverse,
                    set_normal: true,
                    local,
                };
                bind_snapshot(particle, points, rng, cp, pick);
            }
            Self::InitSkinnedPositionFromCpSnapshot {
                cp,
                start,
                random,
                set_normal,
                rigid,
            } => {
                let pick = SnapshotPick {
                    skin: if rigid { Skin::Rigid } else { Skin::Weighted },
                    start,
                    random,
                    reverse: false,
                    set_normal,
                    local: None,
                };
                bind_snapshot(particle, points, rng, cp, pick);
            }
            Self::StatusEffect(ref look) => look.write(particle),
            Self::RandomComponent {
                field,
                component,
                range: [min, max],
            } => {
                let mut value = particle.vector_attributes().get(field);
                value[component] = min + (max - min) * rng.unit();
                particle.write_vector(field, value);
            }
            Self::Orient2dRelToCp {
                cp,
                field,
                offset_rad,
            } => {
                if let Some(angle) = facing_control_point(particle.pos, points[cp].pos) {
                    particle.write_scalar(field, angle + offset_rad);
                }
            }
            Self::InitColorFromCp { cp, scale, method } => {
                let raw = points[cp].pos * scale;
                let max_ch = raw.x.max(raw.y).max(raw.z);
                let normalized = if max_ch > 1.0 { raw / 255.0 } else { raw };
                let rgb = normalized.clamp(Vec3::ZERO, Vec3::ONE);
                particle.color_rgb = match method {
                    SetMethod::ScaleInitial | SetMethod::ScaleCurrent => particle.color_rgb * rgb,
                    SetMethod::AddToInitial | SetMethod::AddToCurrent => {
                        (particle.color_rgb + rgb).clamp(Vec3::ZERO, Vec3::ONE)
                    }
                    SetMethod::Replace | SetMethod::RampCurrent => rgb,
                };
            }
            Self::CreateSequentialPath {
                path,
                ref count,
                ref max_distance,
                looped,
                pairs,
                save,
            } => {
                let at = birth_context(points, particle, creation_time);
                let count = count
                    .eval(&at, rng)
                    .round()
                    .clamp(1., crate::MAX_PARTICLES as f32) as u32;
                let share = crate::geometry::share(particle.id, count, looped);
                let extent = Vec3::splat(max_distance.eval(&at, rng).max(0.));
                let anchor = path.position(points, share, seed, pairs);
                if save {
                    particle.path_position = anchor;
                    particle.path_fraction = Some(share);
                }
                particle.pos = anchor + sample_box(rng, -extent, extent);
                particle.prev_pos = particle.pos;
            }
            Self::SequenceFromCp { cp, kill_unused } => {
                match message_glyph(points[cp].pos, batch_index) {
                    Some(sequence) => particle.sequence = sequence,
                    None => particle.dead |= kill_unused,
                }
            }
            Self::Noise {
                field,
                output,
                noise,
                absolute,
                invert,
            } => {
                let at = noise.place(points.on_map(particle.pos));
                let at = at + Vec3::splat(noise.moment(creation_time));
                let share = lattice_noise(at, absolute, invert);
                particle.write_scalar(field, lerp(output, share));
            }
            Self::VelocityNoise {
                ref bounds,
                noise,
                absolute,
                invert,
                local_to,
                per_frame,
            } => {
                let rate = if per_frame { DRAWN_FRAMES } else { 1.0 };
                let at = birth_context(points, particle, creation_time);
                let [min, max] = bounds.each_ref().map(|v| v.eval(&at, rng));
                let v = Vec3::from_array(std::array::from_fn(|i| {
                    let t = noise.sample(
                        particle.pos,
                        creation_time,
                        i as u64,
                        absolute[i],
                        invert[i],
                    );
                    lerp([min[i], max[i]], t)
                }));
                particle.vel += local_to.map_or(v, |cp| points[cp].transform_direction(v)) * rate;
            }
            Self::RandomColor { min, max, glow } => {
                let color = lerp_vec(min, max, rng.unit());
                if glow {
                    particle.glow = color;
                } else {
                    particle.color_rgb = color;
                }
            }
            Self::YawFlip(percent) => {
                if rng.unit() < percent {
                    particle.yaw += std::f32::consts::PI;
                }
            }
            Self::PointAngles { cp, offset } => {
                let angles = points[cp].angles() + offset;
                [particle.pitch, particle.yaw, particle.rotation] = angles.to_array();
            }
            Self::SecondSequence(range) => {
                let drawn = rng.sequence(range);
                particle.write_scalar(ScalarField::SecondSequence, drawn as f32);
            }
            Self::NamedSequence {
                ref indices,
                order,
                field,
            } => {
                let choice = order.pick([0, indices.len() as u32 - 1], particle.id, seed, rng);
                particle.write_scalar(field, indices[choice as usize] as f32);
            }
            Self::WeightedSequence {
                ref sequences,
                is_linear,
            } => {
                let total: f32 = sequences.iter().map(|(_, weight)| weight).sum();
                let mut left = if is_linear {
                    (particle.id as f64 % f64::from(total)) as f32
                } else {
                    rng.unit() * total
                };
                let choice = sequences.iter().find(|(_, weight)| {
                    left -= weight;
                    left < 0.0
                });
                let choice = choice.or(sequences.last());
                particle.sequence = choice.map_or(0, |(sequence, _)| *sequence);
            }
            Self::LeaveBox { speed } => {
                let way = particle.from_middle.normalize_or_zero();
                particle.vel += way * rng.range(speed);
            }
            Self::Repulsion(ref repulsion) => repulsion.apply(particle, repulsion.push(points)),
            Self::RandomSequence { range, order } => {
                particle.sequence = order.pick(range, particle.id, seed, rng);
            }
            Self::SequenceLifeTime { ref durations } => {
                if durations.is_empty() {
                    // A texture that is no sheet has no sequence to last as long as.
                } else if let Some(&duration) = durations.get(particle.sequence as usize) {
                    particle.lifetime = duration;
                } else {
                    particle.missing_input = true;
                }
            }
        }
    }
}

#[derive(serde::Serialize, Clone, Copy, Debug)]
pub struct NoiseDomain {
    pub offset: f32,
    pub scale: f32,
    pub position_scale: f32,
    pub position_offset: Vec3,
}

/// How the rate of a ramp rises over its window.
#[derive(serde::Serialize, Clone, Copy, Debug)]
pub struct Rise {
    pub curve: RiseCurve,
    /// It is whole in the middle of the window and falls back.
    pub falls_back: bool,
}

#[derive(serde::Serialize, Clone, Copy, Debug)]
pub enum RiseCurve {
    /// Evenly, but for a bias that is even at 0.5 (`C_OP_RampScalarSpline`).
    Biased(f32),
    /// Slowly at both ends (`C_OP_RampScalarSplineSimple`).
    Smooth,
}

impl Rise {
    /// The part of the rate there is at a share of the window.
    pub(crate) fn at(self, share: f32) -> f32 {
        let share = if self.falls_back {
            1. - (2. * share - 1.).abs()
        } else {
            share
        };
        match self.curve {
            RiseCurve::Biased(bias) => Bias::standard(share, bias),
            RiseCurve::Smooth => smoothstep(share),
        }
    }
}

impl NoiseDomain {
    fn place(self, pos: Vec3) -> Vec3 {
        (pos + self.position_offset) * self.position_scale
    }

    fn moment(self, time: f32) -> f32 {
        (time + self.offset) * self.scale
    }

    fn sample(self, pos: Vec3, time: f32, axis: u64, absolute: bool, invert: bool) -> f32 {
        let p = self.place(pos);
        let raw = value_noise(axis, [p.x, p.y, p.z, self.moment(time)]);
        let v = if absolute || invert {
            (raw * 2. - 1.).abs()
        } else {
            raw
        };
        if invert { 1. - v } else { v }
    }
}

/// The greatest number a component of a message spells: nine digits.
const MAX_MESSAGE_NUMBER: f32 = 999_999_999.0;

/// The sequence of the `index`th glyph of the message `spelled` by the components of a vector, or
/// none past its end. The glyphs are the digits of the highest component that is one or more,
/// least significant first, then those of the next one down: the digit `d` of component `c` is
/// glyph `10 * c + d`.
fn message_glyph(spelled: Vec3, index: usize) -> Option<u32> {
    let mut remaining = index;
    for component in (0..3).rev() {
        let value = spelled[component];
        if value.is_nan() || value < 1.0 {
            continue;
        }
        let value = value.min(MAX_MESSAGE_NUMBER).floor() as u64;
        let digits = value.ilog10() as usize + 1;
        if remaining < digits {
            let digit = value / 10_u64.pow(remaining as u32) % 10;
            return Some(10 * component as u32 + digit as u32);
        }
        remaining -= digits;
    }
    None
}

/// Hue in 0..1, saturation and value of a colour of channels 0..1.
fn hsv(color: Vec3) -> Vec3 {
    let (high, low) = (color.max_element(), color.min_element());
    let span = high - low;
    let hue = if span <= 0.0 {
        0.0
    } else if high == color.x {
        (((color.y - color.z) / span) % 6.0 + 6.0) % 6.0
    } else if high == color.y {
        (color.z - color.x) / span + 2.0
    } else {
        (color.x - color.y) / span + 4.0
    } / 6.0;
    let saturation = if high <= 0.0 { 0.0 } else { span / high };
    Vec3::new(hue, saturation, high)
}

/// A control point's position mapped per axis from `input` to `output`, held between the
/// output's corners.
pub(crate) fn remap_point(position: Vec3, input: [Vec3; 2], output: [Vec3; 2]) -> Vec3 {
    let axis = |index: usize| {
        let share = fraction(position[index], [input[0][index], input[1][index]]).clamp(0.0, 1.0);
        lerp([output[0][index], output[1][index]], share)
    };
    Vec3::new(axis(0), axis(1), axis(2))
}

/// The angle both `C_INIT_Orient2DRelToCP` and `C_OP_Orient2DRelToCP` aim at, before their offset:
/// the direction on the ground plane from the particle to the control point, which is the
/// direction from the control point to the particle turned by half a circle. A particle exactly
/// above the control point has no direction, and Dota leaves its angle as it was.
fn facing_control_point(position: Vec3, control_point: Vec3) -> Option<f32> {
    let (north, east) = (position.y - control_point.y, position.x - control_point.x);
    (north != 0.0 || east != 0.0).then(|| atan2(north, east) + std::f32::consts::PI)
}

/// The control points a list of inputs reads.
fn reads_of(inputs: &[ScalarInput]) -> CpMask {
    inputs
        .iter()
        .fold(CpMask::EMPTY, |mask, input| mask.union(input.reads()))
}

/// What an input may read about a particle as it is born.
fn birth_context<'a>(
    points: &'a ControlPoints,
    particle: &Particle,
    creation_time: f32,
) -> ScalarContext<'a> {
    let current = particle.attributes();
    ScalarContext {
        points,
        system_age: creation_time,
        end_cap_age: 0.0,
        age: 0.0,
        lifetime: particle.lifetime,
        id: particle.id,
        place: particle.birth_place,
        speed: length_squared(particle.vel).sqrt() as f32,
        current,
        initial: current,
        vectors: particle.vector_attributes(),
        initial_vectors: particle.vector_attributes(),
    }
}

/// What an input gives for a particle as it is born.
fn birth_value(
    input: &ScalarInput,
    points: &ControlPoints,
    particle: &Particle,
    rng: &mut SplitMix64,
    creation_time: f32,
) -> f32 {
    input.eval(&birth_context(points, particle, creation_time), rng)
}

/// A direction, and how far out along it a point of the unit ball lies.
fn sample_ball(rng: &mut SplitMix64) -> (Vec3, f32) {
    let z = rng.range([-1.0, 1.0]);
    let angle = f64::from(rng.unit());
    let planar = (1.0 - z * z).sqrt();
    let direction = Vec3::new(
        planar * sine_cycles(angle + 0.25),
        planar * sine_cycles(angle),
        z,
    );
    let volume = f64::from(rng.unit());
    // Bound the cube-root solve so it follows the same arithmetic on every target.
    let (mut low, mut high) = (0.0_f64, 1.0);
    for _ in 0..28 {
        let middle = (low + high) * 0.5;
        if middle * middle * middle < volume {
            low = middle;
        } else {
            high = middle;
        }
    }
    (direction, ((low + high) * 0.5) as f32)
}

/// A point of the unit ball.
pub(crate) fn sample_in_ball(rng: &mut SplitMix64) -> Vec3 {
    let (direction, distance) = sample_ball(rng);
    direction * distance
}

/// Which point of a snapshot a particle takes, and how it is placed.
struct SnapshotPick {
    skin: Skin,
    start: u32,
    random: bool,
    reverse: bool,
    set_normal: bool,
    /// The control point whose frame the snapshot's points are in, instead of the frame of the
    /// control point that carries the snapshot.
    local: Option<CpIndex>,
}

fn bind_snapshot(
    particle: &mut Particle,
    points: &ControlPoints,
    rng: &mut SplitMix64,
    cp: CpIndex,
    pick: SnapshotPick,
) {
    let Some(snapshot) = &points[cp].snapshot else {
        particle.missing_input = true;
        return;
    };
    let count = snapshot.points().len();
    if count == 0 {
        particle.missing_input = true;
        return;
    }
    let mut index = if pick.random {
        (rng.unit() * count as f32).min((count - 1) as f32) as usize
    } else {
        ((u64::from(pick.start) + particle.id) % count as u64) as usize
    };
    if pick.reverse {
        index = count - 1 - index;
    }
    let placed = match pick.local {
        Some(local) => snapshot.points().get(index).map(|point| {
            (
                points[local].transform_point(point.position),
                normalize(points[local].transform_direction(point.normal)),
            )
        }),
        None => points.sample(cp, index, pick.skin),
    };
    if let Some((position, normal)) = placed {
        particle.pos = position;
        if pick.set_normal {
            particle.normal = normal;
        }
        particle.snapshot_index = Some(index);
        particle.snapshot_cp = Some(cp);
        particle.normal_offset = 0.0;
        if snapshot.bone_names().is_none()
            && let Some(pt) = snapshot.points().get(index)
        {
            let best_bone = pt
                .bone_indices
                .into_iter()
                .zip(pt.bone_weights)
                .max_by(|a, b| a.1.total_cmp(&b.1))
                .map_or(0, |(b, _)| b);
            particle.bone_cp = Some(cp);
            particle.bone_index = Some(best_bone);
        }
    } else {
        particle.missing_input = true;
    }
}

#[derive(serde::Serialize, Clone, Debug)]
pub enum ModelSurface {
    Mesh,
    Bones,
    Hitboxes(Arc<str>),
    /// The box of the set that is nearest to where the particle already is.
    NearestHitbox(Arc<str>),
}

#[derive(serde::Serialize, Clone, Debug)]
pub struct ModelPlacement {
    pub cp: CpIndex,
    pub surface: ModelSurface,
    pub selection: ScalarInput,
    pub scale: VectorInput,
    pub bias: VectorInput,
    pub local: Option<CpIndex>,
    pub shell: ScalarInput,
    pub place: bool,
    pub height: Option<Height>,
}

/// How high a particle is put, whatever the height of its place on the model is
/// (`C_INIT_CreateOnModelAtHeight`).
#[derive(serde::Serialize, Clone, Debug)]
pub struct Height {
    pub above: ScalarInput,
    /// The point it is counted from, the model's own where there is none.
    pub from: Option<CpIndex>,
    /// It is counted from the water.
    pub from_water: bool,
}

impl ModelPlacement {
    fn reads(&self) -> CpMask {
        let base = CpMask::of(self.cp)
            .union(self.selection.reads())
            .union(self.scale.reads())
            .union(self.bias.reads())
            .union(self.shell.reads());
        let height = self.height.as_ref();
        let height = height.map_or(CpMask::EMPTY, |height| {
            let above = height.above.reads();
            height.from.map_or(above, |cp| above.with(cp))
        });
        self.local.map_or(base, |cp| base.with(cp)).union(height)
    }

    fn apply(
        &self,
        particle: &mut Particle,
        points: &ControlPoints,
        rng: &mut SplitMix64,
        time: f32,
    ) -> Option<()> {
        let cp = self.cp;
        let at = birth_context(points, particle, time);
        let scale = self.scale.eval(&at, rng);
        let bias = self.bias.eval(&at, rng);
        let bias = self
            .local
            .map_or(bias, |frame| points[frame].transform_direction(bias));
        if let ModelSurface::NearestHitbox(name) = &self.surface {
            return tie_to_nearest(particle, points, cp, name, scale);
        }
        let shell = self.shell.eval(&at, rng).clamp(0., 1.);
        let desired = self.selection.eval(&at, rng) as i32;
        let mut pick = |len: usize| one_of(len, desired, rng);
        let surface = &points[cp];
        let (position, normal) = match &self.surface {
            ModelSurface::Mesh => {
                let index = pick(surface.snapshot.as_ref()?.points().len())?;
                let (mut p, n) = points.sample(cp, index, Skin::Weighted)?;
                if scale != Vec3::ONE {
                    let center = points.snapshot_center(cp)?;
                    p = center + (p - center) * scale;
                }
                particle.snapshot_index = Some(index);
                particle.snapshot_cp = Some(cp);
                (p + bias, n)
            }
            mode => {
                let (bone, local) = match mode {
                    ModelSurface::Bones => (
                        u16::try_from(pick(points.bone_transforms(cp)?.len())?).ok()?,
                        Vec3::ZERO,
                    ),
                    ModelSurface::Hitboxes(name) => {
                        let boxes = surface.hitboxes.as_ref()?.set(name)?;
                        let bounds = boxes[pick(boxes.len())?];
                        let unit = within_shell(rng, shell);
                        particle.from_middle = (bounds.max - bounds.min) * unit * scale * 0.5;
                        let middle = (bounds.min + bounds.max) * 0.5;
                        (bounds.bone, middle + particle.from_middle)
                    }
                    ModelSurface::Mesh | ModelSurface::NearestHitbox(_) => unreachable!(),
                };
                let (p, n, turn) = points.sample_bone(cp, bone, local, Vec3::Z)?;
                particle.bone_index = Some(bone);
                particle.bone_cp = Some(cp);
                particle.bone_local_pos = local + rotate(turn.conjugate(), bias);
                particle.bone_local_normal = Vec3::Z;
                (p + bias, n)
            }
        };
        if self.place {
            particle.pos = position;
            particle.normal = normal;
        }
        if let Some(height) = &self.height {
            let at = birth_context(points, particle, time);
            let above = height.above.eval(&at, rng);
            particle.pos.z = above + height.ground(points, cp, particle.pos)?;
        }
        Some(())
    }
}

/// The one that is asked for out of so many, or any of them where none is.
fn one_of(count: usize, desired: i32, rng: &mut SplitMix64) -> Option<usize> {
    let last = u32::try_from(count).ok()?.checked_sub(1)?;
    if desired < 0 {
        Some(rng.sequence([0, last]) as usize)
    } else {
        (desired as u32 <= last).then_some(desired as usize)
    }
}

/// A place in a box of one to each side. A shell keeps it from the middle.
fn within_shell(rng: &mut SplitMix64, shell: f32) -> Vec3 {
    let unit = sample_box(rng, -Vec3::ONE, Vec3::ONE);
    let span = unit.abs().max_element();
    if shell > 0. && shell < 1. && span > 0. {
        unit * ((1. - rng.unit() * shell) / span)
    } else {
        unit
    }
}

impl Height {
    /// How far from a particle its water may be.
    const DEEPEST: f32 = 1024.0;

    fn ground(&self, points: &ControlPoints, model: CpIndex, position: Vec3) -> Option<f32> {
        if self.from_water {
            let reach = Vec3::Z * Self::DEEPEST;
            let trace = points.terrain()?;
            return match trace.trace_to_water(position + reach, position - reach) {
                Trace::Hit { position, .. } | Trace::Beside { position, .. } => Some(position.z),
                Trace::Miss | Trace::Unavailable => None,
            };
        }
        Some(points[self.from.unwrap_or(model)].pos.z)
    }
}

/// Ties a particle, where it is, to the bone of the box that is nearest to it.
fn tie_to_nearest(
    particle: &mut Particle,
    points: &ControlPoints,
    cp: CpIndex,
    name: &str,
    scale: Vec3,
) -> Option<()> {
    let mut nearest: Option<(f32, u16, Vec3)> = None;
    for bounds in points[cp].hitboxes.as_ref()?.set(name)? {
        let (origin, _, turn) = points.sample_bone(cp, bounds.bone, Vec3::ZERO, Vec3::Z)?;
        let local = rotate(turn.conjugate(), particle.pos - origin);
        let centre = (bounds.min + bounds.max) * 0.5;
        let reach = (bounds.max - bounds.min) * 0.5 * scale;
        let away = ((local - centre).abs() - reach).max(Vec3::ZERO);
        let distance = away.length_squared();
        if nearest.is_none_or(|(least, ..)| distance < least) {
            nearest = Some((distance, bounds.bone, local));
        }
    }
    let (_, bone, local) = nearest?;
    particle.bone_index = Some(bone);
    particle.bone_cp = Some(cp);
    particle.bone_local_pos = local;
    particle.bone_local_normal = Vec3::Z;
    Some(())
}

/// How a sprite sheet sequence is picked among a range.
#[derive(serde::Serialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum SequenceOrder {
    Random,
    /// Each in turn, from the lowest, by the particle's number.
    Linear,
    /// Each once in a shuffled order, a new shuffle after the last (a range of up to
    /// [`SequenceOrder::SHUFFLED_LIMIT`] sequences).
    Shuffled,
}

impl SequenceOrder {
    pub const SHUFFLED_LIMIT: u32 = 64;

    fn pick(self, [low, high]: [u32; 2], number: u64, seed: u64, rng: &mut SplitMix64) -> u32 {
        let count = u64::from(high - low) + 1;
        match self {
            Self::Random => rng.sequence([low, high]),
            Self::Linear => low + (number % count) as u32,
            Self::Shuffled => {
                // The same shuffle for every particle of a round, each round a new one.
                let round = number / count;
                let mut shuffle = particle_random(seed ^ (count << 32), round, 0);
                let mut order: [u8; Self::SHUFFLED_LIMIT as usize] =
                    std::array::from_fn(|i| i as u8);
                let order = &mut order[..count as usize];
                for end in (1..order.len()).rev() {
                    order.swap(end, (shuffle.next() % (end as u64 + 1)) as usize);
                }
                low + u32::from(order[(number % count) as usize])
            }
        }
    }
}

/// How long a fade lasts. Each particle draws it once, so a fade is the same on every update.
#[derive(serde::Serialize, Clone, Copy, Debug)]
pub struct FadeDuration {
    pub range: [f32; 2],
    /// The random draw is raised to this power before it picks within the range.
    pub exponent: f32,
    /// The range is in shares of the lifetime, not seconds.
    pub proportional: bool,
}

impl FadeDuration {
    /// A duration every particle shares.
    pub const fn fixed(length: f32, proportional: bool) -> Self {
        Self {
            range: [length; 2],
            exponent: 1.0,
            proportional,
        }
    }

    pub(crate) fn draw(self, rng: &mut SplitMix64) -> f32 {
        if self.range[0].to_bits() == self.range[1].to_bits() {
            return self.range[0];
        }
        lerp(self.range, power(rng.unit(), self.exponent))
    }

    /// The particle's time in the unit the duration is in.
    pub(crate) fn clock(self, particle: &ParticleStep<'_>) -> f32 {
        if self.proportional {
            particle.time(TimeRange::Lifetime([0.0, 1.0]))
        } else {
            particle.pool.age[particle.index]
        }
    }

    /// The end of the life in the unit the duration is in.
    pub(crate) fn end(self, particle: &ParticleStep<'_>) -> f32 {
        if self.proportional {
            1.0
        } else {
            particle.pool.lifetime[particle.index]
        }
    }
}

#[derive(serde::Serialize, Clone, Copy, Debug)]
pub enum TimeRange {
    Seconds([f32; 2]),
    /// Express both endpoints and operator time in fractions of particle lifetime.
    Lifetime([f32; 2]),
}

impl TimeRange {
    pub const fn seconds(start: f32, end: f32) -> Self {
        Self::Seconds([start, end])
    }

    pub const fn lifetime(start: f32, end: f32) -> Self {
        Self::Lifetime([start, end])
    }

    fn age(self, age: f32, lifetime: f32) -> f32 {
        match self {
            Self::Seconds(_) => age,
            Self::Lifetime(_) if lifetime > 0.0 => age / lifetime,
            Self::Lifetime(_) => 1.0,
        }
    }

    pub(crate) fn bounds(self) -> [f32; 2] {
        match self {
            Self::Seconds(bounds) | Self::Lifetime(bounds) => bounds,
        }
    }
}

#[derive(serde::Serialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScalarField {
    Alpha,
    /// A second alpha the first is multiplied by.
    AlphaAlternate,
    Radius,
    Rotation,
    RotationSpeed,
    /// Model yaw angle in radians (Field 12).
    Yaw,
    /// Model pitch angle in radians (Field 20).
    Pitch,
    Lifetime,
    TrailLength,
    /// A number functions pass between each other through the particle.
    Scratch(ScratchField),
    /// The frame of a sprite sheet (Field 9), whole numbers.
    Sequence,
    /// The number a model picks its second sequence by (Field 13). Functions also ramp and clamp
    /// it as any other number.
    SecondSequence,
}

/// The scalar attributes no renderer draws: the scratch floats, which functions use to pass a
/// value to each other, and the extra data a shader reads.
#[derive(serde::Serialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScratchField {
    Float,
    Float1,
    Float2,
    ShaderData1,
    ShaderData2,
}

/// How many [`ScratchField`]s a particle has.
pub const SCRATCH_FIELDS: usize = 5;

impl ScratchField {
    pub(crate) const fn index(self) -> usize {
        self as usize
    }
}

#[derive(serde::Serialize, Clone, Copy, Debug)]
pub enum ParticleField {
    CreationTime,
    Scalar(ScalarField),
    Position,
    PreviousPosition,
    Velocity,
    Color,
    Sequence,
    Normal,
    /// The bone it is tied to, and where on it.
    Bone,
    /// One that no other of these names.
    Vector(VectorField),
}

impl ParticleField {
    fn is(self, pick: Pick) -> bool {
        match self {
            Self::Scalar(field) => pick == Pick::Scalar(field),
            Self::Sequence => pick == Pick::SEQUENCE,
            _ => false,
        }
    }
}

/// An acceleration of a particle in units per second squared.
#[derive(serde::Serialize, Clone, Debug)]
pub enum Force {
    Constant(Vec3),
    Twist {
        cp: CpIndex,
        axis: Vec3,
        local: Option<CpIndex>,
        amount: f32,
    },
    /// A new draw in the box each step.
    Random {
        min: Vec3,
        max: Vec3,
    },
    /// Each particle of the system above whirls what is within its radius about an axis, and the
    /// other way round when it is `flipped` by half a turn (`C_OP_ParentVortices`).
    Vortices {
        axis: Vec3,
        amount: f32,
        flips: bool,
    },
    /// A push of a strength that each particle has of its own, in the frame of a point if there is
    /// one (`C_OP_PerParticleForce`).
    Own {
        amount: Box<ScalarInput>,
        push: Box<VectorInput>,
        cp: Option<CpIndex>,
    },
    /// A pull to a control point, `amount` at distance 1 and `distance^-falloff` of it farther
    /// away; nearer than `min_distance` it is the force at distance 1.
    Attract {
        cp: CpIndex,
        amount: f32,
        falloff: f32,
        min_distance: f32,
        scale: Vec3,
    },
    DrivenAttract {
        cp: CpIndex,
        inputs: Box<[ScalarInput; 2]>,
        falloff: f32,
        scale: Vec3,
    },
    Turbulence {
        octaves: [(f32, Vec3); 4],
    },
    Varying {
        window: [f32; 2],
        start: Vec3,
        end: Vec3,
    },
    /// A push in the frame of a point (`C_OP_LocalAccelerationForce`).
    Local {
        cp: CpIndex,
        push: Box<VectorInput>,
    },
    /// A push that goes from one to another with the height over the plane through a point
    /// (`C_OP_ForceBasedOnDistanceToPlane`).
    Plane {
        cp: CpIndex,
        normal: Vec3,
        reach: [f32; 2],
        push: [Vec3; 2],
        exponent: f32,
    },
    Noise {
        kind: source::DirectionNoise,
        frequency: Vec3,
        scale: Vec3,
        offset: Vec3,
        rate: Vec3,
        seed: i32,
        jitter: f32,
    },
}

/// The bounds of [`Operator::ClampScalar`], the second no less than the first. None unless both are
/// finite: there is nothing to hold an attribute between then.
pub(crate) fn held_between(
    bounds: &[ScalarInput; 2],
    at: &ScalarContext<'_>,
    random: &mut SplitMix64,
) -> Option<[f32; 2]> {
    let [min, max] = bounds.each_ref().map(|bound| bound.eval(at, random));
    (min.is_finite() && max.is_finite()).then(|| [min, max.max(min)])
}

/// The push of one particle that whirls what is around it, whole in its middle and none at its rim.
fn whirl(place: Vec3, parent: &ParticlePool, source: usize, axis: Vec3, flips: bool) -> Vec3 {
    // The game turns the place of the particle round the middle of the world, and not its axis.
    let is_flipped = flips && parent.yaw[source] >= std::f32::consts::PI;
    let middle = if is_flipped {
        -parent.pos[source]
    } else {
        parent.pos[source]
    };
    let away = place - middle;
    let rim = parent.radius[source] + 1e-5;
    // Most are out of reach of most others.
    if away.length_squared() >= rim * rim {
        return Vec3::ZERO;
    }
    let share = away.length() / rim;
    let direction = away.normalize_or_zero();
    let outward = (direction - axis * direction.dot(axis)).normalize_or_zero();
    outward.cross(axis) * parent.alpha[source] * (1.0 - share * share).max(0.0)
}

impl Force {
    pub(crate) fn reads(&self) -> CpMask {
        match self {
            Self::Attract { cp, .. } | Self::Plane { cp, .. } => CpMask::of(*cp),
            Self::Local { cp, push } => push.reads().with(*cp),
            Self::Own { amount, push, cp } => {
                let read = amount.reads().union(push.reads());
                cp.map_or(read, |cp| read.with(cp))
            }
            Self::DrivenAttract { cp, inputs, .. } => reads_of(inputs.as_ref()).with(*cp),
            Self::Twist { cp, local, .. } => {
                local.map_or(CpMask::of(*cp), |axis| CpMask::of(*cp).with(axis))
            }
            _ => CpMask::EMPTY,
        }
    }

    pub(crate) fn at(
        &self,
        particle: &ParticleStep<'_>,
        context: &OperatorContext<'_>,
        ordinal: usize,
    ) -> Vec3 {
        let (pool, index) = (&*particle.pool, particle.index);
        match *self {
            Self::DrivenAttract {
                cp,
                ref inputs,
                falloff,
                scale,
            } => {
                let at = particle.scalar_context(context);
                let mut rng = particle_random(context.seed, pool.draw_key[index], ordinal);
                let [amount, min_distance] = inputs.each_ref().map(|v| v.eval(&at, &mut rng));
                Self::Attract {
                    cp,
                    amount,
                    min_distance,
                    falloff,
                    scale,
                }
                .at(particle, context, ordinal)
            }
            Self::Constant(force) => force,
            Self::Vortices {
                axis,
                amount,
                flips,
            } => context.parent.map_or(Vec3::ZERO, |parent| {
                let whirls = (0..parent.len())
                    .map(|source| whirl(pool.pos[index], parent, source, axis, flips) * amount);
                whirls.sum()
            }),
            Self::Own {
                ref amount,
                ref push,
                cp,
            } => {
                let at = particle.scalar_context(context);
                let mut rng = particle_random(context.seed, pool.draw_key[index], ordinal);
                let push = push.eval(&at, &mut rng) * amount.eval(&at, &mut rng);
                cp.map_or(push, |cp| context.points[cp].transform_direction(push))
            }
            Self::Local { cp, ref push } => {
                let at = particle.scalar_context(context);
                let mut rng = particle_random(context.seed, pool.draw_key[index], ordinal);
                context.points[cp].transform_direction(push.eval(&at, &mut rng))
            }
            Self::Plane {
                cp,
                normal,
                reach,
                push: [near, far],
                exponent,
            } => {
                let height = (pool.pos[index] - context.points[cp].pos).dot(normal);
                lerp_vec(near, far, power(fraction(height, reach), exponent))
            }
            Self::Varying { window, start, end } => {
                lerp_vec(start, end, fraction(context.system_age, window))
            }
            Self::Turbulence { octaves } => {
                let mut push = Vec3::ZERO;
                for (scale, amount) in octaves {
                    if scale != 0. && amount != Vec3::ZERO {
                        push +=
                            crate::math::field_noise(context.seed, pool.pos[index] * scale, false)
                                * amount;
                    }
                }
                push
            }
            Self::Noise {
                kind,
                frequency,
                scale,
                offset,
                rate,
                seed,
                jitter,
            } => {
                let p = pool.pos[index] * frequency + offset + rate * context.system_age;
                let noise = match kind {
                    source::DirectionNoise::Worley => crate::math::worley(seed as u64, p, jitter),
                    source::DirectionNoise::Curl => crate::math::field_noise(context.seed, p, true),
                    _ => crate::math::field_noise(context.seed, p, false),
                };
                noise * scale
            }
            Self::Twist {
                cp,
                axis,
                local,
                amount,
            } => {
                let axis = local.map_or(axis, |point| {
                    context.points[point].transform_direction(axis)
                });
                crate::math::radial_normal(axis.cross(pool.pos[index] - context.points[cp].pos))
                    * amount
            }
            Self::Random { min, max } => {
                let mut rng = particle_random(
                    context.seed ^ u64::from(pool.age[index].to_bits()),
                    pool.draw_key[index],
                    ordinal,
                );
                sample_box(&mut rng, min, max)
            }
            Self::Attract {
                cp,
                amount,
                falloff,
                min_distance,
                scale,
            } => {
                let toward = context.points[cp].pos - pool.pos[index];
                let distance = crate::math::radial_length(toward);
                if distance <= 0.0 {
                    return Vec3::ZERO;
                }
                let reach = if distance < min_distance {
                    1.0
                } else {
                    distance
                };
                let strength = amount * crate::math::attraction(reach, falloff);
                toward * (strength / distance) * scale
            }
        }
    }
}

/// The vector attributes an oscillation may move.
#[derive(serde::Serialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum VectorField {
    Position,
    /// Moving it moves the step's travel: the particle has not yet moved by what it is given.
    PreviousPosition,
    /// An oscillation keeps a color channel within 0 and 1; the other operators hold it to the
    /// bounds they are given.
    Color,
    /// Particle normal / orientation direction vector.
    Normal,
    /// The colour of a glow.
    Glow,
    /// A vector functions pass between each other through the particle.
    Scratch(ScratchVector),
}

#[derive(serde::Serialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScratchVector {
    First,
    Second,
    /// How far a particle is from its hitbox, which none of ours reads.
    HitboxOffset,
}

/// How many [`ScratchVector`]s a particle has.
pub const SCRATCH_VECTORS: usize = 3;

impl ScratchVector {
    pub(crate) const fn index(self) -> usize {
        self as usize
    }
}

/// Which particle of the system above one takes after.
#[derive(serde::Serialize, Clone, Copy, Debug, Default, PartialEq)]
pub enum Lineage {
    /// The one it is bound to: one after another, in birth order.
    #[default]
    Bound,
    /// Every so many, by its own number.
    Stride(f32),
    /// Any, drawn anew in every step.
    Drawn,
    /// The one whose event it was born of, and none if it was of no event.
    Event,
}

impl Lineage {
    /// The slot of the parent particle of a number `id`, of `count`.
    fn slot(self, id: u64, count: usize) -> Option<usize> {
        let Self::Stride(stride) = self else {
            return None;
        };
        let count = i64::try_from(count).ok().filter(|count| *count > 0)?;
        Some(((id as f64 * f64::from(stride)).floor() as i64).rem_euclid(count) as usize)
    }
}

/// What [`Operator::OscillateVector`] does.
#[derive(serde::Serialize, Clone, Debug)]
pub struct VectorOscillation {
    pub field: VectorField,
    /// Each axis's rate is drawn between the corners.
    pub rate: [Vec3; 2],
    /// Each axis's frequency is drawn between the corners.
    pub frequency: [Vec3; 2],
    /// Proportional, the phase is the frequency times the share of the particle's lifetime times
    /// `multiplier`, plus `offset`. Otherwise it is the frequency times `multiplier` times the
    /// system's age plus `offset`.
    pub multiplier: ScalarInput,
    pub offset: ScalarInput,
    pub rate_scale: ScalarInput,
    pub proportional: bool,
    /// The window is a share of the lifetime rather than seconds.
    pub window_in_lifetime: bool,
    /// Where in the window it starts and ends; each particle draws a start and an end.
    pub start: [f32; 2],
    pub end: [f32; 2],
    /// A position moves its previous position along, so that the motion is not a velocity.
    pub moves_previous: bool,
}

#[derive(serde::Serialize, Clone, Debug)]
pub enum Operator {
    LockPath {
        path: crate::geometry::Path,
        pairs: bool,
    },
    Noise {
        field: ScalarField,
        range: [ScalarInput; 2],
        scale: f32,
        time_scale: f32,
        additive: bool,
        angle: bool,
    },
    /// A scalar by how far along the way from one control point to another the particle is
    /// (`C_OP_PercentageBetweenCPs`, `C_OP_PercentageBetweenCPLerpCPs`).
    Percentage {
        field: ScalarField,
        input: [f32; 2],
        output: [ScalarInput; 2],
        start: CpIndex,
        end: CpIndex,
        radial: bool,
        active: bool,
        method: SetMethod,
    },
    PreviousDistance {
        field: ScalarField,
        previous: bool,
        input: [f32; 2],
        output: [f32; 2],
    },
    Ground(Box<Ground>),
    /// Semi-implicit movement with gravity and nonnegative per-second damping.
    BasicMovement {
        gravity: Vec3,
        drag: f32,
        passes: u8,
        /// The pull and the drag where they change, in place of those.
        driven: Option<Box<(VectorInput, ScalarInput)>>,
    },
    /// Kills a particle once its two alphas together fall to the threshold (`C_OP_AlphaDecay`).
    AlphaDecay {
        threshold: f32,
    },
    /// Kills a particle whose radius falls to the threshold (`C_OP_RadiusDecay`): how a
    /// projectile's model, shrunk by its end cap, leaves.
    RadiusDecay {
        threshold: f32,
    },
    /// The alpha rises over a duration each particle draws once (`C_OP_FadeIn`).
    FadeIn {
        duration: FadeDuration,
    },
    /// The alpha falls over the last stretch of the life, its length drawn once per particle
    /// (`C_OP_FadeOut`).
    FadeOut {
        duration: FadeDuration,
        /// Smoothstep rather than linear.
        ease: bool,
    },
    /// Applies both alpha curves and kills when the fade-out window ends.
    FadeAndKill {
        fade_in: TimeRange,
        fade_out: TimeRange,
        start_alpha: f32,
        end_alpha: f32,
    },
    InterpolateRadius {
        time: TimeRange,
        scale: [ScalarInput; 2],
        ease: bool,
        bias: f32,
    },
    /// The colour moves from its birth value to one each particle draws between two
    /// (`C_OP_ColorInterpolate`, `C_OP_ColorInterpolateRandom`).
    ColorFade {
        field: VectorField,
        time: TimeRange,
        colors: [Vec3; 2],
        ease: bool,
    },
    OscillateScalar {
        field: ScalarField,
        rate: [f32; 2],
        frequency: [f32; 2],
        phase: f32,
        multiplier: f32,
        start: [f32; 2],
        end: [f32; 2],
        normalized: bool,
        proportional: bool,
    },
    /// A vector attribute moves each step by a sinusoid of a rate and a frequency each particle
    /// draws once (`C_OP_OscillateVector`), the rate per second and scaled by the function's
    /// strength, inside a window of its age or its share of its lifetime.
    OscillateVector(Box<VectorOscillation>),
    /// An attribute moves from its birth value to `target` over a window of the particle's age
    /// (`C_OP_LerpScalar`), and stays there.
    LerpScalar {
        field: ScalarField,
        target: f32,
        time: TimeRange,
    },
    /// The same of a vector (`C_OP_LerpVector`).
    LerpVector {
        field: VectorField,
        target: Vec3,
        time: TimeRange,
    },
    /// An attribute held within bounds each step (`C_OP_ClampScalar`).
    ClampScalar {
        field: ScalarField,
        bounds: Box<[ScalarInput; 2]>,
    },
    /// A vector attribute held within bounds per axis each step (`C_OP_ClampVector`).
    ClampVector {
        field: VectorField,
        min: Vec3,
        max: Vec3,
    },
    /// An attribute moves each step by a sinusoid of the system's age, as a vector attribute does
    /// under [`Operator::OscillateVector`] (`C_OP_OscillateScalarSimple`).
    OscillateScalarSimple {
        field: ScalarField,
        rate: f32,
        frequency: f32,
        multiplier: f32,
        offset: f32,
    },
    /// An attribute from an input each step (`C_OP_SetFloat`), `share` of the way to it.
    Set {
        field: ScalarField,
        method: SetMethod,
        input: ScalarInput,
        share: f32,
    },
    /// An attribute changes at a rate within a window (`C_OP_RampScalarLinear`). A particle draws
    /// its rate and window once.
    RampScalar {
        /// None for one that has its whole rate at once.
        rise: Option<Rise>,
        field: ScalarField,
        rate: [f32; 2],
        start: [f32; 2],
        end: [f32; 2],
        /// The window is in shares of the lifetime, not seconds.
        proportional: bool,
    },
    /// An attribute moves to a value over a time from the end cap on (`C_OP_LerpEndCapScalar`).
    LerpToInEndCap {
        field: ScalarField,
        value: f32,
        time: f32,
    },
    /// A vector attribute moves to a value over a time from the end cap on
    /// (`C_OP_LerpEndCapVector`).
    LerpToVectorInEndCap {
        field: VectorField,
        value: Vec3,
        time: f32,
    },
    /// An attribute drawn anew between two values as the end cap begins
    /// (`C_OP_ReinitializeScalarEndCap`).
    DrawAtEndCap {
        field: ScalarField,
        range: [f32; 2],
    },
    /// An attribute from the place of each particle in the pool as the end cap begins
    /// (`C_OP_RemapParticleCountOnScalarEndCap`): the places `input` mapped onto `output`,
    /// counted from the newest particle when `backwards`. The particles in no such place keep
    /// what they have. It acts on the pool, see [`Self::apply_to_pool`].
    CountAtEndCap {
        field: ScalarField,
        input: [i32; 2],
        output: [f32; 2],
        backwards: bool,
        method: SetMethod,
    },
    /// A vector attribute from a control point's position each step, mapped per axis from
    /// `input` to `output` (`C_OP_RemapCPtoVector`).
    RemapPointToVector {
        cp: CpIndex,
        field: VectorField,
        input: [Vec3; 2],
        output: [Vec3; 2],
    },
    /// The roll turned toward facing a control point on the ground plane, `strength` of the way
    /// each step (`C_OP_Orient2DRelToCP`).
    Orient2dRelToCp {
        cp: Option<CpIndex>,
        field: ScalarField,
        offset: f32,
        strength: f32,
    },
    /// An angle from the way a control point faces over the ground, `offset` on from its back,
    /// `strength` of the way each step (`C_OP_RemapCPOrientationToYaw`).
    PointYaw {
        cp: CpIndex,
        field: ScalarField,
        offset: f32,
        strength: f32,
    },
    /// The first sequence of each of `pairs` becomes the second at one moment
    /// (`C_OP_RemapNamedModelSequenceOnceTimed`, `C_OP_RemapNamedModelSequenceEndCap`).
    SwitchSequence {
        at: crate::Moment,
        pairs: Arc<[(u32, u32)]>,
        from: ScalarField,
        into: ScalarField,
    },
    /// Pitch, yaw and roll from a control point's own, each with its part of `offset` added
    /// (`C_OP_RemapCPOrientationToRotations`).
    PointAngles {
        cp: CpIndex,
        offset: Vec3,
    },
    SetToControlPoint {
        cp: CpIndex,
        offset: Vec3,
        local: bool,
    },
    Direction {
        cp: CpIndex,
        field: VectorField,
        scale: f32,
        angle: f32,
        axis: Vec3,
        normalize: bool,
    },
    RemapSpeed {
        field: ScalarField,
        input: [f32; 2],
        output: [f32; 2],
    },
    /// The speed held between two bounds (`C_OP_MaxVelocity`); a bound of 0 is none. A bound may
    /// be a control point's component: a missile's speed is the second point's first. The upper one
    /// holds the way of a step as well, so that a particle goes no faster along a path.
    MaxVelocity {
        min: ScalarInput,
        max: ScalarInput,
    },
    /// A vector attribute from smooth noise at the particle's place and the system's age
    /// (`C_OP_VectorNoise`): each axis its own noise, drawn between the corners, added per second
    /// when `additive`.
    VectorNoise {
        field: VectorField,
        min: Vec3,
        max: Vec3,
        scale: f32,
        time_scale: f32,
        additive: bool,
    },
    MaintainPath {
        path: crate::geometry::Path,
        count: ScalarInput,
        max_distance: ScalarInput,
        cohesion: ScalarInput,
        looped: bool,
        live_count: bool,
    },
    /// The particles of the system stand in a row, centred on where they are as a whole
    /// (`C_OP_MovementMaintainOffset`): the `i`th of `n` is `((n - 1) / 2 - i) * offset` from the
    /// mean of the particles' positions, and from the mean of their previous ones, so the row
    /// travels with the mean. It acts on the pool, not on one particle: see [`Self::apply_to_pool`].
    MaintainOffset {
        offset: Vec3,
        /// The offset is turned with this control point.
        cp: Option<CpIndex>,
        /// The offset is times the particle's radius.
        radius_scale: bool,
    },
    /// Kills a particle past its lifetime. Nothing else does: a particle of a system without it
    /// lives on at any age (Dota's `NumActive` of such systems stays 1 for as long as they last).
    Decay,
    RopeDecay,
    /// Moves a particle by what a control point has moved since the last step, and turns it about
    /// the point by what it has turned when `rotate`. One born within the step follows only for
    /// the share of it that it lived. The lock holds until a share of the
    /// particle's lifetime and lets go by a later one: `window` is where each of the two is drawn
    /// for the particle, as `[low, high, exponent]` of the share (a start of 1 or more is a lock
    /// for life). A move longer than `jump` (0 none) is followed whole, whatever the window. A
    /// `range` fades the lock with the particle's distance from the point, by `bias`: whole at the
    /// point, none from `range` on.
    PositionLock {
        cp: CpIndex,
        scale: Vec3,
        rotate: bool,
        previous_scale: f32,
        window: [[f32; 3]; 2],
        jump: f32,
        range: f32,
        bias: f32,
    },
    /// An attribute from how far a particle is from a control point (`C_OP_DistanceToTransform`).
    /// The distance, scaled per axis, is mapped from `input` onto `output` in squared distance,
    /// as the game does, and written by `method`; `active_range` leaves the particles outside
    /// `input` as they are.
    DistanceToCp {
        field: ScalarField,
        cp: CpIndex,
        input: [ScalarInput; 2],
        output: [ScalarInput; 2],
        method: SetMethod,
        active_range: bool,
        scale: VectorInput,
    },
    /// Turns the particles, and where they were, about an axis through a control point
    /// (`C_OP_MovementRotateParticleAroundAxis`), `rate` degrees a second. A local axis is in the
    /// point's frame.
    RotateAroundAxis {
        cp: CpIndex,
        axis: VectorInput,
        rate: ScalarInput,
        local: bool,
    },
    /// Slows what moves within `range` of a control point. The move of the step, from the
    /// previous position, and the velocity that carries it on shrink by `(distance / range)`
    /// raised to `scale`, so a particle at the point stops and one at the edge is left alone.
    DampenToCp {
        cp: CpIndex,
        range: f32,
        scale: f32,
    },
    /// A vector attribute from an input each step (`C_OP_SetVec`): `share` of the way from what
    /// it holds to what `method` makes of the input's value.
    SetVector {
        field: VectorField,
        method: SetMethod,
        input: VectorInput,
        share: ScalarInput,
    },
    /// Turns the roll at a rate in radians per second.
    Spin {
        minimum: f32,
        stop: f32,
        yaw: bool,
        rate: f32,
    },
    /// Kills a particle once the end cap has lasted as long as it was to live, and as the system
    /// had run before (`C_OP_EndCapDecay`).
    EndCapDecay,
    /// Holds the last particle, or the one of a number, at a point (`C_OP_PinParticleToCP`).
    PinToPoint {
        cp: CpIndex,
        offset: Vec3,
        local: bool,
        place: Option<u32>,
    },
    Relation(crate::Relation),
    Signal(Box<crate::Signal>),
    Neighbor(Box<crate::Neighbor>),
    Blend(Box<crate::Blend>),
    Switch(Box<crate::Switch>),
    /// How much of a point is seen, mapped onto an attribute
    /// (`C_OP_RemapTransformVisibilityToScalar`).
    PointVisibility {
        cp: CpIndex,
        radius: f32,
        field: ScalarField,
        input: [f32; 2],
        output: [f32; 2],
        method: SetMethod,
    },
    Lights(Box<crate::PointLights>),
    Flock(crate::Flock),
    /// Shifts the hue in degrees, the saturation and the lightness of the colour a particle has
    /// (`C_OP_ColorAdjustHSL`): the one it was born with, or that of this step where another
    /// function gives it one in each.
    ShiftColor {
        by: Box<[ScalarInput; 3]>,
        is_given: bool,
    },
    /// Kills every particle this long into the end cap.
    EndCapTimedDecay {
        decay: ScalarInput,
    },
    /// Lerps particle alpha from its initial value to `target` over `duration` seconds in end-cap.
    LerpEndCapAlpha {
        target: f32,
        duration: f32,
    },
    /// Kills a particle by its distance from a point offset from a control point
    /// (`C_OP_DistanceCull`).
    DistanceCull {
        cp: CpIndex,
        offset: Vec3,
        distance: f32,
        cull_inside: bool,
    },
    /// Copies a field from the bound parent's current state if that particle is still live.
    InheritFromParentParticlesV2 {
        field: ParticleField,
        scale: f32,
        lineage: Lineage,
        /// How far it goes to what that has in each step.
        share: Box<ScalarInput>,
        /// Kills one that has none to take after.
        orphans_die: bool,
    },
    SnapshotRigidSkinToBones {
        cp: CpIndex,
    },
    SnapshotSkinToBones {
        cp: CpIndex,
    },
    /// Locks particles to the bone or hitbox on `cp` they were bound to (`C_OP_LockToBone`).
    LockToBone {
        cp: CpIndex,
        fade: [f32; 2],
        previous_scale: f32,
        rigid: bool,
        use_bones: bool,
        rotation: u8,
    },
    /// Moves particles toward their bound hitbox/snapshot target on `cp` (`C_OP_MoveToHitbox`).
    MoveToHitbox {
        cp: CpIndex,
        lifetime: [f32; 2],
        previous_scale: f32,
        constant: bool,
        interpolation: ScalarInput,
    },
    /// Rotates particle normals by `cp`'s frame-to-frame orientation change (`C_OP_NormalLock`).
    NormalLock {
        cp: CpIndex,
    },
    /// Writes a scaled (or normalized) copy of the particle's velocity into `field`.
    RemapVelocityToVector {
        field: VectorField,
        scale: f32,
        normalize: bool,
    },
    SpinUpdate,
    FadeAlternate {
        duration: f32,
        fade_in: bool,
    },
    ScalePreviousDistance {
        field: ScalarField,
        previous: bool,
        input: [f32; 2],
        output: [f32; 2],
        method: SetMethod,
    },
    Visibility {
        field: ScalarField,
        radius_field: ScalarField,
        radius_scale: f32,
        input: [f32; 2],
        output: [f32; 2],
    },
    ControlDistance {
        start: CpIndex,
        end: CpIndex,
        field: ScalarField,
        input: [f32; 2],
        output: [f32; 2],
        method: SetMethod,
    },
    RotateVector {
        field: VectorField,
        axes: [Vec3; 2],
        rates: [f32; 2],
        normalize: bool,
    },
}

/// Coefficients shared by the particles that took a full time step. Births
/// with a partial step still sample their own time. Random and attribute
/// providers are always evaluated in the original draw order.
#[derive(Clone, Copy, Default)]
pub(crate) enum Coefficients {
    #[default]
    Varying,
    Movement(f32, f32),
    Turn(f32, Quat),
    Radius([f32; 2]),
}

fn retained(dt: f32, drag: f32) -> f32 {
    if dt == 0. || drag == 0. {
        1.
    } else {
        power(1. - drag, 30. * dt)
    }
}

impl Coefficients {
    pub(crate) fn prepare(op: &Operator, points: &ControlPoints, strength: f32, step: f32) -> Self {
        match op {
            Operator::BasicMovement {
                drag, driven: None, ..
            } => {
                let dt = step * strength;
                Self::Movement(dt, retained(dt, *drag))
            }
            Operator::RotateAroundAxis {
                cp,
                axis: VectorInput::Literal(axis),
                rate,
                local,
            } if rate.is_constant() => {
                let angle = rate.constant().unwrap().to_radians() * step;
                Self::Turn(step, axis_turn(&points[*cp], *local, *axis, angle))
            }
            Operator::InterpolateRadius { scale, .. } => {
                if let [Some(a), Some(b)] = scale.each_ref().map(ScalarInput::constant) {
                    Self::Radius([a, b])
                } else {
                    Self::Varying
                }
            }
            _ => Self::Varying,
        }
    }
    pub(crate) fn retention(self, dt: f32, drag: f32) -> f32 {
        if let Self::Movement(t, value) = self
            && t == dt
        {
            value
        } else {
            retained(dt, drag)
        }
    }
    pub(crate) fn radius(
        self,
        p: &ParticleStep<'_>,
        ctx: &OperatorContext<'_>,
        scale: &[ScalarInput; 2],
        ordinal: usize,
    ) -> [f32; 2] {
        if let Self::Radius(range) = self {
            return range;
        }
        let at = p.scalar_context(ctx);
        let mut rng = particle_random(ctx.seed, p.pool.draw_key[p.index], ordinal);
        scale.each_ref().map(|s| s.eval(&at, &mut rng))
    }
}

fn axis_turn(point: &crate::ControlPoint, local: bool, axis: Vec3, angle: f32) -> Quat {
    let mut direction = normalize(axis);
    if direction == Vec3::ZERO {
        direction = Vec3::Z;
    }
    if local {
        direction = point.transform_direction(direction);
    }
    turn_about(direction, angle)
}

pub(crate) struct OperatorContext<'a> {
    pub(crate) coefficients: Coefficients,
    pub(crate) points: &'a ControlPoints,
    pub(crate) parent: Option<&'a ParticlePool>,
    pub(crate) seed: u64,
    pub(crate) system_age: f32,
    /// Seconds the system moves on by.
    pub(crate) step: f32,
    /// Seconds since the end cap began, `None` before it.
    pub(crate) end_cap_age: Option<f32>,
    /// How strongly the function runs now, above 0 and up to 1: a ramped timing gives less.
    pub(crate) strength: f32,
}

impl OperatorContext<'_> {
    /// Whether this is the first step of the end cap.
    pub(crate) fn begins_end_cap(&self) -> bool {
        self.end_cap_age.is_some_and(|age| age <= self.step)
    }

    /// The share of the step a particle this old has lived through, less than all of it when it
    /// was born within the step.
    pub(crate) fn share_lived(&self, age: f32) -> f32 {
        if self.step > 0.0 {
            age.min(self.step) / self.step
        } else {
            1.0
        }
    }
}

pub(crate) struct ParticleStep<'a> {
    pub(crate) pool: &'a mut ParticlePool,
    pub(crate) index: usize,
}

impl<'a> ParticleStep<'a> {
    pub(crate) fn new(pool: &'a mut ParticlePool, index: usize) -> Self {
        Self { pool, index }
    }

    pub(crate) fn time(&self, range: TimeRange) -> f32 {
        range.age(self.pool.age[self.index], self.pool.lifetime[self.index])
    }

    pub(crate) fn progress(&self, range: TimeRange) -> f32 {
        fraction(self.time(range), range.bounds())
    }

    /// Whether what interpolates over `range` acts: from its start to one step past its end, the
    /// step that leaves its last value behind. A range shorter than a step takes two.
    pub(crate) fn interpolates(&self, range: TimeRange) -> bool {
        let (lifetime, [start, end]) = (self.pool.lifetime[self.index], range.bounds());
        let step = range.age(self.pool.step_time[self.index], lifetime);
        let last = if end - start <= step {
            start + step
        } else {
            end
        };
        start < end && lifetime > 0.0 && (start..=last + step).contains(&self.time(range))
    }

    /// The colour it draws between two, once for each function.
    pub(crate) fn draw_color(&self, [low, high]: [Vec3; 2], seed: u64, ordinal: usize) -> Vec3 {
        let mut rng = particle_random(seed, self.pool.draw_key[self.index], ordinal);
        sample_box(&mut rng, low, high)
    }

    fn fade(&mut self, multiplier: f32) {
        self.pool.fade[self.index] *= multiplier;
        self.pool.alpha[self.index] =
            self.pool.unfaded_alpha[self.index] * self.pool.fade[self.index];
    }

    fn attributes(&self) -> Attributes {
        self.pool.attributes(self.index)
    }
    pub(crate) fn turn(&self, ctx: &OperatorContext<'_>, op: &Operator, ordinal: usize) -> Quat {
        let step = self.pool.step_time[self.index];
        if let Coefficients::Turn(t, turn) = ctx.coefficients
            && t == step
        {
            return turn;
        }
        let Operator::RotateAroundAxis {
            cp,
            axis,
            rate,
            local,
        } = op
        else {
            unreachable!()
        };
        let at = self.scalar_context(ctx);
        let mut rng = particle_random(ctx.seed, self.pool.draw_key[self.index], ordinal);
        let angle = rate.eval(&at, &mut rng).to_radians() * step;
        axis_turn(&ctx.points[*cp], *local, axis.eval(&at, &mut rng), angle)
    }
    pub(crate) fn scalar_context<'c>(&self, context: &'c OperatorContext<'c>) -> ScalarContext<'c> {
        self.pool.scalar_context(self.index, context)
    }

    fn remap(
        &mut self,
        field: ScalarField,
        value: f32,
        input: [f32; 2],
        output: [f32; 2],
        method: SetMethod,
        strength: f32,
    ) {
        let next = method.apply(
            self.attributes().get(field),
            self.birth_value(field),
            lerp(output, fraction(value, input)),
            strength,
            self.pool.step_time[self.index],
        );
        self.set_scalar(field, next);
    }

    /// Trace once. The device uses the same target and applies the translation
    /// to its own current and previous positions in program order.
    pub(crate) fn project(
        &mut self,
        ground: &Ground,
        context: &OperatorContext<'_>,
        ordinal: usize,
    ) -> Option<(Vec3, f32, Option<Vec3>)> {
        let index = self.index;
        let at = self.scalar_context(context);
        let mut random = particle_random(context.seed, self.pool.draw_key[index], ordinal);
        let pool = &mut self.pool;
        let mut scratch = None;
        let cache = if ground.references != [None; 2] || ground.preserve_offset.is_some() {
            pool.ground_sample(ordinal, index)
        } else {
            &mut scratch
        };
        let first = cache.is_none();
        match ground.sample(&at, &mut random, cache) {
            Projection::Missing => pool.missing_input[index] = true,
            Projection::Kill => pool.dead[index] = true,
            Projection::Keep => {}
            Projection::Place(position, normal) => {
                let carried = ground
                    .lerp_cp
                    .filter(|cp| !first && ground.tolerance > 0. && !at.points.is_cut(*cp))
                    .map(|cp| (at.points.displacement(cp).length() / ground.tolerance).min(1.));
                let glided =
                    (ground.lerp > 0.).then(|| (pool.step_time[index] / ground.lerp).clamp(0., 1.));
                // Travel only hurries the glide: what stands still comes to the ground as well.
                let share = match (carried, glided) {
                    (Some(carried), Some(glided)) => carried.max(glided),
                    (Some(share), None) | (None, Some(share)) => share,
                    (None, None) => 1.,
                };
                let delta = (position - pool.pos[index]) * share;
                pool.pos[index] += delta;
                pool.prev_pos[index] += delta;
                if let Some(value) = normal {
                    pool.normal[index] = value;
                }
                return Some((position, share, normal));
            }
        }
        None
    }
    pub(crate) fn set_scalar(&mut self, field: ScalarField, value: f32) {
        let index = self.index;
        let pool = &mut self.pool;
        match field {
            ScalarField::AlphaAlternate => pool.alpha2[index] = value.clamp(0.0, 1.0),
            ScalarField::Alpha => {
                pool.unfaded_alpha[index] = value.clamp(0.0, 1.0);
                pool.alpha[index] = pool.unfaded_alpha[index] * pool.fade[index];
            }
            ScalarField::Radius => pool.radius[index] = value.max(0.0),
            ScalarField::Rotation => pool.rotation[index] = value,
            ScalarField::RotationSpeed => pool.rot_speed[index] = value,
            ScalarField::Yaw => pool.yaw[index] = value,
            ScalarField::Pitch => pool.pitch[index] = value,
            ScalarField::Lifetime => pool.lifetime[index] = value,
            ScalarField::TrailLength => pool.trail_length[index] = value.max(0.0),
            ScalarField::Scratch(slot) => pool.scratch[index][slot.index()] = value,
            ScalarField::Sequence => pool.sequence[index] = value.max(0.0) as u32,
            ScalarField::SecondSequence => {
                pool.second_number[index] = value;
                pool.second_sequence[index] = value.max(0.0) as u32;
            }
        }
    }

    pub(crate) fn vector(&self, field: VectorField) -> Vec3 {
        let (pool, index) = (&*self.pool, self.index);
        match field {
            VectorField::Position => pool.pos[index],
            VectorField::PreviousPosition => pool.prev_pos[index],
            VectorField::Color => pool.color_rgb[index],
            VectorField::Normal => pool.normal[index],
            VectorField::Glow => pool.glow[index],
            VectorField::Scratch(slot) => pool.scratch_vectors[index][slot.index()],
        }
    }

    /// Writes a value into a vector attribute as `method` says.
    pub(crate) fn write_vector(
        &mut self,
        field: VectorField,
        method: SetMethod,
        value: Vec3,
        share: f32,
    ) {
        let current = self.vector(field);
        let initial = self.pool.initial_vectors(self.index).get(field);
        let step = self.pool.step_time[self.index];
        self.set_vector(
            field,
            method.apply_vector(current, initial, value, share, step),
        );
    }

    pub(crate) fn set_vector(&mut self, field: VectorField, value: Vec3) {
        if !value.is_finite() {
            return;
        }
        let (pool, index) = (&mut *self.pool, self.index);
        match field {
            VectorField::Position => pool.pos[index] = value,
            VectorField::PreviousPosition => pool.prev_pos[index] = value,
            VectorField::Color => pool.color_rgb[index] = value,
            VectorField::Normal => pool.normal[index] = value,
            VectorField::Glow => pool.glow[index] = value,
            VectorField::Scratch(slot) => pool.scratch_vectors[index][slot.index()] = value,
        }
    }

    pub(crate) fn birth_value(&self, field: ScalarField) -> f32 {
        self.pool.birth_value(self.index, field)
    }
}

impl ParticlePool {
    pub(crate) fn birth_value(&self, index: usize, field: ScalarField) -> f32 {
        match field {
            ScalarField::AlphaAlternate => self.start_alpha2[index],
            ScalarField::Alpha => self.start_alpha[index],
            ScalarField::Radius => self.start_radius[index],
            ScalarField::Rotation => self.start_rotation[index],
            ScalarField::RotationSpeed => self.start_rot_speed[index],
            ScalarField::Yaw => self.start_yaw[index],
            ScalarField::Pitch => self.start_pitch[index],
            ScalarField::Lifetime => self.start_lifetime[index],
            ScalarField::TrailLength => self.start_trail_length[index],
            ScalarField::Scratch(slot) => self.start_scratch[index][slot.index()],
            ScalarField::Sequence => self.sequence[index] as f32,
            ScalarField::SecondSequence => self.start_second_number[index],
        }
    }
}

impl Operator {
    /// Whether particles may die of it.
    pub(crate) fn kills(&self) -> bool {
        if let Self::Neighbor(neighbor) = self {
            return neighbor.kills();
        }
        matches!(
            self,
            Self::Decay
                | Self::RopeDecay
                | Self::AlphaDecay { .. }
                | Self::RadiusDecay { .. }
                | Self::FadeAndKill { .. }
                | Self::EndCapDecay
                | Self::EndCapTimedDecay { .. }
                | Self::DistanceCull { .. }
                | Self::Relation(crate::Relation::Behind { .. })
                | Self::InheritFromParentParticlesV2 {
                    orphans_die: true,
                    ..
                }
        )
    }

    /// Whether a timing that ramps may stand: it scales what it does by the strength that gives,
    /// or is known to run whole at any, as the plain alpha fades, what kills and what looks at
    /// another particle do. The others run at full strength or not at all.
    pub(crate) fn allows_ramps(&self) -> bool {
        matches!(
            self,
            Self::FadeIn { .. }
                | Self::FadeOut { .. }
                | Self::Decay
                | Self::AlphaDecay { .. }
                | Self::RadiusDecay { .. }
                | Self::EndCapTimedDecay { .. }
                | Self::PointYaw { .. }
                | Self::DrawAtEndCap { .. }
                | Self::CountAtEndCap { .. }
                | Self::RotateVector { .. }
                | Self::ControlDistance { .. }
                | Self::Visibility { .. }
                | Self::Spin { .. }
                | Self::SpinUpdate
                | Self::BasicMovement { .. }
                | Self::VectorNoise { .. }
                | Self::PositionLock { .. }
                | Self::Percentage { .. }
                | Self::ColorFade { .. }
                | Self::SetVector { .. }
                | Self::OscillateScalar { .. }
                | Self::RemapPointToVector { .. }
                | Self::RemapSpeed { .. }
                | Self::OscillateVector(_)
                | Self::RampScalar { .. }
                | Self::Set { .. }
                | Self::DistanceToCp { .. }
                | Self::RotateAroundAxis { .. }
                | Self::MoveToHitbox { .. }
                | Self::DampenToCp { .. }
                | Self::LerpToInEndCap { .. }
                | Self::LerpScalar { .. }
                | Self::LerpVector { .. }
                | Self::OscillateScalarSimple { .. }
                | Self::Direction { .. }
                | Self::Ground(_)
                | Self::Orient2dRelToCp { .. }
                | Self::SetToControlPoint { .. }
                | Self::NormalLock { .. }
                | Self::InterpolateRadius { .. }
                | Self::PinToPoint { .. }
                | Self::ShiftColor { .. }
                | Self::LockPath { .. }
                | Self::Relation(_)
                | Self::Signal(_)
                | Self::Neighbor(_)
                | Self::Blend(_)
                | Self::Switch(_)
                | Self::PointVisibility { .. }
                | Self::Lights(_)
                | Self::Flock(_)
        )
    }

    /// Whether it gives its particles a colour in every step.
    pub(crate) fn gives_color(&self) -> bool {
        match *self {
            Self::ShiftColor { .. } | Self::Lights(_) => true,
            Self::Blend(ref blend) => blend.into == Attribute::Vector(VectorField::Color),
            Self::Neighbor(ref neighbor) => {
                neighbor.writes() == Attribute::Vector(VectorField::Color)
            }
            Self::OscillateVector(ref oscillation) => oscillation.field == VectorField::Color,
            Self::ColorFade { field, .. }
            | Self::SetVector { field, .. }
            | Self::ClampVector { field, .. }
            | Self::LerpVector { field, .. }
            | Self::LerpToVectorInEndCap { field, .. }
            | Self::RemapPointToVector { field, .. }
            | Self::Direction { field, .. }
            | Self::VectorNoise { field, .. }
            | Self::RemapVelocityToVector { field, .. }
            | Self::RotateVector { field, .. } => field == VectorField::Color,
            _ => false,
        }
    }

    /// Whether it gives its particles a number of their own to pick by.
    pub(crate) fn gives(&self, pick: Pick) -> bool {
        match (self, pick) {
            (
                Self::Noise { field, .. }
                | Self::Percentage { field, .. }
                | Self::PreviousDistance { field, .. }
                | Self::OscillateScalar { field, .. }
                | Self::OscillateScalarSimple { field, .. }
                | Self::LerpScalar { field, .. }
                | Self::ClampScalar { field, .. }
                | Self::Set { field, .. }
                | Self::RampScalar { field, .. }
                | Self::LerpToInEndCap { field, .. }
                | Self::DrawAtEndCap { field, .. }
                | Self::CountAtEndCap { field, .. }
                | Self::Orient2dRelToCp { field, .. }
                | Self::PointYaw { field, .. }
                | Self::RemapSpeed { field, .. }
                | Self::DistanceToCp { field, .. }
                | Self::ScalePreviousDistance { field, .. }
                | Self::ControlDistance { field, .. }
                | Self::PointVisibility { field, .. }
                | Self::SwitchSequence { into: field, .. },
                Pick::Scalar(wanted),
            ) => *field == wanted,
            (Self::Switch(switch), _) => pick == Pick::Scalar(switch.into),
            (Self::Blend(blend), _) => blend.into.is(pick),
            // What ends lives makes none of them longer where they end by themselves.
            (Self::Neighbor(neighbor), _) => !neighbor.kills() && neighbor.writes().is(pick),
            (
                Self::Visibility {
                    field,
                    radius_field,
                    ..
                },
                Pick::Scalar(wanted),
            ) => [field, radius_field].contains(&&wanted),
            (Self::InheritFromParentParticlesV2 { field, .. }, _) => field.is(pick),
            (
                Self::FadeIn { .. }
                | Self::FadeOut { .. }
                | Self::FadeAndKill { .. }
                | Self::LerpEndCapAlpha { .. },
                _,
            ) => pick == Pick::Scalar(ScalarField::Alpha),
            (Self::FadeAlternate { .. }, _) => pick == Pick::Scalar(ScalarField::AlphaAlternate),
            (Self::InterpolateRadius { .. }, _) => pick == Pick::Scalar(ScalarField::Radius),
            (Self::Spin { yaw, .. }, _) => {
                pick == Pick::Scalar(if *yaw {
                    ScalarField::Yaw
                } else {
                    ScalarField::Rotation
                })
            }
            (Self::SpinUpdate, _) => pick == Pick::Scalar(ScalarField::Rotation),
            (Self::PointAngles { .. }, Pick::Scalar(wanted)) => matches!(
                wanted,
                ScalarField::Pitch | ScalarField::Yaw | ScalarField::Rotation
            ),
            _ => false,
        }
    }

    /// The control points it reads, which must hold a value for it to run.
    pub(crate) fn reads(&self) -> CpMask {
        match self {
            Self::LockPath { path, pairs } => path.points_read(*pairs),
            Self::Noise { range, .. } => reads_of(range),
            Self::Percentage {
                start, end, output, ..
            } => CpMask::of(*start).with(*end).union(reads_of(output)),
            Self::ControlDistance { start, end, .. } => CpMask::of(*start).with(*end),
            Self::Relation(relation) => relation.reads(),
            Self::Signal(signal) => signal.reads(),
            Self::ClampScalar { bounds, .. } => reads_of(bounds.as_ref()),
            Self::Neighbor(neighbor) => neighbor.reads(),
            Self::Blend(blend) => blend.reads(),
            Self::Switch(_) => CpMask::EMPTY,
            Self::PointVisibility { cp, .. } => CpMask::of(*cp),
            // A point that nobody set is in the middle of the world, and reaches nobody from there.
            Self::Lights(_) | Self::Flock(_) => CpMask::EMPTY,
            Self::ShiftColor { by, .. } => reads_of(by.as_ref()),
            Self::ScalePreviousDistance { .. }
            | Self::EndCapDecay
            | Self::SwitchSequence { .. }
            | Self::RotateVector { .. }
            | Self::Visibility { .. } => CpMask::EMPTY,
            Self::PositionLock { cp, .. }
            | Self::PointYaw { cp, .. }
            | Self::PointAngles { cp, .. }
            | Self::RemapPointToVector { cp, .. }
            | Self::SetToControlPoint { cp, .. }
            | Self::Direction { cp, .. }
            | Self::DampenToCp { cp, .. }
            | Self::DistanceCull { cp, .. }
            | Self::PinToPoint { cp, .. }
            | Self::SnapshotRigidSkinToBones { cp }
            | Self::SnapshotSkinToBones { cp }
            | Self::LockToBone { cp, .. }
            | Self::NormalLock { cp } => CpMask::of(*cp),
            Self::MaintainPath {
                path,
                count,
                max_distance,
                cohesion,
                ..
            } => path
                .reads()
                .union(count.reads())
                .union(max_distance.reads())
                .union(cohesion.reads()),
            Self::PreviousDistance { .. } | Self::RemapSpeed { .. } => CpMask::EMPTY,
            Self::Orient2dRelToCp { cp, .. } | Self::MaintainOffset { cp, .. } => {
                cp.map_or(CpMask::EMPTY, CpMask::of)
            }
            Self::MoveToHitbox {
                cp, interpolation, ..
            } => CpMask::of(*cp).union(interpolation.reads()),
            Self::Ground(ground) => ground.reads(),
            Self::Set { input, .. } => input.reads(),
            Self::DistanceToCp {
                cp,
                input,
                output,
                scale,
                ..
            } => input
                .iter()
                .chain(output)
                .fold(CpMask::of(*cp).union(scale.reads()), |mask, value| {
                    mask.union(value.reads())
                }),
            Self::RotateAroundAxis { cp, axis, rate, .. } => {
                CpMask::of(*cp).union(axis.reads()).union(rate.reads())
            }
            Self::SetVector { input, share, .. } => input.reads().union(share.reads()),
            Self::MaxVelocity { min, max } => min.reads().union(max.reads()),
            Self::OscillateVector(value) => value
                .multiplier
                .reads()
                .union(value.offset.reads())
                .union(value.rate_scale.reads()),
            Self::InterpolateRadius { scale, .. } => reads_of(scale),
            Self::EndCapTimedDecay { decay } => decay.reads(),
            Self::BasicMovement { driven, .. } => driven.as_ref().map_or(CpMask::EMPTY, |driven| {
                driven.0.reads().union(driven.1.reads())
            }),
            Self::AlphaDecay { .. }
            | Self::RadiusDecay { .. }
            | Self::FadeIn { .. }
            | Self::FadeOut { .. }
            | Self::FadeAndKill { .. }
            | Self::ColorFade { .. }
            | Self::OscillateScalar { .. }
            | Self::LerpScalar { .. }
            | Self::LerpVector { .. }
            | Self::ClampVector { .. }
            | Self::OscillateScalarSimple { .. }
            | Self::RampScalar { .. }
            | Self::LerpToInEndCap { .. }
            | Self::LerpToVectorInEndCap { .. }
            | Self::DrawAtEndCap { .. }
            | Self::CountAtEndCap { .. }
            | Self::RopeDecay
            | Self::Decay
            | Self::VectorNoise { .. }
            | Self::Spin { .. }
            | Self::RemapVelocityToVector { .. }
            | Self::LerpEndCapAlpha { .. }
            | Self::InheritFromParentParticlesV2 { .. }
            | Self::FadeAlternate { .. }
            | Self::SpinUpdate => CpMask::EMPTY,
        }
    }

    /// Whether it acts on the whole pool at once, which [`Self::apply_to_pool`] does, rather than
    /// on one particle at a time.
    pub(crate) fn acts_on_pool(&self) -> bool {
        matches!(
            self,
            Self::RopeDecay
                | Self::CountAtEndCap { .. }
                | Self::MaintainOffset { .. }
                | Self::PinToPoint { .. }
                | Self::PreviousDistance { .. }
                | Self::ScalePreviousDistance { .. }
                | Self::Flock(_)
                | Self::Neighbor(_)
        )
    }

    /// One step of an operator that [acts on the pool](Self::acts_on_pool), over the particles
    /// that are still alive.
    pub(crate) fn apply_to_pool(
        &self,
        pool: &mut ParticlePool,
        context: &OperatorContext<'_>,
        ordinal: usize,
    ) {
        if let Self::Neighbor(neighbor) = self {
            neighbor.apply(pool, context, ordinal);
            return;
        }
        if let Self::Flock(flock) = self {
            flock.apply(pool);
            return;
        }
        if matches!(self, Self::RopeDecay) {
            // Do not open a gap in a ribbon while one of its next two vertices lives.
            for i in 0..pool.len() {
                pool.dead[i] |=
                    (i..(i + 3).min(pool.len())).all(|j| pool.age[j] >= pool.lifetime[j]);
            }
            return;
        }
        if let Self::CountAtEndCap {
            field,
            input: [first, last],
            mut output,
            backwards,
            method,
        } = *self
        {
            if !context.begins_end_cap() {
                return;
            }
            let count = pool.len() as i32;
            // Its last place backwards is one it still writes, forwards the first it does not.
            let (from, to, end) = if backwards {
                output.reverse();
                let end = count.saturating_sub(first);
                (count.saturating_sub(last).saturating_sub(1), end, end - 1)
            } else {
                (first, last, last)
            };
            let from = from.clamp(0, count);
            let [to, end] = [to, end].map(|place| place.min(count));
            for place in from..to {
                let share = fraction(place as f32, [from as f32, end as f32]);
                let mut particle = ParticleStep::new(pool, place as usize);
                let next = method.apply(
                    particle.attributes().get(field),
                    particle.birth_value(field),
                    lerp(output, share),
                    context.strength,
                    particle.pool.step_time[place as usize],
                );
                particle.set_scalar(field, next);
            }
            return;
        }
        if let Self::PreviousDistance {
            field,
            previous,
            input,
            output,
        }
        | Self::ScalePreviousDistance {
            field,
            previous,
            input,
            output,
            ..
        } = *self
        {
            let mut last = None;
            for index in 0..pool.len() {
                if pool.dead[index] || pool.missing_input[index] {
                    continue;
                }
                if let Some(prev) = last {
                    let distance = pool.pos[index].distance(pool.pos[prev]);
                    let target = if previous { prev } else { index };
                    let mut particle = ParticleStep::new(pool, target);
                    let method = if let Self::ScalePreviousDistance { method, .. } = self {
                        *method
                    } else {
                        SetMethod::Replace
                    };
                    let t = crate::math::device_fraction(distance, input);
                    let next = method.apply(
                        particle.attributes().get(field),
                        particle.birth_value(field),
                        lerp(output, t),
                        context.strength,
                        particle.pool.step_time[target],
                    );
                    particle.set_scalar(field, next);
                }
                last = Some(index);
            }
            return;
        }
        if let Self::PinToPoint {
            cp,
            offset,
            local,
            place,
        } = *self
        {
            let index = match place {
                Some(number) => number as usize,
                None => pool.len().saturating_sub(1),
            };
            if index < pool.len() {
                let offset = if local {
                    context.points[cp].transform_direction(offset)
                } else {
                    offset
                };
                pool.pos[index] = context.points[cp].pos + offset;
                pool.prev_pos[index] = pool.pos[index];
                pool.vel[index] = Vec3::ZERO;
            }
            return;
        }
        let Self::MaintainOffset {
            offset,
            cp,
            radius_scale,
        } = *self
        else {
            return;
        };
        let (mut live, mut sum, mut previous_sum) = (0_usize, Vec3::ZERO, Vec3::ZERO);
        for index in (0..pool.len()).filter(|&index| !pool.dead[index]) {
            live += 1;
            sum += pool.pos[index];
            previous_sum += pool.prev_pos[index];
        }
        if live == 0 {
            return;
        }
        let offset = cp.map_or(offset, |cp| context.points[cp].transform_direction(offset));
        let (centre, previous_centre) = (sum / live as f32, previous_sum / live as f32);
        let middle = (live - 1) as f32 / 2.0;
        for (place, index) in (0..pool.len())
            .filter(|&index| !pool.dead[index])
            .enumerate()
        {
            let scale = if radius_scale {
                pool.radius[index]
            } else {
                1.0
            };
            let shift = offset * ((middle - place as f32) * scale);
            pool.pos[index] = centre + shift;
            pool.prev_pos[index] = previous_centre + shift;
        }
    }

    pub(crate) fn apply(
        &self,
        particle: &mut ParticleStep<'_>,
        context: &OperatorContext<'_>,
        ordinal: usize,
    ) {
        let index = particle.index;
        match *self {
            Self::Visibility {
                field,
                radius_field,
                radius_scale,
                input,
                output,
            } => {
                let radius = particle.attributes().get(radius_field) * radius_scale;
                let scene = context
                    .points
                    .visibility
                    .as_ref()
                    .expect("visibility checked before dispatch");
                let value = scene.fraction(particle.pool.pos[index], radius);
                if value.is_finite() {
                    particle.remap(
                        field,
                        value.clamp(0., 1.),
                        input,
                        output,
                        SetMethod::Replace,
                        context.strength,
                    );
                } else {
                    particle.pool.missing_input[index] = true;
                }
            }
            Self::ControlDistance {
                start,
                end,
                field,
                input,
                output,
                method,
            } => {
                let distance = context.points[start].pos.distance(context.points[end].pos);
                particle.remap(field, distance, input, output, method, context.strength);
            }
            Self::RotateVector {
                field,
                axes,
                rates,
                normalize: unit,
            } => {
                let mut rng = particle_random(context.seed, particle.pool.draw_key[index], ordinal);
                let Some(axis) = sample_box(&mut rng, axes[0], axes[1]).try_normalize() else {
                    return;
                };
                let angle = rng.range(rates) * particle.pool.step_time[index] * context.strength;
                let next = rotate(turn_about(axis, angle), particle.vector(field));
                particle.set_vector(
                    field,
                    if unit {
                        crate::math::radial_normal(next)
                    } else {
                        next
                    },
                );
            }
            Self::LockPath { path, pairs } => {
                let pool = &mut particle.pool;
                // One that no path was saved for goes its own way.
                let Some(share) = pool.path_fraction[index] else {
                    return;
                };
                let anchor = path.position(context.points, share, context.seed, pairs);
                let movement = anchor - pool.path_position[index];
                pool.pos[index] += movement;
                pool.prev_pos[index] += movement;
                pool.path_position[index] = anchor;
            }
            Self::Noise {
                field,
                ref range,
                scale,
                time_scale,
                additive,
                angle,
            } => {
                let at = particle.scalar_context(context);
                let mut rng = particle_random(context.seed, particle.pool.draw_key[index], ordinal);
                let output = range.each_ref().map(|v| v.eval(&at, &mut rng));
                let pos = at.vectors.position * scale;
                let noise = crate::math::scalar_noise(
                    context.seed,
                    [pos.x, pos.y, pos.z, context.system_age * time_scale],
                );
                let value = lerp(output, noise);
                let value = if angle { value.to_radians() } else { value };
                let result = if additive {
                    at.current.get(field) + value * particle.pool.step_time[index]
                } else {
                    value
                };
                particle.set_scalar(field, result);
            }
            Self::Percentage {
                field,
                input,
                ref output,
                start,
                end,
                active,
                radial,
                method,
            } => {
                let origin = context.points[start].pos;
                let axis = context.points[end].pos - origin;
                let pos = particle.pool.pos[index] - origin;
                let length = axis.length_squared();
                if length <= 0. {
                    return;
                }
                let t = if radial {
                    (pos.length_squared() / length).sqrt()
                } else {
                    pos.dot(axis) / length
                };
                if active && !(input[0].min(input[1])..=input[0].max(input[1])).contains(&t) {
                    return;
                }
                let at = particle.scalar_context(context);
                let mut rng = particle_random(context.seed, particle.pool.draw_key[index], ordinal);
                let output = output.each_ref().map(|end| end.eval(&at, &mut rng));
                let mapped = lerp(output, fraction(t, input));
                let result = method.apply(
                    particle.attributes().get(field),
                    particle.birth_value(field),
                    mapped,
                    context.strength,
                    particle.pool.step_time[index],
                );
                particle.set_scalar(field, result);
            }
            Self::Ground(ref ground) => {
                particle.project(ground, context, ordinal);
            }
            Self::MaintainPath {
                path,
                ref count,
                ref max_distance,
                ref cohesion,
                looped,
                live_count,
            } => {
                let at = particle.scalar_context(context);
                let mut rng = particle_random(context.seed, particle.pool.draw_key[index], ordinal);
                let count = if live_count {
                    particle.pool.len() as u32
                } else {
                    count.eval(&at, &mut rng).round() as u32
                };
                let share = crate::geometry::share(index as u64, count, looped);
                let target = path.evaluate(context.points, share, context.seed);
                let max = max_distance.eval(&at, &mut rng).max(0.);
                let strength = cohesion.eval(&at, &mut rng).clamp(0., 1.);
                // Where it was is held as well, or what it lets go between two steps would come out on
                // the way from where it was born.
                let pool = &mut particle.pool;
                for place in [&mut pool.pos[index], &mut pool.prev_pos[index]] {
                    let offset = *place - target;
                    *place = target + offset.clamp_length_max(max) * (1. - strength);
                }
            }
            Self::BasicMovement {
                gravity,
                drag,
                ref driven,
                ..
            } => {
                let (gravity, drag) = driven.as_ref().map_or((gravity, drag), |driven| {
                    let at = particle.scalar_context(context);
                    let mut rng =
                        particle_random(context.seed, particle.pool.draw_key[index], ordinal);
                    let pull = driven.0.eval(&at, &mut rng);
                    (pull, driven.1.eval(&at, &mut rng).clamp(0.0, 1.0))
                });
                let pool = &mut particle.pool;
                let dt = pool.step_time[index] * context.strength;
                // Authored drag is the fraction lost per 1/30 second, independent of match rate.
                let retained = context.coefficients.retention(dt, drag);
                pool.vel[index] = (pool.vel[index] + gravity * dt) * retained;
                pool.pos[index] += pool.vel[index] * dt;
            }
            Self::DistanceCull {
                cp,
                offset,
                distance,
                cull_inside,
            } => {
                let distance = f64::from(nonnegative(distance));
                let offset = particle.pool.pos[index] - (context.points[cp].pos + offset);
                let inside = length_squared(offset) <= distance * distance;
                particle.pool.dead[index] |= inside == cull_inside;
            }
            Self::Decay => {
                let pool = &mut particle.pool;
                pool.dead[index] |= pool.age[index] >= pool.lifetime[index];
            }
            Self::RemapPointToVector {
                cp,
                field,
                input,
                output,
            } => {
                let mapped = remap_point(context.points[cp].pos, input, output);
                particle.set_vector(
                    field,
                    lerp_vec(particle.vector(field), mapped, context.strength),
                );
            }
            Self::Orient2dRelToCp {
                cp,
                offset,
                strength,
                field,
            } => {
                let pos = particle.pool.pos[index];
                let target = cp.map_or(pos + particle.pool.vel[index], |point| {
                    context.points[point].pos
                });
                let offset_to_cp = pos - target;
                if offset_to_cp.x != 0. || offset_to_cp.y != 0. {
                    let angle =
                        crate::math::facing(offset_to_cp.y, offset_to_cp.x) + std::f32::consts::PI;
                    let old = particle.attributes().get(field);
                    particle.set_scalar(field, lerp([old, angle + offset], strength.clamp(0., 1.)));
                }
            }
            Self::SetToControlPoint { cp, offset, local } => {
                let point = &context.points[cp];
                particle.pool.pos[index] = if local {
                    point.transform_point(offset)
                } else {
                    point.pos + offset
                };
            }
            Self::Direction {
                cp,
                field,
                scale,
                angle,
                axis,
                normalize: unit,
            } => {
                let mut direction = particle.pool.pos[index] - context.points[cp].pos;
                if unit {
                    direction = crate::math::radial_normal(direction);
                }
                if angle != 0.
                    && let Some(axis) = axis.try_normalize()
                {
                    direction = rotate(turn_about(axis, angle), direction);
                }
                particle.set_vector(field, direction * scale);
            }
            Self::RemapSpeed {
                field,
                input,
                output,
            } => {
                let mapped = lerp(
                    output,
                    crate::math::device_fraction(particle.pool.vel[index].length(), input),
                );
                let old = particle.attributes().get(field);
                particle.set_scalar(field, lerp([old, mapped], context.strength));
            }
            Self::MaxVelocity { ref min, ref max } => {
                let at = particle.scalar_context(context);
                let mut rng = particle_random(context.seed, particle.pool.draw_key[index], ordinal);
                let (min, max) = (min.eval(&at, &mut rng), max.eval(&at, &mut rng));
                let pool = &mut particle.pool;
                let speed = crate::math::radial_length(pool.vel[index]);
                if max > 0.0 && speed > max {
                    pool.vel[index] = crate::math::radial_normal(pool.vel[index]) * max;
                } else if speed > 0.0 && speed < min {
                    pool.vel[index] = crate::math::radial_normal(pool.vel[index]) * min;
                }
                // The game's velocity is the particle's travel in the step, whatever moved it: also
                // a constraint, of which the velocity that is kept here knows nothing. A step that
                // takes no time, as the first one, has nobody go anywhere.
                let travel = pool.pos[index] - pool.prev_pos[index];
                let reach = max * pool.step_time[index];
                if reach > 0.0 && crate::math::radial_length(travel) > reach {
                    pool.pos[index] =
                        pool.prev_pos[index] + crate::math::radial_normal(travel) * reach;
                }
            }
            Self::VectorNoise {
                field,
                min,
                max,
                scale,
                time_scale,
                additive,
            } => {
                let pool = &particle.pool;
                let at = pool.pos[index];
                let time = context.system_age * time_scale;
                let seed = context.seed as u32 ^ (context.seed >> 32) as u32;
                let share = crate::math::vector_noise(seed, at * scale, time);
                let noise = min + (max - min) * share;
                let current = particle.vector(field);
                let step_time = particle.pool.step_time[index];
                particle.set_vector(
                    field,
                    if additive {
                        current + noise * (step_time * context.strength)
                    } else {
                        lerp_vec(current, noise, context.strength)
                    },
                );
            }
            Self::PositionLock {
                cp,
                scale,
                rotate,
                previous_scale,
                window,
                jump,
                range,
                bias,
            } => {
                let pool = &mut particle.pool;
                let mut rng = particle_random(context.seed, pool.draw_key[index], ordinal);
                let [start, end] = window
                    .map(|[low, high, exponent]| lerp([low, high], power(rng.unit(), exponent)));
                let displacement = context.points.displacement(cp);
                let held = if jump > 0.0 && displacement.length_squared() > jump * jump {
                    1.0
                } else {
                    lock_strength(
                        [start, end.max(start)],
                        pool.age[index],
                        pool.lifetime[index],
                    )
                };
                let held = held * context.strength * context.share_lived(pool.age[index]);
                let mut moved = displacement * scale;
                if range > 0.0 {
                    let distance = (pool.pos[index] + moved).distance(context.points[cp].pos);
                    moved *= 1.0 - Bias::standard((distance / range).min(1.0), bias);
                }
                let (turn, from) = context.points.turn(cp);
                for (position, weight) in [
                    (&mut pool.pos[index], held),
                    (&mut pool.prev_pos[index], held * previous_scale),
                ] {
                    let mut follows = *position + moved;
                    if rotate {
                        let carried =
                            context.points[cp].pos + crate::math::rotate(turn, *position - from);
                        follows = *position + (carried - *position) * scale;
                    }
                    *position = lerp_vec(*position, follows, weight);
                }
            }
            Self::DistanceToCp {
                field,
                cp,
                ref input,
                ref output,
                method,
                active_range,
                ref scale,
            } => {
                let at = particle.scalar_context(context);
                let mut rng = particle_random(context.seed, particle.pool.draw_key[index], ordinal);
                let [low, high] = input.each_ref().map(|value| value.eval(&at, &mut rng));
                let [from, to] = output.each_ref().map(|value| value.eval(&at, &mut rng));
                let offset =
                    (particle.pool.pos[index] - context.points[cp].pos) * scale.eval(&at, &mut rng);
                let [near, far] = [low * low, high * high];
                let (distance, t) = crate::math::radial_fraction(offset, [near, far]);
                if active_range && !(near <= distance && distance <= far) {
                    return;
                }
                let value = lerp([from, to], t);
                let step_time = particle.pool.step_time[index];
                let next = method.apply(
                    at.current.get(field),
                    at.initial.get(field),
                    value,
                    context.strength,
                    step_time,
                );
                particle.set_scalar(field, next);
            }
            Self::RotateAroundAxis { cp, .. } => {
                let point = &context.points[cp];
                let turn = particle.turn(context, self, ordinal);
                let pool = &mut particle.pool;
                for position in [&mut pool.pos[index], &mut pool.prev_pos[index]] {
                    let turned = point.pos + rotate(turn, *position - point.pos);
                    *position = lerp_vec(*position, turned, context.strength);
                }
            }
            Self::Relation(relation) => relation.apply(particle, context),
            Self::Signal(ref signal) => signal.apply(particle, context, ordinal),
            Self::Switch(ref switch) => switch.apply(particle, context),
            Self::Blend(ref blend) => blend.apply(particle, context, ordinal),
            Self::Neighbor(_) => unreachable!("neighbors are looked at all at once"),
            Self::PointVisibility {
                cp,
                radius,
                field,
                input,
                output,
                method,
            } => {
                let seen = seen(context.points, cp, radius);
                particle.remap(field, seen, input, output, method, context.strength);
            }
            Self::Lights(ref lights) => lights.apply(particle, context),
            Self::Flock(_) => unreachable!("a flock moves as one"),
            Self::ShiftColor { ref by, is_given } => {
                let at = particle.scalar_context(context);
                let mut rng = particle_random(context.seed, particle.pool.draw_key[index], ordinal);
                let shift = by.each_ref().map(|input| input.eval(&at, &mut rng));
                let known = if is_given {
                    &at.vectors
                } else {
                    &at.initial_vectors
                };
                let color = crate::math::shift_color(known.color, shift);
                particle.set_vector(VectorField::Color, color);
            }
            Self::EndCapDecay => {
                // The age is counted from the end of the system's life rather than of its start,
                // less that life once more.
                if let Some(age) = context.end_cap_age {
                    let lifetime = particle.pool.lifetime[index];
                    let since = age - (context.system_age - age);
                    particle.pool.dead[index] |= lifetime <= 0.0 || lifetime <= since;
                }
            }
            Self::DampenToCp { cp, range, scale } => {
                let pool = &mut particle.pool;
                if range <= 0.0 {
                    return;
                }
                let distance = crate::math::radial_length(pool.pos[index] - context.points[cp].pos);
                if distance > range {
                    return;
                }
                let keep = crate::math::attraction(distance / range, -scale);
                let keep = lerp([1.0, keep], context.strength);
                let from = pool.prev_pos[index];
                pool.pos[index] = from + (pool.pos[index] - from) * keep;
                pool.vel[index] *= keep;
            }
            Self::Spin {
                rate,
                minimum,
                stop,
                yaw,
            } => {
                let pool = &mut particle.pool;
                let fade = if stop > 0. {
                    1. - fraction(pool.age[index], [0., stop * pool.lifetime[index]])
                } else {
                    1.
                };
                let rate = rate.signum() * (rate.abs() * fade).max(minimum.abs());
                let roll = if yaw {
                    &mut pool.yaw[index]
                } else {
                    &mut pool.rotation[index]
                };
                *roll += rate * pool.step_time[index] * context.strength;
            }
            Self::EndCapTimedDecay { ref decay } => {
                let at = particle.scalar_context(context);
                let mut rng = particle_random(context.seed, 0, ordinal);
                let decay = decay.eval(&at, &mut rng);
                particle.pool.dead[index] |= context.end_cap_age.is_some_and(|age| age > decay);
            }
            Self::LerpEndCapAlpha { target, duration } => {
                if let Some(age) = context.end_cap_age {
                    let t = if duration > 1e-6 {
                        (age / duration).clamp(0.0, 1.0)
                    } else {
                        1.0
                    };
                    let start = particle.pool.start_alpha[index];
                    particle.pool.alpha[index] = (start + (target - start) * t).clamp(0.0, 1.0);
                }
            }
            Self::SnapshotRigidSkinToBones { cp } => {
                skin_particle(particle, context.points, cp, Skin::Rigid)
            }
            Self::SnapshotSkinToBones { cp } => {
                skin_particle(particle, context.points, cp, Skin::Weighted)
            }
            Self::LockToBone {
                cp,
                fade,
                previous_scale,
                rigid,
                use_bones,
                rotation,
            } => {
                let _ = lock_to_bone(
                    particle,
                    context.points,
                    cp,
                    BoneConstraint {
                        fade,
                        previous_scale,
                        rigid,
                        use_bones,
                        rotation,
                    },
                );
            }
            Self::MoveToHitbox {
                cp,
                lifetime,
                previous_scale,
                constant,
                ref interpolation,
            } => {
                let mut rng = particle_random(context.seed, particle.pool.draw_key[index], ordinal);
                let share = interpolation
                    .eval(&particle.scalar_context(context), &mut rng)
                    .clamp(0.0, 1.0);
                let strength = context.strength;
                move_to_hitbox(
                    particle,
                    context.points,
                    cp,
                    lifetime,
                    previous_scale,
                    constant,
                    [share, strength],
                );
            }
            Self::NormalLock { cp } => {
                let (turn, _) = context.points.turn(cp);
                particle.pool.normal[index] = normalize(rotate(turn, particle.pool.normal[index]));
            }
            Self::RemapVelocityToVector {
                field,
                scale,
                normalize: norm,
            } => {
                let step = particle.pool.step_time[index];
                let vel = if step > 1e-4 {
                    (particle.pool.pos[index] - particle.pool.prev_pos[index]) / step
                } else {
                    particle.pool.vel[index]
                };
                if vel.length_squared() > 1e-8 {
                    let v = if norm { normalize(vel) } else { vel } * scale;
                    particle.set_vector(field, v);
                }
            }
            Self::InheritFromParentParticlesV2 {
                field,
                scale,
                lineage,
                ref share,
                orphans_die,
            } => {
                let at = particle.scalar_context(context);
                let mut rng = particle_random(context.seed, particle.pool.draw_key[index], ordinal);
                let heritage = Heritage {
                    field,
                    scale,
                    lineage,
                    share: share.eval(&at, &mut rng).clamp(0.0, 1.0),
                };
                // Each step has another draw.
                let step = u64::from(context.system_age.to_bits()).rotate_left(32);
                let mut rng = SplitMix64::new(rng.next() ^ step);
                let parent = context.parent.filter(|parent| !parent.is_empty());
                let took =
                    parent.is_some_and(|parent| inherit(particle, parent, heritage, &mut rng));
                particle.pool.dead[index] |= orphans_die && !took;
            }
            Self::FadeAlternate { duration, fade_in } => {
                let t = particle.time(TimeRange::lifetime(0., 1.));
                let fade = if fade_in {
                    smoothstep(fraction(t, [0., duration]))
                } else {
                    1. - smoothstep(fraction(t, [1. - duration, 1.]))
                };
                particle.pool.alpha2[index] = particle.pool.start_alpha2[index] * fade;
            }
            Self::SpinUpdate => {
                let pool = &mut particle.pool;
                pool.rotation[index] +=
                    pool.rot_speed[index] * pool.step_time[index] * context.strength;
            }
            Self::AlphaDecay { .. }
            | Self::RadiusDecay { .. }
            | Self::FadeIn { .. }
            | Self::FadeOut { .. }
            | Self::FadeAndKill { .. }
            | Self::InterpolateRadius { .. }
            | Self::ColorFade { .. }
            | Self::SetVector { .. }
            | Self::LerpScalar { .. }
            | Self::LerpVector { .. }
            | Self::ClampScalar { .. }
            | Self::ClampVector { .. }
            | Self::OscillateScalar { .. }
            | Self::OscillateScalarSimple { .. }
            | Self::OscillateVector(_)
            | Self::Set { .. }
            | Self::RampScalar { .. }
            | Self::PointYaw { .. }
            | Self::PointAngles { .. }
            | Self::SwitchSequence { .. }
            | Self::DrawAtEndCap { .. }
            | Self::LerpToInEndCap { .. }
            | Self::LerpToVectorInEndCap { .. } => {
                self.apply_appearance(particle, context, ordinal)
            }
            // Acts on the pool, once: see `apply_to_pool`.
            Self::ScalePreviousDistance { .. }
            | Self::CountAtEndCap { .. }
            | Self::RopeDecay
            | Self::PreviousDistance { .. }
            | Self::PinToPoint { .. }
            | Self::MaintainOffset { .. } => {
                unreachable!("pool operator in particle pass")
            }
        }
    }

    fn apply_appearance(
        &self,
        particle: &mut ParticleStep<'_>,
        context: &OperatorContext<'_>,
        ordinal: usize,
    ) {
        let (index, seed) = (particle.index, context.seed);
        match *self {
            Self::AlphaDecay { threshold } => {
                // Before the fades of this step, a particle is as faint as the last one left it.
                let pool = &mut particle.pool;
                let alpha = pool.alpha[index].min(pool.faded_alpha[index]) * pool.alpha2[index];
                pool.dead[index] |= pool.has_begun(index) && alpha <= threshold + f32::EPSILON;
            }
            Self::RadiusDecay { threshold } => {
                let pool = &mut particle.pool;
                pool.dead[index] |= pool.has_begun(index) && pool.radius[index] <= threshold;
            }
            Self::FadeIn { duration } => {
                let mut rng = particle_random(seed, particle.pool.draw_key[index], ordinal);
                let length = duration.draw(&mut rng);
                let clock = duration.clock(particle);
                particle.fade(smoothstep(fraction(clock, [0.0, length])));
            }
            Self::FadeOut { duration, ease } => {
                let mut rng = particle_random(seed, particle.pool.draw_key[index], ordinal);
                let length = duration.draw(&mut rng);
                let clock = duration.clock(particle);
                let progress = fraction(
                    clock,
                    [duration.end(particle) - length, duration.end(particle)],
                );
                let progress = if ease { smoothstep(progress) } else { progress };
                particle.fade(1.0 - progress)
            }
            Self::FadeAndKill {
                fade_in,
                fade_out,
                start_alpha,
                end_alpha,
            } => {
                let enter = lerp([start_alpha, 1.0], smoothstep(particle.progress(fade_in)));
                let exit = lerp([1.0, end_alpha], smoothstep(particle.progress(fade_out)));
                particle.fade(enter * exit);
                // The particle lives to the end of its life, whenever its fade out is over.
                particle.pool.dead[index] |=
                    particle.pool.age[index] > particle.pool.lifetime[index];
            }
            Self::InterpolateRadius {
                time,
                ref scale,
                ease,
                bias,
            } => {
                if !particle.interpolates(time) {
                    return;
                }
                let range = context
                    .coefficients
                    .radius(particle, context, scale, ordinal);
                let progress = particle.progress(time);
                let t = if ease {
                    smoothstep(progress)
                } else {
                    Bias::standard(progress, bias)
                };
                particle.set_scalar(
                    ScalarField::Radius,
                    particle.pool.start_radius[index] * lerp(range, t),
                );
            }
            Self::ColorFade {
                time,
                colors,
                ease,
                field,
            } => {
                let [start, end] = time.bounds();
                if start == end {
                    return;
                }
                let t = particle.progress(time);
                let faded = lerp_vec(
                    particle.pool.initial_vectors(index).get(field),
                    particle.draw_color(colors, seed, ordinal),
                    if ease { smoothstep(t) } else { t },
                );
                let current = particle.vector(field);
                particle.set_vector(field, lerp_vec(current, faded, context.strength));
            }
            Self::PointYaw {
                cp,
                field,
                offset,
                strength,
            } => {
                let forward = context.points[cp].forward;
                let facing = libm::atan2f(forward.y, forward.x) + std::f32::consts::PI + offset;
                let share = (strength * context.strength).clamp(0.0, 1.0);
                let current = particle.attributes().get(field);
                particle.set_scalar(field, lerp([current, facing], share));
            }
            Self::SwitchSequence {
                at,
                ref pairs,
                from,
                into,
            } => {
                let held = particle.attributes().get(from);
                let pair = pairs.iter().find(|(from, _)| *from as f32 == held);
                if let Some((_, next)) = pair
                    && at.has_come(particle, context)
                {
                    particle.set_scalar(into, *next as f32);
                }
            }
            Self::PointAngles { cp, offset } => {
                let angles = context.points[cp].angles() + offset;
                particle.pool.pitch[index] = angles.x;
                particle.pool.yaw[index] = angles.y;
                particle.pool.rotation[index] = angles.z;
            }
            Self::DrawAtEndCap { field, range } => {
                if context.begins_end_cap() {
                    let mut rng = particle_random(seed, particle.pool.draw_key[index], ordinal);
                    let drawn = rng.range(range);
                    let current = particle.attributes().get(field);
                    particle.set_scalar(field, lerp([current, drawn], context.strength));
                }
            }
            Self::SetVector {
                field,
                method,
                ref input,
                ref share,
            } => {
                let at = particle.scalar_context(context);
                let mut rng = particle_random(seed, particle.pool.draw_key[index], ordinal);
                let value = input.eval(&at, &mut rng);
                let share = share.eval(&at, &mut rng) * context.strength;
                let initial = at.initial_vectors.get(field);
                let step_time = particle.pool.step_time[index];
                let next =
                    method.apply_vector(at.vectors.get(field), initial, value, share, step_time);
                particle.set_vector(field, next);
            }
            Self::LerpScalar {
                field,
                target,
                time,
            } => {
                let birth = particle.birth_value(field);
                let current = particle.attributes().get(field);
                let next = lerp([birth, target], particle.progress(time));
                particle.set_scalar(field, lerp([current, next], context.strength));
            }
            Self::LerpVector {
                field,
                target,
                time,
            } => {
                let birth = particle.pool.initial_vectors(index).get(field);
                let next = birth.lerp(target, particle.progress(time));
                let held = particle.vector(field).lerp(next, context.strength);
                particle.set_vector(field, held);
            }
            Self::ClampScalar { field, ref bounds } => {
                let at = particle.scalar_context(context);
                let mut rng = particle_random(context.seed, particle.pool.draw_key[index], ordinal);
                if let Some([min, max]) = held_between(bounds, &at, &mut rng) {
                    let current = particle.attributes().get(field);
                    particle.set_scalar(field, current.clamp(min, max));
                }
            }
            Self::ClampVector { field, min, max } => {
                let held = particle.vector(field).clamp(min, max.max(min));
                particle.set_vector(field, held);
            }
            Self::OscillateScalarSimple {
                field,
                rate,
                frequency,
                multiplier,
                offset,
            } => {
                let step_time = particle.pool.step_time[index];
                let phase = frequency * (multiplier * context.system_age + offset);
                let delta =
                    rate * step_time * sine_cycles(f64::from(phase) * 0.5) * context.strength;
                if delta.is_finite() {
                    let current = particle.attributes().get(field);
                    particle.set_scalar(field, current + delta);
                }
            }
            Self::OscillateVector(ref oscillation) => {
                oscillate_vector(oscillation, particle, context, ordinal)
            }
            Self::OscillateScalar {
                field,
                rate,
                frequency,
                phase,
                multiplier,
                start,
                end,
                normalized,
                proportional,
            } => {
                let mut rng = particle_random(seed, particle.pool.draw_key[index], ordinal);
                let age = particle.pool.age[index];
                let life = particle.time(TimeRange::Lifetime([0., 1.]));
                let time = if normalized { life } else { age };
                if (rng.range(start)..=rng.range(end)).contains(&time) {
                    let clock = if proportional { life } else { age };
                    let phase = rng.range(frequency) * (clock * multiplier + phase);
                    let rate = rng.range(rate) * sine_cycles(f64::from(phase) * 0.5);
                    let current = particle.attributes().get(field);
                    particle.set_scalar(
                        field,
                        current + rate * particle.pool.step_time[index] * context.strength,
                    );
                }
            }
            Self::Set {
                field,
                method,
                ref input,
                share,
            } => {
                let at = particle.scalar_context(context);
                let mut rng = particle_random(seed, particle.pool.draw_key[index], ordinal);
                let value = input.eval(&at, &mut rng);
                let step_time = particle.pool.step_time[index];
                let next = method.apply(
                    at.current.get(field),
                    at.initial.get(field),
                    value,
                    share * context.strength,
                    step_time,
                );
                particle.set_scalar(field, next);
            }
            Self::RampScalar {
                field,
                rise,
                rate,
                start,
                end,
                proportional,
            } => {
                let mut rng = particle_random(seed, particle.pool.draw_key[index], ordinal);
                let (rate, start, end) = (rng.range(rate), rng.range(start), rng.range(end));
                let age = particle.pool.age[index];
                let time = match particle.pool.lifetime[index] {
                    lifetime if proportional && lifetime > 0.0 => age / lifetime,
                    _ if proportional => 1.0,
                    _ => age,
                };
                if (start..=end).contains(&time) {
                    let step_time = particle.pool.step_time[index];
                    let current = particle.attributes().get(field);
                    let factor = rise.map_or(1., |rise| rise.at(fraction(time, [start, end])));
                    particle.set_scalar(
                        field,
                        current + rate * factor * step_time * context.strength,
                    );
                }
            }
            Self::LerpToInEndCap { field, value, time } => {
                if let Some(age) = context.end_cap_age {
                    let step_time = particle.pool.step_time[index];
                    let left = time - (age - step_time);
                    let share = if left > step_time {
                        step_time / left
                    } else {
                        1.0
                    };
                    let current = particle.attributes().get(field);
                    particle.set_scalar(field, lerp([current, value], share * context.strength));
                }
            }
            Self::LerpToVectorInEndCap { field, value, time } => {
                if let Some(age) = context.end_cap_age {
                    let step_time = particle.pool.step_time[index];
                    let left = time - (age - step_time);
                    let share = if left > step_time {
                        step_time / left
                    } else {
                        1.0
                    };
                    let current = particle.vector(field);
                    particle.set_vector(field, lerp_vec(current, value, share));
                }
            }
            Self::ScalePreviousDistance { .. }
            | Self::CountAtEndCap { .. }
            | Self::ControlDistance { .. }
            | Self::RotateVector { .. }
            | Self::Visibility { .. }
            | Self::LockPath { .. }
            | Self::Flock(_)
            | Self::Noise { .. }
            | Self::Percentage { .. }
            | Self::Ground(_)
            | Self::BasicMovement { .. }
            | Self::MaintainPath { .. }
            | Self::PreviousDistance { .. }
            | Self::PinToPoint { .. }
            | Self::Relation(_)
            | Self::Signal(_)
            | Self::Neighbor(_)
            | Self::Blend(_)
            | Self::Switch(_)
            | Self::PointVisibility { .. }
            | Self::Lights(_)
            | Self::ShiftColor { .. }
            | Self::EndCapDecay
            | Self::MaintainOffset { .. }
            | Self::DistanceCull { .. }
            | Self::RopeDecay
            | Self::Decay
            | Self::PositionLock { .. }
            | Self::RemapPointToVector { .. }
            | Self::Orient2dRelToCp { .. }
            | Self::SetToControlPoint { .. }
            | Self::Direction { .. }
            | Self::RemapSpeed { .. }
            | Self::MaxVelocity { .. }
            | Self::VectorNoise { .. }
            | Self::EndCapTimedDecay { .. }
            | Self::LerpEndCapAlpha { .. }
            | Self::SnapshotRigidSkinToBones { .. }
            | Self::SnapshotSkinToBones { .. }
            | Self::LockToBone { .. }
            | Self::MoveToHitbox { .. }
            | Self::NormalLock { .. }
            | Self::RemapVelocityToVector { .. }
            | Self::InheritFromParentParticlesV2 { .. }
            | Self::DampenToCp { .. }
            | Self::DistanceToCp { .. }
            | Self::RotateAroundAxis { .. }
            | Self::Spin { .. }
            | Self::FadeAlternate { .. }
            | Self::SpinUpdate => {
                unreachable!("simulation operator dispatched as an appearance operator")
            }
        }
    }
}

pub(crate) fn oscillation_delta(
    oscillation: &VectorOscillation,
    particle: &ParticleStep<'_>,
    context: &OperatorContext<'_>,
    ordinal: usize,
) -> Option<Vec3> {
    let index = particle.index;
    let (age, lifetime, dt) = (
        particle.pool.age[index],
        particle.pool.lifetime[index],
        particle.pool.step_time[index],
    );
    // A particle without a lifetime has no share of it to oscillate in.
    if lifetime <= 0.0 {
        return None;
    }
    let mut rng = particle_random(context.seed, particle.pool.draw_key[index], ordinal);
    let (start, end) = (rng.range(oscillation.start), rng.range(oscillation.end));
    let in_window = if oscillation.window_in_lifetime {
        age / lifetime
    } else {
        age
    };
    if !(start <= in_window && in_window < end) {
        return None;
    }
    let mut rate = Vec3::ZERO;
    let mut frequency = Vec3::ZERO;
    for axis in 0..3 {
        rate[axis] = rng.range([oscillation.rate[0][axis], oscillation.rate[1][axis]]);
        frequency[axis] = rng.range([
            oscillation.frequency[0][axis],
            oscillation.frequency[1][axis],
        ]);
    }
    let at = particle.scalar_context(context);
    let multiplier = oscillation.multiplier.eval(&at, &mut rng);
    let offset = oscillation.offset.eval(&at, &mut rng);
    let rate_scale = oscillation.rate_scale.eval(&at, &mut rng);
    let time = if oscillation.proportional {
        age / lifetime
    } else {
        context.system_age
    };
    let mut delta = Vec3::ZERO;
    for axis in 0..3 {
        // The phase is in half turns: a frequency of 1 is half a cycle per unit of time.
        let phase = if oscillation.proportional {
            frequency[axis] * time * multiplier + offset
        } else {
            frequency[axis] * (multiplier * time + offset)
        };
        let wave = sine_cycles(f64::from(phase) * 0.5);
        delta[axis] = rate[axis] * dt * context.strength * rate_scale * wave;
    }
    delta.is_finite().then_some(delta)
}

/// One step of [`Operator::OscillateVector`] for the particle at hand.
fn oscillate_vector(
    oscillation: &VectorOscillation,
    particle: &mut ParticleStep<'_>,
    context: &OperatorContext<'_>,
    ordinal: usize,
) {
    let Some(delta) = oscillation_delta(oscillation, particle, context, ordinal) else {
        return;
    };
    let index = particle.index;
    let pool = &mut particle.pool;
    match oscillation.field {
        VectorField::Position => {
            pool.pos[index] += delta;
            if oscillation.moves_previous {
                pool.prev_pos[index] += delta;
            }
        }
        VectorField::PreviousPosition => pool.prev_pos[index] += delta,
        VectorField::Color => {
            pool.color_rgb[index] = (pool.color_rgb[index] + delta).clamp(Vec3::ZERO, Vec3::ONE);
        }
        VectorField::Normal => {
            pool.normal[index] = crate::math::radial_normal(pool.normal[index] + delta);
        }
        VectorField::Glow => {
            pool.glow[index] = (pool.glow[index] + delta).clamp(Vec3::ZERO, Vec3::ONE);
        }
        VectorField::Scratch(slot) => pool.scratch_vectors[index][slot.index()] += delta,
    }
}

/// How much of a control point's move a particle follows: all until `fade[0]` of its lifetime,
/// none from `fade[1]`.
pub(crate) fn lock_strength(fade: [f32; 2], age: f32, lifetime: f32) -> f32 {
    if lifetime <= 0.0 || fade[0] >= 1.0 {
        return 1.0;
    }
    1.0 - fraction(age / lifetime, fade)
}

fn skin_particle(particle: &mut ParticleStep<'_>, points: &ControlPoints, cp: CpIndex, skin: Skin) {
    let pool = &mut particle.pool;
    let index = particle.index;
    if pool.snapshot_cp[index] != Some(cp) {
        return;
    }
    let Some(sample) = pool.snapshot_index[index] else {
        return;
    };
    if let Some((position, normal)) = points.sample(cp, sample, skin) {
        pool.pos[index] = position + normal * pool.normal_offset[index];
        pool.normal[index] = normal;
    } else {
        pool.missing_input[index] = true;
    }
}

pub(crate) struct BoneConstraint {
    pub fade: [f32; 2],
    pub previous_scale: f32,
    pub rigid: bool,
    pub use_bones: bool,
    pub rotation: u8,
}

pub(crate) fn lock_to_bone(
    particle: &mut ParticleStep<'_>,
    points: &ControlPoints,
    cp: CpIndex,
    constraint: BoneConstraint,
) -> Option<Vec3> {
    let BoneConstraint {
        fade,
        previous_scale,
        rigid,
        use_bones,
        rotation,
    } = constraint;
    let pool = &mut particle.pool;
    let index = particle.index;
    let age = pool.age[index];
    let weight = if fade[1] > 0.0 {
        if age <= fade[0] {
            1.0
        } else if age >= fade[1] {
            return None;
        } else {
            1.0 - (age - fade[0]) / (fade[1] - fade[0]).max(1e-6)
        }
    } else {
        1.0
    };
    if weight <= 0.0 {
        return None;
    }

    // Lazily bind particles created without CreateOnModel (e.g. CreateWithinSphere + LockToBone)
    // to the nearest real bone on `cp` so they follow animated joints cleanly.
    if pool.bone_cp[index] != Some(cp)
        && pool.snapshot_cp[index] != Some(cp)
        && let Some((bone_idx, local_p, local_n)) =
            points.bind_to_nearest_bone(cp, pool.pos[index], pool.normal[index])
    {
        pool.bone_cp[index] = Some(cp);
        pool.bone_index[index] = Some(bone_idx);
        pool.bone_local_pos[index] = local_p;
        pool.bone_local_normal[index] = local_n;
    }

    // Prefer exact bone joint transform when bound to a bone (captures arbitrary CreateOnModel
    // offsets/scales/biases accurately through the real animated bone matrix).
    if let (Some(bound_cp), Some(bone_idx)) = (pool.bone_cp[index], pool.bone_index[index])
        && bound_cp == cp
        && let Some((curr_pos, curr_norm, curr_rot)) = points.sample_bone(
            cp,
            bone_idx,
            pool.bone_local_pos[index],
            pool.bone_local_normal[index],
        )
    {
        let prev_sample = points.sample_bone_previous(
            cp,
            bone_idx,
            pool.bone_local_pos[index],
            pool.bone_local_normal[index],
        );
        let delta = if rigid {
            (curr_pos - pool.pos[index]) * weight
        } else if let Some((prev_pos, _, _)) = prev_sample {
            (curr_pos - prev_pos) * weight
        } else {
            Vec3::ZERO
        };
        pool.pos[index] += delta;
        pool.prev_pos[index] += delta * previous_scale;
        if rotation == 2 {
            pool.normal[index] = curr_norm;
        } else if rotation == 1
            && let Some((_, _, prev_rot)) = prev_sample
        {
            let turn = curr_rot * prev_rot.conjugate();
            let (_, _, dz) = turn.to_euler(glam::EulerRot::XYZ);
            pool.yaw[index] += dz * weight;
            pool.rotation[index] += dz * weight;
        }
        return Some(delta);
    }

    // Skinned mesh snapshot lock (when bound to a snapshot without bone_transforms).
    if !use_bones
        && pool.snapshot_cp[index] == Some(cp)
        && let Some(sample) = pool.snapshot_index[index]
        && let Some((curr_pos, curr_norm)) = points.sample(cp, sample, Skin::Weighted)
    {
        let target = curr_pos + curr_norm * pool.normal_offset[index];
        let delta = if rigid {
            (target - pool.pos[index]) * weight
        } else if let Some((prev_pos, prev_norm)) =
            points.sample_previous(cp, sample, Skin::Weighted)
        {
            (target - (prev_pos + prev_norm * pool.normal_offset[index])) * weight
        } else {
            Vec3::ZERO
        };
        pool.pos[index] += delta;
        pool.prev_pos[index] += delta * previous_scale;
        if rotation == 2 {
            pool.normal[index] = curr_norm;
        }
        return Some(delta);
    }

    pool.missing_input[index] = true;
    None
}

fn move_to_hitbox(
    particle: &mut ParticleStep<'_>,
    points: &ControlPoints,
    cp: CpIndex,
    lifetime: [f32; 2],
    previous_scale: f32,
    constant: bool,
    [interpolation, strength]: [f32; 2],
) {
    let pool = &mut particle.pool;
    let index = particle.index;
    let target = if pool.snapshot_cp[index] == Some(cp)
        && let Some(sample) = pool.snapshot_index[index]
        && let Some((pos, _)) = points.sample(cp, sample, Skin::Weighted)
    {
        pos + pool.bone_local_pos[index]
    } else if pool.bone_cp[index] == Some(cp)
        && let Some(bone_idx) = pool.bone_index[index]
        && let Some((pos, _, _)) =
            points.sample_bone(cp, bone_idx, pool.bone_local_pos[index], Vec3::Z)
    {
        pos
    } else {
        pool.missing_input[index] = true;
        return;
    };
    let share = if constant {
        interpolation
    } else if lifetime[1] > lifetime[0] {
        fraction(pool.age[index], lifetime)
    } else {
        interpolation
    };
    let delta = (target - pool.pos[index]) * share.clamp(0.0, 1.0) * strength;
    pool.pos[index] += delta;
    pool.prev_pos[index] += delta * previous_scale;
}

/// The parent particle's field, copied into one that is being born.
fn inherit_at_birth(
    particle: &mut Particle,
    parent: &ParticlePool,
    event: Option<&Departure>,
    field: ParticleField,
    scale: f32,
    lineage: Lineage,
) {
    let bound = particle.parent_index;
    let sample = match lineage {
        Lineage::Stride(_) => lineage
            .slot(particle.id, parent.len())
            .map(|slot| parent.parent_sample(slot)),
        Lineage::Event => match event {
            // What nothing happened for keeps what it has.
            None => return,
            event => event.copied(),
        },
        Lineage::Bound | Lineage::Drawn => bound.and_then(|id| {
            let live = parent.id.binary_search(&id).ok();
            live.map(|slot| parent.parent_sample(slot))
                .or_else(|| parent.departed_parent(id))
        }),
    };
    let Some(sample) = sample else {
        particle.missing_input = true;
        return;
    };
    match field {
        ParticleField::CreationTime => {
            // The parent was sampled at the end of this step. record_birth
            // adds the remaining subframe to the child's initial age.
            particle.age = sample.age - particle.step_time;
        }
        ParticleField::Position => particle.pos = sample.position * scale,
        ParticleField::PreviousPosition => particle.prev_pos = sample.previous * scale,
        ParticleField::Velocity => particle.vel = sample.velocity * scale,
        ParticleField::Color => particle.color_rgb = shaded(sample.color, scale),
        ParticleField::Sequence => particle.sequence = sample.sequence,
        ParticleField::Normal => particle.normal = sample.normal * scale,
        ParticleField::Vector(VectorField::Scratch(slot)) => {
            particle.scratch_vectors[slot.index()] = sample.scratch[slot.index()] * scale;
        }
        ParticleField::Vector(_) => particle.glow = shaded(sample.glow, scale),
        ParticleField::Bone => {
            particle.bone_cp = sample.tie.point;
            particle.bone_index = sample.tie.bone;
            particle.bone_local_pos = sample.tie.position;
            particle.bone_local_normal = sample.tie.normal;
        }
        ParticleField::Scalar(field) => {
            particle.write_scalar(field, sample.attributes.get(field) * scale)
        }
    }
}

/// A colour so many times as bright, as far as one goes.
fn shaded(color: Vec3, scale: f32) -> Vec3 {
    if scale == 1.0 {
        color
    } else {
        (color * scale).clamp(Vec3::ZERO, Vec3::ONE)
    }
}

/// How much of a ball about a point is seen, all of it where nobody can tell.
pub(crate) fn seen(points: &ControlPoints, cp: CpIndex, radius: f32) -> f32 {
    let scene = points.visibility.as_ref();
    let seen = scene.map(|scene| scene.fraction(points[cp].pos, radius));
    let seen = seen.filter(|seen| seen.is_finite());
    seen.map_or(1.0, |seen| seen.clamp(0.0, 1.0))
}

/// How a particle takes over an attribute of one of the system above.
#[derive(Clone, Copy)]
struct Heritage {
    field: ParticleField,
    scale: f32,
    lineage: Lineage,
    share: f32,
}

impl Lineage {
    /// Which particle of the system above one takes after.
    fn source(
        self,
        particle: &ParticleStep<'_>,
        parent: &ParticlePool,
        random: &mut SplitMix64,
    ) -> Option<usize> {
        let pool = &particle.pool;
        let index = particle.index;
        if self == Self::Drawn {
            let last = u32::try_from(parent.len()).ok()?.checked_sub(1)?;
            return Some(random.sequence([0, last]) as usize);
        }
        let bound = || parent.id.binary_search(&pool.parent_index[index]?).ok();
        self.slot(pool.id[index], parent.len()).or_else(bound)
    }
}

/// What a particle of the system above has of a scalar, for those below it.
fn handed_down(parent: &ParticlePool, source: usize, field: ScalarField) -> f32 {
    match field {
        ScalarField::AlphaAlternate => parent.alpha2[source],
        ScalarField::Alpha => parent.alpha[source],
        ScalarField::Radius => parent.radius[source],
        ScalarField::Rotation => parent.rotation[source],
        ScalarField::RotationSpeed => parent.rot_speed[source],
        ScalarField::Yaw => parent.yaw[source],
        ScalarField::Pitch => parent.pitch[source],
        ScalarField::Lifetime => parent.lifetime[source],
        ScalarField::TrailLength => parent.trail_length[source],
        ScalarField::Scratch(slot) => parent.scratch[source][slot.index()],
        ScalarField::Sequence => parent.sequence[source] as f32,
        ScalarField::SecondSequence => parent.second_number[source],
    }
}

fn inherit(
    particle: &mut ParticleStep<'_>,
    parent: &ParticlePool,
    heritage: Heritage,
    random: &mut SplitMix64,
) -> bool {
    let Heritage {
        field,
        scale,
        lineage,
        share,
    } = heritage;
    let Some(source) = lineage.source(particle, parent, random) else {
        return false;
    };
    let pool = &mut particle.pool;
    let index = particle.index;
    let blend = |held: &mut Vec3, given: Vec3| *held = lerp_vec(*held, given, share);
    match field {
        ParticleField::CreationTime => {
            // Parent and delayed child can have different local time origins.
            // Preserve the same age in the child's clock domain.
            let age = parent.age[source];
            pool.birth[index] += f64::from(pool.age[index]) - f64::from(age);
            pool.age[index] = age;
        }
        ParticleField::Position => blend(&mut pool.pos[index], parent.pos[source] * scale),
        ParticleField::PreviousPosition => {
            blend(&mut pool.prev_pos[index], parent.prev_pos[source] * scale);
        }
        ParticleField::Velocity => blend(&mut pool.vel[index], parent.vel[source] * scale),
        ParticleField::Color => {
            let color = shaded(parent.color_rgb[source], scale);
            blend(&mut pool.color_rgb[index], color);
        }
        ParticleField::Sequence => pool.sequence[index] = parent.sequence[source],
        ParticleField::Normal => blend(&mut pool.normal[index], parent.normal[source] * scale),
        ParticleField::Vector(VectorField::Scratch(slot)) => {
            let given = parent.scratch_vectors[source][slot.index()] * scale;
            blend(&mut pool.scratch_vectors[index][slot.index()], given);
        }
        ParticleField::Vector(_) => {
            blend(&mut pool.glow[index], shaded(parent.glow[source], scale));
        }
        ParticleField::Bone => {
            pool.bone_cp[index] = parent.bone_cp[source];
            pool.bone_index[index] = parent.bone_index[source];
            pool.bone_local_pos[index] = parent.bone_local_pos[source];
            pool.bone_local_normal[index] = parent.bone_local_normal[source];
        }
        ParticleField::Scalar(field) => {
            let value = handed_down(parent, source, field);
            let held = particle.attributes().get(field);
            particle.set_scalar(field, lerp([held, value * scale], share));
        }
    }
    true
}

impl ParticlePool {
    pub(crate) fn attributes(&self, index: usize) -> Attributes {
        let pool = self;
        Attributes {
            alpha: pool.unfaded_alpha[index],
            alpha_alternate: pool.alpha2[index],
            radius: pool.radius[index],
            rotation: pool.rotation[index],
            rot_speed: pool.rot_speed[index],
            yaw: pool.yaw[index],
            pitch: pool.pitch[index],
            lifetime: pool.lifetime[index],
            trail_length: pool.trail_length[index],
            scratch: pool.scratch[index],
            sequence: pool.sequence[index] as f32,
            second_sequence: pool.second_number[index],
        }
    }

    fn initial_attributes(&self, index: usize) -> Attributes {
        let pool = self;
        Attributes {
            alpha: pool.start_alpha[index],
            alpha_alternate: pool.start_alpha2[index],
            radius: pool.start_radius[index],
            rotation: pool.start_rotation[index],
            rot_speed: pool.start_rot_speed[index],
            yaw: pool.start_yaw[index],
            pitch: pool.start_pitch[index],
            lifetime: pool.start_lifetime[index],
            trail_length: pool.start_trail_length[index],
            scratch: pool.start_scratch[index],
            sequence: pool.sequence[index] as f32,
            second_sequence: pool.start_second_number[index],
        }
    }

    fn vector_attributes(&self, index: usize) -> VectorAttributes {
        VectorAttributes {
            position: self.pos[index],
            previous_position: self.prev_pos[index],
            color: self.color_rgb[index],
            normal: self.normal[index],
            velocity: self.vel[index],
            glow: self.glow[index],
            scratch: self.scratch_vectors[index],
        }
    }

    fn initial_vectors(&self, index: usize) -> VectorAttributes {
        VectorAttributes {
            position: self.start_pos[index],
            color: self.start_color[index],
            scratch: self.start_scratch_vectors[index],
            ..self.vector_attributes(index)
        }
    }

    pub(crate) fn scalar_context<'c>(
        &self,
        index: usize,
        context: &'c OperatorContext<'c>,
    ) -> ScalarContext<'c> {
        let pool = self;
        ScalarContext {
            points: context.points,
            system_age: context.system_age,
            end_cap_age: context.end_cap_age.unwrap_or(0.0),
            age: pool.age[index],
            lifetime: pool.lifetime[index],
            id: pool.id[index],
            place: Place {
                slot: index as u32,
                count: pool.len() as u32,
                last_is_one: pool.birth_place[index].last_is_one,
            },
            speed: length_squared(pool.vel[index]).sqrt() as f32,
            current: self.attributes(index),
            initial: self.initial_attributes(index),
            vectors: self.vector_attributes(index),
            initial_vectors: self.initial_vectors(index),
        }
    }
}
