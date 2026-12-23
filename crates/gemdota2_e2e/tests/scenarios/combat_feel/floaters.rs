//! The numbers over the world, from what a server tells of a hit to the label on screen.
use super::super::sounds::{
    duel::{RADIANT, duel},
    ear::Ear,
    places::Stage,
};
use dotaoss_proto::{DamageKind, EntityId, EventKind, HeroId, RuneKind, UnitKind, Vec2};
use gemdota2_engine::api::{Control, Input, Tick};
use gemdota2_testkit::{Expected, expect};
use gemdota2_ui::{
    Panel, Rect,
    hud::{Floater, FloaterKind, WorldBars},
};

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

fn critical(blow: EventKind) -> EventKind {
    let EventKind::Damaged { .. } = blow else {
        panic!("not a blow: {blow:?}");
    };
    let mut blow = blow;
    if let EventKind::Damaged { critical, .. } = &mut blow {
        *critical = true;
    }
    blow
}

fn interface(stage: &Stage) -> &WorldBars {
    let bars = stage.ear.client.world_overlay().bars();
    bars.expect("the interface over the world")
}

/// The panels of the row that a number is written in, with its plus and its coin.
fn row<'a>(bars: &'a WorldBars, digits: &'a Panel) -> &'a [Panel] {
    let ui = bars.ui();
    let above = |panel: &Panel| ui.panel(panel.parent.expect("a parent")).expect("a panel");
    let row = above(above(digits)).id;
    ui.descendants(row).expect("its panels")
}

/// The left, top, right and bottom of a rectangle, on a screen 1080 pixels high.
fn edges(rect: Rect) -> [f32; 4] {
    let [[x, y], [width, height]] =
        [rect.origin, rect.size].map(|pair| pair.map(|v| v.raw() as f32 / 64.0));
    [x, y, x + width, y + height]
}

/// What each part of a number covers from the left to the right: the plus and the coin that only
/// gold has, and the digits.
fn parts(stage: &Stage) -> Vec<(FloaterKind, Vec<[f32; 4]>)> {
    let bars = interface(stage);
    let numbers = shown(stage).into_iter().zip(bars.shown_floaters());
    let parts = numbers.map(|(floater, digits)| {
        let parts = row(bars, digits).iter().filter_map(|panel| {
            let name = panel.name.as_deref();
            if name == Some("FloaterCoin") && floater.kind == FloaterKind::Gold {
                return Some(edges(panel.geometry.bounds()));
            }
            let label = panel.label.as_ref();
            let label = label.filter(|_| name == Some("FloaterNumber"));
            let mut ink = label.and_then(|text| text.ink)?;
            for axis in 0..2 {
                ink.origin[axis] += panel.geometry.content_box.origin[axis];
            }
            Some(edges(panel.geometry.transform.bounds(ink)))
        });
        (floater.kind, parts.collect())
    });
    parts.collect()
}

/// The left, top, right and bottom of all that each number covers, on a screen 1080 pixels high.
fn inked(stage: &Stage) -> Vec<(FloaterKind, [f32; 4])> {
    let whole = |parts: Vec<[f32; 4]>| {
        let whole = parts.into_iter().reduce(|a, b| {
            let [left, top, right, bottom] = a;
            [
                left.min(b[0]),
                top.min(b[1]),
                right.max(b[2]),
                bottom.max(b[3]),
            ]
        });
        whole.expect("a number")
    };
    let numbers = parts(stage).into_iter();
    numbers.map(|(kind, parts)| (kind, whole(parts))).collect()
}

fn height([_, top, _, bottom]: [f32; 4]) -> f32 {
    bottom - top
}

fn middle([left, top, right, bottom]: [f32; 4]) -> [f32; 2] {
    [(left + right) / 2.0, (top + bottom) / 2.0]
}

fn shown(stage: &Stage) -> Vec<Floater> {
    stage.ear.client.floaters().shown().to_vec()
}

