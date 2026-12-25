use crate::shared_install as install;
use crate::support::hero;
use gemdota2_anim::*;
use heatel::keyvalues::Kv;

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

fn global() -> &'static Kv {
    static ABILITIES: std::sync::OnceLock<Kv> = std::sync::OnceLock::new();
    ABILITIES
        .get_or_init(|| install().script("scripts/npc/npc_abilities.txt"))
        .get("DOTAAbilities")
        .unwrap()
}

fn cast_fact(id: u32) -> CastFact<'static> {
    CastFact {
        ability: Some(AbilityKey(id)),
        stage: CastStage::Windup(1),
        modifiers: &[],
        key: occurrence(),
        time: ActionTime::Elapsed(Timing {
            at: GameTime(0),
            age: Age::ZERO,
            rate: Rate::NORMAL,
        }),
    }
}

#[test]
fn distinct_cast_and_channel_routes_keep_omissions_and_reject_hidden_inflictors() {
    let file = install().hero("pudge");
    let unit = hero(&file, "pudge");
    let graph = graph(unit);
    let mut actor = Animator::new(&graph);
    let mut book = CastBindings::new(&graph, GestureSlots::new(1, 2, 3).unwrap());
    book.bind(AbilityKey(8), global(), unit, "pudge_meat_hook")
        .unwrap();
    book.bind(AbilityKey(9), global(), unit, "pudge_dismember")
        .unwrap();
    assert_eq!(
        book.start(&mut actor, cast_fact(8)),
        Err(ActionError::MissingActivity)
    );
    assert_eq!(
        book.start(
            &mut actor,
            CastFact {
                stage: CastStage::Channel,
                ..cast_fact(8)
            }
        ),
        Err(ActionError::NoMapping)
    );
    assert_eq!(
        book.start(
            &mut actor,
            CastFact {
                ability: None,
                ..cast_fact(9)
            }
        ),
        Err(ActionError::InflictorWithheld)
    );
    assert!(actor.current(Slot::Base).is_none());
    let cast = book.start(&mut actor, cast_fact(9)).unwrap();
    assert_eq!(
        actor.current(cast.handle.slot()).unwrap().sequence.index(),
        15
    );
    let channel = book
        .start(
            &mut actor,
            CastFact {
                stage: CastStage::Channel,
                ..cast_fact(9)
            },
        )
        .unwrap();
    let held = actor.current(channel.handle.slot()).unwrap();
    assert_eq!(held.phase, Phase::Channel);
    assert_eq!(
        graph.sequence(held.sequence).unwrap().name,
        "pudge_dismember_mid_anim"
    );
    assert_eq!(
        actor.stop(cast.handle, GameTime(0), Stop::Snap),
        Err(AnimError::StaleHandle)
    );
}

#[test]
fn scaled_cast_keeps_authored_rate_and_the_selected_gesture_during_recovery() {
    for (hero_name, key, speed, slot) in [
        ("brewmaster", "brewmaster_thunder_clap", 125000, Slot::Base),
        (
            "nevermore",
            "nevermore_shadowraze1",
            100000,
            Slot::overlay(4).unwrap(),
        ),
    ] {
        let file = install().hero(hero_name);
        let unit = hero(&file, hero_name);
        let graph = graph(unit);
        let routes = GestureSlots::new(4, 6, 7).unwrap();
        let mut book = CastBindings::new(&graph, routes);
        book.bind(AbilityKey(77), global(), unit, key).unwrap();
        let mut actor = Animator::new(&graph);
        let active = book.start(&mut actor, cast_fact(77)).unwrap();
        assert_eq!(active.handle.slot(), slot);
        let timing = actor.current(slot).unwrap().timing;
        assert_eq!(timing.age_at(GameTime(100000)).unwrap().micros(), speed);
        let time = ActionTime::Elapsed(Timing {
            at: GameTime(100001),
            age: Age::from_micros(100000).unwrap(),
            rate: Rate::HOLD,
        });
        active.reanchor(&mut actor, time, true).unwrap();
        assert_eq!(
            actor
                .current(slot)
                .unwrap()
                .timing
                .age_at(GameTime(200000))
                .unwrap()
                .micros(),
            speed
        );
    }
}

