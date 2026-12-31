use gemdota_coordinator::{
    Answer, AvatarBytes, AvatarQuery, Command, Connector, Coordinator, Event, Fault, FaultKind,
    GameTransport, LobbyTerms, MAX_AVATAR_BYTES, Mode, OfferId, PlayerId, Queue, RequestId,
    SeatKey, Secret,
};
use gemdota_radovid::{
    DESCRIPTOR, RadovidConnector, SERVICE_ID, decode_session_token, normalize_control_url,
};
use radovid_proto::{
    AccountGameLimit, AccountId, AccountInfo, AccountKind, Activities, Audience, Avatar,
    AvatarChange, AvatarVersion as WireAvatarVersion, ClientFrame, ClientMsg, Error as WireError,
    Event as WireEvent, GameEndpoint as WireEndpoint, GameTransport as WireTransport, Handoff,
    LobbyId as WireLobbyId, LobbySummary, MAX_MESSAGE_BYTES, MatchId as WireMatchId, PROTO_VERSION,
    Proposal, ProposalId, QueueEntry, QueueEntryId, QueueLeftReason, RatingWindow, Reply,
    RulesetId, RulesetInfo, SeatInfo, ServerMsg, SessionToken, Ticket, decode_request,
    encode_message,
};
use std::time::Duration;

const FP: u64 = 0x1122_3344_5566_7788;

fn sample_rulesets(fp: u64) -> Vec<RulesetInfo> {
    let window = RatingWindow {
        initial: 200,
        widen_per_minute: 100,
        maximum: 1000,
    };
    vec![
        RulesetInfo {
            id: RulesetId("solo_mid".into()),
            name: "Solo Mid".into(),
            game: "dotaoss".into(),
            game_fingerprint: fp,
            teams: vec![1, 1],
            rated: false,
            info: Vec::new(),
            audience: Audience::Everyone,
            lobby_min_players: 2,
            lobby_default: false,
            games_per_account: AccountGameLimit::Limited(2),
            rating_ruleset: None,
            rating_window: Some(window),
        },
        RulesetInfo {
            id: RulesetId("all_pick_ranked".into()),
            name: "All Pick Ranked".into(),
            game: "dotaoss".into(),
            game_fingerprint: fp,
            teams: vec![5, 5],
            rated: true,
            info: Vec::new(),
            audience: Audience::HumansOnly,
            lobby_min_players: 2,
            lobby_default: false,
            games_per_account: AccountGameLimit::Limited(2),
            rating_ruleset: None,
            rating_window: Some(window),
        },
    ]
}

fn open_and_welcome(address: &str, fp: u64) -> (Box<dyn Coordinator>, Vec<Event>) {
    welcome_with(address, fp, sample_rulesets(fp))
}

fn welcome_with(
    address: &str,
    fp: u64,
    rulesets: Vec<RulesetInfo>,
) -> (Box<dyn Coordinator>, Vec<Event>) {
    let connector = RadovidConnector::new(fp);
    assert_eq!(connector.descriptor().id, SERVICE_ID);
    assert_eq!(connector.descriptor(), &DESCRIPTOR);
    let opened = connector.open(address, "Alice").expect("open connector");
    let dial = opened.dial.expect("host dial");
    assert_eq!(dial.max_message_bytes, MAX_MESSAGE_BYTES);
    let mut session = opened.session;

    let hello_bytes = session.next_outgoing().expect("initial Hello frame");
    let hello: ClientFrame = decode_request(&hello_bytes).expect("valid Hello frame");
    assert_eq!(hello.seq, 1);
    assert_eq!(
        hello.msg,
        ClientMsg::Hello {
            proto: PROTO_VERSION,
            game_fingerprint: fp,
            client: "gemdota".into(),
        }
    );

    let welcome = encode_message(&ServerMsg::Reply {
        seq: hello.seq,
        reply: Reply::Welcome {
            proto: PROTO_VERSION,
            server: "Arena\u{202e}One".into(),
            rulesets,
        },
    })
    .expect("encode welcome");
    session.receive(&welcome).expect("receive welcome");

    let mut events = Vec::new();
    while let Some(ev) = session.next_event() {
        events.push(ev);
    }
    (session, events)
}

fn open_and_login(address: &str, fp: u64) -> Box<dyn Coordinator> {
    log_in(open_and_welcome(address, fp).0)
}

fn log_in(mut session: Box<dyn Coordinator>) -> Box<dyn Coordinator> {
    session
        .submit(
            RequestId(1),
            Command::LogIn {
                login: "alice".into(),
                password: Secret::new("password123".into()),
            },
        )
        .expect("submit login");
    let frame = decode_request(&session.next_outgoing().expect("login frame")).expect("decode");
    let logged_in = encode_message(&ServerMsg::Reply {
        seq: frame.seq,
        reply: Reply::LoggedIn {
            me: AccountInfo {
                id: AccountId(1),
                login: "alice".into(),
                nickname: "Alice".into(),
                kind: AccountKind::Human,
                admin: false,
                version: None,
                main_account: None,
            },
            session: SessionToken([0xaa; 32]),
            activities: Activities::default(),
        },
    })
    .expect("encode logged in");
    session.receive(&logged_in).expect("receive logged in");
    while session.next_event().is_some() {}
    session
}

#[test]
fn handshake_sanitizes_server_name_and_maps_queues() {
    let (_, events) = open_and_welcome("wss://arena.example.org", FP);
    assert_eq!(
        events,
        vec![Event::Welcome {
            name: "ArenaOne".into(),
            queues: vec![
                Queue {
                    mode: Mode::SoloMid,
                    is_ranked: false,
                },
                Queue {
                    mode: Mode::AllPick,
                    is_ranked: true,
                },
            ],
        }]
    );
}

#[test]
fn register_with_distinct_nickname_chains_nickname_change_and_emits_hex_session() {
    let (mut session, _) = open_and_welcome("wss://arena.example.org", FP);
    session
        .submit(
            RequestId(10),
            Command::Register {
                login: "alice_one".into(),
                password: Secret::new("correct-horse-99".into()),
                nickname: "QueenAlice".into(),
            },
        )
        .expect("submit register");

    let req1 = decode_request(&session.next_outgoing().expect("register frame")).expect("decode");
    assert!(matches!(req1.msg, ClientMsg::Register { ref login, .. } if login == "alice_one"));

    let token = SessionToken([0xab; 32]);
    let logged_in = encode_message(&ServerMsg::Reply {
        seq: req1.seq,
        reply: Reply::LoggedIn {
            me: AccountInfo {
                id: AccountId(7),
                login: "alice_one".into(),
                nickname: "alice_one".into(),
                kind: AccountKind::Human,
                admin: false,
                version: None,
                main_account: None,
            },
            session: token,
            activities: Activities::default(),
        },
    })
    .expect("encode logged in");
    session.receive(&logged_in).expect("receive logged in");

    // Must emit LoggedIn IMMEDIATELY (saving the session token!) before chaining ChangeNickname.
    let ev1 = session.next_event().expect("immediate LoggedIn event");
    let Event::LoggedIn {
        me: initial_me,
        session: secret,
    } = ev1
    else {
        panic!("expected LoggedIn, got {ev1:?}");
    };
    assert_eq!(initial_me.player, PlayerId(7));
    assert_eq!(initial_me.login, "alice_one");
    assert_eq!(initial_me.nickname, "alice_one");
    assert_eq!(decode_session_token(&secret), Some(token));
    assert!(session.next_event().is_none());

    let req2 = decode_request(&session.next_outgoing().expect("nick frame")).expect("decode");
    assert_eq!(
        req2.msg,
        ClientMsg::ChangeNickname {
            nickname: "QueenAlice".into()
        }
    );

    let done = encode_message(&ServerMsg::Reply {
        seq: req2.seq,
        reply: Reply::Done,
    })
    .expect("encode done");
    session.receive(&done).expect("receive done");

    let ev2 = session.next_event().expect("updated LoggedIn event");
    let Event::LoggedIn {
        me,
        session: secret2,
    } = ev2
    else {
        panic!("expected updated LoggedIn, got {ev2:?}");
    };
    assert_eq!(me.player, PlayerId(7));
    assert_eq!(me.login, "alice_one");
    assert_eq!(me.nickname, "QueenAlice");
    assert_eq!(decode_session_token(&secret2), Some(token));
    assert_eq!(
        session.next_event(),
        Some(Event::Answered {
            request: RequestId(10),
            result: Ok(Answer::Done),
        })
    );
}

