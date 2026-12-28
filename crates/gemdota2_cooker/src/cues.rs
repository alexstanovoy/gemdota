//! What starts the particle systems of abilities, items and modifiers.
//!
//! The scripts of the game do not say it: its code does. `data/effects_7029.tsv` holds what
//! recordings and the client of build 7029 show, one row for each fact and system.
use crate::{Error, Result};
use gemdota2_assets::{
    Ahead, Amount, Bearers, Cue, CuePoint, FanOut, Numbers, Orbit, Place, Quotient, Repeat, Scaled,
    Source, Spot, Spread, Term, Trigger, Until, Who,
};

const TABLE: &str = include_str!("../data/effects_7029.tsv");

/// One system of an ability or an item.
#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    /// The ability or item whose doing it is. Empty for what no single one does.
    pub ability: String,
    pub system: String,
    pub cue: Cue,
}

/// The rows that end by the clock though the simulator has a modifier of their ability, and why.
const MEASURED: &str = include_str!("../data/measured_7029.tsv");

/// Each by what starts it and the name of its system.
fn measured() -> impl Iterator<Item = (&'static str, &'static str)> {
    gemdota2_assets::tsv::rows(MEASURED).filter_map(|row| {
        let [subject, system, _why] = row.exact::<3>()?;
        Some((subject, system))
    })
}

/// Every row of the table.
pub fn rows() -> Result<Vec<Row>> {
    read(TABLE)
}

/// Rejects any `Trigger::Unit` row in `effects_7029.tsv` whose particle system is already
/// supplied by that unit's default wearable so ambient unit FX cannot spawn twice.
pub fn check_no_wearable_duplicates(
    rows: &[Row],
    worn_by_wearables: &std::collections::BTreeSet<(String, String)>,
) -> Result<()> {
    for Row { system, cue, .. } in rows {
        if cue.on == Trigger::Unit
            && worn_by_wearables.contains(&(cue.subject.clone(), system.clone()))
        {
            return Err(Error::CueDuplicateWearable {
                unit: cue.subject.clone(),
                system: system.clone(),
            });
        }
    }
    Ok(())
}

fn read(table: &str) -> Result<Vec<Row>> {
    let mut rows = Vec::new();
    for entry in gemdota2_assets::tsv::rows(table) {
        let parsed = parse_fields(&entry.cols).ok_or_else(|| Error::Cue {
            row: format!("effects_7029.tsv:{}: {}", entry.line, entry.raw),
        })?;
        check_end(&parsed)?;
        check_values(&parsed)?;
        rows.push(parsed);
    }
    Ok(rows)
}

/// What the match tells the end of ends with that, however early it is, and not after the time it
/// takes when nothing cuts it short.
fn check_end(
    Row {
        ability,
        system,
        cue,
    }: &Row,
) -> Result<()> {
    let subject = || cue.subject.clone();
    let times = [cue.until.amount(), cue.delay.as_ref()];
    let waits = |time: &Amount| matches!(time, Amount::Value(name) if name == "AbilityChannelTime");
    if cue.on != Trigger::Channel && times.into_iter().flatten().any(waits) {
        return Err(Error::CueChannel {
            subject: subject(),
            system: system.clone(),
        });
    }
    let Until::After(Amount::Number(seconds)) = cue.until else {
        return Ok(());
    };
    let name = system.rsplit('/').next().unwrap_or(system);
    let name = name.strip_suffix(".vpcf").unwrap_or(name);
    if seconds == 0.0 || measured().any(|own| own == (cue.subject.as_str(), name)) {
        return Ok(());
    }
    match modifier_of(ability) {
        Some(modifier) => Err(Error::CueTime {
            subject: subject(),
            system: system.clone(),
            modifier: modifier.to_owned(),
        }),
        None => Ok(()),
    }
}

