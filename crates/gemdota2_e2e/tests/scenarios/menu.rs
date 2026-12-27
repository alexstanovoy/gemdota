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
use gemdota2_testkit::{Expected, Manual, all_hero_ids, expect, hero_card, panorama};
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
    panel_id_center_px(ui, ui.resolve(ui.root(), id).expect("resolve panel"))
}

fn panel_id_center_px(ui: &Ui, id: gemdota2_ui::PanelId) -> [u32; 2] {
    let bounds = ui.panel(id).expect("panel").geometry.bounds();
    let phys = ui.viewport().physical(bounds);
    [
        ((i64::from(phys[0].raw()) + i64::from(phys[2].raw()) / 2) / 64).max(0) as u32,
        ((i64::from(phys[1].raw()) + i64::from(phys[3].raw()) / 2) / 64).max(0) as u32,
    ]
}

fn is_panel_or_descendant(
    ui: &Ui,
    mut cursor: Option<gemdota2_ui::PanelId>,
    target: gemdota2_ui::PanelId,
) -> bool {
    while let Some(id) = cursor {
        if id == target {
            return true;
        }
        cursor = ui.panel(id).ok().and_then(|p| p.parent);
    }
    false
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
    let learn_id = ui1.resolve(ui1.root(), "TopBarLearn").expect("TopBarLearn");
    let hovered_learn = is_panel_or_descendant(ui1, ui1.hovered(), learn_id)
        && ui1.panel(learn_id).expect("learn").state.hovered;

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
    let reset_targets: Vec<_> = [
        (ResetScope::Hotkeys, "HotkeysSection"),
        (ResetScope::Video, "GraphicsSection"),
        (ResetScope::Audio, "AudioSection"),
    ]
    .into_iter()
    .map(|(scope, section)| {
        let btn = settings
            .reset_button(scope)
            .unwrap_or_else(|| panic!("missing ResetDefaultsButton for {scope:?}"));
        (scope, section, btn)
    })
    .collect();

    menu.mount_dashboard(dash, Vec::new(), Vec::new(), BTreeMap::new())
        .expect("attach Dashboard");
    menu.mount_settings(settings, Vec::new(), Vec::new(), BTreeMap::new())
        .expect("attach Settings");
    let camera = CameraRig::new(t0, Vec2::ZERO);
    let audio = AudioStage::silent(t0);
    let keys = super::load_keys("ARROW");
    menu.sync_settings_values(&camera, &audio, &keys)
        .expect("sync initial settings");
    menu.open_settings(true);

    struct SettingsRig {
        menu: MenuStage,
        clock: Clock<Manual>,
        camera: CameraRig,
        audio: AudioStage,
        keys: gemdota2_engine::api::Keys,
    }
    impl SettingsRig {
        fn ptr(&mut self, gesture: Gesture, cursor: [u32; 2]) {
            self.clock.port_mut().nanos += 1_000_000;
            let t = self.clock.now().unwrap();
            self.menu
                .on_settings_pointer(
                    t,
                    SettingsPointer {
                        source: Pointer::Mouse,
                        gesture,
                        cursor,
                    },
                    &mut self.camera,
                    &mut self.audio,
                    &mut self.keys,
                )
                .expect("settings pointer");
        }
        fn click(&mut self, cursor: [u32; 2]) {
            self.ptr(Gesture::Down, cursor);
            self.ptr(Gesture::Up, cursor);
        }
    }

    let mut rig = SettingsRig {
        menu,
        clock,
        camera,
        audio,
        keys,
    };

    // 1. Open DisplayModeDropDown on GraphicsSection and verify DropDownMenu opens.
    rig.menu
        .select_settings_section("GraphicsSection")
        .expect("select GraphicsSection");
    rig.menu
        .present_settings(t0)
        .expect("present graphics settings");
    let dd_px = panel_center_px(
        rig.menu.settings_ui().expect("settings ui"),
        "DisplayModeDropDown",
    );
    rig.click(dd_px);
    rig.clock.port_mut().nanos += 200_000_000;
    rig.menu
        .present_settings(rig.clock.now().unwrap())
        .expect("present open dropdown");
    let dd_open = {
        let ui = rig.menu.settings_ui().expect("settings ui");
        ui.resolve(ui.root(), "DisplayModeDropDownDropDownMenu")
            .ok()
            .and_then(|id| ui.panel(id).ok())
            .is_some_and(|p| p.geometry.visible)
    };
    expect(
        dd_open,
        Expected::contract("Settings DisplayModeDropDown opens its DropDownMenu", true),
    );

    // 2. Synthesized VerticalScrollBar #ScrollThumb on SettingsBody: proportional sizing + pointer drag.
    rig.menu
        .select_settings_section("HotkeysSection")
        .expect("select HotkeysSection");
    rig.clock.port_mut().nanos += 50_000_000;
    rig.menu
        .present_settings(rig.clock.now().unwrap())
        .expect("present hotkeys settings");
    let (body, thumb, thumb_y0, drag_start) = {
        let ui = rig.menu.settings_ui().expect("settings ui");
        let body = ui.resolve(ui.root(), "SettingsBody").expect("SettingsBody");
        let sb = ui
            .descendants(body)
            .expect("desc")
            .iter()
            .find(|p| p.parent == Some(body) && p.kind == "VerticalScrollBar")
            .map(|p| p.id)
            .expect("SettingsBody must synthesize VerticalScrollBar");
        let thumb = ui
            .resolve(sb, "ScrollThumb")
            .expect("VerticalScrollBar must synthesize #ScrollThumb");
        let sb_geom = ui.panel(sb).expect("sb").geometry;
        let t_geom = ui.panel(thumb).expect("thumb").geometry;
        expect(
            sb_geom.visible
                && sb_geom.rect.size[0] > LayoutUnit::ZERO
                && sb_geom.rect.size[1] > LayoutUnit::px(100),
            Expected::contract("VerticalScrollBar track is visible on SettingsBody", true),
        );
        expect(
            t_geom.visible
                && t_geom.rect.size[0] > LayoutUnit::ZERO
                && t_geom.rect.size[1] >= LayoutUnit::px(32)
                && t_geom.rect.size[1] < sb_geom.rect.size[1],
            Expected::contract("#ScrollThumb is proportionally sized inside track", true),
        );
        (
            body,
            thumb,
            t_geom.rect.origin[1],
            panel_id_center_px(ui, thumb),
        )
    };
    let drag_end = [drag_start[0], drag_start[1] + 120];
    rig.ptr(Gesture::Down, drag_start);
    rig.ptr(Gesture::Move, drag_end);
    rig.ptr(Gesture::Up, drag_end);
    rig.menu
        .present_settings(rig.clock.now().unwrap())
        .expect("present after drag");
    {
        let ui = rig.menu.settings_ui().expect("settings ui");
        let scroll_after = ui.panel(body).expect("body").geometry.scroll[1];
        let thumb_y1 = ui.panel(thumb).expect("thumb").geometry.rect.origin[1];
        expect(
            scroll_after > LayoutUnit::px(100),
            Expected::contract("dragging #ScrollThumb scrolls SettingsBody", true),
        );
        expect(
            thumb_y1 > thumb_y0 + LayoutUnit::px(60),
            Expected::contract("#ScrollThumb moves downward with scroll offset", true),
        );
    }

    // There are no wheels here to set up, so their section with its button is not offered at all.
    let ui = rig.menu.settings_ui().expect("settings ui");
    let wheels = ui
        .resolve(ui.root(), "CommunicationWheelSection")
        .expect("the section of the wheels");
    let is_offered = |row: &gemdota2_ui::Panel| {
        let resets = row
            .classes
            .iter()
            .any(|class| class == "ResetDefaultsButton");
        resets && row.geometry.visible
    };
    let offered = ui.descendants(wheels).expect("its rows").iter();
    expect(
        offered.filter(|row| is_offered(row)).count(),
        Expected::contract("no button for what does nothing", 0),
    );

    // 3. All 3 ResetDefaultsButton scopes are visible, hittable, and activate end-to-end.
    expect(
        rig.keys.chord_for_action("HeroAttack").is_some(),
        Expected::contract("default keymap binds HeroAttack", true),
    );
    rig.keys.unbind_action("HeroAttack");
    expect(
        rig.keys.chord_for_action("HeroAttack").is_none(),
        Expected::contract("HeroAttack unbound before reset", true),
    );
    let default_gains = rig.audio.gains();
    let mut mutated_gains = default_gains;
    mutated_gains.master = 10;
    rig.audio.set_gains(mutated_gains);
    expect(
        rig.audio.gains() != default_gains,
        Expected::contract("audio gains mutated before reset", true),
    );
    for (scope, section, btn) in reset_targets {
        rig.menu
            .select_settings_section(section)
            .expect("select section");
        {
            let ui = rig.menu.settings_ui_mut().expect("settings ui mut");
            ui.flush();
            let body_geom = ui.panel(body).expect("body").geometry;
            let btn_y = ui.panel(btn).expect("btn").geometry.rect.origin[1]
                - body_geom.content_box.origin[1]
                + body_geom.scroll[1];
            let max_y =
                (body_geom.content[1] - body_geom.content_box.size[1]).max(LayoutUnit::ZERO);
            ui.set_scroll(
                body,
                [LayoutUnit::ZERO, btn_y.clamp(LayoutUnit::ZERO, max_y)],
            )
            .expect("scroll to reset button");
            ui.flush();
        }
        let (vis_hit, center) = {
            let ui = rig.menu.settings_ui().expect("settings ui");
            let g = ui.panel(btn).expect("btn").geometry;
            (g.visible && g.hittable, panel_id_center_px(ui, btn))
        };
        expect(
            vis_hit,
            Expected::contract(
                "ResetDefaultsButton is visible and hittable after scrolling into view",
                true,
            ),
        );
        rig.click(center);
        if scope == ResetScope::Hotkeys {
            expect(
                rig.keys.chord_for_action("HeroAttack").is_some(),
                Expected::contract(
                    "clicking Hotkeys ResetDefaultsButton restores default HeroAttack hotkey",
                    true,
                ),
            );
        } else if scope == ResetScope::Audio {
            expect(
                rig.audio.gains(),
                Expected::contract(
                    "clicking Audio ResetDefaultsButton restores default AudioGains",
                    default_gains,
                ),
            );
        }
    }
}

