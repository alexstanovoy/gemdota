//! What Dark Seer shows and sounds like.
use super::super::duel::{Aim, Duel};
use dotaoss_proto::{Cheat, HeroId, Target};
use gemdota_engine::api::Action;
use gemdota_testkit::{Expected, expect};

fn status_words(duel: &Duel) -> Vec<String> {
    let overlay = duel.screen.presenter.client().world_overlay();
    let Some(bars) = overlay.bars() else {
        return Vec::new();
    };
    let ui = bars.ui();
    let Ok(rows) = ui.descendants(ui.root()) else {
        return Vec::new();
    };
    rows.iter()
        .filter(|row| row.name.as_deref() == Some("StatusLabel") && row.geometry.visible)
        .filter_map(|row| row.text.as_deref().map(str::trim))
        .filter(|text| !text.is_empty())
        .map(str::to_lowercase)
        .collect()
}

#[test]
#[ignore = "red: GD-G05-006: Ion Shell plays no looping hum while worn"]
fn ion_shell_hums_for_as_long_as_it_is_worn() {
    let mut duel = Duel::against(HeroId::DARK_SEER, HeroId::AXE, [900, 0]);
    let own = duel.own();
    duel.cast("dark_seer_ion_shell", Aim::Own);
    duel.ticks(60);

    let drawn = duel.screen.drawn("dark_seer_ion_shell");
    expect(
        (drawn, drawn > 50),
        Expected::contract("Ion Shell draws particles around Dark Seer", (drawn, true)),
    );
    duel.expect_heard(&[
        ("Hero_Dark_Seer.Ion_Shield_Start", 1),
        ("Hero_Dark_Seer.Ion_Shield_lp", 1),
    ]);

    for _ in 0..800 {
        let has_shell = duel.read(own, |unit| {
            unit.effects.iter().any(|effect| {
                dotaoss_core::effect_def(effect.id)
                    .is_some_and(|def| def.key == "modifier_dark_seer_ion_shell")
            })
        });
        if !has_shell {
            break;
        }
        duel.ticks(10);
    }
    duel.ticks(15);
    duel.screen.forget();
    duel.ticks(30);
    let after_peak = duel.screen.peak();
    expect(
        (after_peak, after_peak < 0.02),
        Expected::contract(
            "the Ion Shell hum stops once the shell ends",
            (after_peak, true),
        ),
    );
}

#[test]
#[ignore = "red: GD-G05-007: Wall of Replica plays no looping hum while standing"]
fn the_wall_hums_for_as_long_as_it_stands() {
    let mut duel = Duel::against(HeroId::DARK_SEER, HeroId::AXE, [900, 0]);
    duel.cast("dark_seer_wall_of_replica", Aim::Ground([300, 0]));
    duel.ticks(60);

    let drawn = duel.screen.drawn("dark_seer_wall_of_replica");
    expect(
        (drawn, drawn > 200),
        Expected::contract("the Wall of Replica draws particles", (drawn, true)),
    );
    duel.expect_heard(&[
        ("Hero_Dark_Seer.Wall_of_Replica_Start", 1),
        ("Hero_Dark_Seer.Wall_of_Replica_lp", 1),
    ]);
}

#[test]
#[ignore = "red: GD-G05-008: Normal Punch draws visually without playing its sound"]
fn a_normal_punch_is_heard_as_it_is_seen() {
    let mut duel = Duel::against(HeroId::DARK_SEER, HeroId::AXE, [450, 0]);
    let foe = duel.foe.expect("a foe");
    duel.cheat(Cheat::ToggleUpgrade { scepter: true });
    duel.cheat(Cheat::ToggleUpgrade { scepter: false });
    duel.ticks(10);
    duel.screen.forget();

    duel.screen.order(Action::Attack(Target::Unit(foe)));
    let mut drawn = 0;
    for _ in 0..90 {
        duel.ticks(1);
        drawn = drawn.max(duel.screen.drawn("dark_seer_attack_normal_punch"));
        if drawn > 0 {
            break;
        }
    }
    duel.ticks(6);

    let punches: usize = [
        "Hero_Dark_Seer.NormalPunch.Lv1",
        "Hero_Dark_Seer.NormalPunch.Lv2",
        "Hero_Dark_Seer.NormalPunch.Lv3",
    ]
    .into_iter()
    .map(|event| duel.screen.heard(event))
    .sum();
    expect(
        (drawn > 0, duel.screen.peak() > 0.05),
        Expected::contract("Normal Punch draws and audio plays", (true, true)),
    );
    expect(
        (punches, punches >= 1),
        Expected::contract("Normal Punch is heard as it strikes", (punches, true)),
    );
}

#[test]
fn vacuum_is_seen_to_burst_and_to_pull_a_foe_in() {
    let mut duel = Duel::against(HeroId::DARK_SEER, HeroId::AXE, [450, 0]);
    let foe = duel.foe.expect("a foe");
    let before_x = duel.read(foe, |unit| unit.pos.x.to_int());
    duel.cast("dark_seer_vacuum", Aim::Ground([-150, 0]));
    let mut drawn = 0;
    let mut saw_stunned = false;
    for _ in 0..30 {
        duel.ticks(1);
        drawn = drawn.max(duel.screen.drawn("dark_seer_vacuum"));
        if status_words(&duel).iter().any(|word| word == "stunned") {
            saw_stunned = true;
        }
    }
    let after_x = duel.read(foe, |unit| unit.pos.x.to_int());
    expect(
        (drawn > 50, after_x < before_x, saw_stunned),
        Expected::contract(
            "Vacuum bursts, pulls Axe inward, and shows STUNNED over him",
            (true, true, true),
        ),
    );
    duel.expect_heard(&[("Hero_Dark_Seer.Vacuum", 1)]);
}

#[test]
fn surge_is_seen_and_heard() {
    let mut duel = Duel::against(HeroId::DARK_SEER, HeroId::AXE, [900, 0]);
    duel.cast("dark_seer_surge", Aim::Own);
    let mut drawn = 0;
    for _ in 0..45 {
        duel.ticks(1);
        drawn = drawn.max(duel.screen.drawn("dark_seer_surge"));
    }
    expect(
        (drawn, drawn > 20),
        Expected::contract("Surge draws around Dark Seer", (drawn, true)),
    );
    duel.expect_heard(&[("Hero_Dark_Seer.Surge", 1)]);
}
