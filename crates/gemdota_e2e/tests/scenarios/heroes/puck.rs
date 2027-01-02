//! What Puck shows and sounds like.
use super::super::{
    duel::{Aim, Duel},
    gpu_permit,
    screen::{Screen, at},
};
use dotaoss_proto::{Cheat, HeroId, Vec2};
use gemdota_engine::api::{Action, Input};
use gemdota_testkit::{Expected, expect, resolve_dota_dir};

const SECOND: u32 = 30;

#[test]
#[ignore = "red: GD-G17-001: Dream Coil stays live for 20 seconds instead of ending once it holds nobody"]
fn puck_dream_coil_is_gone_once_it_holds_nobody() {
    const HOLDS: u32 = 6 * SECOND;
    const FADES: u32 = 2 * SECOND;
    let mut duel = Duel::against(HeroId::PUCK, HeroId::AXE, [350, 0]);
    duel.cast("puck_dream_coil", Aim::UnderFoe);

    let mut tether_drawn = 0;
    let mut coil_drawn = 0;
    let mut first_tick = None::<u32>;
    let mut last_tick = None::<u32>;
    for _ in 0..300 {
        duel.ticks(1);
        let tick = duel.screen.tick();
        tether_drawn = tether_drawn.max(duel.screen.drawn("/puck_dreamcoil_tether.vpcf"));
        let now_coil = duel.screen.drawn("/puck_dreamcoil.vpcf");
        coil_drawn = coil_drawn.max(now_coil);
        if !duel.screen.effects("/puck_dreamcoil.vpcf").is_empty() {
            first_tick.get_or_insert(tick);
            last_tick = Some(tick);
        }
    }

    duel.expect_heard(&[("Hero_Puck.Dream_Coil", 1)]);
    expect(
        (tether_drawn > 0, coil_drawn > 0),
        Expected::contract("Dream Coil and its tether are drawn", (true, true)),
    );
    let stood = last_tick
        .zip(first_tick)
        .map_or(0, |(last, first)| last.saturating_sub(first));
    expect(
        (stood, stood <= HOLDS + FADES),
        Expected::contract(
            "Dream Coil ends once its six-second hold and fade finish",
            (stood, true),
        ),
    );
}

#[test]
#[ignore = "red: GD-G17-009: Dream Coil snap sound Hero_Puck.Dream_Coil_Snap is missing"]
fn puck_dream_coil_is_heard_as_it_snaps() {
    let mut duel = Duel::against(HeroId::PUCK, HeroId::AXE, [350, 0]);
    let own = duel.own();
    let foe = duel.foe.expect("a foe");
    let away = duel.read(own, |unit| unit.pos) + Vec2::from_ints(-900, 0);

    duel.cast("puck_dream_coil", Aim::Ground([650, 0]));
    let mut tether_drawn = 0;
    for _ in 0..75 {
        duel.ticks(1);
        tether_drawn = tether_drawn.max(duel.screen.drawn("/puck_dreamcoil_tether.vpcf"));
    }

    let now = at(duel.screen.now);
    let stamp = duel
        .screen
        .presenter
        .match_snapshot(now)
        .frame
        .expect("a match is on")
        .presented();
    duel.screen
        .presenter
        .input(now, Input::Select(stamp, foe))
        .expect("select foe");
    duel.screen.order(Action::Move(away));
    let now = at(duel.screen.now);
    let stamp = duel
        .screen
        .presenter
        .match_snapshot(now)
        .frame
        .expect("a match is on")
        .presented();
    duel.screen
        .presenter
        .input(now, Input::Select(stamp, own))
        .expect("select own");

    let mut stunned_drawn = 0;
    for _ in 0..90 {
        duel.ticks(1);
        stunned_drawn = stunned_drawn.max(duel.screen.drawn("/generic_stunned.vpcf"));
    }

    expect(
        (tether_drawn > 0, stunned_drawn > 0),
        Expected::contract(
            "Dream Coil tethers the enemy and stuns when it snaps",
            (true, true),
        ),
    );
    expect(
        (
            duel.screen.peak() > 0.05,
            duel.screen.heard("Hero_Puck.Dream_Coil") > 0,
        ),
        Expected::contract("Dream Coil cast is heard aloud", (true, true)),
    );
    expect(
        duel.screen.heard("Hero_Puck.Dream_Coil_Snap") > 0,
        Expected::contract("Dream Coil snap is heard when broken", true),
    );
}

