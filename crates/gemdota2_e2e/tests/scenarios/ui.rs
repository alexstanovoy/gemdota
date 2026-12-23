use dotaoss_proto::{AbilitySlot, ClientMsg, HeroId, Order, SlotId, Target};
use gemdota2_engine::api::{Action, Input, MatchHud, Phase};
use gemdota2_testkit::{Client, Expected, Server, expect};
use gemdota2_ui::{DocumentId, Pointer, PointerEvent, UiTime, Viewport, Work, hud::Hud};

use gemdota2_testkit::panorama as real;

pub(super) fn bar(count: usize) -> MatchHud {
    let stock = real::install().mount(
        DocumentId::new(1).unwrap(),
        Viewport::new(1920, 1080).unwrap(),
        UiTime::ZERO,
    );
    MatchHud::new(Hud::mount(stock, count).unwrap())
}

#[test]
fn live_stock_hud_shows_the_delayed_record_and_clicks_the_displayed_ability() {
    let server = Server::demo();
    let [mut player, mut other] = server.playing([HeroId::AXE, HeroId::PUDGE]);
    let stamp = player.frame().presented();
    player.act(Input::Play(stamp, Action::Learn(AbilitySlot(0))));
    for _ in 0..4 {
        Client::step(&mut player, &mut other);
    }
    let now = player.now();
    let frame = player.app().sample(now).unwrap();
    let seen = frame.header().tick;
    let mut bar = bar(frame
        .hero(SlotId(0))
        .unwrap()
        .observation()
        .abilities
        .iter()
        .filter(|ability| ability.visible)
        .count());
    super::bind_hud(&mut bar, now, player.app()).unwrap();
    expect(
        super::bind_hud(&mut bar, now, player.app()).unwrap(),
        Expected::owner("no dirty work with identical bindings", Work::default()),
    );
    let label = |scope: &str, name: &str| {
        let owner = bar.ui().resolve(bar.ui().root(), scope).unwrap();
        let id = bar.ui().resolve(owner, name).unwrap();
        bar.ui().panel(id).unwrap().text.as_deref().unwrap()
    };
    let hero = frame.hero(SlotId(0)).unwrap().observation();
    expect(
        label("health_mana", "HealthLabel"),
        Expected::self_check(
            "public current and maximum health using the installed pattern",
            format!("{} / {}", hero.hp, hero.max_hp).as_str(),
        ),
    );
    expect(
        label("topbar", "GameTime"),
        Expected::contract("first second since demo horn", "0:00"),
    );
    expect(
        label("xp", "LevelLabel"),
        Expected::contract("starting hero level", "1"),
    );
    // Build 6997 HUD dump at 1080p. The list starts at (820, 850).
    let list = bar.ui().resolve(bar.ui().root(), "abilities").unwrap();
    let slot = bar.ui().resolve(list, "Ability0").unwrap();
    let image = bar.ui().resolve(slot, "AbilityImage").unwrap();
    let origin = bar.ui().panel(list).unwrap().geometry.rect.origin;
    let rect = bar.ui().panel(image).unwrap().geometry.rect;
    expect(
        rect.origin.map(|v| v.raw() / 64),
        Expected::contract("build 6997 HUD dump, integer device pixels", [827, 948]),
    );
    let local = gemdota2_ui::Rect {
        origin: std::array::from_fn(|i| rect.origin[i] - origin[i]),
        ..rect
    };
    expect(
        local,
        Expected::contract(
            "exact stock list-local box",
            gemdota2_ui::Rect::px(7, 98, 49, 50),
        ),
    );
    let point = bar.ui().viewport().point(851, 973);
    let down = bar
        .pointer(now, Pointer::Mouse, PointerEvent::Down(point))
        .unwrap();
    expect(
        down.is_none(),
        Expected::contract("capture before activation", true),
    );
    let press = bar
        .pointer(now, Pointer::Mouse, PointerEvent::Up(point))
        .unwrap()
        .unwrap();
    let gemdota2_engine::api::HudPress::Ability(press) = press else {
        panic!("expected an ability button")
    };
    let sent = player.act(press.cast(Target::None));
    expect(
        sent[0].message(),
        Expected::contract(
            "installed button 0 and the picked hero's slot 0",
            &ClientMsg::Order {
                seq: 2,
                unit: None,
                order: Order::Cast {
                    slot: AbilitySlot(0),
                    target: Target::None,
                },
                seen: Some(dotaoss_proto::Tick::new(seen)),
                queue: false,
            },
        ),
    );
}

