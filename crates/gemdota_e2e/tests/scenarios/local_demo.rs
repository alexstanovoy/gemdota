//! Embedded in-process Hero Demo & solo practice E2E tests (`Link::Local(dotaoss_world::LocalMatch)`):
//! - Shadow Fiend spawns alive on tick 1, camera focuses on hero, hero is auto-selected
//! - All 6 Shadow Fiend abilities (and 7+ ability heroes via 8-slot MatchHud capacity) hydrate cleanly
//! - Right-click ground move order executes through the exact same `Client -> Match -> Session -> ClientApp` pipeline
//! - `WebClient::open_menu` + `launch_demo` works identically on the same single path
use dotaoss_proto::{
    AbilitySlot, Cheat, EntityId, Fixed, HeroId, MapId, SlotId, Team, UnitKind, Vec2,
};
use gemdota_client::{Client, HostEvent, Modifiers, resolve_hero_name};
use gemdota_cooker::{CookOptions, HeroSelection, MapChoice};
use gemdota_engine::api::{Action, AllyClick, Clock, Gesture, Input, MatchHud, Phase};
use gemdota_feed::Match;
use gemdota_testkit::{Expected, Manual, expect, panorama};
use gemdota_ui::{DocumentId, Pointer, Ui, UiTime, Viewport, hud::Hud};
use gemdota_web::WebClient;

const DEMO_MAP_ID: MapId = MapId(1);
const DOTA_MAP_ID: MapId = MapId(0);

