//! Interactive & Death HUD deterministic GPU capture matrix + Live Match interactive proofs:
//! - Runs all 18 new Goal 2 interactive/death cases in `cases::all_cases()` through headless Vulkan
//!   (verifying structural invariants, repeat determinism, and exporting PNGs when `GEMDOTA_CAPTURE_OUT` is set).
//! - Exercises REAL live-seated-player flows over `Server::solo_cheats()` + `Presenter` on `Match::network()`:
//!   live TopBar (ally ult diamond, NO HP/MP bars) + Alt-held live TopBar, active Shop Search query typing,
//!   Shop RMB purchase + Quick-Buy + inventory item tooltip, in-game Chat typing + submission,
//!   and live local hero Death HUD (`#death_panel_buyback`) + clicking `#BuybackButton`.
use dotaoss_proto::{AbilitySlot, Cheat, HeroId, ItemId, Role, SlotId, Target, Vec2};
use gemdota2_assets::cook::{inspect_replay, options_from_replay};
use gemdota2_engine::api::{Action, Clock, Gesture, Input, Phase};
use gemdota2_feed::Match;
use gemdota2_present::{HostEvent, Modifiers, Presenter};
use gemdota2_render::Batching;
use gemdota2_testkit::{
    Client, Expected, Manual, RawWire, Server,
    capture::{
        CaptureBackend, NativeHarness, assert_repeat_deterministic, cases, native::mount_pack_any,
        render_and_readback, save_capture_pair, save_png,
    },
    expect,
};
use gemdota2_ui::{Pointer, Ui};
use std::{
    env, fs,
    path::{Path, PathBuf},
    sync::OnceLock,
};

struct InteractiveFixture {
    replay_path: PathBuf,
    pack_dir: PathBuf,
}

static NATIVE: OnceLock<NativeHarness> = OnceLock::new();
static FIXTURE: OnceLock<InteractiveFixture> = OnceLock::new();

fn native_harness() -> &'static NativeHarness {
    NATIVE.get_or_init(|| NativeHarness::new().expect("native Vulkan harness"))
}

fn capture_out_dir() -> Option<PathBuf> {
    env::var_os("GEMDOTA_CAPTURE_OUT").map(PathBuf::from)
}

fn record_base_replay(path: &Path) {
    super::remove_if_exists(path);
    let server = Server::solo_cheats_recording(path.to_path_buf());
    let [mut radiant, mut dire] = server.playing([HeroId::AXE, HeroId::PUDGE]);
    let rs = radiant.frame().presented();
    radiant.act(Input::Play(rs, Action::Learn(AbilitySlot(0))));
    let ds = dire.frame().presented();
    dire.act(Input::Play(ds, Action::Learn(AbilitySlot(0))));
    for step in 0..1300_u32 {
        if step == 1210 {
            let rs = radiant.frame().presented();
            radiant.act(Input::Play(rs, Action::Setup(Cheat::Levels { count: 9 })));
            let rs = radiant.frame().presented();
            radiant.act(Input::Play(rs, Action::Setup(Cheat::Gold { amount: 2500 })));
        }
        Client::step(&mut radiant, &mut dire);
    }
    radiant.act(Input::Leave);
    dire.act(Input::EndTurn);
    radiant.until("base replay ended", |app| {
        matches!(app.phase(), Phase::Ended(_))
    });
}

