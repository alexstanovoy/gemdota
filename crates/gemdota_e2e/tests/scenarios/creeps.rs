//! What lane and neutral creeps show and sound like.
use super::bodies::stage::Stage;
use dotaoss_proto::{Cheat, HeroId, Target, Team};
use gemdota_testkit::{Expected, expect};

/// The ring of the stomp does not depend on anybody being in it.
#[test]
#[ignore = "red: GD-G04-010: a stomp that hits nobody is heard but not seen"]
fn a_stomp_of_a_centaur_shows_where_nobody_stands() {
    let mut stage = Stage::alone(HeroId::CHAOS_KNIGHT);
    let middle = stage.spot([0, 0]);
    let away = stage.spot([-700, -500]);
    stage.cheat(Cheat::Teleport { at: away });
    stage.ticks(5);
    stage.focus(middle);
    let khan = stage.summon_unit("npc_dota_neutral_centaur_khan", Team::Radiant, [700, 500]);
    stage.ticks(40);
    stage.forget();
    stage.cast_by(khan, "centaur_khan_war_stomp", Target::None);
    let film = stage.film_ticks(30);
    stage.expect_heard(&[("n_creep_Centaur.Stomp", 1)]);
    let ring = film.drawn("neutral_centaur_khan_war_stomp");
    let radius_250 = film
        .points_of("neutral_centaur_khan_war_stomp")
        .iter()
        .any(|pts| (pts[1][0] - 250.0).abs() < 1.0);
    expect(
        (ring, ring > 0, radius_250),
        Expected::contract(
            "the ring of the stomp draws particles with CP1 radius 250",
            (ring, true, true),
        ),
    );
}

/// The skeletons of a troll spur on everyone of their side near them, and that is not seen.
#[test]
#[ignore = "red: GD-G04-034: the ground bursts under everyone near risen skeletons, three times over"]
fn the_ground_bursts_only_where_the_dead_rise() {
    let mut stage = Stage::against(HeroId::CHAOS_KNIGHT, HeroId::AXE, [300, 0]);
    let middle = stage.spot([0, 0]);
    let troll = stage.summon_unit(
        "npc_dota_neutral_dark_troll_warlord",
        Team::Radiant,
        [0, 100],
    );
    let away = stage.spot([-700, -500]);
    stage.cheat(Cheat::Teleport { at: away });
    stage.ticks(40);
    stage.focus(middle);
    stage.forget();
    stage.cast_by(troll, "dark_troll_warlord_raise_dead", Target::None);
    let film = stage.film_ticks(30);
    let risen = stage
        .units()
        .iter()
        .filter(|unit| {
            unit.template
                .and_then(|template| template.key())
                .is_some_and(|key| key.ends_with("skeleton_warrior"))
        })
        .count();
    expect(
        (risen, risen > 0),
        Expected::contract("skeletons rise from the ground", (risen, true)),
    );
    stage.expect_aloud(0.05);
    let bursts = film.copies("skeleton_spawn");
    expect(
        bursts,
        Expected::contract("one ground burst for each risen skeleton", risen),
    );
}

#[test]
#[ignore = "red: GD-G15-001: the Multicast of his Arcana is drawn over the plain one"]
fn an_ogre_who_wears_no_arcana_shows_the_plain_multicast_alone() {
    let mut stage = Stage::against(HeroId::OGRE_MAGI, HeroId::AXE, [300, 0]);
    let foe = Target::Unit(stage.foe().id);
    let mut plain = false;
    let mut arcana = false;
    let mut struck_twice = false;
    for _ in 0..8 {
        stage.cheat(Cheat::Refresh);
        stage.ticks(4);
        stage.forget();
        stage.cast("ogre_magi_fireblast", foe);
        let film = stage.film_ticks(70);
        plain |= film.drawn_whole("ogre_magi_multicast.vpcf") > 0;
        arcana |= film.saw("ogre_magi_arcana_multicast.vpcf");
        if stage.heard("Hero_OgreMagi.Fireblast.Target") > 1
            || film.saw("ogre_magi_multicast_counter.vpcf")
        {
            struck_twice = true;
            break;
        }
    }
    expect(
        struck_twice,
        Expected::contract("Fireblast triggers Multicast", true),
    );
    stage.expect_aloud(0.05);
    expect(
        stage.heard("Hero_OgreMagi.Fireblast.Target") > 0,
        Expected::contract("the blast is heard", true),
    );
    expect(
        (plain, arcana),
        Expected::contract(
            "plain Multicast is drawn whole without the Arcana overlay",
            (true, false),
        ),
    );
}

#[test]
#[ignore = "red: GD-G24-030: the ghost thrown by a fel beast is not drawn"]
fn a_fel_beast_throws_a_ghost_that_is_seen_to_fly() {
    let mut stage = Stage::against(HeroId::SVEN, HeroId::AXE, [550, 0]);
    let beast = stage.summon_unit("npc_dota_neutral_fel_beast", Team::Radiant, [0, 150]);
    stage.ticks(20);
    stage.forget();
    let foe = Target::Unit(stage.foe().id);
    stage.cast_by(beast, "fel_beast_haunt", foe);
    let film = stage.film_ticks(40);
    stage.expect_aloud(0.05);
    let ghost = film.drawn_whole("fell_spirit_proj_enemy.vpcf") > 0;
    let burst = film.saw_child_whole(
        "fell_spirit_proj_enemy.vpcf",
        "fell_spirit_proj_enemy_explosion.vpcf",
    );
    let standalone_burst = film.saw("fell_spirit_proj_enemy_explosion.vpcf")
        || film.was_live("fell_spirit_proj_enemy_explosion.vpcf");
    expect(
        (ghost, burst, standalone_burst),
        Expected::contract(
            "the thrown ghost flies whole with its explosion inside its own system and no standalone explosion row",
            (true, true, false),
        ),
    );
}
