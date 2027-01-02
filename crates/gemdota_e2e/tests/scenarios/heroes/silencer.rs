//! What Silencer shows and sounds like.
use super::super::duel::{Aim, Duel};
use dotaoss_proto::{HeroId, Vec2};
use gemdota_testkit::{Expected, expect};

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
    let mut ring_spots = Vec::new();
    for _ in 0..30 {
        duel.ticks(1);
        for fx in duel.screen.effects("silencer_global_silence_hero.vpcf") {
            if fx.draws.iter().any(|draw| draw.count > 0) {
                ring_spots.push(fx.points[0]);
            }
        }
    }
    duel.expect_heard(&[("Hero_Silencer.GlobalSilence.Cast", 1)]);
    expect(
        world_labels(&duel).iter().any(|label| label == "silenced"),
        Expected::contract("the silenced label is shown", true),
    );
    expect(
        !ring_spots.is_empty(),
        Expected::contract("at least one silence ring is drawn", true),
    );
    let on_each_foe = foes
        .iter()
        .all(|foe| ring_spots.iter().any(|spot| distance(*spot, *foe) < 100.0));
    let on_silencer = ring_spots
        .iter()
        .any(|spot| distance(*spot, own_pos) < 100.0);
    expect(
        (on_each_foe, on_silencer),
        Expected::contract(
            "a ring opens at each silenced enemy and none at Silencer",
            (true, false),
        ),
    );
}
