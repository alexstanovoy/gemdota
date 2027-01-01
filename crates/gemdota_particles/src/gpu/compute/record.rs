//! Materialize coefficients at the authored sample times. The scheduler owns
//! births, life predicates and stable slot allocation. Numerical state between
//! samples stays in the device's previous Particle buffer.
use super::{Command, Frame, Work};
use crate::{
    Attribute, Blend, Force, Initializer, Neighbor, Operator as Op, ParticlePool, PreEmission,
    ScalarField, ScalarSource, SetMethod, SystemInstance, TimeRange, Vec3, VectorField,
    VectorInput,
    bridge::{SystemDefinition, Update},
    geometry::Constraint,
    gpu::{ABSENT, Particle},
    math::{fraction, lerp, particle_random, power, sine_cycles},
    ops::{OperatorContext, ParticleStep, lock_strength},
};

#[derive(Clone)]
pub(crate) struct Deferred {
    rows: Vec<Row>,
    pub(crate) feedback: Feedback,
}
#[derive(Clone)]
struct Row {
    birth: Option<Particle>,
    source: u32,
    commands: Vec<Command>,
    steps: u32,
}

// The host can sample providers that read immutable birth data, age and
// control points. Never sample an attribute whose latest value is device-only.
fn independent(input: &crate::ScalarInput) -> bool {
    !matches!(
        input.source,
        ScalarSource::ParticleSpeed
            | ScalarSource::Attribute { .. }
            | ScalarSource::Degrees { .. }
            | ScalarSource::Combined(_)
            | ScalarSource::Measured(_)
    )
}

fn channel(field: ScalarField) -> Option<u8> {
    Some(match field {
        ScalarField::Radius => 0,
        ScalarField::Rotation => 1,
        ScalarField::RotationSpeed => 2,
        ScalarField::Yaw => 3,
        ScalarField::Pitch => 4,
        ScalarField::AlphaAlternate => 5,
        ScalarField::TrailLength => 6,
        ScalarField::Alpha => 8,
        _ => return None,
    })
}

/// Authoritative values needed before the draw is submitted. Never expose
/// stale position or attributes to a child initializer, CP writer or query.
#[derive(Clone, Copy, Default)]
pub(crate) struct Feedback {
    pub(crate) motion: bool,
    radius: bool,
    alpha: bool,
    alternate: bool,
}

impl Feedback {
    fn inherit(&mut self, field: crate::ParticleField) -> Option<()> {
        use crate::ParticleField as F;
        match field {
            F::Position | F::PreviousPosition | F::Velocity => self.motion = true,
            F::Scalar(ScalarField::Alpha) => self.alpha = true,
            F::Scalar(ScalarField::AlphaAlternate) => self.alternate = true,
            F::Scalar(ScalarField::Radius) => self.radius = true,
            _ => return None,
        }
        Some(())
    }

    fn required(def: &SystemDefinition) -> Option<Self> {
        let averages = |s: &crate::bridge::Stage<PreEmission>| {
            matches!(s.function, PreEmission::Average { .. })
        };
        if def.pre_emission.iter().any(averages) {
            return None;
        }
        let mut f = Self {
            motion: def
                .pre_emission
                .iter()
                .any(|s| matches!(s.function, PreEmission::Center { .. })),
            ..Self::default()
        };
        for child in &def.children {
            f.inform(def, &child.definition)?;
        }
        // How far each one is whirled goes by where it is.
        f.motion |= (def.forces.iter()).any(|s| matches!(s.function, Force::Vortices { .. }));
        for stage in &def.operators {
            f.follow(&stage.function)?;
        }
        if f.motion
            && def
                .constraints
                .iter()
                .any(|s| matches!(s.function, Constraint::Plane { .. }))
        {
            f.radius = true;
        }
        Some(f)
    }

    /// What the system above has to tell a child of its particles.
    fn inform(&mut self, above: &SystemDefinition, child: &SystemDefinition) -> Option<()> {
        let answers = |s: &crate::bridge::Stage<crate::emit::Emitter>| {
            matches!(s.function.mode, crate::emit::Mode::OnEvent(_))
        };
        if child.emitters.iter().any(answers) {
            return None;
        }
        for init in &child.initializers {
            match init.function {
                Initializer::CreateFromParent { .. } => self.motion = true,
                Initializer::InheritFromParent { field, .. } => self.inherit(field)?,
                _ => {}
            }
        }
        for stage in &child.operators {
            if let Update::Particle(op) = &stage.function
                && let Op::InheritFromParentParticlesV2 { field, .. } = **op
            {
                self.inherit(field)?;
            }
        }
        for stage in &child.forces {
            if let Force::Vortices { flips, .. } = stage.function {
                // The host works out what they push from how they are.
                self.motion = true;
                self.radius = true;
                self.alpha = true;
                if flips && turns(above) {
                    return None;
                }
            }
        }
        Some(())
    }

    /// What the host does by itself has to know of the particles.
    fn follow(&mut self, update: &Update) -> Option<()> {
        match update {
            Update::Write(w) if w.from_yaw => return None,
            Update::Write(_) | Update::PerChild { .. } => self.motion = true,
            Update::Offset(_)
            | Update::OrientToGround { .. }
            | Update::OrientToTravel { .. }
            | Update::Restart { .. } => {}
            Update::Hold { field, .. } => match field {
                VectorField::Position | VectorField::PreviousPosition => self.motion = true,
                VectorField::Scratch(_) | VectorField::Glow => {}
                VectorField::Color | VectorField::Normal => return None,
            },
            Update::Particle(op) => match **op {
                Op::AlphaDecay { .. } => {
                    self.alpha = true;
                    self.alternate = true;
                }
                Op::RadiusDecay { .. } => self.radius = true,
                Op::LockToBone { .. } => self.motion = true,
                Op::Neighbor(ref neighbor) => {
                    self.motion |= matches!(**neighbor, Neighbor::AimAtNext { .. });
                }
                Op::Visibility { .. } | Op::Ground(_) => {
                    self.radius = true;
                    self.motion = true;
                }
                _ => {}
            },
        }
        Some(())
    }

