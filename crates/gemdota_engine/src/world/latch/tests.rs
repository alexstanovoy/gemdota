//! Where the bodies of those that hang on another one are drawn.
use super::{
    super::tests::{at_ms, four_ticks_apart, test_unit},
    *,
};
use alloc::{vec, vec::Vec};
use dotaoss_proto::{AbilityId, EffectId, EffectView, EntityId, SlotId, Team, UnitKind};

const HOST: EntityId = EntityId::new(1, 1);
const CASTER: EntityId = EntityId::new(2, 1);
const STRANGER: EntityId = EntityId::new(3, 1);
const LATCHED: EntityId = EntityId::new(4, 1);
const RETURNING: EntityId = EntityId::new(5, 1);
/// An eighth of a turn and a bit, so that neither axis is spared.
const ASIDE: Angle = Angle { brads: 9_000 };
/// Those that latch on in build 7029, and how far in front of whom they hang on its client has them.
const HELD: [(&str, i32); 2] = [("weaver_the_swarm", 64), ("grimstroke_ink_creature", 130)];

fn ability(key: &str) -> Inflictor {
    Inflictor::Ability(AbilityId::from_key(key).expect("an ability of the match"))
}

fn hero(id: EntityId, team: Team, seat: u8) -> UnitView {
    test_unit(
        id,
        UnitKind::Hero,
        team,
        None,
        SlotId::new(seat).expect("seat"),
        vec![],
        vec![],
    )
}

/// What an enemy's ability let go, at a place of its own. It wears what times how long it lives.
fn let_go(id: EntityId, with: Inflictor, at: [i32; 2]) -> UnitView {
    UnitView {
        summoned_by: Some(with),
        effects: vec![worn(with, Some(CASTER))],
        pos: Vec2::from_ints(at[0], at[1]),
        ..hero(id, Team::Dire, 5)
    }
}

fn worn(from: Inflictor, caster: Option<EntityId>) -> EffectView {
    EffectView {
        key: 0,
        id: EffectId(1),
        time: None,
        stacks: None,
        caster,
        inflictor: Some(from),
        effective_controls: 0,
    }
}

/// A whole number of units, and of a hundredth of a turn.
fn seen(unit: &crate::world::UnitSample<'_>) -> ([i32; 2], u32) {
    let place = unit.position();
    let whole = |along: Fixed| (along.raw + (1 << 15)) >> 16;
    let turn = u32::from(unit.transform().facing) * 100;
    ([whole(place.x), whole(place.y)], (turn + (1 << 15)) >> 16)
}

/// The match steps the unit to its host in every tick and pushes the two a few units apart after that,
/// so they are never in the same place.
#[test]
fn who_hangs_on_another_one_is_drawn_in_front_of_it_looking_back_while_it_stands_and_walks() {
    let shown = HELD.map(|(key, _)| {
        [0, 400].map(|goes| {
            let world = four_ticks_apart(|earlier, later| {
                for (view, x) in [(earlier, 0), (later, goes)] {
                    let host = &mut view.units[0];
                    host.pos = Vec2::from_ints(x, 0);
                    host.facing = ASIDE;
                    host.effects = vec![worn(ability(key), Some(CASTER))];
                    let caster = hero(CASTER, Team::Dire, 5);
                    let latched = let_go(LATCHED, ability(key), [x - 5, 6]);
                    view.units.extend([caster, latched]);
                }
            });
            [0, 50, 100].map(|ms| {
                let frame = world.sample(at_ms(ms)).expect("a moment of the match");
                let [host, latched] =
                    [HOST, LATCHED].map(|id| frame.unit(id).expect("it is there"));
                let (at, _) = seen(&host);
                let (place, looks) = seen(&latched);
                ([place[0] - at[0], place[1] - at[1]], looks)
            })
        })
    });
    // The host looks 49.4 degrees from the first axis: 0.65 along it and 0.76 across.
    let held = HELD.map(|(_, far)| {
        let ahead = dotaoss_core::point_ahead(Vec2::ZERO, ASIDE, Fixed::from_int(far));
        let whole = [ahead.x, ahead.y].map(|along| (along.raw + (1 << 15)) >> 16);
        [[(whole, 64); 3]; 2]
    });
    assert_eq!(shown, held);
    assert_eq!(held.map(|held| held[0][0].0), [[42, 49], [85, 99]]);
}

