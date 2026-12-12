use bota_proto::{
    Audience, Body, ClientMsg, Heard, Line, PlayerId, Role, ServerMsg, SlotId, Speaker, TickMode,
};
use gemdota2_engine::api::{AppError, ClientApp, Clock, Input, InputError, Phase};
use gemdota2_feed::Session;
use gemdota2_testkit::{Expected, Manual, expect};

#[test]
fn chat_is_published_only_on_echo_and_unaddressed_lines_are_discarded() {
    let mut app = ClientApp::new(Session::default());
    let mut clock = Clock::new(Manual::default());
    let at = clock.now().unwrap();
    app.input(at, Input::Connect("june".into())).unwrap();
    app.advance_to(at, |_| {}).unwrap();
    let first = app.pop_outgoing().unwrap();
    expect(first.at(), Expected::contract("enqueue in handler", at));
    expect(
        matches!(first.message(), ClientMsg::Hello{role:Role::Player,name,..} if name=="june"),
        Expected::contract("seat hello", true),
    );
    expect(
        matches!(
            app.pop_outgoing().unwrap().message(),
            ClientMsg::Catalogue(_)
        ),
        Expected::contract("catalogue immediately follows hello", true),
    );
    clock.port_mut().nanos = 1;
    let at = clock.now().unwrap();
    app.server(
        at,
        ServerMsg::Welcome {
            player_id: PlayerId(1),
            slot: Some(SlotId(0)),
            tick_rate: 20,
            mode: TickMode::Lockstep,
        },
    )
    .unwrap();
    app.input(
        at,
        Input::Chat {
            audience: Audience::All,
            text: "ready".into(),
        },
    )
    .unwrap();
    app.advance_to(at, |_| {}).unwrap();
    expect(
        app.phase(),
        Expected::owner("connected to lobby", Phase::Lobby),
    );
    expect(app.chat().len(), Expected::contract("no local echo", 0));
    let line = Line {
        to: Audience::All,
        body: Body::Text("ready".into()),
    };
    expect(
        app.pop_outgoing().unwrap().message(),
        Expected::contract("exact chat request", &ClientMsg::Say(line.clone())),
    );
    clock.port_mut().nanos = 2;
    let at = clock.now().unwrap();
    app.server(
        at,
        ServerMsg::Heard(Heard {
            tick: None,
            from: Speaker::Spectator("outsider".into()),
            line: Line {
                to: Audience::Spectators,
                ..line
            },
        }),
    )
    .unwrap();
    app.advance_to(at, |_| {}).unwrap();
    expect(
        app.chat().len(),
        Expected::contract("spectator-only line withheld", 0),
    );
    app.input(
        at,
        Input::Chat {
            audience: Audience::Team,
            text: "split\nline".into(),
        },
    )
    .unwrap();
    expect(
        app.advance_to(at, |_| {}),
        Expected::contract(
            "bota text rules",
            Err(AppError::Input(InputError::InvalidText)),
        ),
    );
    expect(
        app.pop_outgoing().is_none(),
        Expected::contract("no bytes on refusal", true),
    );
}

#[test]
fn invalid_opening_never_publishes_a_match() {
    let mut app = ClientApp::new(Session::default());
    let at = Clock::new(Manual::default()).now().unwrap();
    app.server(
        at,
        ServerMsg::Events {
            tick: 1,
            events: vec![],
        },
    )
    .unwrap();
    expect(
        app.advance_to(at, |_| {}),
        Expected::contract(
            "first message must be welcome",
            Err(AppError::Session(gemdota2_feed::Fault::ExpectedWelcome)),
        ),
    );
    expect(
        app.phase(),
        Expected::contract("isolated broken feed", Phase::Disconnected),
    );
}

#[test]
fn socket_frame_adapter_round_trips_the_opening_and_rejects_trailing_data() {
    use gemdota2_feed::{Wire, WireError};
    let mut wire = Wire::new(Manual::default());
    wire.input(Input::Connect("pilot".into())).unwrap();
    let mut reader = bota_proto::FrameReader::new();
    reader.push(&wire.next_frame().unwrap().unwrap());
    reader.push(&wire.next_frame().unwrap().unwrap());
    expect(
        matches!(
            reader.next_message::<ClientMsg>().unwrap(),
            Some(ClientMsg::Hello {
                role: Role::Player,
                ..
            })
        ),
        Expected::contract("actor greeting", true),
    );
    expect(
        matches!(
            reader.next_message::<ClientMsg>().unwrap(),
            Some(ClientMsg::Catalogue(_))
        ),
        Expected::contract("catalogue offer", true),
    );
    expect(
        wire.next_frame().unwrap(),
        Expected::contract("outbox drained", None),
    );
    let mut frame = bota_proto::encode_frame_to_vec(&ServerMsg::Welcome {
        player_id: PlayerId(1),
        slot: Some(SlotId(0)),
        tick_rate: 20,
        mode: TickMode::Lockstep,
    })
    .unwrap();
    frame.push(0);
    expect(
        wire.frame(&frame).unwrap_err(),
        Expected::contract("one frame per callback", WireError::Length),
    );
    frame.pop();
    wire.clock_mut().nanos = 1;
    wire.frame(&frame).unwrap();
    expect(
        wire.app().phase(),
        Expected::owner("connection reaches lobby", Phase::Lobby),
    );
}