#[test]
fn selecting_and_locking_a_stock_card_starts_the_live_match() {
    let server = Server::solo();
    let mut left = server.connect("june");
    left.until("first seat", |app| app.lobby().slot.is_some());
    let mut right = server.connect("march");
    for client in [&mut left, &mut right] {
        client.until("selection", |app| app.phase() == Phase::Selecting);
    }
    inspect_and_lock(&mut left, HeroId::AXE);
    right.act(Input::LockIn(HeroId::PUDGE));
    left.until("first record", |app| app.phase() == Phase::Playing);
    right.until("first record", |app| app.phase() == Phase::Playing);
    expect(
        left.frame().hero(SlotId(0)).unwrap().observation().hero,
        Expected::owner("picked hero in the match", Some(HeroId::AXE)),
    );
}

#[test]
fn a_live_lobby_binds_the_two_sides_to_their_stock_player_rows() {
    use gemdota2_ui::{
        PlayerText,
        menu::{ActiveMatchDock, Dashboard, DashboardState, LadderFilter, MenuPage, ProfileTab},
    };
    let server = Server::solo();
    let mut left = server.connect("june");
    left.until("opening roster", |app| app.lobby().seats.len() == 2);
    let stock = real::install().mount(
        DocumentId::new(3).unwrap(),
        Viewport::new(1920, 1080).unwrap(),
        UiTime::ZERO,
    );
    let mut menu = Dashboard::mount(stock, 0).unwrap();
    // Locally supplied server metadata. The roster is the server's.
    let title = PlayerText::new("Evening").unwrap();
    let host = PlayerText::new("june").unwrap();
    let room = left.app().lobby().local_room(title.clone()).unwrap();
    expect(
        (room.seats[0].local, room.seats[5].player.is_none()),
        Expected::contract("initial seat and open opponent", (true, true)),
    );
    let make_state = |r| DashboardState {
        page: MenuPage::Lobbies,
        can_back: false,
        can_forward: false,
        player_name: host.clone(),
        connect_address: PlayerText::new("127.0.0.1:27015").unwrap(),
        local_server: None,
        searching: None,
        options_popover: None,
        allow_bots: false,
        status_message: None,
        status_is_error: false,
        active_match: ActiveMatchDock::default(),
        lobby_search: "",
        lobby_form: None,
        lobby_maps: &[],
        lobbies: &[],
        room: Some(r),
        profile_tab: ProfileTab::History,
        recordings: &[],
        ladder_mode_all_pick: false,
        ladder_filter: LadderFilter::default(),
        ladder_rows: &[],
        ladder_page: 1,
        selected_hero: None,
        hero_search: "",
    };
    menu.bind(UiTime::ZERO, &make_state(&room), 1).unwrap();
    let mut right = server.connect("march");
    left.until("other seat", |app| app.phase() == Phase::Selecting);
    right.until("selected session", |app| app.phase() == Phase::Selecting);
    let room = left.app().lobby().local_room(title).unwrap();
    menu.bind(UiTime::from_micros(1_000_000), &make_state(&room), 2)
        .unwrap();
    // Sample after the stock row transition, exactly as for the initial occupant.
    menu.ui.present(UiTime::from_micros(2_000_000)).unwrap();
    let ui = &menu.ui;
    for (row, expected, local) in [("LobbySlot0", "june", true), ("LobbySlot5", "march", false)] {
        let id = ui.resolve(ui.root(), row).unwrap();
        let name_id = ui.resolve(id, "LobbyPlayerName").unwrap();
        let label = ui.panel(name_id).unwrap();
        let name_text = label.text.as_deref().or_else(|| {
            ui.descendants(name_id)
                .ok()?
                .iter()
                .find_map(|p| p.text.as_deref())
        });
        expect(
            (name_text, label.geometry.visible),
            Expected::owner("room shows the disclosed name", (Some(expected), true)),
        );
        expect(
            ui.panel(id)
                .unwrap()
                .classes
                .iter()
                .any(|name| name == "LocalPlayerInSlot"),
            Expected::contract("only the assigned row is local", local),
        );
    }
}

