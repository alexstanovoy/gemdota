//! Sequential paths and ordered projections run where the program puts them.
//! A movement runs its own constraint passes before the next operator.

use crate::{
    ControlPoints, CpIndex, CpMask, ParticleEvent, ScalarField, ScalarInput, Vec3, VectorField,
    VectorInput,
    bridge::{
        attributes::{scalar_field, vector_field},
        stages::{cp, scalar_input, vector_input},
    },
    math::{SplitMix64, lerp, normalize, particle_random, sample_box},
    ops::{OperatorContext, ParticleStep},
};
use heatel::particle as source;

#[derive(serde::Serialize, Clone, Copy, Debug)]
pub struct Path {
    pub start: CpIndex,
    pub mid: Option<CpIndex>,
    pub end: CpIndex,
    pub offsets: [Vec3; 3],
    pub midpoint: f32,
    pub bulge: f32,
    pub bulge_control: u8,
}

impl From<&source::Path> for Path {
    fn from(value: &source::Path) -> Self {
        Self {
            start: cp(value.start),
            mid: value.mid.map(cp),
            end: cp(value.end),
            offsets: [
                value.start_offset.into(),
                value.mid_offset.into(),
                value.end_offset.into(),
            ],
            midpoint: value.mid_point,
            bulge: value.bulge,
            bulge_control: value.bulge_control,
        }
    }
}

impl Path {
    pub(crate) fn reads(&self) -> CpMask {
        let ends = CpMask::of(self.start).with(self.end);
        self.mid.map_or(ends, |cp| ends.with(cp))
    }
    pub(crate) fn points_read(&self, pairs: bool) -> CpMask {
        if !pairs {
            return self.reads();
        }
        let (a, b) = (self.start.get(), self.end.get());
        (a.min(b)..=a.max(b)).fold(CpMask::EMPTY, |mask, i| {
            mask.with(CpIndex::new(i).expect("bounded path"))
        })
    }

    pub(crate) fn position(
        &self,
        points: &ControlPoints,
        share: f32,
        seed: u64,
        pairs: bool,
    ) -> Vec3 {
        let start = self.start.get();
        let end = self.end.get();
        let spans = start.abs_diff(end);
        if !pairs || spans <= 1 {
            return self.evaluate(points, share, seed);
        }
        let t = share * spans as f32;
        let span = (t as usize).min(spans - 1);
        let cp = |i| {
            CpIndex::new(if start < end { start + i } else { start - i }).expect("bounded path")
        };
        let path = Self {
            start: cp(span),
            end: cp(span + 1),
            ..*self
        };
        path.evaluate(points, t - span as f32, seed)
    }

    /// How far aside the middle is held by a point that faces `forward`: the less, the more that is
    /// along the way.
    fn bulge_along(&self, forward: Vec3, way: Vec3) -> Vec3 {
        let across = 1. - forward.dot(way.normalize_or_zero()).abs();
        forward * (self.bulge * way.length() * across)
    }

    pub(crate) fn evaluate(&self, points: &ControlPoints, t: f32, seed: u64) -> Vec3 {
        let [a, b, c] = self.offsets;
        let start = points[self.start].pos + a;
        let end = points[self.end].pos + c;
        if t <= 0. {
            return start;
        }
        if t >= 1. {
            return end;
        }
        let mid = if let Some(mid) = self.mid {
            // B(1/2) = (start + 2 * control + end) / 4.
            points[mid].pos * 2. - (start + end) * 0.5
        } else {
            let mut control = start.lerp(end, self.midpoint);
            if self.bulge != 0. {
                let offset = Vec3::splat(self.bulge);
                control += match self.bulge_control {
                    1 => self.bulge_along(points[self.start].forward, end - start),
                    2 => self.bulge_along(points[self.end].forward, end - start),
                    _ => sample_box(&mut SplitMix64::new(seed), -offset, offset),
                };
            }
            control
        } + b;
        start.lerp(mid, t).lerp(mid.lerp(end, t), t)
    }
}

pub(crate) fn share(index: u64, count: u32, looped: bool) -> f32 {
    if count <= 1 {
        return 0.;
    }
    let last = u64::from(count) - 1;
    let slot = if looped {
        index % (last + 1)
    } else {
        last.abs_diff((index % (2 * last)).abs_diff(last))
    };
    slot as f32 / last as f32
}

