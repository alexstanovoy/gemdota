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
        // An item that a unit has goes off by itself.
        Proc = 17,
        // An ability or an item gives a unit health or mana.
        Heal = 18,
        // A unit of some kind dies.
        Death = 19,
        // A unit of some kind comes into the world, for the first time or once more.
        Spawn = 20,
        // A unit that has an ability or a modifier kills another one.
        Kill = 21,
        // A unit has more of a modifier than before.
        Stack = 22,
        // A unit that has a modifier is damaged.
        Struck = 23,
        // A unit has an item at hand that works.
        Carried = 24,
        // A unit that has an ability lands a critical strike that is of no item.
        Crit = 25,
        // Somebody is paid for a unit that fell, beside the bounty on it.
        Bonus = 26,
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
        // Whom the caster aimed it at, for what others wear of it.
        Aimed = 8,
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
        // Only what is built, or only what is not.
        Buildings = 11,
        Units = 12,
        // Only heroes, or only what is none.
        Heroes = 13,
        NotHeroes = 14,
        // Only the creeps of a lane, or only what is none.
        LaneCreeps = 15,
        NotLaneCreeps = 16,
        // Only a channel that nothing cut short, or only one that something did.
        Whole = 17,
        Broken = 18,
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
    /// The tens and the ones of [`Self::Stacks`], for systems that write a number digit by digit.
    StackTens,
    StackOnes,
    /// One while the bearer has more of the modifier than this, and otherwise zero.
    StacksOver(u8),
    /// The whole seconds until the modifier is over, of the time left to the nearest half of one.
    Countdown,
    /// The digit for the half that is left beside them, as the sheets of numbers have it: the
    /// eighth of them has a half on it, and the first none.
    CountdownHalf,
    /// How many digits the two are together.
    CountdownDigits,
    /// How much of the modifier's time is left, from this to zero.
    Remaining(f32),
    /// Half of [`Self::Size`], which is how far the game has a model reach.
    HalfSize,
    /// One value times another, as how long so many pulses take.
    Product(Product),
    /// How many more of the modifier the bearer has than before, and so many on top of them, as the
    /// sheets of numbers have those with a sign.
    Gained(u8),
    /// How much gold somebody is paid.
    Paid,
    /// How many signs that is, with the one before its digits.
    PaidSigns,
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
    10 => StackTens,
    11 => StackOnes,
    12 => StacksOver(count),
    13 => Countdown,
    14 => CountdownHalf,
    15 => CountdownDigits,
    16 => Remaining(whole),
    17 => HalfSize,
    18 => Product(product),
    19 => Gained(on_top),
    20 => Paid,
    21 => PaidSigns,
});

impl Amount {
    /// Whether it changes while what it is told of goes on.
    #[must_use]
    pub fn is_live(&self) -> bool {
        self.is_of_time()
            || matches!(
                self,
                Self::Unhurt
                    | Self::Stacks
                    | Self::StackTens
                    | Self::StackOnes
                    | Self::StacksOver(_)
            )
    }

    /// Whether it is told of the time of a modifier, which nothing else has.
    #[must_use]
    pub fn is_of_time(&self) -> bool {
        matches!(
            self,
            Self::Countdown | Self::CountdownHalf | Self::CountdownDigits | Self::Remaining(_)
        )
    }
}

