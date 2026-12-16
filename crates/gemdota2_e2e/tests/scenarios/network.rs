use dotaoss_proto::{HeroId, Role, ServerMsg, Vec2};
use gemdota2_engine::api::{
    Action, Clock, Duration, Input, InstanceKey, Phase, SceneChange, SceneReader, Transform,
};
use gemdota2_feed::Match;
use gemdota2_testkit::{Client, Expected, Manual, Server, expect};
use std::collections::BTreeMap;

#[test]
fn one_stalled_frame_holds_the_stream_then_delivers_each_scene_cut_and_tick_once() {
    let server = Server::demo();
    let mut left = server.connect("left");
    left.record_network();
    left.until("first seat", |app| app.phase() == Phase::Lobby);
    let mut right = server.connect("right");
    for (client, hero) in [(&mut left, HeroId::AXE), (&mut right, HeroId::PUDGE)] {
        client.until("selection", |app| app.phase() == Phase::Selecting);
        client.act(Input::LockIn(hero));
    }
    for client in [&mut left, &mut right] {
        client.until("opening cut", |app| app.phase() == Phase::Playing);
    }
    let opening = left.now();
    let stamp = right.frame().presented();
    right.act(Input::Play(
        stamp,
        Action::Move(Vec2::from_ints(7400, 10700)),
    ));
    for _ in 0..6 {
        Client::step(&mut left, &mut right);
    }
    let trace = left.take_network();
    let stall = Duration::from_nanos(1_000_000_000);
    let mut release = None;
    let packets = trace.deliveries(|sent| {
        if sent > opening && release.is_none() {
            release = Some(sent.after(stall).unwrap());
            stall
        } else {
            Duration::from_nanos(0)
        }
    });

    let mut clock = Clock::new(Manual::default());
    let mut session = Match::network();
    session
        .input(
            clock.now().unwrap(),
            Input::Connect {
                name: "left".into(),
                role: Role::Player,
            },
        )
        .unwrap();
    let mut snapshots = Vec::new();
    let mut callbacks = Vec::new();
    let mut arrivals = Vec::new();
    for (at, frame) in packets {
        let is_preamble = frame.len() == dotaoss_proto::PREAMBLE_LEN
            && frame.starts_with(&dotaoss_proto::WIRE_PREAMBLE_MAGIC);
        if !is_preamble {
            match dotaoss_proto::decode_payload::<ServerMsg>(&frame[4..]).unwrap() {
                ServerMsg::Tick(rec) => snapshots.push(rec.view),
                ServerMsg::Spectate(rec) => snapshots.push(rec.view),
                _ => {}
            }
        }
        clock.port_mut().nanos = at.nanos();
        let now = clock.now().unwrap();
        session
            .receive_frame(now, frame, |context| {
                callbacks.push(context.tick().index());
                arrivals.push(at);
            })
            .unwrap();
    }
    expect(
        callbacks,
        Expected::contract(
            "no coalescing of engine event handlers",
            vec![1, 2, 3, 4, 5, 6, 7],
        ),
    );
    expect(
        &arrivals[1..],
        Expected::contract(
            "one blocked packet delays every successor",
            &[release.unwrap(); 6][..],
        ),
    );
    let at = session.last_dispatch().unwrap();
    let frame = session.app().sample(at).unwrap();
    expect(
        (
            session.app().latest_tick().unwrap().index(),
            frame.header().tick,
            frame.header().fraction,
        ),
        Expected::contract(
            "receipts reach 7, playout had reached the tick 1 + 1 cap",
            (7, 2, 0),
        ),
    );
    let mut reader = SceneReader::default();
    let mut positions = BTreeMap::new();
    expect(
        snapshots.len(),
        Expected::contract("one view per lockstep turn", 7),
    );
    for view in snapshots {
        let batch = session.app().next_scene(&mut reader).unwrap();
        expect(
            (batch.cut().tick, batch.cut().sequence, batch.baseline()),
            Expected::contract(
                "unbroken ordered cuts after a short stall",
                (
                    view.tick.index(),
                    u64::from(view.tick.index() - 1),
                    view.tick.index() == 1,
                ),
            ),
        );
        for change in batch.changes() {
            match change {
                SceneChange::Spawn(body) | SceneChange::Update(body) => {
                    positions.insert(body.key, body.transform);
                }
                SceneChange::Revoke(key) => {
                    positions.remove(key);
                }
            }
        }
        let expected = view
            .units
            .iter()
            .map(|unit| {
                (
                    InstanceKey {
                        slot: unit.id.index(),
                        generation: unit.id.generation(),
                    },
                    Transform {
                        xy: [unit.pos.x.raw, unit.pos.y.raw],
                        facing: unit.facing.brads,
                    },
                )
            })
            .collect();
        expect(
            &positions,
            Expected::contract(
                "all public poses from the server before the session fold",
                &expected,
            ),
        );
    }
    expect(
        session.app().next_scene(&mut reader).is_none(),
        Expected::contract("no duplicate cut", true),
    );
}

#[test]
fn advancing_a_lockstep_host_during_a_stall_cannot_rewind_the_next_delivery() {
    let server = Server::demo();
    let [mut local, mut other] = server.playing([HeroId::AXE, HeroId::PUDGE]);
    local.elapse(Duration::from_nanos(1_000_000_000));
    let resume = local.now();
    Client::step(&mut local, &mut other);
    expect(
        local.now().since(resume).is_ok(),
        Expected::contract(
            "after a late acknowledgement the response cannot predate it",
            true,
        ),
    );
    expect(
        local.frame().header().tick,
        Expected::contract(
            "the capped position can now use the second complete record",
            2,
        ),
    );
}
