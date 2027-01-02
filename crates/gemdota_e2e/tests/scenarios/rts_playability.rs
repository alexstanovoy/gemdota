//! Commit 5 deterministic E2E tests:
//! - 3D picking fallback for units/towers without `pick_mesh`
//! - Transparent HUD wrapper pass-through audit (open battlefield clicks never swallowed as `Hover::Panel`)
//! - Multi-unit RTS selection: left-click, drag marquee, `Shift+Click`, `Tab`, `F1`/`F2`, double-tap `F1` center
//! - Multi-unit `RoutedOrder { unit: Some(id) }` & enemy inspection without ordering
//! - Ground-conforming 3D rings, Dota 7029 `HealthBarOffset` + `ProjectileModel` KV cook, overhead HP/MP bars
//! - Auto-attack `.vpcf` projectile emission (`proj.inflictor == None`) for ranged hero, ranged creep, and tower
use dotaoss_proto::{Cheat, HeroId, SlotId, UnitKind, Vec2};
use gemdota_client::{
    Client, HostEvent, Modifiers,
    world_overlay::{WorldOverlayArt, WorldOverlayContext, WorldOverlayStage, unit_ring_radius},
};
use gemdota_cooker::{Catalog, CookOptions, HeroSelection, Install, MapChoice};
use gemdota_draw::SpriteShape;
use gemdota_engine::api::{Action, AllyClick, Clock, Control, Gesture, Hover, Input, MatchHud};
use gemdota_feed::Match;
use gemdota_testkit::{Expected, Manual, expect, panorama};
use gemdota_ui::{
    DocumentId, Pointer, UiTime, Viewport,
    hud::{Hud, WorldBars},
};
use std::collections::{BTreeMap, BTreeSet};

fn project_unit_px(
    client: &Client,
    at: gemdota_engine::api::Instant,
    pos: Vec2,
    z_lift: i32,
) -> [u32; 2] {
    let snap = client.session().snapshot(at);
    let hero_pos = snap
        .frame
        .as_ref()
        .and_then(|f| f.hero(SlotId::of::<0>()))
        .map(|h| h.observation().pos);
    let cam = client
        .camera()
        .camera(at, [1280, 720], client.terrain(), hero_pos)
        .expect("camera");
    let z = client.terrain().height_at(pos);
    let ([sx, sy], _) = cam
        .project_screen_q6([
            i64::from(pos.x.raw),
            i64::from(pos.y.raw),
            i64::from(z.raw) + (i64::from(z_lift) << 16),
        ])
        .expect("unit on screen");
    [
        (sx / 64).clamp(0, 1279) as u32,
        (sy / 64).clamp(0, 719) as u32,
    ]
}

#[test]
fn stock_hud_open_battlefield_passes_clicks_through_to_world() {
    let mut clock = Clock::new(Manual::default());
    let t0 = clock.now().expect("t0");
    let mut client = Client::new(Match::network(), t0, [1280, 720]);
    client
        .launch_demo(t0, HeroId::SHADOW_FIEND)
        .expect("launch demo");
    client.advance_frame(t0).expect("advance");

    let stock = panorama::install().mount(
        DocumentId::new(501).expect("doc id"),
        Viewport::new(1280, 720).expect("viewport"),
        UiTime::ZERO,
    );
    let mut hud = MatchHud::new(Hud::with_history(stock, 8, &[], 8).expect("mount stock HUD"));
    let snap = client.session().snapshot(t0);
    hud.bind(&snap, client.session().app().quotes_for(&snap))
        .expect("bind HUD");

    let mut swallowed: Vec<([i32; 2], String)> = Vec::new();
    for [px, py] in [
        [640, 360],
        [420, 280],
        [860, 280],
        [360, 420],
        [920, 420],
        [640, 220],
        [640, 480],
    ] {
        let pt = hud.ui().viewport().point(px, py);
        if let Some(hit) = hud.ui().hit_test(pt) {
            let panel = hud.ui().panel(hit).expect("panel");
            swallowed.push((
                [px, py],
                format!("{}#{}", panel.kind, panel.name.as_deref().unwrap_or("")),
            ));
        }
    }
    expect(
        swallowed,
        Expected::contract(
            "transparent HUD containers must never swallow open-world clicks",
            Vec::<([i32; 2], String)>::new(),
        ),
    );
}

