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

/// The height that all of these are within a unit of. None if they are not at one height, or none.
fn height_of_all(mut heights: impl Iterator<Item = f32>) -> Option<i32> {
    let first = heights.next()?.round();
    heights
        .all(|height| (height - first).abs() < 1.0)
        .then_some(first as i32)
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
    let mut seen = Vec::new();
    for tick in 1..=3 {
        let at = ring.start.at.micros() + tick * 33_333;
        let at = gemdota2_particles::GameTime::from_micros(at);
        sim.advance(at, &ring.points).expect("a step of the ring");
        let mut lines = Vec::new();
        sim.root().render(|batch| {
            let heights = batch.samples().map(|sample| {
                let [x, y, z] = sample.position.to_array();
                let ground = dotaoss_proto::Vec2 {
                    x: raw(x),
                    y: raw(y),
                };
                let ground = terrain.height_at(ground).raw as f32 / 65536.0;
                z - ground
            });
            lines.push(height_of_all(heights));
        });
        lines.sort_unstable();
        seen.push(lines);
    }
    expect(
        seen,
        Expected::owner(
            "its shadow 2 units over the ground, its edge and what is lit inside it 20, from its \
             first picture on",
            vec![vec![Some(2), Some(20), Some(20)]; 3],
        ),
    );
}
