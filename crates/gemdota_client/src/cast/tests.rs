//! What the spells of a unit do to the way it stands and to what it holds.
use super::*;
use dotaoss_proto::TetherHead;
use gemdota_assets::{BodyChange, FormCause, GestureBinding, GestureCause, GestureMoment};

const HERO: u32 = 7;

fn tether(returning: bool) -> TetherView {
    let hook = AbilityId::from_key("pudge_meat_hook").expect("an ability");
    TetherView {
        id: EntityId::new(1, 0),
        inflictor: Inflictor::Ability(hook),
        viewer: Team::Radiant,
        source: Some(EntityId::new(HERO, 0)),
        head: Some(TetherHead {
            cast_direction: Angle::default(),
            speed: Fixed::ZERO,
            returning,
            caught: None,
            origin: None,
        }),
        spans: Vec::new(),
    }
}

/// It is seen a little later than the cast ends, and gone before the gesture is.
#[test]
fn a_thrown_weapon_is_out_until_nothing_ties_it_to_its_thrower() {
    let seen = [None, Some(false), Some(false), Some(true), None, None];
    let lines = seen.iter().scan(Line::None, |line, seen| {
        *line = line.next(seen.map(tether).as_ref());
        Some(*line)
    });
    assert_eq!(
        lines.collect::<Vec<_>>(),
        [
            Line::None,
            Line::Out,
            Line::Out,
            Line::Back,
            Line::Gone,
            Line::Gone
        ]
    );
}

