//! What Muerta shows and sounds like.
use super::super::duel::{Aim, Duel};
use dotaoss_proto::{AbilityId, AbilitySlot, Cheat, EffectId, HeroId, Target, Vec2};
use gemdota_engine::api::Action;
use gemdota_testkit::{Expected, expect};

#[test]
#[ignore = "red: GD-G14-011: Dead Shot ricochet bullet and sound are missing"]
fn dead_shot_is_seen_and_heard_to_ricochet() {
    let mut duel = Duel::against(HeroId::MUERTA, HeroId::AXE, [350, 0]);
    let own = duel.own();
    let foe = duel.foe.expect("a foe");
    let other = duel.summon(HeroId::SVEN, true, [350, 450]);
    duel.cheat(Cheat::LevelBots { count: 29 });
    duel.ticks(10);
    duel.screen.forget();

    let end = duel.read(own, |unit| unit.pos) + Vec2::from_ints(350, 500);
    let ability = AbilityId::from_key("muerta_dead_shot").expect("a stock ability");
    let slot = duel
        .read(own, |unit| {
            unit.abilities.iter().position(|held| held.id == ability)
        })
        .expect("Muerta has Dead Shot");
    duel.screen.order(Action::Cast(
        AbilitySlot::new(slot as u8).expect("valid slot"),
        Target::VectorUnit { unit: foe, end },
    ));

    let mut ricochet_drawn = 0;
    for _ in 0..30 {
        duel.ticks(1);
        ricochet_drawn = ricochet_drawn.max(duel.screen.drawn("/muerta_deadshot_linear.vpcf"));
    }
    let fear = EffectId::from_key("modifier_muerta_dead_shot_fear").expect("a stock modifier");
    let feared = duel.read(other, |unit| unit.effects.iter().any(|fx| fx.id == fear));
    expect(
        feared,
        Expected::contract("the ricochet hits and fears the second enemy", true),
    );
    expect(
        duel.screen.peak() > 0.05,
        Expected::contract("Dead Shot is heard aloud", true),
    );
    expect(
        (
            ricochet_drawn > 0,
            duel.screen.heard("Hero_Muerta.DeadShot.Ricochet"),
        ),
        Expected::contract("the ricochet bullet is drawn and heard once", (true, 1)),
    );
}

#[test]
#[ignore = "red: GD-G14-003: The Calling revenants orbit at ground height instead of floating 92 units above it"]
fn revenants_are_heard_and_float_over_the_ground_of_the_calling() {
    let mut duel = Duel::alone(HeroId::MUERTA);
    duel.ticks(10);
    duel.screen.forget();
    duel.cast("muerta_the_calling", Aim::Ground([350, 0]));
    duel.ticks(45);
    duel.expect_heard(&[("Hero_Muerta.Revenants", 1)]);

    let aoe = duel.screen.effects("/muerta_calling_aoe.vpcf");
    let ground = aoe.first().expect("The Calling ring is live").points[0][2];
    let revenants: Vec<f32> = duel
        .screen
        .effects("/muerta_calling.vpcf")
        .into_iter()
        .map(|effect| effect.points[0][2])
        .collect();
    expect(
        revenants.len(),
        Expected::contract("four revenants orbit The Calling", 4),
    );
    let floating = revenants
        .iter()
        .all(|height| (height - ground - 92.0).abs() < 2.0);
    expect(
        (&revenants, ground, floating),
        Expected::contract(
            "each revenant floats about 92 units above the ring ground",
            (&revenants, ground, true),
        ),
    );
}

#[test]
#[ignore = "red: GD-G14-016: Spectral Slug projectile and impact sound are missing"]
fn spectral_slug_is_heard_and_seen_from_gun_to_target() {
    let mut duel = Duel::against(HeroId::MUERTA, HeroId::AXE, [350, 0]);
    duel.cheat(Cheat::ToggleUpgrade { scepter: true });
    duel.cheat(Cheat::ToggleUpgrade { scepter: false });
    duel.cheat(Cheat::MaxAbilities);
    duel.ticks(15);
    duel.screen.forget();

    duel.cast("muerta_spectral_slug", Aim::Foe);
    let mut flight_whole = 0;
    for _ in 0..25 {
        duel.ticks(1);
        flight_whole = flight_whole.max(
            duel.screen
                .drawn_whole("/muerta_spectral_blast_projectile.vpcf"),
        );
    }
    duel.expect_heard(&[("Hero_Muerta.SpectralBlast.Cast", 1)]);
    expect(
        (
            flight_whole > 0,
            duel.screen.heard("Hero_Muerta.SpectralBlast.Impact"),
        ),
        Expected::contract(
            "Spectral Slug projectile renders whole and its impact sound is heard once",
            (true, 1),
        ),
    );
}