#[derive(serde::Serialize, Clone, Debug)]
pub enum Constraint {
    Disabled,
    Trace(Box<Collision>),
    Distance {
        center: Option<CpIndex>,
        local: bool,
        offset: VectorInput,
        min: ScalarInput,
        max: ScalarInput,
    },
    Plane {
        cp: CpIndex,
        point: Vec3,
        normal: Vec3,
        global_origin: bool,
        global_normal: bool,
        radius_scale: ScalarInput,
        max_distance: ScalarInput,
    },
    Path(Box<Leash>),
    Spring(Box<crate::Spring>),
    Walls(Box<Walls>),
}

/// Keeps a particle in a box about a point (`C_OP_BoxConstraint`).
#[derive(serde::Serialize, Clone, Debug)]
pub struct Walls {
    pub cp: CpIndex,
    pub bounds: [VectorInput; 2],
}

/// Keeps a particle near a place that moves along a path (`C_OP_ConstrainDistanceToPath`).
#[derive(serde::Serialize, Clone, Debug)]
pub struct Leash {
    path: Path,
    min: f32,
    /// The greatest distance at the start of the path and at its end, and what bends it between.
    max: [f32; 3],
    /// Seconds that the place takes to the end.
    travel: f32,
    /// An attribute that the seconds are multiplied by.
    scale: Option<ScalarField>,
    /// An attribute that says how far along the path the place is.
    share: Option<ScalarField>,
}

impl Leash {
    fn compile(source: &source::DistanceToPath) -> Option<Self> {
        let field = |field| match field {
            source::Field::DISABLED => Some(None),
            field => scalar_field(field).map(Some),
        };
        let [start, middle, end] = source.max_distance;
        let middle = if middle < 0. { start } else { middle };
        Some(Self {
            path: (&source.path).into(),
            min: source.min_distance,
            max: [start, middle, if end < 0. { middle } else { end }],
            travel: source.travel_time,
            scale: field(source.scale_field)?,
            share: field(source.manual_field)?,
        })
    }

    /// The attributes that say where on the path a particle belongs.
    #[cfg(any(test, feature = "compute"))]
    pub(crate) fn fields(&self) -> impl Iterator<Item = ScalarField> {
        self.scale.into_iter().chain(self.share)
    }

    /// The place it is kept near, and the least and the greatest distance from there.
    pub(crate) fn place(
        &self,
        at: &crate::scalar::ScalarContext<'_>,
        seed: u64,
    ) -> (Vec3, [f32; 2]) {
        let share = self.share.map(|field| at.current.get(field));
        let share = share.unwrap_or_else(|| {
            let scale = self.scale.map_or(1., |field| at.current.get(field));
            at.age / (self.travel * scale).max(f32::EPSILON)
        });
        let share = share.clamp(0., 1.);
        let [start, middle, end] = self.max;
        let limit = lerp(
            [lerp([start, middle], share), lerp([middle, end], share)],
            share,
        );
        let place = self.path.evaluate(at.points, share, seed);
        (place, [self.min, limit])
    }
}

impl Constraint {
    pub(crate) fn compile(c: &source::Constraint) -> Option<Self> {
        use source::Constraint as C;
        Some(match c {
            C::WorldTrace(t) if t.disabled => Self::Disabled,
            C::WorldTrace(t) => {
                let stick = match t.stick_field {
                    source::Field::DISABLED => None,
                    field => Some((vector_field(field)?, scalar_input(&t.stop_speed)?)),
                };
                Self::Trace(Box::new(Collision {
                    radius: scalar_input(&t.radius_scale)?,
                    bounce: scalar_input(&t.bounce)?,
                    slide: scalar_input(&t.slide)?,
                    turn: scalar_input(&t.random_direction_scale)?,
                    stick,
                    keeps_pace: t.decay_bounce,
                    kill: t.kill_on_contact,
                    minimum: t.min_speed,
                    bounce_killed: t.bounce_killed,
                    set_normal: t.set_normal,
                }))
            }
            C::Distance(d) => {
                let (center, local) = match d.transform {
                    source::Transform::Identity => (None, false),
                    _ if d.global_center => (None, false),
                    source::Transform::ControlPoint {
                        control_point,
                        orientation,
                        range_max: None,
                    } => (Some(cp(control_point)), orientation),
                    _ => return None,
                };
                Self::Distance {
                    center,
                    local,
                    offset: vector_input(&d.center_offset)?,
                    min: scalar_input(&d.min_distance)?,
                    max: scalar_input(&d.max_distance)?,
                }
            }
            C::Planar(p)
                if !p.old_code
                    || matches!(p.max_distance,source::FloatInput::Literal(max) if max<=0.) =>
            {
                Self::Plane {
                    cp: cp(p.control_point),
                    point: p.point.into(),
                    normal: Vec3::from_array(p.normal).try_normalize()?,
                    global_origin: p.global_origin,
                    global_normal: p.global_normal,
                    radius_scale: scalar_input(&p.radius_scale)?,
                    max_distance: scalar_input(&p.max_distance)?,
                }
            }
            C::DistanceToPath(leash) => Self::Path(Box::new(Leash::compile(leash)?)),
            _ => return None,
        })
    }