/// A name that its ability has no value for would pass for zero, and a system that is told it lasts
/// for no time at all is over as soon as it begins.
fn check_values(
    Row {
        ability,
        system,
        cue,
    }: &Row,
) -> Result<()> {
    // What a modifier is worn for is told by the match.
    let is_worn = matches!(cue.on, Trigger::Effect | Trigger::EffectEnd);
    let is_known = |name: &str| has_value(ability, name);
    let points = cue.points.iter().chain(&cue.caught);
    let said = points.flat_map(|point| match &point.source {
        Source::Numbers(Numbers { x, y, z }) => vec![x, y, z],
        Source::Ahead(ahead) => vec![&ahead.distance, &ahead.aside],
        Source::Orbit(orbit) => [
            Some(&orbit.radius),
            Some(&orbit.speed),
            orbit.accel.as_ref(),
            orbit.max_speed.as_ref(),
            orbit.expand.as_ref(),
            Some(&orbit.count),
        ]
        .into_iter()
        .flatten()
        .collect(),
        Source::Velocity(speed) => vec![speed],
        Source::Place(_) | Source::Facing => Vec::new(),
    });
    let repeat = cue
        .repeat
        .as_ref()
        .into_iter()
        .flat_map(|r| [Some(&r.every), r.count.as_ref()].into_iter().flatten());
    let fan = cue.fan_out.as_ref().map(|f| &f.radius);
    let said = said
        .chain(cue.until.amount())
        .chain(&cue.delay)
        .chain(repeat)
        .chain(fan);
    fn collect_names<'a>(
        amount: &'a Amount,
        is_worn: bool,
        is_known: &impl Fn(&str) -> bool,
        out: &mut Vec<&'a str>,
    ) {
        match amount {
            Amount::Number(_) | Amount::Struck | Amount::Unhurt | Amount::Stacks | Amount::Size => {
            }
            Amount::Duration if is_worn => {}
            Amount::Duration => out.push(
                ["duration", "AbilityDuration"]
                    .into_iter()
                    .find(|name| is_known(name))
                    .unwrap_or("duration"),
            ),
            Amount::Value(name) => out.push(name.as_str()),
            Amount::Quotient(Quotient { of, by }) => {
                out.push(of.as_str());
                out.push(by.as_str());
            }
            Amount::Scaled(Scaled { name, .. }) => out.push(name.as_str()),
            Amount::Sum(parts) => {
                for part in parts {
                    match part {
                        Term::Number(_) => {}
                        Term::Value(name) => out.push(name.as_str()),
                        Term::Quotient(Quotient { of, by }) => {
                            out.push(of.as_str());
                            out.push(by.as_str());
                        }
                        Term::Scaled(Scaled { name, .. }) => out.push(name.as_str()),
                    }
                }
            }
        }
    }
    let mut names = Vec::new();
    for amount in said {
        collect_names(amount, is_worn, &is_known, &mut names);
    }
    match names.into_iter().find(|name| !is_known(name)) {
        Some(value) => Err(Error::CueValue {
            subject: cue.subject.clone(),
            system: system.clone(),
            value: value.to_owned(),
        }),
        None => Ok(()),
    }
}

/// Whether an ability or an item has a value of this name.
fn has_value(of: &str, name: &str) -> bool {
    const OF_EVERY_ABILITY: [&str; 3] =
        ["AbilityCastRange", "AbilityCastPoint", "AbilityChannelTime"];
    if let Some(item) = dotaoss_core::item_by_key(of).and_then(dotaoss_core::item_def) {
        return item.value(name).is_some();
    }
    let data = dotaoss_core::ability_data(of);
    data.is_some_and(|data| OF_EVERY_ABILITY.contains(&name) || data.find(name).is_some())
}

/// A modifier of an ability or an item that the simulator puts on units, by its name.
fn modifier_of(ability: &str) -> Option<&'static str> {
    let own = |modifier: &str| {
        // The first word only says that it is one.
        let (_, of) = modifier.split_once('_')?;
        let of = of.strip_prefix(ability).or_else(|| {
            let item = ability.strip_prefix("item_")?;
            of.strip_prefix(item)
        })?;
        (of.is_empty() || of.starts_with('_')).then_some(())
    };
    let mut known = dotaoss_core::EFFECTS.iter().filter(|known| !known.retired);
    let found = known.find(|known| !ability.is_empty() && own(known.key).is_some());
    found.map(|known| known.key)
}