#[test]
fn rts_selection_picking_fallback_marquee_shift_tab_f1_f2_multi_unit_orders_and_enemy_inspect() {
    let mut clock = Clock::new(Manual::default());
    let t0 = clock.now().expect("t0");
    let mut client = Client::new(Match::network(), t0, [1280, 720]);
    client
        .launch_demo(t0, HeroId::SHADOW_FIEND)
        .expect("launch SF demo");
    client.advance_frame(t0).expect("initial frame");

    let (sf_id, sf_pos, stamp0) = {
        let snap = client.session().snapshot(t0);
        let f = snap.frame.as_ref().expect("frame");
        let h = f.hero(SlotId::of::<0>()).expect("SF");
        (h.observation().id, h.observation().pos, f.presented())
    };

    // Spawn a controllable allied hero (Axe) and an enemy hero (Lina) right beside SF via cheats.
    let ally_spawn = Vec2 {
        x: dotaoss_proto::Fixed {
            raw: sf_pos.x.raw + (180 << 16),
        },
        y: sf_pos.y,
    };
    let enemy_spawn = Vec2 {
        x: dotaoss_proto::Fixed {
            raw: sf_pos.x.raw - (220 << 16),
        },
        y: sf_pos.y,
    };
    clock.port_mut().nanos += 10_000_000;
    let t_cheat = clock.now().expect("t_cheat");
    client
        .input(
            t_cheat,
            Input::Play(
                stamp0,
                Action::Setup(Cheat::CreateHero {
                    hero: HeroId::AXE,
                    enemy: false,
                    at: ally_spawn,
                }),
            ),
        )
        .expect("spawn controllable ally");
    client
        .input(
            t_cheat,
            Input::Play(
                stamp0,
                Action::Setup(Cheat::CreateHero {
                    hero: HeroId::LINA,
                    enemy: true,
                    at: enemy_spawn,
                }),
            ),
        )
        .expect("spawn enemy");
    for _ in 0..4 {
        clock.port_mut().nanos += 33_333_334;
        let t = clock.now().expect("step");
        client.advance_frame(t).expect("advance");
    }
    let t1 = clock.now().expect("t1");
    let (ally_id, ally_pos, enemy_id, enemy_pos, tower_id, tower_pos) = {
        let snap = client.session().snapshot(t1);
        let f = snap.frame.as_ref().expect("frame");
        let ally = f
            .units()
            .find(|u| u.observation().hero == Some(HeroId::AXE))
            .expect("spawned ally");
        let enemy = f
            .units()
            .find(|u| u.observation().hero == Some(HeroId::LINA))
            .expect("spawned enemy");
        let tower = f
            .units()
            .find(|u| u.observation().kind == UnitKind::Tower)
            .expect("demo tower");
        (
            ally.observation().id,
            ally.observation().pos,
            enemy.observation().id,
            enemy.observation().pos,
            tower.observation().id,
            tower.observation().pos,
        )
    };

    // 1. Tower picking fallback works with zero rigs/pick_mesh mounted!
    client.focus_point(t1, tower_pos);
    clock.port_mut().nanos += 16_000_000;
    let t_tower = clock.now().expect("t_tower");
    let tower_px = project_unit_px(&client, t_tower, tower_pos, 120);
    let hover = client
        .on_event(
            t_tower,
            HostEvent::Pointer {
                source: Pointer::Mouse,
                gesture: Gesture::Down,
                pixel: tower_px,
                shift: false,
            },
        )
        .expect("tower down");
    client
        .on_event(
            t_tower,
            HostEvent::Pointer {
                source: Pointer::Mouse,
                gesture: Gesture::Up,
                pixel: tower_px,
                shift: false,
            },
        )
        .expect("tower up");
    expect(
        (hover, client.session().snapshot(t_tower).selected_unit),
        Expected::contract(
            "3D picking fallback clicks and selects tower without pick_mesh",
            (Some(Hover::Unit(tower_id)), Some(tower_id)),
        ),
    );

    // 2. Single-tap F1 selects own hero without snapping camera; double-tap F1 centers camera!
    clock.port_mut().nanos += 500_000_000;
    let t_f1_first = clock.now().expect("t_f1_first");
    client
        .on_event(
            t_f1_first,
            HostEvent::Key {
                code: "F1",
                modifiers: Modifiers::default(),
                down: true,
                repeat: false,
            },
        )
        .expect("F1 first tap");
    let focus_after_one_tap = client
        .camera()
        .focus_point(t_f1_first, client.terrain(), Some(sf_pos))
        .raw();
    let dist_one_tap = ((focus_after_one_tap[0] - i64::from(sf_pos.x.raw)) >> 16).abs()
        + ((focus_after_one_tap[1] - i64::from(sf_pos.y.raw)) >> 16).abs();
    clock.port_mut().nanos += 150_000_000;
    let t_f1_second = clock.now().expect("t_f1_second");
    client
        .on_event(
            t_f1_second,
            HostEvent::Key {
                code: "F1",
                modifiers: Modifiers::default(),
                down: true,
                repeat: false,
            },
        )
        .expect("F1 double tap");
    client
        .on_event(
            t_f1_second,
            HostEvent::Key {
                code: "F1",
                modifiers: Modifiers::default(),
                down: false,
                repeat: false,
            },
        )
        .expect("F1 release");
    let focus_after_two_taps = client
        .camera()
        .focus_point(t_f1_second, client.terrain(), Some(sf_pos))
        .raw();
    let dist_two_taps = ((focus_after_two_taps[0] - i64::from(sf_pos.x.raw)) >> 16).abs()
        + ((focus_after_two_taps[1] - i64::from(sf_pos.y.raw)) >> 16).abs();
    expect(
        (
            client.session().snapshot(t_f1_second).selected_unit,
            dist_one_tap > 100,
            dist_two_taps <= 4,
        ),
        Expected::contract(
            "F1 selects SF on first tap and centers camera on double-tap within 400ms",
            (Some(sf_id), true, true),
        ),
    );

    // 2b. Single-tap F2 selects the player's courier; double-tap F2 centers camera on courier!
    if let Some((courier_id, courier_pos)) = {
        let snap = client.session().snapshot(t_f1_second);
        snap.frame.as_ref().and_then(|f| {
            f.units().find_map(|u| {
                let o = u.observation();
                (o.kind == UnitKind::Courier && o.owner == Some(SlotId::of::<0>()))
                    .then_some((o.id, o.pos))
            })
        })
    } {
        clock.port_mut().nanos += 500_000_000;
        let t_f2_first = clock.now().expect("t_f2_first");
        client
            .on_event(
                t_f2_first,
                HostEvent::Key {
                    code: "F2",
                    modifiers: Modifiers::default(),
                    down: true,
                    repeat: false,
                },
            )
            .expect("F2 first tap");
        let selected_f2 = client.session().snapshot(t_f2_first).selected_unit;
        clock.port_mut().nanos += 150_000_000;
        let t_f2_second = clock.now().expect("t_f2_second");
        client
            .on_event(
                t_f2_second,
                HostEvent::Key {
                    code: "F2",
                    modifiers: Modifiers::default(),
                    down: true,
                    repeat: false,
                },
            )
            .expect("F2 double tap");
        let focus_f2 = client
            .camera()
            .focus_point(t_f2_second, client.terrain(), Some(sf_pos))
            .raw();
        let dist_f2 = ((focus_f2[0] - i64::from(courier_pos.x.raw)) >> 16).abs()
            + ((focus_f2[1] - i64::from(courier_pos.y.raw)) >> 16).abs();
        expect(
            (selected_f2, dist_f2 <= 4),
            Expected::contract(
                "F2 selects own courier on tap and centers camera on double-tap",
                (Some(courier_id), true),
            ),
        );
        // Re-select SF and re-center before Shift+Click step.
        clock.port_mut().nanos += 500_000_000;
        let t_back1 = clock.now().expect("t_back1");
        client
            .on_event(
                t_back1,
                HostEvent::Key {
                    code: "F1",
                    modifiers: Modifiers::default(),
                    down: true,
                    repeat: false,
                },
            )
            .expect("F1 back 1");
        clock.port_mut().nanos += 150_000_000;
        let t_back2 = clock.now().expect("t_back2");
        client
            .on_event(
                t_back2,
                HostEvent::Key {
                    code: "F1",
                    modifiers: Modifiers::default(),
                    down: true,
                    repeat: false,
                },
            )
            .expect("F1 back 2");
        client
            .on_event(
                t_back2,
                HostEvent::Key {
                    code: "F1",
                    modifiers: Modifiers::default(),
                    down: false,
                    repeat: false,
                },
            )
            .expect("F1 back release");
    }

    // 3. Shift+Left-Click toggles controllable ally into selection group; Tab cycles active unit!
    clock.port_mut().nanos += 16_000_000;
    let t_shift = clock.now().expect("t_shift");
    let ally_px = project_unit_px(&client, t_shift, ally_pos, 60);
    client
        .on_event(
            t_shift,
            HostEvent::Pointer {
                source: Pointer::Mouse,
                gesture: Gesture::Down,
                pixel: ally_px,
                shift: true,
            },
        )
        .expect("shift down");
    client
        .on_event(
            t_shift,
            HostEvent::Pointer {
                source: Pointer::Mouse,
                gesture: Gesture::Up,
                pixel: ally_px,
                shift: true,
            },
        )
        .expect("shift up");
    let group_after_shift: Vec<_> = client.session().snapshot(t_shift).selected_units.to_vec();
    let active_before_tab = client.session().snapshot(t_shift).selected_unit;
    clock.port_mut().nanos += 16_000_000;
    let t_tab = clock.now().expect("t_tab");
    client
        .on_event(
            t_tab,
            HostEvent::Key {
                code: "Tab",
                modifiers: Modifiers::default(),
                down: true,
                repeat: false,
            },
        )
        .expect("Tab cycle");
    let active_after_tab = client.session().snapshot(t_tab).selected_unit;
    expect(
        (
            group_after_shift.len(),
            group_after_shift.contains(&sf_id) && group_after_shift.contains(&ally_id),
            active_before_tab,
            active_after_tab,
        ),
        Expected::contract(
            "Shift+Click builds 2-unit controllable group and Tab cycles active sub-selected unit",
            (2, true, Some(sf_id), Some(ally_id)),
        ),
    );

    // 4. Right-click ground issues multi-unit move orders so BOTH SF AND controllable ally move!
    clock.port_mut().nanos += 16_000_000;
    let t_move = clock.now().expect("t_move");
    client
        .on_event(
            t_move,
            HostEvent::Pointer {
                source: Pointer::Mouse,
                gesture: Gesture::Context(AllyClick::Follow),
                pixel: [640, 180],
                shift: false,
            },
        )
        .expect("group right-click move");
    for _ in 0..35 {
        clock.port_mut().nanos += 33_333_334;
        let t = clock.now().expect("step");
        client.advance_frame(t).expect("advance");
    }
    let t_moved = clock.now().expect("t_moved");
    let (sf_moved, ally_moved) = {
        let snap = client.session().snapshot(t_moved);
        let f = snap.frame.as_ref().expect("frame");
        let p_sf = f.unit(sf_id).expect("SF").observation().pos;
        let p_ally = f.unit(ally_id).expect("ally").observation().pos;
        let d_sf =
            ((p_sf.x.raw - sf_pos.x.raw) >> 16).abs() + ((p_sf.y.raw - sf_pos.y.raw) >> 16).abs();
        let d_ally = ((p_ally.x.raw - ally_pos.x.raw) >> 16).abs()
            + ((p_ally.y.raw - ally_pos.y.raw) >> 16).abs();
        (d_sf > 80, d_ally > 80)
    };
    expect(
        (sf_moved, ally_moved),
        Expected::contract(
            "multi-unit group order moves both own hero and controllable ally via unit: Some(id)",
            (true, true),
        ),
    );

    // 5. Left-drag marquee box selects controllable units and excludes enemy hero!
    let (sf_cur, enemy_cur) = {
        let snap = client.session().snapshot(t_moved);
        let f = snap.frame.as_ref().expect("frame");
        (
            f.unit(sf_id).expect("sf").observation().pos,
            f.unit(enemy_id).expect("enemy").observation().pos,
        )
    };
    client.focus_point(t_moved, sf_cur);
    clock.port_mut().nanos += 16_000_000;
    let t_drag = clock.now().expect("t_drag");
    // First select only enemy via click so marquee proves it replaces with controllable units.
    let enemy_px = project_unit_px(&client, t_drag, enemy_cur, 60);
    client
        .on_event(
            t_drag,
            HostEvent::Pointer {
                source: Pointer::Mouse,
                gesture: Gesture::Down,
                pixel: enemy_px,
                shift: false,
            },
        )
        .expect("enemy down");
    client
        .on_event(
            t_drag,
            HostEvent::Pointer {
                source: Pointer::Mouse,
                gesture: Gesture::Up,
                pixel: enemy_px,
                shift: false,
            },
        )
        .expect("enemy up");
    let enemy_selected = client.session().snapshot(t_drag).selected_unit;
    // Select a genuinely non-controllable Dire tower, then verify right-click still routes
    // to the player's own hero without losing control or moving the tower.
    let dire_tower = {
        let snap = client.session().snapshot(t_drag);
        let f = snap.frame.as_ref().unwrap();
        let dt = f
            .units()
            .find(|u| {
                u.observation().kind == UnitKind::Tower
                    && !f.unit_controllable_by(u.observation(), SlotId::of::<0>())
            })
            .expect("uncontrollable tower");
        (dt.observation().id, dt.observation().pos, f.presented())
    };
    let sf_before_inspect_order = sf_cur;
    client
        .input(t_drag, Input::Select(dire_tower.2, dire_tower.0))
        .expect("select uncontrollable tower");
    clock.port_mut().nanos += 16_000_000;
    let t_no_ord = clock.now().expect("t_no_ord");
    client
        .on_event(
            t_no_ord,
            HostEvent::Pointer {
                source: Pointer::Mouse,
                gesture: Gesture::Context(AllyClick::Follow),
                pixel: [720, 300],
                shift: false,
            },
        )
        .expect("right-click while inspecting non-controllable tower falls back to own hero");
    for _ in 0..12 {
        clock.port_mut().nanos += 34_000_000;
        let t = clock.now().expect("step after inspect order");
        client.step_headless(t).expect("step");
    }
    let t_after_inspect = clock.now().expect("t_after_inspect");
    let (sf_moved_while_inspecting_tower, tower_stationary) = {
        let snap = client.session().snapshot(t_after_inspect);
        let f = snap.frame.as_ref().unwrap();
        let sf_now = f.unit(sf_id).unwrap().observation().pos;
        let tower_now = f.unit(dire_tower.0).unwrap().observation().pos;
        (sf_now != sf_before_inspect_order, tower_now == dire_tower.1)
    };
    expect(
        (sf_moved_while_inspecting_tower, tower_stationary),
        Expected::contract(
            "right-click while inspecting non-controllable tower orders own hero and never moves tower",
            (true, true),
        ),
    );
    let (sf_cur, ally_cur) = {
        let snap = client.session().snapshot(t_after_inspect);
        let f = snap.frame.as_ref().unwrap();
        (
            f.unit(sf_id).unwrap().observation().pos,
            f.unit(ally_id).unwrap().observation().pos,
        )
    };
    // Now drag marquee box across the full center screen to grab controllable units!
    let p_sf = project_unit_px(&client, t_after_inspect, sf_cur, 40);
    let p_ally = project_unit_px(&client, t_after_inspect, ally_cur, 40);
    let box_min = [
        p_sf[0].min(p_ally[0]).saturating_sub(40),
        p_sf[1].min(p_ally[1]).saturating_sub(40),
    ];
    let box_max = [
        (p_sf[0].max(p_ally[0]) + 40).min(1279),
        (p_sf[1].max(p_ally[1]) + 40).min(719),
    ];
    clock.port_mut().nanos += 16_000_000;
    let t_box = clock.now().expect("t_box");
    client
        .on_event(
            t_box,
            HostEvent::Pointer {
                source: Pointer::Mouse,
                gesture: Gesture::Down,
                pixel: box_min,
                shift: false,
            },
        )
        .expect("box down");
    client
        .on_event(
            t_box,
            HostEvent::Pointer {
                source: Pointer::Mouse,
                gesture: Gesture::Move,
                pixel: box_max,
                shift: false,
            },
        )
        .expect("box drag");
    client
        .on_event(
            t_box,
            HostEvent::Pointer {
                source: Pointer::Mouse,
                gesture: Gesture::Up,
                pixel: box_max,
                shift: false,
            },
        )
        .expect("box up");
    let box_units = client.session().snapshot(t_box).selected_units.to_vec();
    expect(
        (
            enemy_selected,
            box_units.contains(&sf_id),
            box_units.contains(&ally_id),
            !box_units.contains(&dire_tower.0),
        ),
        Expected::contract(
            "left-click selects enemy/tower for inspection and marquee drag selects controllable units only",
            (Some(enemy_id), true, true, true),
        ),
    );
    // Shift+click uncontrollable tower preserves controllable group;
    // Shift+click re-anchors active unit by identity; CycleSelectedPrev cycles backward.
    let pres_box = client
        .session()
        .snapshot(t_box)
        .frame
        .as_ref()
        .unwrap()
        .presented();
    client
        .input(t_box, Input::ToggleSelect(pres_box, dire_tower.0))
        .expect("shift-click uncontrollable tower keeps group");
    expect(
        client.session().snapshot(t_box).selected_units.to_vec(),
        Expected::contract(
            "Shift+click on uncontrollable unit preserves controllable group",
            box_units.clone(),
        ),
    );
    client
        .input(t_box, Input::CycleSelected)
        .expect("cycle forward to ally");
    let active_after_fwd = client.session().snapshot(t_box).selected_unit;
    expect(
        active_after_fwd,
        Expected::contract("CycleSelected advances active unit to ally", Some(ally_id)),
    );
    client
        .input(t_box, Input::ToggleSelect(pres_box, sf_id))
        .expect("remove sf while ally is active");
    expect(
        client.session().snapshot(t_box).selected_unit,
        Expected::contract(
            "removing non-active hero preserves active unit identity",
            Some(ally_id),
        ),
    );
    client
        .input(t_box, Input::ToggleSelect(pres_box, sf_id))
        .expect("re-add sf while ally stays active");
    expect(
        client.session().snapshot(t_box).selected_unit,
        Expected::contract(
            "re-adding hero into sorted group preserves active unit identity",
            Some(ally_id),
        ),
    );
    client
        .input(t_box, Input::CycleSelectedPrev)
        .expect("cycle backward to sf");
    expect(
        client.session().snapshot(t_box).selected_unit,
        Expected::contract("CycleSelectedPrev cycles backward to sf", Some(sf_id)),
    );
    // Pause & Resume in embedded LocalMatch via DebugPause + resume_debug_pause.
    let tick_before_pause = client.session().app().latest_tick().unwrap().index();
    client
        .input(t_box, Input::Transport(Control::Pause))
        .expect("pause embedded demo");
    let paused_view = client.session().app().pause();
    for _ in 0..5 {
        clock.port_mut().nanos += 34_000_000;
        let t = clock.now().unwrap();
        client.step_headless(t).expect("step while paused");
    }
    let tick_while_paused = client.session().app().latest_tick().unwrap().index();
    let t_resume = clock.now().unwrap();
    client
        .input(t_resume, Input::Transport(Control::Resume))
        .expect("resume embedded demo");
    for _ in 0..5 {
        clock.port_mut().nanos += 34_000_000;
        let t = clock.now().unwrap();
        client.step_headless(t).expect("step after resume");
    }
    let tick_after_resume = client.session().app().latest_tick().unwrap().index();
    let resumed_pause = client.session().app().pause();
    expect(
        (
            paused_view.is_some(),
            tick_while_paused == tick_before_pause,
            tick_after_resume > tick_while_paused,
            resumed_pause.is_none(),
        ),
        Expected::contract(
            "embedded local match pauses cleanly (DebugPause) and resumes advancing ticks",
            (true, true, true, true),
        ),
    );
    let _ = enemy_pos;

    // 6. Verify stock Panorama `WorldBars` (`dota_hud_hero_healthbars.vxml_c` + the marquee)
    //    and cooked KV `RingRadius` resolution on a dedicated underlay surface.
    let stock = panorama::install().mount(
        DocumentId::new(502).expect("doc id"),
        Viewport::new(1280, 720).expect("viewport"),
        UiTime::ZERO,
    );
    let bars = WorldBars::mount(stock).expect("mount native Dota 7029 WorldBars");
    let mut overlay_stage = WorldOverlayStage::default();
    overlay_stage
        .mount(
            bars,
            gemdota_client::world_overlay::WorldOverlayArt::default(),
            Vec::new(),
            Vec::new(),
            BTreeMap::new(),
        )
        .expect("mount world overlay stage");
    let snap = client.session().snapshot(t_box);
    let frame = snap.frame.as_ref().expect("frame");
    let cam = client
        .camera()
        .camera(t_box, [1280, 720], client.terrain(), Some(sf_cur))
        .expect("cam");
    let mut combat_meta = BTreeMap::new();
    combat_meta.insert(
        "npc_dota_hero_nevermore".to_owned(),
        gemdota_assets::UnitCombatMeta {
            name: "npc_dota_hero_nevermore".to_owned(),
            health_bar_offset: Some(200),
            ring_radius: Some(70),
            ..gemdota_assets::UnitCombatMeta::default()
        },
    );
    let sf_sample = frame.hero(SlotId::of::<0>()).expect("SF");
    let ring_r = unit_ring_radius(sf_sample.observation(), &combat_meta);
    let world_overlay = overlay_stage
        .refresh(
            &WorldOverlayContext {
                frame,
                camera: &cam,
                terrain: client.terrain(),
                viewport: [1280, 720],
                viewer_team: Some(dotaoss_proto::Team::Radiant),
                seat: Some(SlotId::of::<0>()),
                hovered_unit: Some(enemy_id),
                active_unit: snap.selected_unit,
                marquee: Some([box_min, box_max]),
                combat_meta: &combat_meta,
            },
            &[],
            t_box,
        )
        .expect("refresh stock WorldOverlayStage");
    expect(
        (
            (ring_r - 70.0).abs() < 0.01,
            world_overlay.quads.len() >= 6,
            overlay_stage.publication().is_some(),
        ),
        Expected::contract(
            "stock Panorama WorldOverlayStage emits overhead healthbars + marquee and reads KV RingRadius",
            (true, true, true),
        ),
    );
}

