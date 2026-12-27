use dotaoss_proto::{
    Audience, Body, ClientMsg, Heard, Line, PREAMBLE_LEN, PlayerId, PreambleError, Role, SeatKey,
    ServerMsg, SlotId, Speaker, TickMode, WIRE_PREAMBLE_MAGIC, check_preamble, encode_preamble,
};
use gemdota2_engine::api::{AppError, ClientApp, Clock, Input, InputError, Phase};
use gemdota2_feed::Session;
use gemdota2_testkit::{Expected, Manual, expect};

#[test]
fn chat_is_published_only_on_echo_and_unaddressed_lines_are_discarded() {
    let mut app = ClientApp::new(Session::default());
    let mut clock = Clock::new(Manual::default());
    let at = clock.now().unwrap();
    app.push_input(
        at,
        Input::Connect {
            name: "june".into(),
            role: Role::Player,
        },
    )
    .unwrap();
    app.advance_to(at, |_| {}).unwrap();
    let first = app.pop_outgoing().unwrap();
    expect(first.at(), Expected::contract("enqueue in handler", at));
    expect(
        matches!(first.message(), ClientMsg::Hello{role:Role::Player,name,..} if name=="june"),
        Expected::contract("seat hello", true),
    );
    expect(
        app.pop_outgoing().is_none(),
        Expected::contract("only hello is queued under the BUILD_ID preamble", true),
    );
    clock.port_mut().nanos = 1;
    let at = clock.now().unwrap();
    app.push_server(
        at,
        ServerMsg::Welcome {
            player_id: PlayerId(1),
            slot: Some(SlotId::of::<0>()),
            tick_rate: 20,
            mode: TickMode::Lockstep,
            rejoin: SeatKey([7; 32]),
        },
    )
    .unwrap();
    app.push_input(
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
    app.push_server(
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
    app.push_input(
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
            "dotaoss text rules",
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
    app.push_server(
        at,
        ServerMsg::Spectate(Box::new(dotaoss_proto::FullRecord::new(
            dotaoss_proto::Tick::new(1),
            dotaoss_proto::WorldView::default(),
            vec![],
        ))),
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
    use gemdota2_feed::{Match, MatchError};
    let mut clock = Clock::new(Manual::default());
    let mut session = Match::network();
    session
        .input(
            clock.now().unwrap(),
            Input::Connect {
                name: "pilot".into(),
                role: Role::Player,
            },
        )
        .unwrap();
    let preamble_out = session.next_outgoing_frame().unwrap().unwrap();
    let preamble_arr: [u8; PREAMBLE_LEN] = preamble_out.as_slice().try_into().unwrap();
    expect(
        (
            preamble_out.len(),
            check_preamble(
                &preamble_arr,
                WIRE_PREAMBLE_MAGIC,
                gemdota2_feed::WIRE_BUILD_ID,
            )
            .is_ok(),
        ),
        Expected::contract(
            "first outgoing network frame is the 40-byte BUILD_ID wire preamble",
            (PREAMBLE_LEN, true),
        ),
    );
    let mut reader = dotaoss_proto::FrameReader::new();
    reader
        .push(&session.next_outgoing_frame().unwrap().unwrap())
        .unwrap();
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
        session.next_outgoing_frame().unwrap(),
        Expected::contract("outbox drained", None),
    );
    let short_preamble_err = session
        .receive_frame(clock.now().unwrap(), &[0x01, 0x02, 0x03], |_| {})
        .unwrap_err();
    expect(
        (
            short_preamble_err == MatchError::PreambleLength { got: 3 },
            short_preamble_err
                .to_string()
                .contains("expected 40-byte build preamble"),
        ),
        Expected::contract(
            "wrong-sized first wire frame reports expected 40-byte build preamble",
            (true, true),
        ),
    );
    let bad_preamble = encode_preamble(WIRE_PREAMBLE_MAGIC, [0xAA; 32]);
    expect(
        matches!(
            session
                .receive_frame(clock.now().unwrap(), &bad_preamble, |_| {})
                .unwrap_err(),
            MatchError::Preamble(PreambleError::BuildMismatch { .. })
        ),
        Expected::contract("mismatched server BUILD_ID preamble is rejected", true),
    );
    let good_preamble = encode_preamble(WIRE_PREAMBLE_MAGIC, gemdota2_feed::WIRE_BUILD_ID);
    session
        .receive_frame(clock.now().unwrap(), &good_preamble, |_| {})
        .unwrap();
    let mut frame = dotaoss_proto::encode_frame_to_vec(&ServerMsg::Welcome {
        player_id: PlayerId(1),
        slot: Some(SlotId::of::<0>()),
        tick_rate: 20,
        mode: TickMode::Lockstep,
        rejoin: SeatKey([9; 32]),
    })
    .unwrap();
    frame.push(0);
    expect(
        session
            .receive_frame(clock.now().unwrap(), &frame, |_| {})
            .unwrap_err(),
        Expected::contract("one frame per callback", MatchError::Length),
    );
    frame.pop();
    clock.port_mut().nanos = 1;
    session
        .receive_frame(clock.now().unwrap(), &frame, |_| {})
        .unwrap();
    expect(
        (session.app().phase(), session.app().session().rejoin_key()),
        Expected::owner(
            "connection reaches lobby and stores server-minted rejoin key",
            (Phase::Lobby, Some(SeatKey([9; 32]))),
        ),
    );
}

#[test]
fn abort_before_selection_keeps_its_reason_and_never_names_a_winner() {
    use gemdota2_engine::api::Outcome;
    let mut app = ClientApp::new(Session::default());
    let mut clock = Clock::new(Manual::default());
    let at = clock.now().unwrap();
    app.push_input(
        at,
        Input::Connect {
            name: "seat".into(),
            role: Role::Player,
        },
    )
    .unwrap();
    app.advance_to(at, |_| {}).unwrap();
    clock.port_mut().nanos = 1;
    let at = clock.now().unwrap();
    app.push_server(
        at,
        ServerMsg::Welcome {
            player_id: PlayerId(1),
            slot: Some(SlotId::of::<0>()),
            tick_rate: 20,
            mode: TickMode::Lockstep,
            rejoin: SeatKey([0; 32]),
        },
    )
    .unwrap();
    let reason = dotaoss_proto::AbortReason::TimeLimit;
    app.push_server(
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
    use gemdota2_engine::api::{ClockError, QueueError};
    use gemdota2_feed::{Match, MatchError};

    let mut clock = Clock::new(Manual { nanos: 9_000 });
    let mut session = Match::network();
    session
        .input(
            clock.now().unwrap(),
            Input::Connect {
                name: "pilot".into(),
                role: Role::Player,
            },
        )
        .unwrap();
    session.send_all::<()>(|_| Ok(())).unwrap();
    session
        .receive_msg(
            clock.now().unwrap(),
            ServerMsg::Welcome {
                player_id: PlayerId(1),
                slot: Some(SlotId::of::<0>()),
                tick_rate: 20,
                mode: TickMode::Lockstep,
                rejoin: SeatKey([0; 32]),
            },
            |_| {},
        )
        .unwrap();
    session
        .input(
            clock.now().unwrap(),
            Input::Chat {
                audience: Audience::All,
                text: "here".into(),
            },
        )
        .unwrap();
    session
        .receive_msg(clock.now().unwrap(), ServerMsg::Ping, |_| {})
        .unwrap();
    session
        .receive_msg(clock.now().unwrap(), ServerMsg::Ping, |_| {})
        .unwrap();
    expect(
        session.app().phase(),
        Expected::contract(
            "the first synchronous answer reached the lobby",
            Phase::Lobby,
        ),
    );
    let mut messages = Vec::new();
    session
        .send_all::<()>(|msg| {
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
        session.last_dispatch().unwrap().nanos(),
        Expected::contract("two causal inversions, same-rank ping stays tied", 9_002),
    );
    clock.port_mut().nanos = 8_999;
    expect(
        clock.now(),
        Expected::contract("reject true clock regression", Err(ClockError::Regression)),
    );
    let earlier = Clock::new(Manual { nanos: 8_999 }).now().unwrap();
    expect(
        session.receive_msg(earlier, ServerMsg::Ping, |_| {}),
        Expected::contract(
            "reject out-of-order raw timestamp directly on Match",
            Err(MatchError::App(AppError::Queue(QueueError::Late))),
        ),
    );
    clock.port_mut().nanos = 10_000;
    session
        .receive_msg(clock.now().unwrap(), ServerMsg::Ping, |_| {})
        .unwrap();
    expect(
        session.last_dispatch().unwrap().nanos(),
        Expected::contract("no offset persists past the coarse clock interval", 10_000),
    );
}

#[test]
fn an_unaccepted_frame_stays_at_the_front_of_the_wire() {
    use gemdota2_feed::Match;
    let mut clock = Clock::new(Manual { nanos: 20 });
    let mut session = Match::network();
    session
        .input(
            clock.now().unwrap(),
            Input::Connect {
                name: "june".into(),
                role: Role::Player,
            },
        )
        .unwrap();
    session
        .receive_msg(
            clock.now().unwrap(),
            ServerMsg::Welcome {
                player_id: PlayerId(1),
                slot: Some(SlotId::of::<0>()),
                tick_rate: 20,
                mode: TickMode::Lockstep,
                rejoin: SeatKey([0; 32]),
            },
            |_| {},
        )
        .unwrap();
    session
        .input(
            clock.now().unwrap(),
            Input::Chat {
                audience: Audience::All,
                text: "ready".into(),
            },
        )
        .unwrap();
    let mut accepted = Vec::new();
    let result = session.send_all(|msg| {
        if accepted.is_empty() {
            accepted.push(msg.clone());
            Ok(())
        } else {
            Err("busy")
        }
    });
    expect(
        result,
        Expected::contract("the sink did not take the second message", Err("busy")),
    );
    expect(
        accepted.len(),
        Expected::contract("only hello was written", 1),
    );
    session
        .send_all::<()>(|msg| {
            accepted.push(msg.clone());
            Ok(())
        })
        .unwrap();
    expect(
        matches!(
            accepted.as_slice(),
            [ClientMsg::Hello { .. }, ClientMsg::Say(_)]
        ),
        Expected::contract(
            "unaccepted chat is retained and hello is never duplicated",
            true,
        ),
    );
}

#[test]
fn retaining_the_outbox_head_does_not_retime_input_or_discard_the_tail() {
    let mut app = ClientApp::new(Session::default());
    let mut clock = Clock::new(Manual { nanos: 79 });
    let at = clock.now().unwrap();
    app.push_input(
        at,
        Input::Connect {
            name: "pilot".into(),
            role: Role::Player,
        },
    )
    .unwrap();
    app.advance_to(at, |_| {}).unwrap();
    clock.port_mut().nanos += 1;
    let at_welcome = clock.now().unwrap();
    app.push_server(
        at_welcome,
        ServerMsg::Welcome {
            player_id: PlayerId(1),
            slot: Some(SlotId::of::<0>()),
            tick_rate: 20,
            mode: TickMode::Lockstep,
            rejoin: SeatKey([0; 32]),
        },
    )
    .unwrap();
    app.advance_to(at_welcome, |_| {}).unwrap();
    clock.port_mut().nanos += 1;
    let at_chat = clock.now().unwrap();
    app.push_input(
        at_chat,
        Input::Chat {
            audience: Audience::All,
            text: "second".into(),
        },
    )
    .unwrap();
    app.advance_to(at_chat, |_| {}).unwrap();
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
        .send_next::<_, ()>(|t| Ok(matches!(t.message(), ClientMsg::Say(_))))
        .unwrap();
    expect(next, Expected::contract("chat remains second", Some(true)));
    let empty = app
        .send_next::<(), ()>(|_| panic!("empty queue called sink"))
        .unwrap();
    expect(empty, Expected::contract("no spurious sink call", None));
}

#[test]
fn route_enforces_authority_matrix_across_seated_observer_and_recorded_sessions() {
    use dotaoss_proto::{HeroId, ItemId, LobbySlot, PickPhase, Team};
    use gemdota2_engine::api::{
        Action, Control, CourierCommand, DraftAction, PauseRight, Perspective, Purchase,
        Reposition, Speed, Tick,
    };
    use gemdota2_feed::synthetic::{SyntheticSession, ingest_tick, start_app};
    use gemdota2_testkit::Server;

    let server = Server::solo();
    let [mut live_radiant, _live_dire] = server.playing([HeroId::AXE, HeroId::PUDGE]);
    let at = live_radiant.now();
    let rate = live_radiant.app().rate().unwrap();
    let base_view = live_radiant.frame().snapshot().clone();
    let hero_id = base_view.player(SlotId::of::<0>()).unwrap().unit.unwrap();
    let courier_id = live_radiant
        .frame()
        .courier(SlotId::of::<0>())
        .unwrap()
        .observation()
        .id;
    drop(server);

    let make_view = |viewer: Option<Team>| {
        let mut v = base_view.clone();
        v.viewer = viewer;
        v
    };

    // --- 1. Network Seated Player ---
    let mut seated = start_app(SyntheticSession::live_seat(rate, Team::Radiant, 1), at);
    ingest_tick(
        &mut seated,
        at,
        make_view(Some(Team::Radiant)),
        vec![],
        |_| {},
    )
    .unwrap();
    let stamp = seated.sample(at).unwrap().presented();
    expect(
        (
            seated.authority().seat,
            seated.authority().pause,
            seated.authority().rate,
            seated.authority().seek,
        ),
        Expected::contract(
            "seated authority grants seat & request pause, no rate/seek",
            (Some(SlotId::of::<0>()), PauseRight::Request, false, None),
        ),
    );
    // Pause & Resume -> ClientMsg::Pause / Unpause
    seated
        .push_input(at, Input::Transport(Control::Pause))
        .unwrap();
    seated.advance_to(at, |_| {}).unwrap();
    expect(
        seated.pop_outgoing().map(|t| t.message().clone()),
        Expected::contract(
            "seated pause emits request",
            Some(ClientMsg::Match(dotaoss_proto::MatchAction::Pause)),
        ),
    );
    seated
        .push_input(at, Input::Transport(Control::Resume))
        .unwrap();
    seated.advance_to(at, |_| {}).unwrap();
    expect(
        seated.pop_outgoing().map(|t| t.message().clone()),
        Expected::contract(
            "seated resume emits request",
            Some(ClientMsg::Match(dotaoss_proto::MatchAction::Unpause)),
        ),
    );
    // Rate, Seek, Perspective -> Unauthorized
    for denied in [
        Input::Transport(Control::Rate(Speed::Double)),
        Input::Transport(Control::Seek(Tick::new(1))),
        Input::Perspective(Perspective::Team(Team::Radiant)),
        Input::Perspective(Perspective::Team(Team::Dire)),
        Input::Perspective(Perspective::Spectator),
    ] {
        seated.push_input(at, denied).unwrap();
        expect(
            seated.advance_to(at, |_| {}).err(),
            Expected::contract(
                "seated player refused replay/perspective controls",
                Some(AppError::Input(InputError::Unauthorized)),
            ),
        );
    }
    // Focus, Select, Play, Buy, Courier, EndTurn -> allowed
    seated
        .push_input(at, Input::Focus(Some(SlotId::of::<0>())))
        .unwrap();
    seated
        .push_input(at, Input::Select(stamp, hero_id))
        .unwrap();
    seated
        .push_input(at, Input::Play(stamp, Action::Stop))
        .unwrap();
    seated
        .push_input(
            at,
            Input::Buy(Purchase::synthetic(
                stamp,
                SlotId::of::<0>(),
                ItemId::TANGO,
                100,
            )),
        )
        .unwrap();
    seated
        .push_input(at, Input::Courier(stamp, CourierCommand::Deliver))
        .unwrap();
    seated.push_input(at, Input::EndTurn).unwrap();
    seated.advance_to(at, |_| {}).unwrap();
    expect(
        (seated.viewpoint().focus, seated.selected()),
        Expected::contract(
            "focus and selection updated locally",
            (Some(SlotId::of::<0>()), Some(hero_id)),
        ),
    );
    let mut seated_msgs = Vec::new();
    while let Some(out) = seated.pop_outgoing() {
        seated_msgs.push(out.message().clone());
    }
    expect(
        (
            seated_msgs.len(),
            matches!(
                seated_msgs.first(),
                Some(ClientMsg::Order { unit: None, .. })
            ),
            matches!(
                seated_msgs.get(1),
                Some(ClientMsg::Order { unit: None, .. })
            ),
            matches!(seated_msgs.get(2), Some(ClientMsg::Order { unit: Some(u), .. }) if *u == courier_id),
            matches!(
                seated_msgs.get(3),
                Some(ClientMsg::Ack { tick }) if tick.index() == 1
            ),
        ),
        Expected::contract(
            "seated Play, Buy, Courier, EndTurn each emit their wire message",
            (4, true, true, true, true),
        ),
    );

    // Seated Draft in Phase::Selecting -> emits SetCaptain / CmBan / CmPick
    let mut draft_session = SyntheticSession::live_seat(rate, Team::Radiant, 1);
    draft_session.set_lobby(
        vec![LobbySlot {
            slot: SlotId::of::<0>(),
            team: Team::Radiant,
            name: "p1".into(),
            role: Some(Role::Player),
            hero: None,
            ready: false,
        }],
        vec![HeroId::AXE, HeroId::PUDGE],
        PickPhase::Selecting {
            left: dotaoss_proto::GameSpan::from_millis(30_000),
        },
    );
    let mut seated_draft = ClientApp::new(draft_session);
    seated_draft
        .push_server(
            at,
            ServerMsg::LobbyState {
                slots: vec![LobbySlot {
                    slot: SlotId::of::<0>(),
                    team: Team::Radiant,
                    name: "p1".into(),
                    role: Some(Role::Player),
                    hero: None,
                    ready: false,
                }],
                same_heroes: true,
                pick: Box::new(PickPhase::Selecting {
                    left: dotaoss_proto::GameSpan::from_millis(30_000),
                }),
                heroes: vec![HeroId::AXE, HeroId::PUDGE],
            },
        )
        .unwrap();
    seated_draft
        .push_input(at, Input::Draft(DraftAction::SetCaptain(SlotId::of::<0>())))
        .unwrap();
    seated_draft
        .push_input(at, Input::Draft(DraftAction::CmBan(HeroId::PUDGE)))
        .unwrap();
    seated_draft
        .push_input(at, Input::Draft(DraftAction::CmPick(HeroId::AXE)))
        .unwrap();
    seated_draft.advance_to(at, |_| {}).unwrap();
    let mut draft_msgs = Vec::new();
    while let Some(out) = seated_draft.pop_outgoing() {
        draft_msgs.push(out.message().clone());
    }
    expect(
        draft_msgs,
        Expected::contract(
            "seated Draft actions emit SetCaptain, CmBan, CmPick",
            vec![
                ClientMsg::Draft(dotaoss_proto::DraftAction::SetCaptain(
                    dotaoss_proto::SeatSlot::of::<0>(),
                )),
                ClientMsg::Draft(dotaoss_proto::DraftAction::Ban(HeroId::PUDGE)),
                ClientMsg::Draft(dotaoss_proto::DraftAction::Draft(HeroId::AXE)),
            ],
        ),
    );

    // --- 2. Network Observer (Live Spectator) ---
    let mut observer = start_app(SyntheticSession::live_spectator(rate, 1), at);
    ingest_tick(&mut observer, at, make_view(None), vec![], |_| {}).unwrap();
    let obs_stamp = observer.sample(at).unwrap().presented();
    expect(
        (
            observer.authority().seat,
            observer.authority().pause,
            observer.authority().rate,
            observer.authority().seek,
        ),
        Expected::contract(
            "observer authority has no seat, denied pause, no rate/seek",
            (None, PauseRight::Denied, false, None),
        ),
    );
    // Select & Focus & Perspective -> allowed (Perspective emits ViewAs)
    observer
        .push_input(at, Input::Select(obs_stamp, hero_id))
        .unwrap();
    observer
        .push_input(at, Input::Focus(Some(SlotId::of::<1>())))
        .unwrap();
    observer
        .push_input(at, Input::Perspective(Perspective::Team(Team::Dire)))
        .unwrap();
    observer
        .push_input(at, Input::Perspective(Perspective::Spectator))
        .unwrap();
    observer
        .push_input(
            at,
            Input::Chat {
                audience: Audience::Spectators,
                text: "nice".into(),
            },
        )
        .unwrap();
    observer.advance_to(at, |_| {}).unwrap();
    expect(
        (observer.selected(), observer.viewpoint().focus),
        Expected::contract(
            "observer can select units and focus seats",
            (Some(hero_id), Some(SlotId::of::<1>())),
        ),
    );
    let mut obs_msgs = Vec::new();
    while let Some(out) = observer.pop_outgoing() {
        obs_msgs.push(out.message().clone());
    }
    expect(
        obs_msgs,
        Expected::contract(
            "observer Perspective emits ViewAs and spectator chat sends Say",
            vec![
                ClientMsg::ViewAs {
                    seat: Some(dotaoss_proto::SeatSlot::of::<1>()),
                },
                ClientMsg::ViewAs { seat: None },
                ClientMsg::Say(Line {
                    to: Audience::Spectators,
                    body: Body::Text("nice".into()),
                }),
            ],
        ),
    );
    // Pause, Resume, Rate, Seek, Play, Buy, Courier, EndTurn, Chat(All), Leave -> Unauthorized
    for denied in [
        Input::Transport(Control::Pause),
        Input::Transport(Control::Resume),
        Input::Transport(Control::Rate(Speed::Double)),
        Input::Transport(Control::Seek(Tick::new(1))),
        Input::Play(obs_stamp, Action::Stop),
        Input::Buy(Purchase::synthetic(
            obs_stamp,
            SlotId::of::<0>(),
            ItemId::TANGO,
            100,
        )),
        Input::Courier(obs_stamp, CourierCommand::Deliver),
        Input::EndTurn,
        Input::Chat {
            audience: Audience::All,
            text: "denied".into(),
        },
        Input::Leave,
    ] {
        observer.push_input(at, denied).unwrap();
        expect(
            observer.advance_to(at, |_| {}).err(),
            Expected::contract(
                "observer refused player and replay controls",
                Some(AppError::Input(InputError::Unauthorized)),
            ),
        );
    }
    // Observer Draft / LockIn in Phase::Selecting -> Unauthorized
    let mut obs_draft = ClientApp::new(SyntheticSession::live_spectator(rate, 1));
    obs_draft
        .push_server(
            at,
            ServerMsg::LobbyState {
                slots: vec![],
                same_heroes: true,
                pick: Box::new(PickPhase::Selecting {
                    left: dotaoss_proto::GameSpan::from_millis(30_000),
                }),
                heroes: vec![HeroId::AXE],
            },
        )
        .unwrap();
    obs_draft.advance_to(at, |_| {}).unwrap();
    for denied in [
        Input::Draft(DraftAction::SetCaptain(SlotId::of::<0>())),
        Input::Draft(DraftAction::CmBan(HeroId::AXE)),
        Input::Draft(DraftAction::CmPick(HeroId::AXE)),
        Input::LockIn(HeroId::AXE),
    ] {
        obs_draft.push_input(at, denied).unwrap();
        expect(
            obs_draft.advance_to(at, |_| {}).err(),
            Expected::contract(
                "observer refused draft and lock-in",
                Some(AppError::Input(InputError::Unauthorized)),
            ),
        );
    }

    // --- 3. Recorded Session ---
    let mut rec = start_app(
        SyntheticSession::recorded(
            rate,
            Perspective::Spectator,
            1,
            Tick::new(1),
            Tick::new(100),
        ),
        at,
    );
    ingest_tick(&mut rec, at, make_view(None), vec![], |_| {}).unwrap();
    let rec_stamp = rec.sample(at).unwrap().presented();
    expect(
        (
            rec.authority().seat,
            rec.authority().pause,
            rec.authority().rate,
            rec.authority().seek,
        ),
        Expected::contract(
            "recorded authority grants local pause, rate, and seek, no seat",
            (
                None,
                PauseRight::Local,
                true,
                Some((Tick::new(1), Tick::new(100))),
            ),
        ),
    );
    // Select, Focus, Pause, Rate, Resume, Seek, Perspective -> all local / Reposition, zero wire egress
    rec.push_input(at, Input::Select(rec_stamp, hero_id))
        .unwrap();
    rec.push_input(at, Input::Focus(Some(SlotId::of::<0>())))
        .unwrap();
    rec.push_input(at, Input::Transport(Control::Pause))
        .unwrap();
    rec.push_input(at, Input::Transport(Control::Rate(Speed::Double)))
        .unwrap();
    rec.push_input(at, Input::Transport(Control::Resume))
        .unwrap();
    rec.advance_to(at, |_| {}).unwrap();
    let snap = rec.snapshot(at);
    let playback = snap.playback.unwrap();
    expect(
        (
            snap.selected_unit,
            snap.viewpoint.focus,
            playback.paused,
            playback.speed,
            rec.pop_outgoing().is_none(),
        ),
        Expected::contract(
            "recorded session applies transport locally without wire egress",
            (
                Some(hero_id),
                Some(SlotId::of::<0>()),
                false,
                Speed::Double,
                true,
            ),
        ),
    );
    // Seek emits Reposition
    rec.push_input(at, Input::Transport(Control::Seek(Tick::new(25))))
        .unwrap();
    rec.advance_to(at, |_| {}).unwrap();
    expect(
        rec.take_reposition(),
        Expected::contract(
            "recorded seek emits Reposition egress",
            Some(Reposition {
                tick: Tick::new(25),
                perspective: Perspective::Spectator,
            }),
        ),
    );
    // Perspective switch emits Reposition
    rec.push_input(at, Input::Perspective(Perspective::Team(Team::Dire)))
        .unwrap();
    rec.advance_to(at, |_| {}).unwrap();
    expect(
        rec.take_reposition(),
        Expected::contract(
            "recorded perspective switch emits Reposition egress",
            Some(Reposition {
                tick: Tick::new(25),
                perspective: Perspective::Team(Team::Dire),
            }),
        ),
    );
    // Re-ingest a tick for Dire so Play/Buy/Courier/EndTurn/Chat/Leave are checked in Phase::Playing
    ingest_tick(&mut rec, at, make_view(Some(Team::Dire)), vec![], |_| {}).unwrap();
    let rec_stamp2 = rec.sample(at).unwrap().presented();
    for denied in [
        Input::Play(rec_stamp2, Action::Stop),
        Input::Buy(Purchase::synthetic(
            rec_stamp2,
            SlotId::of::<0>(),
            ItemId::TANGO,
            100,
        )),
        Input::Courier(rec_stamp2, CourierCommand::Deliver),
        Input::EndTurn,
        Input::Chat {
            audience: Audience::All,
            text: "nope".into(),
        },
        Input::Chat {
            audience: Audience::Spectators,
            text: "nope".into(),
        },
        Input::Leave,
    ] {
        rec.push_input(at, denied).unwrap();
        expect(
            rec.advance_to(at, |_| {}).err(),
            Expected::contract(
                "recorded session refuses live player actions and chat",
                Some(AppError::Input(InputError::Unauthorized)),
            ),
        );
    }
}
