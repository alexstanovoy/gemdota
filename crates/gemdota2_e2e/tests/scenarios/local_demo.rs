//! Embedded in-process Hero Demo & solo practice E2E tests (`Link::Local(dotaoss_world::LocalMatch)`):
//! - Shadow Fiend spawns alive on tick 1, camera focuses on hero, hero is auto-selected
//! - All 6 Shadow Fiend abilities (and 7+ ability heroes via 8-slot MatchHud capacity) hydrate cleanly
//! - Right-click ground move order executes through the exact same `Client -> Match -> Session -> ClientApp` pipeline
//! - `WebClient::open_menu` + `launch_demo` works identically on the same single path
use dotaoss_proto::{HeroId, MapId, SlotId};
use gemdota2_assets::cook::{CookOptions, HeroSelection, MapChoice};
use gemdota2_client::{Client, HostEvent, Modifiers, resolve_hero_name};
use gemdota2_engine::api::{AllyClick, Clock, Gesture, Input, MatchHud, Phase};
use gemdota2_feed::Match;
use gemdota2_testkit::{Expected, Manual, expect, panorama};
use gemdota2_ui::{DocumentId, Pointer, Ui, UiTime, Viewport, hud::Hud};
use gemdota2_web::WebClient;

const DEMO_MAP_ID: MapId = MapId(1);
const DOTA_MAP_ID: MapId = MapId(0);

fn child_center_px(ui: &Ui, scope: gemdota2_ui::PanelId, id: &str) -> [u32; 2] {
    let pid = ui
        .resolve(scope, id)
        .unwrap_or_else(|e| panic!("panel #{id}: {e}"));
    let bounds = ui.panel(pid).expect("panel").geometry.bounds();
    let phys = ui.viewport().physical(bounds);
    [
        ((i64::from(phys[0].raw()) + i64::from(phys[2].raw()) / 2) / 64).clamp(0, 1279) as u32,
        ((i64::from(phys[1].raw()) + i64::from(phys[3].raw()) / 2) / 64).clamp(0, 719) as u32,
    ]
}

fn click_px(client: &mut Client, clock: &mut Clock<Manual>, px: [u32; 2]) {
    for gesture in [Gesture::Move, Gesture::Down, Gesture::Up] {
        clock.port_mut().nanos += 16_000_000;
        let t = clock.now().expect("click tick");
        client
            .on_event(
                t,
                HostEvent::Pointer {
                    source: Pointer::Mouse,
                    gesture,
                    pixel: px,
                    shift: false,
                },
            )
            .expect("pointer click");
    }
}

fn tap_key(client: &mut Client, clock: &mut Clock<Manual>, code: &str) {
    for down in [true, false] {
        clock.port_mut().nanos += 16_000_000;
        let t = clock.now().expect("key tick");
        client
            .on_event(
                t,
                HostEvent::Key {
                    code,
                    modifiers: Modifiers::default(),
                    down,
                },
            )
            .expect("key edge");
    }
}

