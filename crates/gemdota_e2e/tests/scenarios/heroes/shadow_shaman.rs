//! What Shadow Shaman shows and sounds like.
use super::super::{
    duel::{Aim, Duel},
    screen::at,
};
use dotaoss_proto::HeroId;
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

#[test]
#[ignore = "red: GD-G19-027: the feathers of Hex are pale instead of black"]
fn the_feathers_of_a_hex_are_black() {
    let mut duel = Duel::against(HeroId::SHADOW_SHAMAN, HeroId::PUDGE, [400, 0]);
    duel.cast("shadow_shaman_voodoo", Aim::Foe);
    let mut voodoo = 0;
    for _ in 0..30 {
        duel.ticks(1);
        voodoo = voodoo.max(exact_drawn(&duel, "shadowshaman_voodoo"));
    }
    let labels = world_labels(&duel);
    expect(
        labels.iter().any(|label| label == "hexed"),
        Expected::contract("the hexed status word is shown", true),
    );
    expect(
        voodoo > 0,
        Expected::contract("the hex feathers system is drawn", true),
    );
    duel.expect_heard(&[("Hero_ShadowShaman.Hex.Target", 1)]);
    let foe = duel.foe.expect("a foe");
    let pos = duel.read(foe, |unit| unit.pos);
    let [cx, cy] = duel
        .screen
        .presenter
        .client()
        .pixel_of(at(duel.screen.now), pos, 0)
        .expect("the chicken is on screen");
    let [width, height] = duel.screen.size;
    let left = cx.saturating_sub(105) as usize;
    let top = cy.saturating_sub(60) as usize;
    let box_w = 210usize.min(width as usize - left);
    let box_h = 90usize.min(height as usize - top);
    let black = duel
        .screen
        .colours([left, top, box_w, box_h])
        .into_iter()
        .filter(|&[r, g, b]| r.max(g).max(b) < 50)
        .count();
    expect(
        (black, black > 180),
        Expected::contract("black hex feathers surround the chicken", (black, true)),
    );
}
