//! What Venomancer shows and sounds like.
use super::super::duel::{Aim, Duel};
use dotaoss_proto::HeroId;
use gemdota_testkit::{Expected, expect};

fn exact_drawn(duel: &Duel, system: &str) -> u32 {
    let suffix = format!("/{system}.vpcf");
    duel.screen
        .presenter
        .effect_snapshots()
        .into_iter()
        .filter(|effect| effect.root.ends_with(&suffix))
        .flat_map(|effect| effect.draws)
        .map(|draw| draw.count)
        .sum()
}

fn child_drawn(duel: &Duel, part: &str) -> u32 {
    duel.screen
        .presenter
        .effect_snapshots()
        .into_iter()
        .flat_map(|effect| effect.draws)
        .filter(|draw| draw.system.contains(part))
        .map(|draw| draw.count)
        .sum()
}

fn is_venom([r, g, b]: [u8; 3]) -> bool {
    g > 110 && i32::from(g) > i32::from(r) + 20 && i32::from(g) > i32::from(b) + 50
}

#[test]
#[ignore = "red: GD-G24-001: Venomous Gale is not drawn while flying toward its target"]
fn venomous_gale_is_seen_to_fly_until_it_is_heard_to_hit() {
    let mut duel = Duel::against(HeroId::VENOMANCER, HeroId::AXE, [850, 0]);
    let flight = [1140, 435, 330, 195];
    let venom_pixels = |duel: &Duel| {
        duel.screen
            .colours(flight)
            .into_iter()
            .filter(|color| is_venom(*color))
            .count()
    };
    let before = venom_pixels(&duel);
    duel.cast("venomancer_venomous_gale", Aim::Ground([700, 0]));
    let (mut most, mut gale_drawn) = (0usize, false);
    for _ in 0..42 {
        duel.ticks(1);
        most = most.max(venom_pixels(&duel));
        gale_drawn |= exact_drawn(&duel, "venomancer_venomous_gale") > 0;
    }
    duel.expect_heard(&[
        ("Hero_Venomancer.VenomousGale", 1),
        ("Hero_Venomancer.VenomousGaleImpact", 1),
    ]);
    expect(
        (gale_drawn, before, most, most > before + 900),
        Expected::contract(
            "Venomous Gale draws in flight and paints venom across the ground",
            (true, before, most, true),
        ),
    );
}

#[test]
fn every_spell_of_venomancer_is_seen_and_heard() {
    let mut duel = Duel::against(HeroId::VENOMANCER, HeroId::AXE, [450, 0]);
    let turns = [
        ("venomancer_snakebite", Aim::Foe, 36usize),
        ("venomancer_plague_ward", Aim::Ground([200, -150]), 24),
        ("venomancer_noxious_plague", Aim::Foe, 24),
    ];
    let (
        mut snakebite,
        mut snakebite_whole,
        mut snakebite_dmg,
        mut ward_cast,
        mut plague_proj,
        mut plague_buff,
    ) = (0, 0, 0, 0, 0, 0);
    for (spell, aim, ticks) in turns {
        duel.cast(spell, aim);
        for _ in 0..ticks {
            duel.ticks(1);
            snakebite = snakebite.max(exact_drawn(&duel, "venomancer_snakebite"));
            snakebite_whole =
                snakebite_whole.max(duel.screen.drawn_whole("/venomancer_snakebite.vpcf"));
            snakebite_dmg = snakebite_dmg.max(child_drawn(&duel, "venomancer_snakebite_dmg"));
            ward_cast = ward_cast.max(exact_drawn(&duel, "venomancer_ward_cast"));
            plague_proj =
                plague_proj.max(exact_drawn(&duel, "venomancer_noxious_plague_projectile"));
            plague_buff = plague_buff.max(exact_drawn(&duel, "venomancer_noxious_contagion_buff"));
        }
    }
    duel.expect_heard(&[
        ("Hero_Venomancer.Snakebite.Cast", 1),
        ("Hero_Venomancer.Snakebite.Target", 1),
        ("Hero_Venomancer.Plague_Ward", 1),
        ("Hero_Venomancer.NoxiousPlague.Cast", 1),
        ("Hero_Venomancer.NoxiousPlague.Target", 1),
    ]);
    expect(
        (
            snakebite > 0,
            snakebite_whole > 0,
            ward_cast > 0,
            plague_proj > 0,
            plague_buff > 0,
        ),
        Expected::contract(
            "Venomancer's main spell effects are drawn",
            (true, true, true, true, true),
        ),
    );
    expect(
        snakebite_dmg > 0,
        Expected::contract("venomancer_snakebite_dmg draws with each pulse", true),
    );
}
