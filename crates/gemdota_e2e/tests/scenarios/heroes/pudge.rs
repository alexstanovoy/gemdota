//! What Pudge shows and sounds like.
use super::super::duel::{Aim, Duel};
use dotaoss_proto::{EffectId, HeroId};
use gemdota_present::capture::EffectSnapshot;
use gemdota_testkit::{Expected, expect};

fn drawn(effect: &EffectSnapshot) -> u32 {
    effect.draws.iter().map(|draw| draw.count).sum()
}

#[test]
fn pudge_rot_is_heard_and_drawn() {
    let mut duel = Duel::against(HeroId::PUDGE, HeroId::AXE, [350, 0]);
    let before = duel.screen.picture();
    duel.cast("pudge_rot", Aim::Nobody);
    let mut rot_drawn = 0;
    for _ in 0..24 {
        duel.ticks(1);
        rot_drawn = rot_drawn.max(duel.screen.drawn("/pudge_rot.vpcf"));
    }
    expect(
        (
            duel.screen.peak() > 0.05,
            duel.screen.heard("Hero_Pudge.Rot") > 0,
            rot_drawn > 0,
            duel.screen.picture() != before,
        ),
        Expected::contract(
            "Rot is heard aloud, drawn, and visibly changes the frame",
            (true, true, true, true),
        ),
    );
}

#[test]
fn pudge_has_a_number_over_him_as_his_flesh_heap_grows() {
    let mut duel = Duel::alone(HeroId::PUDGE);
    let own = duel.own();
    let foe = duel.summon(HeroId::AXE, true, [350, 0]);
    duel.foe = Some(foe);
    duel.ticks(15);
    duel.screen.forget();

    duel.cast("pudge_dismember", Aim::Foe);
    let mut fell = false;
    let mut count_drawn = 0;
    let mut shown_digit = None::<u32>;
    for _ in 0..400 {
        duel.ticks(1);
        for fx in duel.screen.effects("/pudge_fleshheap_count.vpcf") {
            let count = drawn(&fx);
            count_drawn = count_drawn.max(count);
            if count > 0 {
                shown_digit = Some(fx.points[2][1].round() as u32);
            }
        }
        let alive = duel
            .units(|unit| (unit.id == foe && unit.hp > 0).then_some(unit.id))
            .is_empty();
        if alive {
            fell = true;
            break;
        }
    }
    for _ in 0..30 {
        duel.ticks(1);
        for fx in duel.screen.effects("/pudge_fleshheap_count.vpcf") {
            let count = drawn(&fx);
            count_drawn = count_drawn.max(count);
            if count > 0 {
                shown_digit = Some(fx.points[2][1].round() as u32);
            }
        }
    }

    let stacks = duel.read(own, |unit| {
        unit.effects
            .iter()
            .find(|fx| fx.id == EffectId::FLESH_HEAP)
            .and_then(|fx| fx.stacks)
            .unwrap_or(0)
    });
    expect(
        (fell, duel.screen.peak() > 0.05, stacks > 0),
        Expected::contract(
            "the enemy falls aloud and Pudge gains Flesh Heap stacks",
            (true, true, true),
        ),
    );
    expect(
        (count_drawn > 0, shown_digit),
        Expected::contract(
            "Flesh Heap draws its overhead counter with the matching stack digit",
            (true, Some(stacks)),
        ),
    );
}