fn child_center_px(ui: &Ui, scope: gemdota_ui::PanelId, id: &str) -> [u32; 2] {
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
                    repeat: false,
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
        let hero = frame.hero(SlotId::of::<0>()).expect("Radiant seat 0 hero");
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
            .hero(SlotId::of::<0>())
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
        .and_then(|f| f.hero(SlotId::of::<0>()))
        .map_or(0, |h| h.observation().abilities.len());
    hud.bind(&snap, client.session().app().quotes_for(&snap))
        .expect("bind high-ability hero HUD without limit error");
    let hud_elements = hud
        .ui()
        .resolve(hud.ui().root(), "HUDElements")
        .expect("HUDElements");
    let has_six = hud
        .ui()
        .panel(hud_elements)
        .expect("HUDElements")
        .classes
        .iter()
        .any(|c| c == "SixAbilities");
    expect(
        (invoker_abs >= 6, has_six),
        Expected::contract(
            "high-ability hero exposes >=6 abilities and has SixAbilities on #HUDElements before it invokes any",
            (true, true),
        ),
    );

    // Select the 8-ability courier so 7+ / 8-ability class progression is exercised on live data.
    let courier_id = snap
        .frame
        .as_ref()
        .and_then(|f| f.courier(SlotId::of::<0>()))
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
        .map_or(0, |u| u.observation().abilities.len());
    hud.bind(&snap_c, client.session().app().quotes_for(&snap_c))
        .expect("bind 8-ability courier HUD");
    let elem_classes = &hud.ui().panel(hud_elements).expect("HUDElements").classes;
    expect(
        (
            courier_abs >= 7,
            elem_classes.iter().any(|c| c == "SixAbilities"),
            elem_classes.iter().any(|c| c == "SevenAbilities"),
            courier_abs < 8 || elem_classes.iter().any(|c| c == "EightAbilities"),
        ),
        Expected::contract(
            "7+/8-ability unit binds cleanly on 9-slot MatchHud and sets cumulative ability classes on #HUDElements",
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
    let (_pack_dir, cache, pack) = super::pack_cache::open_cached_pack(&opts);

    let mut clock = Clock::new(Manual::default());
    let t0 = clock.now().expect("t0");
    let mut client = Client::new(Match::network(), t0, [1280, 720]);
    client
        .mount_pack(t0, std::sync::Arc::clone(&pack))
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
    super::pack_cache::pump_client_needed(&mut client, &cache, &pack, t0);
    client.advance_frame(t0).expect("advance demo A");
    client.hydrate_pack(t0);
    let _ = client.prepare_frame(t0).expect("prepare SF demo frame");

    // 2. Assert HUD visual/layout parity invariants on Demo Hero A (Shadow Fiend, Level 1 unlearned):
    //    - Top-left DOTAHudMenuButtons (#DashboardButton, #SettingsButton, #ToggleScoreboardButton) visible
    //    - #RoshanTimer and #TormentorTimer BOTH visible right of minimap
    //    - #StatBranchHotkey hidden (.HideStatBranchHotkey) at Level 1 with no learnable talent
    //    - SixAbilities toggled on #HUDElements -> exact 58px (+/- 1px) ability host width at 1080p
    //    - Unlearned abilities hide hotkey & mana cost and show clickable `+` #LevelUpTab
    //    - #UnitNameLabel has non-empty hero name & #quickstats shows K/D/A + LH/DN with non-zero height
    let (dash_px, settings_px, score_px, q_level_up_px) = {
        let ui = client.hud_ui().expect("hydrated HUD UI");
        let menu_bar = ui.resolve(ui.root(), "MenuButtons").expect("MenuButtons");
        let has_nonzero_rect = |scope: gemdota_ui::PanelId, id: &str| {
            ui.resolve(scope, id)
                .ok()
                .and_then(|pid| ui.panel(pid).ok())
                .is_some_and(|p| {
                    let b = p.geometry.bounds();
                    b.size[0].raw() > 0 && b.size[1].raw() > 0
                })
        };
        let hud_elements = ui.resolve(ui.root(), "HUDElements").expect("HUDElements");
        let elems_has_six = ui
            .panel(hud_elements)
            .expect("HUDElements")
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
        let unit_name_ok = ui
            .resolve(center_block, "UnitNameLabel")
            .ok()
            .and_then(|pid| ui.panel(pid).ok())
            .is_some_and(|p| {
                p.geometry.visible
                    && p.geometry.bounds().size[1].raw() > 0
                    && p.text.as_deref().is_some_and(|t| !t.trim().is_empty())
            });
        let quick_stats_ok = ui
            .resolve(ui.root(), "quickstats")
            .ok()
            .and_then(|qs| {
                let p = ui.panel(qs).ok()?;
                let non_empty_labels = ui
                    .descendants(qs)
                    .ok()?
                    .iter()
                    .filter(|d| {
                        d.geometry.visible
                            && d.geometry.bounds().size[1].raw() > 0
                            && d.text.as_deref().is_some_and(|t| !t.trim().is_empty())
                    })
                    .count();
                Some(
                    p.geometry.visible
                        && p.geometry.bounds().size[1].raw() > 0
                        && non_empty_labels >= 2,
                )
            })
            .unwrap_or(false);
        let mut slot_design_widths = Vec::new();
        let mut slot_sizes = Vec::new();
        let mut unlearned_hides_hotkey_and_mana = true;
        for idx in 0..6 {
            let slot_id = ui
                .resolve(ui.root(), &format!("Ability{idx}"))
                .expect("ability slot panel");
            let host_b = ui.panel(slot_id).expect("slot host").geometry.bounds();
            let design_w_px = (i64::from(host_b.size[0].raw()) + 32) / 64;
            slot_design_widths.push(design_w_px);
            let btn_size = ui.resolve(slot_id, "ButtonSize").expect("ButtonSize");
            let b = ui
                .panel(btn_size)
                .expect("ButtonSize panel")
                .geometry
                .bounds();
            slot_sizes.push((b.size[0].raw(), b.size[1].raw()));
            let classes = &ui.panel(slot_id).expect("slot panel").classes;
            if !classes.iter().any(|c| c == "no_hotkey")
                || !classes.iter().any(|c| c == "no_mana_cost")
            {
                unlearned_hides_hotkey_and_mana = false;
            }
        }
        let uniform_58px_slots = slot_sizes.len() == 6
            && slot_sizes[0].0 > 0
            && slot_sizes.iter().all(|&s| s == slot_sizes[0])
            && slot_design_widths.iter().all(|&w| (57..=59).contains(&w));
        let q_slot = ui.resolve(ui.root(), "Ability0").expect("Ability0");
        let q_classes = &ui.panel(q_slot).expect("Ability0").classes;
        let q_has_level_up_tab = has_nonzero_rect(q_slot, "LevelUpTab")
            && q_classes.iter().any(|c| c == "show_level_up_tab");
        let q_no_level_up_frame = !q_classes.iter().any(|c| c == "show_level_up_frame");
        let hud_has_spend = ui
            .resolve(ui.root(), "HUDElements")
            .ok()
            .and_then(|id| ui.panel(id).ok())
            .is_some_and(|p| p.classes.iter().any(|c| c == "HasAbilityToSpend"));
        expect(
            [
                has_nonzero_rect(menu_bar, "DashboardButton"),
                has_nonzero_rect(menu_bar, "SettingsButton"),
                has_nonzero_rect(menu_bar, "ToggleScoreboardButton"),
                has_nonzero_rect(ui.root(), "RoshanTimer"),
                has_nonzero_rect(ui.root(), "TormentorTimer"),
                elems_has_six,
                stat_branch_hidden,
                uniform_58px_slots,
                unlearned_hides_hotkey_and_mana,
                q_has_level_up_tab,
                q_no_level_up_frame,
                hud_has_spend,
                unit_name_ok,
                quick_stats_ok,
            ],
            Expected::contract(
                "SF Demo HUD shows MenuButtons, Roshan+Tormentor, SixAbilities & HasAbilityToSpend on #HUDElements (58px cells), hides [U], show_level_up_frame, & unlearned hotkey/mana, shows + LevelUpTab, UnitNameLabel, and QuickStats",
                [true; 14],
            ),
        );
        (
            child_center_px(ui, menu_bar, "DashboardButton"),
            child_center_px(ui, menu_bar, "SettingsButton"),
            child_center_px(ui, menu_bar, "ToggleScoreboardButton"),
            child_center_px(ui, q_slot, "LevelUpTab"),
        )
    };

    // 2b. Click Q's `+` #LevelUpTab -> learns Q -> reveals hotkey `Q` and mana cost!
    click_px(&mut client, &mut clock, q_level_up_px);
    for _ in 0..4 {
        clock.port_mut().nanos += 33_333_334;
        let t = clock.now().expect("learn tick");
        client.advance_frame(t).expect("advance learn Q");
    }
    let t_learned = clock.now().expect("t_learned");
    let _ = client
        .prepare_frame(t_learned)
        .expect("prepare learned Q frame");
    // Verify real cooked `healthbar_sheet.vtex_c` hydrated the `hbuv_healthbar_fort_bg` sprites.
    let tower_sheet_ok = client
        .world_overlay()
        .bar_art()
        .ancient
        .as_ref()
        .is_some_and(|s| {
            s.frame.uv_q16().is_some()
                && s.empty.uv_q16().is_some()
                && s.fill.uv_q16().is_some()
                && s.frame.dimensions().is_some_and(|[w, h]| w > 500 && h > 20)
        });
    expect(
        tower_sheet_ok,
        Expected::contract(
            "real cooked Dota 7029 healthbar_sheet.vtex_c hydrates stock hbuv_healthbar_fort_bg and tintable_large_* sprites",
            true,
        ),
    );
    // Open Shop Basics tab and hover Bottle to verify fractional cooldown formatting ("0.5", NOT "1").
    let shop_btn_px = {
        let ui = client.hud_ui().expect("HUD UI for ShopButton");
        let qb = ui.resolve(ui.root(), "quickbuy").expect("quickbuy");
        child_center_px(ui, qb, "ShopButton")
    };
    click_px(&mut client, &mut clock, shop_btn_px);
    clock.port_mut().nanos += 300_000_000;
    let t_shop = clock.now().expect("t_shop");
    let _ = client.prepare_frame(t_shop).expect("prepare shop frame");
    let bottle_px = {
        let hud = client.match_hud().expect("HUD for Bottle").hud();
        let bottle = super::hud_demo::find_cell(hud, "item_bottle", None);
        panel_center_px(&hud.ui, bottle.expect("Bottle entry in mounted shop"))
    };
    let t_hb = clock.now().expect("t_hb");
    client
        .on_pointer(t_hb, Pointer::Mouse, Gesture::Move, bottle_px, false)
        .expect("hover bottle");
    clock.port_mut().nanos += 400_000_000;
    let t_hb2 = clock.now().expect("t_hb2");
    let _ = client
        .prepare_frame(t_hb2)
        .expect("prepare bottle tooltip frame");
    let (bottle_name, bottle_cd_text) = {
        let ui = client.hud_ui().expect("HUD UI bottle tooltip");
        let win = ui
            .resolve(ui.root(), "DOTATooltipAbilityWindow")
            .expect("DOTATooltipAbilityWindow");
        let name = ui
            .resolve(win, "AbilityName")
            .ok()
            .and_then(|id| ui.panel(id).ok())
            .and_then(|p| p.text.clone());
        let cd = ui
            .resolve(win, "AbilityCooldown")
            .ok()
            .and_then(|id| ui.panel(id).ok())
            .and_then(|p| p.text.clone());
        (name, cd)
    };
    expect(
        (
            bottle_name.as_deref().map(str::trim),
            bottle_cd_text.as_deref().map(str::trim),
        ),
        Expected::contract(
            "Bottle shop tooltip displays 'BOTTLE' with exact fractional cooldown '0.5' (not rounded '1')",
            (Some("BOTTLE"), Some("0.5")),
        ),
    );
    // Close shop so subsequent assertions operate on clean HUD.
    click_px(&mut client, &mut clock, shop_btn_px);
    clock.port_mut().nanos += 300_000_000;
    let _ = client
        .prepare_frame(clock.now().expect("t_shop_close"))
        .expect("close shop");
    let (q_learned_level, q_hotkey_text, q_shows_mana) = {
        let snap = client.session().snapshot(t_learned);
        let lvl = snap
            .frame
            .as_ref()
            .and_then(|f| f.hero(SlotId::of::<0>()))
            .and_then(|h| h.observation().abilities.first())
            .and_then(|a| a.level)
            .unwrap_or(0);
        let ui = client.hud_ui().expect("HUD UI after learn Q");
        let q_slot = ui.resolve(ui.root(), "Ability0").expect("Ability0");
        let hk_text = ui
            .resolve(q_slot, "HotkeyText")
            .ok()
            .and_then(|pid| ui.panel(pid).ok())
            .filter(|p| p.geometry.visible)
            .and_then(|p| p.text.clone());
        let shows_mana = !ui
            .panel(q_slot)
            .expect("Ability0")
            .classes
            .iter()
            .any(|c| c == "no_mana_cost");
        (lvl, hk_text, shows_mana)
    };
    expect(
        (q_learned_level, q_hotkey_text.as_deref(), q_shows_mana),
        Expected::contract(
            "clicking Q's + LevelUpTab learns Q (level 1) and reveals hotkey 'Q' + mana cost",
            (1, Some("Q"), true),
        ),
    );

    // 3. Escape with no overlay open opens Settings over HUD (streaming the dedicated
    //    Pack v13 `settings` bucket on demand when not yet prefetched); Escape again closes it.
    tap_key(&mut client, &mut clock, "Escape");
    super::pack_cache::pump_client_needed(
        &mut client,
        &cache,
        &pack,
        clock.now().expect("t_settings_pump"),
    );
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

    // 6. Safe in-match Dashboard overlay: 1 click on #DashboardButton MUST NOT send LeaveGame;
    //    it opens Dashboard with RETURN TO GAME & DISCONNECT. ReturnToGame restores HUD, Escape
    //    dismisses overlay, and explicit DISCONNECT leaves Demo Hero A cleanly to Offline.
    click_px(&mut client, &mut clock, dash_px);
    let t_ov = clock.now().expect("t_ov");
    let _ = client
        .prepare_frame(t_ov)
        .expect("prepare in-match dashboard overlay");
    let (return_px, disconnect_px, find_match_px, find_match_disabled) = {
        let ui = client.active_ui().expect("in-match dashboard overlay UI");
        let action0 = ui.resolve(ui.root(), "QueueAction0").expect("QueueAction0");
        let disabled = ui
            .panel(action0)
            .expect("QueueAction0 panel")
            .state
            .disabled;
        (
            child_center_px(ui, ui.root(), "ReturnToGameButton"),
            child_center_px(ui, ui.root(), "DisconnectButton"),
            child_center_px(ui, ui.root(), "QueueAction0"),
            disabled,
        )
    };
    expect(
        (
            client.phase(),
            client.is_dashboard_over_match(),
            find_match_disabled,
        ),
        Expected::contract(
            "One click on #DashboardButton opens in-match Dashboard overlay with FIND MATCH disabled and without leaving match",
            (Phase::Playing, true, true),
        ),
    );
    // Clicking FIND MATCH while Dashboard overlays a live match must be blocked (never abandons!).
    click_px(&mut client, &mut clock, find_match_px);
    let t_after_find = clock.now().expect("t_after_find");
    let hero_still_in_frame = client
        .session()
        .snapshot(t_after_find)
        .frame
        .as_ref()
        .is_some_and(|f| f.hero(SlotId::of::<0>()).is_some());
    expect(
        (
            client.phase(),
            client.is_dashboard_over_match(),
            hero_still_in_frame,
        ),
        Expected::contract(
            "Clicking FIND MATCH while Dashboard overlays a live match keeps Playing, overlay open, and hero in frame",
            (Phase::Playing, true, true),
        ),
    );
    click_px(&mut client, &mut clock, return_px);
    expect(
        (client.phase(), client.is_dashboard_over_match()),
        Expected::contract(
            "Clicking RETURN TO GAME closes Dashboard overlay and keeps match Playing",
            (Phase::Playing, false),
        ),
    );
    click_px(&mut client, &mut clock, dash_px);
    tap_key(&mut client, &mut clock, "Escape");
    expect(
        (client.phase(), client.is_dashboard_over_match()),
        Expected::contract(
            "Pressing Escape closes in-match Dashboard overlay back to HUD",
            (Phase::Playing, false),
        ),
    );
    click_px(&mut client, &mut clock, dash_px);
    click_px(&mut client, &mut clock, disconnect_px);
    expect(
        (
            client.phase(),
            client.active_map_id(),
            client.is_dashboard_over_match(),
        ),
        Expected::contract(
            "Clicking DISCONNECT in Dashboard overlay leaves Demo Hero A cleanly back to Offline",
            (Phase::Offline, None, false),
        ),
    );

    // 7. Launch Demo Hero B (Invoker) -> verify hero & DEMO map -> #DashboardButton -> DISCONNECT.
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
            .and_then(|f| f.hero(SlotId::of::<0>()))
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
    click_px(&mut client, &mut clock, disconnect_px);
    expect(
        (client.phase(), client.active_map_id()),
        Expected::contract(
            "Clicking #DashboardButton -> DISCONNECT leaves Demo Hero B back to Offline",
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
            .and_then(|f| f.hero(SlotId::of::<0>()))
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

#[test]
fn seated_match_space_does_not_pause_f9_toggles_once_on_hold_and_tab_consumed() {
    let mut clock = Clock::new(Manual::default());
    let t0 = clock.now().expect("t0");
    let mut client = Client::new(Match::network(), t0, [1280, 720]);
    client.mount_keys(super::load_keys("ARROW"));
    client
        .launch_demo(t0, HeroId::SHADOW_FIEND)
        .expect("launch demo");
    client.advance_frame(t0).expect("advance t0");

    // 1. Space MUST NOT pause a seated match (Space is replay-only playback pause).
    clock.port_mut().nanos += 16_000_000;
    let t1 = clock.now().expect("t1");
    client
        .on_key(t1, "Space", Modifiers::default(), true, false)
        .expect("Space down");
    client
        .on_key(t1, "Space", Modifiers::default(), false, false)
        .expect("Space up");
    client.advance_frame(t1).expect("advance after Space");
    let paused_after_space = client.session().snapshot(t1).pause.is_some();

    // 2. F9 pauses the seated match, and held F9 (OS key repeat) fires only once.
    clock.port_mut().nanos += 16_000_000;
    let t2 = clock.now().expect("t2");
    let f9_consumed = client
        .on_key(t2, "F9", Modifiers::default(), true, false)
        .expect("F9 down");
    client.advance_frame(t2).expect("advance after F9");
    let paused_after_f9 = client.session().snapshot(t2).pause.is_some();

    clock.port_mut().nanos += 16_000_000;
    let t3 = clock.now().expect("t3");
    let f9_repeat_consumed = client
        .on_key(t3, "F9", Modifiers::default(), true, true)
        .expect("F9 repeat");
    client.advance_frame(t3).expect("advance after F9 repeat");
    let paused_after_f9_repeat = client.session().snapshot(t3).pause.is_some();
    client
        .on_key(t3, "F9", Modifiers::default(), false, false)
        .expect("F9 up");

    // Second real F9 press unpauses cleanly.
    clock.port_mut().nanos += 16_000_000;
    let t4 = clock.now().expect("t4");
    client
        .on_key(t4, "F9", Modifiers::default(), true, false)
        .expect("F9 unpause down");
    client
        .on_key(t4, "F9", Modifiers::default(), false, false)
        .expect("F9 unpause up");
    client.advance_frame(t4).expect("advance after F9 unpause");
    let paused_after_unpause = client.session().snapshot(t4).pause.is_some();

    // 3. Bound Tab returns consumed == true even with only 1 unit selected (prevents browser Tab focus).
    let selected_count = client.session().snapshot(t4).selected_units.len();
    let tab_consumed = client
        .on_key(t4, "Tab", Modifiers::default(), true, false)
        .expect("Tab down");
    let tab_repeat_consumed = client
        .on_key(t4, "Tab", Modifiers::default(), true, true)
        .expect("Tab repeat");
    client
        .on_key(t4, "Tab", Modifiers::default(), false, false)
        .expect("Tab up");

    expect(
        (
            paused_after_space,
            f9_consumed,
            paused_after_f9,
            f9_repeat_consumed,
            paused_after_f9_repeat,
            paused_after_unpause,
            selected_count,
            tab_consumed,
            tab_repeat_consumed,
        ),
        Expected::contract(
            "seated match ignores Space pause, toggles pause on F9 once per press (not repeat), and consumes bound Tab with 1 unit selected",
            (false, true, true, true, true, false, 1, true, true),
        ),
    );
}

#[test]
fn spectator_both_teams_fow_unions_radiant_and_dire_while_fogging_unseen_areas() {
    use dotaoss_proto::{Cheat, Team, Vec2};
    use gemdota_client::fog::{FOG_GRID_SIZE, FogGrid};
    use gemdota_engine::api::{Action, Perspective, collect_perspective_sight};
    use gemdota_testkit::{Client as TestClient, Server};

    let dota_bounds = [-256.0_f32, -256.0, 18944.0, 18944.0];
    let sample_at = |buf: &[u8], pos: Vec2| -> u8 {
        let fx =
            ((pos.x.raw as f32 / 65536.0 - dota_bounds[0]) / dota_bounds[2]).clamp(0.0, 0.9999);
        let fy =
            ((pos.y.raw as f32 / 65536.0 - dota_bounds[1]) / dota_bounds[3]).clamp(0.0, 0.9999);
        let x = (fx * FOG_GRID_SIZE as f32) as usize;
        let y = (fy * FOG_GRID_SIZE as f32) as usize;
        buf[y * FOG_GRID_SIZE as usize + x]
    };

    let server = Server::solo_cheats_with_spectators();
    let mut radiant = server.connect("left");
    radiant.until("left seated", |a| a.lobby().slot == Some(SlotId::of::<0>()));
    let mut spectator = server.connect_spectator("observer");
    spectator.until("observer lobby", |a| a.phase() == Phase::Lobby);
    let mut dire = server.connect("right");
    for (c, h) in [(&mut radiant, HeroId::AXE), (&mut dire, HeroId::PUDGE)] {
        c.until("selecting", |a| a.phase() == Phase::Selecting);
        c.act(Input::LockIn(h));
    }
    for c in [&mut radiant, &mut dire, &mut spectator] {
        c.until("playing", |a| a.phase() == Phase::Playing);
    }
    for _ in 0..10 {
        TestClient::step(&mut radiant, &mut dire);
    }
    let target = radiant.app().latest_tick().unwrap();
    spectator.until("spec caught up", |a| {
        a.latest_tick().is_some_and(|t| t >= target)
    });

    let t_spec = spectator.now();
    let snap = spectator.app().snapshot(t_spec);
    let frame = snap.frame.as_ref().expect("spectator frame");
    let rad_hero = frame
        .units()
        .find(|u| u.observation().team == Team::Radiant && u.observation().hero.is_some())
        .expect("Radiant hero")
        .observation()
        .pos;
    let dire_hero = frame
        .units()
        .find(|u| u.observation().team == Team::Dire && u.observation().hero.is_some())
        .expect("Dire hero")
        .observation()
        .pos;
    let unseen_corner = Vec2::from_ints(1500, 16500);

    let rad_sources = collect_perspective_sight(frame, Perspective::Team(Team::Radiant));
    let dire_sources = collect_perspective_sight(frame, Perspective::Team(Team::Dire));
    let both_sources = collect_perspective_sight(frame, Perspective::Spectator);

    let mut grid = FogGrid::new(FOG_GRID_SIZE);
    let _ = grid.update(Some(frame), Some(dota_bounds));
    // Who sees a place sees all of it, but the light on the ground is soft next to trees.
    let sees = |pos: Vec2| {
        let place = [pos.x, pos.y].map(|axis| axis.raw as f32 / 65536.0);
        grid.shows(dota_bounds, place) && sample_at(grid.texels(), pos) > 127
    };
    let [sees_rad, sees_dire] = [rad_hero, dire_hero].map(sees);
    let fogs_unseen = sample_at(grid.texels(), unseen_corner) == 0;
    let has_minimap_fog = grid
        .minimap_fog([0, 0, 18432, 18432], dota_bounds)
        .is_some();

    // Enabling explicit all_vision cheat clears FoW everywhere.
    let rad_stamp = radiant.frame().presented();
    radiant.act(Input::Play(
        rad_stamp,
        Action::Setup(Cheat::AllVision { on: true }),
    ));
    for _ in 0..5 {
        TestClient::step(&mut radiant, &mut dire);
    }
    let target2 = radiant.app().latest_tick().unwrap();
    spectator.until("spec all_vision", |a| {
        a.latest_tick().is_some_and(|t| t >= target2)
    });
    let t_all = spectator.now();
    let snap_all = spectator.app().snapshot(t_all);
    let frame_all = snap_all.frame.as_ref().expect("all_vision frame");
    let _ = grid.update(Some(frame_all), Some(dota_bounds));
    let all_vision_clears = sample_at(grid.texels(), unseen_corner) == 255;
    let all_vision_no_minimap_fog = grid
        .minimap_fog([0, 0, 18432, 18432], dota_bounds)
        .is_none();

    radiant.act(Input::Leave);
    dire.act(Input::EndTurn);
    radiant.until("ended", |a| matches!(a.phase(), Phase::Ended(_)));

    expect(
        (
            both_sources.len() == rad_sources.len() + dire_sources.len(),
            sees_rad,
            sees_dire,
            fogs_unseen,
            has_minimap_fog,
            all_vision_clears,
            all_vision_no_minimap_fog,
        ),
        Expected::contract(
            "Spectator Fog: Both Teams unions Radiant U Dire vision, keeps unseen map corners fogged, and clears only on explicit all_vision",
            (true, true, true, true, true, true, true),
        ),
    );
}

#[test]
fn buff_row_lift_battle_hunger_numbers_and_stale_hover_clear() {
    let dota_dir = gemdota_testkit::resolve_dota_dir();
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
    let (_pack_dir, cache, pack) = super::pack_cache::open_cached_pack(&opts);

    let mut clock = Clock::new(Manual::default());
    clock.port_mut().nanos = 1_000_000_000;
    let t0 = clock.now().expect("t0");
    let viewport = [1920, 1080];
    let mut client = Client::new(Match::network(), t0, viewport);
    client
        .mount_pack(t0, std::sync::Arc::clone(&pack))
        .expect("mount HUD pack");
    for req in client.desired_shard_requests() {
        if let Ok(completion) = cache.load(&pack, req) {
            client.on_pack_ready(t0, completion).expect("shard ready");
        }
    }
    client.hydrate_pack(t0);

    client
        .launch_demo(t0, HeroId::AXE)
        .expect("launch Axe demo");
    super::pack_cache::pump_client_needed(&mut client, &cache, &pack, t0);
    client.advance_frame(t0).expect("advance Axe demo");
    client.hydrate_pack(t0);
    let step = |client: &mut Client, clock: &mut Clock<Manual>, count: usize| {
        for _ in 0..count {
            clock.port_mut().nanos += 33_333_334;
            let t = clock.now().expect("tick");
            client.advance_frame(t).expect("advance");
            let _ = client.prepare_frame(t).expect("prepare");
        }
    };
    step(&mut client, &mut clock, 12);

    // Level Axe to 6 and learn Battle Hunger 3 times.
    let issue = |client: &mut Client, clock: &mut Clock<Manual>, action: Action| {
        clock.port_mut().nanos += 8_000_000;
        let t = clock.now().expect("issue");
        let stamp = client
            .session()
            .snapshot(t)
            .frame
            .as_ref()
            .expect("frame")
            .presented();
        client
            .input(t, Input::Play(stamp, action))
            .expect("play order");
    };
    issue(
        &mut client,
        &mut clock,
        Action::Setup(Cheat::Levels { count: 5 }),
    );
    step(&mut client, &mut clock, 3);
    for _ in 0..3 {
        issue(
            &mut client,
            &mut clock,
            Action::Learn(AbilitySlot::of::<1>()),
        );
        step(&mut client, &mut clock, 2);
    }

    // Spawn enemy Lina nearby and cast level-3 Battle Hunger on her.
    let axe_pos = {
        let t = clock.now().expect("t");
        client
            .session()
            .snapshot(t)
            .frame
            .as_ref()
            .and_then(|f| f.hero(SlotId::of::<0>()))
            .expect("axe")
            .observation()
            .pos
    };
    let lina_spawn = Vec2 {
        x: Fixed {
            raw: axe_pos.x.raw - (330 << 16),
        },
        y: Fixed {
            raw: axe_pos.y.raw - (120 << 16),
        },
    };
    issue(
        &mut client,
        &mut clock,
        Action::Setup(Cheat::CreateHero {
            hero: HeroId::LINA,
            enemy: true,
            at: lina_spawn,
        }),
    );
    step(&mut client, &mut clock, 12);
    let lina_id = {
        let t = clock.now().expect("t");
        client
            .session()
            .snapshot(t)
            .frame
            .as_ref()
            .expect("frame")
            .units()
            .find(|u| u.observation().hero == Some(HeroId::LINA))
            .expect("enemy Lina")
            .observation()
            .id
    };
    issue(
        &mut client,
        &mut clock,
        Action::Cast(AbilitySlot::of::<1>(), dotaoss_proto::Target::Unit(lina_id)),
    );
    step(&mut client, &mut clock, 15);

    // Select Lina (she is level 1 with unspent skill point -> + tabs visible!).
    {
        clock.port_mut().nanos += 8_000_000;
        let t = clock.now().expect("t");
        let stamp = client
            .session()
            .snapshot(t)
            .frame
            .as_ref()
            .expect("frame")
            .presented();
        client
            .input(t, Input::Select(stamp, lina_id))
            .expect("select Lina");
    }
    step(&mut client, &mut clock, 10);

    // Verify HasAbilityToSpend lifted #debuffs strictly above #LevelUpTab and hovering the debuff
    // shows Battle Hunger's real non-zero numbers (20 dps, 22% slow), NOT Lina's ability tooltip.
    let (has_spend, debuff_above_tab, debuff, debuff_px) = {
        let ui = client.hud_ui().expect("HUD UI");
        let elems = ui.resolve(ui.root(), "HUDElements").expect("HUDElements");
        let has_spend = ui
            .panel(elems)
            .expect("HUDElements")
            .classes
            .iter()
            .any(|c| c == "HasAbilityToSpend");
        let tab = ui
            .resolve(
                ui.resolve(ui.root(), "Ability0").expect("Ability0"),
                "LevelUpTab",
            )
            .expect("LevelUpTab");
        let tab_top = ui
            .viewport()
            .physical(ui.panel(tab).expect("tab").geometry.bounds())[1]
            .raw();
        let debuffs = ui.resolve(ui.root(), "debuffs").expect("debuffs");
        let debuff_panel = ui
            .descendants(debuffs)
            .expect("debuffs descendants")
            .iter()
            .find(|p| {
                p.kind == "DOTABuff" && p.geometry.visible && p.geometry.bounds().size[0].raw() > 0
            })
            .expect("visible Battle Hunger debuff panel");
        let dq = ui.viewport().physical(debuff_panel.geometry.bounds());
        let debuff_bottom = dq[1].raw() + dq[3].raw();
        let cx = ((i64::from(dq[0].raw()) + i64::from(dq[2].raw()) / 2) / 64) as u32;
        let cy = ((i64::from(dq[1].raw()) + i64::from(dq[3].raw()) / 2) / 64) as u32;
        (
            has_spend,
            debuff_bottom <= tab_top + 64,
            debuff_panel.id,
            [cx, cy],
        )
    };
    clock.port_mut().nanos += 8_000_000;
    let t_hov = clock.now().expect("t_hov");
    client
        .on_pointer(t_hov, Pointer::Mouse, Gesture::Move, debuff_px, false)
        .expect("hover Battle Hunger debuff");
    step(&mut client, &mut clock, 15);
    let tooltip_texts: Vec<String> = {
        let ui = client.hud_ui().expect("HUD UI after debuff hover");
        ui.descendants(ui.root())
            .expect("descendants")
            .iter()
            .filter(|d| d.geometry.visible && d.geometry.bounds().size[1].raw() > 0)
            .filter(|d| {
                d.name
                    .as_deref()
                    .is_some_and(|n| n.contains("BuffName") || n.contains("BuffDescription"))
            })
            .filter_map(|d| d.text.clone())
            .collect()
    };
    let joined = tooltip_texts.join(" | ");
    expect(
        (
            has_spend,
            debuff_above_tab,
            joined.contains("Battle Hunger"),
            joined.contains("20") && joined.contains("22%"),
            !joined.contains("Dealing 0") && !joined.contains("by 0%"),
        ),
        Expected::contract(
            "HasAbilityToSpend lifts #debuffs above + tabs and hovering Battle Hunger shows authoritative non-zero DPS (20) & slow (22%)",
            (true, true, true, true, true),
        ),
    );
    // Build 7029 has the window 21 pixels to the right of the icon, and an arrow between them.
    let gap = {
        let ui = client.hud_ui().expect("HUD UI after debuff hover");
        let window = ui.resolve(ui.root(), "DOTATooltipBuffWindow");
        let contents = ui.resolve(window.expect("DOTATooltipBuffWindow"), "Contents");
        let [icon, contents] = [debuff, contents.expect("Contents")]
            .map(|id| ui.panel(id).expect("a mounted panel").geometry.bounds());
        (contents.origin[0] - icon.origin[0] - icon.size[0]).raw() / 64
    };
    expect(
        (gap, (19..=23).contains(&gap)),
        Expected::contract(
            "the tooltip of an effect opens to the right of its icon",
            (gap, true),
        ),
    );

    // Now test stale hover clearing: re-select Axe, hover Axe, then move Axe 500 units away
    // WITHOUT moving the cursor -> hovered_unit must clear cleanly once Axe leaves the ray!
    let axe_id = {
        let t = clock.now().expect("t");
        client
            .session()
            .snapshot(t)
            .frame
            .as_ref()
            .and_then(|f| f.hero(SlotId::of::<0>()))
            .expect("axe")
            .observation()
            .id
    };
    {
        clock.port_mut().nanos += 8_000_000;
        let t = clock.now().expect("t");
        let stamp = client
            .session()
            .snapshot(t)
            .frame
            .as_ref()
            .expect("frame")
            .presented();
        client
            .input(t, Input::Select(stamp, axe_id))
            .expect("select Axe");
    }
    step(&mut client, &mut clock, 4);
    let axe_screen_px = {
        let t = clock.now().expect("t");
        let snap = client.session().snapshot(t);
        let f = snap.frame.as_ref().expect("frame");
        let pos = f.unit(axe_id).expect("axe").observation().pos;
        let cam = client
            .camera()
            .camera(t, viewport, client.terrain(), Some(pos))
            .expect("cam");
        let z = client.terrain().height_at(pos);
        let ([sx, sy], _) = cam
            .project_screen_q6([
                i64::from(pos.x.raw),
                i64::from(pos.y.raw),
                i64::from(z.raw) + (80_i64 << 16),
            ])
            .expect("project Axe");
        [(sx / 64) as u32, (sy / 64) as u32]
    };
    clock.port_mut().nanos += 8_000_000;
    let t_m = clock.now().expect("t_m");
    client
        .on_pointer(t_m, Pointer::Mouse, Gesture::Move, axe_screen_px, false)
        .expect("hover Axe");
    step(&mut client, &mut clock, 2);
    let hovered_before = client.hovered_unit();

    // Walk Axe 500 units away while cursor stays completely stationary.
    let far = Vec2 {
        x: Fixed {
            raw: axe_pos.x.raw + (500 << 16),
        },
        y: axe_pos.y,
    };
    issue(&mut client, &mut clock, Action::Move(far));
    step(&mut client, &mut clock, 60);
    let hovered_after = client.hovered_unit();
    expect(
        (hovered_before, hovered_after),
        Expected::contract(
            "hovering Axe sets hovered_unit=Some(axe), and walking Axe away under a stationary cursor clears stale hovered_unit=None",
            (Some(axe_id), None),
        ),
    );
}

fn panel_center_px(ui: &Ui, pid: gemdota_ui::PanelId) -> [u32; 2] {
    let bounds = ui.panel(pid).expect("panel").geometry.bounds();
    let phys = ui.viewport().physical(bounds);
    [
        ((i64::from(phys[0].raw()) + i64::from(phys[2].raw()) / 2) / 64).clamp(0, 1279) as u32,
        ((i64::from(phys[1].raw()) + i64::from(phys[3].raw()) / 2) / 64).clamp(0, 719) as u32,
    ]
}

fn heroes_in_match(client: &Client, clock: &mut Clock<Manual>) -> Vec<(EntityId, Team)> {
    let t = clock.now().expect("t");
    let snapshot = client.session().snapshot(t);
    let frame = snapshot.frame.as_ref().expect("live frame");
    frame
        .units()
        .map(|unit| unit.observation())
        .filter(|unit| unit.kind == UnitKind::Hero)
        .map(|unit| (unit.id, unit.team))
        .collect()
}

/// Style class and name label of every hero healthbar on screen, sorted by class.
fn hero_bars(client: &Client) -> Vec<(&'static str, Option<String>)> {
    let bars = client.world_overlay().bars().expect("healthbars mounted");
    let mut shown: Vec<_> = bars
        .shown_plates()
        .filter(|plate| plate.kind.is_hero())
        .map(|plate| (plate.kind.class(), plate.name.map(str::to_owned)))
        .collect();
    shown.sort();
    shown
}

#[test]
fn hero_demo_cheat_panel_renders_collapses_and_drives_authoritative_match_state() {
    let dota_dir =
        std::path::PathBuf::from(std::env::var_os("DOTA_DIR").expect("set DOTA_DIR to game/dota"));
    let mut opts = CookOptions::for_map(
        dota_dir,
        MapChoice::Dota,
        HeroSelection::List(vec![
            "npc_dota_hero_nevermore".to_owned(),
            "npc_dota_hero_axe".to_owned(),
        ]),
    );
    opts.include_demo_map = true;
    opts.include_world = false;
    opts.include_particles = false;
    opts.include_audio = false;
    opts.include_all_units = false;
    opts.skip_mips = 1;
    let (_pack_dir, cache, pack) = super::pack_cache::open_cached_pack(&opts);

    let mut clock = Clock::new(Manual::default());
    let t0 = clock.now().expect("t0");
    let mut client = Client::new(Match::network(), t0, [1280, 720]);
    client
        .mount_pack(t0, std::sync::Arc::clone(&pack))
        .expect("mount pack");
    super::pack_cache::pump_client_needed(&mut client, &cache, &pack, t0);
    client.hydrate_pack(t0);

    let step = |client: &mut Client, clock: &mut Clock<Manual>, ticks: usize| {
        for _ in 0..ticks {
            clock.port_mut().nanos += 33_333_334;
            let t = clock.now().expect("step t");
            super::pack_cache::pump_client_needed(client, &cache, &pack, t);
            client.advance_frame(t).expect("advance frame");
            client.hydrate_pack(t);
            let _ = client.prepare_frame(t).expect("prepare frame");
        }
    };

    // 1. Practice match (RulePreset::Default) must keep stock #HudHeroDemoRoot collapsed.
    client
        .launch_practice(t0, HeroId::SHADOW_FIEND)
        .expect("launch practice");
    step(&mut client, &mut clock, 4);
    let practice_visible = {
        let ui = client.hud_ui().expect("practice HUD");
        let root = ui
            .resolve(ui.root(), "HudHeroDemoRoot")
            .expect("HudHeroDemoRoot");
        ui.panel(root).expect("panel").geometry.visible
    };
    expect(
        practice_visible,
        Expected::contract("practice match hides #HudHeroDemoRoot", false),
    );

    // 2. Hero Demo match mounts and shows stock #HudHeroDemoRoot expanded.
    let t_demo = clock.now().expect("t_demo");
    client
        .launch_demo(t_demo, HeroId::SHADOW_FIEND)
        .expect("launch hero demo");
    step(&mut client, &mut clock, 6);

    let demo_root_id = {
        let ui = client.hud_ui().expect("demo HUD");
        ui.resolve(ui.root(), "HudHeroDemoRoot")
            .expect("HudHeroDemoRoot mounted")
    };
    let (demo_visible, initially_minimized, multiplayer_hidden, hero_name_text) = {
        let ui = client.hud_ui().expect("demo HUD");
        let p = ui.panel(demo_root_id).expect("root");
        let mp = ui
            .resolve(demo_root_id, "MultiplayerCategory")
            .expect("MultiplayerCategory");
        let lbl = ui
            .resolve(demo_root_id, "SpawnHeroName")
            .expect("SpawnHeroName");
        (
            p.geometry.visible,
            p.classes.iter().any(|c| c == "Minimized"),
            !ui.panel(mp).expect("mp").geometry.visible,
            ui.panel(lbl).expect("lbl").text.clone().unwrap_or_default(),
        )
    };
    expect(
        (
            demo_visible,
            initially_minimized,
            multiplayer_hidden,
            !hero_name_text.is_empty()
                && !hero_name_text.contains('{')
                && !hero_name_text.starts_with('#'),
        ),
        Expected::contract(
            "Hero Demo shows #HudHeroDemoRoot expanded, hides #MultiplayerCategory, and resolves #SpawnHeroName",
            (true, false, true, true),
        ),
    );

    // 3. Collapse and re-expand drawer via #ControlPanelSlideThumb.
    let thumb_px = {
        let ui = client.hud_ui().expect("hud");
        child_center_px(ui, demo_root_id, "ControlPanelSlideThumb")
    };
    click_px(&mut client, &mut clock, thumb_px);
    step(&mut client, &mut clock, 12);
    let collapsed = client
        .hud_ui()
        .expect("hud")
        .panel(demo_root_id)
        .expect("root")
        .classes
        .iter()
        .any(|c| c == "Minimized");
    let thumb_px_collapsed = {
        let ui = client.hud_ui().expect("hud");
        child_center_px(ui, demo_root_id, "ControlPanelSlideThumb")
    };
    click_px(&mut client, &mut clock, thumb_px_collapsed);
    step(&mut client, &mut clock, 12);
    let expanded = !client
        .hud_ui()
        .expect("hud")
        .panel(demo_root_id)
        .expect("root")
        .classes
        .iter()
        .any(|c| c == "Minimized");
    expect(
        (collapsed, expanded),
        Expected::contract(
            "clicking #ControlPanelSlideThumb toggles .Minimized collapse and expand cleanly",
            (true, true),
        ),
    );

    let click_demo_id = |client: &mut Client, clock: &mut Clock<Manual>, id: &str| {
        let px = {
            let ui = client.hud_ui().expect("hud");
            child_center_px(ui, demo_root_id, id)
        };
        click_px(client, clock, px);
        step(client, clock, 6);
    };
    let click_demo_act = |client: &mut Client, clock: &mut Clock<Manual>, needle: &str| {
        let px = {
            let ui = client.hud_ui().expect("hud");
            let pid = gemdota_testkit::find_panel_by_onactivate(ui, demo_root_id, needle)
                .unwrap_or_else(|| panic!("missing panel with onactivate containing {needle:?}"));
            panel_center_px(ui, pid)
        };
        click_px(client, clock, px);
        step(client, clock, 6);
    };

    let remove_enabled = |client: &Client| {
        let ui = client.hud_ui().expect("hud");
        let remove =
            gemdota_testkit::find_panel_by_onactivate(ui, demo_root_id, "RemoveSelectedHeroes")
                .expect("RemoveSelectedHeroes");
        !ui.panel(remove).expect("remove").state.disabled
    };

    // 3b. +DUMMY is visible once target dummy has a template row; unsupported Madstone stays hidden.
    // REMOVE is always enabled, as in stock: pressing it skips the player's own hero.
    let (dummy_visible, madstone_hidden) = {
        let ui = client.hud_ui().expect("hud");
        let dummy = ui
            .resolve(demo_root_id, "SpawnDummyButton")
            .expect("SpawnDummyButton");
        let madstone = gemdota_testkit::find_panel_by_onactivate(
            ui,
            demo_root_id,
            "GiveMadstoneButtonPressed",
        )
        .expect("GiveMadstoneButtonPressed");
        (
            ui.panel(dummy).expect("dummy").geometry.visible,
            !ui.panel(madstone).expect("madstone").geometry.visible,
        )
    };
    expect(
        (dummy_visible, madstone_hidden, remove_enabled(&client)),
        Expected::contract(
            "+DUMMY is visible, unsupported Madstone stays hidden, and REMOVE is enabled when only own hero is selected",
            (true, true, true),
        ),
    );
    let only_own_hero = heroes_in_match(&client, &mut clock);
    let [(own_hero, Team::Radiant)] = only_own_hero[..] else {
        panic!("Hero Demo must start with only the player's Radiant hero: {only_own_hero:?}");
    };
    click_demo_act(&mut client, &mut clock, "RemoveSelectedHeroes");
    expect(
        heroes_in_match(&client, &mut clock),
        Expected::contract(
            "REMOVE with only the player's own hero selected removes nothing",
            only_own_hero.clone(),
        ),
    );

    // 4. Level Up (+1 -> level 2) and Level Max (-> level 30 with abilities learned).
    click_demo_id(&mut client, &mut clock, "LevelUpSelectedHeroesButton");
    let lvl_after_one = {
        let t = clock.now().expect("t");
        client
            .session()
            .snapshot(t)
            .frame
            .as_ref()
            .and_then(|f| f.hero(SlotId::of::<0>()))
            .expect("hero")
            .observation()
            .level
    };
    click_demo_id(&mut client, &mut clock, "LevelMaxSelectedHeroesButton");
    let (lvl_after_max, learned_abs) = {
        let t = clock.now().expect("t");
        let snap = client.session().snapshot(t);
        let obs = snap
            .frame
            .as_ref()
            .and_then(|f| f.hero(SlotId::of::<0>()))
            .expect("hero")
            .observation();
        (
            obs.level,
            obs.abilities
                .iter()
                .filter(|a| a.level.unwrap_or(0) > 0)
                .count(),
        )
    };
    expect(
        (lvl_after_one, lvl_after_max, learned_abs >= 4),
        Expected::contract(
            "Level Up raises hero to 2 and Level Max raises hero to 30 with maxed abilities",
            (2, 30, true),
        ),
    );

    // 5. Free Spells, Creeps, Towers, Night toggles update authoritative CheatSwitches & time of day.
    let (fs0, creeps0, towers0, night0) = {
        let t = clock.now().expect("t");
        let snap = client.session().snapshot(t);
        let f = snap.frame.as_ref().expect("frame");
        let c = f.cheats().expect("cheats");
        (c.free_spells, c.creeps, c.towers, f.night())
    };
    click_demo_id(&mut client, &mut clock, "FreeSpellsButton");
    click_demo_id(&mut client, &mut clock, "SpawnCreepsButton");
    click_demo_id(&mut client, &mut clock, "TowersEnabledButton");
    click_demo_id(&mut client, &mut clock, "NightEnabledButton");
    let (fs1, creeps1, towers1, night1) = {
        let t = clock.now().expect("t");
        let snap = client.session().snapshot(t);
        let f = snap.frame.as_ref().expect("frame");
        let c = f.cheats().expect("cheats");
        (c.free_spells, c.creeps, c.towers, f.night())
    };
    expect(
        (
            fs1 != fs0,
            creeps1 != creeps0,
            towers1 != towers0,
            night1 != night0,
        ),
        Expected::contract(
            "Free Spells, Creeps, Towers, and Night toggles flip authoritative match switches",
            (true, true, true, true),
        ),
    );

    // Turn Free Spells back off, cast Shadowraze (slot 0), verify cooldown > 0, then Refresh Spells!
    if fs1 {
        click_demo_id(&mut client, &mut clock, "FreeSpellsButton");
    }
    {
        clock.port_mut().nanos += 16_000_000;
        let t = clock.now().expect("t");
        let stamp = client
            .session()
            .snapshot(t)
            .frame
            .as_ref()
            .expect("f")
            .presented();
        client
            .input(
                t,
                Input::Play(
                    stamp,
                    Action::Cast(AbilitySlot::of::<0>(), dotaoss_proto::Target::None),
                ),
            )
            .expect("cast Shadowraze");
    }
    let raze_cooldown = |client: &Client, clock: &mut Clock<Manual>| {
        let t = clock.now().expect("t");
        client
            .session()
            .snapshot(t)
            .frame
            .as_ref()
            .and_then(|f| f.hero(SlotId::of::<0>()))
            .expect("hero")
            .observation()
            .abilities[0]
            .cooldown_left()
            .count()
    };
    // The cooldown starts after the 0.55 s cast point and shows up after the playout delay.
    for _ in 0..45 {
        if raze_cooldown(&client, &mut clock) > 0 {
            break;
        }
        step(&mut client, &mut clock, 1);
    }
    let cd_before_refresh = raze_cooldown(&client, &mut clock);
    click_demo_act(&mut client, &mut clock, "RefreshSpellsButtonPressed");
    let cd_after_refresh = raze_cooldown(&client, &mut clock);
    expect(
        (cd_before_refresh > 0, cd_after_refresh == 0),
        Expected::contract(
            "Refresh Spells clears active ability cooldown to zero",
            (true, true),
        ),
    );

    // 6. Invulnerability, Scepter, and Shard buttons update authoritative hero state.
    // Demo Invulnerability grants take-no-damage while leaving the hero targetable/stunnable.
    let deal_pure_damage = |client: &mut Client, clock: &mut Clock<Manual>, amount: u16| {
        clock.port_mut().nanos += 16_000_000;
        let t = clock.now().expect("t");
        let stamp = client
            .session()
            .snapshot(t)
            .frame
            .as_ref()
            .expect("f")
            .presented();
        client
            .input(
                t,
                Input::Play(
                    stamp,
                    Action::Setup(Cheat::Damage {
                        target: dotaoss_proto::Target::None,
                        amount: dotaoss_proto::CheatDamage::new(amount).expect("damage"),
                        kind: dotaoss_proto::DamageKind::Pure,
                    }),
                ),
            )
            .expect("apply damage cheat");
        step(client, clock, 4);
    };
    let hero_hp = |client: &Client, clock: &mut Clock<Manual>| {
        let t = clock.now().expect("t");
        client
            .session()
            .snapshot(t)
            .frame
            .as_ref()
            .and_then(|f| f.hero(SlotId::of::<0>()))
            .expect("hero")
            .observation()
            .hp
    };
    click_demo_act(&mut client, &mut clock, "ToggleInvulnerability");
    click_demo_act(&mut client, &mut clock, "ScepterSelectedHeroes");
    click_demo_act(&mut client, &mut clock, "ShardSelectedHeroes");
    let hp_before_invuln_hit = hero_hp(&client, &mut clock);
    deal_pure_damage(&mut client, &mut clock, 400);
    let hp_after_invuln_hit = hero_hp(&client, &mut clock);
    click_demo_act(&mut client, &mut clock, "ToggleInvulnerability");
    let hp_before_vuln_hit = hero_hp(&client, &mut clock);
    deal_pure_damage(&mut client, &mut clock, 400);
    let hp_after_vuln_hit = hero_hp(&client, &mut clock);
    let (has_scepter, has_shard) = {
        let t = clock.now().expect("t");
        let snap = client.session().snapshot(t);
        let f = snap.frame.as_ref().expect("frame");
        let p = f
            .players()
            .iter()
            .find(|p| p.slot == SlotId::of::<0>())
            .expect("player");
        (
            p.upgrades().is_some_and(|u| u.scepter_blessing),
            p.upgrades().is_some_and(|u| u.shard),
        )
    };
    expect(
        (
            hp_after_invuln_hit >= hp_before_invuln_hit,
            hp_after_vuln_hit < hp_before_vuln_hit,
            has_scepter,
            has_shard,
        ),
        Expected::contract(
            "Invuln blocks damage until toggled off, and Scepter/Shard toggle authoritative upgrades",
            (true, true, true, true),
        ),
    );

    // 7. +ENEMY and +ALLY spawn heroes that the player controls but that keep the healthbar of
    // their own team. REMOVE then takes away the selected ones and spares the player's own hero.
    let units_before_spawns = {
        let t = clock.now().expect("t");
        client
            .session()
            .snapshot(t)
            .frame
            .as_ref()
            .expect("f")
            .units()
            .count()
    };
    click_demo_id(&mut client, &mut clock, "SpawnEnemyButton");
    let (units_after_spawns, spawned_enemy_id) = {
        let t = clock.now().expect("t");
        let snap = client.session().snapshot(t);
        let f = snap.frame.as_ref().expect("f");
        let enemy = f
            .units()
            .find(|u| {
                u.observation().kind == dotaoss_proto::UnitKind::Hero
                    && u.observation().team == dotaoss_proto::Team::Dire
            })
            .map(|u| u.observation().id);
        (f.units().count(), enemy)
    };
    expect(
        (
            units_after_spawns > units_before_spawns,
            spawned_enemy_id.is_some(),
        ),
        Expected::contract("Spawn Enemy creates a live enemy hero unit", (true, true)),
    );
    let enemy_hero = spawned_enemy_id.expect("spawned enemy hero");
    click_demo_id(&mut client, &mut clock, "SpawnAllyButton");
    let ally_hero = heroes_in_match(&client, &mut clock)
        .into_iter()
        .find(|&(id, team)| id != own_hero && team == Team::Radiant)
        .map(|(id, _)| id)
        .expect("spawned allied hero");
    let shadow_fiend = || Some("Shadow Fiend".to_owned());
    expect(
        hero_bars(&client),
        Expected::contract(
            "spawned heroes show their name on an ally or enemy bar, and only the player's own hero has the own bar",
            vec![
                ("PlateAllyHero", shadow_fiend()),
                ("PlateEnemyHero", shadow_fiend()),
                ("PlateOwnHero", None),
            ],
        ),
    );

    let select = |client: &mut Client, clock: &mut Clock<Manual>, ids: Vec<EntityId>| {
        clock.port_mut().nanos += 16_000_000;
        let t = clock.now().expect("t");
        let stamp = client
            .session()
            .snapshot(t)
            .frame
            .as_ref()
            .expect("f")
            .presented();
        client
            .input(t, Input::SelectGroup(stamp, ids))
            .expect("select heroes");
        step(client, clock, 3);
    };
    select(&mut client, &mut clock, vec![own_hero, enemy_hero]);
    let enabled_on_group = remove_enabled(&client);
    click_demo_act(&mut client, &mut clock, "RemoveSelectedHeroes");
    let left_after_group = heroes_in_match(&client, &mut clock);
    select(&mut client, &mut clock, vec![ally_hero]);
    click_demo_act(&mut client, &mut clock, "RemoveSelectedHeroes");
    expect(
        (
            enabled_on_group,
            left_after_group,
            heroes_in_match(&client, &mut clock),
            remove_enabled(&client),
        ),
        Expected::contract(
            "REMOVE takes the selected enemy but not the own hero selected with it, then the selected ally, and stays enabled",
            (
                true,
                vec![(own_hero, Team::Radiant), (ally_hero, Team::Radiant)],
                only_own_hero,
                true,
            ),
        ),
    );

    // 7b. Open stock HeroPickerCard picker, search via #HeroSearchTextEntry ("axe"), and pick Axe.
    // The cards all stay, and what is not found has no action. Traxex is found with Axe.
    click_demo_id(&mut client, &mut clock, "SpawnHeroButton");
    let visible_cards_before_search = {
        let ui = client.hud_ui().expect("hud");
        let list = ui.resolve(demo_root_id, "HeroList").expect("HeroList");
        ui.descendants(list)
            .expect("desc")
            .iter()
            .filter(|p| p.classes.iter().any(|c| c == "HeroPickerCard") && p.geometry.visible)
            .count()
    };
    for code in ["KeyA", "KeyX", "KeyE"] {
        clock.port_mut().nanos += 16_000_000;
        let t = clock.now().expect("key t");
        client
            .on_key(t, code, gemdota_client::Modifiers::default(), true, false)
            .expect("type search char");
    }
    step(&mut client, &mut clock, 3);
    let (visible_cards_after_search, found_cards, axe_card) = {
        let ui = client.hud_ui().expect("hud");
        let list = ui.resolve(demo_root_id, "HeroList").expect("HeroList");
        let cards = ui.descendants(list).expect("desc").iter();
        let cards: Vec<_> = cards
            .filter(|p| p.classes.iter().any(|c| c == "HeroPickerCard") && p.geometry.visible)
            .collect();
        let found: Vec<_> = cards.iter().filter(|p| p.action.is_some()).collect();
        (cards.len(), found.len(), panel_center_px(ui, found[0].id))
    };
    click_px(&mut client, &mut clock, axe_card);
    step(&mut client, &mut clock, 3);
    let picked_name = {
        let ui = client.hud_ui().expect("hud");
        let lbl = ui
            .resolve(demo_root_id, "SpawnHeroName")
            .expect("SpawnHeroName");
        ui.panel(lbl).expect("lbl").text.clone().unwrap_or_default()
    };
    expect(
        (
            visible_cards_before_search >= 2,
            visible_cards_after_search == visible_cards_before_search,
            found_cards,
            picked_name.eq_ignore_ascii_case("Axe"),
        ),
        Expected::contract(
            "stock HeroPickerCard grid searches live via #HeroSearchTextEntry and selects Axe",
            (true, true, 2, true),
        ),
    );

    // 7c. Open Advanced Spawn flyout: verify 7 distinct rune emoticon textures, Super lane creep
    // tier spawn, and Neutral camp spawn via Cheat::DemoSpawnUnit.
    click_demo_act(&mut client, &mut clock, "ToggleAdvancedSettings(0)");
    let distinct_rune_textures = {
        let ui = client.hud_ui().expect("hud");
        let adv_spawn = ui
            .resolve(demo_root_id, "AdvancedSpawnSettings")
            .expect("AdvancedSpawnSettings");
        let mut tex_ids = std::collections::BTreeSet::new();
        for p in ui.descendants(adv_spawn).expect("desc") {
            if p.kind == "DOTAEmoticon"
                && let Some(img) = p.image.as_ref()
                && let gemdota_ui::ImageSource::Texture(tid) = img.source()
            {
                tex_ids.insert(tid.get());
            }
        }
        tex_ids.len()
    };
    click_demo_act(&mut client, &mut clock, "OnCreepTypeSelected(1)");
    let melee_before = {
        let t = clock.now().expect("t");
        client
            .session()
            .snapshot(t)
            .frame
            .as_ref()
            .expect("f")
            .units()
            .filter(|u| u.observation().kind == dotaoss_proto::UnitKind::CreepMelee)
            .count()
    };
    click_demo_id(&mut client, &mut clock, "DemoLaneCreep0");
    let melee_after = {
        let t = clock.now().expect("t");
        client
            .session()
            .snapshot(t)
            .frame
            .as_ref()
            .expect("f")
            .units()
            .filter(|u| u.observation().kind == dotaoss_proto::UnitKind::CreepMelee)
            .count()
    };
    click_demo_id(&mut client, &mut clock, "DemoNeutralCamp0_0");
    let has_neutral = {
        let t = clock.now().expect("t");
        client
            .session()
            .snapshot(t)
            .frame
            .as_ref()
            .expect("f")
            .units()
            .any(|u| u.observation().neutral_creep.is_some())
    };
    click_demo_id(&mut client, &mut clock, "CloseButton");
    expect(
        (
            distinct_rune_textures == 7,
            melee_after > melee_before,
            has_neutral,
        ),
        Expected::contract(
            "Advanced Spawn exposes 7 distinct rune emoticon textures and spawns lane creeps & neutral camps via DemoSpawnUnit",
            (true, true, true),
        ),
    );

    // 8. Re-select own hero, Reset Hero returns level back to 1.
    let own_id = {
        let t = clock.now().expect("t");
        client
            .session()
            .snapshot(t)
            .frame
            .as_ref()
            .and_then(|f| f.hero(SlotId::of::<0>()))
            .expect("own hero")
            .observation()
            .id
    };
    {
        clock.port_mut().nanos += 16_000_000;
        let t = clock.now().expect("t");
        let stamp = client
            .session()
            .snapshot(t)
            .frame
            .as_ref()
            .expect("f")
            .presented();
        client
            .input(t, Input::Select(stamp, own_id))
            .expect("select own");
        step(&mut client, &mut clock, 3);
    }
    click_demo_act(&mut client, &mut clock, "ResetSelectedHeroes");
    let lvl_after_reset = {
        let t = clock.now().expect("t");
        client
            .session()
            .snapshot(t)
            .frame
            .as_ref()
            .and_then(|f| f.hero(SlotId::of::<0>()))
            .expect("hero")
            .observation()
            .level
    };
    expect(
        lvl_after_reset,
        Expected::contract("Reset Hero restores level to 1", 1),
    );

    // 9. Open Advanced Global flyout -> toggle All Vision -> close flyout.
    let av0 = {
        let t = clock.now().expect("t");
        client
            .session()
            .snapshot(t)
            .frame
            .as_ref()
            .expect("f")
            .cheats()
            .expect("c")
            .all_vision
    };
    click_demo_act(&mut client, &mut clock, "ToggleAdvancedSettings(2)");
    click_demo_id(&mut client, &mut clock, "AllVisionButton");
    let av1 = {
        let t = clock.now().expect("t");
        client
            .session()
            .snapshot(t)
            .frame
            .as_ref()
            .expect("f")
            .cheats()
            .expect("c")
            .all_vision
    };
    click_demo_id(&mut client, &mut clock, "CloseButton");
    let adv_closed = {
        let ui = client.hud_ui().expect("hud");
        let c = ui
            .resolve(demo_root_id, "AdvancedSettingsContainer")
            .expect("adv");
        !ui.panel(c).expect("c").geometry.visible
    };
    expect(
        (av1 != av0, adv_closed),
        Expected::contract(
            "Advanced Global flyout toggles All Vision and CloseButton closes it cleanly",
            (true, true),
        ),
    );
}

/// The script of the game asks each selected unit whether it has `lm_take_no_damage`, and puts it on
/// that one or takes it off.
#[test]
fn invulnerability_in_a_demo_is_switched_for_each_hero_by_itself() {
    use super::{
        hud_demo::{hero, press_control, select, wait},
        screen::Screen,
    };

    let _gpu = super::gpu_permit();
    let mut screen = super::hud_heroes::demo_of(HeroId::AXE);
    let own = hero(&screen, HeroId::AXE);
    screen.act(Action::Setup(Cheat::CreateHero {
        hero: HeroId::SVEN,
        enemy: true,
        at: Vec2::from_ints(own.pos.x.to_int() + 320, own.pos.y.to_int()),
    }));
    wait(&mut screen, 60);
    screen.act(Action::Setup(Cheat::Levels { count: 10 }));
    screen.act(Action::Setup(Cheat::LevelBots { count: 10 }));
    let enemy = hero(&screen, HeroId::SVEN).id;
    let is_hurt = |screen: &mut Screen, id: HeroId| {
        let before = hero(screen, id);
        select(screen, before.id);
        screen.act(Action::UnitCheat {
            cheat: Cheat::Damage {
                target: dotaoss_proto::Target::None,
                amount: dotaoss_proto::CheatDamage::new(60).expect("damage"),
                kind: dotaoss_proto::DamageKind::Pure,
            },
            skip_own_hero: false,
        });
        hero(screen, id).hp <= before.hp - 50
    };
    let are_hurt = |screen: &mut Screen| {
        let [own, enemy] = [HeroId::AXE, HeroId::SVEN];
        (is_hurt(screen, own), is_hurt(screen, enemy))
    };
    let mut seen = vec![("nobody", are_hurt(&mut screen))];
    for (what, units) in [
        ("Axe", vec![own.id]),
        ("Sven", vec![enemy]),
        ("Axe again", vec![own.id]),
        ("Sven again", vec![enemy]),
        ("both at once", vec![own.id, enemy]),
        ("Sven alone", vec![enemy]),
    ] {
        super::hotkeys::select(&mut screen, &units);
        press_control(&mut screen, "ToggleInvulnerability");
        seen.push((what, are_hurt(&mut screen)));
    }
    expect(
        seen,
        Expected::contract(
            "whether Axe and Sven are hurt, after the button was pressed with who is named in hand",
            vec![
                ("nobody", (true, true)),
                ("Axe", (false, true)),
                ("Sven", (false, false)),
                ("Axe again", (true, false)),
                ("Sven again", (true, true)),
                ("both at once", (false, false)),
                ("Sven alone", (false, true)),
            ],
        ),
    );
}
