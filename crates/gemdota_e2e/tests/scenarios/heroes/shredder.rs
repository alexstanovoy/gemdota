//! What Timbersaw shows and sounds like.
use super::super::duel::{Aim, Duel};
use dotaoss_proto::{AbilityId, Cheat, HeroId, Vec2};
use gemdota_particles::{CpIndex, CpuParticleSim, GameTime, SystemInstance};
use gemdota_testkit::{Expected, expect};
use std::collections::BTreeSet;

fn against_pudge(away: i32) -> Duel {
    Duel::against(HeroId::SHREDDER, HeroId::PUDGE, [away, 0])
}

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

fn stem(path: &str) -> String {
    let file = path.rsplit('/').next().unwrap_or(path);
    file.split('.').next().unwrap_or(file).to_owned()
}

fn collect_parts(system: &SystemInstance, middle: [f32; 3], parts: &mut Vec<(String, usize, f32)>) {
    let particles = system.particles();
    let count = particles.len();
    let away = if count == 0 {
        0.0
    } else {
        let sum: f32 = particles
            .pos()
            .iter()
            .map(|pos| {
                let dx = pos.x - middle[0];
                let dy = pos.y - middle[1];
                (dx * dx + dy * dy).sqrt()
            })
            .sum();
        sum / count as f32
    };
    parts.push((stem(&system.definition().path), count, away));
    for child in system.children() {
        collect_parts(child, middle, parts);
    }
}

#[test]
#[ignore = "red: GD-G19-007: Timber Chain is silent as it catches a tree, pulls, and strikes"]
fn timber_chain_is_heard_to_catch_to_pull_and_to_strike() {
    let mut duel = against_pudge(400);
    let own = duel.read(duel.own(), |unit| unit.pos);
    duel.cheat(Cheat::PlantTree {
        at: own + Vec2::from_ints(900, 0),
    });
    duel.ticks(10);
    duel.screen.forget();
    duel.cast("shredder_timber_chain", Aim::Ground([900, 0]));
    let mut tree = 0;
    for _ in 0..45 {
        duel.ticks(1);
        tree = tree.max(exact_drawn(&duel, "shredder_timber_chain_tree"));
    }
    expect(
        (tree > 0, duel.screen.peak() > 0.05),
        Expected::contract("Timber Chain catches the tree aloud", (true, true)),
    );
    let sounds = [
        "Hero_Shredder.TimberChain.Cast",
        "Hero_Shredder.TimberChain.Impact",
        "Hero_Shredder.TimberChain.Retract",
        "Hero_Shredder.TimberChain.Damage",
    ];
    let missing: Vec<&str> = sounds
        .into_iter()
        .filter(|event| duel.screen.heard(event) == 0)
        .collect();
    expect(
        missing,
        Expected::contract("all Timber Chain sounds are heard", Vec::<&str>::new()),
    );
}

#[test]
#[ignore = "red: GD-G19-009: a second Chakram flies home before the saw is called back"]
fn no_chakram_flies_home_before_it_is_called_back() {
    let mut duel = against_pudge(600);
    duel.cast("shredder_chakram", Aim::Ground([700, 0]));
    let (mut stay, mut returned) = (0, 0);
    for _ in 0..90 {
        duel.ticks(1);
        stay = stay.max(exact_drawn(&duel, "shredder_chakram_stay"));
        returned = returned.max(exact_drawn(&duel, "shredder_chakram_return"));
    }
    duel.expect_heard(&[
        ("Hero_Shredder.Chakram", 1),
        ("Hero_Shredder.Chakram.Return", 0),
    ]);
    expect(
        stay > 0,
        Expected::contract("the parked saw is drawn", true),
    );
    expect(
        returned,
        Expected::contract("no return saw is drawn before Return Chakram", 0),
    );
}

#[test]
#[ignore = "red: GD-G19-010: the ring of a parked Chakram burns on after the saw returns"]
fn a_chakram_that_was_called_back_leaves_nothing_on_the_ground() {
    let mut duel = against_pudge(600);
    duel.cast("shredder_chakram", Aim::Ground([500, 300]));
    let mut parked = 0;
    for _ in 0..75 {
        duel.ticks(1);
        parked = parked.max(exact_drawn(&duel, "shredder_chakram_stay"));
    }
    duel.cast("shredder_return_chakram", Aim::Nobody);
    duel.ticks(75);
    duel.expect_heard(&[
        ("Hero_Shredder.Chakram", 1),
        ("Hero_Shredder.Chakram.Return", 1),
    ]);
    let has_chakram = duel.read(duel.own(), |own| {
        own.abilities
            .iter()
            .any(|held| held.id == AbilityId::from_key("shredder_chakram").expect("chakram"))
    });
    expect(
        (parked > 0, has_chakram),
        Expected::contract("the saw was parked and has returned home", (true, true)),
    );
    let mut lingering = 0;
    for _ in 0..30 {
        duel.ticks(1);
        lingering = lingering.max(exact_drawn(&duel, "shredder_chakram_stay"));
    }
    expect(
        lingering,
        Expected::contract("no parked ring remains after Chakram returns", 0),
    );
}

