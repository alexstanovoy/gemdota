//! What units do by themselves while they stand around.
use super::*;

const SECOND: i64 = 1_000_000;
/// The sequence that breaks the monotony, and how long it plays.
const RARE: &str = "look_around";
const RARE_LENGTH: i64 = 3 * SECOND;

/// Someone who stands, runs and looks around.
fn rig(rare: Option<(&'static str, &'static str, u32, bool)>) -> ActorRig {
    let always = [
        ("stand", "ACT_DOTA_IDLE", 61, true),
        ("run", "ACT_DOTA_RUN", 31, true),
    ];
    let sequences: Vec<_> = always.into_iter().chain(rare).collect();
    let graph = Arc::new(crate::hydrate::synthetic_graph(&sequences));
    let slots = GestureSlots::new(
        GESTURE_SLOT_DEFAULT,
        GESTURE_SLOT_ABSOLUTE,
        GESTURE_SLOT_ATTACK,
    );
    let slots = slots.expect("three distinct gesture overlay slots");
    ActorRig {
        appearance_key: None,
        model: Link::from_digest([1; 16]),
        skin: 0,
        is_hero: true,
        scale: 1.0,
        form_scale: 1.0,
        roll: None,
        poses: Vec::new(),
        bounds_height: 100.0,
        bone_count: 1,
        activities: StandardActivities::resolve(&graph),
        cast_bindings: CastBindings::new_shared(Arc::clone(&graph), slots),
        gestures: ModelGestures::default(),
        leap_activities: BTreeMap::new(),
        attack_binding: None,
        attack_particles: BTreeSet::new(),
        worn: Arc::from([]),
        pick_mesh: None,
        hitboxes: None,
        wearables: Vec::new(),
        portrait: None,
        lotus_orb_slots: Vec::new(),
        graph,
    }
}

fn who_looks_around() -> ActorRig {
    rig(Some((RARE, "ACT_DOTA_IDLE_RARE", 91, false)))
}

/// One unit through its time, a tick after another.
struct Bystander {
    rig: ActorRig,
    gait: Gait,
    anim: ActorAnim,
    at: GameTime,
}

impl Bystander {
    const TICK: i64 = 33_333;

    fn new(rig: ActorRig, kind: UnitKind, index: u32) -> Self {
        let key = InstanceKey {
            slot: index,
            generation: 0,
        };
        Self {
            gait: Gait {
                entity: EntityId::new(index, 0),
                kind,
                manner: Manner {
                    flags: 0,
                    posture: None,
                },
                moving: false,
                rate_bp: dotaoss_proto::ActivityView::NOMINAL_RATE_BP,
            },
            anim: ActorAnim::new(Look::plain(UnitTemplateId(0)), key, &rig),
            rig,
            at: GameTime(0),
        }
    }

    /// What it plays after another tick, `moving` if it has an order to.
    fn tick(&mut self, moving: bool) -> &str {
        self.at = GameTime(self.at.0 + Self::TICK);
        let gait = Gait {
            moving,
            ..self.gait
        };
        let timing = Timing {
            at: self.at,
            age: Age::ZERO,
            rate: Rate::NORMAL,
        };
        let mut errors = 0;
        self.anim
            .drive_locomotion(&self.rig, gait, &[], timing, &mut errors);
        assert_eq!(errors, 0, "at {:?}", self.at);
        let playing = self.anim.animator.current(Slot::Base);
        let sequence = playing.expect("something plays").sequence;
        &self.rig.graph.sequence(sequence).expect("its own").name
    }

    /// Stands until it plays `name`, and for how long. None if that takes over a minute.
    fn stand_until(&mut self, name: &str) -> Option<i64> {
        let since = self.at.0;
        while self.at.0 - since < 60 * SECOND {
            if self.tick(false) == name {
                return Some(self.at.0 - since);
            }
        }
        None
    }

    /// How long it stands at first before it looks around.
    fn first_wait(kind: UnitKind, index: u32) -> i64 {
        let mut unit = Self::new(who_looks_around(), kind, index);
        assert_eq!(unit.tick(false), "stand");
        let waited = unit.stand_until(RARE).expect("it looks around");
        // It is noticed on the tick after.
        waited - Self::TICK
    }
}

