use crate::real::install;
use gemdota_ui::{DocumentId, Stock, UiTime, Viewport};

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

use gemdota_ui::{
    ActionId, LayoutUnit as U, Ratio, Rect,
    hud::{
        AbilityId, AbilitySlot, Cooldown, HeroId, HeroStats, Hud, HudFacts, ItemId, Resource,
        TopBar,
    },
};

/// The panel that is around the icon of the innate.
fn innate_display(hud: &Hud) -> gemdota_ui::PanelId {
    let mut panel = hud.ui.panel(hud.innate_icon().unwrap()).unwrap();
    while panel.kind != "DOTAInnateDisplay" {
        let around = panel.parent.expect("a DOTAInnateDisplay around the icon");
        panel = hud.ui.panel(around).unwrap();
    }
    panel.id
}

fn axe() -> HeroStats {
    HeroStats {
        hero: HeroId::new(2).unwrap(),
        health: Some(Resource {
            current: 840,
            maximum: 840,
            regen_tenths: 52,
        }),
        mana: Some(Resource {
            current: 327,
            maximum: 327,
            regen_tenths: 11,
        }),
        barriers: Default::default(),
        level: 3,
        dead: false,
        experience: None,
        lifetime: None,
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
    let panel = |name| {
        let parent = match name {
            "LevelLabel" => ui.resolve(ui.root(), "xp").unwrap(),
            "HealthRegenLabel" | "ManaRegenLabel" => {
                ui.resolve(ui.root(), "HealthManaContainer").unwrap()
            }
            _ => ui.root(),
        };
        ui.panel(ui.resolve(parent, name).unwrap()).unwrap()
    };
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

#[test]
fn shop_search_uses_installed_alias_and_preserves_purchase_revision() {
    use gemdota_ui::{
        PlayerText,
        hud::{Offer, Product, ShopTab, ShopView},
    };
    let locale = &install().locale;
    let category = locale.token("DOTA_SHOP_CATEGORY_CONSUMABLES").unwrap();
    let products = ["item_sheepstick", "item_black_king_bar"]
        .into_iter()
        .enumerate()
        .map(|(i, key)| {
            Product::from_key(
                locale,
                ItemId::new(i as u32 + 1).unwrap(),
                key,
                category.clone(),
                ShopTab::Upgrades,
                None,
            )
            .unwrap()
        })
        .collect::<Vec<_>>();
    let mut hud = Hud::with_shop(mount(4), 4, &products).unwrap();
    let offers = products
        .iter()
        .map(|p| Offer {
            item: p.id,
            cost: 1250,
            stock: Some(3),
            owned: false,
            can_purchase: true,
            secret_shop: false,
            at_other_shop: false,
            action: ActionId::new(p.id.get(), 82),
        })
        .collect::<Vec<_>>();
    let mut facts = HudFacts {
        shop: ShopView {
            open: true,
            tab: ShopTab::Upgrades,
            query: Some(PlayerText::new("HEX").unwrap()),
            offers: &offers,
            ..ShopView::default()
        },
        ..HudFacts::default()
    };
    hud.bind(UiTime::ZERO, &facts).unwrap();
    hud.ui.present(UiTime::from_micros(250_000)).unwrap();
    let ui = &hud.ui;
    let shop = ui.resolve(ui.root(), "shop").unwrap();
    assert!(
        !ui.panel(ui.resolve(shop, "GuideFlyout").unwrap())
            .unwrap()
            .geometry
            .visible
    );
    assert!(
        !ui.panel(ui.resolve(shop, "BuybackProtection").unwrap())
            .unwrap()
            .geometry
            .visible
    );
    let results = ui.resolve(shop, "SearchResults").unwrap();
    let a = ui.resolve(results, "Result0").unwrap();
    let b = ui.resolve(results, "Result1").unwrap();
    assert!(ui.panel(a).unwrap().geometry.visible);
    assert!(!ui.panel(b).unwrap().geometry.visible);
    let label = |id| ui.panel(ui.resolve(a, id).unwrap()).unwrap();
    assert_eq!(label("ItemName").text.as_deref(), Some("SCYTHE OF VYSE"));
    assert_eq!(label("ItemCost").text.as_deref(), Some("1250"));
    assert_eq!(label("ShopItem").action, Some(ActionId::new(1, 82)));
    facts.shop.query = None;
    hud.bind(UiTime::from_micros(300_000), &facts).unwrap();
    hud.ui.present(UiTime::from_micros(550_000)).unwrap();
    let ui = &hud.ui;
    assert!(
        ui.panel(ui.resolve(shop, "Product0").unwrap())
            .unwrap()
            .geometry
            .visible
    );
    assert!(!ui.panel(a).unwrap().geometry.visible);
}

#[test]
fn kill_feed_uses_declared_lifetime_and_never_reveals_a_missing_killer() {
    use gemdota_ui::{
        PlayerText, UiText,
        hud::{Kill, Participant, Side},
    };
    let at = UiTime::from_micros;
    let participant = |s| Participant {
        seat: None,
        team_prefix: None,
        name: UiText::Player(PlayerText::new(s).unwrap()),
        icon: None,
    };
    let mut hud = Hud::mount(mount(5), 4).unwrap();
    let feed = [
        Kill {
            hero: true,
            at: at(420_000),
            killer: Some(participant("<p>")),
            victim: participant("B"),
            bounty: Some(203),
            side: Side::Ally,
            streak: None,
        },
        Kill {
            hero: true,
            at: at(920_000),
            killer: None,
            victim: participant("C"),
            bounty: None,
            side: Side::Enemy,
            streak: None,
        },
    ];
    let facts = HudFacts {
        kills: &feed,
        ..HudFacts::default()
    };
    hud.bind(at(920_000), &facts).unwrap();
    hud.bind(at(1_420_000), &facts).unwrap();
    let row = hud.ui.resolve(hud.ui.root(), "Kill0").unwrap();
    let label =
        |ui: &gemdota_ui::Ui, id| ui.panel(ui.resolve(row, id).unwrap()).unwrap().text.clone();
    assert_eq!(label(&hud.ui, "Killer").as_deref(), Some("<p>"));
    assert_eq!(label(&hud.ui, "Bounty").as_deref(), Some("203"));
    assert!(hud.ui.panel(row).unwrap().geometry.visible);
    assert_eq!(hud.next_kill_expiry(), Some(at(10_420_000)));
    hud.bind(at(10_420_000), &facts).unwrap();
    assert_eq!(label(&hud.ui, "Killer"), None);
    assert_eq!(label(&hud.ui, "Victim").as_deref(), Some("C"));
    assert_eq!(label(&hud.ui, "Bounty"), None);
    hud.bind(at(10_920_000), &facts).unwrap();
    assert_eq!(hud.next_kill_expiry(), None);
    assert!(!hud.ui.panel(row).unwrap().geometry.visible);
}

#[test]
fn killfeed_toast_layout_spacing_player_slot_colors_and_slash_mask() {
    use gemdota_ui::{
        Image, PlayerText, TextureId, UiText,
        draw::{OffscreenSource, Source},
        hud::{Kill, Participant, Side},
    };
    const HERO_SLOT_COLORS: [[u8; 4]; 10] = [
        [0x33, 0x75, 0xff, 0xff],
        [0x66, 0xff, 0xbf, 0xff],
        [0xbf, 0x00, 0xbf, 0xff],
        [0xf3, 0xf0, 0x0b, 0xff],
        [0xff, 0x6b, 0x00, 0xff],
        [0xfe, 0x86, 0xc2, 0xff],
        [0xa1, 0xb4, 0x47, 0xff],
        [0x65, 0xd9, 0xf7, 0xff],
        [0x00, 0x83, 0x21, 0xff],
        [0xa4, 0x69, 0x00, 0xff],
    ];
    let end = |r: Rect, axis: usize| r.origin[axis] + r.size[axis];
    let at = UiTime::from_micros;
    let mut hud = Hud::mount(mount(5), 4).unwrap();
    let icon = Image::loaded(TextureId::new(1).unwrap(), [32, 32]).unwrap();
    let radiant_tok = hud.ui.token("DOTA_GoodGuysShort").unwrap();
    let dire_tok = hud.ui.token("DOTA_BadGuysShort").unwrap();
    let tower_tok = hud
        .ui
        .token("dota_page_match_details_kill_info_tower")
        .unwrap();
    let courier_tok = hud.ui.token("DOTA_Glossary_Items_Courier").unwrap();
    let streak_tok = hud.ui.token("TE_MK_DOUBLE_KILL").unwrap();

    // Verify all 10 stock `.PlayerSlot0..9` hero text colors resolve to `HeroSlot0..9Color`.
    let slot_kills: Vec<Kill> = (0..5)
        .map(|i| Kill {
            hero: true,
            at: at(100_000 + i as u64 * 10_000),
            killer: Some(Participant {
                seat: Some(i),
                team_prefix: None,
                name: UiText::Player(PlayerText::new(&format!("Rad{i}")).unwrap()),
                icon: Some(icon.clone()),
            }),
            victim: Participant {
                seat: Some(5 + i),
                team_prefix: None,
                name: UiText::Player(PlayerText::new(&format!("Dire{i}")).unwrap()),
                icon: Some(icon.clone()),
            },
            bounty: Some(250),
            side: Side::Ally,
            streak: None,
        })
        .collect();
    let slot_facts = HudFacts {
        kills: &slot_kills,
        ..HudFacts::default()
    };
    hud.bind(at(200_000), &slot_facts).unwrap();
    hud.bind(at(1_000_000), &slot_facts).unwrap();
    let dl_slots = hud.ui.draw_list();
    for i in 0..5 {
        let row = hud.ui.resolve(hud.ui.root(), &format!("Kill{i}")).unwrap();
        let killer = hud.ui.resolve(row, "Killer").unwrap();
        let victim = hud.ui.resolve(row, "Victim").unwrap();
        assert_eq!(
            hud.ui.panel(killer).unwrap().style.text.color,
            HERO_SLOT_COLORS[i],
            "PlayerSlot{i} killer color must match HeroSlot{i}Color"
        );
        assert_eq!(
            hud.ui.panel(victim).unwrap().style.text.color,
            HERO_SLOT_COLORS[5 + i],
            "PlayerSlot{} victim color must match HeroSlot{}Color",
            5 + i,
            5 + i
        );
        let k_text = dl_slots.text().iter().find(|t| t.panel == killer).unwrap();
        let v_text = dl_slots.text().iter().find(|t| t.panel == victim).unwrap();
        assert_eq!(k_text.color, HERO_SLOT_COLORS[i]);
        assert_eq!(v_text.color, HERO_SLOT_COLORS[5 + i]);
    }

    // Verify spacing, full-height KillIcon, collapsed empty Bounty, SlashContainer masked layer,
    // and left-above-minimap positioning on a hero+streak kill and a team-prefix tower/courier kill.
    let mut hud = Hud::mount(mount(6), 4).unwrap();
    let feed = [
        Kill {
            hero: true,
            at: at(500_000),
            killer: Some(Participant {
                seat: Some(0),
                team_prefix: None,
                name: UiText::Player(PlayerText::new("RadiantHero").unwrap()),
                icon: Some(icon.clone()),
            }),
            victim: Participant {
                seat: Some(5),
                team_prefix: None,
                name: UiText::Player(PlayerText::new("DireHero").unwrap()),
                icon: Some(icon.clone()),
            },
            bounty: Some(250),
            side: Side::Ally,
            streak: Some(streak_tok),
        },
        Kill {
            hero: false,
            at: at(600_000),
            killer: Some(Participant {
                seat: None,
                team_prefix: Some(radiant_tok),
                name: UiText::Token(tower_tok),
                icon: None,
            }),
            victim: Participant {
                seat: None,
                team_prefix: Some(dire_tok),
                name: UiText::Token(courier_tok),
                icon: None,
            },
            bounty: None,
            side: Side::Enemy,
            streak: None,
        },
    ];
    let facts = HudFacts {
        kills: &feed,
        ..HudFacts::default()
    };
    hud.bind(at(600_000), &facts).unwrap();
    hud.bind(at(1_500_000), &facts).unwrap();

    let mm = hud
        .ui
        .panel(hud.ui.resolve(hud.ui.root(), "minimap_block").unwrap())
        .unwrap()
        .geometry
        .bounds();
    let kill0 = hud.ui.resolve(hud.ui.root(), "Kill0").unwrap();
    let kill1 = hud.ui.resolve(hud.ui.root(), "Kill1").unwrap();
    let b0 = hud.ui.panel(kill0).unwrap().geometry.bounds();
    let b1 = hud.ui.panel(kill1).unwrap().geometry.bounds();
    // Left-aligned above the minimap, oldest above newest.
    assert_eq!(b0.origin[0], U::ZERO);
    assert_eq!(b1.origin[0], U::ZERO);
    assert!(end(b0, 1) < b1.origin[1], "Kill0 must stack above Kill1");
    assert!(
        end(b1, 1) < mm.origin[1],
        "killfeed toasts must sit cleanly above the minimap"
    );

    let bounds = |row, id| {
        hud.ui
            .panel(hud.ui.resolve(row, id).unwrap())
            .unwrap()
            .geometry
            .bounds()
    };
    // Kill0: distinct gaps between Killer -> KillerStreak -> KillIcon -> VictimIcon -> Victim -> Bounty -> GoldIcon.
    let k0_label = bounds(kill0, "EventLabel");
    let k0_killer = bounds(kill0, "Killer");
    let k0_streak = bounds(kill0, "KillerStreak");
    let k0_sword = bounds(kill0, "KillIcon");
    let k0_vicon = bounds(kill0, "VictimIcon");
    let k0_victim = bounds(kill0, "Victim");
    let k0_bounty = bounds(kill0, "Bounty");
    let k0_gold = bounds(kill0, "GoldIcon");
    assert!(
        k0_streak.origin[0] >= end(k0_killer, 0) + U::px(4),
        "Killer and KillerStreak must be separated by word space"
    );
    assert!(
        k0_sword.origin[0] >= end(k0_streak, 0) + U::px(4),
        "KillerStreak and KillIcon must not touch"
    );
    assert!(
        k0_vicon.origin[0] >= end(k0_sword, 0) + U::px(4),
        "KillIcon and VictimIcon must not touch"
    );
    assert!(
        k0_victim.origin[0] >= end(k0_vicon, 0) + U::px(3),
        "VictimIcon and Victim must have margin"
    );
    assert!(
        k0_bounty.origin[0] >= end(k0_victim, 0) + U::px(4),
        "Victim and Bounty must be separated"
    );
    assert!(
        k0_gold.origin[0] >= end(k0_bounty, 0) + U::px(2),
        "Bounty and GoldIcon must be separated"
    );
    // KillIcon spans full 30px height of EventLabel edge-to-edge.
    assert_eq!(k0_sword.origin[1], k0_label.origin[1]);
    assert_eq!(end(k0_sword, 1), end(k0_label, 1));

    // Kill1: team prefixes separated from entity names, and empty Bounty collapsed.
    let k1_kteam = bounds(kill1, "KillerTeam");
    let k1_killer = bounds(kill1, "Killer");
    let k1_vteam = bounds(kill1, "VictimTeam");
    let k1_victim = bounds(kill1, "Victim");
    assert!(
        k1_killer.origin[0] >= end(k1_kteam, 0) + U::px(4),
        "KillerTeam and Killer must have word space"
    );
    assert!(
        k1_victim.origin[0] >= end(k1_vteam, 0) + U::px(4),
        "VictimTeam and Victim must have word space"
    );
    assert!(
        !hud.ui
            .panel(hud.ui.resolve(kill1, "Bounty").unwrap())
            .unwrap()
            .geometry
            .visible,
        "Bounty must collapse when absent"
    );

    // SlashContainer composites rotated TeamColorBar as an unblurred masked layer so the slant
    // mask stays axis-aligned instead of rotating with TeamColorBar.
    let slash0 = hud.ui.resolve(kill0, "SlashContainer").unwrap();
    let dl = hud.ui.draw_list();
    let slash_quad = dl
        .quads()
        .iter()
        .find(|q| q.panel == slash0)
        .expect("SlashContainer quad");
    assert!(
        matches!(
            slash_quad.source,
            Source::Offscreen(OffscreenSource::LayerBlur { .. })
        ),
        "SlashContainer with rotated TeamColorBar must composite via unblurred masked layer"
    );
    let mask = slash_quad
        .opacity_mask
        .as_ref()
        .expect("SlashContainer slant mask");
    assert_eq!(mask.uv_q16, [0, 0, 65536, 65536]);
    let layer = dl
        .blur_layers()
        .iter()
        .find(|l| l.panel == slash0)
        .expect("SlashContainer blur layer");
    assert_eq!(layer.sigma_q6, 0);

    // Flipped HUD moves killfeed to the right and swaps to the right slant mask.
    let flipped = HudFacts {
        flipped: true,
        ..facts
    };
    hud.bind(at(1_600_000), &flipped).unwrap();
    let b0_flip = hud.ui.panel(kill0).unwrap().geometry.bounds();
    assert!(
        b0_flip.origin[0] > U::px(1000),
        "flipped HUD must right-align killfeed toasts"
    );
}

#[test]
fn each_kill_is_heard_once_as_it_arrives_whatever_row_shows_it() {
    use gemdota_ui::{
        Cue, PlayerText, UiText,
        hud::{Kill, Participant, Side},
    };
    let second = |n: u64| UiTime::from_micros(n * 1_000_000);
    let kill = |at, side| Kill {
        hero: true,
        at: second(at),
        killer: None,
        victim: Participant {
            seat: None,
            team_prefix: None,
            name: UiText::Player(PlayerText::new("B").unwrap()),
            icon: None,
        },
        bounty: None,
        side,
        streak: None,
    };
    // The first leaves its row to the second. The fourth finds the feed empty again.
    let kills = [
        kill(1, Side::Enemy),
        kill(3, Side::Ally),
        kill(5, Side::Ally),
        kill(40, Side::Enemy),
    ];
    let mut hud = Hud::mount(mount(5), 4).unwrap();
    let mut heard = Vec::new();
    for now in 0..60 {
        let told = kills.iter().take_while(|kill| kill.at <= second(now));
        let facts = HudFacts {
            kills: &kills[..told.count()],
            ..HudFacts::default()
        };
        hud.bind(second(now), &facts).unwrap();
        let cues = hud.ui.drain_cues();
        heard.extend(cues.map(|Cue(name)| (now, name.trim_matches('"').to_owned())));
    }
    let (kill, death) = ("notification.teammate.kill", "notification.teammate.death");
    let expected = [(1, death), (3, kill), (5, kill), (40, death)];
    assert_eq!(heard, expected.map(|(at, name)| (at, name.to_owned())));
}

#[test]
fn a_tower_falls_in_the_feed_without_the_chime_of_a_kill() {
    use gemdota_ui::{
        PlayerText, UiText,
        hud::{Kill, Participant, Side},
    };
    let at = UiTime::from_micros(1_000_000);
    let kill = Kill {
        hero: false,
        at,
        killer: None,
        victim: Participant {
            seat: None,
            team_prefix: None,
            name: UiText::Player(PlayerText::new("Tower").unwrap()),
            icon: None,
        },
        bounty: Some(175),
        side: Side::Ally,
        streak: None,
    };
    let facts = HudFacts {
        kills: std::slice::from_ref(&kill),
        ..HudFacts::default()
    };
    let mut hud = Hud::mount(mount(5), 4).unwrap();
    hud.bind(UiTime::ZERO, &HudFacts::default()).unwrap();
    hud.bind(at, &facts).unwrap();
    // The row fades in.
    hud.bind(UiTime::from_micros(1_500_000), &facts).unwrap();
    let row = hud.ui.resolve(hud.ui.root(), "Kill0").unwrap();
    assert!(hud.ui.panel(row).unwrap().geometry.visible);
    assert_eq!(hud.ui.drain_cues().count(), 0);
}

#[test]
fn the_shop_is_heard_opening_and_closing_but_not_when_it_was_never_open() {
    use gemdota_ui::{Cue, hud::ShopView};
    let mut hud = Hud::mount(mount(5), 4).unwrap();
    let mut step = |tenth: u64, open| {
        let shop = ShopView {
            open,
            ..ShopView::default()
        };
        let facts = HudFacts {
            shop,
            ..HudFacts::default()
        };
        let at = UiTime::from_micros(tenth * 100_000);
        hud.bind(at, &facts).unwrap();
        hud.ui.present(at).unwrap();
        let cues = hud.ui.drain_cues();
        cues.map(|Cue(name)| name.trim_matches('"').to_owned())
            .collect::<Vec<_>>()
    };
    assert_eq!(step(0, false), [""; 0], "mounted closed");
    assert_eq!(step(1, false), [""; 0]);
    assert_eq!(step(2, true), ["Shop.PanelUp"]);
    assert_eq!(step(9, true), [""; 0]);
    assert_eq!(step(10, false), ["Shop.PanelDown"]);
    assert_eq!(step(20, false), [""; 0]);
    assert_eq!(step(21, true), ["Shop.PanelUp"]);
}

#[test]
fn a_kill_from_before_the_viewer_came_is_listed_in_silence() {
    use gemdota_ui::{
        PlayerText, UiText,
        hud::{Kill, Participant, Side},
    };
    let kill = Kill {
        hero: true,
        at: UiTime::from_micros(1_000_000),
        killer: None,
        victim: Participant {
            seat: None,
            team_prefix: None,
            name: UiText::Player(PlayerText::new("B").unwrap()),
            icon: None,
        },
        bounty: None,
        side: Side::Enemy,
        streak: None,
    };
    let facts = HudFacts {
        kills: std::slice::from_ref(&kill),
        ..HudFacts::default()
    };
    let mut hud = Hud::mount(mount(5), 4).unwrap();
    for micros in [6_000_000, 6_500_000] {
        hud.bind(UiTime::from_micros(micros), &facts).unwrap();
    }
    let row = hud.ui.resolve(hud.ui.root(), "Kill0").unwrap();
    assert!(hud.ui.panel(row).unwrap().geometry.visible);
    assert_eq!(hud.ui.drain_cues().count(), 0);
}

#[test]
fn dashboard_mounts_five_custom_panorama_pages_with_zero_play_slideout() {
    use gemdota_ui::{
        PlayerText, Pointer, PointerEvent, UiText,
        menu::{
            ActiveMatchDock, Attribute, Dashboard, DashboardState, Hero, LadderFilter, LadderRow,
            Lobby, LobbyRow, MenuAction, MenuPage, QueueCard, RecordingRow, Seat,
        },
    };
    let at = UiTime::from_micros;
    let roster = [("axe", Attribute::Strength), ("pudge", Attribute::Strength)]
        .into_iter()
        .enumerate()
        .map(|(i, (key, attribute))| Hero {
            id: gemdota_ui::hud::HeroId::new(1 + i as u32).unwrap(),
            attribute,
            name: install()
                .locale
                .token(&format!("npc_dota_hero_{key}:n"))
                .unwrap(),
            portrait: None,
            stats: None,
        })
        .collect::<Vec<_>>();
    let mut screen = Dashboard::mount_with_heroes(mount(6), 4, &roster).unwrap();
    let ui = &screen.ui;
    let panel = |name| ui.panel(ui.resolve(ui.root(), name).unwrap()).unwrap();

    // Persistent shell geometry + 4 queue cards directly on Home.
    assert_eq!(
        panel("DashboardCenter").geometry.rect,
        Rect::px(0, 0, 1920, 1080)
    );
    assert_eq!(
        panel("DashboardPages").geometry.rect,
        Rect::px(0, 0, 1920, 1080)
    );
    assert!(
        ui.panel(ui.root())
            .unwrap()
            .classes
            .iter()
            .any(|c| c == "HighResTopBar"),
        "DOTADashboard root must carry stock HighResTopBar class"
    );
    assert!(
        panel("TopBarBackground")
            .classes
            .iter()
            .any(|c| c == "TopBarHome"),
        "TopBarBackground must carry TopBarHome on initial Home page"
    );
    for id in [
        "QueuePage",
        "solo_mid_unranked",
        "all_pick_unranked",
        "solo_mid",
        "all_pick",
        "QueueAction0",
        "QueueAction1",
        "QueueAction2",
        "QueueAction3",
        "TopBarHome",
        "TopBarHeroes",
        "TopBarCollection",
        "TopBarLearn",
        "DOTASettingsRebornButton",
        "DOTAQuitButton",
        "TopBarDefaultBackground",
        "FriendlistBottom",
    ] {
        let p = panel(id);
        assert!(
            p.geometry.visible
                && p.geometry.rect.size[0] > U::ZERO
                && p.geometry.rect.size[1] > U::ZERO,
            "expected visible non-zero Home panel {id}: {:?}",
            p.geometry.rect
        );
    }
    let dock_header = ui
        .panel(ui.resolve(panel("FriendlistBottom").id, "Header").unwrap())
        .unwrap();
    assert!(
        dock_header.geometry.visible
            && dock_header.geometry.rect.size[0] > U::ZERO
            && dock_header.geometry.rect.size[1] > U::ZERO,
        "expected visible non-zero FriendlistBottom Header: {:?}",
        dock_header.geometry.rect
    );
    // The dock has the name alone beside the avatar, in the middle of it.
    let in_dock = |kind| {
        let mut parts = ui.descendants(dock_header.id).unwrap().iter();
        parts.find(|part| part.kind == kind).unwrap().geometry.rect
    };
    let [avatar, name] = ["DOTAAvatarImage", "DOTAUserName"].map(in_dock);
    let middle = |rect: Rect| rect.origin[1].raw() + rect.size[1].raw() / 2;
    assert_eq!(
        name.origin[0] - avatar.origin[0] - avatar.size[0],
        U::px(16)
    );
    assert!(middle(name).abs_diff(middle(avatar)) <= 64);
    let within = ui.descendants(dock_header.id).unwrap().iter();
    let texts = within.filter(|panel| panel.geometry.visible && panel.text.is_some());
    assert_eq!(texts.count(), 1, "nothing is written but the name");
    // Stock TopBar tabs keep 164px CSS width and custom relabeled text (HEROES / LOBBIES / LADDER), and
    // the menu's own tab of the replays is as wide (WATCH).
    for (id, expected_label) in [
        ("TopBarHeroes", "HEROES"),
        ("TopBarCollection", "LOBBIES"),
        ("TopBarLearn", "LADDER"),
        ("TopBarReplays", "WATCH"),
    ] {
        let tab = panel(id);
        assert_eq!(
            tab.geometry.rect.size[0],
            U::px(164),
            "stock tab {id} must keep 164px width from dashboard.vcss"
        );
        let label = ui
            .descendants(tab.id)
            .unwrap()
            .iter()
            .find(|p| p.kind == "Label")
            .expect("tab label");
        assert!(
            label
                .text
                .as_deref()
                .is_some_and(|t| t.eq_ignore_ascii_case(expected_label)),
            "stock tab {id} expected label {expected_label:?}, got {:?}",
            label.text
        );
    }
    // Right-side TopBarDefaultBackground must be clipped to Exit-slot width (77px) + stock opacity-mask.
    let exit_bg = panel("TopBarDefaultBackground");
    assert_eq!(exit_bg.geometry.rect.size[0], U::px(77));
    assert!(
        exit_bg.style.opacity_mask.is_some(),
        "TopBarDefaultBackground must carry stock Exit-slot opacity-mask"
    );
    // The way back to the last match holds its place in the row of the gear, unseen and out of reach.
    let last_match = panel("LeftTopBarPostGame");
    assert_eq!(
        last_match.geometry.rect.size,
        [U::px(60), U::from_raw(121 * 32)]
    );
    assert_eq!(last_match.style.opacity, Ratio::ZERO);
    assert!(!last_match.geometry.hittable);
    // ActiveMatchDock must be collapsed when idle.
    assert!(
        !panel("ActiveMatchDock").geometry.visible,
        "ActiveMatchDock must be collapsed when no match is active"
    );
    // Strict G34 + NO PlaySlideOut: Valve side Play drawer and out-of-scope tabs must all be absent.
    for forbidden in [
        "Play",
        "PlaySlideOut",
        "PlayButton",
        "TopBarWatch",
        "TopBarMods",
        "TopBarArcade",
        "TopBarArmory",
        "TopBarPlus",
        "TopBarViolators",
        "TopBarDescendingContent",
        "DOTASettingsButton",
        "DOTASettingsViolator",
        "TopBarArmoryBackground",
        "TopBarPlusBackground",
        "TopBarArmoryHover",
        "TopBarNotificationsHover",
        "TopBarPlusHover",
        "ShardsButton",
        "RankedSection",
    ] {
        assert!(
            ui.resolve(ui.root(), forbidden).is_err(),
            "out-of-scope / side-drawer panel {forbidden} must not be mounted"
        );
    }
    // Verify TopBarMainNav contains strictly the 4 stock tabs (Home crest, HEROES, LOBBIES, LADDER) and
    // that of the replays.
    let nav_id = ui.resolve(ui.root(), "TopBarMainNav").unwrap();
    let nav_children: Vec<&str> = ui
        .descendants(nav_id)
        .unwrap()
        .iter()
        .filter(|p| p.parent == Some(nav_id))
        .filter_map(|p| p.name.as_deref())
        .collect();
    assert_eq!(
        nav_children,
        [
            "TopBarHome",
            "TopBarHeroes",
            "TopBarCollection",
            "TopBarLearn",
            "TopBarReplays"
        ]
    );

    // Web capability hides DOTAQuitButton and its Exit backer; PopupBackgroundBlur toggles cleanly on root.
    screen.set_can_quit(false).unwrap();
    screen.ui.flush();
    assert!(
        !screen
            .ui
            .panel(
                screen
                    .ui
                    .resolve(screen.ui.root(), "DOTAQuitButton")
                    .unwrap()
            )
            .unwrap()
            .geometry
            .visible
    );
    assert!(
        !screen
            .ui
            .panel(
                screen
                    .ui
                    .resolve(screen.ui.root(), "TopBarDefaultBackground")
                    .unwrap()
            )
            .unwrap()
            .geometry
            .visible
    );
    screen.set_can_quit(true).unwrap();
    screen.set_popup_blur(true).unwrap();
    screen.ui.flush();
    assert!(
        screen
            .ui
            .panel(screen.ui.root())
            .unwrap()
            .classes
            .iter()
            .any(|c| c == "PopupBackgroundBlur")
    );
    screen.set_popup_blur(false).unwrap();
    screen.ui.flush();

    // Click QueueAction0 (`solo_mid_unranked` FIND MATCH) -> emits FindOrCancel(SoloMidUnranked).
    let btn_rect = screen
        .ui
        .panel(screen.ui.resolve(screen.ui.root(), "QueueAction0").unwrap())
        .unwrap()
        .geometry
        .bounds();
    let click_pt = [
        btn_rect.origin[0] + U::from_raw(btn_rect.size[0].raw() / 2),
        btn_rect.origin[1] + U::from_raw(btn_rect.size[1].raw() / 2),
    ];
    screen
        .ui
        .pointer(at(1), Pointer::Mouse, PointerEvent::Down(click_pt))
        .unwrap();
    let hit = screen
        .ui
        .pointer(at(2), Pointer::Mouse, PointerEvent::Up(click_pt))
        .unwrap()
        .activate
        .unwrap();
    assert_eq!(
        screen.action(hit),
        Some(MenuAction::FindOrCancel(QueueCard::SoloMidUnranked))
    );

    // Verify all 5 pages bind cleanly (Heroes showcase, Lobbies 10-seat room, Profile recordings, Ladder).
    let base_state = |page| DashboardState {
        page,
        can_back: true,
        can_forward: false,
        player_name: PlayerText::new("Alex").unwrap(),
        searching: Some((QueueCard::SoloMidUnranked, 12)),
        allow_bots: [true, false, true, true],
        active_match: ActiveMatchDock::Running,
        ladder_filter: LadderFilter::Humans,
        ..DashboardState::default()
    };

    // Home searching + who may play + running active match dock.
    let mut s_home = base_state(MenuPage::Home);
    screen.bind(at(10), &s_home, 1).unwrap();
    for (card, allows_bots) in [("QueueAllowBots0", true), ("QueueAllowBots1", false)] {
        let toggle = screen.ui.resolve(screen.ui.root(), card).unwrap();
        let toggle = screen.ui.panel(toggle).unwrap();
        assert!(toggle.geometry.visible);
        assert_eq!(toggle.state.selected, allows_bots);
    }
    assert!(
        screen
            .ui
            .panel(
                screen
                    .ui
                    .resolve(screen.ui.root(), "ReturnToGameButton")
                    .unwrap()
            )
            .unwrap()
            .geometry
            .visible
    );
    assert_eq!(
        screen
            .ui
            .panel(
                screen
                    .ui
                    .resolve(screen.ui.root(), "QueueElapsed0")
                    .unwrap()
            )
            .unwrap()
            .text
            .as_deref(),
        Some("0:12")
    );

    // Heroes grid & showcase + TopBarBackground active page highlight classes across all 5 pages.
    let bg_classes = |s: &Dashboard| -> Vec<String> {
        let bg = s.ui.resolve(s.ui.root(), "TopBarBackground").unwrap();
        s.ui.panel(bg).unwrap().classes.clone()
    };
    s_home.page = MenuPage::Hero;
    s_home.selected_hero = Some(0);
    screen.bind(at(20), &s_home, 2).unwrap();
    // Advance past the last page, which goes first, and past the 225 ms in which this one comes.
    screen.bind(at(250_000), &s_home, 2).unwrap();
    screen.bind(at(500_000), &s_home, 2).unwrap();
    screen.bind(at(590_000), &s_home, 2).unwrap();
    assert!(bg_classes(&screen).iter().any(|c| c == "TopBarHeroes"));
    assert!(!bg_classes(&screen).iter().any(|c| c == "TopBarHome"));
    let showcase = screen
        .ui
        .resolve(screen.ui.root(), "HeroShowcasePage")
        .unwrap();
    assert!(screen.ui.panel(showcase).unwrap().geometry.visible);
    assert!(
        screen
            .ui
            .panel(
                screen
                    .ui
                    .resolve(showcase, "FocusedHeroSetPreview")
                    .unwrap()
            )
            .unwrap()
            .geometry
            .visible
    );
    assert!(
        screen
            .ui
            .panel(screen.ui.resolve(showcase, "DemoHeroStartButton").unwrap())
            .unwrap()
            .geometry
            .visible
    );
    assert!(
        screen
            .ui
            .panel(
                screen
                    .ui
                    .resolve(screen.ui.root(), "HeroesSecondaryNav")
                    .unwrap()
            )
            .unwrap()
            .geometry
            .visible
    );

    // Lobbies page: browser row & 10-seat stock room.
    let browser_row = LobbyRow {
        id: 1,
        name: PlayerText::new("Weekend").unwrap(),
        players: 2,
        capacity: 10,
        mode: install().locale.token("DOTA_GoodGuys").unwrap(),
        map: install().locale.token("DotaOSS_Map_Dota").unwrap(),
        region: UiText::Token(install().locale.token("DOTA_BadGuys").unwrap()),
        locked: true,
    };
    let mut s_lobbies = base_state(MenuPage::Lobbies);
    s_lobbies.lobbies = std::slice::from_ref(&browser_row);
    screen.bind(at(600_000), &s_lobbies, 3).unwrap();
    assert!(bg_classes(&screen).iter().any(|c| c == "TopBarCollection"));
    // Verify Ladder lights up physical slot 3 (`TopBarWatch`) and Profile clears page highlight.
    let s_ladder = base_state(MenuPage::Ladder);
    screen.bind(at(600_001), &s_ladder, 301).unwrap();
    assert!(bg_classes(&screen).iter().any(|c| c == "TopBarWatch"));
    let s_profile = base_state(MenuPage::Profile);
    screen.bind(at(600_002), &s_profile, 302).unwrap();
    for cls in [
        "TopBarHome",
        "TopBarHeroes",
        "TopBarCollection",
        "TopBarWatch",
    ] {
        assert!(!bg_classes(&screen).iter().any(|c| c == cls));
    }
    screen.bind(at(600_003), &s_lobbies, 303).unwrap();
    // Advance past DOTALobbyBrowser's stock `.NoSearchMatches` opacity fade-in transition.
    screen.ui.present(at(1_080_000)).unwrap();
    let entry = screen.ui.resolve(screen.ui.root(), "LobbyRow0").unwrap();
    assert!(
        screen
            .ui
            .descendants(entry)
            .unwrap()
            .iter()
            .any(|p| p.text.as_deref() == Some("Weekend") && p.geometry.visible)
    );
    let mut lobby = Lobby {
        title: PlayerText::new("Draft room").unwrap(),
        host: Some(PlayerText::new("Alex").unwrap()),
        ..Lobby::default()
    };
    lobby.seats[0] = Seat {
        player: lobby.host.clone(),
        local: true,
        ..Seat::default()
    };
    s_lobbies.room = Some(&lobby);
    screen.bind(at(1_100_000), &s_lobbies, 4).unwrap();
    screen.ui.present(at(2_000_000)).unwrap();
    let row = screen.ui.resolve(screen.ui.root(), "LobbySlot0").unwrap();
    let name_id = screen.ui.resolve(row, "LobbyPlayerName").unwrap();
    let name = screen.ui.panel(name_id).unwrap();
    let name_text = name.text.as_deref().or_else(|| {
        screen
            .ui
            .descendants(name_id)
            .ok()?
            .iter()
            .find_map(|p| p.text.as_deref())
    });
    assert_eq!(name_text, Some("Alex"));
    assert!(name.geometry.visible);

    // Watch page: a recording of this build can be watched, and another tells of its build.
    let recs = [
        RecordingRow {
            label: PlayerText::new("current_build.drp").unwrap(),
            players: 10,
            capacity: 10,
            compatible: true,
            note: None,
        },
        RecordingRow {
            label: PlayerText::new("old_build.drp").unwrap(),
            players: 2,
            capacity: 10,
            compatible: false,
            note: Some(PlayerText::new("Recorded with a different build").unwrap()),
        },
    ];
    let mut s_watch = base_state(MenuPage::Watch);
    s_watch.recordings = &recs;
    screen.bind(at(2_010_000), &s_watch, 51).unwrap();
    assert!(bg_classes(&screen).iter().any(|c| c == "TopBarLearn"));
    let watched = [0, 1].map(|n| {
        let row = format!("Replay{n}");
        let row = screen.ui.resolve(screen.ui.root(), &row).unwrap();
        let button = screen.ui.resolve(row, "Watch").unwrap();
        !screen.ui.panel(button).unwrap().state.disabled
    });
    assert_eq!(watched, [true, false]);
    let s_prof = base_state(MenuPage::Profile);
    screen.bind(at(2_100_000), &s_prof, 5).unwrap();
    // A page is there once it has begun to fade in.
    screen.ui.present(at(2_190_000)).unwrap();
    assert!(
        !screen
            .ui
            .panel(
                screen
                    .ui
                    .resolve(screen.ui.root(), "FriendlistBottom")
                    .unwrap()
            )
            .unwrap()
            .geometry
            .visible,
        "bottom-left stock #FriendlistBottom profile dock hides while on Profile page"
    );
    let other_build = screen.ui.resolve(screen.ui.root(), "Replay1").unwrap();
    let details = screen
        .ui
        .resolve(other_build, "NoMatchDetailsText")
        .unwrap();
    assert_eq!(
        screen.ui.panel(details).unwrap().text.as_deref(),
        Some("Recorded with a different build")
    );

    // Ladder page: Glicko-2 leaderboard rows bind cleanly.
    let ladder = [LadderRow {
        rank: 1,
        player: PlayerText::new("Alex").unwrap(),
        avatar: None,
        rating: 1850,
        confidence: 62,
        games: 24,
        wins: 17,
        losses: 7,
    }];
    let own_row = LadderRow {
        rank: 142,
        player: PlayerText::new("SelfPlayer").unwrap(),
        avatar: None,
        rating: 1420,
        confidence: 75,
        games: 15,
        wins: 8,
        losses: 7,
    };
    let mut s_ladder = base_state(MenuPage::Ladder);
    s_ladder.ladder_rows = &ladder;
    s_ladder.ladder_own = Some(&own_row);
    s_ladder.ladder_connected = true;
    screen.bind(at(2_200_000), &s_ladder, 6).unwrap();
    screen.ui.present(at(2_500_000)).unwrap();
    let ladder_row = screen.ui.resolve(screen.ui.root(), "LadderRow0").unwrap();
    assert_eq!(
        screen
            .ui
            .panel(screen.ui.resolve(ladder_row, "Rating").unwrap())
            .unwrap()
            .text
            .as_deref(),
        Some("1850")
    );
    let own_section = screen
        .ui
        .resolve(screen.ui.root(), "LadderOwnSection")
        .unwrap();
    let own_geom = screen.ui.panel(own_section).unwrap().geometry;
    assert!(own_geom.visible);
    assert!(own_geom.rect.size[1].raw() > 0);
    let own_panel = screen.ui.resolve(screen.ui.root(), "LadderOwnRow").unwrap();
    assert_eq!(
        screen
            .ui
            .panel(screen.ui.resolve(own_panel, "Rank").unwrap())
            .unwrap()
            .text
            .as_deref(),
        Some("#142")
    );

    // Public player profile card binds nickname, per-mode ratings, and Close action cleanly.
    let card_ratings = [gemdota_ui::menu::PlayerRatingRow {
        mode_token: "DotaOSS_Mode_AllPick",
        rank: 1,
        rating: 1850,
        confidence: 62,
        games: 24,
        wins: 17,
        losses: 7,
    }];
    s_ladder.player_card = Some(gemdota_ui::menu::PlayerCardView {
        nickname: PlayerText::new("Alex").unwrap(),
        avatar: None,
        ratings: &card_ratings,
        is_loading: false,
        error: None,
    });
    screen.bind(at(2_600_000), &s_ladder, 7).unwrap();
    let card_host = screen
        .ui
        .resolve(screen.ui.root(), "PlayerCardHost")
        .unwrap();
    assert!(screen.ui.panel(card_host).unwrap().geometry.visible);
    let dim_bg = screen.ui.resolve(card_host, "DimBackground").unwrap();
    assert!(screen.ui.panel(dim_bg).unwrap().geometry.visible);
    assert!(screen.ui.panel(dim_bg).unwrap().geometry.hittable);
    let card_name = screen.ui.resolve(card_host, "PlayerCardName").unwrap();
    assert_eq!(
        screen.ui.panel(card_name).unwrap().text.as_deref(),
        Some("Alex")
    );
    // Backdrop clicks over the Replays tab or a ladder row left of the dialog must not pass through.
    let replays_tab = screen
        .ui
        .resolve(screen.ui.root(), "TopBarReplays")
        .unwrap();
    let replays_rect = screen.ui.panel(replays_tab).unwrap().geometry.bounds();
    let replays_pt = [
        replays_rect.origin[0] + U::from_raw(replays_rect.size[0].raw() / 2),
        replays_rect.origin[1] + U::from_raw(replays_rect.size[1].raw() / 2),
    ];
    let _ = screen
        .ui
        .pointer(
            at(2_600_000),
            Pointer::Mouse,
            PointerEvent::Down(replays_pt),
        )
        .unwrap();
    let replays_hit = screen
        .ui
        .pointer(at(2_600_000), Pointer::Mouse, PointerEvent::Up(replays_pt))
        .unwrap()
        .activate;
    assert_eq!(replays_hit.and_then(|t| screen.action(t)), None);
    let close_btn = screen.ui.resolve(card_host, "ClosePlayerCard").unwrap();
    let close_rect = screen.ui.panel(close_btn).unwrap().geometry.bounds();
    let close_pt = [
        close_rect.origin[0] + U::from_raw(close_rect.size[0].raw() / 2),
        close_rect.origin[1] + U::from_raw(close_rect.size[1].raw() / 2),
    ];
    let _ = screen
        .ui
        .pointer(at(2_600_001), Pointer::Mouse, PointerEvent::Down(close_pt))
        .unwrap();
    let close_hit = screen
        .ui
        .pointer(at(2_600_002), Pointer::Mouse, PointerEvent::Up(close_pt))
        .unwrap()
        .activate
        .unwrap();
    assert_eq!(screen.action(close_hit), Some(MenuAction::ClosePlayerCard));
}

#[test]
fn pick_grid_inspects_authorized_heroes_and_prevents_banned_locks() {
    use gemdota_ui::{
        Pointer, PointerEvent,
        menu::{Attribute, Availability, Hero, HeroPick, PickAction, PickView},
    };
    let roster = [
        ("axe", Attribute::Strength),
        ("pudge", Attribute::Strength),
        ("faceless_void", Attribute::Agility),
        ("phoenix", Attribute::Universal),
        ("legion_commander", Attribute::Strength),
    ]
    .into_iter()
    .enumerate()
    .map(|(i, (key, attribute))| Hero {
        id: gemdota_ui::hud::HeroId::new(1 + i as u32).unwrap(),
        attribute,
        name: install()
            .locale
            .token(&format!("npc_dota_hero_{key}:n"))
            .unwrap(),
        portrait: None,
        stats: None,
    })
    .collect::<Vec<_>>();
    let mut screen = HeroPick::mount(mount(7), &roster).unwrap();
    let mut facts = [Availability::Available; 5];
    facts[1] = Availability::Banned;
    let at = UiTime::from_micros;
    screen
        .bind(
            at(0),
            PickView {
                availability: &facts,
                inspected: Some(roster[0].id),
                can_lock: true,
                locked: false,
                remaining_seconds: 17,
                revision: 4,
                search_query: "",
                slots: &[],
                captains: None,
            },
        )
        .unwrap();
    screen.ui.present(at(1_000_000)).unwrap();
    let ui = &screen.ui;
    assert!(
        ui.panel(ui.resolve(ui.root(), "Footer").unwrap())
            .unwrap()
            .geometry
            .visible
    );
    let card = ui.panel(screen.card(roster[1].id).unwrap()).unwrap();
    assert!(card.classes.iter().any(|s| s == "Banned"));
    assert!(!card.geometry.hittable);
    let first = ui.panel(screen.card(roster[0].id).unwrap()).unwrap();
    assert_eq!(first.geometry.rect.size, [51, 83].map(U::px));
    let label = ui
        .panel(ui.resolve(ui.root(), "HeroInspectHeroName").unwrap())
        .unwrap();
    assert_eq!(label.text.as_ref().unwrap().to_lowercase(), "axe");
    assert!(label.geometry.visible);
    let lock = ui.resolve(ui.root(), "LockInButton").unwrap();
    let geometry = ui.panel(lock).unwrap().geometry;
    assert!(geometry.visible);
    let pos = geometry.bounds().origin.map(|x| x + U::px(12));
    screen
        .ui
        .pointer(at(1_000_001), Pointer::Mouse, PointerEvent::Down(pos))
        .unwrap();
    let hit = screen
        .ui
        .pointer(at(1_000_002), Pointer::Mouse, PointerEvent::Up(pos))
        .unwrap()
        .activate
        .unwrap();
    assert_eq!(screen.action(hit), Some(PickAction::LockIn(roster[0].id)));
    screen
        .bind(
            at(1_000_003),
            PickView {
                availability: &facts,
                inspected: Some(roster[1].id),
                can_lock: false,
                locked: false,
                remaining_seconds: 16,
                revision: 5,
                search_query: "",
                slots: &[],
                captains: None,
            },
        )
        .unwrap();
    assert_eq!(screen.action(hit), None);
    assert!(!screen.ui.panel(lock).unwrap().geometry.hittable);
}

#[test]
fn settings_discover_installed_types_limits_choices_and_keys() {
    use gemdota_ui::{
        PlayerText,
        menu::{Amount, FieldKind, SettingValue, Settings},
    };
    let mut screen = Settings::mount(mount(8), |key| {
        matches!(
            key,
            "dota_minimap_position_option"
                | "volume"
                | "dota_camera_speed"
                | "dota_camera_edgemove"
                | "HeroAttack"
        )
    })
    .unwrap();
    let field = |name: &str| {
        screen
            .fields()
            .iter()
            .find(|f| f.name == name)
            .unwrap()
            .clone()
    };
    let map = field("dota_minimap_position_option");
    let volume = field("volume");
    let camera = field("dota_camera_speed");
    let pan = field("dota_camera_edgemove");
    let attack = field("HeroAttack");
    let FieldKind::Choice(options) = map.kind else {
        panic!("expected radio group")
    };
    assert_eq!(
        options.iter().map(|(_, s)| s.as_str()).collect::<Vec<_>>(),
        ["0", "1"]
    );
    assert!(screen.set(map.panel, SettingValue::Choice("2")).is_err());
    screen.set(map.panel, SettingValue::Choice("1")).unwrap();
    screen
        .set(volume.panel, SettingValue::Slider(Amount::from_millis(750)))
        .unwrap();
    assert!(
        screen
            .set(
                camera.panel,
                SettingValue::Slider(Amount::from_millis(8_000_001))
            )
            .is_err()
    );
    screen
        .set(
            camera.panel,
            SettingValue::Slider(Amount::from_millis(8_000_000)),
        )
        .unwrap();
    screen.set(pan.panel, SettingValue::Check(true)).unwrap();
    screen
        .set(
            attack.panel,
            SettingValue::Key(Some(PlayerText::new("A").unwrap())),
        )
        .unwrap();
    screen.ui.flush();
    let ui = &screen.ui;
    let child = |p, name| ui.panel(ui.resolve(p, name).unwrap()).unwrap();
    assert!(ui.panel(options[1].0).unwrap().state.selected);
    assert!(!ui.panel(options[0].0).unwrap().state.selected);
    assert_eq!(child(volume.panel, "Slider").value, Ratio::fraction(3, 4));
    assert_eq!(child(volume.panel, "Value").text.as_deref(), Some("75%"));
    assert_eq!(ui.panel(volume.panel).unwrap().text, None);
    assert!(
        child(volume.panel, "Slider").geometry.rect.size[0] >= U::px(300),
        "DOTASettingsSlider must not collapse its child slider width to text width: {:?}",
        child(volume.panel, "Slider").geometry.rect
    );
    assert_eq!(child(camera.panel, "Value").text.as_deref(), Some("8000"));
    assert_eq!(child(attack.panel, "value").text.as_deref(), Some("A"));
    assert_eq!(ui.panel(attack.panel).unwrap().text, None);
    assert!(ui.panel(pan.panel).unwrap().state.selected);
    assert!(
        ui.descendants(pan.panel)
            .unwrap()
            .iter()
            .any(|c| c.classes.iter().any(|cl| cl == "TickBox")),
        "DOTASettingsCheckbox must synthesize a .TickBox child"
    );
    assert_eq!(
        ui.panel(ui.resolve(ui.root(), "SettingsContainer").unwrap())
            .unwrap()
            .geometry
            .rect
            .size[0],
        U::px(1320)
    );
}

#[test]
fn every_installed_language_resolves_screen_tokens_and_shapes_localized_hero_names() {
    use gemdota_ui::{
        Locale, UiText,
        menu::{Dashboard, HeroPick, Settings},
    };
    use std::{collections::BTreeSet, sync::Arc};
    let data = install();
    let mut referenced = BTreeSet::new();
    let mut collect = |ui: &gemdota_ui::Ui| {
        for p in ui.panels() {
            for key in ["text", "placeholder", "section", "subsection"] {
                if let Some(raw) = p.attr(key).filter(|s| s.starts_with('#') && s.len() > 1) {
                    referenced.insert(raw.to_owned());
                }
            }
        }
    };
    collect(&Hud::mount(mount(11), 6).unwrap().ui);
    collect(&Dashboard::mount(mount(12), 1).unwrap().ui);
    collect(&HeroPick::mount(mount(13), &[]).unwrap().ui);
    collect(&Settings::mount(mount(14), |_| true).unwrap().ui);
    let missing = referenced
        .iter()
        .filter(|s| data.locale.token(s).is_err())
        .collect::<Vec<_>>();
    assert!(missing.is_empty(), "missing English references {missing:?}");
    let mut ui = mount(15).open("DOTAAbilityDetails").unwrap();
    let title = ui.resolve(ui.root(), "AbilityName").unwrap();
    let name = ui.text_var(ui.root(), "name").unwrap();
    let languages = data.languages();
    assert_eq!(languages.len(), 28);
    let mut chars = BTreeSet::new();
    let mut unresolved = Vec::new();
    for lang in &languages {
        let mut locale = Locale::with_fallback(lang, data.locale.clone());
        for table in ["dota", "abilities"] {
            let file = format!("resource/localization/{table}_{lang}.txt");
            locale.extend(&data.read(&file).unwrap()).unwrap();
        }
        for raw in &referenced {
            let token = locale.token(raw).unwrap();
            chars.extend(locale.get(&token).unwrap().chars());
        }
        let axe = locale.token("npc_dota_hero_axe").unwrap();
        if lang == "japanese" {
            assert_eq!(locale.get(&axe), Some("アックス"));
        }
        if lang == "russian" {
            assert_eq!(locale.get(&axe), Some("Axe"));
        }
        ui.set_locale(Arc::new(locale));
        ui.set_text(&name, UiText::Token(axe)).unwrap();
        ui.flush();
        let label = ui.panel(title).unwrap();
        assert!(
            label
                .text
                .as_deref()
                .is_some_and(|s| !s.is_empty() && !s.contains("#|")),
            "{lang}"
        );
        assert_eq!(label.label.as_ref().unwrap().missing, 0, "{lang}");
    }
    for ch in &chars {
        if !data.fonts.covers(&ch.to_string()) {
            unresolved.push(*ch);
        }
    }
    eprintln!(
        "{} keys, {} languages, {} characters, {} faces",
        referenced.len(),
        languages.len(),
        chars.len(),
        data.fonts.len()
    );
    assert!(unresolved.is_empty(), "uncovered characters {unresolved:?}");
}

#[test]
fn installed_hero_grid_fits_the_full_authorized_roster_and_shapes_every_hero_in_every_locale() {
    use gemdota_ui::{
        Locale, UiText,
        menu::{Availability, HeroPick, PickView},
    };
    let data = install();
    let roster = data.heroes();
    assert_eq!(roster.len(), 128);
    let mut screen = HeroPick::mount(mount(22), &roster).unwrap();
    let availability = vec![Availability::Available; roster.len()];
    screen
        .bind(
            UiTime::ZERO,
            PickView {
                availability: &availability,
                inspected: Some(roster[0].id),
                can_lock: true,
                locked: false,
                remaining_seconds: 24,
                revision: 1,
                search_query: "",
                slots: &[],
                captains: None,
            },
        )
        .unwrap();
    screen.ui.present(UiTime::from_micros(1_000_000)).unwrap();
    let mut origins = BTreeSet::new();
    for hero in &roster {
        let id = screen.card(hero.id).unwrap();
        let g = screen.ui.panel(id).unwrap().geometry;
        assert!(g.hittable && g.visible, "{:?} absent", hero.id);
        let area = g.bounds().intersect(g.clip);
        assert_eq!(
            area.size,
            [51, 83].map(U::px),
            "hero {:?} at {:?}",
            hero.id,
            g.bounds()
        );
        assert!(origins.insert(area.origin), "overlap at {:?}", area.origin);
        let target = screen
            .ui
            .hit_test([area.origin[0] + U::px(25), area.origin[1] + U::px(41)])
            .and_then(|h| screen.ui.target(h));
        assert_eq!(target.map(|t| t.panel), Some(id), "hero {:?}", hero.id);
    }
    use std::{collections::BTreeSet, sync::Arc};
    let mut ui = mount(23).open("DOTAAbilityDetails").unwrap();
    let title = ui.resolve(ui.root(), "AbilityName").unwrap();
    let slot = ui.text_var(title, "name").unwrap();
    for lang in data.languages() {
        let mut locale = Locale::with_fallback(&lang, data.locale.clone());
        locale
            .extend(
                &data
                    .read(&format!("resource/localization/abilities_{lang}.txt"))
                    .unwrap(),
            )
            .unwrap();
        ui.set_locale(Arc::new(locale));
        for hero in &roster {
            ui.set_text(&slot, UiText::Token(hero.name.clone()))
                .unwrap();
            ui.flush();
            let label = ui.panel(title).unwrap();
            assert_eq!(
                label.label.as_ref().unwrap().missing,
                0,
                "{lang} {:?} {:?}",
                hero.id,
                label.text
            );
            assert!(
                !label.text.as_ref().unwrap().contains("#|"),
                "{lang} {:?}",
                label.text
            );
        }
    }
}

#[test]
fn full_hud_hit_order_reaches_the_bound_slot_at_the_client_dump_location() {
    use gemdota_ui::hud::ItemSlot;
    let action = ActionId::new(0, 71);
    let item = ActionId::new(1, 72);
    let abilities = [
        AbilitySlot {
            content: AbilityId::new(10),
            enabled: true,
            learned: true,
            action: Some(action),
            ..Default::default()
        },
        AbilitySlot::default(),
        AbilitySlot::default(),
        AbilitySlot::default(),
    ];
    let mut input = HudFacts {
        abilities: &abilities,
        hero: Some(axe()),
        ..Default::default()
    };
    input.inventory.items[0] = ItemSlot {
        content: ItemId::new(2),
        enabled: true,
        action: Some(item),
        ..Default::default()
    };
    let mut hud = Hud::mount(mount(24), 6).unwrap();
    hud.bind(UiTime::ZERO, &input).unwrap();
    let ui = &hud.ui;
    for (x, y, expected) in [(851, 973, action), (1171, 965, item)] {
        let hit = ui.hit_test(ui.viewport().point(x, y)).unwrap();
        let target = ui.target(hit).unwrap();
        let panel = ui.panel(hit).unwrap();
        assert_eq!(
            target.action,
            Some(expected),
            "hit {} {:?} at ({x},{y})",
            panel.kind,
            panel.name
        );
    }
}

#[test]
fn all_main_shop_products_have_painted_hit_targets_in_the_stock_grid() {
    use gemdota_ui::hud::{ShopTab, ShopView};
    let (catalog, offers) = install().shop();
    assert_eq!(catalog.len(), 170);
    let mut hud = Hud::with_shop(mount(30), 6, &catalog).unwrap();
    for (step, tab) in [ShopTab::Basics, ShopTab::Upgrades].into_iter().enumerate() {
        let t = step as u64 * 1_000_000;
        let facts = HudFacts {
            shop: ShopView {
                open: true,
                tab,
                offers: &offers,
                query: None,
                ..ShopView::default()
            },
            ..HudFacts::default()
        };
        hud.bind(UiTime::from_micros(t), &facts).unwrap();
        hud.ui.present(UiTime::from_micros(t + 500_000)).unwrap();
        let ui = &hud.ui;
        let mut failed = vec![];
        for (n, item) in catalog.iter().enumerate() {
            let panel = ui
                .panel(ui.resolve(ui.root(), &format!("Product{n}")).unwrap())
                .unwrap();
            assert_eq!(panel.geometry.visible, item.tab == tab);
            if item.tab != tab {
                continue;
            }
            let icon = ui
                .panel(ui.resolve(panel.id, "ItemImage").unwrap())
                .unwrap();
            assert!(
                icon.geometry.visible,
                "DOTAShopItem Product{n} ItemImage must remain visible under sub-layout CSS scoping"
            );
            let g = panel.geometry.bounds().intersect(panel.geometry.clip);
            let center = std::array::from_fn(|i| g.origin[i] + U::from_raw(g.size[i].raw() / 2));
            let hit = ui.hit_test(center);
            if hit.and_then(|id| ui.target(id)).and_then(|t| t.action) != Some(offers[n].action) {
                let other = hit
                    .and_then(|id| ui.panel(id).ok())
                    .map(|p| (&p.kind, &p.name));
                failed.push((n, g, other));
            }
        }
        assert!(
            failed.is_empty(),
            "{} items unreachable in {tab:?}, first {:?}",
            failed.len(),
            failed.first()
        );
    }
}

#[test]
fn pick_clock_updates_one_label_without_remeasuring_the_header() {
    use gemdota_ui::menu::{HeroPick, PickView};
    let mut screen = HeroPick::mount(mount(31), &[]).unwrap();
    let frame = |seconds| PickView {
        availability: &[],
        inspected: None,
        can_lock: false,
        locked: false,
        remaining_seconds: seconds,
        revision: 1,
        search_query: "",
        slots: &[],
        captains: None,
    };
    screen.bind(UiTime::ZERO, frame(9)).unwrap();
    screen.ui.present(UiTime::from_micros(1_000_000)).unwrap();
    let work = screen
        .bind(UiTime::from_micros(2_000_000), frame(10))
        .unwrap();
    assert_eq!(
        (work.formatted, work.shaped, work.measured, work.arranged),
        (1, 1, 1, 0)
    );
    let timer = screen.ui.resolve(screen.ui.root(), "ClockLabel").unwrap();
    assert_eq!(screen.ui.changed(), &[timer]);
    assert_eq!(screen.ui.panel(timer).unwrap().text.as_deref(), Some("10"));
}

#[test]
fn scoreboard_projects_ten_scoped_rows_and_revokes_withheld_values() {
    use gemdota_ui::PlayerText;
    use gemdota_ui::hud::{ScoreRow, Scoreboard};
    let mut hud = Hud::mount(mount(40), 4).unwrap();
    let mut roster = Scoreboard::default();
    roster.radiant[0] = Some(ScoreRow {
        name: PlayerText::new("Player <b>").unwrap(),
        hero_name: Some(install().locale.token("npc_dota_hero_axe").unwrap()),
        level: Some(3),
        gold: Some(1080),
        kills: 2,
        deaths: 1,
        assists: 5,
        ultimate_seconds: Some(17),
        ..Default::default()
    });
    let mut facts = HudFacts {
        scoreboard: Some(&roster),
        hero: Some(axe()),
        ..Default::default()
    };
    facts.top.radiant_score = 9;
    hud.bind(UiTime::ZERO, &facts).unwrap();
    let ui = &hud.ui;
    let table = ui.resolve(ui.root(), "scoreboard").unwrap();
    assert_eq!(
        ui.panel(table).unwrap().geometry.rect.size,
        [1522, 810].map(U::px)
    );
    assert_eq!(
        ui.descendants(table)
            .unwrap()
            .iter()
            .filter(|p| p.kind == "DOTAScoreboardPlayer")
            .count(),
        10
    );
    let row = ui.resolve(table, "RadiantScore0").unwrap();
    let values = |ui: &gemdota_ui::Ui| {
        ui.descendants(row)
            .unwrap()
            .iter()
            .filter_map(|p| p.text.clone())
            .collect::<Vec<_>>()
    };
    // hud/dota_hud_scoreboard.vcss uses uppercase on .HeroNameLabel.
    for expected in ["Player <b>", "AXE", "3", "1080", "2", "1", "5", "17"] {
        assert!(values(ui).iter().any(|v| v == expected), "{expected}");
    }
    assert_eq!(
        ui.panel(ui.resolve(table, "RadiantScoreLabel").unwrap())
            .unwrap()
            .text
            .as_deref(),
        Some("9")
    );
    let mut redacted = roster.clone();
    let entry = redacted.radiant[0].as_mut().unwrap();
    entry.gold = None;
    entry.ultimate_seconds = None;
    facts.scoreboard = Some(&redacted);
    hud.bind(UiTime::from_micros(1), &facts).unwrap();
    assert!(!values(&hud.ui).iter().any(|v| v == "1080" || v == "17"));
    facts.scoreboard = None;
    hud.bind(UiTime::from_micros(2), &facts).unwrap();
    assert!(!hud.ui.panel(table).unwrap().geometry.visible);
}

#[test]
fn stock_command_buttons_death_and_victory_follow_disclosed_actions() {
    use gemdota_ui::hud::{Buyback, Courier, CourierAbility, Death, GameEnd, TeamAbility, Winner};
    let at = UiTime::from_micros;
    let mut hud = Hud::mount(mount(41), 4).unwrap();
    let mut facts = HudFacts {
        hero: Some(axe()),
        ..Default::default()
    };
    let action = |n| Some(ActionId::new(n, 1));
    facts.controls.glyph = Some(TeamAbility {
        action: action(1),
        charges: Some(1),
        ..Default::default()
    });
    facts.controls.scan = Some(TeamAbility {
        charges: Some(0),
        recharging: Ratio::fraction(1, 4),
        ..Default::default()
    });
    facts.controls.courier = Some(Courier {
        items: 3,
        select: action(2),
        deliver: action(3),
        burst: Some(CourierAbility {
            action: action(4),
            learned: true,
            cooldown_seconds: 0,
        }),
        shield: Some(CourierAbility {
            learned: true,
            cooldown_seconds: 7,
            action: None,
        }),
        ..Default::default()
    });
    hud.bind(at(0), &facts).unwrap();
    hud.ui.present(at(500_000)).unwrap();
    let ui = &hud.ui;
    let part = |id| ui.panel(ui.resolve(ui.root(), id).unwrap()).unwrap();
    // 6997 capture: buttons are (6,186) and (6,230) in GlyphScanContainer.
    assert_eq!(
        part("RadarButton").geometry.rect,
        Rect::px(250, 986, 44, 44)
    );
    assert_eq!(part("glyph").geometry.rect, Rect::px(250, 1030, 44, 44));
    assert_eq!(part("GlyphButton").action, action(1));
    assert_eq!(part("CooldownCover").value, Ratio::fraction(1, 4));
    assert_eq!(part("ItemsOnCourier").text.as_deref(), Some("3"));
    assert_eq!(part("DeliverItemsButton").action, action(3));
    assert_eq!(part("ShieldCooldownLabel").text.as_deref(), Some("7"));
    assert_eq!(
        part("SelectCourierButton").geometry.rect.size,
        [28, 28].map(U::px)
    );
    assert_eq!(
        part("DeliverItemsButton").geometry.rect.size,
        [48, 48].map(U::px)
    );
    facts.controls.death = Some(Death {
        respawn_seconds: 18,
        buyback: Some(Buyback {
            cost: 310,
            cooldown_seconds: 0,
            not_enough_gold: false,
            action: action(5),
        }),
    });
    hud.bind(at(1_000_000), &facts).unwrap();
    let panel = hud
        .ui
        .resolve(hud.ui.root(), "death_panel_buyback")
        .unwrap();
    let control = |id| hud.ui.panel(hud.ui.resolve(panel, id).unwrap()).unwrap();
    assert_eq!(control("RespawnLabel").text.as_deref(), Some("18"));
    assert_eq!(control("BuybackCostLabel").text.as_deref(), Some("310"));
    assert!(control("BuybackButton").geometry.hittable);
    assert_eq!(control("BuybackButton").action, action(5));
    facts.controls.death = None;
    facts.controls.end = Some(GameEnd {
        winner: Winner::Dire,
        continue_action: action(6),
        signout_delayed: false,
    });
    hud.bind(at(2_000_000), &facts).unwrap();
    hud.ui.present(at(8_000_000)).unwrap();
    let ui = &hud.ui;
    assert!(!ui.panel(panel).unwrap().geometry.visible);
    let title = ui
        .panel(ui.resolve(ui.root(), "VictoryLabel").unwrap())
        .unwrap();
    assert_eq!(title.text.as_ref().unwrap().to_lowercase(), "dire victory");
    assert!(title.geometry.visible);
    assert_eq!(
        ui.panel(ui.resolve(ui.root(), "ContinueButton").unwrap())
            .unwrap()
            .action,
        action(6)
    );
}

#[test]
fn minimap_composes_authorized_markers_in_order_and_revokes_the_old_hit() {
    use gemdota_ui::{
        Image, TextureId,
        hud::{Marker, Minimap},
    };
    use std::sync::Arc;
    let mut hud = Hud::mount(mount(42), 4).unwrap();
    let tex = |id, size| Image::loaded(TextureId::new(id).unwrap(), [size; 2]).unwrap();
    let marker = |n| Marker {
        image: tex(n, 16),
        center: [Ratio::fraction(1, 2).unwrap(); 2],
        tint: [255; 4],
        width: None,
        turn: 0,
        action: Some(ActionId::new(n, 1)),
    };
    let mut facts = HudFacts {
        map: Some(Arc::new(Minimap {
            terrain: tex(1, 512),
            sight: Some(tex(2, 64)),
            fog: None,
            bare_ground: None,
            markers: vec![marker(3), marker(4)],
            pings: Vec::new(),
            frustum: None,
            frustum_image: None,
        })),
        ..Default::default()
    };
    hud.bind(UiTime::ZERO, &facts).unwrap();
    assert_eq!(
        hud.minimap_hit([122, 958].map(U::px)),
        Some(ActionId::new(4, 1))
    );
    facts.flipped = true;
    hud.bind(UiTime::ZERO, &facts).unwrap();
    assert_eq!(
        hud.minimap_hit([1798, 958].map(U::px)),
        Some(ActionId::new(4, 1))
    );
    facts.map = None;
    hud.bind(UiTime::ZERO, &facts).unwrap();
    assert!(hud.minimap_hit([1798, 958].map(U::px)).is_none());
    assert!(hud.ui.panel(hud.minimap()).unwrap().map.is_none());
}

#[test]
fn hud_chat_uses_the_installed_channel_pattern_and_never_expands_a_player_message_twice() {
    use gemdota_ui::{
        PlayerText,
        hud::{Channel, ChatView, Message},
    };
    let mut hud = Hud::with_history(mount(43), 4, &[], 2).unwrap();
    let chat = [Message {
        sender: PlayerText::new("Player").unwrap(),
        deed: None,
        body: PlayerText::new("<b>{s:persona}</b>").unwrap(),
        expired: false,
        channel: Channel::Allies,
    }];
    let mut facts = HudFacts {
        chat: ChatView {
            messages: &chat,
            active: true,
            draft: Some(PlayerText::new("ok").unwrap()),
            submit: Some(ActionId::new(1, 11)),
            ..Default::default()
        },
        ..Default::default()
    };
    hud.bind(UiTime::ZERO, &facts).unwrap();
    hud.ui.present(UiTime::from_micros(500_000)).unwrap();
    let ui = &hud.ui;
    let hud_chat = ui.resolve(ui.root(), "HudChat").unwrap();
    let name = |id| ui.panel(ui.resolve(hud_chat, id).unwrap()).unwrap();
    assert_eq!(
        ui.panel(hud_chat).unwrap().geometry.rect,
        Rect::px(560, 400, 800, 460)
    );
    assert_eq!(
        name("ChatTargetLabel").text.as_deref(),
        Some("To (Allies):")
    );
    assert_eq!(
        name("ChatLine0").text.as_deref(),
        Some("[Allies] Player: <b>{s:persona}</b>")
    );
    assert!(name("ChatLine0").geometry.visible);
    assert_eq!(name("ChatInput").text.as_deref(), Some("ok"));
    assert_eq!(name("ChatInput").action, facts.chat.submit);
    facts.chat = ChatView::default();
    hud.bind(UiTime::from_micros(600_000), &facts).unwrap();
    let line = hud.ui.resolve(hud_chat, "ChatLine0").unwrap();
    assert!(hud.ui.panel(line).unwrap().text.is_none());
}

#[test]
fn framed_ability_tooltip_uses_the_captured_anchor_and_dismisses_on_a_slot_rebind() {
    use gemdota_ui::{
        Target,
        hud::{Details, Edge, Tooltip, TooltipBody},
    };
    let mut hud = Hud::mount(mount(51), 4).unwrap();
    let slot = hud.ability_buttons().next().unwrap();
    let ability = AbilitySlot {
        content: AbilityId::new(1),
        enabled: true,
        learned: true,
        action: Some(ActionId::new(5, 77)),
        ..Default::default()
    };
    let bar = vec![ability.clone(); 4];
    let loc = &install().locale;
    let tip = Tooltip {
        target: Target {
            panel: slot,
            action: ability.action,
        },
        side: Edge::Right,
        body: TooltipBody::Ability(Details {
            name: Some(
                loc.token("DOTA_Tooltip_ability_axe_berserkers_call")
                    .unwrap(),
            ),
            description: Some(
                loc.token("DOTA_Tooltip_ability_axe_berserkers_call_Description")
                    .unwrap(),
            ),
            lore: Some(
                loc.token("DOTA_Tooltip_ability_axe_berserkers_call_Lore")
                    .unwrap(),
            ),
            level: Some(0),
            cast_type: Some(loc.token("DOTA_ToolTip_Ability_NoTarget").unwrap()),
            mana: vec![90, 100, 110, 120],
            cooldown_tenths: vec![180, 160, 140, 120],
            ..Details::default()
        }),
    };
    let facts = |abilities| HudFacts {
        abilities,
        hero: Some(axe()),
        tooltip: Some(&tip),
        ..Default::default()
    };
    hud.bind(UiTime::ZERO, &facts(&bar)).unwrap();
    hud.ui.present(UiTime::from_micros(500_000)).unwrap();
    let ui = &hud.ui;
    let id = ui.resolve(ui.root(), "DOTATooltipAbilityWindow").unwrap();
    let panel = |name| ui.panel(ui.resolve(id, name).unwrap()).unwrap();
    let text = |name| panel(name).text.as_deref().unwrap();
    // 6997 HUD with Axe's first ability hovered. Text and horizontal
    // placement are independently observable at the panel boundary.
    assert_eq!(text("AbilityName"), "BERSERKER'S CALL");
    assert_eq!(text("AbilityLevel"), "Level 0");
    assert_eq!(text("AbilityCastType"), "ABILITY: No Target");
    assert_eq!(text("AbilityManaCost"), "90 / 100 / 110 / 120");
    assert_eq!(text("AbilityCooldown"), "18 / 16 / 14 / 12");
    assert_eq!(
        text("DescriptionText"),
        "Axe taunts nearby enemy units, forcing them to attack him while he gains bonus armor during the duration."
    );
    assert_eq!(panel("Contents").geometry.rect.size[0], U::px(360));
    assert_eq!(panel("AbilityDetails").geometry.rect.size[0], U::px(356));
    assert_eq!(panel("LeftArrow").geometry.rect.size, [24, 24].map(U::px));
    assert_eq!(
        ui.panel(id).unwrap().geometry.rect.origin[0].raw() / 64,
        883
    );
    assert_eq!(panel("Contents").geometry.rect.origin[0].raw() / 64, 902);
    assert!(panel("AbilityName").geometry.visible);
    assert!(!panel("Contents").geometry.hittable);
    let mut rebound = bar.clone();
    rebound[0].action = Some(ActionId::new(5, 78));
    hud.bind(UiTime::from_micros(600_000), &facts(&rebound))
        .unwrap();
    assert!(!hud.ui.panel(id).unwrap().geometry.visible);
}

#[test]
fn full_hud_publishes_clipped_progress_markers_and_text_in_one_quad_stream() {
    use gemdota_ui::{
        Image, ImageSource, TextureId,
        draw::{Op, Source},
        hud::{Marker, Minimap},
    };
    use std::sync::Arc;
    let mut hud = Hud::mount(mount(55), 4).unwrap();
    let image = |n, w| Image::loaded(TextureId::new(n).unwrap(), [w, w]).unwrap();
    let map = Minimap {
        terrain: image(11, 512),
        sight: Some(image(12, 64)),
        fog: None,
        bare_ground: None,
        markers: vec![Marker {
            image: image(13, 16),
            center: [Ratio::fraction(1, 2).unwrap(); 2],
            tint: [255; 4],
            width: None,
            turn: 0,
            action: None,
        }],
        pings: Vec::new(),
        frustum: None,
        frustum_image: None,
    };
    let slots = vec![AbilitySlot::default(); 4];
    let mut facts = HudFacts {
        abilities: &slots,

        map: Some(Arc::new(map)),
        hero: Some(axe()),
        gold: 1080,
        ..HudFacts::default()
    };
    hud.bind(UiTime::ZERO, &facts).unwrap();
    let ui = &hud.ui;
    let mut list = ui.draw_list();
    let bars = ui.resolve(ui.root(), "health_mana").unwrap();
    let progress = ui.resolve(bars, "HealthProgress").unwrap();
    let filled = ui.resolve(progress, "HealthProgress_Left").unwrap();
    let empty = ui.resolve(progress, "HealthProgress_Right").unwrap();
    // Build 6997, full 840/840 health, then a half-full bar by ratio.
    assert_eq!(
        ui.panel(filled).unwrap().geometry.rect.size,
        [412, 26].map(U::px)
    );
    assert_eq!(
        ui.panel(empty).unwrap().geometry.rect.size,
        [0, 26].map(U::px)
    );
    let mut depth = 0;
    let mut n = 0;
    for op in list.ops() {
        match *op {
            Op::PushClip(_) => depth += 1,
            Op::PopClip => {
                assert!(depth > 0);
                depth -= 1;
            }
            Op::Quad(index) => {
                assert_eq!(index, n);
                n += 1;
            }
            Op::Text(index) => {
                let run = &list.text()[index as usize];
                assert_eq!(run.quads.start, n);
                n = run.quads.end;
            }
        }
    }
    assert_eq!(depth, 0);
    assert_eq!(n as usize, list.quads().len());
    let textures = list
        .quads()
        .iter()
        .filter(|q| q.panel == hud.minimap())
        .filter_map(|q| match &q.source {
            Source::Image(ImageSource::Texture(id)) => Some(id.get()),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(textures, [11, 12, 13]);
    let found = list
        .quads()
        .iter()
        .any(|q| q.panel == filled && matches!(q.source, Source::Gradient(_)));
    assert!(found);
    facts
        .hero
        .as_mut()
        .unwrap()
        .health
        .as_mut()
        .unwrap()
        .current = 420;
    facts.map = None;
    hud.bind(UiTime::from_micros(35_000), &facts).unwrap();
    assert_eq!(
        hud.ui.panel(filled).unwrap().geometry.rect.size,
        [206, 26].map(U::px)
    );
    assert_eq!(
        hud.ui.panel(empty).unwrap().geometry.rect.size,
        [206, 26].map(U::px)
    );
    list.refresh(&hud.ui);
    let baseline = hud.ui.draw_list();
    assert_eq!(list.quads(), baseline.quads());
    assert_eq!(list.ops(), baseline.ops());
    assert_eq!(list.clips(), baseline.clips());
    assert_eq!(list.text(), baseline.text());
}

#[test]
fn tooltip_switches_keep_their_own_data_and_target_arrow() {
    use gemdota_ui::{
        Target,
        hud::{Details, Edge, Tooltip, TooltipBody},
    };
    let mut hud = Hud::mount(mount(56), 4).unwrap();
    let target = Target {
        panel: hud.ability_buttons().next().unwrap(),
        action: Some(ActionId::new(6, 1)),
    };
    let bar = vec![
        AbilitySlot {
            action: target.action,
            content: AbilityId::new(1),
            enabled: true,
            learned: true,
            ..Default::default()
        };
        4
    ];
    let loc = &install().locale;
    let name = loc
        .token("DOTA_Tooltip_ability_axe_berserkers_call")
        .unwrap();
    let info = Details {
        name: Some(loc.token("DOTA_Tooltip_Ability_item_blink").unwrap()),
        cost: Some(2250),
        ..Default::default()
    };
    let variants = [
        (
            "DOTATooltipAbilityWindow",
            TooltipBody::Item(info),
            "BLINK DAGGER",
        ),
        (
            "DOTATooltipBuffWindow",
            TooltipBody::Buff {
                name,
                description: loc
                    .token("DOTA_Tooltip_ability_axe_berserkers_call_Description")
                    .ok(),
                duration_tenths: Some(620),
                level: None,
                is_undispellable: false,
                specials: Vec::new(),
            },
            "Duration 62.0s",
        ),
        (
            "DOTATooltipGoldWindow",
            TooltipBody::Gold {
                reliable: 200,
                unreliable: 760,
                buyback_cost: 310,
                death_cost: 90,
                death_seconds: 15,
            },
            "760",
        ),
        (
            "DOTATooltipGlyphWindow",
            TooltipBody::Glyph {
                charges: 2,
                cooldown_seconds: 80,
                use_cooldown_seconds: 7,
                base_cooldown_seconds: 360,
                hotkey: None,
            },
            "Charges Available: 2",
        ),
        (
            "DOTATooltipRadarWindow",
            TooltipBody::Scan {
                charges: 1,
                cooldown_seconds: 8,
                base_cooldown_seconds: 210,
                hotkey: None,
            },
            "Cooldown: 0:08",
        ),
    ];
    for (n, (window, body, expected)) in variants.into_iter().enumerate() {
        let tip = Tooltip {
            target,
            side: Edge::Right,
            body,
        };
        let at = n as u64 * 1_000_000;
        let facts = HudFacts {
            hero: Some(axe()),
            abilities: &bar,
            tooltip: Some(&tip),
            ..Default::default()
        };
        hud.bind(UiTime::from_micros(at), &facts).unwrap();
        hud.ui.present(UiTime::from_micros(at + 500_000)).unwrap();
        let ui = &hud.ui;
        let id = ui.resolve(ui.root(), window).unwrap();
        let contents = ui.descendants(id).unwrap();
        assert!(
            contents.iter().any(|p| p.text.as_deref() == Some(expected)),
            "{window} missing {expected}"
        );
        assert!(ui.panel(id).unwrap().geometry.visible);
        let arrow = ui
            .panel(ui.resolve(id, "LeftArrow").unwrap())
            .unwrap()
            .geometry
            .rect;
        assert_eq!(arrow.origin[1], U::px(961), "{window}");
    }
}

#[test]
fn background_size_contain_cover_and_image_scaling_preserve_aspect_in_nonsquare_box() {
    use gemdota_ui::{Image, TextureId, Ui, draw::Source};
    use heatel::panorama::{Attribute, Layout, Panel as RawPanel, StyleInclude, parse_css};

    let layout = Layout {
        styles: vec![StyleInclude {
            path: "test.vcss".into(),
        }],
        root: Some(RawPanel {
            kind: "Panel".into(),
            id: Some("Root".into()),
            children: vec![
                RawPanel {
                    kind: "Panel".into(),
                    id: Some("ContainBox".into()),
                    ..RawPanel::default()
                },
                RawPanel {
                    kind: "Panel".into(),
                    id: Some("CoverBox".into()),
                    ..RawPanel::default()
                },
                RawPanel {
                    kind: "Image".into(),
                    id: Some("ScaledImg".into()),
                    attributes: vec![Attribute {
                        name: "scaling".into(),
                        value: "stretch-to-fit-preserve-aspect".into(),
                    }],
                    ..RawPanel::default()
                },
            ],
            ..RawPanel::default()
        }),
        ..Layout::default()
    };
    let css = parse_css(
        r#"
        #Root { width: 200px; height: 200px; }
        #ContainBox {
            width: 120px; height: 40px;
            background-image: url("s2r://panorama/images/test_a.vtex");
            background-size: contain;
            background-position: center;
            background-repeat: no-repeat;
        }
        #CoverBox {
            width: 120px; height: 40px;
            background-image: url("s2r://panorama/images/test_a.vtex");
            background-size: cover;
            background-position: center;
            background-repeat: no-repeat;
        }
        #ScaledImg { width: 120px; height: 40px; }
        "#,
    )
    .unwrap();
    let mut ui = Ui::from_styles(
        DocumentId::new(901).unwrap(),
        Viewport::new(1920, 1080).unwrap(),
        layout,
        |_| Ok(css.clone()),
    )
    .unwrap();
    ui.register_image_size("s2r://panorama/images/test_a.vtex", [57, 58]);
    let img_panel = ui.resolve(ui.root(), "ScaledImg").unwrap();
    ui.bind_image(
        img_panel,
        Image::loaded(TextureId::new(1).unwrap(), [57, 58]),
    )
    .unwrap();
    ui.flush();
    let list = ui.draw_list();

    let contain_id = ui.resolve(ui.root(), "ContainBox").unwrap();
    let cq = list
        .quads()
        .iter()
        .find(|q| q.panel == contain_id && matches!(q.source, Source::Image(_)))
        .expect("contain quad");
    assert_eq!(cq.corners[2][1] - cq.corners[1][1], 40 * 64);
    assert!(((cq.corners[1][0] - cq.corners[0][0]) - 39 * 64).abs() <= 64);
    assert!((cq.corners[0][0] - 40 * 64).abs() <= 64);

    let cover_id = ui.resolve(ui.root(), "CoverBox").unwrap();
    let kq = list
        .quads()
        .iter()
        .find(|q| q.panel == cover_id && matches!(q.source, Source::Image(_)))
        .expect("cover quad");
    assert_eq!(kq.corners[1][0] - kq.corners[0][0], 120 * 64);
    assert_eq!(kq.corners[2][1] - kq.corners[1][1], 40 * 64);
    assert_eq!(kq.uv_q16[0], 0);
    assert_eq!(kq.uv_q16[2], 65536);
    assert!(kq.uv_q16[1] > 16000 && kq.uv_q16[3] < 49536);

    let iq = list
        .quads()
        .iter()
        .find(|q| q.panel == img_panel && matches!(q.source, Source::Image(_)))
        .expect("scaled image quad");
    assert_eq!(iq.corners[2][1] - iq.corners[1][1], 40 * 64);
    assert!(((iq.corners[1][0] - iq.corners[0][0]) - 39 * 64).abs() <= 64);
}

#[test]
fn late_register_image_sizes_discovers_css_urls_and_refreshes_cover_uvs() {
    use gemdota_ui::{Ui, draw::Source};
    use heatel::panorama::{Attribute, Layout, Panel as Xml, StyleInclude, parse_css};

    let layout = Layout {
        styles: vec![StyleInclude {
            path: "s2r://panorama/styles/test.css".into(),
        }],
        scripts: Vec::new(),
        snippets: Vec::new(),
        root: Some(Xml {
            kind: "Panel".into(),
            id: Some("Root".into()),
            children: vec![
                Xml {
                    kind: "Panel".into(),
                    id: Some("Portrait".into()),
                    classes: vec!["QueuePortrait".into()],
                    ..Xml::default()
                },
                Xml {
                    kind: "Image".into(),
                    id: Some("AutoIcon".into()),
                    attributes: vec![
                        Attribute {
                            name: "src".into(),
                            value: "s2r://panorama/images/test_icon_png.vtex".into(),
                        },
                        Attribute {
                            name: "scaling".into(),
                            value: "stretch-to-fit-preserve-aspect".into(),
                        },
                    ],
                    ..Xml::default()
                },
            ],
            ..Xml::default()
        }),
    };
    let css = parse_css(
        r#"
        #Root { width: 1920px; height: 1080px; }
        #Portrait {
            width: 492px;
            height: 345px;
            background-image: url("s2r://panorama/images/textures/playtabbg_bots_psd.vtex");
            background-size: cover;
            background-position: 50% 13%;
            opacity-mask: url("s2r://panorama/images/masks/softedge_box_png.vtex") 1.0;
        }
        #AutoIcon { height: 40px; }
        "#,
    )
    .unwrap();
    let mut ui = Ui::from_styles(
        DocumentId::new(903).unwrap(),
        Viewport::new(1920, 1080).unwrap(),
        layout,
        |_| Ok(css.clone()),
    )
    .unwrap();

    // `stock_image_paths` must discover plain-CSS background-image, opacity-mask, and XML src.
    let paths = ui.stock_image_paths();
    for expected in [
        "panorama/images/textures/playtabbg_bots_psd.vtex",
        "panorama/images/masks/softedge_box_png.vtex",
        "panorama/images/test_icon_png.vtex",
    ] {
        assert!(
            paths.iter().any(|p| p == expected),
            "stock_image_paths missing {expected}: {paths:?}"
        );
    }

    // Before dimensions arrive, DrawList stretches the cover quad with full [0,0,65536,65536] UVs.
    let mut list = ui.draw_list();
    let portrait_id = ui.resolve(ui.root(), "Portrait").unwrap();
    let before = list
        .quads()
        .iter()
        .find(|q| q.panel == portrait_id && matches!(q.source, Source::Image(_)))
        .expect("portrait quad before");
    assert_eq!(before.uv_q16, [0, 0, 65_536, 65_536]);

    // Late shard arrival registers dimensions: DrawList::refresh must rebuild with cropped UVs
    // and <Image> must re-measure its intrinsic width from the registered aspect ratio.
    assert!(ui.register_image_sizes([
        (
            "panorama/images/textures/playtabbg_bots_psd.vtex",
            [595, 992]
        ),
        ("panorama/images/test_icon_png.vtex", [80, 40]),
    ]));
    assert!(!ui.register_image_sizes([(
        "panorama/images/textures/playtabbg_bots_psd.vtex",
        [595, 992]
    ),]));
    list.refresh(&ui);
    let after = list
        .quads()
        .iter()
        .find(|q| q.panel == portrait_id && matches!(q.source, Source::Image(_)))
        .expect("portrait quad after");
    assert_eq!(after.uv_q16[0], 0);
    assert_eq!(after.uv_q16[2], 65_536);
    assert!(
        after.uv_q16[1] > 0 && after.uv_q16[3] < 65_536,
        "expected vertical cover crop for 595x992 in 492x345 box, got {:?}",
        after.uv_q16
    );
    let icon_id = ui.resolve(ui.root(), "AutoIcon").unwrap();
    assert_eq!(
        ui.panel(icon_id).unwrap().geometry.rect.size,
        [U::px(80), U::px(40)]
    );
}

#[test]
fn stock_aghs_aspect_health_mana_gradients_and_localized_html_tokens_work_end_to_end() {
    use gemdota_gpu_types::overlay::PaintSource;
    use gemdota_ui::{
        Target,
        draw::{Panorama, Source},
        hud::{Details, Edge, Tooltip, TooltipBody},
    };

    let mut hud = Hud::mount(mount(902), 6).unwrap();
    hud.ui.register_image_size(
        "panorama/images/hud/reborn/aghsstatus_scepter_psd.vtex",
        [57, 58],
    );
    hud.ui.register_image_size(
        "panorama/images/hud/reborn/aghsstatus_shard_psd.vtex",
        [61, 34],
    );
    let loc = &install().locale;
    let slots = vec![AbilitySlot::default(); 4];
    let button = hud.ability_buttons().next().unwrap();
    let tip = Tooltip {
        target: Target {
            panel: button,
            action: None,
        },
        side: Edge::Above,
        body: TooltipBody::Ability(Details {
            name: Some(
                loc.token("DOTA_Tooltip_ability_axe_berserkers_call")
                    .unwrap(),
            ),
            immunity: Some(loc.token("DOTA_ToolTip_PiercesSpellImmunity_Yes").unwrap()),
            dispel: Some(loc.token("DOTA_ToolTip_Dispellable_No").unwrap()),
            ..Details::default()
        }),
    };
    let facts = HudFacts {
        abilities: &slots,
        hero: Some(HeroStats {
            experience: Ratio::fraction(1, 2),
            ..axe()
        }),
        gold: 1080,
        tooltip: Some(&tip),
        ..Default::default()
    };
    hud.bind(UiTime::ZERO, &facts).unwrap();
    hud.ui.present(UiTime::from_micros(500_000)).unwrap();
    let list = hud.ui.draw_list();

    let center = hud.ui.resolve(hud.ui.root(), "center_block").unwrap();
    let invoker_aghs = hud.ui.resolve(center, "InvokerAghsStatusContainer").ok();
    let aghs = hud
        .ui
        .descendants(center)
        .unwrap()
        .iter()
        .find_map(|p| {
            (p.name.as_deref() == Some("AghsStatusContainer") && p.parent != invoker_aghs)
                .then_some(p.id)
        })
        .unwrap();
    let scepter = hud.ui.resolve(aghs, "AghsStatusScepter").unwrap();
    let shard = hud.ui.resolve(aghs, "AghsStatusShard").unwrap();
    for (label, panel, nw, nh) in [
        ("scepter", scepter, 57_i64, 58_i64),
        ("shard", shard, 61, 34),
    ] {
        let q = list
            .quads()
            .iter()
            .find(|q| q.panel == panel && matches!(q.source, Source::Image(_)))
            .unwrap_or_else(|| panic!("missing {label} quad"));
        let w = i64::from(q.corners[1][0] - q.corners[0][0]);
        let h = i64::from(q.corners[2][1] - q.corners[1][1]);
        assert!(
            w > 0 && h > 0 && (w * nh - h * nw).abs() * 20 <= h * nw,
            "{label} stretched: {w}x{h} vs {nw}:{nh}"
        );
    }

    let mut panorama = Panorama::new(&list, 512).unwrap();
    let cut = panorama.prepare(&list, |_| None).unwrap();
    let bars = hud.ui.resolve(hud.ui.root(), "health_mana").unwrap();
    let hp_left = hud.ui.resolve(bars, "HealthProgress_Left").unwrap();
    let mp_left = hud.ui.resolve(bars, "ManaProgress_Left").unwrap();
    let hp_idx = list
        .quads()
        .iter()
        .position(|q| q.panel == hp_left && matches!(q.source, Source::Gradient(_)))
        .expect("HealthProgress_Left gradient quad");
    let mp_idx = list
        .quads()
        .iter()
        .position(|q| q.panel == mp_left && matches!(q.source, Source::Gradient(_)))
        .expect("ManaProgress_Left gradient quad");
    let gpu_quad = |idx: usize| {
        cut.ranges()
            .find_map(|r| {
                let first = r.first as usize;
                (idx >= first && idx < first + r.items.len()).then(|| &r.items[idx - first])
            })
            .expect("gpu quad")
    };
    let PaintSource::Gradient(hp_g) = gpu_quad(hp_idx).source else {
        panic!("HealthProgress_Left missing PaintSource::Gradient");
    };
    let PaintSource::Gradient(mp_g) = gpu_quad(mp_idx).source else {
        panic!("ManaProgress_Left missing PaintSource::Gradient");
    };
    let hp_stop = cut.gradients()[hp_g as usize].stops[0].srgb;
    let mp_stop = cut.gradients()[mp_g as usize].stops[0].srgb;
    assert!(hp_stop[1] > hp_stop[0] && hp_stop[1] > hp_stop[2]);
    assert!(mp_stop[2] > mp_stop[0]);

    // Localized HTML inside UiText::Token parses <font color=...> cleanly with color runs.
    let tip_win = hud
        .ui
        .resolve(hud.ui.root(), "DOTATooltipAbilityWindow")
        .unwrap();
    let imm = hud
        .ui
        .panel(hud.ui.resolve(tip_win, "AbilitySpellImmunityType").unwrap())
        .unwrap();
    let imm_text = imm.text.as_deref().unwrap();
    assert!(!imm_text.contains("<font"), "raw HTML leaked: {imm_text}");
    assert!(
        imm_text.ends_with("Yes"),
        "unexpected immunity text: {imm_text}"
    );
    assert!(
        imm.runs
            .iter()
            .any(|r| r.style.color == [0x70, 0xEA, 0x72, 255])
    );
}

#[test]
fn all_stock_hud_and_tooltip_css_gradients_parse_without_error() {
    use gemdota_ui::gradient::parse_gradient;
    use heatel::panorama::read_style;

    let data = install();
    let mut vars: std::collections::BTreeMap<String, String> = std::collections::BTreeMap::new();
    let sheets = [
        "panorama/styles/dotastyles.vcss_c",
        "panorama/styles/hudstyles.vcss_c",
        "panorama/styles/hud/hud_reborn.vcss_c",
        "panorama/styles/hud/dota_hud_health_mana.vcss_c",
        "panorama/styles/hud/dota_hud_xp.vcss_c",
        "panorama/styles/hud/dota_hud_top_bar.vcss_c",
        "panorama/styles/hud/dota_hud_ability_panel.vcss_c",
        "panorama/styles/hud/dota_hud_stat_branch.vcss_c",
        "panorama/styles/hud/dota_hud_aghs_status_display.vcss_c",
        "panorama/styles/hud/dota_hud_buff.vcss_c",
        "panorama/styles/hud/dota_hud_courier.vcss_c",
        "panorama/styles/hud/tooltip_gold.vcss_c",
        "panorama/styles/hud/tooltip_glyph.vcss_c",
        "panorama/styles/tooltips/tooltip_base.vcss_c",
        "panorama/styles/tooltips/tooltip_ability.vcss_c",
        "panorama/styles/tooltips/tooltip_buff.vcss_c",
        "panorama/styles/tooltips/tooltip_radar.vcss_c",
        "panorama/styles/ability_details.vcss_c",
    ];
    for path in sheets {
        if let Some(bytes) = data.read(path)
            && let Ok(css) = read_style(&bytes)
        {
            for d in css.defines {
                vars.insert(d.name, d.value);
            }
        }
    }
    let substitute = |input: &str| -> String {
        let mut out = String::with_capacity(input.len());
        let bytes = input.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            if bytes[i].is_ascii_alphabetic() || bytes[i] == b'_' {
                let start = i;
                while i < bytes.len()
                    && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_' || bytes[i] == b'-')
                {
                    i += 1;
                }
                let word = &input[start..i];
                if let Some(val) = vars.get(word) {
                    out.push_str(val);
                } else {
                    out.push_str(word);
                }
            } else {
                let ch = input[i..].chars().next().unwrap();
                out.push(ch);
                i += ch.len_utf8();
            }
        }
        out
    };
    let mut total = 0usize;
    let mut failed = Vec::new();
    for path in sheets {
        let Some(bytes) = data.read(path) else {
            continue;
        };
        let css = read_style(&bytes).unwrap();
        for rule in &css.rules {
            for prop in &rule.declarations {
                if prop.value.contains("gradient(") || prop.value.contains("gradient (") {
                    total += 1;
                    let resolved = substitute(&substitute(&prop.value));
                    if parse_gradient(&resolved).is_none() {
                        failed.push((path, prop.property.clone(), resolved));
                    }
                }
            }
        }
    }
    assert!(total > 100, "expected >100 stock gradients, got {total}");
    assert!(failed.is_empty(), "failed gradients: {failed:#?}");
}

