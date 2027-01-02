//! What Slark shows and sounds like.
use super::super::duel::{Aim, Duel};
use dotaoss_proto::{Cheat, CheatHp, CheatVitals, HeroId, Target};
use gemdota_testkit::{Expected, expect};

fn against_axe(away: i32) -> Duel {
    Duel::against(HeroId::SLARK, HeroId::AXE, [away, 0])
}

fn mend_foe(duel: &mut Duel) {
    let foe = duel.foe.expect("a foe");
    let max_hp = duel.read(foe, |unit| unit.max_hp);
    if let Some(hp) = CheatHp::new(max_hp) {
        duel.cheat(Cheat::SetVitals {
            target: Target::Unit(foe),
            vitals: CheatVitals::Hp(hp),
        });
        duel.ticks(4);
    }
}

#[test]
fn slark_casts_the_spells_with_their_effects_and_sounds() {
    let mut duel = against_axe(300);
    duel.cheat(Cheat::ToggleUpgrade { scepter: false });
    duel.ticks(12);
    duel.cheat(Cheat::MaxAbilities);
    duel.ticks(12);
    duel.screen.forget();
    let spells = [
        (
            "slark_dark_pact",
            Aim::Nobody,
            "slark_dark_pact_start",
            "Hero_Slark.DarkPact.PreCast",
        ),
        (
            "slark_pounce",
            Aim::Nobody,
            "slark_pounce_trail",
            "Hero_Slark.Pounce.Cast",
        ),
        (
            "slark_shadow_dance",
            Aim::Nobody,
            "slark_shadow_dance",
            "Hero_Slark.ShadowDance",
        ),
        (
            "slark_depth_shroud",
            Aim::Ground([0, 0]),
            "slark_shard_depth_shroud",
            "Hero_Slark.DepthShroud",
        ),
    ];
    for (spell, aim, effect, sound) in spells {
        mend_foe(&mut duel);
        duel.screen.forget();
        duel.cast(spell, aim);
        let (mut seen, mut heard) = (false, false);
        for _ in 0..60 {
            duel.ticks(1);
            seen |= duel.screen.drawn(effect) > 0;
            heard |= duel.screen.heard(sound) > 0;
            if seen && heard {
                break;
            }
        }
        duel.ticks(4);
        expect(
            (spell, seen, heard, duel.screen.peak() > 0.05),
            Expected::contract(
                "each Slark spell is drawn and heard aloud",
                (spell, true, true, true),
            ),
        );
        duel.ticks(75);
    }
}

#[test]
#[ignore = "red: GD-G20-005: the pulses of Dark Pact are drawn long after they are heard"]
fn dark_pact_pulses_are_seen_as_they_are_heard() {
    let mut duel = against_axe(150);
    duel.cast("slark_dark_pact", Aim::Nobody);
    let mut burst = false;
    for _ in 0..80 {
        duel.ticks(1);
        if duel.screen.heard("Hero_Slark.DarkPact.Cast") > 0 {
            burst = true;
            break;
        }
    }
    expect(
        (burst, duel.screen.peak() > 0.05),
        Expected::contract("Dark Pact burst is heard aloud", (true, true)),
    );
    let late = if duel.screen.drawn("slark_dark_pact_pulses") > 0 {
        0
    } else {
        (1..=60)
            .find(|_| {
                duel.ticks(1);
                duel.screen.drawn("slark_dark_pact_pulses") > 0
            })
            .expect("the pulses are seen at last")
    };
    expect(
        (late, late <= 3),
        Expected::contract(
            "Dark Pact pulses are drawn within three ticks of their sound",
            (late, true),
        ),
    );
}

#[test]
#[ignore = "red: GD-G20-018: the lily pads around the Pounce leash spawn at the map origin"]
fn a_pounce_rings_its_ground_with_lily_pads() {
    let mut duel = against_axe(300);
    duel.cast("slark_pounce", Aim::Nobody);
    let mut held = false;
    for _ in 0..60 {
        duel.ticks(1);
        if duel.screen.heard("Hero_Slark.Pounce.Leash") > 0 {
            held = true;
            break;
        }
    }
    duel.ticks(12);
    expect(
        (held, duel.screen.peak() > 0.05),
        Expected::contract("Pounce leash is heard aloud", (true, true)),
    );
    let ground = duel.screen.effects("slark_pounce_ground.vpcf");
    let middle = ground.first().expect("the leash ground").points[0];
    let models = duel
        .screen
        .presenter
        .drawn_particle_model_positions("slark_pounce_ground.vpcf");
    let near = models
        .iter()
        .filter(|(system, _)| system.contains("slark_pounce_edge_lily"))
        .filter(|(_, at)| {
            let dx = at[0] - middle[0];
            let dy = at[1] - middle[1];
            (dx * dx + dy * dy).sqrt() < 500.0
        })
        .count();
    expect(
        near,
        Expected::contract("four lily pads ring the Pounce leash", 4),
    );
}

#[test]
#[ignore = "red: GD-G20-017: Depth Shroud paints its distortion texture as a bright yellow square"]
fn a_depth_shroud_is_no_yellow_square() {
    let mut duel = against_axe(300);
    duel.cheat(Cheat::ToggleUpgrade { scepter: false });
    duel.ticks(12);
    duel.cheat(Cheat::MaxAbilities);
    duel.ticks(12);
    duel.screen.forget();
    let ground = [510, 225, 1080, 720];
    let yellow = |duel: &Duel| {
        duel.screen
            .colours(ground)
            .into_iter()
            .filter(|&[r, g, b]| r > 170 && g > 170 && b < 90)
            .count()
    };
    let before = yellow(&duel);
    duel.cast("slark_depth_shroud", Aim::Ground([0, 0]));
    let mut seen = false;
    for _ in 0..30 {
        duel.ticks(1);
        if duel.screen.drawn("slark_shard_depth_shroud") > 0 {
            seen = true;
            break;
        }
    }
    duel.ticks(15);
    expect(seen, Expected::contract("Depth Shroud is drawn", true));
    duel.expect_heard(&[("Hero_Slark.DepthShroud", 1)]);
    let now = yellow(&duel);
    expect(
        (before, now, now < before + 1125),
        Expected::contract(
            "Depth Shroud adds no bright yellow square to the ground",
            (before, now, true),
        ),
    );
}
