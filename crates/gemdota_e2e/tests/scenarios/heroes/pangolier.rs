//! What Pangolier shows and sounds like.
use super::super::{
    duel::{Aim, Duel},
    screen::at,
};
use dotaoss_proto::{Cheat, ControlKind, HeroId, ModifierTicks, Target, Vec2};
use gemdota_engine::api::Action;
use gemdota_present::capture::EffectSnapshot;
use gemdota_testkit::{Expected, expect};
use std::collections::BTreeMap;

fn drawn(effect: &EffectSnapshot) -> u32 {
    effect.draws.iter().map(|draw| draw.count).sum()
}

fn count_above(
    duel: &Duel,
    spot: Vec2,
    above: i64,
    reach: u32,
    matches: fn([u8; 3]) -> bool,
) -> usize {
    let client = duel.screen.presenter.client();
    let [x, y] = client
        .pixel_of(at(duel.screen.now), spot, above)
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
#[ignore = "red: GD-G16-006: Swashbuckle four cuts are neither drawn nor sounded per cut"]
fn swashbuckle_shows_and_sounds_every_cut() {
    let mut duel = Duel::against(HeroId::PANGOLIER, HeroId::AXE, [700, 0]);
    let foe = duel.foe.expect("a foe");
    let hp_before = duel.read(foe, |unit| unit.hp);
    duel.cast("pangolier_swashbuckle", Aim::Drag([200, 0], [700, 0]));

    let mut cuts: BTreeMap<(i64, usize), u32> = BTreeMap::new();
    for _ in 0..35 {
        duel.ticks(1);
        let mut turns: BTreeMap<i64, usize> = BTreeMap::new();
        for effect in duel.screen.effects("/pangolier_swashbuckler.vpcf") {
            let turn = turns.entry(effect.started_micros).or_default();
            *turn += 1;
            let entry = cuts.entry((effect.started_micros, *turn)).or_default();
            *entry = (*entry).max(drawn(&effect));
        }
    }
    let drawn_cuts = cuts.values().filter(|&&count| count > 0).count();
    let cut_sounds = duel.screen.heard("Hero_Pangolier.Swashbuckle");
    let hit_sounds = duel.screen.heard("Hero_Pangolier.Swashbuckle.Damage");

    expect(
        (
            duel.screen.peak() > 0.05,
            duel.screen.heard("Hero_Pangolier.Swashbuckle.Cast") > 0,
            duel.read(foe, |unit| unit.hp) < hp_before,
        ),
        Expected::contract(
            "Swashbuckle dash is heard aloud and its cuts damage Axe",
            (true, true, true),
        ),
    );
    expect(
        (
            drawn_cuts,
            cut_sounds,
            hit_sounds,
            drawn_cuts == 4 && cut_sounds == 4 && hit_sounds > 0,
        ),
        Expected::contract(
            "all four Swashbuckle cuts are drawn and sounded, with hit sound on target",
            (drawn_cuts, cut_sounds, hit_sounds, true),
        ),
    );
}

#[test]
#[ignore = "red: GD-G16-007: Swashbuckle dash leaves no pangolier_swashbuckler_dash trail"]
fn swashbuckle_leaves_a_trail() {
    let mut duel = Duel::against(HeroId::PANGOLIER, HeroId::AXE, [1000, 0]);
    duel.cast("pangolier_swashbuckle", Aim::Drag([500, 0], [900, 0]));
    let mut trail_drawn = 0;
    for _ in 0..20 {
        duel.ticks(1);
        trail_drawn = trail_drawn.max(duel.screen.drawn("/pangolier_swashbuckler_dash.vpcf"));
    }
    expect(
        (
            duel.screen.peak() > 0.05,
            duel.screen.heard("Hero_Pangolier.Swashbuckle.Cast") > 0,
        ),
        Expected::contract("Swashbuckle cast is heard aloud", (true, true)),
    );
    expect(
        trail_drawn > 0,
        Expected::contract("Swashbuckle dash draws its trail", true),
    );
}

#[test]
fn rolling_thunder_is_seen_and_heard() {
    let mut duel = Duel::against(HeroId::PANGOLIER, HeroId::AXE, [900, 0]);
    let own = duel.own();
    duel.cast("pangolier_gyroshell", Aim::Nobody);
    let mut rolled = false;
    let mut ball_drawn = 0;
    for _ in 0..60 {
        duel.ticks(1);
        rolled |= duel.read(own, |unit| {
            unit.effects
                .iter()
                .any(|fx| fx.id.key() == Some("modifier_pangolier_gyroshell"))
        });
        ball_drawn = ball_drawn.max(duel.screen.drawn("/pangolier_gyroshell.vpcf"));
    }
    let heard = duel.screen.heard("Hero_Pangolier.Gyroshell.Cast")
        + duel.screen.heard("Hero_Pangolier.Gyroshell.Loop");
    expect(
        (rolled, ball_drawn > 0, duel.screen.peak() > 0.05, heard > 0),
        Expected::contract(
            "Rolling Thunder rolls Pangolier in his ball and is heard aloud",
            (true, true, true, true),
        ),
    );
}

#[test]
#[ignore = "red: GD-G16-041: Lucky Shot disarm sword overhead does not glow red"]
fn the_mark_of_a_lucky_shot_glows() {
    let mut duel = Duel::against(HeroId::PANGOLIER, HeroId::AXE, [200, 0]);
    let foe = duel.foe.expect("a foe");
    for control in [ControlKind::Root, ControlKind::Disarm] {
        duel.cheat(Cheat::Control {
            target: Target::Unit(foe),
            control,
            ticks: ModifierTicks::new(1800).expect("valid ticks"),
        });
    }
    let foe_pos = duel.read(foe, |unit| unit.pos);
    duel.screen
        .presenter
        .focus_point(at(duel.screen.now), foe_pos);
    duel.ticks(10);
    duel.screen.forget();

    let glows = |[red, green, blue]: [u8; 3]| {
        red > 170 && red > green.saturating_add(50) && blue.saturating_add(5) >= green
    };
    let reach = 45 * duel.screen.size[1] / 720;
    let glow_threshold = 80 * (duel.screen.size[1] as usize).pow(2) / (720 * 720);
    let before = count_above(&duel, foe_pos, 340, reach, glows);

    duel.screen.order(Action::Attack(Target::Unit(foe)));
    let mut procced = false;
    for _ in 0..600 {
        duel.ticks(1);
        procced = duel.read(foe, |unit| {
            unit.effects
                .iter()
                .any(|fx| fx.id.key() == Some("modifier_pangolier_luckyshot_disarm"))
        });
        if procced {
            break;
        }
    }
    expect(
        procced,
        Expected::contract("Lucky Shot procs and disarms Axe", true),
    );
    duel.screen.order(Action::Hold);
    let mut mark_drawn = 0;
    let mut most = 0;
    for _ in 0..40 {
        duel.ticks(1);
        mark_drawn = mark_drawn.max(duel.screen.drawn("/pangolier_luckyshot_disarm_debuff.vpcf"));
        most = most.max(count_above(&duel, foe_pos, 340, reach, glows));
    }

    expect(
        (
            mark_drawn > 0,
            duel.screen.heard("Hero_Pangolier.Attack") > 0,
            duel.screen.peak() > 0.05,
        ),
        Expected::contract(
            "Lucky Shot mark is drawn and attacks are heard aloud",
            (true, true, true),
        ),
    );
    expect(
        (most, before, most > before + glow_threshold),
        Expected::contract(
            "the broken sword over the disarmed victim glows red",
            (most, before, true),
        ),
    );
}

#[test]
#[ignore = "red: GD-G16-045: Shield Crash ring is not drawn when landing with no enemy nearby"]
fn shield_crash_shows_its_ring_where_nobody_stands() {
    let mut duel = Duel::against(HeroId::PANGOLIER, HeroId::AXE, [1200, 0]);
    duel.cast("pangolier_shield_crash", Aim::Nobody);
    let mut ring_drawn = 0;
    for _ in 0..30 {
        duel.ticks(1);
        ring_drawn = ring_drawn.max(duel.screen.drawn("/pangolier_tailthump.vpcf"));
    }
    duel.expect_heard(&[("Hero_Pangolier.TailThump.Cast", 1)]);
    expect(
        ring_drawn > 0,
        Expected::contract(
            "Shield Crash draws its landing ring even where nobody stands",
            true,
        ),
    );
}
