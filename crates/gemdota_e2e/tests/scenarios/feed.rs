use dotaoss_proto::{
    Audience, Body, ClientMsg, Heard, Line, PREAMBLE_LEN, PlayerId, PreambleError, Role, SeatKey,
    ServerMsg, SlotId, Speaker, TickMode, WIRE_PREAMBLE_MAGIC, check_preamble, encode_preamble,
};
use gemdota_engine::api::{AppError, ClientApp, Clock, Input, InputError, Phase};
use gemdota_feed::Session;
use gemdota_testkit::{Expected, Manual, expect};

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
            Err(AppError::Session(gemdota_feed::Fault::ExpectedWelcome)),
        ),
    );
    expect(
        app.phase(),
        Expected::contract("isolated broken feed", Phase::Disconnected),
    );
}

#[test]
fn socket_frame_adapter_round_trips_the_opening_and_rejects_trailing_data() {
    use gemdota_feed::{Match, MatchError};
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
                gemdota_feed::WIRE_BUILD_ID,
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
    let good_preamble = encode_preamble(WIRE_PREAMBLE_MAGIC, gemdota_feed::WIRE_BUILD_ID);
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
    use gemdota_engine::api::Outcome;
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
    use gemdota_engine::api::{ClockError, QueueError};
    use gemdota_feed::{Match, MatchError};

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
    use gemdota_feed::Match;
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
    use gemdota_engine::api::{
        Action, Control, CourierCommand, DraftAction, PauseRight, Perspective, Purchase,
        Reposition, Speed, Tick,
    };
    use gemdota_feed::synthetic::{SyntheticSession, ingest_tick, start_app};
    use gemdota_testkit::Server;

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
        .push_input(at, Input::Focus(Some(SlotId::of::<1>())))
        .unwrap();
    observer
        .push_input(at, Input::Select(obs_stamp, hero_id))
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

#[test]
fn hidden_enemy_player_unit_and_rotating_handles_preserve_recorded_match_presentation() {
    use dotaoss_core::projection::SideProjector;
    use dotaoss_proto::{
        AbilityListIndex, AbilitySlot, Cheat, EntityId, EventKind, Fixed, HeroId, ItemId, ItemSlot,
        LobbySlot, PickPhase, Target, Team, Tick, UnitKind, Vec2, WorldView,
    };
    use dotaoss_replay::reader::{ReplayPlayer, ReplayStatus};
    use gemdota_audio::{
        Action as AudioAction, Audience as AudioAudience, Bindings, Catalog, Clip, Cooker, Epoch,
        Listener, Media, Perspective as AudioPerspective, Point, Routing, Sample, Seed, SoundBank,
        Trigger,
    };
    use gemdota_client::world_overlay::{WorldOverlayArt, WorldOverlayContext, build_world_plates};
    use gemdota_cooker::cook_shop_catalog;
    use gemdota_engine::api::{
        Action, CameraRig, Duration, KillPartyKind, LatchedRun, MatchHud, MinimapIcons, Soundtrack,
        TerrainGrid,
    };
    use gemdota_feed::synthetic::{SyntheticSession, ingest_tick, start_app};
    use gemdota_scratch::Scratch;
    use gemdota_testkit::{Client, Install, Server, panorama};
    use gemdota_ui::{DocumentId, Image, TextureId, UiText, UiTime, Viewport, hud::PlateKind};
    use std::{
        collections::{BTreeMap, BTreeSet},
        io::Cursor,
        sync::Arc,
    };

    // 1. Record a real match with Radiant Axe and Dire Grimstroke covering:
    //    - sight window 1: Grimstroke visible with Boots + casts latched Phantom's Embrace on Axe
    //    - fog exit 1 & sight window 2: Grimstroke channels & completes TP to Dire mid T1 in sight
    //    - fog exit 2 & sight window 3: Axe kills Grimstroke cleanly in sight
    let boots = ItemId::from_key("item_boots").expect("boots item");
    let scratch = Scratch::new("enemy_owner_privacy");
    let replay_path = scratch.join("match.drp");
    let rate_hz;
    {
        let server = Server::match_cheats_recording(replay_path.clone());
        let [mut radiant, mut dire] = server.playing([HeroId::AXE, HeroId::GRIMSTROKE]);
        rate_hz = radiant.app().rate().unwrap();

        let rad_fountain = radiant
            .frame()
            .hero(SlotId::of::<0>())
            .expect("Radiant hero at start")
            .observation()
            .pos;
        let dire_fountain = dire
            .frame()
            .hero(SlotId::of::<1>())
            .expect("Dire hero at start")
            .observation()
            .pos;
        let map_center = Vec2 {
            x: Fixed {
                raw: (i64::from(rad_fountain.x.raw) + i64::from(dire_fountain.x.raw)) as i32 / 2,
            },
            y: Fixed {
                raw: (i64::from(rad_fountain.y.raw) + i64::from(dire_fountain.y.raw)) as i32 / 2,
            },
        };
        let dire_t1 = {
            let f = dire.frame();
            f.units()
                .filter(|u| {
                    u.observation().team == Team::Dire && u.observation().kind == UnitKind::Tower
                })
                .min_by_key(|u| u.observation().pos.distance_squared(map_center))
                .expect("Dire mid T1 tower")
                .observation()
                .pos
        };
        let watch_spot = Vec2 {
            x: dire_t1.x + Fixed::from_int(160),
            y: dire_t1.y + Fixed::from_int(160),
        };
        let near_axe = Vec2 {
            x: watch_spot.x + Fixed::from_int(260),
            y: watch_spot.y + Fixed::from_int(140),
        };
        let fog_spot = dire_fountain;

        let r_stamp = radiant.frame().presented();
        radiant.act(Input::Play(r_stamp, Action::Cheat(Cheat::StartGame)));
        radiant.act(Input::Play(
            r_stamp,
            Action::Cheat(Cheat::Invulnerable { on: true }),
        ));
        radiant.act(Input::Play(
            r_stamp,
            Action::Cheat(Cheat::Levels { count: 10 }),
        ));
        radiant.act(Input::Play(
            r_stamp,
            Action::Cheat(Cheat::Teleport { at: watch_spot }),
        ));
        radiant.act(Input::Play(r_stamp, Action::Hold));

        let d_stamp = dire.frame().presented();
        dire.act(Input::Play(
            d_stamp,
            Action::Cheat(Cheat::Invulnerable { on: true }),
        ));
        dire.act(Input::Play(
            d_stamp,
            Action::Cheat(Cheat::Levels { count: 5 }),
        ));
        dire.act(Input::Play(
            d_stamp,
            Action::Cheat(Cheat::Item { item: boots }),
        ));
        dire.act(Input::Play(
            d_stamp,
            Action::Cheat(Cheat::LearnAbility {
                slot: AbilityListIndex::of::<1>(),
            }),
        ));
        dire.act(Input::Play(
            d_stamp,
            Action::Cheat(Cheat::Teleport { at: near_axe }),
        ));
        for _ in 0..8 {
            Client::step(&mut radiant, &mut dire);
        }

        // Sight window 1: Grimstroke casts Phantom's Embrace on Axe -> latched summon.
        let axe_id_for_dire = dire
            .frame()
            .units()
            .find(|u| u.observation().hero == Some(HeroId::AXE))
            .expect("Axe visible to Dire")
            .observation()
            .id;
        let d_stamp = dire.frame().presented();
        dire.act(Input::Play(
            d_stamp,
            Action::Cast(AbilitySlot::of::<1>(), Target::Unit(axe_id_for_dire)),
        ));
        for _ in 0..32 {
            Client::step(&mut radiant, &mut dire);
        }

        // Fog exit 1 -> leave Radiant sight completely.
        let d_stamp = dire.frame().presented();
        dire.act(Input::Play(
            d_stamp,
            Action::Cheat(Cheat::Teleport { at: fog_spot }),
        ));
        for _ in 0..20 {
            Client::step(&mut radiant, &mut dire);
        }

        // Sight window 2: re-enter sight, then channel and complete a Town Portal Scroll in sight.
        let d_stamp = dire.frame().presented();
        dire.act(Input::Play(
            d_stamp,
            Action::Cheat(Cheat::Teleport { at: near_axe }),
        ));
        dire.act(Input::Play(d_stamp, Action::Cheat(Cheat::Refresh)));
        for _ in 0..6 {
            Client::step(&mut radiant, &mut dire);
        }
        let d_stamp = dire.frame().presented();
        dire.act(Input::Play(
            d_stamp,
            Action::Use(ItemSlot::TOWN_PORTAL, Target::Pos(dire_t1)),
        ));
        for _ in 0..160 {
            Client::step(&mut radiant, &mut dire);
        }

        // Fog exit 2 -> leave sight again, then re-enter for Sight window 3 and die to Axe.
        let d_stamp = dire.frame().presented();
        dire.act(Input::Play(
            d_stamp,
            Action::Cheat(Cheat::Teleport { at: fog_spot }),
        ));
        for _ in 0..20 {
            Client::step(&mut radiant, &mut dire);
        }
        let d_stamp = dire.frame().presented();
        dire.act(Input::Play(
            d_stamp,
            Action::Cheat(Cheat::Teleport { at: near_axe }),
        ));
        dire.act(Input::Play(
            d_stamp,
            Action::Cheat(Cheat::Invulnerable { on: false }),
        ));
        for _ in 0..6 {
            Client::step(&mut radiant, &mut dire);
        }
        let grim_id_for_rad = radiant
            .frame()
            .units()
            .find(|u| u.observation().hero == Some(HeroId::GRIMSTROKE))
            .expect("Grimstroke visible to Radiant")
            .observation()
            .id;
        let r_stamp = radiant.frame().presented();
        radiant.act(Input::Play(
            r_stamp,
            Action::Cheat(Cheat::Destroy {
                target: Target::Unit(grim_id_for_rad),
            }),
        ));
        for _ in 0..12 {
            Client::step(&mut radiant, &mut dire);
        }

        // Sight window 4: respawn Grimstroke, re-enter sight with a fresh handle, and die to Axe
        // a second time (this second death tick is folded into a skipped tick below).
        let d_stamp = dire.frame().presented();
        dire.act(Input::Play(d_stamp, Action::Cheat(Cheat::Respawn)));
        for _ in 0..6 {
            Client::step(&mut radiant, &mut dire);
        }
        let d_stamp = dire.frame().presented();
        dire.act(Input::Play(
            d_stamp,
            Action::Cheat(Cheat::Teleport { at: near_axe }),
        ));
        for _ in 0..6 {
            Client::step(&mut radiant, &mut dire);
        }
        let grim_id_for_rad = radiant
            .frame()
            .units()
            .find(|u| u.observation().hero == Some(HeroId::GRIMSTROKE))
            .expect("respawned Grimstroke visible to Radiant")
            .observation()
            .id;
        let r_stamp = radiant.frame().presented();
        radiant.act(Input::Play(
            r_stamp,
            Action::Cheat(Cheat::Destroy {
                target: Target::Unit(grim_id_for_rad),
            }),
        ));
        for _ in 0..12 {
            Client::step(&mut radiant, &mut dire);
        }

        // Sight window 5: respawn Grimstroke in sight and kill Radiant Axe (folded into a
        // skipped tick below so own-side skipped-tick killer resolution is exercised end-to-end).
        let d_stamp = dire.frame().presented();
        dire.act(Input::Play(d_stamp, Action::Cheat(Cheat::Respawn)));
        for _ in 0..6 {
            Client::step(&mut radiant, &mut dire);
        }
        let d_stamp = dire.frame().presented();
        dire.act(Input::Play(
            d_stamp,
            Action::Cheat(Cheat::Teleport { at: near_axe }),
        ));
        let r_stamp = radiant.frame().presented();
        radiant.act(Input::Play(
            r_stamp,
            Action::Cheat(Cheat::Invulnerable { on: false }),
        ));
        for _ in 0..6 {
            Client::step(&mut radiant, &mut dire);
        }
        let axe_id_for_dire = dire
            .frame()
            .units()
            .find(|u| u.observation().hero == Some(HeroId::AXE))
            .expect("Axe visible to Dire")
            .observation()
            .id;
        let d_stamp = dire.frame().presented();
        dire.act(Input::Play(
            d_stamp,
            Action::Cheat(Cheat::Destroy {
                target: Target::Unit(axe_id_for_dire),
            }),
        ));
        for _ in 0..12 {
            Client::step(&mut radiant, &mut dire);
        }

        radiant.act(Input::Leave);
        dire.act(Input::EndTurn);
        radiant.until("match ended", |app| matches!(app.phase(), Phase::Ended(_)));
    }

    // 2. Decode the recorded `.drp` through Radiant's team projector.
    let bytes = std::fs::read(&replay_path).expect("recorded .drp bytes");
    let mut player = ReplayPlayer::from_reader(Cursor::new(bytes));
    let mut projector = SideProjector::for_replay(Team::Radiant);
    let mut ticks: Vec<(Tick, WorldView, Vec<EventKind>)> = Vec::new();
    let mut lobby_slots: Vec<LobbySlot> = Vec::new();
    let mut messages = Vec::new();
    let mut horizon = 0u32;
    loop {
        horizon = horizon.saturating_add(64);
        let records = player.read_through(horizon);
        expect(
            player.error().is_none(),
            Expected::self_check("replay reader cleanly decoded recording", true),
        );
        for record in records {
            messages.clear();
            projector.project_record_into(&record, &mut messages);
            for msg in messages.drain(..) {
                match msg {
                    ServerMsg::LobbyState { slots, .. } => lobby_slots = slots,
                    ServerMsg::Tick(rec) => {
                        let rec = *rec;
                        ticks.push((rec.tick, rec.view, rec.events));
                    }
                    ServerMsg::Spectate(rec) => {
                        let rec = *rec;
                        ticks.push((rec.tick, rec.view, rec.events));
                    }
                    _ => {}
                }
            }
        }
        if player.finished() || (player.status() != ReplayStatus::CatchingUp && horizon > 10_000) {
            break;
        }
    }
    expect(
        !ticks.is_empty(),
        Expected::self_check("recorded replay yielded Radiant ticks", true),
    );
    if lobby_slots.is_empty() {
        lobby_slots = vec![
            LobbySlot {
                slot: SlotId::of::<0>(),
                team: Team::Radiant,
                name: "radiant".into(),
                role: Some(Role::Player),
                hero: Some(HeroId::AXE),
                ready: true,
            },
            LobbySlot {
                slot: SlotId::of::<1>(),
                team: Team::Dire,
                name: "dire".into(),
                role: Some(Role::Player),
                hero: Some(HeroId::GRIMSTROKE),
                ready: true,
            },
        ];
    }

    // 3. Build the scrubbed stream: clear `PlayerView.unit` for every enemy seat and rotate each
    //    enemy hero's EntityId to a fresh handle every time it re-enters sight.
    let mut active_enemy_handles: BTreeMap<EntityId, EntityId> = BTreeMap::new();
    let mut next_handle_idx: u32 = 9_000;
    let mut rotations_per_enemy: BTreeMap<SlotId, usize> = BTreeMap::new();
    let mut scrubbed_ticks: Vec<(Tick, WorldView, Vec<EventKind>)> =
        Vec::with_capacity(ticks.len());
    for (tick, view, events) in &ticks {
        let mut s_view = view.clone();
        let mut s_events = events.clone();
        let mut enemy_real_ids: BTreeMap<EntityId, SlotId> = BTreeMap::new();
        for p in &view.players {
            if p.team != Team::Radiant
                && let Some(id) = p.unit
            {
                enemy_real_ids.insert(id, p.slot);
            }
        }
        let visible_now: BTreeSet<EntityId> = view.units.iter().map(|u| u.id).collect();
        let mut tick_map: BTreeMap<EntityId, EntityId> = BTreeMap::new();
        let vanished: Vec<EntityId> = active_enemy_handles
            .keys()
            .copied()
            .filter(|id| !visible_now.contains(id))
            .collect();
        for real_id in vanished {
            if let Some(prev) = active_enemy_handles.remove(&real_id) {
                // Keep the handle that just left sight for events on this same tick (e.g. Died).
                tick_map.insert(real_id, prev);
            }
        }
        for (&real_id, &slot) in &enemy_real_ids {
            if visible_now.contains(&real_id) {
                let handle = *active_enemy_handles.entry(real_id).or_insert_with(|| {
                    next_handle_idx += 1;
                    *rotations_per_enemy.entry(slot).or_default() += 1;
                    EntityId::new(next_handle_idx, 1)
                });
                tick_map.insert(real_id, handle);
            }
        }
        let mut remap = |id: &mut EntityId| {
            if let Some(&mapped) = tick_map.get(id) {
                *id = mapped;
            }
        };
        s_view.visit_ids(&mut remap);
        for ev in &mut s_events {
            ev.visit_ids(&mut remap);
        }
        for p in &mut s_view.players {
            if p.team != Team::Radiant {
                p.unit = None;
            }
        }
        s_view.canonicalize_after_rename();
        scrubbed_ticks.push((*tick, s_view, s_events));
    }
    let dire_rotations = rotations_per_enemy.values().copied().max().unwrap_or(0);
    expect(
        dire_rotations >= 4,
        Expected::self_check(
            "enemy hero entered sight at least 4 times with fresh handles",
            true,
        ),
    );

    // Fold the second Dire hero death tick and the Radiant own-hero death tick into their
    // following ticks' `skipped_ticks` on both streams so skipped-tick enemy and own-hero deaths
    // are both exercised end-to-end.
    let mut dire_death_indices = Vec::new();
    let mut radiant_death_indices = Vec::new();
    let mut prev_dire_deaths = 0u16;
    let mut prev_radiant_deaths = 0u16;
    for (idx, (_, view, events)) in ticks.iter().enumerate() {
        let dire_deaths = view
            .players
            .iter()
            .find(|p| p.team == Team::Dire)
            .map_or(prev_dire_deaths, |p| p.deaths);
        let radiant_deaths = view
            .players
            .iter()
            .find(|p| p.team == Team::Radiant)
            .map_or(prev_radiant_deaths, |p| p.deaths);
        let has_hero_died = events.iter().any(|ev| {
            matches!(
                ev,
                EventKind::Died {
                    credited_hero: Some(_),
                    ..
                }
            )
        });
        if dire_deaths > prev_dire_deaths && has_hero_died {
            dire_death_indices.push(idx);
        }
        if radiant_deaths > prev_radiant_deaths && has_hero_died {
            radiant_death_indices.push(idx);
        }
        prev_dire_deaths = dire_deaths;
        prev_radiant_deaths = radiant_deaths;
    }
    expect(
        dire_death_indices.len() >= 2
            && !radiant_death_indices.is_empty()
            && dire_death_indices[1] + 1 < ticks.len()
            && radiant_death_indices[0] + 1 < ticks.len()
            && dire_death_indices[1] < radiant_death_indices[0],
        Expected::self_check(
            "recorded match captured two Dire hero deaths and a later Radiant hero death with following ticks",
            true,
        ),
    );
    let fold_into_skipped = |stream: &mut Vec<(Tick, WorldView, Vec<EventKind>)>, idx: usize| {
        let (skipped_tick, _, skipped_events) = stream.remove(idx);
        stream[idx]
            .1
            .skipped_ticks
            .push(dotaoss_proto::SkippedTick {
                tick: skipped_tick,
                events: skipped_events,
            });
    };
    // Fold from higher index first so removing the later tick does not shift the earlier index.
    let skipped_own_idx = radiant_death_indices[0];
    let skipped_dire_idx = dire_death_indices[1];
    fold_into_skipped(&mut ticks, skipped_own_idx);
    fold_into_skipped(&mut ticks, skipped_dire_idx);
    fold_into_skipped(&mut scrubbed_ticks, skipped_own_idx);
    fold_into_skipped(&mut scrubbed_ticks, skipped_dire_idx);

    // 4. Prepare real stock Panorama HUD + real stock audio bank (TP + world events).
    let install = Install::open();
    let mut read_install = |path: &str| install.read(path);
    let mut cooker = Cooker::default();
    cooker
        .load(&mut read_install, "soundevents/soundevents_manifest.vrman")
        .expect("soundevents manifest");
    let mut bindings = Bindings::read(&mut read_install).expect("audio bindings");
    bindings.load_units(&mut cooker, &mut read_install);
    bindings.resolve(&cooker);
    let tp_roots: Vec<&str> = Trigger::ITEM
        .into_iter()
        .flat_map(|role| bindings.events(role, "item_tpscroll"))
        .chain(bindings.events(Trigger::World, "TeleportFrom"))
        .chain(bindings.events(Trigger::World, "TeleportTo"))
        .collect();
    let mixers = install.read("scripts/soundmixers.txt").expect("mixers");
    let routing = Routing::read(&mixers, None).expect("routing");
    let catalog = Arc::new(Catalog::compile(&cooker.graph, routing, tp_roots).expect("catalog"));
    let bank = SoundBank {
        catalog: catalog.clone(),
        bindings,
        ambience: Default::default(),
        phonemes: Default::default(),
    };
    let bank = SoundBank::decode(&bank.encode().expect("encode bank")).expect("decode bank");
    let mut media = Media::new(32 << 20);
    for clip in bank.catalog.clips() {
        let raw = install.read(bank.catalog.path(clip)).expect("clip");
        media
            .insert(clip, Clip::decode(&raw).expect("decode clip"))
            .expect("media room");
    }

    let fixture = panorama::install();
    let shop_catalog = cook_shop_catalog(
        &fixture.read("scripts/shops.txt").unwrap(),
        &fixture.read("scripts/npc/items.txt").unwrap(),
        &fixture.read("scripts/npc/neutral_items.txt").unwrap(),
        &fixture.read("scripts/npc/npc_ability_ids.txt").unwrap(),
    )
    .unwrap();
    let boots_icon = Image::loaded(TextureId::new(42).unwrap(), [64, 64]).unwrap();

    #[derive(Debug, PartialEq, Eq)]
    struct KillSummary {
        killer_seat: Option<SlotId>,
        killer_hero: Option<HeroId>,
        killer_kind: Option<KillPartyKind>,
        killer_team: Option<Team>,
        victim_seat: Option<SlotId>,
        victim_hero: Option<HeroId>,
        victim_kind: KillPartyKind,
        victim_team: Option<Team>,
        bounty: Option<u32>,
        streak: u8,
    }

    #[derive(Debug, PartialEq, Eq)]
    struct PresentationDigest {
        overhead_names: Vec<(u32, Vec<String>)>,
        kill_feed: Vec<KillSummary>,
        scores: Vec<(u32, Vec<Option<String>>, Option<usize>)>,
        enemy_hero_seen_ticks: Vec<u32>,
        teleport_sounds: Vec<(u32, String)>,
        summons: Vec<(u32, [i32; 2], u16, Option<LatchedRun>)>,
    }

    let play_stream = |stream: &[(Tick, WorldView, Vec<EventKind>)]| -> PresentationDigest {
        let mut clock = Clock::new(Manual::default());
        let t0 = clock.now().unwrap();
        let mut session = SyntheticSession::live_seat(rate_hz, Team::Radiant, 1);
        session.set_lobby(
            lobby_slots.clone(),
            vec![HeroId::AXE, HeroId::GRIMSTROKE],
            PickPhase::Waiting,
        );
        let mut app = start_app(session, t0);
        let stock = fixture.mount(
            DocumentId::new(99).unwrap(),
            Viewport::new(1920, 1080).unwrap(),
            UiTime::ZERO,
        );
        let mut hud = MatchHud::with_shop(stock, 8, 16, &shop_catalog, |_| None).unwrap();
        let dummy_map = Image::loaded(TextureId::new(1).unwrap(), [512, 512]).unwrap();
        hud.set_minimap_marks(MinimapIcons {
            camera: Some(dummy_map.clone()),
            ..Default::default()
        });
        hud.set_art(BTreeMap::new(), BTreeMap::new(), Some(dummy_map));
        hud.set_extra_art(
            BTreeMap::new(),
            BTreeMap::new(),
            BTreeMap::from([(boots, boots_icon.clone())]),
            Some([-256, -256, 18944, 18944]),
        );
        hud.show_scores(true);

        let who = AudioPerspective::Player { seat: 0, team: 0 };
        let seed = Seed {
            match_id: 1,
            perspective: 0,
        };
        let opening_game_tick = stream
            .first()
            .map_or(0, |(_, v, _)| i64::from(v.clock.game.max(0)));
        let mut track = Soundtrack::new(
            bank.catalog.clone(),
            Epoch::default(),
            who,
            seed,
            rate_hz,
            opening_game_tick,
        );
        track.bind(&bank.bindings).expect("bind audio");
        let terrain = TerrainGrid::flat(Fixed::ZERO);

        let mut overhead_names = Vec::new();
        let mut scores = Vec::new();
        let mut enemy_hero_seen_ticks = Vec::new();
        let mut teleport_sounds = Vec::new();
        let mut summons = Vec::new();
        let mut recorded_audio_cmds = 0usize;
        let step_ns = 1_000_000_000u64 / u64::from(rate_hz.per_second());

        for (step_idx, (tick, view, events)) in stream.iter().enumerate() {
            let at = t0
                .after(Duration::from_nanos((step_idx as u64 + 1) * step_ns))
                .unwrap();
            let axe_pos = view
                .units
                .iter()
                .find(|u| u.hero == Some(HeroId::AXE))
                .map_or(Vec2::ZERO, |u| u.pos);
            let listener = Listener::new(
                Point([axe_pos.x.to_int() * 1000, axe_pos.y.to_int() * 1000, 0]),
                [1, 0, 0],
            )
            .expect("listener");

            ingest_tick(&mut app, at, view.clone(), events.clone(), |ctx| {
                track
                    .project_tick(&ctx, listener, &terrain)
                    .expect("project audio");
                track
                    .commits(&ctx, AudioAudience::Player(0), 0, |_| Some(Fixed::ZERO))
                    .expect("commit audio");
            })
            .unwrap();
            let elapsed_ticks =
                (i64::from(view.clock.game.max(0)) - opening_game_tick).max(0) as u64;
            let end_sample = Sample((elapsed_ticks + 1) * 48_000 / u64::from(rate_hz.per_second()));
            track.commit_until(end_sample, &media).expect("mix");

            let cmds = track.commands();
            for cmd in &cmds[recorded_audio_cmds..] {
                if let AudioAction::Start(start) = cmd.action {
                    let name = bank.catalog.name(start.event);
                    if name.starts_with("Portal.") {
                        teleport_sounds.push((tick.index(), name.to_owned()));
                    }
                }
            }
            recorded_audio_cmds = cmds.len();

            // Sample after ingest: check overhead names, scoreboard, hero resolution, and summons.
            let sample_at = at.after(Duration::from_nanos(250_000_000)).unwrap();
            let snap = app.snapshot(sample_at);
            let Some(frame) = snap.frame.as_ref() else {
                continue;
            };
            hud.bind(&snap, MatchHud::NO_QUOTES).unwrap();

            let dire_slot = frame
                .players()
                .iter()
                .find(|p| p.team == Team::Dire)
                .map(|p| p.slot)
                .expect("Dire seat");
            let enemy_hero_items = frame.hero(dire_slot).map(|h| {
                enemy_hero_seen_ticks.push(tick.index());
                h.observation()
                    .items
                    .iter()
                    .flatten()
                    .filter(|it| it.id == boots)
                    .count()
            });

            if let Some(enemy_unit) = frame
                .units()
                .find(|u| u.observation().team == Team::Dire && u.observation().hero.is_some())
            {
                let rig = CameraRig::new(sample_at, enemy_unit.position());
                let cam = rig
                    .camera(
                        sample_at,
                        [1920, 1080],
                        &terrain,
                        Some(enemy_unit.position()),
                    )
                    .expect("cam");
                let plates = build_world_plates(
                    &WorldOverlayContext {
                        frame,
                        camera: &cam,
                        terrain: &terrain,
                        viewport: [1920, 1080],
                        viewer_team: Some(Team::Radiant),
                        seat: Some(SlotId::of::<0>()),
                        hovered_unit: None,
                        active_unit: None,
                        marquee: None,
                        combat_meta: &BTreeMap::new(),
                    },
                    hud.ui().locale(),
                    &WorldOverlayArt::default(),
                );
                let mut names: Vec<String> = plates
                    .iter()
                    .filter(|p| p.kind == PlateKind::EnemyHero && p.show_name)
                    .filter_map(|p| match &p.name {
                        Some(UiText::Token(tok)) => hud.ui().locale().get(tok).map(str::to_owned),
                        Some(UiText::Player(txt)) => Some(txt.as_str().to_owned()),
                        _ => None,
                    })
                    .collect();
                names.sort();
                overhead_names.push((tick.index(), names));
            }

            let board = hud.ui().resolve(hud.ui().root(), "scoreboard").unwrap();
            let dire_row = hud.ui().resolve(board, "DireScore0").unwrap();
            let row_fields: Vec<Option<String>> = [
                "player_id",
                "hero_id",
                "level",
                "kills",
                "deaths",
                "assists",
            ]
            .into_iter()
            .map(|field| {
                let id = hud.ui().resolve(dire_row, field).ok()?;
                hud.ui().panel(id).ok()?.text.clone()
            })
            .collect();
            scores.push((tick.index(), row_fields, enemy_hero_items));

            for unit in frame.units() {
                if unit.observation().summoned_by.is_some() && unit.latched_run().is_some() {
                    let tr = unit.transform();
                    summons.push((tick.index(), tr.xy, tr.facing, unit.latched_run()));
                }
            }
        }
        // Flush 1s of trailing audio so delayed teleport arrival cues commit cleanly.
        let tail_ticks = stream.last().map_or(0, |(_, v, _)| {
            (i64::from(v.clock.game.max(0)) - opening_game_tick).max(0) as u64
        }) + u64::from(rate_hz.per_second());
        let tail_sample = Sample(tail_ticks * 48_000 / u64::from(rate_hz.per_second()));
        track.commit_until(tail_sample, &media).expect("mix tail");
        let cmds = track.commands();
        let last_tick = stream.last().map_or(0, |(t, _, _)| t.index());
        for cmd in &cmds[recorded_audio_cmds..] {
            if let AudioAction::Start(start) = cmd.action {
                let name = bank.catalog.name(start.event);
                if name.starts_with("Portal.") {
                    teleport_sounds.push((last_tick, name.to_owned()));
                }
            }
        }

        let final_at = t0
            .after(Duration::from_nanos(
                (stream.len() as u64 + 2) * step_ns + 500_000_000,
            ))
            .unwrap();
        let kill_feed = app
            .snapshot(final_at)
            .kills
            .iter()
            .map(|k| KillSummary {
                killer_seat: k.killer.as_ref().and_then(|p| p.seat),
                killer_hero: k.killer.as_ref().and_then(|p| p.hero),
                killer_kind: k.killer.as_ref().map(|p| p.kind.clone()),
                killer_team: k.killer.as_ref().and_then(|p| p.team),
                victim_seat: k.victim.seat,
                victim_hero: k.victim.hero,
                victim_kind: k.victim.kind.clone(),
                victim_team: k.victim.team,
                bounty: k.bounty,
                streak: k.streak,
            })
            .collect();

        PresentationDigest {
            overhead_names,
            kill_feed,
            scores,
            enemy_hero_seen_ticks,
            teleport_sounds,
            summons,
        }
    };

    let baseline = play_stream(&ticks);
    let tp_event_count = ticks
        .iter()
        .flat_map(|(_, _, evs)| evs)
        .filter(|e| matches!(e, EventKind::Teleported { landed: true, .. }))
        .count();
    let baseline_tp_names: BTreeSet<&str> = baseline
        .teleport_sounds
        .iter()
        .map(|(_, s)| s.as_str())
        .collect();
    let grimstroke_kills = baseline
        .kill_feed
        .iter()
        .filter(|k| k.victim_hero == Some(HeroId::GRIMSTROKE))
        .count();
    let axe_killed_by_grimstroke = baseline
        .kill_feed
        .iter()
        .any(|k| k.victim_hero == Some(HeroId::AXE) && k.killer_hero == Some(HeroId::GRIMSTROKE));
    expect(
        (
            !baseline.overhead_names.is_empty(),
            grimstroke_kills >= 2,
            axe_killed_by_grimstroke,
            baseline
                .scores
                .iter()
                .any(|(_, _, items)| items.is_some_and(|n| n > 0)),
            tp_event_count > 0,
            baseline_tp_names.contains("Portal.Loop_Disappear"),
            baseline_tp_names.contains("Portal.Hero_Appear"),
            !baseline.summons.is_empty(),
        ),
        Expected::self_check(
            "baseline recorded match exercised overhead names, whole+skipped enemy and own kill feed, scores, teleport sounds, and latched summons",
            (true, true, true, true, true, true, true, true),
        ),
    );

    let scrubbed = play_stream(&scrubbed_ticks);
    expect(
        scrubbed.overhead_names,
        Expected::contract(
            "overhead enemy hero names match when enemy PlayerView.unit is hidden and handles rotate",
            baseline.overhead_names,
        ),
    );
    expect(
        scrubbed.kill_feed,
        Expected::contract(
            "kill feed records match when enemy PlayerView.unit is hidden and handles rotate",
            baseline.kill_feed,
        ),
    );
    expect(
        scrubbed.scores,
        Expected::contract(
            "scoreboard rows and enemy item visibility match when enemy PlayerView.unit is hidden and handles rotate",
            baseline.scores,
        ),
    );
    expect(
        scrubbed.enemy_hero_seen_ticks,
        Expected::contract(
            "visible enemy hero resolution matches across handle rotations",
            baseline.enemy_hero_seen_ticks,
        ),
    );
    expect(
        scrubbed.teleport_sounds,
        Expected::contract(
            "enemy teleport departure and arrival sounds match when enemy PlayerView.unit is hidden",
            baseline.teleport_sounds,
        ),
    );
    expect(
        scrubbed.summons,
        Expected::contract(
            "enemy latched summons match when enemy PlayerView.unit is hidden",
            baseline.summons,
        ),
    );
}

#[test]
fn death_watch_clears_across_seek_perspective_switch_and_reconnect_and_resolves_skipped_ticks() {
    use dotaoss_proto::{
        ActivityView, Angle, Attributes, EntityId, EventKind, Fixed, GameSpan, HeroId, PlayerView,
        SkippedTick, StatusFlags, Team, Tick, TickRate, Ticks, UnitKind, UnitUpgrades, UnitView,
        Vec2, WorldView,
    };
    use gemdota_engine::api::{Control, Duration, Instant, Perspective};
    use gemdota_feed::synthetic::{SyntheticSession, ingest_tick, reconnect_app, start_app};

    const OWN: u32 = 10;
    const ENEMY: u32 = 20;
    const CREEP: u32 = 30;
    let (own, foe) = (SlotId::of::<0>(), SlotId::of::<1>());

    let make_unit =
        |idx: u32, kind: UnitKind, team: Team, hero: Option<HeroId>, owner: Option<SlotId>| {
            UnitView {
                id: EntityId::new(idx, 1),
                kind,
                team,
                pos: Vec2::ZERO,
                facing: Angle::default(),
                hp: 700,
                max_hp: 1000,
                mana: 250,
                max_mana: 400,
                move_speed: Fixed::ZERO,
                attack_damage: 60,
                attack_range: Fixed::ZERO,
                attack_time: GameSpan::ZERO,
                attack_point: GameSpan::ZERO,
                attack_speed: Fixed::from_int(100),
                armor: Fixed::ZERO,
                magic_resist: Fixed::ZERO,
                collision: Fixed::ZERO,
                bound: Fixed::ZERO,
                statuses: StatusFlags::default(),
                attributes: Attributes::ZERO,
                primary: None,
                hero,
                owner,
                level: 6,
                abilities: vec![],
                items: vec![],
                effects: vec![],
                attack_damage_min: 55,
                attack_damage_max: 65,
                hp_regen: Fixed::ZERO,
                mana_regen: Fixed::ZERO,
                town_portal: None,
                neutral_creep: None,
                status_resist: Fixed::ZERO,
                evasion: Fixed::ZERO,
                seen_by: None,
                hit_health: None,
                vision_grant: None,
                gathering: None,
                lit_for: None,
                forced: None,
                creep_tier: None,
                action: None,
                neutral: None,
                is_illusion: false,
                barriers: vec![],
                activity: ActivityView::default(),
                summoned_by: None,
                host: None,
                template: None,
                objective_ready: None,
                look: 0,
                upgrades: UnitUpgrades::default(),
                own: None,
            }
        };

    let make_player =
        |slot: SlotId, team: Team, hero: HeroId, unit_idx: Option<u32>, deaths: u16| PlayerView {
            slot,
            team,
            hero,
            unit: unit_idx.map(|i| EntityId::new(i, 1)),
            level: 6,
            kills: 0,
            deaths,
            assists: 0,
            respawn_left: Ticks::ZERO,
            seen_at: None,
            bought_back_at: None,
            abandoned: false,
            connected: true,
            own: None,
        };

    let died = |idx: u32, hero_kill: bool| EventKind::Died {
        unit: EntityId::new(idx, 1),
        killer: Some(EntityId::new(OWN, 1)),
        denied: false,
        assists: 0,
        credited_hero: hero_kill.then(|| Box::new(EntityId::new(OWN, 1))),
        pose: None,
        audience: None,
    };

    let base_view = |tick: u32, enemy_unit: Option<u32>| WorldView {
        tick: Tick::new(tick),
        viewer: Some(Team::Radiant),
        players: vec![
            make_player(own, Team::Radiant, HeroId::AXE, Some(OWN), 0),
            make_player(foe, Team::Dire, HeroId::GRIMSTROKE, enemy_unit, 0),
        ],
        units: vec![
            make_unit(
                OWN,
                UnitKind::Hero,
                Team::Radiant,
                Some(HeroId::AXE),
                Some(own),
            ),
            make_unit(
                ENEMY,
                UnitKind::Hero,
                Team::Dire,
                Some(HeroId::GRIMSTROKE),
                Some(foe),
            ),
        ],
        ..WorldView::default()
    };

    let after_death = |tick: u32| {
        let mut view = base_view(tick, None);
        view.units.retain(|u| u.id.index() != ENEMY);
        view.players[1].deaths = 1;
        view.players[1].respawn_left = Ticks::new(200);
        view.players[0].kills = 1;
        view
    };

    let t0 = Clock::new(Manual::default()).now().unwrap();
    let step_ns: u64 = 33_333_334;
    let at = |n: u64| -> Instant { t0.after(Duration::from_nanos(n * step_ns)).unwrap() };
    let rate = TickRate::new(30).unwrap();

    // 1. Seek past an enemy death onto an unseen creep death produces no phantom hero kill.
    let mut app = start_app(
        SyntheticSession::recorded(
            rate,
            Perspective::Team(Team::Radiant),
            1,
            Tick::new(1),
            Tick::new(900),
        ),
        t0,
    );
    ingest_tick(&mut app, at(1), base_view(2, Some(ENEMY)), vec![], |_| {}).unwrap();
    app.push_input(at(2), Input::Transport(Control::Seek(Tick::new(300))))
        .unwrap();
    app.advance_to(at(2), |_| {}).unwrap();
    ingest_tick(
        &mut app,
        at(3),
        after_death(300),
        vec![died(CREEP, false)],
        |_| {},
    )
    .unwrap();
    let victims: Vec<_> = app
        .snapshot(at(4))
        .kills
        .iter()
        .map(|k| k.victim.hero)
        .collect();
    expect(
        victims,
        Expected::contract("seek clears death_watch before next tick", vec![]),
    );

    // 2. Recorded perspective switch clears death_watch before repositioned ticks arrive.
    let mut app = start_app(
        SyntheticSession::recorded(
            rate,
            Perspective::Team(Team::Radiant),
            1,
            Tick::new(1),
            Tick::new(900),
        ),
        t0,
    );
    ingest_tick(&mut app, at(1), base_view(2, Some(ENEMY)), vec![], |_| {}).unwrap();
    app.push_input(at(2), Input::Perspective(Perspective::Team(Team::Dire)))
        .unwrap();
    app.advance_to(at(2), |_| {}).unwrap();
    let target = app.take_reposition().unwrap().tick.index();
    let mut dire_view = after_death(target);
    dire_view.viewer = Some(Team::Dire);
    dire_view.players[0].unit = None;
    dire_view.players[1].unit = None;
    ingest_tick(&mut app, at(3), dire_view, vec![died(CREEP, false)], |_| {}).unwrap();
    let victims: Vec<_> = app
        .snapshot(at(4))
        .kills
        .iter()
        .map(|k| k.victim.hero)
        .collect();
    expect(
        victims,
        Expected::contract(
            "recorded perspective switch clears death_watch before next tick",
            vec![],
        ),
    );

    // 3. Reconnect past an enemy death onto a creep death produces no phantom hero kill.
    let mut app = start_app(SyntheticSession::live_seat(rate, Team::Radiant, 1), t0);
    ingest_tick(&mut app, at(1), base_view(2, Some(ENEMY)), vec![], |_| {}).unwrap();
    reconnect_app(&mut app, at(2)).unwrap();
    ingest_tick(
        &mut app,
        at(3),
        after_death(300),
        vec![died(CREEP, false)],
        |_| {},
    )
    .unwrap();
    let victims: Vec<_> = app
        .snapshot(at(4))
        .kills
        .iter()
        .map(|k| k.victim.hero)
        .collect();
    expect(
        victims,
        Expected::contract("reconnect clears death_watch before resumed ticks", vec![]),
    );

    // 4. Live ClientApp resolves a skipped-tick enemy death with withheld PlayerView.unit and
    //    never double-counts an unseen creep on the following whole tick.
    let mut app = start_app(SyntheticSession::live_seat(rate, Team::Radiant, 1), t0);
    ingest_tick(&mut app, at(1), base_view(2, None), vec![], |_| {}).unwrap();
    let mut view = after_death(4);
    view.skipped_ticks.push(SkippedTick {
        tick: Tick::new(3),
        events: vec![died(ENEMY, true)],
    });
    ingest_tick(&mut app, at(3), view, vec![died(CREEP, false)], |_| {}).unwrap();
    let victims: Vec<_> = app
        .snapshot(at(4))
        .kills
        .iter()
        .map(|k| k.victim.hero)
        .collect();
    expect(
        victims,
        Expected::contract(
            "skipped-tick withheld enemy death resolves once even alongside an unseen creep",
            vec![Some(HeroId::GRIMSTROKE)],
        ),
    );

    // 5. Own hero killed by a visible enemy with withheld handle on a skipped tick preserves the
    //    enemy killer and exact chronological order relative to a skipped-tick enemy death.
    let died_by = |victim: u32, killer: Option<u32>, credited: Option<u32>| EventKind::Died {
        unit: EntityId::new(victim, 1),
        killer: killer.map(|k| EntityId::new(k, 1)),
        denied: false,
        assists: 0,
        credited_hero: credited.map(|k| Box::new(EntityId::new(k, 1))),
        pose: None,
        audience: None,
    };
    let mut app = start_app(SyntheticSession::live_seat(rate, Team::Radiant, 1), t0);
    ingest_tick(&mut app, at(1), base_view(2, None), vec![], |_| {}).unwrap();
    let mut own_dead = base_view(4, None);
    own_dead.units.retain(|u| u.id.index() != OWN);
    own_dead.players[0].deaths = 1;
    own_dead.players[0].respawn_left = Ticks::new(200);
    own_dead.players[1].kills = 1;
    own_dead.skipped_ticks.push(SkippedTick {
        tick: Tick::new(3),
        events: vec![died_by(OWN, Some(ENEMY), Some(ENEMY))],
    });
    ingest_tick(&mut app, at(3), own_dead, vec![], |_| {}).unwrap();
    let told: Vec<_> = app
        .snapshot(at(4))
        .kills
        .iter()
        .map(|k| (k.victim.hero, k.killer.as_ref().and_then(|p| p.hero)))
        .collect();
    expect(
        told,
        Expected::contract(
            "skipped-tick own death names visible withheld enemy killer",
            vec![(Some(HeroId::AXE), Some(HeroId::GRIMSTROKE))],
        ),
    );
    let mut app = start_app(SyntheticSession::live_seat(rate, Team::Radiant, 1), t0);
    ingest_tick(&mut app, at(1), base_view(2, None), vec![], |_| {}).unwrap();
    let mut both_dead = base_view(4, None);
    both_dead.units.clear();
    both_dead.players[0].kills = 1;
    both_dead.players[0].deaths = 1;
    both_dead.players[0].respawn_left = Ticks::new(200);
    both_dead.players[1].kills = 1;
    both_dead.players[1].deaths = 1;
    both_dead.players[1].respawn_left = Ticks::new(200);
    both_dead.skipped_ticks.push(SkippedTick {
        tick: Tick::new(3),
        events: vec![
            died_by(ENEMY, Some(OWN), Some(OWN)),
            died_by(OWN, Some(ENEMY), Some(ENEMY)),
        ],
    });
    ingest_tick(&mut app, at(3), both_dead, vec![], |_| {}).unwrap();
    let told: Vec<_> = app
        .snapshot(at(4))
        .kills
        .iter()
        .map(|k| (k.victim.hero, k.killer.as_ref().and_then(|p| p.hero)))
        .collect();
    expect(
        told,
        Expected::contract(
            "skipped-tick enemy death followed by own death preserves order and killers",
            vec![
                (Some(HeroId::GRIMSTROKE), Some(HeroId::AXE)),
                (Some(HeroId::AXE), Some(HeroId::GRIMSTROKE)),
            ],
        ),
    );

    // 6. Second enemy death in the fog under a rotated handle (e.g. neutrals/Roshan, no killer
    //    or credit) emits both deaths through ClientApp, while a missing-tick gap refuses a creep.
    const ENEMY_ROTATED: u32 = 21;
    let mut app = start_app(SyntheticSession::live_seat(rate, Team::Radiant, 1), t0);
    ingest_tick(&mut app, at(1), base_view(2, None), vec![], |_| {}).unwrap();
    ingest_tick(
        &mut app,
        at(2),
        after_death(3),
        vec![died(ENEMY, true)],
        |_| {},
    )
    .unwrap();
    let mut fog_alive = base_view(4, None);
    fog_alive.units.retain(|u| u.id.index() != ENEMY);
    fog_alive.players[0].kills = 1;
    fog_alive.players[1].deaths = 1;
    ingest_tick(&mut app, at(3), fog_alive.clone(), vec![], |_| {}).unwrap();
    let mut fog_dead = fog_alive.clone();
    fog_dead.tick = Tick::new(5);
    fog_dead.players[1].deaths = 2;
    fog_dead.players[1].respawn_left = Ticks::new(200);
    ingest_tick(
        &mut app,
        at(4),
        fog_dead,
        vec![died_by(ENEMY_ROTATED, None, None)],
        |_| {},
    )
    .unwrap();
    let told: Vec<_> = app
        .snapshot(at(5))
        .kills
        .iter()
        .map(|k| (k.victim.hero, k.killer.as_ref().and_then(|p| p.hero)))
        .collect();
    expect(
        told,
        Expected::contract(
            "second enemy fog death under rotated handle records both kills",
            vec![
                (Some(HeroId::GRIMSTROKE), Some(HeroId::AXE)),
                (Some(HeroId::GRIMSTROKE), None),
            ],
        ),
    );
    let mut app = start_app(SyntheticSession::live_seat(rate, Team::Radiant, 1), t0);
    ingest_tick(&mut app, at(1), base_view(2, None), vec![], |_| {}).unwrap();
    ingest_tick(
        &mut app,
        at(2),
        after_death(3),
        vec![died(ENEMY, true)],
        |_| {},
    )
    .unwrap();
    ingest_tick(&mut app, at(3), fog_alive.clone(), vec![], |_| {}).unwrap();
    let mut missing_gap = fog_alive;
    missing_gap.tick = Tick::new(1000);
    missing_gap.players[1].deaths = 2;
    missing_gap.players[1].respawn_left = Ticks::new(200);
    ingest_tick(
        &mut app,
        at(4),
        missing_gap,
        vec![died(CREEP, false)],
        |_| {},
    )
    .unwrap();
    let told: Vec<_> = app
        .snapshot(at(5))
        .kills
        .iter()
        .map(|k| (k.victim.hero, k.killer.as_ref().and_then(|p| p.hero)))
        .collect();
    expect(
        told,
        Expected::contract(
            "missing-tick gap refuses attributing a lone unseen creep fall to an enemy hero",
            vec![(Some(HeroId::GRIMSTROKE), Some(HeroId::AXE))],
        ),
    );
}
