//! What a player sees on the ground at once of what they do: the marks they set, and the ring around
//! whom they have chosen.
use super::{
    aims::{demo_of, pixel, press},
    gpu_permit,
    looks::hold,
    screen::{Screen, at},
};
use dotaoss_proto::{EntityId, Vec2};
use gemdota_assets::constants::SELECTION_SELECTED_RING_PARTICLE;
use gemdota_client::effects::LiveEffect;
use gemdota_engine::api::Gesture;
use gemdota_present::Modifiers;
use gemdota_testkit::{
    Expected,
    capture::{looks::aim_places, world_actors::on_map},
    expect,
};

fn effects<'a>(screen: &'a Screen, system: &'a str) -> impl Iterator<Item = &'a LiveEffect> {
    let effects = screen.presenter.client().live_effects();
    effects.filter(move |effect| &*effect.tree.definition.path == system)
}

fn pixels_near(screen: &Screen, [x, y]: [u32; 2], is_it: impl Fn([i32; 3]) -> bool) -> usize {
    const REACH: usize = 40;
    let corner = [x, y].map(|side| (side as usize).saturating_sub(REACH));
    let part = [corner[0], corner[1], 2 * REACH, 2 * REACH];
    let colours = screen.colours(part).into_iter();
    colours
        .filter(|colour| is_it(colour.map(i32::from)))
        .count()
}

/// The middle of the minimap is the middle of the map.
#[test]
fn a_mark_set_on_the_minimap_with_alt_stands_on_the_ground_at_once() {
    const SYSTEM: &str = "particles/ui_mouseactions/ping_world.vpcf";
    let _gpu = gpu_permit();
    let mut screen = demo_of("npc_dota_hero_pudge");
    let [x, y] = on_map([0, 0]);
    let middle = Vec2::from_ints(x, y);
    screen.presenter.focus_point(at(screen.now), middle);
    for _ in 0..20 {
        screen.settle();
    }
    let is_blue = |[red, _, blue]: [i32; 3]| blue - red > 90;
    let place = pixel(&screen, middle, 0);
    let before = (
        effects(&screen, SYSTEM).count(),
        pixels_near(&screen, place, is_blue),
    );
    let alt = Modifiers {
        alt: true,
        ..Modifiers::default()
    };
    let minimap = screen.middle_of(&["minimap"]);
    screen.key("AltLeft", alt, true);
    for gesture in [Gesture::Move, Gesture::Down, Gesture::Up] {
        screen.hand(gesture, minimap);
    }
    screen.key("AltLeft", Modifiers::default(), false);
    for _ in 0..12 {
        screen.settle();
    }
    screen.save("mark_by_hand");
    let marks: Vec<_> = effects(&screen, SYSTEM).collect();
    let [mark] = marks[..] else {
        panic!("one mark, not {}", marks.len());
    };
    let set = mark.points[gemdota_particles::CpIndex::ORIGIN].pos;
    let off = [set.x - x as f32, set.y - y as f32].map(f32::abs);
    let shown = pixels_near(&screen, place, is_blue);
    expect(
        before,
        Expected::contract("no mark, nothing of its colour", (0, 0)),
    );
    let is_there = off.iter().all(|side| *side < 250.0);
    hold("the mark is where the minimap was pressed", is_there, set);
    hold("the mark is seen", shown > 300, shown);
}

fn hero(screen: &Screen) -> EntityId {
    let shown = screen.presenter.match_snapshot(at(screen.now));
    shown.selected_unit.expect("a hero is chosen")
}

