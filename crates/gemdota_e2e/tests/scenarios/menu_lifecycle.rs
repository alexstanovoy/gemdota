//! Menu E2E tests: live Menu -> Lobby -> Selecting -> Starting -> Playing -> Ended
//! lifecycle over the 40-byte BUILD_ID wire handshake, Dashboard/Settings/VSync/Audio/Camera/Hotkeys,
//! and Captains Mode draft transitions.
use super::hud_interactions::resolve_panel_center;
use dotaoss_proto::{
    AbilitySlot, CaptainsModePhase, CaptainsModeState, Fixed, HeroId, LobbySlot, PickPhase, Role,
    SlotId, Team, Vec2,
};
use gemdota_client::{
    AudioGains, Client as PresentationClient, DashboardView, HostCommand, HostEvent,
    LocalRecording, MenuCapabilities, Modifiers, PresentModeSetting,
};
use gemdota_engine::api::{
    Action, Chord, Clock, DraftAction, Duration, Gesture, Input, Instant, LobbyView, Phase,
    SelectionAction, SelectionScreen,
};
use gemdota_feed::Match;
use gemdota_scratch::Scratch;
use gemdota_testkit::{
    Expected, Manual, RawWire, Server, all_hero_ids, expect, hero_card, panorama,
};
use gemdota_ui::{
    DocumentId, Pointer, PointerEvent, UiTime, Viewport,
    menu::{Dashboard, ReadyCheck, Settings},
};
use std::collections::BTreeMap;

fn stock(id: u32) -> gemdota_ui::Stock<'static> {
    let data = panorama::install();
    data.mount(
        DocumentId::new(id).unwrap(),
        Viewport::new(1280, 720).unwrap(),
        UiTime::ZERO,
    )
}

pub(super) fn panel_center_px(ui: &gemdota_ui::Ui, id: &str) -> [u32; 2] {
    let p = ui.resolve(ui.root(), id).expect("resolve panel");
    let bounds = ui.panel(p).expect("panel").geometry.bounds();
    let phys = ui.viewport().physical(bounds);
    [
        ((i64::from(phys[0].raw()) + i64::from(phys[2].raw()) / 2) / 64).max(0) as u32,
        ((i64::from(phys[1].raw()) + i64::from(phys[3].raw()) / 2) / 64).max(0) as u32,
    ]
}

pub(super) fn click_panel(client: &mut PresentationClient, clock: &mut Clock<Manual>, id: &str) {
    let px = panel_center_px(client.active_ui().expect("active ui"), id);
    clock.port_mut().nanos += 1_000_000;
    let t1 = clock.now().unwrap();
    client
        .on_event(
            t1,
            HostEvent::Pointer {
                source: Pointer::Mouse,
                gesture: Gesture::Down,
                pixel: px,
                shift: false,
            },
        )
        .expect("pointer down");
    clock.port_mut().nanos += 1_000_000;
    let t2 = clock.now().unwrap();
    client
        .on_event(
            t2,
            HostEvent::Pointer {
                source: Pointer::Mouse,
                gesture: Gesture::Up,
                pixel: px,
                shift: false,
            },
        )
        .expect("pointer up");
}

pub(super) fn mount_stock_menu_and_hud(
    client: &mut PresentationClient,
    caps: MenuCapabilities,
    doc_base: u32,
) {
    let data = panorama::install();
    client.set_menu_capabilities(caps.clone());
    let dash = Dashboard::mount(stock(doc_base), 16).expect("mount stock Dashboard");
    let settings = Settings::mount(stock(doc_base + 1), |k| {
        gemdota_client::menu::accept_setting_key(k, &caps)
    })
    .expect("mount stock Settings");
    let roster: Vec<HeroId> = all_hero_ids();
    let selection = SelectionScreen::mount(stock(doc_base + 2), &data.locale, &roster, |_| None)
        .expect("mount stock SelectionScreen");
    let hud = gemdota_ui::hud::Hud::with_history(stock(doc_base + 3), 6, &[], 8)
        .expect("mount stock Hud");
    let ready_check = ReadyCheck::mount(stock(doc_base + 4)).expect("mount stock ReadyCheck");
    client
        .mount_hud(
            gemdota_engine::api::MatchHud::new(hud),
            Vec::new(),
            BTreeMap::new(),
        )
        .expect("attach MatchHud");
    let _ = settings;
    client
        .mount_dashboard(dash, BTreeMap::new())
        .expect("attach Dashboard");
    client
        .mount_ready_check(ready_check, BTreeMap::new())
        .expect("attach ReadyCheck");
    client
        .mount_selection(selection, BTreeMap::new())
        .expect("attach SelectionScreen");
}