    pub(crate) fn reads(&self) -> CpMask {
        match self {
            Self::Disabled => CpMask::EMPTY,
            Self::Trace(t) => t
                .radius
                .reads()
                .union(t.bounce.reads())
                .union(t.slide.reads())
                .union(t.turn.reads()),
            Self::Spring(spring) => spring.reads(),
            Self::Walls(walls) => {
                let [low, high] = walls.bounds.each_ref().map(VectorInput::reads);
                low.union(high).with(walls.cp)
            }
            Self::Distance {
                center,
                offset,
                min,
                max,
                ..
            } => center
                .map_or(CpMask::EMPTY, CpMask::of)
                .union(offset.reads())
                .union(min.reads())
                .union(max.reads()),
            Self::Plane {
                cp,
                radius_scale,
                max_distance,
                global_origin,
                global_normal,
                ..
            } => {
                let needs = radius_scale.reads().union(max_distance.reads());
                if *global_normal && *global_origin {
                    needs
                } else {
                    needs.with(*cp)
                }
            }
            Self::Path(leash) => leash.path.reads(),
        }
    }

    /// Whether it holds a particle between two distances from a place.
    #[cfg(any(test, feature = "compute"))]
    pub(crate) fn is_shell(&self) -> bool {
        matches!(self, Self::Distance { .. } | Self::Path(_))
    }

    pub(crate) fn solve(
        &self,
        particle: &mut ParticleStep<'_>,
        context: &OperatorContext<'_>,
        ordinal: usize,
        pass: u8,
    ) -> bool {
        let i = particle.index;
        let pos = particle.pool.pos[i];
        let at = particle.scalar_context(context);
        let mut rng = particle_random(
            context.seed ^ 0x43535452,
            particle.pool.draw_key[i],
            ordinal,
        );
        let target = match self {
            Self::Walls(walls) => {
                let middle = at.points[walls.cp].pos;
                let [low, high] = walls
                    .bounds
                    .each_ref()
                    .map(|bound| bound.eval(&at, &mut rng));
                middle + (pos - middle).max(low).min(high)
            }
            // A spring holds all of a rope at once.
            Self::Disabled | Self::Spring(_) => return false,
            Self::Trace(collision) => {
                // Project each movement segment once. Other constraints may iterate.
                if pass == 0 {
                    collision.apply(particle, &at, &mut rng);
                }
                return false;
            }
            Self::Distance {
                center,
                local,
                offset,
                min,
                max,
            } => {
                let offset = offset.eval(&at, &mut rng);
                let center = center.map_or(offset, |id| {
                    let point = &at.points[id];
                    if *local {
                        point.transform_point(offset)
                    } else {
                        point.pos + offset
                    }
                });
                shell(
                    pos,
                    center,
                    min.eval(&at, &mut rng),
                    max.eval(&at, &mut rng),
                )
            }
            Self::Plane {
                cp,
                point,
                normal,
                global_origin,
                global_normal,
                radius_scale,
                max_distance,
            } => {
                let frame = &at.points[*cp];
                let origin = if *global_origin {
                    *point
                } else {
                    frame.transform_point(*point)
                };
                let max = max_distance.eval(&at, &mut rng);
                if max > 0. && pos.distance_squared(origin) > max * max {
                    return false;
                }
                let normal = if *global_normal {
                    *normal
                } else {
                    frame.transform_direction(*normal)
                };
                let distance = particle.pool.radius[i] * radius_scale.eval(&at, &mut rng)
                    - (pos - origin).dot(normal);
                pos + normal * distance.max(0.)
            }
            Self::Path(leash) => {
                let (place, [min, max]) = leash.place(&at, context.seed);
                shell(pos, place, min, max)
            }
        };
        if target == pos {
            return false;
        }
        particle.pool.pos[i] = target;
        true
    }
}