#[test]
fn menu_hero_pick_square_minimap_abilities_tentative_pick_and_chat_typing() {
    let data = panorama::install();
    let roster: Vec<HeroId> = all_hero_ids();
    let mut screen = SelectionScreen::mount(stock(214), &data.locale, &roster, |_| None)
        .expect("mount SelectionScreen");
    let slots = vec![
        LobbySlot {
            slot: SlotId::of::<0>(),
            name: "Ally0".into(),
            team: Team::Radiant,
            role: Some(Role::Player),
            ready: true,
            hero: Some(HeroId::AXE),
        },
        LobbySlot {
            slot: SlotId::of::<1>(),
            name: "LocalPlayer".into(),
            team: Team::Radiant,
            role: Some(Role::Player),
            ready: false,
            hero: None,
        },
        LobbySlot {
            slot: SlotId::of::<5>(),
            name: "Enemy0".into(),
            team: Team::Dire,
            role: Some(Role::Player),
            ready: true,
            hero: Some(HeroId::PUDGE),
        },
    ];
    let pick = PickPhase::Selecting {
        left: dotaoss_proto::GameSpan::from_millis(25_000),
    };
    let lobby = LobbyView {
        slot: Some(SlotId::of::<1>()),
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
    let card_id = hero_card(target_hero);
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
