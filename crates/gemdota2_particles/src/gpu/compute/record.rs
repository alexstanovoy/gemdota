//! Materialize coefficients at the authored sample times. The scheduler owns
//! births, life predicates and stable slot allocation. Numerical state between
//! samples stays in the device's previous Particle buffer.
use super::{Command, Frame, Work};
use crate::{
    Force, Operator as Op, ParticlePool, PreEmission, ScalarSource, SystemInstance, TimeRange,
    Vec3,
    bridge::{SystemDefinition, Update},
    gpu::{ABSENT, Particle},
    math::{fraction, lerp, particle_random, power},
    ops::{OperatorContext, ParticleStep, lock_strength},
};

#[derive(Clone)]
pub(crate) struct Deferred {
    rows: Vec<Row>,
}
#[derive(Clone)]
struct Row {
    birth: Option<Particle>,
    source: u32,
    commands: Vec<Command>,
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
        | Op::PositionLock {
            rotate: false,
            range: 0.,
            ..
        } => true,
        Op::InterpolateRadius { scale, .. } => scale.iter().all(|v| {
            !matches!(
                v.source,
                ScalarSource::ParticleSpeed
                    | ScalarSource::Attribute { .. }
                    | ScalarSource::Degrees { .. }
            )
        }),
        _ => false,
    }
}

impl Deferred {
    fn per_row(def: &SystemDefinition) -> usize {
        let independent = def.children.is_empty()
            && def.runnable
            && !def.operators.is_empty()
            && def.constraints.is_empty()
            && def
                .pre_emission
                .iter()
                .all(|s| !matches!(s.function, PreEmission::Center { .. }))
            && def.forces.iter().all(|s| {
                matches!(
                    s.function,
                    Force::Constant(_) | Force::Random { .. } | Force::Varying { .. }
                )
            })
            && def
                .operators
                .iter()
                .all(|s| matches!(&s.function,Update::Particle(op) if supports(op)));
        if !independent {
            return 0;
        }
        let mut count = 1;
        for stage in &def.operators {
            let Update::Particle(op) = &stage.function else {
                unreachable!()
            };
            count += match op.as_ref() {
                Op::VectorNoise { .. } => 2,
                Op::BasicMovement { .. } => 1 + def.forces.len(),
                _ => 1,
            };
        }
        count
    }

    pub(super) fn max_commands(def: &SystemDefinition) -> usize {
        let count = def.children.iter().fold(
            Self::per_row(def).saturating_mul(def.max_particles),
            |total, c| total.saturating_add(Self::max_commands(&c.definition)),
        );
        // One authored stop may split this node's interval in two.
        if def
            .pre_emission
            .iter()
            .any(|s| matches!(s.function, PreEmission::StopAfter { .. }))
        {
            count.saturating_mul(2)
        } else {
            count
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
                })
                .collect();
            instance.deferred = Some(Self { rows });
        }
        for child in &mut instance.children {
            Self::configure(child);
        }
    }

    pub(crate) fn begin(&mut self, pool: &ParticlePool) {
        for (i, row) in self.rows.iter_mut().take(pool.len()).enumerate() {
            let born = row.bind(pool, i);
            row.push(0, [pool.age[i], f32::from(!born)]);
        }
    }
    pub(crate) fn compact(&mut self, dead: &[bool]) {
        let mut target = 0;
        for (i, &died) in dead.iter().enumerate() {
            if !died {
                self.rows.swap(i, target);
                target += 1;
            }
        }
    }
    pub(crate) fn impulse(&mut self, index: usize, push: Vec3, dt: f32) {
        self.rows[index].push(1, [push.x, push.y, push.z, dt]);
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
        match *op {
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
                let retention = if dt == 0. {
                    1.
                } else {
                    power(1. - drag, 30. * dt)
                };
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
                let at = p.scalar_context(ctx);
                let [a, b] = scale.each_ref().map(|s| s.eval(&at, &mut rng));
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
                row.push(11, [shift.x, shift.y, shift.z, hold, hold * previous_scale]);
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
            frame.work.push(Work {
                source,
                first: frame.commands.len() as u32,
                count: slot.commands.len() as u32,
                total: 0,
                color: birth.color,
                radius: birth.radius,
                alpha: birth.alpha,
                alpha2: birth.alpha2,
                pad: [0; 2],
            });
            frame.operations += slot.commands.iter().filter(|op| op.kind != 0).count();
            frame.commands.append(&mut slot.commands);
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
        true
    }
    fn push<const N: usize>(&mut self, kind: u32, args: [f32; N]) {
        let mut data = [0.; 7];
        data[..N].copy_from_slice(&args);
        self.commands.push(Command { kind, data });
    }
}
