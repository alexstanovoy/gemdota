//! What Silencer shows and sounds like.
use super::super::duel::{Aim, Duel};
use dotaoss_proto::{HeroId, Vec2};
use gemdota_testkit::{Expected, expect};
use std::collections::BTreeMap;

fn world_labels(duel: &Duel) -> Vec<String> {
    let overlay = duel.screen.presenter.client().world_overlay();
    let panels = overlay.bars().map(|bars| bars.ui().panels());
    panels
        .unwrap_or_default()
        .iter()
        .filter(|panel| panel.geometry.visible)
        .filter_map(|panel| panel.text.as_deref())
        .map(|text| text.trim().to_lowercase())
        .collect()
}

fn distance(point: [f32; 3], pos: Vec2) -> f32 {
    let dx = point[0] - pos.x.to_f32();
    let dy = point[1] - pos.y.to_f32();
    (dx * dx + dy * dy).sqrt()
}

fn drawn_silence_rings(duel: &Duel) -> Vec<(u64, [f32; 3])> {
    let now = duel
        .screen
        .presenter
        .last_capture_meta()
        .map_or(0, |last| last.game_micros);
    let live = duel
        .screen
        .presenter
        .client()
        .live_effects()
        .filter(|effect| effect.start.at.micros() <= now);
    let snapshots = duel.screen.presenter.effect_snapshots();
    live.zip(snapshots)
        .filter(|(_, fx)| {
            fx.root.contains("silencer_global_silence_hero.vpcf")
                && fx.draws.iter().any(|draw| draw.count > 0)
        })
        .map(|(effect, fx)| (effect.start.id.get(), fx.points[0]))
        .collect()
}

#[test]
#[ignore = "red: GD-G19-037: the ring of Global Silence opens around Silencer instead of each enemy"]
fn a_global_silence_rings_whom_it_silences() {
    let mut duel = Duel::against(HeroId::SILENCER, HeroId::PUDGE, [400, 0]);
    let second = duel.summon(HeroId::AXE, true, [-350, 150]);
    duel.ticks(10);
    duel.screen.forget();
    let own_pos = duel.read(duel.own(), |unit| unit.pos);
    let foes = [
        duel.read(duel.foe.expect("first foe"), |unit| unit.pos),
        duel.read(second, |unit| unit.pos),
    ];
    duel.cast("silencer_global_silence", Aim::Nobody);
    let mut rings = BTreeMap::new();
    for _ in 0..30 {
        duel.ticks(1);
        for (id, spot) in drawn_silence_rings(&duel) {
            rings.entry(id).or_insert(spot);
        }
    }
    duel.expect_heard(&[("Hero_Silencer.GlobalSilence.Cast", 1)]);
    expect(
        world_labels(&duel).iter().any(|label| label == "silenced"),
        Expected::contract("the silenced label is shown", true),
    );
    expect(
        !rings.is_empty(),
        Expected::contract("at least one silence ring is drawn", true),
    );
    let rings_per_foe: Vec<usize> = foes
        .iter()
        .map(|foe| {
            rings
                .values()
                .filter(|spot| distance(**spot, *foe) < 100.0)
                .count()
        })
        .collect();
    let rings_on_silencer = rings
        .values()
        .filter(|spot| distance(**spot, own_pos) < 100.0)
        .count();
    expect(
        (rings_per_foe, rings_on_silencer),
        Expected::contract(
            "one ring opens at each silenced enemy and none at Silencer",
            (vec![1, 1], 0),
        ),
    );
}