#[test]
fn dota_7029_kv_cooks_health_bar_offset_and_projectile_models_and_emits_auto_attack_fx() {
    let dota_dir =
        std::path::PathBuf::from(std::env::var_os("DOTA_DIR").expect("set DOTA_DIR to game/dota"));
    let install = Install::open(&dota_dir).expect("open Dota 7029 install");
    let catalog = Catalog::read(&install).expect("read NPC catalog");

    // 1. Verify authentic Dota 7029 KV HealthBarOffset and ProjectileModel parsing across unit classes.
    let sf = catalog
        .named("npc_dota_hero_nevermore")
        .expect("Shadow Fiend KV");
    let lina = catalog.named("npc_dota_hero_lina").expect("Lina KV");
    let ranged_creep = catalog
        .named("npc_dota_creep_goodguys_ranged")
        .expect("Radiant ranged creep KV");
    let siege_creep = catalog
        .named("npc_dota_goodguys_siege")
        .expect("Radiant siege creep KV");
    let tower = catalog
        .named("npc_dota_goodguys_tower1_mid")
        .expect("Radiant T1 mid tower KV");
    let roshan = catalog.named("npc_dota_roshan").expect("Roshan KV");

    expect(
        (
            sf.health_bar_offset.is_some_and(|v| v > 100),
            sf.projectile_model
                .as_deref()
                .is_some_and(|p| p.ends_with(".vpcf")),
            lina.projectile_model
                .as_deref()
                .is_some_and(|p| p.ends_with(".vpcf")),
            ranged_creep.health_bar_offset.is_some_and(|v| v > 80),
            ranged_creep
                .projectile_model
                .as_deref()
                .is_some_and(|p| p.ends_with(".vpcf")),
            siege_creep
                .projectile_model
                .as_deref()
                .is_some_and(|p| p.ends_with(".vpcf")),
            tower.health_bar_offset.is_some_and(|v| v > 150),
            tower
                .projectile_model
                .as_deref()
                .is_some_and(|p| p.ends_with(".vpcf")),
            roshan.health_bar_offset.is_some_and(|v| v > 200),
        ),
        Expected::contract(
            "Dota 7029 NPC KV supplies HealthBarOffset and ProjectileModel across heroes, creeps, towers, and Roshan",
            (true, true, true, true, true, true, true, true, true),
        ),
    );

    // 2. Cook/reuse a lightweight Demo pack for SF + ranged creeps + towers (no world needed for FX test)
    //    and prove auto-attack (`proj.inflictor == None`) spawns live `.vpcf` effects in EffectStage!
    let mut opts = CookOptions::for_map(
        dota_dir,
        MapChoice::Demo,
        HeroSelection::List(vec!["npc_dota_hero_nevermore".to_owned()]),
    );
    opts.include_world = false;
    opts.include_hud = false;
    opts.include_audio = false;
    opts.include_all_units = false;
    opts.extra_templates
        .insert("npc_dota_creep_goodguys_ranged".to_owned());
    opts.extra_templates
        .insert("npc_dota_goodguys_tower1_mid".to_owned());
    opts.skip_mips = 1;
    let (_pack_dir, cache, pack) = super::pack_cache::open_cached_pack(&opts);

    let mut clock = Clock::new(Manual::default());
    let t0 = clock.now().expect("t0");
    let mut client = Client::new(Match::network(), t0, [1280, 720]);
    client
        .mount_pack(t0, std::sync::Arc::clone(&pack))
        .expect("mount pack");
    client
        .launch_demo(t0, HeroId::SHADOW_FIEND)
        .expect("launch SF demo");
    super::pack_cache::pump_client_needed(&mut client, &cache, &pack, t0);
    {
        let desc = client
            .session()
            .app()
            .match_descriptor()
            .expect("match descriptor hydrated");
        let cooked_meta_ok = [
            "npc_dota_hero_nevermore",
            "npc_dota_creep_goodguys_ranged",
            "npc_dota_goodguys_tower1_mid",
        ]
        .iter()
        .all(|name| {
            desc.unit_combat_meta.iter().any(|m| {
                m.name == *name
                    && m.projectile_set.is_some()
                    && m.ring_radius.is_some_and(|r| r > 0)
                    && (m.attack_attach_z.is_some() || m.bounds_height.is_some())
            })
        });
        use gemdota_assets::constants::{SELECTION_PARTICLE_PATHS, WORLD_PARTICLE_PATHS};
        let marks: BTreeSet<&str> = desc.pings.iter().map(|ping| &*ping.system).collect();
        expect(
            marks.len(),
            Expected::contract("the systems of the marks players set", 10),
        );
        let named = SELECTION_PARTICLE_PATHS.iter().chain(&WORLD_PARTICLE_PATHS);
        let cooked = desc.selection_particles.iter();
        let has_named_particles = cooked
            .map(|particle| particle.path.strip_suffix("_c").unwrap_or(&particle.path))
            .eq(named.copied().chain(marks));
        expect(
            (cooked_meta_ok, has_named_particles),
            Expected::contract(
                "MatchDescriptor cooks projectile_set, RingRadius, model attachments/bounds, and exactly the stock .vpcf particles started by name: of selection (selected_ring + select_unit + range_display), of what Alt shows, of last hits and of the marks players set",
                (true, true),
            ),
        );
    }

    // Prove Dota 7029 stock steady ring (`selected_ring.vpcf`) stays alive at t=0.1s, 1.0s, AND 5.0s
    // with 144 rope vertices (72 core + 72 shadow), fading far side for heroes (`CP2.z = 0.0`) and
    // keeping a full ring for non-heroes (`CP2.z = 1.0`), and `select_unit.vpcf` emits a click flash.
    {
        use gemdota_assets::constants::{
            SELECTION_CLICKED_UNIT_PARTICLE, SELECTION_RING_ACTIVE_CP1, SELECTION_RING_CP2_ALPHA,
            SELECTION_RING_CP2_HERO_FLAG, SELECTION_RING_CP2_NON_HERO_FLAG,
            SELECTION_RING_HIT_PARTICLE, SELECTION_SELECTED_RING_PARTICLE, SELECTION_UNIT_PARTICLE,
        };
        use gemdota_particles::{
            ControlPoint, ControlPoints, CpIndex, CpuParticleSim, EffectId, GameTime, Start, Vec3,
            geometry::{Terrain as FxTerrain, Trace as FxTrace},
        };
        #[derive(Debug)]
        struct FlatGround;
        impl FxTerrain for FlatGround {
            fn trace(&self, start: Vec3, end: Vec3) -> FxTrace {
                let z = 128.0_f32;
                let t = (start.z - z) / (start.z - end.z);
                if (0.0..=1.0).contains(&t) {
                    FxTrace::Hit {
                        position: start + (end - start) * t,
                        normal: Vec3::Z,
                    }
                } else {
                    FxTrace::Miss
                }
            }
        }
        let app = client.session().app();
        let pack_ref = app.pack().unwrap();
        let assets_ref = app.assets().unwrap();
        let desc_ref = app.match_descriptor().unwrap();
        let mut compiled = BTreeMap::new();
        let mut hydrated = gemdota_client::hydrate::Hydrated::default();
        gemdota_client::hydrate::compile_named_particles(
            pack_ref,
            assets_ref,
            &desc_ref.selection_particles,
            gemdota_assets::texture::Class::Hero,
            &mut compiled,
            &mut hydrated,
        );
        let ring_def = compiled
            .get(SELECTION_SELECTED_RING_PARTICLE)
            .expect("compiled selected_ring.vpcf");
        for (flag, expect_faded_arc) in [
            (SELECTION_RING_CP2_HERO_FLAG, true),
            (SELECTION_RING_CP2_NON_HERO_FLAG, false),
        ] {
            let mut pts = ControlPoints::default();
            pts.set_terrain(std::sync::Arc::new(FlatGround));
            for cp_i in [0_usize, 4, 5] {
                pts.set(
                    CpIndex::new(cp_i).unwrap(),
                    ControlPoint {
                        pos: Vec3::new(0.0, 0.0, 128.0),
                        ..Default::default()
                    },
                );
            }
            pts.set(
                CpIndex::new(1).unwrap(),
                ControlPoint {
                    pos: Vec3::from_array(SELECTION_RING_ACTIVE_CP1),
                    ..Default::default()
                },
            );
            pts.set(
                CpIndex::new(2).unwrap(),
                ControlPoint {
                    pos: Vec3::new(70.0, SELECTION_RING_CP2_ALPHA, flag),
                    ..Default::default()
                },
            );
            let start = Start {
                at: GameTime::from_micros(0),
                id: EffectId::new(1).unwrap(),
                variation: 1,
                held: true,
            };
            let mut sim =
                CpuParticleSim::new(std::sync::Arc::clone(&ring_def.definition), start, &pts);
            for step_us in [100_000_i64, 1_000_000, 5_000_000] {
                sim.advance(GameTime::from_micros(step_us), &pts)
                    .expect("advance selected_ring");
                let mut samples = 0usize;
                let mut alpha_min = f32::MAX;
                let mut alpha_max = 0.0_f32;
                let mut resolved_rope = false;
                sim.root().render(|batch| {
                    resolved_rope |= gemdota_client::hydrate::renderer_sprite(batch.renderer)
                        .is_some_and(|sprite| {
                            matches!(sprite.draw.look.shape, SpriteShape::Rope(rope) if rope.closed)
                        });
                    for s in batch.samples() {
                        samples += 1;
                        alpha_min = alpha_min.min(s.alpha);
                        alpha_max = alpha_max.max(s.alpha);
                    }
                });
                let arc_ok = if expect_faded_arc {
                    alpha_min < 0.05 && alpha_max >= 0.6
                } else {
                    alpha_min >= 0.25 && alpha_max >= 0.6
                };
                expect(
                    (samples, resolved_rope, arc_ok),
                    Expected::contract(
                        "selected_ring.vpcf persists with 144 rope vertices at 0.1s/1.0s/5.0s with resolved rope renderer and hero-arc/full-ring alpha profile",
                        (144, true, true),
                    ),
                );
            }
        }
        for (idx, path) in [
            SELECTION_UNIT_PARTICLE,
            SELECTION_CLICKED_UNIT_PARTICLE,
            SELECTION_RING_HIT_PARTICLE,
        ]
        .into_iter()
        .enumerate()
        {
            let flash_def = compiled
                .get(path)
                .unwrap_or_else(|| panic!("compiled {path}"));
            let mut pts = ControlPoints::default();
            pts.set_terrain(std::sync::Arc::new(FlatGround));
            pts.set(
                CpIndex::ORIGIN,
                ControlPoint {
                    pos: Vec3::new(0.0, 0.0, 128.0),
                    ..Default::default()
                },
            );
            pts.set(
                CpIndex::new(1).unwrap(),
                ControlPoint {
                    pos: Vec3::from_array(SELECTION_RING_ACTIVE_CP1),
                    ..Default::default()
                },
            );
            pts.set(
                CpIndex::new(2).unwrap(),
                ControlPoint {
                    pos: Vec3::new(
                        70.0,
                        SELECTION_RING_CP2_ALPHA,
                        SELECTION_RING_CP2_NON_HERO_FLAG,
                    ),
                    ..Default::default()
                },
            );
            if path == SELECTION_CLICKED_UNIT_PARTICLE {
                pts.set(
                    CpIndex::new(4).unwrap(),
                    ControlPoint {
                        pos: Vec3::new(0.0, 0.0, 128.0),
                        ..Default::default()
                    },
                );
            }
            let mut flash = CpuParticleSim::new(
                std::sync::Arc::clone(&flash_def.definition),
                Start {
                    at: GameTime::from_micros(0),
                    id: EffectId::new(2 + idx as u64).unwrap(),
                    variation: 2 + idx as u64,
                    held: false,
                },
                &pts,
            );
            flash
                .advance(GameTime::from_micros(50_000), &pts)
                .unwrap_or_else(|e| panic!("advance {path}: {e:?}"));
            let mut flash_samples = 0usize;
            flash
                .root()
                .render(|b| flash_samples += b.samples().count());
            expect(
                flash_samples > 0,
                Expected::contract(
                    "selection and attack-order click rings emit one-shot flash samples",
                    true,
                ),
            );
        }
    }

    // Spawn an enemy right within SF's 500 attack range and order SF to attack it!
    let (sf_pos, stamp0) = {
        let snap = client.session().snapshot(t0);
        let f = snap.frame.as_ref().expect("frame");
        (
            f.hero(SlotId::of::<0>()).expect("SF").observation().pos,
            f.presented(),
        )
    };
    let dummy_pos = Vec2 {
        x: dotaoss_proto::Fixed {
            raw: sf_pos.x.raw + (360 << 16),
        },
        y: sf_pos.y,
    };
    clock.port_mut().nanos += 16_000_000;
    let t1 = clock.now().expect("t1");
    client
        .input(
            t1,
            Input::Play(
                stamp0,
                Action::Setup(Cheat::CreateHero {
                    hero: HeroId::AXE,
                    enemy: true,
                    at: dummy_pos,
                }),
            ),
        )
        .expect("spawn enemy target");
    for _ in 0..3 {
        clock.port_mut().nanos += 33_333_334;
        let t = clock.now().expect("step");
        client.advance_frame(t).expect("advance");
    }
    let t2 = clock.now().expect("t2");
    let (enemy_id, stamp2) = {
        let snap = client.session().snapshot(t2);
        let f = snap.frame.as_ref().expect("frame");
        let e = f
            .units()
            .find(|u| u.observation().hero == Some(HeroId::AXE))
            .expect("enemy Axe");
        (e.observation().id, f.presented())
    };
    client
        .input(
            t2,
            Input::Play(
                stamp2,
                Action::Attack(dotaoss_proto::Target::Unit(enemy_id)),
            ),
        )
        .expect("attack enemy");
    let mut saw_auto_attack_proj = false;
    let mut saw_live_proj_fx = false;
    let mut saw_selection_ring_fx = false;
    for _ in 0..45 {
        clock.port_mut().nanos += 33_333_334;
        let t = clock.now().expect("step");
        client.advance_frame(t).expect("advance");
        if let Ok(Some(prepared)) = client.prepare_frame(t) {
            if client.active_selection_effect_count() > 0 {
                saw_selection_ring_fx = true;
            }
            let snap = client.session().snapshot(t);
            if let Some(f) = &snap.frame
                && f.projectiles().iter().any(|p| p.inflictor.is_none())
            {
                saw_auto_attack_proj = true;
                if prepared.draw.particles.live_effects_digest != gemdota_draw::ResidencyKey::ZERO
                    && client.active_projectile_effect_count() > 0
                {
                    saw_live_proj_fx = true;
                    break;
                }
            }
        }
    }
    expect(
        (
            client.selection_particle_def_count() >= 2,
            saw_selection_ring_fx,
            saw_auto_attack_proj,
            saw_live_proj_fx,
        ),
        Expected::contract(
            "Selection ring .vpcf and SF auto-attack projectile .vpcf both spawn live GPU particle effects",
            (true, true, true, true),
        ),
    );

    // 3. Hover highlight particle, enemy selection ring, RTS marquee box, and Roshan overhead bar.
    //    Reuses the cached Demo HUD pack for live Client interaction + `Server::demo()` (MapId::Dota
    //    with cheats enabled) for live Roshan overhead bar rendering via `WorldOverlayStage`.
    let mut hud_opts = CookOptions::for_map(
        std::path::PathBuf::from(std::env::var_os("DOTA_DIR").expect("set DOTA_DIR")),
        MapChoice::Demo,
        HeroSelection::List(vec!["npc_dota_hero_nevermore".to_owned()]),
    );
    hud_opts.include_world = false;
    hud_opts.include_audio = false;
    hud_opts.include_all_units = false;
    hud_opts
        .extra_templates
        .insert("npc_dota_roshan".to_owned());
    hud_opts.skip_mips = 1;
    let (_r_dir, r_cache, r_pack) = super::pack_cache::open_cached_pack(&hud_opts);

    let mut r_clock = Clock::new(Manual::default());
    let rt0 = r_clock.now().expect("rt0");
    let mut r_client = Client::new(Match::network(), rt0, [1280, 720]);
    r_client
        .mount_pack(rt0, std::sync::Arc::clone(&r_pack))
        .expect("mount demo HUD pack");
    r_client
        .launch_demo(rt0, HeroId::SHADOW_FIEND)
        .expect("launch SF demo");
    super::pack_cache::pump_client_needed(&mut r_client, &r_cache, &r_pack, rt0);
    let roshan_meta_ok = r_client
        .session()
        .app()
        .match_descriptor()
        .expect("match descriptor hydrated")
        .unit_combat_meta
        .iter()
        .any(|m| m.name == "npc_dota_roshan" && m.health_bar_offset.is_some_and(|v| v > 200));
    r_client.advance_frame(rt0).expect("advance initial");
    let (sf_pos_r, stamp_r0) = {
        let snap = r_client.session().snapshot(rt0);
        let f = snap.frame.as_ref().expect("frame");
        (
            f.hero(SlotId::of::<0>()).expect("SF").observation().pos,
            f.presented(),
        )
    };
    let enemy_pos = Vec2 {
        x: dotaoss_proto::Fixed {
            raw: sf_pos_r.x.raw + (260 << 16),
        },
        y: sf_pos_r.y,
    };
    r_clock.port_mut().nanos += 16_000_000;
    let rt1 = r_clock.now().expect("rt1");
    r_client
        .input(
            rt1,
            Input::Play(
                stamp_r0,
                Action::Setup(Cheat::CreateHero {
                    hero: HeroId::AXE,
                    enemy: true,
                    at: enemy_pos,
                }),
            ),
        )
        .expect("spawn enemy Axe");
    for _ in 0..4 {
        r_clock.port_mut().nanos += 33_333_334;
        let t = r_clock.now().expect("step");
        r_client.advance_frame(t).expect("advance");
    }
    let rt2 = r_clock.now().expect("rt2");
    let _ = r_client.prepare_frame(rt2).expect("prepare base frame");
    let base_overlay_quads = r_client.world_overlay_publication().map_or(0, |p| p.length);
    let (enemy_id, enemy_px) = {
        let snap = r_client.session().snapshot(rt2);
        let f = snap.frame.as_ref().expect("frame");
        let enemy = f
            .units()
            .find(|u| u.observation().hero == Some(HeroId::AXE))
            .expect("enemy Axe");
        let px = project_unit_px(&r_client, rt2, enemy.observation().pos, 48);
        (enemy.observation().id, px)
    };
    // Hover enemy hero -> spawns second selection/hover effect (SF selected + enemy hovered).
    r_clock.port_mut().nanos += 16_000_000;
    let rt3 = r_clock.now().expect("rt3");
    r_client
        .on_event(
            rt3,
            HostEvent::Pointer {
                source: Pointer::Mouse,
                gesture: Gesture::Move,
                pixel: enemy_px,
                shift: false,
            },
        )
        .expect("hover enemy");
    let _ = r_client.prepare_frame(rt3).expect("prepare hover frame");
    let hover_fx_count = r_client.active_selection_effect_count();
    // Click enemy hero -> inspects enemy with live enemy selection ring effect.
    for gesture in [Gesture::Down, Gesture::Up] {
        r_clock.port_mut().nanos += 16_000_000;
        let t = r_clock.now().expect("click enemy");
        r_client
            .on_event(
                t,
                HostEvent::Pointer {
                    source: Pointer::Mouse,
                    gesture,
                    pixel: enemy_px,
                    shift: false,
                },
            )
            .expect("select enemy");
    }
    let rt4 = r_clock.now().expect("rt4");
    let _ = r_client
        .prepare_frame(rt4)
        .expect("prepare enemy ring frame");
    let inspected_enemy = r_client.session().snapshot(rt4).selected_unit == Some(enemy_id);
    let enemy_ring_fx = r_client.active_selection_effect_count();
    // Begin an RTS marquee drag -> dedicated world_overlay adds marquee box quad(s).
    for (gesture, pixel) in [
        (Gesture::Move, [300, 200]),
        (Gesture::Down, [300, 200]),
        (Gesture::Move, [720, 480]),
    ] {
        r_clock.port_mut().nanos += 16_000_000;
        let t = r_clock.now().expect("marquee step");
        r_client
            .on_event(
                t,
                HostEvent::Pointer {
                    source: Pointer::Mouse,
                    gesture,
                    pixel,
                    shift: false,
                },
            )
            .expect("marquee drag");
    }
    let rt5 = r_clock.now().expect("rt5");
    let _ = r_client.prepare_frame(rt5).expect("prepare marquee frame");
    let marquee_overlay_quads = r_client.world_overlay_publication().map_or(0, |p| p.length);

    // Verify live Roshan overhead healthbar on `Server::demo()` + `WorldOverlayStage`.
    let server = gemdota_testkit::Server::demo();
    let [mut rad, mut dire] = server.playing([HeroId::SHADOW_FIEND, HeroId::AXE]);
    let st0 = rad.frame().presented();
    rad.act(Input::Play(st0, Action::Setup(Cheat::StartGame)));
    rad.act(Input::Play(
        st0,
        Action::Setup(Cheat::Teleport {
            at: Vec2::from_ints(5888, 9472),
        }),
    ));
    for _ in 0..5 {
        gemdota_testkit::Client::step(&mut rad, &mut dire);
    }
    let now_rosh = rad.now();
    let rosh_frame = rad.app().sample(now_rosh).expect("sample dota frame");
    let rosh_pos = rosh_frame
        .units()
        .find(|u| u.observation().kind == dotaoss_proto::UnitKind::Roshan)
        .expect("live Roshan on dota map")
        .observation()
        .pos;
    let terrain = gemdota_engine::api::TerrainGrid::flat(dotaoss_proto::Fixed { raw: 0 });
    let rosh_rig = gemdota_engine::api::CameraRig::new(now_rosh, rosh_pos);
    let rosh_cam = rosh_rig
        .camera(now_rosh, [1280, 720], &terrain, Some(rosh_pos))
        .expect("build Roshan camera");
    let mut rosh_stage = gemdota_client::world_overlay::WorldOverlayStage::default();
    let stock_rosh = gemdota_testkit::panorama::install().mount(
        gemdota_ui::DocumentId::new(901).expect("doc id"),
        gemdota_ui::Viewport::new(1280, 720).expect("vp"),
        gemdota_ui::UiTime::ZERO,
    );
    rosh_stage
        .mount(
            gemdota_ui::hud::WorldBars::mount(stock_rosh).expect("mount WorldBars"),
            gemdota_client::world_overlay::WorldOverlayArt::default(),
            Vec::new(),
            Vec::new(),
            BTreeMap::new(),
        )
        .expect("mount WorldOverlayStage");
    let combat_map: BTreeMap<String, gemdota_assets::UnitCombatMeta> = r_client
        .session()
        .app()
        .match_descriptor()
        .expect("match descriptor hydrated")
        .unit_combat_meta
        .iter()
        .cloned()
        .map(|m| (m.name.clone(), m))
        .collect();
    let _ = rosh_stage
        .refresh(
            &gemdota_client::world_overlay::WorldOverlayContext {
                frame: &rosh_frame,
                camera: &rosh_cam,
                terrain: &terrain,
                viewport: [1280, 720],
                viewer_team: Some(dotaoss_proto::Team::Radiant),
                seat: Some(SlotId::of::<0>()),
                hovered_unit: None,
                active_unit: None,
                marquee: None,
                combat_meta: &combat_map,
            },
            &[],
            now_rosh,
        )
        .expect("refresh Roshan world overlay");
    let roshan_overlay_quads = rosh_stage.publication().map_or(0, |p| p.length);

    expect(
        (
            roshan_meta_ok,
            roshan_overlay_quads > 0,
            base_overlay_quads >= 12,
            hover_fx_count >= 2,
            inspected_enemy && enemy_ring_fx >= 1,
            marquee_overlay_quads > base_overlay_quads,
        ),
        Expected::contract(
            "Roshan overhead bar, hover highlight particle, enemy selection ring, and RTS marquee box all render through stock world overlay & selection .vpcf pipelines",
            (true, true, true, true, true, true),
        ),
    );
}

