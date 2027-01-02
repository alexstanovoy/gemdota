//! What Kez shows and sounds like.
use super::super::{
    duel::{Aim, Duel},
    screen::at,
};
use dotaoss_proto::{Cheat, ControlKind, HeroId, ModifierTicks, Target, Vec2};
use gemdota_engine::api::Action;
use gemdota_present::capture::EffectSnapshot;
use gemdota_testkit::{Expected, expect};
use std::collections::BTreeSet;

fn against_pudge(away: i32) -> Duel {
    Duel::against(HeroId::KEZ, HeroId::PUDGE, [away, 0])
}

fn drawn(effect: &EffectSnapshot) -> u32 {
    effect.draws.iter().map(|draw| draw.count).sum()
}

fn drawn_count(duel: &Duel, file: &str) -> usize {
    duel.screen
        .effects(file)
        .into_iter()
        .filter(|effect| drawn(effect) > 0)
        .count()
}

fn count_around(duel: &Duel, spot: Vec2, reach: u32, matches: fn([u8; 3]) -> bool) -> usize {
    let client = duel.screen.presenter.client();
    let [x, y] = client
        .pixel_of(at(duel.screen.now), spot, 0)
        .expect("the spot is on screen");
    let picture = duel.screen.picture();
    let [width, height] = duel.screen.size;
    let mut found = 0;
    for row in y.saturating_sub(reach)..(y + reach).min(height) {
        for column in x.saturating_sub(reach)..(x + reach).min(width) {
            let first = ((row * width + column) * 4) as usize;
            if matches([picture[first], picture[first + 1], picture[first + 2]]) {
                found += 1;
            }
        }
    }
    found
}

#[test]
#[ignore = "red: GD-G10-007: Kazurai Katana bleed count renders a row of plus signs instead of digits"]
fn katana_wounds_are_told_in_digits() {
    let mut duel = against_pudge(150);
    let foe = duel.foe.expect("a foe");
    duel.screen.order(Action::Attack(Target::Unit(foe)));
    let mut glyphs = BTreeSet::new();
    let mut stacks = 0_u32;
    for _ in 0..40 {
        duel.ticks(1);
        for effect in duel.screen.effects("/kez_damage_numbers.vpcf") {
            glyphs.extend(
                effect
                    .draws
                    .iter()
                    .map(|draw| draw.count)
                    .filter(|count| *count > 0),
            );
        }
        let worn = duel.read(foe, |unit| unit.effects.clone());
        for effect in worn {
            if effect.id.key() == Some("modifier_kez_katana_bleed") {
                stacks = stacks.max(effect.stacks.unwrap_or(0));
            }
        }
    }
    expect(
        (
            duel.screen.peak() > 0.05,
            duel.screen.heard("Hero_Kez.Attack.Ring") > 0,
        ),
        Expected::contract("the katana strike is heard aloud", (true, true)),
    );
    expect(
        !glyphs.is_empty(),
        Expected::contract("a wound count is drawn", true),
    );
    expect(
        stacks > 0,
        Expected::contract("Kazurai Katana bleed stacks are read on the enemy", true),
    );
    let most = glyphs.last().copied().unwrap_or(0);
    let expected_glyphs = stacks.to_string().len() as u32 + 1;
    expect(
        (most, stacks, most == expected_glyphs),
        Expected::contract(
            "as many glyphs as the bleed damage has digits plus its mark",
            (most, stacks, true),
        ),
    );
}

#[test]
#[ignore = "red: GD-G10-008: Raptor Dance wears a Black King Bar bubble and ends in a white blaze"]
fn raptor_dance_winds_up_in_its_own_coat() {
    let mut duel = against_pudge(170);
    let own = duel.own();
    let spot = duel.read(own, |unit| unit.pos);
    let is_white_blaze = |[r, g, b]: [u8; 3]| r > 235 && g > 235 && b > 235;
    let is_glowing_crack = |[r, g, b]: [u8; 3]| {
        r > 170 && r > b.saturating_add(60) && !(r > 235 && g > 235 && b > 235)
    };
    let reach = 180 * duel.screen.size[1] / 720;
    let before = count_around(&duel, spot, reach, is_glowing_crack);
    duel.cast("kez_raptor_dance", Aim::Nobody);
    let (mut windups, mut bubbles, mut coats) = (0, 0, 0);
    let (mut white_blaze, mut glowing_crack) = (0, 0);
    for tick in 1..=54 {
        duel.ticks(1);
        windups = windups.max(drawn_count(&duel, "/kez_hungering_blades_channel.vpcf"));
        bubbles = bubbles.max(duel.screen.effects("/black_king_bar_avatar.vpcf").len());
        coats = coats.max(duel.screen.effects("/status_effect_kez_shield.vpcf").len());
        if (38..=48).contains(&tick) {
            white_blaze = white_blaze.max(count_around(&duel, spot, reach, is_white_blaze));
            glowing_crack = glowing_crack.max(count_around(&duel, spot, reach, is_glowing_crack));
        }
    }
    expect(
        (
            duel.screen.peak() > 0.05,
            duel.screen.heard("Hero_Kez.RaptorDance.Katana.Cast") > 0,
        ),
        Expected::contract("Raptor Dance cast is heard aloud", (true, true)),
    );
    expect(windups, Expected::contract("one Raptor Dance windup", 1));
    let blaze_cap = 10_000 * (duel.screen.size[1] as usize).pow(2) / (1080 * 1080);
    let crack_gain = 4_000 * (duel.screen.size[1] as usize).pow(2) / (1080 * 1080);
    expect(
        (
            bubbles,
            coats,
            white_blaze,
            glowing_crack,
            before,
            white_blaze < blaze_cap && glowing_crack > before + crack_gain,
        ),
        Expected::contract(
            "no Black King Bar bubble, Kez wears his own coat, and Raptor Dance ends in a glowing crack rather than a white blaze",
            (0, 1, white_blaze, glowing_crack, before, true),
        ),
    );
}

