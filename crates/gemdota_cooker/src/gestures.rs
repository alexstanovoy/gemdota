//! The gestures that Dota starts in its code. `data/gestures.tsv` holds which activity goes with
//! what and when, and a model says whether it has that.
use crate::{Error, Result};
use gemdota_assets::{GestureBinding, GestureCause, GestureMoment};

const TABLE: &str = include_str!("../data/gestures.tsv");

/// Every row of the table.
pub fn bindings() -> Result<Vec<GestureBinding>> {
    read(TABLE)
}

fn read(table: &str) -> Result<Vec<GestureBinding>> {
    let rows = gemdota_assets::tsv::rows(table)
        .map(|entry| {
            binding(&entry.cols).ok_or_else(|| Error::Cue {
                row: format!("gestures.tsv:{}: {}", entry.line, entry.raw),
            })
        })
        .collect::<Result<Vec<_>>>()?;
    let is_sorted = rows.is_sorted_by(|one, other| order(one) < order(other));
    if !is_sorted {
        return Err(Error::Invalid("order of gestures"));
    }
    Ok(rows)
}

fn order(row: &GestureBinding) -> (GestureCause, &str, GestureMoment, &str) {
    (row.cause, &row.name, row.moment, &row.activity)
}

fn binding(cells: &[&str]) -> Option<GestureBinding> {
    let (&[cause, name, moment, activity], more) = cells.split_first_chunk()?;
    let cause = match cause {
        "ability" => GestureCause::Ability,
        "item" => GestureCause::Item,
        "modifier" => GestureCause::Modifier,
        _ => return None,
    };
    let moment = match moment {
        "windup" => GestureMoment::Windup,
        "broken_off" => GestureMoment::BrokenOff,
        "cast" => GestureMoment::Cast,
        "channel_end" => GestureMoment::ChannelEnd,
        "arrival" => GestureMoment::Arrival,
        "return" => GestureMoment::Return,
        "summoned" => GestureMoment::Summoned,
        "gained" => GestureMoment::Gained,
        "lost" => GestureMoment::Lost,
        _ => return None,
    };
    let is_worn = matches!(moment, GestureMoment::Gained | GestureMoment::Lost);
    let is_of_caster = match more {
        [] => false,
        ["caster"] if moment == GestureMoment::Gained => true,
        _ => return None,
    };
    let is_known = match cause {
        GestureCause::Ability => dotaoss_core::ABILITIES.iter().any(|def| def.key == name),
        GestureCause::Item => dotaoss_core::item_by_key(name).is_some(),
        GestureCause::Modifier => dotaoss_core::EFFECTS
            .iter()
            .any(|def| !def.retired && def.key == name),
    };
    let is_sound = is_known
        && is_worn == (cause == GestureCause::Modifier)
        && activity.starts_with("ACT_")
        && !activity.contains(char::is_whitespace);
    is_sound.then(|| GestureBinding {
        cause,
        name: name.to_owned(),
        moment,
        is_of_caster,
        activity: activity.to_owned(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_row_can_be_read_and_names_what_the_simulator_has() {
        let rows = bindings().expect("the table");
        let subjects = rows.iter().map(|row| (row.cause, &row.name));
        let subjects: std::collections::BTreeSet<_> = subjects.collect();
        let activities: std::collections::BTreeSet<_> =
            rows.iter().map(|row| &row.activity).collect();
        assert!(subjects.len() > 100, "{} subjects", subjects.len());
        assert!(activities.len() >= 65, "{} activities", activities.len());
    }

    #[test]
    fn a_row_that_cannot_be_read_is_an_error() {
        let rows = [
            "somehow\tcentaur_stampede\tcast\tACT_DOTA_RUN",
            "ability\tof_nobody\tcast\tACT_DOTA_RUN",
            "ability\tcentaur_stampede\tsometime\tACT_DOTA_RUN",
            "ability\tcentaur_stampede\tgained\tACT_DOTA_RUN",
            "modifier\tmodifier_centaur_stampede\tcast\tACT_DOTA_RUN",
            "ability\tcentaur_stampede\tcast\tgallop",
            "ability\tcentaur_stampede\tcast",
            "ability\tcentaur_stampede\tcast\tACT_DOTA_RUN\tcaster",
            "modifier\tmodifier_centaur_stampede\tgained\tACT_DOTA_RUN\tsomebody",
        ];
        for row in rows {
            let refused = read(row).expect_err(row).to_string();
            assert!(refused.contains("gestures.tsv:1: "), "{refused}");
            assert!(refused.contains(row), "{refused}");
        }
    }

    #[test]
    fn gestures_out_of_order_or_told_twice_are_an_error() {
        let [one, other] = ["ACT_DOTA_IDLE", "ACT_DOTA_RUN"]
            .map(|activity| format!("ability\tcentaur_stampede\tcast\t{activity}"));
        for rows in [[&other, &one], [&one, &one]] {
            let rows = rows.map(String::as_str).join("\n");
            let refused = read(&rows).expect_err("out of order").to_string();
            assert!(refused.contains("order of gestures"), "{refused}");
        }
    }
}
