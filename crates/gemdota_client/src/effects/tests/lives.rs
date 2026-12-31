//! What facts that are no acts set off, in matches made by hand: deaths and births, kills, blows, what
//! goes off by itself, what a unit carries and what it has more of.
use super::{
    EffectHydrationScope, EffectStage, every_cue_fires as cues,
    rehearsal::{HERO, Rehearsal},
};
use crate::{forms::tests::unit, hydrate::synthetic_particle_tree};
use dotaoss_proto::{
    AbilityId, AbilityView, ActionPhase, Aim, Angle, Beat, DamageKind, DeathPose, EffectId,
    EffectView, EntityId, EventKind, GoldWhy, Inflictor, ItemId, ItemView, Payment, SlotId, Team,
    Tick, UnitActionView, UnitKind, UnitTemplateId, UnitUpgrades, UnitView, Vec2,
};
use gemdota_particles::{CpIndex, Vec3 as FxVec3};
use std::collections::BTreeSet;

const OTHER: EntityId = EntityId::new(20, 0);
const SOULS: &str = "_nevermore_necromastery";
const SMOKE: &str = "_riki_smoke_screen";
const CREEP: &str = "_creep_badguys_melee";
const SHRINE: &str = "_xp_fountain";
const DANCE: &str = "juggernaut_blade_dance";
const NO_ROW: [u64; 0] = [];

fn unit_named(ending: &str) -> Option<UnitTemplateId> {
    let mut units = (0..=u16::MAX).map(UnitTemplateId);
    units.find(|unit| unit.key().is_some_and(|key| key.ends_with(ending)))
}

/// The whole name of a modifier or a unit that is told by how it ends.
fn named(name: &str) -> &str {
    if !name.starts_with('_') {
        return name;
    }
    let mut effects = dotaoss_core::EFFECTS.iter().map(|effect| effect.key);
    let effect = effects.find(|key| key.ends_with(name));
    let found = effect.or_else(|| unit_named(name)?.key());
    found.unwrap_or_else(|| panic!("nothing ends with {name}"))
}

/// A match with rows of the table, each its fact, its subject, the end and the points.
fn rehearsal(rows: &[[&str; 4]]) -> Rehearsal {
    let mut stage = EffectStage::default();
    for (number, &[on, subject, end, points]) in rows.iter().enumerate() {
        let subject = named(subject);
        let fields = [on, subject, "-", "particles/a.vpcf", end, points, "code"];
        cues::bind(
            &mut stage,
            number as u64,
            &fields,
            synthetic_particle_tree(0, 4),
        );
    }
    Rehearsal::of(stage)
}

/// The rows whose systems are there on the frame of a tick, and where their middles are.
fn shown(world: &mut Rehearsal, tick: u32) -> Vec<(u64, [i32; 2])> {
    world.show(tick, Vec2::ZERO);
    let shown = world
        .stage
        .active
        .iter()
        .filter(|effect| !effect.is_let_go());
    let shown = shown.filter_map(|effect| {
        let FxVec3 { x, y, .. } = effect.points[CpIndex::ORIGIN].pos;
        let middle = [x, y].map(|axis| axis.round() as i32);
        Some((effect.fired_entry_number()?, middle))
    });
    shown.collect()
}

fn rows_shown(world: &mut Rehearsal, tick: u32) -> Vec<u64> {
    let mut rows: Vec<u64> = shown(world, tick).into_iter().map(|(row, _)| row).collect();
    rows.sort_unstable();
    rows
}

fn hero() -> UnitView {
    unit(HERO.index(), Vec::new(), Vec::new())
}

fn creep(kind: UnitKind) -> UnitView {
    UnitView {
        kind,
        team: Team::Dire,
        pos: Vec2::from_ints(300, 100),
        template: unit_named(CREEP),
        ..unit(OTHER.index(), Vec::new(), Vec::new())
    }
}

fn worn(name: &str, stacks: u32) -> EffectView {
    EffectView {
        id: EffectId::from_key(named(name)).expect("a modifier"),
        key: 1,
        time: None,
        stacks: Some(stacks),
        caster: Some(HERO),
        inflictor: None,
        effective_controls: 0,
    }
}

