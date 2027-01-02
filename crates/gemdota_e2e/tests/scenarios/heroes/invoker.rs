//! What Invoker shows and sounds like.
use super::super::{
    duel::{Aim, Duel},
    hud_heroes::panel,
};
use dotaoss_proto::HeroId;
use gemdota_testkit::{Expected, expect};

const ORBS: [&str; 3] = ["invoker_quas", "invoker_wex", "invoker_exort"];

fn with_orbs(mut duel: Duel) -> Duel {
    duel.screen.forget();
    for orb in ORBS {
        duel.cast(orb, Aim::Nobody);
        duel.ticks(3);
    }
    duel
}

fn ability_buttons(duel: &Duel) -> usize {
    let ui = duel.screen.ui();
    let bar = panel(ui, &["abilities"]);
    ui.descendants(bar)
        .expect("ability bar descendants")
        .iter()
        .filter(|row| row.name.as_deref() == Some("AbilityButton") && row.geometry.visible)
        .count()
}

fn status_labels(duel: &Duel) -> Vec<String> {
    let bars = duel.screen.presenter.client().world_overlay().bars();
    let ui = bars.expect("overhead unit bars").ui();
    ui.descendants(ui.root())
        .expect("world bar descendants")
        .iter()
        .filter(|row| row.name.as_deref() == Some("StatusLabel") && row.geometry.visible)
        .filter_map(|row| row.text.as_deref())
        .filter(|text| !text.is_empty())
        .map(str::to_owned)
        .collect()
}

#[test]
fn invoker_bar_has_six_places_and_an_effect_for_each_orb() {
    let mut duel = with_orbs(Duel::alone(HeroId::INVOKER));
    duel.ticks(20);
    expect(
        ability_buttons(&duel),
        Expected::contract("orbs, two invoked slots, and Invoke", 6),
    );
    for orb in ORBS {
        duel.expect_drawn(&format!("/{orb}_orb.vpcf"), 1);
    }
    duel.screen.forget();
    duel.cast("invoker_invoke", Aim::Nobody);
    let mut symbol = 0;
    for _ in 0..12 {
        duel.ticks(1);
        symbol = symbol.max(duel.screen.drawn("/invoker_invoke.vpcf"));
    }
    duel.ticks(2);
    expect(
        symbol > 0,
        Expected::contract("the Invoke symbol is drawn", true),
    );
    duel.expect_heard(&[("Hero_Invoker.Invoke", 1)]);
    expect(
        ability_buttons(&duel),
        Expected::contract("the invoked spell fills one of the six slots", 6),
    );
}

#[test]
fn invoker_deafening_blast_rolls_over_the_enemy_and_is_heard() {
    let mut duel = with_orbs(Duel::against(HeroId::INVOKER, HeroId::AXE, [600, 0]));
    duel.cast("invoker_invoke", Aim::Nobody);
    duel.ticks(10);
    duel.screen.forget();
    duel.cast("invoker_deafening_blast", Aim::UnderFoe);
    let mut wave = 0;
    for _ in 0..25 {
        duel.ticks(1);
        wave = wave.max(duel.screen.drawn("/invoker_deafening_blast.vpcf"));
    }
    duel.ticks(2);
    expect(
        (wave, wave > 50),
        Expected::contract("the Deafening Blast wave is drawn", (wave, true)),
    );
    duel.expect_heard(&[("Hero_Invoker.DeafeningBlast", 1)]);
    expect(
        status_labels(&duel).len(),
        Expected::contract("the enemy alone carries the disarm label", 1),
    );
}
