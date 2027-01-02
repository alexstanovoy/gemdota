//! What Arc Warden shows and sounds like.
use super::super::{
    duel::{Aim, Duel},
    screen::at,
};
use dotaoss_proto::{AbilityId, AbilitySlot, HeroId, Target, Vec2};
use gemdota_engine::api::{Action, Input};
use gemdota_testkit::{Expected, expect};

#[test]
fn a_double_lays_the_same_field_as_he_does() {
    let mut duel = Duel::alone(HeroId::ARC_WARDEN);
    duel.ticks(30);
    duel.screen.forget();

    let offset = [200, 0];
    let place = duel.read(duel.own(), |unit| unit.pos) + Vec2::from_ints(offset[0], offset[1]);
    duel.cast("arc_warden_tempest_double", Aim::Ground(offset));
    duel.ticks(20);
    duel.expect_heard(&[("Hero_ArcWarden.TempestDouble", 1)]);

    let own = duel.own();
    let double = duel
        .units(|unit| (unit.id != own && unit.hero == Some(HeroId::ARC_WARDEN)).then_some(unit.id))
        .into_iter()
        .last()
        .expect("a Tempest Double in view");

    duel.screen.forget();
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
        .input(now, Input::Select(stamp, double))
        .expect("select the Tempest Double");
    duel.ticks(2);

    let field = AbilityId::from_key("arc_warden_magnetic_field").expect("stock ability");
    let slot = duel.read(double, |unit| {
        unit.abilities
            .iter()
            .position(|held| held.id == field)
            .and_then(|index| AbilitySlot::new(index as u8))
            .expect("the double has Magnetic Field")
    });
    duel.screen.order(Action::Cast(slot, Target::Pos(place)));
    duel.ticks(40);

    duel.expect_heard(&[("Hero_ArcWarden.MagneticField", 1)]);
    let own_drawn = duel
        .screen
        .effects("arc_warden_magnetic.vpcf")
        .iter()
        .filter(|effect| effect.draws.iter().map(|draw| draw.count).sum::<u32>() > 0)
        .count();
    let double_drawn = duel
        .screen
        .effects("arc_warden_magnetic_tempest.vpcf")
        .iter()
        .filter(|effect| effect.draws.iter().map(|draw| draw.count).sum::<u32>() > 0)
        .count();
    expect(
        (own_drawn, double_drawn),
        Expected::contract(
            "the double lays the standard Magnetic Field effect, not a separate tempest variant",
            (1, 0),
        ),
    );
}
