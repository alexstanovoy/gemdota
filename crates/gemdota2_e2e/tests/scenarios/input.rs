use dotaoss_proto::{
    AbilitySlot, AttackTarget, NavTarget, Order, QueueMode, RecordedOrder, Target, Team, Vec2,
    WorldView,
};
use gemdota2_engine::api::{Action, AppError, Clock, Input, InputError, TickRate};
use gemdota2_feed::synthetic::{ingest_tick, reconnect_app, start_live_seat};
use gemdota2_testkit::{Expected, Manual, expect};

#[test]
fn a_new_feed_invalidates_presented_input_even_at_the_same_tick() {
    let at = Clock::new(Manual::default()).now().unwrap();
    let mut app = start_live_seat(TickRate::new(20).unwrap(), Team::Radiant, 0, at);
    let view = WorldView {
        tick: dotaoss_proto::Tick::new(5),
        viewer: Some(Team::Radiant),
        ..WorldView::default()
    };
    ingest_tick(&mut app, at, view.clone(), vec![], |_| {}).unwrap();
    let displayed = app.sample(at).unwrap().presented();
    reconnect_app(&mut app, at).unwrap();
    ingest_tick(&mut app, at, view, vec![], |_| {}).unwrap();
    let action = Action::Cast(AbilitySlot::of::<0>(), Target::None);
    app.push_input(at, Input::Play(displayed, action)).unwrap();
    expect(
        app.advance_to(at, |_| {}).err(),
        Expected::contract(
            "no cross-epoch orders",
            Some(AppError::Input(InputError::StaleFrame)),
        ),
    );
}

#[test]
fn pointer_commands_preserve_the_exact_aim() {
    let spot = Vec2::from_ints(1738, 2907);
    expect(
        Action::Move(spot).order(),
        Expected::owner(
            "move to clicked location",
            Ok(RecordedOrder::unit(
                None,
                Order::Move {
                    target: NavTarget::Pos(spot),
                },
                QueueMode::Now,
            )),
        ),
    );
    expect(
        Action::Attack(Target::Pos(spot)).order(),
        Expected::owner(
            "attack the clicked location",
            Ok(RecordedOrder::unit(
                None,
                Order::Attack {
                    target: AttackTarget::Pos(spot),
                },
                QueueMode::Now,
            )),
        ),
    );
}

#[test]
fn old_click_cannot_cast_the_rebound_slot_even_when_the_same_spell_returns() {
    use dotaoss_proto::{HeroId, SlotId};
    use gemdota2_testkit::Server;
    let server = Server::demo();
    let [mut player, _opponent] = server.playing([HeroId::AXE, HeroId::PUDGE]);
    let rate = player.app().rate().unwrap();
    let at = player.now();
    let mut app = start_live_seat(rate, Team::Radiant, 1, at);
    let mut view = player.frame().snapshot().clone();
    ingest_tick(&mut app, at, view.clone(), vec![], |_| {}).unwrap();
    let stamp = app.sample(at).unwrap().presented();
    let own = view.player(SlotId::of::<0>()).unwrap().unit.unwrap();
    let unit = view.units.iter_mut().find(|u| u.id == own).unwrap();
    let epoch = unit.ability_layout_epoch() + 2;
    unit.set_ability_layout_epoch(epoch);
    view.tick = view.tick.next().unwrap();
    ingest_tick(&mut app, at, view, vec![], |_| {}).unwrap();
    app.push_input(
        at,
        Input::Play(stamp, Action::Cast(AbilitySlot::of::<0>(), Target::None)),
    )
    .unwrap();
    expect(
        app.advance_to(at, |_| {}).err(),
        Expected::contract(
            "same ability ID, different observed layout revision",
            Some(AppError::Input(InputError::ChangedBinding)),
        ),
    );
}

pub(super) fn overhead(at: Vec2) -> gemdota2_engine::api::Camera {
    use dotaoss_proto::{Angle, Fixed};
    use gemdota2_engine::api::{Camera, WorldPoint};
    Camera::new(
        WorldPoint::at(at, Fixed::from_int(512)),
        Angle { brads: 16384 },
        Angle { brads: 49152 },
        [1920, 1080],
        1024,
    )
    .unwrap()
}

#[test]
fn a_ground_click_uses_the_displayed_ray_and_shift_only_queues_queueable_orders() {
    use dotaoss_proto::{ClientMsg, Fixed, HeroId, SlotId};
    use gemdota2_engine::api::{AllyClick, PickError};
    use gemdota2_testkit::Server;
    let server = Server::demo();
    let [mut player, _] = server.playing([HeroId::AXE, HeroId::PUDGE]);
    let frame = player.frame();
    let camera = overhead(Vec2::from_ints(7104, 10560));
    let trace = frame
        .picker(&camera, [1120, 500], Fixed::from_int(512))
        .unwrap();
    let move_order = trace.context(SlotId::of::<0>(), AllyClick::Follow).unwrap();
    let attack = trace.attack().unwrap().with_shift();
    let stamp = frame.presented();
    let far = overhead(Vec2::from_ints(32760, 0));
    expect(
        frame
            .picker(&far, [1120, 500], Fixed::from_int(512))
            .unwrap()
            .ground(),
        Expected::contract("beyond signed Q16.16 must not wrap", Err(PickError::Range)),
    );
    let spot = Vec2::from_ints(7184, 10580);
    for (seq, input, order, queue) in [
        (
            1,
            move_order,
            Order::Move {
                target: NavTarget::Pos(spot),
            },
            QueueMode::Now,
        ),
        (
            2,
            attack,
            Order::Attack {
                target: AttackTarget::Pos(spot),
            },
            QueueMode::Append,
        ),
        (
            3,
            Input::Play(stamp, Action::Learn(AbilitySlot::of::<0>())).with_shift(),
            Order::Learn {
                slot: AbilitySlot::of::<0>(),
            },
            QueueMode::Now,
        ),
    ] {
        let layout = matches!(order, Order::Learn { .. }).then_some(0);
        let output = player.act(input);
        expect(
            output[0].message(),
            Expected::contract(
                "512/1024 units per pixel, shared queue admission",
                &ClientMsg::Order {
                    seq,
                    unit: None,
                    order,
                    seen: Some(dotaoss_proto::Tick::new(1)),
                    layout,
                    queue,
                },
            ),
        );
    }
}

#[test]
fn stop_and_hold_have_distinct_no_target_orders() {
    expect(
        [Action::Stop.order(), Action::Hold.order()],
        Expected::contract(
            "dotaoss_proto movement and attack at nothing",
            [
                Ok(RecordedOrder::unit(
                    None,
                    Order::Move {
                        target: NavTarget::None,
                    },
                    QueueMode::Now,
                )),
                Ok(RecordedOrder::unit(
                    None,
                    Order::Attack {
                        target: AttackTarget::None,
                    },
                    QueueMode::Now,
                )),
            ],
        ),
    );
}