#[test]
fn who_stands_around_looks_around_once_in_15_to_25_seconds_and_each_when_it_likes() {
    let waits: BTreeSet<_> = (1..=24)
        .map(|index| Bystander::first_wait(UnitKind::Hero, index))
        .collect();
    let [least, most] = [waits.first(), waits.last()].map(|wait| *wait.expect("24 waits"));
    assert!(least >= 15 * SECOND - Bystander::TICK, "{least}");
    assert!(most <= 25 * SECOND, "{most}");
    assert!(waits.len() > 20, "{} different waits", waits.len());
    assert!(most - least > 5 * SECOND, "from {least} to {most}");
}

#[test]
fn a_unit_waits_as_long_whenever_a_match_is_seen_again() {
    let wait = || Bystander::first_wait(UnitKind::CreepMelee, 7);
    assert_eq!(wait(), wait());
}

#[test]
fn who_has_looked_around_stands_again_and_waits_anew() {
    let mut unit = Bystander::new(who_looks_around(), UnitKind::Hero, 3);
    for _ in 0..3 {
        unit.stand_until(RARE).expect("it looks around");
        let looked = unit.stand_until("stand").expect("it stands again");
        assert!((looked - RARE_LENGTH).abs() <= Bystander::TICK, "{looked}");
        let mut again = 0;
        while again < 14 * SECOND {
            assert_eq!(unit.tick(false), "stand", "{again} after");
            again += Bystander::TICK;
        }
    }
}

#[test]
fn an_order_ends_looking_around_at_once_and_the_wait_begins_anew_after() {
    let mut unit = Bystander::new(who_looks_around(), UnitKind::Hero, 3);
    unit.stand_until(RARE).expect("it looks around");
    assert_eq!(unit.tick(false), RARE);
    assert_eq!(unit.tick(true), "run");
    assert_eq!(unit.tick(false), "stand");
    let waited = unit.stand_until(RARE).expect("it looks around again");
    assert!(waited >= 15 * SECOND - Bystander::TICK, "{waited}");
}

#[test]
fn who_is_on_its_way_never_looks_around() {
    let mut unit = Bystander::new(who_looks_around(), UnitKind::Hero, 3);
    assert_eq!(unit.tick(false), "stand");
    while unit.at.0 < 60 * SECOND {
        assert_eq!(unit.tick(true), "run");
    }
}

#[test]
fn a_building_waits_twice_as_long_as_a_unit() {
    let key = draw_key(EntityId::new(5, 0), 13, 1);
    let unit = fidget_interval(UnitKind::Hero, &key);
    assert_eq!(fidget_interval(UnitKind::Tower, &key), 2 * unit);
    for index in 1..=8 {
        let [unit, tower] =
            [UnitKind::Hero, UnitKind::Tower].map(|kind| Bystander::first_wait(kind, index));
        assert!((tower - 2 * unit).abs() <= 2 * Bystander::TICK);
        assert!((30 * SECOND - Bystander::TICK..=50 * SECOND).contains(&tower));
    }
}

#[test]
fn who_has_nothing_else_to_do_just_stands() {
    let mut unit = Bystander::new(rig(None), UnitKind::Hero, 3);
    while unit.at.0 < 60 * SECOND {
        assert_eq!(unit.tick(false), "stand");
    }
}

#[test]
fn activity_moving_flag_does_not_interrupt_stationary_fidget() {
    let mut unit = Bystander::new(who_looks_around(), UnitKind::Hero, 3);
    unit.stand_until(RARE).expect("it looks around");
    assert_eq!(unit.tick(false), RARE);
    unit.gait.manner = Manner::of(
        ActivityFlags {
            bits: ActivityFlags::MOVING,
        },
        None,
    );
    assert_eq!(unit.tick(false), RARE);
    unit.gait.manner = Manner::of(ActivityFlags::default(), None);
    assert_eq!(unit.tick(false), RARE);
}