/// What a unit of this name has about it for as long as it stands.
pub fn worn_by_unit(name: &str, system: &str) -> Row {
    let bearer = Place {
        who: Who::Bearer,
        spot: Spot::Origin,
        follows: true,
        lift: 0.0,
    };
    Row {
        ability: String::new(),
        system: system.to_owned(),
        cue: Cue {
            on: Trigger::Unit,
            subject: name.to_owned(),
            level: None,
            bearers: Bearers::All,
            delay: None,
            until: Until::Unit,
            is_cut: false,
            points: vec![CuePoint {
                index: 0,
                source: Source::Place(bearer),
            }],
            caught: Vec::new(),
            repeat: None,
            spread: None,
            fan_out: None,
        },
    }
}

#[cfg(test)]
fn row(line: &str) -> Option<Row> {
    parse_fields(&gemdota2_assets::tsv::rows(line).next()?.cols)
}

fn parse_fields(fields: &[&str]) -> Option<Row> {
    let &[on, subject, ability, system, until, said, _seen] = fields else {
        return None;
    };
    let mut words = until.split(' ');
    let until = end(words.next()?)?;
    let (mut level, mut delay, mut bearers) = (None, None, Bearers::All);
    let mut is_cut = false;
    let mut repeat = None;
    let mut spread: Option<Spread> = None;
    let mut spread_shard = false;
    let mut fan_out: Option<FanOut> = None;
    for word in words {
        match word.split_once(':').unwrap_or((word, "")) {
            ("level", number) => level = Some(number.parse().ok()?),
            ("delay", seconds) => delay = Some(amount(seconds)?),
            ("every", spec) => {
                let (every, count) = match spec.split_once('*') {
                    Some((every, count)) => (amount(every)?, Some(amount(count)?)),
                    None => (amount(spec)?, None),
                };
                repeat = Some(Repeat { every, count });
            }
            ("along", spec) => {
                let (of, step) = spec.split_once(':')?;
                let step: f32 = step.parse().ok()?;
                if of.is_empty() || !step.is_finite() || step <= 0.0 {
                    return None;
                }
                spread = Some(Spread {
                    of: of.to_owned(),
                    step,
                    shard: false,
                });
            }
            ("foes_in", radius) => {
                fan_out = Some(FanOut {
                    radius: amount(radius)?,
                    nearest: false,
                });
            }
            ("nearest_foe", radius) => {
                fan_out = Some(FanOut {
                    radius: amount(radius)?,
                    nearest: true,
                });
            }
            ("shard", "") => spread_shard = true,
            ("cut", "") => is_cut = true,
            ("own", "") => bearers = Bearers::Caster,
            ("others", "") => bearers = Bearers::Others,
            ("foes", "") => bearers = Bearers::Foes,
            ("friends", "") => bearers = Bearers::Friends,
            ("originals", "") => bearers = Bearers::Originals,
            ("copies", "") => bearers = Bearers::Copies,
            ("leaps", "") => bearers = Bearers::Leaps,
            ("aimed", "") => bearers = Bearers::Aimed,
            ("radiant_ground", "") => bearers = Bearers::OnRadiantGround,
            ("dire_ground", "") => bearers = Bearers::OnDireGround,
            _ => return None,
        }
    }
    if spread_shard {
        let sp = spread.as_mut()?;
        sp.shard = true;
    }
    let (said, caught) = said.split_once(" | ").unwrap_or((said, "-"));
    Some(Row {
        ability: if ability == "-" { "" } else { ability }.to_owned(),
        system: system.to_owned(),
        cue: Cue {
            on: trigger(on)?,
            subject: subject.to_owned(),
            level,
            bearers,
            delay,
            until,
            is_cut,
            points: points(said)?,
            caught: points(caught)?,
            repeat,
            spread,
            fan_out,
        },
    })
}

