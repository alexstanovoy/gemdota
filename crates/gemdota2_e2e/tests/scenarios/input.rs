use bota_proto::{AbilitySlot, Order, Target, Team, Vec2, WorldView};
use gemdota2_engine::api::{Action, Clock, InputError, TickRate, World};
use gemdota2_testkit::{Expected, Manual, expect};
use std::sync::Arc;

#[test]
fn a_new_feed_invalidates_presented_input_even_at_the_same_tick() {
    let mut world = World::new(TickRate::synthetic(20).unwrap(), Team::Radiant, 0);
    let at = Clock::new(Manual::default()).now().unwrap();
    let view = Arc::new(WorldView {
        tick: 5,
        viewer: Some(Team::Radiant),
        ..WorldView::default()
    });
    world.ingest(at, view.clone(), &[], |_| {}).unwrap();
    let displayed = world.sample(at).unwrap().presented();
    world.reconnect().unwrap();
    world.ingest(at, view, &[], |_| {}).unwrap();
    let action = Action::Cast(AbilitySlot(0), Target::None);
    expect(
        world.route(displayed, bota_proto::SlotId(0), action).err(),
        Expected::contract("no cross-epoch orders", Some(InputError::StaleFrame)),
    );
}

#[test]
fn pointer_commands_preserve_the_exact_aim() {
    let spot = Vec2::from_ints(1738, 2907);
    expect(
        Action::Move(spot).order(),
        Expected::owner(
            "move to clicked location",
            Order::Move {
                target: Target::Pos(spot),
            },
        ),
    );
    expect(
        Action::Attack(Target::Pos(spot)).order(),
        Expected::owner(
            "attack the clicked location",
            Order::Attack {
                target: Target::Pos(spot),
            },
        ),
    );
}

#[test]
fn old_click_cannot_cast_the_rebound_slot_even_when_the_same_spell_returns() {
    use bota_proto::{HeroId, SlotId};
    use gemdota2_testkit::Server;
    let server = Server::demo();
    let [mut player, _opponent] = server.playing([HeroId::AXE, HeroId::PUDGE]);
    let rate = player.app().rate().unwrap();
    let mut world = World::new(rate, Team::Radiant, 1);
    let mut view = player.frame().snapshot().clone();
    let at = player.now();
    world
        .ingest(at, Arc::new(view.clone()), &[], |_| {})
        .unwrap();
    let stamp = world.sample(at).unwrap().presented();
    let own = view.player(SlotId(0)).unwrap().unit.unwrap();
    let unit = view.units.iter_mut().find(|u| u.id == own).unwrap();
    unit.ability_layout_epoch += 2;
    view.tick += 1;
    world.ingest(at, Arc::new(view), &[], |_| {}).unwrap();
    expect(
        world
            .route(stamp, SlotId(0), Action::Cast(AbilitySlot(0), Target::None))
            .err(),
        Expected::contract(
            "same ability ID, different observed layout revision",
            Some(InputError::ChangedBinding),
        ),
    );
}