fn wearing(name: &str, stacks: u32) -> UnitView {
    unit(HERO.index(), vec![worn(name, stacks)], Vec::new())
}

fn learned(name: &str, level: u8) -> AbilityView {
    AbilityView {
        id: AbilityId::from_key(name).expect("an ability"),
        level: Some(level),
        max_level: 4,
        aim: Aim::Own,
        passive: true,
        on: false,
        own: None,
    }
}

fn death_of(unit: EntityId, killer: Option<EntityId>) -> EventKind {
    EventKind::Died {
        unit,
        killer,
        denied: false,
        assists: 0,
        credited_hero: None,
        pose: Some(DeathPose {
            at: Vec2::from_ints(300, 100),
            facing: Angle::default(),
        }),
        audience: None,
    }
}

fn blow(source: EntityId, target: EntityId, critical: bool) -> EventKind {
    EventKind::Damaged {
        source: Some(source),
        target,
        amount: 50,
        kind: DamageKind::Physical,
        inflictor: None,
        removal: false,
        critical,
    }
}

#[test]
fn a_death_shows_where_its_unit_stood_though_nobody_has_it_any_more() {
    let row = |points| ["death", CREEP, "out", points];
    let mut world = rehearsal(&[
        row("0=still:bearer"),
        row("0=bearer@attach_hitloc"),
        row("-"),
    ]);
    world.tick(vec![hero(), creep(UnitKind::CreepMelee)], Vec::new(), false);
    world.tick(vec![hero(), creep(UnitKind::CreepMelee)], Vec::new(), false);
    assert_eq!(shown(&mut world, 1), []);
    world.tick(vec![hero()], vec![death_of(OTHER, None)], false);
    world.tick(vec![hero()], Vec::new(), false);
    let there = [300, 100];
    assert_eq!(shown(&mut world, 3), [(0, there), (1, there), (2, there)]);
}

#[test]
fn what_is_over_a_head_stays_as_high_when_its_unit_is_gone() {
    let mut world = rehearsal(&[
        ["effect", SOULS, "effect", "0=bearer@overhead"],
        ["death", CREEP, "out", "0=bearer@overhead"],
    ]);
    let height_of = |world: &mut Rehearsal, tick: u32, row: u64| {
        world.show(tick, Vec2::ZERO);
        let mut active = world.stage.active.iter();
        let effect = active.find(|effect| effect.fired_entry_number() == Some(row));
        effect.map(|effect| effect.points[CpIndex::ORIGIN].pos.z)
    };
    let there = UnitView {
        effects: vec![worn(SOULS, 1)],
        ..creep(UnitKind::CreepMelee)
    };
    world.tick(vec![hero(), there.clone()], Vec::new(), false);
    world.tick(vec![hero(), there], Vec::new(), false);
    let alive = height_of(&mut world, 1, 0);
    assert!(alive.is_some(), "it shows while the unit is there");
    world.tick(vec![hero()], vec![death_of(OTHER, None)], false);
    world.tick(vec![hero()], Vec::new(), false);
    assert_eq!(height_of(&mut world, 3, 1), alive);
}

#[test]
fn a_kill_shows_by_what_the_killer_wears_and_tells_heroes_from_the_rest() {
    let mut world = rehearsal(&[
        ["kill", SOULS, "out not_heroes", "0=target 1=caster"],
        ["kill", SOULS, "out heroes", "0=target 1=caster"],
        ["kill", DANCE, "out", "0=target"],
    ]);
    let killer = || wearing(SOULS, 3);
    let victims = [creep(UnitKind::CreepMelee), creep(UnitKind::Hero)];
    world.tick(vec![killer(), victims[0].clone()], Vec::new(), false);
    world.tick(vec![killer(), victims[0].clone()], Vec::new(), false);
    world.show(1, Vec2::ZERO);
    let events = vec![death_of(OTHER, Some(HERO))];
    world.tick(vec![killer()], events.clone(), false);
    world.tick(vec![killer(), victims[1].clone()], Vec::new(), false);
    assert_eq!(rows_shown(&mut world, 3), [0]);
    world.tick(vec![killer(), victims[1].clone()], Vec::new(), false);
    world.show(4, Vec2::ZERO);
    let dancer = unit(HERO.index(), vec![worn(SOULS, 4)], vec![learned(DANCE, 1)]);
    world.tick(vec![dancer], events, false);
    world.tick(vec![killer()], Vec::new(), false);
    assert_eq!(rows_shown(&mut world, 6), [0, 1, 2]);
}