#[test]
fn register_nickname_refusal_surfaces_fault_while_preserving_emitted_session() {
    let (mut session, _) = open_and_welcome("wss://arena.example.org", FP);
    session
        .submit(
            RequestId(11),
            Command::Register {
                login: "alice_two".into(),
                password: Secret::new("correct-horse-99".into()),
                nickname: "BadNick".into(),
            },
        )
        .expect("submit register");
    let req1 = decode_request(&session.next_outgoing().expect("register")).expect("decode");
    let token = SessionToken([0xcd; 32]);
    let logged_in = encode_message(&ServerMsg::Reply {
        seq: req1.seq,
        reply: Reply::LoggedIn {
            me: AccountInfo {
                id: AccountId(8),
                login: "alice_two".into(),
                nickname: "alice_two".into(),
                kind: AccountKind::Human,
                admin: false,
                version: None,
                main_account: None,
            },
            session: token,
            activities: Activities::default(),
        },
    })
    .expect("encode logged in");
    session.receive(&logged_in).expect("receive logged in");

    // Token is emitted immediately so a dropped socket cannot lose the session.
    assert!(matches!(
        session.next_event(),
        Some(Event::LoggedIn { session: ref s, .. }) if decode_session_token(s) == Some(token)
    ));

    let req2 = decode_request(&session.next_outgoing().expect("nick change")).expect("decode");
    let refused = encode_message(&ServerMsg::Refused {
        seq: req2.seq,
        error: WireError::BadNickname,
    })
    .expect("encode refused");
    session.receive(&refused).expect("receive refused");
    assert_eq!(
        session.next_event(),
        Some(Event::Answered {
            request: RequestId(11),
            result: Err(Fault::new(FaultKind::BadText)),
        })
    );

    // Session stays authenticated and usable afterwards.
    session
        .submit(RequestId(12), Command::LogOut)
        .expect("submit logout");
    let req3 = decode_request(&session.next_outgoing().expect("logout")).expect("decode");
    assert_eq!(req3.msg, ClientMsg::Logout);
}

#[test]
fn pre_welcome_commands_buffer_until_welcome_arrives() {
    let connector = RadovidConnector::new(FP);
    let mut session = connector
        .open("ws://127.0.0.1:4460", "Alice")
        .expect("open")
        .session;
    let hello = decode_request(&session.next_outgoing().expect("hello")).expect("decode");

    session
        .submit(
            RequestId(3),
            Command::LogIn {
                login: "alice".into(),
                password: Secret::new("password123".into()),
            },
        )
        .expect("buffer before welcome");
    assert!(session.next_outgoing().is_none());

    let welcome = encode_message(&ServerMsg::Reply {
        seq: hello.seq,
        reply: Reply::Welcome {
            proto: PROTO_VERSION,
            server: "Local".into(),
            rulesets: sample_rulesets(FP),
        },
    })
    .expect("encode");
    session.receive(&welcome).expect("welcome");

    let login = decode_request(&session.next_outgoing().expect("flushed login")).expect("decode");
    assert!(matches!(login.msg, ClientMsg::Login { ref login, .. } if login == "alice"));
}

#[test]
fn full_search_offer_accept_and_multi_endpoint_handoff_roundtrip() {
    let mut session = open_and_login("ws://127.0.0.1:4460", FP);
    let queue = Queue {
        mode: Mode::SoloMid,
        is_ranked: false,
    };
    session
        .submit(
            RequestId(20),
            Command::Search {
                queue,
                allows_bots: true,
            },
        )
        .expect("submit search");
    let join = decode_request(&session.next_outgoing().expect("queue join")).expect("decode");
    assert_eq!(
        join.msg,
        ClientMsg::QueueJoin {
            ruleset: RulesetId("solo_mid".into()),
            audiences: vec![Audience::HumansOnly, Audience::Everyone],
        }
    );

    let queued = encode_message(&ServerMsg::Reply {
        seq: join.seq,
        reply: Reply::Queued {
            entries: vec![QueueEntry {
                entry: QueueEntryId(5),
                ruleset: RulesetId("solo_mid".into()),
                for_ms: 0,
                position: 1,
                waiting: 2,
                overloaded: false,
                games_waiting: 0,
                audience: Audience::HumansOnly,
                search: QueueEntryId(5),
                window_capped: false,
            }],
        },
    })
    .expect("encode queued");
    session.receive(&queued).expect("receive queued");
    assert_eq!(
        session.next_event(),
        Some(Event::Answered {
            request: RequestId(20),
            result: Ok(Answer::Done),
        })
    );
    assert!(matches!(session.next_event(), Some(Event::Searching(_))));

    let proposed = encode_message(&ServerMsg::Event(WireEvent::MatchProposed {
        proposal: Proposal {
            proposal: ProposalId(9),
            entry: QueueEntryId(5),
            ruleset: RulesetId("solo_mid".into()),
            accept_by_ms: 30_000,
            accepted: 0,
            of: 2,
            audience: Audience::HumansOnly,
            search: QueueEntryId(5),
        },
    }))
    .expect("encode proposed");
    session.receive(&proposed).expect("receive proposed");
    let Some(Event::Offered(offer)) = session.next_event() else {
        panic!("expected Offered");
    };
    assert_eq!(offer.offer, OfferId(9));
    assert_eq!(offer.answer_within, Duration::from_secs(30));

    session
        .submit(
            RequestId(21),
            Command::Answer {
                offer: OfferId(9),
                accepts: true,
            },
        )
        .expect("submit accept");
    let acc = decode_request(&session.next_outgoing().expect("accept")).expect("decode");
    assert_eq!(
        acc.msg,
        ClientMsg::MatchAccept {
            proposal: ProposalId(9)
        }
    );

    let update = encode_message(&ServerMsg::Event(WireEvent::ProposalUpdate {
        proposal: ProposalId(9),
        accepted: 2,
        of: 2,
    }))
    .expect("encode update");
    session.receive(&update).expect("receive update");
    assert!(matches!(
        session.next_event(),
        Some(Event::Offered(o)) if o.accepted == 2 && o.of == 2
    ));

    let handoff = encode_message(&ServerMsg::Event(WireEvent::MatchFound {
        handoff: Handoff {
            match_id: WireMatchId(500),
            ruleset: RulesetId("solo_mid".into()),
            rated: false,
            game: "dotaoss".into(),
            endpoints: vec![
                WireEndpoint {
                    transport: WireTransport::Tcp,
                    url: "tcp://127.0.0.1:7420".into(),
                },
                WireEndpoint {
                    transport: WireTransport::Ws,
                    url: "ws://127.0.0.1:7421".into(),
                },
            ],
            ticket: Ticket([0x42; 32]),
            slot: 0,
            team: 0,
            seats: vec![SeatInfo {
                slot: 0,
                team: 0,
                account: AccountId(1),
                nickname: "Alice".into(),
                kind: AccountKind::Human,
                rating: None,
                version: None,
            }],
            game_fingerprint: FP,
        },
    }))
    .expect("encode handoff");
    session.receive(&handoff).expect("receive handoff");
    let Some(Event::Assigned(assigned)) = session.next_event() else {
        panic!("expected Assigned");
    };
    assert_eq!(assigned.key, Some(SeatKey([0x42; 32])));
    assert_eq!(
        assigned
            .address
            .preferred(&[GameTransport::Ws, GameTransport::Tcp]),
        Some("ws://127.0.0.1:7421")
    );
    assert_eq!(
        assigned
            .address
            .preferred(&[GameTransport::Tcp, GameTransport::Ws]),
        Some("tcp://127.0.0.1:7420")
    );
}

