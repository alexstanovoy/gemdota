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
}
wire_enum!(Amount {
    0 => Number(value),
    1 => Value(name),
    2 => Duration,
    3 => Quotient(quotient),
});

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

/// A place in front of the caster.
#[derive(Clone, Debug, PartialEq)]
pub struct Ahead {
    pub distance: Amount,
    /// How far to the left of that.
    pub aside: f32,
    pub lift: f32,
}
wire!(Ahead {
    distance,
    aside,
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
}
wire_enum!(Source {
    0 => Place(place),
    1 => Ahead(ahead),
    2 => Facing,
    3 => Numbers(numbers),
    4 => Velocity(speed),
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
    pub points: Vec<CuePoint>,
    /// What changes once a missile has caught something and turns back.
    pub caught: Vec<CuePoint>,
}
wire!(Cue {
    on,
    subject,
    level,
    bearers,
    delay,
    until,
    points,
    caught
});

impl Cue {
    pub(crate) fn validate(&self) -> Result<()> {
        let points = || self.points.iter().chain(&self.caught);
        if self.subject.is_empty() || points().any(|point| point.index >= MAX_CONTROL_POINTS) {
            return Err(Error::Invalid("effect cue"));
        }
        let numbers = points().flat_map(CuePoint::numbers);
        let times = [self.delay.as_ref(), self.until.amount()];
        let times = times.into_iter().flatten().filter_map(Amount::number);
        if !numbers.chain(times).all(f32::is_finite) {
            return Err(Error::Invalid("number of an effect cue"));
        }
        Ok(())
    }
}

impl CuePoint {
    fn numbers(&self) -> impl Iterator<Item = f32> {
        let number = Amount::number;
        let said = match &self.source {
            Source::Place(place) => [Some(place.lift), None, None],
            Source::Ahead(ahead) => [Some(ahead.lift), number(&ahead.distance), Some(ahead.aside)],
            Source::Facing => [None; 3],
            Source::Numbers(Numbers { x, y, z }) => [x, y, z].map(number),
            Source::Velocity(speed) => [number(speed), None, None],
        };
        said.into_iter().flatten()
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

impl Amount {
    /// The number itself, for one that needs no ability to tell.
    #[must_use]
    pub fn number(&self) -> Option<f32> {
        match self {
            Self::Number(value) => Some(*value),
            _ => None,
        }
    }
}
