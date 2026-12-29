//! Expectations transcribed directly from the 7.42a build 6997 KV, ASEQ and ANIM tables.

use crate::shared_install as install;
use crate::support::{Install, hero};
use gemdota2_anim::*;

fn enabled_units(install: &Install) -> impl Iterator<Item = (heatel::keyvalues::Kv, String)> + '_ {
    install
        .pak
        .entries()
        .filter(|e| e.dir() == "scripts/npc/heroes" && e.ext() == "txt")
        .filter_map(|entry| {
            let path = entry.path();
            let key = path.rsplit_once('/')?.1.trim_end_matches(".txt");
            let file = install.script(&path);
            let unit = file.get("DOTAHeroes")?.get(key)?;
            (unit.get("Enabled")?.as_str()? == "1").then(|| (file, key.to_owned()))
        })
}

#[test]
fn script_preserves_three_gesture_slots_absence_levels_and_channels() {
    let install = install();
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
    let graph = load(install(), "axe");
    let attack = graph.activity("ACT_DOTA_ATTACK").unwrap();
    assert!(
        graph
            .activities()
            .any(|(name, id)| name == "ACT_DOTA_ATTACK" && id == attack)
    );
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
    assert_eq!(graph.clip_count(), 74);
    assert_eq!(graph.sequence_count(), 75);
}

#[test]
fn hero_cast_binds_installed_sequence_or_reports_the_missing_activity() {
    let install = install();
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
        let graph = load(install, name);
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
    let graph = load(install, "pudge");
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
    let graph = load(install(), "pudge");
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

#[test]
fn axe_first_and_last_keys_and_ground_speed_come_from_anim() {
    let graph = load(install(), "axe");
    let id = graph.sequence_named("attack_main_anim").unwrap();
    let [Source::Clip(id)] = graph.sequence(id).unwrap().grid.cells() else {
        panic!("clip")
    };
    let clip = graph.clip(*id).unwrap();
    let root = graph.bone("root").unwrap();
    let first = clip.sample(root, Cycle::ZERO, BonePose::IDENTITY).unwrap();
    let last = clip.sample(root, Cycle::END, BonePose::IDENTITY).unwrap();
    assert_eq!(clip.duration, Span(1_100_000));
    assert_eq!(first.translation, [-632_967, -707_375, 5_035_394]);
    assert_eq!(last.translation, [-702_701, -852_150, 4_954_809]);
    let haste = graph.sequence_named("run_haste").unwrap();
    let [Source::Clip(id)] = graph.sequence(haste).unwrap().grid.cells() else {
        panic!("clip")
    };
    // 360 inches in 20 frames at 30 fps.
    let clip = graph.clip(*id).unwrap();
    assert_eq!(clip.ground_speed, Some(Speed(540 << 16)));
    let rate = clip.walk_rate(Speed(270 << 16)).unwrap();
    assert_eq!(
        Timing {
            at: GameTime(0),
            age: Age::ZERO,
            rate
        }
        .age_at(GameTime(500_000))
        .unwrap()
        .micros(),
        250_000
    );
}

#[test]
fn hook_attachment_uses_the_installed_bone_offset_and_actor_transform() {
    use glam::{Mat4, Vec3};
    let graph = load(install(), "pudge");
    let hook = graph.attachment("attach_hook").unwrap();
    let weapon = graph.bone("weapon_rt_1").unwrap();
    assert_eq!(weapon.index(), 8);
    let mut matrices = BoneMatrices::new(&graph);
    matrices.solve(&graph, graph.bind_pose()).unwrap();
    let entity = Mat4::from_scale_rotation_translation(
        Vec3::splat(2.0),
        glam::Quat::IDENTITY,
        Vec3::new(-15., 30., 80.),
    );
    let at = matrices.attachment_world(&graph, hook, entity).unwrap();
    let bone = matrices.model()[weapon.index()];
    // attach_hook is a zero-offset, single-bone attachment in the VMDL.
    assert_eq!(at.w_axis, (entity * bone).w_axis);
    let map = Wearable::new(&graph, &graph);
    let mut merged = BoneMatrices::new(&graph);
    map.solve(&matrices, graph.bind_pose(), &mut merged)
        .unwrap();
    assert_eq!(matrices.model(), merged.model());
    assert_eq!(matrices.palette(), merged.palette());
    assert!(matrices.attachment_world(&graph, hook, Mat4::NAN).is_none());
}

#[test]
fn full_and_partial_gesture_use_the_same_mask_at_the_sampled_keys() {
    let graph = load(install(), "axe");
    let mut sampler = PoseSampler::new(&graph);
    let drivers = PoseInputs::new(&graph);
    let attack = graph.sequence_named("attack_main_anim").unwrap();
    let call = graph.sequence_named("berserkers_call").unwrap();
    let [Source::Clip(id)] = graph.sequence(call).unwrap().grid.cells() else {
        panic!("clip")
    };
    let clip = graph.clip(*id).unwrap();
    sampler
        .layer(attack, Cycle::END, Weight::ONE, &drivers)
        .unwrap();
    let base = sampler.local().to_vec();
    sampler
        .layer(call, Cycle::ZERO, Weight::ONE, &drivers)
        .unwrap();
    let root = graph.bone("root").unwrap();
    let spine = graph.bone("spine1").unwrap();
    assert_eq!(
        sampler.local()[root.index()].translation,
        [-685_268, -815_957, 4_974_955]
    );
    assert_eq!(
        sampler.local()[spine.index()],
        clip.sample(spine, Cycle::ZERO, base[1]).unwrap()
    );
    assert_eq!(sampler.local()[25..28], base[25..28]);
    sampler.reset();
    assert_eq!(sampler.local(), graph.bind_pose());
}

/// The weapon Lone Druid throws turns about its only bone.
#[test]
fn a_model_poses_in_one_sequence_alone_which_starts_over_when_told_to() {
    let bytes = install().bytes("models/heroes/lone_druid/lone_druid_weapon_fx.vmdl_c");
    let graph = SequenceGraph::read_lazy(&heatel::Resource::parse(&bytes).unwrap()).unwrap();
    let posed = |name, micros, looping| {
        let sequence = graph.sequence_named(name).unwrap();
        let elapsed = Age::from_micros(micros).unwrap();
        graph.pose(sequence, elapsed, looping).unwrap().palette()[0]
    };
    let spin = "lone_druid_weapon_fx_anim";
    let sequence = graph.sequence_named(spin).unwrap();
    let length = graph.duration(sequence, &PoseInputs::new(&graph)).unwrap();
    let (length, part) = (u64::from(length.0), u64::from(length.0) / 5);
    assert!(posed("bindPose", part, true).abs_diff_eq(glam::Mat4::IDENTITY, 1e-4));
    let turned = posed(spin, part, true);
    assert!(!turned.abs_diff_eq(posed(spin, 0, true), 0.5));
    assert!(turned.abs_diff_eq(posed(spin, length + part, true), 1e-4));
}

#[test]
fn walk_uses_all_authored_turn_keys_as_deltas_over_the_same_base() {
    let graph = load(install(), "pudge");
    let mut sampler = PoseSampler::new(&graph);
    let mut drivers = PoseInputs::new(&graph);
    let parameter = graph.parameter("turn").unwrap();
    let walk = graph.sequence_named("pudge_walkN_anim").unwrap();
    assert_eq!(graph.duration(walk, &drivers), Some(Span(1_000_000)));
    let [Source::Clip(walk_clip)] = graph.sequence(walk).unwrap().grid.cells() else {
        panic!("walk")
    };
    let walk_clip = graph.clip(*walk_clip).unwrap();
    let turns = graph.sequence_named("turns").unwrap();
    let grid = &graph.sequence(turns).unwrap().grid;
    let mut poses = Vec::new();
    for (cell, angle) in [-65536, 0, 65536].into_iter().enumerate() {
        let Source::Clip(turn) = grid.cells()[cell] else {
            panic!("turn")
        };
        let turn = graph.clip(turn).unwrap();
        sampler.reset();
        drivers.set(parameter, PoseValue(angle)).unwrap();
        sampler
            .layer(walk, Cycle::ZERO, Weight::ONE, &drivers)
            .unwrap();
        for (i, &base) in graph.bind_pose().iter().enumerate() {
            let stride = walk_clip.bones[i].sample(Span(0), base);
            let delta = turn.bones[i].sample(Span(0), BonePose::IDENTITY);
            let expected = stride.add_delta(delta, Weight::ONE);
            assert_eq!(sampler.local()[i], expected, "bone {i}, turn {angle}");
        }
        poses.push(sampler.local().to_vec());
    }
    assert_ne!(poses[0], poses[2]);
}

fn intent(activity: ActivityId, at: i64, occurrence: u64) -> AnimIntent<'static> {
    AnimIntent {
        selection: Selection::Activity(activity, &[]),
        phase: Phase::Rest,
        key: DrawKey {
            occurrence: OccurrenceId(occurrence),
            ..KEY
        },
        timing: Timing {
            at: GameTime(at),
            age: Age::ZERO,
            rate: Rate::NORMAL,
        },
    }
}

