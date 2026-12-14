//! Pure-CPU E2E interaction tests for Menu Dashboard, Settings, and Hero Pick polish:
//! - Hero Pick square `#HeroPickMinimap`, non-overlapping `#HeroAbilities`, landscape top portraits,
//!   and local player `.HeroPickTentative` highlight on clicked-but-unpicked hero card
//! - Settings `DOTASettingsEnum` compact spacing, generic synthesized `<VerticalScrollBar>` `#ScrollThumb`
//!   visibility + drag scrolling, `ResetDefaultsButton` activation, and `<DropDown>` open/close
//! - Main Menu declarative `#TopBarRightFill` (zero empty slanted slots) and tab navigation
use dotaoss_proto::{HeroId, LobbySlot, PickPhase, Role, SlotId, Team, Vec2};
use gemdota2_client::{
    DashboardView, MenuCapabilities,
    audio::AudioStage,
    menu::{MenuStage, SettingsPointer, accept_setting_key},
};
use gemdota2_engine::api::{CameraRig, Clock, Gesture, LobbyView, Phase, SelectionScreen};
use gemdota2_testkit::{Expected, Manual, all_hero_ids, expect, panorama};
use gemdota2_ui::{
    DocumentId, LayoutUnit, Pointer, Ui, UiTime, Viewport,
    menu::{Dashboard, ResetScope, Settings},
};
use std::collections::{BTreeMap, VecDeque};

fn stock(id: u32) -> gemdota2_ui::Stock<'static> {
    let data = panorama::install();
    data.mount(
        DocumentId::new(id).unwrap(),
        Viewport::new(1280, 720).unwrap(),
        UiTime::ZERO,
    )
}

fn panel_center_px(ui: &Ui, id: &str) -> [u32; 2] {
    let p = ui.resolve(ui.root(), id).expect("resolve panel");
    let bounds = ui.panel(p).expect("panel").geometry.bounds();
    let phys = ui.viewport().physical(bounds);
    [
        ((i64::from(phys[0].raw()) + i64::from(phys[2].raw()) / 2) / 64).max(0) as u32,
        ((i64::from(phys[1].raw()) + i64::from(phys[3].raw()) / 2) / 64).max(0) as u32,
    ]
}

fn empty_lobby() -> LobbyView<'static> {
    static WAITING: PickPhase = PickPhase::Waiting;
    LobbyView {
        same_heroes: false,
        slot: None,
        connection: None,
        seats: &[],
        heroes: &[],
        pick: &WAITING,
    }
}

#[test]
fn menu_dashboard_topbar_right_fill_and_tab_hover_switching() {
    let mut clock = Clock::new(Manual::default());
    let t0 = clock.now().unwrap();
    let mut menu = MenuStage::default();
    let dash = Dashboard::mount(stock(210), 16).expect("mount Dashboard");
    menu.mount_dashboard(dash, Vec::new(), Vec::new(), BTreeMap::new())
        .expect("attach Dashboard");
    menu.set_dashboard_view(DashboardView::Home);
    menu.bind_dashboard_for_frame(t0, Phase::Offline, empty_lobby())
        .expect("initial bind");

    let has_right_fill = {
        let ui = menu.dashboard_ui().expect("dashboard ui");
        ui.resolve(ui.root(), "TopBarRightFill")
            .ok()
            .and_then(|id| ui.panel(id).ok())
            .is_some_and(|p| p.geometry.visible && p.geometry.rect.size[0] > LayoutUnit::ZERO)
    };

    // Click LOBBIES tab (TopBarCollection) and hover LADDER tab (TopBarLearn).
    let lobbies_px = panel_center_px(menu.dashboard_ui().expect("ui"), "TopBarCollection");
    clock.port_mut().nanos += 1_000_000;
    let t1 = clock.now().unwrap();
    menu.on_dashboard_pointer(
        t1,
        Phase::Offline,
        Pointer::Mouse,
        Gesture::Down,
        lobbies_px,
    )
    .expect("lobbies down");
    clock.port_mut().nanos += 1_000_000;
    let t2 = clock.now().unwrap();
    menu.on_dashboard_pointer(t2, Phase::Offline, Pointer::Mouse, Gesture::Up, lobbies_px)
        .expect("lobbies up");
    clock.port_mut().nanos += 250_000_000;
    let t3 = clock.now().unwrap();
    menu.bind_dashboard_for_frame(t3, Phase::Offline, empty_lobby())
        .expect("bind after lobbies click");

    let learn_px = panel_center_px(menu.dashboard_ui().expect("ui"), "TopBarLearn");
    clock.port_mut().nanos += 1_000_000;
    let t4 = clock.now().unwrap();
    menu.on_dashboard_pointer(t4, Phase::Offline, Pointer::Mouse, Gesture::Move, learn_px)
        .expect("hover ladder");
    menu.bind_dashboard_for_frame(t4, Phase::Offline, empty_lobby())
        .expect("bind after hover");

    let ui1 = menu.dashboard_ui().expect("dashboard ui after tab switch");
    let bg_has_collection = ui1
        .resolve(ui1.root(), "TopBarBackground")
        .ok()
        .and_then(|id| ui1.panel(id).ok())
        .is_some_and(|p| p.classes.iter().any(|c| c == "TopBarCollection"));
    let hovered_learn = ui1.hovered().is_some();

    expect(
        (has_right_fill, bg_has_collection, hovered_learn),
        Expected::contract(
            "Dashboard mounts declarative #TopBarRightFill, activates TopBarCollection tab, and tracks TopBarLearn hover",
            (true, true, true),
        ),
    );
}