#[test]
fn settings_enum_buttons_resolve_styles_under_sub_layout_scoping() {
    use gemdota_ui::menu::{FieldKind, Settings};
    let screen = Settings::mount(mount(39), |key| {
        matches!(
            key,
            "dota_minimap_position_option" | "dota_player_units_auto_attack_mode"
        )
    })
    .unwrap();
    let check_enum = |name: &str, expected_margin_bottom_px: i32| {
        let field = screen
            .fields()
            .iter()
            .find(|f| f.name == name)
            .unwrap_or_else(|| panic!("missing enum field {name}"));
        let FieldKind::Choice(options) = &field.kind else {
            panic!("expected DOTASettingsEnum Choice field for {name}");
        };
        assert!(!options.is_empty());
        for &(opt_id, _) in options {
            let p = screen.ui.panel(opt_id).unwrap();
            assert!(
                p.classes.iter().any(|c| c == "EnumButton"),
                "{name}: option panel should have EnumButton class"
            );
            assert!(
                p.geometry.rect.size[0].raw() > 0 && p.geometry.rect.size[1].raw() > 0,
                "{name}: EnumButton must lay out with non-zero dimensions: {:?}",
                p.geometry.rect
            );
            assert_eq!(
                p.style.layout.max[0],
                gemdota_ui::Length::Px(U::px(200)),
                "{name}: .EnumButton max-width: 200px from popup_settings_reborn.vcss_c must apply"
            );
            assert_eq!(
                p.style.layout.margin[2],
                gemdota_ui::Length::Px(U::px(expected_margin_bottom_px)),
                "{name}: expected margin-bottom: {expected_margin_bottom_px}px under sub-layout CSS scoping"
            );
        }
    };
    // Declarative settings.css normalizes DOTASettingsEnum .EnumButton to match stock `.EnumButton` (2px bottom margin)
    // and reparents authored RadioButtons into template `#values`.
    check_enum("dota_player_units_auto_attack_mode", 2);
    check_enum("dota_minimap_position_option", 2);
    let aa_field = screen
        .fields()
        .iter()
        .find(|f| f.name == "dota_player_units_auto_attack_mode")
        .unwrap();
    let values = screen.ui.resolve(aa_field.panel, "values").unwrap();
    if let FieldKind::Choice(options) = &aa_field.kind {
        for &(opt_id, _) in options {
            assert_eq!(
                screen.ui.panel(opt_id).unwrap().parent,
                Some(values),
                "DOTASettingsEnum authored RadioButtons must mount inside template #values"
            );
        }
    }
}