    fn needs(self, field: ScalarField) -> bool {
        match field {
            ScalarField::Alpha => self.alpha,
            ScalarField::AlphaAlternate => self.alternate,
            ScalarField::Radius => self.radius,
            _ => false,
        }
    }

    fn mirror(self, op: &Op) -> bool {
        match *op {
            Op::BasicMovement { .. }
            | Op::SetToControlPoint { .. }
            | Op::MaxVelocity { .. }
            | Op::DampenToCp { .. }
            | Op::PositionLock { .. }
            | Op::RotateAroundAxis { .. }
            | Op::MaintainPath { .. } => self.motion,
            Op::OscillateVector(ref v) => {
                self.motion
                    && matches!(
                        v.field,
                        VectorField::Position | VectorField::PreviousPosition
                    )
            }
            Op::VectorNoise { field, .. } => {
                self.motion
                    && matches!(field, VectorField::Position | VectorField::PreviousPosition)
            }
            Op::InterpolateRadius { .. } => self.radius,
            Op::FadeIn { .. } | Op::FadeOut { .. } | Op::FadeAndKill { .. } => self.alpha,
            Op::FadeAlternate { .. } => self.alternate,
            Op::Set { field, .. }
            | Op::LerpToInEndCap { field, .. }
            | Op::ClampScalar { field, .. }
            | Op::RampScalar { field, .. }
            | Op::OscillateScalar { field, .. }
            | Op::OscillateScalarSimple { field, .. }
            | Op::LerpScalar { field, .. }
            | Op::ControlDistance { field, .. }
            | Op::DistanceToCp { field, .. } => self.needs(field),
            _ => false,
        }
    }
}

fn vector_independent(v: &VectorInput) -> bool {
    match v {
        VectorInput::Literal(_)
        | VectorInput::Random { .. }
        | VectorInput::ControlPointValue { .. }
        | VectorInput::ControlPointDelta { .. } => true,
        VectorInput::Components(parts) => parts.iter().all(independent),
        VectorInput::Interpolated { input, .. } | VectorInput::Gradient { input, .. } => {
            independent(input)
        }
        _ => false,
    }
}

/// Whether the device holds the attribute.
fn is_drawn(field: VectorField) -> bool {
    !matches!(field, VectorField::Glow | VectorField::Scratch(_))
}

/// Whether the device can only run the function whole.
fn is_whole(op: &Op) -> bool {
    matches!(
        op,
        Op::DampenToCp { .. }
            | Op::LerpToInEndCap { .. }
            | Op::LerpScalar { .. }
            | Op::OscillateScalarSimple { .. }
    )
}

fn supports(op: &Op) -> bool {
    match op {
        Op::InheritFromParentParticlesV2 {
            field: crate::ParticleField::Scalar(ScalarField::Radius | ScalarField::AlphaAlternate),
            lineage: crate::Lineage::Bound,
            share,
            orphans_die: false,
            ..
        } => share.constant() == Some(1.0),
        Op::Decay
        | Op::Signal(_)
        | Op::BasicMovement { driven: None, .. }
        | Op::ControlDistance {
            field: ScalarField::Alpha,
            method: SetMethod::ScaleCurrent,
            ..
        }
        | Op::Visibility {
            field: ScalarField::AlphaAlternate,
            radius_field: ScalarField::Radius,
            ..
        }
        | Op::RemapSpeed {
            field: ScalarField::Rotation,
            ..
        }
        | Op::LockToBone { rotation: 0, .. }
        | Op::EndCapTimedDecay { .. }
        | Op::FadeIn { .. }
        | Op::FadeOut { .. }
        | Op::FadeAndKill { .. }
        | Op::ColorFade {
            field: VectorField::Color,
            ..
        }
        | Op::SpinUpdate
        | Op::Spin { .. }
        | Op::FadeAlternate { .. }
        | Op::SetToControlPoint { .. }
        | Op::PositionLock { rotate: false, .. }
        | Op::Direction {
            field: VectorField::Normal,
            ..
        }
        | Op::RotateVector {
            field: VectorField::Normal,
            ..
        }
        | Op::RemapPointToVector {
            field: VectorField::Color,
            ..
        }
        | Op::LerpToVectorInEndCap {
            field: VectorField::Color,
            ..
        }
        | Op::Orient2dRelToCp {
            field: ScalarField::Rotation | ScalarField::Yaw,
            ..
        }
        | Op::PreviousDistance {
            field: ScalarField::AlphaAlternate,
            ..
        }
        | Op::ScalePreviousDistance {
            field: ScalarField::Alpha,
            method: SetMethod::ScaleInitial,
            ..
        }
        | Op::AlphaDecay { .. }
        | Op::RadiusDecay { .. } => true,
        Op::DampenToCp { scale, .. } => matches!(scale, 0. | 0.125 | 0.25 | 0.5 | 1. | 2.),
        Op::VectorNoise { field, .. } => is_drawn(*field),
        Op::OscillateVector(v) => {
            is_drawn(v.field)
                && independent(&v.multiplier)
                && independent(&v.offset)
                && independent(&v.rate_scale)
        }
        Op::Noise {
            range,
            field: ScalarField::Rotation,
            ..
        } => range.iter().all(independent),
        Op::Ground(g) => {
            independent(&g.offset) && independent(&g.distance) && vector_independent(&g.direction)
        }
        Op::MaintainPath {
            count,
            max_distance,
            cohesion,
            ..
        } => independent(count) && independent(max_distance) && independent(cohesion),
        Op::MaxVelocity { min, max } => independent(min) && independent(max),
        Op::RotateAroundAxis { axis, rate, .. } => vector_independent(axis) && independent(rate),
        Op::DistanceToCp {
            input,
            output,
            scale,
            field: ScalarField::AlphaAlternate | ScalarField::Radius | ScalarField::Alpha,
            method: SetMethod::Replace | SetMethod::ScaleCurrent,
            ..
        } => input.iter().chain(output).all(independent) && vector_independent(scale),
        Op::LerpToInEndCap { field, .. }
        | Op::LerpScalar { field, .. }
        | Op::RampScalar { field, .. }
        | Op::OscillateScalar { field, .. }
        | Op::OscillateScalarSimple { field, .. } => channel(*field).is_some(),
        Op::ClampScalar { field, bounds } => {
            channel(*field).is_some() && bounds.iter().all(independent)
        }
        Op::Set { field, input, .. } => channel(*field).is_some() && independent(input),
        Op::Blend(blend) => blends(blend),
        Op::Neighbor(neighbor) => is_told(neighbor),
        Op::PointVisibility { field, .. } => channel(*field).is_some(),
        Op::Switch(switch) => channel(switch.into).is_some() && channel(switch.from).is_none(),
        Op::InterpolateRadius { scale, .. } => scale.iter().all(independent),
        _ => false,
    }
}