#[test]
fn live_scoreboard_binds_only_disclosed_gold_and_a_confirmed_win_opens_the_end_panel() {
    let server = Server::solo();
    let [mut local, mut other] = server.playing([HeroId::AXE, HeroId::PUDGE]);
    let now = local.now();
    let view = local.app().sample(now).unwrap();
    let slots = view
        .hero(SlotId(0))
        .unwrap()
        .observation()
        .abilities
        .iter()
        .filter(|a| a.visible)
        .count();
    let mut hud = bar(slots);
    hud.show_scores(true);
    super::bind_hud(&mut hud, now, local.app()).unwrap();
    expect(
        super::bind_hud(&mut hud, now, local.app()).unwrap(),
        Expected::contract("retained roster at the same cut", Work::default()),
    );
    let ui = hud.ui();
    let scores = ui.resolve(ui.root(), "scoreboard").unwrap();
    let texts = |name| {
        let row = ui.resolve(scores, name).unwrap();
        ui.descendants(row)
            .unwrap()
            .iter()
            .filter_map(|p| p.text.as_deref())
            .collect::<Vec<_>>()
    };
    let radiant = texts("RadiantScore0");
    let dire = texts("DireScore0");
    let gold = view
        .snapshot()
        .player(SlotId(0))
        .unwrap()
        .gold
        .unwrap()
        .to_string();
    expect(
        (
            radiant.contains(&"left"),
            radiant.contains(&"AXE"),
            radiant.contains(&gold.as_str()),
        ),
        Expected::contract(
            "matching local lobby name, installed token and seat gold",
            (true, true, true),
        ),
    );
    expect(
        (
            dire.contains(&"right"),
            dire.contains(&"PUDGE"),
            dire.contains(&gold.as_str()),
        ),
        Expected::contract(
            "opponent name and hero without private gold",
            (true, true, false),
        ),
    );
    hud.show_scores(false);
    other.act(Input::Leave);
    local.act(Input::EndTurn);
    local.until("win", |app| matches!(app.phase(), Phase::Ended(_)));
    super::bind_hud(&mut hud, local.now(), local.app()).unwrap();
    let ui = hud.ui();
    let panel = ui.resolve(ui.root(), "VictoryLabel").unwrap();
    expect(
        ui.panel(panel)
            .unwrap()
            .text
            .as_ref()
            .unwrap()
            .to_lowercase(),
        Expected::contract(
            "opposing seat left Solo Mid, stock victory token",
            "radiant victory".to_owned(),
        ),
    );
    expect(
        ui.descendants(scores)
            .unwrap()
            .iter()
            .filter_map(|p| p.text.as_deref())
            .any(|s| s == "left" || s == "right"),
        Expected::contract("closing the roster removes player labels", false),
    );
}

