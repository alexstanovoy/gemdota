//! Expectations transcribed directly from the 7.42a build 6997 KV, ASEQ and ANIM tables.
mod support;

use gemdota2_anim::*;
use support::{Install, hero};

#[test]
fn script_preserves_three_gesture_slots_absence_levels_and_channels() {
    let install = Install::open();
    let abilities = install.script("scripts/npc/npc_abilities.txt");
    let global = abilities.get("DOTAAbilities").unwrap();
    let rows = [
        (
            "axe",
            "axe_berserkers_call",
            "ACT_DOTA_OVERRIDE_ABILITY_1",
            Some(GestureSlot::Default),
            300_000,
        ),
        (
            "abaddon",
            "abaddon_borrowed_time",
            "ACT_DOTA_CAST_ABILITY_4",
            Some(GestureSlot::Absolute),
            0,
        ),
        (
            "kez",
            "kez_switch_weapons",
            "ACT_DOTA_CAST_ABILITY_5",
            Some(GestureSlot::Attack),
            0,
        ),
        (
            "pudge",
            "pudge_meat_hook",
            "ACT_DOTA_CAST_ABILITY_1",
            None,
            300_000,
        ),
        (
            "faceless_void",
            "faceless_void_chronosphere",
            "ACT_DOTA_CAST_ABILITY_4",
            None,
            350_000,
        ),
        (
            "phoenix",
            "phoenix_supernova",
            "ACT_DOTA_CAST_ABILITY_5",
            None,
            10_000,
        ),
        (
            "legion_commander",
            "legion_commander_duel",
            "ACT_DOTA_CAST_ABILITY_4",
            None,
            300_000,
        ),
    ];
    for (name, key, activity, slot, point) in rows {
        let file = install.hero(name);
        let unit = hero(&file, name);
        let animation = AbilityAnimation::read(global, unit, key).unwrap().unwrap();
        assert_eq!(animation.cast, Some(activity));
        assert_eq!(animation.gesture, slot);
        assert_eq!(animation.cast_point(1), Some(Span(point)));
        assert_eq!(animation.channel, None);
    }
    let file = install.hero("pudge");
    let unit = hero(&file, "pudge");
    let binding = AbilityAnimation::read(global, unit, "pudge_dismember")
        .unwrap()
        .unwrap();
    assert_eq!(binding.channel, Some("ACT_DOTA_CHANNEL_ABILITY_4"));
    assert_eq!(binding.cast_point(3), Some(Span(300_000)));
    assert_eq!(binding.cast_point(0), None);
    assert_eq!(binding.cast_point(4), None);
    assert_eq!(attack_point(unit, None).unwrap(), Some(Span(500_000)));
    assert_eq!(
        AbilityAnimation::read(global, unit, "missing").unwrap(),
        None
    );
}

fn load(install: &Install, name: &str) -> SequenceGraph {
    let file = install.hero(name);
    let model = hero(&file, name).get("Model").unwrap().as_str().unwrap();
    let bytes = install.bytes(&format!("{model}_c"));
    SequenceGraph::read(&heatel::Resource::parse(&bytes).unwrap())
        .unwrap_or_else(|e| panic!("{model}: {e}"))
}

const KEY: DrawKey = DrawKey {
    match_id: MatchId(0),
    perspective: Perspective(0),
    instance: InstanceId(0),
    occurrence: OccurrenceId(0),
    role: 0,
    path: 0,
    ordinal: 0,
};

#[test]
fn axe_attack_eligibility_and_upper_body_weights_follow_aseq() {
    let graph = load(&Install::open(), "axe");
    let attack = graph.activity("ACT_DOTA_ATTACK").unwrap();
    let options = |modifiers: &[ModifierId]| {
        graph
            .candidates(attack, modifiers)
            .unwrap()
            .map(|v| (v.sequence.index(), v.weight))
            .collect::<Vec<_>>()
    };
    assert_eq!(options(&[]), [(19, 5), (20, 2)]);
    let injured = graph.modifier("injured").unwrap();
    assert_eq!(options(&[injured]), [(9, 5)]);
    assert_eq!(graph.select(attack, &[], KEY).unwrap().index(), 19);
    assert_eq!(graph.select(attack, &[injured], KEY).unwrap().index(), 9);
    let gesture = graph.sequence_named("berserkers_call").unwrap();
    let mask = graph
        .mask(graph.sequence(gesture).unwrap().mask.unwrap())
        .unwrap();
    assert_eq!(mask.weights[0].bits(), 16384);
    assert_eq!(mask.weights[1], Weight::ONE);
    assert_eq!(mask.weights[25], Weight::ZERO);
    assert_eq!(mask.weights[26], Weight::ZERO);
    assert_eq!(graph.mask_count(), 2);
    assert_eq!(graph.clip_count(), 72);
    assert_eq!(graph.sequence_count(), 73);
}