#[test]
fn cast_uses_the_authored_fade_and_leaves_the_walk_in_its_own_slot() {
    let graph = load(install(), "nevermore");
    let mut animator = Animator::new(&graph);
    let walk = graph.activity("ACT_DOTA_RUN").unwrap();
    let raze = graph.activity("ACT_DOTA_RAZE_1").unwrap();
    let base = animator
        .start(
            Slot::Base,
            AnimIntent {
                phase: Phase::Walk,
                ..intent(walk, -300_000, 1)
            },
        )
        .unwrap();
    dispatch_before(&mut animator, 0);
    let placement = GestureSlots::new(2, 5, 8).unwrap();
    let slot = placement.slot(GestureSlot::Default);
    let cast = animator
        .start(
            slot,
            AnimIntent {
                phase: Phase::Cast,
                ..intent(raze, 0, 2)
            },
        )
        .unwrap();
    let half = animator.state(GameTime(25_000)).unwrap();
    assert_eq!(half.current(slot).unwrap().weight.bits(), 32768);
    let point = animator.state(GameTime(550_000)).unwrap();
    assert_eq!(point.current(slot).unwrap().sequence.index(), 24);
    assert_eq!(point.current(slot).unwrap().weight, Weight::ONE);
    assert_eq!(point.current(Slot::Base).unwrap().handle, base);
    assert!(point.current(placement.slot(GestureSlot::Attack)).is_none());
    assert!(
        point
            .current(placement.slot(GestureSlot::Absolute))
            .is_none()
    );
    let mut sampler = PoseSampler::new(&graph);
    sampler.sample(point).unwrap();
    let at_point = sampler.local().to_vec();
    sampler.sample(half).unwrap();
    sampler.sample(point).unwrap();
    assert_eq!(sampler.local(), at_point);
    dispatch_before(&mut animator, 550_000);
    animator
        .stop(cast, GameTime(550_000), Stop::Fade(Span(80_000)))
        .unwrap();
    assert!(
        animator
            .state(GameTime(550_000))
            .unwrap()
            .current(slot)
            .is_none()
    );
    assert_eq!(
        animator
            .state(GameTime(590_000))
            .unwrap()
            .layers(slot)
            .next()
            .unwrap()
            .weight
            .bits(),
        32768
    );
    assert_eq!(
        animator
            .state(GameTime(630_000))
            .unwrap()
            .layers(slot)
            .count(),
        0
    );
    assert_eq!(GestureSlots::new(0, 0, 1), None);
    assert_eq!(Slot::overlay(9), None);
}

#[test]
fn interrupted_crossfade_keeps_both_poses_and_rejects_the_old_stop() {
    let graph = load(install(), "axe");
    let mut animator = Animator::new(&graph);
    let rest = graph.activity("ACT_DOTA_IDLE").unwrap();
    let walk = graph.activity("ACT_DOTA_RUN").unwrap();
    let old = animator.start(Slot::Base, intent(rest, 0, 1)).unwrap();
    animator
        .start(Slot::Base, intent(walk, 200_000, 2))
        .unwrap();
    let half = animator.state(GameTime(300_000)).unwrap();
    let mut sampler = PoseSampler::new(&graph);
    sampler.sample(half).unwrap();
    let before = sampler.local().to_vec();
    assert_eq!(
        half.layers(Slot::Base)
            .map(|s| s.weight.bits())
            .collect::<Vec<_>>(),
        [32768, 32768]
    );
    dispatch_before(&mut animator, 300_000);
    animator
        .start(Slot::Base, intent(rest, 300_000, 3))
        .unwrap();
    let interrupted = animator.state(GameTime(300_000)).unwrap();
    sampler.sample(interrupted).unwrap();
    assert_eq!(sampler.local(), before);
    assert_eq!(
        animator.stop(old, GameTime(300_000), Stop::Snap),
        Err(AnimError::StaleHandle)
    );
    assert_eq!(
        animator
            .state(GameTime(500_000))
            .unwrap()
            .layers(Slot::Base)
            .count(),
        1
    );
    assert!(animator.state(GameTime(299_999)).is_none());
}

fn dispatch_before(animator: &mut Animator<'_>, time: i64) {
    for _ in 0..32 {
        let Some(next) = animator.next_marker().filter(|d| d.at < GameTime(time)) else {
            return;
        };
        animator.fire(next).unwrap();
    }
    panic!("unexpected number of markers before {time}");
}

#[test]
fn rate_change_before_a_footstep_then_hold_on_it_and_resume_at_eight_times() {
    let graph = load(install(), "pudge");
    let mut animator = Animator::new(&graph);
    let activity = graph.activity("ACT_DOTA_RUN").unwrap();
    let handle = animator.start(Slot::Base, intent(activity, 0, 1)).unwrap();
    let stale = animator.next_marker().unwrap();
    assert_eq!(stale.at, GameTime(33_333));
    let mut timing = animator.current(Slot::Base).unwrap().timing;
    timing = timing
        .retime(GameTime(33_331), Rate::fit(Span(2), Span(1)).unwrap())
        .unwrap();
    animator.reanchor(handle, Phase::Walk, timing).unwrap();
    assert!(animator.fire(stale).is_none());
    let at = GameTime(33_332);
    timing = timing.retime(at, Rate::HOLD).unwrap();
    animator.reanchor(handle, Phase::Walk, timing).unwrap();
    let marker = animator.next_marker().unwrap();
    assert_eq!(marker.at, at);
    let fired = animator.fire(marker).unwrap();
    assert_eq!(fired.event.frame, 1);
    assert!(matches!(
        fired.event.data,
        heatel::anim::EventData::PlaySound { .. }
    ));
    assert!(animator.fire(marker).is_none());
    assert!(animator.next_marker().is_none());
    timing = timing
        .retime(GameTime(100_000), Rate::fit(Span(8), Span(1)).unwrap())
        .unwrap();
    animator.reanchor(handle, Phase::Walk, timing).unwrap();
    let cut = animator.clone();
    let mut times = Vec::new();
    for _ in 0..4 {
        let next = animator.next_marker().unwrap();
        times.push((
            next.at.0,
            next.pass,
            animator.fire(next).unwrap().event.frame,
        ));
    }
    assert_eq!(
        times,
        [
            (116667, 0, 5),
            (166667, 0, 17),
            (195834, 0, 24),
            (225000, 1, 1)
        ]
    );
    let mut seek = cut;
    for (time, _, frame) in times {
        let next = seek.next_marker().unwrap();
        assert_eq!(next.at, GameTime(time));
        assert_eq!(seek.fire(next).unwrap().event.frame, frame);
    }
}

