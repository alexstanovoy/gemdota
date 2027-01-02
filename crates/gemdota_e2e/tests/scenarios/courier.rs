use dotaoss_proto::{
    AbilityId, AbilitySlot, ClientMsg, HeroId, Order, SlotId, Target, Team, UnitKind,
};
use gemdota_engine::api::{AppError, CourierCommand, Input, InputError};
use gemdota_feed::synthetic::{ingest_tick, start_live_seat};
use gemdota_testkit::{Expected, Server, expect};

#[test]
fn the_disclosed_courier_delivery_role_issues_for_its_owner_only() {
    let server = Server::solo();
    let [mut local, _other] = server.playing([HeroId::AXE, HeroId::PUDGE]);
    let frame = local.frame();
    let raw = frame
        .snapshot()
        .units
        .iter()
        .find(|unit| unit.kind == UnitKind::Courier && unit.owner == Some(SlotId::of::<0>()))
        .unwrap();
    let id = raw.id;
    let slot = raw
        .abilities
        .iter()
        .position(|ability| ability.id == AbilityId::DELIVER)
        .unwrap();
    let shown = frame.presented();
    expect(
        frame.courier(SlotId::of::<0>()).map(|c| c.observation().id),
        Expected::contract("owner's observed courier", Some(id)),
    );
    expect(
        frame.courier(SlotId::of::<1>()).is_none(),
        Expected::contract("no foreign command surface", true),
    );
    let sent = local.act(Input::Courier(shown, CourierCommand::Deliver));
    expect(
        sent[0].message(),
        Expected::contract(
            "unit and slot from the projected role",
            &ClientMsg::Order {
                unit: Some(id),
                seq: 1,
                seen: Some(dotaoss_proto::Tick::new(1)),
                layout: Some(0),
                queue: dotaoss_proto::QueueMode::Now,
                order: Order::Cast {
                    slot: AbilitySlot::new(slot as u8).expect("valid slot"),
                    target: Target::None,
                },
            },
        ),
    );
    local.until("courier order received", |app| app.receipt().is_some());
    expect(
        local.app().receipt().unwrap().0,
        Expected::contract("one admitted courier order", 1),
    );
}

#[test]
fn a_missing_or_rebound_role_never_falls_back_to_a_courier_ability_id() {
    let server = Server::solo();
    let [mut local, _other] = server.playing([HeroId::AXE, HeroId::PUDGE]);
    let at = local.now();
    let rate = local.app().rate().unwrap();
    let mut view = local.frame().snapshot().clone();
    let mut app = start_live_seat(rate, Team::Radiant, 0, at);
    ingest_tick(&mut app, at, view.clone(), vec![], |_| {}).unwrap();
    let stamp = app.sample(at).unwrap().presented();
    let courier = view
        .units
        .iter_mut()
        .find(|unit| unit.kind == UnitKind::Courier && unit.owner == Some(SlotId::of::<0>()))
        .unwrap();
    let index = courier
        .abilities
        .iter()
        .position(|a| a.id == AbilityId::DELIVER)
        .unwrap();
    courier.abilities[index].id = AbilityId::BERSERKERS_CALL;
    view.tick = view.tick.next().unwrap();
    ingest_tick(&mut app, at, view.clone(), vec![], |_| {}).unwrap();
    app.push_input(at, Input::Courier(stamp, CourierCommand::Deliver))
        .unwrap();
    expect(
        app.advance_to(at, |_| {}).err(),
        Expected::contract(
            "same ID, revoked role",
            Some(AppError::Input(InputError::ChangedBinding)),
        ),
    );
    let mut without = start_live_seat(rate, Team::Radiant, 0, at);
    ingest_tick(&mut without, at, view, vec![], |_| {}).unwrap();
    let new = without.sample(at).unwrap().presented();
    without
        .push_input(at, Input::Courier(new, CourierCommand::Deliver))
        .unwrap();
    expect(
        without.advance_to(at, |_| {}).err(),
        Expected::contract(
            "an anonymous button cannot deliver",
            Some(AppError::Input(InputError::InvalidSlot)),
        ),
    );
}

