//! What Razor shows and sounds like.
use super::super::duel::{Aim, Duel};
use dotaoss_proto::{Cheat, CheatHp, CheatVitals, HeroId, Target};
use gemdota_testkit::{Expected, expect};

fn against_axe() -> Duel {
    Duel::against(HeroId::RAZOR, HeroId::AXE, [300, 0])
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

fn changed(before: &[u8], after: &[u8]) -> usize {
    let [before, after] = [before, after].map(|picture| picture.as_chunks::<4>().0);
    before
        .iter()
        .zip(after)
        .filter(|(a, b)| (0..3).any(|channel| a[channel].abs_diff(b[channel]) > 48))
        .count()
}

#[test]
fn razor_spells_draw_their_effects_and_start_their_cast_sounds() {
    let mut duel = against_axe();
    let spells = [
        (
            "razor_plasma_field",
            Aim::Nobody,
            "razor_plasmafield",
            "Ability.PlasmaField",
        ),
        (
            "razor_static_link",
            Aim::Foe,
            "razor_static_link.vpcf",
            "Ability.static.start",
        ),
        (
            "razor_eye_of_the_storm",
            Aim::Nobody,
            "razor_rain_storm",
            "Hero_Razor.Storm.Cast",
        ),
    ];
    for (spell, aim, effect, sound) in spells {
        mend_foe(&mut duel);
        duel.screen.forget();
        let before = duel.screen.picture();
        duel.cast(spell, aim);
        let mut drawn = 0;
        for _ in 0..20 {
            duel.ticks(1);
            drawn = drawn.max(duel.screen.drawn(effect));
        }
        let diff = changed(&before, &duel.screen.picture());
        let heard = duel.screen.heard(sound);
        let aloud = duel.screen.peak() > 0.05;
        expect(
            (spell, drawn > 0, diff > 200, heard > 0, aloud),
            Expected::contract(
                "each spell draws its effect, changes the frame, and sounds aloud",
                (spell, true, true, true, true),
            ),
        );
    }
}

#[test]
#[ignore = "red: GD-G18-001: the plasma ring stands at full size and never returns"]
fn razor_plasma_field_is_gone_once_its_ring_has_come_back() {
    let mut duel = against_axe();
    let before = duel.screen.picture();
    duel.cast("razor_plasma_field", Aim::Nobody);
    // The ring expands out and returns within 76 ticks; watch for a reversed CP1 or shrinking radius.
    let mut max_cp1 = [0.0f32; 2];
    let mut returned = false;
    let mut check_return = |duel: &Duel| {
        for fx in duel.screen.effects("razor_plasmafield") {
            let drawn: u32 = fx.draws.iter().map(|draw| draw.count).sum();
            if drawn == 0 {
                continue;
            }
            let reversed = fx.points[1].iter().any(|coord| *coord < 0.0);
            let shrunk = (max_cp1[0] > 0.0 && fx.points[1][0] < max_cp1[0] - 1.0)
                || (max_cp1[1] > 0.0 && fx.points[1][1] < max_cp1[1] - 1.0);
            returned |= reversed || shrunk;
            max_cp1[0] = max_cp1[0].max(fx.points[1][0]);
            max_cp1[1] = max_cp1[1].max(fx.points[1][1]);
        }
    };
    for _ in 1..=30 {
        duel.ticks(1);
        check_return(&duel);
    }
    let diff = changed(&before, &duel.screen.picture());
    expect(
        (
            diff > 200,
            duel.screen.heard("Ability.PlasmaField") > 0,
            duel.screen.peak() > 0.05,
            duel.screen.drawn("razor_plasmafield") > 0,
        ),
        Expected::contract(
            "the ring spreads, changes the frame, and is heard",
            (true, true, true, true),
        ),
    );
    for tick in 31..=120 {
        duel.ticks(1);
        if tick <= 85 {
            check_return(&duel);
        }
    }
    let left = duel.screen.drawn("razor_plasmafield");
    expect(
        (returned, left),
        Expected::contract(
            "the ring returns and is gone 120 ticks after the cast",
            (true, 0),
        ),
    );
}

#[test]
#[ignore = "red: GD-G18-027: Eye of the Storm lightning starts below Razor instead of above"]
fn razor_storm_strikes_from_above_him() {
    let mut duel = against_axe();
    let before = duel.screen.picture();
    duel.cast("razor_eye_of_the_storm", Aim::Nobody);
    let strike = "razor_storm_lightning_strike";
    let mut above = None;
    for _ in 0..60 {
        duel.ticks(1);
        if duel.screen.drawn(strike) > 0 {
            let strikes = duel.screen.effects(strike);
            let [from, to, ..] = strikes.first().expect("a strike").points;
            above = Some(from[2] - to[2]);
            break;
        }
    }
    duel.ticks(2);
    let diff = changed(&before, &duel.screen.picture());
    expect(
        (
            diff > 200,
            duel.screen.heard("Hero_Razor.Storm.Cast") > 0,
            duel.screen.peak() > 0.05,
        ),
        Expected::contract("Eye of the Storm is seen and heard", (true, true, true)),
    );
    let height = above.expect("lightning strikes the foe");
    expect(
        (height, height > 250.0),
        Expected::contract(
            "lightning begins more than 250 units above its victim",
            (height, true),
        ),
    );
}