#[test]
fn start_marker_is_explicit_cancel_wins_at_equality_and_late_reveal_skips_history() {
    let graph = load(install(), "pudge");
    let mut animator = Animator::new(&graph);
    let activity = graph.activity("ACT_DOTA_OVERRIDE_ABILITY_1").unwrap();
    let handle = animator.start(Slot::Base, intent(activity, -1, 3)).unwrap();
    let d = animator.next_marker().unwrap();
    assert_eq!(d.at, GameTime(-1));
    assert_eq!(
        animator.stop(handle, GameTime(1), Stop::Snap),
        Err(AnimError::MarkerDue)
    );
    animator.stop(handle, d.at, Stop::Snap).unwrap();
    assert!(animator.fire(d).is_none());
    animator.start(Slot::Base, intent(activity, 0, 4)).unwrap();
    let start = animator.next_marker().unwrap();
    assert_eq!(start.at, GameTime(0));
    assert_eq!(
        animator.fire(start).unwrap().event.name,
        "AE_CL_CLOTH_STIFFEN"
    );
    assert!(animator.next_marker().is_none());
    let mut late = intent(graph.activity("ACT_DOTA_RUN").unwrap(), 100, 5);
    late.timing.age = Age::from_micros(2_220_033_333).unwrap();
    animator.start(Slot::Base, late).unwrap();
    let next = animator.next_marker().unwrap();
    assert_eq!(next.pass, 2220);
    assert_eq!(next.at, GameTime(133_434));
    assert_eq!(animator.fire(next).unwrap().event.frame, 5);
}

#[test]
fn changing_turn_between_markers_keeps_clip_anchor_and_remaining_footsteps() {
    let graph = load(install(), "pudge");
    let mut animator = Animator::new(&graph);
    let walk = graph.activity("ACT_DOTA_RUN").unwrap();
    let handle = animator.start(Slot::Base, intent(walk, 0, 10)).unwrap();
    let first = animator.next_marker().unwrap();
    animator.fire(first).unwrap();
    let next = animator.next_marker().unwrap();
    let mut drivers = PoseInputs::new(&graph);
    drivers
        .set(
            graph.parameter("turn").unwrap(),
            PoseValue::turn(-31, 62).unwrap(),
        )
        .unwrap();
    animator.set_drivers(GameTime(40_000), &drivers).unwrap();
    assert_eq!(animator.current(Slot::Base).unwrap().handle, handle);
    assert_eq!(animator.current(Slot::Base).unwrap().timing.at, GameTime(0));
    assert_eq!(animator.next_marker(), Some(next));
    assert_eq!(animator.fire(next).unwrap().event.frame, 5);
}

#[test]
fn phys_cloth_bone_bindings_include_direct_nodes_and_fitted_nodes() {
    let install = install();
    // PHYS partitions from m_nStaticNodes, m_nFirstPositionDrivenNode and m_nNodeCount.
    // Bound counts are intersections of m_CtrlName with the DATA skeleton.
    for (name, counts) in [
        ("faceless_void", [7, 17, 20, 3, 33, 2, 1]),
        ("legion_commander", [27, 67, 73, 6, 182, 0, 6]),
        ("pudge", [40, 97, 111, 14, 191, 11, 3]),
        ("phoenix", [8, 28, 28, 14, 30, 0, 0]),
    ] {
        let graph = load(install, name);
        let cloth = graph.cloth().unwrap();
        assert_eq!(
            [
                cloth.static_nodes(),
                cloth
                    .first_position_driven()
                    .expect("partition on current hero rigs"),
                cloth.node_count(),
                cloth.driven_bones().count(),
                cloth.rod_count(),
                cloth.basis_count(),
                cloth.fit_count()
            ],
            counts,
            "{name}"
        );
    }
    assert!(load(install, "axe").cloth().is_none());
}

#[test]
fn cloth_history_is_repeatable_and_explicit_reset_snaps_to_the_new_anchor() {
    use glam::{Mat4, Vec3};
    let install = install();
    for hero in ["pudge", "phoenix", "legion_commander"] {
        let graph = load(install, hero);
        let mut bones = BoneMatrices::new(&graph);
        bones.solve(&graph, graph.bind_pose()).unwrap();
        let rest = bones.clone();
        let mut simulation = ClothSim::new(&graph).unwrap();
        simulation
            .step(GameTime(-100), Mat4::IDENTITY, &mut bones)
            .unwrap();
        assert_eq!(bones.model(), rest.model());
        let shifted = Mat4::from_translation(Vec3::new(0.0, 0.0, 4.0));
        let mut replay = simulation.clone();
        simulation
            .step(GameTime(16_566), shifted, &mut bones)
            .unwrap();
        let mut second = rest.clone();
        replay.step(GameTime(16_566), shifted, &mut second).unwrap();
        assert_eq!(second.palette(), bones.palette());
        assert!(
            graph
                .cloth()
                .unwrap()
                .driven_bones()
                .any(|id| bones.model()[id.index()] != rest.model()[id.index()]),
            "{hero}"
        );
        assert!(bones.palette().iter().all(|m| m.is_finite()));
        let mut paused = rest.clone();
        simulation
            .step(GameTime(16_566), shifted, &mut paused)
            .unwrap();
        assert_eq!(paused.model(), bones.model());
        assert_eq!(
            simulation.step(GameTime(0), shifted, &mut paused),
            Err("cloth time moved backwards")
        );
        simulation.reset();
        let mut jumped = rest.clone();
        simulation.step(GameTime(0), shifted, &mut jumped).unwrap();
        assert_eq!(jumped.model(), rest.model());
    }
}