#[test]
fn full_live_lifecycle_menu_to_lobby_selecting_starting_playing_and_ended() {
    let server = Server::solo();
    let addr = server.address().to_string();

    let mut clock = Clock::new(Manual::default());
    let t0 = clock.now().unwrap();
    let mut left_client = PresentationClient::new(Match::network(), t0, [1280, 720]);
    mount_stock_menu_and_hud(&mut left_client, MenuCapabilities::default(), 600);
    left_client.set_connect_target(addr.clone(), "RadiantPlayer".into());

    // 1. Menu (Offline) phase before connecting.
    expect(
        left_client.phase(),
        Expected::contract("starts offline in Main Menu phase", Phase::Offline),
    );

    // Connect over REAL TCP RawWire using the dotaoss 40-byte BUILD_ID preamble handshake.
    let mut left_link = server.connect_wire();
    clock.port_mut().nanos += 1_000_000;
    left_client
        .input(
            clock.now().unwrap(),
            Input::Connect {
                name: "RadiantPlayer".into(),
                role: Role::Player,
            },
        )
        .expect("queue Connect");
    left_client
        .send_all(|msg| left_link.send(msg))
        .expect("send Connect over the wire");

    let mut saw_lobby = false;
    let mut saw_selecting = false;
    let mut saw_starting = false;
    let mut saw_playing = false;
    let mut saw_ended = false;

    let pump_one =
        |client: &mut PresentationClient, link: &mut RawWire, clock: &mut Clock<Manual>| -> bool {
            let Some(msg) = link.recv().expect("recv server msg") else {
                return false;
            };
            clock.port_mut().nanos += 1_000_000;
            let at = clock.now().unwrap();
            client.on_server_msg(at, msg).expect("ingest server msg");
            client.send_all(|m| link.send(m)).expect("flush outbox");
            true
        };

    // 2. Reach Lobby phase with seat 0 assigned and server-minted Welcome.rejoin captured.
    for _ in 0..32 {
        if left_client.phase() == Phase::Lobby {
            saw_lobby = true;
            break;
        }
        if !pump_one(&mut left_client, &mut left_link, &mut clock) {
            break;
        }
    }
    expect(
        (
            saw_lobby,
            left_client.session().app().lobby().slot,
            left_client.rejoin_key().is_some(),
        ),
        Expected::contract(
            "Radiant client enters Lobby seated at SlotId(0) with server-minted Welcome.rejoin",
            (true, Some(SlotId::of::<0>()), true),
        ),
    );

    // Connect second player so server advances Lobby -> Selecting.
    let mut right = server.connect("DirePlayer");

    // 3. Reach Selecting phase and pick hero through real stock SelectionScreen pointer click!
    for _ in 0..64 {
        if left_client.phase() == Phase::Selecting {
            saw_selecting = true;
            break;
        }
        if !pump_one(&mut left_client, &mut left_link, &mut clock) {
            break;
        }
    }
    expect(
        saw_selecting,
        Expected::contract("transitions Lobby -> Selecting when lobby fills", true),
    );
    clock.port_mut().nanos += 1_000_000;
    let pre_sel = left_client
        .prepare_frame(clock.now().unwrap())
        .expect("prepare SelectionScreen frame")
        .expect("SelectionScreen frame emitted");
    expect(
        (
            pre_sel.phase,
            pre_sel.ui_ready,
            left_client.clamped_frames(),
        ),
        Expected::contract(
            "SelectionScreen renders cleanly in Phase::Selecting with 0 clamped frames",
            (Phase::Selecting, true, 0),
        ),
    );

    // Click Axe's card (`Card{HeroId::AXE + 1}`) then LockInButton on stock SelectionScreen!
    let axe_card = hero_card(HeroId::AXE);
    click_panel(&mut left_client, &mut clock, &axe_card);
    clock.port_mut().nanos += 1_000_000;
    let _ = left_client
        .prepare_frame(clock.now().unwrap())
        .expect("refresh after inspect");
    click_panel(&mut left_client, &mut clock, "LockInButton");
    left_client
        .send_all(|msg| left_link.send(msg))
        .expect("send PickHero + SetReady");

    right.until("dire enters selection", |app| {
        app.phase() == Phase::Selecting
    });
    right.act(Input::LockIn(HeroId::PUDGE));

    // 4. Transition Selecting -> Starting -> Playing (real MatchStart + live Snapshot ticks!).
    for _ in 0..128 {
        match left_client.phase() {
            Phase::Starting => saw_starting = true,
            Phase::Playing => {
                saw_playing = true;
                break;
            }
            _ => {}
        }
        if !pump_one(&mut left_client, &mut left_link, &mut clock) {
            break;
        }
    }
    expect(
        (saw_starting, saw_playing),
        Expected::contract(
            "transitions Selecting -> Starting -> Playing after both seats lock heroes",
            (true, true),
        ),
    );
    right.until("dire playing", |app| app.phase() == Phase::Playing);

    // 5. Render Match HUD + issue real gameplay Learn + Move orders during Playing.
    clock.port_mut().nanos += 1_000_000;
    let playing_frame = left_client
        .prepare_frame(clock.now().unwrap())
        .expect("prepare Playing frame")
        .expect("Playing frame emitted");
    expect(
        (
            playing_frame.phase,
            playing_frame.ui_ready,
            left_client.clamped_frames(),
        ),
        Expected::contract(
            "Match HUD presents seamlessly on MatchStart with 0 clamped frames",
            (Phase::Playing, true, 0),
        ),
    );
    let stamp = left_client
        .session()
        .snapshot(clock.now().unwrap())
        .frame
        .expect("live frame")
        .presented();
    clock.port_mut().nanos += 1_000_000;
    left_client
        .input(
            clock.now().unwrap(),
            Input::Play(stamp, Action::Learn(AbilitySlot::of::<0>())),
        )
        .expect("learn ability 0");
    clock.port_mut().nanos += 1_000_000;
    left_client
        .input(
            clock.now().unwrap(),
            Input::Play(stamp, Action::Move(Vec2::from_ints(9216, 9216))),
        )
        .expect("move to mid");
    clock.port_mut().nanos += 1_000_000;
    left_client
        .input(clock.now().unwrap(), Input::EndTurn)
        .expect("end turn");
    left_client
        .send_all(|msg| left_link.send(msg))
        .expect("send orders");
    let before_tick = left_client
        .session()
        .app()
        .latest_tick()
        .expect("opening tick")
        .index();
    right.act(Input::EndTurn);
    for _ in 0..32 {
        if left_client
            .session()
            .app()
            .latest_tick()
            .is_some_and(|t| t.index() > before_tick)
        {
            break;
        }
        if !pump_one(&mut left_client, &mut left_link, &mut clock) {
            break;
        }
    }
    expect(
        left_client
            .session()
            .app()
            .latest_tick()
            .is_some_and(|t| t.index() > before_tick),
        Expected::contract(
            "live match advances tick after Learn + Move + EndTurn",
            true,
        ),
    );
    right.until("dire sees next tick", |app| {
        app.latest_tick().is_some_and(|t| t.index() > before_tick)
    });

    // 6. Leave game cleanly -> server ends match and client transitions Playing -> Ended!
    clock.port_mut().nanos += 1_000_000;
    left_client
        .input(clock.now().unwrap(), Input::Leave)
        .expect("leave match");
    left_client
        .send_all(|msg| left_link.send(msg))
        .expect("send LeaveGame");
    right.act(Input::EndTurn);
    for _ in 0..64 {
        if matches!(left_client.phase(), Phase::Ended(_)) {
            saw_ended = true;
            break;
        }
        if !pump_one(&mut left_client, &mut left_link, &mut clock) {
            break;
        }
    }
    expect(
        saw_ended,
        Expected::contract(
            "full lifecycle completes Menu -> Lobby -> Selecting -> Starting -> Playing -> Ended",
            true,
        ),
    );
}

