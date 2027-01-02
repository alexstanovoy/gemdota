//! What Chaos Knight shows and sounds like.
use super::super::duel::{Aim, Duel};
use dotaoss_proto::{HeroId, Vec2};
use gemdota_particles::CpIndex;
use gemdota_present::capture::EffectSnapshot;
use gemdota_testkit::{Expected, expect};

fn effect_drawn(effect: &EffectSnapshot) -> u32 {
    effect.draws.iter().map(|draw| draw.count).sum()
}

fn distance(point: [f32; 3], target: Vec2) -> f32 {
    let [x, y] = [target.x, target.y].map(|coord| coord.to_f32());
    (point[0] - x).hypot(point[1] - y)
}

#[test]
#[ignore = "red: GD-G04-021: Reality Rift opens after wind-up instead of with its sound and lacks the target rift"]
fn a_reality_rift_opens_with_its_sound() {
    let mut duel = Duel::against(HeroId::CHAOS_KNIGHT, HeroId::AXE, [500, 0]);
    let own_pos = duel.read(duel.own(), |unit| unit.pos);
    let foe_pos = duel.read(duel.foe.expect("a foe"), |unit| unit.pos);
    duel.cast("chaos_knight_reality_rift", Aim::Foe);

    let mut opened = None;
    let mut rift_at_caster = false;
    let mut rift_at_target = false;
    for _ in 0..30 {
        duel.ticks(1);
        for effect in duel.screen.effects("chaos_knight_reality_rift") {
            if effect_drawn(&effect) > 0 {
                if opened.is_none() {
                    opened = Some(duel.screen.tick());
                }
                if distance(effect.points[0], own_pos) < 120.0 {
                    rift_at_caster = true;
                }
                if distance(effect.points[0], foe_pos) < 120.0 {
                    rift_at_target = true;
                }
            }
        }
    }

    expect(
        duel.screen.peak() > 0.05,
        Expected::contract("Reality Rift is heard aloud", true),
    );
    let cast_ticks = duel.screen.heard_at("Hero_ChaosKnight.RealityRift.Cast");
    let sound_tick = *cast_ticks
        .first()
        .expect("Hero_ChaosKnight.RealityRift.Cast was heard");
    let open_tick = opened.expect("a Reality Rift was drawn");
    let late = open_tick.saturating_sub(sound_tick);
    expect(
        (late <= 2, rift_at_caster, rift_at_target),
        Expected::contract(
            "both rifts (at Chaos Knight and at his victim) open within two ticks of RealityRift.Cast",
            (true, true, true),
        ),
    );
}

#[test]
#[ignore = "red: GD-G04-022: Reality Rift plays both RealityRift.Cast and illusion sound RealityRift"]
fn a_reality_rift_is_heard_once() {
    let mut duel = Duel::against(HeroId::CHAOS_KNIGHT, HeroId::AXE, [500, 0]);
    duel.cast("chaos_knight_reality_rift", Aim::Foe);

    let mut drew_rift = false;
    for _ in 0..30 {
        duel.ticks(1);
        drew_rift |= duel.screen.drawn("chaos_knight_reality_rift") > 0;
    }

    expect(drew_rift, Expected::contract("Reality Rift is drawn", true));
    duel.expect_heard(&[
        ("Hero_ChaosKnight.RealityRift.Cast", 1),
        ("Hero_ChaosKnight.RealityRift", 0),
    ]);
}

#[test]
#[ignore = "red: GD-G04-024: Chaos Bolt shows no rolled damage/stun digits over its victim"]
fn a_chaos_bolt_shows_what_it_rolled_over_its_victim() {
    let mut duel = Duel::against(HeroId::CHAOS_KNIGHT, HeroId::AXE, [500, 0]);
    duel.cast("chaos_knight_chaos_bolt", Aim::Foe);

    let mut bolt_drawn = false;
    let mut msg_drawn = 0;
    let mut rolled_digits = None;
    let cp1 = CpIndex::new(1).expect("cp1");
    let cp3 = CpIndex::new(3).expect("cp3");
    let cp4 = CpIndex::new(4).expect("cp4");

    for _ in 0..45 {
        duel.ticks(1);
        bolt_drawn |= duel.screen.drawn("chaos_knight_chaos_bolt") > 0;
        msg_drawn = msg_drawn.max(duel.screen.drawn("chaos_knight_bolt_msg"));
        for effect in duel.screen.presenter.client().live_effects() {
            if effect
                .tree
                .definition
                .path
                .contains("chaos_knight_bolt_msg")
            {
                let dmg = effect.points[cp1].pos.y;
                let stun3 = effect.points[cp3].pos.y;
                let stun4 = effect.points[cp4].pos.x;
                rolled_digits = Some((dmg, stun3, stun4));
            }
        }
    }

    expect(
        bolt_drawn,
        Expected::contract("Chaos Bolt flies visually", true),
    );
    duel.expect_heard(&[("Hero_ChaosKnight.ChaosBolt.Impact", 1)]);
    let has_digits = rolled_digits.is_some_and(|(dmg, s3, s4)| dmg > 0.0 && s3 > 0.0 && s4 > 0.0);
    expect(
        (msg_drawn > 0, has_digits, rolled_digits),
        Expected::contract(
            "chaos_knight_bolt_msg draws rolled damage (CP1) and stun seconds (CP3 and CP4)",
            (true, true, rolled_digits),
        ),
    );
}

#[test]
#[ignore = "red: GD-G04-029: Armageddon sets off without playing Hero_ChaosKnight.Armageddon.Cast"]
fn armageddon_is_heard_as_it_sets_off() {
    let mut duel = Duel::alone(HeroId::CHAOS_KNIGHT);
    duel.ticks(30);
    duel.cast("chaos_knight_phantasm", Aim::Nobody);
    duel.ticks(60);
    duel.screen.forget();

    duel.cast("chaos_knight_armageddon", Aim::Ground([900, 0]));
    let mut trail = 0;
    for _ in 0..75 {
        duel.ticks(1);
        trail = trail.max(duel.screen.drawn("chaos_knight_armageddon_charge"));
    }

    expect(
        (trail > 0, duel.screen.peak() > 0.05),
        Expected::contract("the Armageddon charge draws and audio plays", (true, true)),
    );
    let hooves = duel.screen.heard_at("Hero_ChaosKnight.Armageddon.Stampede");
    let hooves_tick = *hooves
        .first()
        .expect("Armageddon hooves started during wind-up");
    let set_off = duel.screen.heard_at("Hero_ChaosKnight.Armageddon.Cast");
    let on_time = set_off.len() == 1 && set_off[0].saturating_sub(hooves_tick).abs_diff(30) <= 3;
    expect(
        (set_off.len(), on_time),
        Expected::contract(
            "Armageddon.Cast sounds once, 30 ticks (+/- 3) after the hooves begin",
            (1, true),
        ),
    );
}