fn shell(pos: Vec3, center: Vec3, min: f32, max: f32) -> Vec3 {
    let offset = pos - center;
    let min = min.abs();
    let max = if max < 0. {
        f32::INFINITY
    } else {
        max.max(min)
    };
    let length = offset.length();
    if (min..=max).contains(&length) {
        return pos;
    }
    if length == 0. {
        return pos;
    }
    center + crate::math::radial_normal(offset) * length.clamp(min, max)
}

/// Deterministic query into the same disclosed map geometry as the scene.
/// Missing geometry is distinct from a trace which reached its end.
pub trait Terrain: std::fmt::Debug + Send + Sync {
    fn trace(&self, start: Vec3, end: Vec3) -> Trace;

    /// The same for a trace that water stops as well.
    fn trace_to_water(&self, start: Vec3, end: Vec3) -> Trace {
        self.trace(start, end)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Trace {
    Unavailable,
    Miss,
    Hit {
        position: Vec3,
        normal: Vec3,
    },
    /// The way goes straight up or down, and the ground there is under its end or over its start.
    /// The game does not search on such a way: it asks how high the ground is.
    Beside {
        position: Vec3,
        normal: Vec3,
    },
}

#[derive(serde::Serialize, Clone, Debug)]
pub struct Ground {
    pub offset: ScalarInput,
    pub direction: VectorInput,
    pub distance: ScalarInput,
    pub trace_offset: f32,
    pub miss: source::TraceMiss,
    pub set_normal: bool,
    /// The offset goes along the normal, as that of the operator does if it sets one. That of the
    /// initializer always goes back along the trace.
    pub leans: bool,
    pub radius_offset: f32,
    pub scale_by_radius: bool,
    pub previous_only: bool,
    pub lerp: f32,
    pub references: [Option<CpIndex>; 2],
    pub tolerance: f32,
    pub lerp_cp: Option<CpIndex>,
    pub preserve_offset: Option<CpIndex>,
    pub stops_at_water: bool,
}

/// Where a particle comes down at the velocity it is born with (`C_INIT_LifespanFromVelocity`).
#[derive(serde::Serialize, Clone, Copy, Debug)]
pub struct Fall {
    pub scale: Vec3,
    pub offset: f32,
    pub reach: f32,
    /// How many of these places its system remembers.
    pub remembered: usize,
}

/// A place where a particle comes down.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Landing {
    pub position: Vec3,
    pub normal: Vec3,
}

impl Fall {
    /// How long the way takes, and what it ends at unless that is out of reach. Nothing when there
    /// is no ground to ask about.
    pub(crate) fn land(
        &self,
        terrain: &dyn Terrain,
        from: Vec3,
        velocity: Vec3,
    ) -> Option<(f32, Option<Landing>)> {
        let velocity = velocity * self.scale;
        let Some(direction) = velocity.try_normalize() else {
            return Some((0., None));
        };
        let start = from + direction * self.offset;
        let seconds = |distance: f32| distance.max(0.) / velocity.length();
        let far = Some((seconds(self.reach), None));
        match terrain.trace(start, start + direction * self.reach) {
            Trace::Unavailable => None,
            Trace::Miss => far,
            Trace::Hit { position, normal } | Trace::Beside { position, normal } => {
                let distance = (position - start).dot(direction);
                if distance > self.reach {
                    return far;
                }
                Some((seconds(distance), Some(Landing { position, normal })))
            }
        }
    }
}

/// Per ground operator and birth. Preserve only the disclosed trace, never
/// the lateral position of a moving particle.
#[derive(Debug, Clone, Copy)]
pub(crate) struct GroundSample {
    anchors: [Vec3; 2],
    direction: Vec3,
    trace: Trace,
    height: f32,
}

pub(crate) enum Projection {
    Missing,
    Keep,
    Kill,
    Place(Vec3, Option<Vec3>),
}

impl Ground {
    pub(crate) fn reads(&self) -> CpMask {
        let mask = self
            .offset
            .reads()
            .union(self.direction.reads())
            .union(self.distance.reads());
        self.references
            .into_iter()
            .chain([self.lerp_cp, self.preserve_offset])
            .flatten()
            .fold(mask, CpMask::with)
    }