#[test]
fn channel_and_cast_elapsed_convert_beats_and_ticks_without_unit_mismatch() {
    use dotaoss_proto::{MapId, Tick, TickRate, UnitActionView};

    let ch_def = dotaoss_core::ABILITIES
        .iter()
        .find(|def| def.duration > 0)
        .expect("a channelled ability");
    let ch_ability = ch_def.id;
    let graph = Arc::new(crate::hydrate::synthetic_graph(&[
        ("idle", "ACT_DOTA_IDLE", 30, true),
        ("cast", "ACT_DOTA_CAST_ABILITY_1", 30, false),
        ("chan", "ACT_DOTA_CHANNEL_ABILITY_1", 30, true),
    ]));
    let anim_data = gemdota_assets::AnimBindings {
        casts: vec![gemdota_assets::CastAnimData {
            ability: ch_def.key.into(),
            cast: Some("ACT_DOTA_CAST_ABILITY_1".into()),
            behavior: None,
            channel: Some("ACT_DOTA_CHANNEL_ABILITY_1".into()),
            gesture: None,
            playback_millionths: 1_000_000,
            ignores_model_scale: false,
            points_us: vec![300_000],
        }],
        attack: gemdota_assets::AttackAnimData::default(),
    };
    let (cast_bindings, leap_activities, attack_binding) =
        build_cooked_bindings(&graph, &anim_data, None, &CodeGestures::default());
    let rig = ActorRig {
        appearance_key: None,
        model: Link::from_digest([3; 16]),
        skin: 0,
        is_hero: true,
        scale: 1.0,
        form_scale: 1.0,
        roll: None,
        poses: Vec::new(),
        bounds_height: 100.0,
        bone_count: 1,
        activities: StandardActivities::resolve(&graph),
        cast_bindings,
        gestures: ModelGestures::default(),
        leap_activities,
        attack_binding,
        attack_particles: BTreeSet::new(),
        worn: Arc::from([]),
        pick_mesh: None,
        hitboxes: None,
        wearables: Vec::new(),
        portrait: None,
        lotus_orb_slots: Vec::new(),
        graph: Arc::clone(&graph),
    };
    let look = Look::plain(UnitTemplateId(0));
    let key_of = |slot| InstanceKey {
        slot,
        generation: 1,
    };
    let tick_rate = TickRate::DOTA;
    let beats_per_tick = Beat::PER_TICK as u32;
    let beats_per_second = Beat::PER_TICK * u64::from(tick_rate.per_second());
    let at = GameTime(2_000_000);
    let make_step = |elapsed_beats| ActionStep {
        at,
        rate: Rate::NORMAL,
        elapsed_beats,
        beats_per_second,
        tick: 60,
        tick_rate,
        map_id: MapId::DOTA,
        recovery: false,
    };

    // 1. Channel with phase_zero elapsed in beats (15 ticks * 1000 beats/tick = 15_000 beats = 500_000 us at 30 Hz).
    let mut obs = crate::forms::tests::unit(HERO, Vec::new(), Vec::new());
    obs.action = Some(UnitActionView {
        began: Tick::new(45),
        phase: ActionPhase::Channel,
        phase_zero: Beat::at(Tick::new(45)),
        inflictor: Some(Inflictor::Ability(ch_ability)),
    });
    let mut actor = ActorAnim::new(look, key_of(1), &rig);
    let mut pose_errors = 0;
    actor.drive_channel_phase(
        &rig,
        &obs,
        &[],
        make_step(15 * beats_per_tick),
        &mut pose_errors,
    );
    assert_eq!(pose_errors, 0);
    let (_, active) = actor.action.expect("channel active");
    let current = actor
        .animator
        .current(active.handle.slot())
        .expect("active layer");
    assert_eq!(current.timing.age, Age::from_micros(500_000).unwrap());

    // 2. Sub-tick beat overshoot (15.5 ticks = 15_500 beats = 516_666 us at 30 Hz).
    let mut actor = ActorAnim::new(look, key_of(3), &rig);
    actor.drive_channel_phase(
        &rig,
        &obs,
        &[],
        make_step(15 * beats_per_tick + 500),
        &mut pose_errors,
    );
    assert_eq!(pose_errors, 0);
    let (_, active) = actor.action.expect("sub-tick channel active");
    let current = actor
        .animator
        .current(active.handle.slot())
        .expect("active layer");
    assert_eq!(current.timing.age, Age::from_micros(516_666).unwrap());

    // 3. CastPoint with phase_zero elapsed in beats (9 ticks = 9_000 beats = 300_000 us at 30 Hz, began at tick 60 - 9 = 51).
    let mut cast_obs = crate::forms::tests::unit(HERO, Vec::new(), Vec::new());
    cast_obs.action = Some(UnitActionView {
        began: Tick::new(51),
        phase: ActionPhase::CastPoint,
        phase_zero: Beat::at(Tick::new(51)),
        inflictor: Some(Inflictor::Ability(ch_ability)),
    });
    let mut actor = ActorAnim::new(look, key_of(4), &rig);
    actor.drive_cast_phase(
        &rig,
        &cast_obs,
        &[],
        make_step(9 * beats_per_tick),
        None,
        &mut pose_errors,
    );
    assert_eq!(pose_errors, 0);
    let (kind, active) = actor.action.expect("cast active");
    assert_eq!(
        kind,
        ActionKind::Cast {
            ability: ch_ability,
            began: 51,
            recovery: false,
        }
    );
    let current = actor
        .animator
        .current(active.handle.slot())
        .expect("active layer");
    assert_eq!(current.timing.age, Age::from_micros(300_000).unwrap());
}

/// Another pack may tell something else.
#[test]
fn what_bodies_do_is_forgotten_with_the_pack_that_told_of_it() {
    let modifier = crate::forms::tests::effect(0).key;
    let desc = |activity: &str| MatchDescriptor {
        forms: vec![crate::forms::tests::row(
            FormCause::Modifier,
            modifier,
            1,
            1,
        )],
        gestures: vec![GestureBinding {
            cause: GestureCause::Modifier,
            name: modifier.into(),
            moment: GestureMoment::Gained,
            is_of_caster: false,
            activity: activity.into(),
        }],
        body_changes: vec![BodyChange {
            modifier: modifier.into(),
            size_bp: 3_000,
            ..BodyChange::default()
        }],
        ..MatchDescriptor::default()
    };
    let mut cast = Cast::default();
    let knows = |cast: &Cast| {
        let is_empty = [
            cast.forms.is_empty(),
            cast.gestures.is_empty(),
            cast.changes.is_empty(),
        ];
        is_empty.map(|is_empty| !is_empty)
    };
    cast.learn_bodies(&desc("ACT_DOTA_RUN"));
    assert_eq!(knows(&cast), [true; 3]);
    cast.reset();
    assert_eq!(knows(&cast), [false; 3]);
    cast.learn_bodies(&desc("ACT_DOTA_IDLE"));
    let told = format!("{:?}", cast.gestures);
    assert!(told.contains("ACT_DOTA_IDLE"), "{told}");
}