#[test]
#[ignore = "red: GD-G17-012: leveling up draws no hero_levelup burst on the hero"]
fn a_level_is_heard_and_bursts_from_the_hero() {
    let roster =
        gemdota_cooker::pack_cache::roster(resolve_dota_dir()).expect("the pack of all heroes");
    let _gpu = gpu_permit();
    let mut screen = Screen::new(&roster.directory, [1920, 1080]);
    screen.play_demo(HeroId::PUCK);
    screen.listen();
    screen.order(Action::Setup(Cheat::CreepSpawning { on: false }));
    for _ in 0..10 {
        screen.settle();
    }
    screen.forget();

    screen.order(Action::Setup(Cheat::Levels { count: 1 }));
    let mut burst_drawn = 0;
    for _ in 0..60 {
        screen.settle();
        burst_drawn = burst_drawn.max(screen.drawn("/hero_levelup.vpcf"));
    }

    expect(
        (screen.peak() > 0.05, screen.heard("General.LevelUp")),
        Expected::contract("leveling up is heard once aloud", (true, 1)),
    );
    expect(
        burst_drawn > 0,
        Expected::contract("leveling up draws a hero_levelup burst of light", true),
    );
}

#[test]
#[ignore = "red: GD-G17-014: Illusory Orb draws no puck_orb_damage burst on struck enemies"]
fn puck_illusory_orb_is_heard_and_bursts_on_whom_it_strikes() {
    let mut duel = Duel::against(HeroId::PUCK, HeroId::AXE, [650, 0]);
    duel.cast("puck_illusory_orb", Aim::UnderFoe);
    let mut orb_drawn = 0;
    let mut burst_drawn = 0;
    for _ in 0..60 {
        duel.ticks(1);
        orb_drawn = orb_drawn.max(
            duel.screen
                .drawn("/puck_illusory_orb_linear_projectile.vpcf"),
        );
        burst_drawn = burst_drawn.max(duel.screen.drawn("/puck_orb_damage.vpcf"));
    }
    expect(
        (
            duel.screen.peak() > 0.05,
            duel.screen.heard("Hero_Puck.IIllusory_Orb_Damage") > 0,
            orb_drawn > 0,
        ),
        Expected::contract(
            "Illusory Orb flies in sight and is heard hitting Axe",
            (true, true, true),
        ),
    );
    expect(
        burst_drawn > 0,
        Expected::contract(
            "Illusory Orb draws puck_orb_damage on the struck enemy",
            true,
        ),
    );
}

#[test]
fn puck_waning_rift_is_heard_and_drawn() {
    let mut duel = Duel::against(HeroId::PUCK, HeroId::AXE, [350, 0]);
    let before = duel.screen.picture();
    duel.cast("puck_waning_rift", Aim::UnderFoe);
    let mut rift_drawn = 0;
    for _ in 0..24 {
        duel.ticks(1);
        rift_drawn = rift_drawn.max(duel.screen.drawn("/puck_waning_rift.vpcf"));
    }
    expect(
        (
            duel.screen.peak() > 0.05,
            duel.screen.heard("Hero_Puck.Waning_Rift") > 0,
            rift_drawn > 0,
            duel.screen.picture() != before,
        ),
        Expected::contract(
            "Waning Rift is heard aloud, drawn, and visibly changes the frame",
            (true, true, true, true),
        ),
    );
}

#[test]
#[ignore = "red: GD-G17-048: curved Illusory Orb draws the straight orb instead of puck_illusory_orb_tracking_projectile"]
fn puck_illusory_orb_twists_when_it_is_thrown_in_a_curve() {
    let mut duel = Duel::against(HeroId::PUCK, HeroId::AXE, [350, 0]);
    duel.cast("puck_illusory_orb", Aim::Drag([-350, 0], [-350, 500]));
    let mut any_orb = 0;
    let mut twisted = 0;
    for _ in 0..60 {
        duel.ticks(1);
        any_orb = any_orb.max(duel.screen.drawn("/puck_illusory_orb"));
        twisted = twisted.max(
            duel.screen
                .drawn("/puck_illusory_orb_tracking_projectile.vpcf"),
        );
    }
    duel.expect_heard(&[("Hero_Puck.Illusory_Orb", 1)]);
    expect(
        any_orb > 0,
        Expected::contract("an Illusory Orb is drawn", true),
    );
    expect(
        twisted > 0,
        Expected::contract(
            "a vector-cast curved Illusory Orb draws its twisting projectile effect",
            true,
        ),
    );
}
