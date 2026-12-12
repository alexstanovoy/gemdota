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
