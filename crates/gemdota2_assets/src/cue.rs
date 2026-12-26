//! What starts the particle systems of a match, and where their control points are.
use crate::{
    Error, Result,
    wire::{tags, wire, wire_enum},
};

/// Most control points a system has.
pub const MAX_CONTROL_POINTS: u8 = 64;

tags! {
    // A fact of the match that has particle systems of its own.
    pub enum Trigger {
        // A unit begins the cast point of an ability.
        Windup = 0,
        // An ability or an item takes effect.
        Cast = 1,
        // A unit begins to channel an ability.
        Channel = 2,
        // A unit has a modifier.
        Effect = 3,
        // A unit has lost a modifier.
        EffectEnd = 4,
        // An ability or an item does damage.
        Hit = 5,
        // A missile of an ability or an item flies straight on.
        Flight = 6,
        // A missile of an ability or an item homes on its target.
        Homing = 7,
        // A unit of some kind stands in the world.
        Unit = 8,
        // A unit channels an ability no more.
        ChannelEnd = 9,
        // An ability covers some ground, wherever it was aimed.
        Ground = 10,
        // A unit that has it lands a blow of its own.
        Blow = 11,
        // An attack that carries an ability flies at its target.
        Orb = 12,
        // What an ability has laid blows up.
        Blast = 13,
        // The next blow of a unit has an ability to go with it.
        Ready = 14,
        // An ability stops covering some ground.
        GroundEnd = 15,
        // A player bought or received an item.
        Bought = 16,
    }
}

tags! {
    pub enum Who {
        // Whose ability or item it is.
        Caster = 0,
        // What it is aimed at, or what it hits.
        Target = 1,
        // Who has the modifier, or the unit itself.
        Bearer = 2,
        // Where it is aimed at on the ground.
        Point = 3,
        // Whom the same caster has bound to the bearer.
        Partner = 4,
        // What it struck before it leapt on to the target, or the caster.
        Previous = 5,
        // Each of those a blow struck besides its target, one to a point.
        Struck = 6,
        // A live unit summoned by the caster for this ability.
        Summon = 7,
    }
}

tags! {
    // Which units that have a modifier have a system of it.
    pub enum Bearers {
        All = 0,
        // Only who the modifier comes from.
        Caster = 1,
        // Everyone but who it comes from.
        Others = 2,
        // Those against who it comes from.
        Foes = 3,
        // Those on the half of the map that is Radiant's, or Dire's.
        OnRadiantGround = 4,
        OnDireGround = 5,
        // Those on the side of who it comes from.
        Friends = 6,
        // Only what a hero itself does, or only what a copy of one does.
        Originals = 7,
        Copies = 8,
        // Only what it leaps to from another one.
        Leaps = 9,
        // Only whom it was aimed at, and not whom it went on to from there.
        Aimed = 10,
    }
}

/// A number an effect is made with.
#[derive(Clone, Debug, PartialEq)]
pub enum Amount {
    Number(f32),
    /// The value of the ability that has this name, at the level it was cast with.
    Value(String),
    /// How long the modifier lasts, in seconds.
    Duration,
    /// How often one value goes into another, as how long a way takes at some speed.
    Quotient(Quotient),
    /// How many a blow struck besides its target.
    Struck,
    /// One while the caster lacks no health, and otherwise zero.
    Unhurt,
    /// How many of the modifier the bearer has.
    Stacks,
    /// From one corner of the box around the bearer's model to the opposite one.
    Size,
    /// A value of the ability multiplied by a constant factor (e.g. half-width or negated).
    Scaled(Scaled),
    /// Sum of two or more non-recursive terms (e.g. landing delay plus roll duration).
    Sum(Vec<Term>),
}
wire_enum!(Amount {
    0 => Number(value),
    1 => Value(name),
    2 => Duration,
    3 => Quotient(quotient),
    4 => Struck,
    5 => Unhurt,
    6 => Stacks,
    7 => Size,
    8 => Scaled(scaled),
    9 => Sum(parts),
});

/// One non-recursive addend inside [`Amount::Sum`].
#[derive(Clone, Debug, PartialEq)]
pub enum Term {
    Number(f32),
    Value(String),
    Quotient(Quotient),
    Scaled(Scaled),
}
wire_enum!(Term {
    0 => Number(value),
    1 => Value(name),
    2 => Quotient(quotient),
    3 => Scaled(scaled),
});

/// A value of the ability scaled by a constant factor.
#[derive(Clone, Debug, PartialEq)]
pub struct Scaled {
    pub name: String,
    pub factor: f32,
}
wire!(Scaled { name, factor });

/// Two values of the ability by their names.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Quotient {
    pub of: String,
    pub by: String,
}
wire!(Quotient { of, by });