/// What the numbers on screen say, as the interface has them written.
fn read(stage: &Stage) -> Vec<(FloaterKind, String)> {
    let bars = interface(stage);
    let labels = bars.shown_floaters().map(|digits| {
        let labels = row(bars, digits).iter();
        let labels = labels.filter(|panel| panel.name.as_deref() == Some("FloaterNumber"));
        labels.filter_map(|label| label.text.as_deref()).collect()
    });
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

#[test]
fn a_critical_kill_covers_neither_its_gold_nor_the_numbers_beside_it() {
    let mut stage = Stage::open();
    let hero = stage.hero.id;
    let body = stage.stand(0, stage.enemy.clone(), UnitKind::Hero);
    stage.raised([], 3);
    let blow = |amount, kind| hit(hero, body, amount, kind);
    stage.tell([
        blow(1280, DamageKind::Magical),
        blow(1960, DamageKind::Pure),
        critical(blow(2155, DamageKind::Physical)),
        last_hit(body, hero, 350),
    ]);
    let mut covered = Vec::new();
    let mut most = 0;
    for picture in 0..45 {
        let numbers = inked(&stage);
        most = most.max(numbers.len());
        for (index, (kind, [left, top, right, bottom])) in numbers.iter().enumerate() {
            for (other, [l, t, r, b]) in &numbers[index + 1..] {
                if left < r && l < right && top < b && t < bottom {
                    covered.push((picture, *kind, *other));
                }
            }
        }
        // Another hit on the way makes them jump again.
        let more = (picture == 12).then(|| critical(blow(1033, DamageKind::Physical)));
        stage.tell(more);
    }
    expect(
        (most, covered),
        Expected::owner(
            "four numbers, each to be read on every picture",
            (4, vec![]),
        ),
    );
}

#[test]
fn a_number_keeps_its_label_while_older_ones_leave() {
    let mut stage = Stage::open();
    let hero = stage.hero.id;
    let bodies: Vec<EntityId> = (0..12)
        .map(|index| stage.stand(index, stage.enemy.clone(), UnitKind::CreepMelee))
        .collect();
    stage.raised([], 3);
    for (body, amount) in bodies.into_iter().zip(20..) {
        stage.tell([hit(hero, body, amount, DamageKind::Physical)]);
    }
    stage.ear.frames(4);
    let written = |stage: &Stage| -> Vec<Option<String>> {
        let ui = interface(stage).ui();
        let labels = ui.descendants(ui.root()).expect("its panels");
        let labels = labels.iter().filter(|panel| {
            let name = panel.name.as_deref().unwrap_or_default();
            name.starts_with("FloaterEdge") || name == "FloaterNumber"
        });
        labels.map(|label| label.text.clone()).collect()
    };
    let mut before = written(&stage);
    let mut counts = vec![shown(&stage).len()];
    let mut rewritten = 0;
    while !shown(&stage).is_empty() && counts.len() < 90 {
        stage.tell([]);
        let now = written(&stage);
        rewritten += before.iter().zip(&now).filter(|(a, b)| a != b).count();
        before = now;
        counts.push(shown(&stage).len());
    }
    counts.dedup();
    expect(
        (counts, rewritten),
        Expected::owner(
            "twelve numbers leave one after another, and no label is written again",
            ((0..=12).rev().collect::<Vec<_>>(), 0),
        ),
    );
}

#[test]
fn the_gold_of_an_allys_bounty_rune_rises_over_the_players_own_hero() {
    let mut stage = Stage::open();
    let hero = stage.hero.clone();
    let ally = stage.stand(0, hero.clone(), UnitKind::Hero);
    let far = Vec2::from_ints(hero.pos.x.to_int() + 7000, hero.pos.y.to_int() + 7000);
    let unit = stage.view().units.last_mut().expect("the ally");
    unit.pos = far;
    stage.raised([], 3);
    let rune = EventKind::RuneActivated {
        unit: ally,
        kind: RuneKind::Bounty,
        bottled: false,
        gold: Some(40),
    };
    stage.raised([rune], 3);
    let at = stage.ear.now();
    let foot = stage.ear.client.pixel_of(at, hero.pos, 0);
    let [x, y] = foot.expect("the hero on screen").map(|v| v as i32);
    let close = shown(&stage).into_iter().map(|number| {
        let [gold_x, gold_y] = number.center_q6.map(|v| v / 64);
        ((gold_x - x).abs() < 30, (1..250).contains(&(y - gold_y)))
    });
    expect(
        (read(&stage), close.collect::<Vec<_>>()),
        Expected::owner(
            "the player's own share, over the head of their hero",
            (
                vec![(FloaterKind::Gold, "+40".to_owned())],
                vec![(true, true)],
            ),
        ),
    );
}

#[test]
fn gold_reads_plus_coin_and_value_and_flies_up_as_it_does_in_the_game() {
    let mut stage = Stage::open();
    let hero = stage.hero.id;
    let rune = EventKind::RuneActivated {
        unit: hero,
        kind: RuneKind::Bounty,
        bottled: false,
        gold: Some(40),
    };
    stage.raised([], 3);
    stage.tell([rune]);
    let mut crooked = Vec::new();
    let mut path = Vec::new();
    while let [(FloaterKind::Gold, parts)] = &parts(&stage)[..] {
        let [plus, coin, digits] = parts[..] else {
            panic!("not a plus, a coin and digits: {parts:?}");
        };
        let scale = shown(&stage)[0].scale.raw() as f32 / 65536.0;
        let apart = [coin[0] - plus[2], digits[0] - coin[2]].map(|gap| gap / scale);
        let line = [plus, coin].map(|part| (middle(part)[1] - middle(digits)[1]).abs());
        // The coin hangs a little lower than the digits, as it does beside a bounty in the game.
        let straight = line[0] <= 1.0 && line[1] <= 2.5;
        if apart.iter().any(|gap| !(1.0..=7.0).contains(gap)) || !straight {
            crooked.push((apart, line));
        }
        path.push([middle(digits)[1], height(digits)]);
        stage.tell([]);
    }
    let start = path[0][1];
    let full = path.iter().map(|[_, height]| *height).fold(0.0, f32::max);
    // The game is at the top 550 ms after the gold is paid.
    let top = &path[..path.len() * 550 / 1400];
    let flown = top[0][0] - top[top.len() - 1][0];
    expect(
        (
            crooked,
            (21.0..=23.0).contains(&full),
            start < 0.7 * full,
            (52.0..=64.0).contains(&flown),
        ),
        Expected::owner(
            "a plus, a coin and digits on one line that never touch; digits 22 pixels high at \
             most, much smaller at first, and 60 pixels higher at the top",
            (vec![], true, true, true),
        ),
    );
}

#[test]
fn damage_is_written_small_in_the_middle_of_its_place_and_a_critical_blow_larger() {
    let settled = |critical_blow: bool| {
        let mut stage = Stage::open();
        let hero = stage.hero.id;
        let body = stage.stand(0, stage.enemy.clone(), UnitKind::Hero);
        stage.raised([], 3);
        let blow = hit(hero, body, 2155, DamageKind::Physical);
        let blow = if critical_blow { critical(blow) } else { blow };
        stage.raised([blow], 18);
        let ink = inked(&stage)[0].1;
        let [x, y] = shown(&stage)[0].center_q6;
        let center = interface(&stage).ui().viewport().point_q6(x, y);
        let center = center.map(|v| v.raw() as f32 / 64.0);
        let off = [0, 1].map(|axis| (middle(ink)[axis] - center[axis]).abs());
        let wide = ink[2] - ink[0];
        (height(ink), off.iter().all(|off| *off <= 2.0), wide < 160.0)
    };
    let [
        (plain, plain_straight, plain_fits),
        (large, large_straight, large_fits),
    ] = [false, true].map(settled);
    expect(
        (
            (11.5..=13.5).contains(&plain),
            (16.0..=18.5).contains(&large),
            [plain_straight, large_straight, plain_fits, large_fits],
        ),
        Expected::owner(
            "digits 12 pixels high, 17 after a critical blow, within the panel they are in",
            (true, true, [true; 4]),
        ),
    );
}

#[test]
fn numbers_go_when_a_recording_jumps_back() {
    let duel = duel();
    let fiend = duel.fiend;
    let struck = duel.told.iter().find(|(_, event)| {
        matches!(event, EventKind::Damaged { source: Some(by), amount: 1.., .. } if *by == fiend)
    });
    let struck = struck.expect("a blow of the hero").0;
    let mut ear = Ear::at_menu();
    ear.open(duel.recording.clone(), RADIANT);
    let jump = |ear: &mut Ear, tick: u32| {
        let at = ear.now();
        let seek = Input::Transport(Control::Seek(Tick::new(tick)));
        ear.client.input(at, seek).expect("jump");
        ear.frame();
    };
    let numbers = |ear: &Ear| ear.client.floaters().shown().len();
    jump(&mut ear, struck - 20);
    let before = numbers(&ear);
    ear.frames(26);
    let after = numbers(&ear);
    jump(&mut ear, struck - 20);
    expect(
        (before, after > 0, numbers(&ear)),
        Expected::owner("what is on screen has not happened yet", (0, true, 0)),
    );
}

#[test]
fn numbers_do_not_outlive_the_match_they_belong_to() {
    let struck = || {
        let mut stage = Stage::open();
        let hero = stage.hero.id;
        let body = stage.stand(0, stage.enemy.clone(), UnitKind::Hero);
        stage.raised([], 3);
        stage.raised([hit(hero, body, 50, DamageKind::Physical)], 3);
        let seen = shown(&stage).len();
        (stage, seen)
    };
    let (mut left, seen) = struck();
    let at = left.ear.now();
    left.ear.client.input(at, Input::Leave).expect("leave");
    left.ear.frame();
    let (mut next, seen_next) = struck();
    let at = next.ear.now();
    let another = next.ear.client.launch_demo(at, HeroId::SHADOW_FIEND);
    another.expect("start another match");
    next.ear.frame();
    expect(
        ([seen, seen_next], [shown(&left).len(), shown(&next).len()]),
        Expected::owner("gone with the first picture after it", ([1, 1], [0, 0])),
    );
}