    pub(crate) fn project(
        &self,
        at: &crate::scalar::ScalarContext<'_>,
        rng: &mut SplitMix64,
    ) -> Projection {
        self.sample(at, rng, &mut None)
    }

    pub(crate) fn sample(
        &self,
        at: &crate::scalar::ScalarContext<'_>,
        rng: &mut SplitMix64,
        cache: &mut Option<GroundSample>,
    ) -> Projection {
        use source::TraceMiss;
        let Some(terrain) = at.points.terrain() else {
            return Projection::Missing;
        };
        let Some(direction) = self.direction.eval(at, rng).try_normalize() else {
            return Projection::Missing;
        };
        let start = at.vectors.position - direction * self.trace_offset;
        let end = start + direction * self.distance.eval(at, rng).max(0.);
        let anchors = self
            .references
            .map(|cp| cp.map_or(Vec3::ZERO, |c| at.points[c].pos));
        let height = cache.map_or_else(
            || {
                self.preserve_offset
                    .map_or(0., |cp| at.vectors.position.z - at.points[cp].pos.z)
            },
            |prev| prev.height,
        );
        let previous = cache.filter(|prev| {
            self.tolerance > 0.
                && self.references != [None; 2]
                && prev.direction == direction
                && self
                    .references
                    .iter()
                    .flatten()
                    .all(|c| !at.points.is_cut(*c))
                && prev
                    .anchors
                    .iter()
                    .zip(anchors)
                    .all(|(a, b)| a.distance_squared(b) < self.tolerance * self.tolerance)
        });
        let trace = if let Some(sample) = previous {
            let along = |position: Vec3| start + direction * (position - start).dot(direction);
            match sample.trace {
                Trace::Hit { position, normal } => Trace::Hit {
                    position: along(position),
                    normal,
                },
                Trace::Beside { position, normal } => Trace::Beside {
                    position: along(position),
                    normal,
                },
                other => other,
            }
        } else {
            let trace = if self.stops_at_water {
                terrain.trace_to_water(start, end)
            } else {
                terrain.trace(start, end)
            };
            if !matches!(trace, Trace::Unavailable) {
                // What rides on a point that has just jumped has yet to follow it, so the trace
                // holds for where the point was.
                let moves = self
                    .references
                    .map(|cp| cp.map_or(Vec3::ZERO, |c| at.points.displacement(c)));
                *cache = Some(GroundSample {
                    anchors: [anchors[0] - moves[0], anchors[1] - moves[1]],
                    direction,
                    trace,
                    height,
                });
            }
            trace
        };
        let (point, normal) = match trace {
            Trace::Unavailable => return Projection::Missing,
            Trace::Miss => match self.miss {
                TraceMiss::Kill => return Projection::Kill,
                TraceMiss::Nothing => return Projection::Keep,
                TraceMiss::TraceEnd => (end, -direction),
            },
            Trace::Hit { position, normal } | Trace::Beside { position, normal }
                if !position.is_finite() || !normal.is_normalized() =>
            {
                return Projection::Missing;
            }
            // Only ground past the end is out of reach. Whatever starts under it comes up to it.
            Trace::Beside { position, normal } => match self.miss {
                TraceMiss::Kill if (position - end).dot(direction) > 0. => return Projection::Kill,
                TraceMiss::Nothing if (position - end).dot(direction) > 0. => {
                    return Projection::Keep;
                }
                _ => (position, normal),
            },
            Trace::Hit { position, normal } => (position, normal),
        };
        let radius = at.current.radius;
        let scale = if self.scale_by_radius { radius } else { 1. };
        let offset = self.offset.eval(at, rng) * scale + self.radius_offset * radius + height;
        let axis = if self.leans { normal } else { -direction };
        Projection::Place(point + axis * offset, self.set_normal.then_some(normal))
    }
}

#[derive(serde::Serialize, Clone, Debug)]
pub struct Collision {
    radius: ScalarInput,
    bounce: ScalarInput,
    slide: ScalarInput,
    /// How far the way it bounces is turned at random.
    turn: ScalarInput,
    /// Where one that comes off slower than a speed is held, and that speed. Below 0 all are.
    stick: Option<(VectorField, ScalarInput)>,
    minimum: f32,
    /// It bounces the faster the faster it came. Otherwise it does by the amount alone, as far in
    /// every step.
    keeps_pace: bool,
    kill: bool,
    bounce_killed: bool,
    set_normal: bool,
}

impl Collision {
    fn apply(
        &self,
        particle: &mut ParticleStep<'_>,
        at: &crate::scalar::ScalarContext<'_>,
        rng: &mut SplitMix64,
    ) {
        if self.is_held(particle) {
            return;
        }
        let i = particle.index;
        let pool = &mut particle.pool;
        let start = pool.prev_pos[i];
        let delta = pool.pos[i] - start;
        let Some(direction) = delta.try_normalize() else {
            return;
        };
        let reach = 0.5 * pool.radius[i] * self.radius.eval(at, rng).max(0.);
        let result = at.points.terrain().map_or(Trace::Unavailable, |terrain| {
            terrain.trace(start, pool.pos[i] + reach * direction)
        });
        let (point, normal) = match result {
            Trace::Miss | Trace::Beside { .. } => return,
            Trace::Hit { position, normal } if position.is_finite() && normal.is_normalized() => {
                (position, normal)
            }
            _ => {
                pool.missing_input[i] = true;
                return;
            }
        };
        pool.pos[i] = point + normal * reach;
        if self.set_normal {
            pool.normal[i] = normal;
        }
        let kills = self.kill || pool.vel[i].length() < self.minimum;
        pool.dead[i] |= kills;
        if !kills || self.bounce_killed {
            self.come_off(particle, delta, normal, at, rng);
        }
        self.tell(particle, kills);
    }