#[test]
fn rejects_malformed_oversized_unknown_seq_and_prelogin_or_flooding_events() {
    let (mut session, _) = open_and_welcome("ws://127.0.0.1:4460", FP);

    // Malformed frame -> ServiceFault.
    assert_eq!(
        session.receive(&[0xff, 0xff, 0xff, 0x7f, 0x00]),
        Err(Fault::new(FaultKind::ServiceFault))
    );

    // Oversized frame exceeding MAX_MESSAGE_BYTES -> ServiceFault.
    let mut oversized = vec![0u8; MAX_MESSAGE_BYTES + 1];
    let payload_len = (MAX_MESSAGE_BYTES + 1 - 4) as u32;
    oversized[..4].copy_from_slice(&payload_len.to_le_bytes());
    assert_eq!(
        session.receive(&oversized),
        Err(Fault::new(FaultKind::ServiceFault))
    );

    // Unknown sequence number -> ServiceFault.
    let bogus = encode_message(&ServerMsg::Reply {
        seq: 999,
        reply: Reply::Done,
    })
    .expect("encode bogus");
    assert_eq!(
        session.receive(&bogus),
        Err(Fault::new(FaultKind::ServiceFault))
    );

    // MatchFound and MatchProposed before login -> rejected with ServiceFault.
    let prelogin_match = encode_message(&ServerMsg::Event(WireEvent::MatchFound {
        handoff: Handoff {
            match_id: WireMatchId(9),
            ruleset: RulesetId("solo_mid".into()),
            rated: false,
            game: "dotaoss".into(),
            endpoints: vec![WireEndpoint {
                transport: WireTransport::Tcp,
                url: "tcp://127.0.0.1:7420".into(),
            }],
            ticket: Ticket([0x11; 32]),
            slot: 0,
            team: 0,
            seats: Vec::new(),
            game_fingerprint: FP,
        },
    }))
    .expect("encode prelogin match");
    assert_eq!(
        session.receive(&prelogin_match),
        Err(Fault::new(FaultKind::ServiceFault))
    );

    let prelogin_prop = encode_message(&ServerMsg::Event(WireEvent::MatchProposed {
        proposal: Proposal {
            proposal: ProposalId(1),
            entry: QueueEntryId(1),
            ruleset: RulesetId("solo_mid".into()),
            accept_by_ms: 30_000,
            accepted: 0,
            of: 2,
            audience: Audience::HumansOnly,
            search: QueueEntryId(1),
        },
    }))
    .expect("encode prelogin proposal");
    assert_eq!(
        session.receive(&prelogin_prop),
        Err(Fault::new(FaultKind::ServiceFault))
    );

    // While actively searching after login, >64 concurrent open proposals are bounded and rejected
    // with ServiceFault.
    let mut authed = open_and_login("ws://127.0.0.1:4460", FP);
    authed
        .submit(
            RequestId(70),
            Command::Search {
                queue: Queue {
                    mode: Mode::SoloMid,
                    is_ranked: false,
                },
                allows_bots: false,
            },
        )
        .expect("submit search");
    let _ = authed.next_outgoing().expect("queue join frame");
    for id in 1..=64_u32 {
        let prop = encode_message(&ServerMsg::Event(WireEvent::MatchProposed {
            proposal: Proposal {
                proposal: ProposalId(id),
                entry: QueueEntryId(1),
                ruleset: RulesetId("solo_mid".into()),
                accept_by_ms: 30_000,
                accepted: 0,
                of: 2,
                audience: Audience::HumansOnly,
                search: QueueEntryId(1),
            },
        }))
        .expect("encode proposal");
        authed.receive(&prop).expect("within cap");
        while authed.next_event().is_some() {}
    }
    let overflow = encode_message(&ServerMsg::Event(WireEvent::MatchProposed {
        proposal: Proposal {
            proposal: ProposalId(65),
            entry: QueueEntryId(1),
            ruleset: RulesetId("solo_mid".into()),
            accept_by_ms: 30_000,
            accepted: 0,
            of: 2,
            audience: Audience::HumansOnly,
            search: QueueEntryId(1),
        },
    }))
    .expect("encode overflow proposal");
    assert_eq!(
        authed.receive(&overflow),
        Err(Fault::new(FaultKind::ServiceFault))
    );
}

#[test]
fn unusable_handoffs_emit_notice_keep_valid_entries_and_keep_session_alive() {
    let mut session = open_and_login("ws://127.0.0.1:4460", FP);

    // 1. Direct MatchFound with wrong build fingerprint emits Notice(OtherBuild) without ending session.
    let wrong_build = encode_message(&ServerMsg::Event(WireEvent::MatchFound {
        handoff: Handoff {
            match_id: WireMatchId(9),
            ruleset: RulesetId("solo_mid".into()),
            rated: false,
            game: "dotaoss".into(),
            endpoints: vec![WireEndpoint {
                transport: WireTransport::Tcp,
                url: "tcp://127.0.0.1:7420".into(),
            }],
            ticket: Ticket([0x11; 32]),
            slot: 0,
            team: 0,
            seats: Vec::new(),
            game_fingerprint: FP ^ 0xff,
        },
    }))
    .expect("encode wrong build");
    session
        .receive(&wrong_build)
        .expect("session stays alive on OtherBuild handoff");
    assert_eq!(
        session.next_event(),
        Some(Event::Notice(Fault::new(FaultKind::OtherBuild)))
    );

    // 2. Zero-ticket MatchFound emits Notice(ServiceFault) without ending session.
    let zero_ticket = encode_message(&ServerMsg::Event(WireEvent::MatchFound {
        handoff: Handoff {
            match_id: WireMatchId(10),
            ruleset: RulesetId("solo_mid".into()),
            rated: false,
            game: "dotaoss".into(),
            endpoints: vec![WireEndpoint {
                transport: WireTransport::Tcp,
                url: "tcp://127.0.0.1:7420".into(),
            }],
            ticket: Ticket([0u8; 32]),
            slot: 0,
            team: 0,
            seats: Vec::new(),
            game_fingerprint: FP,
        },
    }))
    .expect("encode zero ticket");
    session
        .receive(&zero_ticket)
        .expect("session stays alive on zero-ticket handoff");
    assert_eq!(
        session.next_event(),
        Some(Event::Notice(Fault::new(FaultKind::ServiceFault)))
    );

    // 3. MyMatches containing [OtherBuild, valid] refuses ONLY the bad entry and keeps the good one.
    let (mut resuming, _) = open_and_welcome("ws://127.0.0.1:4460", FP);
    resuming
        .submit(
            RequestId(5),
            Command::Resume(gemdota_radovid::encode_session_token(SessionToken(
                [0xaa; 32],
            ))),
        )
        .expect("submit resume");
    let resume_frame = decode_request(&resuming.next_outgoing().expect("resume")).expect("decode");
    let logged = encode_message(&ServerMsg::Reply {
        seq: resume_frame.seq,
        reply: Reply::LoggedIn {
            me: AccountInfo {
                id: AccountId(1),
                login: "alice".into(),
                nickname: "Alice".into(),
                kind: AccountKind::Human,
                admin: false,
                version: None,
                main_account: None,
            },
            session: SessionToken([0xaa; 32]),
            activities: Activities {
                matches: vec![WireMatchId(101), WireMatchId(102)],
                ..Activities::default()
            },
        },
    })
    .expect("encode logged in");
    resuming.receive(&logged).expect("receive logged in");
    while resuming.next_event().is_some() {}

    let my_matches =
        decode_request(&resuming.next_outgoing().expect("MyMatches frame")).expect("decode");
    assert_eq!(my_matches.msg, ClientMsg::MyMatches);

    let mixed_reply = encode_message(&ServerMsg::Reply {
        seq: my_matches.seq,
        reply: Reply::Handoffs {
            list: vec![
                Handoff {
                    match_id: WireMatchId(101),
                    ruleset: RulesetId("solo_mid".into()),
                    rated: false,
                    game: "dotaoss".into(),
                    endpoints: vec![WireEndpoint {
                        transport: WireTransport::Tcp,
                        url: "tcp://127.0.0.1:7420".into(),
                    }],
                    ticket: Ticket([0x11; 32]),
                    slot: 0,
                    team: 0,
                    seats: Vec::new(),
                    game_fingerprint: FP ^ 1,
                },
                Handoff {
                    match_id: WireMatchId(102),
                    ruleset: RulesetId("solo_mid".into()),
                    rated: false,
                    game: "dotaoss".into(),
                    endpoints: vec![WireEndpoint {
                        transport: WireTransport::Tcp,
                        url: "tcp://127.0.0.1:7420".into(),
                    }],
                    ticket: Ticket([0x22; 32]),
                    slot: 0,
                    team: 0,
                    seats: Vec::new(),
                    game_fingerprint: FP,
                },
            ],
        },
    })
    .expect("encode mixed handoffs");
    resuming
        .receive(&mixed_reply)
        .expect("mixed handoffs keep session alive");
    assert_eq!(
        resuming.next_event(),
        Some(Event::Notice(Fault::new(FaultKind::OtherBuild)))
    );
    let Some(Event::ActiveMatch(valid)) = resuming.next_event() else {
        panic!("expected valid ActiveMatch after bad handoff");
    };
    assert_eq!(valid.match_id, Some(gemdota_coordinator::MatchId(102)));
    assert_eq!(valid.key, Some(SeatKey([0x22; 32])));

    // Session remains usable for subsequent commands.
    resuming
        .submit(RequestId(6), Command::LogOut)
        .expect("session still usable");
    assert!(resuming.next_outgoing().is_some());
}