/// One non-recursive addend inside [`Amount::Sum`].
#[derive(Clone, Debug, PartialEq)]
pub enum Term {
    Number(f32),
    Value(String),
    Quotient(Quotient),
    Scaled(Scaled),
    Product(Product),
}
wire_enum!(Term {
    0 => Number(value),
    1 => Value(name),
    2 => Quotient(quotient),
    3 => Scaled(scaled),
    4 => Product(product),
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

/// Two values of the ability by their names.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Product {
    pub of: String,
    pub by: String,
}
wire!(Product { of, by });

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

/// How fast something flies and how far above the ground.
#[derive(Clone, Debug, PartialEq)]
pub struct Flown {
    pub speed: Amount,
    pub lift: f32,
}
wire!(Flown { speed, lift });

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
    /// Where something is that the caster has let go and that flies that fast to where it is aimed,
    /// for a system that does not move by itself.
    Flown(Flown),
}
wire_enum!(Source {
    0 => Place(place),
    1 => Ahead(ahead),
    2 => Facing,
    3 => Numbers(numbers),
    4 => Velocity(speed),
    5 => Orbit(orbit),
    6 => Flown(flown),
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

/// What an ability has to have, or to lack, for a system of it.
#[derive(Clone, Debug, PartialEq)]
pub struct Given {
    /// The value of the ability that is above zero where it has it.
    pub name: String,
    /// Or only where it has not.
    pub is_had: bool,
}
wire!(Given { name, is_had });

/// Where a blow comes from: so many degrees away from the way that the bearer faces, to either side.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Sector {
    pub from: f32,
    pub to: f32,
}
wire!(Sector { from, to });

impl Sector {
    /// Whether something so many degrees away is in it.
    #[must_use]
    pub fn holds(self, degrees: f32) -> bool {
        degrees >= self.from && (degrees < self.to || self.to >= 180.0)
    }

    fn is_valid(self) -> bool {
        self.from >= 0.0 && self.from < self.to && self.to <= 180.0
    }
}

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
    /// Only for blows that come from there.
    pub sector: Option<Sector>,
    /// Only where the ability has something, as an upgrade gives it.
    pub given: Option<Given>,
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
    fan_out,
    sector,
    given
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
        if self.sector.is_some_and(|sector| !sector.is_valid()) {
            return Err(Error::Invalid("sector of an effect cue"));
        }
        if self
            .given
            .as_ref()
            .is_some_and(|given| given.name.is_empty())
        {
            return Err(Error::Invalid("condition of an effect cue"));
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
            Source::Flown(flown) => flown.lift.is_finite() && flown.speed.is_finite(),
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
            Self::Value(_) | Self::Quotient(_) | Self::Product(_) => true,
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
            Self::Number(v) | Self::Remaining(v) => v.is_finite(),
            Self::Scaled(s) => s.factor.is_finite(),
            Self::Sum(parts) => !parts.is_empty() && parts.iter().all(Term::is_finite),
            _ => true,
        }
    }
}

/// One parsed row of `effects.tsv`: the owning ability/item, particle system path, and [`Cue`].
#[derive(Clone, Debug, PartialEq)]
pub struct CueRow {
    /// The ability or item whose doing it is, or the unit that alone has it. Empty for what no
    /// single one does.
    pub ability: String,
    pub system: String,
    pub cue: Cue,
}

/// Parses one 7-column row of `effects.tsv` into a typed [`CueRow`].
#[must_use]
pub fn parse_cue_row(fields: &[&str]) -> Option<CueRow> {
    let &[on, subject, ability, system, until, said, _seen] = fields else {
        return None;
    };
    let mut words = until.split(' ');
    let until = parse_until(words.next()?)?;
    let end = parse_end(words)?;
    let (said, caught) = said.split_once(" | ").unwrap_or((said, "-"));
    Some(CueRow {
        ability: if ability == "-" { "" } else { ability }.to_owned(),
        system: system.to_owned(),
        cue: Cue {
            on: parse_trigger(on)?,
            subject: subject.to_owned(),
            level: end.level,
            bearers: end.bearers,
            delay: end.delay,
            until,
            is_cut: end.is_cut,
            points: parse_points(said)?,
            caught: parse_points(caught)?,
            repeat: end.repeat,
            spread: end.spread,
            fan_out: end.fan_out,
            sector: end.sector,
            given: end.given,
        },
    })
}

/// What the words after the first one of the end tell.
struct End {
    level: Option<u8>,
    bearers: Bearers,
    delay: Option<Amount>,
    is_cut: bool,
    repeat: Option<Repeat>,
    spread: Option<Spread>,
    fan_out: Option<FanOut>,
    sector: Option<Sector>,
    given: Option<Given>,
}

fn parse_end<'a>(words: impl Iterator<Item = &'a str>) -> Option<End> {
    let mut end = End {
        level: None,
        bearers: Bearers::All,
        delay: None,
        is_cut: false,
        repeat: None,
        spread: None,
        fan_out: None,
        sector: None,
        given: None,
    };
    let mut spread_shard = false;
    for word in words {
        match word.split_once(':').unwrap_or((word, "")) {
            ("level", number) => end.level = Some(number.parse().ok()?),
            ("delay", seconds) => end.delay = Some(parse_amount(seconds)?),
            ("every", spec) => end.repeat = Some(parse_repeat(spec)?),
            ("along", spec) => end.spread = Some(parse_spread(spec)?),
            (foes @ ("foes_in" | "nearest_foe"), radius) => {
                end.fan_out = Some(FanOut {
                    radius: parse_amount(radius)?,
                    nearest: foes == "nearest_foe",
                });
            }
            ("from", degrees) => end.sector = Some(parse_sector(degrees)?),
            (given @ ("given" | "lacking"), value) => {
                let name = value.strip_prefix('$').filter(|name| !name.is_empty())?;
                end.given = Some(Given {
                    name: name.to_owned(),
                    is_had: given == "given",
                });
            }
            ("shard", "") => spread_shard = true,
            ("cut", "") => end.is_cut = true,
            _ => end.bearers = parse_bearers(word)?,
        }
    }
    if spread_shard {
        end.spread.as_mut()?.shard = true;
    }
    Some(end)
}