#[test]
fn enabled_roster_retains_every_graph_and_replays_each_phys_rig_from_a_checkpoint() {
    let install = install();
    let mut failures = Vec::new();
    let mut models = 0;
    let mut tables = [0; 5];
    let mut physics = [0; 6];
    let mut shape = [0; 6];
    let mut wind_layers = [0; 5];
    let mut cloth_events = [0; 3];
    let mut events = [0; 4];
    let mut bindings = [0; 4];
    for (file, key) in enabled_units(install) {
        let unit = file.get("DOTAHeroes").unwrap().get(&key).unwrap();
        let model = unit.get("Model").unwrap().as_str().unwrap();
        let bytes = install.bytes(&format!("{model}_c"));
        let resource = heatel::Resource::parse(&bytes).unwrap();
        let graph = match SequenceGraph::read(&resource) {
            Ok(graph) => graph,
            Err(e) => {
                failures.push(format!("{model} {e}"));
                continue;
            }
        };
        models += 1;
        tables[0] += graph.sequence_count();
        tables[1] += graph.clip_count();
        tables[2] += graph.mask_count();
        tables[3] += graph.rig().attachments.len();
        tables[4] += usize::from(graph.parameter("turn").is_some());
        if let Some(c) = graph.cloth() {
            physics[0] += 1;
            physics[1] += c.node_count();
            physics[2] += c.rod_count();
            physics[3] += c.basis_count();
            physics[4] += c.fit_count();
            physics[5] += c.driven_bones().count();
            let [tri, quad] = c.surface_counts();
            let [bend, axial] = c.bend_counts();
            for (count, n) in
                shape
                    .iter_mut()
                    .zip([tri, quad, bend, axial, c.twist_count(), c.effects().len()])
            {
                *count += n
            }
            for effect in c.effects() {
                if let Some(wind) = &effect.turbulence {
                    wind_layers[wind.vortices.len()] += 1;
                }
            }
            replay_cloth(&graph);
        }
        for (_, clip) in graph.clips() {
            assert_eq!(clip.bones.len(), graph.bind_pose().len());
            for marker in &clip.markers {
                if let Some(index) = [
                    "AE_CL_CLOTH_EFFECT",
                    "AE_CL_CLOTH_STIFFEN",
                    "AE_CL_CLOTH_GROUND_OFFSET",
                ]
                .iter()
                .position(|&n| n == marker.event.name)
                {
                    assert!(
                        marker.cloth_cue().is_some(),
                        "{model} {} {:?}",
                        clip.name,
                        marker.event
                    );
                    cloth_events[index] += 1;
                }
                match marker.event.name.as_str() {
                    "AE_CL_PLAYSOUND" => events[0] += 1,
                    "AE_CL_CREATE_PARTICLE_EFFECT_CFG" => events[1] += 1,
                    "AE_CL_CLOTH_EFFECT" => events[2] += 1,
                    "AE_CL_SPEECH" => events[3] += 1,
                    _ => {}
                }
            }
        }
        let mut sampler = PoseSampler::new(&graph);
        let drivers = PoseInputs::new(&graph);
        for (id, seq) in graph.sequences() {
            bindings[0] += seq.layers.len();
            bindings[1] += usize::from(seq.grid.cells().len() > 1);
            bindings[2] += usize::from(seq.flags.worldspace);
            bindings[3] += seq
                .grid
                .cells()
                .iter()
                .filter(|c| matches!(c, Source::Sequence(_)))
                .count();
            sampler.reset();
            sampler
                .layer(id, Cycle::fraction(1 << 31), Weight::ONE, &drivers)
                .unwrap();
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
    assert_eq!(models, 128);
    assert_eq!(tables, [13573, 13169, 294, 1126, 114]);
    assert_eq!(physics, [100, 9900, 27146, 917, 603, 1696]);
    assert_eq!(events, [6633, 2234, 713, 449]);
    assert_eq!(shape, [126, 121, 440, 389, 44, 161]);
    assert_eq!(wind_layers, [1, 30, 49, 16, 10]);
    assert_eq!(cloth_events, [713, 214, 62]);
    assert_eq!(bindings, [1521, 289, 15, 42]);
}

#[test]
fn outlying_authored_positions_keep_all_sixteen_fractional_bits() {
    let graph = load(install(), "hoodwink");
    for (_, clip) in graph
        .clips()
        .filter(|(id, _)| matches!(id.index(), 42 | 127))
    {
        // The stored binary32 extreme is 47,177.765625 inches in both variants.
        let max = clip.bones[40]
            .position
            .iter()
            .flat_map(|key| key.value)
            .map(|x| x.unsigned_abs())
            .max();
        assert_eq!(max, Some(3_091_842_048));
    }
    assert!(graph.clip_count() > 127);
}

#[test]
fn disclosed_suspension_freezes_the_complete_pose_and_reschedules_the_remaining_marker() {
    let graph = load(install(), "axe");
    let mut animator = Animator::new(&graph);
    let walk = graph.activity("ACT_DOTA_RUN").unwrap();
    animator.start(Slot::Base, intent(walk, 0, 1)).unwrap();
    let overlay = Slot::overlay(0).unwrap();
    animator
        .start(
            overlay,
            intent(graph.activity("ACT_DOTA_OVERRIDE_ABILITY_1").unwrap(), 0, 2),
        )
        .unwrap();
    let before = animator.next_marker().unwrap();
    assert_eq!(before.at, GameTime(66_667));
    animator.suspend(GameTime(50_000)).unwrap();
    let frozen = animator.state(GameTime(50_000)).unwrap();
    assert_eq!(frozen.current(overlay).unwrap().weight.bits(), 32768);
    assert_eq!(
        frozen.current(overlay),
        animator
            .state(GameTime(4_050_000))
            .unwrap()
            .current(overlay)
    );
    assert!(animator.next_marker().is_none());
    assert!(animator.fire(before).is_none());
    animator.resume(GameTime(4_050_000)).unwrap();
    let next = animator.next_marker().unwrap();
    assert_eq!(next.at, GameTime(4_066_667));
    assert_eq!(animator.fire(next).unwrap().event.frame, 2);
}

#[test]
fn lost_disclosure_drops_old_slots_drivers_and_pending_markers() {
    let graph = load(install(), "pudge");
    let mut animator = Animator::new(&graph);
    let walk = graph.activity("ACT_DOTA_RUN").unwrap();
    let mut pose = PoseInputs::new(&graph);
    pose.set(graph.parameter("turn").unwrap(), PoseValue(-32768))
        .unwrap();
    animator.set_drivers(GameTime(0), &pose).unwrap();
    let old = animator.start(Slot::Base, intent(walk, 0, 1)).unwrap();
    let pending = animator.next_marker().unwrap();
    animator.withdraw(GameTime(1)).unwrap();
    assert_eq!(animator.drivers(), &PoseInputs::new(&graph));
    assert!(animator.next_marker().is_none());
    assert!(Slot::all().all(|slot| animator.segments(slot).is_empty()));
    animator.start(Slot::Base, intent(walk, 1, 2)).unwrap();
    assert!(animator.fire(pending).is_none());
    assert_eq!(
        animator.stop(old, GameTime(2), Stop::Snap),
        Err(AnimError::StaleHandle)
    );
}

#[test]
fn worldspace_upper_body_inherits_the_clip_orientation_above_an_unmasked_parent() {
    let graph = load(install(), "bloodseeker");
    let id = graph.sequence_named("cast_thirst").unwrap();
    let sequence = graph.sequence(id).unwrap();
    assert!(sequence.flags.worldspace);
    let [Source::Clip(clip)] = sequence.grid.cells() else {
        panic!("clip")
    };
    let tracks = &graph.clip(*clip).unwrap().bones;
    let mut sampler = PoseSampler::new(&graph);
    sampler
        .layer(id, Cycle::ZERO, Weight::ONE, &PoseInputs::new(&graph))
        .unwrap();
    // Source stores local keys. The upper-body list starts at spine1, so retaining
    // the bind root requires changing spine1's local rotation in compensation.
    let root = graph.bind_pose()[0];
    let target = tracks[0].rotation[0]
        .value
        .compose(tracks[1].rotation[0].value);
    assert_eq!(sampler.local()[0], root);
    assert_eq!(
        sampler.local()[1].rotation,
        root.rotation.conjugate().compose(target)
    );
}

#[test]
fn tower_constant_overlay_keeps_its_full_pose_and_creep_variants_remain_selectable() {
    let install = install();
    let data = install.bytes("models/props_structures/radiant_tower002.vmdl_c");
    let graph = SequenceGraph::read(&heatel::Resource::parse(&data).unwrap()).unwrap();
    let mut animator = Animator::new(&graph);
    let constant = graph.activity("ACT_DOTA_CONSTANT_LAYER").unwrap();
    let attack = graph.activity("ACT_DOTA_ATTACK").unwrap();
    animator
        .start(Slot::overlay(0).unwrap(), intent(constant, -500_000, 1))
        .unwrap();
    animator.start(Slot::Base, intent(attack, 0, 2)).unwrap();
    let marker = animator.next_marker().unwrap();
    assert_eq!(marker.at, GameTime(400_000));
    assert_eq!(
        animator.fire(marker).unwrap().event.name,
        "AE_DOTA_PLAY_SOUND_ATTACK"
    );
    let state = animator.state(GameTime(1_000_000)).unwrap();
    let layer = state.current(Slot::overlay(0).unwrap()).unwrap();
    assert_eq!(layer.sequence.index(), 2);
    assert_eq!(layer.cycle.bits(), 1 << 31);
    let mut sample = PoseSampler::new(&graph);
    sample.sample(state).unwrap();
    let [Source::Clip(clip)] = graph.sequence(layer.sequence).unwrap().grid.cells() else {
        panic!("clip")
    };
    for (i, track) in graph.clip(*clip).unwrap().bones.iter().enumerate() {
        assert_eq!(
            sample.local()[i],
            track.sample(Span(1_500_000), graph.bind_pose()[i])
        );
    }

    let data = install.bytes("models/creeps/lane_creeps/creep_radiant_melee/radiant_melee.vmdl_c");
    let creep = SequenceGraph::read(&heatel::Resource::parse(&data).unwrap()).unwrap();
    let attacks = creep
        .candidates(creep.activity("ACT_DOTA_ATTACK").unwrap(), &[])
        .unwrap();
    assert_eq!(
        attacks.map(|v| v.sequence.index()).collect::<Vec<_>>(),
        [8, 9, 10, 11, 12, 13]
    );
    assert_eq!(creep.sequence_count(), 154);
}

#[test]
fn authored_suppression_clears_at_the_explicit_false_marker_even_on_direct_seek() {
    let graph = load(install(), "invoker");
    let mut animator = Animator::new(&graph);
    let slot = Slot::overlay(0).unwrap();
    let orbs = graph.activity("ACT_DOTA_CONSTANT_LAYER").unwrap();
    let layer = animator
        .start(
            slot,
            AnimIntent {
                phase: Phase::Constant,
                ..intent(orbs, -400_000, 1)
            },
        )
        .unwrap();
    let taunt = graph.activity("ACT_DOTA_TAUNT").unwrap();
    let juggling = graph.modifier("juggle_gesture").unwrap();
    animator
        .start(
            Slot::Base,
            AnimIntent {
                selection: Selection::Activity(taunt, &[juggling]),
                phase: Phase::Gesture,
                ..intent(taunt, 0, 2)
            },
        )
        .unwrap();
    // A true marker on frame zero, then false on frame 190 of 202 at 30 fps.
    assert_eq!(
        animator
            .state(GameTime(0))
            .unwrap()
            .current(slot)
            .unwrap()
            .weight,
        Weight::ZERO
    );
    assert_eq!(
        animator
            .state(GameTime(6_333_332))
            .unwrap()
            .layers(slot)
            .count(),
        0
    );
    let resumed = animator
        .state(GameTime(6_333_333))
        .unwrap()
        .current(slot)
        .unwrap();
    assert_eq!(resumed.handle, layer);
    assert_eq!(resumed.weight, Weight::ONE);
}

#[test]
fn weighted_idle_deadline_can_select_a_nonlooping_variant_then_return_to_a_loop() {
    let graph = load(install(), "gyrocopter");
    let mut animator = Animator::new(&graph);
    let idle = graph.activity("ACT_DOTA_IDLE").unwrap();
    assert_eq!(
        graph
            .candidates(idle, &[])
            .unwrap()
            .map(|v| (v.sequence.index(), v.weight))
            .collect::<Vec<_>>(),
        [(24, 10), (27, 1)]
    );
    // v1 tickets for ordinals 5, 6 and 7 in eleven buckets are 8, 10 and 1.
    animator
        .start(
            Slot::Base,
            AnimIntent {
                key: DrawKey { ordinal: 5, ..KEY },
                ..intent(idle, 0, 0)
            },
        )
        .unwrap();
    let first = animator.next_variation(Slot::Base).unwrap();
    assert_eq!(first.at, GameTime(3_066_667));
    dispatch_before(&mut animator, first.at.0);
    animator.vary(first, &[]).unwrap();
    let alt = animator.current(Slot::Base).unwrap();
    assert_eq!(alt.sequence.index(), 27);
    assert!(!alt.looping);
    let second = animator.next_variation(Slot::Base).unwrap();
    assert_eq!(second.at, GameTime(9_200_000));
    dispatch_before(&mut animator, second.at.0);
    animator.vary(second, &[]).unwrap();
    assert_eq!(animator.current(Slot::Base).unwrap().sequence.index(), 24);
    assert_eq!(animator.vary(first, &[]), Err(AnimError::StaleHandle));
}

#[test]
fn effective_attack_gain_moves_the_authored_sound_without_selecting_another_swing() {
    let file = install().hero("pudge");
    let point = attack_point(hero(&file, "pudge"), None).unwrap().unwrap();
    let graph = load(install(), "pudge");
    let mut animator = Animator::new(&graph);
    let attack = graph.activity("ACT_DOTA_ATTACK").unwrap();
    let mut progress = ActionProgress {
        elapsed: Beats(0),
        point: Beats(500),
        per_second: Beats(1000),
    };
    let swing = animator
        .start(
            Slot::Base,
            AnimIntent {
                phase: Phase::Attack,
                timing: progress.timing(GameTime(0), point).unwrap(),
                ..intent(attack, 0, 7)
            },
        )
        .unwrap();
    let old = animator.next_marker().unwrap();
    assert_eq!(old.at, GameTime(500_000));
    progress.elapsed = Beats(250);
    progress.per_second = Beats(2000);
    animator
        .reanchor(
            swing,
            Phase::Attack,
            progress.timing(GameTime(250_000), point).unwrap(),
        )
        .unwrap();
    let new = animator.next_marker().unwrap();
    assert_eq!(new.at, GameTime(375_000));
    assert_eq!(new.handle, swing);
    assert_eq!(new.clip, old.clip);
    assert!(animator.fire(old).is_none());
    assert_eq!(
        animator.fire(new).unwrap().event.name,
        "AE_DOTA_PLAY_SOUND_ATTACK"
    );
    assert!(animator.next_marker().is_none());
}

#[test]
fn two_dimensional_grids_keep_all_corners_and_nested_directional_cells() {
    let graph = load(install(), "largo");
    let grid = &graph
        .sequence(graph.sequence_named("amphibian_rhapsody").unwrap())
        .unwrap()
        .grid;
    let mut pose = PoseInputs::new(&graph);
    pose.set(
        grid.axes[0].as_ref().unwrap().parameter().unwrap(),
        PoseValue(16384),
    )
    .unwrap();
    pose.set(
        grid.axes[1].as_ref().unwrap().parameter().unwrap(),
        PoseValue(32768),
    )
    .unwrap();
    assert_eq!(
        grid.samples(&pose)
            .map(|s| s.weight.bits())
            .collect::<Vec<_>>(),
        [24576, 8192, 24576, 8192]
    );

    let graph = load(install(), "bristleback");
    let grid = &graph
        .sequence(
            graph
                .sequence_named("bristleback_shard_8_way_soike_2022_weapon")
                .unwrap(),
        )
        .unwrap()
        .grid;
    let mut pose = PoseInputs::new(&graph);
    // The 3x3 array has a neutral center. Adjacent triangular cells share its diagonals.
    for (x, y, ids) in [
        (-32768, -32768, [151, 147]),
        (32768, -32768, [153, 147]),
        (-32768, 32768, [147, 150]),
        (32768, 32768, [147, 152]),
    ] {
        pose.set(
            grid.axes[0].as_ref().unwrap().parameter().unwrap(),
            PoseValue(x),
        )
        .unwrap();
        pose.set(
            grid.axes[1].as_ref().unwrap().parameter().unwrap(),
            PoseValue(y),
        )
        .unwrap();
        let cells = grid
            .samples(&pose)
            .map(|s| {
                let Source::Sequence(id) = s.source else {
                    panic!("nested cell")
                };
                (id.index(), s.weight.bits())
            })
            .collect::<Vec<_>>();
        assert_eq!(cells, ids.map(|id| (id, 32768)));
    }
}

#[test]
fn all_enabled_ability_scripts_preserve_omissions_and_slot_distribution() {
    let install = install();
    let shared = install.script("scripts/npc/npc_abilities.txt");
    let global = shared.get("DOTAAbilities").unwrap();
    let mut slots = [0; 4];
    let mut local_slots = [0; 4];
    for (file, key) in enabled_units(install) {
        let unit = file.get("DOTAHeroes").unwrap().get(&key).unwrap();
        for (key, raw) in unit
            .get("AbilityDefinitions")
            .and_then(heatel::keyvalues::Kv::block)
            .unwrap_or_default()
        {
            let binding = AbilityAnimation::read(global, unit, key)
                .unwrap_or_else(|e| panic!("{key}: {e}"))
                .unwrap();
            let raw = raw
                .get("AbilityCastGestureSlot")
                .and_then(heatel::keyvalues::Kv::as_str);
            local_slots[match raw {
                None => 0,
                Some("DEFAULT") => 1,
                Some("ABSOLUTE") => 2,
                Some("ATTACK") => 3,
                other => panic!("unexpected raw slot {other:?}"),
            }] += 1;
            slots[match binding.gesture {
                None => 0,
                Some(GestureSlot::Default) => 1,
                Some(GestureSlot::Absolute) => 2,
                Some(GestureSlot::Attack) => 3,
            }] += 1;
        }
    }
    assert_eq!(local_slots, [1181, 136, 5, 1]);
    assert_eq!(slots, [1178, 139, 5, 1]);
}

#[test]
fn older_phys_without_a_position_partition_keeps_its_nodes_and_bone_simulation() {
    use heatel::keyvalues::Kv;
    use std::collections::BTreeSet;
    let install = install();
    let units = install.script("scripts/npc/npc_units.txt");
    let models = units
        .get("DOTAUnits")
        .unwrap()
        .block()
        .unwrap()
        .iter()
        .filter_map(|(_, unit)| unit.get("Model").and_then(Kv::as_str))
        .filter(|path| path.ends_with(".vmdl"))
        .collect::<BTreeSet<_>>();
    assert_eq!(models.len(), 197);
    let mut legacy = 0;
    let mut beast = false;
    let mut courier = false;
    for path in models {
        let data = install.bytes(&format!("{path}_c"));
        let resource = heatel::Resource::parse(&data).unwrap();
        let Some(phys) = resource.kv3(b"PHYS").transpose().unwrap() else {
            continue;
        };
        let Some(model) = phys.root.get("m_pFeModel") else {
            continue;
        };
        let Some(nodes) = model
            .get("m_nNodeCount")
            .and_then(heatel::kv3::Value::as_usize)
        else {
            continue;
        };
        if nodes == 0 || model.get("m_nFirstPositionDrivenNode").is_some() {
            continue;
        }
        legacy += 1;
        let graph = SequenceGraph::read(&resource).unwrap_or_else(|e| panic!("{path}: {e}"));
        let cloth = graph.cloth().unwrap();
        assert_eq!(cloth.first_position_driven(), None);
        assert_eq!(cloth.node_count(), nodes);
        if path == "models/creeps/neutral_creeps/n_creep_beast/n_creep_beast.vmdl" {
            assert_eq!(
                (cloth.node_count(), cloth.static_nodes(), cloth.rod_count()),
                (4, 2, 2)
            );
            beast = true;
        }
        if path == "models/courier/baby_rosh/babyroshan_ti9_flying.vmdl" {
            assert_eq!(
                (cloth.node_count(), cloth.static_nodes(), cloth.rod_count()),
                (11, 3, 19)
            );
            courier = true;
        }
        let mut mats = BoneMatrices::new(&graph);
        let mut solver = ClothSim::new(&graph).unwrap();
        for at in [0, 16_667] {
            mats.solve(&graph, graph.bind_pose()).unwrap();
            solver
                .step(GameTime(at), glam::Mat4::IDENTITY, &mut mats)
                .unwrap();
        }
        assert!(mats.palette().iter().all(|m| m.is_finite()));
    }
    assert_eq!((legacy, beast, courier), (18, true, true));
}

#[test]
fn cloth_surface_shapes_and_twist_chains_come_from_their_phys_tables() {
    for (unit, faces, twists) in [
        ("dark_willow", [26, 15], 0),
        ("furion", [0, 5], 0),
        ("spectre", [100, 100], 0),
        ("gyrocopter", [0, 0], 24),
        ("life_stealer", [0, 0], 14),
        ("meepo", [0, 0], 6),
    ] {
        let graph = load(install(), unit);
        let cloth = graph.cloth().unwrap();
        assert_eq!(cloth.surface_counts(), faces);
        assert_eq!(cloth.twist_count(), twists);
        let mut solver = ClothSim::new(&graph).unwrap();
        let mut mats = BoneMatrices::new(&graph);
        for n in 0..8 {
            mats.solve(&graph, graph.bind_pose()).unwrap();
            solver
                .step(
                    GameTime(n * 16667),
                    glam::Mat4::from_translation(glam::Vec3::X * n as f32),
                    &mut mats,
                )
                .unwrap();
        }
        assert!(mats.palette().iter().all(|m| m.is_finite()));
    }
}

/// How far the bones of a ball's skin reach across, along and up.
fn reach_of_a_ball(graph: &SequenceGraph) -> glam::Vec3 {
    let mut pose = PoseSampler::new(graph);
    let idle = graph.activity("ACT_DOTA_IDLE").unwrap();
    let idle = graph.select(idle, &[], KEY).unwrap();
    pose.layer(
        idle,
        Cycle::fraction(0),
        Weight::ONE,
        &PoseInputs::new(graph),
    )
    .unwrap();
    let mut bones = BoneMatrices::new(graph);
    bones.solve(graph, pose.local()).unwrap();
    let skin = graph.rig().bones.iter().zip(bones.model());
    let skin = skin.filter(|(bone, _)| bone.name.starts_with("blob_ult"));
    let places: Vec<_> = skin.map(|(_, bone)| bone.w_axis.truncate()).collect();
    let low = places.iter().copied().reduce(glam::Vec3::min).unwrap();
    let high = places.iter().copied().reduce(glam::Vec3::max).unwrap();
    high - low
}

/// In the game the ball lies about as wide as this. Its model is a sphere.
#[test]
fn a_ball_of_flesh_sinks_and_spreads_under_its_own_weight() {
    let bytes = install().bytes("models/heroes/bex/bex_ultimate.vmdl_c");
    let resource = heatel::Resource::parse(&bytes).unwrap();
    for read in [SequenceGraph::read, SequenceGraph::read_lazy] {
        let mut graph = read(&resource).unwrap();
        let cloth = graph.cloth().unwrap();
        assert_eq!((cloth.prism_count(), cloth.span_count()), (266, 532));
        let settled = graph.settled().unwrap();
        assert_eq!(settled, graph.settled().unwrap());
        let round = reach_of_a_ball(&read(&resource).unwrap());
        assert!(
            (round - glam::Vec3::splat(195.5)).abs().max_element() < 2.,
            "{round}"
        );
        graph.settle(settled).unwrap();
        let spread = reach_of_a_ball(&graph);
        let known = glam::Vec3::new(286., 268., 195.);
        assert!((spread - known).abs().max_element() < 6., "{spread}");
    }
}

/// The jaws of the ball open and shut where its skin has gone, about their own joints.
#[test]
fn what_hangs_on_a_settled_bone_moves_about_it_as_the_clip_says() {
    let bytes = install().bytes("models/heroes/bex/bex_ultimate.vmdl_c");
    let resource = heatel::Resource::parse(&bytes).unwrap();
    let mut graphs = [(); 2].map(|()| SequenceGraph::read(&resource).unwrap());
    let settled = graphs[1].settled().unwrap();
    graphs[1].settle(settled).unwrap();
    let from_head = graphs.each_ref().map(|graph| {
        let bite = graph.sequence_named("@blob_monster_idle_biting").unwrap();
        let mut pose = PoseSampler::new(graph);
        pose.layer(
            bite,
            Cycle::fraction(1 << 30),
            Weight::ONE,
            &PoseInputs::new(graph),
        )
        .unwrap();
        let mut bones = BoneMatrices::new(graph);
        bones.solve(graph, pose.local()).unwrap();
        let place = |name: &str| bones.model()[graph.bone(name).unwrap().index()];
        let head = place("head_A_0").inverse();
        (
            head * place("head_A_jaw_0_L"),
            head * place("head_A_jaw_0_R"),
        )
    });
    let [(left, right), (settled_left, settled_right)] = from_head;
    assert!(
        left.abs_diff_eq(settled_left, 0.02),
        "{left} {settled_left}"
    );
    assert!(
        right.abs_diff_eq(settled_right, 0.02),
        "{right} {settled_right}"
    );
}

#[test]
fn a_body_that_is_not_soft_keeps_the_shape_of_its_model() {
    for unit in ["dark_willow", "spectre", "gyrocopter"] {
        let graph = load(install(), unit);
        assert!(graph.settled().unwrap().is_empty(), "{unit}");
    }
}

#[test]
fn vertex_maps_restrict_collider_targets_in_model_node_space() {
    let graph = load(install(), "oracle");
    let cloth = graph.cloth().unwrap();
    // PHYS first map starts at node 16 with six full entries then three zeroes.
    assert_eq!(cloth.vertex_map_count(), 2);
    assert_eq!(cloth.vertex_map_weight(0, 15), Some(0));
    assert_eq!(cloth.vertex_map_weight(0, 16), Some(255));
    assert_eq!(cloth.vertex_map_weight(0, 22), Some(0));
    assert_eq!(cloth.vertex_map_weight(0, 68), Some(0));
    assert_eq!(cloth.vertex_map_weight(2, 17), None);
    assert!(cloth.mapped_colliders() > 0);
    let graph = load(install(), "primal_beast");
    let cloth = graph.cloth().unwrap();
    assert_eq!(cloth.vertex_map_count(), 3);
    assert_eq!(cloth.box_count(), 1);
}

#[test]
fn named_cloth_marker_uses_its_own_envelope_and_the_matching_phys_vertex_map() {
    let graph = load(install(), "dawnbreaker");
    let (clip_id, clip) = graph
        .clips()
        .find(|(_, clip)| clip.name == "battlemaiden_loadout_idle")
        .unwrap();
    let marker = clip
        .markers
        .iter()
        .find(|m| m.cloth_cue().is_some())
        .unwrap();
    let cue = marker.cloth_cue().unwrap();
    assert_eq!(cue.name(), Some("loadout_cloth_front_wind"));
    // Authored peak, tail and end in seconds, quantized to microseconds.
    assert_eq!(cue.weight(Span(0)), Weight::ZERO);
    assert_eq!(cue.weight(Span(33333)), Weight::ONE);
    assert_eq!(cue.weight(Span(2333333)), Weight::ONE);
    assert_eq!(cue.weight(Span(2500000)), Weight::ZERO);
    let cloth = graph.cloth().unwrap();
    let effect = cloth
        .effects()
        .iter()
        .find(|e| Some(e.name.as_str()) == cue.name())
        .unwrap();
    assert!(matches!(effect.action, ClothAction::Wind { .. }));
    assert_eq!(effect.vertex_map, Some(2035036269));
    let wind = effect.turbulence.as_ref().unwrap();
    assert_eq!(wind.choppiness, 0.8);
    assert_eq!(
        *wind.vortices,
        [Vortex {
            max_speed: 126.72001,
            max_cell: 128.0
        }; 2]
    );
    assert_eq!(cloth.vertex_map(effect.vertex_map.unwrap()), Some(0));
    let (seq, _) = graph
        .sequences()
        .find(|(_, s)| s.grid.cells().contains(&Source::Clip(clip_id)))
        .unwrap();
    let mut animator = Animator::new(&graph);
    animator
        .start(
            Slot::Base,
            AnimIntent {
                selection: Selection::Named(seq),
                phase: Phase::Ambient,
                key: KEY,
                timing: Timing {
                    at: GameTime(0),
                    age: Age::ZERO,
                    rate: Rate::NORMAL,
                },
            },
        )
        .unwrap();
    let mut sim = ClothSim::new(&graph).unwrap();
    let mut bones = BoneMatrices::new(&graph);
    for offset in [0, 33_333, 83_333] {
        let t = GameTime(i64::from(marker.at.0) + offset);
        let state = animator.state(t).unwrap();
        let mut seen = false;
        state.cloth_cues(|c, w| {
            if c.name() == cue.name() && w == Weight::ONE {
                seen = true
            }
        });
        assert_eq!(seen, offset != 0);
        bones.solve(&graph, graph.bind_pose()).unwrap();
        assert_eq!(
            sim.step_animated(t, glam::Mat4::IDENTITY, &mut bones, state),
            Ok(0)
        );
    }
}

#[test]
fn installed_cloth_bends_and_axial_edges_reconstruct_the_authored_rest_shape() {
    let graph = load(install(), "necrolyte");
    let cloth = graph.cloth().unwrap();
    assert_eq!(cloth.bend_counts(), [440, 389]);
    let mut bones = BoneMatrices::new(&graph);
    let mut sim = ClothSim::new(&graph).unwrap();
    for i in 0..8 {
        bones.solve(&graph, graph.bind_pose()).unwrap();
        sim.step(
            GameTime(i * 16_667),
            glam::Mat4::from_translation(glam::Vec3::X * i as f32),
            &mut bones,
        )
        .unwrap();
    }
    assert!(bones.palette().iter().all(|row| row.is_finite()));
}

/// The winds in there were authored before a wind said whose space it blows in.
#[test]
fn a_model_with_older_winds_in_its_cloth_can_be_animated() {
    let bytes = install().bytes("models/heroes/muerta/muerta_ult.vmdl_c");
    let graph = SequenceGraph::read(&heatel::Resource::parse(&bytes).unwrap()).unwrap();
    assert!(graph.cloth().is_some());
    replay_cloth(&graph);
}

fn replay_cloth(graph: &SequenceGraph) {
    let mut pose = PoseSampler::new(graph);
    let inputs = PoseInputs::new(graph);
    let mut bones = BoneMatrices::new(graph);
    let mut sim = ClothSim::new(graph).unwrap();
    bones.solve(graph, graph.bind_pose()).unwrap();
    sim.step(GameTime(-10_000), glam::Mat4::IDENTITY, &mut bones)
        .unwrap();
    let snapshot = sim.clone();
    let mut restored = snapshot;
    let sequence = graph
        .activity("ACT_DOTA_IDLE")
        .and_then(|a| graph.select(a, &[], KEY));
    for (at, cycle) in [(0, 0), (16667, 1 << 27), (33333, 1 << 28), (50000, 3 << 27)] {
        pose.reset();
        if let Some(id) = sequence {
            pose.layer(id, Cycle::fraction(cycle), Weight::ONE, &inputs)
                .unwrap();
        }
        bones.solve(graph, pose.local()).unwrap();
        let mut again = bones.clone();
        let entity = glam::Mat4::from_translation(glam::Vec3::X * (at as f32 / 10_000.));
        sim.step(GameTime(at), entity, &mut bones).unwrap();
        restored.step(GameTime(at), entity, &mut again).unwrap();
        assert_eq!(bones.palette(), again.palette());
    }
}

#[test]
fn suspended_cloth_excludes_the_hold_even_when_no_frame_was_drawn_during_it() {
    use glam::{Mat4, Vec3};
    let graph = load(install(), "pudge");
    let mut actor = Animator::new(&graph);
    let mut cloth = ClothSim::new(&graph).unwrap();
    let step = |sim: &mut ClothSim<'_>, actor: &Animator<'_>, at: i64, x: f32| {
        let mut bones = BoneMatrices::new(&graph);
        bones.solve(&graph, graph.bind_pose()).unwrap();
        let frame = actor.state(GameTime(at)).unwrap();
        assert_eq!(
            sim.step_animated(
                GameTime(at),
                Mat4::from_translation(Vec3::X * x),
                &mut bones,
                frame
            ),
            Ok(0)
        );
        bones
    };
    step(&mut cloth, &actor, -16_667, 0.);
    let before = step(&mut cloth, &actor, 0, 1.);
    let mut skipped = cloth.clone();
    let expected = step(&mut cloth.clone(), &actor, 16_667, 2.);
    actor.suspend(GameTime(0)).unwrap();
    assert_eq!(
        before.palette(),
        step(&mut cloth, &actor, 1_000_000, 1.).palette()
    );
    actor.resume(GameTime(4_000_000)).unwrap();
    for sim in [&mut cloth, &mut skipped] {
        assert_eq!(
            step(sim, &actor, 4_016_667, 2.).palette(),
            expected.palette()
        );
    }
}

#[test]
fn fixed_blend_grip_models_decode_with_sequences_and_balanced_blend() {
    let install = install();
    for path in [
        "models/heroes/bane/grip.vmdl_c",
        "models/particle/generic_grip.vmdl_c",
    ] {
        let bytes = install.bytes(path);
        let resource = heatel::Resource::parse(&bytes).expect(path);
        let graph = SequenceGraph::read_lazy(&resource).expect(path);
        assert!(
            graph.sequence_count() > 1,
            "{path} must decode animated sequences"
        );
        let (_, seq) = graph
            .sequences()
            .find(|(_, seq)| {
                seq.grid.axes[0]
                    .as_ref()
                    .is_some_and(|axis| matches!(axis.driver, AxisDriver::Fixed(_)))
            })
            .unwrap_or_else(|| panic!("{path} missing Fixed-driver sequence"));
        let axis = seq.grid.axes[0].as_ref().expect("1D fixed axis");
        assert_eq!(axis.driver, AxisDriver::Fixed(PoseValue(32768)));
        let pose = PoseInputs::new(&graph);
        let weights: Vec<u32> = seq.grid.samples(&pose).map(|s| s.weight.bits()).collect();
        assert_eq!(
            weights,
            vec![32768, 32768],
            "{path} {} 50/50 blend",
            seq.name
        );
    }
}

#[test]
fn all_heroes_and_summons_resting_portrait_and_idle_activities_loop_past_two_cycles() {
    let install = install();
    let mut hero_models: Vec<(String, String)> = enabled_units(install)
        .filter_map(|(file, key)| {
            let model = file
                .get("DOTAHeroes")?
                .get(&key)?
                .get("Model")?
                .as_str()?
                .to_owned();
            Some((key, format!("{model}_c")))
        })
        .collect();
    // Include summons known to author non-looping portrait clips as well.
    for extra in [
        "models/heroes/lycan/summon_wolves.vmdl_c",
        "models/heroes/brewmaster/brewmaster_voidspirit.vmdl_c",
    ] {
        if install.pak.get(extra).is_some() {
            hero_models.push((extra.to_owned(), extra.to_owned()));
        }
    }
    assert!(
        hero_models.len() >= 120,
        "expected full hero roster sweep, got {}",
        hero_models.len()
    );

    let mut saw_nyx = false;
    let mut saw_kotl = false;
    let mut raw_non_looping_fixed = 0usize;

    for (label, vmdl_path) in &hero_models {
        let bytes = install.bytes(vmdl_path);
        let resource = heatel::Resource::parse(&bytes).expect(vmdl_path);
        let graph = SequenceGraph::read_lazy(&resource).expect(vmdl_path);
        let is_nyx = label == "npc_dota_hero_nyx_assassin";
        let is_kotl = label == "npc_dota_hero_keeper_of_the_light";
        saw_nyx |= is_nyx;
        saw_kotl |= is_kotl;

        for act_name in ["ACT_DOTA_CAPTURE", "ACT_DOTA_LOADOUT", "ACT_DOTA_IDLE"] {
            let Some(act) = graph.activity(act_name) else {
                continue;
            };
            let Some(variants) = graph.variants(act) else {
                continue;
            };
            for variant in variants.iter().filter(|v| v.weight > 0) {
                let seq = graph.sequence(variant.sequence).expect("variant sequence");
                if seq.bind_pose || seq.flags.delta {
                    continue;
                }
                let raw_looping = seq.flags.looping;
                if !raw_looping {
                    raw_non_looping_fixed += 1;
                }

                // 1. Portrait path (`Selection::Named` + `Phase::Rest` on `Slot::Base`).
                let mut portrait_anim = Animator::new(&graph);
                portrait_anim
                    .start(
                        Slot::Base,
                        AnimIntent {
                            selection: Selection::Named(variant.sequence),
                            phase: Phase::Rest,
                            key: KEY,
                            timing: Timing {
                                at: GameTime(0),
                                age: Age::ZERO,
                                rate: Rate::NORMAL,
                            },
                        },
                    )
                    .expect("start named resting clip");
                let seg = portrait_anim.current(Slot::Base).expect("base segment");
                assert!(
                    seg.looping,
                    "{label} {act_name} ({}) must loop in portrait mode even when raw looping={raw_looping}",
                    seq.name
                );
                let dur = i64::from(seg.duration.0);
                if dur > 0 {
                    let q1 = seg.sample(GameTime(dur / 4)).expect("cycle 0 sample");
                    let past_two = seg
                        .sample(GameTime(dur * 2 + dur / 4))
                        .expect("cycle 2 sample");
                    assert_eq!(
                        past_two.cycle, q1.cycle,
                        "{label} {act_name} ({}) froze instead of wrapping past 2x duration",
                        seq.name
                    );
                    if (is_nyx || is_kotl)
                        && act_name == "ACT_DOTA_CAPTURE"
                        && variant.required.is_empty()
                    {
                        let mut sampler = PoseSampler::new(&graph);
                        sampler
                            .sample(portrait_anim.state(GameTime(dur * 2 + dur / 4)).unwrap())
                            .unwrap();
                        let pose_a = sampler.local().to_vec();
                        sampler
                            .sample(
                                portrait_anim
                                    .state(GameTime(dur * 2 + dur * 3 / 4))
                                    .unwrap(),
                            )
                            .unwrap();
                        let pose_b = sampler.local().to_vec();
                        assert_ne!(
                            pose_a, pose_b,
                            "{label} {act_name} ({}) body pose must keep animating past 2x clip duration",
                            seq.name
                        );
                    }
                }
            }

            // 2. World activity path (`Selection::Activity` on `Slot::Base`): either loops
            //    directly or exposes a variation deadline back to a looping primary idle.
            if graph.select(act, &[], KEY).is_some() {
                let mut world_anim = Animator::new(&graph);
                world_anim
                    .start(Slot::Base, intent(act, 0, 1))
                    .expect("start resting activity");
                let seg = world_anim.current(Slot::Base).expect("world base segment");
                assert!(
                    seg.looping
                        || (act_name == "ACT_DOTA_IDLE"
                            && world_anim.next_variation(Slot::Base).is_some()
                            && graph.candidates(act, &[]).is_some_and(|mut c| {
                                c.any(|v| {
                                    graph.sequence(v.sequence).is_some_and(|s| s.flags.looping)
                                })
                            })),
                    "{label} {act_name} must loop or have a looping primary idle via vary"
                );
            }
        }

        // 3. One-shot activities (`ACT_DOTA_SPAWN`, `ACT_DOTA_DIE`, `ACT_DOTA_IDLE_RARE`) must
        //    keep their authored non-looping flag when started with non-resting phase/activity.
        for one_shot in ["ACT_DOTA_SPAWN", "ACT_DOTA_DIE", "ACT_DOTA_IDLE_RARE"] {
            let Some(act) = graph.activity(one_shot) else {
                continue;
            };
            let Some(seq_id) = graph.select(act, &[], KEY) else {
                continue;
            };
            let seq = graph.sequence(seq_id).unwrap();
            if seq.flags.looping || graph.is_resting_loop_sequence(seq_id) {
                continue;
            }
            let mut anim = Animator::new(&graph);
            anim.start(
                Slot::Base,
                AnimIntent {
                    selection: Selection::Named(seq_id),
                    phase: Phase::Gesture,
                    key: KEY,
                    timing: Timing {
                        at: GameTime(0),
                        age: Age::ZERO,
                        rate: Rate::NORMAL,
                    },
                },
            )
            .expect("start one-shot clip");
            assert!(
                !anim.current(Slot::Base).unwrap().looping,
                "{label} one-shot {one_shot} ({}) must not be forced to loop",
                seq.name
            );
        }
    }

    assert!(saw_nyx, "Nyx Assassin must be covered in the sweep");
    assert!(saw_kotl, "Keeper of the Light must be covered in the sweep");
    assert!(
        raw_non_looping_fixed >= 10,
        "expected >=10 authored non-looping resting clips fixed across roster, saw {raw_non_looping_fixed}"
    );
}
