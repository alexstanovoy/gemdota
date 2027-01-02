//! What Weaver shows and sounds like.
use super::super::duel::{Aim, Duel};
use dotaoss_proto::{EffectId, HeroId};
use gemdota_testkit::{Expected, expect};

fn exact_drawn(duel: &Duel, system: &str) -> u32 {
    let suffix = format!("/{system}.vpcf");
    duel.screen
        .presenter
        .effect_snapshots()
        .into_iter()
        .filter(|effect| effect.root.ends_with(&suffix))
        .flat_map(|effect| effect.draws)
        .map(|draw| draw.count)
        .sum()
}

fn own_system_drawn(duel: &Duel, system: &str) -> u32 {
    let suffix = format!("/{system}.vpcf");
    duel.screen
        .presenter
        .effect_snapshots()
        .into_iter()
        .flat_map(|effect| effect.draws)
        .filter(|draw| draw.system.ends_with(&suffix))
        .map(|draw| draw.count)
        .sum()
}

#[test]
#[ignore = "red: GD-G24-047: weaver_timelapse itself draws no particles without C_INIT_RandomModelSequence"]
fn the_swarm_and_time_lapse_are_seen_and_heard() {
    let mut duel = Duel::against(HeroId::WEAVER, HeroId::AXE, [450, 0]);
    let axe = duel.foe.expect("Axe is present");
    let swarm_debuff = EffectId::from_key("modifier_weaver_swarm_debuff").expect("swarm debuff");
    let (mut proj, mut debuff, mut infected, mut lapse_self) = (0u32, 0u32, 0u32, 0u32);
    let mut sample = |duel: &Duel| {
        proj = proj.max(exact_drawn(duel, "weaver_swarm_projectile"));
        debuff = debuff.max(exact_drawn(duel, "weaver_swarm_debuff"));
        infected = infected.max(exact_drawn(duel, "weaver_swarm_infected_debuff"));
        lapse_self = lapse_self.max(own_system_drawn(duel, "weaver_timelapse"));
    };
    duel.cast("weaver_the_swarm", Aim::Ground([700, 0]));
    for _ in 0..52 {
        duel.ticks(1);
        sample(&duel);
    }
    let attached = duel.read(axe, |unit| {
        unit.effects.iter().any(|held| held.id == swarm_debuff)
    });
    expect(
        attached,
        Expected::contract("a Swarm beetle attaches to Axe", true),
    );
    duel.cast("weaver_time_lapse", Aim::Nobody);
    for _ in 0..12 {
        duel.ticks(1);
        sample(&duel);
    }
    let heard = [
        "Hero_Weaver.Swarm.Cast",
        "Hero_Weaver.SwarmAttach",
        "Hero_Weaver.TimeLapse",
    ]
    .map(|event| duel.screen.heard(event) > 0);
    expect(
        (duel.screen.peak() > 0.05, heard),
        Expected::contract(
            "Swarm cast, Swarm attach, and Time Lapse are all heard",
            (true, [true; 3]),
        ),
    );
    expect(
        (proj > 0, debuff > 0, infected > 0),
        Expected::contract(
            "The Swarm projectile and debuff effects are drawn",
            (true, true, true),
        ),
    );
    expect(
        lapse_self > 0,
        Expected::contract("weaver_timelapse itself draws its violet ghost light", true),
    );
}