#[test]
fn avatar_batch_follows_answered_tail_until_complete() {
    let mut session = open_and_login("wss://arena.example.org", FP);
    let queries: Vec<AvatarQuery> = (1..=5)
        .map(|id| AvatarQuery {
            player: PlayerId(id),
            cached: None,
        })
        .collect();
    session
        .submit(RequestId(40), Command::Avatars(queries))
        .expect("submit 5 avatars");
    let frame1 = decode_request(&session.next_outgoing().expect("chunk 1")).expect("decode");
    let ClientMsg::GetAvatars { accounts: batch1 } = frame1.msg else {
        panic!("expected GetAvatars");
    };
    assert_eq!(batch1.len(), 5);

    // Server answers only the first 2 of 5.
    let reply1 = encode_message(&ServerMsg::Reply {
        seq: frame1.seq,
        reply: Reply::Avatars {
            changes: vec![AvatarChange {
                account: AccountId(1),
                avatar: Some(Avatar {
                    version: WireAvatarVersion([0x01; 32]),
                    data: vec![1, 2],
                }),
            }],
            answered: 2,
        },
    })
    .expect("encode partial avatars");
    session.receive(&reply1).expect("receive partial");
    assert!(session.next_event().is_none());

    // Session must automatically request the remaining 3 accounts (3, 4, 5).
    let frame2 = decode_request(&session.next_outgoing().expect("chunk 2")).expect("decode");
    let ClientMsg::GetAvatars { accounts: batch2 } = frame2.msg else {
        panic!("expected follow-up GetAvatars");
    };
    assert_eq!(
        batch2.iter().map(|q| q.account).collect::<Vec<_>>(),
        vec![AccountId(3), AccountId(4), AccountId(5)]
    );

    let reply2 = encode_message(&ServerMsg::Reply {
        seq: frame2.seq,
        reply: Reply::Avatars {
            changes: vec![AvatarChange {
                account: AccountId(5),
                avatar: Some(Avatar {
                    version: WireAvatarVersion([0x05; 32]),
                    data: vec![5, 6],
                }),
            }],
            answered: 3,
        },
    })
    .expect("encode tail avatars");
    session.receive(&reply2).expect("receive tail");
    let Some(Event::Answered {
        request: RequestId(40),
        result: Ok(Answer::Avatars(deltas)),
    }) = session.next_event()
    else {
        panic!("expected complete Avatars answer");
    };
    assert_eq!(
        deltas.iter().map(|d| d.player).collect::<Vec<_>>(),
        vec![PlayerId(1), PlayerId(5)]
    );
}

#[test]
fn search_cancel_research_race_leaves_old_search_and_ignores_stale_queue_left() {
    let mut session = open_and_login("wss://arena.example.org", FP);
    let queue = Queue {
        mode: Mode::SoloMid,
        is_ranked: false,
    };

    // Race 1: Search 1 -> CancelSearch -> Search 2 before Search 1 replies.
    session
        .submit(
            RequestId(50),
            Command::Search {
                queue,
                allows_bots: false,
            },
        )
        .expect("search 1");
    let s1 = decode_request(&session.next_outgoing().expect("s1")).expect("decode");

    session
        .submit(RequestId(51), Command::CancelSearch)
        .expect("cancel");
    assert_eq!(
        session.next_event(),
        Some(Event::Answered {
            request: RequestId(51),
            result: Ok(Answer::Done),
        })
    );

    session
        .submit(
            RequestId(52),
            Command::Search {
                queue,
                allows_bots: false,
            },
        )
        .expect("search 2");
    let s2 = decode_request(&session.next_outgoing().expect("s2")).expect("decode");

    // Search 1's Reply::Queued arrives late -> must send QueueLeave(10) and NOT emit Searching.
    let q1 = encode_message(&ServerMsg::Reply {
        seq: s1.seq,
        reply: Reply::Queued {
            entries: vec![QueueEntry {
                entry: QueueEntryId(10),
                ruleset: RulesetId("solo_mid".into()),
                for_ms: 0,
                position: 1,
                waiting: 1,
                overloaded: false,
                games_waiting: 0,
                audience: Audience::HumansOnly,
                search: QueueEntryId(10),
                window_capped: false,
            }],
        },
    })
    .expect("encode q1");
    session.receive(&q1).expect("receive q1");
    assert_eq!(
        session.next_event(),
        Some(Event::Answered {
            request: RequestId(50),
            result: Ok(Answer::Done),
        })
    );
    assert!(session.next_event().is_none());
    let leave1 = decode_request(&session.next_outgoing().expect("leave 10")).expect("decode");
    assert_eq!(
        leave1.msg,
        ClientMsg::QueueLeave {
            entry: QueueEntryId(10)
        }
    );

    // Search 2's Reply::Queued arrives -> active queue becomes entry 20.
    let q2 = encode_message(&ServerMsg::Reply {
        seq: s2.seq,
        reply: Reply::Queued {
            entries: vec![QueueEntry {
                entry: QueueEntryId(20),
                ruleset: RulesetId("solo_mid".into()),
                for_ms: 0,
                position: 1,
                waiting: 1,
                overloaded: false,
                games_waiting: 0,
                audience: Audience::HumansOnly,
                search: QueueEntryId(20),
                window_capped: false,
            }],
        },
    })
    .expect("encode q2");
    session.receive(&q2).expect("receive q2");
    assert_eq!(
        session.next_event(),
        Some(Event::Answered {
            request: RequestId(52),
            result: Ok(Answer::Done),
        })
    );
    assert!(matches!(session.next_event(), Some(Event::Searching(_))));

    // Race 2: Stale QueueLeft for cancelled entry 10 arrives while Search 2 (entry 20) is active ->
    // MUST NOT emit SearchEnded!
    let stale_left = encode_message(&ServerMsg::Event(WireEvent::QueueLeft {
        entry: QueueEntryId(10),
        reason: QueueLeftReason::Cancelled,
        cooldown_ms: 0,
    }))
    .expect("encode stale left");
    session.receive(&stale_left).expect("receive stale left");
    assert!(session.next_event().is_none());

    // Cancelling Search 2 now properly sends QueueLeave(20).
    session
        .submit(RequestId(53), Command::CancelSearch)
        .expect("cancel 2");
    let leave2 = decode_request(&session.next_outgoing().expect("leave 20")).expect("decode");
    assert_eq!(
        leave2.msg,
        ClientMsg::QueueLeave {
            entry: QueueEntryId(20)
        }
    );
}

