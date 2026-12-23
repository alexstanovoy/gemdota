//! What starts the particle systems of abilities, items and modifiers.
//!
//! The scripts of the game do not say it: its code does. `data/effects_7029.tsv` holds what
//! recordings and the client of build 7029 show, one row for each fact and system.
use crate::{Error, Result};
use gemdota2_assets::{
    Ahead, Amount, Bearers, Cue, CuePoint, Numbers, Place, Source, Spot, Trigger, Until, Who,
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

/// Every row of the table.
pub fn rows() -> Result<Vec<Row>> {
    let lines = TABLE.lines().filter(|line| !line.starts_with('#'));
    let read = |line: &str| {
        row(line).ok_or_else(|| Error::Cue {
            row: line.to_owned(),
        })
    };
    lines.map(read).collect()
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
            points: vec![CuePoint {
                index: 0,
                source: Source::Place(bearer),
            }],
            caught: Vec::new(),
        },
    }
}

fn row(line: &str) -> Option<Row> {
    let fields: Vec<&str> = line.split('\t').collect();
    let &[on, subject, ability, system, until, said, _seen] = fields.as_slice() else {
        return None;
    };
    let mut words = until.split(' ');
    let until = end(words.next()?)?;
    let (mut level, mut delay, mut bearers) = (None, None, Bearers::All);
    for word in words {
        match word.split_once(':').unwrap_or((word, "")) {
            ("level", number) => level = Some(number.parse().ok()?),
            ("delay", seconds) => delay = Some(amount(seconds)?),
            ("own", "") => bearers = Bearers::Caster,
            ("others", "") => bearers = Bearers::Others,
            ("foes", "") => bearers = Bearers::Foes,
            _ => return None,
        }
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
            points: points(said)?,
            caught: points(caught)?,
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
        _ => return None,
    })
}

fn end(name: &str) -> Option<Until> {
    Some(match name {
        "out" => Until::Itself,
        "effect" => Until::Effect,
        "zone" => Until::Zone,
        "flight" => Until::Flight,
        "unit" => Until::Unit,
        _ => Until::After(amount(name.strip_prefix("after:")?)?),
    })
}

/// A number, `$` and the name of a value of the ability, or how long the modifier lasts.
/// More than any place, distance or count is. A number beyond it was read from something else.
const LARGEST: f32 = 100_000.0;

fn amount(text: &str) -> Option<Amount> {
    Some(match text.strip_prefix('$') {
        Some("duration") => Amount::Duration,
        Some(name) => Amount::Value(name.to_owned()),
        None => {
            let number: f32 = text.parse().ok()?;
            Amount::Number((number.abs() <= LARGEST).then_some(number)?)
        }
    })
}

/// `-`, or `index=source` for each control point.
fn points(text: &str) -> Option<Vec<CuePoint>> {
    let words = text.split(' ').filter(|word| *word != "-");
    let point = |word: &str| {
        let (index, said) = word.split_once('=')?;
        Some(CuePoint {
            index: index.trim_end_matches('?').parse().ok()?,
            source: source(said)?,
        })
    };
    words.map(point).collect()
}

fn source(text: &str) -> Option<Source> {
    if text == "facing" {
        return Some(Source::Facing);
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
        let distance = amount(distance)?;
        return Some(Source::Ahead(Ahead { distance, lift }));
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
                        distance: value("range"),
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
    fn a_spell_set_for_later_tells_how_long_it_waits() {
        let line = "cast\tarray\tarray\tparticles/array.vpcf\tout delay:$delay\t0=point\t72";
        let cue = row(line).expect("a whole row").cue;
        assert_eq!(cue.delay, Some(Amount::Value("delay".to_owned())));
        assert_eq!(cue.until, Until::Itself);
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
    fn a_row_that_cannot_be_read_is_an_error() {
        for line in [
            "effect\ta\ta\tparticles/a.vpcf\teffect mine\t0=bearer\t1",
            "cast\ta\ta\tparticles/a.vpcf\tout\t0=caster",
            "blink\ta\ta\tparticles/a.vpcf\tout\t0=caster\t1",
            "cast\ta\ta\tparticles/a.vpcf\tsoon\t0=caster\t1",
            "cast\ta\ta\tparticles/a.vpcf\tout\t0=nobody\t1",
            "cast\ta\ta\tparticles/a.vpcf\tout\t0=1,2\t1",
            // The bits of 1.0 taken for a whole number.
            "cast\ta\ta\tparticles/a.vpcf\tout\t0=1.06535e+09,0,0\t1",
        ] {
            assert_eq!(row(line), None, "{line}");
        }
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
}