#[test]
fn settings_vsync_capability_gating_audio_camera_and_live_keybind_rebind_roundtrip() {
    use gemdota_client::audio::AudioStage;
    use gemdota_client::menu::{MenuStage, SettingsPointer, accept_setting_key};
    use gemdota_engine::api::{CameraRig, Keys};

    let mut clock = Clock::new(Manual::default());
    let t0 = clock.now().unwrap();
    // Load cooked default baseline via DefaultKeymap.
    let keymap_bytes = gemdota_testkit::Install::open()
        .read("cfg/dotakeys.lst")
        .expect("cfg/dotakeys.lst");
    let cooked_keymap = gemdota_cooker::cook_keymap(&keymap_bytes).expect("cook DefaultKeymap");
    let mut keys = Keys::from_keymap(&cooked_keymap, None)
        .expect("load default keymap")
        .with_playback_defaults();
    let orig_attack = keys
        .chord_for_action("HeroAttack")
        .expect("default HeroAttack chord");
    let mut camera = CameraRig::new(t0, Vec2::ZERO);
    let mut audio = AudioStage::silent(t0);

    // 1. Native capabilities: VSyncToggle present, DOTAQuitButton visible, toggling emits SetPresentMode!
    let native_caps = MenuCapabilities {
        can_quit: true,
        can_open_local_recordings: true,
        local_server_address: None,
        supported_present_modes: vec![PresentModeSetting::Fifo, PresentModeSetting::Immediate],
        ..MenuCapabilities::default()
    };
    let mut menu = MenuStage::default();
    menu.set_capabilities(native_caps.clone());
    menu.set_local_recordings(vec![
        LocalRecording::compatible("local_game.drp".into(), "local_game.drp".into(), 10, 10),
        LocalRecording {
            label: "old_build.drp".into(),
            path: "old_build.drp".into(),
            players: 10,
            capacity: 10,
            compatible: false,
            status_note: Some("Recorded with a different build".into()),
        },
    ]);
    let dash = Dashboard::mount(stock(700), 16).expect("mount Dashboard");
    let settings = Settings::mount(stock(701), |k| accept_setting_key(k, &native_caps))
        .expect("mount Native Settings");
    menu.mount_dashboard(dash, Vec::new(), Vec::new(), BTreeMap::new())
        .expect("attach Dashboard");
    menu.mount_settings(settings, Vec::new(), Vec::new(), BTreeMap::new())
        .expect("attach Settings");
    menu.sync_settings_values(&camera, &audio, &keys)
        .expect("sync initial settings");

    // Click Settings button on Dashboard -> opens modal and sets PopupBackgroundBlur!
    let settings_btn_px = panel_center_px(menu.dashboard_ui().unwrap(), "DOTASettingsRebornButton");
    menu.on_dashboard_pointer(
        t0,
        Phase::Offline,
        Pointer::Mouse,
        Gesture::Down,
        settings_btn_px,
    )
    .unwrap();
    let t1 = t0.after(Duration::from_nanos(1_000_000)).unwrap();
    menu.on_dashboard_pointer(
        t1,
        Phase::Offline,
        Pointer::Mouse,
        Gesture::Up,
        settings_btn_px,
    )
    .unwrap();
    let dash_blurred = menu
        .dashboard_ui()
        .unwrap()
        .panel(menu.dashboard_ui().unwrap().root())
        .unwrap()
        .classes
        .iter()
        .any(|c| c == "PopupBackgroundBlur");
    expect(
        (menu.settings_open(), dash_blurred),
        Expected::contract(
            "clicking DOTASettingsRebornButton opens Settings modal and activates Dashboard PopupBackgroundBlur",
            (true, true),
        ),
    );

    // Switch to GraphicsSection -> Rendering subsection and click VSyncToggle -> switches Immediate -> Fifo:
    // the game comes without waiting for the screen.
    expect(
        menu.select_settings_subsection("#dota_settings_rendering")
            .unwrap(),
        Expected::contract("Video Rendering subsection exists in Native Settings", true),
    );
    let vsync_px = panel_center_px(menu.settings_ui().unwrap(), "VSyncToggle");
    let t2 = t1.after(Duration::from_nanos(1_000_000)).unwrap();
    menu.on_settings_pointer(
        t2,
        SettingsPointer {
            source: Pointer::Mouse,
            gesture: Gesture::Down,
            cursor: vsync_px,
        },
        &mut camera,
        &mut audio,
        &mut keys,
    )
    .unwrap();
    let t3 = t2.after(Duration::from_nanos(1_000_000)).unwrap();
    menu.on_settings_pointer(
        t3,
        SettingsPointer {
            source: Pointer::Mouse,
            gesture: Gesture::Up,
            cursor: vsync_px,
        },
        &mut camera,
        &mut audio,
        &mut keys,
    )
    .unwrap();
    let cmds = menu.drain_commands();
    expect(
        (menu.present_mode(), cmds),
        Expected::contract(
            "toggling VSyncToggle switches PresentModeSetting Immediate -> Fifo and emits HostCommand::SetPresentMode",
            (
                PresentModeSetting::Fifo,
                vec![HostCommand::SetPresentMode(PresentModeSetting::Fifo)],
            ),
        ),
    );

    // Camera edge-pan toggle + zoom disable + Audio gain update via Settings.
    expect(
        menu.select_settings_subsection("#dota_settings_camera")
            .unwrap(),
        Expected::contract("Settings can jump to Camera subsection", true),
    );
    let edge_panel = menu
        .settings_ui()
        .unwrap()
        .panels()
        .iter()
        .find(|p| p.attr("convar") == Some("dota_camera_edgemove"))
        .map(|p| p.id)
        .expect("dota_camera_edgemove checkbox");
    let edge_bounds = menu
        .settings_ui()
        .unwrap()
        .panel(edge_panel)
        .unwrap()
        .geometry
        .bounds();
    let edge_phys = menu.settings_ui().unwrap().viewport().physical(edge_bounds);
    let edge_px = [
        ((i64::from(edge_phys[0].raw()) + i64::from(edge_phys[2].raw()) / 2) / 64).max(0) as u32,
        ((i64::from(edge_phys[1].raw()) + i64::from(edge_phys[3].raw()) / 2) / 64).max(0) as u32,
    ];
    let t4 = t3.after(Duration::from_nanos(1_000_000)).unwrap();
    menu.on_settings_pointer(
        t4,
        SettingsPointer {
            source: Pointer::Mouse,
            gesture: Gesture::Down,
            cursor: edge_px,
        },
        &mut camera,
        &mut audio,
        &mut keys,
    )
    .unwrap();
    let t5 = t4.after(Duration::from_nanos(1_000_000)).unwrap();
    menu.on_settings_pointer(
        t5,
        SettingsPointer {
            source: Pointer::Mouse,
            gesture: Gesture::Up,
            cursor: edge_px,
        },
        &mut camera,
        &mut audio,
        &mut keys,
    )
    .unwrap();
    expect(
        camera.edge_pan_enabled(),
        Expected::contract(
            "toggling dota_camera_edgemove updates CameraRig edge_pan_enabled",
            false,
        ),
    );
    camera.set_pan_speed(t5, Fixed::from_int(5500));
    audio.set_gains(AudioGains {
        master: 800,
        game: 700,
        music: 400,
        voice: 900,
    });
    menu.sync_settings_values(&camera, &audio, &keys).unwrap();
    expect(
        (audio.gains().master, camera.pan_speed()),
        Expected::contract(
            "AudioStage gains and CameraRig pan speed stay synchronized with Settings",
            (800, Fixed::from_int(5500)),
        ),
    );

    // Live interactive keybind rebinding in HotkeysSection: click HeroAttack, press ALT+X, then reset_defaults!
    expect(
        menu.select_settings_subsection("#dota_settings_unitactions")
            .unwrap(),
        Expected::contract("Unit Actions subsection exists", true),
    );
    let attack_panel = menu
        .settings_ui()
        .unwrap()
        .panels()
        .iter()
        .find(|p| p.attr("bind") == Some("HeroAttack"))
        .map(|p| p.id)
        .expect("HeroAttack keybinder");
    let atk_bounds = menu
        .settings_ui()
        .unwrap()
        .panel(attack_panel)
        .unwrap()
        .geometry
        .bounds();
    let atk_phys = menu.settings_ui().unwrap().viewport().physical(atk_bounds);
    let atk_px = [
        ((i64::from(atk_phys[0].raw()) + i64::from(atk_phys[2].raw()) / 2) / 64).max(0) as u32,
        ((i64::from(atk_phys[1].raw()) + i64::from(atk_phys[3].raw()) / 2) / 64).max(0) as u32,
    ];
    let t6 = t5.after(Duration::from_nanos(1_000_000)).unwrap();
    menu.on_settings_pointer(
        t6,
        SettingsPointer {
            source: Pointer::Mouse,
            gesture: Gesture::Down,
            cursor: atk_px,
        },
        &mut camera,
        &mut audio,
        &mut keys,
    )
    .unwrap();
    let t7 = t6.after(Duration::from_nanos(1_000_000)).unwrap();
    menu.on_settings_pointer(
        t7,
        SettingsPointer {
            source: Pointer::Mouse,
            gesture: Gesture::Up,
            cursor: atk_px,
        },
        &mut camera,
        &mut audio,
        &mut keys,
    )
    .unwrap();
    expect(
        menu.is_listening_for_key(),
        Expected::contract(
            "clicking HeroAttack binder enters live rebind listening state",
            true,
        ),
    );
    // Real keyboards emit bare modifier keydowns (AltLeft / ControlLeft / ShiftLeft) first;
    // the keybind listener must stay active until a non-modifier key arrives.
    let alt_consumed = menu
        .on_settings_key(
            "AltLeft",
            Modifiers {
                alt: true,
                ctrl: false,
                shift: false,
            },
            true,
            &mut keys,
            &camera,
            &audio,
        )
        .unwrap();
    expect(
        (alt_consumed, menu.is_listening_for_key()),
        Expected::contract(
            "bare AltLeft keydown keeps live rebind listener active",
            (true, true),
        ),
    );
    let consumed = menu
        .on_settings_key(
            "KeyX",
            Modifiers {
                alt: true,
                ctrl: false,
                shift: false,
            },
            true,
            &mut keys,
            &camera,
            &audio,
        )
        .unwrap();
    let expected_alt_x = Chord::from_w3c_code("KeyX", true, false, false).unwrap();
    expect(
        (
            consumed,
            menu.is_listening_for_key(),
            keys.chord_for_action("HeroAttack"),
        ),
        Expected::contract(
            "pressing AltLeft then KeyX with Alt while listening rebinds HeroAttack to ALT+X",
            (true, false, Some(expected_alt_x)),
        ),
    );
    keys.reset_defaults();
    expect(
        keys.chord_for_action("HeroAttack"),
        Expected::contract(
            "reset_defaults restores cooked DefaultKeymap HeroAttack binding",
            Some(orig_attack),
        ),
    );

    // 2. Web capabilities: VSyncToggle is omitted and DOTAQuitButton is hidden.
    let web_caps = MenuCapabilities::web();
    let web_settings = Settings::mount(stock(702), |k| accept_setting_key(k, &web_caps))
        .expect("mount Web Settings");
    let mut web_dash = Dashboard::mount(stock(703), 16).expect("mount Web Dashboard");
    web_dash.set_can_quit(web_caps.can_quit).unwrap();
    web_dash.ui.flush();
    let quit_visible = web_dash
        .ui
        .panel(
            web_dash
                .ui
                .resolve(web_dash.ui.root(), "DOTAQuitButton")
                .unwrap(),
        )
        .unwrap()
        .geometry
        .visible;
    expect(
        (
            web_caps.can_toggle_vsync(),
            web_settings.field_by_name("VSyncToggle").is_some(),
            quit_visible,
        ),
        Expected::contract(
            "Web capabilities hide VSyncToggle and DOTAQuitButton",
            (false, false, false),
        ),
    );

    // 3. Dashboard Watch -> the list of local replays opens a compatible recording via
    //    HostCommand::OpenRecording, and rejects incompatible-build recordings cleanly!
    menu.open_settings(false);
    menu.set_dashboard_view(DashboardView::Watch);
    let empty_lobby = LobbyView {
        same_heroes: false,
        slot: None,
        connection: None,
        seats: &[],
        heroes: &[],
        pick: &PickPhase::Waiting,
    };
    let t_turn = t7.after(Duration::from_nanos(1_000_000)).unwrap();
    // The page before it goes first.
    let t_watch = t_turn.after(Duration::from_nanos(500_000_000)).unwrap();
    for at in [t_turn, t_watch] {
        let _ = menu
            .bind_and_refresh_surface(
                gemdota_client::menu::MenuSurfaceKind::Dashboard,
                at,
                Phase::Offline,
                empty_lobby,
                &[],
                gemdota_client::hud::OffscreenAvailability::default(),
            )
            .unwrap();
    }
    let row0_px = resolve_panel_center(menu.dashboard_ui().unwrap(), &["Replay0", "Watch"]);
    let t8 = t_watch.after(Duration::from_nanos(2_000_000)).unwrap();
    menu.on_dashboard_pointer(t8, Phase::Offline, Pointer::Mouse, Gesture::Down, row0_px)
        .unwrap();
    let t9 = t8.after(Duration::from_nanos(1_000_000)).unwrap();
    menu.on_dashboard_pointer(t9, Phase::Offline, Pointer::Mouse, Gesture::Up, row0_px)
        .unwrap();
    expect(
        menu.drain_commands(),
        Expected::contract(
            "clicking compatible Local Replays row emits HostCommand::OpenRecording",
            vec![HostCommand::OpenRecording {
                path: "local_game.drp".into(),
                perspective: gemdota_engine::api::Perspective::Spectator,
            }],
        ),
    );
    // Incompatible recording turns the stock WATCH button of its row off, displays "Recorded with a
    // different build" there, and a click emits ZERO OpenRecording command.
    let row1_px = resolve_panel_center(menu.dashboard_ui().unwrap(), &["Replay1", "Watch"]);
    for (step, gesture) in [(1, Gesture::Down), (2, Gesture::Up)] {
        let at = t9.after(Duration::from_nanos(step * 1_000_000)).unwrap();
        menu.on_dashboard_pointer(at, Phase::Offline, Pointer::Mouse, gesture, row1_px)
            .unwrap();
    }
    let commands = menu.drain_commands();
    let dash_ui = menu.dashboard_ui().unwrap();
    let row1 = dash_ui.resolve(dash_ui.root(), "Replay1").unwrap();
    let within = |name| {
        let found = dash_ui.resolve(row1, name).unwrap();
        dash_ui.panel(found).unwrap()
    };
    let (action1, status1) = (within("Watch"), within("NoMatchDetailsText"));
    expect(
        (
            action1.state.disabled,
            commands,
            status1.geometry.visible,
            status1
                .text
                .as_deref()
                .is_some_and(|t| t.contains("different build")),
        ),
        Expected::contract(
            "incompatible-build recording cannot be watched and displays 'different build' in its row",
            (true, vec![], true, true),
        ),
    );
}