/// Whether something of a system has its particles look another way than they were born.
fn turns(def: &SystemDefinition) -> bool {
    let yaw = crate::Pick::Scalar(ScalarField::Yaw);
    particles(def).any(|op| op.gives(yaw))
}

/// Whether the device can blend attributes, of which the host then has none that is up to date.
fn blends(blend: &Blend) -> bool {
    [blend.start, blend.from, blend.into]
        .iter()
        .all(|field| match field {
            Attribute::Scalar(field) => channel(*field).is_some(),
            Attribute::Vector(field) => is_drawn(*field),
        })
        && independent(&blend.share)
}

/// Whether the host tells the device what comes of a look at the neighbours.
fn is_told(neighbor: &Neighbor) -> bool {
    match neighbor {
        Neighbor::Read { .. } => false,
        Neighbor::AimAtNext { field, share } => {
            *field == VectorField::Normal && share.constant() == Some(1.0)
        }
        Neighbor::Numbered { field, .. } => channel(*field).is_some(),
        // One that is to go later has a life that only the host knows of.
        Neighbor::Keep(keep) => keep.delay == 0.0,
    }
}

fn mode(method: SetMethod) -> f32 {
    match method {
        SetMethod::Replace => 0.,
        SetMethod::ScaleInitial => 1.,
        SetMethod::AddToInitial => 2.,
        SetMethod::RampCurrent => 3.,
        SetMethod::ScaleCurrent => 4.,
        SetMethod::AddToCurrent => 5.,
    }
}

/// The numbers that the shader knows the vectors of a particle by.
fn vector_channel(field: VectorField) -> Option<f32> {
    Some(match field {
        VectorField::Position => 0.,
        VectorField::PreviousPosition => 1.,
        VectorField::Color => 2.,
        VectorField::Normal => 3.,
        VectorField::Glow | VectorField::Scratch(_) => return None,
    })
}

/// Whether the host has to know what an operator leaves, which the device alone works out.
fn is_missed(op: &Op, feedback: Feedback) -> bool {
    let written = match op {
        Op::Blend(blend) => blend.into,
        Op::Neighbor(neighbor) => neighbor.writes(),
        _ => return false,
    };
    match written {
        Attribute::Scalar(field) => feedback.needs(field),
        Attribute::Vector(field) => {
            feedback.motion
                && matches!(field, VectorField::Position | VectorField::PreviousPosition)
        }
    }
}

fn neighbor_stages(def: &SystemDefinition) -> usize {
    particles(def)
        .filter(|op| {
            matches!(
                op,
                Op::PreviousDistance { .. } | Op::ScalePreviousDistance { .. }
            )
        })
        .count()
}

fn particles(def: &SystemDefinition) -> impl Iterator<Item = &Op> {
    def.operators.iter().filter_map(|s| match &s.function {
        Update::Particle(op) => Some(op.as_ref()),
        _ => None,
    })
}

fn supported_force(force: &Force) -> bool {
    match force {
        Force::Twist { .. }
        | Force::Constant(_)
        | Force::Random { .. }
        | Force::Varying { .. }
        | Force::Vortices { .. }
        | Force::Turbulence { .. } => true,
        Force::Own { amount, push, .. } => independent(amount) && vector_independent(push),
        Force::Attract { falloff, .. } => {
            matches!(falloff.abs(), 0. | 0.125 | 0.25 | 0.5 | 1. | 2.)
        }
        _ => false,
    }
}

impl Deferred {
    fn per_row(def: &SystemDefinition) -> usize {
        let Some(f) = Feedback::required(def) else {
            return 0;
        };
        if !def.runnable
            || def.renderers.iter().any(|r| r.function.draws_objects())
            || particles(def).next().is_none()
            || !particles(def).all(supports)
            || particles(def).any(|op| is_missed(op, f))
            || def.operators.iter().any(|stage| {
                matches!(&stage.function, Update::Particle(op) if is_whole(op))
                    && !stage.gate.is_step()
            })
            || !def.forces.iter().all(|s| supported_force(&s.function))
        {
            return 0;
        }
        if !def.constraints.iter().all(|s| match &s.function {
            Constraint::Distance {
                offset, min, max, ..
            } => vector_independent(offset) && independent(min) && independent(max),
            Constraint::Path(leash) => leash.fields().all(|field| channel(field).is_none()),
            Constraint::Plane {
                radius_scale,
                max_distance,
                ..
            } => independent(radius_scale) && independent(max_distance),
            _ => false,
        }) {
            return 0;
        }
        if !f.motion
            && particles(def).any(|op| matches!(op, Op::DistanceToCp{field,..} if f.needs(*field)))
        {
            return 0;
        }
        if neighbor_stages(def) > 0
            && (def.constraints.len() > 1
                || def
                    .constraints
                    .iter()
                    .any(|s| matches!(s.function, Constraint::Plane { .. }))
                || f.alpha
                || f.alternate
                || !def.forces.is_empty()
                || particles(def).any(|op| {
                    matches!(
                        op,
                        Op::VectorNoise { .. }
                            | Op::SetToControlPoint { .. }
                            | Op::PositionLock { .. }
                            | Op::RotateAroundAxis { .. }
                            | Op::MaxVelocity { .. }
                            | Op::DampenToCp { .. }
                            | Op::OscillateVector(_)
                            | Op::MaintainPath { .. }
                            | Op::Ground(_)
                            | Op::LockToBone { .. }
                            | Op::Blend(_)
                    )
                }))
        {
            return 0;
        }
        let mut count = 1;
        for op in particles(def) {
            count += match op {
                Op::PreviousDistance { .. }
                | Op::ScalePreviousDistance { .. }
                | Op::PositionLock { .. }
                | Op::Noise { .. }
                | Op::Direction { .. }
                | Op::VectorNoise { .. }
                | Op::DistanceToCp { .. }
                | Op::Ground(_)
                | Op::RotateAroundAxis { .. } => 2,
                Op::BasicMovement { passes, .. } => {
                    // A single shell loops in one invocation. Mixed constraints
                    // must run in the declared order on every pass.
                    let constraints =
                        if def.constraints.len() == 1 && def.constraints[0].function.is_shell() {
                            1
                        } else {
                            2 * usize::from(*passes) * def.constraints.len()
                        };
                    1 + constraints
                        + def
                            .forces
                            .iter()
                            .map(|s| match s.function {
                                Force::Turbulence { .. } => 5,
                                Force::Attract { .. } | Force::Twist { .. } => 2,
                                _ => 1,
                            })
                            .sum::<usize>()
                }
                _ => 1,
            };
        }
        count
    }

