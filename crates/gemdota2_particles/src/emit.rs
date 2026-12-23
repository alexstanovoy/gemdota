//! Integrate the authored rate over game time. An emitter owns its fractional
//! credit, so changing a CP cannot retroactively change the count already born.

use crate::{
    CpIndex, CpMask, Gate, ScalarInput, ScalarSource, Vec3,
    bridge::{
        Stage,
        stages::{cp, scalar_input},
    },
    math::{emission_noise, particle_random},
    scalar::ScalarContext,
};
use heatel::particle as source;

#[derive(serde::Serialize, Debug)]
pub struct Emitter {
    pub start: ScalarInput,
    pub duration: ScalarInput,
    pub mode: Mode,
    /// Gives a steady rate for each of so many particles of the system above, 0 for one rate.
    pub per_parent: f32,
}

#[derive(serde::Serialize, Debug)]
pub enum Mode {
    Burst {
        count: ScalarInput,
        limit: Option<u32>,
    },
    Continuous(ScalarInput),
    Maintain {
        count: ScalarInput,
        scale: ScalarInput,
        rate: Option<ScalarInput>,
    },
    Noise(Box<Noise>),
    /// A new burst at each departing parent particle.
    ParentDeath {
        count: u32,
    },
}

#[derive(serde::Serialize, Debug)]
pub struct Noise {
    pub rate: [ScalarInput; 2],
    pub scale: ScalarInput,
    pub offset: f32,
    pub absolute: bool,
    pub inverted: bool,
    pub multiplier: Option<(CpIndex, u8)>,
    pub world: Option<CpIndex>,
    pub position_scale: f32,
    pub position_offset: Vec3,
    /// How far each millisecond of its age moves it on besides.
    pub per_millisecond: f32,
}

fn input(value: &source::FloatInput) -> Option<ScalarInput> {
    let input = scalar_input(value)?;
    matches!(
        input.source,
        ScalarSource::Literal(_)
            | ScalarSource::Random { .. }
            | ScalarSource::ControlPointComponent { .. }
            | ScalarSource::SystemAge
            | ScalarSource::EndCapAge
    )
    .then_some(input)
}

impl Emitter {
    pub(crate) fn compile(source: &source::Emitter) -> Option<Self> {
        use source::Emitter as E;
        Some(match source {
            E::Instantaneous {
                count,
                start_time,
                max_per_frame,
            } => Self {
                start: input(start_time)?,
                duration: ScalarInput::literal(0.),
                mode: Mode::Burst {
                    count: input(count)?,
                    limit: u32::try_from(*max_per_frame).ok(),
                },
                per_parent: 0.,
            },
            E::Continuous {
                start_time,
                duration,
                rate,
            } => Self {
                start: input(start_time)?,
                duration: input(duration)?,
                mode: Mode::Continuous(input(rate)?),
                per_parent: 0.,
            },
            E::Maintain {
                start_time,
                duration,
                count,
                scale,
                rate,
            } => Self {
                start: input(start_time)?,
                duration: input(duration)?,
                mode: Mode::Maintain {
                    count: input(count)?,
                    scale: input(scale)?,
                    rate: match rate {
                        Some(value) => Some(input(value)?),
                        None => None,
                    },
                },
                per_parent: 0.,
            },
            E::Noise(n) if n.index_scale == 0. => Self {
                start: input(&n.start_time)?,
                duration: input(&n.duration)?,
                mode: Mode::Noise(Box::new(Noise {
                    rate: [input(&n.output_min)?, input(&n.output_max)?],
                    scale: input(&n.scale)?,
                    offset: n.offset,
                    absolute: n.absolute,
                    inverted: n.absolute_inverted,
                    multiplier: n.scale_control_point.map(|(point, axis)| (cp(point), axis)),
                    world: n.world_noise_point.map(cp),
                    position_scale: n.world_noise_scale,
                    position_offset: Vec3::from_array(n.offset_location),
                    per_millisecond: n.world_time_scale,
                })),
                per_parent: 0.,
            },
            _ => return None,
        })
    }

    pub(crate) fn continuous(&self) -> bool {
        !matches!(self.mode, Mode::Burst { .. } | Mode::ParentDeath { .. })
    }