#[test]
fn custom_dashboard_navigation_error_surfacing_preamble_check_and_bounded_commands() {
    use gemdota_client::menu::{MAX_HOST_COMMANDS, MenuStage};
    use gemdota_feed::{RecordingCompatibility, inspect_recording_preamble};
    use gemdota_ui::menu::ProfileTab;

    let mut clock = Clock::new(Manual::default());
    let t0 = clock.now().unwrap();
    let mut menu = MenuStage::default();
    let caps = MenuCapabilities::default();
    menu.set_capabilities(caps);
    let dash = Dashboard::mount(stock(720), 16).expect("mount Dashboard");
    menu.mount_dashboard(dash, Vec::new(), Vec::new(), BTreeMap::new())
        .expect("attach Dashboard");

    let empty_lobby = LobbyView {
        same_heroes: false,
        slot: None,
        connection: None,
        seats: &[],
        heroes: &[],
        pick: &PickPhase::Waiting,
    };
    let refresh = |m: &mut MenuStage, c: &mut Clock<Manual>| {
        c.port_mut().nanos += 1_000_000;
        let _ = m
            .bind_and_refresh_surface(
                gemdota_client::menu::MenuSurfaceKind::Dashboard,
                c.now().unwrap(),
                Phase::Offline,
                empty_lobby,
                &[],
                gemdota_client::hud::OffscreenAvailability::default(),
            )
            .unwrap();
    };
    let click_dash = |m: &mut MenuStage, c: &mut Clock<Manual>, id: &str| {
        let px = panel_center_px(m.dashboard_ui().unwrap(), id);
        c.port_mut().nanos += 1_000_000;
        let _ = m
            .on_dashboard_pointer(
                c.now().unwrap(),
                Phase::Offline,
                Pointer::Mouse,
                Gesture::Down,
                px,
            )
            .unwrap();
        c.port_mut().nanos += 1_000_000;
        let _ = m
            .on_dashboard_pointer(
                c.now().unwrap(),
                Phase::Offline,
                Pointer::Mouse,
                Gesture::Up,
                px,
            )
            .unwrap();
    };

    // 1. Navigate across all 5 custom Panorama pages via TopBar / ProfileDock + Back/Forward history.
    let topbar_bg_has = |menu: &gemdota_client::menu::MenuStage, class: &str| -> bool {
        let ui = menu.dashboard_ui().expect("dashboard ui");
        let bg = ui
            .resolve(ui.root(), "TopBarBackground")
            .expect("TopBarBackground");
        ui.panel(bg)
            .expect("TopBarBackground panel")
            .classes
            .iter()
            .any(|c| c == class)
    };
    refresh(&mut menu, &mut clock);
    expect(
        (menu.dashboard_view(), topbar_bg_has(&menu, "TopBarHome")),
        Expected::contract(
            "Dashboard opens on Home with TopBarBackground.TopBarHome",
            (DashboardView::Home, true),
        ),
    );
    click_dash(&mut menu, &mut clock, "TopBarHeroes");
    refresh(&mut menu, &mut clock);
    expect(
        (menu.dashboard_view(), topbar_bg_has(&menu, "TopBarHeroes")),
        Expected::contract(
            "TopBarHeroes navigates to Heroes page with TopBarBackground.TopBarHeroes",
            (DashboardView::Heroes, true),
        ),
    );
    click_dash(&mut menu, &mut clock, "TopBarCollection");
    refresh(&mut menu, &mut clock);
    expect(
        (
            menu.dashboard_view(),
            topbar_bg_has(&menu, "TopBarCollection"),
        ),
        Expected::contract(
            "TopBarCollection (LOBBIES) navigates to the Lobbies page with TopBarBackground.TopBarCollection",
            (DashboardView::Lobbies, true),
        ),
    );
    click_dash(&mut menu, &mut clock, "TopBarLearn");
    refresh(&mut menu, &mut clock);
    expect(
        (menu.dashboard_view(), topbar_bg_has(&menu, "TopBarWatch")),
        Expected::contract(
            "TopBarLearn (LADDER) navigates to Ladder page with TopBarBackground.TopBarWatch (slot 3 highlight)",
            (DashboardView::Ladder, true),
        ),
    );
    click_dash(&mut menu, &mut clock, "FriendlistBottom");
    refresh(&mut menu, &mut clock);
    expect(
        (
            menu.dashboard_view(),
            topbar_bg_has(&menu, "TopBarHome")
                || topbar_bg_has(&menu, "TopBarHeroes")
                || topbar_bg_has(&menu, "TopBarCollection")
                || topbar_bg_has(&menu, "TopBarWatch"),
        ),
        Expected::contract(
            "ProfileDock navigates to Profile(History) page and clears TopBarBackground tab highlight",
            (DashboardView::Profile(ProfileTab::History), false),
        ),
    );
    click_dash(&mut menu, &mut clock, "NavigateBackButton");
    refresh(&mut menu, &mut clock);
    expect(
        menu.dashboard_view(),
        Expected::contract(
            "NavigateBackButton returns to Ladder",
            DashboardView::Ladder,
        ),
    );
    click_dash(&mut menu, &mut clock, "NavigateForwardButton");
    refresh(&mut menu, &mut clock);
    expect(
        menu.dashboard_view(),
        Expected::contract(
            "NavigateForwardButton returns to Profile(History)",
            DashboardView::Profile(ProfileTab::History),
        ),
    );
    click_dash(&mut menu, &mut clock, "TopBarHome");
    refresh(&mut menu, &mut clock);
    expect(
        menu.dashboard_view(),
        Expected::contract("TopBarHome returns to Home", DashboardView::Home),
    );

    // 2. Clicking Home queue card starts searching; a connection error (e.g. BuildMismatch)
    //    clears searching and surfaces "Disconnected: ..." into the menu status UI.
    click_dash(&mut menu, &mut clock, "QueueAction0");
    expect(
        menu.is_searching(),
        Expected::contract("clicking QueueAction0 enters searching state", true),
    );
    let _ = menu.drain_commands();
    menu.report_connection_error("build mismatch: server 0000 != client ffff");
    expect(
        (
            menu.is_searching(),
            menu.status_is_error(),
            menu.status_message()
                .is_some_and(|s| s.starts_with("Disconnected:") && s.contains("build mismatch")),
        ),
        Expected::contract(
            "connection error exits searching state and sets Disconnected error status",
            (false, true, true),
        ),
    );

    // 3. Client::on_server_frame with wrong BUILD_ID preamble surfaces error into menu status UI.
    let mut client = PresentationClient::new(Match::network(), t0, [1280, 720]);
    let mut bad_preamble = [0_u8; 40];
    bad_preamble[..8].copy_from_slice(&dotaoss_proto::WIRE_PREAMBLE_MAGIC);
    bad_preamble[8..40].copy_from_slice(&gemdota_feed::WIRE_BUILD_ID);
    bad_preamble[8] ^= 0xFF;
    let err = client
        .on_server_frame(t0, &bad_preamble)
        .expect_err("wrong BUILD_ID preamble must fail");
    expect(
        (
            err.to_string().to_ascii_lowercase().contains("build"),
            client.is_menu_searching(),
            client
                .menu_status_message()
                .is_some_and(|s| s.starts_with("Disconnected:")),
        ),
        Expected::contract(
            "Client::on_server_frame build mismatch surfaces Disconnected status to menu UI",
            (true, false, true),
        ),
    );

    // 4. inspect_recording_preamble distinguishes Compatible vs DifferentBuild vs InvalidHeader,
    //    and inspect_replay preserves the incompatible revision error.
    let good_head = dotaoss_proto::encode_replay_header(dotaoss_proto::ReplayHeader::current(
        gemdota_feed::WIRE_BUILD_ID,
    ));
    let mut wrong_head = good_head;
    wrong_head[8] ^= 0xFF;
    let scratch = Scratch::new("bad_preamble");
    let tmp_bad = scratch.join("match.drp");
    std::fs::write(&tmp_bad, wrong_head).expect("write temp mismatch recording");
    let replay_err = gemdota_cooker::inspect_replay(&tmp_bad)
        .expect_err("incompatible replay header must fail inspect_replay");
    expect(
        (
            inspect_recording_preamble(&good_head),
            inspect_recording_preamble(&wrong_head),
            inspect_recording_preamble(&[0_u8; 12]),
            replay_err
                .to_string()
                .to_ascii_lowercase()
                .contains("incompatible")
                || replay_err
                    .to_string()
                    .to_ascii_lowercase()
                    .contains("build")
                || replay_err
                    .to_string()
                    .to_ascii_lowercase()
                    .contains("revision"),
        ),
        Expected::contract(
            "recording preamble check classifies Compatible/DifferentBuild/InvalidHeader and inspect_replay preserves build mismatch cause",
            (
                RecordingCompatibility::Compatible,
                RecordingCompatibility::DifferentBuild,
                RecordingCompatibility::InvalidHeader,
                true,
            ),
        ),
    );

    // 5. Bounded host command queue: repeated clicks never exceed MAX_HOST_COMMANDS,
    //    and a page asks for recordings as the desktop does.
    for _ in 0..(MAX_HOST_COMMANDS * 2 + 10) {
        click_dash(&mut menu, &mut clock, "QueueAction0");
    }
    expect(
        menu.pending_command_count() <= MAX_HOST_COMMANDS,
        Expected::contract(
            "buffered host commands stay strictly bounded by MAX_HOST_COMMANDS",
            true,
        ),
    );
    let _ = menu.drain_commands();

    menu.set_capabilities(MenuCapabilities::web());
    menu.set_dashboard_view(DashboardView::Watch);
    refresh(&mut menu, &mut clock);
    // The page before it goes first.
    clock.port_mut().nanos += 500_000_000;
    refresh(&mut menu, &mut clock);
    click_dash(&mut menu, &mut clock, "OpenReplay");
    expect(
        menu.drain_commands(),
        Expected::contract(
            "the page is asked to let the player choose a file",
            vec![HostCommand::ChooseRecording],
        ),
    );
}