#[test]
fn unsolicited_queue_status_entries_are_ignored_and_cancel_is_bounded() {
    let mut session = open_and_login("wss://arena.example.org", FP);
    let queue = Queue {
        mode: Mode::SoloMid,
        is_ranked: false,
    };
    session
        .submit(
            RequestId(60),
            Command::Search {
                queue,
                allows_bots: false,
            },
        )
        .expect("submit search");
    let join = decode_request(&session.next_outgoing().expect("join")).expect("decode");

    let make_entry = |id: u32| QueueEntry {
        entry: QueueEntryId(id),
        ruleset: RulesetId("solo_mid".into()),
        for_ms: 1_000,
        position: 1,
        waiting: 1,
        overloaded: false,
        games_waiting: 0,
        audience: Audience::HumansOnly,
        search: QueueEntryId(id),
        window_capped: false,
    };

    let queued = encode_message(&ServerMsg::Reply {
        seq: join.seq,
        reply: Reply::Queued {
            entries: vec![make_entry(5)],
        },
    })
    .expect("encode queued");
    session.receive(&queued).expect("receive queued");
    while session.next_event().is_some() {}

    // Feed 500 unsolicited QueueStatus frames for entries never joined via Queued/Resume.
    for id in 1000..1500_u32 {
        let status = encode_message(&ServerMsg::Event(WireEvent::QueueStatus {
            entry: make_entry(id),
        }))
        .expect("encode unsolicited status");
        session.receive(&status).expect("ignore unsolicited status");
        assert!(
            session.next_event().is_none(),
            "unsolicited QueueStatus for {id} must not emit Searching"
        );
    }

    // Tracked entry 5 still emits QueueStatus updates cleanly.
    let tracked_status = encode_message(&ServerMsg::Event(WireEvent::QueueStatus {
        entry: make_entry(5),
    }))
    .expect("encode tracked status");
    session
        .receive(&tracked_status)
        .expect("accept tracked status");
    assert!(matches!(session.next_event(), Some(Event::Searching(_))));

    // CancelSearch must send ONLY one QueueLeave frame (for actually-joined entry 5).
    session
        .submit(RequestId(61), Command::CancelSearch)
        .expect("cancel search");
    let mut leaves = Vec::new();
    while let Some(raw) = session.next_outgoing() {
        leaves.push(decode_request(&raw).expect("decode leave").msg);
    }
    assert_eq!(
        leaves,
        vec![ClientMsg::QueueLeave {
            entry: QueueEntryId(5)
        }]
    );

    // LoggedIn.activities.queued is also strictly bounded to <= 16 tracked entries.
    let (mut resuming, _) = open_and_welcome("wss://arena.example.org", FP);
    resuming
        .submit(
            RequestId(63),
            Command::Resume(gemdota_radovid::encode_session_token(SessionToken(
                [0xbb; 32],
            ))),
        )
        .expect("submit resume");
    let resume_frame = decode_request(&resuming.next_outgoing().expect("resume")).expect("decode");
    let logged = encode_message(&ServerMsg::Reply {
        seq: resume_frame.seq,
        reply: Reply::LoggedIn {
            me: AccountInfo {
                id: AccountId(1),
                login: "alice".into(),
                nickname: "Alice".into(),
                kind: AccountKind::Human,
                admin: false,
                version: None,
                main_account: None,
            },
            session: SessionToken([0xbb; 32]),
            activities: Activities {
                queued: (1..=32_u32).map(make_entry).collect(),
                ..Activities::default()
            },
        },
    })
    .expect("encode resume with 32 queued entries");
    resuming.receive(&logged).expect("receive bounded resume");
    resuming
        .submit(RequestId(64), Command::CancelSearch)
        .expect("cancel bounded resume");
    let mut resume_leaves = 0usize;
    while let Some(raw) = resuming.next_outgoing() {
        assert!(matches!(
            decode_request(&raw).expect("decode").msg,
            ClientMsg::QueueLeave { .. }
        ));
        resume_leaves += 1;
    }
    assert_eq!(resume_leaves, 16);
}

#[test]
fn cooldown_decline_and_raw_avatar_bytes_roundtrip() {
    let mut session = open_and_login("wss://arena.example.org", FP);

    // Raw avatar bytes (non-PNG payload passes untouched without decoding).
    let raw = AvatarBytes::new(vec![0xde, 0xad, 0xbe, 0xef]).expect("valid bounds");
    assert_eq!(AvatarBytes::new(vec![0u8; MAX_AVATAR_BYTES + 1]), None);
    session
        .submit(RequestId(30), Command::SetAvatar(raw.clone()))
        .expect("submit avatar");
    let set_frame = decode_request(&session.next_outgoing().expect("set avatar")).expect("decode");
    assert_eq!(
        set_frame.msg,
        ClientMsg::SetAvatar {
            data: raw.as_bytes().to_vec()
        }
    );
    let avatar_reply = encode_message(&ServerMsg::Reply {
        seq: set_frame.seq,
        reply: Reply::Avatar {
            account: AccountId(1),
            avatar: Some(Avatar {
                version: WireAvatarVersion([0x33; 32]),
                data: raw.as_bytes().to_vec(),
            }),
        },
    })
    .expect("encode avatar reply");
    session.receive(&avatar_reply).expect("receive");
    assert_eq!(
        session.next_event(),
        Some(Event::Answered {
            request: RequestId(30),
            result: Ok(Answer::Done),
        })
    );

    // Fetch raw avatar delta.
    session
        .submit(
            RequestId(31),
            Command::Avatars(vec![AvatarQuery {
                player: PlayerId(1),
                cached: None,
            }]),
        )
        .expect("submit avatars");
    let get_frame = decode_request(&session.next_outgoing().expect("get avatars")).expect("decode");
    let deltas = encode_message(&ServerMsg::Reply {
        seq: get_frame.seq,
        reply: Reply::Avatars {
            changes: vec![AvatarChange {
                account: AccountId(1),
                avatar: Some(Avatar {
                    version: WireAvatarVersion([0x33; 32]),
                    data: vec![1, 2, 3, 4],
                }),
            }],
            answered: 1,
        },
    })
    .expect("encode deltas");
    session.receive(&deltas).expect("receive deltas");
    let Some(Event::Answered {
        request: RequestId(31),
        result: Ok(Answer::Avatars(list)),
    }) = session.next_event()
    else {
        panic!("expected Avatars answer");
    };
    assert_eq!(list.len(), 1);
    assert_eq!(
        list[0].avatar.as_ref().expect("bytes").bytes.as_bytes(),
        &[1, 2, 3, 4]
    );

    // ProposalFailed + QueueLeft with cooldown.
    let failed = encode_message(&ServerMsg::Event(WireEvent::ProposalFailed {
        proposal: ProposalId(4),
        back_in_queue: false,
    }))
    .expect("encode failed");
    session.receive(&failed).expect("receive failed");
    assert_eq!(
        session.next_event(),
        Some(Event::OfferFailed {
            offer: OfferId(4),
            still_searching: false,
        })
    );

    let left = encode_message(&ServerMsg::Event(WireEvent::QueueLeft {
        entry: QueueEntryId(1),
        reason: QueueLeftReason::Declined,
        cooldown_ms: 15_000,
    }))
    .expect("encode left");
    session.receive(&left).expect("receive left");
    assert_eq!(
        session.next_event(),
        Some(Event::SearchEnded {
            cooldown: Duration::from_secs(15),
        })
    );

    // Refused QueueCooldown carries retry_after.
    session
        .submit(
            RequestId(32),
            Command::Search {
                queue: Queue {
                    mode: Mode::SoloMid,
                    is_ranked: false,
                },
                allows_bots: false,
            },
        )
        .expect("submit search");
    let join = decode_request(&session.next_outgoing().expect("join")).expect("decode");
    let refused = encode_message(&ServerMsg::Refused {
        seq: join.seq,
        error: WireError::QueueCooldown {
            retry_after_ms: 12_000,
        },
    })
    .expect("encode refused");
    session.receive(&refused).expect("receive refused");
    assert_eq!(
        session.next_event(),
        Some(Event::Answered {
            request: RequestId(32),
            result: Err(Fault::with_retry_after(
                FaultKind::Throttled,
                Duration::from_secs(12)
            )),
        })
    );

    // Control URL rejects non-loopback ws://.
    assert_eq!(
        normalize_control_url("ws://remote.example.org:4460"),
        Err(Fault::new(FaultKind::BadAddress))
    );
}

