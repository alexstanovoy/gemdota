//! Which of its forms an effect is worn in. `data/effect_forms.tsv` says what that hangs on.
use dotaoss_core::EffectForm;

const TABLE: &str = include_str!("../../data/effect_forms.tsv");

/// A form of any effect by its number in the rules. An effect without forms has the first one.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Form(u8);

impl From<Form> for u8 {
    fn from(form: Form) -> Self {
        form.0
    }
}

impl EffectForm for Form {
    fn of(byte: u8) -> Option<Self> {
        Some(Self(byte))
    }
}

/// The form of the effect `key`, which the wearer laid itself or not. `is_near` tells whether the one
/// that laid it is within a value of the ability, and absent where that is not seen.
pub(super) fn worn(
    key: &str,
    is_own: bool,
    is_near: impl FnOnce(&str) -> Option<bool>,
) -> Option<Form> {
    let mut rows = gemdota_assets::tsv::rows(TABLE);
    let Some(row) = rows.find(|row| row.cols.get(1) == Some(&key)) else {
        return Some(Form::default());
    };
    let (is_first, first, other) = match *row.cols.as_slice() {
        ["own", _, first, other] => (is_own, first, other),
        ["near", _, first, other, radius] => (is_near(radius)?, first, other),
        _ => return None,
    };
    let form = if is_first { first } else { other };
    form.parse().ok().map(Form)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::values::Growth;
    use dotaoss_core::{Laying, Lv, depends_on_form};
    use dotaoss_proto::EffectId;

    #[test]
    fn every_row_is_read_and_is_of_an_effect_that_has_forms() {
        // Some numbers begin at nought and grow with the hero.
        let growth = Growth {
            hero_level: 1,
            ..Growth::default()
        };
        let values = |value: &Lv, rank| growth.eval_at(value.value, rank);
        let laying = Laying::new(0, &values).with_caster_agility(100);
        for row in gemdota_assets::tsv::rows(TABLE) {
            let key = row.cols[1];
            let [one, other] = [true, false].map(|is_it| worn(key, is_it, |_| Some(is_it)));
            assert!(one.is_some() && other.is_some() && one != other, "{key}");
            let effect = EffectId::from_key(key).expect(key);
            assert!(depends_on_form(effect, &laying), "{key}");
        }
    }

    #[test]
    fn a_form_that_hangs_on_how_near_an_unseen_unit_is_is_not_known() {
        let near = gemdota_assets::tsv::rows(TABLE).filter(|row| row.cols[0] == "near");
        let mut count = 0;
        for row in near {
            assert_eq!(worn(row.cols[1], false, |_| None), None);
            count += 1;
        }
        assert!(count > 0);
        assert_eq!(worn("", false, |_| None), Some(Form(0)), "without forms");
    }
}
