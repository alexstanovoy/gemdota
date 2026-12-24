//! What a modifier makes a unit look like. The scripts of the game do not say it: its code does.
//! `data/forms_7029.tsv` holds what that was seen to do, and the models themselves with their
//! cameras come from the install.
use super::catalog;
use crate::{Error, Result};
use gemdota2_assets::Scale;

const TABLE: &str = include_str!("../data/forms_7029.tsv");

/// One form of whoever has a modifier.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    /// The modifier, by its name in the game.
    pub modifier: &'static str,
    /// The least level of the ability it comes from.
    pub level: u8,
    pub model: &'static str,
    /// Which of the looks of the model it is.
    pub skin: u16,
    /// How many times as large it is as the unit is without it.
    pub scale: Scale,
}

/// Every row of the table.
pub fn rows() -> Result<Vec<Row>> {
    read(TABLE)
}

fn read(table: &'static str) -> Result<Vec<Row>> {
    let lines = table.lines().filter(|line| !line.starts_with('#'));
    let rows = lines
        .map(|line| {
            row(line).ok_or_else(|| Error::Cue {
                row: line.to_owned(),
            })
        })
        .collect::<Result<Vec<_>>>()?;
    let is_sorted =
        rows.is_sorted_by(|one, other| (one.modifier, one.level) < (other.modifier, other.level));
    if !is_sorted {
        return Err(Error::Invalid("order of forms"));
    }
    Ok(rows)
}

fn row(line: &'static str) -> Option<Row> {
    let cells: Vec<&str> = line.split('\t').collect();
    let &[modifier, level, model, skin, scale] = &cells[..] else {
        return None;
    };
    let mut known = dotaoss_core::EFFECTS.iter().filter(|known| !known.retired);
    known.find(|known| known.key == modifier)?;
    Some(Row {
        modifier,
        level: level.parse().ok().filter(|&level| level > 0)?,
        model: Some(model).filter(|model| model.ends_with(".vmdl"))?,
        skin: skin.parse().ok()?,
        scale: catalog::scale(scale).ok()?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_row_of_the_table_can_be_read_and_names_a_modifier_the_simulator_has() {
        let rows = rows().expect("the table");
        assert!(rows.len() > 10, "{} rows", rows.len());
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
        let [no_such, level, model] = [(0, "of_nobody"), (1, "0"), (2, "models/a")]
            .map(|(cell, text)| first_with(cell, text));
        let (short, _) = level.rsplit_once('\t').expect("cells");
        for line in [no_such, level, model, short] {
            let refused = read(line).expect_err(line);
            assert!(refused.to_string().contains(line), "{refused}");
        }
    }

    #[test]
    fn forms_out_of_order_are_an_error() {
        let two = [first_with(1, "2"), first_with(1, "1")];
        let refused = read(two.join("\n").leak()).expect_err("out of order");
        assert!(refused.to_string().contains("order of forms"), "{refused}");
    }
}