#[test]
fn more_of_a_modifier_shows_once_but_not_on_who_comes_into_view_with_it() {
    let row = |end| ["stack", SOULS, end, "0=bearer"];
    let mut world = rehearsal(&[row("out"), row("out level:2")]);
    for stacks in [1, 1, 2, 2, 1] {
        world.tick(vec![wearing(SOULS, stacks)], Vec::new(), false);
    }
    // Who joins does not know how many there were.
    assert_eq!(rows_shown(&mut world, 1), NO_ROW);
    assert_eq!(rows_shown(&mut world, 2), NO_ROW);
    assert_eq!(rows_shown(&mut world, 3), [0, 1]);
    assert_eq!(rows_shown(&mut world, 4), [0, 1]);
    for units in [vec![], vec![wearing(SOULS, 5)], vec![wearing(SOULS, 5)]] {
        world.tick(units, Vec::new(), false);
    }
    for tick in 5..=7 {
        assert_eq!(rows_shown(&mut world, tick), [0, 1], "on tick {tick}");
    }
}

/// The count may grow on a later frame than the one that no longer has who fell.
#[test]
fn what_a_kill_adds_shows_where_the_victim_stood_though_it_is_long_gone() {
    let mut world = rehearsal(&[["stack", SOULS, "out", "0=still:target"]]);
    let victim = || creep(UnitKind::Hero);
    let death = vec![death_of(OTHER, Some(HERO))];
    world.tick(vec![wearing(SOULS, 1), victim()], Vec::new(), false);
    world.show(1, Vec2::ZERO);
    world.tick(vec![wearing(SOULS, 1)], death, false);
    assert_eq!(shown(&mut world, 2), []);
    world.tick(vec![wearing(SOULS, 2)], Vec::new(), false);
    assert_eq!(shown(&mut world, 3), [(0, [300, 100])]);
}

#[test]
fn an_item_shows_for_as_long_as_it_is_at_hand_and_not_turned_off() {
    let mut world = rehearsal(&[["carried", "item_radiance", "effect", "0=bearer"]]);
    let item = dotaoss_core::item_by_key("item_radiance").expect("an item");
    let with = |on: Option<bool>| {
        let mut unit = hero();
        unit.items = vec![Some(held(item, on))];
        unit
    };
    let ticks = [None, Some(true), Some(false), None].map(with);
    for unit in ticks.into_iter().chain([hero(), hero()]) {
        world.tick(vec![unit], Vec::new(), false);
    }
    let there: Vec<usize> = (1..=5)
        .map(|tick| rows_shown(&mut world, tick).len())
        .collect();
    assert_eq!(there, [1, 1, 0, 1, 0]);
}

fn held(id: ItemId, on: Option<bool>) -> ItemView {
    ItemView {
        id,
        level: 1,
        charges: None,
        mode: None,
        aim: None,
        owner: SlotId::of::<0>(),
        dispenser: None,
        rune: None,
        expires_in: None,
        on,
        own: None,
    }
}