/// Which of them is drawn where the match does not have it, by the names they are given.
fn held_of(units: Vec<UnitView>, names: &[(EntityId, &'static str)]) -> Vec<&'static str> {
    let view = WorldView {
        units,
        ..WorldView::default()
    };
    let table = LatchTable::parse();
    let is_held = |id| held(&table, &view, view.unit(id).expect("a unit of the match")).is_some();
    let held = names.iter().filter(|(id, _)| is_held(*id));
    held.map(|(_, name)| *name).collect()
}

/// One phantom hangs on its host while another one of the same caster flies past them.
#[test]
fn who_is_on_the_way_is_drawn_where_it_is_and_not_at_the_host_of_another_one() {
    let with = ability("grimstroke_ink_creature");
    let host = UnitView {
        effects: vec![worn(with, Some(CASTER))],
        ..hero(HOST, Team::Radiant, 0)
    };
    let units = vec![
        host,
        hero(CASTER, Team::Dire, 5),
        let_go(LATCHED, with, [4, 0]),
        let_go(RETURNING, with, [40, 0]),
    ];
    let names = [(LATCHED, "latched"), (RETURNING, "returning")];
    assert_eq!(held_of(units, &names), ["latched"]);
}

/// The model of a phantom has a sequence for one that holds on, and that of a beetle has none. The game
/// plays it to a phantom that still flies no more than it does to a beetle.
#[test]
fn a_phantom_runs_on_the_spot_while_it_holds_on_and_a_beetle_hangs_still() {
    let runs = HELD.map(|(key, _)| {
        let with = ability(key);
        let host = UnitView {
            effects: vec![worn(with, Some(CASTER))],
            ..hero(HOST, Team::Radiant, 0)
        };
        let units = vec![
            host,
            hero(CASTER, Team::Dire, 5),
            let_go(LATCHED, with, [4, 0]),
            let_go(RETURNING, with, [40, 0]),
        ];
        let view = WorldView {
            units,
            ..WorldView::default()
        };
        let table = LatchTable::parse();
        [LATCHED, RETURNING].map(|id| {
            let unit = view.unit(id).expect("a unit of the match");
            held(&table, &view, unit).and_then(|hold| hold.run)
        })
    });
    let phantom = LatchedRun {
        modifier: "ink_creature_latched",
        rate_bp: 8_700,
    };
    assert_eq!(runs, [[None, None], [Some(phantom), None]]);
}

/// Two heroes may have the same ability, and the caster of an effect is not told while nobody sees it.
#[test]
fn whom_a_unit_hangs_on_is_known_by_who_cast_the_effect_if_that_is_told() {
    let with = ability("weaver_the_swarm");
    let held_by = |caster: Option<EntityId>| {
        let host = UnitView {
            effects: vec![worn(with, caster)],
            ..hero(HOST, Team::Radiant, 0)
        };
        let units = vec![
            host,
            hero(CASTER, Team::Dire, 5),
            hero(STRANGER, Team::Dire, 6),
            let_go(LATCHED, with, [4, 0]),
        ];
        held_of(units, &[(LATCHED, "latched")])
    };
    let told = [Some(CASTER), None, Some(STRANGER)].map(held_by);
    assert_eq!(told, [vec!["latched"], vec!["latched"], Vec::new()]);
}

#[test]
fn explicit_unit_host_takes_precedence_over_distance_guessing() {
    let with = ability("weaver_the_swarm");
    let true_host = UnitView {
        pos: Vec2::from_ints(500, 0),
        facing: ASIDE,
        ..hero(HOST, Team::Radiant, 0)
    };
    let nearer_decoy = UnitView {
        pos: Vec2::from_ints(2, 0),
        effects: vec![worn(with, Some(CASTER))],
        ..hero(STRANGER, Team::Radiant, 1)
    };
    let mut latched = let_go(LATCHED, with, [4, 0]);
    latched.host = Some(HOST);
    let view = WorldView {
        units: vec![
            true_host,
            nearer_decoy,
            hero(CASTER, Team::Dire, 5),
            latched,
        ],
        ..WorldView::default()
    };
    let table = LatchTable::parse();
    let unit = view.unit(LATCHED).expect("latched unit");
    let hold = held(&table, &view, unit).expect("held via explicit UnitView.host");
    let expected = dotaoss_core::point_ahead(Vec2::from_ints(500, 0), ASIDE, Fixed::from_int(64));
    assert_eq!(hold.place, expected);
}

#[test]
fn latches_table_errors_with_file_and_line_on_malformed_rows() {
    let err = LatchTable::parse_table("# comment\nweaver_the_swarm\tbad_num\t-\t-\n")
        .expect_err("non-numeric distance must error");
    assert_eq!(err.file, "latches.tsv");
    assert_eq!(err.line, 2);
    assert!(alloc::format!("{err}").contains("latches.tsv:2:"), "{err}");

    let short =
        LatchTable::parse_table("weaver_the_swarm\t64\n").expect_err("short latch row must error");
    assert_eq!(short.line, 1);
}

#[test]
fn value_distance_resolves_enemy_caster_by_owner_when_player_unit_is_absent() {
    use dotaoss_proto::{AbilityView, Aim, PlayerView, Ticks};

    let table = LatchTable::parse_table("grimstroke_ink_creature\t$pop_damage\t-\t-\n")
        .expect("value latch row");
    let with = ability("grimstroke_ink_creature");
    let Inflictor::Ability(ab_id) = with else {
        unreachable!();
    };
    let grim = dotaoss_core::HEROES[0].id;
    let slot = SlotId::of::<5>();
    let make_caster = |id| UnitView {
        hero: Some(grim),
        abilities: vec![AbilityView {
            id: ab_id,
            level: Some(3),
            max_level: 4,
            aim: Aim::Unit,
            passive: false,
            on: false,
            own: None,
        }],
        ..hero(id, Team::Dire, 5)
    };
    let host = UnitView {
        pos: Vec2::ZERO,
        facing: Angle::default(),
        effects: vec![worn(with, Some(CASTER))],
        ..hero(HOST, Team::Radiant, 0)
    };
    let mut latched = let_go(LATCHED, with, [4, 0]);
    latched.host = Some(HOST);
    let enemy_player = PlayerView {
        slot,
        team: Team::Dire,
        hero: grim,
        unit: None,
        level: 5,
        kills: 0,
        deaths: 0,
        assists: 0,
        respawn_left: Ticks::ZERO,
        seen_at: None,
        bought_back_at: None,
        abandoned: false,
        connected: true,
        own: None,
    };

    // Single visible enemy body with PlayerView.unit hidden: resolves level-3 value (280).
    let single = WorldView {
        viewer: Some(Team::Radiant),
        players: vec![enemy_player.clone()],
        units: vec![host.clone(), make_caster(CASTER), latched.clone()],
        ..WorldView::default()
    };
    let hold_single = held(&table, &single, single.unit(LATCHED).expect("latched"))
        .expect("single enemy caster hold");
    assert_eq!(
        hold_single.place,
        dotaoss_core::point_ahead(Vec2::ZERO, Angle::default(), Fixed::from_int(280)),
        "single visible enemy body resolves caster ability level when PlayerView.unit is None"
    );

    // Two visible enemy bodies (hero + indistinguishable illusion): ambiguous, takes none (level-1 default 120).
    let ambiguous = WorldView {
        viewer: Some(Team::Radiant),
        players: vec![enemy_player],
        units: vec![host, make_caster(CASTER), make_caster(STRANGER), latched],
        ..WorldView::default()
    };
    let hold_ambiguous = held(
        &table,
        &ambiguous,
        ambiguous.unit(LATCHED).expect("latched"),
    )
    .expect("ambiguous enemy caster hold");
    assert_eq!(
        hold_ambiguous.place,
        dotaoss_core::point_ahead(Vec2::ZERO, Angle::default(), Fixed::from_int(120)),
        "multiple visible enemy bodies must not guess a single caster"
    );
}