#[test]
fn native_dota_7029_overhead_healthbars_match_plate_geometry_and_statuses() {
    use gemdota_client::world_overlay::build_world_plates;
    use gemdota_ui::{
        HealthPips, HealthTicks, Image, Ratio, TextureId, UiText,
        hud::{BarArt, BarSprites, PlateKind, WorldOverlayView, WorldPlate},
    };

    // 1. Mount WorldBars at 1920x1080 (1:1 design pixels) and assert exact measured 1080p
    //    geometry per PlateKind, hero icons, level badge, enemy mana, zero tower ticks, and
    //    localized #DOTA_HealthBar_Status_* status text.
    let stock = panorama::install().mount(
        DocumentId::new(905).expect("doc id"),
        Viewport::new(1920, 1080).expect("1080p viewport"),
        UiTime::ZERO,
    );
    let mut bars = WorldBars::mount(stock).expect("mount native Dota 7029 WorldBars");
    let sf_name = bars
        .ui()
        .locale()
        .token("npc_dota_hero_nevermore")
        .expect("Shadow Fiend locale token");
    let axe_name = bars
        .ui()
        .locale()
        .token("npc_dota_hero_axe")
        .expect("Axe locale token");
    let stunned_tok = bars
        .ui()
        .locale()
        .token("DOTA_HealthBar_Status_Stunned")
        .expect("DOTA_HealthBar_Status_Stunned locale token");
    expect(
        bars.ui().locale().get(&stunned_tok),
        Expected::contract(
            "stock DOTA_HealthBar_Status_Stunned token resolves",
            Some("Stunned"),
        ),
    );

    let half = Ratio::from_raw(32768);
    let fake_icon = Image::loaded(TextureId::new(1).expect("tex id"), [32, 32]).expect("icon");
    let hero_ticks = Some(HealthTicks {
        max_hp: 1250,
        minor_step: 250,
        major_step: 1000,
        pip_sheet: None,
    });
    let plates = vec![
        WorldPlate {
            anchor_q6: [300 * 64, 300 * 64],
            kind: PlateKind::OwnHero,
            highlighted: false,
            hero_icon: Some(fake_icon.clone()),
            level: Some(7),
            show_name: false,
            name: None,
            hp_ratio: Ratio::ONE,
            mana_ratio: Some(half),
            status: None,
            ticks: hero_ticks,
            pips: None,
            barrier: None,
            spent: None,
        },
        WorldPlate {
            anchor_q6: [600 * 64, 300 * 64],
            kind: PlateKind::AllyHero,
            highlighted: false,
            hero_icon: Some(fake_icon.clone()),
            level: Some(4),
            show_name: true,
            name: Some(UiText::Token(sf_name)),
            hp_ratio: Ratio::ONE,
            mana_ratio: Some(Ratio::ONE),
            status: None,
            ticks: hero_ticks,
            pips: None,
            barrier: None,
            spent: None,
        },
        WorldPlate {
            anchor_q6: [900 * 64, 300 * 64],
            kind: PlateKind::EnemyHero,
            highlighted: false,
            hero_icon: Some(fake_icon.clone()),
            level: Some(6),
            show_name: true,
            name: Some(UiText::Token(axe_name)),
            hp_ratio: half,
            mana_ratio: Some(half),
            status: Some((UiText::Token(stunned_tok), half)),
            ticks: hero_ticks,
            pips: None,
            barrier: None,
            spent: None,
        },
        WorldPlate {
            anchor_q6: [1200 * 64, 300 * 64],
            kind: PlateKind::CreepAlly,
            highlighted: false,
            hero_icon: None,
            level: None,
            show_name: false,
            name: None,
            hp_ratio: Ratio::ONE,
            mana_ratio: None,
            status: None,
            ticks: None,
            pips: None,
            barrier: None,
            spent: None,
        },
        WorldPlate {
            anchor_q6: [1400 * 64, 300 * 64],
            kind: PlateKind::TowerAlly,
            highlighted: false,
            hero_icon: None,
            level: None,
            show_name: false,
            name: None,
            hp_ratio: Ratio::ONE,
            mana_ratio: None,
            status: None,
            ticks: None,
            pips: None,
            barrier: None,
            spent: None,
        },
        WorldPlate {
            anchor_q6: [1600 * 64, 300 * 64],
            kind: PlateKind::PipsAlly,
            highlighted: false,
            hero_icon: None,
            level: None,
            show_name: false,
            name: None,
            hp_ratio: Ratio::ONE,
            mana_ratio: None,
            status: None,
            ticks: None,
            pips: Some([true, false].map(|is_lost| HealthPips {
                picture: fake_icon.clone(),
                is_lost,
                count: 2,
                left: Ratio::ONE,
            })),
            barrier: None,
            spent: None,
        },
    ];
    let sheet_tex = TextureId::new(2).expect("sheet tex id");
    let tower_sprites = BarSprites {
        frame: Image::loaded_region(sheet_tex, [1289, 63], [21168, 8208, 62416, 10224])
            .expect("fort bg region"),
        empty: Image::loaded_region(sheet_tex, [635, 24], [16624, 22672, 36944, 23440])
            .expect("large empty region"),
        fill: Image::loaded_region(sheet_tex, [635, 24], [37616, 22672, 57936, 23440])
            .expect("large fill region"),
    };
    let art = BarArt {
        tower: Some(tower_sprites.clone()),
        ..BarArt::default()
    };
    bars.bind(&WorldOverlayView {
        plates: &plates,
        marquee_q6: None,
        art: Some(&art),
    })
    .expect("bind native plates");

    let px_size = |idx: usize, child: &str| -> [f32; 2] {
        let root = bars.plate_root(idx).expect("plate root");
        let id = bars.ui().resolve(root, child).expect(child);
        let r = bars.ui().panel(id).expect("panel").geometry.rect;
        [r.size[0].raw() as f32 / 64.0, r.size[1].raw() as f32 / 64.0]
    };
    let panel_of = |idx: usize, child: &str| {
        let root = bars.plate_root(idx).expect("plate root");
        let id = bars.ui().resolve(root, child).expect(child);
        bars.ui().panel(id).expect("panel")
    };

    expect(
        (
            px_size(0, "HealthBarFG"),
            px_size(0, "HPBarContainer")[1],
            px_size(0, "ManaBar")[1],
            px_size(0, "HeroIcon"),
            px_size(0, "LevelBadge")[0],
            panel_of(0, "HeroIcon").image.is_some(),
            panel_of(0, "LevelLabel").text.as_deref(),
            px_size(0, "NameLabel")[1] == 0.0,
        ),
        Expected::contract(
            "own hero 1080p bar matches 108.5x18.5 (HP 10, mana 4+1.5), 26x25.5 icon, 19 badge, hidden name",
            (
                [108.5, 18.5],
                10.0,
                5.5,
                [26.0, 25.5],
                19.0,
                true,
                Some("7"),
                true,
            ),
        ),
    );
    expect(
        (
            px_size(1, "HealthBarFG"),
            px_size(1, "HPBarContainer")[1],
            px_size(1, "ManaBar")[1] > 0.0,
            panel_of(1, "LevelLabel").text.as_deref(),
            panel_of(1, "NameLabel").text.as_deref(),
            px_size(1, "NameLabel")[1] > 0.0,
        ),
        Expected::contract(
            "ally hero 1080p bar matches 102x17.5 (HP 8, mana visible, level badge, localized name)",
            (
                [102.0, 17.5],
                8.0,
                true,
                Some("4"),
                Some("Shadow Fiend"),
                true,
            ),
        ),
    );
    expect(
        (
            px_size(2, "HealthBarFG"),
            px_size(2, "HPBarContainer")[1],
            px_size(2, "ManaBar")[1],
            panel_of(2, "LevelLabel").text.as_deref(),
            panel_of(2, "NameLabel").text.as_deref(),
            panel_of(2, "StatusLabel").text.as_deref(),
            panel_of(2, "StatusProgress").value,
        ),
        Expected::contract(
            "enemy hero 1080p bar matches 102x16 with visible mana bar, localized name, and localized STUNNED status",
            (
                [102.0, 16.0],
                8.0,
                5.0,
                Some("6"),
                Some("Axe"),
                Some("STUNNED"),
                Some(half),
            ),
        ),
    );
    expect(
        (
            panel_of(0, "LevelLabel").style.text.color,
            panel_of(1, "LevelLabel").style.text.color,
            panel_of(2, "LevelLabel").style.text.color,
        ),
        Expected::contract(
            "overhead hero level digits are pure white (#ffffff) for own, ally, and enemy heroes",
            (
                [255, 255, 255, 255],
                [255, 255, 255, 255],
                [255, 255, 255, 255],
            ),
        ),
    );
    expect(
        (
            px_size(3, "HealthBarFG"),
            px_size(3, "ManaBar")[1] == 0.0,
            px_size(3, "HeroIcon")[0] == 0.0,
            px_size(3, "HPTicks")[1] == 0.0,
            px_size(4, "HealthBarFG"),
            px_size(4, "HPTicks")[1] == 0.0,
            panel_of(4, "HPTicks").health_ticks.is_none(),
            panel_of(4, "TowerFrame").image.as_ref() == Some(&tower_sprites.frame),
            px_size(5, "HealthBarFG"),
            px_size(5, "ManaBar")[1] == 0.0,
        ),
        Expected::contract(
            "creep (84x14 SVG), tower (112x11.5 notched sheet, zero ticks), and courier (two hits, 30x7) bars match Dota 7029 measurements",
            (
                [84.0, 14.0],
                true,
                true,
                true,
                [112.0, 11.5],
                true,
                true,
                true,
                [30.0, 7.0],
                true,
            ),
        ),
    );

    // 1b. Verify 720p (1280x720) tick dividers: Lina (1280 HP -> 5 ticks: 250/500/750/1000/1250)
    //     and Shadow Fiend (940 HP -> 3 ticks: 250/500/750) must emit ALL tick quads at full bar
    //     height and >= 1 physical pixel width (major alpha 225, minor alpha 94) with zero drops.
    bars.resize(Viewport::new(1280, 720).expect("720p viewport"));
    let mut plates_720 = plates[..2].to_vec();
    plates_720[0].kind = PlateKind::EnemyHero;
    plates_720[0].ticks = Some(HealthTicks {
        max_hp: 1280,
        minor_step: 250,
        major_step: 1000,
        pip_sheet: None,
    });
    plates_720[1].kind = PlateKind::OwnHero;
    plates_720[1].ticks = Some(HealthTicks {
        max_hp: 940,
        minor_step: 250,
        major_step: 1000,
        pip_sheet: None,
    });
    bars.bind(&WorldOverlayView {
        plates: &plates_720,
        marquee_q6: None,
        art: Some(&art),
    })
    .expect("bind 720p tick plates");
    let list_720 = bars.ui().draw_list();
    let collect_ticks = |idx: usize| -> (Vec<u8>, bool, bool) {
        let root = bars.plate_root(idx).expect("plate root");
        let ticks_id = bars.ui().resolve(root, "HPTicks").expect("HPTicks");
        let bar_h_q6 = bars
            .ui()
            .panel(ticks_id)
            .expect("ticks panel")
            .geometry
            .rect
            .size[1]
            .raw();
        let expected_h_q6 = (i64::from(bar_h_q6) * 720 + 540) / 1080;
        let mut alphas = Vec::new();
        let mut xs = Vec::new();
        let mut all_full_and_wide = true;
        for q in list_720.quads().iter().filter(|q| q.panel == ticks_id) {
            let w_q6 = q.corners[1][0] - q.corners[0][0];
            let h_q6 = q.corners[2][1] - q.corners[0][1];
            if w_q6 < 64 || (i64::from(h_q6) - expected_h_q6).abs() > 4 {
                all_full_and_wide = false;
            }
            xs.push(q.corners[0][0]);
            alphas.push(q.tint[3]);
        }
        let strictly_increasing = xs.windows(2).all(|w| w[1] > w[0]);
        (alphas, all_full_and_wide, strictly_increasing)
    };
    expect(
        (collect_ticks(0), collect_ticks(1)),
        Expected::contract(
            "at 720p, Lina 1280 HP emits all 5 full-height >=1px ticks (4 minor=94, 1 major=225) and SF 940 HP emits all 3 full-height >=1px ticks",
            (
                (vec![94, 94, 94, 225, 94], true, true),
                (vec![94, 94, 94], true, true),
            ),
        ),
    );

    // 2. Verify live simulation projection via `build_world_plates` (towers get NO ticks,
    //    enemy hero gets mana + localized name, stunned enemy gets localized token + fractional duration).
    let server = gemdota_testkit::Server::demo();
    let [mut rad, mut dire] = server.playing([HeroId::SVEN, HeroId::AXE]);
    let st0 = rad.frame().presented();
    rad.act(Input::Play(st0, Action::Setup(Cheat::StartGame)));
    let mid_pos = Vec2::from_ints(7600, 7600);
    rad.act(Input::Play(
        st0,
        Action::Setup(Cheat::Teleport { at: mid_pos }),
    ));
    let dire_st0 = dire.frame().presented();
    dire.act(Input::Play(
        dire_st0,
        Action::Setup(Cheat::Teleport {
            at: Vec2::from_ints(7800, 7600),
        }),
    ));
    rad.act(Input::Play(
        st0,
        Action::Learn(dotaoss_proto::AbilitySlot::of::<0>()),
    ));
    for _ in 0..4 {
        gemdota_testkit::Client::step(&mut rad, &mut dire);
    }
    let axe_id = rad
        .frame()
        .units()
        .find(|u| u.observation().hero == Some(HeroId::AXE))
        .expect("Axe visible")
        .observation()
        .id;
    let st_cast = rad.frame().presented();
    rad.act(Input::Play(
        st_cast,
        Action::Cast(
            dotaoss_proto::AbilitySlot::of::<0>(),
            dotaoss_proto::Target::Unit(axe_id),
        ),
    ));
    let mut enemy_has_mana_and_name = false;
    let mut saw_stun_ratio = false;
    for _ in 0..45 {
        gemdota_testkit::Client::step(&mut rad, &mut dire);
        let now = rad.now();
        let frame = rad.app().sample(now).expect("frame");
        let terrain = gemdota_engine::api::TerrainGrid::flat(dotaoss_proto::Fixed { raw: 0 });
        let rig = gemdota_engine::api::CameraRig::new(now, mid_pos);
        let cam = rig
            .camera(now, [1920, 1080], &terrain, Some(mid_pos))
            .expect("cam");
        let built = build_world_plates(
            &WorldOverlayContext {
                frame: &frame,
                camera: &cam,
                terrain: &terrain,
                viewport: [1920, 1080],
                viewer_team: Some(dotaoss_proto::Team::Radiant),
                seat: Some(SlotId::of::<0>()),
                hovered_unit: None,
                active_unit: None,
                marquee: None,
                combat_meta: &BTreeMap::new(),
            },
            bars.ui().locale(),
            &WorldOverlayArt::default(),
        );
        if let Some(enemy_plate) = built.iter().find(|p| p.kind == PlateKind::EnemyHero) {
            enemy_has_mana_and_name = enemy_plate.mana_ratio.is_some()
                && enemy_plate.show_name
                && enemy_plate.level == Some(1);
            if let Some((UiText::Token(tok), ratio)) = &enemy_plate.status
                && bars.ui().locale().get(tok) == Some("Stunned")
                && *ratio > Ratio::ZERO
                && *ratio < Ratio::ONE
            {
                saw_stun_ratio = true;
                break;
            }
        }
    }

    let now_t = rad.now();
    let frame_t = rad.app().sample(now_t).expect("frame");
    let tower_pos = frame_t
        .units()
        .find(|u| u.observation().kind == UnitKind::Tower)
        .expect("live tower")
        .observation()
        .pos;
    let terrain = gemdota_engine::api::TerrainGrid::flat(dotaoss_proto::Fixed { raw: 0 });
    let rig_t = gemdota_engine::api::CameraRig::new(now_t, tower_pos);
    let cam_t = rig_t
        .camera(now_t, [1920, 1080], &terrain, Some(tower_pos))
        .expect("tower cam");
    let tower_plates = build_world_plates(
        &WorldOverlayContext {
            frame: &frame_t,
            camera: &cam_t,
            terrain: &terrain,
            viewport: [1920, 1080],
            viewer_team: Some(dotaoss_proto::Team::Radiant),
            seat: Some(SlotId::of::<0>()),
            hovered_unit: None,
            active_unit: None,
            marquee: None,
            combat_meta: &BTreeMap::new(),
        },
        bars.ui().locale(),
        &WorldOverlayArt::default(),
    );
    let tower_has_no_ticks = tower_plates
        .iter()
        .find(|p| matches!(p.kind, PlateKind::TowerAlly | PlateKind::TowerEnemy))
        .is_some_and(|p| p.ticks.is_none());

    expect(
        (enemy_has_mana_and_name, saw_stun_ratio, tower_has_no_ticks),
        Expected::contract(
            "live enemy hero shows mana+name, Sven stun shows localized Stunned with fractional duration, and towers have zero ticks",
            (true, true, true),
        ),
    );
}