#[test]
fn embedded_hero_demo_shadow_fiend_spawns_focuses_hydrates_abilities_and_moves() {
    let sf = resolve_hero_name("nevermore");
    let sf_full = resolve_hero_name("npc_dota_hero_nevermore");
    let sf_num = resolve_hero_name(&HeroId::SHADOW_FIEND.0.to_string());
    expect(
        (sf, sf_full, sf_num),
        Expected::contract(
            "resolve_hero_name resolves short slug, full key, and numeric ID identically",
            (
                Some(HeroId::SHADOW_FIEND),
                Some(HeroId::SHADOW_FIEND),
                Some(HeroId::SHADOW_FIEND),
            ),
        ),
    );

    let mut clock = Clock::new(Manual::default());
    let t0 = clock.now().expect("t0");
    let mut client = Client::new(Match::network(), t0, [1280, 720]);

    client
        .launch_demo(t0, HeroId::SHADOW_FIEND)
        .expect("launch embedded Hero Demo");
    client.advance_frame(t0).expect("advance initial frame");

    // 1. Hero spawns alive on tick 1, Playing phase, Demo map active, auto-selected, camera focused.
    let (sf_id, start_pos, ab_count, active_map, phase, selected, camera_dist_sq) = {
        let snap = client.session().snapshot(t0);
        let frame = snap.frame.as_ref().expect("initial frame");
        let hero = frame.hero(SlotId(0)).expect("Radiant seat 0 hero");
        let obs = hero.observation();
        let focus = client
            .camera()
            .focus_point(t0, client.terrain(), Some(obs.pos))
            .raw();
        let dx = (focus[0] - i64::from(obs.pos.x.raw)) >> 16;
        let dy = (focus[1] - i64::from(obs.pos.y.raw)) >> 16;
        (
            obs.id,
            obs.pos,
            obs.abilities.len(),
            client.active_map_id(),
            client.phase(),
            snap.selected_unit,
            dx * dx + dy * dy,
        )
    };
    expect(
        (phase, active_map, selected, ab_count, camera_dist_sq <= 4),
        Expected::contract(
            "Shadow Fiend Hero Demo spawns Playing on DEMO map, auto-selected, 6 abilities, camera centered",
            (Phase::Playing, Some(DEMO_MAP_ID), Some(sf_id), 6, true),
        ),
    );

    // 2. Stock Panorama MatchHud mounts with 8-ability capacity and binds Shadow Fiend cleanly.
    let stock = panorama::install().mount(
        DocumentId::new(401).expect("doc id"),
        Viewport::new(1280, 720).expect("viewport"),
        UiTime::ZERO,
    );
    let mut hud = MatchHud::new(Hud::with_history(stock, 8, &[], 8).expect("mount 8-ability HUD"));
    let snap = client.session().snapshot(t0);
    hud.bind(&snap, client.session().app().quotes_for(&snap))
        .expect("bind SF HUD");

    // 3. Issue a right-click ground move order through the normal pointer pipeline and advance 1.5s.
    clock.port_mut().nanos += 16_000_000;
    let t_click = clock.now().expect("t_click");
    client
        .on_event(
            t_click,
            HostEvent::Pointer {
                source: Pointer::Mouse,
                gesture: Gesture::Context(AllyClick::Follow),
                pixel: [960, 320],
                shift: false,
            },
        )
        .expect("right-click ground move");
    for _ in 0..45 {
        clock.port_mut().nanos += 33_333_334;
        let t = clock.now().expect("tick");
        client.advance_frame(t).expect("advance local sim");
    }
    let t_after = clock.now().expect("t_after");
    let moved_dist_sq = {
        let snap = client.session().snapshot(t_after);
        let hero = snap
            .frame
            .as_ref()
            .expect("frame after move")
            .hero(SlotId(0))
            .expect("SF after move");
        let end_pos = hero.observation().pos;
        let dx = i64::from((end_pos.x.raw - start_pos.x.raw) >> 16);
        let dy = i64::from((end_pos.y.raw - start_pos.y.raw) >> 16);
        dx * dx + dy * dy
    };
    expect(
        moved_dist_sq > 100 * 100,
        Expected::contract(
            "right-click ground move advances Shadow Fiend >100 units inside embedded LocalMatch",
            true,
        ),
    );

    // 4. Leaving embedded Demo returns cleanly to Phase::Offline.
    clock.port_mut().nanos += 16_000_000;
    let t_leave = clock.now().expect("t_leave");
    client.input(t_leave, Input::Leave).expect("leave demo");
    expect(
        client.phase(),
        Expected::contract(
            "leaving embedded Hero Demo returns to Offline",
            Phase::Offline,
        ),
    );
}