    /// Bound independent commands and neighbour motion replays separately.
    /// An authored stop may split this node and its descendants into two intervals.
    pub(super) fn max_commands(def: &SystemDefinition) -> (usize, usize) {
        let count = Self::per_row(def);
        let mut base = count.saturating_mul(def.room);
        let mut paired = if count > 0 {
            let moves = particles(def)
                .filter(|op| matches!(op, Op::BasicMovement { .. }))
                .count();
            neighbor_stages(def)
                .saturating_mul(moves)
                .saturating_mul(1 + def.constraints.len())
                .saturating_mul(def.room)
        } else {
            0
        };
        for child in &def.children {
            let (a, b) = Self::max_commands(&child.definition);
            base = base.saturating_add(a);
            paired = paired.saturating_add(b);
        }
        // It may start in any step, and takes those of its head start with it.
        let steps = 1 + def.head_steps().count();
        base = base.saturating_mul(steps);
        paired = paired.saturating_mul(steps.saturating_mul(steps));
        if def
            .pre_emission
            .iter()
            .any(|s| matches!(s.function, PreEmission::StopAfter { .. }))
        {
            (base.saturating_mul(2), paired.saturating_mul(4))
        } else {
            (base, paired)
        }
    }

    pub(super) fn configure(instance: &mut SystemInstance) {
        let def = instance.definition();
        let instructions = Self::per_row(def);
        if instructions > 0 {
            let rows = (0..def.room)
                .map(|_| Row {
                    birth: None,
                    source: ABSENT,
                    commands: Vec::with_capacity(instructions),
                    steps: 0,
                })
                .collect();
            let feedback = Feedback::required(def).expect("admitted feedback");
            instance.deferred = Some(Self { rows, feedback });
        }
        for child in &mut instance.children {
            Self::configure(child);
        }
    }

    pub(crate) fn begin(&mut self, pool: &ParticlePool, moves: bool) {
        for (i, row) in self.rows.iter_mut().take(pool.len()).enumerate() {
            let born = row.bind(pool, i);
            row.push(0, [pool.age[i], f32::from(moves && !born)]);
            row.steps += 1;
        }
    }
    pub(crate) fn compact(&mut self, dead: &[bool]) {
        let Some(mut target) = dead.iter().position(|&d| d) else {
            return;
        };
        for (i, &died) in dead.iter().enumerate().skip(target + 1) {
            if !died {
                self.rows.swap(i, target);
                target += 1;
            }
        }
    }
    pub(crate) fn impulse(
        &mut self,
        force: &Force,
        p: &ParticleStep<'_>,
        ctx: &OperatorContext<'_>,
        ordinal: usize,
        dt: f32,
    ) {
        let row = &mut self.rows[p.index];
        match *force {
            Force::Twist {
                cp,
                local,
                axis,
                amount,
            } => {
                let axis = local.map_or(axis, |c| ctx.points[c].transform_direction(axis));
                let c = ctx.points[cp].pos;
                row.push(15, axis.to_array());
                row.push(25, [c.x, c.y, c.z, amount, dt]);
            }
            Force::Attract {
                cp,
                amount,
                falloff,
                min_distance,
                scale,
            } => {
                let c = ctx.points[cp].pos;
                row.push(15, [scale.x, scale.y, scale.z]);
                row.push(16, [c.x, c.y, c.z, amount, falloff, min_distance, dt]);
            }
            Force::Turbulence { octaves } => {
                // Keep both halves of the lattice key lossless through f32 uniforms.
                let key = ctx.seed;
                row.push(
                    17,
                    [
                        dt,
                        (key & 65535) as f32,
                        ((key >> 16) & 65535) as f32,
                        ((key >> 32) & 65535) as f32,
                        (key >> 48) as f32,
                    ],
                );
                for (scale, amount) in octaves {
                    if scale != 0. && amount != Vec3::ZERO {
                        row.push(18, [amount.x, amount.y, amount.z, scale]);
                    }
                }
            }
            _ => {
                let push = force.at(p, ctx, ordinal);
                row.push(1, [push.x, push.y, push.z, dt]);
            }
        }
    }