#[test]
fn every_enabled_hero_selects_an_attack_and_every_ability_reports_its_exact_route() {
    let mut attacks = 0;
    let mut inherited = [0; 3];
    let mut missing = [0; 3];
    let mut inherited_channels = 0;
    let mut cast = [0; 5];
    let mut channel = [0; 5];
    let routes = GestureSlots::new(0, 1, 2).unwrap();
    for entry in install()
        .pak
        .entries()
        .filter(|e| e.dir() == "scripts/npc/heroes" && e.ext() == "txt")
    {
        let path = entry.path();
        let key = path.rsplit_once('/').unwrap().1.trim_end_matches(".txt");
        let file = install().script(&path);
        let Some(unit) = file.get("DOTAHeroes").and_then(|r| r.get(key)) else {
            continue;
        };
        if unit.get("Enabled").and_then(Kv::as_str) != Some("1") {
            continue;
        }
        let graph = graph(unit);
        let activity = graph.activity("ACT_DOTA_ATTACK").unwrap();
        let binding = AttackBinding::read(&graph, unit, None, activity).unwrap();
        let mut actor = Animator::new(&graph);
        for (distance, speed) in [(0, 100), (450, 400)] {
            let handle = binding
                .start(
                    &mut actor,
                    attack(Some(distance << 16), Some(speed << 16)),
                    &[],
                    occurrence(),
                    cast_fact(0).time,
                )
                .unwrap_or_else(|e| panic!("{key} attack {distance}/{speed}: {e:?}"));
            assert_eq!(
                actor.current(handle.handle.slot()).unwrap().activity,
                Some(activity)
            );
        }
        attacks += 1;
        let mut book = CastBindings::new(&graph, routes);
        let rows = unit
            .get("AbilityDefinitions")
            .and_then(Kv::block)
            .unwrap_or_default();
        for (i, (name, definition)) in rows.iter().enumerate() {
            let id = AbilityKey(i as u32);
            book.bind(id, global(), unit, name).unwrap();
            let row = book.get(id).unwrap();
            if let Some(parent) = definition.get("_base").and_then(Kv::as_str) {
                let parent = unit.get("AbilityDefinitions").unwrap().get(parent).unwrap();
                assert!(definition.get("AbilityCastAnimation").is_none());
                if definition.get("AbilityChannelAnimation").is_none()
                    && let Some(activity) =
                        parent.get("AbilityChannelAnimation").and_then(Kv::as_str)
                {
                    let channel = graph.activity(activity).unwrap();
                    assert_eq!(row.channel, ActivityLink::Model(channel));
                    assert!(
                        graph
                            .variants(channel)
                            .unwrap()
                            .iter()
                            .any(|v| v.required.is_empty())
                    );
                    inherited_channels += 1;
                }
                let declared = parent
                    .get("AbilityCastAnimation")
                    .and_then(Kv::as_str)
                    .unwrap();
                if declared == "ACT_INVALID" {
                    assert_eq!(row.cast, ActivityLink::Disabled);
                    inherited[0] += 1;
                } else {
                    let activity = graph.activity(declared).unwrap();
                    assert_eq!(row.cast, ActivityLink::Model(activity));
                    let tagged = graph
                        .variants(activity)
                        .unwrap()
                        .iter()
                        .all(|v| !v.required.is_empty());
                    inherited[1 + usize::from(tagged)] += 1;
                }
            }
            for (stage, link, counts) in [
                (CastStage::Windup(1), &row.cast, &mut cast),
                (CastStage::Channel, &row.channel, &mut channel),
            ] {
                let mut actor = Animator::new(&graph);
                let request = CastFact {
                    stage,
                    ..cast_fact(i as u32)
                };
                let result = book.start(&mut actor, request);
                let index = match link {
                    ActivityLink::Unspecified => {
                        assert_eq!(result, Err(ActionError::NoMapping));
                        0
                    }
                    ActivityLink::Disabled => {
                        assert_eq!(result, Err(ActionError::Disabled));
                        assert!(actor.current(Slot::Base).is_none());
                        1
                    }
                    ActivityLink::Passive(_) => {
                        assert_eq!(stage, CastStage::Windup(1));
                        assert_eq!(result, Err(ActionError::PassiveDeclaration));
                        assert!(actor.current(Slot::Base).is_none());
                        missing[0] += 1;
                        2
                    }
                    ActivityLink::Attack(_) => {
                        assert_eq!(stage, CastStage::Windup(1));
                        assert_eq!(result, Err(ActionError::NeedsSwing));
                        assert!(actor.current(Slot::Base).is_none());
                        // Supply a separate actual swing. The cast request alone
                        // must not trigger the attack or consume its occurrence.
                        let fact = attack(Some(100 << 16), Some(150 << 16));
                        let active = binding
                            .start(&mut actor, fact, &[], occurrence(), request.time)
                            .unwrap();
                        assert_eq!(
                            actor.current(active.handle.slot()).unwrap().phase,
                            Phase::Attack
                        );
                        missing[1] += 1;
                        2
                    }
                    ActivityLink::Unresolved(name) => {
                        if stage == CastStage::Windup(1) {
                            missing[2] += 1;
                        }
                        assert_ne!(name, "ACT_INVALID");
                        assert_eq!(result, Err(ActionError::MissingActivity));
                        2
                    }
                    ActivityLink::Model(activity) => {
                        let variants = graph.variants(*activity).unwrap();
                        if variants.iter().all(|v| !v.required.is_empty()) {
                            assert_eq!(result, Err(ActionError::Animation(AnimError::NoSequence)));
                            let tagged = CastFact {
                                modifiers: &variants[0].required,
                                ..request
                            };
                            let choice = book.start(&mut actor, tagged).unwrap();
                            assert_eq!(
                                actor.current(choice.handle.slot()).unwrap().activity,
                                Some(*activity)
                            );
                            3
                        } else {
                            let choice = result.unwrap_or_else(|e| panic!("{key} {name}: {e:?}"));
                            let expected = if stage == CastStage::Channel {
                                Slot::Base
                            } else {
                                row.gesture.map_or(Slot::Base, |s| routes.slot(s))
                            };
                            assert_eq!(choice.handle.slot(), expected);
                            let played = actor.current(expected).unwrap();
                            assert!(variants.iter().any(|v|v.sequence==played.sequence && v.required.is_empty()));
                            4
                        }
                    }
                };
                counts[index] += 1;
            }
        }
    }
    // Raw KV activity names joined to all ASEQ activity rows, independent of draws.
    assert_eq!(attacks, 128);
    // Include the 15 explicit _base links above as well as verifying the
    // original 1,323 local rows independently of the resolver (build 7029).
    assert_eq!(inherited, [10, 3, 2]);
    assert_eq!(missing, [52, 9, 70]);
    assert_eq!(cast, [464, 87, 131, 9, 632]);
    assert_eq!(
        [
            cast[0] + 15,
            cast[1] - 10,
            cast[2],
            cast[3] - 2,
            cast[4] - 3
        ],
        [479, 77, 131, 7, 629]
    );
    assert_eq!(inherited_channels, 1);
    assert_eq!(channel, [1310, 0, 5, 1, 7]);
    assert_eq!(
        [
            channel[0] + inherited_channels,
            channel[1],
            channel[2],
            channel[3],
            channel[4] - inherited_channels
        ],
        [1311, 0, 5, 1, 6]
    );
}

