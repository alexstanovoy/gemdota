//! What Bex shows and sounds like.
use super::super::duel::{Aim, Duel};
use dotaoss_proto::{Cheat, HeroId, Target};
use gemdota_engine::api::Action;
use gemdota_present::capture::EffectSnapshot;
use gemdota_testkit::{Expected, expect};

fn bex() -> HeroId {
    dotaoss_core::hero_by_key("npc_dota_hero_bex").expect("Bex is a stock hero")
}

fn effect_drawn(effect: &EffectSnapshot) -> u32 {
    effect.draws.iter().map(|draw| draw.count).sum()
}

fn changed_world_pixels(before: &[u8], after: &[u8], [width, height]: [u32; 2]) -> usize {
    let (x0, x1) = (width / 6, width * 99 / 100);
    let (y0, y1) = (height / 18, height * 3 / 4);
    before
        .as_chunks::<4>()
        .0
        .iter()
        .zip(after.as_chunks::<4>().0)
        .enumerate()
        .filter(|&(index, (a, b))| {
            let (x, y) = (index as u32 % width, index as u32 / width);
            (x0..x1).contains(&x)
                && (y0..y1).contains(&y)
                && (0..3).any(|c| a[c].abs_diff(b[c]) > 24)
        })
        .count()
}

fn sequences_of(duel: &Duel, template: &str) -> Vec<String> {
    let cast = duel.screen.presenter.client().cast();
    duel.units(|unit| {
        let is_kind = unit
            .template
            .and_then(|id| id.key())
            .is_some_and(|key| key == template);
        is_kind
            .then(|| cast.sequence(unit.id).map(str::to_owned))
            .flatten()
    })
}

#[test]
#[ignore = "red: GD-G03-001: a Tendril strikes without a swing animation and without windup or impact sounds"]
fn a_tendril_swings_and_is_heard_as_it_strikes() {
    let idle_frames: Vec<Vec<u8>> = {
        let mut idle = Duel::against(bex(), HeroId::AXE, [350, -60]);
        idle.cheat(Cheat::ToggleUpgrade { scepter: true });
        idle.ticks(10);
        idle.screen.forget();
        let mut frames = Vec::with_capacity(10);
        for tick in 1..=120 {
            idle.ticks(1);
            if tick % 12 == 0 {
                frames.push(idle.screen.picture());
            }
        }
        frames
    };

    let mut duel = Duel::against(bex(), HeroId::AXE, [350, -60]);
    duel.cheat(Cheat::ToggleUpgrade { scepter: true });
    duel.ticks(10);
    duel.screen.forget();

    duel.cast("bex_tendril", Aim::Ground([200, -60]));
    let mut strike_drawn = false;
    let mut peak_changed = 0;
    let mut sample_idx = 0;
    let mut sequences = Vec::new();
    for tick in 1..=120 {
        duel.ticks(1);
        strike_drawn |= duel.screen.drawn("bex_tendril_strike.vpcf") > 0;
        if tick % 12 == 0 {
            let now = duel.screen.picture();
            peak_changed = peak_changed.max(changed_world_pixels(
                &idle_frames[sample_idx],
                &now,
                duel.screen.size,
            ));
            sample_idx += 1;
        }
        for seq in sequences_of(&duel, "npc_dota_bex_tendril") {
            if sequences.last().is_none_or(|last| last != &seq) {
                sequences.push(seq);
            }
        }
    }

    expect(
        (
            strike_drawn,
            peak_changed > 2_000,
            duel.screen.peak() > 0.05,
            duel.screen.heard("Hero_Bex.Tendril.Cast") > 0,
        ),
        Expected::contract(
            "the tendril strikes visibly on screen relative to idle and its cast is heard aloud",
            (true, true, true, true),
        ),
    );
    let swung = sequences.iter().any(|name| !name.contains("idle"));
    let silent: Vec<_> = ["Hero_Bex.Tendril.Windup", "Hero_Bex.Tendril.Impact.EndPos"]
        .into_iter()
        .filter(|event| duel.screen.heard(event) == 0)
        .collect();
    expect(
        (swung, silent),
        Expected::contract(
            "the tendril swings outside idle and sounds its windup and impact",
            (true, Vec::<&str>::new()),
        ),
    );
}