fn trigger(name: &str) -> Option<Trigger> {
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
        _ => return None,
    })
}

fn end(name: &str) -> Option<Until> {
    if let Some(speed) = name.strip_prefix("there:") {
        return Some(Until::Arrival(amount(speed)?));
    }
    Some(match name {
        "out" => Until::Itself,
        "effect" => Until::Effect,
        "zone" => Until::Zone,
        "flight" => Until::Flight,
        "unit" => Until::Unit,
        _ => Until::After(amount(name.strip_prefix("after:")?)?),
    })
}

/// More than any place, distance or count is. A number beyond it was read from something else.
const LARGEST: f32 = 100_000.0;

/// A number, `$` and the name of a value of the ability, two of those with `/` between them,
/// a scaled/negated `$name/N` or `-$name/N`, or how long the modifier lasts.
fn amount(text: &str) -> Option<Amount> {
    if text.contains('+') {
        let parts: Option<Vec<Term>> = text
            .split('+')
            .map(|piece| match single_amount(piece)? {
                Amount::Number(v) => Some(Term::Number(v)),
                Amount::Value(n) => Some(Term::Value(n)),
                Amount::Quotient(q) => Some(Term::Quotient(q)),
                Amount::Scaled(s) => Some(Term::Scaled(s)),
                _ => None,
            })
            .collect();
        let parts = parts?;
        if parts.len() >= 2 {
            return Some(Amount::Sum(parts));
        }
    }
    single_amount(text)
}

fn single_amount(text: &str) -> Option<Amount> {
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
        Some("stacks") => Amount::Stacks,
        Some("size") => Amount::Size,
        Some(name) => Amount::Value(name.to_owned()),
        None => {
            let number: f32 = text.parse().ok()?;
            Amount::Number((number.abs() <= LARGEST).then_some(number)?)
        }
    })
}