#[test]
fn settings_vsync_toggle_respects_host_capability_gating() {
    use gemdota_ui::menu::{FieldKind, SettingValue, Settings};
    let mut native = Settings::mount(mount(40), |key| {
        matches!(key, "VSyncToggle" | "volume" | "HeroAttack")
    })
    .unwrap();
    let vsync = native
        .field_by_name("VSyncToggle")
        .expect("VSyncToggle must be mounted when host supports present-mode selection")
        .clone();
    assert_eq!(vsync.kind, FieldKind::Check);
    native.set(vsync.panel, SettingValue::Check(true)).unwrap();
    native.ui.flush();
    assert!(native.ui.panel(vsync.panel).unwrap().state.selected);
    native.set(vsync.panel, SettingValue::Check(false)).unwrap();
    native.ui.flush();
    assert!(!native.ui.panel(vsync.panel).unwrap().state.selected);

    let web = Settings::mount(mount(41), |key| matches!(key, "volume" | "HeroAttack")).unwrap();
    assert!(
        web.field_by_name("VSyncToggle").is_none(),
        "VSyncToggle must be hidden when host exposes no present-mode capability (Web)"
    );
}

#[test]
fn settings_that_are_left_out_take_their_headings_lines_and_locks_along() {
    use gemdota_ui::{Pointer, PointerEvent, menu::Settings};
    let mut screen = Settings::mount(mount(48), |_| true).unwrap();
    let offered = [
        "DisplayModeDropDown",
        "VSyncToggle",
        "volume",
        "dota_smart_doubletap",
    ];
    let idle = [
        ("DisplayModeDropDown", "fullscreen"),
        ("DisplayModeDropDown", "coop_fullscreen"),
    ];
    screen
        .show_only(|name| offered.contains(&name), &idle)
        .unwrap();
    screen
        .select(screen.section_by_name("GraphicsSection").unwrap())
        .unwrap();
    screen
        .sync_dependent_states(false, false, false, ["1", "0", "0"], false)
        .unwrap();
    screen.ui.flush();
    let modes = screen.field_by_name("DisplayModeDropDown").unwrap().panel;
    let list = screen.ui.panel(modes).unwrap().geometry.bounds();
    let place = std::array::from_fn(|n| U::from_raw(list.origin[n].raw() + list.size[n].raw() / 2));
    let now = UiTime::from_micros(200_000);
    for event in [PointerEvent::Down(place), PointerEvent::Up(place)] {
        screen.ui.pointer(now, Pointer::Mouse, event).unwrap();
    }
    screen.ui.flush();
    let ui = &screen.ui;
    let shown: Vec<_> = screen
        .sections()
        .iter()
        .flat_map(|&(section, _)| ui.descendants(section).unwrap())
        .filter(|row| row.geometry.visible)
        .collect();
    let has_class = |row: &gemdota_ui::Panel, start: &str| {
        row.classes.iter().any(|class| class.starts_with(start))
    };
    let headings = shown.iter().filter(|row| {
        has_class(row, "SettingsSectionSubSubtitle") || has_class(row, "HorizontalRadioGroupTitle")
    });
    let headings: Vec<_> = headings.filter_map(|row| row.text.as_deref()).collect();
    assert_eq!(headings, ["DOUBLE TAP", "RESOLUTION"]);
    let lines = shown
        .iter()
        .filter(|row| has_class(row, "SettingsSectionDivider"));
    assert_eq!(lines.count(), 0);
    let radios = shown.iter().filter(|row| row.kind == "RadioButton");
    assert_eq!(radios.count(), 0);
    let options = ui
        .dropdown_options(modes)
        .unwrap()
        .iter()
        .map(|&id| ui.panel(id).unwrap());
    let options = options.filter(|row| row.geometry.visible);
    let options: Vec<_> = options.filter_map(|row| row.name.as_deref()).collect();
    assert_eq!(options, ["window", "no_border"]);
    // They are locked by a choice that is not there any more.
    for name in ["CustomVideoResolution", "AdvancedVideo"] {
        let panel = ui.resolve(ui.root(), name).unwrap();
        assert!(!ui.panel(panel).unwrap().state.disabled, "{name}");
    }
}

