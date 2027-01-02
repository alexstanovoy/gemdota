//! What Batrider shows and sounds like.
use super::super::duel::{Aim, Duel};
use dotaoss_proto::{Cheat, ControlKind, EntityId, HeroId, ModifierTicks, Target, Vec2};
use gemdota_engine::api::Action;
use gemdota_present::capture::EffectSnapshot;
use gemdota_testkit::{Expected, expect};

fn effect_drawn(effect: &EffectSnapshot) -> u32 {
    effect.draws.iter().map(|draw| draw.count).sum()
}

fn raid(distance: i32) -> (Duel, EntityId) {
    let mut duel = Duel::against(HeroId::BATRIDER, HeroId::SVEN, [distance, 0]);
    let foe = duel.foe.expect("a foe");
    let ticks = ModifierTicks::new(3_000).expect("valid ticks");
    for target in [Target::None, Target::Unit(foe)] {
        duel.cheat(Cheat::Control {
            target,
            control: ControlKind::Disarm,
            ticks,
        });
    }
    duel.ticks(6);
    duel.screen.forget();
    (duel, foe)
}

fn nearest_drawn(duel: &Duel, needle: &str, pos: Vec2) -> Option<f32> {
    let [x, y] = [pos.x, pos.y].map(|coord| coord.to_f32());
    duel.screen
        .effects(needle)
        .into_iter()
        .filter(|effect| effect_drawn(effect) > 0)
        .map(|effect| (effect.points[0][0] - x).hypot(effect.points[0][1] - y))
        .reduce(f32::min)
}

#[test]
#[ignore = "red: GD-G02-008: Sticky Napalm burn draws on Batrider instead of the victim"]
fn napalm_burns_who_it_hurts_and_not_batrider() {
    let (mut duel, foe) = raid(350);
    for _ in 0..2 {
        duel.cast("batrider_sticky_napalm", Aim::UnderFoe);
        duel.ticks(20);
    }

    expect(
        (
            duel.screen.peak() > 0.05,
            duel.screen.heard("Hero_Batrider.StickyNapalm.Impact") > 0,
        ),
        Expected::contract("Sticky Napalm impact is heard aloud", (true, true)),
    );
    let foe_pos = duel.read(foe, |unit| unit.pos);
    let own_pos = duel.read(duel.own(), |unit| unit.pos);
    let burn = "batrider_napalm_damage_debuff";
    let on_foe = nearest_drawn(&duel, burn, foe_pos).is_some_and(|way| way < 100.0);
    let on_him = nearest_drawn(&duel, burn, own_pos).is_some_and(|way| way < 100.0);
    expect(
        (on_foe, on_him),
        Expected::contract("the victim burns and Batrider does not", (true, false)),
    );
}

#[test]
fn a_lasso_is_heard_from_the_throw_to_the_end_and_is_drawn_while_it_holds() {
    let (mut duel, _) = raid(150);
    duel.cast("batrider_flaming_lasso", Aim::Foe);
    duel.ticks(20);
    let held = duel
        .screen
        .effects("batrider_flaming_lasso.vpcf")
        .iter()
        .filter(|effect| effect_drawn(effect) > 0)
        .count();
    duel.ticks(130);

    duel.expect_heard(&[
        ("Hero_Batrider.FlamingLasso.Cast", 1),
        ("Hero_Batrider.FlamingLasso.Loop", 1),
        ("Hero_Batrider.FlamingLasso.End", 1),
    ]);
    let after = duel
        .screen
        .effects("batrider_flaming_lasso.vpcf")
        .iter()
        .filter(|effect| effect_drawn(effect) > 0)
        .count();
    expect(
        (held, after),
        Expected::contract(
            "Flaming Lasso draws while holding and ends afterwards",
            (1, 0),
        ),
    );
}

#[test]
#[ignore = "red: GD-G02-017: nothing lays modifier_batrider_displacement_buff or draws its stoked Firefly effect"]
fn a_firefly_stokes_batrider_himself() {
    let (mut duel, _) = raid(900);
    duel.cast("batrider_firefly", Aim::Nobody);
    duel.ticks(20);
    let way = duel.read(duel.own(), |unit| unit.pos) + Vec2::from_ints(400, 0);
    duel.screen.order(Action::Move(way));
    duel.ticks(40);

    expect(
        (
            duel.screen.peak() > 0.05,
            duel.screen.heard("Hero_Batrider.Firefly.Cast") > 0,
        ),
        Expected::contract("Firefly cast is heard aloud", (true, true)),
    );
    let trail = duel
        .screen
        .effects("batrider_firefly.vpcf")
        .iter()
        .filter(|effect| effect_drawn(effect) > 0)
        .count();
    let stoked = duel
        .screen
        .effects("batrider_stoked_firefly")
        .iter()
        .filter(|effect| effect_drawn(effect) > 0)
        .count();
    expect(
        (trail, stoked),
        Expected::contract(
            "both the Firefly trail and the stoked effect on Batrider draw",
            (1, 1),
        ),
    );
}