#[test]
fn explicit_invalid_cast_blocks_inherited_playback_without_replacing_an_existing_pose() {
    let file = install().hero("alchemist");
    let unit = hero(&file, "alchemist");
    let graph = graph(unit);
    let mut book = CastBindings::new(&graph, GestureSlots::new(0, 1, 2).unwrap());
    let key = "alchemist_chemical_rage";
    let inherited =
        heatel::keyvalues::parse_kv(r#""ability_base" {"AbilityCastAnimation" "ACT_DOTA_IDLE"}"#)
            .unwrap();
    book.bind(AbilityKey(1), &inherited, unit, key).unwrap();
    assert_eq!(
        book.get(AbilityKey(1)).unwrap().cast,
        ActivityLink::Disabled
    );
    let mut actor = Animator::new(&graph);
    let idle = graph.activity("ACT_DOTA_IDLE").unwrap();
    let original = actor
        .start(
            Slot::Base,
            AnimIntent {
                selection: Selection::Activity(idle, &[]),
                phase: Phase::Rest,
                key: occurrence(),
                timing: Timing {
                    at: GameTime(0),
                    age: Age::ZERO,
                    rate: Rate::NORMAL,
                },
            },
        )
        .unwrap();
    assert_eq!(
        book.start(&mut actor, cast_fact(1)),
        Err(ActionError::Disabled)
    );
    assert_eq!(actor.current(Slot::Base).unwrap().handle, original);
}

#[test]
fn local_and_shared_base_chains_resolve_each_field_and_reject_cycles() {
    let unit = heatel::keyvalues::parse_kv(
        r#""AbilityDefinitions"{
        "leaf"{"BaseClass" "mid" "AbilityCastPoint" "0.25"}
        "mid"{"BaseClass" "parent" "AbilityChannelAnimation" ""}
        "cycle"{"BaseClass" "other"}
    }"#,
    )
    .unwrap();
    let shared = heatel::keyvalues::parse_kv(
        r#"
        "ability_base"{"AbilityCastGestureSlot" "DEFAULT"}
        "leaf"{"AnimationPlaybackRate" "1.25"}
        "mid"{"AbilityCastPoint" "0.5"}
        "parent"{"AbilityCastAnimation" "inherited" "AbilityChannelAnimation" "cleared"}
        "other"{"BaseClass" "cycle"}
    "#,
    )
    .unwrap();
    let row = AbilityAnimation::read(&shared, &unit, "leaf")
        .unwrap()
        .unwrap();
    assert_eq!(row.cast, Some("inherited"));
    assert_eq!(row.channel, None);
    assert_eq!(row.gesture, Some(GestureSlot::Default));
    assert_eq!(row.cast_point(1), Some(Span(250000)));
    assert_eq!(row.playback, Rate::fit(Span(5), Span(4)).unwrap());
    assert_eq!(
        AbilityAnimation::read(&shared, &unit, "cycle").unwrap_err(),
        gemdota2_anim::DecodeError::CyclicBaseClass {
            key: "cycle".to_owned(),
            cursor: "cycle".to_owned(),
        }
    );
}

