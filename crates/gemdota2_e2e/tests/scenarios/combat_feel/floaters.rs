//! The numbers over the world, from what a server tells of a hit to the label on screen.
use super::super::sounds::places::Stage;
use dotaoss_proto::{DamageKind, EntityId, EventKind, UnitKind};
use gemdota2_testkit::{Expected, expect};
use gemdota2_ui::hud::{Floater, FloaterKind};

fn hit(by: EntityId, target: EntityId, amount: i32, kind: DamageKind) -> EventKind {
    EventKind::Damaged {
        source: Some(by),
        target,
        amount,
        kind,
        inflictor: None,
        removal: false,
        critical: false,
    }
}

fn last_hit(unit: EntityId, by: EntityId, gross: u16) -> EventKind {
    EventKind::Died {
        unit,
        killer: Some(by),
        denied: false,
        gold: 0,
        bounty: Some(0),
        assists: 0,
        awards: None,
        credited_hero: None,
        bounty_gross: Some(gross),
    }
}

fn shown(stage: &Stage) -> Vec<Floater> {
    stage.ear.client.floaters().shown().to_vec()
}

/// What the numbers on screen say, as the interface has them written.
fn read(stage: &Stage) -> Vec<(FloaterKind, String)> {
    let bars = stage.ear.client.world_overlay().bars();
    let bars = bars.expect("the interface over the world");
    let labels = bars.shown_floaters();
    let labels = labels.map(|label| label.text.as_deref().unwrap_or_default().to_owned());
    let kinds = shown(stage).into_iter().map(|floater| floater.kind);
    kinds.zip(labels).collect()
}

#[test]
fn hits_add_up_by_kind_over_their_target_and_the_text_follows() {
    let mut stage = Stage::open();
    let hero = stage.hero.id;
    let body = stage.stand(0, stage.enemy.clone(), UnitKind::Hero);
    stage.raised([], 3);
    let blow = |amount, kind| hit(hero, body, amount, kind);
    stage.raised([blow(50, DamageKind::Physical)], 3);
    let first = read(&stage);
    let both = [
        blow(30, DamageKind::Magical),
        blow(7, DamageKind::Pure),
        blow(55, DamageKind::Physical),
    ];
    stage.raised(both, 3);
    let second = read(&stage);
    stage.raised([blow(45, DamageKind::Physical)], 3);
    let third = read(&stage);
    stage.raised([], 60);
    let physical = |text: &str| (FloaterKind::Physical, text.to_owned());
    let magical = (FloaterKind::Magical, "30".to_owned());
    let pure = (FloaterKind::Pure, "7".to_owned());
    expect(
        (first, second, third, read(&stage)),
        Expected::owner(
            "a running total for each kind of damage, gone two seconds after the last hit",
            (
                vec![physical("50")],
                vec![physical("105"), magical.clone(), pure.clone()],
                vec![physical("150"), magical, pure],
                vec![],
            ),
        ),
    );
}

#[test]
fn the_killing_blow_and_its_gold_stay_where_the_target_fell() {
    let mut stage = Stage::open();
    let hero = stage.hero.id;
    let body = stage.stand(0, stage.enemy.clone(), UnitKind::CreepMelee);
    stage.raised([], 3);
    stage.raised([hit(hero, body, 21, DamageKind::Physical)], 3);
    let standing = shown(&stage)[0].center_q6;
    // The tick that tells of a fall no longer shows the body.
    stage.view().units.pop();
    let last = hit(hero, body, 34, DamageKind::Physical);
    stage.raised([last, last_hit(body, hero, 41)], 3);
    let fallen = shown(&stage);
    let moved = |a: [i32; 2], b: [i32; 2]| {
        let [x, y] = [0, 1].map(|axis| (a[axis] - b[axis]).abs() / 64);
        x.max(y)
    };
    let gold = fallen
        .iter()
        .find(|floater| floater.kind == FloaterKind::Gold);
    let gold = gold.expect("a number of gold").center_q6;
    let written = vec![
        (FloaterKind::Physical, "55".to_owned()),
        (FloaterKind::Gold, "+41".to_owned()),
    ];
    expect(
        (
            read(&stage),
            moved(standing, fallen[0].center_q6) < 40,
            moved(gold, fallen[0].center_q6) < 90,
        ),
        Expected::owner("both numbers, where the body was", (written, true, true)),
    );
}

#[test]
fn only_the_players_own_blows_are_counted_and_none_if_they_are_hidden() {
    let mut stage = Stage::open();
    let hero = stage.hero.id;
    let body = stage.stand(0, stage.enemy.clone(), UnitKind::Hero);
    stage.raised([], 3);
    stage.raised(
        [
            hit(stage.tower, body, 90, DamageKind::Physical),
            hit(body, hero, 60, DamageKind::Physical),
        ],
        3,
    );
    let others = read(&stage);
    let hide = "dota_hud_disable_damage_numbers";
    stage.ear.client.set_setting(hide, true);
    stage.raised([hit(hero, body, 33, DamageKind::Physical)], 3);
    let hidden = read(&stage);
    stage.ear.client.set_setting(hide, false);
    stage.raised([hit(hero, body, 33, DamageKind::Physical)], 3);
    expect(
        (others.len(), hidden.len(), read(&stage).len()),
        Expected::owner("the tower's and the enemy's do not show", (0, 0, 1)),
    );
}
