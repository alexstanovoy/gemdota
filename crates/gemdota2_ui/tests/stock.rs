mod real;

use gemdota2_ui::{DocumentId, Stock, UiTime, Viewport};
use real::install;

fn mount(id: u32) -> Stock<'static> {
    install().mount(
        DocumentId::new(id).unwrap(),
        Viewport::new(1920, 1080).unwrap(),
        UiTime::ZERO,
    )
}

#[test]
fn installed_layout_index_resolves_stock_roots_and_font_metadata() {
    let data = install();
    assert_eq!(
        data.index.path("DOTAHud").unwrap(),
        "panorama/layout/hud/hud_reborn.vxml_c"
    );
    assert_eq!(
        data.index.path("DOTALobbyPlayerRow").unwrap(),
        "panorama/layout/lobby_player_row.vxml_c"
    );
    assert_eq!(
        data.index.path("PopupSettingsReborn").unwrap(),
        "panorama/layout/popups/popup_settings_reborn.vxml_c"
    );
    assert!(data.fonts.len() > 30);
    assert!(
        data.fonts
            .covers("Radiance • Привет 中文 日本語 한국어 العربية สวัสดี")
    );
    let ui = mount(9).open("DOTAAbilityDetails").unwrap();
    assert_eq!(ui.panels()[0].kind, "DOTAAbilityDetails");
}

use gemdota2_ui::{
    ActionId, LayoutUnit as U, Ratio, Rect,
    hud::{
        AbilityId, AbilitySlot, Cooldown, HeroId, HeroStats, Hud, HudFacts, ItemId, Resource,
        TopBar,
    },
};

fn axe() -> HeroStats {
    HeroStats {
        hero: HeroId::new(2).unwrap(),
        health: Resource {
            current: 840,
            maximum: 840,
            regen_tenths: 52,
        },
        mana: Resource {
            current: 327,
            maximum: 327,
            regen_tenths: 11,
        },
        level: 3,
        dead: false,
        experience: None,
        stats: Default::default(),
    }
}

#[test]
fn composed_hud_matches_build_6997_top_bar_minimap_and_axe_observation() {
    let mut hud = Hud::mount(mount(1), 6).unwrap();
    let slots = vec![AbilitySlot::default(); 4];
    let mut facts = HudFacts {
        abilities: &slots,
        hero: Some(axe()),
        gold: 1080,
        top: TopBar {
            game_seconds: Some(284),
            ..TopBar::default()
        },
        ..HudFacts::default()
    };
    hud.bind(UiTime::ZERO, &facts).unwrap();
    let ui = &hud.ui;
    let panel = |name| ui.panel(ui.resolve(ui.root(), name).unwrap()).unwrap();
    // Pixel geometry read from the 1920x1080 6997 HUD tooltip dump.
    for (id, x, y, w, h) in [
        ("lower_hud", 0, 574, 1920, 506),
        ("minimap_container", 0, 800, 1920, 280),
        ("center_block", 489, 644, 941, 436),
        ("abilities", 820, 850, 256, 180),
        ("inventory", 1135, 935, 202, 145),
        ("inventory_neutral_slot", 1340, 976, 44, 44),
        ("inventory_tpscroll_slot", 1340, 1025, 44, 44),
        ("HealthManaContainer", 712, 1020, 412, 52),
    ] {
        let rect = panel(id).geometry.rect;
        assert_eq!(
            [rect.origin[0], rect.origin[1], rect.size[0], rect.size[1]].map(|v| v.raw() / 64),
            [x, y, w, h],
            "{id}"
        );
    }
    for (id, text) in [
        ("HealthLabel", "840 / 840"),
        ("ManaLabel", "327 / 327"),
        ("HealthRegenLabel", "+5.2"),
        ("ManaRegenLabel", "+1.1"),
        ("LevelLabel", "3"),
        ("GoldLabel", "1080"),
        ("GameTime", "4:44"),
        ("TopBarRadiantScore", "0"),
        ("TopBarDireScore", "0"),
    ] {
        assert_eq!(panel(id).text.as_deref(), Some(text), "{id}");
        assert!(panel(id).geometry.visible, "{id}");
    }
    assert_eq!(panel("topbar").geometry.rect, Rect::px(140, 0, 1640, 200));
    assert_eq!(panel("TimeOfDayBG").geometry.rect, Rect::px(915, 0, 90, 46));
    assert_eq!(
        panel("minimap_block").geometry.rect,
        Rect::px(0, 836, 244, 244)
    );
    assert_eq!(panel("inventory").geometry.rect.size, [202, 145].map(U::px));
    assert_eq!(
        panel("inventory_neutral_slot").geometry.rect.size,
        [44, 44].map(U::px)
    );
    facts.flipped = true;
    assert_eq!(
        hud.ui.panel(hud.minimap()).unwrap().geometry.rect,
        Rect::px(-8, 828, 260, 260)
    );
    hud.bind(UiTime::ZERO, &facts).unwrap();
    assert_eq!(
        hud.ui.panel(hud.minimap_frame()).unwrap().geometry.bounds(),
        Rect::px(1676, 836, 244, 244)
    );
}

