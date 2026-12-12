//! Materialize coefficients at the authored sample times. The scheduler owns
//! births, life predicates and stable slot allocation. Numerical state between
//! samples stays in the device's previous Particle buffer.
use super::{Command, Frame, Work};
use crate::{
    Force, Initializer, Operator as Op, ParticlePool, PreEmission, ScalarField, ScalarSource,
    SetMethod, SystemInstance, TimeRange, Vec3, VectorField, VectorInput,
    bridge::{SystemDefinition, Update},
    geometry::Constraint,
    gpu::{ABSENT, Particle},
    math::{fraction, lerp, particle_random, power, sine_cycles, smoothstep},
    ops::{OperatorContext, ParticleStep, lock_strength},
};

#[derive(Clone)]
pub(crate) struct Deferred {
    rows: Vec<Row>,
    radius_predicate: bool,
    alpha_predicate: bool,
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
        ScalarSource::ParticleSpeed | ScalarSource::Attribute { .. } | ScalarSource::Degrees { .. }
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
        ScalarField::StatusSpecExp => 7,
        ScalarField::Alpha => 8,
        _ => return None,
    })
}

fn reads_parent(def: &SystemDefinition) -> bool {
    def.initializers.iter().any(|s|matches!(s.function,Initializer::CreateFromParent{..}|Initializer::InheritFromParent{..}))
        ||def.emitters.iter().any(|s|matches!(s.function.mode,crate::emit::Mode::ParentDeath{..}))
        ||def.operators.iter().any(|s|matches!(&s.function,Update::Particle(op) if matches!(op.as_ref(),Op::InheritFromParentParticlesV2{..})))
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

fn supports(op: &Op) -> bool {
    match op {
        Op::VectorNoise { .. }
        | Op::BasicMovement { .. }
        | Op::Decay
        | Op::EndCapTimedDecay { .. }
        | Op::FadeIn { .. }
        | Op::FadeOut { .. }
        | Op::FadeAndKill { .. }
        | Op::ColorFade { .. }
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
        Op::OscillateVector(v) => {
            independent(&v.multiplier) && independent(&v.offset) && independent(&v.rate_scale)
        }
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
        | Op::OscillateScalarSimple { field, .. }
        | Op::ClampScalar { field, .. } => channel(*field).is_some(),
        Op::Set { field, input, .. } => channel(*field).is_some() && independent(input),
        Op::InterpolateRadius { scale, .. } => scale.iter().all(independent),
        _ => false,
    }
}

fn neighbor_stages(def: &SystemDefinition) -> usize {
    def.operators.iter().filter(|s|matches!(&s.function,Update::Particle(op) if matches!(**op,Op::PreviousDistance{..}|Op::ScalePreviousDistance{..}))).count()
}

fn predicates(def: &SystemDefinition) -> (bool, bool) {
    let mut radius = false;
    let mut alpha = false;
    for stage in &def.operators {
        if let Update::Particle(op) = &stage.function {
            radius |= matches!(**op, Op::RadiusDecay { .. });
            alpha |= matches!(**op, Op::AlphaDecay { .. });
        }
    }
    (radius, alpha)
}

impl Deferred {
    fn per_row(def: &SystemDefinition) -> usize {
        let (radius, alpha) = predicates(def);
        if def.operators.iter().any(|s| {
            matches!(&s.function, Update::Particle(op) if matches!(**op,
            Op::DistanceToCp{field:ScalarField::Radius,..} if radius) || matches!(**op,
            Op::DistanceToCp{field:ScalarField::Alpha,..} if alpha))
        }) {
            return 0;
        }
        if neighbor_stages(def)>0 && (alpha || !def.forces.is_empty() || def.operators.iter().any(|s|
            matches!(&s.function,Update::Particle(op) if matches!(**op,
            Op::VectorNoise{..}|Op::SetToControlPoint{..}|Op::PositionLock{..}|Op::RotateAroundAxis{..}|
            Op::MaxVelocity{..}|Op::DampenToCp{..}|Op::OscillateVector(_))))) {return 0;}
        let supported = !def.children.iter().any(|c| reads_parent(&c.definition))
            && def.runnable
            && !def.operators.is_empty()
            // One shell may iterate locally without a cross-constraint barrier.
            && def.constraints.len() <= 1
            && def.constraints.iter().all(|s|matches!(&s.function, Constraint::Distance {offset,min,max,..} if vector_independent(offset) && independent(min) && independent(max)))
            && def
                .pre_emission
                .iter()
                .all(|s| !matches!(s.function, PreEmission::Center { .. }))
            && def.forces.iter().all(|s| {
                match s.function {
                    Force::Twist{..} | Force::Constant(_) | Force::Random { .. } | Force::Varying { .. } | Force::Turbulence{..} => true,
                    Force::Attract{falloff, ..} => matches!(falloff.abs(), 0.|0.25|0.5|1.|2.),
                    _ => false
                }
            })
            && def
                .operators
                .iter()
                .all(|s| matches!(&s.function,Update::Particle(op) if supports(op)));
        if !supported {
            return 0;
        }
        let mut count = 1;
        for stage in &def.operators {
            let Update::Particle(op) = &stage.function else {
                unreachable!()
            };
            count += match op.as_ref() {
                Op::PreviousDistance { .. }
                | Op::ScalePreviousDistance { .. }
                | Op::PositionLock { .. }
                | Op::Direction { .. }
                | Op::VectorNoise { .. }
                | Op::DistanceToCp { .. }
                | Op::RotateAroundAxis { .. } => 2,
                Op::BasicMovement { .. } => {
                    1 + def.constraints.len()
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
        let mut base = count.saturating_mul(def.max_particles);
        let mut paired = if count > 0 {
            let moves=def.operators.iter().filter(|s|matches!(&s.function,Update::Particle(op) if matches!(**op,Op::BasicMovement{..}))).count();
            neighbor_stages(def)
                .saturating_mul(moves)
                .saturating_mul(1 + def.constraints.len())
                .saturating_mul(def.max_particles)
        } else {
            0
        };
        for child in &def.children {
            let (a, b) = Self::max_commands(&child.definition);
            base = base.saturating_add(a);
            paired = paired.saturating_add(b);
        }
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
            let rows = (0..def.max_particles)
                .map(|_| Row {
                    birth: None,
                    source: ABSENT,
                    commands: Vec::with_capacity(instructions),
                    steps: 0,
                })
                .collect();
            let (radius_predicate, alpha_predicate) = predicates(def);
            instance.deferred = Some(Self {
                rows,
                radius_predicate,
                alpha_predicate,
            });
        }
        for child in &mut instance.children {
            Self::configure(child);
        }
    }

    pub(crate) fn begin(&mut self, pool: &ParticlePool) {
        for (i, row) in self.rows.iter_mut().take(pool.len()).enumerate() {
            let born = row.bind(pool, i);
            row.push(0, [pool.age[i], f32::from(!born)]);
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
        let at = p.scalar_context(ctx);
        let mut rng = particle_random(ctx.seed ^ 0x43535452, p.pool.draw_key[p.index], ordinal);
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
    pub(crate) fn neighbors(&mut self, op: &Op, pool: &ParticlePool, strength: f32) {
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
        // The host must decide survival before issuing a dense draw. Mirror
        // only the channel read by the predicate, never the motion.
        let mirror = match *op {
            Op::InterpolateRadius { .. } => self.radius_predicate,
            Op::FadeIn { .. } | Op::FadeOut { .. } | Op::FadeAndKill { .. } => self.alpha_predicate,
            Op::Set { field, .. }
            | Op::LerpToInEndCap { field, .. }
            | Op::ClampScalar { field, .. }
            | Op::RampScalar { field, .. }
            | Op::OscillateScalar { field, .. }
            | Op::OscillateScalarSimple { field, .. }
            | Op::LerpScalar { field, .. } => {
                (self.radius_predicate && field == ScalarField::Radius)
                    || (self.alpha_predicate && field == ScalarField::Alpha)
            }
            _ => false,
        };
        if mirror {
            op.apply(p, ctx, ordinal);
        }
        match *op {
            Op::RadiusDecay { .. } | Op::AlphaDecay { .. } => op.apply(p, ctx, ordinal),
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
                    let channel = match v.field {
                        VectorField::Position => 0.,
                        VectorField::PreviousPosition => 1.,
                        VectorField::Color => 2.,
                        VectorField::Normal => 3.,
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
                let mode = match method {
                    SetMethod::Replace => 0.,
                    SetMethod::ScaleInitial => 1.,
                    SetMethod::AddToInitial => 2.,
                    SetMethod::RampCurrent => 3.,
                    SetMethod::ScaleCurrent => 4.,
                    SetMethod::AddToCurrent => 5.,
                };
                row.scalar(
                    field,
                    mode,
                    value,
                    p.birth_value(field),
                    (ctx.strength * share).clamp(0., 1.),
                    dt,
                );
            }
            Op::ClampScalar { field, min, max } => row.scalar(field, 6., min, max.max(min), 1., 0.),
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
                spline,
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
                    let factor = spline.map_or(1., |(bias, ease_out)| {
                        let mut t = fraction(time, [start, end]);
                        if ease_out {
                            t = 1. - (2. * t - 1.).abs();
                        }
                        smoothstep(crate::Bias::standard(t, bias))
                    });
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
                let [a, b] = ctx.coefficients.radius(p, ctx, scale, ordinal);
                let t = p.progress(time);
                let t = if ease {
                    t
                } else {
                    crate::Bias::standard(t, bias)
                };
                row.push(8, [a, b, t, f32::from(ease)]);
            }
            Op::ColorFade { time, color, ease } => {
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
                if age <= dt {
                    return;
                }
                let [start, end] =
                    window.map(|[lo, hi, exp]| lerp([lo, hi], power(rng.unit(), exp)));
                let delta = ctx.points.displacement(cp);
                let hold = if jump > 0. && delta.length_squared() > jump * jump {
                    1.
                } else {
                    lock_strength([start, end.max(start)], age, life)
                } * ctx.strength;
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
