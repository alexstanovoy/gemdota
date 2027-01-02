//! What Bristleback shows and sounds like.
use super::super::duel::{Aim, Duel};
use dotaoss_proto::{Cheat, HeroId};
use gemdota_engine::api::Action;
use gemdota_particles::CpIndex;
use gemdota_testkit::{Expected, expect};
use std::collections::BTreeSet;

#[test]
#[ignore = "red: GD-G03-012: Scepter Quill Spray barrage draws no conical sprays"]
fn each_spray_of_a_barrage_is_drawn_and_heard() {
    let mut duel = Duel::against(HeroId::BRISTLEBACK, HeroId::AXE, [350, -60]);
    duel.cheat(Cheat::ToggleUpgrade { scepter: true });
    duel.ticks(60);
    duel.screen.order(Action::Hold);
    duel.screen.forget();

    let expected_sprays = dotaoss_core::ability_data("bristleback_bristleback")
        .expect("Bristleback ability data")
        .value("activation_num_quill_sprays")
        .levels[0]
        .int() as usize;

    duel.cast("bristleback_bristleback", Aim::UnderFoe);
    let mut cones = BTreeSet::new();
    let mut aligned_cones = BTreeSet::new();
    let own = duel.own();

    for _ in 0..100 {
        duel.ticks(1);
        let facing_rad = f32::from(duel.read(own, |unit| unit.facing).brads())
            * std::f32::consts::TAU
            / 65_536.0;
        let (sin, cos) = facing_rad.sin_cos();
        let drawn_roots: BTreeSet<i64> = duel
            .screen
            .effects("bristleback_quill_spray_conical.vpcf")
            .into_iter()
            .filter(|effect| effect.draws.iter().map(|draw| draw.count).sum::<u32>() > 0)
            .map(|effect| effect.started_micros)
            .collect();
        for effect in duel.screen.presenter.client().live_effects() {
            let started = effect.start.at.micros();
            if effect
                .tree
                .definition
                .path
                .ends_with("bristleback_quill_spray_conical.vpcf")
                && drawn_roots.contains(&started)
            {
                cones.insert(started);
                let fwd = effect.points[CpIndex::ORIGIN].forward;
                let norm = fwd.x.hypot(fwd.y).max(1e-3);
                if (fwd.x * cos + fwd.y * sin) / norm > 0.98 {
                    aligned_cones.insert(started);
                }
            }
        }
    }

    let struck = duel.screen.heard("Hero_Bristleback.QuillSpray.Target");
    expect(
        (struck, duel.screen.peak() > 0.05),
        Expected::contract(
            "the barrage strikes all five times and is heard aloud",
            (expected_sprays, true),
        ),
    );
    expect(
        (cones.len(), aligned_cones.len()),
        Expected::contract(
            "one conical spray draws for each of the five sprays, each facing Bristleback's actual direction",
            (expected_sprays, expected_sprays),
        ),
    );
}

#[test]
#[ignore = "red: GD-G03-013: a hero struck by Quill Spray wears creep quills alongside hero quills"]
fn a_hero_struck_by_quills_wears_only_those_of_a_hero() {
    let mut duel = Duel::against(HeroId::BRISTLEBACK, HeroId::AXE, [350, -60]);
    duel.cast("bristleback_quill_spray", Aim::Nobody);

    let mut hero_quills = false;
    let mut creep_quills = false;
    for _ in 0..30 {
        duel.ticks(1);
        hero_quills |= duel.screen.drawn("bristleback_quill_spray_hit.vpcf") > 0;
        creep_quills |= duel.screen.drawn("bristleback_quill_spray_hit_creep.vpcf") > 0;
    }

    duel.expect_heard(&[
        ("Hero_Bristleback.QuillSpray.Cast", 1),
        ("Hero_Bristleback.QuillSpray.Target", 1),
    ]);
    expect(
        (hero_quills, creep_quills),
        Expected::contract(
            "the struck hero wears hero quills and not creep quills",
            (true, false),
        ),
    );
}

#[test]
#[ignore = "red: GD-G03-014: no Warpath glow or dust draws around Bristleback while Warpath lasts"]
fn warpath_is_drawn_about_him_while_it_lasts() {
    let mut duel = Duel::against(HeroId::BRISTLEBACK, HeroId::AXE, [350, -60]);
    duel.cast("bristleback_quill_spray", Aim::Nobody);

    let mut warpath = false;
    let mut dust = false;
    for _ in 0..45 {
        duel.ticks(1);
        warpath |= duel.screen.drawn("bristleback_warpath.vpcf") > 0;
        dust |= duel.screen.drawn("bristleback_warpath_dust.vpcf") > 0;
    }

    let wears = duel.read(duel.own(), |unit| {
        unit.effects.iter().any(|effect| {
            dotaoss_core::effect_def(effect.id)
                .is_some_and(|def| def.key == "modifier_bristleback_warpath")
        })
    });
    expect(
        wears,
        Expected::contract("Bristleback wears modifier_bristleback_warpath", true),
    );
    duel.expect_heard(&[("Hero_Bristleback.QuillSpray.Cast", 1)]);
    expect(
        (warpath, dust),
        Expected::contract(
            "both Warpath flames and dust draw around Bristleback",
            (true, true),
        ),
    );
}