#[test]
fn embedded_hero_demo_handles_high_ability_count_heroes_and_web_entrypoint() {
    // 1. Verify high-ability heroes (>=6) and 8-ability couriers bind cleanly on 9-slot MatchHud
    //    and toggle stock Dota 7029 ability-count classes on #Hud (root), NOT #abilities.
    let invoker = resolve_hero_name("invoker").expect("resolve invoker");
    let mut clock = Clock::new(Manual::default());
    let t0 = clock.now().expect("t0");
    let mut client = Client::new(Match::network(), t0, [1280, 720]);
    client
        .launch_demo(t0, invoker)
        .expect("launch invoker demo");
    let stock = panorama::install().mount(
        DocumentId::new(402).expect("doc id"),
        Viewport::new(1280, 720).expect("viewport"),
        UiTime::ZERO,
    );
    let mut hud = MatchHud::new(Hud::with_history(stock, 9, &[], 8).expect("mount 9-ability HUD"));
    let snap = client.session().snapshot(t0);
    let invoker_abs = snap
        .frame
        .as_ref()
        .and_then(|f| f.hero(SlotId(0)))
        .map_or(0, |h| h.observation().abilities.len());
    let invoker_vis = snap
        .frame
        .as_ref()
        .and_then(|f| f.hero(SlotId(0)))
        .map_or(0, |h| {
            h.observation()
                .abilities
                .iter()
                .filter(|a| a.visible)
                .count()
        });
    hud.bind(&snap, client.session().app().quotes_for(&snap))
        .expect("bind high-ability hero HUD without limit error");
    let root_has_six = hud
        .ui()
        .panel(hud.ui().root())
        .expect("root")
        .classes
        .iter()
        .any(|c| c == "SixAbilities");
    expect(
        (invoker_abs >= 6, root_has_six == (invoker_vis >= 6)),
        Expected::contract(
            "high-ability hero exposes >=6 abilities and matches SixAbilities on #Hud root to visible count",
            (true, true),
        ),
    );

    // Select the 8-ability courier so 7+ / 8-ability class progression is exercised on live data.
    let courier_id = snap
        .frame
        .as_ref()
        .and_then(|f| f.courier(SlotId(0)))
        .expect("Radiant courier")
        .observation()
        .id;
    let stamp = snap.frame.as_ref().expect("frame").presented();
    clock.port_mut().nanos += 16_000_000;
    let t1 = clock.now().expect("t1");
    client
        .input(t1, Input::Select(stamp, courier_id))
        .expect("select 8-ability courier");
    let snap_c = client.session().snapshot(t1);
    let courier_abs = snap_c
        .frame
        .as_ref()
        .and_then(|f| f.unit(courier_id))
        .map_or(0, |u| {
            u.observation()
                .abilities
                .iter()
                .filter(|a| a.visible)
                .count()
        });
    hud.bind(&snap_c, client.session().app().quotes_for(&snap_c))
        .expect("bind 8-ability courier HUD");
    let root_classes = &hud.ui().panel(hud.ui().root()).expect("root").classes;
    expect(
        (
            courier_abs >= 7,
            root_classes.iter().any(|c| c == "SixAbilities"),
            root_classes.iter().any(|c| c == "SevenAbilities"),
            courier_abs < 8 || root_classes.iter().any(|c| c == "EightAbilities"),
        ),
        Expected::contract(
            "7+/8-ability unit binds cleanly on 9-slot MatchHud and sets cumulative ability classes on #Hud",
            (true, true, true, true),
        ),
    );

    // 2. Verify WebClient::open_menu -> launch_demo enters Playing identically.
    let mut web = WebClient::open_menu(1_000).expect("open menu");
    let initial_phase = web.phase();
    web.launch_demo("nevermore", 2_000)
        .expect("web launch_demo");
    let demo_phase = web.phase();
    expect(
        (initial_phase.as_str(), demo_phase.as_str()),
        Expected::contract(
            "WebClient transitions from Offline menu into embedded Playing Hero Demo",
            ("Offline", "Playing"),
        ),
    );
}

