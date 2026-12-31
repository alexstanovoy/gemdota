//! Which gestures a model makes, by the table and by what the model has.
use super::*;
use crate::hydrate::synthetic_graph;
use std::sync::Arc;

fn row(cause: GestureCause, name: &str, moment: GestureMoment, activity: &str) -> GestureBinding {
    GestureBinding {
        cause,
        name: name.to_owned(),
        moment,
        is_of_caster: false,
        activity: activity.to_owned(),
    }
}

fn ability(name: &str, moment: GestureMoment, activity: &str) -> GestureBinding {
    row(GestureCause::Ability, name, moment, activity)
}

fn id(name: &str) -> AbilityId {
    AbilityId::from_key(name).expect("an ability")
}

fn graph(looping: bool) -> Arc<SequenceGraph> {
    Arc::new(synthetic_graph(&[
        ("idle", "ACT_DOTA_IDLE", 30, true),
        ("rear", "ACT_DOTA_CAST_ABILITY_1", 30, looping),
    ]))
}

#[test]
fn a_model_makes_only_the_gestures_it_has() {
    let gestures = Gestures::read(&[
        ability(
            "centaur_hoof_stomp",
            GestureMoment::Cast,
            "ACT_DOTA_CAST_ABILITY_1",
        ),
        ability(
            "centaur_stampede",
            GestureMoment::Cast,
            "ACT_DOTA_CENTAUR_STAMPEDE",
        ),
    ]);
    let own = gestures.of_model(&graph(false));
    assert!(own.tells_of_cast(id("centaur_hoof_stomp")));
    assert!(!own.tells_of_cast(id("centaur_stampede")));
}

/// Its gesture is bound with the cast, for it gives way when the weapon turns back.
#[test]
fn the_windup_of_a_throw_is_left_to_its_cast() {
    let hook = "pudge_meat_hook";
    let windup = ability(hook, GestureMoment::Windup, "ACT_DOTA_CAST_ABILITY_1");
    let trigger = Trigger::Windup(Inflictor::Ability(id(hook)));
    let alone = Gestures::read(std::slice::from_ref(&windup));
    assert!(alone.of_model(&graph(false)).begun(trigger, 0).is_some());
    let back = ability(hook, GestureMoment::Return, "ACT_DOTA_IDLE");
    let thrown = Gestures::read(&[windup, back]);
    assert!(thrown.of_model(&graph(false)).begun(trigger, 0).is_none());
    assert_eq!(thrown.returning(id(hook)), Some("ACT_DOTA_IDLE"));
}

/// Whether the gesture of this row goes on so long after it began, over a body that plays this.
fn goes_on(row: GestureBinding, looping: bool, micros: i64, below: Option<&str>) -> bool {
    let graph = graph(looping);
    let own = Gestures::read(&[row]).of_model(&graph);
    let trigger = *own.0.keys().next().expect("the gesture");
    let begun = own.begun(trigger, 0).expect("the gesture");
    let entity = EntityId::new(7, 0);
    let mut body = Animator::new_shared(Arc::clone(&graph));
    if let Some(name) = below {
        let playing = AnimIntent {
            selection: Selection::Activity(graph.activity(name).expect("an activity"), &[]),
            phase: Phase::Rest,
            key: draw_key(entity, 0, 1),
            timing: Timing {
                at: GameTime(0),
                age: Age::ZERO,
                rate: Rate::NORMAL,
            },
        };
        body.start(Slot::Base, playing).expect("it plays");
    }
    let slot = Slot::overlay(4).expect("a slot");
    let intent = intent(&own, begun, entity, GameTime(micros), &[]);
    intent.is_some_and(|intent| is_going_on((&body, slot), intent, begun))
}

#[test]
fn a_gesture_of_a_cast_is_over_with_its_clip() {
    let stomp = || {
        let activity = "ACT_DOTA_CAST_ABILITY_1";
        ability("centaur_hoof_stomp", GestureMoment::Cast, activity)
    };
    assert!(goes_on(stomp(), false, 0, None));
    assert!(goes_on(stomp(), false, 500_000, Some("ACT_DOTA_IDLE")));
    assert!(!goes_on(stomp(), false, 5_000_000, None));
    assert!(!goes_on(stomp(), false, -1, None), "it has not begun");
    // Nothing would ever end one that loops.
    assert!(!goes_on(stomp(), true, 0, None));
}