#[cfg(all(feature = "render", not(target_arch = "wasm32")))]
fn overhead_statuses(screen: &super::screen::Screen) -> Vec<String> {
    let bars = screen
        .presenter
        .client()
        .world_overlay()
        .bars()
        .expect("world bars");
    let ui = bars.ui();
    ui.descendants(ui.root())
        .expect("world bar panels")
        .iter()
        .filter(|p| p.geometry.visible && p.name.as_deref() == Some("StatusLabel"))
        .filter_map(|p| p.text.as_deref().map(str::trim))
        .filter(|t| !t.is_empty())
        .map(str::to_owned)
        .collect()
}

#[cfg(all(feature = "render", not(target_arch = "wasm32")))]
#[test]
#[ignore = "red: GD-G11-014: whom Lich gazes at is called silenced and not hypnotized"]
fn whom_lich_gazes_at_is_called_hypnotized() {
    use super::{
        duel::{Aim, Duel},
        hud_heroes::expect_that,
    };
    let mut duel = Duel::against(HeroId::LICH, HeroId::AXE, [450, 0]);
    duel.screen.forget();
    duel.cast("lich_sinister_gaze", Aim::Foe);
    let mut gaze_drawn = 0;
    for _ in 0..20 {
        duel.ticks(1);
        gaze_drawn = gaze_drawn.max(duel.screen.drawn("lich_gaze"));
    }
    expect_that(gaze_drawn, gaze_drawn > 0, "Sinister Gaze beam is drawn");
    expect_that(
        (
            duel.screen.heard("Hero_Lich.SinisterGaze.Target"),
            duel.screen.peak(),
        ),
        duel.screen.heard("Hero_Lich.SinisterGaze.Target") > 0 && duel.screen.peak() > 0.05,
        "Sinister Gaze is heard on the enemy",
    );
    let states = overhead_statuses(&duel.screen);
    let has = |word: &str| states.iter().any(|s| s.eq_ignore_ascii_case(word));
    let bars = duel
        .screen
        .presenter
        .client()
        .world_overlay()
        .bars()
        .expect("world bars");
    let enemy_name_hidden_while_status_shown = bars
        .shown_plates()
        .filter(|p| p.kind == gemdota_ui::hud::PlateKind::EnemyHero)
        .all(|p| p.name.is_none());
    expect_that(
        (&states, enemy_name_hidden_while_status_shown),
        states.len() == 2
            && has("channeling")
            && has("hypnotized")
            && enemy_name_hidden_while_status_shown,
        "one status label each (CHANNELING and HYPNOTIZED) and the enemy hero name stays hidden while the status label shows",
    );
}