/// Where on a unit something is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Spot {
    Origin,
    Overhead,
    /// An attachment of its model.
    Attachment(String),
}
wire_enum!(Spot {
    0 => Origin,
    1 => Overhead,
    2 => Attachment(name),
});

/// A place on a unit.
#[derive(Clone, Debug, PartialEq)]
pub struct Place {
    pub who: Who,
    pub spot: Spot,
    /// It moves on with its unit. One that does not is where that was before the fact.
    pub follows: bool,
    /// How far above it.
    pub lift: f32,
}
wire!(Place {
    who,
    spot,
    follows,
    lift
});

/// A place in front of the caster, or offset from the aimed point across the cast axis.
#[derive(Clone, Debug, PartialEq)]
pub struct Ahead {
    /// Anchor at the aimed ground point rather than the caster.
    pub from_point: bool,
    pub distance: Amount,
    /// How far to the left of the cast direction.
    pub aside: Amount,
    pub lift: f32,
}
wire!(Ahead {
    from_point,
    distance,
    aside,
    lift
});

/// A point orbiting around the aimed ground point, or around the bearer when no ground point
/// is set (for unit-attached orbital modifiers).
///
/// Supports optional angular acceleration (`speed` toward `max_speed` at `accel` rad/s^2),
/// counter-clockwise sense (`ccw`), and outward radius expansion over `expand` seconds.
#[derive(Clone, Debug, PartialEq)]
pub struct Orbit {
    pub radius: Amount,
    /// Initial angular speed in radians per second (constant when `accel` is `None`).
    pub speed: Amount,
    /// Optional angular acceleration in radians per second squared toward `max_speed`.
    pub accel: Option<Amount>,
    /// Optional maximum angular speed in radians per second (used with `accel`).
    pub max_speed: Option<Amount>,
    /// Counter-clockwise when true; clockwise when false.
    pub ccw: bool,
    /// Optional outward expansion duration in seconds from radius 0 to `radius`.
    pub expand: Option<Amount>,
    /// How many evenly spaced orbiting instances to spawn.
    pub count: Amount,
    pub lift: f32,
}
wire!(Orbit {
    radius,
    speed,
    accel,
    max_speed,
    ccw,
    expand,
    count,
    lift
});

/// What a system reads of a control point that is no place.
#[derive(Clone, Debug, PartialEq)]
pub struct Numbers {
    pub x: Amount,
    pub y: Amount,
    pub z: Amount,
}
wire!(Numbers { x, y, z });

/// What a control point is given.
#[derive(Clone, Debug, PartialEq)]
pub enum Source {
    Place(Place),
    Ahead(Ahead),
    /// The way the caster faces, one unit long.
    Facing,
    Numbers(Numbers),
    /// How fast and which way something flies that the caster has let go: that fast to where it is
    /// aimed, or where the caster faces.
    Velocity(Amount),
    /// A point orbiting around the aimed ground point or the bearer unit.
    Orbit(Orbit),
}
wire_enum!(Source {
    0 => Place(place),
    1 => Ahead(ahead),
    2 => Facing,
    3 => Numbers(numbers),
    4 => Velocity(speed),
    5 => Orbit(orbit),
});

#[derive(Clone, Debug, PartialEq)]
pub struct CuePoint {
    pub index: u8,
    pub source: Source,
}
wire!(CuePoint { index, source });

/// When a system stops.
#[derive(Clone, Debug, PartialEq)]
pub enum Until {
    /// It is over by itself.
    Itself,
    /// With the modifier, the cast or the channel that started it.
    Effect,
    /// With what the ability put on the ground, or its duration where nothing tells of that.
    Zone,
    /// With the missile of the ability.
    Flight,
    /// After so many seconds.
    After(Amount),
    /// With the unit.
    Unit,
    /// When what flies that fast from the caster is where it is aimed.
    Arrival(Amount),
}
wire_enum!(Until {
    0 => Itself,
    1 => Effect,
    2 => Zone,
    3 => Flight,
    4 => After(seconds),
    5 => Unit,
    6 => Arrival(speed),
});

/// Periodic re-emission schedule for multi-wave or multi-projectile effects.
#[derive(Clone, Debug, PartialEq)]
pub struct Repeat {
    /// Seconds between consecutive emissions.
    pub every: Amount,
    /// Total number of emissions when bounded, or `None` while the owning cause lasts.
    pub count: Option<Amount>,
}
wire!(Repeat { every, count });

/// Re-emits a cue along any active wall effect owned by the caster for `of`.
#[derive(Clone, Debug, PartialEq)]
pub struct Spread {
    /// Ability key whose active wall effect provides the segment (`CP0`..`CP1`).
    pub of: String,
    /// Spacing in world units between sampled points along the wall.
    pub step: f32,
    /// Only fires when the caster owns Aghanim's Shard.
    pub shard: bool,
}
wire!(Spread { of, step, shard });

