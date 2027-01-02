//! What Io and Will-O-Wisp show and sound like.
use super::super::duel::{Aim, Duel};
use dotaoss_proto::{Cheat, ControlKind, HeroId, ModifierTicks, Target, Vec2};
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

fn drawn_places_of(duel: &Duel, system: &str) -> Vec<[f32; 2]> {
    let suffix = format!("/{system}.vpcf");
    duel.screen
        .presenter
        .effect_snapshots()
        .into_iter()
        .filter(|effect| effect.root.ends_with(&suffix))
        .filter(|effect| effect.draws.iter().any(|draw| draw.count > 0))
        .map(|effect| [effect.points[0][0], effect.points[0][1]])
        .collect()
}

#[test]
#[ignore = "red: GD-G10-019: Will-O-Wisp dazzling light sits on Keeper instead of lighting the orb where it was sent"]
fn a_will_o_wisp_shines_where_it_was_sent() {
    let mut duel = Duel::alone(HeroId::KEEPER_OF_THE_LIGHT);
    duel.give("item_ultimate_scepter");
    duel.cheat(Cheat::MaxAbilities);
    duel.ticks(20);
    duel.screen.forget();
    let sent = duel.read(duel.own(), |unit| unit.pos) + Vec2::from_ints(500, 0);
    let [sent_x, sent_y] = [sent.x.to_int() as f32, sent.y.to_int() as f32];
    duel.cast("keeper_of_the_light_will_o_wisp", Aim::Ground([500, 0]));
    let mut places = Vec::new();
    let mut orb_light_drawn = 0u32;
    for tick in 1..=90 {
        duel.ticks(1);
        if matches!(tick, 10 | 40 | 60 | 90) {
            places.extend(drawn_places_of(&duel, "keeper_dazzling"));
        }
        for effect in duel.screen.effects("keeper_dazzling.vpcf") {
            let [dx, dy] = [effect.points[0][0] - sent_x, effect.points[0][1] - sent_y];
            if (dx * dx + dy * dy).sqrt() < 50.0 {
                let count: u32 = effect.draws.iter().map(|draw| draw.count).sum();
                orb_light_drawn = orb_light_drawn.max(count);
            }
        }
    }
    duel.expect_heard(&[("Hero_KeeperOfTheLight.Wisp.Spawn", 1)]);
    let all_at_sent = !places.is_empty()
        && places.iter().all(|[x, y]| {
            let (dx, dy) = (x - sent_x, y - sent_y);
            (dx * dx + dy * dy).sqrt() < 50.0
        });
    expect(
        (
            !places.is_empty(),
            all_at_sent,
            orb_light_drawn > 0,
            places.first().copied(),
            [sent_x, sent_y],
        ),
        Expected::contract(
            "Will-O-Wisp draws its dazzling light around the orb where it was sent rather than on Keeper",
            (true, true, true, places.first().copied(), [sent_x, sent_y]),
        ),
    );
}

#[test]
#[ignore = "red: GD-G25-024: stunned Io draws no wisp_stunned flicker effect"]
fn io_flickers_while_it_is_stunned() {
    let mut duel = Duel::alone(HeroId::WISP);
    duel.ticks(20);
    duel.screen.forget();
    let target = Target::Unit(duel.own());
    duel.cheat(Cheat::Control {
        target,
        control: ControlKind::Stun,
        ticks: ModifierTicks::new(60).expect("two seconds"),
    });
    let (mut stunned, mut flicker) = (0u32, 0u32);
    for _ in 0..40 {
        duel.ticks(1);
        stunned = stunned.max(exact_drawn(&duel, "generic_stunned"));
        flicker = flicker.max(exact_drawn(&duel, "wisp_stunned"));
    }
    expect(
        (stunned > 0, duel.screen.peak() > 1e-3),
        Expected::contract(
            "Io is stunned with generic_stunned while its hum continues",
            (true, true),
        ),
    );
    expect(
        flicker > 0,
        Expected::contract("stunned Io draws wisp_stunned", true),
    );
}
