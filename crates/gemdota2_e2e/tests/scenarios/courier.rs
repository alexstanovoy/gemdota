use bota_proto::{
    AbilitySlot, ClientMsg, CourierAbilityRole, HeroId, Order, SlotId, Target, Team, UnitKind,
};
use gemdota2_engine::api::{AppError, CourierCommand, Input, InputError};
use gemdota2_feed::synthetic::{ingest_tick, start_live_seat};
use gemdota2_testkit::{Expected, Server, expect};

#[test]
fn the_disclosed_courier_delivery_role_issues_for_its_owner_only() {
    let server = Server::solo();
    let [mut local, _other] = server.playing([HeroId::AXE, HeroId::PUDGE]);
    let frame = local.frame();
    let raw = frame
        .snapshot()
        .units
        .iter()
        .find(|unit| unit.kind == UnitKind::Courier && unit.owner == Some(SlotId(0)))
        .unwrap();
    let id = raw.id;
    let slot = raw
        .abilities
        .iter()
        .position(|ability| ability.courier_role == Some(CourierAbilityRole::Deliver))
        .unwrap();
    let shown = frame.presented();
    expect(
        frame.courier(SlotId(0)).map(|c| c.observation().id),
        Expected::contract("owner's observed courier", Some(id)),
    );
    expect(
        frame.courier(SlotId(1)).is_none(),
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
                seen: Some(1),
                queue: false,
                order: Order::Cast {
                    slot: AbilitySlot(slot as u8),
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
        .find(|unit| unit.kind == UnitKind::Courier && unit.owner == Some(SlotId(0)))
        .unwrap();
    let index = courier
        .abilities
        .iter()
        .position(|a| a.courier_role == Some(CourierAbilityRole::Deliver))
        .unwrap();
    courier.abilities[index].courier_role = None;
    view.tick += 1;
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
    use gemdota2_engine::api::{Gesture, InputRouter, KeyRoute, Keys, PointerInput};
    use gemdota2_ui::Pointer;
    let keys = Keys::import(
        &gemdota2_testkit::Install::open()
            .read("cfg/dotakeys.lst")
            .unwrap(),
        "ARROW",
    )
    .unwrap();
    let mut router = InputRouter::new(keys);
    let server = Server::solo();
    let [mut local, _other] = server.playing([HeroId::AXE, HeroId::PUDGE]);
    let now = local.now();
    let frame = local.app().sample(now).unwrap();
    let courier = frame.courier(SlotId(0)).unwrap().observation().id;
    let mut bar = super::ui::bar(
        frame
            .hero(SlotId(0))
            .unwrap()
            .observation()
            .abilities
            .iter()
            .filter(|a| a.visible)
            .count(),
    );
    super::bind_hud(&mut bar, now, local.app()).unwrap();
    let ui = bar.ui();
    let panel = ui.resolve(ui.root(), "DeliverItemsButton").unwrap();
    let [x, y, w, h] = ui
        .viewport()
        .physical(ui.panel(panel).unwrap().geometry.bounds())
        .map(|v| v.raw());
    let pixel = [((x + w / 2) / 64) as u32, ((y + h / 2) / 64) as u32];
    let camera = super::input::overhead(bota_proto::Vec2::ZERO);
    let pick = frame
        .picker(&camera, pixel, bota_proto::Fixed::from_int(500))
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
        .press("F3".parse().unwrap(), &frame, SlotId(0))
        .unwrap()
    else {
        panic!("no delivery hotkey")
    };
    let KeyRoute::Issue(selection) = router
        .press("F2".parse().unwrap(), &frame, SlotId(0))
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
