use bota_proto::{
    AbilitySlot, ClientMsg, CourierAbilityRole, HeroId, Order, SlotId, Target, Team, UnitKind,
};
use gemdota2_engine::api::{CourierCommand, Input, InputError, World};
use gemdota2_testkit::{Expected, Server, expect};
use std::sync::Arc;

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
    let mut world = World::new(rate, Team::Radiant, 0);
    world
        .ingest(at, Arc::new(view.clone()), &[], |_| {})
        .unwrap();
    let stamp = world.sample(at).unwrap().presented();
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
    world
        .ingest(at, Arc::new(view.clone()), &[], |_| {})
        .unwrap();
    expect(
        world
            .route_courier(stamp, SlotId(0), CourierCommand::Deliver)
            .err(),
        Expected::contract("same ID, revoked role", Some(InputError::ChangedBinding)),
    );
    let mut without = World::new(rate, Team::Radiant, 0);
    without.ingest(at, Arc::new(view), &[], |_| {}).unwrap();
    let new = without.sample(at).unwrap().presented();
    expect(
        without
            .route_courier(new, SlotId(0), CourierCommand::Deliver)
            .err(),
        Expected::contract(
            "an anonymous button cannot deliver",
            Some(InputError::InvalidSlot),
        ),
    );
}