/// Filmed in build 7029: a third of the way is a third of what is left of the bar beside the knob, 277.5
/// pixels of 849.
#[test]
fn the_knob_of_a_slider_goes_from_edge_to_edge_and_is_taken_by_its_middle() {
    use gemdota_ui::menu::{Amount, SettingValue, Settings};
    let mut screen = Settings::mount(mount(48), |_| true).unwrap();
    let field = screen.field_by_name("fps_max").unwrap().panel;
    for (value, share) in [(60, 0.0), (120, 1.0 / 3.0), (240, 1.0)] {
        let value = Amount::from_millis(value * 1000);
        screen.set(field, SettingValue::Slider(value)).unwrap();
        screen.ui.flush();
        let bounds = |name: &str| {
            let id = screen.ui.resolve(field, name).unwrap();
            screen.ui.panel(id).unwrap().geometry.bounds()
        };
        let [bar, knob] = ["Slider", "SliderThumb"].map(bounds);
        assert_eq!(knob.size, [16, 30].map(U::px));
        let way = f64::from((bar.size[0] - knob.size[0]).raw());
        let gone = f64::from((knob.origin[0] - bar.origin[0]).raw());
        assert!((gone - way * share).abs() < 64.0, "{gone} of {way}");
        let middle =
            std::array::from_fn(|n| U::from_raw(knob.origin[n].raw() + knob.size[n].raw() / 2));
        let taken = screen.slider_value_at(field, middle).unwrap().millis();
        assert!((taken - value.millis()).abs() < 300, "{taken}");
    }
}

#[test]
fn the_preview_of_the_minimap_shows_the_marks_of_alt_under_the_pointer() {
    use gemdota_ui::{Pointer, PointerEvent, menu::Settings};
    let mut screen = Settings::mount(mount(48), |_| true).unwrap();
    screen
        .show_only(|name| name == "dota_minimap_background_option", &[])
        .unwrap();
    screen.ui.flush();
    let [preview, key] = ["MinimapPreview", "AltKeycontainer"]
        .map(|name| screen.ui.resolve(screen.ui.root(), name).unwrap());
    let key = screen.ui.panel(key).unwrap().geometry;
    assert!(key.visible);
    let key = key.bounds();
    let middle = std::array::from_fn(|n| U::from_raw(key.origin[n].raw() + key.size[n].raw() / 2));
    let mut classes = |place| {
        let now = UiTime::from_micros(200_000);
        screen
            .ui
            .pointer(now, Pointer::Mouse, PointerEvent::Move(place))
            .unwrap();
        screen.follow_pointer().unwrap();
        let shown = &screen.ui.panel(preview).unwrap().classes;
        ["AltUp", "AltDown"].map(|class| shown.iter().any(|own| own == class))
    };
    assert_eq!(classes([U::ZERO; 2]), [true, false]);
    assert_eq!(classes(middle), [false, true]);
    assert_eq!(classes([U::ZERO; 2]), [true, false]);
}