#[test]
fn disclosed_cooldowns_charges_and_stats_update_their_own_stock_slots() {
    let mut hud = Hud::mount(mount(2), 5).unwrap();
    let slots = vec![
        AbilitySlot {
            content: AbilityId::new(1),
            mana_cost: 90,
            charges: Some(2),
            enabled: true,
            learned: true,
            action: Some(ActionId::new(1, 9)),
            cooldown: Some(Cooldown {
                remaining_micros: 3_500_000,
                duration_micros: 7_000_000
            }),
            ..AbilitySlot::default()
        };
        4
    ];
    let mut input = HudFacts {
        hero: Some(axe()),
        abilities: &slots,
        ..HudFacts::default()
    };
    input.inventory.items[0].content = ItemId::new(2);
    input.inventory.items[0].charges = Some(3);
    input.inventory.neutral.content = ItemId::new(5);
    input.inventory.neutral.charges = Some(4);
    input.top.dire[0].respawn_seconds = Some(19);
    input.top.radiant_score = 8;
    hud.bind(UiTime::ZERO, &input).unwrap();
    // RespawnTimer opacity transition is 0.2s in the top bar sheet.
    hud.ui.present(UiTime::from_micros(200_000)).unwrap();
    let ui = &hud.ui;
    let within = |name, part| {
        ui.panel(
            ui.resolve(ui.resolve(ui.root(), name).unwrap(), part)
                .unwrap(),
        )
        .unwrap()
    };
    for (id, label, value) in [
        ("Ability0", "ManaCost", "90"),
        ("Ability0", "CooldownTimer", "4"),
        ("inventory_slot_0", "ItemCharges", "3"),
        ("inventory_neutral_slot_container", "neutralCharges", "4"),
        ("DirePlayer0", "RespawnTimerLabel", "19"),
    ] {
        let p = within(id, label);
        assert_eq!(p.text.as_deref(), Some(value), "{id}.{label}");
        assert!(p.geometry.visible, "{id}.{label}");
    }
    assert_eq!(
        within("Ability0", "CooldownOverlay").value,
        Ratio::fraction(1, 2)
    );
    assert_eq!(
        within("Ability0", "AbilityButton").action,
        Some(ActionId::new(1, 9))
    );
    assert_eq!(
        ui.panel(ui.resolve(ui.root(), "TopBarRadiantScore").unwrap())
            .unwrap()
            .text
            .as_deref(),
        Some("8")
    );
    let mut cleared = input.clone();
    let update = AbilitySlot {
        cooldown: None,
        charges: None,
        ..slots[0].clone()
    };
    let mut next = slots.clone();
    next[0] = update;
    cleared.abilities = &next;
    hud.bind(UiTime::from_micros(230_000), &cleared).unwrap();
    let ui = &hud.ui;
    let first = ui.resolve(ui.root(), "Ability0").unwrap();
    assert!(
        !ui.panel(ui.resolve(first, "Cooldown").unwrap())
            .unwrap()
            .geometry
            .visible
    );
    assert!(
        !ui.panel(ui.resolve(first, "AbilityCharges").unwrap())
            .unwrap()
            .geometry
            .visible
    );
}