#[cfg(all(feature = "render", not(target_arch = "wasm32")))]
#[test]
#[ignore = "red: GD-G12-014: STUNNED is written over Lycan while he turns into a wolf"]
fn nothing_is_written_over_lycan_while_he_becomes_a_wolf() {
    use super::{
        duel::{Aim, Duel},
        hud_heroes::{expect_that, hero},
    };
    let mut duel = Duel::against(hero("lycan"), HeroId::AXE, [500, 0]);
    duel.screen.forget();
    duel.cast("lycan_shapeshift", Aim::Nobody);
    duel.ticks(20);
    let during = overhead_statuses(&duel.screen);
    expect_that(
        (
            duel.screen.heard("Hero_Lycan.Shapeshift.Cast"),
            duel.screen.peak(),
        ),
        duel.screen.heard("Hero_Lycan.Shapeshift.Cast") > 0 && duel.screen.peak() > 0.05,
        "Shapeshift cast is heard",
    );
    duel.ticks(40);
    let after = overhead_statuses(&duel.screen);
    expect(
        (after, during),
        Expected::contract(
            "no overhead status word appears over Lycan during or after Shapeshift",
            (Vec::<String>::new(), Vec::<String>::new()),
        ),
    );
}

#[cfg(all(feature = "render", not(target_arch = "wasm32")))]
#[test]
#[ignore = "red: GD-G14-001: DISARMED comes before ETHEREAL in the order of states over a bar"]
fn ghost_shroud_is_heard_and_says_ethereal_over_its_caster() {
    use super::{
        duel::{Aim, Duel},
        hud_heroes::expect_that,
    };
    let mut duel = Duel::alone(HeroId::NECROPHOS);
    let before = duel.screen.picture();
    duel.screen.forget();
    duel.cast("necrolyte_ghost_shroud", Aim::Nobody);
    duel.ticks(15);
    let during = duel.screen.picture();
    duel.expect_heard(&[("Hero_Necrolyte.SpiritForm.Cast", 1)]);
    expect(
        before != during,
        Expected::contract("Ghost Shroud changes the rendered scene", true),
    );
    let lower: Vec<String> = overhead_statuses(&duel.screen)
        .into_iter()
        .map(|s| s.to_ascii_lowercase())
        .collect();
    expect_that(
        &lower,
        !lower.iter().any(|s| s == "disarmed") && lower.iter().any(|s| s == "ethereal"),
        "Ghost Shroud displays ETHEREAL rather than DISARMED",
    );
}

