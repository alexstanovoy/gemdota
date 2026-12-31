//! What of a map moves by itself: its wildlife, its banners and camps, and the plants on its water.
//! A match knows nothing of it. The map tells what plays, and the model whether that moves it.
use super::{
    Install, Plan,
    chunks::{decode_model, resolve_skin, rigid_transform},
    fields::Fields,
    install::compiled,
    math::{entity_body, fmul},
    standing::Placed,
    world::entity_bool,
};
use crate::{Error, Result};
use gemdota_anim::{SequenceGraph, SequenceId};
use gemdota_assets::{
    AMBIENT_PHASES, AmbientProp, MAX_AMBIENT_PROPS, Model, StaticPropInstance, texture::Class,
};
use heatel::{
    kv3::Value,
    world::{EntityLump, PlacementSource, WorldPropPlacement},
};
use std::collections::{BTreeMap, BTreeSet};

const CREATURE_CLASS: &str = "ambient_creatures";
/// What the classes of props that can play something begin with.
const ANIMATED_PROP_CLASS: &str = "prop_dynamic";
const PLAYS_ON: &str = "ANIM_LOOP_MODE_LOOPING";
const PLAYS_ONCE: &str = "ANIM_LOOP_MODE_NOT_LOOPING";

/// What an entity plays while nothing happens to it.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Rest {
    /// A sequence or an activity of its model. Maps also have names that their models lack.
    name: String,
    /// Whether it plays on and on. None is as the sequence has it.
    repeats: Option<bool>,
}

impl Rest {
    /// None for an entity that only ever stands.
    pub(super) fn of(entity: &Value) -> Option<Self> {
        let text = |key| entity.text(key).unwrap_or_default();
        let class = text("classname");
        if class == CREATURE_CLASS {
            return Some(Self {
                name: text("DefaultAnim").to_owned(),
                repeats: None,
            });
        }
        class.starts_with(ANIMATED_PROP_CLASS).then(|| Self {
            name: text("IdleAnim").to_owned(),
            repeats: match text("IdleAnimationLoopMode") {
                PLAYS_ON => Some(true),
                PLAYS_ONCE => Some(false),
                _ => None,
            },
        })
    }

    /// The sequence of `graph` it is, if that goes on for as long as a match does. A model that has
    /// nothing of its name plays its first one, the way that one is made to be played.
    fn sequence(&self, graph: &SequenceGraph) -> Option<SequenceId> {
        let of_activity = || {
            let variants = graph.variants(graph.activity(&self.name)?)?;
            Some(variants.first()?.sequence)
        };
        let named = graph.sequence_named(&self.name).or_else(of_activity);
        let sequence = named.or_else(|| Some(graph.sequences().next()?.0))?;
        let own = || {
            let looping = graph
                .sequence(sequence)
                .is_some_and(|own| own.flags.looping);
            looping || graph.is_resting_loop_sequence(sequence)
        };
        // A map says how to repeat what it has left without a name as well.
        let repeats = self.repeats.filter(|_| named.is_some());
        repeats.unwrap_or_else(own).then_some(sequence)
    }
}

/// What of a model is shown, and what it plays.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Act {
    model: String,
    body: Option<u64>,
    rest: Rest,
}

/// An act that moves what is shown.
#[derive(Clone, Copy, Debug)]
struct Motion {
    sequence: u16,
    mask: u64,
    bone: u16,
    reach: f32,
}

/// None for one that moves nothing.
fn motion(install: &Install, model: &Model, act: &Act) -> Result<Option<Motion>> {
    let mask = model.body_mask(act.body).unwrap_or(model.default_mask);
    let vertices = shown_vertices(model, mask);
    let Some(bone) = heaviest_bone(&vertices) else {
        return Ok(None);
    };
    install.resource(&act.model, |resource| {
        let graph = SequenceGraph::read_lazy(resource)?;
        // A client would never show it, for it has no pose for all of the model.
        if graph.bind_pose().len() != model.bones.len() {
            return Err(Error::Invalid("bones of an ambient prop"));
        }
        let Some(sequence) = act.rest.sequence(&graph) else {
            return Ok(None);
        };
        let places = vertices.iter().map(|&(bone, _, at)| (bone, at));
        let sweep = graph
            .sweep(sequence, places)
            .ok_or(Error::Invalid("clip of an ambient prop"))?;
        Ok(sweep.moves.then_some(Motion {
            sequence: u16::try_from(sequence.index())
                .map_err(|_| Error::Limit("sequence of an ambient prop"))?,
            mask,
            bone,
            reach: sweep.reach,
        }))
    })
}