/// Nothing on the ground may tell where one has gone.
#[test]
fn the_ring_around_a_hero_goes_with_the_body_and_comes_back_with_it() {
    let _gpu = gpu_permit();
    let mut screen = demo_of("npc_dota_hero_riki");
    for _ in 0..20 {
        screen.settle();
    }
    let has = |screen: &Screen| {
        let shown = screen.presenter.match_snapshot(at(screen.now));
        let frame = shown.frame.as_ref().expect("the match is on");
        let is_there = frame
            .unit(hero(screen))
            .is_some_and(|unit| unit.observation().has_world_body());
        let rings = effects(screen, SELECTION_SELECTED_RING_PARTICLE);
        (is_there, rings.filter(|ring| !ring.is_let_go()).count())
    };
    let before = has(&screen);
    let [_, stands] = aim_places();
    press(&mut screen, "KeyE");
    let target = pixel(&screen, stands + Vec2::from_ints(150, 0), 0);
    for gesture in [Gesture::Move, Gesture::Down, Gesture::Up] {
        screen.hand(gesture, target);
    }
    let mut seen = vec![before];
    for _ in 0..400 {
        screen.settle();
        let now = has(&screen);
        if seen.last() != Some(&now) {
            seen.push(now);
        }
    }
    expect(
        seen,
        Expected::contract(
            "a ring for as long as there is a body, before and after",
            vec![(true, 1), (false, 0), (true, 1)],
        ),
    );
}

fn minimap_state(screen: &Screen) -> std::sync::Arc<gemdota_ui::hud::Minimap> {
    let ui = screen.ui();
    let id = ui.resolve(ui.root(), "minimap").expect("minimap");
    ui.panel(id)
        .expect("minimap")
        .map
        .clone()
        .expect("minimap data")
}

fn alt_click(screen: &mut Screen, pt: [u32; 2]) {
    let alt = Modifiers {
        alt: true,
        ..Modifiers::default()
    };
    screen.key("AltLeft", alt, true);
    screen.settle();
    for gesture in [Gesture::Move, Gesture::Down, Gesture::Up] {
        screen.hand(gesture, pt);
    }
    screen.settle();
    screen.key("AltLeft", Modifiers::default(), false);
}

#[test]
fn a_creep_in_hand_and_a_foe_under_the_mouse_have_rings_of_their_size() {
    use super::{duel::Duel, hud_heroes::step_ticks};
    use dotaoss_proto::{Cheat, DemoUnit, HeroId, NeutralId, Team};
    use gemdota_engine::api::Input;

    let mut duel = Duel::alone(HeroId::CHAOS_KNIGHT);
    let middle = duel.read(duel.own(), |u| u.pos);
    let away = middle + Vec2::from_ints(-700, -500);
    duel.cheat(Cheat::Teleport { at: away });
    duel.screen
        .presenter
        .focus_point(at(duel.screen.now), middle);
    let foe = duel.summon(HeroId::AXE, true, [300, 0]);
    duel.cheat(Cheat::Teleport { at: away });
    let khan_id = NeutralId::from_key("npc_dota_neutral_centaur_khan").expect("centaur khan");
    duel.cheat(Cheat::SpawnUnit {
        unit: DemoUnit::Neutral { id: khan_id },
        team: Team::Radiant,
        at: middle,
    });
    duel.ticks(20);
    let khan = duel
        .units(|u| {
            u.template
                .and_then(|t| t.key())
                .is_some_and(|k| k.contains("neutral_centaur_khan"))
                .then_some(u.id)
        })
        .into_iter()
        .next()
        .expect("Centaur Khan");
    let now = at(duel.screen.now);
    let stamp = duel
        .screen
        .presenter
        .match_snapshot(now)
        .frame
        .expect("frame")
        .presented();
    duel.screen
        .presenter
        .input(now, Input::Select(stamp, khan))
        .expect("select Centaur Khan");
    duel.ticks(4);
    let axe_pos = duel.read(foe, |u| u.pos);
    let pt = pixel(&duel.screen, axe_pos, 120);
    duel.screen.hand(Gesture::Move, pt);
    step_ticks(&mut duel.screen, 4);

    let mut rings: Vec<(f32, [f32; 3])> = duel
        .screen
        .effects("selected_ring")
        .into_iter()
        .map(|ring| (ring.points[2][0], ring.points[1]))
        .collect();
    rings.sort_by(|a, b| a.0.total_cmp(&b.0));
    expect(
        rings,
        Expected::contract(
            "red ring under hovered Axe (70) and white ring under selected Centaur Khan (80)",
            vec![(70.0, [255.0, 0.0, 0.0]), (80.0, [255.0; 3])],
        ),
    );
}