fn parse_repeat(spec: &str) -> Option<Repeat> {
    let (every, count) = match spec.split_once('*') {
        Some((every, count)) => (every, Some(parse_amount(count)?)),
        None => (spec, None),
    };
    let every = parse_amount(every)?;
    Some(Repeat { every, count })
}

fn parse_sector(degrees: &str) -> Option<Sector> {
    let (from, to) = degrees.split_once("..")?;
    let (from, to) = (from.parse().ok()?, to.parse().ok()?);
    Some(Sector { from, to }).filter(|sector| sector.is_valid())
}

fn parse_spread(spec: &str) -> Option<Spread> {
    let (of, step) = spec.split_once(':')?;
    let step: f32 = step.parse().ok()?;
    if of.is_empty() || !step.is_finite() || step <= 0.0 {
        return None;
    }
    Some(Spread {
        of: of.to_owned(),
        step,
        shard: false,
    })
}

fn parse_bearers(word: &str) -> Option<Bearers> {
    Some(match word {
        "own" => Bearers::Caster,
        "others" => Bearers::Others,
        "foes" => Bearers::Foes,
        "friends" => Bearers::Friends,
        "originals" => Bearers::Originals,
        "copies" => Bearers::Copies,
        "leaps" => Bearers::Leaps,
        "aimed" => Bearers::Aimed,
        "buildings" => Bearers::Buildings,
        "units" => Bearers::Units,
        "heroes" => Bearers::Heroes,
        "not_heroes" => Bearers::NotHeroes,
        "lane_creeps" => Bearers::LaneCreeps,
        "not_lane_creeps" => Bearers::NotLaneCreeps,
        "whole" => Bearers::Whole,
        "broken" => Bearers::Broken,
        "radiant_ground" => Bearers::OnRadiantGround,
        "dire_ground" => Bearers::OnDireGround,
        _ => return None,
    })
}

fn parse_trigger(name: &str) -> Option<Trigger> {
    Some(match name {
        "windup" => Trigger::Windup,
        "cast" => Trigger::Cast,
        "channel" => Trigger::Channel,
        "effect" => Trigger::Effect,
        "effect_end" => Trigger::EffectEnd,
        "hit" => Trigger::Hit,
        "flight" => Trigger::Flight,
        "homing" => Trigger::Homing,
        "unit" => Trigger::Unit,
        "channel_end" => Trigger::ChannelEnd,
        "ground" => Trigger::Ground,
        "ground_end" => Trigger::GroundEnd,
        "blow" => Trigger::Blow,
        "orb" => Trigger::Orb,
        "blast" => Trigger::Blast,
        "ready" => Trigger::Ready,
        "bought" => Trigger::Bought,
        "proc" => Trigger::Proc,
        "heal" => Trigger::Heal,
        "death" => Trigger::Death,
        "spawn" => Trigger::Spawn,
        "kill" => Trigger::Kill,
        "stack" => Trigger::Stack,
        "struck" => Trigger::Struck,
        "carried" => Trigger::Carried,
        "crit" => Trigger::Crit,
        "bonus" => Trigger::Bonus,
        _ => return None,
    })
}

fn parse_until(name: &str) -> Option<Until> {
    if let Some(speed) = name.strip_prefix("there:") {
        return Some(Until::Arrival(parse_amount(speed)?));
    }
    Some(match name {
        "out" => Until::Itself,
        "effect" => Until::Effect,
        "zone" => Until::Zone,
        "flight" => Until::Flight,
        "unit" => Until::Unit,
        _ => Until::After(parse_amount(name.strip_prefix("after:")?)?),
    })
}

/// More than any place, distance or count is. A number beyond it was read from something else.
const LARGEST: f32 = 100_000.0;