/// Every vertex the first level of a model shows, by each bone it hangs on with that share of it.
fn shown_vertices(model: &Model, mask: u64) -> Vec<(Option<u16>, u16, [f32; 3])> {
    let shown = model.levels().next().into_iter();
    let buffers = shown
        .flat_map(|level| model.visible(level, mask))
        .flat_map(|mesh| &mesh.buffers);
    let mut vertices = Vec::new();
    for buffer in buffers {
        for index in 0..buffer.positions.len() {
            let Some(place) = buffer.positions.get(index) else {
                continue;
            };
            let place = place.map(|axis| fmul(axis as f64, crate::chunks::INV_65536) as f32);
            let sets = [&buffer.skin, &buffer.secondary].into_iter();
            let before = vertices.len();
            for set in sets.filter_map(|set| set.get(index)) {
                let bones = set.joints.iter().zip(set.weights);
                let bones = bones.filter(|&(_, weight)| weight > 0);
                vertices.extend(bones.map(|(&bone, weight)| (Some(bone), weight, place)));
            }
            if vertices.len() == before {
                vertices.push((None, 0, place));
            }
        }
    }
    vertices
}

/// The bone that most of the vertices hang on.
fn heaviest_bone(vertices: &[(Option<u16>, u16, [f32; 3])]) -> Option<u16> {
    let mut weights: BTreeMap<u16, u64> = BTreeMap::new();
    for &(bone, weight, _) in vertices {
        if let Some(bone) = bone {
            *weights.entry(bone).or_default() += u64::from(weight);
        }
    }
    let heaviest = weights.into_iter().rev().max_by_key(|&(_, weight)| weight);
    heaviest.map(|(bone, _)| bone)
}

/// All that play a clip play it together, but for those that a map starts at random. These begin
/// apart from their neighbours, and alike in every cook of the map.
fn phase_of(own: &Value, [x, y, _]: [i32; 3]) -> u8 {
    if entity_bool(own, "randomizecycle") != Some(true) {
        return 0;
    }
    // Two large primes scatter neighbours all around.
    let mixed = ((x >> 16) as u32).wrapping_mul(2_654_435_761)
        ^ ((y >> 16) as u32).wrapping_mul(2_246_822_519);
    ((mixed >> 16) % u32::from(AMBIENT_PHASES)) as u8
}

impl Plan {
    /// Takes all that moves by itself out of what a map places. The rest stands still.
    pub(super) fn take_ambient(
        &mut self,
        install: &Install,
        lumps: &[EntityLump],
        placements: &mut Vec<WorldPropPlacement>,
    ) -> Result<Vec<AmbientProp>> {
        let mut motions = BTreeMap::new();
        let mut ambient = Vec::new();
        let mut still = Vec::with_capacity(placements.len());
        for placed in std::mem::take(placements) {
            match self.ambient_prop(install, lumps, &placed, &mut motions)? {
                Some(prop) => ambient.push(prop),
                None => still.push(placed),
            }
        }
        *placements = still;
        if ambient.len() > MAX_AMBIENT_PROPS {
            return Err(Error::Limit("ambient props of a map"));
        }
        Ok(ambient)
    }