#[test]
fn explicit_base_reference_precedes_class_and_uses_case_insensitive_definition_keys() {
    let unit = heatel::keyvalues::parse_kv(
        r#""AbilityDefinitions" {
        "caster" { "_base" "Parent" "BaseClass" "other" }
        "clear" { "_base" "PARENT" "AbilityCastAnimation" "ACT_INVALID" }
    }"#,
    )
    .unwrap();
    let shared = heatel::keyvalues::parse_kv(
        r#"
        "parent" {"_base" "root" "AbilityCastAnimation" "enabled"}
        "root" {"AbilityChannelAnimation" "chan"}
        "other" {"AbilityCastAnimation" "wrong"}
    "#,
    )
    .unwrap();
    let cast = AbilityAnimation::read(&shared, &unit, "CASTER")
        .unwrap()
        .unwrap();
    assert_eq!(cast.cast, Some("enabled"));
    assert_eq!(cast.channel, Some("chan"));
    let cleared = AbilityAnimation::read(&shared, &unit, "clear")
        .unwrap()
        .unwrap();
    assert_eq!(cleared.cast, Some("ACT_INVALID"));
}

#[test]
fn summon_slots_resolve_the_declaring_scripts_cast_on_the_visible_units_own_rig() {
    let files = install()
        .pak
        .entries()
        .filter(|e| e.dir() == "scripts/npc/heroes" && e.ext() == "txt")
        .map(|e| install().script(&e.path()))
        .collect::<Vec<_>>();
    let owners = files
        .iter()
        .filter_map(|doc| doc.get("DOTAHeroes"))
        .flat_map(Kv::children)
        .map(|(_, u)| u)
        .filter(|u| u.get("Enabled").and_then(Kv::as_str) == Some("1"));
    let sources = AbilitySources::new(global(), owners);
    let file = install().script("scripts/npc/npc_units.txt");
    let units = file.get("DOTAUnits").unwrap();
    for (key, model, activity) in [
        (
            "lone_druid_spirit_bear_fetch",
            "models/heroes/lone_druid/spirit_bear.vmdl",
            "ACT_DOTA_CAST_ABILITY_4",
        ),
        (
            "dark_troll_warlord_raise_dead",
            "models/creeps/neutral_creeps/n_creep_troll_dark_b/n_creep_troll_dark_b.vmdl",
            "ACT_DOTA_CAST_ABILITY_2",
        ),
    ] {
        let (unit, slot) = units
            .children()
            .iter()
            .find_map(|(_, u)| {
                if u.get("Model")?.as_str()? != model {
                    return None;
                }
                let slot = u.children().iter().find_map(|(field, v)| {
                    if v.as_str() != Some(key) {
                        return None;
                    }
                    field.strip_prefix("Ability")?.parse::<u16>().ok()
                })?;
                Some((u, slot))
            })
            .unwrap();
        let graph = graph(unit);
        let mut bindings = CastBindings::new(&graph, GestureSlots::new(0, 1, 2).unwrap());
        let id = AbilityKey(8);
        assert_eq!(bindings.bind_slot(id, &sources, unit, slot).unwrap(), key);
        let expected = graph.activity(activity).unwrap();
        assert_eq!(
            bindings.get(id).unwrap().cast,
            ActivityLink::Model(expected)
        );
        let mut actor = Animator::new(&graph);
        let chosen = bindings.start(&mut actor, cast_fact(8)).unwrap();
        assert_eq!(
            actor.current(chosen.handle.slot()).unwrap().activity,
            Some(expected)
        );
    }
}