#[test]
fn hero_cast_binds_installed_sequence_or_reports_the_missing_activity() {
    let install = Install::open();
    let abilities = install.script("scripts/npc/npc_abilities.txt");
    let global = abilities.get("DOTAAbilities").unwrap();
    for (name, key, index, sequence, frames) in [
        (
            "faceless_void",
            "faceless_void_chronosphere",
            10,
            "chronosphere_anim",
            21,
        ),
        (
            "phoenix",
            "phoenix_supernova",
            14,
            "cast5_supernova_start_anim",
            21,
        ),
        (
            "legion_commander",
            "legion_commander_duel",
            27,
            "legion_commander_duel_anim",
            40,
        ),
    ] {
        let graph = load(&install, name);
        let file = install.hero(name);
        let binding = AbilityAnimation::read(global, hero(&file, name), key)
            .unwrap()
            .unwrap();
        let id = graph
            .select(graph.activity(binding.cast.unwrap()).unwrap(), &[], KEY)
            .unwrap();
        assert_eq!(id.index(), index);
        let seq = graph.sequence(id).unwrap();
        assert_eq!(seq.name, sequence);
        let [Source::Clip(clip)] = seq.grid.cells() else {
            panic!("expected one clip")
        };
        assert_eq!(graph.clip(*clip).unwrap().frames, frames);
    }
    let graph = load(&install, "pudge");
    let file = install.hero("pudge");
    let hook = AbilityAnimation::read(global, hero(&file, "pudge"), "pudge_meat_hook")
        .unwrap()
        .unwrap();
    assert!(graph.activity(hook.cast.unwrap()).is_none());
    let start = graph
        .select(
            graph.activity("ACT_DOTA_OVERRIDE_ABILITY_1").unwrap(),
            &[],
            KEY,
        )
        .unwrap();
    assert_eq!(start.index(), 13);
    assert_eq!(
        graph.sequence(start).unwrap().name,
        "pudge_meathook_start_anim"
    );
    let skin = graph.modifier("ti10_hook").unwrap();
    let variant = graph
        .select(
            graph.activity("ACT_DOTA_OVERRIDE_ABILITY_1").unwrap(),
            &[skin],
            KEY,
        )
        .unwrap();
    assert_eq!(variant.index(), 40);
}

#[test]
fn pudge_walk_retains_nested_turn_grid_and_exact_left_right_weights() {
    let graph = load(&Install::open(), "pudge");
    let walk = graph
        .select(graph.activity("ACT_DOTA_RUN").unwrap(), &[], KEY)
        .unwrap();
    assert_eq!(walk.index(), 34);
    let layer = &graph.sequence(walk).unwrap().layers[0];
    let Source::Sequence(turns) = layer.target else {
        panic!("expected a nested sequence")
    };
    assert_eq!(turns.index(), 256);
    let seq = graph.sequence(turns).unwrap();
    assert!(seq.flags.delta);
    let parameter = graph.parameter("turn").unwrap();
    let mut pose = PoseInputs::new(&graph);
    for (travel, expected) in [
        (-32, vec![(30, 65536)]),
        (-16, vec![(30, 32768), (31, 32768)]),
        (0, vec![(31, 65536)]),
        (8, vec![(31, 49152), (32, 16384)]),
        (32, vec![(32, 65536)]),
    ] {
        pose.set(parameter, PoseValue::turn(travel, 32).unwrap())
            .unwrap();
        let samples = seq
            .grid
            .samples(&pose)
            .map(|s| {
                let Source::Clip(c) = s.source else {
                    panic!("expected clip")
                };
                (c.index(), s.weight.bits())
            })
            .collect::<Vec<_>>();
        assert_eq!(samples, expected);
    }
    assert_eq!(PoseValue::turn(0, 0), None);
}