#[test]
fn a_critical_strike_is_of_an_ability_unless_an_item_went_off_with_it() {
    let shows = |events: Vec<EventKind>, level: u8| {
        let mut world = rehearsal(&[["crit", DANCE, "out", "0=target"]]);
        let units = || {
            let striker = unit(HERO.index(), Vec::new(), vec![learned(DANCE, level)]);
            vec![striker, creep(UnitKind::CreepMelee)]
        };
        world.tick(units(), Vec::new(), false);
        world.tick(units(), events, false);
        world.tick(units(), Vec::new(), false);
        rows_shown(&mut world, 2).len()
    };
    let went_off = |item: &str| EventKind::Proc {
        inflictor: Inflictor::Item(dotaoss_core::item_by_key(item).expect("an item")),
        carrier: Some(HERO),
        target: Some(OTHER),
    };
    let strike = || blow(HERO, OTHER, true);
    assert_eq!(shows(vec![strike()], 1), 1);
    assert_eq!(shows(vec![strike()], 0), 0);
    assert_eq!(shows(vec![blow(HERO, OTHER, false)], 1), 0);
    assert_eq!(shows(vec![strike(), went_off("item_greater_crit")], 1), 0);
    assert_eq!(
        shows(vec![strike(), went_off("item_monkey_king_bar")], 1),
        1
    );
}

#[test]
fn a_modifier_shows_on_each_blow_of_its_bearer_and_on_the_one_that_ends_it() {
    let mut world = rehearsal(&[
        ["blow", SOULS, "out", "0=target"],
        ["struck", SOULS, "out", "0=bearer 1=target"],
    ]);
    let foe = || creep(UnitKind::CreepMelee);
    world.tick(vec![wearing(SOULS, 1), foe()], Vec::new(), false);
    // It is gone with the blow.
    let blows = vec![blow(HERO, OTHER, false)];
    world.tick(vec![hero(), foe()], blows.clone(), false);
    world.tick(vec![hero(), foe()], blows, false);
    world.tick(vec![hero(), foe()], Vec::new(), false);
    assert_eq!(rows_shown(&mut world, 3), [0]);
    let struck = vec![blow(OTHER, HERO, false)];
    world.tick(vec![wearing(SOULS, 1), foe()], struck, false);
    world.tick(vec![hero(), foe()], Vec::new(), false);
    assert_eq!(rows_shown(&mut world, 5), [0, 1]);
}

#[test]
fn what_goes_off_by_itself_is_with_its_bearer_and_what_mends_with_whom_it_mends() {
    let mut world = rehearsal(&[
        ["proc", "item_lotus_orb", "out", "-"],
        ["heal", "enchantress_natures_attendants", "out", "-"],
        ["heal", "enchantress_natures_attendants", "out heroes", "-"],
    ]);
    let lotus = dotaoss_core::item_by_key("item_lotus_orb").expect("an item");
    let mends = AbilityId::from_key("enchantress_natures_attendants").expect("an ability");
    let events = vec![
        EventKind::Proc {
            inflictor: Inflictor::Item(lotus),
            carrier: Some(HERO),
            target: Some(OTHER),
        },
        EventKind::Healed {
            source: Some(HERO),
            target: OTHER,
            amount: 10,
            mana: 0,
            inflictor: Some(Inflictor::Ability(mends)),
        },
    ];
    let units = || vec![hero(), creep(UnitKind::CreepMelee)];
    world.tick(units(), Vec::new(), false);
    world.tick(units(), events, false);
    world.tick(units(), Vec::new(), false);
    assert_eq!(shown(&mut world, 2), [(0, [0, 0]), (1, [300, 100])]);
}

#[test]
fn a_blow_shows_by_the_side_it_comes_from() {
    const QUILLS: &str = "bristleback_bristleback";
    let row = |end| ["struck", QUILLS, end, "0=bearer 2=target"];
    let sides = |from: [i32; 2]| {
        let mut world = rehearsal(&[row("out from:110..180"), row("out from:70..110")]);
        let units = || {
            // It faces along the X axis.
            let struck = unit(HERO.index(), Vec::new(), vec![learned(QUILLS, 1)]);
            let mut striker = creep(UnitKind::CreepMelee);
            striker.pos = Vec2::from_ints(from[0], from[1]);
            vec![struck, striker]
        };
        world.tick(units(), Vec::new(), false);
        world.tick(units(), vec![blow(OTHER, HERO, false)], false);
        world.tick(units(), Vec::new(), false);
        rows_shown(&mut world, 2)
    };
    assert_eq!(sides([-100, 0]), [0]);
    assert_eq!(sides([-100, 120]), [0]);
    assert_eq!(sides([0, 100]), [1]);
    assert_eq!(sides([0, -100]), [1]);
    assert_eq!(sides([100, 0]), NO_ROW);
    assert_eq!(sides([100, 90]), NO_ROW);
}