/// `-`, or `index=source` for each control point, or `first..last=source` for several.
fn points(text: &str) -> Option<Vec<CuePoint>> {
    let words = text.split(' ').filter(|word| *word != "-");
    let mut points = Vec::new();
    for word in words {
        let (index, said) = word.split_once('=')?;
        let index = index.trim_end_matches('?');
        let (first, last) = index.split_once("..").unwrap_or((index, index));
        let source = source(said)?;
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

fn source(text: &str) -> Option<Source> {
    if text == "facing" {
        return Some(Source::Facing);
    }
    if let Some(speed) = text.strip_prefix("along:") {
        return Some(Source::Velocity(amount(speed)?));
    }
    let numbers: Vec<&str> = text.split(',').collect();
    if let &[x, y, z] = numbers.as_slice() {
        let (x, y, z) = (amount(x)?, amount(y)?, amount(z)?);
        return Some(Source::Numbers(Numbers { x, y, z }));
    }
    let (place, lift) = match text.split_once('+') {
        Some((place, lift)) => (place, lift.parse().ok()?),
        None => (text, 0.0),
    };
    if let Some(distance) = place.strip_prefix("ahead:") {
        let (distance, aside) = distance.split_once(':').unwrap_or((distance, "0"));
        return Some(Source::Ahead(Ahead {
            from_point: false,
            distance: amount(distance)?,
            aside: amount(aside)?,
            lift,
        }));
    }
    if let Some(distance) = place.strip_prefix("ahead_point:") {
        let (distance, aside) = distance.split_once(':').unwrap_or((distance, "0"));
        return Some(Source::Ahead(Ahead {
            from_point: true,
            distance: amount(distance)?,
            aside: amount(aside)?,
            lift,
        }));
    }
    if let Some(aside) = place.strip_prefix("across:") {
        return Some(Source::Ahead(Ahead {
            from_point: true,
            distance: Amount::Number(0.0),
            aside: amount(aside)?,
            lift,
        }));
    }
    if let Some(distance) = place.strip_prefix("toward_caster:") {
        let (distance, aside) = distance.split_once(':').unwrap_or((distance, "0"));
        return Some(Source::Ahead(Ahead {
            from_point: true,
            distance: negate_amount(amount(distance)?)?,
            aside: amount(aside)?,
            lift,
        }));
    }
    if let Some(spec) = place.strip_prefix("orbit:") {
        let (ccw, spec) = match spec.strip_prefix("ccw:") {
            Some(rest) => (true, rest),
            None => (false, spec),
        };
        let parts: Vec<&str> = spec.split(':').collect();
        let &[radius_spec, speed_spec, count] = parts.as_slice() else {
            return None;
        };
        let (radius, expand) = match radius_spec.split_once('~') {
            Some((r, e)) => (amount(r)?, Some(amount(e)?)),
            None => (amount(radius_spec)?, None),
        };
        let (speed, max_speed, accel) = match speed_spec.split_once("..") {
            Some((v0, rest)) => {
                let (vmax, a) = rest.split_once('@')?;
                (amount(v0)?, Some(amount(vmax)?), Some(amount(a)?))
            }
            None => (amount(speed_spec)?, None, None),
        };
        return Some(Source::Orbit(Orbit {
            radius,
            speed,
            accel,
            max_speed,
            ccw,
            expand,
            count: amount(count)?,
            lift,
        }));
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

    fn at(who: Who, spot: Spot, follows: bool, lift: f32) -> Source {
        Source::Place(Place {
            who,
            spot,
            follows,
            lift,
        })
    }

    #[test]
    fn a_row_says_where_a_hook_goes_and_what_it_does_with_whom_it_caught() {
        let line = "cast\thook\thook\tparticles/hook.vpcf\tflight\t0=caster@attach_hand \
                    1=ahead:$range+96 2=$speed,1300,0 7=still:caster | 1=target@overhead 5=1,0,0\t9";
        let row = row(line).expect("a whole row");
        assert_eq!(row.cue.until, Until::Flight);
        let sources = |points: Vec<CuePoint>| -> Vec<(u8, Source)> {
            let pair = |point: CuePoint| (point.index, point.source);
            points.into_iter().map(pair).collect()
        };
        let value = |name: &str| Amount::Value(name.to_owned());
        let hand = Spot::Attachment("attach_hand".to_owned());
        let numbers = |x, y, z| Source::Numbers(Numbers { x, y, z });
        assert_eq!(
            sources(row.cue.points),
            [
                (0, at(Who::Caster, hand, true, 0.0)),
                (
                    1,
                    Source::Ahead(Ahead {
                        from_point: false,
                        distance: value("range"),
                        aside: Amount::Number(0.0),
                        lift: 96.0,
                    })
                ),
                (
                    2,
                    numbers(value("speed"), Amount::Number(1300.0), Amount::Number(0.0))
                ),
                (7, at(Who::Caster, Spot::Origin, false, 0.0)),
            ]
        );
        let caught = [
            (1, at(Who::Target, Spot::Overhead, true, 0.0)),
            (
                5,
                numbers(
                    Amount::Number(1.0),
                    Amount::Number(0.0),
                    Amount::Number(0.0),
                ),
            ),
        ];
        assert_eq!(sources(row.cue.caught), caught);
    }

    #[test]
    fn a_wall_across_the_way_has_its_ends_to_both_sides() {
        let line =
            "cast\twall\twall\tparticles/wall.vpcf\tzone\t1=ahead:$far:600 2=ahead:71:-153+8\t601";
        let points = row(line).expect("a whole row").cue.points;
        let end = |distance, aside, lift| {
            Source::Ahead(Ahead {
                from_point: false,
                distance,
                aside: Amount::Number(aside),
                lift,
            })
        };
        assert_eq!(
            points[0].source,
            end(Amount::Value("far".to_owned()), 600.0, 0.0)
        );
        assert_eq!(points[1].source, end(Amount::Number(71.0), -153.0, 8.0));
    }

    #[test]
    fn toward_caster_encodes_negative_point_anchored_distance() {
        let line = "cast\tchaos_knight_reality_rift\tchaos_knight_reality_rift\t\
                    particles/rift.vpcf\tafter:$AbilityCastPoint\t\
                    0=still:caster 1=still:target 2=toward_caster:$pull_distance\t48";
        let points = row(line).expect("reality rift row").cue.points;
        assert_eq!(
            points[2].source,
            Source::Ahead(Ahead {
                from_point: true,
                distance: Amount::Scaled(Scaled {
                    name: "pull_distance".to_owned(),
                    factor: -1.0,
                }),
                aside: Amount::Number(0.0),
                lift: 0.0,
            })
        );
    }

    #[test]
    fn a_spell_set_for_later_tells_how_long_it_waits() {
        let line = "cast\tarray\tarray\tparticles/array.vpcf\tout delay:$delay\t0=point\t72";
        let cue = row(line).expect("a whole row").cue;
        assert_eq!(cue.delay, Some(Amount::Value("delay".to_owned())));
        assert_eq!(cue.until, Until::Itself);
    }

    #[test]
    fn what_the_game_takes_away_at_once_is_told_from_what_fades() {
        let is_cut = |end: &str| {
            let line = format!("windup\tspin\tspin\tparticles/spin.vpcf\t{end}\t0=caster\t72");
            row(&line).expect("a whole row").cue.is_cut
        };
        assert_eq!(["effect", "effect cut"].map(is_cut), [false, true]);
    }

    #[test]
    fn a_missile_that_grows_with_its_ability_has_a_system_for_each_level() {
        let line = "flight\trock\trock\tparticles/rock_lvl3.vpcf\tflight level:3\t-\t409";
        let cue = row(line).expect("a whole row").cue;
        assert_eq!((cue.on, cue.level), (Trigger::Flight, Some(3)));
    }

    #[test]
    fn a_modifier_may_look_different_on_whose_ability_it_is() {
        let bearers = |end: &str| {
            let line = format!("effect\trot\trot\tparticles/rot.vpcf\t{end}\t0=bearer\tcode");
            row(&line).expect("a whole row").cue.bearers
        };
        assert_eq!(bearers("effect"), Bearers::All);
        assert_eq!(bearers("effect own"), Bearers::Caster);
        assert_eq!(bearers("effect others"), Bearers::Others);
        assert_eq!(bearers("effect foes level:2"), Bearers::Foes);
    }

    #[test]
    fn a_blow_has_a_point_for_each_it_struck_besides_its_target() {
        let line = "blow\tcleave\tcleave\tparticles/cleave.vpcf\tout\t\
                    0=target 1=$struck,$unhurt,0 2..4=struck@attach_hitloc\tcode";
        let cue = row(line).expect("a whole row").cue;
        assert_eq!(cue.on, Trigger::Blow);
        let numbers = Numbers {
            x: Amount::Struck,
            y: Amount::Unhurt,
            z: Amount::Number(0.0),
        };
        assert_eq!(cue.points[1].source, Source::Numbers(numbers));
        let hit = Spot::Attachment("attach_hitloc".to_owned());
        let struck = at(Who::Struck, hit, true, 0.0);
        let others = cue.points[2..].iter();
        let others: Vec<_> = others.map(|point| (point.index, &point.source)).collect();
        assert_eq!(others, [(2, &struck), (3, &struck), (4, &struck)]);
    }

    #[test]
    fn a_modifier_may_read_how_many_of_it_there_are_and_how_large_its_bearer_is() {
        let line = "effect\tmark\tmark\tparticles/mark.vpcf\teffect\t1=$stacks,1,$size\tcode";
        let cue = row(line).expect("a whole row").cue;
        let numbers = Numbers {
            x: Amount::Stacks,
            y: Amount::Number(1.0),
            z: Amount::Size,
        };
        assert_eq!(cue.points[0].source, Source::Numbers(numbers));
    }

    #[test]
    fn a_link_runs_between_the_bound_and_a_leap_from_whom_it_struck_before() {
        let places = |line: &str| {
            let cue = row(line).expect("a whole row").cue;
            let who = cue.points.into_iter().map(|point| match point.source {
                Source::Place(place) => place.who,
                other => panic!("{other:?} is no place"),
            });
            (cue.bearers, who.collect::<Vec<_>>())
        };
        assert_eq!(
            places("effect\tbond\tbond\tparticles/bond.vpcf\teffect\t0=bearer 1=partner\t1"),
            (Bearers::All, vec![Who::Bearer, Who::Partner])
        );
        assert_eq!(
            places("hit\tarc\tarc\tparticles/arc.vpcf\tout leaps\t0=previous 1=target\t1"),
            (Bearers::Leaps, vec![Who::Previous, Who::Target])
        );
    }

    #[test]
    fn a_row_that_cannot_be_read_is_an_error() {
        for line in [
            "effect\ta\ta\tparticles/a.vpcf\teffect mine\t0=bearer\t1",
            "cast\ta\ta\tparticles/a.vpcf\tout\t0=caster",
            "blink\ta\ta\tparticles/a.vpcf\tout\t0=caster\t1",
            "cast\ta\ta\tparticles/a.vpcf\tsoon\t0=caster\t1",
            "cast\ta\ta\tparticles/a.vpcf\tout\t0=nobody\t1",
            "cast\ta\ta\tparticles/a.vpcf\tout\t0=1,2\t1",
            "cast\ta\ta\tparticles/a.vpcf\tafter:$range/0\t0=caster\t1",
            // The bits of 1.0 taken for a whole number.
            "cast\ta\ta\tparticles/a.vpcf\tout\t0=1.06535e+09,0,0\t1",
        ] {
            assert_eq!(row(line), None, "{line}");
        }
    }

    fn refusal(line: &str) -> String {
        read(line).expect_err("a row to be refused").to_string()
    }

    #[test]
    fn what_a_modifier_tells_the_end_of_does_not_end_by_the_clock() {
        let timed = |subject: &str, end: &str| {
            format!("cast\t{subject}\t{subject}\tparticles/shell.vpcf\t{end}\t0=caster\t26")
        };
        let refused = refusal(&timed("nyx_assassin_burrow", "after:8.5"));
        let modifier = modifier_of("nyx_assassin_burrow").expect("one that hides who is below");
        assert!(
            refused.contains("shell.vpcf of nyx_assassin_burrow") && refused.contains(modifier),
            "{refused}"
        );
        assert!(refusal(&timed("item_smoke_of_deceit", "after:22")).contains("smoke_of_deceit"));
        // The ability itself says how long, it only lets go, or nothing else tells.
        for (subject, end) in [
            ("item_smoke_of_deceit", "after:$duration"),
            ("nyx_assassin_burrow", "after:0"),
            ("item_pogo_stick", "after:0.3"),
        ] {
            assert!(read(&timed(subject, end)).is_ok(), "{subject} {end}");
        }
    }

    #[test]
    fn what_a_channel_starts_does_not_wait_for_as_long_as_it_may_last() {
        for end in ["after:$AbilityChannelTime", "out delay:$AbilityChannelTime"] {
            let line = format!("cast\tbow\tbow\tparticles/bow.vpcf\t{end}\t0=caster\t600");
            assert!(refusal(&line).contains("bow.vpcf of bow waits for a channel"));
        }
    }

    #[test]
    fn a_value_that_a_row_names_is_one_its_ability_has() {
        let zone = |subject: &str, value: &str| {
            let of = format!("cast\t{subject}\t{subject}\tparticles/wall.vpcf");
            read(&format!("{of}\tzone\t2={value},0,0\t351"))
        };
        assert!(zone("disruptor_kinetic_field", "$duration").is_ok());
        assert!(zone("disruptor_kinetic_field", "$formation_time").is_ok());
        for (subject, value) in [
            ("disruptor_kinetic_field", "$width"),
            ("lina_light_strike_array", "$duration"),
        ] {
            let refused = zone(subject, value).expect_err("no such value").to_string();
            let name = value.trim_start_matches('$');
            assert_eq!(
                refused,
                format!(
                    "particles/wall.vpcf of {subject} is told {name}, which {subject} has no value for"
                )
            );
        }
        // How long it is worn is told by the match.
        let worn = "effect\tmodifier_lina_dragon_slave\tlina_dragon_slave\tparticles/wall.vpcf\teffect\t2=$duration,0,0\t9";
        assert!(read(worn).is_ok());
    }

    #[test]
    fn every_measured_time_is_of_a_row_that_needs_it() {
        let rows = rows().expect("the table");
        assert_eq!(measured().count(), 10);
        for (subject, system) in measured() {
            let needs = rows.iter().any(|row| {
                row.cue.subject == subject
                    && row.system.ends_with(&format!("/{system}.vpcf"))
                    && matches!(row.cue.until, Until::After(Amount::Number(_)))
                    && modifier_of(&row.ability).is_some()
            });
            assert!(needs, "{subject} {system}");
        }
    }

    #[test]
    fn a_missile_may_be_told_how_fast_it_flies_and_be_over_where_it_was_aimed() {
        let line = "cast\thammer\thammer\tparticles/hammer.vpcf\tthere:$speed\t1=along:$speed\t192";
        let cue = row(line).expect("a whole row").cue;
        let speed = || Amount::Value("speed".to_owned());
        assert_eq!(cue.until, Until::Arrival(speed()));
        assert_eq!(cue.points[0].source, Source::Velocity(speed()));
        let line = "cast\twave\twave\tparticles/wave.vpcf\tafter:$range/$speed\t0=caster\t96";
        let quotient = Quotient {
            of: "range".to_owned(),
            by: "speed".to_owned(),
        };
        let until = row(line).expect("a whole row").cue.until;
        assert_eq!(until, Until::After(Amount::Quotient(quotient)));
    }

    #[test]
    fn every_row_of_the_table_can_be_read_and_names_something_the_simulator_knows() {
        let rows = rows().expect("the table");
        assert!(rows.len() > 1_900, "{} rows", rows.len());
        let effects: std::collections::BTreeSet<&str> = dotaoss_core::EFFECTS
            .iter()
            .filter(|effect| !effect.retired)
            .map(|effect| effect.key)
            .collect();
        let known = |cue: &Cue| match cue.on {
            Trigger::Effect | Trigger::EffectEnd => effects.contains(cue.subject.as_str()),
            Trigger::Unit => dotaoss_proto::UnitTemplateId::of_key(&cue.subject).is_some(),
            _ => {
                dotaoss_proto::AbilityId::from_key(&cue.subject).is_some()
                    || dotaoss_core::item_by_key(&cue.subject).is_some()
            }
        };
        let unknown: Vec<&str> = rows
            .iter()
            .filter(|row| !known(&row.cue))
            .map(|row| row.cue.subject.as_str())
            .collect();
        assert!(unknown.is_empty(), "nothing tells of {unknown:?}");
    }

    #[test]
    fn unit_row_already_supplied_by_default_wearable_is_rejected() {
        let rows = read(
            "unit\tsynthetic_ward\tsynthetic_ward\tparticles/synthetic_ward_ambient.vpcf\tunit\t0=bearer\tcode",
        )
        .expect("parse synthetic unit row");
        let mut worn = std::collections::BTreeSet::new();
        assert!(check_no_wearable_duplicates(&rows, &worn).is_ok());
        worn.insert((
            "synthetic_ward".to_owned(),
            "particles/synthetic_ward_ambient.vpcf".to_owned(),
        ));
        let err = check_no_wearable_duplicates(&rows, &worn)
            .expect_err("duplicate unit ambient effect must be rejected");
        assert!(
            matches!(err, Error::CueDuplicateWearable { ref unit, .. } if unit == "synthetic_ward"),
            "unexpected error: {err}"
        );
    }
}