#[cfg(all(feature = "render", not(target_arch = "wasm32")))]
#[test]
#[ignore = "red: GD-G15-041: who digs himself in is called rooted"]
fn nyx_assassin_is_not_called_rooted_in_his_burrow() {
    use super::{
        duel::{Aim, Duel},
        hud_heroes::{expect_that, hero},
    };
    use dotaoss_proto::{ControlKind, ModifierTicks, Target};
    let mut duel = Duel::against(hero("nyx_assassin"), HeroId::AXE, [500, 0]);
    let foe = duel.foe.expect("enemy Axe");
    duel.cheat(Cheat::ToggleUpgrade { scepter: true });
    duel.cheat(Cheat::Control {
        target: Target::Unit(foe),
        control: ControlKind::Root,
        ticks: ModifierTicks::new(180).expect("ticks"),
    });
    duel.ticks(10);
    duel.screen.forget();
    duel.cast("nyx_assassin_burrow", Aim::Nobody);
    duel.ticks(60);
    expect_that(
        (
            duel.screen.heard("Hero_NyxAssassin.Burrow.In"),
            duel.screen.peak(),
        ),
        duel.screen.heard("Hero_NyxAssassin.Burrow.In") > 0 && duel.screen.peak() > 0.05,
        "Burrow is heard",
    );
    let labels = overhead_statuses(&duel.screen);
    let rooted = labels
        .iter()
        .filter(|s| s.eq_ignore_ascii_case("rooted"))
        .count();
    expect(
        rooted,
        Expected::contract(
            "only the rooted enemy shows ROOTED, not Nyx Assassin in Burrow",
            1,
        ),
    );
}