#[test]
fn who_gains_by_a_death_is_told_how_much_and_of_whom() {
    let mut world = rehearsal(&[
        ["stack", SOULS, "out", "0=target 1=$gained+10,$stacks,0"],
        [
            "bonus",
            CREEP,
            "out",
            "0=caster 1=0,$paid,-1 2=1,$paid_signs,0",
        ],
    ]);
    let victim = || creep(UnitKind::Hero);
    world.tick(vec![wearing(SOULS, 1), victim()], Vec::new(), false);
    world.tick(vec![wearing(SOULS, 1), victim()], Vec::new(), false);
    world.show(1, Vec2::ZERO);
    let paid = EventKind::Paid {
        to: SlotId::of::<0>(),
        team: Team::Radiant,
        payment: Payment::Gold {
            amount: 48,
            gross: 48,
            why: GoldWhy::FlagbearerBonus,
        },
        from: Some(OTHER),
    };
    world.tick(
        vec![wearing(SOULS, 3)],
        vec![death_of(OTHER, None), paid],
        false,
    );
    world.tick(vec![wearing(SOULS, 3)], Vec::new(), false);
    assert_eq!(shown(&mut world, 3), [(1, [0, 0]), (0, [300, 100])]);
    let numbers = |row: u64, index: usize| {
        let mut active = world.stage.active.iter();
        let effect = active.find(|effect| effect.fired_entry_number() == Some(row));
        let point = CpIndex::new(index).expect("a point");
        effect.expect("its system").points[point].pos.to_array()
    };
    assert_eq!(numbers(0, 1), [12.0, 3.0, 0.0]);
    assert_eq!(numbers(1, 1), [0.0, 48.0, -1.0]);
    assert_eq!(numbers(1, 2), [1.0, 3.0, 0.0]);
}

#[test]
fn an_item_used_on_somebody_else_shows_between_the_two() {
    let mut world = rehearsal(&[
        ["cast", "item_tango", "out others", "0=caster 1=target"],
        ["cast", "item_tango", "out own", "0=caster"],
    ]);
    let tango = dotaoss_core::item_by_key("item_tango").expect("an item");
    let used = |target: Option<EntityId>| EventKind::ItemUsed {
        caster: Some(HERO),
        item: tango,
        at: None,
        target,
    };
    let units = || vec![hero(), creep(UnitKind::CreepMelee)];
    for events in [
        vec![],
        vec![used(Some(OTHER))],
        vec![],
        vec![used(Some(HERO)), used(None)],
    ] {
        world.tick(units(), events, false);
    }
    world.tick(units(), Vec::new(), false);
    assert_eq!(rows_shown(&mut world, 2), [0]);
    assert_eq!(rows_shown(&mut world, 4), [0, 1, 1]);
}

#[test]
fn a_system_of_an_upgrade_shows_only_with_it_and_what_it_replaces_only_without() {
    const ABILITY: &str = "riki_smoke_screen";
    let mut stage = EffectStage::default();
    for (number, end) in [
        (0, "effect given:$block_targeting"),
        (1, "effect lacking:$block_targeting"),
        (2, "effect"),
    ] {
        let worn = named(SMOKE);
        let row = [
            "effect",
            worn,
            ABILITY,
            "particles/a.vpcf",
            end,
            "-",
            "code",
        ];
        cues::bind(&mut stage, number, &row, synthetic_particle_tree(0, 4));
    }
    let mut world = Rehearsal::of(stage);
    let smoked = |has_shard| {
        let smoke = AbilityId::from_key(ABILITY).expect("an ability");
        UnitView {
            upgrades: UnitUpgrades {
                shard: has_shard,
                ..UnitUpgrades::default()
            },
            abilities: vec![learned(ABILITY, 1)],
            effects: vec![EffectView {
                inflictor: Some(Inflictor::Ability(smoke)),
                ..worn(SMOKE, 0)
            }],
            ..hero()
        }
    };
    world.tick(vec![smoked(false)], Vec::new(), false);
    assert_eq!(rows_shown(&mut world, 1), [1, 2]);
    world.tick(vec![hero()], Vec::new(), false);
    assert_eq!(rows_shown(&mut world, 2), NO_ROW);
    world.tick(vec![smoked(true)], Vec::new(), false);
    assert_eq!(rows_shown(&mut world, 3), [0, 2]);
}

