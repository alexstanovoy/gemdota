//! The ring around a hero that shows how far what is being aimed reaches.
use super::live::Player;
use gemdota2_assets::dota_7029_constants::CAST_RANGE_PARTICLE;
use gemdota2_client::effects::LiveEffect;
use gemdota2_particles::CpuParticleSim;
use gemdota2_testkit::{Expected, expect};

fn rings(player: &Player) -> Vec<&LiveEffect> {
    let effects = player.ear.client.live_effects();
    effects
        .filter(|effect| effect.template == Some(CAST_RANGE_PARTICLE))
        .collect()
}

#[test]
fn a_ring_goes_with_its_aim_at_once_also_while_the_game_stands_still() {
    let mut player = Player::with(&["dagon"]);
    let count = |player: &mut Player, code: &str| {
        player.key(code, false);
        (rings(player).len(), player.ear.tick())
    };
    let aimed = count(&mut player, "KeyX").0 + count(&mut player, "KeyZ").0;
    let called_off = count(&mut player, "Escape").0;
    let again = count(&mut player, "KeyZ").0;
    player.key("F9", false);
    player.ear.frames(10);
    let (held, before) = (rings(&player).len(), player.ear.tick());
    player.ear.frames(10);
    let (gone, after) = count(&mut player, "Escape");
    expect(
        ([aimed, called_off, again, held, gone], before == after),
        Expected::owner(
            "one while something is aimed and none on the next picture, whether time goes on or not",
            ([1, 0, 1, 1, 0], true),
        ),
    );
}

#[test]
fn a_ring_lies_on_the_ground_all_the_way_around() {
    let mut player = Player::with(&["blink"]);
    player.key("KeyZ", false);
    let ring = rings(&player)[0];
    let definition = std::sync::Arc::clone(&ring.tree.definition);
    let mut sim = CpuParticleSim::new(definition, ring.start, &ring.points);
    let terrain = player.ear.client.terrain();
    let raw = |v: f32| dotaoss_proto::Fixed {
        raw: (v * 65536.0) as i32,
    };
    let mut worst = Vec::new();
    for tick in 1..=3 {
        let at = ring.start.at.micros() + tick * 33_333;
        let at = gemdota2_particles::GameTime::from_micros(at);
        sim.advance(at, &ring.points).expect("a step of the ring");
        let mut off = 0_f32;
        sim.root().render(|batch| {
            // The system below the line darkens the ground with one flat sprite.
            let line = batch.samples().filter(|_| batch.particles.len() > 1);
            for sample in line {
                let [x, y, z] = sample.position.to_array();
                let ground = dotaoss_proto::Vec2 {
                    x: raw(x),
                    y: raw(y),
                };
                let ground = terrain.height_at(ground).raw as f32 / 65536.0;
                // Stock holds the line 24 units over the ground.
                off = off.max((z - ground - 24.0).abs());
            }
        });
        worst.push(off < 1.0);
    }
    expect(
        worst,
        Expected::owner("on the ground from its first picture on", vec![true; 3]),
    );
}
