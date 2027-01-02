//! What Clinkz shows and sounds like.
use super::super::duel::{Aim, Duel};
use dotaoss_proto::{Cheat, ControlKind, HeroId, ModifierTicks, Target};
use gemdota_engine::api::Action;
use gemdota_present::capture::EffectSnapshot;
use gemdota_testkit::{Expected, expect};

fn effect_drawn(effect: &EffectSnapshot) -> u32 {
    effect.draws.iter().map(|draw| draw.count).sum()
}

fn burning_army() -> (Duel, usize, usize, usize) {
    let mut duel = Duel::alone(HeroId::CLINKZ);
    duel.cheat(Cheat::ToggleUpgrade { scepter: true });
    duel.ticks(30);
    duel.screen.forget();

    duel.cast("clinkz_burning_army", Aim::Drag([300, -300], [300, 300]));
    let mut max_bodies = 0;
    let mut max_fires = 0;
    for _ in 0..75 {
        duel.ticks(1);
        let bodies = duel
            .screen
            .effects("clinkz_burning_army_ambient")
            .iter()
            .filter(|effect| effect_drawn(effect) > 0)
            .count();
        let fires = duel
            .screen
            .effects("clinkz_burning_army.vpcf")
            .iter()
            .filter(|effect| effect_drawn(effect) > 0)
            .count();
        max_bodies = max_bodies.max(bodies);
        max_fires = max_fires.max(fires);
    }

    let archers = duel
        .units(|unit| {
            unit.template
                .and_then(|template| template.key())
                .filter(|key| key.ends_with("skeleton_archer"))
        })
        .len();
    expect(
        (archers > 0, duel.screen.peak() > 0.05),
        Expected::contract(
            "Burning Army summons skeleton archers and plays audio",
            (true, true),
        ),
    );
    (duel, archers, max_bodies, max_fires)
}

#[test]
fn a_strafing_clinkz_is_wreathed_in_fire_and_heard() {
    let mut duel = Duel::alone(HeroId::CLINKZ);
    duel.ticks(30);
    duel.screen.forget();

    duel.cast("clinkz_strafe", Aim::Nobody);
    let mut fire = 0;
    for _ in 0..20 {
        duel.ticks(1);
        fire = fire.max(duel.screen.drawn("clinkz_strafe"));
    }

    expect(
        (fire, fire > 50),
        Expected::contract("Strafe draws fire around Clinkz", (fire, true)),
    );
    duel.expect_heard(&[("Hero_Clinkz.Strafe", 1)]);
}

#[test]
#[ignore = "red: GD-G04-026: Searing Arrows launch sound is missing and impact sounds at cast time instead of hit time"]
fn a_searing_arrow_is_heard_as_it_flies_and_as_it_hits() {
    let mut duel = Duel::alone(HeroId::CLINKZ);
    let foe = duel.summon(HeroId::AXE, true, [550, 0]);
    duel.foe = Some(foe);
    duel.cheat(Cheat::LevelBots { count: 29 });
    duel.cheat(Cheat::Control {
        target: Target::Unit(foe),
        control: ControlKind::Disarm,
        ticks: ModifierTicks::new(3_000).expect("valid ticks"),
    });
    duel.screen.order(Action::Hold);
    duel.ticks(30);
    duel.screen.forget();
    duel.cast("clinkz_searing_arrows", Aim::Foe);

    let mut arrow = 0;
    for _ in 0..45 {
        duel.ticks(1);
        arrow = arrow.max(duel.screen.drawn("clinkz_searing_arrow"));
    }

    expect(
        (arrow > 0, duel.screen.peak() > 0.05),
        Expected::contract(
            "the searing arrow flies visually and is heard aloud",
            (true, true),
        ),
    );
    let first = |event: &str| duel.screen.heard_at(event).first().copied();
    let string = first("Hero_Clinkz.Attack");
    let flight = first("Hero_Clinkz.SearingArrows");
    let hit = first("Hero_Clinkz.ProjectileImpact");
    let burn = first("Hero_Clinkz.SearingArrows.Impact");
    expect(
        (string.is_some(), hit.is_some(), string < hit),
        Expected::contract(
            "the bow string sounds before the arrow hits Axe",
            (true, true, true),
        ),
    );
    expect(
        (flight, burn),
        Expected::contract(
            "SearingArrows sounds on the exact tick of the bow string and SearingArrows.Impact on the exact tick of projectile impact",
            (string, hit),
        ),
    );
}

#[test]
#[ignore = "red: GD-G04-027: Burning Army skeleton archers spawn without Skeleton_Archer.Spawn sounds"]
fn each_skeleton_of_a_burning_army_is_heard_as_it_rises() {
    let (duel, archers, _, _) = burning_army();
    expect(
        duel.screen.heard("Hero_Clinkz.Skeleton_Archer.Spawn"),
        Expected::contract("one spawn sound for each skeleton archer", archers),
    );
}

#[test]
#[ignore = "red: GD-G04-035: Burning Army draws no ground fire under each skeleton and plays BurningArmy.Cast only once"]
fn the_ground_burns_under_each_skeleton_of_a_burning_army() {
    let (duel, archers, bodies, fires) = burning_army();
    expect(
        bodies,
        Expected::contract("each skeleton wears its burning ambient", archers),
    );
    let casts = duel.screen.heard("Hero_Clinkz.BurningArmy.Cast");
    expect(
        (fires, casts),
        Expected::contract(
            "ground fire draws and BurningArmy.Cast plays once for each skeleton archer",
            (archers, archers),
        ),
    );
}
