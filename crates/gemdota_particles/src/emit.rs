//! Integrate the authored rate over game time. An emitter owns its fractional
//! credit, so changing a CP cannot retroactively change the count already born.

use crate::{
    CpIndex, CpMask, Gate, ParticleEvent, ScalarInput, ScalarSource, Vec3,
    bridge::{
        Stage,
        stages::{cp, scalar_input},
    },
    math::{lattice_noise, particle_random},
    pool::Departure,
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
    /// Births at each particle of the system above that something happens to.
    OnEvent(Box<EventBirths>),
}

#[derive(serde::Serialize, Debug)]
pub struct EventBirths {
    pub event: ParticleEvent,
    /// How many for each event, told once.
    pub count: ScalarInput,
    /// How many of those come of an event.
    pub share: f32,
    /// Nothing is born while this is not above 0.
    pub rate: ScalarInput,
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

impl EventBirths {
    /// Those of so many events at once, each of which would bring forth `each` particles. Of an
    /// emitter that has ended they are as old as the end.
    fn batch(&self, events: u64, each: u64, [now, end]: [f64; 2]) -> Batch {
        let count = events as f64 * each as f64 * f64::from(self.share);
        Batch {
            event: Some(self.event),
            late: (now - end).max(0.),
            ..Batch::burst(count as u64, now)
        }
    }
}

fn input(value: &source::FloatInput) -> Option<ScalarInput> {
    let input = scalar_input(value)?;
    matches!(
        input.source,
        ScalarSource::Literal(_)
            | ScalarSource::Random { .. }
            | ScalarSource::ControlPointComponent { .. }
            | ScalarSource::PointUnchanged(_)
            | ScalarSource::PointIsSet(_)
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

    /// The same with its births where the particles of the system above meet `event`: so many of
    /// its burst for each as `share` tells, or one for each while its rate is above 0.
    pub(crate) fn at_events(self, event: ParticleEvent, share: Option<f32>) -> Option<Self> {
        let one = ScalarInput::literal(1.);
        let (count, rate) = match self.mode {
            Mode::Burst { count, limit: None } => (count, one),
            Mode::Continuous(rate) => (one, rate),
            _ => return None,
        };
        let births = EventBirths {
            event,
            count,
            share: share.unwrap_or(1.),
            rate,
        };
        Some(Self {
            mode: Mode::OnEvent(Box::new(births)),
            ..self
        })
    }

    pub(crate) fn continuous(&self) -> bool {
        !matches!(self.mode, Mode::Burst { .. })
    }

    pub(crate) fn reads(&self) -> CpMask {
        self.start
            .reads()
            .union(self.duration.reads())
            .union(match &self.mode {
                Mode::Burst { count, .. } => count.reads(),
                Mode::OnEvent(births) => births.count.reads().union(births.rate.reads()),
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

#[derive(Default, Clone)]
pub(crate) struct Batch {
    pub count: u64,
    /// What it is about that is told of, one after another.
    pub event: Option<ParticleEvent>,
    /// How long ago the emitter ended, which its particles are older by.
    pub late: f64,
    start: f64,
    end: f64,
    rate: f64,
    credit: f64,
    gate: Gate,
}

/// The particles of the system above that one born at an event has to do with.
#[derive(Clone, Copy)]
pub(crate) struct EventSource<'a> {
    /// The one it is bound to: those of one event are born together.
    pub(crate) origin: &'a Departure,
    /// The one whose values it copies: these the game deals out in turn.
    pub(crate) model: &'a Departure,
}

impl Batch {
    pub(crate) fn event_of<'a>(
        &self,
        offset: u64,
        parent: Option<&'a crate::ParticlePool>,
    ) -> Option<EventSource<'a>> {
        let all = parent?.told_of(self.event?);
        let count = all.len() as u64;
        Some(EventSource {
            origin: all.get((offset * count / self.count.max(1)) as usize)?,
            model: all.get((offset % count.max(1)) as usize)?,
        })
    }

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
        let gate = &stage.gate;
        let mut limit = u64::MAX;
        let rate = match &stage.function.mode {
            Mode::OnEvent(births) => {
                let each = self
                    .pending
                    .get_or_insert_with(|| eval(&births.count) as u64);
                let rate = eval(&births.rate) * gate.strength_at(to as f32, at.points);
                self.finished = stage.once || parent.is_none_or(|parent| parent.exhausted);
                let events = parent.map_or(0, |parent| parent.told_of(births.event).len());
                let batch = births.batch(events as u64, *each, [to, end]);
                return if rate > 0. { batch } else { Batch::default() };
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
                    (at.points.on_map(at.points[cp].pos) + n.position_offset) * n.position_scale
                });
                // The game counts from when it was started, which no two viewers did at once.
                let milliseconds = (at.system_age * 1_000.).floor();
                let time =
                    (at.system_age + n.offset) * eval(&n.scale) + milliseconds * n.per_millisecond;
                let share = lattice_noise(place + Vec3::splat(time), n.absolute, n.inverted);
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
            start,
            end,
            rate,
            credit,
            gate: gate.clone(),
            ..Batch::default()
        }
    }
}