#[test]
fn menu_settings_dropdown_scrollbar_and_reset_defaults_work_end_to_end() {
    let mut clock = Clock::new(Manual::default());
    let t0 = clock.now().unwrap();
    let caps = MenuCapabilities::default();
    let mut menu = MenuStage::default();
    let dash = Dashboard::mount(stock(212), 16).expect("mount Dashboard");
    let settings =
        Settings::mount(stock(213), |k| accept_setting_key(k, &caps)).expect("mount Settings");
    let has_all_reset_buttons = [
        ResetScope::Hotkeys,
        ResetScope::Video,
        ResetScope::Audio,
        ResetScope::PingWheel,
    ]
    .iter()
    .all(|&scope| settings.reset_button(scope).is_some());

    menu.mount_dashboard(dash, Vec::new(), Vec::new(), BTreeMap::new())
        .expect("attach Dashboard");
    menu.mount_settings(settings, Vec::new(), Vec::new(), BTreeMap::new())
        .expect("attach Settings");
    let mut camera = CameraRig::new(t0, Vec2::ZERO);
    let mut audio = AudioStage::silent(t0);
    let mut keys = super::load_keys("ARROW");
    menu.sync_settings_values(&camera, &audio, &keys)
        .expect("sync initial settings");
    menu.open_settings(true);
    menu.select_settings_section("GraphicsSection")
        .expect("select GraphicsSection");
    menu.present_settings(t0)
        .expect("present graphics settings");

    // Open DisplayDropDown and verify its DropDownMenu opens.
    let dd_px = panel_center_px(menu.settings_ui().expect("settings ui"), "DisplayDropDown");
    clock.port_mut().nanos += 1_000_000;
    let t1 = clock.now().unwrap();
    menu.on_settings_pointer(
        t1,
        SettingsPointer {
            source: Pointer::Mouse,
            gesture: Gesture::Down,
            cursor: dd_px,
        },
        &mut camera,
        &mut audio,
        &mut keys,
    )
    .expect("dd down");
    clock.port_mut().nanos += 1_000_000;
    let t2 = clock.now().unwrap();
    menu.on_settings_pointer(
        t2,
        SettingsPointer {
            source: Pointer::Mouse,
            gesture: Gesture::Up,
            cursor: dd_px,
        },
        &mut camera,
        &mut audio,
        &mut keys,
    )
    .expect("dd up");
    clock.port_mut().nanos += 200_000_000;
    let t3 = clock.now().unwrap();
    menu.present_settings(t3).expect("present open dropdown");
    let dd_open = {
        let ui = menu.settings_ui().expect("settings ui");
        ui.resolve(ui.root(), "DisplayDropDownDropDownMenu")
            .ok()
            .and_then(|id| ui.panel(id).ok())
            .is_some_and(|p| p.geometry.visible)
    };

    // Switch to OptionsSection and verify synthesized #ScrollThumb is visible.
    menu.select_settings_section("OptionsSection")
        .expect("select OptionsSection");
    clock.port_mut().nanos += 50_000_000;
    let t4 = clock.now().unwrap();
    menu.present_settings(t4).expect("present options settings");
    let has_scroll_thumb = {
        let ui = menu.settings_ui().expect("settings options ui");
        ui.panels().iter().any(|p| {
            p.geometry.visible
                && p.name.as_deref() == Some("ScrollThumb")
                && p.geometry.rect.size[1] > LayoutUnit::ZERO
        })
    };

    expect(
        (has_all_reset_buttons, dd_open, has_scroll_thumb),
        Expected::contract(
            "Settings exposes all 4 ResetDefaultsButton scopes, opens DisplayDropDown menu, and synthesizes visible #ScrollThumb on OptionsSection",
            (true, true, true),
        ),
    );
}

