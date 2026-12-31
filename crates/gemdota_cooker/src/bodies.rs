//! What modifiers do to bodies. `data/bodies.tsv` holds what Dota does in its code, and the scripts of
//! units say how large they get.
use crate::{Catalog, Error, Result, forms::decimal, forms::is_modifier};
use gemdota_assets::{BodyChange, BodyLimit};

const TABLE: &str = include_str!("../data/bodies.tsv");

/// Every row of the table.
pub fn changes() -> Result<Vec<BodyChange>> {
    read(TABLE)
}

/// The units that only get so large.
pub fn limits(catalog: &Catalog) -> Vec<BodyLimit> {
    let limited = catalog.iter().filter_map(|unit| {
        Some(BodyLimit {
            unit: unit.name.clone(),
            most: unit.most_scale?,
        })
    });
    limited.collect()
}

fn read(table: &str) -> Result<Vec<BodyChange>> {
    let rows = gemdota_assets::tsv::rows(table)
        .map(|entry| {
            change(&entry.cols).ok_or_else(|| Error::Cue {
                row: format!("bodies.tsv:{}: {}", entry.line, entry.raw),
            })
        })
        .collect::<Result<Vec<_>>>()?;
    let order = |row: &BodyChange| (row.modifier.clone(), row.source.clone());
    if !rows.is_sorted_by(|one, other| order(one) < order(other)) {
        return Err(Error::Invalid("order of bodies"));
    }
    Ok(rows)
}

fn change(cells: &[&str]) -> Option<BodyChange> {
    let (&[modifier, size, word], more) = cells.split_first_chunk()?;
    let mut row = BodyChange {
        modifier: is_modifier(modifier).then(|| modifier.to_owned())?,
        size_bp: match size {
            "-" => 0,
            percent => decimal(percent, 2)?,
        },
        word: match word {
            "-" => None,
            word => Some(word.to_owned()).filter(|word| !word.contains(char::is_whitespace)),
        },
        ..BodyChange::default()
    };
    if size == "-" && row.word.is_none() {
        return None;
    }
    for cell in more {
        match cell.split_once('=').unwrap_or((cell, "")) {
            ("source", name) if is_source(name) => row.source = Some(name.to_owned()),
            ("per_stack", percent) => row.size_bp_per_stack = decimal(percent, 2)?,
            ("seconds", seconds) => row.millis = Some(millis(seconds)?),
            ("full", seconds) => row.full_millis = Some(millis(seconds)?),
            ("scepter", "") => row.takes_scepter = true,
            _ => return None,
        }
    }
    Some(row)
}

fn millis(seconds: &str) -> Option<u32> {
    decimal(seconds, 3)?.try_into().ok()
}

fn is_source(name: &str) -> bool {
    let mut abilities = dotaoss_core::ABILITIES.iter();
    abilities.any(|known| known.key == name) || dotaoss_core::item_by_key(name).is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_row_can_be_read_and_names_what_the_simulator_has() {
        let rows = changes().expect("the table");
        let sizes = rows
            .iter()
            .filter(|row| (row.size_bp, row.size_bp_per_stack) != (0, 0));
        assert_eq!(sizes.count(), 13);
        let words = rows.iter().filter(|row| row.word.is_some());
        assert_eq!(words.count(), 38);
    }

    /// The names of two modifiers of the table, in its order.
    fn known() -> [String; 2] {
        let mut rows = changes().expect("the table").into_iter();
        let one = rows.next().expect("a row").modifier;
        let other = rows.find(|row| row.modifier != one).expect("another");
        [one, other.modifier]
    }

    #[test]
    fn a_row_says_all_that_there_is_of_a_change() {
        let [modifier, _] = known();
        let row = format!(
            "{modifier}\t-1.5\tbright\tsource=item_minotaur_horn\tper_stack=5\tseconds=0.2\tfull=4\t\
             scepter"
        );
        let expected = BodyChange {
            modifier,
            source: Some("item_minotaur_horn".into()),
            size_bp: -150,
            size_bp_per_stack: 500,
            millis: Some(200),
            full_millis: Some(4_000),
            takes_scepter: true,
            word: Some("bright".into()),
        };
        assert_eq!(read(&row).expect("a row"), [expected]);
    }

    #[test]
    fn a_row_that_cannot_be_read_is_an_error() {
        let [modifier, _] = known();
        let cells = [
            "30",
            "large\t-",
            "1.234\t-",
            "-\t-",
            "30\t-\tsource=item_of_nobody",
            "30\t-\tseconds=-1",
            "30\t-\tsomehow",
        ];
        let rows = cells.map(|cells| format!("{modifier}\t{cells}"));
        for row in rows.into_iter().chain(["of_nobody\t30\t-".to_owned()]) {
            let refused = read(&row).expect_err(&row).to_string();
            assert!(refused.contains("bodies.tsv:1: "), "{refused}");
            assert!(refused.contains(&row), "{refused}");
        }
    }

    #[test]
    fn changes_out_of_order_or_told_twice_are_an_error() {
        let [one, other] = known().map(|modifier| format!("{modifier}\t30\t-"));
        for rows in [[&other, &one], [&one, &one]] {
            let rows = rows.map(String::as_str).join("\n");
            let refused = read(&rows).expect_err("out of order").to_string();
            assert!(refused.contains("order of bodies"), "{refused}");
        }
    }
}
