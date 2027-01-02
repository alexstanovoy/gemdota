//! What Tiny shows and sounds like.
use super::super::duel::{Aim, Duel};
use dotaoss_proto::{Cheat, ControlKind, HeroId, ModifierTicks, Target, Vec2};
use gemdota_engine::api::Action;
use gemdota_testkit::{Expected, expect};
use std::collections::BTreeSet;

fn upgraded_against_axe(away: i32) -> Duel {
    let mut duel = Duel::against(HeroId::TINY, HeroId::AXE, [away, 0]);
    duel.cheat(Cheat::ToggleUpgrade { scepter: true });
    duel.ticks(4);
    duel.cheat(Cheat::ToggleUpgrade { scepter: false });
    duel.ticks(4);
    duel.cheat(Cheat::MaxAbilities);
    duel.ticks(20);
    duel.screen.order(Action::Stop);
    duel.cheat(Cheat::Control {
        target: Target::None,
        control: ControlKind::Disarm,
        ticks: ModifierTicks::new(3000).expect("within bounds"),
    });
    duel.ticks(4);
    duel.screen.forget();
    duel
}

fn exact_drawn(duel: &Duel, system: &str) -> (u32, [f32; 3]) {
    let suffix = format!("/{system}.vpcf");
    duel.screen
        .presenter
        .effect_snapshots()
        .into_iter()
        .filter(|effect| effect.root.ends_with(&suffix))
        .map(|effect| {
            let count: u32 = effect.draws.iter().map(|draw| draw.count).sum();
            (count, effect.points[0])
        })
        .max_by_key(|(count, _)| *count)
        .unwrap_or_default()
}

fn distance(point: [f32; 3], target: Vec2) -> f32 {
    let dx = point[0] - target.x.to_f32();
    let dy = point[1] - target.y.to_f32();
    (dx * dx + dy * dy).sqrt()
}

#[test]
#[ignore = "red: GD-G22-007: Avalanche draws no rolling rocks"]
fn avalanche_shows_its_rocks() {
    let mut duel = upgraded_against_axe(450);
    duel.cast("tiny_avalanche", Aim::UnderFoe);
    let (mut stun, mut rocks) = (0, 0);
    for _ in 0..56 {
        duel.ticks(1);
        stun = stun.max(exact_drawn(&duel, "generic_stunned").0);
        rocks = rocks.max(exact_drawn(&duel, "tiny_avalanche_projectile_lvl4").0);
    }
    duel.expect_heard(&[("Ability.Avalanche", 1)]);
    expect(
        stun > 0,
        Expected::contract("Avalanche stuns the foe", true),
    );
    expect(
        rocks > 0,
        Expected::contract("Avalanche draws its rolling rocks", true),
    );
}

#[test]
#[ignore = "red: GD-G22-016: only the first tree of a Tree Volley is seen in flight"]
fn each_tree_of_a_volley_flies() {
    let mut duel = upgraded_against_axe(450);
    let own = duel.read(duel.own(), |unit| unit.pos);
    for dx in [-120, 0, 120] {
        duel.cheat(Cheat::PlantTree {
            at: own + Vec2::from_ints(dx, 200),
        });
        duel.ticks(2);
    }
    duel.screen.forget();
    duel.cast("tiny_tree_channel", Aim::UnderFoe);
    let mut flown = BTreeSet::new();
    for _ in 0..90 {
        duel.ticks(1);
        for fx in duel.screen.effects("tiny_tree_channel_projectile") {
            if fx.draws.iter().any(|draw| draw.count > 0) {
                flown.insert(fx.started_micros);
            }
        }
    }
    let hits = duel.screen.heard("Hero_Tiny.TreeChannel.Target");
    expect(
        (duel.screen.peak() > 0.05, hits, hits > 1),
        Expected::contract("multiple trees hit aloud", (true, hits, true)),
    );
    expect(
        (flown.len(), hits, flown.len() >= hits),
        Expected::contract(
            "at least as many trees fly in sight as hit the target",
            (flown.len(), hits, true),
        ),
    );
}

#[test]
#[ignore = "red: GD-G22-033: Tree Volley trees launch from Tiny instead of where they stood"]
fn trees_of_a_volley_fly_from_where_they_stood() {
    let mut duel = upgraded_against_axe(450);
    let own = duel.read(duel.own(), |unit| unit.pos);
    duel.cheat(Cheat::PlantTree {
        at: own + Vec2::from_ints(0, 400),
    });
    duel.ticks(4);
    duel.screen.forget();
    duel.cast("tiny_tree_channel", Aim::UnderFoe);
    let mut best = (0u32, [0.0f32; 3]);
    for _ in 0..30 {
        duel.ticks(1);
        let current = exact_drawn(&duel, "tiny_tree_channel_projectile");
        if current.0 > best.0 {
            best = current;
        }
    }
    expect(
        (
            duel.screen.heard("Hero_Tiny.TreeChannel.Target") > 0,
            duel.screen.peak() > 0.05,
            best.0 > 0,
        ),
        Expected::contract("a volley tree flies and hits aloud", (true, true, true)),
    );
    let off = distance(best.1, own);
    expect(
        (off, off > 150.0),
        Expected::contract(
            "the launched tree starts from where it stood rather than on Tiny",
            (off, true),
        ),
    );
}

#[test]
#[ignore = "red: GD-G22-029: a thrown tree is neither seen in flight nor heard to hit"]
fn thrown_tree_flies_and_is_heard_to_hit() {
    let mut duel = upgraded_against_axe(500);
    let own = duel.read(duel.own(), |unit| unit.pos);
    duel.cheat(Cheat::PlantTree {
        at: own + Vec2::from_ints(0, -150),
    });
    duel.ticks(4);
    duel.cast("tiny_tree_grab", Aim::Ground([0, -150]));
    duel.ticks(40);
    let foe = duel.foe.expect("a foe");
    let unhurt = duel.read(foe, |unit| unit.hp);
    duel.screen.forget();
    duel.cast("tiny_toss_tree", Aim::Foe);
    let mut flight = 0;
    for _ in 0..48 {
        duel.ticks(1);
        flight = flight.max(exact_drawn(&duel, "tiny_tree_proj").0);
    }
    duel.expect_heard(&[("Hero_Tiny.Tree.Throw", 1)]);
    let hurt = unhurt - duel.read(foe, |unit| unit.hp);
    expect(
        hurt > 0,
        Expected::contract("the thrown tree hits the foe", true),
    );
    let crack = duel.screen.heard("Hero_Tiny.Tree.Target");
    expect(
        (flight > 0, crack > 0),
        Expected::contract(
            "the thrown tree is drawn in flight and heard to hit",
            (true, true),
        ),
    );
}