    pub(crate) fn constraint(
        &mut self,
        constraint: &Constraint,
        p: &ParticleStep<'_>,
        ctx: &OperatorContext<'_>,
        ordinal: usize,
        passes: u8,
    ) {
        let at = p.scalar_context(ctx);
        let mut rng = particle_random(ctx.seed ^ 0x43535452, p.pool.draw_key[p.index], ordinal);
        if let Constraint::Plane {
            cp,
            point,
            normal,
            global_origin,
            global_normal,
            radius_scale,
            max_distance,
        } = constraint
        {
            let cp = &at.points[*cp];
            let origin = if *global_origin {
                *point
            } else {
                cp.transform_point(*point)
            };
            let axis = if *global_normal {
                *normal
            } else {
                cp.transform_direction(*normal)
            };
            let limit = max_distance.eval(&at, &mut rng);
            let factor = radius_scale.eval(&at, &mut rng);
            let row = &mut self.rows[p.index];
            row.push(15, origin.to_array());
            row.push(41, [axis.x, axis.y, axis.z, limit, factor]);
            return;
        }
        if let Constraint::Path(leash) = constraint {
            let (place, [min, max]) = leash.place(&at, ctx.seed);
            let low = min.abs();
            let high = if max < 0. { f32::MAX } else { max.max(low) };
            let hold = [place.x, place.y, place.z, low, high, passes as f32];
            self.rows[p.index].push(19, hold);
            return;
        }
        let Constraint::Distance {
            center,
            local,
            offset,
            min,
            max,
        } = constraint
        else {
            unreachable!()
        };
        let offset = offset.eval(&at, &mut rng);
        let c = center.map_or(offset, |id| {
            let cp = &ctx.points[id];
            if *local {
                cp.transform_point(offset)
            } else {
                cp.pos + offset
            }
        });
        let lo = min.eval(&at, &mut rng).abs();
        let hi = max.eval(&at, &mut rng);
        let hi = if hi < 0. { f32::MAX } else { hi.max(lo) };
        self.rows[p.index].push(19, [c.x, c.y, c.z, lo, hi, passes as f32]);
    }

    /// Capture the neighbour at the authored point, before any later death
    /// or compaction. Replay only its motion since the last dispatch. This
    /// avoids reading a concurrently written row, even across substeps.
    pub(crate) fn neighbors(&mut self, op: &Op, pool: &ParticlePool, ctx: &OperatorContext<'_>) {
        if let Op::Neighbor(neighbor) = op {
            self.tell(neighbor, pool, ctx);
            return;
        }
        let strength = ctx.strength;
        let (previous, [a, b], [c, d], alpha) = match *op {
            Op::PreviousDistance {
                previous,
                input,
                output,
                ..
            } => (previous, input, output, false),
            Op::ScalePreviousDistance {
                previous,
                input,
                output,
                ..
            } => (previous, input, output, true),
            _ => unreachable!(),
        };
        let mut last = None;
        for i in 0..pool.len() {
            if pool.dead[i] || pool.missing_input[i] {
                continue;
            }
            if let Some(j) = last {
                let (left, right) = self.rows.split_at_mut(i);
                let (dst, src): (&mut Row, &Row) = if previous {
                    (&mut left[j], &right[0])
                } else {
                    (&mut right[0], &left[j])
                };
                if src.source == ABSENT {
                    let birth = src.birth.expect("neighbor has been bound");
                    let [x, y, z] = birth.position;
                    let [u, v, w] = birth.velocity;
                    dst.push(32, [x, y, z, u, v, w, 1.]);
                } else {
                    dst.push(32, [(src.source & 65535) as f32, (src.source >> 16) as f32]);
                }
                for cmd in &src.commands {
                    if matches!(cmd.kind, 2 | 19) {
                        dst.commands.push(Command {
                            kind: cmd.kind | 256,
                            ..*cmd
                        });
                    }
                }
                dst.push(33, [a, b, c, d, strength.clamp(0., 1.), f32::from(alpha)]);
            }
            last = Some(i);
        }
    }

    /// Tells each row what came of its neighbours, which the host has looked at.
    fn tell(&mut self, neighbor: &Neighbor, pool: &ParticlePool, ctx: &OperatorContext<'_>) {
        match neighbor {
            Neighbor::Numbered { field, method, .. } => {
                for (place, value) in neighbor.numbers(pool.len(), ctx) {
                    let birth = pool.birth_value(place, *field);
                    let share = ctx.strength.clamp(0., 1.);
                    let step = pool.step_time[place];
                    self.rows[place].scalar(*field, mode(*method), value, birth, share, step);
                }
            }
            // Whole at any strength, as on the host.
            Neighbor::AimAtNext { .. } => {
                let ways = pool.pos.windows(2);
                let ways: Vec<_> = ways.map(|w| (w[1] - w[0]).normalize_or_zero()).collect();
                let last = ways.last().copied();
                for (row, way) in self.rows.iter_mut().zip(ways.into_iter().chain(last)) {
                    row.push(35, way.to_array());
                }
            }
            Neighbor::Keep(_) | Neighbor::Read { .. } => {}
        }
    }