fn parse_amount(text: &str) -> Option<Amount> {
    if let Some(on_top) = text.strip_prefix("$gained+") {
        return Some(Amount::Gained(on_top.parse().ok()?));
    }
    if text.contains('+') {
        let parts: Option<Vec<Term>> = text
            .split('+')
            .map(|piece| match parse_single_amount(piece)? {
                Amount::Number(v) => Some(Term::Number(v)),
                Amount::Value(n) => Some(Term::Value(n)),
                Amount::Quotient(q) => Some(Term::Quotient(q)),
                Amount::Scaled(s) => Some(Term::Scaled(s)),
                Amount::Product(product) => Some(Term::Product(product)),
                _ => None,
            })
            .collect();
        let parts = parts?;
        if parts.len() >= 2 {
            return Some(Amount::Sum(parts));
        }
    }
    parse_single_amount(text)
}

/// What a modifier tells of itself while it lasts.
fn parse_live(name: &str) -> Option<Amount> {
    if let Some(count) = name.strip_prefix("stacks>") {
        return Some(Amount::StacksOver(count.parse().ok()?));
    }
    let (name, whole) = name.split_once('*').unwrap_or((name, "1"));
    let whole = whole.parse().ok();
    let whole = whole.filter(|whole: &f32| whole.abs() <= LARGEST)?;
    let share = match name {
        "remaining" => Amount::Remaining(whole),
        _ if whole != 1.0 => return None,
        "stacks" => Amount::Stacks,
        "gained" => Amount::Gained(0),
        "paid" => Amount::Paid,
        "paid_signs" => Amount::PaidSigns,
        "stacks_tens" => Amount::StackTens,
        "stacks_ones" => Amount::StackOnes,
        "countdown" => Amount::Countdown,
        "countdown_half" => Amount::CountdownHalf,
        "countdown_digits" => Amount::CountdownDigits,
        _ => return None,
    };
    Some(share)
}

fn parse_single_amount(text: &str) -> Option<Amount> {
    if let Some(live) = text.strip_prefix('$').and_then(parse_live) {
        return Some(live);
    }
    if let Some((of, by)) = text.split_once('*') {
        let name = |text: &str| text.strip_prefix('$').map(str::to_owned);
        let (of, by) = (name(of)?, name(by)?);
        return Some(Amount::Product(Product { of, by }));
    }
    if let Some((of, by)) = text.split_once('/') {
        let (sign, of) = match of.strip_prefix('-') {
            Some(rest) => (-1.0_f32, rest),
            None => (1.0_f32, of),
        };
        let of_name = of.strip_prefix('$')?.to_owned();
        if let Some(by_name) = by.strip_prefix('$') {
            if sign < 0.0 {
                return None;
            }
            return Some(Amount::Quotient(Quotient {
                of: of_name,
                by: by_name.to_owned(),
            }));
        }
        let divisor: f32 = by.parse().ok()?;
        if !divisor.is_finite() || divisor == 0.0 || divisor.abs() > LARGEST {
            return None;
        }
        return Some(Amount::Scaled(Scaled {
            name: of_name,
            factor: divisor.recip().copysign(sign),
        }));
    }
    if let Some(name) = text.strip_prefix("-$") {
        if name.is_empty() {
            return None;
        }
        return Some(Amount::Scaled(Scaled {
            name: name.to_owned(),
            factor: -1.0,
        }));
    }
    Some(match text.strip_prefix('$') {
        Some("duration") => Amount::Duration,
        Some("struck") => Amount::Struck,
        Some("unhurt") => Amount::Unhurt,
        Some("size") => Amount::Size,
        Some("half_size") => Amount::HalfSize,
        Some(name) => Amount::Value(name.to_owned()),
        None => {
            let number: f32 = text.parse().ok()?;
            Amount::Number((number.abs() <= LARGEST).then_some(number)?)
        }
    })
}

fn parse_points(text: &str) -> Option<Vec<CuePoint>> {
    let words = text.split(' ').filter(|word| *word != "-");
    let mut points = Vec::new();
    for word in words {
        let (index, said) = word.split_once('=')?;
        let index = index.trim_end_matches('?');
        let (first, last) = index.split_once("..").unwrap_or((index, index));
        let source = parse_source(said)?;
        points.extend(
            (first.parse::<u8>().ok()?..=last.parse().ok()?).map(|index| CuePoint {
                index,
                source: source.clone(),
            }),
        );
    }
    Some(points)
}

fn flip_sign(value: f32) -> f32 {
    if value.is_sign_negative() {
        value.abs()
    } else {
        value.copysign(-1.0)
    }
}

fn negate_amount(value: Amount) -> Option<Amount> {
    Some(match value {
        Amount::Number(n) => Amount::Number(flip_sign(n)),
        Amount::Value(name) => Amount::Scaled(Scaled { name, factor: -1.0 }),
        Amount::Scaled(Scaled { name, factor }) => Amount::Scaled(Scaled {
            name,
            factor: flip_sign(factor),
        }),
        _ => return None,
    })
}

