//! What Chaos Knight shows and sounds like.
use super::super::duel::{Aim, Duel};
use dotaoss_proto::{HeroId, Vec2};
use gemdota_engine::api::Action;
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

    let mut opened_caster = None;
    let mut opened_target = None;
    for _ in 0..30 {
        duel.ticks(1);
        let tick = duel.screen.tick();
        for effect in duel.screen.effects("chaos_knight_reality_rift.vpcf") {
            if effect_drawn(&effect) > 0 {
                if opened_caster.is_none() && distance(effect.points[0], own_pos) < 120.0 {
                    opened_caster = Some(tick);
                }
                if opened_target.is_none() && distance(effect.points[0], foe_pos) < 120.0 {
                    opened_target = Some(tick);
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
    let caster_on_time =
        opened_caster.is_some_and(|tick| tick >= sound_tick && tick - sound_tick <= 2);
    let target_on_time =
        opened_target.is_some_and(|tick| tick >= sound_tick && tick - sound_tick <= 2);
    expect(
        (caster_on_time, target_on_time),
        Expected::contract(
            "both rifts (at Chaos Knight and at his victim) open within two ticks of RealityRift.Cast",
            (true, true),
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
        drew_rift |= duel.screen.drawn("chaos_knight_reality_rift.vpcf") > 0;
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
    let own = duel.own();
    let foe = duel.foe.expect("a foe");
    duel.screen.order(Action::Hold);

    let rank = duel
        .read(own, |unit| {
            unit.abilities
                .iter()
                .find(|ability| ability.id.key() == Some("chaos_knight_chaos_bolt"))
                .and_then(|ability| ability.level)
        })
        .expect("Chaos Bolt is learned");
    let bolt_data =
        dotaoss_core::ability_data("chaos_knight_chaos_bolt").expect("Chaos Bolt ability data");
    let level_at = |name: &str| {
        let val = bolt_data.value(name);
        val.levels[(rank as usize).saturating_sub(1).min(val.levels.len() - 1)].raw() as f32
            / 1000.0
    };
    let (stun_min, stun_max) = (level_at("stun_min"), level_at("stun_max"));
    let (dmg_min, dmg_max) = (level_at("damage_min"), level_at("damage_max"));

    let mut prev_hp = duel.read(foe, |unit| unit.hp);
    let mut hp_lost = None;
    let mut stun_ticks = None;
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
        let (hp, stunned) = duel.read(foe, |unit| {
            let st = unit.effects.iter().find_map(|effect| {
                dotaoss_core::effect_def(effect.id)
                    .filter(|def| def.key == "modifier_stunned")
                    .and_then(|_| effect.time.map(|time| time.total.count()))
            });
            (unit.hp, st)
        });
        if stun_ticks.is_none()
            && let Some(ticks) = stunned
        {
            stun_ticks = Some(ticks);
            hp_lost = Some(prev_hp.saturating_sub(hp));
        }
        prev_hp = hp;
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
    let stun_ticks = stun_ticks.expect("Chaos Bolt stunned Axe");
    let hp_lost = hp_lost.expect("Chaos Bolt damaged Axe") as f32;
    let rolled_stun_secs = stun_ticks as f32 / 30.0;
    let roll = ((rolled_stun_secs - stun_min) / (stun_max - stun_min)).clamp(0.0, 1.0);
    let rolled_raw_damage = dmg_max - (dmg_max - dmg_min) * roll;
    let digits_match_roll = rolled_digits.is_some_and(|(dmg, s3, s4)| {
        let dmg_ok = (dmg - rolled_raw_damage).abs() <= 5.0 || (dmg - hp_lost).abs() <= 5.0;
        let stun_ok =
            (s3 - rolled_stun_secs).abs() <= 0.15 && (s4 - rolled_stun_secs).abs() <= 0.15;
        dmg_ok && stun_ok
    });
    expect(
        (msg_drawn > 0, digits_match_roll, rolled_digits),
        Expected::contract(
            "chaos_knight_bolt_msg draws the actual rolled damage (CP1) and stun seconds (CP3 and CP4)",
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
        trail = trail.max(duel.screen.drawn("chaos_knight_armageddon_charge.vpcf"));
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
