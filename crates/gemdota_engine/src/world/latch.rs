//! Units that hold on to another one, as a phantom or a beetle does. A match has such a unit where
//! its host is, and the game in front of the host, looking back at it. `data/latches.tsv` says
//! how far in front, and how its model runs there.
use crate::values::Growth;
use alloc::{format, vec::Vec};
use dotaoss_proto::{AbilityId, Angle, Fixed, Inflictor, UnitView, Vec2, WorldView};
use gemdota_assets::tsv::TsvError;

const TABLE: &str = include_str!("../../data/latches.tsv");
/// Half a turn.
const ABOUT: u16 = 1 << 15;

/// How a unit is held that has latched on to another one.
pub(super) struct Hold {
    pub(super) place: Vec2,
    pub(super) facing: Angle,
    pub(super) run: Option<LatchedRun>,
}

/// How the model of a unit runs on the spot while it holds on to another one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LatchedRun {
    /// The modifier of activities that the model has for this.
    pub modifier: &'static str,
    /// Ten thousandths of the pace of its sequence.
    pub rate_bp: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Distance {
    Units(Fixed),
    Value(&'static str),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Entry {
    ability: AbilityId,
    distance: Distance,
    run: Option<LatchedRun>,
}

/// Pre-parsed `latches.tsv` rules held on [`super::World`] so sampling never re-parses the
/// table per unit.
#[derive(Clone, Debug, Default)]
pub(super) struct LatchTable(Vec<Entry>);

impl LatchTable {
    pub(super) fn parse() -> Self {
        Self::parse_table(TABLE).expect("valid latches.tsv")
    }

    pub(super) fn parse_table(text: &'static str) -> core::result::Result<Self, TsvError> {
        let mut entries = Vec::new();
        for row in gemdota_assets::tsv::rows(text) {
            let [key, distance, modifier, percent] = row
                .exact::<4>()
                .ok_or_else(|| TsvError::new("latches.tsv", row.line, "expected 4 columns"))?;
            let ability = AbilityId::from_key(key).ok_or_else(|| {
                TsvError::new("latches.tsv", row.line, format!("unknown ability {key:?}"))
            })?;
            let distance = match distance.strip_prefix('$') {
                None => {
                    let units = distance.parse::<i32>().map_err(|_| {
                        TsvError::new(
                            "latches.tsv",
                            row.line,
                            format!("invalid distance {distance:?}"),
                        )
                    })?;
                    Distance::Units(Fixed::from_int(units))
                }
                Some(name) => {
                    Growth::default()
                        .value(Inflictor::Ability(ability), name, None)
                        .ok_or_else(|| {
                            TsvError::new(
                                "latches.tsv",
                                row.line,
                                format!("missing ability value {key}.{name}"),
                            )
                        })?;
                    Distance::Value(name)
                }
            };
            let run = if modifier == "-" && percent == "-" {
                None
            } else if modifier == "-" {
                return Err(TsvError::new(
                    "latches.tsv",
                    row.line,
                    "percent specified without activity modifier",
                ));
            } else {
                let pct = percent.parse::<u32>().map_err(|_| {
                    TsvError::new(
                        "latches.tsv",
                        row.line,
                        format!("invalid rate percent {percent:?}"),
                    )
                })?;
                Some(LatchedRun {
                    modifier,
                    rate_bp: pct * 100,
                })
            };
            entries.push(Entry {
                ability,
                distance,
                run,
            });
        }
        Ok(Self(entries))
    }

    fn row_of(&self, with: Inflictor) -> Option<(Distance, Option<LatchedRun>)> {
        let Inflictor::Ability(ability) = with else {
            return None;
        };
        self.0
            .iter()
            .find(|entry| entry.ability == ability)
            .map(|entry| (entry.distance, entry.run))
    }
}

pub(super) fn held(table: &LatchTable, view: &WorldView, unit: &UnitView) -> Option<Hold> {
    let with = unit.summoned_by?;
    let (distance, run) = table.row_of(with)?;
    let host = host_of(view, unit)?;
    let distance = match distance {
        Distance::Units(units) => units,
        Distance::Value(name) => {
            let caster = unit
                .owner
                .and_then(|slot| view.player(slot)?.unit)
                .and_then(|id| view.unit(id));
            let growth = caster.map_or_else(Growth::default, |u| Growth::of(view, u.id));
            let level = caster.and_then(|u| match with {
                Inflictor::Ability(id) => u.abilities.iter().find(|a| a.id == id)?.level,
                _ => None,
            });
            growth.width(with, name, level)?
        }
    };
    Some(Hold {
        place: dotaoss_core::point_ahead(host.pos, host.facing, distance),
        facing: Angle {
            brads: host.facing.brads.wrapping_add(ABOUT),
        },
        run,
    })
}

/// Whom the unit hangs on: prefers the simulator's authoritative `UnitView.host` when present,
/// falling back to the nearest unit wearing the ability's effect from the same owner when a
/// synthetic or legacy snapshot omits `host`.
fn host_of<'a>(view: &'a WorldView, unit: &UnitView) -> Option<&'a UnitView> {
    if let Some(host_id) = unit.host {
        return view.unit(host_id);
    }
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

#[cfg(test)]
mod tests;