    fn ambient_prop(
        &mut self,
        install: &Install,
        lumps: &[EntityLump],
        placed: &WorldPropPlacement,
        motions: &mut BTreeMap<Act, Option<(Motion, Model)>>,
    ) -> Result<Option<AmbientProp>> {
        let PlacementSource::Entity { lump, entity } = placed.source else {
            return Ok(None);
        };
        if Placed::at(lumps, placed.source, &BTreeSet::new()) != Placed::Ambient {
            return Ok(None);
        }
        let own = &lumps[lump].entities[entity];
        // A body has neither other materials than its own nor a stretch along one axis alone.
        let (Some(rest), Some((origin_q16, rotation, scale)), true) = (
            Rest::of(own),
            rigid_transform(placed.transform),
            placed.material_overrides.is_empty() && placed.draw_call.is_none(),
        ) else {
            return Ok(None);
        };
        let act = Act {
            model: compiled(&placed.model),
            body: entity_body(lumps, placed.source),
            rest,
        };
        if !motions.contains_key(&act) {
            let model = decode_model(install, &act.model)?.model;
            let motion = motion(install, &model, &act)?;
            motions.insert(act.clone(), motion.map(|motion| (motion, model)));
        }
        let Some((motion, model)) = &motions[&act] else {
            return Ok(None);
        };
        let skin = resolve_skin(model, placed.skin.as_deref());
        self.wear(&act.model, skin)?;
        let reach = libm::ceil(fmul(f64::from(motion.reach), f64::from(scale)));
        if reach > f64::from(i16::MAX) {
            return Err(Error::Limit("reach of an ambient prop"));
        }
        let shows = |key| entity_bool(own, key) != Some(false);
        Ok(Some(AmbientProp {
            model: self.model(&act.model, Class::World)?,
            skin: u16::try_from(skin).map_err(|_| Error::Limit("skin of an ambient prop"))?,
            mask: motion.mask,
            sequence: motion.sequence,
            bone: motion.bone,
            phase: phase_of(own, origin_q16),
            place: StaticPropInstance {
                origin_q16,
                rotation,
                scale,
                radius: reach.max(1.0) as u16,
                tint: placed.tint,
            },
            by_day: shows("showatday"),
            by_night: shows("showatnight"),
            in_fog: shows("show_in_fog"),
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::{super::world::entity_lumps, *};
    use gemdota_assets::Tier;
    use std::path::PathBuf;

    /// What a map has of its own that moves, and what is left of all it places.
    fn cooked(root: &str, archive: &str, path: &str) -> (Vec<AmbientProp>, Vec<String>, usize) {
        let dota = PathBuf::from(std::env::var_os("DOTA_DIR").unwrap());
        let install = Install::open(&dota).unwrap();
        let install = install.overlay_at(dota.join(root), archive).unwrap();
        let lumps = entity_lumps(&install, path).unwrap();
        let mut placements = install.world(path).unwrap().geometry.placements;
        let before = placements.len();
        let mut plan = Plan::new(Tier::Bc, 0);
        let ambient = plan
            .take_ambient(&install, &lumps, &mut placements)
            .unwrap();
        assert_eq!(ambient.len() + placements.len(), before, "{path}");
        let moved = |prop: &AmbientProp| {
            let path = plan.pending_path(prop.model.id()).unwrap();
            let name = path.rsplit('/').next().unwrap();
            name.trim_end_matches(".vmdl_c").to_owned()
        };
        let names = ambient.iter().map(moved).collect();
        let still = placements
            .iter()
            .filter(|placed| placed.classname.as_deref() == Some(CREATURE_CLASS));
        let still = still.count();
        (ambient, names, still)
    }

    fn count(names: &[String], of: &str) -> usize {
        names.iter().filter(|name| name.starts_with(of)).count()
    }

    #[test]
    fn all_that_moves_on_the_match_map_is_taken_out_of_its_scenery() {
        let (ambient, names, still) = cooked("", "maps/dota.vpk", "maps/dota/world.vwrld_c");
        let kinds: BTreeSet<_> = names.iter().collect();
        assert_eq!(still, 0, "no animal stands frozen");
        assert_eq!(count(&names, "wildlife_"), 228);
        assert_eq!(count(&names, "banner_"), 43);
        assert_eq!(count(&names, "neutral_creep_camp"), 35);
        assert_eq!(count(&names, "neutral_stash_"), 4);
        assert_eq!(count(&names, "lily_pads"), 97);
        // Their bones stay in place and only turn.
        assert_eq!(count(&names, "cattails"), 117);
        assert_eq!((ambient.len(), kinds.len()), (524, 25));
    }

    #[test]
    fn what_only_could_move_stays_in_the_scenery() {
        let (_, names, _) = cooked("", "maps/dota.vpk", "maps/dota/world.vwrld_c");
        for still in [
            "neutral_creep_camp001e",
            "divine_sentinel",
            "radiant_endcam",
        ] {
            assert_eq!(count(&names, still), 0, "{still}");
        }
    }

    #[test]
    fn the_map_of_the_hero_demo_has_its_own_wildlife() {
        let (ambient, names, still) = cooked(
            "../dota_addons/hero_demo",
            "maps/hero_demo_main.vpk",
            "maps/hero_demo_main/world.vwrld_c",
        );
        assert_eq!(still, 0);
        assert_eq!(count(&names, "wildlife_"), 20);
        assert_eq!(ambient.len(), 36);
    }

    #[test]
    fn a_fish_that_swims_along_the_river_reaches_as_far_as_it_swims() {
        let (ambient, names, _) = cooked("", "maps/dota.vpk", "maps/dota/world.vwrld_c");
        let reach = |of: &str| {
            let props = ambient.iter().zip(&names);
            let own = props.filter(|(_, name)| name.starts_with(of));
            own.map(|(prop, _)| prop.place.radius).max().unwrap()
        };
        assert!((5_000..7_000).contains(&reach("wildlife_fish001")));
        assert!((100..400).contains(&reach("wildlife_birdsmall")));
    }

    #[test]
    fn animals_keep_the_hours_of_the_map_and_never_show_in_the_fog() {
        let (ambient, names, _) = cooked("", "maps/dota.vpk", "maps/dota/world.vwrld_c");
        let by_time = |of: &str| {
            let props = ambient.iter().zip(&names);
            let own = props.filter(|(_, name)| name.starts_with(of));
            let times: BTreeSet<_> = own.map(|(prop, _)| (prop.by_day, prop.by_night)).collect();
            times
        };
        assert_eq!(by_time("wildlife_birdsmall"), [(true, false)].into());
        assert_eq!(by_time("banner_"), [(true, true)].into());
        assert_eq!(by_time("wildlife_rat"), [(false, true)].into());
        assert_eq!(by_time("wildlife_spider"), [(true, true)].into());
        // Dota never shows them either: its logs of whole matches have none of them.
        assert_eq!(by_time("wildlife_fish005"), [(false, false)].into());
        for (prop, name) in ambient.iter().zip(&names) {
            assert_eq!(prop.in_fog, !name.starts_with("wildlife_"), "{name}");
        }
    }

    #[test]
    fn banners_of_a_map_wave_together_as_all_that_it_does_not_start_at_random() {
        let (ambient, _, _) = cooked("", "maps/dota.vpk", "maps/dota/world.vwrld_c");
        let phases: BTreeSet<_> = ambient.iter().map(|prop| prop.phase).collect();
        assert_eq!(phases, [0].into());
    }

    #[test]
    fn what_a_map_starts_at_random_begins_at_all_the_moments_there_are() {
        let begin = |random| {
            let own = entity(&[("randomizecycle", random)]);
            let row = (0..200).map(|x| phase_of(&own, [(x * 90) << 16, 0, 0]));
            row.collect::<BTreeSet<_>>()
        };
        assert_eq!(begin("1"), (0..AMBIENT_PHASES).collect());
        assert_eq!(begin("0"), [0].into());
    }

    #[test]
    fn a_model_that_has_other_bones_than_its_clips_is_not_cooked() {
        let dota = PathBuf::from(std::env::var_os("DOTA_DIR").unwrap());
        let install = Install::open(&dota).unwrap();
        let act = Act {
            model: "models/props_teams/banner_radiant.vmdl_c".to_owned(),
            body: None,
            rest: Rest {
                name: "banner_radiant_idle".to_owned(),
                repeats: Some(true),
            },
        };
        let mut model = decode_model(&install, &act.model).unwrap().model;
        assert!(motion(&install, &model, &act).unwrap().is_some());
        model.bones.pop();
        let refused = motion(&install, &model, &act).unwrap_err().to_string();
        assert!(refused.contains("bones of an ambient prop"), "{refused}");
    }

    fn entity(keys: &[(&str, &str)]) -> Value {
        Value::object(keys.iter().map(|&(key, value)| (key, Value::from(value))))
    }

    #[test]
    fn a_map_names_what_animals_and_props_play_by_keys_of_their_own() {
        let rest = |keys: &[_]| Rest::of(&entity(keys));
        let named = |name: &str, repeats| {
            let name = name.to_owned();
            Some(Rest { name, repeats })
        };
        let animal = ("classname", CREATURE_CLASS);
        let prop = ("classname", "prop_dynamic_clientside");
        assert_eq!(
            rest(&[animal, ("DefaultAnim", "swim")]),
            named("swim", None)
        );
        assert_eq!(rest(&[prop, ("DefaultAnim", "swim")]), named("", None));
        let looped = [
            prop,
            ("IdleAnim", "sway"),
            ("IdleAnimationLoopMode", PLAYS_ON),
        ];
        assert_eq!(rest(&looped), named("sway", Some(true)));
        let once = [
            prop,
            ("IdleAnim", "open"),
            ("IdleAnimationLoopMode", PLAYS_ONCE),
        ];
        assert_eq!(rest(&once), named("open", Some(false)));
        assert_eq!(
            rest(&[("classname", "prop_static"), ("IdleAnim", "sway")]),
            None
        );
    }
}
