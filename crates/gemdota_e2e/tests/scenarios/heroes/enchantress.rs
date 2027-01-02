//! What Enchantress shows and sounds like.
use super::super::duel::{Aim, Duel};
use dotaoss_proto::{
    AbilityId, AbilitySlot, Cheat, ControlKind, DemoUnit, HeroId, ModifierTicks, NeutralId, Target,
    Team, Vec2,
};
use gemdota_engine::api::Action;
use gemdota_present::capture::EffectSnapshot;
use gemdota_testkit::{Expected, expect};

const CENTAUR: &str = "npc_dota_neutral_centaur_khan";

fn effect_drawn(effect: &EffectSnapshot) -> u32 {
    effect.draws.iter().map(|draw| draw.count).sum()
}

fn distance(point: [f32; 3], target: Vec2) -> f32 {
    let [x, y] = [target.x, target.y].map(|coord| coord.to_f32());
    (point[0] - x).hypot(point[1] - y)
}

#[test]
#[ignore = "red: GD-G07-012: an enchanted creep shows enchantress_enchant_slow instead of only slowing enemy heroes"]
fn a_creep_that_is_won_over_does_not_look_slowed() {
    let mut duel = Duel::alone(HeroId::ENCHANTRESS);
    let own = duel.own();
    let foe = duel.summon(HeroId::AXE, true, [350, -150]);
    duel.foe = Some(foe);
    duel.cheat(Cheat::LevelBots { count: 29 });
    duel.cheat(Cheat::Control {
        target: Target::Unit(foe),
        control: ControlKind::Disarm,
        ticks: ModifierTicks::new(3_000).expect("valid ticks"),
    });
    let creep_at = duel.read(own, |unit| unit.pos) + Vec2::from_ints(350, 150);
    let neutral = NeutralId::from_key(CENTAUR).expect("a stock neutral creep");
    duel.cheat(Cheat::SpawnUnit {
        unit: DemoUnit::Neutral { id: neutral },
        team: Team::Dire,
        at: creep_at,
    });
    duel.screen.order(Action::Hold);
    duel.ticks(30);
    duel.screen.forget();

    let creep = duel
        .units(|unit| {
            unit.template
                .and_then(|template| template.key())
                .filter(|key| *key == CENTAUR)
                .map(|_| unit.id)
        })
        .into_iter()
        .next()
        .expect("a neutral centaur in view");
    let enchant_id = AbilityId::from_key("enchantress_enchant").expect("stock Enchant");
    let enchant_slot = duel
        .read(own, |unit| {
            unit.abilities
                .iter()
                .position(|ability| ability.id == enchant_id)
        })
        .and_then(|slot| AbilitySlot::new(slot as u8))
        .expect("Enchant ability slot");
    duel.screen
        .order(Action::Cast(enchant_slot, Target::Unit(creep)));
    duel.ticks(20);

    duel.expect_heard(&[("Hero_Enchantress.EnchantCreep", 1)]);
    let own_team = duel.read(own, |unit| unit.team);
    let creep_team = duel.read(creep, |unit| unit.team);
    expect(
        creep_team,
        Expected::contract(
            "the enchanted creep switches to Enchantress's team",
            own_team,
        ),
    );
    let creep_slow_drawn = duel.screen.drawn("enchantress_enchant_slow.vpcf");
    let creep_slow_coats = duel
        .screen
        .effects("status_effect_enchantress_enchant_slow.vpcf")
        .len();

    duel.screen.forget();
    duel.cast("enchantress_enchant", Aim::Foe);
    let mut hero_slow_drawn = false;
    for _ in 0..20 {
        duel.ticks(1);
        let foe_pos = duel.read(foe, |unit| unit.pos);
        for effect in duel.screen.effects("enchantress_enchant_slow.vpcf") {
            if effect_drawn(&effect) > 0 && distance(effect.points[0], foe_pos) < 100.0 {
                hero_slow_drawn = true;
            }
        }
    }

    expect(
        (creep_slow_drawn, creep_slow_coats, hero_slow_drawn),
        Expected::contract(
            "an enchanted creep shows no slow effect while an enchanted enemy hero draws enchantress_enchant_slow",
            (0, 0, true),
        ),
    );
}

#[test]
fn an_impetus_flies_and_strikes_with_its_sounds() {
    let mut duel = Duel::alone(HeroId::ENCHANTRESS);
    let foe = duel.summon(HeroId::AXE, true, [450, 0]);
    duel.foe = Some(foe);
    duel.cheat(Cheat::LevelBots { count: 29 });
    duel.cheat(Cheat::Control {
        target: Target::Unit(foe),
        control: ControlKind::Disarm,
        ticks: ModifierTicks::new(3_000).expect("valid ticks"),
    });
    duel.screen.order(Action::Hold);
    duel.ticks(30);
    duel.screen.forget();

    duel.cast("enchantress_impetus", Aim::Foe);
    let mut flies = false;
    for _ in 0..60 {
        duel.ticks(1);
        if duel.screen.drawn("enchantress_impetus.vpcf") > 0 {
            flies = true;
            break;
        }
    }
    duel.ticks(34);

    expect(
        (
            flies,
            duel.screen.heard("Hero_Enchantress.Impetus") >= 1,
            duel.screen.peak() > 0.05,
        ),
        Expected::contract(
            "Impetus draws in flight and sounds aloud",
            (true, true, true),
        ),
    );
}
