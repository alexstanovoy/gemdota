//! The numbers over the world, from what a server tells of a hit to the label on screen.
use super::super::sounds::{
    duel::{RADIANT, duel},
    ear::Ear,
    places::Stage,
};
use dotaoss_proto::{DamageKind, EntityId, EventKind, HeroId, RuneKind, UnitKind, Vec2};
use gemdota_engine::api::{Control, Input, Tick};
use gemdota_testkit::{Expected, expect};
use gemdota_ui::hud::{Floater, FloaterKind, WorldBars};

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

fn last_hit(unit: EntityId, by: EntityId, gross: u16) -> [EventKind; 2] {
    [
        EventKind::Died {
            unit,
            killer: Some(by),
            denied: false,
            assists: 0,
            credited_hero: None,
            pose: None,
            audience: None,
        },
        EventKind::Paid {
            to: dotaoss_proto::SlotId::of::<0>(),
            team: dotaoss_proto::Team::Radiant,
            from: Some(unit),
            payment: dotaoss_proto::Payment::Gold {
                amount: 0,
                gross: i32::from(gross),
                why: dotaoss_proto::GoldWhy::KillBounty,
            },
        },
    ]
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

/// The left, top, right and bottom of what each number covers with ink, on a screen 1080 pixels
/// high.
fn inked(stage: &Stage) -> Vec<(FloaterKind, [f32; 4])> {
    let rects = interface(stage).shown_floaters().map(|label| {
        let mut ink = label.label.as_ref().and_then(|text| text.ink).expect("ink");
        for axis in 0..2 {
            ink.origin[axis] += label.geometry.content_box.origin[axis];
        }
        let ink = label.geometry.transform.bounds(ink);
        let [[x, y], [width, height]] =
            [ink.origin, ink.size].map(|pair| pair.map(|v| v.raw() as f32 / 64.0));
        [x, y, x + width, y + height]
    });
    let kinds = shown(stage).into_iter().map(|floater| floater.kind);
    kinds.zip(rects).collect()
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
    let labels = interface(stage).shown_floaters();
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

/// An enemy that mends itself, as Abaddon does with what hits it in Borrowed Time, shows it like
/// any other unit. So does what an enemy does to the player's own hero.
#[test]
fn mends_of_any_unit_and_blows_on_the_own_hero_have_numbers_too() {
    let mut stage = Stage::open();
    let hero = stage.hero.id;
    let body = stage.stand(0, stage.enemy.clone(), UnitKind::Hero);
    stage.raised([], 3);
    let mend = |unit, amount, mana| EventKind::Healed {
        source: Some(unit),
        target: unit,
        amount,
        mana,
        inflictor: None,
    };
    stage.raised([mend(body, 120, 0)], 3);
    let of_enemy = read(&stage);
    stage.raised([], 90);
    stage.raised(
        [
            mend(hero, 0, 150),
            hit(body, hero, 40, DamageKind::Physical),
        ],
        3,
    );
    let of_own = read(&stage);
    let said = |kind, text: &str| (kind, text.to_owned());
    expect(
        (of_enemy, of_own),
        Expected::contract(
            "green over the enemy; blue and white over the own hero",
            (
                vec![said(FloaterKind::Heal, "+120")],
                vec![
                    said(FloaterKind::Mana, "+150"),
                    said(FloaterKind::Physical, "40"),
                ],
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
    let [died, paid] = last_hit(body, hero, 41);
    stage.raised([last, died, paid], 3);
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
fn only_blows_by_and_on_the_players_units_are_counted_and_none_if_they_are_hidden() {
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
    stage.raised([], 90);
    let hide = "dota_hud_disable_damage_numbers";
    stage.ear.client.set_setting(hide, true);
    stage.raised([hit(hero, body, 33, DamageKind::Physical)], 3);
    let hidden = read(&stage);
    stage.ear.client.set_setting(hide, false);
    stage.raised([hit(hero, body, 33, DamageKind::Physical)], 3);
    expect(
        (others.len(), hidden.len(), read(&stage).len()),
        Expected::owner(
            "the one on the own hero shows, the tower's on another does not",
            (1, 0, 1),
        ),
    );
}

#[test]
fn a_critical_kill_covers_neither_its_gold_nor_the_numbers_beside_it() {
    let mut stage = Stage::open();
    let hero = stage.hero.id;
    let body = stage.stand(0, stage.enemy.clone(), UnitKind::Hero);
    stage.raised([], 3);
    let blow = |amount, kind| hit(hero, body, amount, kind);
    let [died, paid] = last_hit(body, hero, 350);
    stage.tell([
        blow(1280, DamageKind::Magical),
        blow(1960, DamageKind::Pure),
        critical(blow(2155, DamageKind::Physical)),
        died,
        paid,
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
    let rune_paid = EventKind::Paid {
        to: dotaoss_proto::SlotId::of::<0>(),
        team: dotaoss_proto::Team::Radiant,
        payment: dotaoss_proto::Payment::Gold {
            amount: 40,
            gross: 40,
            why: dotaoss_proto::GoldWhy::Rune,
        },
        from: None,
    };
    stage.raised([rune, rune_paid], 3);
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
fn gold_is_one_text_that_flies_up_as_it_does_in_the_game() {
    let mut stage = Stage::open();
    let rune = EventKind::RuneActivated {
        unit: stage.hero.id,
        kind: RuneKind::Bounty,
        bottled: false,
        gold: Some(40),
    };
    let rune_paid = EventKind::Paid {
        to: dotaoss_proto::SlotId::of::<0>(),
        team: dotaoss_proto::Team::Radiant,
        payment: dotaoss_proto::Payment::Gold {
            amount: 40,
            gross: 40,
            why: dotaoss_proto::GoldWhy::Rune,
        },
        from: None,
    };
    stage.view().players[0].level = 1;
    stage.raised([], 3);
    stage.tell([rune, rune_paid]);
    let mut texts = Vec::new();
    let mut path = Vec::new();
    while let [(FloaterKind::Gold, ink)] = inked(&stage)[..] {
        texts.extend(read(&stage).into_iter().map(|(_, text)| text));
        path.push([middle(ink)[1], height(ink)]);
        stage.tell([]);
    }
    texts.dedup();
    let start = path[0][1];
    let full = path.iter().map(|[_, height]| *height).fold(0.0, f32::max);
    // The game is at the top 550 ms after the gold is paid, of the 2250 that it stays for a hero of
    // the first level.
    let top = &path[..path.len() * 550 / 2250];
    let flown = top[0][0] - top[top.len() - 1][0];
    expect(
        (
            texts,
            (21.0..=23.0).contains(&full),
            start < 0.7 * full,
            (52.0..=64.0).contains(&flown),
        ),
        Expected::owner(
            "a plus and digits in one text, 22 pixels high at most, much smaller at first, and 60 \
             pixels higher at the top",
            (vec!["+40".to_owned()], true, true, true),
        ),
    );
}

/// The ink of the only number on screen, how far its middle is from where it was put, and the size
/// its panel is drawn at.
fn placed(stage: &Stage) -> ([f32; 4], [f32; 2], [f32; 2]) {
    let [(_, ink)] = inked(stage)[..] else {
        panic!("not one number: {:?}", read(stage));
    };
    let number = shown(stage)[0];
    let [x, y] = number.center_q6;
    let ui = interface(stage).ui();
    let center = ui.viewport().point_q6(x, y);
    let center = center.map(|v| v.raw() as f32 / 64.0);
    let off = [0, 1].map(|axis| (middle(ink)[axis] - center[axis]).abs());
    let labels = ui.descendants(ui.root()).expect("its panels");
    let panel = labels.iter().find(|panel| {
        let name = panel.name.as_deref();
        name == Some(&format!("Floater{}", number.label))
    });
    let panel = panel.expect("the panel of the number").geometry.bounds();
    (ink, off, panel.size.map(|v| v.raw() as f32 / 64.0))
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
        let (ink, off, _) = placed(&stage);
        (height(ink), off.iter().all(|off| *off <= 2.0))
    };
    let [(plain, plain_straight), (large, large_straight)] = [false, true].map(settled);
    expect(
        (
            (11.5..=13.5).contains(&plain),
            (16.0..=18.5).contains(&large),
            [plain_straight, large_straight],
        ),
        Expected::owner(
            "digits 12 pixels high, 17 after a critical blow, in the middle of their place",
            (true, true, [true; 2]),
        ),
    );
}

#[test]
fn the_largest_bounty_fits_its_panel_on_one_line() {
    let mut stage = Stage::open();
    let hero = stage.hero.id;
    let body = stage.stand(0, stage.enemy.clone(), UnitKind::Hero);
    stage.raised([], 3);
    stage.raised(last_hit(body, hero, u16::MAX), 14);
    let ([left, top, right, bottom], off, panel) = placed(&stage);
    let lines = interface(&stage).shown_floaters().map(|digits| {
        let text = digits.label.as_ref();
        text.map_or(0, |text| text.lines.len())
    });
    expect(
        (
            read(&stage)[0].1.as_str(),
            lines.collect::<Vec<_>>(),
            right - left > 90.0,
            right - left < panel[0] && bottom - top < panel[1],
            off[0] <= 2.0,
        ),
        Expected::owner(
            "five digits after the plus, whole, and in the middle of the panel",
            ("+65535", vec![1], true, true, true),
        ),
    );
}

/// The ink of every number on each picture of the life of the gold that `strikes` end with, one
/// list of strikes a tick, on a hero who stands still.
fn life_of_gold(
    strikes: impl Fn(EntityId, EntityId) -> Vec<Vec<EventKind>>,
) -> Vec<Vec<(FloaterKind, [f32; 4])>> {
    let mut stage = Stage::open();
    let hero = stage.hero.id;
    let body = stage.stand(0, stage.enemy.clone(), UnitKind::Hero);
    stage.raised([], 3);
    for tick in strikes(hero, body) {
        stage.tell(tick);
    }
    let mut pictures = Vec::new();
    while shown(&stage)
        .iter()
        .any(|number| number.kind == FloaterKind::Gold)
    {
        pictures.push(inked(&stage));
        stage.tell([]);
    }
    pictures
}

/// A first blow, and so many ticks later the last one with the gold of a hero on a long streak.
fn blow_and_kill(
    first: DamageKind,
    last: DamageKind,
    ticks: usize,
) -> Vec<Vec<(FloaterKind, [f32; 4])>> {
    life_of_gold(|hero, body| {
        let mut strikes = vec![vec![]; ticks + 1];
        strikes[0].push(hit(hero, body, 271, first));
        let [died, paid] = last_hit(body, hero, 1234);
        strikes[ticks] = vec![hit(hero, body, 120, last), died, paid];
        strikes
    })
}

#[test]
fn damage_that_leaves_never_touches_the_gold_above_it() {
    let kills = [
        (DamageKind::Magical, DamageKind::Physical),
        (DamageKind::Pure, DamageKind::Physical),
        (DamageKind::Physical, DamageKind::Magical),
    ];
    let mut touched = Vec::new();
    let mut together = 0;
    for ((first, last), ticks) in kills
        .into_iter()
        .flat_map(|kill| [9, 15, 24].map(|ticks| (kill, ticks)))
    {
        for (picture, numbers) in blow_and_kill(first, last, ticks).iter().enumerate() {
            let gold = numbers.iter().find(|(kind, _)| *kind == FloaterKind::Gold);
            let (_, [left, top, right, bottom]) = gold.expect("gold");
            // The dark edge of each is a pixel wide.
            let apart = 2.0;
            for (kind, [l, t, r, b]) in numbers
                .iter()
                .filter(|(kind, _)| *kind != FloaterKind::Gold)
            {
                together += 1;
                if left - r < apart && l - right < apart && top - b < apart && t - bottom < apart {
                    touched.push((first, ticks, picture, *kind));
                }
            }
        }
    }
    expect(
        (together > 300, touched),
        Expected::owner(
            "gold and damage side by side on hundreds of pictures, and apart on each of them",
            (true, vec![]),
        ),
    );
}

#[test]
fn gold_never_sinks_whatever_it_rises_over() {
    let rises = [
        life_of_gold(|hero, _| {
            vec![vec![
                EventKind::RuneActivated {
                    unit: hero,
                    kind: RuneKind::Bounty,
                    bottled: false,
                    gold: Some(40),
                },
                EventKind::Paid {
                    to: dotaoss_proto::SlotId::of::<0>(),
                    team: dotaoss_proto::Team::Radiant,
                    payment: dotaoss_proto::Payment::Gold {
                        amount: 40,
                        gross: 40,
                        why: dotaoss_proto::GoldWhy::Rune,
                    },
                    from: None,
                },
            ]]
        }),
        life_of_gold(|hero, body| {
            let blow = |amount| hit(hero, body, amount, DamageKind::Physical);
            let mut strikes = vec![vec![]; 13];
            strikes[0].push(blow(400));
            let [died, paid] = last_hit(body, hero, 485);
            strikes[12] = vec![critical(blow(2155)), died, paid];
            strikes
        }),
        blow_and_kill(DamageKind::Magical, DamageKind::Physical, 15),
    ];
    let paths = rises.map(|pictures| {
        let gold = pictures
            .iter()
            .flatten()
            .filter(|(kind, _)| *kind == FloaterKind::Gold);
        gold.map(|(_, ink)| middle(*ink)[1]).collect::<Vec<_>>()
    });
    // Its middle moves by a part of a pixel while its size changes.
    let sinks = paths
        .iter()
        .map(|path| path.windows(2).any(|pair| pair[1] > pair[0] + 0.5));
    let rises = paths
        .iter()
        .map(|path| path[0] - path[path.len() - 1] > 40.0);
    expect(
        (sinks.collect::<Vec<_>>(), rises.collect::<Vec<_>>()),
        Expected::owner(
            "up or still from its first picture to its last, for a rune, a critical blow after \
             others and a blow after a spell",
            (vec![false; 3], vec![true; 3]),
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
    let focus_at = ear.now();
    ear.client
        .input(
            focus_at,
            Input::Focus(Some(dotaoss_proto::SlotId::of::<0>())),
        )
        .expect("focus hero");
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
fn spectator_floaters_are_silent_unselected_and_filtered_for_selected_hero() {
    let duel = duel();
    let fiend = duel.fiend;
    let struck = duel
        .told
        .iter()
        .find(|(_, event)| {
            matches!(event, EventKind::Damaged { source: Some(by), amount: 1.., .. } if *by == fiend)
        })
        .expect("a blow of the hero")
        .0;

    let mut unselected = Ear::at_menu();
    unselected.open(duel.recording.clone(), RADIANT);
    let seek_at = unselected.now();
    unselected
        .client
        .input(
            seek_at,
            Input::Transport(Control::Seek(Tick::new(struck - 20))),
        )
        .expect("seek unselected");
    unselected.frame();
    let mut max_unselected = 0;
    for _ in 0..30 {
        unselected.frame();
        max_unselected = max_unselected.max(unselected.client.floaters().shown().len());
    }

    let mut selected = Ear::at_menu();
    selected.open(duel.recording.clone(), RADIANT);
    let at0 = selected.now();
    selected
        .client
        .input(at0, Input::Focus(Some(dotaoss_proto::SlotId::of::<0>())))
        .expect("focus shadow fiend");
    selected
        .client
        .input(at0, Input::Transport(Control::Seek(Tick::new(struck - 20))))
        .expect("seek selected");
    selected.frame();
    let mut max_selected = 0;
    for _ in 0..30 {
        selected.frame();
        max_selected = max_selected.max(selected.client.floaters().shown().len());
    }

    expect(
        (max_unselected, max_selected > 0),
        Expected::contract(
            "spectator emits zero floaters with no hero selected and shows floaters for a selected hero",
            (0, true),
        ),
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

#[test]
#[ignore = "red: GD-G01-014: a deny is heard and not shown"]
fn a_deny_is_marked_over_the_creep() {
    use super::super::{
        duel::Duel,
        hud_heroes::{expect_that, hero},
    };
    use dotaoss_proto::{Cheat, CheatHp, CheatVitals, Target};
    use gemdota_engine::api::Action;

    let mut duel = Duel::against(hero("antimage"), HeroId::AXE, [900, 0]);
    let at = duel.read(duel.own(), |u| u.pos) + Vec2::from_ints(-300, 0);
    duel.cheat(Cheat::CreateCreeps { enemy: false, at });
    duel.ticks(5);
    let (creep_id, creep_pos) = duel
        .units(|u| {
            u.template
                .and_then(|t| t.key())
                .is_some_and(|k| k.contains("creep_goodguys_melee"))
                .then_some((u.id, u.pos))
        })
        .into_iter()
        .next()
        .expect("allied melee creep");
    duel.cheat(Cheat::SetVitals {
        target: Target::Unit(creep_id),
        vitals: CheatVitals::Hp(CheatHp::of::<15>()),
    });
    duel.screen.forget();
    duel.screen.order(Action::Attack(Target::Unit(creep_id)));
    let mut near_deny = false;
    let mut drawn_deny = 0u32;
    for _ in 0..48 {
        duel.ticks(1);
        drawn_deny = drawn_deny.max(duel.screen.drawn("msg_deny"));
        for eff in duel.screen.effects("msg_deny") {
            let [x, y, _] = eff.points[0];
            let dist = (x - creep_pos.x.to_f32()).hypot(y - creep_pos.y.to_f32());
            if dist <= 60.0 {
                near_deny = true;
            }
        }
    }
    expect_that(
        (duel.screen.heard("UI.Deny.Melee"), duel.screen.peak()),
        duel.screen.heard("UI.Deny.Melee") > 0 && duel.screen.peak() > 0.05,
        "creep deny is heard",
    );
    expect(
        (drawn_deny > 0, near_deny),
        Expected::contract(
            "denying a creep draws msg_deny within 60 units of the creep",
            (true, true),
        ),
    );
}

#[test]
#[ignore = "red: GD-G01-022: what a hero blocks of a blow is not told at all"]
fn a_blow_that_a_hero_blocks_says_how_much() {
    use super::super::{
        duel::Duel,
        hud_heroes::{expect_that, hero},
    };
    use dotaoss_proto::Target;
    use gemdota_engine::api::Action;

    let mut duel = Duel::against(hero("abaddon"), HeroId::AXE, [140, 0]);
    let foe = duel.foe.expect("enemy Axe");
    duel.screen.forget();
    duel.screen.order(Action::Attack(Target::Unit(foe)));
    let mut attacks = 0usize;
    let mut blocked_drawn = 0u32;
    for _ in 0..400 {
        duel.ticks(1);
        blocked_drawn = blocked_drawn.max(duel.screen.drawn("msg_block"));
        attacks = duel.screen.heard("Hero_Abaddon.Attack");
        if attacks >= 8 {
            break;
        }
    }
    expect_that(
        (attacks, duel.screen.peak()),
        attacks >= 8 && duel.screen.peak() > 0.05,
        "eight melee blows land on Axe",
    );
    expect_that(
        blocked_drawn,
        blocked_drawn > 0,
        "blocked blows show msg_block with the blocked amount",
    );
}

#[test]
fn what_lifestealer_gains_from_his_host_is_told_over_him() {
    use super::super::{
        duel::{Aim, Duel},
        hud_heroes::{expect_that, hero},
    };
    use dotaoss_proto::{Cheat, Target};
    use gemdota_engine::api::Action;

    let mut duel = Duel::alone(hero("life_stealer"));
    let at = duel.read(duel.own(), |u| u.pos) + Vec2::from_ints(250, 0);
    duel.cheat(Cheat::CreateCreeps { enemy: true, at });
    duel.ticks(20);
    let creep = duel
        .units(|u| (u.kind == UnitKind::CreepMelee).then_some(u.id))
        .into_iter()
        .next()
        .expect("enemy melee creep");
    let infest_slot = duel
        .read(duel.own(), |u| {
            u.abilities.iter().position(|a| {
                dotaoss_core::ability_def(a.id).is_some_and(|d| d.key == "life_stealer_infest")
            })
        })
        .expect("Infest slot");
    duel.screen.order(Action::Cast(
        dotaoss_proto::AbilitySlot::new(infest_slot as u8).expect("slot"),
        Target::Unit(creep),
    ));
    duel.ticks(60);
    let max_hp_before = duel.read(duel.own(), |u| u.max_hp);
    duel.screen.forget();
    duel.cast("life_stealer_consume", Aim::Nobody);
    let mut gain_numbers = Vec::new();
    let mut max_at_once = 0usize;
    let mut drawn_particles = 0u32;
    for _ in 0..30 {
        duel.ticks(1);
        let active = duel.screen.effects("life_stealer_health_steal");
        max_at_once = max_at_once.max(active.len());
        drawn_particles = drawn_particles.max(duel.screen.drawn("life_stealer_health_steal"));
        for eff in active {
            gain_numbers.push(eff.points[1]);
        }
    }
    let max_hp_after = duel.read(duel.own(), |u| u.max_hp);
    let gained = max_hp_after.saturating_sub(max_hp_before);
    duel.expect_heard(&[("Hero_LifeStealer.Consume", 1)]);
    expect_that(
        (gained, max_at_once, drawn_particles, &gain_numbers),
        gained == 2
            && max_at_once == 2
            && drawn_particles > 0
            && !gain_numbers.is_empty()
            && gain_numbers.iter().all(|cp1| *cp1 == [11.0, 0.0, 0.0]),
        "Consuming a host creep raises two +1 (CP1=[11,0,0]) life_stealer_health_steal numbers, one per dying creep",
    );
}

#[test]
#[ignore = "red: GD-G15-026: a mend that finds nothing to mend is not told"]
fn a_mend_is_told_in_full_over_one_who_lacks_no_health() {
    use super::super::{
        duel::{Aim, Duel},
        hud_heroes::{expect_that, hero},
    };
    let mut duel = Duel::against(hero("omniknight"), HeroId::AXE, [400, 0]);
    let (hp, max_hp) = duel.read(duel.own(), |u| (u.hp, u.max_hp));
    expect(
        hp,
        Expected::contract("Omniknight starts at full health", max_hp),
    );
    duel.screen.forget();
    duel.cast("omniknight_purification", Aim::Own);
    let mut told = Vec::new();
    for _ in 0..30 {
        duel.ticks(1);
        for floater in duel.screen.presenter.client().floaters().shown() {
            if floater.kind == FloaterKind::Heal {
                told.push(floater.amount);
            }
        }
    }
    expect_that(
        (
            duel.screen.heard("Hero_Omniknight.Purification"),
            duel.screen.peak(),
        ),
        duel.screen.heard("Hero_Omniknight.Purification") > 0 && duel.screen.peak() > 0.05,
        "Purification is heard",
    );
    expect_that(
        &told,
        told.contains(&300),
        "Purification on a full-health hero displays the full +300 heal floater",
    );
    drop(duel);

    let mut oracle = Duel::against(hero("oracle"), HeroId::AXE, [400, 0]);
    oracle.screen.forget();
    oracle.cast("oracle_purifying_flames", Aim::Own);
    let mut flames_heals = Vec::new();
    for _ in 0..45 {
        oracle.ticks(1);
        for floater in oracle.screen.presenter.client().floaters().shown() {
            if floater.kind == FloaterKind::Heal {
                flames_heals.push(floater.amount);
            }
        }
    }
    expect(
        flames_heals,
        Expected::contract(
            "Purifying Flames HoT does not emit heal floaters",
            Vec::<u32>::new(),
        ),
    );
}
