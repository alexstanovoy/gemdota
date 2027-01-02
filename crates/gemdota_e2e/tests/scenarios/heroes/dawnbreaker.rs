//! What Dawnbreaker shows and sounds like.
use super::super::duel::{Aim, Duel};
use dotaoss_proto::HeroId;
use gemdota_testkit::{Expected, expect};

fn wreath(mut look: impl FnMut(&Duel)) -> Duel {
    let mut duel = Duel::against(HeroId::DAWNBREAKER, HeroId::AXE, [300, 0]);
    duel.cast("dawnbreaker_fire_wreath", Aim::UnderFoe);
    for _ in 0..55 {
        duel.ticks(1);
        look(&duel);
    }
    duel.expect_heard(&[("Hero_Dawnbreaker.Fire_Wreath.Cast", 1)]);
    duel
}

#[test]
#[ignore = "red: GD-G05-010: the final slam of Starbreaker plays no Hero_Dawnbreaker.Fire_Wreath.Smash"]
fn the_slam_of_fire_wreath_is_heard_as_it_is_seen() {
    let mut slam_drawn = 0;
    let mut slam_tick = None;
    let duel = wreath(|duel| {
        let drawn = duel.screen.drawn("dawnbreaker_fire_wreath_smash");
        if drawn > 0 && slam_tick.is_none() {
            slam_tick = Some(duel.screen.tick());
        }
        slam_drawn = slam_drawn.max(drawn);
    });

    expect(
        (
            slam_drawn > 50,
            duel.screen.heard("Hero_Dawnbreaker.Fire_Wreath.Sweep") >= 1,
        ),
        Expected::contract("the slam draws and at least one sweep sounds", (true, true)),
    );
    let slam_at = slam_tick.expect("the slam was drawn");
    let smash_ticks = duel.screen.heard_at("Hero_Dawnbreaker.Fire_Wreath.Smash");
    let on_tick = smash_ticks.len() == 1 && smash_ticks[0].abs_diff(slam_at) <= 2;
    expect(
        (smash_ticks.len(), on_tick),
        Expected::contract(
            "Fire_Wreath.Smash sounds once on the tick of the slam",
            (1, true),
        ),
    );
}

#[test]
#[ignore = "red: GD-G05-011: Celestial Hammer strikes enemies without playing Celestial_Hammer.Damage"]
fn the_hammer_is_heard_as_it_strikes_a_foe() {
    let mut duel = Duel::against(HeroId::DAWNBREAKER, HeroId::AXE, [600, 0]);
    duel.cast("dawnbreaker_celestial_hammer", Aim::Ground([1000, 0]));

    let mut struck = 0;
    for _ in 0..55 {
        duel.ticks(1);
        struck = struck.max(duel.screen.drawn("dawnbreaker_celestial_hammer_aoe_impact"));
    }

    expect(
        struck > 0,
        Expected::contract("the hammer impact draws on Axe", true),
    );
    duel.expect_heard(&[("Hero_Dawnbreaker.Celestial_Hammer.Cast", 1)]);
    let blows = duel
        .screen
        .heard("Hero_Dawnbreaker.Celestial_Hammer.Damage");
    expect(
        (blows, blows >= 1),
        Expected::contract(
            "Celestial_Hammer.Damage sounds when the hammer hits Axe",
            (blows, true),
        ),
    );
}

#[test]
fn solar_guardian_is_seen_and_heard_from_its_channel_to_its_landing() {
    let mut duel = Duel::against(HeroId::DAWNBREAKER, HeroId::AXE, [700, 0]);
    let friend = duel.summon(HeroId::CRYSTAL_MAIDEN, false, [600, 200]);
    duel.friend = Some(friend);
    duel.ticks(60);
    duel.screen.forget();

    let own_pos = duel.read(duel.own(), |unit| unit.pos);
    let friend_pos = duel.read(friend, |unit| unit.pos);
    let delta = [
        friend_pos.x.to_int() - own_pos.x.to_int(),
        friend_pos.y.to_int() - own_pos.y.to_int(),
    ];
    duel.cast("dawnbreaker_solar_guardian", Aim::Ground(delta));

    let mut channel = 0;
    for _ in 0..30 {
        duel.ticks(1);
        channel = channel.max(duel.screen.drawn("dawnbreaker_solar_guardian"));
    }
    duel.ticks(60);

    expect(
        channel > 0,
        Expected::contract("Solar Guardian channel draws at the target", true),
    );
    duel.expect_heard(&[
        ("Hero_Dawnbreaker.Solar_Guardian.Channel", 1),
        ("Hero_Dawnbreaker.Solar_Guardian.BlastOff", 1),
        ("Hero_Dawnbreaker.Solar_Guardian.Impact", 1),
    ]);
}