fn parse_ahead(from: &str, spec: &str, lift: f32) -> Option<Ahead> {
    let (distance, aside) = match from {
        "across" => ("0", spec),
        _ => spec.split_once(':').unwrap_or((spec, "0")),
    };
    let distance = parse_amount(distance)?;
    let (from_point, distance) = match from {
        "ahead" => (false, distance),
        "ahead_point" | "across" => (true, distance),
        "toward_caster" => (true, negate_amount(distance)?),
        _ => return None,
    };
    Some(Ahead {
        from_point,
        distance,
        aside: parse_amount(aside)?,
        lift,
    })
}

fn parse_orbit(spec: &str, lift: f32) -> Option<Orbit> {
    let (ccw, spec) = match spec.strip_prefix("ccw:") {
        Some(rest) => (true, rest),
        None => (false, spec),
    };
    let parts: Vec<&str> = spec.split(':').collect();
    let &[radius_spec, speed_spec, count] = parts.as_slice() else {
        return None;
    };
    let (radius, expand) = match radius_spec.split_once('~') {
        Some((r, e)) => (parse_amount(r)?, Some(parse_amount(e)?)),
        None => (parse_amount(radius_spec)?, None),
    };
    let (speed, max_speed, accel) = match speed_spec.split_once("..") {
        Some((v0, rest)) => {
            let (vmax, a) = rest.split_once('@')?;
            (
                parse_amount(v0)?,
                Some(parse_amount(vmax)?),
                Some(parse_amount(a)?),
            )
        }
        None => (parse_amount(speed_spec)?, None, None),
    };
    Some(Orbit {
        radius,
        speed,
        accel,
        max_speed,
        ccw,
        expand,
        count: parse_amount(count)?,
        lift,
    })
}

fn parse_source(text: &str) -> Option<Source> {
    if text == "facing" {
        return Some(Source::Facing);
    }
    if let Some(speed) = text.strip_prefix("along:") {
        return Some(Source::Velocity(parse_amount(speed)?));
    }
    let numbers: Vec<&str> = text.split(',').collect();
    if let &[x, y, z] = numbers.as_slice() {
        let (x, y, z) = (parse_amount(x)?, parse_amount(y)?, parse_amount(z)?);
        return Some(Source::Numbers(Numbers { x, y, z }));
    }
    let (place, lift) = match text.split_once('+') {
        Some((place, lift)) => (place, lift.parse().ok()?),
        None => (text, 0.0),
    };
    match place.split_once(':') {
        Some(("flown", speed)) => {
            let speed = parse_amount(speed)?;
            return Some(Source::Flown(Flown { speed, lift }));
        }
        Some(("orbit", spec)) => return Some(Source::Orbit(parse_orbit(spec, lift)?)),
        Some((from, spec)) if from != "still" => {
            return Some(Source::Ahead(parse_ahead(from, spec, lift)?));
        }
        _ => {}
    }
    let (follows, place) = match place.strip_prefix("still:") {
        Some(place) => (false, place),
        None => (true, place),
    };
    let (who, spot) = place.split_once('@').unwrap_or((place, ""));
    let who = match who {
        "caster" => Who::Caster,
        "target" => Who::Target,
        "bearer" => Who::Bearer,
        "point" => Who::Point,
        "partner" => Who::Partner,
        "previous" => Who::Previous,
        "struck" => Who::Struck,
        "summon" => Who::Summon,
        "aimed" => Who::Aimed,
        _ => return None,
    };
    let spot = match spot {
        "" => Spot::Origin,
        "overhead" => Spot::Overhead,
        name => Spot::Attachment(name.to_owned()),
    };
    let place = Place {
        who,
        spot,
        follows,
        lift,
    };
    Some(Source::Place(place))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cue_validate_rejects_non_finite_remaining_amount() {
        let mut cue = parse_cue_row(&[
            "effect",
            "sample_buff",
            "-",
            "particles/a.vpcf",
            "effect",
            "0=bearer 1=$remaining*1,0,0",
            "code",
        ])
        .expect("valid cue row")
        .cue;
        assert!(cue.validate().is_ok());
        for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            cue.points[1].source = Source::Numbers(Numbers {
                x: Amount::Remaining(bad),
                y: Amount::Number(0.0),
                z: Amount::Number(0.0),
            });
            assert!(cue.validate().is_err(), "{bad}");
        }
    }
}
