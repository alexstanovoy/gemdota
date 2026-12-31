//! What the stock server states of a hero, or of an ability it casts, besides the moment that a line
//! belongs to. A table names each fact, so no hero is known by name to the code.
use gemdota_wire::tsv::{self, TsvError};
use std::sync::LazyLock;

const TABLE: &str = "criteria.tsv";

/// What a fact is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stated {
    /// Always this, of an ability that is cast.
    Is(&'static str),
    /// Of a hero: 1 for as long as it bears the effect of this stock name, and 0 otherwise.
    Bears(&'static str),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Criterion {
    /// The stock name of the hero or the ability.
    pub of: &'static str,
    pub fact: &'static str,
    pub stated: Stated,
}

/// Every row of the table.
#[must_use]
pub fn criteria() -> &'static [Criterion] {
    static CRITERIA: LazyLock<Vec<Criterion>> =
        LazyLock::new(|| read(include_str!("../data/criteria.tsv")).expect("valid criteria.tsv"));
    &CRITERIA
}

/// What is stated of an ability whenever it is cast.
pub(crate) fn of_cast(ability: &str) -> impl Iterator<Item = (&'static str, &'static str)> {
    let rows = criteria().iter().filter(move |row| row.of == ability);
    rows.filter_map(|row| match row.stated {
        Stated::Is(value) => Some((row.fact, value)),
        Stated::Bears(_) => None,
    })
}

fn read(text: &'static str) -> Result<Vec<Criterion>, TsvError> {
    let rows = tsv::rows(text).map(|row| {
        let wrong = |detail| TsvError::new(TABLE, row.line, detail);
        let [of, fact, stated] = row
            .exact::<3>()
            .ok_or_else(|| wrong("expected 3 columns"))?;
        if of.is_empty() || fact.is_empty() || stated.is_empty() {
            return Err(wrong("empty column"));
        }
        let stated = match stated.split_once(':') {
            None => Stated::Is(stated),
            Some(("bears", effect)) if !effect.is_empty() => Stated::Bears(effect),
            Some(_) => return Err(wrong("expected bears:MODIFIER")),
        };
        Ok(Criterion { of, fact, stated })
    });
    rows.collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_row_that_states_nothing_is_reported_by_its_line() {
        let errors = [
            "# comment\nsome_hero\tsome_form\n",
            "some_hero\tsome_form\t\n",
            "some_hero\tsome_form\twears:some_effect\n",
        ]
        .map(|text| read(text).expect_err("a wrong row").to_string());
        assert_eq!(
            errors,
            [
                "criteria.tsv:2: expected 3 columns",
                "criteria.tsv:1: empty column",
                "criteria.tsv:1: expected bears:MODIFIER",
            ]
        );
    }

    #[test]
    fn a_hero_has_one_form_at_most() {
        let forms = criteria().iter();
        let forms = forms.filter(|row| matches!(row.stated, Stated::Bears(_)));
        let mut heroes: Vec<&str> = forms.map(|row| row.of).collect();
        let all = heroes.len();
        heroes.sort_unstable();
        heroes.dedup();
        assert_eq!(heroes.len(), all);
    }
}