#[cfg(feature = "fixture")]
#[test]
fn fixture_drives_accounts_and_two_player_matchmaking_via_desk() {
    use gemdota_coordinator::{Desk, DeskEvent, Target};
    use gemdota_radovid::fixture::{FixtureEndpoint, ServerAction, TestCoordinator};

    let mut server = TestCoordinator::new(FP);
    server.set_handoff_endpoints(vec![
        FixtureEndpoint {
            transport: GameTransport::Tcp,
            url: "tcp://127.0.0.1:7420".into(),
        },
        FixtureEndpoint {
            transport: GameTransport::Ws,
            url: "ws://127.0.0.1:7421".into(),
        },
    ]);
    server.set_seat_tickets(vec![[0x11; 32], [0x22; 32]]);

    let mut desk_a = Desk::new(vec![gemdota_radovid::connector(FP)]);
    let mut desk_b = Desk::new(vec![gemdota_radovid::connector(FP)]);
    let at = Duration::from_secs(1);

    let target_a = Target {
        kind: &DESCRIPTOR,
        address: "ws://127.0.0.1:4460".into(),
        login: Some("alice".into()),
        nickname: "Alice".into(),
    };
    let target_b = Target {
        kind: &DESCRIPTOR,
        address: "ws://127.0.0.1:4460".into(),
        login: Some("bob_two".into()),
        nickname: "BobTwo".into(),
    };

    desk_a.turn_to(at, target_a, None);
    desk_b.turn_to(at, target_b, None);
    // Unauthenticated account services stay Idle until the first command demands a dial.
    assert_eq!(desk_a.next_errand(), None);
    assert_eq!(desk_b.next_errand(), None);

    desk_a.ask(
        at,
        Command::Register {
            login: "alice".into(),
            password: Secret::new("password123".into()),
            nickname: "Alice".into(),
        },
    );
    desk_b.ask(
        at,
        Command::Register {
            login: "bob_two".into(),
            password: Secret::new("password456".into()),
            nickname: "BobTwo".into(),
        },
    );

    let link_a = match desk_a.next_errand().expect("dial a") {
        gemdota_coordinator::Errand::Dial { link, .. } => link,
        other => panic!("unexpected errand: {other:?}"),
    };
    let link_b = match desk_b.next_errand().expect("dial b") {
        gemdota_coordinator::Errand::Dial { link, .. } => link,
        other => panic!("unexpected errand: {other:?}"),
    };
    let conn_a = server.connect();
    let conn_b = server.connect();

    let pump = |server: &mut TestCoordinator,
                desk_a: &mut Desk,
                desk_b: &mut Desk,
                events_a: &mut Vec<DeskEvent>,
                events_b: &mut Vec<DeskEvent>| {
        loop {
            let mut moved = false;
            while let Some(frame) = desk_a.outgoing(link_a) {
                moved = true;
                for (dest, action) in server.handle_frame(conn_a, &frame) {
                    if let ServerAction::Send(bytes) = action {
                        if dest == conn_a {
                            desk_a.message(at, link_a, &bytes);
                        } else if dest == conn_b {
                            desk_b.message(at, link_b, &bytes);
                        }
                    }
                }
            }
            while let Some(frame) = desk_b.outgoing(link_b) {
                moved = true;
                for (dest, action) in server.handle_frame(conn_b, &frame) {
                    if let ServerAction::Send(bytes) = action {
                        if dest == conn_a {
                            desk_a.message(at, link_a, &bytes);
                        } else if dest == conn_b {
                            desk_b.message(at, link_b, &bytes);
                        }
                    }
                }
            }
            while let Some(ev) = desk_a.next_event() {
                events_a.push(ev);
                moved = true;
            }
            while let Some(ev) = desk_b.next_event() {
                events_b.push(ev);
                moved = true;
            }
            if !moved {
                break;
            }
        }
    };

    let mut events_a = Vec::new();
    let mut events_b = Vec::new();
    pump(
        &mut server,
        &mut desk_a,
        &mut desk_b,
        &mut events_a,
        &mut events_b,
    );
    assert!(
        events_a
            .iter()
            .any(|e| matches!(e.event, Event::Welcome { .. }))
    );
    assert!(
        events_b
            .iter()
            .any(|e| matches!(e.event, Event::Welcome { .. }))
    );
    assert!(
        events_a
            .iter()
            .any(|e| matches!(&e.event, Event::LoggedIn { me, .. } if me.nickname == "Alice"))
    );
    assert!(
        events_b
            .iter()
            .any(|e| matches!(&e.event, Event::LoggedIn { me, .. } if me.nickname == "BobTwo"))
    );

    let queue = Queue {
        mode: Mode::SoloMid,
        is_ranked: false,
    };
    desk_a.ask(
        at,
        Command::Search {
            queue,
            allows_bots: false,
        },
    );
    desk_b.ask(
        at,
        Command::Search {
            queue,
            allows_bots: false,
        },
    );
    pump(
        &mut server,
        &mut desk_a,
        &mut desk_b,
        &mut events_a,
        &mut events_b,
    );

    let offer_a = events_a
        .iter()
        .find_map(|e| match &e.event {
            Event::Offered(o) => Some(o.offer),
            _ => None,
        })
        .expect("offer for a");
    let offer_b = events_b
        .iter()
        .find_map(|e| match &e.event {
            Event::Offered(o) => Some(o.offer),
            _ => None,
        })
        .expect("offer for b");
    assert_eq!(offer_a, offer_b);

    desk_a.ask(
        at,
        Command::Answer {
            offer: offer_a,
            accepts: true,
        },
    );
    desk_b.ask(
        at,
        Command::Answer {
            offer: offer_b,
            accepts: true,
        },
    );
    pump(
        &mut server,
        &mut desk_a,
        &mut desk_b,
        &mut events_a,
        &mut events_b,
    );

    let assigned_a = events_a
        .iter()
        .find_map(|e| match &e.event {
            Event::Assigned(a) => Some(a.clone()),
            _ => None,
        })
        .expect("assigned a");
    let assigned_b = events_b
        .iter()
        .find_map(|e| match &e.event {
            Event::Assigned(a) => Some(a.clone()),
            _ => None,
        })
        .expect("assigned b");
    assert_eq!(assigned_a.key, Some(SeatKey([0x11; 32])));
    assert_eq!(assigned_b.key, Some(SeatKey([0x22; 32])));
    assert_eq!(assigned_a.address.endpoints().len(), 2);

    // Verify real radovid resume semantics in fixture: Resume populates activities.matches and
    // MyMatches returns the active handoff instead of Forbidden.
    let token_a = events_a
        .iter()
        .find_map(|e| match &e.event {
            Event::LoggedIn { session, .. } => Some(session.clone()),
            _ => None,
        })
        .expect("session token a");
    let mut resume_desk = Desk::new(vec![gemdota_radovid::connector(FP)]);
    resume_desk.turn_to(
        at,
        Target {
            kind: &DESCRIPTOR,
            address: "ws://127.0.0.1:4460".into(),
            login: Some("alice".into()),
            nickname: "Alice".into(),
        },
        Some(token_a),
    );
    let resume_link = match resume_desk.next_errand().expect("resume dial") {
        gemdota_coordinator::Errand::Dial { link, .. } => link,
        other => panic!("unexpected errand: {other:?}"),
    };
    let resume_conn = server.connect();
    let mut resumed_events = Vec::new();
    loop {
        let mut moved = false;
        while let Some(frame) = resume_desk.outgoing(resume_link) {
            moved = true;
            for (dest, action) in server.handle_frame(resume_conn, &frame) {
                if dest == resume_conn
                    && let ServerAction::Send(bytes) = action
                {
                    resume_desk.message(at, resume_link, &bytes);
                }
            }
        }
        while let Some(ev) = resume_desk.next_event() {
            resumed_events.push(ev.event);
            moved = true;
        }
        if !moved {
            break;
        }
    }
    assert!(
        resumed_events.iter().any(|ev| matches!(
            ev,
            Event::ActiveMatch(a) if a.key == Some(SeatKey([0x11; 32]))
        )),
        "resume must recover active match as Event::ActiveMatch via activities.matches -> MyMatches: {resumed_events:?}"
    );

    // Verify 10s unauthenticated auth deadline silently closes idle unauthenticated connections
    // (without Bye) while keeping authenticated connections open.
    let idle_conn = server.connect();
    assert!(server.advance(9_999).is_empty());
    let expired = server.advance(1);
    assert_eq!(
        expired,
        vec![(idle_conn, ServerAction::Close)],
        "unauthenticated connection must close silently at 10s deadline"
    );
}