#[test]
fn captains_mode_draft_transitions_through_selection_screen() {
    let data = panorama::install();
    let pool = [HeroId::AXE, HeroId::PUDGE, HeroId::LINA, HeroId::SVEN];
    let mut screen =
        SelectionScreen::mount(stock(710), &data.locale, &pool, |_| None).expect("mount Selection");
    let seats = [
        LobbySlot {
            slot: SlotId::of::<0>(),
            team: Team::Radiant,
            name: "RadCap".into(),
            role: Some(Role::Player),
            hero: None,
            ready: false,
        },
        LobbySlot {
            slot: SlotId::of::<5>(),
            team: Team::Dire,
            name: "DireCap".into(),
            role: Some(Role::Player),
            hero: None,
            ready: false,
        },
    ];
    let click = |s: &mut SelectionScreen, t: Instant, lobby: LobbyView<'_>, id: &str| {
        let px = panel_center_px(s.ui(), id);
        let pt = s.ui().viewport().point(px[0] as i32, px[1] as i32);
        s.pointer(t, lobby, Pointer::Mouse, PointerEvent::Down(pt))
            .unwrap();
        s.pointer(
            t.after(Duration::from_nanos(1_000_000)).unwrap(),
            lobby,
            Pointer::Mouse,
            PointerEvent::Up(pt),
        )
        .unwrap()
    };

    let mut clock = Clock::new(Manual::default());
    clock.port_mut().nanos = 1_000_000_000;
    let t0 = clock.now().unwrap();
    // 1. CaptainPick -> BecomeCaptain emits Input::Draft(DraftAction::SetCaptain(SlotId(0))).
    let cm_cap = PickPhase::CaptainsMode(Box::new(CaptainsModeState {
        phase: CaptainsModePhase::CaptainPick,
        first_pick: Team::Radiant,
        radiant_captain: None,
        dire_captain: None,
        bans: Vec::new(),
        radiant_picks: Vec::new(),
        dire_picks: Vec::new(),
        phase_left: dotaoss_proto::GameSpan::from_millis(20_000),
        radiant_reserve: dotaoss_proto::GameSpan::from_millis(130_000),
        dire_reserve: dotaoss_proto::GameSpan::from_millis(130_000),
    }));
    let lobby_cap = LobbyView {
        same_heroes: false,
        slot: Some(SlotId::of::<0>()),
        connection: None,
        seats: &seats,
        heroes: &pool,
        pick: &cm_cap,
    };
    screen.bind(t0, lobby_cap).unwrap();
    let act1 = click(
        &mut screen,
        t0.after(Duration::from_nanos(1_000_000)).unwrap(),
        lobby_cap,
        "CaptainsModeBecomeCaptainButton",
    );
    expect(
        matches!(
            act1,
            Some(SelectionAction::Submit(Input::Draft(
                DraftAction::SetCaptain(slot)
            ))) if slot == SlotId::of::<0>()
        ),
        Expected::contract(
            "CaptainPick emits Input::Draft(SetCaptain(SlotId(0)))",
            true,
        ),
    );

    // 2. Ban turn -> inspect Axe + click CaptainsModeBanButton emits Input::Draft(CmBan(AXE)).
    let cm_ban = PickPhase::CaptainsMode(Box::new(CaptainsModeState {
        phase: CaptainsModePhase::Ban {
            index: 0,
            team: Team::Radiant,
        },
        first_pick: Team::Radiant,
        radiant_captain: Some(SlotId::of::<0>()),
        dire_captain: Some(SlotId::of::<5>()),
        bans: Vec::new(),
        radiant_picks: Vec::new(),
        dire_picks: Vec::new(),
        phase_left: dotaoss_proto::GameSpan::from_millis(25_000),
        radiant_reserve: dotaoss_proto::GameSpan::from_millis(130_000),
        dire_reserve: dotaoss_proto::GameSpan::from_millis(130_000),
    }));
    let lobby_ban = LobbyView {
        same_heroes: false,
        slot: Some(SlotId::of::<0>()),
        connection: None,
        seats: &seats,
        heroes: &pool,
        pick: &cm_ban,
    };
    let t2 = t0.after(Duration::from_nanos(10_000_000)).unwrap();
    screen.bind(t2, lobby_ban).unwrap();
    let axe_card = hero_card(HeroId::AXE);
    let _ = click(
        &mut screen,
        t2.after(Duration::from_nanos(1_000_000)).unwrap(),
        lobby_ban,
        &axe_card,
    );
    let act2 = click(
        &mut screen,
        t2.after(Duration::from_nanos(5_000_000)).unwrap(),
        lobby_ban,
        "CaptainsModeBanButton",
    );
    expect(
        matches!(
            act2,
            Some(SelectionAction::Submit(Input::Draft(DraftAction::CmBan(
                HeroId::AXE
            ))))
        ),
        Expected::contract("Ban phase emits Input::Draft(CmBan(AXE))", true),
    );

    // 3. Pick turn -> inspect Pudge + click CaptainsModeSelectButton emits Input::Draft(CmPick(PUDGE)).
    let cm_pick = PickPhase::CaptainsMode(Box::new(CaptainsModeState {
        phase: CaptainsModePhase::Pick {
            index: 0,
            team: Team::Radiant,
        },
        first_pick: Team::Radiant,
        radiant_captain: Some(SlotId::of::<0>()),
        dire_captain: Some(SlotId::of::<5>()),
        bans: vec![HeroId::AXE],
        radiant_picks: Vec::new(),
        dire_picks: Vec::new(),
        phase_left: dotaoss_proto::GameSpan::from_millis(25_000),
        radiant_reserve: dotaoss_proto::GameSpan::from_millis(120_000),
        dire_reserve: dotaoss_proto::GameSpan::from_millis(130_000),
    }));
    let lobby_pick = LobbyView {
        same_heroes: false,
        slot: Some(SlotId::of::<0>()),
        connection: None,
        seats: &seats,
        heroes: &pool,
        pick: &cm_pick,
    };
    let t3 = t2.after(Duration::from_nanos(10_000_000)).unwrap();
    screen.bind(t3, lobby_pick).unwrap();
    let pudge_card = hero_card(HeroId::PUDGE);
    let _ = click(
        &mut screen,
        t3.after(Duration::from_nanos(1_000_000)).unwrap(),
        lobby_pick,
        &pudge_card,
    );
    let act3 = click(
        &mut screen,
        t3.after(Duration::from_nanos(5_000_000)).unwrap(),
        lobby_pick,
        "CaptainsModeSelectButton",
    );
    expect(
        matches!(
            act3,
            Some(SelectionAction::Submit(Input::Draft(DraftAction::CmPick(
                HeroId::PUDGE
            ))))
        ),
        Expected::contract("Pick phase emits Input::Draft(CmPick(PUDGE))", true),
    );

    // 4. HeroAssign -> local team drafted pool allows LockIn(PUDGE) and rejects un-drafted SVEN.
    let cm_assign = PickPhase::CaptainsMode(Box::new(CaptainsModeState {
        phase: CaptainsModePhase::HeroAssign,
        first_pick: Team::Radiant,
        radiant_captain: Some(SlotId::of::<0>()),
        dire_captain: Some(SlotId::of::<5>()),
        bans: vec![HeroId::AXE],
        radiant_picks: vec![HeroId::PUDGE],
        dire_picks: vec![HeroId::LINA],
        phase_left: dotaoss_proto::GameSpan::from_millis(15_000),
        radiant_reserve: dotaoss_proto::GameSpan::from_millis(110_000),
        dire_reserve: dotaoss_proto::GameSpan::from_millis(130_000),
    }));
    let lobby_assign = LobbyView {
        same_heroes: false,
        slot: Some(SlotId::of::<0>()),
        connection: None,
        seats: &seats,
        heroes: &pool,
        pick: &cm_assign,
    };
    expect(
        (
            lobby_assign.available(HeroId::PUDGE),
            lobby_assign.available(HeroId::LINA),
            lobby_assign.available(HeroId::SVEN),
        ),
        Expected::contract(
            "HeroAssign permits only local team's drafted pool (PUDGE) and denies enemy/undrafted heroes",
            (true, false, false),
        ),
    );
}

