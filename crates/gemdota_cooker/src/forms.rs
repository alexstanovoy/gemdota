//! What modifiers and abilities make a unit look like. The scripts of the game do not say it: its
//! code does. `data/forms.tsv` holds what that was seen to do, and the models themselves with
//! their cameras come from the install.
use super::catalog;
use crate::{Error, Result};
use gemdota_assets::{FormCause, FormSide, PoseCue, Scale};

const TABLE: &str = include_str!("../data/forms.tsv");

/// One form of whoever has a modifier or an ability.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    pub cause: FormCause,
    /// The modifier, the ability or the unit, by its name in the game.
    pub name: &'static str,
    /// The least level of the ability.
    pub level: u8,
    pub model: &'static str,
    /// Which of the looks of the model it is.
    pub skin: u16,
    /// How many times as large it is as the unit is without it.
    pub scale: Scale,
    pub side: Option<FormSide>,
    /// The radius of a ball that rolls, in world units.
    pub roll: Option<u16>,
    pub poses: Vec<PoseCue>,
    pub outlasts_death: bool,
    /// Which of the models of its own items the unit goes on wearing: that of `model_player1`, and
    /// so on. Most forms wear nothing.
    pub items: Option<u8>,
    /// The folder of the models of the one hero that has it, where its own model is not in there.
    pub hero: Option<&'static str>,
    /// The entry of `portraits.txt` that shows the unit itself in the place of the model.
    pub portrait: Option<&'static str>,
    /// The activity modifier it strikes its pose with there.
    pub portrait_pose: Option<&'static str>,
    /// What plays on the portrait, where its entry does not say it.
    pub portrait_effect: Option<&'static str>,
}

impl Row {
    pub(super) fn tells_of_portrait(&self) -> bool {
        let told = [self.portrait, self.portrait_pose, self.portrait_effect];
        told.iter().any(Option::is_some)
    }
}

/// Every row of the table.
pub fn rows() -> Result<Vec<Row>> {
    read(TABLE)
}

fn read(table: &'static str) -> Result<Vec<Row>> {
    let rows = gemdota_assets::tsv::rows(table)
        .map(|entry| {
            row(&entry.cols).ok_or_else(|| Error::Cue {
                row: format!("forms.tsv:{}: {}", entry.line, entry.raw),
            })
        })
        .collect::<Result<Vec<_>>>()?;
    let order = |row: &Row| (row.cause, row.name, row.level, row.side);
    if !rows.is_sorted_by(|one, other| order(one) < order(other)) {
        return Err(Error::Invalid("order of forms"));
    }
    Ok(rows)
}