#[test]
fn the_installed_courier_button_and_hotkeys_target_the_same_displayed_body() {
    use gemdota_engine::api::{Gesture, InputRouter, KeyRoute, PointerInput};
    use gemdota_ui::Pointer;
    let mut router = InputRouter::new(super::load_keys("ARROW"));
    let server = Server::solo();
    let [mut local, _other] = server.playing([HeroId::AXE, HeroId::PUDGE]);
    let now = local.now();
    let frame = local.app().sample(now).unwrap();
    let courier = frame.courier(SlotId::of::<0>()).unwrap().observation().id;
    let mut bar = super::ui::bar(
        frame
            .hero(SlotId::of::<0>())
            .unwrap()
            .observation()
            .abilities
            .len(),
    );
    super::bind_hud(&mut bar, now, local.app()).unwrap();
    let ui = bar.ui();
    let panel = ui.resolve(ui.root(), "DeliverItemsButton").unwrap();
    let [x, y, w, h] = ui
        .viewport()
        .physical(ui.panel(panel).unwrap().geometry.bounds())
        .map(|v| v.raw());
    let pixel = [((x + w / 2) / 64) as u32, ((y + h / 2) / 64) as u32];
    let camera = super::input::overhead(dotaoss_proto::Vec2::ZERO);
    let pick = frame
        .picker(&camera, pixel, dotaoss_proto::Fixed::from_int(500))
        .unwrap();
    let mut button = |gesture| {
        router
            .pointer(
                &mut bar,
                PointerInput {
                    at: now,
                    source: Pointer::Mouse,
                    gesture,
                    shift: false,
                },
                &pick,
            )
            .unwrap()
            .1
    };
    expect(
        matches!(button(Gesture::Down), KeyRoute::Ignored),
        Expected::contract("button press captures without firing before release", true),
    );
    let KeyRoute::Issue(clicked) = button(Gesture::Up) else {
        panic!("stock deliver button did not activate")
    };
    let KeyRoute::Issue(keyed) = router
        .press("F3".parse().unwrap(), &frame, SlotId::of::<0>())
        .unwrap()
    else {
        panic!("no delivery hotkey")
    };
    let KeyRoute::Issue(selection) = router
        .press("F2".parse().unwrap(), &frame, SlotId::of::<0>())
        .unwrap()
    else {
        panic!("no selection hotkey")
    };
    for input in [&clicked, &keyed] {
        expect(
            matches!(input,Input::Courier(stamp,CourierCommand::Deliver) if *stamp==frame.presented()),
            Expected::contract(
                "installed F3 and delivery button resolve the same role and cut",
                true,
            ),
        );
    }
    local.act(selection);
    expect(
        local.app().selected(),
        Expected::contract("F2 selects the displayed owner courier", Some(courier)),
    );
    let sent = local.act(clicked);
    expect(
        matches!(sent[0].message(),ClientMsg::Order{unit:Some(id),order:Order::Cast{..},..} if *id==courier),
        Expected::contract(
            "courier selection stays separate from the issuer of the courier action",
            true,
        ),
    );
}

#[cfg(all(feature = "render", not(target_arch = "wasm32")))]
#[test]
fn a_courier_obeys_its_buttons_and_bursts_into_speed() {
    use super::{
        duel::Duel,
        hud_heroes::{expect_that, hero},
        screen::at,
    };
    let mut duel = Duel::alone(hero("legion_commander"));
    let (id, place) = {
        let snap = duel.screen.presenter.match_snapshot(at(duel.screen.now));
        let frame = snap.frame.as_ref().expect("frame");
        let own = frame.courier(SlotId::of::<0>()).expect("courier");
        (own.observation().id, own.observation().pos)
    };
    duel.screen
        .presenter
        .focus_point(at(duel.screen.now), place);
    duel.ticks(30);
    let mut burst_count = 0usize;
    for command in [
        None,
        Some(CourierCommand::Deliver),
        Some(CourierCommand::SpeedBurst),
    ] {
        let now = at(duel.screen.now);
        let stamp = duel
            .screen
            .presenter
            .match_snapshot(now)
            .frame
            .expect("frame")
            .presented();
        let input = command.map_or(Input::Select(stamp, id), |cmd| Input::Courier(stamp, cmd));
        duel.screen.forget();
        let done = duel.screen.presenter.input(now, input);
        expect(
            done.is_ok(),
            Expected::contract("courier input accepted", true),
        );
        for _ in 0..30 {
            duel.ticks(1);
            burst_count = burst_count.max(duel.screen.effects("courier_speed").len());
        }
        expect_that(
            (command, duel.screen.peak()),
            duel.screen.peak() > 0.05,
            "courier action produces audible sound",
        );
    }
    expect(
        burst_count,
        Expected::contract("speed burst activates courier_speed once", 1),
    );
}