#[test]
fn dashboard_find_cancel_find_and_disconnect_reconnect_emit_fresh_hello_and_live_lobby() {
    use dotaoss_proto::{ClientMsg, PlayerId, SeatKey, ServerMsg, TickMode};

    let mut clock = Clock::new(Manual::default());
    let t0 = clock.now().unwrap();
    let mut client = PresentationClient::new(Match::network(), t0, [1280, 720]);
    mount_stock_menu_and_hud(&mut client, MenuCapabilities::default(), 950);
    client.set_connect_target("127.0.0.1:7777".into(), "Alice".into());

    let refresh_frame = |c: &mut PresentationClient, clk: &mut Clock<Manual>| {
        clk.port_mut().nanos += 16_000_000;
        let _ = c
            .build_draw_frame(clk.now().unwrap())
            .expect("build draw frame");
    };
    let drain_hellos = |c: &mut PresentationClient| -> Vec<String> {
        let mut names = Vec::new();
        let _ = c.send_all(|msg| -> Result<(), std::convert::Infallible> {
            if let ClientMsg::Hello { name, .. } = msg {
                names.push(name.clone());
            }
            Ok(())
        });
        names
    };

    // 1. Find -> Cancel -> Find must emit Disconnect, reset to Offline, and emit a second Hello!
    refresh_frame(&mut client, &mut clock);
    click_panel(&mut client, &mut clock, "QueueAction0");
    let cmds1 = client.drain_host_commands();
    let hellos1 = drain_hellos(&mut client);
    let phase_after_find1 = client.phase();

    refresh_frame(&mut client, &mut clock);
    click_panel(&mut client, &mut clock, "QueueAction0");
    let cmds_cancel = client.drain_host_commands();
    let phase_after_cancel = client.phase();

    refresh_frame(&mut client, &mut clock);
    click_panel(&mut client, &mut clock, "QueueAction0");
    let cmds2 = client.drain_host_commands();
    let hellos2 = drain_hellos(&mut client);
    let phase_after_find2 = client.phase();

    expect(
        (
            cmds1,
            hellos1,
            phase_after_find1,
            cmds_cancel,
            phase_after_cancel,
            cmds2,
            hellos2,
            phase_after_find2,
        ),
        Expected::contract(
            "Find -> Cancel -> Find resets session cleanly and sends a second Hello",
            (
                vec![HostCommand::Connect {
                    address: "127.0.0.1:7777".into(),
                    name: "Alice".into(),
                    role: Role::Player,
                }],
                vec!["Alice".into()],
                Phase::Connecting,
                vec![HostCommand::Disconnect],
                Phase::Offline,
                vec![HostCommand::Connect {
                    address: "127.0.0.1:7777".into(),
                    name: "Alice".into(),
                    role: Role::Player,
                }],
                vec!["Alice".into()],
                Phase::Connecting,
            ),
        ),
    );

    // 2. Receiving Welcome + LobbyState updates Dashboard live to Lobby with seat names without manual bump.
    clock.port_mut().nanos += 5_000_000;
    client
        .on_server_msg(
            clock.now().unwrap(),
            ServerMsg::Welcome {
                player_id: PlayerId(1),
                slot: Some(SlotId::of::<0>()),
                tick_rate: 30,
                mode: TickMode::Realtime,
                rejoin: SeatKey([1u8; 32]),
            },
        )
        .expect("welcome");
    clock.port_mut().nanos += 5_000_000;
    client
        .on_server_msg(
            clock.now().unwrap(),
            ServerMsg::LobbyState {
                slots: vec![
                    LobbySlot {
                        slot: SlotId::of::<0>(),
                        team: Team::Radiant,
                        name: "Alice".into(),
                        role: Some(Role::Player),
                        hero: None,
                        ready: false,
                    },
                    LobbySlot {
                        slot: SlotId::of::<5>(),
                        team: Team::Dire,
                        name: "Bob".into(),
                        role: Some(Role::Player),
                        hero: None,
                        ready: false,
                    },
                ],
                same_heroes: false,
                pick: Box::new(PickPhase::Waiting),
                heroes: vec![HeroId::AXE, HeroId::PUDGE],
            },
        )
        .expect("lobby state");
    refresh_frame(&mut client, &mut clock);
    clock.port_mut().nanos += 500_000_000;
    refresh_frame(&mut client, &mut clock);
    let lobby_has_bob = client
        .active_ui()
        .expect("dashboard UI")
        .panels()
        .iter()
        .any(|p| p.geometry.visible && p.text.as_deref() == Some("Bob"));

    // 3. Server close -> Phase::Disconnected shows ReconnectButton; clicking Reconnect emits fresh Hello!
    client.on_transport_closed(Some("Connection closed by server".into()));
    refresh_frame(&mut client, &mut clock);
    let reconnect_visible = client
        .active_ui()
        .expect("dashboard UI")
        .panel(
            client
                .active_ui()
                .unwrap()
                .resolve(client.active_ui().unwrap().root(), "ReconnectButton")
                .unwrap(),
        )
        .unwrap()
        .geometry
        .visible;
    click_panel(&mut client, &mut clock, "ReconnectButton");
    let cmds_reconnect = client.drain_host_commands();
    let hellos_reconnect = drain_hellos(&mut client);
    let phase_after_reconnect = client.phase();

    // 4. Typing into focused #ServerAddress of the Direct Connect dialog updates Direct Join connect target.
    click_panel(&mut client, &mut clock, "TopBarCollection");
    refresh_frame(&mut client, &mut clock);
    // The page before it goes first.
    clock.port_mut().nanos += 500_000_000;
    refresh_frame(&mut client, &mut clock);
    click_panel(&mut client, &mut clock, "DirectConnectButton");
    refresh_frame(&mut client, &mut clock);
    click_panel(&mut client, &mut clock, "ServerAddress");
    for _ in 0..4 {
        clock.port_mut().nanos += 1_000_000;
        client
            .on_key(
                clock.now().unwrap(),
                "Backspace",
                Modifiers::default(),
                true,
                false,
            )
            .expect("backspace");
    }
    for code in ["Digit8", "Digit0", "Digit8", "Digit0"] {
        clock.port_mut().nanos += 1_000_000;
        client
            .on_key(
                clock.now().unwrap(),
                code,
                Modifiers::default(),
                true,
                false,
            )
            .expect("type digit");
    }
    refresh_frame(&mut client, &mut clock);
    click_panel(&mut client, &mut clock, "JoinServer");
    let cmds_direct = client.drain_host_commands();

    expect(
        (
            lobby_has_bob,
            reconnect_visible,
            cmds_reconnect,
            hellos_reconnect,
            phase_after_reconnect,
            cmds_direct,
        ),
        Expected::contract(
            "Dashboard updates live on LobbyState, shows ReconnectButton after server close, sends fresh Hello on Reconnect, and accepts typing in #ServerAddress",
            (
                true,
                true,
                vec![HostCommand::Connect {
                    address: "127.0.0.1:7777".into(),
                    name: "Alice".into(),
                    role: Role::Player,
                }],
                vec!["Alice".into()],
                Phase::Connecting,
                vec![HostCommand::Connect {
                    address: "127.0.0.1:8080".into(),
                    name: "Alice".into(),
                    role: Role::Player,
                }],
            ),
        ),
    );
}
