//! Units a map stands on itself: its towers and other buildings. A match simulates them, so they
//! are drawn as units, the way their map has them, and the cooked map has no copy of its own.
use super::{
    catalog::brads,
    fields::{Fields, fixed},
    world::entity_vec3,
};
use gemdota2_assets::PlacedUnit;
use heatel::{
    kv3::Value,
    world::{EntityLump, PlacementSource},
};
use std::collections::BTreeSet;

/// Entity key for Dota's name of the unit an entity is.
pub(super) const UNIT_NAME_KEY: &str = "MapUnitName";

/// A unit and the model its map gives it, which its definition may not name.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct StandingUnit {
    /// None for one that only the map can show: a unit's body has neither the map's stretching
    /// nor its choice of skins.
    pub model: Option<String>,
    pub placed: PlacedUnit,
}

/// The units of `names` a map has, moved by `sim_offset` to where the match has them.
pub(super) fn standing_units(
    lumps: &[EntityLump],
    names: &BTreeSet<String>,
    sim_offset: [i32; 2],
) -> Vec<StandingUnit> {
    let entities = lumps.iter().flat_map(|lump| &lump.entities);
    let mut units: Vec<_> = entities
        .filter_map(|entity| {
            let name = entity.text(UNIT_NAME_KEY)?;
            let model = entity
                .text("model")
                .filter(|path| path.ends_with(".vmdl"))?;
            let [x, y, _] = entity_vec3(entity, "origin")?;
            let [_, yaw, _] = entity_vec3(entity, "angles").unwrap_or_default();
            let whole = |number: f64| fixed(number as f32, 0).ok();
            let colour = entity_vec3(entity, "rendercolor").unwrap_or([255.0; 3]);
            names.contains(name).then_some(StandingUnit {
                model: plain(entity).then(|| model.to_owned()),
                placed: PlacedUnit {
                    name: name.to_owned(),
                    at: [
                        whole(x)?.checked_add(sim_offset[0])?,
                        whole(y)?.checked_add(sim_offset[1])?,
                    ],
                    facing: brads(yaw as f32).ok()?,
                    colour: colour
                        .map(|part| whole(part).map_or(255, |part| part.clamp(0, 255) as u8)),
                },
            })
        })
        .collect();
    units.sort_by_key(|unit| unit.placed.at);
    units
}

/// Whether what the map shows at an entity is its model as it is.
fn plain(entity: &Value) -> bool {
    let stretched = entity_vec3(entity, "scales").is_some_and(|scales| scales != [1.0; 3]);
    let skin = entity.get("skin").map(Value::unflagged);
    let dressed = match skin {
        Some(Value::String(skin)) => !matches!(skin.as_str(), "" | "0" | "default"),
        Some(skin) => skin.as_i64() != Some(0),
        None => false,
    };
    !stretched && !dressed
}

/// Whether a placement of a map is that of one of `units`.
pub(super) fn stands_for(
    lumps: &[EntityLump],
    source: PlacementSource,
    units: &BTreeSet<String>,
) -> bool {
    let PlacementSource::Entity { lump, entity } = source else {
        return false;
    };
    let entity = lumps.get(lump).and_then(|lump| lump.entities.get(entity));
    entity
        .and_then(|entity| entity.text(UNIT_NAME_KEY))
        .is_some_and(|name| units.contains(name))
}

#[cfg(test)]
mod tests {
    use super::{super::world::world_entity_keys, *};
    use crate::Install;
    use dotaoss_core::{DOTA_ID, barracks_key, map_of, tower_key};
    use dotaoss_proto::Team;

    const TOWER: &str = "tower";

    fn entity(keys: &[(&str, Value)]) -> Value {
        let own = [
            (UNIT_NAME_KEY, Value::from(TOWER)),
            ("model", Value::from("models/map_tower.vmdl")),
            ("origin", Value::from("-1233.999 -1231.998 128")),
            ("angles", Value::from("0 45 0")),
            ("rendercolor", Value::from("206 204 192")),
        ];
        // The last of two equal keys counts.
        Value::object(own.into_iter().chain(keys.iter().cloned()))
    }

    fn standing(entity: Value) -> Vec<StandingUnit> {
        let lumps = [EntityLump {
            entities: vec![entity],
            children: Vec::new(),
        }];
        standing_units(&lumps, &BTreeSet::from([TOWER.to_owned()]), [9216, 9216])
    }

    #[test]
    fn a_unit_stands_where_and_as_its_map_has_it() {
        let expected = StandingUnit {
            model: Some("models/map_tower.vmdl".to_owned()),
            placed: PlacedUnit {
                name: TOWER.to_owned(),
                at: [7982, 7984],
                facing: 8192,
                colour: [206, 204, 192],
            },
        };
        assert_eq!(standing(entity(&[])), [expected]);
    }

    #[test]
    fn the_map_of_build_7029_shows_every_tower_and_barracks_of_a_match_once_where_that_has_it() {
        let map = map_of(DOTA_ID);
        let mut buildings = Vec::new();
        for (team, towers, barracks) in [
            (Team::Radiant, map.radiant_towers, map.barracks[0]),
            (Team::Dire, map.dire_towers, map.barracks[1]),
        ] {
            let towers = towers.iter();
            buildings.extend(towers.map(|&(lane, tier, at)| (tower_key(team, lane, tier), at)));
            let barracks = barracks.iter();
            buildings
                .extend(barracks.map(|&(lane, ranged, at)| (barracks_key(team, lane, ranged), at)));
        }
        let names: BTreeSet<_> = buildings
            .iter()
            .map(|(name, _)| name.unwrap().to_owned())
            .collect();

        let install = Install::open(std::env::var_os("DOTA_DIR").unwrap());
        let install = install.unwrap().overlay("maps/dota.vpk").unwrap();
        let path = "maps/dota/world.vwrld_c";
        let lumps = install
            .entities_with_keys(path, &world_entity_keys())
            .unwrap();
        let units = standing_units(&lumps, &names, [9216, 9216]);
        for (name, at) in &buildings {
            let [x, y] = [at.x, at.y].map(|part| part.raw >> 16);
            let here = units.iter().filter(|unit| {
                let near = unit.placed.at[0].abs_diff(x) <= 1 && unit.placed.at[1].abs_diff(y) <= 1;
                near && Some(unit.placed.name.as_str()) == *name && unit.model.is_some()
            });
            assert_eq!(here.count(), 1, "{name:?} at {x} {y}");
        }
        assert_eq!(units.len(), buildings.len());
        let shown = install.world(path).unwrap().geometry.placements;
        let shown = shown
            .iter()
            .filter(|placed| stands_for(&lumps, placed.source, &names));
        assert_eq!(shown.count(), buildings.len());
    }

    #[test]
    fn a_unit_its_map_stretches_or_dresses_is_left_to_the_map() {
        for (key, value) in [("scales", "1.1 1.1 0.9"), ("skin", "1")] {
            let units = standing(entity(&[(key, Value::from(value))]));
            assert_eq!(units.len(), 1, "{key}");
            assert_eq!(units[0].model, None, "{key}");
        }
    }

    #[test]
    fn what_no_match_simulates_is_not_a_unit() {
        let units = standing(entity(&[(UNIT_NAME_KEY, Value::from("statue"))]));
        assert_eq!(units, []);
    }
}
