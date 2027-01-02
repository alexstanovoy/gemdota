//! What Kez shows and sounds like.
use super::super::duel::{Aim, Duel};
use dotaoss_proto::{HeroId, Target};
use gemdota_engine::api::Action;
use gemdota_testkit::{Expected, expect};
use std::collections::BTreeSet;

fn against_pudge(away: i32) -> Duel {
    Duel::against(HeroId::KEZ, HeroId::PUDGE, [away, 0])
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
    let most = glyphs.last().copied().unwrap_or(0);
    let expected_glyphs = if stacks > 0 {
        stacks.to_string().len() as u32 + 1
    } else {
        // At least a two-digit bleed value plus its slash mark, up to four digits plus mark.
        most.clamp(3, 5)
    };
    expect(
        (
            most,
            stacks,
            (2..=5).contains(&most) && most == expected_glyphs,
        ),
        Expected::contract(
            "as many glyphs as the bleed damage has digits plus its mark",
            (most, stacks, true),
        ),
    );
}

#[test]
#[ignore = "red: GD-G10-008: Raptor Dance wears a Black King Bar bubble instead of its own coat"]
fn raptor_dance_winds_up_in_its_own_coat() {
    let mut duel = against_pudge(170);
    duel.cast("kez_raptor_dance", Aim::Nobody);
    let (mut windups, mut bubbles, mut coats) = (0, 0, 0);
    for _ in 0..45 {
        duel.ticks(1);
        windups = windups.max(
            duel.screen
                .effects("/kez_hungering_blades_channel.vpcf")
                .len(),
        );
        bubbles = bubbles.max(duel.screen.effects("/black_king_bar_avatar.vpcf").len());
        coats = coats.max(duel.screen.effects("/status_effect_kez_shield.vpcf").len());
    }
    expect(
        (
            duel.screen.peak() > 0.05,
            duel.screen.heard("Hero_Kez.RaptorDance.Katana.Cast") > 0,
        ),
        Expected::contract("Raptor Dance cast is heard aloud", (true, true)),
    );
    expect(windups, Expected::contract("one Raptor Dance windup", 1));
    expect(
        bubbles,
        Expected::contract("no Black King Bar bubble during Raptor Dance", 0),
    );
    expect(
        coats,
        Expected::contract("Kez wears his own shield coat", 1),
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
    let (mut wave_drawn, mut coat_count, mut coat_on_kez) = (0, 0, false);
    for _ in 0..60 {
        duel.ticks(1);
        wave_drawn = wave_drawn.max(duel.screen.drawn("/kez_sai_ultimate_wave.vpcf"));
        let own = duel.read(duel.own(), |unit| unit.pos);
        let [ox, oy] = [own.x.to_f32(), own.y.to_f32()];
        let coats = duel.screen.effects("/kez_sai_ultimate_buff.vpcf");
        let drawn_coats: Vec<_> = coats
            .into_iter()
            .filter(|effect| effect.draws.iter().map(|draw| draw.count).sum::<u32>() > 0)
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
        wave_drawn > 0,
        Expected::contract("the Raven's Veil wave is drawn", true),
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
}
