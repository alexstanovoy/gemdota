//! What Beastmaster shows and sounds like.
use super::super::duel::{Aim, Duel};
use dotaoss_proto::{Cheat, ControlKind, HeroId, ModifierTicks, Target};
use gemdota_present::capture::EffectSnapshot;
use gemdota_testkit::{Expected, expect};

fn effect_drawn(effect: &EffectSnapshot) -> u32 {
    effect.draws.iter().map(|draw| draw.count).sum()
}

fn drawn_axes(duel: &Duel) -> Vec<[f32; 2]> {
    duel.screen
        .effects("beastmaster_wildaxe.vpcf")
        .into_iter()
        .filter(|effect| effect_drawn(effect) > 0)
        .map(|effect| [effect.points[0][0], effect.points[0][1]])
        .collect()
}

#[test]
#[ignore = "red: GD-G02-002: Wild Axes flights are not told to the client, so one axe hangs at the aim and hit sounds are missing"]
fn wild_axes_fly_out_and_come_back() {
    let mut duel = Duel::against(HeroId::BEASTMASTER, HeroId::AXE, [400, 0]);
    let foe = duel.foe.expect("a foe");
    let ticks = ModifierTicks::new(3_000).expect("valid ticks");
    for target in [Target::None, Target::Unit(foe)] {
        duel.cheat(Cheat::Control {
            target,
            control: ControlKind::Disarm,
            ticks,
        });
    }
    duel.ticks(6);
    duel.screen.forget();

    duel.cast("beastmaster_wild_axes", Aim::Ground([750, 0]));
    let mut seen = Vec::new();
    let mut hit_drawn = false;
    for _ in 0..100 {
        duel.ticks(1);
        let now = drawn_axes(&duel);
        if !now.is_empty() {
            seen.push(now);
        }
        hit_drawn |= duel.screen.drawn("beastmaster_wildaxes_hit") > 0;
    }

    expect(
        (
            duel.screen.peak() > 0.05,
            duel.screen.heard("Hero_Beastmaster.Wild_Axes") > 0,
        ),
        Expected::contract("Wild Axes cast is heard aloud", (true, true)),
    );
    let saw_two = seen.iter().any(|now| now.len() == 2);
    let moved = seen
        .windows(2)
        .any(|pair| pair[0].first() != pair[1].first());
    let returned = drawn_axes(&duel).is_empty();
    let hit_heard = duel.screen.heard("Hero_Beastmaster.Wild_Axes_Damage") > 0;
    expect(
        (saw_two, moved, returned, hit_drawn, hit_heard),
        Expected::contract(
            "two axes fly, move, return within three seconds, and hit Axe seen and heard",
            (true, true, true, true, true),
        ),
    );
}
