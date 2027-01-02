//! What Nature's Prophet shows and sounds like.
use super::super::duel::{Aim, Duel};
use dotaoss_proto::{Cheat, ControlKind, HeroId, ModifierTicks, Target, Vec2};
use gemdota_engine::api::Action;
use gemdota_present::capture::EffectSnapshot;
use gemdota_testkit::{Expected, expect};

fn effect_drawn(effect: &EffectSnapshot) -> u32 {
    effect.draws.iter().map(|draw| draw.count).sum()
}

fn distance(point: [f32; 3], target: Vec2) -> f32 {
    let [x, y] = [target.x, target.y].map(|coord| coord.to_f32());
    (point[0] - x).hypot(point[1] - y)
}

fn against_still_axe(away: [i32; 2]) -> Duel {
    let mut duel = Duel::alone(HeroId::FURION);
    let foe = duel.summon(HeroId::AXE, true, away);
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
    duel
}

#[test]
#[ignore = "red: GD-G08-002a: Teleportation draws no destination cage at the target location during wind-up"]
fn furion_teleportation_grows_where_he_is_to_arrive() {
    let mut duel = Duel::alone(HeroId::FURION);
    duel.ticks(30);
    duel.screen.forget();
    let own = duel.own();
    let there = duel.read(own, |unit| unit.pos) + Vec2::from_ints(300, -300);

    duel.cast("furion_teleportation", Aim::Ground([300, -300]));
    duel.ticks(45);

    expect(
        (
            duel.screen.heard("Hero_Furion.Teleport_Grow") >= 1,
            duel.screen.drawn("furion_teleport.vpcf") > 0,
            duel.screen.peak() > 0.05,
        ),
        Expected::contract(
            "Teleportation draws the caster cage and plays Teleport_Grow",
            (true, true, true),
        ),
    );
    let places: Vec<[f32; 3]> = duel
        .screen
        .effects("furion_teleport_end_team")
        .into_iter()
        .filter(|effect| effect_drawn(effect) > 0)
        .map(|effect| effect.points[1])
        .collect();
    let arrived_there = places.iter().any(|at| distance(*at, there) < 32.0);
    expect(
        (places.len(), arrived_there),
        Expected::contract(
            "a destination cage draws within 32 units of the Teleportation aim",
            (places.len(), true),
        ),
    );
}

#[test]
#[ignore = "red: GD-G08-002b: a second Teleportation draws its far cage at the first cast's destination instead of the second"]
fn furion_second_teleportation_does_not_grow_where_the_first_did() {
    let mut duel = Duel::alone(HeroId::FURION);
    duel.ticks(30);
    duel.screen.forget();
    let own = duel.own();
    let origin = duel.read(own, |unit| unit.pos);
    let second = origin + Vec2::from_ints(-200, 100);

    duel.cast("furion_teleportation", Aim::Ground([300, -300]));
    duel.ticks(150);
    duel.screen.forget();

    let current = duel.read(own, |unit| unit.pos);
    let delta = [
        (second.x - current.x).to_int(),
        (second.y - current.y).to_int(),
    ];
    duel.cast("furion_teleportation", Aim::Ground(delta));
    duel.ticks(45);

    expect(
        (
            duel.screen.heard("Hero_Furion.Teleport_Grow") >= 1,
            duel.screen.peak() > 0.05,
        ),
        Expected::contract("the second Teleportation plays Teleport_Grow", (true, true)),
    );
    let places: Vec<[f32; 3]> = duel
        .screen
        .effects("furion_teleport_end_team")
        .into_iter()
        .filter(|effect| effect_drawn(effect) > 0)
        .map(|effect| effect.points[1])
        .collect();
    let all_at_second = !places.is_empty() && places.iter().all(|at| distance(*at, second) < 32.0);
    expect(
        (&places, all_at_second),
        Expected::contract(
            "the second Teleportation draws its far cage only at the second aim",
            (&places, true),
        ),
    );
}

#[test]
fn furion_grows_and_strikes_seen_and_heard() {
    let mut duel = against_still_axe([400, 0]);
    duel.cast("furion_sprout", Aim::Foe);
    let mut sprout = 0;
    for _ in 0..25 {
        duel.ticks(1);
        sprout = sprout.max(duel.screen.drawn("furion_sprout"));
    }

    duel.cast("furion_force_of_nature", Aim::UnderFoe);
    let mut treant = false;
    for _ in 0..40 {
        duel.ticks(1);
        let found = !duel
            .units(|unit| {
                unit.template
                    .and_then(|template| template.key())
                    .filter(|key| key.contains("furion_treant"))
            })
            .is_empty();
        treant |= found;
    }

    duel.cast("furion_wrath_of_nature", Aim::Foe);
    let mut wrath = 0;
    for _ in 0..45 {
        duel.ticks(1);
        wrath = wrath.max(duel.screen.drawn("furion_wrath_of_nature.vpcf"));
    }

    expect(
        (sprout > 0, treant, wrath > 0),
        Expected::contract(
            "Sprout draws, Force of Nature spawns a treant, and Wrath of Nature draws",
            (true, true, true),
        ),
    );
    duel.expect_heard(&[
        ("Hero_Furion.Sprout", 1),
        ("Hero_Furion.ForceOfNature", 1),
        ("Hero_Furion.WrathOfNature_Cast", 1),
    ]);
}

#[test]
#[ignore = "red: GD-G08-035: unit-targeted Sprout draws its blossoms at the caster instead of at the target"]
fn furion_sprout_blossoms_where_its_trees_grow() {
    let mut duel = against_still_axe([400, 0]);
    let foe_pos = duel.read(duel.foe.expect("a foe"), |unit| unit.pos);

    duel.cast("furion_sprout", Aim::Foe);
    let mut first_gap = None;
    for _ in 0..25 {
        duel.ticks(1);
        if first_gap.is_none() {
            first_gap = duel
                .screen
                .effects("furion_sprout.vpcf")
                .into_iter()
                .find(|effect| effect_drawn(effect) > 0)
                .map(|effect| distance(effect.points[0], foe_pos));
        }
    }

    duel.expect_heard(&[("Hero_Furion.Sprout", 1)]);
    let gap = first_gap.expect("furion_sprout.vpcf drew");
    expect(
        (gap, gap < 100.0),
        Expected::contract(
            "Sprout blossoms open within 100 units of the target",
            (gap, true),
        ),
    );
}

#[test]
#[ignore = "red: GD-G08-036: Wrath of Nature starts its first bolt at the caster instead of at the first foe"]
fn furion_wrath_begins_at_its_first_foe() {
    let mut duel = against_still_axe([400, 0]);
    let foe_pos = duel.read(duel.foe.expect("a foe"), |unit| unit.pos);

    duel.cast("furion_wrath_of_nature", Aim::Foe);
    let mut first_gap = None;
    for _ in 0..40 {
        duel.ticks(1);
        if first_gap.is_none() {
            first_gap = duel
                .screen
                .effects("furion_wrath_of_nature.vpcf")
                .into_iter()
                .find(|effect| effect_drawn(effect) > 0)
                .map(|effect| distance(effect.points[0], foe_pos));
        }
    }

    duel.expect_heard(&[("Hero_Furion.WrathOfNature_Cast", 1)]);
    let gap = first_gap.expect("furion_wrath_of_nature.vpcf drew");
    expect(
        (gap, gap < 150.0),
        Expected::contract(
            "Wrath of Nature starts its first bolt within 150 units of the first foe",
            (gap, true),
        ),
    );
}