/// Fans out one cue instance per visible enemy unit within `radius` of the cast origin
/// (or only the nearest visible enemy when `nearest` is true).
#[derive(Clone, Debug, PartialEq)]
pub struct FanOut {
    pub radius: Amount,
    pub nearest: bool,
}
wire!(FanOut { radius, nearest });

/// How a particle system comes to be in a match.
#[derive(Clone, Debug, PartialEq)]
pub struct Cue {
    pub on: Trigger,
    /// The ability, item, modifier or unit the fact is about, by Dota's name.
    pub subject: String,
    /// The one level of the ability that has this system. None for all of them.
    pub level: Option<u8>,
    pub bearers: Bearers,
    /// How many seconds after the fact.
    pub delay: Option<Amount>,
    pub until: Until,
    /// Nothing of it is left once it has ended, where others fade.
    pub is_cut: bool,
    pub points: Vec<CuePoint>,
    /// What changes once a missile has caught something and turns back.
    pub caught: Vec<CuePoint>,
    /// Optional periodic re-emission schedule.
    pub repeat: Option<Repeat>,
    /// Optional spread along an active wall effect of the caster.
    pub spread: Option<Spread>,
    /// Optional target fan-out across visible enemies within a radius at cast time.
    pub fan_out: Option<FanOut>,
}
wire!(Cue {
    on,
    subject,
    level,
    bearers,
    delay,
    until,
    is_cut,
    points,
    caught,
    repeat,
    spread,
    fan_out
});

impl Cue {
    pub(crate) fn validate(&self) -> Result<()> {
        let points = || self.points.iter().chain(&self.caught);
        if self.subject.is_empty() || points().any(|point| point.index >= MAX_CONTROL_POINTS) {
            return Err(Error::Invalid("effect cue"));
        }
        if let Some(spread) = &self.spread
            && (spread.of.is_empty() || !spread.step.is_finite() || spread.step <= 0.0)
        {
            return Err(Error::Invalid("spread of an effect cue"));
        }
        let points_finite = points().all(CuePoint::is_finite);
        let repeat = self
            .repeat
            .as_ref()
            .into_iter()
            .flat_map(|r| [Some(&r.every), r.count.as_ref()].into_iter().flatten());
        let fan = self.fan_out.as_ref().map(|f| &f.radius);
        let times_finite = [self.delay.as_ref(), self.until.amount(), fan]
            .into_iter()
            .flatten()
            .chain(repeat)
            .all(Amount::is_finite);
        if !points_finite || !times_finite {
            return Err(Error::Invalid("number of an effect cue"));
        }
        Ok(())
    }
}

impl CuePoint {
    fn is_finite(&self) -> bool {
        match &self.source {
            Source::Place(place) => place.lift.is_finite(),
            Source::Ahead(ahead) => {
                ahead.lift.is_finite() && ahead.distance.is_finite() && ahead.aside.is_finite()
            }
            Source::Orbit(orbit) => {
                orbit.lift.is_finite()
                    && orbit.radius.is_finite()
                    && orbit.speed.is_finite()
                    && orbit.accel.as_ref().is_none_or(Amount::is_finite)
                    && orbit.max_speed.as_ref().is_none_or(Amount::is_finite)
                    && orbit.expand.as_ref().is_none_or(Amount::is_finite)
                    && orbit.count.is_finite()
            }
            Source::Facing => true,
            Source::Numbers(Numbers { x, y, z }) => x.is_finite() && y.is_finite() && z.is_finite(),
            Source::Velocity(speed) => speed.is_finite(),
        }
    }
}

impl Until {
    /// How many seconds it is told, or what speed.
    #[must_use]
    pub fn amount(&self) -> Option<&Amount> {
        match self {
            Self::After(amount) | Self::Arrival(amount) => Some(amount),
            _ => None,
        }
    }
}

impl Term {
    /// Whether every literal float inside this term is finite.
    #[must_use]
    pub fn is_finite(&self) -> bool {
        match self {
            Self::Number(v) => v.is_finite(),
            Self::Scaled(s) => s.factor.is_finite(),
            Self::Value(_) | Self::Quotient(_) => true,
        }
    }
}

impl Amount {
    /// The number itself, for one that needs no ability to tell.
    #[must_use]
    pub fn number(&self) -> Option<f32> {
        match self {
            Self::Number(value) => Some(*value),
            Self::Scaled(scaled) => Some(scaled.factor),
            _ => None,
        }
    }

    /// Whether every literal float inside this amount is finite.
    #[must_use]
    pub fn is_finite(&self) -> bool {
        match self {
            Self::Number(v) => v.is_finite(),
            Self::Scaled(s) => s.factor.is_finite(),
            Self::Sum(parts) => !parts.is_empty() && parts.iter().all(Term::is_finite),
            _ => true,
        }
    }
}
