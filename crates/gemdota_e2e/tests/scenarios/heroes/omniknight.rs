//! What Omniknight shows and sounds like.
use super::super::duel::{Aim, Duel};
use dotaoss_proto::HeroId;
use gemdota_particles::{CpuParticleSim, GameTime, Primitive};
use gemdota_testkit::{Expected, expect};
use std::sync::Arc;

#[test]
#[ignore = "red: GD-G15-012: Guardian Angel wings are not drawn on Omniknight himself"]
fn a_guardian_angel_gives_wings_to_its_bearer() {
    let mut duel = Duel::against(HeroId::OMNIKNIGHT, HeroId::AXE, [300, 0]);
    duel.cast("omniknight_guardian_angel", Aim::Nobody);
    let mut halo_whole = 0;
    let mut wings_whole = 0;
    for _ in 0..90 {
        duel.ticks(1);
        halo_whole = halo_whole.max(
            duel.screen
                .drawn_whole("/omniknight_guardian_angel_halo_buff.vpcf"),
        );
        wings_whole = wings_whole.max(
            duel.screen
                .drawn_whole("/omniknight_guardian_angel_wings_buff.vpcf"),
        );
    }
    expect(
        (
            duel.screen.peak() > 0.05,
            duel.screen.heard("Hero_Omniknight.GuardianAngel.Cast") > 0,
        ),
        Expected::contract("Guardian Angel cast is heard aloud", (true, true)),
    );
    expect(
        halo_whole > 0,
        Expected::contract("Guardian Angel halo renders whole", true),
    );
    expect(
        wings_whole > 0,
        Expected::contract("Guardian Angel wings render whole on its bearer", true),
    );
}

#[test]
#[ignore = "red: GD-G15-004: Hammer of Purity target impact sound is missing"]
fn a_hammer_of_purity_is_heard_on_whom_it_strikes() {
    let mut duel = Duel::against(HeroId::OMNIKNIGHT, HeroId::AXE, [250, 0]);
    duel.cast("omniknight_hammer_of_purity", Aim::Foe);
    let mut hit_whole = 0;
    for _ in 0..65 {
        duel.ticks(1);
        hit_whole = hit_whole.max(
            duel.screen
                .drawn_whole("/omniknight_shard_hammer_of_purity_target.vpcf"),
        );
    }
    expect(
        hit_whole > 0,
        Expected::contract(
            "Hammer of Purity strike effect renders whole on the target",
            true,
        ),
    );
    expect(
        (
            duel.screen.peak() > 0.05,
            duel.screen.heard("Hero_Omniknight.Attack") > 0,
        ),
        Expected::contract("Omniknight's swing is heard aloud", (true, true)),
    );
    expect(
        duel.screen.heard("Hero_Omniknight.HammerOfPurity.Target") > 0,
        Expected::contract("Hammer of Purity impact is heard on the target", true),
    );
}

#[test]
fn purification_is_seen_and_heard_on_whom_it_mends() {
    let mut duel = Duel::against(HeroId::OMNIKNIGHT, HeroId::AXE, [400, 0]);
    duel.cast("omniknight_purification", Aim::Own);
    let mut whole = 0;
    for _ in 0..35 {
        duel.ticks(1);
        whole = whole.max(duel.screen.drawn_whole("/omniknight_purification.vpcf"));
    }
    expect(
        whole > 0,
        Expected::contract("Purification burst renders whole on its target", true),
    );
    expect(
        (
            duel.screen.peak() > 0.05,
            duel.screen.heard("Hero_Omniknight.Purification") > 0,
        ),
        Expected::contract("Purification is heard aloud", (true, true)),
    );
}

#[test]
#[ignore = "red: GD-G15-042: Purification ropes with negative radius are clamped to zero width"]
fn purification_wall_of_light_stands_upright_with_width_on_every_rope() {
    let mut duel = Duel::against(HeroId::OMNIKNIGHT, HeroId::AXE, [400, 0]);
    duel.cast("omniknight_purification", Aim::Own);
    let mut whole = 0;
    let mut ropes_at_400ms: Vec<(String, f32, f32)> = Vec::new();
    let mut wall_upright_at_400ms = false;
    for _ in 0..35 {
        duel.ticks(1);
        whole = whole.max(duel.screen.drawn_whole("/omniknight_purification.vpcf"));
        if ropes_at_400ms.is_empty()
            && let Some(live) = duel.screen.presenter.client().live_effects().find(|fx| {
                fx.tree
                    .definition
                    .path
                    .ends_with("/omniknight_purification.vpcf")
            })
        {
            let mut sim =
                CpuParticleSim::new(Arc::clone(&live.tree.definition), live.start, &live.points);
            for step in 1..=24 {
                let target = GameTime::from_micros(live.start.at.micros() + step * 16_667);
                sim.advance(target, &live.points)
                    .expect("advance Purification sim");
            }
            sim.root().render(|batch| {
                let path = batch.system.definition().path.to_string();
                let mut rope_samples = Vec::new();
                for sample in batch.samples() {
                    if matches!(sample.primitive, Primitive::Rope { .. }) {
                        rope_samples.push(sample);
                    }
                }
                if rope_samples.is_empty() {
                    return;
                }
                let max_radius = rope_samples
                    .iter()
                    .map(|sample| sample.radius.abs())
                    .fold(0.0_f32, f32::max);
                let mut max_side_z = 0.0_f32;
                for pair in rope_samples.windows(2) {
                    let tangent = pair[1].position - pair[0].position;
                    let side = pair[0].normal.cross(tangent);
                    if let Some(unit) = side.try_normalize() {
                        max_side_z = max_side_z.max(unit.z.abs());
                    }
                }
                if path.ends_with("/omniknight_purification.vpcf") {
                    wall_upright_at_400ms = max_radius > 0.0 && max_side_z > 0.7;
                }
                ropes_at_400ms.push((path, max_radius, max_side_z));
            });
        }
    }
    expect(
        whole > 0,
        Expected::contract("Purification burst renders whole on its target", true),
    );
    expect(
        (
            duel.screen.peak() > 0.05,
            duel.screen.heard("Hero_Omniknight.Purification") > 0,
        ),
        Expected::contract("Purification is heard aloud", (true, true)),
    );
    let every_rope_has_width =
        !ropes_at_400ms.is_empty() && ropes_at_400ms.iter().all(|(_, width, _)| *width > 0.0);
    expect(
        (&ropes_at_400ms, every_rope_has_width, wall_upright_at_400ms),
        Expected::contract(
            "each Purification rope has width and the wall of light stands upright at 0.4 s",
            (&ropes_at_400ms, true, true),
        ),
    );
}
