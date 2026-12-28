//! What a unit is worth by itself and what items and effects add, by the rules of the simulator.
use dotaoss_client_sdk::{Split, damage_range, stat_split};
use dotaoss_proto::{Fixed, UnitView};
use gemdota2_engine::api::StatParts;

fn round_fixed(value: Fixed) -> i32 {
    let half = 1i64 << (Fixed::FRAC_BITS - 1);
    ((i64::from(value.raw) + half) >> Fixed::FRAC_BITS)
        .clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32
}

/// Rounded as the game writes armour: the whole first, so that the two add up to it.
fn armor(split: Split<Fixed>) -> [i32; 2] {
    let base = round_fixed(split.base);
    let total = round_fixed(Fixed {
        raw: split.base.raw.saturating_add(split.bonus.raw),
    });
    [base, total.saturating_sub(base)]
}

pub(crate) fn parts(unit: &UnitView) -> StatParts {
    let has = &unit.attributes;
    let whole = [has.strength, has.agility, has.intelligence].map(|has| [has.to_int(), 0]);
    if let Some(panel) = unit.own.as_ref().and_then(|own| own.panel) {
        let base_damage =
            ((i64::from(panel.base_damage_min) + i64::from(panel.base_damage_max)) / 2) as i32;
        let armor_split = Split {
            base: panel.base_armor,
            bonus: Fixed {
                raw: unit.armor.raw.saturating_sub(panel.base_armor.raw),
            },
        };
        let move_base = round_fixed(panel.base_move_speed);
        let move_total = round_fixed(unit.move_speed);
        let attributes = panel.base_attributes.map_or(whole, |base| {
            let total = [has.strength, has.agility, has.intelligence].map(Fixed::to_int);
            let base = [base.strength, base.agility, base.intelligence].map(Fixed::to_int);
            [0, 1, 2].map(|k| [base[k], total[k].saturating_sub(base[k])])
        });
        return StatParts {
            damage: [base_damage, panel.bonus_damage],
            armor: armor(armor_split),
            movement: [move_base, move_total.saturating_sub(move_base)],
            attributes,
        };
    }
    let damage = damage_range(unit);
    let split = stat_split(unit);
    let pair = |split: Split<i32>| [split.base, split.bonus];
    StatParts {
        damage: [
            ((i64::from(damage.min) + i64::from(damage.max)) / 2) as i32,
            damage.bonus,
        ],
        armor: split.map_or([unit.armor.to_int(), 0], |split| armor(split.armor)),
        movement: split.map_or([unit.move_speed.to_int(), 0], |split| {
            pair(split.move_speed)
        }),
        attributes: split.map_or(whole, |split| split.attributes.map(pair)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dotaoss_proto::{Attributes, OwnUnitView, StatPanelView};

    #[test]
    fn owned_panel_preserves_negative_bonus_damage_as_colored_loss() {
        let hero = dotaoss_core::HEROES[0].id;
        let mut unit = crate::forms::tests::unit(1, Vec::new(), Vec::new());
        unit.hero = Some(hero);
        unit.level = 12;
        unit.attack_damage_min = 29;
        unit.attack_damage_max = 35;
        unit.attack_damage = 32;
        unit.armor = Fixed::from_int(7);
        unit.move_speed = Fixed::from_int(345);
        unit.attributes = Attributes {
            strength: Fixed::from_int(30),
            agility: Fixed::from_int(20),
            intelligence: Fixed::from_int(18),
        };
        unit.own = Some(OwnUnitView {
            panel: Some(StatPanelView {
                base_damage_min: 103,
                base_damage_max: 109,
                bonus_damage: -74,
                base_armor: Fixed::from_int(4),
                base_move_speed: Fixed::from_int(300),
                base_attributes: Some(Attributes {
                    strength: Fixed::from_int(25),
                    agility: Fixed::from_int(20),
                    intelligence: Fixed::from_int(22),
                }),
                ..StatPanelView::default()
            }),
            ..OwnUnitView::default()
        });

        let split = parts(&unit);
        assert_eq!(split.damage, [106, -74]);
        assert_eq!(split.armor, [4, 3]);
        assert_eq!(split.movement, [300, 45]);
        assert_eq!(split.attributes, [[25, 5], [20, 0], [22, -4]]);

        // Without own.panel, non-owned units fall back to client SDK estimation.
        unit.own = None;
        let fallback = parts(&unit);
        let est = damage_range(&unit);
        assert_eq!(fallback.damage, [(est.min + est.max) / 2, est.bonus]);
    }
}