#[test]
fn settings_mounts_full_stock_reborn_sections_and_stays_within_container() {
    use gemdota_ui::menu::Settings;
    let mut screen = Settings::mount(mount(48), |_| true).unwrap();
    let section_ids: Vec<String> = screen
        .sections()
        .iter()
        .map(|&(sec, _)| {
            screen
                .ui
                .panel(sec)
                .unwrap()
                .name
                .as_deref()
                .unwrap_or("?")
                .to_owned()
        })
        .collect();
    for expected in [
        "HotkeysSection",
        "OptionsSection",
        "GraphicsSection",
        "AudioSection",
        "CommunicationWheelSection",
        "SocialSection",
        "SpectatorHotkeysSection",
        "LanguageSection",
    ] {
        assert!(
            section_ids.iter().any(|s| s == expected),
            "full stock Settings must mount {expected}, got: {section_ids:?}"
        );
    }
    for forbidden in [
        "NewSection",
        "LabsSection",
        "AccountSection",
        "ReloadPageButton",
    ] {
        assert!(
            screen.ui.resolve(screen.ui.root(), forbidden).is_err(),
            "Valve online/debug chrome {forbidden} must not be mounted in Settings"
        );
    }
    let vsync = screen.ui.resolve(screen.ui.root(), "VSyncToggle").unwrap();
    let vp = screen.ui.panel(vsync).unwrap();
    assert!(
        vp.geometry.visible && vp.geometry.rect.size[0] >= U::px(60),
        "VSyncToggle inside fit-children flow container must not collapse to zero width: {:?}",
        vp.geometry.rect
    );
    assert!(
        screen
            .ui
            .descendants(vsync)
            .unwrap()
            .iter()
            .any(|c| c.geometry.visible
                && c.classes.iter().any(|cl| cl == "TickBox")
                && c.geometry.rect.size[0] >= U::px(16)),
        "VSyncToggle must display a non-zero visible .TickBox child"
    );
    // Every section keeps its visible `.SettingsSectionTitle` heading.
    for &(sec, _) in screen.sections() {
        assert!(
            screen.ui.descendants(sec).unwrap().iter().any(|c| {
                c.geometry.visible
                    && c.classes.iter().any(|cl| cl == "SettingsSectionTitle")
                    && c.text.as_deref().is_some_and(|t| !t.is_empty())
            }),
            "section {:?} missing visible .SettingsSectionTitle heading",
            screen.ui.panel(sec).unwrap().name
        );
    }
    // Full stock Settings mounts all core controls without pruning.
    for required in [
        "AbilityBarSettings",
        "AbilityPrimary1",
        "Inventory1",
        "UseNativeResolution",
        "UseCustomResolution",
        "UseBasicVideoButton",
        "UseAdvancedVideoButton",
        "VideoPresetsSlider",
        "NormalMapToggle",
        "GrassToggle",
        "FSRToggle",
        "TextureEnum",
        "ParticleEnum",
        "ShadowEnum",
        "RenderQuality",
        "FpsMaxSlider",
        "MinimapPreview",
        "HealthbarsPreview",
        "SoundDeviceDropDown",
        "SpeakerConfig",
    ] {
        assert!(
            screen.ui.resolve(screen.ui.root(), required).is_ok(),
            "full stock Settings control {required} must be mounted (zero pruning)"
        );
    }
    // Live search filtering narrows visible subsections and clears cleanly.
    screen.set_search("vsync").unwrap();
    screen.ui.flush();
    assert!(
        screen
            .ui
            .panel(
                screen
                    .ui
                    .resolve(screen.ui.root(), "GraphicsSection")
                    .unwrap()
            )
            .unwrap()
            .geometry
            .visible
    );
    assert!(
        !screen
            .ui
            .panel(screen.ui.resolve(screen.ui.root(), "AudioSection").unwrap())
            .unwrap()
            .geometry
            .visible
    );
    screen.set_search("").unwrap();
    screen.ui.flush();
    assert!(
        screen
            .ui
            .panel(screen.ui.resolve(screen.ui.root(), "AudioSection").unwrap())
            .unwrap()
            .geometry
            .visible
    );
    // Zero unresolved #token strings in any visible label.
    let raw_tokens: Vec<(Option<String>, String)> = screen
        .ui
        .panels()
        .iter()
        .filter(|p| p.geometry.visible)
        .filter_map(|p| {
            let t = p.text.as_deref()?;
            t.starts_with('#').then(|| (p.name.clone(), t.to_owned()))
        })
        .collect();
    assert!(
        raw_tokens.is_empty(),
        "Settings rendered unresolved #token strings: {raw_tokens:?}"
    );
    let container_id = screen
        .ui
        .resolve(screen.ui.root(), "SettingsContainer")
        .unwrap();
    let container = screen.ui.panel(container_id).unwrap().geometry.rect;
    let container_right = container.origin[0] + container.size[0];
    let body = screen.ui.resolve(screen.ui.root(), "SettingsBody").unwrap();
    let body_rect = screen.ui.panel(body).unwrap().geometry.rect;
    assert!(
        body_rect.origin[0] + body_rect.size[0] <= container_right + U::px(1),
        "#SettingsBody overflows #SettingsContainer: body={body_rect:?} container={container:?}"
    );
    for child in screen.ui.descendants(body).unwrap() {
        if child.geometry.visible && child.geometry.rect.size[0] > U::ZERO {
            let right = child.geometry.rect.origin[0] + child.geometry.rect.size[0];
            assert!(
                right <= container_right + U::px(2),
                "Settings descendant {:?} ({}) overflows #SettingsContainer: rect={:?} container={:?}",
                child.name,
                child.kind,
                child.geometry.rect,
                container
            );
        }
    }
}

#[test]
fn pick_supports_captains_mode_draft_team_slots_and_hero_search() {
    use gemdota_ui::{
        PlayerText, Pointer, PointerEvent,
        menu::{
            Attribute, Availability, CaptainsDraftView, DraftStage, Hero, HeroPick, PickAction,
            PickSlot, PickView,
        },
    };
    let roster = [
        ("axe", Attribute::Strength),
        ("pudge", Attribute::Strength),
        ("faceless_void", Attribute::Agility),
        ("phoenix", Attribute::Universal),
    ]
    .into_iter()
    .enumerate()
    .map(|(i, (key, attribute))| Hero {
        id: gemdota_ui::hud::HeroId::new(1 + i as u32).unwrap(),
        attribute,
        name: install()
            .locale
            .token(&format!("npc_dota_hero_{key}:n"))
            .unwrap(),
        portrait: None,
        stats: None,
    })
    .collect::<Vec<_>>();
    let mut screen = HeroPick::mount(mount(42), &roster).unwrap();
    let facts = [Availability::Available; 4];
    let at = UiTime::from_micros;

    // 1. Live hero search filter: "pud" matches Pudge and hides Axe/Void/Phoenix.
    screen
        .bind(
            at(0),
            PickView {
                availability: &facts,
                inspected: None,
                can_lock: false,
                locked: false,
                remaining_seconds: 30,
                revision: 1,
                search_query: "pud",
                slots: &[],
                captains: None,
            },
        )
        .unwrap();
    assert!(
        screen
            .ui
            .panel(screen.card(roster[1].id).unwrap())
            .unwrap()
            .geometry
            .visible
    );
    assert!(
        !screen
            .ui
            .panel(screen.card(roster[0].id).unwrap())
            .unwrap()
            .geometry
            .visible
    );

    // 2. Captains Mode CaptainPick -> clicking BecomeCaptain activates PickAction::BecomeCaptain.
    let mut slots = vec![PickSlot::default(); 10];
    slots[0] = PickSlot {
        player: Some(PlayerText::new("CaptainRad").unwrap()),
        hero: None,
        local: true,
        captain: true,
    };
    screen
        .bind(
            at(10),
            PickView {
                availability: &facts,
                inspected: None,
                can_lock: false,
                locked: false,
                remaining_seconds: 25,
                revision: 2,
                search_query: "",
                slots: &slots,
                captains: Some(CaptainsDraftView {
                    stage: DraftStage::CaptainsCaptainPick {
                        team_needs_captain: true,
                    },
                    radiant_reserve_seconds: 130,
                    dire_reserve_seconds: 130,
                    local_team_picks: &[],
                }),
            },
        )
        .unwrap();
    screen.ui.present(at(1_000_000)).unwrap();
    let slot0 = screen
        .ui
        .resolve(screen.ui.root(), "TeamPickSlot0")
        .unwrap();
    assert!(screen.ui.panel(slot0).unwrap().geometry.visible);
    assert!(
        screen
            .ui
            .panel(slot0)
            .unwrap()
            .classes
            .iter()
            .any(|c| c == "IsLocalPlayerPawn")
    );
    assert!(
        screen
            .ui
            .panel(slot0)
            .unwrap()
            .classes
            .iter()
            .any(|c| c == "IsCaptain")
    );
    let cap_btn = screen
        .ui
        .resolve(screen.ui.root(), "CaptainsModeBecomeCaptainButton")
        .unwrap();
    let cap_geom = screen.ui.panel(cap_btn).unwrap().geometry;
    assert!(cap_geom.visible && cap_geom.hittable);
    let cap_pt = cap_geom.bounds().origin.map(|x| x + U::px(8));
    screen
        .ui
        .pointer(at(1_000_001), Pointer::Mouse, PointerEvent::Down(cap_pt))
        .unwrap();
    let cap_hit = screen
        .ui
        .pointer(at(1_000_002), Pointer::Mouse, PointerEvent::Up(cap_pt))
        .unwrap()
        .activate
        .unwrap();
    assert_eq!(screen.action(cap_hit), Some(PickAction::BecomeCaptain));

    // 3. Captains Mode Ban -> inspecting Axe and clicking CaptainsModeBanButton emits CmBan(Axe).
    screen
        .bind(
            at(1_000_010),
            PickView {
                availability: &facts,
                inspected: Some(roster[0].id),
                can_lock: true,
                locked: false,
                remaining_seconds: 20,
                revision: 3,
                search_query: "",
                slots: &slots,
                captains: Some(CaptainsDraftView {
                    stage: DraftStage::CaptainsBan {
                        local_is_captain: true,
                        local_team_active: true,
                    },
                    radiant_reserve_seconds: 120,
                    dire_reserve_seconds: 130,
                    local_team_picks: &[],
                }),
            },
        )
        .unwrap();
    screen.ui.present(at(2_000_000)).unwrap();
    let ban_btn = screen
        .ui
        .resolve(screen.ui.root(), "CaptainsModeBanButton")
        .unwrap();
    let ban_geom = screen.ui.panel(ban_btn).unwrap().geometry;
    assert!(ban_geom.visible && ban_geom.hittable);
    let ban_pt = ban_geom.bounds().origin.map(|x| x + U::px(8));
    screen
        .ui
        .pointer(at(2_000_001), Pointer::Mouse, PointerEvent::Down(ban_pt))
        .unwrap();
    let ban_hit = screen
        .ui
        .pointer(at(2_000_002), Pointer::Mouse, PointerEvent::Up(ban_pt))
        .unwrap()
        .activate
        .unwrap();
    assert_eq!(
        screen.action(ban_hit),
        Some(PickAction::CmBan(roster[0].id))
    );

    // 4. Captains Mode Pick -> inspecting Pudge and clicking CaptainsModeSelectButton emits CmPick(Pudge).
    let facts_banned = [
        Availability::Banned,
        Availability::Available,
        Availability::Available,
        Availability::Available,
    ];
    screen
        .bind(
            at(2_000_010),
            PickView {
                availability: &facts_banned,
                inspected: Some(roster[1].id),
                can_lock: true,
                locked: false,
                remaining_seconds: 18,
                revision: 4,
                search_query: "",
                slots: &slots,
                captains: Some(CaptainsDraftView {
                    stage: DraftStage::CaptainsPick {
                        local_is_captain: true,
                        local_team_active: true,
                    },
                    radiant_reserve_seconds: 115,
                    dire_reserve_seconds: 130,
                    local_team_picks: &[],
                }),
            },
        )
        .unwrap();
    screen.ui.present(at(3_000_000)).unwrap();
    let sel_btn = screen
        .ui
        .resolve(screen.ui.root(), "CaptainsModeSelectButton")
        .unwrap();
    let sel_geom = screen.ui.panel(sel_btn).unwrap().geometry;
    assert!(sel_geom.visible && sel_geom.hittable);
    let sel_pt = sel_geom.bounds().origin.map(|x| x + U::px(8));
    screen
        .ui
        .pointer(at(3_000_001), Pointer::Mouse, PointerEvent::Down(sel_pt))
        .unwrap();
    let sel_hit = screen
        .ui
        .pointer(at(3_000_002), Pointer::Mouse, PointerEvent::Up(sel_pt))
        .unwrap()
        .activate
        .unwrap();
    assert_eq!(
        screen.action(sel_hit),
        Some(PickAction::CmPick(roster[1].id))
    );
}

#[test]
fn stock_transport_dropdowns_open_select_and_never_overflow_buttons() {
    use gemdota_ui::{
        ActionId, Pointer, PointerEvent, UiTime,
        hud::{HudFacts, TransportPerspective, TransportView},
    };
    let at = UiTime::from_micros;
    let center = |r: gemdota_ui::Rect| {
        [
            U::from_raw(r.origin[0].raw() + r.size[0].raw() / 2),
            U::from_raw(r.origin[1].raw() + r.size[1].raw() / 2),
        ]
    };
    let mut hud = Hud::mount(mount(52), 6).unwrap();
    let view = TransportView {
        visible: true,
        can_pause: true,
        can_seek: true,
        can_rate: true,
        speed_quarters: 4,
        perspective: TransportPerspective::Spectator,
        allow_radiant: true,
        allow_dire: true,
        allow_spectator: true,
        play_pause: Some(ActionId::new(1, 1)),
        speed_less: Some(ActionId::new(2, 1)),
        speed_more: Some(ActionId::new(3, 1)),
        speed_steps: std::array::from_fn(|i| Some(ActionId::new(10 + i as u32, 1))),
        persp_radiant: Some(ActionId::new(20, 1)),
        persp_dire: Some(ActionId::new(21, 1)),
        persp_spectator: Some(ActionId::new(22, 1)),
        ..Default::default()
    };
    hud.bind(
        at(100),
        &HudFacts {
            transport: view,
            ..Default::default()
        },
    )
    .unwrap();
    hud.ui.present(at(100)).unwrap();

    let host = hud.ui.resolve(hud.ui.root(), "spectator_options").unwrap();
    let speed_more = hud.ui.resolve(host, "SpeedMore").unwrap();
    let speed_less = hud.ui.resolve(host, "SpeedLess").unwrap();
    let sm_parent = hud.ui.panel(speed_more).unwrap().parent.unwrap();
    let sl_parent = hud.ui.panel(speed_less).unwrap().parent.unwrap();
    assert_eq!(
        hud.ui.panel(sm_parent).unwrap().action,
        Some(ActionId::new(3, 1))
    );
    assert_eq!(
        hud.ui.panel(sl_parent).unwrap().action,
        Some(ActionId::new(2, 1))
    );
    let fog_dd = hud.ui.resolve(host, "FogDropDown").unwrap();
    let speed_dd = hud.ui.resolve(host, "SpeedDropdown").unwrap();
    assert_eq!(hud.ui.panel(fog_dd).unwrap().kind, "DropDown");
    assert_eq!(hud.ui.panel(speed_dd).unwrap().kind, "DropDown");

    // Verify camera_type displays camera mode (Free Camera), not FoW text.
    let status = hud.ui.resolve(host, "SpectatorStatus").unwrap();
    let status_texts: Vec<String> = hud
        .ui
        .descendants(status)
        .unwrap()
        .iter()
        .filter_map(|p| p.text.clone())
        .collect();
    assert!(
        status_texts
            .iter()
            .any(|t| t.to_ascii_lowercase().contains("free camera")),
        "expected Free Camera in SpectatorStatus, got {status_texts:?}"
    );

    // Every visible label inside a button/DropDown in #spectator_options must fit within its
    // container rect without spilling outside.
    for desc in hud.ui.descendants(host).unwrap() {
        if desc.kind == "Label" && desc.geometry.visible {
            let Some(parent_id) = desc.parent else {
                continue;
            };
            let parent = hud.ui.panel(parent_id).unwrap();
            if matches!(parent.kind.as_str(), "Button" | "TextButton" | "DropDown") {
                let p_rect = parent.geometry.rect;
                let l_rect = desc.geometry.rect;
                assert!(
                    l_rect.origin[1] + l_rect.size[1]
                        <= p_rect.origin[1] + p_rect.size[1] + U::px(2),
                    "label {:?} ({:?}) overflowed parent {:?} ({:?})",
                    desc.text,
                    l_rect,
                    parent.name,
                    p_rect
                );
            }
        }
    }

    // Open #FogDropDown and click #FogRadiant inside #FogDropDownDropDownMenu.
    let fog_menu = hud.ui.dropdown_menu(fog_dd).unwrap();
    let fog_center = center(hud.ui.panel(fog_dd).unwrap().geometry.rect);
    hud.ui
        .pointer(at(200), Pointer::Mouse, PointerEvent::Down(fog_center))
        .unwrap();
    hud.ui
        .pointer(at(210), Pointer::Mouse, PointerEvent::Up(fog_center))
        .unwrap();
    assert!(hud.ui.is_dropdown_open(fog_dd).unwrap());
    let fog_rad = hud.ui.resolve(fog_menu, "FogRadiant").unwrap();
    let rad_center = center(hud.ui.panel(fog_rad).unwrap().geometry.rect);
    hud.ui
        .pointer(at(220), Pointer::Mouse, PointerEvent::Down(rad_center))
        .unwrap();
    let pick = hud
        .ui
        .pointer(at(230), Pointer::Mouse, PointerEvent::Up(rad_center))
        .unwrap()
        .activate
        .expect("clicking FogRadiant must activate its action");
    assert_eq!(pick.panel, fog_rad);
    assert_eq!(pick.action, Some(ActionId::new(20, 1)));
    assert!(hud.ui.is_current(pick));
    assert!(!hud.ui.is_dropdown_open(fog_dd).unwrap());

    // Open #SpeedDropdown and select 2x.
    let speed_menu = hud.ui.dropdown_menu(speed_dd).unwrap();
    let speed_center = center(hud.ui.panel(speed_dd).unwrap().geometry.rect);
    hud.ui
        .pointer(at(300), Pointer::Mouse, PointerEvent::Down(speed_center))
        .unwrap();
    hud.ui
        .pointer(at(310), Pointer::Mouse, PointerEvent::Up(speed_center))
        .unwrap();
    assert!(hud.ui.is_dropdown_open(speed_dd).unwrap());
    let speed_2x = hud
        .ui
        .dropdown_options(speed_dd)
        .unwrap()
        .iter()
        .copied()
        .find(|&opt| hud.ui.panel(opt).unwrap().attr("speed") == Some("2"))
        .expect("stock 2x option in SpeedDropdown");
    assert_eq!(hud.ui.panel(speed_2x).unwrap().parent, Some(speed_menu));
    let s2_center = center(hud.ui.panel(speed_2x).unwrap().geometry.rect);
    hud.ui
        .pointer(at(320), Pointer::Mouse, PointerEvent::Down(s2_center))
        .unwrap();
    let sp_pick = hud
        .ui
        .pointer(at(330), Pointer::Mouse, PointerEvent::Up(s2_center))
        .unwrap()
        .activate
        .expect("clicking 2x option must activate its action");
    assert_eq!(sp_pick.action, Some(ActionId::new(13, 1)));
    assert!(hud.ui.is_current(sp_pick));
    assert!(!hud.ui.is_dropdown_open(speed_dd).unwrap());
}

#[test]
fn stock_stat_branch_hotkey_collapses_when_unbound_and_displays_bound_key() {
    use gemdota_ui::{
        UiTime, Visibility,
        hud::{HudFacts, TalentTreeView},
    };
    let at = UiTime::from_micros;
    let mut hud = Hud::mount(mount(53), 6).unwrap();
    // Unbound / spectating -> #StatBranchHotkey collapses to zero size.
    hud.bind(
        at(100),
        &HudFacts {
            talents: TalentTreeView {
                has_tree: true,
                hotkey: None,
                show_hotkey: false,
                ..Default::default()
            },
            ..Default::default()
        },
    )
    .unwrap();
    let hk = hud.ui.resolve(hud.ui.root(), "StatBranchHotkey").unwrap();
    let cb = hud.ui.resolve(hud.ui.root(), "center_block").unwrap();
    assert!(
        hud.ui
            .panel(cb)
            .unwrap()
            .classes
            .iter()
            .any(|c| c == "HideStatBranchHotkey")
    );
    assert_eq!(
        hud.ui.panel(hk).unwrap().style.layout.visibility,
        Visibility::Collapse
    );
    assert_eq!(
        hud.ui.panel(hk).unwrap().geometry.rect.size,
        [U::ZERO, U::ZERO]
    );

    // Controlled hero with bound LearnStats = "U" -> visible badge showing "U".
    hud.bind(
        at(200),
        &HudFacts {
            talents: TalentTreeView {
                has_tree: true,
                hotkey: Some("U".into()),
                show_hotkey: true,
                ..Default::default()
            },
            ..Default::default()
        },
    )
    .unwrap();
    assert!(
        !hud.ui
            .panel(cb)
            .unwrap()
            .classes
            .iter()
            .any(|c| c == "HideStatBranchHotkey")
    );
    assert_eq!(
        hud.ui.panel(hk).unwrap().style.layout.visibility,
        Visibility::Visible
    );
    assert!(hud.ui.panel(hk).unwrap().geometry.rect.size[0] >= U::px(14));
    assert!(
        hud.ui.panel(hk).unwrap().geometry.rect.size[0] <= U::px(18),
        "StatBranchHotkey must remain compact, got {:?}",
        hud.ui.panel(hk).unwrap().geometry.rect.size
    );
    assert!(
        hud.ui.panel(cb).unwrap().geometry.rect.size[0] < U::px(1200),
        "center_block must not stretch full-width when StatBranchHotkey is visible, got {:?}",
        hud.ui.panel(cb).unwrap().geometry.rect.size
    );
    assert_eq!(
        hud.ui
            .descendants(hk)
            .unwrap()
            .iter()
            .find(|p| p.kind == "Label")
            .and_then(|p| p.text.as_deref()),
        Some("U")
    );
}

#[test]
fn stock_innate_icon_boss_timers_and_quickbuy_overflow_bind_cleanly() {
    use gemdota_ui::{
        UiTime, Visibility,
        hud::{
            BossTimers, HudControls, HudFacts, ItemId, QuickBuySlot, QuickBuyView, RoshanStatus,
            RoshanTimer, ShopView, TormentorSide, TormentorStatus, TormentorTimer,
        },
    };
    let at = UiTime::from_micros;
    let mut hud = Hud::mount(mount(54), 6).unwrap();

    let qb_slot = |i: u32| QuickBuySlot {
        item: ItemId::new(i).unwrap(),
        icon: None,
        can_purchase: true,
        secret_shop: false,
        at_other_shop: false,
        out_of_stock: false,
    };

    // 1. Bind hero with innate, boss timers active, and <= 8 quickbuy slots (OverflowIndicator hidden).
    let two_slots: Vec<QuickBuySlot> = (1..=2).map(qb_slot).collect();
    hud.bind(
        at(100),
        &HudFacts {
            has_innate: Some(true),
            controls: HudControls {
                bosses: BossTimers {
                    roshan: Some(RoshanTimer {
                        status: RoshanStatus::Alive,
                        spectator: true,
                        pit: gemdota_ui::hud::RoshanPit::Top,
                        aegis_holder: None,
                        exact_seconds: None,
                        progress: None,
                        seconds: None,
                    }),
                    tormentor: Some(TormentorTimer {
                        status: TormentorStatus::NotSpawned,
                        side: Some(TormentorSide::Top),
                        progress: None,
                        seconds: None,
                    }),
                },
                ..Default::default()
            },
            shop: ShopView {
                quickbuy: QuickBuyView {
                    slots: &two_slots,
                    ..Default::default()
                },
                ..Default::default()
            },
            ..Default::default()
        },
    )
    .unwrap();

    // Verify #InnateIcon has child .HeroBackgroundImage and .InnateIcon with stock texture.
    let innate_icon = hud.innate_icon().unwrap();
    let innate_desc = hud.ui.descendants(innate_icon).unwrap();
    assert!(
        innate_desc
            .iter()
            .any(|p| p.classes.iter().any(|c| c == "HeroBackgroundImage")),
        "expected .HeroBackgroundImage inside #InnateIcon"
    );
    let icon_child = innate_desc
        .iter()
        .find(|p| p.classes.iter().any(|c| c == "InnateIcon"))
        .expect("expected .InnateIcon child inside #InnateIcon");
    assert!(
        icon_child.geometry.rect.size[0] > U::ZERO && icon_child.geometry.rect.size[1] > U::ZERO,
        "expected non-zero .InnateIcon rect: {:?}",
        icon_child.geometry.rect
    );
    let dl = hud.ui.draw_list();
    assert!(
        dl.quads().iter().any(|q| {
            q.panel == icon_child.id
                && matches!(
                    &q.source,
                    gemdota_ui::draw::Source::Image(gemdota_ui::ImageSource::Stock(path))
                        if path.contains("innate_icon_large")
                )
        }),
        "expected textured draw quad for .InnateIcon"
    );

    // Verify #RoshanTimer and #TormentorTimer mount at 70x70 with expected state classes.
    let roshan = hud.ui.resolve(hud.ui.root(), "RoshanTimer").unwrap();
    let tormentor = hud.ui.resolve(hud.ui.root(), "TormentorTimer").unwrap();
    assert_eq!(
        hud.ui.panel(roshan).unwrap().geometry.rect.size,
        [U::px(70), U::px(70)]
    );
    assert_eq!(
        hud.ui.panel(tormentor).unwrap().geometry.rect.size,
        [U::px(70), U::px(70)]
    );
    assert!(
        hud.ui
            .panel(roshan)
            .unwrap()
            .classes
            .iter()
            .any(|c| c == "RoshanAlive")
    );
    assert!(
        hud.ui
            .panel(tormentor)
            .unwrap()
            .classes
            .iter()
            .any(|c| c == "TormentorTop")
    );
    assert!(
        hud.ui
            .panel(tormentor)
            .unwrap()
            .classes
            .iter()
            .any(|c| c == "TormentorHasNotSpawned")
    );

    // Verify #OverflowIndicator is hidden when quickbuy has <= 8 slots.
    let qb = hud.ui.resolve(hud.ui.root(), "quickbuy").unwrap();
    let overflow = hud.ui.resolve(qb, "OverflowIndicator").unwrap();
    assert!(
        hud.ui
            .panel(overflow)
            .unwrap()
            .classes
            .iter()
            .any(|c| c == "Hidden")
    );
    assert_eq!(
        hud.ui.panel(overflow).unwrap().style.layout.visibility,
        Visibility::Collapse
    );

    // 2. Bind 10 quickbuy slots + Roshan BaseTimer + Tormentor Respawning Bottom + has_innate=false.
    let ten_slots: Vec<QuickBuySlot> = (1..=10).map(qb_slot).collect();
    hud.bind(
        at(200),
        &HudFacts {
            has_innate: Some(false),
            controls: HudControls {
                bosses: BossTimers {
                    roshan: Some(RoshanTimer {
                        status: RoshanStatus::BaseTimer,
                        spectator: true,
                        pit: gemdota_ui::hud::RoshanPit::Top,
                        aegis_holder: None,
                        exact_seconds: Some(300),
                        progress: None,
                        seconds: None,
                    }),
                    tormentor: Some(TormentorTimer {
                        status: TormentorStatus::Respawning,
                        side: Some(TormentorSide::Bottom),
                        progress: None,
                        seconds: None,
                    }),
                },
                ..Default::default()
            },
            shop: ShopView {
                quickbuy: QuickBuyView {
                    slots: &ten_slots,
                    ..Default::default()
                },
                ..Default::default()
            },
            ..Default::default()
        },
    )
    .unwrap();
    let innate_display = innate_display(&hud);
    assert!(
        hud.ui
            .panel(innate_display)
            .unwrap()
            .classes
            .iter()
            .any(|c| c == "HasNothing")
    );
    assert_eq!(
        hud.ui.panel(overflow).unwrap().style.layout.visibility,
        Visibility::Visible
    );
    assert!(
        hud.ui
            .descendants(overflow)
            .unwrap()
            .iter()
            .any(|p| p.text.as_deref() == Some("+2")),
        "expected +2 overflow text"
    );
    assert!(
        hud.ui
            .panel(roshan)
            .unwrap()
            .classes
            .iter()
            .any(|c| c == "RoshanBaseTimer")
    );
    assert!(
        hud.ui
            .panel(tormentor)
            .unwrap()
            .classes
            .iter()
            .any(|c| c == "TormentorBottom")
    );
    assert!(
        hud.ui
            .panel(tormentor)
            .unwrap()
            .classes
            .iter()
            .any(|c| c == "TormentorRespawning")
    );
}

