//! What Spirit Breaker shows and sounds like.
use super::super::duel::{Aim, Duel};
use dotaoss_proto::HeroId;
use gemdota_testkit::{Expected, expect};

#[test]
#[ignore = "red: GD-G21-005: no mark is drawn over the target of Charge of Darkness"]
fn whom_spirit_breaker_charges_is_marked_for_his_own_side() {
    let mut duel = Duel::against(HeroId::SPIRIT_BREAKER, HeroId::AXE, [1000, 0]);
    duel.cast("spirit_breaker_charge_of_darkness", Aim::Foe);
    duel.ticks(20);
    let picture = duel.screen.picture();
    let lit = picture
        .as_chunks::<4>()
        .0
        .iter()
        .filter(|pixel| pixel[..3].iter().any(|channel| *channel > 40))
        .count();
    let share = lit as f32 / (picture.len() / 4) as f32;
    let foe = duel.foe.expect("a foe");
    let target_mod = "modifier_spirit_breaker_charge_of_darkness_target";
    let marked = duel.read(foe, |unit| {
        unit.effects
            .iter()
            .any(|worn| worn.id.key() == Some(target_mod))
    });
    expect(
        (
            duel.screen.heard("Hero_Spirit_Breaker.ChargeOfDarkness") > 0,
            duel.screen.peak() > 0.05,
            share > 0.5,
            marked,
        ),
        Expected::contract(
            "Charge of Darkness starts aloud on a lit frame and marks the target",
            (true, true, true, true),
        ),
    );
    let marks = duel
        .screen
        .effects("charge_target")
        .into_iter()
        .filter(|fx| fx.draws.iter().any(|draw| draw.count > 0))
        .count();
    expect(
        marks,
        Expected::contract("one mark is drawn over the charge target", 1),
    );
}