#[test]
fn ambiguous_foreign_declarations_cannot_bind_by_picking_the_first_hero() {
    let script = heatel::keyvalues::parse_kv;
    let a = script(r#""AbilityDefinitions" { "same" {"AbilityCastAnimation" "first"} }"#).unwrap();
    let b = script(r#""AbilityDefinitions" { "same" {"AbilityCastAnimation" "second"} }"#).unwrap();
    let unit = script(r#""Ability1" "same""#).unwrap();
    let owners = AbilitySources::new(global(), [&a, &b]);
    let rig = graph(hero(&install().hero("axe"), "axe"));
    let mut book = CastBindings::new(&rig, GestureSlots::new(0, 1, 2).unwrap());
    assert_eq!(
        book.bind_slot(AbilityKey(1), &owners, &unit, 1),
        Err(gemdota2_anim::DecodeError::AmbiguousAbility {
            name: "same".to_owned(),
        })
    );
    assert!(book.get(AbilityKey(1)).is_none());
}

fn drain_due_markers(actor: &mut Animator<'_>, at: GameTime) {
    while let Some(due) = actor.next_marker() {
        if due.at >= at {
            break;
        }
        actor.fire(due).expect("marker fires cleanly");
    }
}

#[test]
fn attack_recovery_continues_without_rewind_for_lane_creeps_and_heroes() {
    let units = install().script("scripts/npc/npc_units.txt");
    let dota_units = units.get("DOTAUnits").unwrap();
    let base_unit = dota_units.get("npc_dota_units_base");
    let creep_cases = [
        ("npc_dota_creep_goodguys_melee", 533_000u32),
        ("npc_dota_creep_badguys_melee", 533_000),
        ("npc_dota_creep_goodguys_ranged", 300_000),
        ("npc_dota_creep_badguys_ranged", 300_000),
        ("npc_dota_goodguys_siege", 1_300_000),
        ("npc_dota_badguys_siege", 1_300_000),
    ];
    for (name, backswing_us) in creep_cases {
        let unit = dota_units.get(name).unwrap();
        let g = graph(unit);
        let binding =
            AttackBinding::read(&g, unit, base_unit, g.activity("ACT_DOTA_ATTACK").unwrap())
                .unwrap();
        let point = binding.point().unwrap();
        let mut actor = Animator::new(&g);
        let active = binding
            .start(
                &mut actor,
                attack(Some(150), Some(100 << 16)),
                &[],
                occurrence(),
                ActionTime::Elapsed(Timing {
                    at: GameTime(0),
                    age: Age::ZERO,
                    rate: Rate::NORMAL,
                }),
            )
            .unwrap();
        let at_impact = GameTime(i64::from(point.0));
        drain_due_markers(&mut actor, at_impact);
        let before = actor
            .current(active.handle.slot())
            .unwrap()
            .sample(at_impact)
            .unwrap()
            .cycle;
        assert!(
            before > Cycle::ZERO,
            "{name}: clip must advance past frame 0 during windup"
        );
        // Backswing starts with per-phase elapsed reset to 0 (matching dotaoss ActionPhaseView).
        active
            .enter_recovery(&mut actor, at_impact, Span(0), Some(Span(backswing_us)))
            .unwrap();
        let at_start_recovery = actor
            .current(active.handle.slot())
            .unwrap()
            .sample(at_impact)
            .unwrap()
            .cycle;
        assert!(
            at_start_recovery >= before,
            "{name}: recovery rewound clip from {before:?} to {at_start_recovery:?}"
        );
        let mid_recovery = actor
            .current(active.handle.slot())
            .unwrap()
            .sample(GameTime(at_impact.0 + i64::from(backswing_us / 2)))
            .unwrap()
            .cycle;
        assert!(
            mid_recovery > at_start_recovery,
            "{name}: recovery did not progress monotonically ({at_start_recovery:?} -> {mid_recovery:?})"
        );
    }

    for (hero_name, backswing_us) in [
        ("nevermore", 540_000u32),
        ("axe", 500_000),
        ("lina", 780_000),
        ("pudge", 1_170_000),
    ] {
        let file = install().hero(hero_name);
        let unit = hero(&file, hero_name);
        let g = graph(unit);
        let binding =
            AttackBinding::read(&g, unit, None, g.activity("ACT_DOTA_ATTACK").unwrap()).unwrap();
        let point = binding.point().unwrap();
        // Fast attack speed (2x): windup completes in half the authored point.
        let fast_windup_us = point.0 / 2;
        let fast_rate = Rate::fit(point, Span(fast_windup_us)).unwrap();
        let mut actor = Animator::new(&g);
        let active = binding
            .start(
                &mut actor,
                attack(Some(150), Some(200 << 16)),
                &[],
                occurrence(),
                ActionTime::Elapsed(Timing {
                    at: GameTime(1_000_000),
                    age: Age::ZERO,
                    rate: fast_rate,
                }),
            )
            .unwrap();
        let at_impact = GameTime(1_000_000 + i64::from(fast_windup_us));
        drain_due_markers(&mut actor, at_impact);
        let before = actor
            .current(active.handle.slot())
            .unwrap()
            .sample(at_impact)
            .unwrap()
            .cycle;
        active
            .enter_recovery(
                &mut actor,
                at_impact,
                Span(16_000),
                Some(Span(backswing_us / 2)),
            )
            .unwrap();
        let after = actor
            .current(active.handle.slot())
            .unwrap()
            .sample(at_impact)
            .unwrap()
            .cycle;
        assert!(
            after >= before,
            "{hero_name}: recovery rewound clip from {before:?} to {after:?}"
        );
        let end_recovery = actor
            .current(active.handle.slot())
            .unwrap()
            .sample(GameTime(at_impact.0 + i64::from(backswing_us / 4)))
            .unwrap()
            .cycle;
        assert!(
            end_recovery >= after,
            "{hero_name}: recovery regressed ({after:?} -> {end_recovery:?})"
        );
    }

    // Attack recovery with `backswing_duration = None` preserves the attack-speed-scaled windup
    // rate so long flourish tails (e.g. Muerta's ~2.5s attack clips) never fast-forward at 8x+.
    for hero_name in ["muerta", "axe", "lina"] {
        let file = install().hero(hero_name);
        let unit = hero(&file, hero_name);
        let g = graph(unit);
        let binding =
            AttackBinding::read(&g, unit, None, g.activity("ACT_DOTA_ATTACK").unwrap()).unwrap();
        let point = binding.point().unwrap();
        for speed_scale in [1u32, 2, 4] {
            let windup_us = (point.0 / speed_scale).max(1_000);
            let expected_rate = Rate::fit(point, Span(windup_us)).unwrap();
            let mut actor = Animator::new(&g);
            let active = binding
                .start(
                    &mut actor,
                    attack(Some(150), Some((100 * speed_scale) << 16)),
                    &[],
                    occurrence(),
                    ActionTime::Elapsed(Timing {
                        at: GameTime(0),
                        age: Age::ZERO,
                        rate: expected_rate,
                    }),
                )
                .unwrap();
            let at_release = GameTime(i64::from(windup_us));
            drain_due_markers(&mut actor, at_release);
            active
                .enter_recovery(&mut actor, at_release, Span(0), None)
                .unwrap();
            let seg = actor.current(active.handle.slot()).unwrap();
            assert_eq!(
                seg.timing.rate, expected_rate,
                "{hero_name} at {speed_scale}x AS must keep windup rate during recovery"
            );
        }
    }
}

#[test]
fn cast_recovery_continues_without_rewind() {
    let file = install().hero("lina");
    let unit = hero(&file, "lina");
    let g = graph(unit);
    let mut bindings = CastBindings::new(&g, GestureSlots::new(0, 1, 2).unwrap());
    let owners = AbilitySources::new(global(), [unit]);
    bindings.bind_slot(AbilityKey(1), &owners, unit, 1).unwrap();
    let mut actor = Animator::new(&g);
    let active = bindings
        .start(
            &mut actor,
            CastFact {
                ability: Some(AbilityKey(1)),
                stage: CastStage::Windup(1),
                modifiers: &[],
                key: occurrence(),
                time: ActionTime::Elapsed(Timing {
                    at: GameTime(0),
                    age: Age::ZERO,
                    rate: Rate::NORMAL,
                }),
            },
        )
        .unwrap();
    let point = active.point().unwrap();
    let at_release = GameTime(i64::from(point.0));
    drain_due_markers(&mut actor, at_release);
    let before = actor
        .current(active.handle.slot())
        .unwrap()
        .sample(at_release)
        .unwrap()
        .cycle;
    assert!(before > Cycle::ZERO);
    active
        .enter_recovery(&mut actor, at_release, Span(0), Some(Span(500_000)))
        .unwrap();
    let at_recovery = actor
        .current(active.handle.slot())
        .unwrap()
        .sample(at_release)
        .unwrap()
        .cycle;
    assert!(
        at_recovery >= before,
        "cast recovery rewound clip from {before:?} to {at_recovery:?}"
    );
    let later = actor
        .current(active.handle.slot())
        .unwrap()
        .sample(GameTime(at_release.0 + 250_000))
        .unwrap()
        .cycle;
    assert!(later > at_recovery);
}

/// Shadow Fiend blurs his claws from one moment of each attack on.
const CLAWS: [(&str, &str); 2] = [
    (
        "ACT_DOTA_ATTACK",
        "particles/units/heroes/hero_nevermore/nvm_atk_blur.vpcf",
    ),
    (
        "ACT_DOTA_ATTACK2",
        "particles/units/heroes/hero_nevermore/nvm_atk_blur_b.vpcf",
    ),
];

/// What a swing starts and how far along, for a viewer who comes upon it `age` into it.
fn cues_seen_from(
    binding: &AttackBinding<'_>,
    graph: &SequenceGraph,
    age: Age,
) -> Vec<(Age, String)> {
    let mut actor = Animator::new(graph);
    let time = ActionTime::Elapsed(Timing {
        at: GameTime(1_000_000),
        age,
        rate: Rate::NORMAL,
    });
    let tiers = attack(Some(150), Some(100 << 16));
    let swing = binding.start(&mut actor, tiers, &[], occurrence(), time);
    let markers = actor.markers(swing.unwrap().handle);
    let cues = markers.filter_map(|(age, marker)| Some((age, marker.particle()?.system.into())));
    cues.collect()
}

#[test]
fn a_swing_joined_midway_tells_what_it_has_started_and_when() {
    let file = install().hero("nevermore");
    let unit = hero(&file, "nevermore");
    let graph = graph(unit);
    for (activity, blur) in CLAWS {
        let activity = graph.activity(activity).unwrap();
        let binding = AttackBinding::read(&graph, unit, None, activity).unwrap();
        let point = Age::from_micros(binding.point().unwrap().0.into()).unwrap();
        let watched = cues_seen_from(&binding, &graph, Age::ZERO);
        assert_eq!(watched.len(), 1, "{watched:?}");
        assert_eq!(watched[0].1, blur);
        assert!(watched[0].0 < point);
        assert_eq!(cues_seen_from(&binding, &graph, point), watched);
    }
}

#[test]
fn the_particles_of_an_attack_are_known_without_decoding_a_clip() {
    let bytes = install().bytes("models/heroes/shadow_fiend/shadow_fiend.vmdl_c");
    let graph = SequenceGraph::read_lazy(&heatel::Resource::parse(&bytes).unwrap()).unwrap();
    for (activity, blur) in CLAWS {
        let particles = graph.activity_particles(graph.activity(activity).unwrap());
        assert_eq!(particles.into_iter().collect::<Vec<_>>(), [blur]);
    }
}

/// Bex's attacks start their effect with an event that names the attachment it goes on, where
/// others name one of the system's configurations.
#[test]
fn an_animation_may_name_the_attachment_its_particles_go_on() {
    let bytes = install().bytes("models/heroes/bex/bex_base.vmdl_c");
    let graph = SequenceGraph::read_lazy(&heatel::Resource::parse(&bytes).unwrap()).unwrap();
    let sparks = "particles/units/heroes/hero_bex/bex_attack_animation.vpcf";
    let attack = graph.activity("ACT_DOTA_ATTACK").unwrap();
    assert_eq!(graph.activity_particles(attack), [sparks].into());

    let markers = graph.clips().flat_map(|(_, clip)| &clip.markers);
    let cues = markers.filter_map(Marker::particle);
    let placed: Vec<_> = cues
        .filter(|cue| cue.system == sparks)
        .map(|cue| cue.placement)
        .collect();
    let hand = CuePoint {
        attach_type: Some("point_follow"),
        attachment: Some("attach_attack1"),
    };
    assert!(!placed.is_empty());
    assert_eq!(placed, vec![CuePlacement::Points(hand, None); placed.len()]);
}

/// Stock tosses a fair coin for every swing of a model with two attacks. The same swing always
/// lands the same way.
#[test]
fn a_model_with_two_attacks_plays_either_as_often() {
    const SWINGS: u32 = 1000;
    let file = install().hero("nevermore");
    let unit = hero(&file, "nevermore");
    let graph = graph(unit);
    let [first, second] = CLAWS.map(|(name, _)| graph.activity(name).unwrap());
    let binding = AttackBinding::read(&graph, unit, None, first).unwrap();
    let swing = |binding: &AttackBinding<'_>, number| {
        let mut actor = Animator::new(&graph);
        let key = DrawKey {
            occurrence: OccurrenceId(number),
            ..occurrence()
        };
        let time = ActionTime::Elapsed(Timing {
            at: GameTime(0),
            age: Age::ZERO,
            rate: Rate::NORMAL,
        });
        let tiers = attack(Some(150), Some(100 << 16));
        let active = binding.start(&mut actor, tiers, &[], key, time).unwrap();
        let played = actor.current(Slot::Base).unwrap().activity.unwrap();
        assert_eq!(played == second, active.is_alternate());
        active.is_alternate()
    };
    let alternates = |binding: &AttackBinding<'_>| -> Vec<bool> {
        (0..SWINGS)
            .map(|number| swing(binding, number.into()))
            .collect()
    };
    let lone = alternates(&binding);
    assert!(lone.iter().all(|second| !second));
    let binding = binding.with_alternate(Some(second));
    let tossed = alternates(&binding);
    let share = tossed.iter().filter(|second| **second).count();
    assert!((450..=550).contains(&share), "{share} of {SWINGS}");
    assert_eq!(alternates(&binding), tossed);
}