#[test]
#[ignore = "red: GD-G06-040: Solar Guardian channel pulses damage foes without playing Hero_Dawnbreaker.Solar_Guardian.Damage"]
fn solar_guardian_channel_pulses_are_heard_on_foes() {
    let mut duel = Duel::against(HeroId::DAWNBREAKER, HeroId::AXE, [700, 0]);
    let foe = duel.foe.expect("a foe");
    let friend = duel.summon(HeroId::CRYSTAL_MAIDEN, false, [600, 200]);
    duel.friend = Some(friend);
    duel.ticks(60);
    duel.screen.forget();

    let own_pos = duel.read(duel.own(), |unit| unit.pos);
    let friend_pos = duel.read(friend, |unit| unit.pos);
    let delta = [
        friend_pos.x.to_int() - own_pos.x.to_int(),
        friend_pos.y.to_int() - own_pos.y.to_int(),
    ];
    let start_hp = duel.read(foe, |unit| unit.hp);
    let mut prev_hp = start_hp;
    let mut pulse_drops = 0usize;
    duel.cast("dawnbreaker_solar_guardian", Aim::Ground(delta));

    let mut channel = 0;
    for _ in 0..50 {
        duel.ticks(1);
        channel = channel.max(duel.screen.drawn("dawnbreaker_solar_guardian"));
        let hp = duel.read(foe, |unit| unit.hp);
        if hp < prev_hp {
            pulse_drops += 1;
        }
        prev_hp = hp;
    }

    expect(
        (channel > 0, start_hp - prev_hp > 0, pulse_drops > 0),
        Expected::contract(
            "Solar Guardian channels visibly and deals pulse damage to Axe",
            (true, true, true),
        ),
    );
    duel.expect_heard(&[("Hero_Dawnbreaker.Solar_Guardian.Channel", 1)]);
    let blows = duel.screen.heard("Hero_Dawnbreaker.Solar_Guardian.Damage");
    expect(
        (blows, pulse_drops, blows >= pulse_drops),
        Expected::contract(
            "Hero_Dawnbreaker.Solar_Guardian.Damage sounds during the channel for each pulse that damages Axe",
            (blows, pulse_drops, true),
        ),
    );
}

#[test]
#[ignore = "red: GD-G05-024: Starbreaker sweeps draw no fire arcs from cast animation events"]
fn the_sweeps_of_fire_wreath_draw_arcs_of_fire() {
    let (mut arcs, mut slam) = (0, 0);
    wreath(|duel| {
        arcs = arcs.max(duel.screen.drawn("dawnbreaker_fire_wreath_sweep"));
        slam = slam.max(duel.screen.drawn("dawnbreaker_fire_wreath_smash"));
    });
    expect(
        (slam > 50, arcs > 0),
        Expected::contract(
            "the slam and the sweep arcs of fire both draw",
            (true, true),
        ),
    );
}

#[test]
#[ignore = "red: GD-G05-025: Starbreaker's second sweep, second layer, and all three blows are silent"]
fn both_sweeps_of_fire_wreath_and_their_blows_are_heard() {
    let duel = wreath(|_| ());
    duel.expect_heard(&[
        ("Hero_Dawnbreaker.Fire_Wreath.Sweep", 2),
        ("Hero_Dawnbreaker.Fire_Wreath.Layer", 2),
        ("Hero_Dawnbreaker.Attack", 3),
    ]);
}

#[test]
#[ignore = "red: GD-G05-027: Starbreaker draws Black King Bar avatar glow on Dawnbreaker"]
fn fire_wreath_has_no_glow_of_a_black_king_bar() {
    let mut glow = 0;
    wreath(|duel| {
        glow = glow.max(duel.screen.drawn("black_king_bar_avatar"));
    });
    expect(
        glow,
        Expected::contract(
            "Starbreaker draws zero particles of black_king_bar_avatar",
            0,
        ),
    );
}

#[test]
#[ignore = "red: GD-G05-028: Celestial Hammer landing is not told, so grounded crater and impact sound are missing"]
fn the_hammer_is_seen_and_heard_to_fall_to_the_ground() {
    let mut duel = Duel::against(HeroId::DAWNBREAKER, HeroId::AXE, [600, 0]);
    duel.cast("dawnbreaker_celestial_hammer", Aim::Ground([1000, 0]));

    let mut grounded = 0;
    for _ in 0..55 {
        duel.ticks(1);
        grounded = grounded.max(duel.screen.drawn("dawnbreaker_celestial_hammer_grounded"));
    }

    duel.expect_heard(&[("Hero_Dawnbreaker.Celestial_Hammer.Cast", 1)]);
    let fell = duel
        .screen
        .heard("Hero_Dawnbreaker.Celestial_Hammer.Impact");
    expect(
        (grounded > 0, fell),
        Expected::contract(
            "the hammer draws grounded on landing and plays Celestial_Hammer.Impact once",
            (true, 1),
        ),
    );
}
