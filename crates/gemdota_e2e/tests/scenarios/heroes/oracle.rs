//! What Oracle shows and sounds like.
use super::super::duel::{Aim, Duel};
use super::super::screen::at;
use dotaoss_proto::{HeroId, Target};
use gemdota_engine::api::{Action, Input};
use gemdota_testkit::{Expected, expect};

#[test]
#[ignore = "red: GD-G15-027: blows deferred by False Promise draw no hit or attacked effect"]
fn a_blow_that_a_false_promise_puts_off_bursts_on_its_bearer() {
    let mut duel = Duel::against(HeroId::ORACLE, HeroId::AXE, [200, 0]);
    let own = duel.own();
    let foe = duel.foe.expect("a foe");
    duel.screen.order(Action::Hold);
    duel.ticks(5);
    duel.screen.forget();

    duel.cast("oracle_false_promise", Aim::Own);
    duel.ticks(20);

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
    duel.screen.order(Action::Attack(Target::Unit(own)));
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

    let mut hit_whole = 0;
    let mut attacked_whole = 0;
    for _ in 0..75 {
        duel.ticks(1);
        hit_whole = hit_whole.max(duel.screen.drawn_whole("/oracle_false_promise_hit.vpcf"));
        attacked_whole = attacked_whole.max(
            duel.screen
                .drawn_whole("/oracle_false_promise_attacked.vpcf"),
        );
    }

    expect(
        (
            duel.screen.peak() > 0.05,
            duel.screen.heard("Hero_Axe.Attack") > 0,
        ),
        Expected::contract("Axe's blow against Oracle is heard aloud", (true, true)),
    );
    expect(
        (hit_whole > 0, attacked_whole > 0),
        Expected::contract(
            "deferred blows render oracle_false_promise_hit and oracle_false_promise_attacked whole",
            (true, true),
        ),
    );
}

#[test]
#[ignore = "red: GD-G15-005: False Promise standing ring oracle_false_promise.vpcf is not drawn"]
fn a_false_promise_stands_around_its_bearer_until_it_mends_him() {
    let mut duel = Duel::against(HeroId::ORACLE, HeroId::AXE, [400, 0]);
    duel.cast("oracle_false_promise", Aim::Own);
    let mut ring_whole = 0;
    let mut heal_whole = 0;
    for _ in 0..375 {
        duel.ticks(1);
        ring_whole = ring_whole.max(duel.screen.drawn_whole("/oracle_false_promise.vpcf"));
        heal_whole = heal_whole.max(duel.screen.drawn_whole("/oracle_false_promise_heal.vpcf"));
    }
    expect(
        (
            duel.screen.peak() > 0.05,
            duel.screen.heard("Hero_Oracle.FalsePromise.Target") > 0,
        ),
        Expected::contract("False Promise target sound is heard aloud", (true, true)),
    );
    expect(
        heal_whole > 0,
        Expected::contract("False Promise ending heal effect renders whole", true),
    );
    expect(
        ring_whole > 0,
        Expected::contract(
            "False Promise standing ring renders whole around its bearer",
            true,
        ),
    );
}

#[test]
#[ignore = "red: GD-G15-013: Fate's Edict disarm sword is not drawn whole over an ally"]
fn fates_edict_shows_the_broken_sword_over_an_ally_too() {
    let mut duel = Duel::against(HeroId::ORACLE, HeroId::AXE, [400, 0]);
    duel.cast("oracle_fates_edict", Aim::Own);
    let mut rings_whole = 0;
    let mut sword_whole = 0;
    for _ in 0..55 {
        duel.ticks(1);
        rings_whole = rings_whole.max(duel.screen.drawn_whole("/oracle_fatesedict.vpcf"));
        sword_whole = sword_whole.max(duel.screen.drawn_whole("/oracle_fatesedict_disarm.vpcf"));
    }
    expect(
        (
            duel.screen.peak() > 0.05,
            duel.screen.heard("Hero_Oracle.FatesEdict") > 0,
        ),
        Expected::contract("Fate's Edict is heard aloud", (true, true)),
    );
    expect(
        rings_whole > 0,
        Expected::contract("Fate's Edict rings render whole", true),
    );
    expect(
        sword_whole > 0,
        Expected::contract(
            "Fate's Edict broken sword renders whole over an ally too",
            true,
        ),
    );
}

#[test]
#[ignore = "red: GD-G15-006: Fortune's End release sound Hero_Oracle.FortunesEnd.Attack is missing"]
fn fortunes_end_is_heard_as_it_is_let_go() {
    let mut duel = Duel::against(HeroId::ORACLE, HeroId::AXE, [400, 0]);
    duel.cast("oracle_fortunes_end", Aim::Foe);
    let mut prj_whole = 0;
    for _ in 0..120 {
        duel.ticks(1);
        prj_whole = prj_whole.max(duel.screen.drawn_whole("/oracle_fortune_prj.vpcf"));
    }
    expect(
        prj_whole > 0,
        Expected::contract("Fortune's End projectile renders whole in flight", true),
    );
    expect(
        (
            duel.screen.peak() > 0.05,
            duel.screen.heard("Hero_Oracle.FortunesEnd.Channel") > 0,
        ),
        Expected::contract("Fortune's End channel is heard aloud", (true, true)),
    );
    expect(
        duel.screen.heard("Hero_Oracle.FortunesEnd.Attack") > 0,
        Expected::contract("Fortune's End release sound is heard when launched", true),
    );
}

#[test]
#[ignore = "red: GD-G15-010: False Promise end sound Hero_Oracle.FalsePromise.Healed is missing"]
fn the_end_of_a_false_promise_is_heard() {
    let mut duel = Duel::against(HeroId::ORACLE, HeroId::AXE, [400, 0]);
    duel.cast("oracle_false_promise", Aim::Own);
    let mut heal_whole = 0;
    for _ in 0..350 {
        duel.ticks(1);
        heal_whole = heal_whole.max(duel.screen.drawn_whole("/oracle_false_promise_heal.vpcf"));
    }
    expect(
        heal_whole > 0,
        Expected::contract("False Promise ending heal effect renders whole", true),
    );
    expect(
        (
            duel.screen.peak() > 0.05,
            duel.screen.heard("Hero_Oracle.FalsePromise.Cast") > 0,
        ),
        Expected::contract("False Promise cast is heard aloud", (true, true)),
    );
    expect(
        (
            duel.screen.heard("Hero_Oracle.FalsePromise.Healed"),
            duel.screen.heard("Hero_Oracle.FalsePromise.Damaged"),
        ),
        Expected::contract(
            "an unhurt False Promise bearer hears Healed once and not Damaged",
            (1, 0),
        ),
    );
}