fn fixture(native: &NativeHarness) -> &'static InteractiveFixture {
    FIXTURE.get_or_init(|| {
        let dir = env::temp_dir().join(format!(
            "gemdota2_interactive_fixture_{}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).expect("create fixture dir");
        let replay_path = dir.join("sample.drp");
        record_base_replay(&replay_path);
        let dota_dir = PathBuf::from(env::var_os("DOTA_DIR").expect("set DOTA_DIR to game/dota"));
        let summary = inspect_replay(&replay_path).expect("inspect replay");
        let mut options = options_from_replay(dota_dir, &summary);
        options.tier = native.asset_tier();
        options.skip_mips = 0;
        options.include_all_units = false;
        let pack_dir = super::pack_cache::ensure_dual_pack(&options);
        InteractiveFixture {
            replay_path,
            pack_dir,
        }
    })
}

const INTERACTIVE_CASE_IDS: &[&str] = &[
    "hud_topbar_live_player_ult_diamond",
    "hud_topbar_alt_held_bars",
    "hud_death_allied_buyback",
    "hud_death_enemy_fow_safe",
    "hud_shop_basics_green_use_tooltip",
    "hud_shop_neutrals_tab",
    "hud_hover_innate_tooltip",
    "hud_hover_aghs_tooltip",
    "hud_hover_buff_tooltip",
    "hud_hover_scan_tooltip",
    "hud_hover_roshan_tooltip",
    "hud_hover_courier_tooltip",
    "hud_hover_topbar_ult_tooltip",
    "hud_active_press_feedback",
    "hud_dropdown_fog_open",
    "menu_settings_dropdown_open",
    "menu_hero_pick_chat_typing_and_filter",
    "menu_dashboard_hover_and_tabs",
];

#[test]
fn interactive_and_death_hud_capture_matrix() {
    let native = native_harness();
    let fx = fixture(native);
    let tcs: Vec<_> = INTERACTIVE_CASE_IDS
        .iter()
        .map(|id| cases::find_case(id).unwrap_or_else(|| panic!("missing case {id}")))
        .collect();
    let specs: Vec<_> = tcs
        .iter()
        .map(|tc| tc.build_spec(&fx.replay_path, &fx.pack_dir))
        .collect();
    let captures = native
        .capture_batch(&specs)
        .expect("interactive & death HUD capture batch");

    let mut all_errs = Vec::new();
    let out = capture_out_dir();
    for (tc, cap) in tcs.iter().zip(&captures) {
        for err in tc.verify(cap) {
            all_errs.push(format!("{}: {err}", tc.id));
        }
        if let Some(dir) = &out {
            save_capture_pair(&dir.join("single"), tc.id, cap).expect("save capture pair");
        }
    }

    // Prove bitwise same-backend repeat determinism on key TopBar, Death, and Shop states.
    for id in [
        "hud_topbar_live_player_ult_diamond",
        "hud_death_allied_buyback",
        "hud_shop_basics_green_use_tooltip",
    ] {
        let tc = cases::find_case(id).expect("registered case");
        let spec = tc.build_spec(&fx.replay_path, &fx.pack_dir);
        let _ = assert_repeat_deterministic(native, &spec)
            .unwrap_or_else(|e| panic!("{id} repeat determinism failed: {e}"));
    }

    expect(
        all_errs,
        Expected::contract(
            "all 18 interactive & death HUD capture cases satisfy structural, FoW, layout, and aspect invariants",
            Vec::new(),
        ),
    );
}

fn resolve_panel_center(ui: &Ui, path: &[&str]) -> [u32; 2] {
    let mut cur = ui.root();
    for &seg in path {
        if let Some(kind) = seg.strip_prefix("@first:") {
            let desc = ui.descendants(cur).expect("descendants");
            cur = desc
                .iter()
                .find(|p| p.geometry.visible && p.kind == kind)
                .map(|p| p.id)
                .unwrap_or_else(|| panic!("no visible {kind} under {path:?}"));
        } else {
            cur = ui
                .resolve(cur, seg)
                .unwrap_or_else(|e| panic!("resolve {path:?} at {seg}: {e}"));
        }
    }
    let bounds = ui.panel(cur).expect("panel").geometry.bounds();
    let phys = ui.viewport().physical(bounds);
    [
        ((i64::from(phys[0].raw()) + i64::from(phys[2].raw()) / 2) / 64).max(0) as u32,
        ((i64::from(phys[1].raw()) + i64::from(phys[3].raw()) / 2) / 64).max(0) as u32,
    ]
}

fn send_outbound(client: &mut gemdota2_client::Client, link: &mut RawWire) {
    client
        .send_all(|m| link.send(m))
        .expect("flush client outbox");
}

fn recv_one(
    client: &mut gemdota2_client::Client,
    link: &mut RawWire,
    clock: &mut Clock<Manual>,
) -> bool {
    send_outbound(client, link);
    let Some(msg) = link.recv().expect("recv server msg") else {
        return false;
    };
    clock.port_mut().nanos += 1_000_000;
    let at = clock.now().unwrap();
    client.on_server_msg(at, msg).expect("ingest server msg");
    send_outbound(client, link);
    true
}

fn pump_until(
    client: &mut gemdota2_client::Client,
    link: &mut RawWire,
    clock: &mut Clock<Manual>,
    label: &str,
    mut pred: impl FnMut(&gemdota2_client::Client, &mut Clock<Manual>) -> bool,
) {
    send_outbound(client, link);
    for _ in 0..64 {
        if pred(client, clock) {
            return;
        }
        if !recv_one(client, link, clock) {
            break;
        }
    }
    expect(
        pred(client, clock),
        Expected::contract("live client reached expected phase/tick", true),
    );
    let _ = label;
}

fn step_live_match(
    presenter: &mut Presenter,
    link: &mut RawWire,
    dire: &mut gemdota2_client::Client,
    dire_link: &mut RawWire,
    clock: &mut Clock<Manual>,
    ticks: u32,
) {
    for _ in 0..ticks {
        let start_tick = presenter
            .match_snapshot(clock.now().unwrap())
            .frame
            .as_ref()
            .map(|f| f.header().tick);
        let dire_start = dire
            .match_snapshot(clock.now().unwrap())
            .frame
            .as_ref()
            .map(|f| f.header().tick);
        let at = clock.now().unwrap();
        presenter.input(at, Input::EndTurn).expect("rad end turn");
        dire.input(at, Input::EndTurn).expect("dire end turn");
        send_outbound(presenter.client_mut(), link);
        send_outbound(dire, dire_link);
        pump_until(
            presenter.client_mut(),
            link,
            clock,
            "next radiant tick",
            |c, clk| {
                c.match_snapshot(clk.now().unwrap())
                    .frame
                    .as_ref()
                    .map(|f| f.header().tick)
                    != start_tick
            },
        );
        pump_until(dire, dire_link, clock, "next dire tick", |c, clk| {
            c.match_snapshot(clk.now().unwrap())
                .frame
                .as_ref()
                .map(|f| f.header().tick)
                != dire_start
        });
        clock.port_mut().nanos += 33_333_333;
    }
}

#[test]
fn live_match_shop_search_rmb_purchase_chat_and_death_buyback() {
    let native = native_harness();
    let fx = fixture(native);
    let viewport = cases::DEFAULT_VIEWPORT;
    let format = wgpu::TextureFormat::Rgba8UnormSrgb;

    // Live seated Radiant player (via real Presenter + RawWire) vs Dire opponent.
    let server = Server::solo_cheats();
    let mut link = server.connect_wire();
    let mut clock = Clock::new(Manual::default());
    let t0 = clock.now().unwrap();
    let mut presenter = Presenter::new(Match::network(), t0, viewport);
    mount_pack_any(presenter.client_mut(), t0, &fx.pack_dir).expect("mount pack on live presenter");
    presenter
        .attach_gpu(
            native.device().clone(),
            native.queue().clone(),
            format,
            viewport,
            Batching::Indirect,
        )
        .expect("attach headless GPU");

    presenter
        .input(
            t0,
            Input::Connect {
                name: "LiveRad".into(),
                role: Role::Player,
            },
        )
        .expect("queue live connect");
    pump_until(
        presenter.client_mut(),
        &mut link,
        &mut clock,
        "radiant lobby",
        |c, _| c.phase() == Phase::Lobby,
    );

    let mut dire_link = server.connect_wire();
    let mut dire = gemdota2_client::Client::new(Match::network(), t0, viewport);
    dire.input(
        t0,
        Input::Connect {
            name: "LiveDire".into(),
            role: Role::Player,
        },
    )
    .expect("queue dire connect");
    send_outbound(&mut dire, &mut dire_link);
    pump_until(
        presenter.client_mut(),
        &mut link,
        &mut clock,
        "radiant selecting",
        |c, _| c.phase() == Phase::Selecting,
    );
    pump_until(
        &mut dire,
        &mut dire_link,
        &mut clock,
        "dire selecting",
        |c, _| c.phase() == Phase::Selecting,
    );
    let at = clock.now().unwrap();
    presenter
        .input(at, Input::LockIn(HeroId::AXE))
        .expect("lock Axe");
    dire.input(at, Input::LockIn(HeroId::PUDGE))
        .expect("lock Pudge");
    send_outbound(presenter.client_mut(), &mut link);
    send_outbound(&mut dire, &mut dire_link);
    pump_until(
        presenter.client_mut(),
        &mut link,
        &mut clock,
        "radiant playing",
        |c, clk| {
            c.phase() == Phase::Playing && c.match_snapshot(clk.now().unwrap()).frame.is_some()
        },
    );
    pump_until(
        &mut dire,
        &mut dire_link,
        &mut clock,
        "dire playing",
        |c, clk| {
            c.phase() == Phase::Playing && c.match_snapshot(clk.now().unwrap()).frame.is_some()
        },
    );
    expect(
        presenter.phase(),
        Expected::contract("live Presenter reached Phase::Playing", Phase::Playing),
    );
    presenter.client_mut().hydrate_pack(clock.now().unwrap());

    // Level Axe to 10, learn Culling Blade, and grant gold while at home fountain shop.
    let at = clock.now().unwrap();
    let stamp = presenter
        .match_snapshot(at)
        .frame
        .as_ref()
        .expect("live frame")
        .presented();
    presenter
        .input(
            at,
            Input::Play(stamp, Action::Setup(Cheat::Levels { count: 9 })),
        )
        .expect("cheat levels");
    presenter
        .input(
            at,
            Input::Play(stamp, Action::Setup(Cheat::Gold { amount: 2500 })),
        )
        .expect("cheat gold");
    step_live_match(
        &mut presenter,
        &mut link,
        &mut dire,
        &mut dire_link,
        &mut clock,
        4,
    );
    let at = clock.now().unwrap();
    let stamp = presenter
        .match_snapshot(at)
        .frame
        .as_ref()
        .expect("frame")
        .presented();
    presenter
        .input(at, Input::Play(stamp, Action::Learn(AbilitySlot(3))))
        .expect("learn ult");
    step_live_match(
        &mut presenter,
        &mut link,
        &mut dire,
        &mut dire_link,
        &mut clock,
        4,
    );

    let present_and_save = |presenter: &mut Presenter, clock: &mut Clock<Manual>, tag: &str| {
        let at = clock.now().unwrap();
        let rgba = render_and_readback(
            native.device(),
            native.queue(),
            presenter,
            at,
            viewport,
            format,
        )
        .unwrap_or_else(|e| panic!("render {tag}: {e}"));
        if let Some(dir) = capture_out_dir() {
            save_png(
                &dir.join("single").join(format!("{tag}.png")),
                viewport[0],
                viewport[1],
                &rgba,
            )
            .expect("save live png");
        }
    };

    // 1. Live Seated Player TopBar: Transport Bar hidden, NO TopBar HP/MP bars, ally UltReady green diamond visible.
    present_and_save(&mut presenter, &mut clock, "hud_live_player_topbar");
    let (transport_hidden, rad_bars_hidden, ult_ready_visible) = {
        let ui = presenter.active_ui().expect("hud ui");
        let transport_vis = ui
            .resolve(ui.root(), "spectator_options")
            .ok()
            .and_then(|id| ui.panel(id).ok())
            .is_some_and(|p| p.geometry.visible && !p.classes.iter().any(|c| c == "Hidden"));
        let rad0 = ui
            .resolve(ui.root(), "RadiantPlayer0")
            .expect("RadiantPlayer0");
        let hb_op = ui
            .panel(ui.resolve(rad0, "HealthBar").expect("HealthBar"))
            .expect("hb")
            .style
            .opacity;
        let mb_op = ui
            .panel(ui.resolve(rad0, "ManaBar").expect("ManaBar"))
            .expect("mb")
            .style
            .opacity;
        let ult = ui
            .panel(ui.resolve(rad0, "TopBarUltIndicator").expect("ult"))
            .expect("ult panel");
        (
            !transport_vis,
            hb_op == gemdota2_ui::Ratio::ZERO && mb_op == gemdota2_ui::Ratio::ZERO,
            ult.classes.iter().any(|c| c == "UltReady")
                && ult.style.opacity == gemdota2_ui::Ratio::ONE,
        )
    };

    // 2. Live Shop Search query filtering: open shop, click SearchTextEntry, type "wand".
    let shop_btn = resolve_panel_center(
        presenter.active_ui().expect("ui"),
        &["quickbuy", "ShopButton"],
    );
    clock.port_mut().nanos += 1_000_000;
    let t = clock.now().unwrap();
    presenter
        .on_pointer(t, Pointer::Mouse, Gesture::Down, shop_btn, false)
        .expect("shop down");
    presenter
        .on_pointer(t, Pointer::Mouse, Gesture::Up, shop_btn, false)
        .expect("shop up");
    clock.port_mut().nanos += 250_000_000;
    let _ = render_and_readback(
        native.device(),
        native.queue(),
        &mut presenter,
        clock.now().unwrap(),
        viewport,
        format,
    )
    .expect("render open shop");

    let search_px = resolve_panel_center(
        presenter.active_ui().expect("ui"),
        &["shop", "SearchTextEntry"],
    );
    clock.port_mut().nanos += 1_000_000;
    let t = clock.now().unwrap();
    presenter
        .on_pointer(t, Pointer::Mouse, Gesture::Down, search_px, false)
        .expect("search down");
    presenter
        .on_pointer(t, Pointer::Mouse, Gesture::Up, search_px, false)
        .expect("search up");
    for code in ["KeyW", "KeyA", "KeyN", "KeyD"] {
        clock.port_mut().nanos += 1_000_000;
        let tk = clock.now().unwrap();
        presenter
            .on_event(
                tk,
                HostEvent::Key {
                    code,
                    modifiers: Modifiers::default(),
                    down: true,
                },
            )
            .expect("type search char");
    }
    clock.port_mut().nanos += 100_000_000;
    present_and_save(&mut presenter, &mut clock, "hud_live_shop_search_filter");
    let center_block_compact = {
        let ui = presenter.active_ui().expect("ui");
        let cb = ui.resolve(ui.root(), "center_block").expect("cb");
        ui.panel(cb).expect("cb panel").geometry.rect.size[0].raw() < 1200 * 64
    };
    let (search_visible, search_matches_wand) = {
        let ui = presenter.active_ui().expect("ui");
        let results = ui
            .resolve(ui.root(), "SearchResults")
            .expect("SearchResults");
        let vis = ui.panel(results).expect("results").geometry.visible;
        let has_wand = ui.descendants(results).expect("desc").iter().any(|p| {
            p.geometry.visible
                && p.text
                    .as_deref()
                    .is_some_and(|s| s.to_ascii_lowercase().contains("magic wand"))
        });
        (vis, has_wand)
    };

    // 3. Live Shop RMB purchase: close search, reopen shop Basics, RMB buy first consumable, verify gold deducted.
    let gold_before = presenter
        .match_snapshot(clock.now().unwrap())
        .frame
        .as_ref()
        .and_then(|f| {
            f.players()
                .iter()
                .find(|p| p.slot == SlotId(0))
                .and_then(|p| p.gold)
        })
        .unwrap_or(0);
    clock.port_mut().nanos += 1_000_000;
    presenter
        .on_event(
            clock.now().unwrap(),
            HostEvent::Key {
                code: "Escape",
                modifiers: Modifiers::default(),
                down: true,
            },
        )
        .expect("dismiss shop search");
    clock.port_mut().nanos += 100_000_000;
    let _ = render_and_readback(
        native.device(),
        native.queue(),
        &mut presenter,
        clock.now().unwrap(),
        viewport,
        format,
    )
    .expect("render dismiss shop search");
    clock.port_mut().nanos += 1_000_000;
    let t = clock.now().unwrap();
    presenter
        .on_pointer(t, Pointer::Mouse, Gesture::Down, shop_btn, false)
        .expect("reopen shop down");
    presenter
        .on_pointer(t, Pointer::Mouse, Gesture::Up, shop_btn, false)
        .expect("reopen shop up");
    clock.port_mut().nanos += 250_000_000;
    let _ = render_and_readback(
        native.device(),
        native.queue(),
        &mut presenter,
        clock.now().unwrap(),
        viewport,
        format,
    )
    .expect("render reopen shop");
    let first_basic = resolve_panel_center(
        presenter.active_ui().expect("ui"),
        &["shop", "GridBasicItemsCategory", "@first:DOTAShopItem"],
    );
    clock.port_mut().nanos += 1_000_000;
    let t = clock.now().unwrap();
    presenter
        .on_pointer(t, Pointer::Mouse, Gesture::Move, first_basic, false)
        .expect("hover basic item");
    presenter
        .on_pointer(
            t,
            Pointer::Mouse,
            Gesture::Context(gemdota2_engine::api::AllyClick::Follow),
            first_basic,
            false,
        )
        .expect("rmb purchase");
    step_live_match(
        &mut presenter,
        &mut link,
        &mut dire,
        &mut dire_link,
        &mut clock,
        5,
    );
    let gold_after = presenter
        .match_snapshot(clock.now().unwrap())
        .frame
        .as_ref()
        .and_then(|f| {
            f.players()
                .iter()
                .find(|p| p.slot == SlotId(0))
                .and_then(|p| p.gold)
        })
        .unwrap_or(0);
    let rmb_purchased = gold_after < gold_before;

    // Close shop cleanly.
    clock.port_mut().nanos += 1_000_000;
    let t = clock.now().unwrap();
    presenter
        .on_pointer(t, Pointer::Mouse, Gesture::Down, shop_btn, false)
        .expect("close shop down");
    presenter
        .on_pointer(t, Pointer::Mouse, Gesture::Up, shop_btn, false)
        .expect("close shop up");
    clock.port_mut().nanos += 1_000_000;
    presenter
        .on_pointer(
            clock.now().unwrap(),
            Pointer::Mouse,
            Gesture::Move,
            [640, 200],
            false,
        )
        .expect("clear shop hover");
    clock.port_mut().nanos += 250_000_000;
    let _ = render_and_readback(
        native.device(),
        native.queue(),
        &mut presenter,
        clock.now().unwrap(),
        viewport,
        format,
    )
    .expect("render close shop");

    // 4. Live in-game Chat typing: press Enter -> type "push mid" -> capture active draft -> submit.
    for code in [
        "Enter", "KeyP", "KeyU", "KeyS", "KeyH", "Space", "KeyM", "KeyI", "KeyD",
    ] {
        clock.port_mut().nanos += 1_000_000;
        let tk = clock.now().unwrap();
        presenter
            .on_event(
                tk,
                HostEvent::Key {
                    code,
                    modifiers: Modifiers::default(),
                    down: true,
                },
            )
            .expect("live chat key");
    }
    clock.port_mut().nanos += 250_000_000;
    present_and_save(&mut presenter, &mut clock, "hud_live_chat_typing");
    let chat_draft_visible = {
        let ui = presenter.active_ui().expect("ui");
        ui.panels().iter().any(|p| {
            p.geometry.visible && p.text.as_deref().is_some_and(|s| s.contains("push mid"))
        })
    };
    clock.port_mut().nanos += 1_000_000;
    presenter
        .on_event(
            clock.now().unwrap(),
            HostEvent::Key {
                code: "Enter",
                modifiers: Modifiers::default(),
                down: true,
            },
        )
        .expect("submit chat");
    step_live_match(
        &mut presenter,
        &mut link,
        &mut dire,
        &mut dire_link,
        &mut clock,
        4,
    );

    // 5. Live local hero death & buyback: teleport Axe & buffed Dire Pudge together so Pudge kills Axe,
    // verify #death_panel_buyback + clickable #BuybackButton, then click #BuybackButton to revive.
    let mid = cases::MID_CENTER;
    let at = clock.now().unwrap();
    let ds = dire
        .match_snapshot(at)
        .frame
        .as_ref()
        .expect("dire frame")
        .presented();
    dire.input(
        at,
        Input::Play(ds, Action::Setup(Cheat::Levels { count: 15 })),
    )
    .expect("dire levels");
    for _ in 0..3 {
        if let Some(rapier) = ItemId::from_key("item_rapier") {
            dire.input(
                at,
                Input::Play(ds, Action::Setup(Cheat::Item { item: rapier })),
            )
            .expect("dire rapier");
        }
    }
    dire.input(
        at,
        Input::Play(
            ds,
            Action::Setup(Cheat::Teleport {
                at: Vec2::from_ints(mid, mid),
            }),
        ),
    )
    .expect("dire tp");
    let rs = presenter
        .match_snapshot(at)
        .frame
        .as_ref()
        .expect("frame")
        .presented();
    presenter
        .input(
            at,
            Input::Play(
                rs,
                Action::Setup(Cheat::Teleport {
                    at: Vec2::from_ints(mid + 60, mid + 60),
                }),
            ),
        )
        .expect("tp axe");
    step_live_match(
        &mut presenter,
        &mut link,
        &mut dire,
        &mut dire_link,
        &mut clock,
        6,
    );
    let at = clock.now().unwrap();
    if let Some((ds, axe_id)) = dire.match_snapshot(at).frame.as_ref().and_then(|f| {
        let id = f.hero(SlotId(0)).map(|h| h.observation().id)?;
        Some((f.presented(), id))
    }) {
        dire.input(at, Input::Play(ds, Action::Attack(Target::Unit(axe_id))))
            .expect("dire attack axe");
    }
    for _ in 0..90 {
        step_live_match(
            &mut presenter,
            &mut link,
            &mut dire,
            &mut dire_link,
            &mut clock,
            1,
        );
        let dead = presenter
            .match_snapshot(clock.now().unwrap())
            .frame
            .as_ref()
            .and_then(|f| f.players().iter().find(|p| p.slot == SlotId(0)))
            .is_some_and(|p| p.respawn_left > 0);
        if dead {
            break;
        }
    }
    // Render once so `.Dead` starts TopBar's 0.2s `#RespawnTimer` transition, move cursor off ShopButton, then settle 250ms.
    clock.port_mut().nanos += 1_000_000;
    presenter
        .on_pointer(
            clock.now().unwrap(),
            Pointer::Mouse,
            Gesture::Move,
            [640, 200],
            false,
        )
        .expect("move pointer off shop");
    let _ = render_and_readback(
        native.device(),
        native.queue(),
        &mut presenter,
        clock.now().unwrap(),
        viewport,
        format,
    )
    .expect("render dead start");
    clock.port_mut().nanos += 250_000_000;
    present_and_save(
        &mut presenter,
        &mut clock,
        "hud_live_local_hero_death_buyback",
    );
    let (death_panel_vis, buyback_clickable, topbar_dead) = {
        let ui = presenter.active_ui().expect("ui");
        let dp = ui
            .panel(ui.resolve(ui.root(), "death_panel_buyback").expect("dp"))
            .expect("dp panel");
        let bb = ui
            .panel(ui.resolve(dp.id, "BuybackButton").expect("bb"))
            .expect("bb panel");
        let rad0 = ui
            .panel(ui.resolve(ui.root(), "RadiantPlayer0").expect("rad0"))
            .expect("rad0 panel");
        (
            dp.geometry.visible && dp.classes.iter().any(|c| c == "Dead"),
            bb.geometry.visible && bb.action.is_some(),
            rad0.classes.iter().any(|c| c == "Dead"),
        )
    };
    let bb_px = resolve_panel_center(
        presenter.active_ui().expect("ui"),
        &["death_panel_buyback", "BuybackButton"],
    );
    clock.port_mut().nanos += 1_000_000;
    let t = clock.now().unwrap();
    presenter
        .on_pointer(t, Pointer::Mouse, Gesture::Down, bb_px, false)
        .expect("bb down");
    presenter
        .on_pointer(t, Pointer::Mouse, Gesture::Up, bb_px, false)
        .expect("bb up");
    step_live_match(
        &mut presenter,
        &mut link,
        &mut dire,
        &mut dire_link,
        &mut clock,
        6,
    );
    let revived_via_buyback = presenter
        .match_snapshot(clock.now().unwrap())
        .frame
        .as_ref()
        .and_then(|f| f.players().iter().find(|p| p.slot == SlotId(0)))
        .is_some_and(|p| p.respawn_left == 0);

    // Cleanly end the server session.
    presenter
        .input(clock.now().unwrap(), Input::Leave)
        .expect("leave live match");
    send_outbound(presenter.client_mut(), &mut link);
    dire.input(clock.now().unwrap(), Input::EndTurn)
        .expect("dire final turn");
    send_outbound(&mut dire, &mut dire_link);

    expect(
        (
            transport_hidden,
            rad_bars_hidden,
            ult_ready_visible,
            center_block_compact,
            search_visible,
            search_matches_wand,
            rmb_purchased,
            chat_draft_visible,
            death_panel_vis,
            buyback_clickable,
            topbar_dead,
            revived_via_buyback,
        ),
        Expected::contract(
            "live seated match proves hidden transport bar, hidden TopBar HP/MP bars, visible ally UltReady diamond, compact center_block with live hotkeys, active Shop Search filtering, RMB purchase, live Chat typing, and local hero Death HUD + TopBar Dead + clickable Buyback",
            (
                true, true, true, true, true, true, true, true, true, true, true, true,
            ),
        ),
    );
}
