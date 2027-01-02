//! What Terrorblade shows and sounds like.
use super::super::duel::{Aim, Duel};
use dotaoss_proto::{Cheat, ControlKind, HeroId, ModifierTicks, Target};
use gemdota_engine::api::Action;
use gemdota_testkit::{Expected, expect};

fn upgraded_against_axe(away: i32) -> Duel {
    let mut duel = Duel::against(HeroId::TERRORBLADE, HeroId::AXE, [away, 0]);
    duel.cheat(Cheat::ToggleUpgrade { scepter: true });
    duel.ticks(4);
    duel.cheat(Cheat::ToggleUpgrade { scepter: false });
    duel.ticks(4);
    duel.cheat(Cheat::MaxAbilities);
    duel.ticks(20);
    duel.screen.order(Action::Stop);
    duel.cheat(Cheat::Control {
        target: Target::None,
        control: ControlKind::Disarm,
        ticks: ModifierTicks::new(3000).expect("within bounds"),
    });
    duel.ticks(4);
    duel.screen.forget();
    duel
}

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

fn pose(duel: &Duel) -> String {
    let cast = duel.screen.presenter.client().cast();
    cast.sequence(duel.own()).unwrap_or_default().to_owned()
}

#[test]
fn kit_of_terrorblade_is_seen_and_heard() {
    let mut duel = upgraded_against_axe(400);
    let spells = [
        (
            "terrorblade_reflection",
            Aim::UnderFoe,
            "terrorblade_mirror_image",
            "Hero_Terrorblade.Reflection",
        ),
        (
            "terrorblade_conjure_image",
            Aim::Nobody,
            "illusion_created",
            "Hero_Terrorblade.ConjureImage",
        ),
        (
            "terrorblade_sunder",
            Aim::Foe,
            "terrorblade_sunder",
            "Hero_Terrorblade.Sunder.Cast",
        ),
        (
            "terrorblade_demon_zeal",
            Aim::Nobody,
            "demon_zeal",
            "Hero_Terrorblade.DemonZeal.Cast",
        ),
    ];
    for (spell, aim, system, sound) in spells {
        duel.screen.forget();
        duel.cast(spell, aim);
        let mut drawn = 0;
        for _ in 0..56 {
            duel.ticks(1);
            drawn = drawn.max(exact_drawn(&duel, system));
        }
        expect(
            (
                spell,
                drawn > 0,
                duel.screen.heard(sound) > 0,
                duel.screen.peak() > 0.05,
            ),
            Expected::contract(
                "each Terrorblade spell is drawn and heard aloud",
                (spell, true, true, true),
            ),
        );
        duel.cheat(Cheat::Refresh);
        duel.ticks(4);
    }
}

#[test]
#[ignore = "red: GD-G22-003: Terror Wave draws no wave and makes no sound"]
fn terror_wave_runs_out_and_is_heard() {
    let mut duel = upgraded_against_axe(700);
    duel.cast("terrorblade_terror_wave", Aim::Nobody);
    let mut wave = 0;
    for _ in 0..36 {
        duel.ticks(1);
        wave = wave.max(exact_drawn(&duel, "terrorblade_scepter"));
    }
    let sound = duel.screen.heard("Hero_Terrorblade.Metamorphosis.Scepter");
    expect(
        (wave > 0, sound > 0, duel.screen.peak() > 0.05),
        Expected::contract(
            "Terror Wave draws its wave and sounds aloud",
            (true, true, true),
        ),
    );
}

#[test]
#[ignore = "red: GD-G22-021: Metamorphosis demon form draws none of its persistent smoke"]
fn demon_form_smokes_for_as_long_as_it_lasts() {
    let mut duel = upgraded_against_axe(900);
    duel.cast("terrorblade_metamorphosis", Aim::Nobody);
    let (mut transform, mut smoke) = (0, 0);
    for _ in 0..120 {
        duel.ticks(1);
        transform = transform.max(exact_drawn(&duel, "terrorblade_metamorphosis_transform"));
        smoke = smoke.max(exact_drawn(&duel, "terrorblade_metamorphosis"));
    }
    duel.expect_heard(&[("Hero_Terrorblade.Metamorphosis", 1)]);
    expect(
        transform > 0,
        Expected::contract("the transform burst is drawn", true),
    );
    expect(
        smoke > 0,
        Expected::contract("the demon form persistent smoke is drawn", true),
    );
}

#[test]
#[ignore = "red: GD-G22-036: Terror Wave transforms Terrorblade without its burst or roar"]
fn terror_wave_changes_him_with_a_burst_and_a_roar() {
    let mut duel = upgraded_against_axe(700);
    let plain = pose(&duel);
    duel.cast("terrorblade_terror_wave", Aim::Nobody);
    let mut burst = 0;
    for _ in 0..30 {
        duel.ticks(1);
        burst = burst.max(exact_drawn(&duel, "terrorblade_metamorphosis_transform"));
    }
    let demon = pose(&duel);
    expect(
        plain != demon,
        Expected::contract("Terror Wave changes him into demon form", true),
    );
    let roar = duel.screen.heard("Hero_Terrorblade.Metamorphosis");
    expect(
        (burst > 0, roar > 0, duel.screen.peak() > 0.05),
        Expected::contract(
            "Terror Wave plays the transform burst and roar aloud",
            (true, true, true),
        ),
    );
}