#[test]
fn in_match_menu_buttons_escape_settings_hud_parity_and_demo_a_b_practice_cycle() {
    let dota_dir =
        std::path::PathBuf::from(std::env::var_os("DOTA_DIR").expect("set DOTA_DIR to game/dota"));
    let mut opts = CookOptions::for_map(
        dota_dir,
        MapChoice::Demo,
        HeroSelection::List(vec!["npc_dota_hero_nevermore".to_owned()]),
    );
    opts.include_world = false;
    opts.include_particles = false;
    opts.include_audio = false;
    opts.include_all_units = false;
    opts.skip_mips = 1;
    let (_pack_dir, cache, desc, pack) = super::pack_cache::open_cached_pack(&opts);

    let mut clock = Clock::new(Manual::default());
    let t0 = clock.now().expect("t0");
    let mut client = Client::new(Match::network(), t0, [1280, 720]);
    client
        .mount_pack(t0, std::sync::Arc::clone(&pack), Some(desc))
        .expect("mount HUD pack");
    let reqs = client.desired_shard_requests();
    for req in reqs {
        if let Ok(completion) = cache.load(&pack, req) {
            client.on_pack_ready(t0, completion).expect("shard ready");
        }
    }
    client.hydrate_pack(t0);

    // 1. Launch Demo Hero A (Shadow Fiend) and bind real hydrated stock MatchHud.
    client
        .launch_demo(t0, HeroId::SHADOW_FIEND)
        .expect("launch Demo Hero A");
    client.advance_frame(t0).expect("advance demo A");
    client.hydrate_pack(t0);
    let _ = client.prepare_frame(t0).expect("prepare SF demo frame");

    // 2. Assert HUD visual/layout parity invariants on Demo Hero A (Shadow Fiend):
    //    - Top-left DOTAHudMenuButtons (#DashboardButton, #SettingsButton, #ToggleScoreboardButton) visible
    //    - #RoshanTimer and #TormentorTimer BOTH visible right of minimap
    //    - #StatBranchHotkey hidden (.HideStatBranchHotkey) at Level 1 with no learnable talent
    //    - All 6 SF ability slots (#Ability0..5) have uniform #ButtonSize width & height
    //    - Active SF abilities show hotkeys (Q/W/E/D/R), passive #Ability4 has no_hotkey
    let (dash_px, settings_px, score_px) = {
        let ui = client.hud_ui().expect("hydrated HUD UI");
        let menu_bar = ui.resolve(ui.root(), "MenuButtons").expect("MenuButtons");
        let has_nonzero_rect = |scope: gemdota2_ui::PanelId, id: &str| {
            ui.resolve(scope, id)
                .ok()
                .and_then(|pid| ui.panel(pid).ok())
                .is_some_and(|p| {
                    let b = p.geometry.bounds();
                    b.size[0].raw() > 0 && b.size[1].raw() > 0
                })
        };
        let root_has_six = ui
            .panel(ui.root())
            .expect("HUD root")
            .classes
            .iter()
            .any(|c| c == "SixAbilities");
        let center_block = ui.resolve(ui.root(), "center_block").expect("center_block");
        let stat_branch_hidden = ui
            .panel(center_block)
            .expect("center_block panel")
            .classes
            .iter()
            .any(|c| c == "HideStatBranchHotkey");
        let mut slot_sizes = Vec::new();
        let mut active_hotkeys_visible = true;
        let mut passive_hotkey_hidden = false;
        for idx in 0..6 {
            let slot_id = ui
                .resolve(ui.root(), &format!("Ability{idx}"))
                .expect("ability slot panel");
            let btn_size = ui.resolve(slot_id, "ButtonSize").expect("ButtonSize");
            let b = ui
                .panel(btn_size)
                .expect("ButtonSize panel")
                .geometry
                .bounds();
            slot_sizes.push((b.size[0].raw(), b.size[1].raw()));
            let classes = &ui.panel(slot_id).expect("slot panel").classes;
            if idx == 4 {
                passive_hotkey_hidden = classes.iter().any(|c| c == "no_hotkey");
            } else if classes.iter().any(|c| c == "no_hotkey") {
                active_hotkeys_visible = false;
            }
        }
        let uniform_slots = slot_sizes.len() == 6
            && slot_sizes[0].0 > 0
            && slot_sizes.iter().all(|&s| s == slot_sizes[0]);
        expect(
            (
                has_nonzero_rect(menu_bar, "DashboardButton"),
                has_nonzero_rect(menu_bar, "SettingsButton"),
                has_nonzero_rect(menu_bar, "ToggleScoreboardButton"),
                has_nonzero_rect(ui.root(), "RoshanTimer"),
                has_nonzero_rect(ui.root(), "TormentorTimer"),
                root_has_six,
                stat_branch_hidden,
                uniform_slots,
                active_hotkeys_visible,
                passive_hotkey_hidden,
            ),
            Expected::contract(
                "SF Demo HUD shows MenuButtons, Roshan+Tormentor timers, SixAbilities on #Hud, hides [U], renders uniform 6 ability slots & active hotkeys",
                (true, true, true, true, true, true, true, true, true, true),
            ),
        );
        (
            child_center_px(ui, menu_bar, "DashboardButton"),
            child_center_px(ui, menu_bar, "SettingsButton"),
            child_center_px(ui, menu_bar, "ToggleScoreboardButton"),
        )
    };

    // 3. Escape with no overlay open opens Settings over HUD; Escape again closes it.
    tap_key(&mut client, &mut clock, "Escape");
    expect(
        client.settings_open(),
        Expected::contract("Escape with no overlay open opens Settings over HUD", true),
    );
    tap_key(&mut client, &mut clock, "Escape");
    expect(
        client.settings_open(),
        Expected::contract("Second Escape closes Settings modal", false),
    );

    // 4. Clicking top-left #SettingsButton opens Settings; Escape closes it.
    click_px(&mut client, &mut clock, settings_px);
    expect(
        client.settings_open(),
        Expected::contract("Clicking #SettingsButton opens Settings over HUD", true),
    );
    tap_key(&mut client, &mut clock, "Escape");
    expect(
        client.settings_open(),
        Expected::contract("Escape closes Settings opened via #SettingsButton", false),
    );

    // 5. Clicking #ToggleScoreboardButton opens scoreboard; Escape closes it without opening Settings.
    click_px(&mut client, &mut clock, score_px);
    expect(
        client.scores_open(),
        Expected::contract("Clicking #ToggleScoreboardButton opens scoreboard", true),
    );
    tap_key(&mut client, &mut clock, "Escape");
    expect(
        (client.scores_open(), client.settings_open()),
        Expected::contract(
            "Escape closes open scoreboard without opening Settings",
            (false, false),
        ),
    );

    // 6. Click top-left #DashboardButton -> leave Demo Hero A -> Phase::Offline & active_map == None.
    click_px(&mut client, &mut clock, dash_px);
    expect(
        (client.phase(), client.active_map_id()),
        Expected::contract(
            "Clicking #DashboardButton leaves Demo Hero A cleanly back to Offline Main Menu",
            (Phase::Offline, None),
        ),
    );

    // 7. Launch Demo Hero B (Invoker) -> verify hero & DEMO map -> click #DashboardButton to leave.
    let invoker = resolve_hero_name("invoker").expect("invoker");
    clock.port_mut().nanos += 16_000_000;
    let t_b = clock.now().expect("t_b");
    client
        .launch_demo(t_b, invoker)
        .expect("launch Demo Hero B");
    client.advance_frame(t_b).expect("advance demo B");
    let _ = client
        .prepare_frame(t_b)
        .expect("prepare Demo Hero B frame");
    let hero_b = {
        let snap = client.session().snapshot(t_b);
        snap.frame
            .as_ref()
            .and_then(|f| f.hero(SlotId(0)))
            .and_then(|h| h.observation().hero)
    };
    expect(
        (client.phase(), client.active_map_id(), hero_b),
        Expected::contract(
            "Demo Hero B spawns Invoker cleanly on DEMO map",
            (Phase::Playing, Some(DEMO_MAP_ID), Some(invoker)),
        ),
    );
    click_px(&mut client, &mut clock, dash_px);
    expect(
        (client.phase(), client.active_map_id()),
        Expected::contract(
            "Clicking #DashboardButton leaves Demo Hero B back to Offline",
            (Phase::Offline, None),
        ),
    );

    // 8. Launch Practice (Lina) -> verify hero & DOTA map AND Roshan+Tormentor timers on dota map.
    let lina = resolve_hero_name("lina").expect("lina");
    clock.port_mut().nanos += 16_000_000;
    let t_p = clock.now().expect("t_p");
    client
        .launch_practice(t_p, lina)
        .expect("launch Practice match");
    client.advance_frame(t_p).expect("advance practice");
    let _ = client.prepare_frame(t_p).expect("prepare Practice frame");
    let (hero_p, practice_tormentor_ok) = {
        let snap = client.session().snapshot(t_p);
        let ui = client.hud_ui().expect("Practice HUD UI");
        let torm_ok = ui
            .resolve(ui.root(), "TormentorTimer")
            .ok()
            .and_then(|pid| ui.panel(pid).ok())
            .is_some_and(|p| {
                let b = p.geometry.bounds();
                b.size[0].raw() > 0 && b.size[1].raw() > 0
            });
        let hero = snap
            .frame
            .as_ref()
            .and_then(|f| f.hero(SlotId(0)))
            .and_then(|h| h.observation().hero);
        (hero, torm_ok)
    };
    expect(
        (
            client.phase(),
            client.active_map_id(),
            hero_p,
            practice_tormentor_ok,
        ),
        Expected::contract(
            "Practice launches Lina cleanly on DOTA map with visible TormentorTimer",
            (Phase::Playing, Some(DOTA_MAP_ID), Some(lina), true),
        ),
    );
}