#[cfg(all(feature = "render", not(target_arch = "wasm32")))]
#[test]
#[ignore = "red: GD-G15-018: no label tells that a unit is banished"]
fn who_is_banished_has_a_label_that_tells_so() {
    use super::{
        duel::{Aim, Duel},
        hud_heroes::{expect_that, hero},
    };
    let mut duel = Duel::against(hero("obsidian_destroyer"), HeroId::AXE, [400, 0]);
    duel.screen.forget();
    duel.cast("obsidian_destroyer_astral_imprisonment", Aim::Foe);
    let mut prison_drawn = 0;
    for _ in 0..30 {
        duel.ticks(1);
        prison_drawn = prison_drawn.max(duel.screen.drawn("obsidian_destroyer_prison"));
    }
    expect_that(
        prison_drawn,
        prison_drawn > 0,
        "Astral Imprisonment effect is drawn",
    );
    expect_that(
        (
            duel.screen
                .heard("Hero_ObsidianDestroyer.AstralImprisonment"),
            duel.screen.peak(),
        ),
        duel.screen
            .heard("Hero_ObsidianDestroyer.AstralImprisonment")
            > 0
            && duel.screen.peak() > 0.05,
        "Astral Imprisonment is heard",
    );
    let labels = overhead_statuses(&duel.screen);
    let enemy_bars = duel
        .screen
        .presenter
        .client()
        .world_overlay()
        .bars()
        .expect("world bars")
        .shown_plates()
        .filter(|p| p.kind == gemdota_ui::hud::PlateKind::EnemyHero && p.hp_bar.geometry.visible)
        .count();
    expect_that(
        (&labels, enemy_bars),
        labels.iter().any(|s| s.eq_ignore_ascii_case("banished")) && enemy_bars == 0,
        "banished hero displays BANISHED without a visible health bar",
    );
}

#[cfg(all(feature = "render", not(target_arch = "wasm32")))]
#[test]
#[ignore = "red: GD-G21-014: every root is told over the head of its bearer, also one that is part of its own leap"]
fn blast_off_writes_no_root_over_its_own_caster() {
    use super::{
        duel::{Aim, Duel},
        hud_heroes::hero,
    };
    let mut duel = Duel::alone(hero("techies"));
    duel.screen.forget();
    duel.cast("techies_suicide", Aim::Ground([500, 0]));
    duel.ticks(40);
    duel.expect_heard(&[("Hero_Techies.BlastOff.Cast", 1)]);
    let leaping = duel.read(duel.own(), |u| {
        u.effects
            .iter()
            .any(|e| e.id.key() == Some("modifier_techies_suicide_leap"))
    });
    expect(
        leaping,
        Expected::contract("Techies is mid-leap during Blast Off", true),
    );
    let statuses = overhead_statuses(&duel.screen);
    expect(
        statuses,
        Expected::contract(
            "Techies shows no ROOTED label over his head while leaping",
            Vec::<String>::new(),
        ),
    );
}