#[test]
fn live_team_chat_appears_on_receipt_with_the_original_player_text() {
    use dotaoss_proto::Audience;

    let server = Server::demo();
    let [mut local, _other] = server.playing([HeroId::AXE, HeroId::PUDGE]);
    let before = local.now();
    local.act(Input::Chat {
        audience: Audience::Team,
        text: "here {s:persona}".into(),
    });
    local.until("server hears the line", |app| !app.chat().is_empty());
    let received = local.now();
    let stock = real::install().mount(
        DocumentId::new(3).unwrap(),
        Viewport::new(1920, 1080).unwrap(),
        UiTime::ZERO,
    );
    let mut hud = MatchHud::new(Hud::with_history(stock, 8, &[], 2).unwrap());
    super::bind_hud(&mut hud, before, local.app()).unwrap();
    let hud_chat = hud.ui().resolve(hud.ui().root(), "HudChat").unwrap();
    let line = hud.ui().resolve(hud_chat, "ChatLine0").unwrap();
    expect(
        hud.ui().panel(line).unwrap().text.as_deref(),
        Expected::contract("no future echo in a historical bind", None),
    );
    super::bind_hud(&mut hud, received, local.app()).unwrap();
    expect(
        hud.ui().panel(line).unwrap().text.as_deref(),
        Expected::contract(
            "build 6997 team pattern, foreign braces stay literal",
            Some("[Allies] left: here {s:persona}"),
        ),
    );
    expect(
        super::bind_hud(&mut hud, received, local.app()).unwrap(),
        Expected::contract("no duplicate or reshaped echo", Work::default()),
    );
}

pub(super) fn inspect_and_lock(left: &mut Client, hero: HeroId) {
    use gemdota2_engine::api::{SelectionAction, SelectionScreen};
    use gemdota2_ui::LayoutUnit;
    let data = real::install();
    let stock = data.mount(
        DocumentId::new(2).unwrap(),
        Viewport::new(1920, 1080).unwrap(),
        UiTime::ZERO,
    );
    let mut grid =
        SelectionScreen::mount(stock, &data.locale, left.app().lobby().heroes, |_| None).unwrap();
    let at = left.now();
    grid.bind(at, left.app().lobby()).unwrap();
    left.elapse(gemdota2_engine::api::Duration::from_nanos(1_000_000_000));
    let at = left.now();
    grid.bind(at, left.app().lobby()).unwrap();
    let card = grid.card(hero).unwrap();
    let rect = grid.ui().panel(card).unwrap().geometry.bounds();
    expect(
        rect.size,
        Expected::contract("build 6997 stock card", [51, 83].map(LayoutUnit::px)),
    );
    let click = |grid: &mut SelectionScreen, point| {
        grid.pointer(
            at,
            left.app().lobby(),
            Pointer::Mouse,
            PointerEvent::Down(point),
        )
        .unwrap();
        grid.pointer(
            at,
            left.app().lobby(),
            Pointer::Mouse,
            PointerEvent::Up(point),
        )
        .unwrap()
    };
    let center = |rect: gemdota2_ui::Rect| {
        std::array::from_fn(|i| rect.origin[i] + LayoutUnit::from_raw(rect.size[i].raw() / 2))
    };
    let inspect = click(&mut grid, center(rect));
    expect(
        matches!(inspect, Some(SelectionAction::Inspect(id)) if id == hero),
        Expected::owner("inspect without sending a pick", true),
    );
    let lock = grid.ui().resolve(grid.ui().root(), "LockInButton").unwrap();
    let lock = grid.ui().panel(lock).unwrap().geometry.bounds();
    let Some(SelectionAction::Submit(action)) = click(&mut grid, center(lock)) else {
        panic!("expected active lock control")
    };
    let out = left.act(action);
    expect(
        out.iter().map(|p| p.message().clone()).collect::<Vec<_>>(),
        Expected::contract(
            "one atomic lobby choice",
            vec![
                ClientMsg::Draft(dotaoss_proto::DraftAction::PickHero(hero)),
                ClientMsg::Draft(dotaoss_proto::DraftAction::SetReady(true)),
            ],
        ),
    );
}