#[test]
fn stock_shop_large_category_blocks_and_centered_combines_with_connectors() {
    use gemdota_ui::{
        Image, TextureId,
        hud::{CombineNode, CombineTree, ItemId, ShopTab, ShopView},
    };
    let (catalog, offers) = install().shop();
    let mut hud = Hud::with_shop(mount(55), 6, &catalog).unwrap();
    let icon = |id| Image::loaded(TextureId::new(id).unwrap(), [88, 64]);
    let node = |id, owned, can_purchase| CombineNode {
        item: ItemId::new(id).unwrap(),
        icon: icon(id),
        owned,
        can_purchase,
        secret_shop: false,
        at_other_shop: false,
        action: None,
    };
    let combines = CombineTree {
        selected: Some(node(10, false, true)),
        builds_into: vec![node(20, false, false)],
        parts: vec![
            node(1, true, false),
            node(2, false, true),
            node(3, false, false),
            node(4, false, false),
        ],
    };
    let facts = HudFacts {
        shop: ShopView {
            open: true,
            tab: ShopTab::Upgrades,
            offers: &offers,
            combines: Some(&combines),
            ..ShopView::default()
        },
        ..HudFacts::default()
    };
    hud.bind(UiTime::ZERO, &facts).unwrap();
    hud.ui.present(UiTime::from_micros(500_000)).unwrap();

    let ui = &hud.ui;
    let shop = ui.resolve(ui.root(), "shop").unwrap();
    assert!(
        ui.panel(shop)
            .unwrap()
            .classes
            .iter()
            .any(|c| c == "ShopLarge"),
        "DOTAHUDShop must default to .ShopLarge category-block mode"
    );

    let upgrades = ui.resolve(shop, "GridUpgradeItems").unwrap();
    let desc = ui.descendants(upgrades).unwrap();
    let headers: Vec<_> = desc
        .iter()
        .filter(|p| {
            p.geometry.visible
                && p.name.as_deref() == Some("ShopItemsHeader")
                && p.text.as_deref().is_some_and(|t| !t.trim().is_empty())
        })
        .collect();
    assert!(
        headers.len() >= 6,
        "expected >= 6 visible Upgrades #ShopItemsHeader labels, got {}",
        headers.len()
    );
    let rows: Vec<_> = desc
        .iter()
        .filter(|p| p.geometry.visible && p.classes.iter().any(|c| c == "ShopItemRowContainer"))
        .collect();
    assert!(rows.len() >= 6, "expected >= 6 Upgrades category blocks");
    for (idx, row) in rows.iter().enumerate() {
        let expected_w = if idx % 2 == 0 { U::px(199) } else { U::px(194) };
        assert_eq!(
            row.geometry.rect.size[0], expected_w,
            "category block {idx} width mismatch"
        );
        let xs: std::collections::BTreeSet<_> = ui
            .descendants(row.id)
            .unwrap()
            .iter()
            .filter(|p| p.geometry.visible && p.kind == "DOTAShopItem")
            .map(|p| p.geometry.rect.origin[0].raw())
            .collect();
        assert!(
            xs.len() >= 2,
            "expected multi-column wrapping inside category block {idx}, got X positions {xs:?}"
        );
    }

    // Verify DOTAShopItemCombines centers all 3 tiers and emits visible .Connector quads.
    let ic = ui.resolve(shop, "ItemCombines").unwrap();
    let ic_rect = ui.panel(ic).unwrap().geometry.rect;
    let ic_mid = ic_rect.origin[0].raw() + ic_rect.size[0].raw() / 2;

    let sel_rect = ui
        .panel(ui.resolve(ic, "CombineSelected").unwrap())
        .unwrap()
        .geometry
        .rect;
    let sel_mid = sel_rect.origin[0].raw() + sel_rect.size[0].raw() / 2;
    assert!(
        (sel_mid - ic_mid).abs() <= U::px(1).raw(),
        "CombineSelected midpoint {sel_mid} not centered on ItemCombines {ic_mid}"
    );
    let up_rect = ui
        .panel(ui.resolve(ic, "CombineInto0").unwrap())
        .unwrap()
        .geometry
        .rect;
    let up_mid = up_rect.origin[0].raw() + up_rect.size[0].raw() / 2;
    assert!(
        (up_mid - ic_mid).abs() <= U::px(1).raw(),
        "CombineInto0 midpoint {up_mid} not centered on ItemCombines {ic_mid}"
    );
    let part_rects: Vec<_> = (0..4)
        .map(|i| {
            ui.panel(ui.resolve(ic, &format!("CombinePart{i}")).unwrap())
                .unwrap()
                .geometry
                .rect
        })
        .collect();
    for pair in part_rects.windows(2) {
        assert!(
            pair[0].origin[0] + pair[0].size[0] < pair[1].origin[0],
            "combine part siblings must not overlap: {:?} vs {:?}",
            pair[0],
            pair[1]
        );
    }
    let parts_mid = (part_rects[0].origin[0].raw()
        + (part_rects[3].origin[0] + part_rects[3].size[0]).raw())
        / 2;
    assert!(
        (parts_mid - ic_mid).abs() <= U::px(1).raw(),
        "CombineParts midpoint {parts_mid} not centered on ItemCombines {ic_mid}"
    );
    let conn_box = ui.resolve(ic, "ConnectorsContainer").unwrap();
    let conn_panels: Vec<_> = ui
        .descendants(conn_box)
        .unwrap()
        .iter()
        .filter(|p| p.geometry.visible && p.classes.iter().any(|c| c == "Connector"))
        .map(|p| (p.id, p.style.transform.rotation))
        .collect();
    let conn_ids: std::collections::BTreeSet<_> = conn_panels.iter().map(|&(id, _)| id).collect();
    // 1 upgrade + 4 recipe parts = 5 direct diagonal .Connector beams.
    assert_eq!(
        conn_ids.len(),
        5,
        "expected 5 diagonal .Connector beams (1 upgrade + 4 parts), got {}",
        conn_ids.len()
    );
    let angled = conn_panels
        .iter()
        .filter(|&&(_, rot)| rot != 0 && rot.abs() != 16384 && rot.abs() != 32768)
        .count();
    assert_eq!(
        angled, 4,
        "expected 4 diagonally rotated part connectors, got {angled} ({conn_panels:?})"
    );
    let dl = ui.draw_list();
    let conn_quads = dl
        .quads()
        .iter()
        .filter(|q| conn_ids.contains(&q.panel))
        .count();
    assert!(
        conn_quads >= 5,
        "expected rendered .Connector quads in #ConnectorsContainer, got {conn_quads}"
    );
}

#[test]
fn stock_scoreboard_empty_rows_hide_report_talent_aghs_and_avatar() {
    use gemdota_ui::{
        PlayerText,
        hud::{ScoreRow, Scoreboard},
    };
    let mut hud = Hud::mount(mount(56), 4).unwrap();
    let mut roster = Scoreboard::default();
    roster.radiant[0] = Some(ScoreRow {
        name: PlayerText::new("RadiantOne").unwrap(),
        hero_name: Some(install().locale.token("npc_dota_hero_axe").unwrap()),
        local: true,
        level: Some(6),
        gold: Some(1500),
        ..Default::default()
    });
    roster.dire[0] = Some(ScoreRow {
        name: PlayerText::new("DireOne").unwrap(),
        hero_name: Some(install().locale.token("npc_dota_hero_pudge").unwrap()),
        enemy: true,
        level: Some(5),
        ..Default::default()
    });
    let facts = HudFacts {
        scoreboard: Some(&roster),
        hero: Some(axe()),
        ..Default::default()
    };
    hud.bind(UiTime::ZERO, &facts).unwrap();
    let ui = &hud.ui;
    let board = ui.resolve(ui.root(), "scoreboard").unwrap();
    for side in ["Radiant", "Dire"] {
        for n in 1..5 {
            let row = ui.resolve(board, &format!("{side}Score{n}")).unwrap();
            assert!(
                ui.panel(row)
                    .unwrap()
                    .classes
                    .iter()
                    .any(|c| c == "EmptyPlayerRow")
            );
            for hidden_id in [
                "OverwatchReportButton",
                "PlayerMuteButton",
                "TalentTree",
                "AghsStatusContainer",
                "AvatarImage",
                "ScoreboardUltIndicator",
            ] {
                for desc in ui
                    .descendants(row)
                    .unwrap()
                    .iter()
                    .filter(|p| p.name.as_deref() == Some(hidden_id))
                {
                    assert!(
                        !desc.geometry.visible,
                        "empty row {side}Score{n} must hide {hidden_id}"
                    );
                }
            }
        }
    }
    let visible_reports = ui
        .descendants(board)
        .unwrap()
        .iter()
        .filter(|p| p.geometry.visible && p.name.as_deref() == Some("OverwatchReportButton"))
        .count();
    assert_eq!(
        visible_reports, 0,
        "no visible OverwatchReportButton expected"
    );
}

#[test]
fn stock_hero_pick_inspect_stats_contained_and_pick_description_settles() {
    use gemdota_ui::{
        PlayerText,
        hud::{Channel, Message},
        menu::{
            Attribute, Availability, Hero, HeroFilter, HeroInspectStats, HeroPick, HeroRole,
            PickView,
        },
    };
    let mut axe_roles = [0u8; HeroRole::COUNT];
    axe_roles[HeroRole::Initiator as usize] = 3;
    axe_roles[HeroRole::Durable as usize] = 3;
    axe_roles[HeroRole::Disabler as usize] = 2;
    axe_roles[HeroRole::Carry as usize] = 1;
    let roster = vec![Hero {
        id: gemdota_ui::hud::HeroId::new(1).unwrap(),
        attribute: Attribute::Strength,
        name: install().locale.token("npc_dota_hero_axe:n").unwrap(),
        portrait: None,
        stats: Some(HeroInspectStats {
            base_str: 25,
            str_per_level_tenths: 28,
            base_agi: 20,
            agi_per_level_tenths: 17,
            base_int: 18,
            int_per_level_tenths: 16,
            max_health: 670,
            health_regen_tenths: 50,
            max_mana: 291,
            mana_regen_tenths: 9,
            damage: 57,
            damage_min: 55,
            damage_max: 59,
            armor_tenths: 23,
            magic_resistance_tenths: 272,
            movement_speed: 315,
            turn_rate_tenths: 6,
            attack_rate_hundredths: 170,
            base_attack_speed: 120,
            attack_range: 150,
            projectile_speed: 0,
            day_sight_range: 1800,
            night_sight_range: 800,
            melee: true,
            complexity: 1,
            roles: axe_roles,
        }),
    }];
    let mut screen = HeroPick::mount(mount(57), &roster).unwrap();
    let avail = [Availability::Available];
    let at = UiTime::from_micros;
    let view = PickView {
        availability: &avail,
        inspected: Some(roster[0].id),
        can_lock: true,
        locked: false,
        remaining_seconds: 25,
        revision: 1,
        search_query: "",
        slots: &[],
        captains: None,
    };
    screen.bind(at(0), view).unwrap();
    screen
        .bind_chat(
            &[Message {
                channel: Channel::Allies,
                sender: PlayerText::new("Player2").unwrap(),
                body: PlayerText::new("gl hf").unwrap(),
                expired: false,
                deed: None,
            }],
            Some("picking offlane"),
        )
        .unwrap();
    // Advance past #PickDescription's 280ms opacity transition.
    screen.ui.present(at(350_000)).unwrap();

    let ui = &screen.ui;
    let inspect = ui.resolve(ui.root(), "HeroInspect").unwrap();
    let stats = ui.resolve(inspect, "HeroStats").unwrap();
    let inspect_rect = ui.panel(inspect).unwrap().geometry.rect;
    let stats_rect = ui.panel(stats).unwrap().geometry.rect;
    assert!(
        stats_rect.origin[0] + stats_rect.size[0] <= inspect_rect.origin[0] + inspect_rect.size[0],
        "#HeroStats ({stats_rect:?}) overflows #HeroInspect ({inspect_rect:?})"
    );
    assert!(
        ui.panel(inspect)
            .unwrap()
            .classes
            .iter()
            .any(|c| c == "InspectHeroStrength")
    );
    assert!(
        ui.panel(inspect)
            .unwrap()
            .classes
            .iter()
            .any(|c| c == "InspectHeroComplexity1")
    );
    // Full stock DOTAHudPreGame + DOTAHeroGridNew widgets are mounted (zero pruning).
    assert!(ui.resolve(ui.root(), "HeroPickTeamComposition").is_ok());
    for required in [
        "Footer",
        "Filters",
        "CarryButton",
        "MeleeButton",
        "Complexity1Button",
        "HeroPickMinimap",
        "Chat",
        "ChatInput",
        "RandomButton",
        "HeroSelectionText",
        "GameModeLabel",
        "PickModePickPhase",
    ] {
        let id = ui
            .resolve(ui.root(), required)
            .unwrap_or_else(|e| panic!("missing full stock Hero Pick panel {required}: {e:?}"));
        assert!(
            ui.panel(id).unwrap().geometry.visible,
            "expected stock Hero Pick panel {required} visible"
        );
    }
    let chat_line0 = ui
        .resolve(ui.resolve(ui.root(), "Chat").unwrap(), "ChatLine0")
        .unwrap();
    assert!(ui.panel(chat_line0).unwrap().geometry.visible);
    assert!(
        ui.panel(chat_line0)
            .unwrap()
            .text
            .as_deref()
            .is_some_and(|t| t.contains("Player2") && t.contains("gl hf")),
        "expected bound pre-game chat message, got {:?}",
        ui.panel(chat_line0).unwrap().text
    );

    let pick_desc = ui.resolve(inspect, "PickDescription").unwrap();
    assert_eq!(
        ui.panel(pick_desc).unwrap().geometry.opacity,
        Ratio::ZERO,
        "#PickDescription must settle to opacity 0 after 350ms"
    );
    let health_row = ui.resolve(inspect, "HealthRow").unwrap();
    let health_texts: Vec<_> = ui
        .descendants(health_row)
        .unwrap()
        .iter()
        .filter_map(|p| p.text.as_deref())
        .collect();
    assert!(
        health_texts.iter().any(|t| t.contains("670")),
        "expected max_health 670 inside #HealthRow, got {health_texts:?}"
    );
    assert!(
        health_texts.iter().any(|t| t.contains("5.0")),
        "expected health_regen 5.0 inside #HealthRow, got {health_texts:?}"
    );

    // Clicking Ranged filter dims melee Axe via stock .Filtered class.
    screen.toggle_filter(HeroFilter::Ranged);
    screen
        .bind(
            at(360_000),
            PickView {
                availability: &avail,
                inspected: Some(roster[0].id),
                can_lock: true,
                locked: false,
                remaining_seconds: 24,
                revision: 2,
                search_query: "",
                slots: &[],
                captains: None,
            },
        )
        .unwrap();
    let card = screen.card(roster[0].id).unwrap();
    assert!(
        screen
            .ui
            .panel(card)
            .unwrap()
            .classes
            .iter()
            .any(|c| c == "Filtered"),
        "Ranged filter must apply stock .Filtered class to melee hero"
    );
}

#[test]
fn unregistered_custom_tag_fails_mount_loudly() {
    use gemdota_ui::{DocumentId, Error, Ui, Viewport};
    use heatel::panorama::{Layout, Panel};
    let layout = Layout {
        root: Some(Panel {
            kind: "Panel".into(),
            children: vec![Panel {
                kind: "DOTAUnregisteredSyntheticWidget".into(),
                ..Panel::default()
            }],
            ..Panel::default()
        }),
        ..Layout::default()
    };
    let err = Ui::new(
        DocumentId::new(900).unwrap(),
        Viewport::new(1920, 1080).unwrap(),
        layout,
        |_| None,
    )
    .err()
    .expect("unregistered custom tag must return Err");
    assert!(
        matches!(err, Error::UnregisteredTag(ref tag) if tag == "DOTAUnregisteredSyntheticWidget"),
        "expected UnregisteredTag, got {err:?}"
    );
}

#[test]
fn unpruned_hud_and_draft_stay_within_draw_budget_and_css_allowlist() {
    use gemdota_ui::{
        hud::ShopView,
        menu::{Availability, HeroPick, PickView},
    };
    const ALLOWED_UNSUPPORTED_CSS: &[&str] = &[
        "border-image-repeat",
        "border-image-slice",
        "border-image-source",
        "context-menu-body-position",
        "context-menu-position",
        "cursor",
        "perspective",
        "perspective-origin",
        "sound",
        "sound-out",
    ];
    let (products, offers) = install().shop();
    let mut hud = Hud::with_history(mount(901), 6, &products, 8).unwrap();
    let facts = HudFacts {
        hero: Some(axe()),
        shop: ShopView {
            open: true,
            offers: &offers,
            ..Default::default()
        },
        ..Default::default()
    };
    hud.bind(UiTime::ZERO, &facts).unwrap();
    hud.ui.present(UiTime::from_micros(500_000)).unwrap();
    let ui = &hud.ui;
    assert!(
        ui.panels().len() < heatel::panorama::MAX_PANELS,
        "HUD panel count must stay below MAX_PANELS"
    );
    for prop in ui.unsupported_css_properties() {
        assert!(
            ALLOWED_UNSUPPORTED_CSS.contains(&prop.as_str()),
            "new unsupported CSS property in HUD closure: {prop:?}"
        );
    }
    let list = ui.draw_list();
    assert!(
        list.clips().len() < gemdota_gpu_types::overlay::MAX_COMPLEX_CLIPS,
        "HUD clip count {} exceeded MAX_COMPLEX_CLIPS",
        list.clips().len()
    );
    assert!(
        list.quads().len() < 2048,
        "unexpectedly high worst-case HUD quad count: {}",
        list.quads().len()
    );
    let count_draw_runs = |cut: &gemdota_ui::draw::OverlayCut| -> usize {
        use gemdota_gpu_types::overlay::PaintSource;
        let mut runs = 0usize;
        let mut last: Option<(Option<u32>, Option<u32>, u8)> = None;
        for range in cut.ranges() {
            for q in range.items {
                let page = match q.source {
                    PaintSource::Image(region) => Some(region.page),
                    _ => None,
                };
                let mask = q.opacity_mask.map(|m| m.region.page);
                let key = (page, mask, q.blend as u8);
                if last != Some(key) {
                    runs += 1;
                    last = Some(key);
                }
            }
        }
        runs
    };
    let mut hud_pano = gemdota_ui::draw::Panorama::new(&list, 512).unwrap();
    let hud_cut = hud_pano.prepare(&list, |_| None).unwrap();
    assert_eq!(
        hud_cut.complex_clip_fallbacks(),
        0,
        "worst-case un-pruned HUD must have 0 complex_clip_fallbacks"
    );
    let hud_runs = count_draw_runs(&hud_cut);
    assert!(
        hud_runs < 1024,
        "worst-case un-pruned HUD draw runs {hud_runs} exceeded 1024 budget"
    );
    // Native C++-idle overlays stay collapsed in-game instead of occluding HUD.
    for hidden_id in [
        "multiunit",
        "GuideBrowser",
        "PreGame",
        "BigHealthBar",
        "CoachingControls",
        "FightRecap",
        "inspect",
    ] {
        let matches: Vec<_> = ui
            .panels()
            .iter()
            .filter(|p| p.name.as_deref() == Some(hidden_id))
            .collect();
        assert!(
            !matches.is_empty(),
            "expected idle native panel #{hidden_id} to remain mounted"
        );
        for p in matches {
            assert!(
                !p.geometry.visible,
                "idle native panel #{hidden_id} must stay collapsed in-game"
            );
        }
    }

    let roster = install().heroes();
    let avail = vec![Availability::Available; roster.len()];
    let mut pick = HeroPick::mount(mount(902), &roster).unwrap();
    pick.bind(
        UiTime::ZERO,
        PickView {
            availability: &avail,
            inspected: Some(roster[0].id),
            can_lock: true,
            locked: false,
            remaining_seconds: 25,
            revision: 1,
            search_query: "",
            slots: &[],
            captains: None,
        },
    )
    .unwrap();
    pick.ui.present(UiTime::from_micros(500_000)).unwrap();
    for prop in pick.ui.unsupported_css_properties() {
        assert!(
            ALLOWED_UNSUPPORTED_CSS.contains(&prop.as_str()),
            "new unsupported CSS property in Draft closure: {prop:?}"
        );
    }
    let plist = pick.ui.draw_list();
    assert!(plist.clips().len() < gemdota_gpu_types::overlay::MAX_COMPLEX_CLIPS);
    assert!(plist.quads().len() < 2048);
    let mut pick_pano = gemdota_ui::draw::Panorama::new(&plist, 512).unwrap();
    let pick_cut = pick_pano.prepare(&plist, |_| None).unwrap();
    assert_eq!(
        pick_cut.complex_clip_fallbacks(),
        0,
        "un-pruned Draft must have 0 complex_clip_fallbacks"
    );
    let pick_runs = count_draw_runs(&pick_cut);
    assert!(
        pick_runs < 1024,
        "un-pruned Draft draw runs {pick_runs} exceeded 1024 budget"
    );
}