#[test]
fn abort_before_selection_keeps_its_reason_and_never_names_a_winner() {
    use gemdota2_engine::api::Outcome;
    let mut app = ClientApp::new(Session::default());
    let mut clock = Clock::new(Manual::default());
    let at = clock.now().unwrap();
    app.input(at, Input::Connect("seat".into())).unwrap();
    app.advance_to(at, |_| {}).unwrap();
    clock.port_mut().nanos = 1;
    let at = clock.now().unwrap();
    app.server(
        at,
        ServerMsg::Welcome {
            player_id: PlayerId(1),
            slot: Some(SlotId(0)),
            tick_rate: 20,
            mode: TickMode::Lockstep,
        },
    )
    .unwrap();
    let reason = bota_proto::AbortReason::TimeLimit;
    app.server(
        at,
        ServerMsg::MatchAborted {
            reason,
            stats: None,
        },
    )
    .unwrap();
    app.advance_to(at, |_| {}).unwrap();
    expect(
        app.phase(),
        Expected::contract(
            "service abort remains distinct from a draw",
            Phase::Ended(Outcome::Aborted(reason)),
        ),
    );
    expect(
        app.pop_outgoing().is_none(),
        Expected::contract("drop pending traffic when the session ends", true),
    );
}

#[test]
fn coarse_clock_callbacks_do_not_drop_a_causally_later_server_reply() {
    use gemdota2_engine::api::ClockError;
    use gemdota2_feed::{Wire, WireError};

    let mut wire = Wire::new(Manual { nanos: 9_000 });
    wire.input(Input::Connect("pilot".into())).unwrap();
    wire.send_all::<()>(|_| Ok(())).unwrap();
    wire.receive(ServerMsg::Welcome {
        player_id: PlayerId(1),
        slot: Some(SlotId(0)),
        tick_rate: 20,
        mode: TickMode::Lockstep,
    })
    .unwrap();
    wire.input(Input::Chat {
        audience: Audience::All,
        text: "here".into(),
    })
    .unwrap();
    wire.receive(ServerMsg::Ping).unwrap();
    wire.receive(ServerMsg::Ping).unwrap();
    expect(
        wire.app().phase(),
        Expected::contract(
            "the first synchronous answer reached the lobby",
            Phase::Lobby,
        ),
    );
    let mut messages = Vec::new();
    wire.send_all::<()>(|msg| {
        messages.push(msg.clone());
        Ok(())
    })
    .unwrap();
    expect(
        messages,
        Expected::contract(
            "every later callback on the same raw clock reading is delivered once",
            vec![
                ClientMsg::Say(Line {
                    to: Audience::All,
                    body: Body::Text("here".into()),
                }),
                ClientMsg::Pong,
                ClientMsg::Pong,
            ],
        ),
    );
    expect(
        wire.last_dispatch().unwrap().nanos(),
        Expected::contract("two causal inversions, same-rank ping stays tied", 9_002),
    );
    wire.clock_mut().nanos = 8_999;
    expect(
        wire.receive(ServerMsg::Ping),
        Expected::contract(
            "reject true clock regression",
            Err(WireError::Clock(ClockError::Regression)),
        ),
    );
    wire.clock_mut().nanos = 10_000;
    wire.receive(ServerMsg::Ping).unwrap();
    expect(
        wire.last_dispatch().unwrap().nanos(),
        Expected::contract("no offset persists past the coarse clock interval", 10_000),
    );
}

#[test]
fn an_unaccepted_frame_stays_at_the_front_of_the_wire() {
    use gemdota2_feed::Wire;
    let mut wire = Wire::new(Manual { nanos: 20 });
    wire.input(Input::Connect("june".into())).unwrap();
    let mut accepted = Vec::new();
    let result = wire.send_all(|msg| {
        if accepted.is_empty() {
            accepted.push(msg.clone());
            Ok(())
        } else {
            Err("busy")
        }
    });
    expect(
        result,
        Expected::contract("the sink did not take the catalogue", Err("busy")),
    );
    expect(
        accepted.len(),
        Expected::contract("only hello was written", 1),
    );
    wire.send_all::<()>(|msg| {
        accepted.push(msg.clone());
        Ok(())
    })
    .unwrap();
    expect(
        matches!(
            accepted.as_slice(),
            [ClientMsg::Hello { .. }, ClientMsg::Catalogue(_)]
        ),
        Expected::contract(
            "unaccepted catalogue is retained and hello is never duplicated",
            true,
        ),
    );
}

#[test]
fn retaining_the_outbox_head_does_not_retime_input_or_discard_the_tail() {
    let mut app = ClientApp::new(Session::default());
    let mut clock = Clock::new(Manual { nanos: 79 });
    let at = clock.now().unwrap();
    app.input(at, Input::Connect("pilot".into())).unwrap();
    app.advance_to(at, |_| {}).unwrap();
    let blocked = app.send_next(|_| Err::<(), _>("full"));
    expect(blocked, Expected::contract("no acceptance", Err("full")));
    clock.port_mut().nanos += 1_000_000_000;
    app.advance_to(clock.now().unwrap(), |_| {}).unwrap();
    let stamp = app.send_next::<_, ()>(|t| Ok(t.at())).unwrap();
    expect(
        stamp,
        Expected::contract(
            "wire delay cannot alter the original enqueue time",
            Some(at),
        ),
    );
    let next = app
        .send_next::<_, ()>(|t| Ok(matches!(t.message(), ClientMsg::Catalogue(_))))
        .unwrap();
    expect(
        next,
        Expected::contract("catalogue remains second", Some(true)),
    );
    let empty = app
        .send_next::<(), ()>(|_| panic!("empty queue called sink"))
        .unwrap();
    expect(empty, Expected::contract("no spurious sink call", None));
}