#[test]
#[ignore = "red: GD-G20-001: a click on the ground with Alt held pings nothing"]
fn a_click_on_the_ground_with_alt_held_sets_a_ping_that_is_seen_and_heard() {
    use super::duel::Duel;
    use dotaoss_proto::HeroId;
    let mut duel = Duel::alone(HeroId::SNIPER);
    duel.ticks(10);
    duel.screen.forget();
    alt_click(&mut duel.screen, [1160, 430]);
    duel.ticks(10);
    let drawn_pings: u32 = duel
        .screen
        .presenter
        .effect_snapshots()
        .into_iter()
        .filter(|e| {
            e.root
                .rsplit('/')
                .next()
                .is_some_and(|n| n.starts_with("ping_"))
        })
        .flat_map(|e| e.draws)
        .map(|d| d.count)
        .sum();
    let found = (
        drawn_pings > 0,
        duel.screen.heard("General.Ping"),
        minimap_state(&duel.screen).pings.len(),
        duel.screen.peak() > 0.05,
    );
    expect(
        found,
        Expected::contract(
            "Alt+click on the ground draws a world ping, plays General.Ping, and marks the minimap",
            (true, 1, 1, true),
        ),
    );
}

#[test]
#[ignore = "red: GD-G20-002: pings that come from the server never reach the minimap"]
fn a_ping_of_ones_own_side_is_marked_on_the_minimap() {
    use super::{duel::Duel, hud_heroes::expect_that};
    use dotaoss_proto::{HeroId, Ping, PingAt, PingKind};
    use gemdota_engine::api::Input;

    const ALL_KINDS: [(PingKind, &str, [i32; 2]); 8] = [
        (PingKind::Danger, "General.PingWarning", [400, 200]),
        (PingKind::Attack, "General.PingAttack", [-400, 200]),
        (PingKind::OnMyWay, "General.Ping", [350, -200]),
        (PingKind::EnemyVision, "General.PingEnemyWard", [-350, -200]),
        (PingKind::NeedVision, "General.PingFriendlyWard", [250, 350]),
        (PingKind::Defend, "General.PingDefense", [-250, 350]),
        (PingKind::Gather, "General.Ping", [250, -350]),
        (PingKind::Regular, "General.Ping", [-250, -350]),
    ];

    let mut duel = Duel::alone(HeroId::SNIPER);
    duel.ticks(10);
    let minimap_click = duel.screen.middle_of(&["minimap"]);
    let mut counts = Vec::new();
    for (kind, sound, offset) in ALL_KINDS {
        // Wait out any previous minimap ping before sending the next kind.
        duel.ticks(100);
        duel.screen.forget();
        if kind == PingKind::Regular {
            // The client intentionally ignores the server echo of the player's own Regular ping
            // because it shows it immediately on Alt+click; trigger it the same way a player does.
            alt_click(&mut duel.screen, minimap_click);
        } else {
            let spot = duel.read(duel.own(), |u| u.pos) + Vec2::from_ints(offset[0], offset[1]);
            duel.screen
                .presenter
                .input(
                    at(duel.screen.now),
                    Input::Ping(Ping {
                        kind,
                        at: PingAt::Spot(spot),
                    }),
                )
                .expect("send ping");
        }
        duel.ticks(12);
        let has_world_ping = duel.screen.presenter.client().live_effects().any(|e| {
            e.tree
                .definition
                .path
                .rsplit('/')
                .next()
                .is_some_and(|n| n.starts_with("ping_"))
        });
        expect_that(
            (kind, has_world_ping),
            has_world_ping,
            "ping spawns a world ping effect",
        );
        duel.expect_heard(&[(sound, 1)]);
        counts.push((kind, minimap_state(&duel.screen).pings.len()));
    }
    let expected: Vec<(PingKind, usize)> = ALL_KINDS.iter().map(|&(k, _, _)| (k, 1)).collect();
    expect(
        counts,
        Expected::contract(
            "every PingKind places exactly one mark on the minimap",
            expected,
        ),
    );
}

