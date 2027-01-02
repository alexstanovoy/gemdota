//! What Centaur Warrunner shows and sounds like.
use super::super::duel::{Aim, Duel};
use dotaoss_proto::{Cheat, HeroId, Vec2};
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

#[test]
fn a_hoof_stomp_breaks_the_ground_and_is_heard() {
    let mut duel = Duel::alone(HeroId::CENTAUR);
    duel.ticks(30);
    duel.screen.forget();

    duel.cast("centaur_hoof_stomp", Aim::Nobody);
    let mut stomp = 0;
    for _ in 0..25 {
        duel.ticks(1);
        stomp = stomp.max(duel.screen.drawn("centaur_warstomp"));
    }

    expect(
        (stomp, stomp > 50),
        Expected::contract("Hoof Stomp draws broken ground", (stomp, true)),
    );
    duel.expect_heard(&[("Hero_Centaur.HoofStomp", 1)]);
}

#[test]
#[ignore = "red: GD-G04-019: Work Horse spawns no cart unit and plays no harnessing sound"]
fn a_work_horse_is_harnessed_to_a_cart_and_heard() {
    let mut duel = Duel::alone(HeroId::CENTAUR);
    for scepter in [true, false] {
        duel.cheat(Cheat::ToggleUpgrade { scepter });
    }
    let friend = duel.summon(HeroId::LINA, false, [-200, 100]);
    duel.friend = Some(friend);
    duel.ticks(30);
    duel.screen.forget();

    let lina_start = duel.read(friend, |unit| unit.pos);
    duel.cast("centaur_work_horse", Aim::Nobody);
    let mut rush = 0;
    let mut dust = 0;
    for _ in 0..30 {
        duel.ticks(1);
        rush = rush.max(duel.screen.drawn("centaur_stampede.vpcf"));
        dust = dust.max(duel.screen.drawn("centaur_scepter_mount_spawn"));
    }

    let own = duel.own();
    let heading_of = |duel: &Duel| {
        let rad = f32::from(duel.read(own, |unit| unit.facing).brads()) * std::f32::consts::TAU
            / 65_536.0;
        let (sin, cos) = rad.sin_cos();
        (cos, sin)
    };
    let trails_behind = |centaur: Vec2, fwd: (f32, f32), rider: Vec2| {
        let dx = rider.x.to_f32() - centaur.x.to_f32();
        let dy = rider.y.to_f32() - centaur.y.to_f32();
        let dist = dx.hypot(dy);
        (120.0..=300.0).contains(&dist) && (dx * fwd.0 + dy * fwd.1) / dist < -0.7
    };

    duel.cast("centaur_mount", Aim::Friend);
    duel.ticks(10);
    let move_east = duel.read(own, |unit| unit.pos) + Vec2::from_ints(400, 0);
    duel.screen.order(Action::Move(move_east));
    for _ in 0..35 {
        duel.ticks(1);
        dust = dust.max(duel.screen.drawn("centaur_scepter_mount_spawn"));
    }
    let centaur_a = duel.read(own, |unit| unit.pos);
    let heading_a = heading_of(&duel);
    let lina_a = duel.read(friend, |unit| unit.pos);

    let move_north = centaur_a + Vec2::from_ints(0, 400);
    duel.screen.order(Action::Move(move_north));
    for _ in 0..45 {
        duel.ticks(1);
        dust = dust.max(duel.screen.drawn("centaur_scepter_mount_spawn"));
    }
    let centaur_b = duel.read(own, |unit| unit.pos);
    let heading_b = heading_of(&duel);
    let lina_b = duel.read(friend, |unit| unit.pos);

    expect(
        (rush, rush > 0),
        Expected::contract("Work Horse starts the Stampede rush", (rush, true)),
    );
    let carts = duel
        .units(|unit| {
            unit.template
                .and_then(|template| template.key())
                .filter(|key| key.contains("cart"))
        })
        .len();
    let lina_moved = (lina_b.x.to_f32() - lina_start.x.to_f32())
        .hypot(lina_b.y.to_f32() - lina_start.y.to_f32())
        > 100.0;
    let centaur_turned = heading_a.0 * heading_b.0 + heading_a.1 * heading_b.1 < 0.2;
    let follows_turn =
        trails_behind(centaur_a, heading_a, lina_a) && trails_behind(centaur_b, heading_b, lina_b);
    let heard = duel.screen.heard("Hero_Centaur.Stampede.Movement");
    expect(
        (
            carts > 0,
            dust > 0,
            heard > 0,
            duel.screen.peak() > 0.05,
            lina_moved && centaur_turned && follows_turn,
        ),
        Expected::contract(
            "a cart unit spawns with mount dust, Stampede sound plays, and the mounted ally trails behind Centaur as he turns",
            (true, true, true, true, true),
        ),
    );
}

#[test]
#[ignore = "red: GD-G04-020: Stampede plays hooves and cast burst for Centaur alone instead of every runner"]
fn a_stampede_is_heard_from_everyone_who_runs() {
    let mut duel = Duel::alone(HeroId::CENTAUR);
    let friend = duel.summon(HeroId::LINA, false, [-200, 100]);
    duel.friend = Some(friend);
    duel.ticks(30);
    duel.screen.forget();

    let centaur_pos = duel.read(duel.own(), |unit| unit.pos);
    let lina_pos = duel.read(friend, |unit| unit.pos);
    duel.cast("centaur_stampede", Aim::Nobody);

    let mut max_runners = 0;
    let mut burst_on_centaur = false;
    let mut burst_on_lina = false;
    for _ in 0..25 {
        duel.ticks(1);
        let runners = duel
            .screen
            .effects("centaur_stampede.vpcf")
            .iter()
            .filter(|effect| effect_drawn(effect) > 0)
            .count();
        max_runners = max_runners.max(runners);
        for effect in duel.screen.effects("centaur_stampede_cast") {
            if effect_drawn(&effect) > 0 {
                if distance(effect.points[0], centaur_pos) < 120.0 {
                    burst_on_centaur = true;
                }
                if distance(effect.points[0], lina_pos) < 120.0 {
                    burst_on_lina = true;
                }
            }
        }
    }

    expect(
        max_runners,
        Expected::contract("both Centaur and Lina draw Stampede", 2),
    );
    duel.expect_heard(&[("Hero_Centaur.Stampede.Movement", 2)]);
    expect(
        (burst_on_centaur, burst_on_lina),
        Expected::contract(
            "centaur_stampede_cast bursts under both Centaur and Lina",
            (true, true),
        ),
    );
}
