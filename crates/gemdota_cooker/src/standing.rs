//! Units a map stands on itself: its towers and other buildings. A match simulates them, so they
//! are drawn as units, the way their map has them, and the cooked map has no copy of its own.
use super::{
    ambient::Rest,
    catalog::brads,
    fields::{Fields, fixed},
    world::entity_vec3,
};
use gemdota_assets::PlacedUnit;
use heatel::{
    kv3::Value,
    world::{EntityLump, PlacementSource},
};
use std::collections::BTreeSet;

/// Entity key for Dota's name of the unit an entity is.
pub(super) const UNIT_NAME_KEY: &str = "MapUnitName";

/// Class of an entity a match can fell.
pub(super) const TREE_CLASS: &str = "ent_dota_tree";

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
            let [x, y, z] = entity_vec3(entity, "origin")?;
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
                    z: fixed(z as f32, 16).ok()?,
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

/// The effect each of the `names` a map stands on itself has about it, such as the flames of a
/// tower.
pub(super) fn worn_effects(
    lumps: &[EntityLump],
    names: &BTreeSet<String>,
) -> BTreeSet<(String, String)> {
    let entities = lumps.iter().flat_map(|lump| &lump.entities);
    let worn = entities.filter_map(|entity| {
        let name = entity
            .text(UNIT_NAME_KEY)
            .filter(|name| names.contains(*name))?;
        let effect = entity
            .text("ambientfx")
            .filter(|effect| !effect.is_empty())?;
        Some((name.to_owned(), effect.to_owned()))
    });
    worn.collect()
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

/// What a placement of a map is drawn as. Each is drawn as one of these and as no other.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Placed {
    /// Part of the map, which nothing in a match changes.
    Scenery,
    /// Falls and grows back.
    Tree,
    /// Simulated by a match, which draws it itself.
    Unit,
    /// Plays something of its own the whole match long. What that does not move is drawn as scenery.
    Ambient,
}