#[test]
#[ignore = "red: GD-G20-003: a ping on the minimap is yellow for everybody"]
fn a_ping_on_the_minimap_has_the_colour_of_its_player() {
    use super::duel::Duel;
    use dotaoss_proto::{HeroId, Ping, PingAt, PingKind};
    use gemdota_engine::api::Input;

    let mut duel = Duel::alone(HeroId::SNIPER);
    duel.ticks(10);
    let own = gemdota_assets::constants::PLAYER_RGBA[0];
    let minimap_center_click = |screen: &Screen| {
        let ui = screen.ui();
        let map_id = ui.resolve(ui.root(), "minimap").expect("minimap");
        let bounds = ui.panel(map_id).expect("minimap").geometry.bounds();
        let [x, y, w, h] = ui.viewport().physical(bounds).map(|v| v.raw() / 64);
        let [sw, sh] = screen.size.map(|s| s as i32);
        let x0 = x.clamp(0, sw);
        let y0 = y.clamp(0, sh);
        let w0 = ((x + w).clamp(x0, sw) - x0).max(1);
        let h0 = ((y + h).clamp(y0, sh) - y0).max(1);
        [(x0 + w0 * 3 / 4) as u32, (y0 + h0 / 2) as u32]
    };

    // Regular ping via Alt+click on the minimap.
    duel.screen.forget();
    let click = minimap_center_click(&duel.screen);
    alt_click(&mut duel.screen, click);
    duel.ticks(6);
    duel.expect_heard(&[("General.Ping", 1)]);
    let regular_pings = minimap_state(&duel.screen).pings.clone();
    let regular_colors: Vec<[u8; 4]> = regular_pings.iter().map(|p| p.color).collect();
    let regular_icon = regular_pings.first().and_then(|p| p.icon.clone());

    // Danger ping carries the player's own colour and a distinct Danger sign (not the Regular icon).
    duel.ticks(100);
    duel.screen.forget();
    let spot = duel.read(duel.own(), |u| u.pos) + Vec2::from_ints(400, 200);
    duel.screen
        .presenter
        .input(
            at(duel.screen.now),
            Input::Ping(Ping {
                kind: PingKind::Danger,
                at: PingAt::Spot(spot),
            }),
        )
        .expect("send danger ping");
    duel.ticks(12);
    duel.expect_heard(&[("General.PingWarning", 1)]);
    let danger_pings = minimap_state(&duel.screen).pings.clone();
    let danger_colors: Vec<[u8; 4]> = danger_pings.iter().map(|p| p.color).collect();
    let danger_icon = danger_pings.first().and_then(|p| p.icon.clone());
    let has_distinct_kind_sign =
        regular_icon.is_some() && danger_icon.is_some() && danger_icon != regular_icon;
    expect(
        (regular_colors, danger_colors, has_distinct_kind_sign),
        Expected::contract(
            "minimap pings use the player's own colour and show the sign of their kind",
            (vec![own], vec![own], true),
        ),
    );
}