    pub(crate) fn record(
        &mut self,
        op: &Op,
        p: &mut ParticleStep<'_>,
        ctx: &OperatorContext<'_>,
        ordinal: usize,
    ) {
        let i = p.index;
        let row = &mut self.rows[i];
        let age = p.pool.age[i];
        let life = p.pool.lifetime[i];
        let dt = p.pool.step_time[i];
        let mut rng = particle_random(ctx.seed, p.pool.draw_key[i], ordinal);
        if self.feedback.mirror(op) {
            op.apply(p, ctx, ordinal);
        }
        match *op {
            // Nobody waits for it, or the system would not be here.
            Op::Signal(_) => {}
            Op::RadiusDecay { .. } | Op::AlphaDecay { .. } => op.apply(p, ctx, ordinal),
            Op::Switch(ref switch) => {
                if switch.at.has_come(p, ctx) {
                    let value = switch.value(p);
                    let share = ctx.strength.clamp(0., 1.);
                    row.scalar(switch.into, 0., value, 0., share, 0.);
                    if self.feedback.needs(switch.into) {
                        switch.apply(p, ctx);
                    }
                }
            }
            Op::PointVisibility {
                cp,
                radius,
                field,
                input,
                output,
                method,
            } => {
                let seen = crate::ops::seen(ctx.points, cp, radius);
                let (value, birth) = (lerp(output, fraction(seen, input)), p.birth_value(field));
                let share = ctx.strength.clamp(0., 1.);
                row.scalar(field, mode(method), value, birth, share, dt);
                if self.feedback.needs(field) {
                    op.apply(p, ctx, ordinal);
                }
            }
            Op::Blend(ref blend) => {
                let share = blend.share(p, ctx, ordinal);
                match [blend.start, blend.from, blend.into] {
                    [
                        Attribute::Scalar(start),
                        Attribute::Scalar(from),
                        Attribute::Scalar(into),
                    ] => {
                        let fields = [start, from, into]
                            .map(|field| f32::from(channel(field).expect("admitted scalar field")));
                        row.push(42, [fields[0], fields[1], fields[2], share]);
                    }
                    fields => {
                        let fields = fields.map(|field| match field {
                            Attribute::Vector(field) => vector_channel(field).unwrap_or(0.),
                            Attribute::Scalar(_) => unreachable!("fields of one kind"),
                        });
                        row.push(43, [fields[0], fields[1], fields[2], share]);
                    }
                }
            }
            Op::Ground(ref ground) => {
                if let Some((pos, share, normal)) = p.project(ground, ctx, ordinal) {
                    row.push(34, [pos.x, pos.y, pos.z, share]);
                    if let Some(v) = normal {
                        row.push(35, v.to_array());
                    }
                }
            }
            Op::LockToBone {
                cp,
                fade,
                previous_scale,
                rigid,
                use_bones,
                rotation,
            } => {
                if let Some(v) = crate::ops::lock_to_bone(
                    p,
                    ctx.points,
                    cp,
                    crate::ops::BoneConstraint {
                        fade,
                        previous_scale,
                        rigid,
                        use_bones,
                        rotation,
                    },
                ) {
                    row.push(36, [v.x, v.y, v.z, previous_scale]);
                }
            }
            Op::Visibility {
                field,
                radius_scale,
                input,
                output,
                ..
            } => {
                let query = ctx
                    .points
                    .visibility
                    .as_ref()
                    .expect("visibility checked by scheduler");
                let fraction_seen = query.fraction(p.pool.pos[i], p.pool.radius[i] * radius_scale);
                if !fraction_seen.is_finite() {
                    p.pool.missing_input[i] = true;
                    return;
                }
                let t = fraction(fraction_seen.clamp(0., 1.), input);
                if self.feedback.alternate {
                    p.set_scalar(
                        field,
                        lerp([p.pool.alpha2[i], lerp(output, t)], ctx.strength),
                    );
                }
                row.push(37, [output[0], output[1], t, ctx.strength]);
            }
            Op::MaintainPath {
                ref path,
                ref count,
                ref max_distance,
                ref cohesion,
                looped,
                live_count,
            } => {
                let at = p.scalar_context(ctx);
                let count = if live_count {
                    p.pool.len() as u32
                } else {
                    count.eval(&at, &mut rng).round() as u32
                };
                let share = crate::geometry::share(i as u64, count, looped);
                let target = path.evaluate(ctx.points, share, ctx.seed);
                let max = max_distance.eval(&at, &mut rng).max(0.);
                let k = 1. - cohesion.eval(&at, &mut rng).clamp(0., 1.);
                row.push(38, [target.x, target.y, target.z, max, k]);
            }
            Op::InheritFromParentParticlesV2 {
                field: crate::ParticleField::Scalar(field),
                scale,
                ..
            } => {
                if let Some(parent) = ctx.parent
                    && let Some(id) = p.pool.parent_index[i]
                    && let Ok(source) = parent.id.binary_search(&id)
                {
                    let value = parent.attributes(source).get(field);
                    if self.feedback.needs(field) {
                        p.set_scalar(field, value * scale);
                    }
                    row.scalar(field, 1., value, scale, 1., 0.);
                }
            }
            Op::ControlDistance {
                start,
                end,
                field,
                input,
                output,
                ..
            } => {
                let d = ctx.points[start].pos.distance(ctx.points[end].pos);
                row.scalar(
                    field,
                    4.,
                    lerp(output, fraction(d, input)),
                    0.,
                    ctx.strength,
                    dt,
                );
            }
            Op::RemapSpeed { input, output, .. } => {
                row.push(39, [input[0], input[1], output[0], output[1], ctx.strength])
            }
            Op::Noise {
                ref range,
                scale,
                time_scale,
                additive,
                angle,
                ..
            } => {
                let at = p.scalar_context(ctx);
                let [a, b] = range.each_ref().map(|v| v.eval(&at, &mut rng));
                let key = ctx.seed;
                row.push(
                    15,
                    [
                        (key & 65535) as f32,
                        ((key >> 16) & 65535) as f32,
                        ((key >> 32) & 65535) as f32,
                        (key >> 48) as f32,
                    ],
                );
                row.push(
                    40,
                    [
                        a,
                        b,
                        scale,
                        ctx.system_age * time_scale,
                        dt,
                        f32::from(additive),
                        f32::from(angle),
                    ],
                );
            }
            Op::DampenToCp { cp, range, scale } => {
                let c = ctx.points[cp].pos;
                if range > 0. {
                    row.push(26, [c.x, c.y, c.z, range, scale]);
                }
            }
            Op::MaxVelocity { ref min, ref max } => {
                let at = p.scalar_context(ctx);
                row.push(27, [min.eval(&at, &mut rng), max.eval(&at, &mut rng), dt]);
            }
            Op::Orient2dRelToCp {
                cp,
                offset,
                strength,
                field,
            } => {
                let c = cp.map_or(Vec3::ZERO, |id| ctx.points[id].pos);
                row.push(
                    28,
                    [
                        c.x,
                        c.y,
                        c.z,
                        offset,
                        strength.clamp(0., 1.),
                        f32::from(cp.is_some()),
                        f32::from(field == ScalarField::Yaw),
                    ],
                );
            }
            Op::OscillateVector(ref v) => {
                if let Some(d) = crate::ops::oscillation_delta(v, p, ctx, ordinal) {
                    let Some(channel) = vector_channel(v.field) else {
                        return;
                    };
                    row.push(29, [d.x, d.y, d.z, channel, f32::from(v.moves_previous)]);
                }
            }
            Op::RotateVector {
                axes,
                rates,
                normalize,
                ..
            } => {
                if let Some(axis) =
                    crate::math::sample_box(&mut rng, axes[0], axes[1]).try_normalize()
                {
                    let angle = rng.range(rates) * dt * ctx.strength;
                    let q = crate::math::turn_about(axis, angle);
                    row.push(30, [q.x, q.y, q.z, q.w, f32::from(normalize), 1.]);
                }
            }
            Op::RemapPointToVector {
                cp, input, output, ..
            } => {
                let v = crate::ops::remap_point(ctx.points[cp].pos, input, output);
                row.push(31, [v.x, v.y, v.z, ctx.strength]);
            }
            Op::LerpToVectorInEndCap { time, value, .. } => {
                if let Some(age) = ctx.end_cap_age {
                    let left = time - (age - dt);
                    row.push(
                        31,
                        [
                            value.x,
                            value.y,
                            value.z,
                            if left > dt { dt / left } else { 1. },
                        ],
                    );
                }
            }
            Op::LerpToInEndCap { field, time, value } => {
                if let Some(age) = ctx.end_cap_age {
                    let left = time - (age - dt);
                    row.scalar(
                        field,
                        0.,
                        value,
                        0.,
                        if left > dt { dt / left } else { 1. },
                        0.,
                    );
                }
            }
            Op::Direction {
                cp,
                scale,
                normalize,
                angle,
                axis,
                ..
            } => {
                let c = ctx.points[cp].pos;
                if angle != 0.
                    && let Some(axis) = axis.try_normalize()
                {
                    row.push(20, [c.x, c.y, c.z, 1., f32::from(normalize)]);
                    let q = crate::math::turn_about(axis, angle);
                    row.push(30, [q.x, q.y, q.z, q.w, 0., scale]);
                } else {
                    row.push(20, [c.x, c.y, c.z, scale, f32::from(normalize)]);
                }
            }
            Op::RotateAroundAxis { cp, .. } => {
                let c = ctx.points[cp].pos;
                let q = p.turn(ctx, op, ordinal);
                row.push(21, [c.x, c.y, c.z, ctx.strength]);
                row.push(22, q.to_array());
            }
            Op::DistanceToCp {
                cp,
                ref input,
                ref output,
                ref scale,
                active_range,
                method,
                field,
            } => {
                let at = p.scalar_context(ctx);
                let [lo, hi] = input.each_ref().map(|s| s.eval(&at, &mut rng));
                let [a, b] = output.each_ref().map(|s| s.eval(&at, &mut rng));
                let k = scale.eval(&at, &mut rng);
                let c = ctx.points[cp].pos;
                row.push(23, [c.x, c.y, c.z, k.x, k.y, k.z]);
                row.push(
                    24,
                    [
                        lo * lo,
                        hi * hi,
                        a,
                        b,
                        ctx.strength.clamp(0., 1.),
                        f32::from(active_range),
                        (channel(field).unwrap() + 16 * u8::from(method == SetMethod::ScaleCurrent))
                            as f32,
                    ],
                );
            }
            Op::Set {
                field,
                method,
                ref input,
                share,
            } => {
                let at = p.scalar_context(ctx);
                let value = input.eval(&at, &mut rng);
                row.scalar(
                    field,
                    mode(method),
                    value,
                    p.birth_value(field),
                    (ctx.strength * share).clamp(0., 1.),
                    dt,
                );
            }
            Op::ClampScalar { field, ref bounds } => {
                let at = p.scalar_context(ctx);
                if let Some([min, max]) = crate::ops::held_between(bounds, &at, &mut rng) {
                    row.scalar(field, 6., min, max, 1., 0.);
                }
            }
            Op::LerpScalar {
                field,
                time,
                target,
            } => row.scalar(
                field,
                7.,
                target,
                p.birth_value(field),
                p.progress(time),
                0.,
            ),
            Op::RampScalar {
                field,
                rise,
                rate,
                start,
                end,
                proportional,
            } => {
                let (rate, start, end) = (rng.range(rate), rng.range(start), rng.range(end));
                let time = if proportional {
                    p.time(TimeRange::lifetime(0., 1.))
                } else {
                    age
                };
                if (start..=end).contains(&time) {
                    let factor = rise.map_or(1., |rise| rise.at(fraction(time, [start, end])));
                    row.scalar(field, 8., rate * factor, ctx.strength, 1., dt);
                }
            }
            Op::OscillateScalarSimple {
                field,
                rate,
                frequency,
                multiplier,
                offset,
            } => {
                let t = frequency * (multiplier * ctx.system_age + offset);
                let wave = sine_cycles(f64::from(t) * 0.5);
                row.scalar(field, 8., rate, wave, 1., dt);
            }
            Op::OscillateScalar {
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
                let fraction = p.time(TimeRange::lifetime(0., 1.));
                let t = if normalized { fraction } else { age };
                if (rng.range(start)..=rng.range(end)).contains(&t) {
                    let clock = if proportional { fraction } else { age };
                    let phase = rng.range(frequency) * (clock * multiplier + phase);
                    let rate = rng.range(rate) * sine_cycles(f64::from(phase) * 0.5);
                    row.scalar(field, 8., rate, ctx.strength, 1., dt);
                }
            }
            Op::VectorNoise {
                field,
                min,
                max,
                scale,
                time_scale,
                additive,
            } => {
                let seed = ctx.seed as u32 ^ (ctx.seed >> 32) as u32;
                let field = match field {
                    crate::VectorField::Position => 0.,
                    crate::VectorField::PreviousPosition => 1.,
                    crate::VectorField::Color => 2.,
                    crate::VectorField::Normal => 3.,
                    crate::VectorField::Glow | crate::VectorField::Scratch(_) => return,
                };
                row.push(12, [min.x, min.y, min.z, max.x, max.y, max.z, scale]);
                row.push(
                    13,
                    [
                        (seed & 65535) as f32,
                        (seed >> 16) as f32,
                        ctx.system_age * time_scale,
                        if additive {
                            dt * ctx.strength
                        } else {
                            ctx.strength
                        },
                        f32::from(additive),
                        field,
                    ],
                );
            }
            Op::BasicMovement { gravity, drag, .. } => {
                let dt = dt * ctx.strength;
                let retention = ctx.coefficients.retention(dt, drag);
                row.push(2, [gravity.x, gravity.y, gravity.z, dt, retention]);
            }
            Op::Decay | Op::EndCapTimedDecay { .. } => op.apply(p, ctx, ordinal),
            Op::SpinUpdate => row.push(3, [dt, ctx.strength]),
            Op::Spin {
                minimum,
                stop,
                rate,
                yaw,
            } => {
                let fade = if stop > 0. {
                    1. - fraction(age, [0., stop * life])
                } else {
                    1.
                };
                row.push(
                    4,
                    [
                        rate.signum() * (rate.abs() * fade).max(minimum.abs()),
                        dt,
                        ctx.strength,
                        f32::from(yaw),
                    ],
                );
            }
            Op::FadeIn { duration } => {
                let t = fraction(duration.clock(p), [0., duration.draw(&mut rng)]);
                row.push(5, [t, 1., 0.]);
            }
            Op::FadeOut { duration, ease } => {
                let end = duration.end(p);
                let t = fraction(duration.clock(p), [end - duration.draw(&mut rng), end]);
                row.push(5, [t, f32::from(ease), 1.]);
            }
            Op::FadeAndKill {
                fade_in,
                fade_out,
                start_alpha,
                end_alpha,
            } => {
                row.push(
                    6,
                    [
                        p.progress(fade_in),
                        p.progress(fade_out),
                        start_alpha,
                        end_alpha,
                    ],
                );
                p.pool.dead[i] |= age > life;
            }
            Op::FadeAlternate { duration, fade_in } => {
                let t = p.time(TimeRange::lifetime(0., 1.));
                let window = if fade_in {
                    [0., duration]
                } else {
                    [1. - duration, 1.]
                };
                row.push(7, [fraction(t, window), f32::from(!fade_in)]);
            }
            Op::InterpolateRadius {
                time,
                ref scale,
                ease,
                bias,
            } => {
                if !p.interpolates(time) {
                    return;
                }
                let [a, b] = ctx.coefficients.radius(p, ctx, scale, ordinal);
                let t = p.progress(time);
                let t = if ease {
                    t
                } else {
                    crate::Bias::standard(t, bias)
                };
                row.push(8, [a, b, t, f32::from(ease)]);
            }
            Op::ColorFade {
                time, colors, ease, ..
            } => {
                let [start, end] = time.bounds();
                if start == end {
                    return;
                }
                let color = p.draw_color(colors, ctx.seed, ordinal);
                row.push(
                    9,
                    [
                        color.x,
                        color.y,
                        color.z,
                        p.progress(time),
                        f32::from(ease),
                        ctx.strength,
                    ],
                );
            }
            Op::SetToControlPoint { cp, offset, local } => {
                let point = &ctx.points[cp];
                let pos = if local {
                    point.transform_point(offset)
                } else {
                    point.pos + offset
                };
                row.push(10, pos.to_array());
            }
            Op::PositionLock {
                cp,
                scale,
                jump,
                window,
                previous_scale,
                range,
                bias,
                ..
            } => {
                let [start, end] =
                    window.map(|[lo, hi, exp]| lerp([lo, hi], power(rng.unit(), exp)));
                let delta = ctx.points.displacement(cp);
                let hold = if jump > 0. && delta.length_squared() > jump * jump {
                    1.
                } else {
                    lock_strength([start, end.max(start)], age, life)
                } * ctx.strength
                    * ctx.share_lived(age);
                let shift = delta * scale;
                if range > 0. {
                    let c = ctx.points[cp].pos;
                    row.push(15, [c.x, c.y, c.z, range, bias]);
                }
                row.push(
                    11,
                    [
                        shift.x,
                        shift.y,
                        shift.z,
                        hold,
                        hold * previous_scale,
                        f32::from(range > 0.),
                    ],
                );
            }
            _ => unreachable!("a system is admitted only if all update kernels are available"),
        }
    }

