//! What Sven shows and sounds like.
use super::super::duel::{Aim, Duel};
use dotaoss_proto::{HeroId, Target};
use gemdota_engine::api::Action;
use gemdota_testkit::{Expected, expect};

#[test]
fn crimson_guard_and_shivas_guard_are_seen_and_heard() {
    let mut duel = Duel::against(HeroId::SVEN, HeroId::AXE, [400, 0]);
    duel.give("item_crimson_guard");
    duel.give("item_shivas_guard");
    duel.ticks(10);
    duel.screen.forget();
    duel.cast("item_crimson_guard", Aim::Nobody);
    let mut crimson = 0;
    for _ in 0..10 {
        duel.ticks(1);
        crimson = crimson.max(duel.screen.drawn("vanguard_active.vpcf"));
    }
    duel.cast("item_shivas_guard", Aim::Nobody);
    let mut shiva = 0;
    for _ in 0..32 {
        duel.ticks(1);
        shiva = shiva.max(duel.screen.drawn("shivas_guard_active.vpcf"));
    }
    expect(
        (
            crimson > 0,
            shiva > 0,
            duel.screen.heard("Item.CrimsonGuard.Cast") > 0,
            duel.screen.heard("DOTA_Item.ShivasGuard.Activate") > 0,
            duel.screen.peak() > 0.05,
        ),
        Expected::contract(
            "Crimson Guard and Shiva's Guard are drawn and heard aloud",
            (true, true, true, true, true),
        ),
    );
}

#[test]
#[ignore = "red: GD-G21-006: God's Strength attacks sound plain and lack the red cleave effect"]
fn sven_strikes_with_the_strength_of_a_god() {
    let mut duel = Duel::against(HeroId::SVEN, HeroId::AXE, [180, 0]);
    duel.cast("sven_gods_strength", Aim::Nobody);
    duel.ticks(45);
    duel.screen.forget();
    let foe = duel.foe.expect("a foe");
    duel.screen.order(Action::Attack(Target::Unit(foe)));
    let mut red_cleave = false;
    for _ in 0..60 {
        duel.ticks(1);
        red_cleave |= duel.screen.drawn("sven_spell_great_cleave_gods_strength") > 0;
    }
    let plain = duel.screen.heard("Hero_Sven.Attack");
    let strong = duel.screen.heard("Hero_Sven.GodsStrength.Attack");
    let layer = duel.screen.heard("Hero_Sven.Layer.GodsStrength");
    let picture = duel.screen.picture();
    let lit = picture
        .as_chunks::<4>()
        .0
        .iter()
        .filter(|pixel| pixel[..3].iter().any(|channel| *channel > 40))
        .count();
    let share = lit as f32 / (picture.len() / 4) as f32;
    expect(
        (plain + strong >= 1, duel.screen.peak() > 0.05, share > 0.5),
        Expected::contract("Sven strikes aloud on a lit frame", (true, true, true)),
    );
    expect(
        (plain, strong >= 1, layer >= 1, red_cleave),
        Expected::contract(
            "God's Strength blows use the strong sound, layer, and red cleave",
            (0, true, true, true),
        ),
    );
}