#[test]
fn unsolicited_match_proposed_when_not_searching_is_dropped() {
    // 1. Logged-in session that never searched ignores unsolicited MatchProposed & ProposalUpdate.
    let mut session = open_and_login("ws://127.0.0.1:4460", FP);
    let unsolicited = encode_message(&ServerMsg::Event(WireEvent::MatchProposed {
        proposal: Proposal {
            proposal: ProposalId(77),
            entry: QueueEntryId(1),
            ruleset: RulesetId("solo_mid".into()),
            accept_by_ms: 30_000,
            accepted: 1,
            of: 2,
            audience: Audience::HumansOnly,
            search: QueueEntryId(1),
        },
    }))
    .expect("encode unsolicited proposal");
    session
        .receive(&unsolicited)
        .expect("unsolicited proposal dropped without fault");
    assert_eq!(session.next_event(), None);

    let unsolicited_update = encode_message(&ServerMsg::Event(WireEvent::ProposalUpdate {
        proposal: ProposalId(77),
        accepted: 2,
        of: 2,
    }))
    .expect("encode unsolicited proposal update");
    session
        .receive(&unsolicited_update)
        .expect("update for dropped proposal ignored");
    assert_eq!(session.next_event(), None);

    // 2. After CancelSearch, a late MatchProposed and late QueueStatus are both ignored cleanly.
    session
        .submit(
            RequestId(80),
            Command::Search {
                queue: Queue {
                    mode: Mode::SoloMid,
                    is_ranked: false,
                },
                allows_bots: false,
            },
        )
        .expect("submit search");
    let join = decode_request(&session.next_outgoing().expect("join")).expect("decode join");
    let queued = encode_message(&ServerMsg::Reply {
        seq: join.seq,
        reply: Reply::Queued {
            entries: vec![QueueEntry {
                entry: QueueEntryId(12),
                ruleset: RulesetId("solo_mid".into()),
                for_ms: 0,
                position: 1,
                waiting: 2,
                overloaded: false,
                games_waiting: 0,
                audience: Audience::HumansOnly,
                search: QueueEntryId(12),
                window_capped: false,
            }],
        },
    })
    .expect("encode queued");
    session.receive(&queued).expect("receive queued");
    while session.next_event().is_some() {}

    session
        .submit(RequestId(81), Command::CancelSearch)
        .expect("cancel search");
    let _ = session.next_outgoing().expect("queue leave");

    let late_status = encode_message(&ServerMsg::Event(WireEvent::QueueStatus {
        entry: QueueEntry {
            entry: QueueEntryId(12),
            ruleset: RulesetId("solo_mid".into()),
            for_ms: 1_000,
            position: 1,
            waiting: 2,
            overloaded: false,
            games_waiting: 0,
            audience: Audience::HumansOnly,
            search: QueueEntryId(12),
            window_capped: false,
        },
    }))
    .expect("encode late status");
    session.receive(&late_status).expect("late status ignored");
    assert_eq!(session.next_event(), None);

    session
        .receive(&unsolicited)
        .expect("late proposal after cancel dropped");
    assert_eq!(session.next_event(), None);

    // 3. After declining an active offer, a late ProposalUpdate for that offer is dropped cleanly.
    session
        .submit(
            RequestId(82),
            Command::Search {
                queue: Queue {
                    mode: Mode::SoloMid,
                    is_ranked: false,
                },
                allows_bots: false,
            },
        )
        .expect("submit second search");
    let _ = session.next_outgoing().expect("second join");
    session
        .receive(&unsolicited)
        .expect("active search receives proposal");
    assert!(matches!(session.next_event(), Some(Event::Offered(_))));

    session
        .submit(
            RequestId(83),
            Command::Answer {
                offer: OfferId(77),
                accepts: false,
            },
        )
        .expect("decline offer");
    let _ = session.next_outgoing().expect("decline wire frame");
    session
        .receive(&unsolicited_update)
        .expect("late update after decline dropped");
    assert_eq!(session.next_event(), None);

    // 4. Reply::LoggedIn with proposals but empty queued list drops the unsolicited proposal.
    let mut fresh = gemdota_radovid::connector(FP)
        .open("ws://127.0.0.1:4460", "Alice")
        .expect("open")
        .session;
    let hello = decode_request(&fresh.next_outgoing().expect("hello")).expect("decode hello");
    let welcome = encode_message(&ServerMsg::Reply {
        seq: hello.seq,
        reply: Reply::Welcome {
            proto: PROTO_VERSION,
            server: "Local".into(),
            rulesets: sample_rulesets(FP),
        },
    })
    .expect("encode welcome");
    fresh.receive(&welcome).expect("welcome");
    while fresh.next_event().is_some() {}

    fresh
        .submit(
            RequestId(90),
            Command::LogIn {
                login: "alice".into(),
                password: Secret::new("correct horse".into()),
            },
        )
        .expect("login");
    let login = decode_request(&fresh.next_outgoing().expect("login")).expect("decode login");
    let logged_in = encode_message(&ServerMsg::Reply {
        seq: login.seq,
        reply: Reply::LoggedIn {
            me: AccountInfo {
                id: AccountId(1),
                login: "alice".into(),
                nickname: "Alice".into(),
                kind: AccountKind::Human,
                admin: false,
                version: None,
                main_account: None,
            },
            session: SessionToken([0xab; 32]),
            activities: Activities {
                queued: Vec::new(),
                proposals: vec![Proposal {
                    proposal: ProposalId(99),
                    entry: QueueEntryId(1),
                    ruleset: RulesetId("solo_mid".into()),
                    accept_by_ms: 30_000,
                    accepted: 0,
                    of: 2,
                    audience: Audience::HumansOnly,
                    search: QueueEntryId(1),
                }],
                lobbies: Vec::new(),
                matches: Vec::new(),
                cooldown_ms: 5_000,
            },
        },
    })
    .expect("encode logged_in");
    fresh.receive(&logged_in).expect("receive logged_in");
    let mut events = Vec::new();
    while let Some(ev) = fresh.next_event() {
        events.push(ev);
    }
    assert!(
        !events.iter().any(|ev| matches!(ev, Event::Offered(_))),
        "unsolicited proposal in LoggedIn with empty queued list must be dropped: {events:?}"
    );
    assert!(
        events.iter().any(|ev| matches!(
            ev,
            Event::SearchEnded { cooldown } if *cooldown == Duration::from_secs(5)
        )),
        "cooldown must still surface when unsolicited proposal is dropped: {events:?}"
    );
}

#[test]
fn avatars_reply_rejects_excess_unsolicited_and_duplicate_changes() {
    let cases = [
        ("answered exceeds remaining count", vec![], 5u8),
        (
            "unsolicited account outside queried page",
            vec![AvatarChange {
                account: AccountId(99),
                avatar: None,
            }],
            1u8,
        ),
        (
            "duplicate account in same reply page",
            vec![
                AvatarChange {
                    account: AccountId(1),
                    avatar: None,
                },
                AvatarChange {
                    account: AccountId(1),
                    avatar: None,
                },
            ],
            2u8,
        ),
    ];
    for (label, changes, answered) in cases {
        let mut session = open_and_login("wss://arena.example.org", FP);
        session
            .submit(
                RequestId(70),
                Command::Avatars(vec![
                    AvatarQuery {
                        player: PlayerId(1),
                        cached: None,
                    },
                    AvatarQuery {
                        player: PlayerId(2),
                        cached: None,
                    },
                ]),
            )
            .expect("submit avatars");
        let req = decode_request(&session.next_outgoing().expect("avatars frame")).expect("decode");
        let reply = encode_message(&ServerMsg::Reply {
            seq: req.seq,
            reply: Reply::Avatars { changes, answered },
        })
        .expect("encode avatars reply");
        let err = session.receive(&reply).expect_err(label);
        assert_eq!(err.kind, FaultKind::ServiceFault, "{label}");
    }
}