/// The bottom-right courier bar exposes its four control buttons, and selecting a level-1 courier
/// shows all seven stock abilities in exact stock order with the filmed hotkeys Q, W, E, -, F, -, -.
#[cfg(all(feature = "render", not(target_arch = "wasm32")))]
#[test]
fn the_courier_shows_its_control_buttons_and_stock_ability_hotkeys() {
    use super::{
        hud_heroes::{fresh_demo, hover_panel, panel, step_ticks, texts},
        screen::at,
    };
    let _gpu = super::gpu_permit();
    let mut screen = fresh_demo(HeroId::AXE);
    step_ticks(&mut screen, 20);
    let ui = screen.ui();
    let controls_visible: Vec<bool> = [
        "SelectCourierButton",
        "DeliverItemsButton",
        "CourierBurstButton",
        "CourierShieldButton",
    ]
    .into_iter()
    .map(|name| {
        ui.resolve(panel(ui, &["courier"]), name)
            .is_ok_and(|id| ui.is_panel_shown(id))
    })
    .collect();
    expect(
        controls_visible,
        Expected::contract(
            "all four courier control buttons are shown in the bottom-right courier bar",
            vec![true; 4],
        ),
    );

    let now = at(screen.now);
    let (stamp, courier_id, frame_abilities) = {
        let snap = screen.presenter.match_snapshot(now);
        let frame = snap.frame.as_ref().expect("frame");
        let own = frame.courier(SlotId::of::<0>()).expect("courier");
        let obs = own.observation();
        let ids: Vec<dotaoss_proto::AbilityId> =
            obs.abilities.iter().take(7).map(|a| a.id).collect();
        (frame.presented(), obs.id, ids)
    };
    expect(
        frame_abilities,
        Expected::contract(
            "level-1 courier carries the seven stock courier ability IDs in exact stock order",
            dotaoss_core::COURIER_ABILITIES.to_vec(),
        ),
    );

    screen
        .presenter
        .input(now, Input::Select(stamp, courier_id))
        .expect("select courier");
    step_ticks(&mut screen, 10);

    let ui = screen.ui();
    let bar = panel(ui, &["abilities"]);
    let button_ids: Vec<_> = (0..7)
        .filter_map(|slot| {
            let host = ui.resolve(bar, &format!("Ability{slot}")).ok()?;
            let btn = ui.resolve(host, "AbilityButton").ok()?;
            ui.panel(btn).ok()?.geometry.visible.then_some(btn)
        })
        .collect();
    let slot_keys: Vec<String> = (0..button_ids.len())
        .map(|slot| {
            ui.resolve(bar, &format!("Ability{slot}"))
                .ok()
                .and_then(|btn| ui.resolve(btn, "HotkeyText").ok())
                .filter(|&txt| ui.is_panel_shown(txt))
                .and_then(|txt| ui.panel(txt).ok()?.text.clone())
                .unwrap_or_default()
        })
        .collect();
    expect(
        (button_ids.len(), slot_keys),
        Expected::contract(
            "selected level-1 courier exposes 7 ability buttons with filmed hotkeys Q, W, E, _, F, _, _",
            (
                7,
                ["Q", "W", "E", "", "F", "", ""].map(str::to_owned).to_vec(),
            ),
        ),
    );

    let expected_titles: Vec<String> = dotaoss_core::COURIER_ABILITIES
        .iter()
        .map(|&id| {
            let key = dotaoss_core::ability_def(id).expect("courier ability").key;
            let token = screen
                .ui()
                .token(&format!("DOTA_Tooltip_ability_{key}"))
                .expect("courier ability token");
            screen
                .ui()
                .locale()
                .get(&token)
                .expect("localized courier ability name")
                .trim()
                .to_ascii_uppercase()
        })
        .collect();
    let mut hud_titles = Vec::new();
    for btn in button_ids {
        hover_panel(&mut screen, btn);
        hud_titles.push(
            texts(screen.ui(), &["Tooltips"])
                .into_iter()
                .next()
                .unwrap_or_default()
                .to_ascii_uppercase(),
        );
    }
    expect(
        hud_titles,
        Expected::contract(
            "courier HUD buttons appear in exact stock ability order",
            expected_titles,
        ),
    );
}