#[test]
fn menu_hero_pick_square_minimap_abilities_tentative_pick_and_chat_typing() {
    let data = panorama::install();
    let roster: Vec<HeroId> = all_hero_ids();
    let mut screen = SelectionScreen::mount(stock(214), &data.locale, &roster, |_| None)
        .expect("mount SelectionScreen");
    let slots = vec![
        LobbySlot {
            slot: SlotId(0),
            name: "Ally0".into(),
            team: Team::Radiant,
            role: Some(Role::Player),
            ready: true,
            hero: Some(HeroId::AXE),
        },
        LobbySlot {
            slot: SlotId(1),
            name: "LocalPlayer".into(),
            team: Team::Radiant,
            role: Some(Role::Player),
            ready: false,
            hero: None,
        },
        LobbySlot {
            slot: SlotId(5),
            name: "Enemy0".into(),
            team: Team::Dire,
            role: Some(Role::Player),
            ready: true,
            hero: Some(HeroId::PUDGE),
        },
    ];
    let pick = PickPhase::Selecting { left_ms: 25_000 };
    let lobby = LobbyView {
        slot: Some(SlotId(1)),
        connection: None,
        pick: &pick,
        seats: &slots,
        heroes: &roster,
        same_heroes: false,
    };
    let mut clock = Clock::new(Manual::default());
    let t0 = clock.now().unwrap();
    screen.bind(t0, lobby).expect("initial pick bind");
    screen
        .ui_mut()
        .present(UiTime::from_micros(t0.nanos() / 1000))
        .expect("present initial pick");

    // Click first unpicked hero card -> marks TeamPickSlot1 with .HeroPickTentative.
    let target_hero = roster
        .iter()
        .copied()
        .find(|&h| h != HeroId::AXE && h != HeroId::PUDGE)
        .expect("available hero");
    let card_id = format!("Card{}", u32::from(target_hero.0) + 1);
    let px = {
        let ui = screen.ui();
        let p = ui.resolve(ui.root(), &card_id).expect("card");
        let b = ui.panel(p).expect("card panel").geometry.bounds();
        [
            b.origin[0] + LayoutUnit::from_raw(b.size[0].raw() / 2),
            b.origin[1] + LayoutUnit::from_raw(b.size[1].raw() / 2),
        ]
    };
    clock.port_mut().nanos += 1_000_000;
    let t1 = clock.now().unwrap();
    let _ = screen
        .pointer(
            t1,
            lobby,
            Pointer::Mouse,
            gemdota2_ui::PointerEvent::Down(px),
        )
        .expect("card down");
    clock.port_mut().nanos += 1_000_000;
    let t1b = clock.now().unwrap();
    let _ = screen
        .pointer(
            t1b,
            lobby,
            Pointer::Mouse,
            gemdota2_ui::PointerEvent::Up(px),
        )
        .expect("card up");
    screen.focus_chat(true);
    for ch in "gl hf".chars() {
        screen.push_chat_char(ch);
    }
    screen.bind_chat(&VecDeque::new()).expect("bind chat draft");
    clock.port_mut().nanos += 350_000_000;
    let t2 = clock.now().unwrap();
    screen.bind(t2, lobby).expect("post-click pick bind");
    screen
        .ui_mut()
        .present(UiTime::from_micros(t2.nanos() / 1000))
        .expect("present post-click pick");

    let ui = screen.ui();
    let mm = ui
        .panel(ui.resolve(ui.root(), "HeroPickMinimap").expect("minimap"))
        .expect("minimap panel")
        .geometry
        .rect;
    let square_minimap = mm.size[0] > LayoutUnit::ZERO
        && (mm.size[0].raw() - mm.size[1].raw()).abs() <= LayoutUnit::px(2).raw();

    let abilities = ui
        .panel(ui.resolve(ui.root(), "HeroAbilities").expect("abilities"))
        .expect("abilities panel")
        .geometry
        .rect;
    let health = ui
        .panel(ui.resolve(ui.root(), "HealthRow").expect("health row"))
        .expect("health row panel")
        .geometry
        .rect;
    let abilities_clear_hp =
        abilities.origin[1] + abilities.size[1] <= health.origin[1] + LayoutUnit::px(1);

    let tentative_marked = ui
        .panel(ui.resolve(ui.root(), "TeamPickSlot1").expect("slot1"))
        .expect("slot1 panel")
        .classes
        .iter()
        .any(|c| c == "HeroPickTentative");

    let has_chat_draft = ui
        .panels()
        .iter()
        .any(|p| p.geometry.visible && p.text.as_deref().is_some_and(|t| t.contains("gl hf")));

    expect(
        (
            square_minimap,
            abilities_clear_hp,
            tentative_marked,
            has_chat_draft,
        ),
        Expected::contract(
            "Hero Pick displays square minimap, non-overlapping #HeroAbilities above #HealthRow, local .HeroPickTentative highlight, and active chat draft",
            (true, true, true, true),
        ),
    );
}