#[test]
#[ignore = "red: GD-G19-011: Chakram is not drawn while flying out to its destination"]
fn a_chakram_is_seen_to_fly_to_where_it_parks() {
    let mut duel = against_pudge(600);
    duel.cast("shredder_chakram", Aim::Ground([1100, 0]));
    let mut flight = 0;
    for _ in 0..45 {
        duel.ticks(1);
        flight = flight.max(exact_drawn(&duel, "shredder_chakram"));
    }
    duel.expect_heard(&[("Hero_Shredder.Chakram.Cast", 1)]);
    expect(
        flight > 0,
        Expected::contract("the Chakram is drawn while flying out", true),
    );
}

#[test]
fn the_bomb_of_timbersaw_counts_down_over_him() {
    let mut duel = against_pudge(700);
    duel.cheat(Cheat::ToggleUpgrade { scepter: true });
    duel.ticks(30);
    duel.screen.forget();
    duel.cast("shredder_reactive_armor", Aim::Nobody);
    let mut explode = 0;
    let mut digits = BTreeSet::new();
    let mut has_digit_count = false;
    for _ in 0..270 {
        duel.ticks(1);
        explode = explode.max(exact_drawn(&duel, "shredder_scepter_explode"));
        for fx in duel.screen.effects("shredder_scepter_timer.vpcf") {
            if fx.draws.iter().any(|draw| draw.count > 0) {
                let value = fx.points[1][1].round() as i32;
                if value > 0 {
                    digits.insert(value);
                }
                if fx.points[2][0] >= 1.0 {
                    has_digit_count = true;
                }
            }
        }
    }
    duel.expect_heard(&[("Hero_Shredder.Armor.Cast", 1)]);
    expect(
        (explode > 0, has_digit_count, digits.len() >= 5),
        Expected::contract(
            "the Scepter countdown draws its digits down to the explosion",
            (true, true, true),
        ),
    );
}

#[test]
#[ignore = "red: GD-G19-043: Reactive Armor gains its layers in silence"]
fn reactive_armor_is_heard_to_gain_a_layer() {
    let mut duel = against_pudge(700);
    let own = duel.read(duel.own(), |unit| unit.pos);
    duel.cheat(Cheat::CreateCreeps {
        enemy: true,
        at: own + Vec2::from_ints(120, 60),
    });
    let mut hit = 0;
    for _ in 0..90 {
        duel.ticks(1);
        hit = hit.max(exact_drawn(&duel, "shredder_reactive_hit"));
    }
    expect(
        (hit > 0, duel.screen.peak() > 0.05),
        Expected::contract("creeps strike Timbersaw aloud", (true, true)),
    );
    expect(
        duel.screen.heard("Hero_Shredder.ReactiveArmor") > 0,
        Expected::contract("gaining a Reactive Armor layer is heard", true),
    );
}

#[test]
#[ignore = "red: GD-G20-019: the smoke and glow of Lil' Shredder spawn at the map origin instead of Mortimer's vents"]
fn lil_shredder_smokes_from_the_vents_of_mortimer() {
    let mut duel = Duel::against(HeroId::SNAPFIRE, HeroId::AXE, [500, 0]);
    duel.cast("snapfire_lil_shredder", Aim::Nobody);
    let mut seen = false;
    for _ in 0..30 {
        duel.ticks(1);
        if duel.screen.drawn("hero_snapfire_shells_buff") > 0 {
            seen = true;
            break;
        }
    }
    duel.ticks(13);
    expect(seen, Expected::contract("the buff is drawn", true));
    duel.expect_heard(&[("Hero_Snapfire.ExplosiveShells.Cast", 1)]);
    let first = CpIndex::new(0).expect("the first point");
    let mut parts = Vec::new();
    for effect in duel
        .screen
        .presenter
        .client()
        .live_effects()
        .filter(|effect| stem(&effect.tree.definition.path) == "hero_snapfire_shells_buff")
    {
        let mut replay =
            CpuParticleSim::new(effect.tree.definition.clone(), effect.start, &effect.points);
        for frame in 1..=13 {
            let to = GameTime(effect.start.at.micros() + frame * 33_333);
            replay.advance(to, &effect.points).expect("time goes on");
        }
        collect_parts(
            replay.root(),
            effect.points[first].pos.to_array(),
            &mut parts,
        );
    }
    let lost: Vec<_> = parts
        .into_iter()
        .filter(|(_, count, away)| *count > 0 && *away > 300.0)
        .collect();
    expect(
        lost,
        Expected::contract(
            "all Lil' Shredder vent effects stay near Snapfire",
            Vec::new(),
        ),
    );
}
