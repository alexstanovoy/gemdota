//! Units that hold on to another one, as a phantom or a beetle does. A match has such a unit where
//! its host is, and the game in front of the host, looking back at it. `data/latches_7029.tsv` says
//! how far in front.
use dotaoss_proto::{Angle, Fixed, Inflictor, UnitView, Vec2, WorldView};

const TABLE: &str = include_str!("../../data/latches_7029.tsv");
/// Half a turn.
const ABOUT: u16 = 1 << 15;

/// Where a unit is held and which way it looks, if it has latched on to another one.
pub(super) fn held(view: &WorldView, unit: &UnitView) -> Option<(Vec2, Angle)> {
    let distance = distance_of(unit.summoned_by?)?;
    let host = host_of(view, unit)?;
    let facing = Angle {
        brads: host.facing.brads.wrapping_add(ABOUT),
    };
    let place = dotaoss_core::point_ahead(host.pos, host.facing, distance);
    Some((place, facing))
}

/// Whom the unit hangs on: the nearest of those that wear the effect of its ability, put on by its
/// owner. A match pushes the two apart, so they are near one another and not in the same place.
fn host_of<'a>(view: &'a WorldView, unit: &UnitView) -> Option<&'a UnitView> {
    let hosts = view.units.iter().filter(|host| is_worn(view, unit, host));
    let host = hosts.min_by_key(|host| host.pos.distance_squared(unit.pos))?;
    // One that is on its way passes by those that others hang on.
    let mut others = view.units.iter().filter(|other| {
        other.id != unit.id && other.summoned_by == unit.summoned_by && other.owner == unit.owner
    });
    let own = host.pos.distance_squared(unit.pos);
    let is_taken = others.any(|other| host.pos.distance_squared(other.pos) < own);
    (!is_taken).then_some(host)
}

/// Whether the ability that let the `unit` go has an effect on the `host`, by the same owner as far
/// as the match tells whose it is.
fn is_worn(view: &WorldView, unit: &UnitView, host: &UnitView) -> bool {
    // What times how long it lives is on the unit itself.
    let is_let_go = host.summoned_by == unit.summoned_by;
    let mut worn = host.effects.iter();
    !is_let_go
        && worn.any(|worn| {
            let by = worn.caster.and_then(|caster| view.unit(caster));
            worn.inflictor == unit.summoned_by && by.is_none_or(|by| by.owner == unit.owner)
        })
}

fn distance_of(with: Inflictor) -> Option<Fixed> {
    let Inflictor::Ability(ability) = with else {
        return None;
    };
    let key = ability.key()?;
    let mut rows = TABLE.lines().filter(|line| !line.starts_with('#'));
    let said = rows.find_map(|row| {
        let (own, said) = row.split_once('\t')?;
        (own == key).then_some(said)
    })?;
    match said.strip_prefix('$') {
        None => said.parse().ok().map(Fixed::from_int),
        Some(name) => {
            let value = dotaoss_core::ability_data(key)?.find(name)?;
            let thousandths = value.levels.first()?.0;
            Some(Fixed::from_ratio(thousandths, 1_000))
        }
    }
}

#[cfg(test)]
mod tests;