#[test]
fn minimap_hero_icons_accurate_in_all_four_quadrants() {
    use dotaoss_proto::{Cheat, Vec2};
    use gemdota2_ui::{Image, TextureId};
    use std::collections::BTreeMap;

    let server = Server::solo_cheats();
    let [mut radiant, mut dire] = server.playing([HeroId::AXE, HeroId::PUDGE]);
    let mut hud = bar(4);
    let minimap_img = Image::loaded(TextureId::new(1).unwrap(), [256, 256]).unwrap();
    let hero_icon = Image::loaded(TextureId::new(2).unwrap(), [32, 32]).unwrap();
    hud.set_art(BTreeMap::new(), BTreeMap::new(), Some(minimap_img));
    let mut icons = BTreeMap::new();
    icons.insert(HeroId::AXE, hero_icon.clone());
    icons.insert(HeroId::PUDGE, hero_icon);
    // Cooked Dota 7.42a MapFrame minimap_bounds: [-256, -256, 18944, 18944].
    let bounds = [-256_i32, -256, 18944, 18944];
    hud.set_extra_art(BTreeMap::new(), icons, BTreeMap::new(), Some(bounds));
    // The only pictures here are the faces.
    hud.set_hero_marks(gemdota2_engine::api::HeroMarks {
        usual: gemdota2_engine::api::HeroMark::Face,
        ..Default::default()
    });

    let quadrants: [(&str, [i32; 2], bool, bool); 4] = [
        ("NW", [3200, 15200], true, true),
        ("NE", [15200, 15200], false, true),
        ("SW", [3200, 3200], true, false),
        ("SE", [15200, 3200], false, false),
    ];

    for (label, target, want_left, want_top) in quadrants {
        let stamp = radiant.frame().presented();
        radiant.act(Input::Play(
            stamp,
            Action::Setup(Cheat::Teleport {
                at: Vec2::from_ints(target[0], target[1]),
            }),
        ));
        for _ in 0..3 {
            Client::step(&mut radiant, &mut dire);
        }
        let now = radiant.now();
        let frame = radiant.app().sample(now).unwrap();
        let pos = frame.hero(SlotId(0)).unwrap().observation().pos;
        let wx = pos.x.to_int();
        let wy = pos.y.to_int();
        super::bind_hud(&mut hud, now, radiant.app()).unwrap();

        let minimap_id = hud.ui().resolve(hud.ui().root(), "minimap").unwrap();
        let panel = hud.ui().panel(minimap_id).unwrap();
        let map = panel.map.as_ref().expect("bound minimap model");
        expect(
            !map.markers.is_empty(),
            Expected::contract("visible hero produces minimap marker", true),
        );
        let marker = &map.markers[0];
        let nx = marker.center[0].raw() as f32 / 65536.0;
        let ny = marker.center[1].raw() as f32 / 65536.0;
        let exp_x = (wx - bounds[0]) as f32 / bounds[2] as f32;
        let exp_y = (bounds[1] + bounds[3] - wy) as f32 / bounds[3] as f32;
        let in_quadrant = (if want_left { nx < 0.35 } else { nx > 0.65 })
            && (if want_top { ny < 0.35 } else { ny > 0.65 });
        let exact = (nx - exp_x).abs() < 0.002 && (ny - exp_y).abs() < 0.002;
        expect(
            (label, in_quadrant, exact),
            Expected::contract(
                "hero icon projects accurately into its minimap quadrant with zero half-map shift",
                (label, true, true),
            ),
        );
    }
}