    pub(super) fn append(&mut self, p: &ParticlePool, frame: &mut Frame) {
        for (i, slot) in self.rows.iter_mut().take(p.len()).enumerate() {
            slot.bind(p, i);
            let birth = slot.birth.expect("bound particle");
            let source = if slot.source == ABSENT {
                frame.upload(birth)
            } else {
                slot.source
            };
            slot.source = frame.work.len() as u32;
            // The first age marker fits in the work row. Adjacent particles
            // commonly share the complete remaining stream. Compare *bits* to
            // preserve signed zero and never intern based on a hash alone.
            let (pad, commands) = if let Some((begin, ops)) = slot.commands.split_first() {
                debug_assert_eq!(begin.kind, 0);
                ([begin.data[0].to_bits(), 1 + begin.data[1] as u32], ops)
            } else {
                ([0; 2], &[][..])
            };
            let count = commands.len();
            let stream = &mut frame.commands;
            let first = if stream.len() >= count
                && bytemuck::cast_slice::<_, u8>(&stream[stream.len() - count..])
                    == bytemuck::cast_slice::<_, u8>(commands)
            {
                stream.len() - count
            } else {
                let first = stream.len();
                stream.extend_from_slice(commands);
                first
            };
            frame.work.push(Work {
                source,
                first: first as u32,
                count: count as u32,
                total: 0,
                color: birth.color,
                radius: birth.radius,
                alpha: birth.alpha,
                alpha2: birth.alpha2,
                pad,
            });
            frame.operations += slot.commands.len() - slot.steps as usize;
            slot.commands.clear();
            slot.steps = 0;
        }
    }
}

impl Row {
    fn bind(&mut self, pool: &ParticlePool, index: usize) -> bool {
        if self
            .birth
            .is_some_and(|b| b.id == crate::gpu::pair(pool.id[index]))
        {
            return false;
        }
        self.birth = Some(Particle::from_pool(pool, index));
        self.source = ABSENT;
        self.commands.clear();
        self.steps = 0;
        true
    }
    fn scalar(&mut self, field: ScalarField, mode: f32, a: f32, b: f32, share: f32, dt: f32) {
        self.push(
            14,
            [
                channel(field).expect("admitted scalar field") as f32,
                mode,
                a,
                b,
                share,
                dt,
            ],
        );
    }
    fn push<const N: usize>(&mut self, kind: u32, args: [f32; N]) {
        let mut data = [0.; 7];
        data[..N].copy_from_slice(&args);
        self.commands.push(Command { kind, data });
    }
}