#[test]
#[ignore = "red: GD-G20-012: a teleport is marked as a ping of a colour of its own"]
fn a_teleport_is_marked_on_the_minimap_in_the_colour_of_its_player() {
    use super::{
        hud_heroes::{expect_that, roster_pack, step_ticks},
        screen::LOADING,
    };
    use dotaoss_proto::{Cheat, HeroId, ItemSlot, MapId, SlotId, Target};
    use gemdota_engine::api::{Action, Phase};

    let _gpu = gpu_permit();
    let mut screen = Screen::new(roster_pack(), [1920, 1080]);
    for _ in 0..LOADING {
        screen.settle();
    }
    screen
        .presenter
        .client_mut()
        .launch_demo_on(at(screen.now), HeroId::SNIPER, MapId::DOTA)
        .expect("demo on match map");
    for _ in 0..900 {
        screen.settle();
        if screen.presenter.phase() == Phase::Playing {
            break;
        }
    }
    screen.listen();
    screen.order(Action::Setup(Cheat::StartGame));
    screen.order(Action::Setup(Cheat::Wtf { on: true }));
    step_ticks(&mut screen, 10);
    let home = screen
        .presenter
        .match_snapshot(at(screen.now))
        .frame
        .expect("frame")
        .hero(SlotId::of::<0>())
        .expect("own hero")
        .observation()
        .pos;
    let [x, y] = on_map([-1100, -700]);
    screen.order(Action::Setup(Cheat::Teleport {
        at: Vec2::from_ints(x, y),
    }));
    step_ticks(&mut screen, 30);
    expect(
        minimap_state(&screen).pings.is_empty(),
        Expected::contract("no minimap ping before teleport", true),
    );
    let tp_ring_quad_width = |screen: &Screen| -> Option<i32> {
        let ui = screen.ui();
        let map_id = ui.resolve(ui.root(), "minimap").expect("minimap");
        let panel = ui.panel(map_id).expect("minimap");
        let map = panel.map.as_ref()?;
        let tp = map.pings.first()?;
        let map_box = panel.geometry.content_box;
        let cx = map_box.origin[0].raw() + tp.center[0].apply(map_box.size[0]).raw();
        let cy = map_box.origin[1].raw() + tp.center[1].apply(map_box.size[1]).raw();
        let [px, py, _, _] = ui.viewport().physical(gemdota_ui::Rect {
            origin: [
                gemdota_ui::LayoutUnit::from_raw(cx),
                gemdota_ui::LayoutUnit::from_raw(cy),
            ],
            size: [gemdota_ui::LayoutUnit::ZERO; 2],
        });
        // Find the drawn quad on #minimap centered at the teleport ping with matching color.
        ui.draw_list()
            .quads()
            .iter()
            .filter(|q| q.panel == map_id && q.tint[..3] == tp.color[..3])
            .filter(|q| {
                let qcx = (q.corners[0][0] + q.corners[2][0]) / 2;
                let qcy = (q.corners[0][1] + q.corners[2][1]) / 2;
                qcx.abs_diff(px.raw()) <= 128 && qcy.abs_diff(py.raw()) <= 128
            })
            .map(|q| (q.corners[1][0] - q.corners[0][0]).abs())
            .max()
    };
    screen.forget();
    screen.order(Action::Use(ItemSlot::TOWN_PORTAL, Target::Pos(home)));
    // Wait until a fresh teleport animation cycle begins (low progress) so early < late does not wrap.
    let mut early = Vec::new();
    let mut early_width = None;
    for _ in 0..35 {
        step_ticks(&mut screen, 1);
        let pings = minimap_state(&screen).pings.clone();
        if pings.first().is_some_and(|p| p.progress.raw() < 20_000) {
            early = pings;
            early_width = tp_ring_quad_width(&screen);
            break;
        }
    }
    step_ticks(&mut screen, 12);
    let late = minimap_state(&screen).pings.clone();
    let late_width = tp_ring_quad_width(&screen);
    expect_that(screen.peak(), screen.peak() > 0.05, "teleport is audible");
    let colours: Vec<[u8; 4]> = early.iter().map(|m| m.color).collect();
    let own = gemdota_assets::constants::PLAYER_RGBA[0];
    let ring_closes_in = early_width.zip(late_width).is_some_and(|(w0, w1)| w1 < w0);
    expect(
        (colours, early_width, late_width, ring_closes_in, late.len()),
        Expected::contract(
            "teleport mark on minimap uses the player's colour and its drawn ring visually closes in",
            (vec![own], early_width, late_width, true, 1),
        ),
    );
}