#[test]
#[ignore = "red: GD-G10-010: Raven's Veil coat is not drawn on Kez"]
fn ravens_veil_covers_the_one_who_is_heard_to_cast_it() {
    let mut duel = against_pudge(450);
    duel.cast("kez_switch_weapons", Aim::Nobody);
    duel.ticks(20);
    duel.screen.forget();
    duel.cast("kez_ravens_veil", Aim::Nobody);
    let (mut wave_count, mut coat_count, mut coat_on_kez) = (0, 0, false);
    for _ in 0..60 {
        duel.ticks(1);
        wave_count = wave_count.max(drawn_count(&duel, "/kez_sai_ultimate_wave.vpcf"));
        let own = duel.read(duel.own(), |unit| unit.pos);
        let [ox, oy] = [own.x.to_f32(), own.y.to_f32()];
        let coats = duel.screen.effects("/kez_sai_ultimate_buff.vpcf");
        let drawn_coats: Vec<_> = coats
            .into_iter()
            .filter(|effect| drawn(effect) > 0)
            .collect();
        coat_count = coat_count.max(drawn_coats.len());
        coat_on_kez |= drawn_coats.iter().any(|effect| {
            let [x, y, _] = effect.points[0];
            ((x - ox) * (x - ox) + (y - oy) * (y - oy)).sqrt() < 100.0
        });
    }
    expect(
        (
            duel.screen.peak() > 0.05,
            duel.screen.heard("Hero_Kez.RavensVeil.Sai.Cast") > 0,
        ),
        Expected::contract("Raven's Veil cast is heard aloud", (true, true)),
    );
    expect(
        wave_count,
        Expected::contract("one Raven's Veil wave is drawn", 1),
    );
    expect(
        (coat_count, coat_on_kez),
        Expected::contract("the Raven's Veil coat is drawn on Kez", (1, true)),
    );
}

#[test]
fn blades_of_kez_are_seen_and_heard() {
    let mut duel = against_pudge(300);
    duel.cast("kez_echo_slash", Aim::Nobody);
    let (mut strike, mut cast) = (0, 0);
    for _ in 0..70 {
        duel.ticks(1);
        strike = strike.max(duel.screen.drawn("/kez_katana_echo_strike.vpcf"));
        cast = cast.max(duel.screen.drawn("/kez_katana_echo_strike_cast.vpcf"));
    }
    expect(
        (strike > 0, cast > 0),
        Expected::contract("Echo Slash strike and cast are drawn", (true, true)),
    );
    expect(
        (
            duel.screen.peak() > 0.05,
            duel.screen.heard("Hero_Kez.EchoSlash.Katana.Start") > 0,
        ),
        Expected::contract("Echo Slash is heard aloud", (true, true)),
    );

    duel.ticks(60);
    duel.screen.forget();
    duel.cast("kez_grappling_claw", Aim::Foe);
    let mut kunai = 0;
    for _ in 0..70 {
        duel.ticks(1);
        kunai = kunai.max(duel.screen.drawn("/kez_kunai.vpcf"));
    }
    expect(
        kunai > 0,
        Expected::contract("Grappling Claw kunai is drawn", true),
    );
    expect(
        (
            duel.screen.peak() > 0.05,
            duel.screen.heard("Hero_Kez.GrapplingClaw.Katana.Cast") > 0,
        ),
        Expected::contract("Grappling Claw is heard aloud", (true, true)),
    );

    drop(duel);

    // Talon Toss in Sai stance with Pudge held at range so the sai flies for multiple ticks.
    let mut sai = against_pudge(700);
    let foe = sai.foe.expect("a foe");
    for control in [ControlKind::Root, ControlKind::Disarm] {
        sai.cheat(Cheat::Control {
            target: Target::Unit(foe),
            control,
            ticks: ModifierTicks::new(600).expect("valid ticks"),
        });
    }
    sai.cast("kez_switch_weapons", Aim::Nobody);
    sai.ticks(20);
    sai.screen.forget();
    sai.cast("kez_talon_toss", Aim::Foe);
    let (mut sai_count, mut flight_ticks) = (0, 0);
    for _ in 0..45 {
        sai.ticks(1);
        let live = drawn_count(&sai, "/kez_sai_toss.vpcf");
        sai_count = sai_count.max(live);
        flight_ticks += usize::from(live > 0);
    }
    sai.expect_heard(&[
        ("Hero_Kez.TalonToss.Cast", 1),
        ("Hero_Kez.TalonToss.Target", 1),
    ]);
    expect(
        (sai_count, flight_ticks, flight_ticks >= 3),
        Expected::contract(
            "one Talon Toss sai flies for multiple ticks",
            (1, flight_ticks, true),
        ),
    );
}
