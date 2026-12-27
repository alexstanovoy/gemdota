//! What a unit is worth by itself and what items and effects add, by the rules of the simulator.
use dotaoss_client_sdk::{Split, damage_range, stat_split};
use dotaoss_proto::{Fixed, UnitView};
use gemdota2_engine::api::StatParts;

/// Rounded as the game writes armour: the whole first, so that the two add up to it.
fn armor(split: Split<Fixed>) -> [i32; 2] {
    let half = Fixed::from_ratio(1, 2);
    let round = |value: Fixed| (value + half).to_int();
    let base = round(split.base);
    [base, round(split.base + split.bonus) - base]
}

pub(crate) fn parts(unit: &UnitView) -> StatParts {
    let damage = damage_range(unit);
    let split = stat_split(unit);
    let pair = |split: Split<i32>| [split.base, split.bonus];
    let has = &unit.attributes;
    let whole = [has.strength, has.agility, has.intelligence].map(|has| [has.to_int(), 0]);
    StatParts {
        damage: [(damage.min + damage.max) / 2, damage.bonus],
        armor: split.map_or([unit.armor.to_int(), 0], |split| armor(split.armor)),
        movement: split.map_or([unit.move_speed.to_int(), 0], |split| {
            pair(split.move_speed)
        }),
        attributes: split.map_or(whole, |split| split.attributes.map(pair)),
    }
}