#[test]
#[ignore = "red: GD-G03-002: Cosmic Horrors lands without its impact splash or impact/spawn sounds"]
fn a_glob_of_horrors_splashes_and_is_heard_where_it_lands() {
    let idle_frames: Vec<Vec<u8>> = {
        let mut idle = Duel::against(bex(), HeroId::AXE, [350, -60]);
        let mut frames = Vec::with_capacity(5);
        for tick in 1..=75 {
            idle.ticks(1);
            if tick % 15 == 0 {
                frames.push(idle.screen.picture());
            }
        }
        frames
    };

    let mut duel = Duel::against(bex(), HeroId::AXE, [350, -60]);
    duel.cast("bex_cosmic_horrors", Aim::UnderFoe);

    let mut projectile = false;
    let mut impact = false;
    let mut horror_seen = false;
    let mut peak_changed = 0;
    let mut sample_idx = 0;
    for tick in 1..=75 {
        duel.ticks(1);
        projectile |= duel.screen.drawn("bex_cosmic_horrors_projectile.vpcf") > 0;
        impact |= duel.screen.drawn("bex_cosmic_horrors_impact.vpcf") > 0;
        horror_seen |= !sequences_of(&duel, "npc_dota_bex_cosmic_horror").is_empty();
        if tick % 15 == 0 {
            let now = duel.screen.picture();
            peak_changed = peak_changed.max(changed_world_pixels(
                &idle_frames[sample_idx],
                &now,
                duel.screen.size,
            ));
            sample_idx += 1;
        }
    }

    expect(
        (
            projectile,
            horror_seen,
            peak_changed > 2_000,
            duel.screen.peak() > 0.05,
            duel.screen.heard("Hero_Bex.CosmicHorrors.Cast") > 0,
        ),
        Expected::contract(
            "the glob flies, spawns a horror visibly on screen relative to idle, and its cast is heard aloud",
            (true, true, true, true, true),
        ),
    );
    let silent: Vec<_> = [
        "Hero_Bex.CosmicHorrors.Impact",
        "Hero_Bex.CosmicHorrors.Spawn",
    ]
    .into_iter()
    .filter(|event| duel.screen.heard(event) == 0)
    .collect();
    expect(
        (impact, silent),
        Expected::contract(
            "the glob splashes on impact and sounds both Impact and Spawn",
            (true, Vec::<&str>::new()),
        ),
    );
}

#[test]
#[ignore = "red: GD-G03-004: Madness draws no overhead stack counter and does not play Madness.Trigger"]
fn madness_is_counted_overhead_and_heard_as_it_takes_hold() {
    let mut duel = Duel::against(bex(), HeroId::AXE, [350, -60]);
    let foe = duel.foe.expect("a foe");
    duel.screen.order(Action::Attack(Target::Unit(foe)));

    let mut debuffed = false;
    let mut mad_modifier = false;
    let mut counter_drawn = false;
    let mut digits_matched_stacks = false;

    for _ in 0..240 {
        duel.ticks(1);
        debuffed |= duel.screen.drawn("bex_madness_debuff.vpcf") > 0;
        let (has_mad, tracker_stacks) = duel.read(foe, |unit| {
            let mut has_mad = false;
            let mut stacks = None;
            for effect in &unit.effects {
                if let Some(def) = dotaoss_core::effect_def(effect.id) {
                    if def.key.starts_with("modifier_bex_madness") {
                        has_mad = true;
                    }
                    if def.key == "modifier_bex_madness_tracker" {
                        stacks = effect.stacks;
                    }
                }
            }
            (has_mad, stacks)
        });
        mad_modifier |= has_mad;
        for effect in duel.screen.effects("bex_sanity_counter.vpcf") {
            if effect_drawn(&effect) > 0 {
                counter_drawn = true;
                if let Some(expected) = tracker_stacks
                    && effect.points[1][1].round() as u32 == expected
                {
                    digits_matched_stacks = true;
                }
            }
        }
    }

    expect(
        (mad_modifier, debuffed, duel.screen.peak() > 0.05),
        Expected::contract(
            "Madness takes hold on Axe with its debuff drawn and audio playing",
            (true, true, true),
        ),
    );
    let trigger_heard = duel.screen.heard("Hero_Bex.Madness.Trigger") > 0;
    expect(
        (counter_drawn, digits_matched_stacks, trigger_heard),
        Expected::contract(
            "bex_sanity_counter draws overhead with CP1 matching tracker stacks and Madness.Trigger sounds",
            (true, true, true),
        ),
    );
}
