//! What Chen shows and sounds like.
use super::super::duel::{Aim, Duel};
use dotaoss_proto::{HeroId, Vec2};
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
#[ignore = "red: GD-G04-008: Hand of God shines and sounds on Chen alone when allies are at full health"]
fn a_hand_of_god_shines_and_sounds_on_everyone_it_heals() {
    let mut duel = Duel::alone(HeroId::CHEN);
    let friend = duel.summon(HeroId::LINA, false, [-250, 100]);
    duel.friend = Some(friend);
    duel.ticks(30);
    duel.screen.forget();

    let chen_pos = duel.read(duel.own(), |unit| unit.pos);
    let lina_pos = duel.read(friend, |unit| unit.pos);
    duel.cast("chen_hand_of_god", Aim::Nobody);

    let mut light_on_chen = false;
    let mut light_on_lina = false;
    for _ in 0..25 {
        duel.ticks(1);
        for effect in duel.screen.effects("chen_hand_of_god") {
            if effect_drawn(&effect) > 0 {
                if distance(effect.points[0], chen_pos) < 120.0 {
                    light_on_chen = true;
                }
                if distance(effect.points[0], lina_pos) < 120.0 {
                    light_on_lina = true;
                }
            }
        }
    }

    let heard = duel.screen.heard("Hero_Chen.HandOfGodHealHero");
    expect(
        (
            duel.screen.peak() > 0.05,
            light_on_chen,
            light_on_lina,
            heard >= 2,
        ),
        Expected::contract(
            "Hand of God shines on both Chen and Lina and sounds for each hero",
            (true, true, true, true),
        ),
    );
}

#[test]
#[ignore = "red: GD-G04-025: Divine Favor does not lay stock modifier_chen_divine_favor_armor_buff or draw its buff effect"]
fn a_divine_favour_shines_on_its_bearer() {
    let mut duel = Duel::alone(HeroId::CHEN);
    let friend = duel.summon(HeroId::LINA, false, [-250, 100]);
    duel.friend = Some(friend);
    duel.ticks(30);
    duel.screen.forget();

    duel.cast("chen_divine_favor", Aim::Friend);
    let mut light = 0;
    let mut stock_mod = false;
    for _ in 0..45 {
        duel.ticks(1);
        light = light.max(duel.screen.drawn("chen_divine_favor_buff"));
        stock_mod |= duel.read(friend, |unit| {
            unit.effects.iter().any(|effect| {
                dotaoss_core::effect_def(effect.id)
                    .is_some_and(|def| def.key == "modifier_chen_divine_favor_armor_buff")
            })
        });
    }

    let cast_heard = duel.screen.heard("Hero_Chen.DivineFavor.Cast");
    expect(
        (
            duel.screen.peak() > 0.05,
            cast_heard > 0,
            stock_mod,
            light > 0,
        ),
        Expected::contract(
            "Divine Favor sounds on cast, lays modifier_chen_divine_favor_armor_buff, and draws chen_divine_favor_buff on Lina",
            (true, true, true, true),
        ),
    );
}