fn row(cells: &[&'static str]) -> Option<Row> {
    let (&[cause, name, level, model, skin, scale], more) = cells.split_first_chunk()?;
    let cause = match cause {
        "modifier" => FormCause::Modifier,
        "ability" => FormCause::Ability,
        "at_night" => FormCause::AbilityAtNight,
        "unit" => FormCause::Unit,
        _ => return None,
    };
    let is_known = match cause {
        FormCause::Modifier => is_modifier(name),
        FormCause::Ability | FormCause::AbilityAtNight => dotaoss_core::ABILITIES
            .iter()
            .any(|known| known.key == name),
        FormCause::Unit => dotaoss_proto::UnitTemplateId::from_key(name).is_some(),
    };
    let mut row = Row {
        cause,
        name: is_known.then_some(name)?,
        level: level.parse().ok().filter(|&level| level > 0)?,
        model: Some(model).filter(|model| model.ends_with(".vmdl"))?,
        skin: skin.parse().ok()?,
        scale: catalog::scale(scale).ok()?,
        side: None,
        roll: None,
        poses: Vec::new(),
        outlasts_death: false,
        items: None,
        hero: None,
        portrait: None,
        portrait_pose: None,
        portrait_effect: None,
    };
    for cell in told_once(more, Some("pose"))? {
        match cell {
            ("outlasts_death", None) => row.outlasts_death = true,
            ("side", Some("radiant")) => row.side = Some(FormSide::Radiant),
            ("side", Some("dire")) => row.side = Some(FormSide::Dire),
            ("roll", Some(radius)) => {
                row.roll = Some(radius.parse().ok().filter(|&radius| radius > 0)?);
            }
            ("pose", Some(cue)) => row.poses.push(pose(cue)?),
            ("items", Some(variant)) => {
                row.items = Some(variant.parse().ok().filter(|&variant| variant > 0)?);
            }
            ("hero", Some(folder)) if !folder.is_empty() => row.hero = Some(folder),
            ("portrait", Some(entry)) if !entry.is_empty() => row.portrait = Some(entry),
            ("portrait_pose", Some(pose)) if !pose.is_empty() => row.portrait_pose = Some(pose),
            ("portrait_effect", Some(path)) if path.ends_with(".vpcf") => {
                row.portrait_effect = Some(path);
            }
            _ => return None,
        }
    }
    Some(row)
}

/// What the cells of a row past the first ones tell: each its name, and what is after a `=` if it has
/// one. None if one name is told twice that is not that of which there may be `many`.
pub(crate) fn told_once<'a>(
    cells: &[&'a str],
    many: Option<&str>,
) -> Option<Vec<(&'a str, Option<&'a str>)>> {
    let mut told: Vec<(&str, Option<&str>)> = Vec::new();
    for cell in cells {
        let (name, value) = match cell.split_once('=') {
            Some((name, value)) => (name, Some(value)),
            None => (*cell, None),
        };
        if Some(name) != many && told.iter().any(|&(known, _)| known == name) {
            return None;
        }
        told.push((name, value));
    }
    Some(told)
}

/// A pose parameter, after a colon the modifier that moves it, and after another where to.
fn pose(cell: &str) -> Option<PoseCue> {
    let mut parts = cell.split(':');
    let (parameter, modifier) = (parts.next()?, parts.next()?);
    let value_bp = decimal(parts.next()?, 4)?;
    let is_sound = !parameter.is_empty() && is_modifier(modifier) && parts.next().is_none();
    is_sound.then(|| PoseCue {
        parameter: parameter.to_owned(),
        modifier: modifier.to_owned(),
        value_bp,
    })
}

/// A number with a point as a whole number of the last of so many digits past it. None if it has
/// more of them.
pub(crate) fn decimal(text: &str, digits: usize) -> Option<i32> {
    let (whole, part) = text.split_once('.').unwrap_or((text, ""));
    if whole.trim_start_matches('-').is_empty() {
        return None;
    }
    if part.len() > digits || !part.bytes().all(|digit| digit.is_ascii_digit()) {
        return None;
    }
    format!("{whole}{part:0<digits$}").parse().ok()
}

/// Whether the simulator has a modifier of this name.
pub(crate) fn is_modifier(name: &str) -> bool {
    let mut known = dotaoss_core::EFFECTS.iter().filter(|known| !known.retired);
    known.any(|known| known.key == name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_row_of_the_table_can_be_read_and_names_what_the_simulator_has() {
        let rows = rows().expect("the table");
        assert!(rows.len() > 20, "{} rows", rows.len());
    }

    /// The first row of the table, with one of its cells changed.
    fn first_with(cell: usize, text: &str) -> &'static str {
        let mut lines = TABLE.lines().filter(|line| !line.starts_with('#'));
        let line = lines.next().expect("a row");
        let mut cells: Vec<&str> = line.split('\t').collect();
        cells[cell] = text;
        cells.join("\t").leak()
    }

    #[test]
    fn a_row_that_cannot_be_read_is_an_error() {
        let changed = [
            (0, "somehow"),
            (1, "of_nobody"),
            (2, "0"),
            (3, "models/a"),
            (0, "unit"),
            (5, "1\tside=left"),
            (5, "1\troll=wide"),
            (5, "1\troll=0"),
            (5, "1\troll"),
            (5, "1\troll=1\troll=2"),
            (5, "1\toutlasts_death="),
            (5, "1\toutlasts_death\toutlasts_death"),
            (5, "1\tpose=biting:of_nobody:1"),
            (5, "1\tpose=biting:modifier_hexxed"),
            (5, "1\tpose=biting:modifier_hexxed:wide"),
            (5, "1\tportrait="),
            (5, "1\thero="),
            (5, "1\tunheard_of"),
        ];
        let short = first_with(5, "").trim_end();
        let changed = changed.map(|(cell, text)| first_with(cell, text));
        for line in changed.into_iter().chain([short]) {
            let refused = read(line).expect_err(line);
            assert!(refused.to_string().contains(line), "{refused}");
        }
    }

    #[test]
    fn a_number_is_read_to_as_many_digits_as_it_may_have() {
        let read = ["-1", "0.75", "30", "1.23456", "1.x", "", "-0.5"].map(|text| decimal(text, 4));
        let whole = Some(300_000);
        assert_eq!(
            read,
            [
                Some(-10_000),
                Some(7_500),
                whole,
                None,
                None,
                None,
                Some(-5_000)
            ]
        );
    }

    #[test]
    fn forms_out_of_order_are_an_error() {
        let two = [first_with(2, "2"), first_with(2, "1")];
        let refused = read(two.join("\n").leak()).expect_err("out of order");
        assert!(refused.to_string().contains("order of forms"), "{refused}");
    }
}