    pub(crate) fn reads(&self) -> CpMask {
        self.start
            .reads()
            .union(self.duration.reads())
            .union(match &self.mode {
                Mode::Burst { count, .. } => count.reads(),
                Mode::ParentDeath { .. } => CpMask::EMPTY,
                Mode::Continuous(rate) => rate.reads(),
                Mode::Maintain { count, scale, rate } => count
                    .reads()
                    .union(scale.reads())
                    .union(rate.as_ref().map_or(CpMask::EMPTY, ScalarInput::reads)),
                Mode::Noise(n) => n
                    .scale
                    .reads()
                    .union(n.rate[0].reads())
                    .union(n.rate[1].reads())
                    .union(n.world.map_or(CpMask::EMPTY, CpMask::of))
                    .union(
                        n.multiplier
                            .map_or(CpMask::EMPTY, |(point, _)| CpMask::of(point)),
                    ),
            })
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct EmitterState {
    pub pending: Option<u64>,
    pub credit: f64,
    pub finished: bool,
    pub requested: u64,
}

#[derive(Default, Clone, Copy)]
pub(crate) struct Batch {
    pub count: u64,
    pub parent_stride: u32,
    start: f64,
    end: f64,
    rate: f64,
    credit: f64,
    gate: Gate,
}

impl Batch {
    pub fn burst(count: u64, start: f64) -> Self {
        Self {
            count,
            start,
            ..Self::default()
        }
    }

    pub fn birth(&self, index: u64) -> f64 {
        if self.rate == 0.0 {
            return self.start;
        }
        let area = (index as f64 + 1. - self.credit) / self.rate;
        if self.gate.is_unbounded() {
            return (self.start + area).min(self.end);
        }
        // Invert the monotonic integrated envelope, including closed stretches.
        let target = self.gate.area(self.start) + area;
        let (mut lo, mut hi) = (self.start, self.end);
        for _ in 0..32 {
            let mid = (lo + hi) * 0.5;
            if self.gate.area(mid) < target {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        hi
    }
}

fn seconds(value: f32) -> f64 {
    (f64::from(value.max(0.)) * 1_000_000.).round() / 1_000_000.
}

impl EmitterState {
    pub fn new(emitter: &Emitter) -> Self {
        // Noise begins with a whole particle, a steady rate with none.
        let whole = matches!(emitter.mode, Mode::Noise(_));
        Self {
            credit: if whole { 1_000_000. } else { 0. },
            ..Self::default()
        }
    }

    pub fn sample(
        &mut self,
        stage: &Stage<Emitter>,
        times: [f64; 2],
        at: &ScalarContext<'_>,
        live: usize,
        seed: u64,
        parent: Option<&crate::ParticlePool>,
    ) -> Batch {
        if self.finished {
            return Batch::default();
        }
        let [from, to] = times;
        let mut random = particle_random(seed, 0, stage.ordinal);
        let mut eval = |value: &ScalarInput| value.eval(at, &mut random);
        let start = seconds(eval(&stage.function.start));
        if start > to {
            return Batch::default();
        }
        let duration = seconds(eval(&stage.function.duration));
        let end = if duration > 0. {
            start + duration
        } else {
            f64::INFINITY
        };
        self.finished = to >= end || stage.once;
        let gate = stage.gate;
        let mut limit = u64::MAX;
        let rate = match &stage.function.mode {
            Mode::ParentDeath { count } => {
                let Some(parent) = parent else {
                    self.finished = true;
                    return Batch::default();
                };
                self.finished |= parent.exhausted;
                if !gate.is_open(to as f32) {
                    return Batch::default();
                }
                return Batch {
                    parent_stride: *count,
                    ..Batch::burst(parent.departed.len() as u64 * u64::from(*count), to)
                };
            }
            Mode::Burst { count, limit } => {
                let left = self.pending.get_or_insert_with(|| eval(count) as u64);
                let total = (*left).min(u64::from(limit.unwrap_or(u32::MAX)));
                *left -= total;
                self.finished = *left == 0 || limit == &Some(0) || !gate.is_open(start as f32);
                if !gate.is_open(start as f32) {
                    return Batch::default();
                }
                return Batch::burst(total, start.max(from));
            }
            Mode::Continuous(rate) if stage.function.per_parent != 0. => {
                let parents = parent.map_or(0, crate::ParticlePool::len) as f32;
                eval(rate) * parents * stage.function.per_parent
            }
            Mode::Continuous(rate) => eval(rate),
            Mode::Maintain { count, scale, rate } => {
                limit = ((eval(count) * eval(scale)) as u64).saturating_sub(live as u64);
                let Some(rate) = rate else {
                    return if gate.is_open(to as f32) && to <= end {
                        Batch::burst(limit, to)
                    } else {
                        Batch::default()
                    };
                };
                eval(rate)
            }
            Mode::Noise(n) => {
                let place = n.world.map_or(Vec3::ZERO, |cp| {
                    (at.points[cp].pos + n.position_offset) * n.position_scale
                });
                // The game counts from when it was started, which no two viewers did at once.
                let milliseconds = (at.system_age * 1_000.).floor();
                let time =
                    (at.system_age + n.offset) * eval(&n.scale) + milliseconds * n.per_millisecond;
                let mut noise = emission_noise(place + Vec3::splat(time));
                if n.absolute {
                    noise = noise.abs();
                }
                if n.inverted {
                    noise = 1. - noise;
                }
                let share = if n.absolute { noise } else { (noise + 1.) / 2. };
                let [low, high] = n.rate.each_ref().map(&mut eval);
                let factor = n
                    .multiplier
                    .map_or(1., |(point, axis)| at.points[point].pos[usize::from(axis)]);
                (low + (high - low) * share) * factor
            }
        };
        let multiplier = gate
            .strength_cp
            .map_or(1., |strength| strength.eval(at.points));
        let rate = f64::from(rate.max(0.)) * f64::from(multiplier);
        let (start, end) = (start.max(from), end.min(to));
        if end <= start || rate <= 0. || !rate.is_finite() {
            return Batch::default();
        }
        // Integrate in millionths of a birth. Integer rates over whole game
        // microseconds then have exact crossings, even with jittered samples.
        let credit = self.credit / 1_000_000.;
        let area = if gate.is_unbounded() {
            ((end - start) * 1_000_000.).round()
        } else {
            (gate.area(end) - gate.area(start)).max(0.) * 1_000_000.
        };
        let integral = self.credit + rate * area;
        let count = (integral / 1_000_000.) as u64;
        self.credit = integral % 1_000_000.;
        Batch {
            count: count.min(limit),
            parent_stride: 0,
            start,
            end,
            rate,
            credit,
            gate,
        }
    }
}