    /// Keeps a particle where it has stuck.
    fn is_held(&self, particle: &mut ParticleStep<'_>) -> bool {
        let Some((field, _)) = self.stick else {
            return false;
        };
        let place = particle.vector(field);
        let is_held = place != Vec3::ZERO;
        if is_held {
            particle.pool.pos[particle.index] = place;
            particle.pool.prev_pos[particle.index] = place;
            particle.pool.vel[particle.index] = Vec3::ZERO;
        }
        is_held
    }

    /// Lets it go on from the surface: a part of its step mirrored off that, and a part along it.
    fn come_off(
        &self,
        particle: &mut ParticleStep<'_>,
        delta: Vec3,
        normal: Vec3,
        at: &crate::scalar::ScalarContext<'_>,
        rng: &mut SplitMix64,
    ) {
        let i = particle.index;
        let step = particle.pool.step_time[i];
        if step <= 0. {
            return;
        }
        let (bounce, slide) = (self.bounce.eval(at, rng), self.slide.eval(at, rng));
        let turn = self.turn.eval(at, rng);
        let mut way = normalize(delta - normal * (2. * delta.dot(normal)));
        if turn > 0. {
            let mut fresh = SplitMix64::new(rng.next() ^ u64::from(at.age.to_bits()));
            way = normalize(way + crate::ops::sample_in_ball(&mut fresh) * turn);
        }
        if self.keeps_pace {
            way *= delta.length();
        }
        let along = delta - normal * delta.dot(normal);
        let next = way * bounce + along * slide;
        particle.pool.vel[i] = next / step;
        if let Some((field, stop)) = &self.stick {
            let stop = stop.eval(at, rng);
            if stop < 0. || next.length() < stop * step {
                particle.set_vector(*field, particle.pool.pos[i]);
            }
        }
    }

    fn tell(&self, particle: &mut ParticleStep<'_>, kills: bool) {
        let (i, pool) = (particle.index, &mut particle.pool);
        pool.tell(ParticleEvent::Collision, i);
        if !std::mem::replace(&mut pool.has_collided[i], true) {
            pool.tell(ParticleEvent::FirstCollision, i);
        }
        if kills {
            pool.tell(ParticleEvent::KilledOnCollision, i);
        }
    }
}