#[test]
fn dotaoss_core_tooltips_zero_unresolved_tokens_across_all_heroes_and_items() {
    use gemdota2_engine::api::{TickRate, all_tooltip_audit_entries};
    use gemdota2_ui::{DocumentId, Locale, Ui, Viewport};
    use heatel::panorama::{Attribute, Layout, Panel};
    use std::sync::Arc;

    fn find_unresolved_tokens(rendered: &str) -> Vec<String> {
        let mut out = Vec::new();
        let bytes = rendered.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            if bytes[i] == b'%' {
                let start = i + 1;
                if start < bytes.len()
                    && (bytes[start].is_ascii_alphabetic() || bytes[start] == b'_')
                {
                    let mut j = start;
                    while j < bytes.len() && (bytes[j].is_ascii_alphanumeric() || bytes[j] == b'_')
                    {
                        j += 1;
                    }
                    if j < bytes.len() && bytes[j] == b'%' && j - start >= 2 {
                        out.push(rendered[i..=j].to_owned());
                        i = j + 1;
                        continue;
                    }
                }
            } else if bytes[i] == b'{'
                && let Some(rel) = bytes[i + 1..].iter().position(|&b| b == b'}')
            {
                let end = i + 1 + rel;
                let inner = &rendered[i + 1..end];
                if inner.contains(':') {
                    out.push(rendered[i..=end].to_owned());
                    i = end + 1;
                    continue;
                }
            }
            i += 1;
        }
        out
    }

    let dota_dir = std::path::PathBuf::from(
        std::env::var_os("DOTA_DIR").expect("DOTA_DIR must point to Dota game/dota"),
    );
    let source = heatel::DirSource::new(&dota_dir);
    let vpk = heatel::Vpk::open(&source, "pak01_dir.vpk").expect("open Dota pak01_dir.vpk");

    let mut locale = Locale::new("english");
    for loc_path in [
        "resource/localization/dota_english.txt",
        "resource/localization/abilities_english.txt",
    ] {
        let bytes = vpk.read_file(&source, loc_path).expect("read localization");
        locale.extend(&bytes).expect("extend locale");
    }
    let locale = Arc::new(locale);

    let layout = Layout {
        root: Some(Panel {
            kind: "Panel".into(),
            id: Some("Root".into()),
            children: vec![Panel {
                kind: "Label".into(),
                id: Some("Desc".into()),
                attributes: vec![Attribute {
                    name: "html".into(),
                    value: "true".into(),
                }],
                ..Panel::default()
            }],
            ..Panel::default()
        }),
        ..Layout::default()
    };
    let mut ui = Ui::from_styles(
        DocumentId::new(905).unwrap(),
        Viewport::new(1920, 1080).unwrap(),
        layout,
        |_| Ok(heatel::panorama::Stylesheet::default()),
    )
    .expect("mount test ui");
    ui.set_locale(locale.clone());
    ui.flush();
    let desc = ui.resolve(ui.root(), "Desc").unwrap();

    let rate = TickRate::new(30).expect("30 Hz");
    let entries = all_tooltip_audit_entries(rate);
    let mut abilities_checked = 0usize;
    let mut scepter_checked = 0usize;
    let mut shard_checked = 0usize;
    let mut talents_checked = 0usize;
    let mut items_checked = 0usize;
    let mut failures = Vec::new();

    // Upstream `dotaoss_core` currently keeps these 3 standalone passive unique talents on the
    // talent block without imported `AbilityData` rows (see `dotaoss_core::ability_draft`).
    // Never hardcode per-talent numbers in `gemdota2`; pin the exact upstream gap set so any
    // regression fails immediately and upstream fixes surface as an unexpected pass to remove!
    const UPSTREAM_DOTAOSS_CORE_TALENT_GAP: &[&str] = &[
        "special_bonus_unique_beastmaster_5",
        "special_bonus_unique_beastmaster_6",
        "special_bonus_unique_faceless_void_4",
    ];
    let mut upstream_gap_seen = Vec::new();
    for entry in entries {
        let Ok(tok) = locale.token(&entry.token_key) else {
            continue;
        };
        let raw = locale.get(&tok).unwrap_or("");
        match entry.category {
            "ability" => abilities_checked += 1,
            "scepter" => scepter_checked += 1,
            "shard" => shard_checked += 1,
            "talent" => talents_checked += 1,
            "item" => items_checked += 1,
            _ => {}
        }
        ui.set_specials(desc, Some(1), entry.specials).unwrap();
        ui.set_token(desc, Some(tok)).unwrap();
        ui.flush();
        let rendered = ui.panel(desc).unwrap().text.as_deref().unwrap_or("");
        let is_unresolved = if rendered.is_empty() {
            !raw.trim().is_empty()
        } else {
            !find_unresolved_tokens(rendered).is_empty()
        };
        if is_unresolved {
            if entry.category == "talent" && UPSTREAM_DOTAOSS_CORE_TALENT_GAP.contains(&entry.owner)
            {
                upstream_gap_seen.push(entry.owner);
                continue;
            }
            if rendered.is_empty() {
                failures.push(format!(
                    "{}:{}: unresolved dialog var in raw={raw:?}",
                    entry.category, entry.owner
                ));
            } else {
                let leftovers = find_unresolved_tokens(rendered);
                failures.push(format!(
                    "{}:{}: unresolved {leftovers:?} in {rendered:?}",
                    entry.category, entry.owner
                ));
            }
        }
    }
    upstream_gap_seen.sort_unstable();

    eprintln!(
        "tooltip audit: abilities={abilities_checked} scepter={scepter_checked} shard={shard_checked} talents={talents_checked} items={items_checked} failures={} upstream_gap={}",
        failures.len(),
        upstream_gap_seen.len()
    );
    for f in failures.iter().take(40) {
        eprintln!("  UNRESOLVED: {f}");
    }

    expect(
        (
            abilities_checked >= 500,
            scepter_checked + shard_checked >= 179,
            talents_checked >= 900,
            items_checked >= 200,
            upstream_gap_seen,
            failures,
        ),
        Expected::contract(
            "Zero unresolved %var% or {s:var} tooltip tokens across all 128 heroes (abilities, active Scepter/Shard upgrades, talents) and all items from dotaoss_core",
            (
                true,
                true,
                true,
                true,
                UPSTREAM_DOTAOSS_CORE_TALENT_GAP.to_vec(),
                Vec::new(),
            ),
        ),
    );
}