#[test]
fn innate_icon_centered_stragiint_visible_damage_armor_tooltip_and_courier_hotkeys() {
    use gemdota_ui::{
        Pointer, PointerEvent, Target,
        hud::{
            Courier, CourierAbility, CourierState, Edge, PrimaryAttribute, Stats, Tooltip,
            TooltipBody, UnitDamageArmor,
        },
    };
    let mut hud = Hud::mount(mount(905), 6).unwrap();
    let mut hero = axe();
    hero.stats = Stats {
        strength: 28,
        agility: 21,
        intelligence: 19,
        damage: 58,
        armor: 5,
        movement: 315,
        attack_speed: 121,
        physical_resistance: 23,
        magic_resistance: 27,
        primary: Some(PrimaryAttribute::Strength),
        bonus_damage: Some(12),
        bonus_armor: Some(-2),
        ..Default::default()
    };
    let mut facts = HudFacts {
        hero: Some(hero),
        has_innate: Some(true),
        ..Default::default()
    };
    facts.controls.courier = Some(Courier {
        select: Some(ActionId::new(1, 1)),
        deliver: Some(ActionId::new(2, 1)),
        burst: Some(CourierAbility {
            action: Some(ActionId::new(3, 1)),
            learned: true,
            cooldown_seconds: 0,
        }),
        shield: Some(CourierAbility {
            action: Some(ActionId::new(4, 1)),
            learned: true,
            cooldown_seconds: 0,
        }),
        select_hotkey: Some("F2".into()),
        deliver_hotkey: Some("F3".into()),
        burst_hotkey: Some("R".into()),
        shield_hotkey: Some("F".into()),
        items: 2,
        state: CourierState::Idle,
        ..Default::default()
    });
    hud.bind(UiTime::ZERO, &facts).unwrap();
    hud.ui.present(UiTime::from_micros(500_000)).unwrap();

    // 1) Innate button centered within ±1 px (64 q6 units) of .InnateFrame.
    let innate_icon = hud.innate_icon().expect("mounted #InnateIcon");
    let innate_display = innate_display(&hud);
    let innate_frame = hud
        .ui
        .descendants(innate_display)
        .unwrap()
        .iter()
        .find(|p| p.classes.iter().any(|c| c == "InnateFrame"))
        .expect("mounted .InnateFrame")
        .id;
    let ir = hud.ui.panel(innate_icon).unwrap().geometry.rect;
    let fr = hud.ui.panel(innate_frame).unwrap().geometry.rect;
    assert!(ir.size[0] > U::ZERO && ir.size[1] > U::ZERO);
    let icon_cx = ir.origin[0].raw() + ir.size[0].raw() / 2;
    let icon_cy = ir.origin[1].raw() + ir.size[1].raw() / 2;
    let frame_cx = fr.origin[0].raw() + fr.size[0].raw() / 2;
    let frame_cy = fr.origin[1].raw() + fr.size[1].raw() / 2;
    assert!(
        (icon_cx - frame_cx).abs() <= 64 && (icon_cy - frame_cy).abs() <= 64,
        "#InnateIcon center ({icon_cx},{icon_cy}) must match .InnateFrame ({frame_cx},{frame_cy}) within +-1px"
    );

    // 2) #stragiint visible with non-zero rect and populated attribute sums.
    let stragiint = hud.ui.resolve(hud.ui.root(), "stragiint").unwrap();
    let stragiint_panel = hud.ui.panel(stragiint).unwrap();
    assert!(stragiint_panel.geometry.visible);
    assert!(stragiint_panel.classes.iter().any(|c| c == "ShowStrAgiInt"));
    assert!(
        stragiint_panel.geometry.rect.size[0] > U::ZERO
            && stragiint_panel.geometry.rect.size[1] > U::ZERO
    );
    let str_sum = hud.ui.resolve(stragiint, "StrengthSumLabel").unwrap();
    assert_eq!(hud.ui.panel(str_sum).unwrap().text.as_deref(), Some("28"));
    let dmg_mod = hud
        .ui
        .resolve(hud.ui.root(), "DamageLabelModifier")
        .unwrap();
    assert!(
        hud.ui
            .panel(dmg_mod)
            .unwrap()
            .classes
            .iter()
            .any(|c| c == "StatPositive")
    );
    let arm_mod = hud.ui.resolve(hud.ui.root(), "ArmorModifierLabel").unwrap();
    assert!(
        hud.ui
            .panel(arm_mod)
            .unwrap()
            .classes
            .iter()
            .any(|c| c == "StatNegative")
    );

    // 3) Hovering #stats_tooltip_region opens DOTATooltipUnitDamageArmor cleanly.
    let region = hud.stats_tooltip_panel();
    let reg_rect = hud.ui.panel(region).unwrap().geometry.rect;
    assert!(reg_rect.size[0] > U::ZERO && reg_rect.size[1] > U::ZERO);
    let hover_pt = [
        U::from_raw(reg_rect.origin[0].raw() + reg_rect.size[0].raw() / 2),
        U::from_raw(reg_rect.origin[1].raw() + reg_rect.size[1].raw() / 2),
    ];
    hud.ui
        .pointer(
            UiTime::from_micros(600_000),
            Pointer::Mouse,
            PointerEvent::Move(hover_pt),
        )
        .unwrap();
    assert_eq!(hud.ui.hovered(), Some(region));
    let tip = Tooltip {
        target: Target {
            panel: region,
            action: None,
        },
        side: Edge::Above,
        body: TooltipBody::UnitDamageArmor(Box::new(UnitDamageArmor {
            is_hero: true,
            primary: Some(PrimaryAttribute::Strength),
            attack_speed: 121,
            seconds_per_attack_hundredths: 140,
            base_damage_min: 55,
            base_damage_max: 61,
            base_attack_range: 150,
            base_move_speed: 315,
            base_mana_regen_tenths: 11,
            base_armor_tenths: 50,
            physical_resist_pct: 23,
            magic_resist_pct: 27,
            base_health_regen_tenths: 52,
            base_strength: 28,
            strength_per_level_tenths: 28,
            base_agility: 21,
            agility_per_level_tenths: 20,
            base_intelligence: 19,
            intelligence_per_level_tenths: 16,
            primary_attribute_damage: 28,
            strength_hp: 560,
            strength_hp_regen_tenths: 28,
            agility_armor_tenths: 35,
            agility_attack_speed: 21,
            intelligence_mana: 228,
            intelligence_mana_regen_tenths: 10,
            intelligence_magic_resist_tenths: 24,
            ..Default::default()
        })),
    };
    facts.tooltip = Some(&tip);
    hud.bind(UiTime::from_micros(600_000), &facts).unwrap();
    hud.ui.present(UiTime::from_micros(1_200_000)).unwrap();
    let tip_win = hud
        .ui
        .resolve(hud.ui.root(), "DOTATooltipUnitDamageArmorWindow")
        .unwrap();
    assert_eq!(hud.ui.panel(tip_win).unwrap().geometry.opacity, Ratio::ONE);
    let dmg_lbl = hud.ui.resolve(tip_win, "Damage").unwrap();
    assert_eq!(
        hud.ui.panel(dmg_lbl).unwrap().text.as_deref(),
        Some("55 - 61")
    );
    let str_row = hud.ui.resolve(tip_win, "StrengthContainer").unwrap();
    assert!(
        hud.ui
            .panel(str_row)
            .unwrap()
            .classes
            .iter()
            .any(|c| c == "PrimaryAttribute")
    );

    // 4) Courier hotkey badges visible when bound and UIShowTextTooltip expands hotkey var.
    let courier = hud.ui.resolve(hud.ui.root(), "courier").unwrap();
    for (badge_id, expected_key) in [
        ("SelectCourierHotkey", "F2"),
        ("CourierDeliverHotkey", "F3"),
        ("CourierBurstHotkey", "R"),
        ("CourierShieldHotkey", "F"),
    ] {
        let badge = hud.ui.resolve(courier, badge_id).unwrap();
        assert!(
            hud.ui.panel(badge).unwrap().geometry.visible,
            "expected courier hotkey badge #{badge_id} visible when bound"
        );
        let texts: Vec<_> = hud
            .ui
            .descendants(badge)
            .unwrap()
            .iter()
            .filter_map(|p| p.text.as_deref())
            .collect();
        assert!(
            texts.contains(&expected_key),
            "expected {expected_key:?} inside #{badge_id}, got {texts:?}"
        );
    }
    let deliver_btn = hud.ui.resolve(courier, "DeliverItemsButton").unwrap();
    let deliver_tok = hud.ui.token("DOTA_HUD_CourierDeliver").unwrap();
    let text_tip = Tooltip {
        target: Target {
            panel: deliver_btn,
            action: hud.ui.panel(deliver_btn).unwrap().action,
        },
        side: Edge::Above,
        body: TooltipBody::Text {
            title: None,
            text: deliver_tok,
            style_class: None,
        },
    };
    facts.tooltip = Some(&text_tip);
    hud.bind(UiTime::from_micros(1_300_000), &facts).unwrap();
    hud.ui.present(UiTime::from_micros(1_800_000)).unwrap();
    let text_win = hud.ui.resolve(hud.ui.root(), "TextTooltipWindow").unwrap();
    let text_lbl = hud.ui.resolve(text_win, "TextLabel").unwrap();
    let expanded = hud
        .ui
        .panel(text_lbl)
        .unwrap()
        .text
        .as_deref()
        .unwrap_or("");
    assert!(
        expanded.contains("F3") && !expanded.contains("{s:"),
        "expected courier deliver tooltip to expand F3 hotkey, got {expanded:?}"
    );
}

#[test]
fn topbar_player_colors_empty_bars_right_aligned_courier_and_buyback_header() {
    use gemdota_ui::hud::{Courier, QuickBuyBuyback, QuickBuyView, ShopView};

    let mut hud = Hud::mount(mount(99), 6).unwrap();
    let slots = vec![AbilitySlot::default(); 4];
    let mut top = TopBar {
        game_seconds: Some(-30),
        alt_pressed: true,
        ..TopBar::default()
    };
    top.radiant[0].hero = Some(HeroId::new(2).unwrap());
    top.radiant[0].health = Some(Ratio::ONE);
    top.radiant[0].mana = Some(Ratio::ONE);
    top.dire[0].hero = Some(HeroId::new(14).unwrap());
    top.dire[0].respawn_seconds = Some(12);
    for slot in &mut top.dire {
        slot.enemy = true;
    }
    let mut facts = HudFacts {
        abilities: &slots,
        hero: Some(axe()),
        gold: 3355,
        top,
        shop: ShopView {
            quickbuy: QuickBuyView {
                buyback: Some(QuickBuyBuyback {
                    surplus: 2890,
                    cooldown_seconds: 0,
                    can_buyback: true,
                    unit_dead: false,
                }),
                ..Default::default()
            },
            ..Default::default()
        },
        ..HudFacts::default()
    };
    facts.controls.courier = Some(Courier {
        select_hotkey: Some("F2".into()),
        deliver_hotkey: Some("F3".into()),
        burst: Some(Default::default()),
        shield: Some(Default::default()),
        ..Default::default()
    });
    hud.bind(UiTime::ZERO, &facts).unwrap();
    hud.ui.present(UiTime::from_micros(2_000_000)).unwrap();

    // 1) An empty TopBar slot has a white #PlayerColor.
    for empty_slot in ["RadiantPlayer1", "DirePlayer4"] {
        let slot = hud.ui.resolve(hud.ui.root(), empty_slot).unwrap();
        let strip = hud.ui.resolve(slot, "PlayerColor").unwrap();
        assert_eq!(
            hud.ui.panel(strip).unwrap().style.background,
            Some([0xFF; 4]),
            "empty {empty_slot} #PlayerColor must be white"
        );
    }

    // 2) All 10 TopBar slots resolve Dota 7029's exact HeroSlot0Color..HeroSlot9Color on #PlayerColor.
    let empty = facts.top.clone();
    for slot in facts.top.radiant.iter_mut().chain(&mut facts.top.dire) {
        slot.hero.get_or_insert(HeroId::new(2).unwrap());
    }
    hud.bind(UiTime::from_micros(2_010_000), &facts).unwrap();
    hud.ui.present(UiTime::from_micros(2_020_000)).unwrap();
    let expected_colors: [[u8; 4]; 10] = [
        [0x33, 0x75, 0xFF, 0xFF],
        [0x66, 0xFF, 0xBF, 0xFF],
        [0xBF, 0x00, 0xBF, 0xFF],
        [0xF3, 0xF0, 0x0B, 0xFF],
        [0xFF, 0x6B, 0x00, 0xFF],
        [0xFE, 0x86, 0xC2, 0xFF],
        [0xA1, 0xB4, 0x47, 0xFF],
        [0x65, 0xD9, 0xF7, 0xFF],
        [0x00, 0x83, 0x21, 0xFF],
        [0xA4, 0x69, 0x00, 0xFF],
    ];
    for (idx, expected) in expected_colors.into_iter().enumerate() {
        let name = if idx < 5 {
            format!("RadiantPlayer{idx}")
        } else {
            format!("DirePlayer{}", idx - 5)
        };
        let slot = hud.ui.resolve(hud.ui.root(), &name).unwrap();
        let strip = hud.ui.resolve(slot, "PlayerColor").unwrap();
        let p = hud.ui.panel(strip).unwrap();
        assert!(p.geometry.visible, "expected {name} #PlayerColor visible");
        assert_eq!(
            p.style.background,
            Some(expected),
            "{name} #PlayerColor must match HeroSlot{idx}Color"
        );
    }

    // 3) Empty TopBar slots never paint black HealthBar/ManaBar under Alt or Spectator mode.
    facts.top = empty;
    hud.bind(UiTime::from_micros(2_030_000), &facts).unwrap();
    hud.ui.present(UiTime::from_micros(2_040_000)).unwrap();
    for empty_slot in [
        "RadiantPlayer1",
        "RadiantPlayer2",
        "RadiantPlayer3",
        "RadiantPlayer4",
        "DirePlayer1",
        "DirePlayer2",
        "DirePlayer3",
        "DirePlayer4",
    ] {
        let slot = hud.ui.resolve(hud.ui.root(), empty_slot).unwrap();
        for bar in ["HealthBar", "ManaBar"] {
            let b = hud.ui.resolve(slot, bar).unwrap();
            assert!(
                !hud.ui.panel(b).unwrap().geometry.visible,
                "empty {empty_slot} #{bar} must be hidden even when Alt is held"
            );
        }
    }
    let rad0 = hud.ui.resolve(hud.ui.root(), "RadiantPlayer0").unwrap();
    for bar in ["HealthBar", "ManaBar"] {
        let b = hud.ui.resolve(rad0, bar).unwrap();
        assert!(
            hud.ui.panel(b).unwrap().geometry.visible,
            "occupied RadiantPlayer0 #{bar} must remain visible when Alt is held"
        );
    }

    // 4) Courier controls right-aligned inside #courier with all 4 buttons (Select, Burst, Shield, Deliver).
    let courier = hud.ui.resolve(hud.ui.root(), "courier").unwrap();
    let courier_rect = hud.ui.panel(courier).unwrap().geometry.rect;
    let controls = hud.ui.resolve(courier, "CourierControls").unwrap();
    let controls_rect = hud.ui.panel(controls).unwrap().geometry.rect;
    let deliver = hud.ui.resolve(courier, "DeliverItemsButton").unwrap();
    let deliver_rect = hud.ui.panel(deliver).unwrap().geometry.rect;
    for btn_id in [
        "SelectCourierButton",
        "CourierBurstButton",
        "CourierShieldButton",
        "DeliverItemsButton",
    ] {
        let btn = hud.ui.resolve(courier, btn_id).unwrap();
        assert!(
            hud.ui.panel(btn).unwrap().geometry.visible,
            "expected #{btn_id} visible at level 20+"
        );
    }
    let right_edge = |r: Rect| r.origin[0] + r.size[0];
    let right_gap = (right_edge(courier_rect) - right_edge(controls_rect)).raw() / 64;
    assert!(
        (0..=8).contains(&right_gap),
        "expected #CourierControls right-aligned inside #courier (gap 0..=8px), got {right_gap}px"
    );
    let deliver_right_gap = (right_edge(courier_rect) - right_edge(deliver_rect)).raw() / 64;
    assert!(
        (0..=8).contains(&deliver_right_gap),
        "expected #DeliverItemsButton anchored to right edge (gap 0..=8px), got {deliver_right_gap}px"
    );

    // Also verify Lv1 (2 buttons: Select + Deliver) stays right-aligned at the exact same right edge.
    facts.controls.courier = Some(Courier {
        select_hotkey: Some("F2".into()),
        deliver_hotkey: Some("F3".into()),
        ..Default::default()
    });
    hud.bind(UiTime::from_micros(2_100_000), &facts).unwrap();
    let deliver_lv1 = hud.ui.panel(deliver).unwrap().geometry.rect;
    assert_eq!(
        right_edge(deliver_lv1),
        right_edge(deliver_rect),
        "#DeliverItemsButton must stay right-anchored regardless of unlocked Burst/Shield buttons"
    );

    // 4) Alt-held #BuybackHeader renders complete surplus (+2890), deficit (-120), cooldown (3:42), and hides on None.
    let bb = hud.ui.resolve(hud.ui.root(), "BuybackHeader").unwrap();
    let surplus_lbl = hud.ui.resolve(bb, "BuybackGoldSurplus").unwrap();
    let plus_lbl = hud.ui.resolve(bb, "Plus").unwrap();
    let no_plus_lbl = hud.ui.resolve(bb, "NoPlus").unwrap();
    let cd_lbl = hud.ui.resolve(bb, "BuybackCooldown").unwrap();
    assert!(hud.ui.panel(bb).unwrap().geometry.visible);
    assert!(hud.ui.panel(plus_lbl).unwrap().geometry.visible);
    assert!(!hud.ui.panel(no_plus_lbl).unwrap().geometry.visible);
    assert_eq!(
        hud.ui.panel(surplus_lbl).unwrap().text.as_deref(),
        Some("2890)")
    );

    facts.shop.quickbuy.buyback = Some(QuickBuyBuyback {
        surplus: -120,
        cooldown_seconds: 0,
        can_buyback: false,
        unit_dead: false,
    });
    hud.bind(UiTime::from_micros(2_200_000), &facts).unwrap();
    assert!(!hud.ui.panel(plus_lbl).unwrap().geometry.visible);
    assert!(hud.ui.panel(no_plus_lbl).unwrap().geometry.visible);
    assert_eq!(
        hud.ui.panel(surplus_lbl).unwrap().text.as_deref(),
        Some("-120)")
    );

    facts.shop.quickbuy.buyback = Some(QuickBuyBuyback {
        surplus: 500,
        cooldown_seconds: 222,
        can_buyback: false,
        unit_dead: false,
    });
    hud.bind(UiTime::from_micros(2_300_000), &facts).unwrap();
    assert!(!hud.ui.panel(surplus_lbl).unwrap().geometry.visible);
    assert!(hud.ui.panel(cd_lbl).unwrap().geometry.visible);
    assert_eq!(
        hud.ui.panel(cd_lbl).unwrap().text.as_deref(),
        Some("(3:42)")
    );

    facts.shop.quickbuy.buyback = None;
    hud.bind(UiTime::from_micros(2_400_000), &facts).unwrap();
    assert!(
        !hud.ui.panel(bb).unwrap().geometry.visible,
        "#BuybackHeader must collapse when buyback info is withheld"
    );
}

/// The ring around the charges of an item or an ability, which the game opens when one is used and
/// closes clockwise from the top until the next one is there.
#[test]
fn the_ring_around_charges_closes_by_the_part_of_the_wait_that_is_over() {
    use gemdota_ui::hud::ItemSlot;
    const PERIOD: u32 = 90_000_000;
    let mut hud = Hud::mount(mount(61), 6).unwrap();
    let mut swept = |at: u64, charges, remaining_micros: Option<u32>| {
        let recharge = remaining_micros.map(|remaining_micros| Cooldown {
            remaining_micros,
            duration_micros: PERIOD,
        });
        let abilities = [AbilitySlot {
            content: AbilityId::new(10),
            enabled: true,
            learned: true,
            charges,
            recharge,
            ..Default::default()
        }];
        let mut facts = HudFacts {
            abilities: &abilities,
            hero: Some(axe()),
            ..Default::default()
        };
        facts.inventory.items[0] = ItemSlot {
            content: ItemId::new(2),
            enabled: true,
            learned: true,
            charges,
            recharge,
            ..Default::default()
        };
        hud.bind(UiTime::from_micros(at), &facts).unwrap();
        let list = hud.ui.draw_list();
        [
            ("Ability0", "AbilityChargesBorder"),
            ("inventory_slot_0", "ItemChargesBorder"),
        ]
        .map(|(slot, ring)| {
            let slot = hud.ui.resolve(hud.ui.root(), slot).unwrap();
            let ring = hud.ui.resolve(slot, ring).unwrap();
            let mut quads = list.quads().iter().filter(|quad| quad.panel == ring);
            let clip = quads.find_map(|quad| quad.radial_clip);
            clip.map(|clip| (clip.start_turn, clip.sweep_turn))
        })
    };
    assert_eq!(
        swept(0, Some(1), Some(PERIOD / 4 * 3)),
        [Some((0, 16384)); 2]
    );
    assert_eq!(swept(1, Some(1), Some(PERIOD / 2)), [Some((0, 32768)); 2]);
    assert_eq!(swept(2, Some(2), Some(0)), [Some((0, 65536)); 2]);
    assert_eq!(
        swept(3, Some(5), None)[1],
        None,
        "charges that do not come back have no ring"
    );
}

/// Filmed in build 7029: rows of 89 by 72 pixels at 22, one each 76, under the statistics.
#[test]
fn the_bodies_of_a_hero_have_a_row_each_down_the_left_edge() {
    let mut hud = Hud::mount(mount(25), 6).unwrap();
    let body = |hold| gemdota_ui::hud::Body {
        unit: "npc_dota_hero_meepo".into(),
        health: None,
        mana: None,
        hold,
        action: None,
    };
    use gemdota_ui::hud::{Hold, QuickStats, SquadView};
    let facts = HudFacts {
        squad: SquadView {
            bodies: [Hold::Active, Hold::InHand, Hold::Out].map(body).to_vec(),
            strip: None,
        },
        // The list stands below them.
        quick_stats: Some(QuickStats::default()),
        ..HudFacts::default()
    };
    hud.bind(UiTime::ZERO, &facts).unwrap();
    hud.ui.flush();
    let place = |at: usize| {
        let row = hud.ui.panel(hud.body_row(at).unwrap()).unwrap();
        let bounds = row.geometry.bounds();
        let px = |unit: U| (unit.raw() + 32) / 64;
        let [x, y] = bounds.origin.map(px);
        let [width, height] = bounds.size.map(px);
        (row.geometry.visible, [x, y, width, height])
    };
    let first = place(0).1[1];
    assert!(first > 104, "{first}");
    assert_eq!(
        [0, 1, 2].map(place),
        [0, 76, 152].map(|down| (true, [22, first + down, 89, 72]))
    );
}

/// Filmed in build 7029: with the minimap on the right the HUD is a mirror image that mirrors its
/// middle once more, and the statistics end at the edge of the portrait as they do otherwise.
#[test]
fn the_statistics_stay_beside_the_portrait_on_either_side_of_the_minimap() {
    let right_edge = |flipped: bool| {
        let mut hud = Hud::mount(mount(26), 6).unwrap();
        let facts = HudFacts {
            hero: Some(axe()),
            flipped,
            ..HudFacts::default()
        };
        hud.bind(UiTime::ZERO, &facts).unwrap();
        hud.ui.flush();
        let edge = |name: &str| {
            let id = hud.ui.resolve(hud.ui.root(), name).unwrap();
            let bounds = hud.ui.panel(id).unwrap().geometry.bounds();
            (bounds.origin[0] + bounds.size[0]).raw() / 64
        };
        edge("PortraitGroup") - edge("StatContainer")
    };
    assert_eq!([false, true].map(right_edge), [5, 6]);
}

#[test]
fn buff_duration_ring_sweeps_counter_clockwise_while_madstone_fills_clockwise() {
    use gemdota_ui::hud::{BuffSlot, Madstone};
    let mut hud = Hud::mount(mount(27), 6).unwrap();
    let buffs = [BuffSlot {
        icon: None,
        harmful: false,
        stacks: None,
        duration: Ratio::fraction(1, 2),
        undispellable: false,
    }];
    let facts = HudFacts {
        hero: Some(axe()),
        buffs: &buffs,
        madstone: Some(Madstone {
            count: 3,
            cost: 6,
            tier: 1,
            craftable: false,
            opens_in: None,
        }),
        ..HudFacts::default()
    };
    hud.bind(UiTime::ZERO, &facts).unwrap();
    let list = hud.ui.draw_list();
    let buffs_list = hud.ui.resolve(hud.ui.root(), "buffs").unwrap();
    let buff = hud.ui.resolve(buffs_list, "Buff0").unwrap();
    let ring = hud.ui.resolve(buff, "CircularDuration").unwrap();
    let buff_clip = list
        .quads()
        .iter()
        .filter(|quad| quad.panel == ring)
        .find_map(|quad| quad.radial_clip)
        .map(|clip| (clip.start_turn, clip.sweep_turn));
    assert_eq!(
        buff_clip,
        Some((0, -32768)),
        "half-elapsed buff ring keeps left half (CCW from 12 o'clock) so it empties clockwise"
    );
    let madstone_ring = hud
        .ui
        .resolve(hud.ui.root(), "inventory_neutral_madstone_progress")
        .unwrap();
    let madstone_clip = list
        .quads()
        .iter()
        .filter(|quad| quad.panel == madstone_ring)
        .find_map(|quad| quad.radial_clip)
        .map(|clip| (clip.start_turn, clip.sweep_turn));
    assert_eq!(
        madstone_clip,
        Some((0, 32768)),
        "Madstone progress ring still fills clockwise from 12 o'clock"
    );
}

#[test]
fn inventory_context_menu_contents_has_opaque_backdrop_behind_translucent_hover() {
    let hud = Hud::mount(mount(28), 6).unwrap();
    let menu = hud.ui.resolve(hud.ui.root(), "ItemMenu").unwrap();
    let contents = hud
        .ui
        .resolve(menu, "Contents")
        .expect("ItemMenu is framed inside stock ContextMenuBase #Contents");
    let panel = hud.ui.panel(contents).unwrap();
    assert!(
        panel.style.background.is_some() || panel.style.background_gradient.is_some(),
        "ContextMenuBase #Contents provides the opaque backdrop behind translucent Button:hover"
    );
}

#[test]
fn hud_health_bar_renders_all_physical_and_magical_barriers_proportionally() {
    use gemdota_ui::hud::{Barrier, Barriers};
    let mut hud = Hud::mount(mount(29), 6).unwrap();
    let mut hero = axe();
    hero.barriers = Barriers {
        all: Some(Barrier {
            remaining: 130,
            maximum: 210,
        }),
        physical: Some(Barrier {
            remaining: 194,
            maximum: 250,
        }),
        magical: Some(Barrier {
            remaining: 340,
            maximum: 425,
        }),
    };
    let facts = HudFacts {
        hero: Some(hero),
        ..HudFacts::default()
    };
    hud.bind(UiTime::ZERO, &facts).unwrap();
    hud.ui.flush();
    let health = hud.ui.resolve(hud.ui.root(), "health_mana").unwrap();
    let width = |name: &str| {
        let id = hud.ui.resolve(health, name).unwrap();
        let p = hud.ui.panel(id).unwrap();
        assert!(p.geometry.visible, "{name} should be visible");
        p.geometry.rect.size[0].raw()
    };
    let w_all = width("AllBarrierContainer");
    let w_phys = width("PhysicalBarrierContainer");
    let w_mag = width("MagicBarrierContainer");
    assert!(
        w_all > 0 && w_phys > w_all && w_mag > w_phys,
        "barrier containers scale monotonically with max capacity (210 < 250 < 425): {w_all}, {w_phys}, {w_mag}"
    );
    for (label_id, expected) in [
        ("AllBarrierLabel", "130"),
        ("PhysicalBarrierLabel", "194"),
        ("MagicBarrierLabel", "340"),
    ] {
        let id = hud.ui.resolve(health, label_id).unwrap();
        assert_eq!(hud.ui.panel(id).unwrap().text.as_deref(), Some(expected));
    }
}