#[test]
fn leaderboard_account_deduplication_and_fixture_roundtrip() {
    use gemdota_coordinator::Group;
    use gemdota_radovid::fixture::{SeedRating, ServerAction, TestCoordinator};
    let mut coord = TestCoordinator::new(FP);
    let alice = coord.seed_account("alice_ld", "Alice", "password123", AccountKind::Human);
    let bob = coord.seed_account("bob_ld", "BobPro", "password123", AccountKind::Human);
    let bot = coord.seed_account("bot_ld", "BotAlpha", "password123", AccountKind::Bot);
    let standing = |rating, deviation, games, wins, losses| SeedRating {
        rating,
        deviation,
        games,
        wins,
        losses,
    };
    coord.set_rating(alice, "all_pick_ranked", standing(1620.0, 58.0, 12, 7, 5));
    coord.set_rating(bob, "all_pick_ranked", standing(2050.0, 44.0, 40, 31, 9));
    coord.set_rating(bob, "solo_mid_ranked", standing(1910.0, 50.0, 18, 12, 6));
    coord.set_rating(bot, "all_pick_ranked", standing(2300.0, 35.0, 90, 75, 15));
    let bob_ver = coord.set_raw_avatar(bob, vec![1, 2, 3, 4]);
    coord.set_max_avatars_per_page(Some(1));

    let conn = coord.connect();
    let connector = RadovidConnector::new(FP);
    let mut session = connector
        .open("ws://127.0.0.1:4460", "Alice")
        .expect("open")
        .session;
    let pump = |session: &mut Box<dyn Coordinator>, coord: &mut TestCoordinator| {
        let mut events = Vec::new();
        while let Some(frame) = session.next_outgoing() {
            for (_, action) in coord.handle_frame(conn, &frame) {
                if let ServerAction::Send(bytes) = action {
                    session.receive(&bytes).expect("receive reply");
                }
            }
            while let Some(ev) = session.next_event() {
                events.push(ev);
            }
        }
        events
    };
    let _ = pump(&mut session, &mut coord);
    session
        .submit(
            RequestId(1),
            Command::LogIn {
                login: "alice_ld".into(),
                password: Secret::new("password123".into()),
            },
        )
        .expect("login");
    let _ = pump(&mut session, &mut coord);

    session
        .submit(
            RequestId(2),
            Command::Ladder {
                mode: Mode::AllPick,
                group: Group::Humans,
                prefix: "Bo".into(),
            },
        )
        .expect("ladder");
    let ladder_events = pump(&mut session, &mut coord);
    assert!(ladder_events.iter().any(|ev| matches!(
        ev,
        Event::Answered {
            request: RequestId(2),
            result: Ok(Answer::Ladder(page)),
        } if page.rows.len() == 1
            && page.rows[0].nickname == "BobPro"
            && page.rows[0].rank == 1
            && page.own.as_ref().is_some_and(|o| o.nickname == "Alice" && o.rank == 2)
    )));

    session
        .submit(RequestId(3), Command::Player(PlayerId(bob.0)))
        .expect("player");
    let player_events = pump(&mut session, &mut coord);
    assert!(player_events.iter().any(|ev| matches!(
        ev,
        Event::Answered {
            request: RequestId(3),
            result: Ok(Answer::Player(card)),
        } if card.nickname == "BobPro"
            && card.ratings.len() == 2
            && card.avatar.is_some_and(|v| v.0 == bob_ver.0)
    )));

    session
        .submit(
            RequestId(4),
            Command::Avatars(vec![
                AvatarQuery {
                    player: PlayerId(bob.0),
                    cached: None,
                },
                AvatarQuery {
                    player: PlayerId(alice.0),
                    cached: None,
                },
            ]),
        )
        .expect("avatars");
    let avatar_events = pump(&mut session, &mut coord);
    assert!(avatar_events.iter().any(|ev| matches!(
        ev,
        Event::Answered {
            request: RequestId(4),
            result: Ok(Answer::Avatars(deltas)),
        } if deltas.len() == 1 && deltas[0].player == PlayerId(bob.0)
    )));
    assert_eq!(coord.take_avatar_queries().len(), 2);
}

/// The rulesets of a service with every kind of them, in the order in which it lists them.
fn rulesets_with_hero_demo() -> Vec<RulesetInfo> {
    let of = |id: &str, place: usize, rated| RulesetInfo {
        id: RulesetId(id.into()),
        rated,
        ..sample_rulesets(FP).remove(place)
    };
    let (solo_mid, all_pick) = (0, 1);
    vec![
        RulesetInfo {
            lobby_default: true,
            ..of("full", all_pick, true)
        },
        of("solo_mid", solo_mid, true),
        RulesetInfo {
            info: vec![1],
            ..of("demo", solo_mid, false)
        },
        of("full_unranked", all_pick, false),
        of("solo_mid_unranked", solo_mid, false),
    ]
}

fn sent(session: &mut Box<dyn Coordinator>, request: u32, command: Command) -> ClientFrame {
    let submitted = session.submit(RequestId(request), command);
    submitted.expect("a command that can be sent");
    let frame = session.next_outgoing().expect("a frame for it");
    decode_request(&frame).expect("a sound frame")
}

#[test]
fn a_hero_demo_is_neither_searched_for_nor_opened_nor_listed_as_a_lobby() {
    let (session, _) = welcome_with("ws://127.0.0.1:4460", FP, rulesets_with_hero_demo());
    let mut session = log_in(session);
    let terms = |mode| LobbyTerms {
        name: "Friday".into(),
        mode,
        password: None,
        has_bots: true,
        has_cheats: false,
    };
    for (request, mode, expected) in [
        (2, Mode::SoloMid, "solo_mid_unranked"),
        (3, Mode::AllPick, "full"),
    ] {
        let frame = sent(&mut session, request, Command::CreateLobby(terms(mode)));
        let ClientMsg::LobbyCreate { ruleset, .. } = frame.msg else {
            panic!("no lobby is asked for: {frame:?}");
        };
        assert_eq!(ruleset.0, expected);
    }
    let search = String::new();
    let asked = sent(&mut session, 4, Command::Lobbies { search });
    let lobby = |id: u32, ruleset: &str| LobbySummary {
        id: WireLobbyId(id),
        name: ruleset.into(),
        ruleset: RulesetId(ruleset.into()),
        owner: AccountId(7),
        owner_nickname: "Aurora".into(),
        audience: Audience::Everyone,
        locked: false,
        members: 1,
        seats: 10,
        version: None,
    };
    let rulesets = ["demo", "full", "solo_mid_unranked"];
    let list = (1..).zip(rulesets).map(|(id, rules)| lobby(id, rules));
    let reply = Reply::Lobbies {
        list: list.collect(),
    };
    let seq = asked.seq;
    let answer = encode_message(&ServerMsg::Reply { seq, reply }).expect("encode the list");
    session.receive(&answer).expect("receive the list");
    let Some(Event::Answered {
        result: Ok(Answer::Lobbies(rows)),
        ..
    }) = session.next_event()
    else {
        panic!("the list is not answered");
    };
    let listed: Vec<_> = rows.iter().map(|row| (row.lobby.0, row.mode)).collect();
    assert_eq!(listed, [(2, Mode::AllPick), (3, Mode::SoloMid)]);

    let queue = Queue {
        mode: Mode::SoloMid,
        is_ranked: false,
    };
    let search = Command::Search {
        queue,
        allows_bots: true,
    };
    let frame = sent(&mut session, 5, search);
    let ClientMsg::QueueJoin { ruleset, .. } = frame.msg else {
        panic!("no queue is joined: {frame:?}");
    };
    assert_eq!(ruleset.0, "solo_mid_unranked");
}