impl Placed {
    pub(super) fn at(
        lumps: &[EntityLump],
        source: PlacementSource,
        units: &BTreeSet<String>,
    ) -> Self {
        let PlacementSource::Entity { lump, entity } = source else {
            return Self::Scenery;
        };
        let entity = lumps.get(lump).and_then(|lump| lump.entities.get(entity));
        let text = |key| entity.and_then(|entity| entity.text(key));
        if text(UNIT_NAME_KEY).is_some_and(|name| units.contains(name)) {
            Self::Unit
        } else if text("classname") == Some(TREE_CLASS) {
            Self::Tree
        } else if entity.and_then(Rest::of).is_some() {
            Self::Ambient
        } else {
            Self::Scenery
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{super::world::entity_lumps, *};
    use crate::Install;
    use dotaoss_core::{
        DEMO_ID, DIRE_ANCIENT, DOTA_ID, FILLER, LOTUS_POOL, MapDef, OUTPOST, RADIANT_ANCIENT,
        SHRINE, TWIN_GATE, WATCHER, barracks_key, map_of, template_key, tower_key,
    };
    use dotaoss_proto::{Team, Vec2};
    use std::path::PathBuf;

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
                z: 128 << 16,
                facing: 8192,
                colour: [206, 204, 192],
            },
        };
        assert_eq!(standing(entity(&[])), [expected]);
    }

    /// How high units stand while build 7029 runs, and where in the coordinates of its maps:
    /// GetAbsOrigin of every building of a match and of the two towers of the hero demo.
    const HEIGHTS: &str = "
        17.094 -7808,1056
        20.975 7918,-1524
        37.803 8167,-1142
        38.956 -8088,768
        98 -7548,4209
        101 7504,-4405
        128 -6501,-872 -6336,1856 -5275,6036 -3008,-2744 -1234,-1232 -671,7130 -360,-6256
        128 -128,6016 768,-7648 832,848 2704,2272 4860,-6379 6269,-2240 6400,384
        128 -1472,-1344 1024,320
        137.675 6528,-6592
        151.25 -6464,6656
        240 -6590,-4207 -5920,-5352 -5838,-4292 -5312,-4800 -4782,-5268 -4752,-6080
        248 5528,5000
        248.049 -2829,8463
        250.847 2802,-8449
        256 -6844,-3759 -6592,-3408 -6336,-3758 -5712,-4864 -5392,-5192 -5060,-4199 -4672,-4552
        256 -4640,-4144 -4280,-6360 -4279,-5853 -4265,-5162 -4096,-448 -3952,-6112 -3484,34
        256 -1527,3926 1032,-4260 2718,-657 3392,-448 3552,5776 3894,6025 3898,5496 4272,3759
        256 4336,4183 4702,3824 4944,4776 5280,4432 6064,3376 6336,3032 6592,3392
        256.038 4411,5753 4481,4989 5521,3949 6326,3798
        264.294 4894,4370
        270.518 3784,4718
        271.131 5286,3374
        280 -5598,-3711";

    /// How high [`HEIGHTS`] has what stands at a place of the simulation.
    fn height_at(place: [i32; 2]) -> Option<f64> {
        let near = |spot: &str| {
            let (x, y) = spot.split_once(',').unwrap();
            let spot = [x, y].map(|part| part.parse::<i32>().unwrap() + 9216);
            spot[0].abs_diff(place[0]) <= 1 && spot[1].abs_diff(place[1]) <= 1
        };
        HEIGHTS.trim().lines().find_map(|line| {
            let (height, spots) = line.trim().split_once(' ').unwrap();
            spots.split(' ').any(near).then(|| height.parse().unwrap())
        })
    }

    /// Every building a match on `map` simulates, but for the fountains, which its map does not
    /// place as units.
    fn simulated(map: &MapDef) -> Vec<(&'static str, Vec2)> {
        let sides = [
            (Team::Radiant, map.radiant_towers, RADIANT_ANCIENT),
            (Team::Dire, map.dire_towers, DIRE_ANCIENT),
        ];
        let mut units = Vec::new();
        for (side, (team, towers, ancient)) in sides.into_iter().enumerate() {
            let towers = towers.iter();
            units.extend(towers.map(|&(lane, tier, at)| (tower_key(team, lane, tier), at)));
            let barracks = map.barracks[side].iter();
            units
                .extend(barracks.map(|&(lane, ranged, at)| (barracks_key(team, lane, ranged), at)));
            units.extend(map.ancients[side].map(|at| (template_key(&ancient, team), at)));
            let fillers = map.fillers[side].iter();
            units.extend(fillers.map(|&at| (template_key(&FILLER, team), at)));
        }
        let gates = map.twin_gates.iter().map(|gate| gate.at);
        let outposts = map.outposts.iter().map(|outpost| outpost.at);
        for (def, places) in [
            (OUTPOST, outposts.collect()),
            (WATCHER, map.watchers.to_vec()),
            (SHRINE, map.shrines.to_vec()),
            (LOTUS_POOL, map.lotus_pools.to_vec()),
            (TWIN_GATE, gates.collect()),
        ] {
            let key = template_key(&def, Team::Neutral);
            units.extend(places.into_iter().map(|at| (key, at)));
        }
        let named = units.into_iter();
        named.map(|(name, at)| (name.unwrap(), at)).collect()
    }

    #[test]
    fn the_maps_of_build_7029_show_every_building_of_a_match_once_where_and_as_high_as_it_is() {
        let dota = PathBuf::from(std::env::var_os("DOTA_DIR").unwrap());
        let demo = "../dota_addons/hero_demo";
        let [match_map, demo_map] = [
            ("maps/dota.vpk", "maps/dota/world.vwrld_c"),
            (
                "maps/hero_demo_main.vpk",
                "maps/hero_demo_main/world.vwrld_c",
            ),
        ];
        for (id, root, (archive, path), count, left_to_the_map) in [
            (DOTA_ID, "", match_map, 68, 2),
            (DEMO_ID, demo, demo_map, 2, 0),
        ] {
            let buildings = simulated(map_of(id));
            assert_eq!(buildings.len(), count, "{path}");
            let names: BTreeSet<_> = buildings.iter().map(|&(name, _)| name.to_owned()).collect();

            let install = Install::open(&dota).unwrap();
            let install = install.overlay_at(dota.join(root), archive).unwrap();
            let lumps = entity_lumps(&install, path).unwrap();
            let units = standing_units(&lumps, &names, [9216, 9216]);
            for &(name, at) in &buildings {
                let [x, y] = [at.x, at.y].map(|part| part.raw >> 16);
                let mut here = units.iter().filter(|unit| {
                    let [there_x, there_y] = unit.placed.at;
                    let near = there_x.abs_diff(x) <= 1 && there_y.abs_diff(y) <= 1;
                    near && unit.placed.name == name
                });
                let unit = here.next();
                let unit = unit.unwrap_or_else(|| panic!("{name} at {x} {y} of {path}"));
                assert_eq!(here.count(), 0, "{name} at {x} {y} stands there twice");
                let height = height_at([x, y]).unwrap_or_else(|| panic!("{name} at {x} {y}"));
                let off = (f64::from(unit.placed.z) / 65536.0 - height).abs();
                assert!(off < 0.001, "{name} at {x} {y} is {off} off {height}");
            }
            assert_eq!(units.len(), buildings.len(), "{path}");
            let undrawn = units.iter().filter(|unit| unit.model.is_none());
            assert_eq!(undrawn.count(), left_to_the_map, "{path}");
            let shown = install.world(path).unwrap().geometry.placements;
            let shown = shown
                .iter()
                .filter(|placement| Placed::at(&lumps, placement.source, &names) == Placed::Unit);
            assert_eq!(shown.count(), buildings.len(), "{path}");
        }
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
