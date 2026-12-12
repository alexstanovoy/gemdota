mod support;
use gemdota2_anim::*;
use heatel::keyvalues::Kv;
use support::{Install, hero};

fn install() -> &'static Install {
    static DATA: std::sync::OnceLock<Install> = std::sync::OnceLock::new();
    DATA.get_or_init(Install::open)
}

fn graph(unit: &Kv) -> SequenceGraph {
    let path = unit.get("Model").unwrap().as_str().unwrap();
    let bytes = install().bytes(&format!("{path}_c"));
    SequenceGraph::read(&heatel::Resource::parse(&bytes).unwrap())
        .unwrap_or_else(|e| panic!("{path}: {e}"))
}

fn occurrence() -> DrawKey {
    DrawKey {
        match_id: MatchId(7),
        perspective: Perspective(0),
        instance: InstanceId(12),
        occurrence: OccurrenceId(9),
        role: 0,
        path: 0,
        ordinal: 0,
    }
}

fn attack(distance: Option<u32>, speed: Option<u32>) -> Swing {
    Swing {
        distance: distance.map(AttackDistance),
        speed: speed.map(AttackSpeed),
    }
}

#[test]
fn attack_distance_and_speed_use_the_last_inclusive_authored_tier() {
    let file = install().hero("mars");
    let unit = hero(&file, "mars");
    let graph = graph(unit);
    let attack_set = AttackBinding::read(
        &graph,
        unit,
        None,
        graph.activity("ACT_DOTA_ATTACK").unwrap(),
    )
    .unwrap();
    let tag = |name| graph.modifier(name).unwrap();
    for (distance, speed, near, tempo) in [
        (
            (90 << 16) - 1,
            (140 << 16) - 1,
            "attack_closest_range",
            None,
        ),
        (90 << 16, 140 << 16, "attack_close_range", Some("fast")),
        (150 << 16, 180 << 16, "attack_medium_range", Some("faster")),
        (250 << 16, 230 << 16, "attack_long_range", Some("fastest")),
        (
            250 << 16,
            300 << 16,
            "attack_long_range",
            Some("super_fast"),
        ),
    ] {
        let mut animator = Animator::new(&graph);
        let swing = attack_set
            .start(
                &mut animator,
                attack(Some(distance), Some(speed)),
                &[],
                occurrence(),
                ActionTime::Elapsed(Timing {
                    at: GameTime(0),
                    age: Age::ZERO,
                    rate: Rate::NORMAL,
                }),
            )
            .unwrap();
        assert_eq!(swing.handle.slot(), Slot::Base);
        let selected = animator.current(Slot::Base).unwrap();
        let row = graph
            .variants(selected.activity.unwrap())
            .unwrap()
            .iter()
            .find(|v| v.sequence == selected.sequence)
            .unwrap();
        assert!(row.required.contains(&tag(near)));
        assert_eq!(row.required.len(), 1 + usize::from(tempo.is_some()));
        if let Some(name) = tempo {
            assert!(row.required.contains(&tag(name)))
        }
    }
    let timing = ActionTime::Elapsed(Timing {
        at: GameTime(0),
        age: Age::ZERO,
        rate: Rate::NORMAL,
    });
    let mut animator = Animator::new(&graph);
    assert_eq!(
        attack_set.start(
            &mut animator,
            attack(None, Some(0)),
            &[],
            occurrence(),
            timing
        ),
        Err(ActionError::DistanceWithheld)
    );
    assert_eq!(
        attack_set.start(
            &mut animator,
            attack(Some(0), None),
            &[],
            occurrence(),
            timing
        ),
        Err(ActionError::SpeedWithheld)
    );
    assert!(animator.current(Slot::Base).is_none());
}

#[test]
fn attack_gain_and_progress_drive_the_same_occurrence_through_recovery() {
    let file = install().hero("pudge");
    let unit = hero(&file, "pudge");
    let graph = graph(unit);
    let binding = AttackBinding::read(
        &graph,
        unit,
        None,
        graph.activity("ACT_DOTA_ATTACK").unwrap(),
    )
    .unwrap();
    let mut animator = Animator::new(&graph);
    let progress = |us, elapsed, gain| {
        ActionTime::Progress(
            GameTime(us),
            ActionProgress {
                elapsed: Beats(elapsed),
                point: Beats(500),
                per_second: Beats(gain),
            },
        )
    };
    let active = binding
        .start(
            &mut animator,
            attack(Some(0), Some(200 << 16)),
            &[],
            occurrence(),
            progress(0, 0, 2000),
        )
        .unwrap();
    let first = animator.current(Slot::Base).unwrap().sequence;
    assert_eq!(animator.next_marker().unwrap().at, GameTime(250_000));
    active
        .reanchor(&mut animator, progress(125000, 250, 1000), false)
        .unwrap();
    let marker = animator.next_marker().unwrap();
    assert_eq!(marker.at, GameTime(375000));
    animator.fire(marker).unwrap();
    active
        .reanchor(&mut animator, progress(375000, 500, 1000), true)
        .unwrap();
    let held = animator.current(Slot::Base).unwrap();
    assert_eq!(held.sequence, first);
    assert_eq!(held.phase, Phase::Recovery);
    assert_eq!(held.handle, active.handle);
}