#[cfg(all(feature = "render", not(target_arch = "wasm32")))]
#[test]
#[ignore = "red: GD-G10-023: a selected courier shows level pips, attack 0, no bounty row, and a dropped health bar"]
fn a_selected_courier_hud_omits_pips_and_talent_plus_and_shows_attack_bounty_and_bar_height() {
    use super::{
        hud_heroes::{fresh_demo, panel, place, step_ticks, texts},
        screen::at,
    };
    let _gpu = super::gpu_permit();
    let mut screen = fresh_demo(HeroId::AXE);
    step_ticks(&mut screen, 20);
    let hero_hp_y = place(screen.ui(), &["health_mana", "HealthProgress"])[1];

    let now = at(screen.now);
    let (stamp, courier_id) = {
        let snap = screen.presenter.match_snapshot(now);
        let frame = snap.frame.as_ref().expect("frame");
        let own = frame.courier(SlotId::of::<0>()).expect("courier");
        (frame.presented(), own.observation().id)
    };
    screen
        .presenter
        .input(now, Input::Select(stamp, courier_id))
        .expect("select courier");
    step_ticks(&mut screen, 15);

    let ui = screen.ui();
    let abilities = panel(ui, &["abilities"]);
    let visible_pips = ui
        .descendants(abilities)
        .expect("ability bar")
        .iter()
        .filter(|row| {
            row.geometry.visible
                && row
                    .name
                    .as_deref()
                    .and_then(|n| n.strip_prefix("Level"))
                    .is_some_and(|n| n.parse::<u8>().is_ok())
        })
        .count();
    let stat_branch_shown = ui
        .resolve(ui.root(), "StatBranch")
        .is_ok_and(|id| ui.is_panel_shown(id));
    let level_up_tabs_shown = ui
        .descendants(abilities)
        .expect("ability bar")
        .iter()
        .any(|row| row.geometry.visible && row.name.as_deref() == Some("LevelUpTab"));
    let damage_texts = texts(ui, &["stats", "Damage"]);
    let attack_is_one = damage_texts.iter().any(|t| t == "1");
    let bounty_shown = ui
        .resolve(panel(ui, &["stats"]), "Bounty")
        .is_ok_and(|id| ui.is_panel_shown(id));
    let bounty_texts = if bounty_shown {
        texts(ui, &["stats", "Bounty"])
    } else {
        Vec::new()
    };
    let has_bounty_row = bounty_shown && bounty_texts.iter().any(|t| t.contains("25"));
    let courier_hp_y = place(ui, &["health_mana", "HealthProgress"])[1];

    expect(
        (
            visible_pips,
            stat_branch_shown || level_up_tabs_shown,
            attack_is_one,
            has_bounty_row,
            courier_hp_y,
        ),
        Expected::contract(
            "selected courier shows no level pips, no gold + upgrade button, attack 1, bounty row, and hero-aligned health bar",
            (0, false, true, true, hero_hp_y),
        ),
    );
}
