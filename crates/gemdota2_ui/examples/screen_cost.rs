//! One measured operation per stamped sample. The external driver times batches.
#[path = "../tests/real/mod.rs"]
pub mod real;

use gemdota2_ui::{
    DocumentId, PlayerText, Ui, UiTime, Viewport, Work,
    hud::{AbilityId, AbilitySlot, Cooldown, HeroStats, Hud, HudFacts, Resource, ShopView},
    menu::{
        ActiveMatchDock, Availability, Dashboard, DashboardState, HeroPick, LadderFilter,
        LobbiesTab, Lobby, MenuPage, PickView, ProfileTab, Settings,
    },
};
use std::{
    hint::black_box,
    io::{self, BufRead},
};

fn report(name: &str, ui: &Ui) {
    let visible = ui.panels().iter().filter(|p| p.geometry.visible).count();
    eprintln!(
        "{name}: {} rows, {visible} visible, motion {}",
        ui.panels().len(),
        ui.has_motion()
    );
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let data = real::install();
    let mount = |n| {
        data.mount(
            DocumentId::new(n).unwrap(),
            Viewport::new(1920, 1080).unwrap(),
            UiTime::ZERO,
        )
    };
    let roster = data.heroes();
    let available = vec![Availability::Available; roster.len()];
    let mut pick = HeroPick::mount(mount(2), &roster)?;
    let view = |seconds| PickView {
        availability: &available,
        inspected: Some(roster[0].id),
        slots: &[],
        captains: None,
        search_query: "",
        locked: false,
        can_lock: true,
        remaining_seconds: seconds,
        revision: 1,
    };
    pick.bind(UiTime::ZERO, view(24))?;
    let mut menu = Dashboard::mount(mount(3), 10)?;
    let room = Lobby {
        host: PlayerText::new("Host")?,
        title: PlayerText::new("Draft")?,
        seats: Default::default(),
        can_start: true,
        can_edit: true,
    };
    let home_state = DashboardState {
        page: MenuPage::Home,
        can_back: false,
        can_forward: false,
        player_name: PlayerText::new("Host")?,
        connect_address: PlayerText::new("127.0.0.1:27015")?,
        local_server: None,
        searching: None,
        options_popover: None,
        allow_bots: false,
        status_message: None,
        status_is_error: false,
        active_match: ActiveMatchDock::default(),
        lobbies_tab: LobbiesTab::Service,
        local_mode_all_pick: false,
        lobbies: &[],
        room: None,
        profile_tab: ProfileTab::History,
        recordings: &[],
        ladder_mode_all_pick: false,
        ladder_filter: LadderFilter::default(),
        ladder_rows: &[],
        ladder_page: 1,
        selected_hero: None,
        hero_search: "",
    };
    let room_state = DashboardState {
        page: MenuPage::Lobbies,
        room: Some(&room),
        ..home_state.clone()
    };
    let mut settings = Settings::mount(mount(4), |_| true)?;
    let (catalog, offers) = data.shop();
    let mut hud = Hud::with_shop(mount(1), 6, &catalog)?;
    let mut abilities: Vec<_> = (1..=4)
        .map(|n| AbilitySlot {
            content: AbilityId::new(n),
            learned: true,
            enabled: true,
            mana_cost: 90,
            ..Default::default()
        })
        .collect();
    abilities[0].cooldown = Some(Cooldown {
        remaining_micros: 9_000_000,
        duration_micros: 12_000_000,
    });
    let mut facts = HudFacts {
        hero: Some(HeroStats {
            hero: roster[0].id,
            level: 3,
            dead: false,
            experience: None,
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
            stats: Default::default(),
        }),
        gold: 1080,
        ..HudFacts::default()
    };
    let bind = |hud: &mut Hud, at, abilities: &[AbilitySlot], facts: &HudFacts<'_>| {
        let mut input = facts.clone();
        input.abilities = abilities;
        hud.bind(at, &input)
    };
    bind(&mut hud, UiTime::ZERO, &abilities, &facts)?;
    let screens = [&mut hud.ui, &mut pick.ui, &mut menu.ui, &mut settings.ui];
    let mut rows = 0;
    let mut visible = 0;
    let mut tick = 5_000_000;
    for (screen, name) in screens.into_iter().zip(["hud", "pick", "menu", "settings"]) {
        screen.present(UiTime::from_micros(tick))?;
        report(name, screen);
        rows += screen.panels().len();
        visible += screen
            .panels()
            .iter()
            .filter(|p| p.geometry.visible)
            .count();
    }
    println!(
        "{} {rows} {visible} hud cooldown shop menu lobby pick timer settings",
        std::process::id()
    );
    let mut hud_draw = hud.ui.draw_list();
    let mut menu_draw = menu.ui.draw_list();
    let mut pick_draw = pick.ui.draw_list();
    let mut settings_draw = settings.ui.draw_list();
    let mut masks = std::collections::BTreeMap::new();
    for list in [&hud_draw, &menu_draw, &pick_draw, &settings_draw] {
        for quad in list.quads() {
            if let gemdota2_ui::draw::Source::Glyph { key, .. } = quad.source
                && let std::collections::btree_map::Entry::Vacant(slot) = masks.entry(key)
            {
                slot.insert(list.fonts().rasterize(key)?);
            }
        }
    }
    eprintln!(
        "{} warm masks, {} bytes",
        masks.len(),
        masks.values().map(|m| m.alpha.len()).sum::<usize>()
    );
    let mut previous = String::new();
    for command in io::stdin().lock().lines() {
        let case = command?;
        if previous != case {
            if case == "shop" {
                facts.shop = ShopView {
                    open: true,
                    offers: &offers,
                    ..ShopView::default()
                };
                bind(&mut hud, UiTime::from_micros(tick), &abilities, &facts)?;
                tick += 1_000_000;
                hud.ui.present(UiTime::from_micros(tick))?;
                report("shop", &hud.ui);
            }
            if case == "lobby" {
                menu.bind(UiTime::from_micros(tick), &room_state, 2)?;
                tick += 1_000_000;
                menu.ui.present(UiTime::from_micros(tick))?;
                report("lobby", &menu.ui);
            }
            previous.clone_from(&case);
        }
        let motion = match case.as_str() {
            "hud" | "shop" => hud.ui.has_motion(),
            "menu" | "lobby" => menu.ui.has_motion(),
            "pick" => pick.ui.has_motion(),
            "settings" => settings.ui.has_motion(),
            _ => true,
        };
        let count = if motion { 64 } else { 4096 };
        let mut work = Work::default();
        for i in 0..count {
            tick += 4167;
            let at = UiTime::from_micros(black_box(tick));
            work = black_box(match case.as_str() {
                "hud" | "shop" => bind(&mut hud, at, &abilities, &facts)?,
                "cooldown" => {
                    abilities[0].cooldown.as_mut().unwrap().remaining_micros =
                        (8 + i % 2) * 1_000_000;
                    bind(&mut hud, at, &abilities, &facts)?
                }
                "menu" => menu.bind(at, &home_state, 1)?,
                "lobby" => menu.bind(at, &room_state, 2)?,
                "pick" => pick.bind(at, view(24))?,
                "timer" => pick.bind(at, view(24 + i % 2))?,
                "settings" => settings.ui.present(at)?,
                _ => return Err("unknown screen cost case".into()),
            });
            let (draw, ui) = match case.as_str() {
                "hud" | "shop" | "cooldown" => (&mut hud_draw, &hud.ui),
                "menu" | "lobby" => (&mut menu_draw, &menu.ui),
                "pick" | "timer" => (&mut pick_draw, &pick.ui),
                _ => (&mut settings_draw, &settings.ui),
            };
            draw.refresh(ui);
            black_box(draw.updates());
        }
        black_box(&masks);
        println!("{count} {work:?}");
    }
    Ok(())
}