#[cfg(feature = "cook")]
#[test]
fn panorama_closure_and_ui_native_tag_tables_match_exactly() {
    use gemdota2_cooker::closure;
    use gemdota2_ui::native;
    expect(
        (
            closure::ALIAS_TAGS == native::ALIAS_TAGS,
            closure::CORE_TAGS == native::CORE_TAGS,
            closure::NATIVE_TAGS == native::NATIVE_TAGS,
        ),
        Expected::contract(
            "Cooker Panorama closure tag tables (ALIAS_TAGS, CORE_TAGS, NATIVE_TAGS) must match gemdota2_ui::native verbatim",
            (true, true, true),
        ),
    );
}

#[test]
fn a_hud_asks_for_its_images_until_they_have_loaded_and_never_again() {
    use gemdota2_client::hud::{HudStage, ImageLinks, OffscreenAvailability};
    use gemdota2_client::hydrate::panorama_image_path;
    use gemdota2_engine::api::PaintRegion;
    use std::collections::BTreeMap;

    let mut stage = HudStage::default();
    stage.mount(bar(4), Vec::new(), BTreeMap::new()).unwrap();
    let mut asked = |loaded: bool| {
        let mut count = 0;
        stage
            .refresh_surface(OffscreenAvailability::default(), |_, images| {
                count = images.len();
                if !loaded {
                    return ImageLinks::Loading;
                }
                let region = PaintRegion::full(1, 0, false);
                let paths = images.iter().map(|raw| panorama_image_path(raw));
                ImageLinks::Changed(Vec::new(), paths.map(|path| (path, region)).collect())
            })
            .unwrap();
        count
    };
    let first = asked(false);
    expect(
        [first > 0, asked(false) == first, asked(true) == first],
        Expected::contract(
            "an image that is still to load is asked for every frame",
            [true; 3],
        ),
    );
    expect(
        asked(true),
        Expected::contract("an image with a region is not looked up again", 0),
    );
}