#[test]
fn a_channel_that_is_cut_short_leaves_something_else_behind_than_a_whole_one() {
    let mut world = rehearsal(&[
        ["channel_end", "item_meteor_hammer", "out whole", "-"],
        ["channel_end", "item_meteor_hammer", "out broken", "-"],
        ["channel_end", "twin_gate_portal_warp", "out whole", "-"],
    ]);
    let hammer = dotaoss_core::item_by_key("item_meteor_hammer").expect("an item");
    let warp = AbilityId::from_key("twin_gate_portal_warp").expect("an ability");
    let channelling = |inflictor, began: u32| UnitView {
        action: Some(UnitActionView {
            began: Tick::new(began),
            phase: ActionPhase::Channel,
            phase_zero: Beat::new(u64::from(began) * Beat::PER_TICK),
            inflictor: Some(inflictor),
        }),
        ..hero()
    };
    let mut channel = |inflictor, ticks: u32, last: Vec<EventKind>| {
        let began = world.ticks + 1;
        for _ in 0..ticks {
            world.tick(vec![channelling(inflictor, began)], Vec::new(), false);
            world.show(world.ticks, Vec2::ZERO);
        }
        world.tick(vec![hero()], last, false);
        rows_shown(&mut world, began + ticks)
    };
    assert_eq!(channel(Inflictor::Item(hammer), 10, vec![]), [1]);
    assert_eq!(channel(Inflictor::Item(hammer), 80, vec![]), [0, 1]);
    // How long the way through a gate takes is told by nothing but the arrival.
    assert_eq!(channel(Inflictor::Ability(warp), 10, vec![]), [0, 1]);
    let arrives = EventKind::GateWarped {
        from: OTHER,
        to: OTHER,
        unit: Some(HERO),
    };
    assert_eq!(
        channel(Inflictor::Ability(warp), 10, vec![arrives]),
        [0, 1, 2]
    );
}

#[test]
fn a_shrine_that_is_taken_shows_that() {
    let mut world = rehearsal(&[["proc", SHRINE, "out", "0=bearer"]]);
    let shrine = || UnitView {
        template: unit_named(SHRINE),
        ..creep(UnitKind::Shrine)
    };
    let taken = EventKind::ShrineActivated {
        unit: OTHER,
        team: Team::Radiant,
        xp: 100,
        by: Some(HERO),
    };
    for events in [vec![], vec![taken], vec![]] {
        world.tick(vec![hero(), shrine()], events, false);
    }
    assert_eq!(shown(&mut world, 1), []);
    assert_eq!(shown(&mut world, 2), [(0, [300, 100])]);
}

/// Some maps have no shrine, and what one shows is not to be held ready on those.
#[test]
fn what_a_unit_shows_is_held_ready_only_where_there_is_such_a_unit() {
    let shrine = named(SHRINE);
    let has = |units: &BTreeSet<&str>, subject: &str| {
        let scope = EffectHydrationScope {
            units: Some(units),
            ..EffectHydrationScope::default()
        };
        scope.has(None, subject)
    };
    let nobody = BTreeSet::new();
    assert!(!has(&nobody, shrine));
    assert!(has(&BTreeSet::from([shrine]), shrine));
    assert!(has(&nobody, named(SOULS)), "it is of no unit");
}