#[test]
fn neutral_slot_toggles_passive_and_active_classes_and_hotkey_container() {
    use gemdota_ui::{PlayerText, Ui, UiText, hud::ItemSlot};
    let mut hud = Hud::mount(mount(29), 6).unwrap();
    let active_neutral = || {
        let mut facts = HudFacts::default();
        facts.inventory.neutral = ItemSlot {
            content: ItemId::new(100),
            enabled: true,
            learned: true,
            passive: false,
            hotkey: Some(UiText::Player(PlayerText::new("G").unwrap())),
            selected: false,
            ..ItemSlot::default()
        };
        facts
    };

    // Active neutral item with bound hotkey G: container is not passive, hotkey badge shows "G".
    hud.bind(UiTime::ZERO, &active_neutral()).unwrap();
    hud.ui.flush();
    let container = hud
        .ui
        .resolve(hud.ui.root(), "inventory_neutral_slot_container")
        .unwrap();
    let slot = hud.ui.resolve(container, "inventory_neutral_slot").unwrap();
    let hotkey_box = hud
        .ui
        .resolve(container, "inventory_neutral_slot_HotkeyContainer")
        .unwrap();
    let hotkey_text = hud.ui.resolve(hotkey_box, "HotkeyText").unwrap();
    let has_class = |ui: &Ui, id, class: &str| {
        ui.panel(id)
            .unwrap()
            .classes
            .iter()
            .any(|c| c.as_str() == class)
    };
    assert!(!has_class(&hud.ui, container, "is_passive"));
    assert!(!has_class(&hud.ui, slot, "is_active"));
    assert!(hud.ui.panel(hotkey_box).unwrap().geometry.visible);
    assert_eq!(
        hud.ui.panel(hotkey_text).unwrap().text.as_deref(),
        Some("G")
    );

    // Aiming / active state: `.is_active` is toggled on the neutral slot and scales `#ItemImage`.
    let mut aiming = active_neutral();
    aiming.inventory.neutral.selected = true;
    hud.bind(UiTime::from_micros(16_000), &aiming).unwrap();
    hud.ui.flush();
    assert!(
        has_class(&hud.ui, slot, "is_active"),
        "aiming neutral slot must carry stock `.is_active` class"
    );
    assert!(
        has_class(&hud.ui, container, "is_active"),
        "neutral slot container should carry `.is_active` when aiming"
    );
    let item_img = hud.ui.resolve(slot, "ItemImage").unwrap();
    assert!(
        hud.ui.panel(item_img).unwrap().style.pre_scale > Ratio::ONE,
        "stock `.Reborn .is_active #ItemImage` must scale the icon up when active"
    );

    // Passive neutral item: `.is_passive` is toggled on the external container so stock CSS hides
    // `#inventory_neutral_slot_HotkeyContainer`.
    let mut passive = active_neutral();
    passive.inventory.neutral.passive = true;
    passive.inventory.neutral.selected = false;
    passive.inventory.neutral.hotkey = None;
    hud.bind(UiTime::from_micros(32_000), &passive).unwrap();
    hud.ui.flush();
    assert!(
        has_class(&hud.ui, container, "is_passive"),
        "passive neutral item must toggle `.is_passive` on `#inventory_neutral_slot_container`"
    );
    assert!(!hud.ui.panel(hotkey_box).unwrap().geometry.visible);
}

#[test]
fn autocast_enabled_emits_particle_scene_quad_with_nonzero_size() {
    use gemdota_ui::Ui;
    use gemdota_ui::draw::{OffscreenSource, Source};
    use gemdota_ui::hud::Automatic;
    let mut hud = Hud::mount(mount(29), 6).unwrap();
    let mut slot = AbilitySlot {
        content: AbilityId::new(1),
        enabled: true,
        learned: true,
        level: 1,
        max_level: 4,
        automatic: Some((Automatic::Cast, false)),
        ..AbilitySlot::default()
    };
    let count_autocast_quads = |ui: &Ui| {
        ui.draw_list()
            .quads()
            .iter()
            .filter(|q| {
                matches!(
                    &q.source,
                    Source::Offscreen(OffscreenSource::ParticleScene { particle: Some(p), .. })
                        if p.as_ref() == "scenes/hud/autocasting"
                )
            })
            .count()
    };

    hud.bind(
        UiTime::ZERO,
        &HudFacts {
            abilities: std::slice::from_ref(&slot),
            ..HudFacts::default()
        },
    )
    .unwrap();
    hud.ui.flush();
    assert_eq!(
        count_autocast_quads(&hud.ui),
        0,
        "autocast OFF must emit zero ParticleScene quads"
    );

    slot.automatic = Some((Automatic::Cast, true));
    hud.bind(
        UiTime::from_micros(200_000),
        &HudFacts {
            abilities: std::slice::from_ref(&slot),
            ..HudFacts::default()
        },
    )
    .unwrap();
    hud.ui.present(UiTime::from_micros(400_000)).unwrap();
    let ab0 = hud.ui.resolve(hud.ui.root(), "Ability0").unwrap();
    let ac = hud.ui.resolve(ab0, "AutoCasting").unwrap();
    let ac_size = hud.ui.panel(ac).unwrap().geometry.content_box.size;
    assert!(
        ac_size[0].raw() > 0 && ac_size[1].raw() > 0,
        "AutoCasting panel must have nonzero content box: {ac_size:?}"
    );
    assert_eq!(
        count_autocast_quads(&hud.ui),
        1,
        "autocast ON must emit exactly one scenes/hud/autocasting ParticleScene quad"
    );
}

#[test]
fn item_charge_restore_border_fills_clockwise_at_0_35_75_100_percent_including_zero_and_two_digit_charges()
 {
    use gemdota_ui::hud::ItemSlot;
    const PERIOD: u32 = 10_000_000;
    let mut hud = Hud::mount(mount(62), 6).unwrap();
    let cases = [
        (0usize, Some(0u16), Some(PERIOD), 0i32), // 0% elapsed (Consecrated Wraps at 0 charges)
        (1, Some(1), Some(PERIOD * 65 / 100), 22938), // 35% elapsed (Holy Locket / Midas)
        (2, Some(1), Some(PERIOD * 25 / 100), 49152), // 75% elapsed
        (3, Some(25), Some(0), 65536),            // 100% elapsed (Holy Locket at 25 charges)
    ];
    let mut facts = HudFacts {
        hero: Some(axe()),
        ..Default::default()
    };
    for (slot, charges, rem, _) in cases {
        facts.inventory.items[slot] = ItemSlot {
            content: ItemId::new(slot as u32 + 10),
            enabled: true,
            learned: true,
            charges,
            recharge: rem.map(|remaining_micros| Cooldown {
                remaining_micros,
                duration_micros: PERIOD,
            }),
            ..Default::default()
        };
    }
    // Slot 4: non-recharging charge item (e.g. Bottle/Wand) -> border hidden.
    facts.inventory.items[4] = ItemSlot {
        content: ItemId::new(14),
        enabled: true,
        learned: true,
        charges: Some(3),
        recharge: None,
        ..Default::default()
    };
    hud.bind(UiTime::ZERO, &facts).unwrap();
    hud.ui.flush();
    let list = hud.ui.draw_list();
    for (slot, charges, _, expected_sweep) in cases {
        let host = hud
            .ui
            .resolve(hud.ui.root(), &format!("inventory_slot_{slot}"))
            .unwrap();
        let border = hud.ui.resolve(host, "ItemChargesBorder").unwrap();
        let label = hud.ui.resolve(host, "ItemCharges").unwrap();
        let border_panel = hud.ui.panel(border).unwrap();
        assert!(
            border_panel.geometry.visible,
            "slot {slot} ItemChargesBorder must be visible"
        );
        let size = border_panel
            .geometry
            .bounds()
            .size
            .map(|u| (u.raw() + 32) / 64);
        assert_eq!(
            size,
            [18, 18],
            "slot {slot} ItemChargesBorder must be 18x18 px as in build 7029"
        );
        assert_eq!(
            hud.ui.panel(label).unwrap().text.as_deref(),
            Some(charges.unwrap().to_string().as_str())
        );
        let clip = list
            .quads()
            .iter()
            .filter(|q| q.panel == border)
            .find_map(|q| q.radial_clip)
            .expect("ItemChargesBorder emits radial clip");
        assert_eq!(clip.start_turn, 0, "slot {slot} starts at 12 o'clock");
        assert!(
            (clip.sweep_turn - expected_sweep).abs() <= 2,
            "slot {slot} clockwise sweep {} != expected {expected_sweep}",
            clip.sweep_turn
        );
    }
    let plain_host = hud.ui.resolve(hud.ui.root(), "inventory_slot_4").unwrap();
    let plain_border = hud.ui.resolve(plain_host, "ItemChargesBorder").unwrap();
    assert!(
        !hud.ui.panel(plain_border).unwrap().geometry.visible,
        "non-recharging charge item hides ItemChargesBorder"
    );
}

#[test]
fn reordering_neutral_enchantments_updates_flow_x_order_and_restores_all_order() {
    use gemdota_ui::hud::{NeutralPart, NeutralShelf, NeutralsView, Offer, Product, ShopTab};
    let stock = mount(63);
    let tier1 = stock.locale().token("DOTA_HUD_Shop_Neutral_Tier1").unwrap();
    let ench_keys = [
        ("item_enhancement_brawny", 101u32),
        ("item_enhancement_alert", 102),
        ("item_enhancement_mystical", 103),
        ("item_enhancement_quickened", 104),
        ("item_enhancement_tough", 105),
        ("item_enhancement_vital", 106),
    ];
    let products: Vec<Product> = ench_keys
        .iter()
        .map(|&(key, id)| {
            Product::from_key(
                stock.locale(),
                ItemId::new(id).unwrap(),
                key,
                tier1.clone(),
                ShopTab::Neutrals,
                None,
            )
            .unwrap()
            .on_shelf(NeutralShelf {
                part: NeutralPart::Enchantment,
                tier: 1,
            })
        })
        .collect();
    let mut hud = Hud::with_shop(stock, 6, &products).unwrap();
    let make_offers = |visible: Option<&[ItemId]>| -> Vec<Offer> {
        products
            .iter()
            .enumerate()
            .map(|(idx, p)| Offer {
                item: p.id,
                cost: 0,
                stock: None,
                owned: false,
                can_purchase: visible.is_none_or(|items| items.contains(&p.id)),
                secret_shop: false,
                at_other_shop: false,
                action: ActionId::new(1000 + idx as u32, 1),
            })
            .collect()
    };
    let bind_order = |hud: &mut Hud, at: u64, order: &[ItemId]| {
        let offers = make_offers((!order.is_empty()).then_some(order));
        let mut facts = HudFacts {
            hero: Some(axe()),
            ..Default::default()
        };
        facts.shop.open = true;
        facts.shop.tab = ShopTab::Neutrals;
        facts.shop.offers = &offers;
        facts.shop.neutrals = NeutralsView {
            all: true,
            selected_crafter: (!order.is_empty()).then_some((0, 0)),
            enchantment_order: [order, &[], &[], &[]],
            opens: [0, 900, 1800, 3000],
            ..NeutralsView::default()
        };
        hud.bind(UiTime::from_micros(at), &facts).unwrap();
        hud.ui.present(UiTime::from_micros(at + 250_000)).unwrap();
    };
    let panel_x_order = |hud: &Hud| -> Vec<ItemId> {
        let grid = hud.ui.resolve(hud.ui.root(), "GridNeutralItems").unwrap();
        let list = hud.ui.resolve(grid, "NeutralEnhancementsList").unwrap();
        let mut cells: Vec<(i32, i32, ItemId)> = hud
            .ui
            .descendants(list)
            .unwrap()
            .iter()
            .filter(|row| row.parent == Some(list) && row.geometry.visible)
            .map(|row| {
                let bounds = row.geometry.bounds();
                let item = hud.shop_item_at_panel(row.id).unwrap();
                (bounds.origin[1].raw(), bounds.origin[0].raw(), item)
            })
            .collect();
        cells.sort_unstable();
        cells.into_iter().map(|(_, _, id)| id).collect()
    };

    let panel_paint_order = |hud: &Hud| -> Vec<ItemId> {
        let grid = hud.ui.resolve(hud.ui.root(), "GridNeutralItems").unwrap();
        let list = hud.ui.resolve(grid, "NeutralEnhancementsList").unwrap();
        hud.ui
            .paint_order()
            .iter()
            .filter_map(|&pid| {
                let row = hud.ui.panel(pid).ok()?;
                (row.parent == Some(list) && row.geometry.visible)
                    .then(|| hud.shop_item_at_panel(pid))
                    .flatten()
            })
            .collect()
    };

    // 1. ALL view preserves catalog shelf order in both flow layout and paint order.
    bind_order(&mut hud, 0, &[]);
    let all_ids: Vec<ItemId> = ench_keys
        .iter()
        .map(|&(_, id)| ItemId::new(id).unwrap())
        .collect();
    assert_eq!(panel_x_order(&hud), all_ids);
    assert_eq!(panel_paint_order(&hud), all_ids);

    // 2. Hero-filtered order places global items (105, 106) ahead of own-attribute items (101, 102)
    // in both flow layout and paint order.
    let filtered_order = [105, 106, 101, 102].map(|id| ItemId::new(id).unwrap());
    bind_order(&mut hud, 300_000, &filtered_order);
    assert_eq!(panel_x_order(&hud), filtered_order);
    assert_eq!(panel_paint_order(&hud), filtered_order);

    // 3. Clearing back to ALL restores original catalog order in both flow layout and paint order.
    bind_order(&mut hud, 600_000, &[]);
    assert_eq!(panel_x_order(&hud), all_ids);
    assert_eq!(panel_paint_order(&hud), all_ids);
}

#[test]
fn reorder_children_updates_paint_order_for_same_z_index_siblings() {
    use gemdota_ui::Ui;
    use heatel::panorama::{Layout, Panel as Xml, StyleInclude, parse_css};

    let layout = Layout {
        styles: vec![StyleInclude {
            path: "s2r://panorama/styles/test.css".into(),
        }],
        scripts: Vec::new(),
        snippets: Vec::new(),
        root: Some(Xml {
            kind: "Panel".into(),
            id: Some("Root".into()),
            children: vec![Xml {
                kind: "Panel".into(),
                id: Some("Stack".into()),
                children: ["A", "B", "C", "D"]
                    .into_iter()
                    .map(|id| Xml {
                        kind: "Panel".into(),
                        id: Some(id.into()),
                        ..Xml::default()
                    })
                    .collect(),
                ..Xml::default()
            }],
            ..Xml::default()
        }),
    };
    let css = parse_css(
        r#"
        #Root { width: 400px; height: 200px; }
        #Stack { width: 400px; height: 200px; }
        #A, #B, #C { width: 100px; height: 100px; z-index: 0; }
        #D { width: 100px; height: 100px; z-index: 1; }
        "#,
    )
    .unwrap();
    let mut ui = Ui::from_styles(
        DocumentId::new(64).unwrap(),
        Viewport::new(400, 200).unwrap(),
        layout,
        |_| Ok(css.clone()),
    )
    .unwrap();
    let stack = ui.resolve(ui.root(), "Stack").unwrap();
    let [a, b, c, d] = ["A", "B", "C", "D"].map(|name| ui.resolve(stack, name).unwrap());
    let paint_of = |ui: &Ui| -> Vec<gemdota_ui::PanelId> {
        ui.paint_order()
            .iter()
            .copied()
            .filter(|id| [a, b, c, d].contains(id))
            .collect()
    };

    ui.flush();
    assert_eq!(paint_of(&ui), vec![a, b, c, d]);

    // Reordering siblings updates same-z-index paint order while keeping higher z-index on top.
    ui.reorder_children(stack, &[c, a, d, b]).unwrap();
    ui.flush();
    assert_eq!(paint_of(&ui), vec![c, a, b, d]);

    // Invalid permutations (duplicates, missing children, foreign panels) are rejected.
    assert!(ui.reorder_children(stack, &[a, b, c]).is_err());
    assert!(ui.reorder_children(stack, &[a, a, b, c]).is_err());
    assert!(ui.reorder_children(stack, &[a, b, c, stack]).is_err());
}

#[test]
fn learned_ability_tooltip_shows_top_right_current_costs_while_unlearned_and_charge_cooldown_stay_hidden()
 {
    use gemdota_ui::{
        Target,
        hud::{Details, Edge, Tooltip, TooltipBody},
    };
    let mut hud = Hud::mount(mount(65), 6).unwrap();
    let slot = hud.ability_buttons().next().unwrap();
    let ability = AbilitySlot {
        content: AbilityId::new(1),
        enabled: true,
        learned: true,
        action: Some(ActionId::new(9, 1)),
        ..Default::default()
    };
    let bar = vec![ability.clone(); 4];
    let loc = &install().locale;
    let base_details = |level, current_mana, current_cooldown_tenths| Details {
        name: Some(
            loc.token("DOTA_Tooltip_ability_axe_berserkers_call")
                .unwrap(),
        ),
        cast_type: Some(loc.token("DOTA_ToolTip_Ability_NoTarget").unwrap()),
        level,
        mana: vec![90, 100, 110, 120],
        cooldown_tenths: vec![144, 128, 112, 96],
        current_mana,
        current_cooldown_tenths,
        ..Details::default()
    };
    let bind_tip = |hud: &mut Hud, at: u64, details: Details| {
        let tip = Tooltip {
            target: Target {
                panel: slot,
                action: ability.action,
            },
            side: Edge::Above,
            body: TooltipBody::Ability(details),
        };
        let facts = HudFacts {
            abilities: &bar,
            hero: Some(axe()),
            tooltip: Some(&tip),
            ..Default::default()
        };
        hud.bind(UiTime::from_micros(at), &facts).unwrap();
        hud.ui.present(UiTime::from_micros(at + 500_000)).unwrap();
    };
    let top_right = |hud: &Hud| -> (bool, Option<String>, Option<String>) {
        let win = hud
            .ui
            .resolve(hud.ui.root(), "DOTATooltipAbilityWindow")
            .unwrap();
        let costs = hud.ui.resolve(win, "CurrentAbilityCosts").unwrap();
        let mana = hud.ui.resolve(costs, "CurrentAbilityManaCost").unwrap();
        let cd = hud.ui.resolve(costs, "CurrentAbilityCooldown").unwrap();
        let vis_text = |id| {
            let p = hud.ui.panel(id).unwrap();
            p.geometry
                .visible
                .then(|| p.text.as_deref().unwrap_or("").trim().to_owned())
        };
        (
            hud.ui.panel(costs).unwrap().geometry.visible,
            vis_text(mana),
            vis_text(cd),
        )
    };

    // 1. Learned active ability (Level 1) shows top-right scaled mana and cooldown with tenths.
    bind_tip(&mut hud, 0, base_details(Some(1), Some(90), Some(144)));
    assert_eq!(
        top_right(&hud),
        (true, Some("90".into()), Some("14.4".into()))
    );

    // 2. Learned Level 4 updates top-right to active level values.
    bind_tip(&mut hud, 600_000, base_details(Some(4), Some(84), Some(61)));
    assert_eq!(
        top_right(&hud),
        (true, Some("84".into()), Some("6.1".into()))
    );

    // 3. Learned charge-based ability shows mana only in top-right (no cast cooldown).
    bind_tip(&mut hud, 1_200_000, base_details(Some(4), Some(75), None));
    assert_eq!(top_right(&hud), (true, Some("75".into()), None));

    // 4. Unlearned ability hides #CurrentAbilityCosts completely.
    bind_tip(&mut hud, 1_800_000, base_details(None, Some(90), Some(144)));
    assert_eq!(top_right(&hud), (false, None, None));
}

#[test]
fn stock_channel_bar_centers_advances_progress_and_hides_cleanly() {
    use gemdota_ui::{
        Image, Ratio, TextureId, UiTime,
        hud::{ChannelBar, Hud, HudFacts},
    };
    let mut hud = Hud::mount(mount(40), 6).unwrap();
    let host = hud.channel_bar_panel();
    let channel = hud.ui.resolve(host, "ChannelBarChannel").unwrap();
    let progress = hud.ui.resolve(host, "ChannelBarProgress").unwrap();
    let label = hud.ui.resolve(host, "ChannelBarLabel").unwrap();
    let icon = hud.ui.resolve(host, "ChannelBarIcon").unwrap();
    let border = hud.ui.resolve(host, "IconBorder").unwrap();

    // 1. Starts collapsed when no unit is channeling.
    hud.bind(UiTime::from_micros(0), &HudFacts::default())
        .unwrap();
    assert!(!hud.ui.panel(host).unwrap().geometry.visible);

    // 2. Active channel shows centered bar, circular icon, progress fill, and formatted label.
    let img = Image::loaded(TextureId::new(1).unwrap(), [128, 128]).unwrap();
    let early = HudFacts {
        channel_bar: Some(ChannelBar {
            icon: Some(img.clone()),
            progress: Ratio::fraction(8, 10).unwrap(),
            remaining_tenths: 24,
        }),
        ..Default::default()
    };
    hud.bind(UiTime::from_micros(100_000), &early).unwrap();
    let rect_px = |hud: &Hud, id| {
        let r = hud.ui.panel(id).unwrap().geometry.rect;
        [
            r.origin[0].raw() / 64,
            r.origin[1].raw() / 64,
            r.size[0].raw() / 64,
            r.size[1].raw() / 64,
        ]
    };
    assert!(hud.ui.panel(host).unwrap().geometry.visible);
    let ch_rect = rect_px(&hud, channel);
    let prog_early = rect_px(&hud, progress);
    let icon_rect = rect_px(&hud, icon);
    let border_rect = rect_px(&hud, border);
    assert_eq!(
        hud.ui.panel(label).unwrap().text.as_deref(),
        Some("Channeling 2.4s")
    );
    assert!(
        (820..=870).contains(&ch_rect[0])
            && (730..=780).contains(&ch_rect[1])
            && (275..=295).contains(&ch_rect[2])
            && ch_rect[3] == 30,
        "ChannelBarChannel should match stock center-screen placement, got {ch_rect:?}"
    );
    assert_eq!(icon_rect[2], 76);
    assert_eq!(icon_rect[3], 76);
    assert_eq!(border_rect[2], 80);
    assert_eq!(border_rect[3], 80);

    // 3. Progress fill shrinks monotonically as remaining time drops.
    let mid = HudFacts {
        channel_bar: Some(ChannelBar {
            icon: Some(img),
            progress: Ratio::fraction(3, 10).unwrap(),
            remaining_tenths: 9,
        }),
        ..Default::default()
    };
    hud.bind(UiTime::from_micros(200_000), &mid).unwrap();
    let prog_mid = rect_px(&hud, progress);
    assert_eq!(
        hud.ui.panel(label).unwrap().text.as_deref(),
        Some("Channeling 0.9s")
    );
    assert!(
        prog_early[2] > prog_mid[2] && prog_mid[2] > 50,
        "progress fill should shrink smoothly: early={prog_early:?} mid={prog_mid:?}"
    );
    assert_eq!(
        prog_early[0], prog_mid[0],
        "progress fill stays left-aligned"
    );

    // 4. Clearing channel_bar hides DOTAChannelBar cleanly.
    hud.bind(UiTime::from_micros(300_000), &HudFacts::default())
        .unwrap();
    assert!(!hud.ui.panel(host).unwrap().geometry.visible);
}

/// Every text of a talent in a language of the game, by its token and with the numbers it asks for.
fn talent_texts(language: &str) -> Vec<(String, Vec<gemdota_ui::SpecialValue>)> {
    let path = format!("resource/localization/abilities_{language}.txt");
    let table = install().read(&path).expect("the texts of abilities");
    let table = String::from_utf8(table).expect("a table in UTF-8");
    let rows = table.lines().filter_map(|line| {
        let mut parts = line.split('"');
        let (key, text) = (parts.nth(1)?, parts.nth(1)?);
        let key = key.to_ascii_lowercase();
        let is_talent =
            key.starts_with("dota_tooltip_ability_special_bonus") && !key.ends_with("_description");
        let names = text.split("{s:").skip(1);
        let numbers = names.filter_map(|rest| rest.split_once('}'));
        let numbers = numbers.map(|(name, _)| gemdota_ui::SpecialValue {
            name: name.into(),
            levels: vec!["125".into()],
        });
        (is_talent && !text.is_empty()).then(|| (key, numbers.collect()))
    });
    let texts: std::collections::BTreeMap<_, _> = rows.collect();
    texts.into_iter().collect()
}

/// A talent has a button of 47 pixels for a text 170 wide. The game breaks a long one into lines there,
/// and writes it smaller only where it is still too high. Russian has longer words than English, and
/// one in ten of its texts would take three lines or has a word wider than the button.
#[test]
fn every_talent_is_told_whole_in_its_button_and_hardly_any_in_smaller_letters() {
    use gemdota_ui::hud::{TalentChoice, TalentTier, TalentTreeView};
    for (language, percent_smaller) in [("english", 2), ("russian", 11)] {
        let mut hud = Hud::mount(mount(61), 6).unwrap();
        hud.ui.set_locale(install().locale_of(language));
        let texts = talent_texts(language);
        assert!(texts.len() >= 1691, "{} texts in {language}", texts.len());
        let mut sizes = std::collections::BTreeMap::<(i32, usize), usize>::new();
        let mut wrong = Vec::new();
        let mut foreign = 0;
        for (page, texts) in texts.chunks(8).enumerate() {
            let choice = |at: usize| {
                let (key, specials) = texts.get(at).unwrap_or(&texts[0]);
                TalentChoice {
                    name: hud.ui.token(key).ok(),
                    specials: specials.clone(),
                    ..TalentChoice::default()
                }
            };
            let tiers = [0, 2, 4, 6].map(|at| TalentTier {
                left: choice(at),
                right: choice(at + 1),
            });
            let talents = TalentTreeView {
                has_tree: true,
                open: true,
                tiers,
                ..TalentTreeView::default()
            };
            let facts = HudFacts {
                talents,
                ..HudFacts::default()
            };
            hud.bind(UiTime::from_micros(page as u64 * 1000 + 1000), &facts)
                .unwrap();
            for label in [2, 1, 4, 3, 6, 5, 8, 7].iter().take(texts.len()) {
                let name = format!("UpgradeName{label}");
                let label = hud.ui.resolve(hud.ui.root(), &name).unwrap();
                let row = hud.ui.panel(label).unwrap();
                let text = row.text.clone().unwrap_or_default();
                let shaped = row.label.as_ref().expect("a text");
                let [across, down] = shaped.size.map(|length| length.raw() / 64);
                foreign += usize::from(text.chars().any(|c| ('а'..='я').contains(&c)));
                let letters = text.chars().filter(|c| !c.is_whitespace()).count();
                let drawn = shaped.lines.iter().map(|line| line.glyphs.len());
                let is_whole = drawn.sum::<usize>() >= letters && shaped.missing == 0;
                if !is_whole || across > 170 || down > 48 || text.contains('{') {
                    wrong.push((text.clone(), across, down));
                }
                let size = (shaped.em[1].raw() / 64, shaped.lines.len());
                *sizes.entry(size).or_default() += 1;
            }
        }
        assert!(wrong.is_empty(), "{language}: {wrong:?}");
        let told = |is_it: fn(i32) -> bool| -> usize {
            let of_size = sizes.iter().filter(|((size, _), _)| is_it(*size));
            of_size.map(|(_, count)| count).sum()
        };
        let [whole, all] = [told(|size| size == 15), told(|_| true)];
        assert_eq!(foreign * 10 > all * 9, language == "russian", "{foreign}");
        assert!(
            100 * (all - whole) <= percent_smaller * all,
            "{language}: {sizes:?}"
        );
        assert_eq!(told(|size| size < 13), 0, "{language}: {sizes:?}");
        assert!(sizes.keys().all(|&(_, lines)| lines <= 3), "{sizes:?}");
    }
}