#[test]
fn a_gesture_of_a_modifier_loops_for_as_long_as_that_is_worn() {
    let spins = || {
        let (name, activity) = (
            crate::forms::tests::effect(0).key,
            "ACT_DOTA_CAST_ABILITY_1",
        );
        row(
            GestureCause::Modifier,
            name,
            GestureMoment::Gained,
            activity,
        )
    };
    assert!(goes_on(spins(), true, 60_000_000, None));
}

#[test]
fn a_body_that_does_the_same_anyway_makes_no_gesture_of_it() {
    let activity = "ACT_DOTA_CAST_ABILITY_1";
    let stomp = ability("centaur_hoof_stomp", GestureMoment::Cast, activity);
    assert!(!goes_on(stomp, false, 0, Some(activity)));
}

/// Whoever jumps into a recording sees for the first time what may have been there all along.
#[test]
fn what_has_no_clock_counts_from_when_it_came_and_else_from_long_ago() {
    const NOW: i64 = 60_000_000;
    let came = |at, known| NOW - Since::Came(at).began(known, NOW);
    assert_eq!(came(Some(NOW - 300_000), None), 300_000);
    // Then the frame tells of it no more, and in the end of another one that has come.
    assert_eq!(came(None, Some(NOW - 9_000_000)), 9_000_000);
    assert_eq!(came(Some(NOW), Some(NOW - 9_000_000)), 0);
    let orb = || {
        let name = crate::forms::tests::effect(0).key;
        let activity = "ACT_DOTA_CAST_ABILITY_1";
        row(
            GestureCause::Modifier,
            name,
            GestureMoment::Gained,
            activity,
        )
    };
    let long_ago = came(None, None);
    assert!(!goes_on(orb(), false, long_ago, None), "over by now");
    assert!(goes_on(orb(), true, long_ago, None), "it loops");
    assert_eq!(Since::Clock(5).began(Some(9), NOW), 5);
}

/// What has just happened tells that it came for two seconds, and it may be gone long before.
#[test]
fn a_gesture_of_a_modifier_is_over_as_soon_as_that_is_gone() {
    let effect = crate::forms::tests::effect(0);
    let activity = "ACT_DOTA_CAST_ABILITY_1";
    let spins = row(
        GestureCause::Modifier,
        effect.key,
        GestureMoment::Gained,
        activity,
    );
    let own = Gestures::read(&[spins]).of_model(&graph(true));
    let trigger = Trigger::Gained(effect.id);
    let mut body = Gesturing::default();
    let mut makes = |on: &[(Trigger, Since)]| {
        let came = [(Moment::Gained(effect.id), 0)];
        body.begun(&own, came.into_iter(), on.iter().copied(), 500_000)
    };
    let worn = makes(&[(trigger, Since::Came(Some(0)))]);
    assert!(worn.contains(&Begun { trigger, began: 0 }), "{worn:?}");
    assert_eq!(makes(&[]), []);
}

/// As it does when it dies.
#[test]
fn a_body_that_leaves_off_makes_no_gesture_and_knows_of_none() {
    let graph = graph(true);
    let effect = crate::forms::tests::effect(0);
    let activity = "ACT_DOTA_CAST_ABILITY_1";
    let spins = row(
        GestureCause::Modifier,
        effect.key,
        GestureMoment::Gained,
        activity,
    );
    let own = Gestures::read(&[spins]).of_model(&graph);
    let begun = own.begun(Trigger::Gained(effect.id), 0).expect("a gesture");
    let slot = Slot::overlay(4).expect("a slot");
    let mut animator = Animator::new_shared(Arc::clone(&graph));
    let spins = intent(&own, begun, EntityId::new(7, 0), GameTime(0), &[]).expect("an intent");
    let handle = animator.start(slot, spins).expect("it plays");
    let mut body = Gesturing {
        now: Some((begun, Some(handle))),
        held: vec![begun],
    };
    assert!(body.sequence(&animator).is_some());
    assert!(body.stop(&mut animator, GameTime(100_000)));
    assert!(
        animator
            .current(slot)
            .is_none_or(|playing| playing.handle != handle)
    );
    assert!(body.sequence(&animator).is_none() && body.held.is_empty());
    assert!(
        !body.stop(&mut animator, GameTime(100_000)),
        "once is enough"
    );
}
