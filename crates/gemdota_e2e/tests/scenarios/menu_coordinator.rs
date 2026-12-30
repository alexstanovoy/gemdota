//! Coordinator integration end-to-end scenarios against the real stock Panorama Dashboard:
//! direct-connect parity, unavailable service honesty, multi-endpoint native vs web match
//! handoffs with seat keys, host-managed socket framing/reconnect, and account/avatar flows.
use super::menu_lifecycle::{click_panel, mount_stock_menu_and_hud};
use dotaoss_proto::{ClientMsg, FrameReader, HeroId, Role, SeatKey as WireSeatKey};
use gemdota_client::{
    Accounts, Client as PresentationClient, DashboardView, HostCommand, HostEvent,
    MenuCapabilities, Modifiers, PLAIN_SERVER, account_service_descriptor, plain_server,
};
use gemdota_coordinator::{
    Answer, Assignment, Command as CoordinatorCommand, Connector, Descriptor, Dial, Event,
    FaultKind, GameAddress, GameTransport, LinkEnd, LinkId, MatchId, Me, Mode, Offer, OfferId,
    PlayerId, Queue, Searching, SeatKey, Secret, Unavailable,
    fixture::{Reaction, ScriptHandle, Scripted},
};
use gemdota_engine::api::{Clock, Gesture, Input, Instant, Phase};
use gemdota_feed::Match;
use gemdota_present::Presenter;
use gemdota_testkit::{Expected, Manual, RawWire, Server, expect};
use gemdota_ui::Pointer;
use gemdota_web::WebClient;
use std::time::Duration;

const LEGACY_ACCOUNTS: &str = "gemdota accounts 1
service\tdotaoss\tLocal server\t127.0.0.1:7420
service\tradovid\tHome league\tplay.example.org:7070
profile\t0\tPlayer\t
profile\t1\tMidnight\tmidnight_01
active\t1
";

const LEGACY_SESSIONS: &str =
    "gemdota sessions 1\nradovid\tplay.example.org:7070\tmidnight_01\ttok_midnight\n";

fn midnight_me() -> Me {
    Me {
        player: PlayerId(1),
        login: "midnight_01".into(),
        nickname: "Midnight".into(),
    }
}

fn finish_scripted_resume(
    client: &mut PresentationClient,
    clock: &mut Clock<Manual>,
    handle: &ScriptHandle,
    link: LinkId,
) {
    handle.push_event(Event::Welcome {
        name: "League".into(),
        queues: vec![],
    });
    handle.push_event(Event::LoggedIn {
        me: midnight_me(),
        session: Secret::new("tok_midnight".into()),
    });
    let at = tick(clock, 1_000_000);
    client
        .on_coordinator_message(at, link, b"ready")
        .expect("complete scripted resume");
    drop(handle.take_recorded());
    drop(client.drain_host_commands());
}

static ACCOUNT_DESC: Descriptor = account_service_descriptor("radovid");

const ALL_DESCRIPTORS: [&Descriptor; 2] = [&PLAIN_SERVER, &ACCOUNT_DESC];

fn tick(clock: &mut Clock<Manual>, delta_nanos: u64) -> Instant {
    clock.port_mut().nanos += delta_nanos;
    clock.now().expect("manual clock")
}

fn step_frame(client: &mut PresentationClient, clock: &mut Clock<Manual>, delta_nanos: u64) {
    let at = tick(clock, delta_nanos);
    client.advance_frame(at).expect("advance frame");
    drop(client.build_draw_frame(at).expect("build draw frame"));
}

fn click_panel_path(
    client: &mut PresentationClient,
    clock: &mut Clock<Manual>,
    path: &[&str],
    settle_frames: usize,
) {
    for gesture in [Gesture::Move, Gesture::Down, Gesture::Up] {
        let ui = client.active_ui().expect("active ui");
        let mut node = ui.root();
        for segment in path {
            node = ui.resolve(node, segment).expect("resolve panel path");
        }
        let panel = ui.panel(node).expect("panel");
        expect(
            (path, gesture, panel.geometry.visible),
            Expected::contract("clicked panel is visible", (path, gesture, true)),
        );
        let bounds = panel.geometry.bounds();
        let phys = ui.viewport().physical(bounds);
        let px = [
            ((i64::from(phys[0].raw()) + i64::from(phys[2].raw()) / 2) / 64).max(0) as u32,
            ((i64::from(phys[1].raw()) + i64::from(phys[3].raw()) / 2) / 64).max(0) as u32,
        ];
        let at = tick(clock, 1_000_000);
        client
            .on_event(
                at,
                HostEvent::Pointer {
                    source: Pointer::Mouse,
                    gesture,
                    pixel: px,
                    shift: false,
                },
            )
            .expect("pointer click");
        step_frame(client, clock, 16_000_000);
    }
    for _ in 0..settle_frames {
        step_frame(client, clock, 16_000_000);
    }
}

fn panel_text(client: &PresentationClient, path: &[&str]) -> Vec<String> {
    let ui = client.active_ui().expect("active ui");
    let mut node = ui.root();
    for segment in path {
        node = ui.resolve(node, segment).expect("resolve panel path");
    }
    let itself = ui.panel(node).expect("panel");
    let within = ui.descendants(node).expect("descendants").iter();
    std::iter::once(itself)
        .chain(within)
        .filter(|row| row.geometry.visible)
        .filter_map(|row| row.text.as_deref().map(str::trim))
        .filter(|text| !text.is_empty())
        .map(str::to_owned)
        .collect()
}

fn type_into(client: &mut PresentationClient, clock: &mut Clock<Manual>, id: &str, text: &str) {
    click_panel_path(client, clock, &[id], 2);
    for _ in 0..24 {
        for down in [true, false] {
            let at = tick(clock, 1_000_000);
            client
                .on_event(
                    at,
                    HostEvent::Key {
                        code: "Backspace",
                        modifiers: Modifiers::default(),
                        down,
                        repeat: false,
                    },
                )
                .expect("backspace event");
        }
    }
    for ch in text.chars() {
        let (code, shift) = match ch {
            '0'..='9' => (format!("Digit{ch}"), false),
            ' ' => ("Space".to_owned(), false),
            '.' => ("Period".to_owned(), false),
            ':' => ("Semicolon".to_owned(), true),
            '_' => ("Minus".to_owned(), true),
            _ => (
                format!("Key{}", ch.to_ascii_uppercase()),
                ch.is_ascii_uppercase(),
            ),
        };
        let modifiers = Modifiers {
            shift,
            ..Modifiers::default()
        };
        for down in [true, false] {
            let at = tick(clock, 1_000_000);
            client
                .on_event(
                    at,
                    HostEvent::Key {
                        code: &code,
                        modifiers,
                        down,
                        repeat: false,
                    },
                )
                .expect("key event");
        }
    }
    step_frame(client, clock, 16_000_000);
}

fn decode_outgoing_hellos(client: &mut PresentationClient) -> Vec<(String, Option<WireSeatKey>)> {
    let mut out = Vec::new();
    let mut reader = FrameReader::new();
    while let Some(frame) = client.next_outgoing_frame().expect("outgoing frame") {
        // First outgoing frame is the 40-byte wire preamble; subsequent frames are length-prefixed postcard ClientMsg.
        if frame.starts_with(b"DOTAOSS1") {
            continue;
        }
        reader.push(&frame).expect("frame push");
        while let Some(msg) = reader
            .next_message::<ClientMsg>()
            .expect("decode ClientMsg")
        {
            if let ClientMsg::Hello { name, key, .. } = msg {
                out.push((name, key));
            }
        }
    }
    out
}

fn make_client(
    connectors: Vec<Box<dyn Connector>>,
    caps: MenuCapabilities,
    doc_base: u32,
) -> (PresentationClient, Clock<Manual>) {
    let mut clock = Clock::new(Manual {
        nanos: 1_000_000_000,
    });
    let t0 = clock.now().expect("t0");
    let mut client =
        PresentationClient::with_coordinators(Match::network(), t0, [1280, 720], connectors);
    mount_stock_menu_and_hud(&mut client, caps, doc_base);
    step_frame(&mut client, &mut clock, 16_000_000);
    drop(client.drain_host_commands());
    (client, clock)
}

#[test]
fn direct_search_and_cancel_go_through_direct_coordinator() {
    let (mut client, mut clock) =
        make_client(vec![plain_server()], MenuCapabilities::default(), 7100);
    click_panel(&mut client, &mut clock, "QueueAction1");
    step_frame(&mut client, &mut clock, 16_000_000);

    let cmds: Vec<HostCommand> = client
        .drain_host_commands()
        .into_iter()
        .filter(|cmd| !matches!(cmd, HostCommand::SetCursor(_)))
        .collect();
    expect(
        (
            cmds,
            client.phase(),
            client.is_menu_searching(),
            client.held_seat().is_some(),
        ),
        Expected::contract(
            "Direct search immediately connects without Dial or HeldSeat",
            (
                vec![HostCommand::Connect {
                    address: "127.0.0.1:7420".into(),
                    name: "Player".into(),
                    role: Role::Player,
                }],
                Phase::Connecting,
                true,
                false,
            ),
        ),
    );

    click_panel(&mut client, &mut clock, "QueueAction1");
    step_frame(&mut client, &mut clock, 16_000_000);
    let cancel_cmds: Vec<HostCommand> = client
        .drain_host_commands()
        .into_iter()
        .filter(|cmd| !matches!(cmd, HostCommand::SetCursor(_)))
        .collect();
    expect(
        (cancel_cmds, client.phase(), client.is_menu_searching()),
        Expected::contract(
            "Canceling Direct search emits Disconnect and returns Offline",
            (vec![HostCommand::Disconnect], Phase::Offline, false),
        ),
    );
}

#[test]
fn unavailable_service_reports_honest_notice_and_preserves_legacy_accounts() {
    let connectors: Vec<Box<dyn Connector>> =
        vec![plain_server(), Box::new(Unavailable(&ACCOUNT_DESC))];
    let (mut client, mut clock) = make_client(connectors, MenuCapabilities::default(), 7120);

    let restored = client.restore_accounts(LEGACY_ACCOUNTS);
    let roundtrip = client.accounts().to_text();
    let unknown_rejected = client.restore_accounts(&LEGACY_ACCOUNTS.replace("radovid", "unknown"));
    expect(
        (restored, roundtrip.as_str(), unknown_rejected),
        Expected::contract(
            "Legacy account file round-trips verbatim while unknown service kinds fail closed",
            (true, LEGACY_ACCOUNTS, false),
        ),
    );

    step_frame(&mut client, &mut clock, 16_000_000);
    drop(client.drain_host_commands());
    click_panel(&mut client, &mut clock, "QueueAction0");
    step_frame(&mut client, &mut clock, 16_000_000);

    let connects: Vec<HostCommand> = client
        .drain_host_commands()
        .into_iter()
        .filter(|cmd| matches!(cmd, HostCommand::Connect { .. }))
        .collect();
    let notice = client.menu_status_message().map(str::to_owned);
    expect(
        (
            connects,
            client.phase(),
            client.is_menu_searching(),
            notice
                .as_deref()
                .is_some_and(|line| line.starts_with("This build cannot reach services")),
        ),
        Expected::contract(
            "Unavailable coordinator never dials game server and surfaces honest notice",
            (vec![], Phase::Offline, false, true),
        ),
    );

    // WebClient also loads legacy account files cleanly and rejects unknown service types.
    let mut web = WebClient::open_menu(0).expect("open WebClient");
    expect(
        (
            web.restore_accounts(LEGACY_ACCOUNTS),
            web.restore_accounts(&LEGACY_ACCOUNTS.replace("radovid", "unknown")),
        ),
        Expected::contract(
            "WebClient matches native account restoration contract",
            (true, false),
        ),
    );
}

fn dual_endpoint_assignment() -> Assignment {
    let address = GameAddress::told_endpoints(
        [
            (GameTransport::TlsTcp, "tls://game.example.org:20003"),
            (GameTransport::Wss, "wss://game.example.org:20004/m42"),
        ],
        false,
    )
    .expect("valid dual-endpoint handoff");
    Assignment {
        match_id: Some(MatchId(42)),
        address,
        nickname: "Midnight".into(),
        key: Some(SeatKey([0x5a; 32])),
    }
}

#[test]
fn scripted_coordinator_selects_native_vs_web_endpoints_and_rejoins_with_seat_key() {
    let dial = Dial {
        url: "wss://play.example.org:7070/control".into(),
        max_message_bytes: 4 * 1024 * 1024,
    };

    // 1. Native host prefers TlsTcp over Wss and sends the SeatKey in Hello.
    let (scripted_native, handle_native) = Scripted::new(&ACCOUNT_DESC);
    let scripted_native = scripted_native.with_dial(dial.clone());
    let (mut native_client, mut native_clock) = make_client(
        vec![plain_server(), Box::new(scripted_native)],
        MenuCapabilities::default(),
        7140,
    );
    expect(
        native_client.restore_sessions(LEGACY_SESSIONS),
        Expected::contract("restore session for native scripted test", true),
    );
    expect(
        native_client.restore_accounts(LEGACY_ACCOUNTS),
        Expected::contract("restore accounts for native scripted test", true),
    );
    step_frame(&mut native_client, &mut native_clock, 16_000_000);
    let dial_cmds: Vec<HostCommand> = native_client
        .drain_host_commands()
        .into_iter()
        .filter(|cmd| matches!(cmd, HostCommand::Dial { .. }))
        .collect();
    expect(
        dial_cmds.len(),
        Expected::contract(
            "turning to socket-backed coordinator with a saved session emits Dial",
            1,
        ),
    );
    let native_link = dial_links(&dial_cmds)[0];
    finish_scripted_resume(
        &mut native_client,
        &mut native_clock,
        &handle_native,
        native_link,
    );

    click_panel(&mut native_client, &mut native_clock, "QueueAction3");
    step_frame(&mut native_client, &mut native_clock, 16_000_000);
    let recorded = handle_native.take_recorded();
    expect(
        (
            recorded.len(),
            recorded.first().map(|r| r.command.clone()),
            native_client.phase(),
            native_client.is_menu_searching(),
        ),
        Expected::contract(
            "All Pick Ranked submits Search and stays Offline while queued",
            (
                1,
                Some(CoordinatorCommand::Search {
                    queue: Queue {
                        mode: Mode::AllPick,
                        is_ranked: true,
                    },
                    allows_bots: true,
                }),
                Phase::Offline,
                true,
            ),
        ),
    );

    handle_native.push_event(Event::Searching(Searching {
        queue: Queue {
            mode: Mode::AllPick,
            is_ranked: true,
        },
        waited: Duration::from_secs(3),
        position: 2,
        waiting: 8,
        is_overloaded: false,
    }));
    handle_native.push_event(Event::Offered(Offer {
        offer: OfferId(11),
        queue: Queue {
            mode: Mode::AllPick,
            is_ranked: true,
        },
        answer_within: Duration::from_secs(30),
        accepted: 9,
        of: 10,
    }));
    step_frame(&mut native_client, &mut native_clock, 16_000_000);
    expect(
        (native_client.phase(), native_client.is_menu_searching()),
        Expected::contract(
            "queue updates and offers keep client searching",
            (Phase::Offline, true),
        ),
    );

    handle_native.push_event(Event::Assigned(dual_endpoint_assignment()));
    step_frame(&mut native_client, &mut native_clock, 16_000_000);
    let native_cmds = native_client.drain_host_commands();
    let native_connect = native_cmds.iter().find_map(|cmd| match cmd {
        HostCommand::Connect {
            address,
            name,
            role,
        } => Some((address.clone(), name.clone(), *role)),
        _ => None,
    });
    let native_seat = native_cmds.iter().find_map(|cmd| match cmd {
        HostCommand::KeepSeat(Some(seat)) => Some((seat.address().to_owned(), seat.key())),
        _ => None,
    });
    let native_hellos = decode_outgoing_hellos(&mut native_client);
    expect(
        (
            native_connect,
            native_seat,
            native_client.phase(),
            native_hellos,
        ),
        Expected::contract(
            "native selects TlsTcp, persists HeldSeat, and sends rejoin SeatKey",
            (
                Some((
                    "tls://game.example.org:20003".into(),
                    "Midnight".into(),
                    Role::Player,
                )),
                Some((
                    "tls://game.example.org:20003".into(),
                    WireSeatKey([0x5a; 32]),
                )),
                Phase::Connecting,
                vec![("Midnight".into(), Some(WireSeatKey([0x5a; 32])))],
            ),
        ),
    );

    // 2. Web host selects Wss from the exact same multi-endpoint assignment.
    let (scripted_web, handle_web) = Scripted::new(&ACCOUNT_DESC);
    let (mut web_client, mut web_clock) = make_client(
        vec![plain_server(), Box::new(scripted_web)],
        MenuCapabilities::web(),
        7160,
    );
    expect(
        web_client.restore_sessions(LEGACY_SESSIONS),
        Expected::contract("restore session for web scripted test", true),
    );
    expect(
        web_client.restore_accounts(LEGACY_ACCOUNTS),
        Expected::contract("restore accounts for web scripted test", true),
    );
    step_frame(&mut web_client, &mut web_clock, 16_000_000);
    drop(web_client.drain_host_commands());

    handle_web.push_event(Event::Assigned(dual_endpoint_assignment()));
    step_frame(&mut web_client, &mut web_clock, 16_000_000);
    let web_connect = web_client
        .drain_host_commands()
        .into_iter()
        .find_map(|cmd| match cmd {
            HostCommand::Connect { address, .. } => Some(address),
            _ => None,
        });
    expect(
        (web_connect, web_client.phase()),
        Expected::contract(
            "web selects Wss from multi-endpoint handoff",
            (
                Some("wss://game.example.org:20004/m42".into()),
                Phase::Connecting,
            ),
        ),
    );

    // 3. Web host rejects a native-only TlsTcp handoff cleanly without dialing.
    let (scripted_only_tls, handle_only_tls) = Scripted::new(&ACCOUNT_DESC);
    let (mut web_reject, mut web_reject_clock) = make_client(
        vec![plain_server(), Box::new(scripted_only_tls)],
        MenuCapabilities::web(),
        7180,
    );
    expect(
        web_reject.restore_sessions(LEGACY_SESSIONS),
        Expected::contract("restore session for native-only handoff test", true),
    );
    expect(
        web_reject.restore_accounts(LEGACY_ACCOUNTS),
        Expected::contract("restore accounts for native-only handoff test", true),
    );
    step_frame(&mut web_reject, &mut web_reject_clock, 16_000_000);
    drop(web_reject.drain_host_commands());

    let tls_only = Assignment {
        match_id: Some(MatchId(99)),
        address: GameAddress::told_endpoints(
            [(GameTransport::TlsTcp, "tls://game.example.org:20003")],
            false,
        )
        .expect("tls-only"),
        nickname: "Midnight".into(),
        key: Some(SeatKey([0x11; 32])),
    };
    handle_only_tls.push_event(Event::Assigned(tls_only));
    step_frame(&mut web_reject, &mut web_reject_clock, 16_000_000);
    let rejected_connects: Vec<HostCommand> = web_reject
        .drain_host_commands()
        .into_iter()
        .filter(|cmd| matches!(cmd, HostCommand::Connect { .. }))
        .collect();
    expect(
        (
            rejected_connects,
            web_reject.phase(),
            web_reject.menu_status_message().map(str::to_owned),
        ),
        Expected::contract(
            "web refuses unsupported TlsTcp-only assignment with a specific transport notice",
            (
                vec![],
                Phase::Offline,
                Some(
                    "This build cannot connect to any transport offered by the match server."
                        .to_owned(),
                ),
            ),
        ),
    );
}

#[test]
fn presenter_forwards_coordinator_socket_frames_cancel_and_reconnect_errands() {
    let dial = Dial {
        url: "wss://play.example.org:7070/control".into(),
        max_message_bytes: 1024 * 1024,
    };
    let (scripted, handle) = Scripted::new(&ACCOUNT_DESC);
    let scripted = scripted.with_dial(dial.clone());
    let mut clock = Clock::new(Manual {
        nanos: 1_000_000_000,
    });
    let t0 = clock.now().expect("t0");
    let mut presenter = Presenter::with_coordinators(
        Match::network(),
        t0,
        [1280, 720],
        vec![plain_server(), Box::new(scripted)],
    );
    mount_stock_menu_and_hud(presenter.client_mut(), MenuCapabilities::default(), 7200);
    expect(
        presenter.restore_sessions(LEGACY_SESSIONS),
        Expected::contract("presenter restores sessions", true),
    );
    expect(
        presenter.restore_accounts(LEGACY_ACCOUNTS),
        Expected::contract("presenter restores accounts", true),
    );
    let t1 = tick(&mut clock, 16_000_000);
    presenter.client_mut().advance_frame(t1).expect("advance");

    let first_link = presenter
        .drain_host_commands()
        .into_iter()
        .find_map(|cmd| match cmd {
            HostCommand::Dial { link, dial: got } if got == dial => Some(link),
            _ => None,
        })
        .expect("initial Dial");

    handle.push_outgoing(b"client-hello".to_vec());
    let outgoing = presenter.next_coordinator_outgoing(first_link);
    handle.push_event(Event::Welcome {
        name: "League".into(),
        queues: vec![],
    });
    handle.push_event(Event::LoggedIn {
        me: midnight_me(),
        session: Secret::new("tok_midnight".into()),
    });
    let t2 = tick(&mut clock, 16_000_000);
    presenter
        .on_coordinator_message(t2, first_link, b"server-welcome")
        .expect("incoming frame");
    expect(
        (outgoing, handle.take_received_frames()),
        Expected::contract(
            "Presenter forwards outgoing and incoming binary frames through Desk",
            (
                Some(b"client-hello".to_vec()),
                vec![b"server-welcome".to_vec()],
            ),
        ),
    );
    drop(handle.take_recorded());

    // Search then cancel before match assignment sends CancelSearch without spurious Disconnect.
    click_panel(presenter.client_mut(), &mut clock, "QueueAction0");
    let t3 = tick(&mut clock, 16_000_000);
    presenter.client_mut().advance_frame(t3).expect("advance");
    click_panel(presenter.client_mut(), &mut clock, "QueueAction0");
    let t4 = tick(&mut clock, 16_000_000);
    presenter.client_mut().advance_frame(t4).expect("advance");
    let cmds_recorded: Vec<CoordinatorCommand> = handle
        .take_recorded()
        .into_iter()
        .map(|rec| rec.command)
        .collect();
    let disconnects: Vec<HostCommand> = presenter
        .drain_host_commands()
        .into_iter()
        .filter(|cmd| matches!(cmd, HostCommand::Disconnect))
        .collect();
    expect(
        (
            cmds_recorded.len(),
            cmds_recorded.last().cloned(),
            disconnects,
        ),
        Expected::contract(
            "Search then Cancel submits CancelSearch and emits no game Disconnect while Offline",
            (2, Some(CoordinatorCommand::CancelSearch), vec![]),
        ),
    );

    // Transient close schedules a reconnect with a fresh LinkId.
    let t5 = tick(&mut clock, 16_000_000);
    presenter
        .on_coordinator_closed(t5, first_link, LinkEnd::Closed)
        .expect("closed");
    let t6 = tick(&mut clock, 2_000_000_000);
    presenter
        .client_mut()
        .advance_frame(t6)
        .expect("advance reconnect");
    let second_link = presenter
        .drain_host_commands()
        .into_iter()
        .find_map(|cmd| match cmd {
            HostCommand::Dial { link, .. } => Some(link),
            _ => None,
        });
    expect(
        second_link.is_some_and(|link| link != first_link),
        Expected::contract("reconnect allocates a fresh LinkId", true),
    );
}

#[test]
fn scripted_coordinator_records_account_commands_and_honors_service_rules() {
    let (scripted, handle) = Scripted::new(&ACCOUNT_DESC);
    let (mut client, mut clock) = make_client(
        vec![plain_server(), Box::new(scripted)],
        MenuCapabilities::default(),
        7220,
    );
    expect(
        client.restore_accounts(LEGACY_ACCOUNTS),
        Expected::contract("restore accounts", true),
    );
    expect(
        Accounts::from_text(&client.accounts().to_text(), &ALL_DESCRIPTORS).as_ref()
            == Some(client.accounts()),
        Expected::contract(
            "Accounts::from_text round-trips with registered descriptors",
            true,
        ),
    );

    step_frame(&mut client, &mut clock, 16_000_000);
    click_panel_path(&mut client, &mut clock, &["FriendlistBottom"], 30);
    click_panel_path(&mut client, &mut clock, &["AccountsTab"], 5);
    click_panel_path(&mut client, &mut clock, &["Profile1", "Edit"], 5);

    // A password that fails Descriptor::account.password.admits is rejected locally without touching
    // the coordinator.
    type_into(&mut client, &mut clock, "PasswordEntry", "short");
    click_panel_path(&mut client, &mut clock, &["EnterAccount"], 2);
    expect(
        (
            handle.take_recorded().len(),
            panel_text(&client, &["ProfileProblem"]),
        ),
        Expected::contract(
            "too-short password is rejected locally before coordinator submission",
            (0, vec!["A password has 8 to 128 bytes.".to_owned()]),
        ),
    );

    type_into(&mut client, &mut clock, "PasswordEntry", "correct horse");
    handle.queue_reply(Err(FaultKind::Unavailable.into()));
    click_panel_path(&mut client, &mut clock, &["EnterAccount"], 2);

    let recorded = handle.take_recorded();
    let logged_secret = recorded
        .first()
        .is_some_and(|rec| format!("{:?}", rec.command).contains("horse"));
    let got_login = recorded.first().is_some_and(|rec| {
        matches!(
            &rec.command,
            CoordinatorCommand::LogIn { login, password }
                if login == "midnight_01" && password.expose() == "correct horse"
        )
    });
    expect(
        (
            recorded.len(),
            got_login,
            logged_secret,
            panel_text(&client, &["AccountsNotice"]),
        ),
        Expected::contract(
            "account form submits Command::LogIn with redacted Debug and surfaces unreachable reply",
            (
                1,
                true,
                false,
                vec![
                    "This build cannot reach services of this type yet. The service was told nothing."
                        .to_owned(),
                ],
            ),
        ),
    );
}

fn league_client(
    doc: u32,
    caps: MenuCapabilities,
) -> (PresentationClient, Clock<Manual>, ScriptHandle, LinkId) {
    let (scripted, handle) = Scripted::new(&ACCOUNT_DESC);
    let scripted = scripted.with_dial(Dial {
        url: "wss://play.example.org:7070/control".into(),
        max_message_bytes: 4096,
    });
    let (mut client, mut clock) = make_client(vec![plain_server(), Box::new(scripted)], caps, doc);
    expect(
        client.restore_sessions(LEGACY_SESSIONS),
        Expected::contract("restore legacy session for league client", true),
    );
    expect(
        client.restore_accounts(LEGACY_ACCOUNTS),
        Expected::contract("restore legacy accounts for league client", true),
    );
    step_frame(&mut client, &mut clock, 16_000_000);
    let link = dial_links(&client.drain_host_commands())[0];
    finish_scripted_resume(&mut client, &mut clock, &handle, link);
    (client, clock, handle, link)
}

fn dial_links(cmds: &[HostCommand]) -> Vec<LinkId> {
    cmds.iter()
        .filter_map(|cmd| match cmd {
            HostCommand::Dial { link, .. } => Some(*link),
            _ => None,
        })
        .collect()
}

fn connect_addresses(cmds: &[HostCommand]) -> Vec<String> {
    cmds.iter()
        .filter_map(|cmd| match cmd {
            HostCommand::Connect { address, .. } => Some(address.clone()),
            _ => None,
        })
        .collect()
}

/// Mirrors `gemdota_native::link::ServerLink::connect` when a host receives `HostCommand::Connect`.
fn simulate_host_connect(client: &mut PresentationClient, at: Instant) {
    if client.phase() != Phase::Connecting {
        if client.phase() != Phase::Offline {
            client.reset_network(at);
        }
        client
            .input(
                at,
                Input::Connect {
                    name: "Midnight".into(),
                    role: Role::Player,
                },
            )
            .expect("host connect fallback greeting");
    }
}

#[test]
fn renaming_the_active_profile_keeps_the_logged_in_connection() {
    let (mut client, mut clock, handle, _link) = league_client(7300, MenuCapabilities::default());
    click_panel_path(&mut client, &mut clock, &["FriendlistBottom"], 30);
    click_panel_path(&mut client, &mut clock, &["AccountsTab"], 5);
    click_panel_path(&mut client, &mut clock, &["Profile1", "Edit"], 5);
    type_into(&mut client, &mut clock, "NicknameEntry", "June");
    drop(client.drain_host_commands());
    click_panel_path(&mut client, &mut clock, &["SaveProfile"], 5);
    let socket_cmds: Vec<HostCommand> = client
        .drain_host_commands()
        .into_iter()
        .filter(|cmd| matches!(cmd, HostCommand::HangUp(_) | HostCommand::Dial { .. }))
        .collect();
    let told: Vec<CoordinatorCommand> = handle
        .take_recorded()
        .into_iter()
        .map(|rec| rec.command)
        .collect();
    expect(
        (socket_cmds, handle.open_count(), told),
        Expected::contract(
            "renaming the active profile updates in place and sends ChangeNickname on the live session",
            (
                vec![],
                1,
                vec![CoordinatorCommand::ChangeNickname("June".into())],
            ),
        ),
    );
}

#[test]
fn an_assignment_during_a_demo_under_the_dashboard_joins_with_the_seat_key() {
    let (mut client, mut clock, handle, link) = league_client(7320, MenuCapabilities::default());
    let at = tick(&mut clock, 16_000_000);
    client
        .launch_demo(at, HeroId::SHADOW_FIEND)
        .expect("launch demo");
    step_frame(&mut client, &mut clock, 16_000_000);
    let at = tick(&mut clock, 16_000_000);
    client.open_dashboard_over_match(at);
    drop(client.drain_host_commands());
    handle.push_event(Event::Assigned(dual_endpoint_assignment()));
    let at = tick(&mut clock, 16_000_000);
    client
        .on_coordinator_message(at, link, b"x")
        .expect("message");
    let asked = connect_addresses(&client.drain_host_commands());
    simulate_host_connect(&mut client, at);
    let hellos = decode_outgoing_hellos(&mut client);
    expect(
        (asked, client.is_dashboard_over_match(), hellos),
        Expected::contract(
            "match assignment during Hero Demo closes overlay and greets with the seat key",
            (
                vec!["tls://game.example.org:20003".to_owned()],
                false,
                vec![("Midnight".to_owned(), Some(WireSeatKey([0x5a; 32])))],
            ),
        ),
    );
}

#[test]
fn a_cancel_that_lost_the_race_joins_with_the_seat_key_or_not_at_all() {
    let (mut client, mut clock, handle, _link) = league_client(7340, MenuCapabilities::default());
    handle.queue_reply(Ok(Answer::Done));
    click_panel(&mut client, &mut clock, "QueueAction3");
    drop(client.drain_host_commands());
    handle.queue_reaction(Reaction::Answer {
        result: Ok(Answer::Done),
        events: vec![Event::Assigned(dual_endpoint_assignment())],
    });
    click_panel(&mut client, &mut clock, "QueueAction3");
    let asked = connect_addresses(&client.drain_host_commands());
    let at = tick(&mut clock, 1_000_000);
    if !asked.is_empty() {
        simulate_host_connect(&mut client, at);
    }
    let hellos = decode_outgoing_hellos(&mut client);
    let all_keyed = !hellos.is_empty() && hellos.iter().all(|(_, key)| key.is_some());
    expect(
        (asked, all_keyed),
        Expected::contract(
            "cancel losing race to match assignment connects with the seat key",
            (vec!["tls://game.example.org:20003".to_owned()], true),
        ),
    );
}

#[test]
fn joining_another_server_leaves_the_queue() {
    // 1. Join local server cancels the coordinator search.
    let caps = MenuCapabilities {
        local_server_address: Some("127.0.0.1:7999".to_owned()),
        ..MenuCapabilities::default()
    };
    let (mut client, mut clock, handle, _link) = league_client(7360, caps);
    handle.queue_reply(Ok(Answer::Done));
    click_panel(&mut client, &mut clock, "QueueAction3");
    client.set_dashboard_view(DashboardView::Lobbies);
    for _ in 0..30 {
        step_frame(&mut client, &mut clock, 16_000_000);
    }
    click_panel_path(&mut client, &mut clock, &["DirectConnectButton"], 10);
    click_panel_path(
        &mut client,
        &mut clock,
        &["DirectConnect", "JoinLocalServer"],
        5,
    );
    let joined = connect_addresses(&client.drain_host_commands());
    let told: Vec<CoordinatorCommand> = handle
        .take_recorded()
        .into_iter()
        .map(|rec| rec.command)
        .collect();
    expect(
        (
            joined,
            client.is_menu_searching(),
            told.contains(&CoordinatorCommand::CancelSearch),
        ),
        Expected::contract(
            "joining local server clears searching and submits CancelSearch",
            (vec!["127.0.0.1:7999".to_owned()], false, true),
        ),
    );

    // 2. Direct connect by typed address cancels the coordinator search.
    let (mut client2, mut clock2, handle2, _link2) =
        league_client(7364, MenuCapabilities::default());
    handle2.queue_reply(Ok(Answer::Done));
    click_panel(&mut client2, &mut clock2, "QueueAction3");
    client2.set_dashboard_view(DashboardView::Lobbies);
    for _ in 0..30 {
        step_frame(&mut client2, &mut clock2, 16_000_000);
    }
    click_panel_path(&mut client2, &mut clock2, &["DirectConnectButton"], 10);
    type_into(&mut client2, &mut clock2, "ServerAddress", "127.0.0.1:7888");
    click_panel_path(
        &mut client2,
        &mut clock2,
        &["DirectConnect", "JoinServer"],
        5,
    );
    let joined_direct = connect_addresses(&client2.drain_host_commands());
    let told_direct: Vec<CoordinatorCommand> = handle2
        .take_recorded()
        .into_iter()
        .map(|rec| rec.command)
        .collect();
    expect(
        (
            joined_direct,
            client2.is_menu_searching(),
            told_direct.contains(&CoordinatorCommand::CancelSearch),
        ),
        Expected::contract(
            "direct connect clears searching and submits CancelSearch",
            (vec!["127.0.0.1:7888".to_owned()], false, true),
        ),
    );

    // 3. Opening Create Lobby while searching cancels the coordinator search.
    let (mut client3, mut clock3, handle3, _link3) =
        league_client(7368, MenuCapabilities::default());
    handle3.queue_reply(Ok(Answer::Done));
    click_panel(&mut client3, &mut clock3, "QueueAction3");
    client3.set_dashboard_view(DashboardView::Lobbies);
    for _ in 0..30 {
        step_frame(&mut client3, &mut clock3, 16_000_000);
    }
    click_panel_path(&mut client3, &mut clock3, &["CreateLobbyButton"], 5);
    let told_lobby: Vec<CoordinatorCommand> = handle3
        .take_recorded()
        .into_iter()
        .map(|rec| rec.command)
        .collect();
    expect(
        (
            client3.is_menu_searching(),
            told_lobby.contains(&CoordinatorCommand::CancelSearch),
        ),
        Expected::contract(
            "creating a lobby clears searching and submits CancelSearch",
            (false, true),
        ),
    );
}

#[test]
fn a_stopped_service_is_dialed_again_when_the_player_asks() {
    let (mut client, mut clock, _handle, link) = league_client(7380, MenuCapabilities::default());
    let at = tick(&mut clock, 1_000_000);
    client
        .on_coordinator_closed(at, link, LinkEnd::NotThisService)
        .expect("closed");
    step_frame(&mut client, &mut clock, 600_000_000_000);
    drop(client.drain_host_commands());
    click_panel(&mut client, &mut clock, "QueueAction3");
    step_frame(&mut client, &mut clock, 16_000_000);
    let redials = dial_links(&client.drain_host_commands());
    expect(
        !redials.is_empty(),
        Expected::contract("stopped service is redialed when player asks again", true),
    );
}

#[test]
fn a_dropped_queue_is_not_shown_as_searching_for_ever() {
    // 1. Transient socket close ends the search with a clear notice instead of hanging forever.
    let (mut client, mut clock, handle, link) = league_client(7400, MenuCapabilities::default());
    handle.queue_reply(Ok(Answer::Done));
    click_panel(&mut client, &mut clock, "QueueAction3");
    let at = tick(&mut clock, 1_000_000);
    client
        .on_coordinator_closed(at, link, LinkEnd::Closed)
        .expect("closed");
    step_frame(&mut client, &mut clock, 5_000_000_000);
    let again = dial_links(&client.drain_host_commands());
    handle.push_event(Event::Welcome {
        name: "League".into(),
        queues: vec![],
    });
    let at = tick(&mut clock, 1_000_000);
    client
        .on_coordinator_message(at, again[0], b"x")
        .expect("message");
    step_frame(&mut client, &mut clock, 600_000_000_000);
    let searches = handle
        .take_recorded()
        .into_iter()
        .filter(|rec| matches!(rec.command, CoordinatorCommand::Search { .. }))
        .count();
    expect(
        (
            !client.is_menu_searching() || searches > 1,
            client.menu_status_message().map(str::to_owned),
        ),
        Expected::contract(
            "dropped queue does not stay searching forever after reconnect and reports connection loss",
            (true, Some("Connection to the service was lost.".to_owned())),
        ),
    );

    // 2. Flood stop (ServiceFault) also ends searching with a specific service fault notice.
    let (mut client2, mut clock2, handle2, link2) =
        league_client(7404, MenuCapabilities::default());
    handle2.queue_reply(Ok(Answer::Done));
    click_panel(&mut client2, &mut clock2, "QueueAction3");
    for ahead in 0..300 {
        handle2.push_event(Event::AwaitingServer { ahead });
    }
    let at = tick(&mut clock2, 1_000_000);
    client2
        .on_coordinator_message(at, link2, b"flood")
        .expect("flood");
    expect(
        (
            client2.is_menu_searching(),
            client2.menu_status_message().map(str::to_owned),
        ),
        Expected::contract(
            "flood stop ends searching and surfaces service fault notice",
            (
                false,
                Some("The service encountered an unexpected error.".to_owned()),
            ),
        ),
    );
}

#[test]
fn every_endpoint_that_validation_admits_can_be_joined() {
    for pad in [400, 488] {
        let (mut client, mut clock, handle, link) = league_client(7420, MenuCapabilities::web());
        let long = format!("wss://game.example.org/{}", "m".repeat(pad));
        handle.push_event(Event::Assigned(Assignment {
            match_id: Some(MatchId(1)),
            address: GameAddress::told_by(&long, false).expect("admitted long endpoint"),
            nickname: "Midnight".into(),
            key: Some(SeatKey([1; 32])),
        }));
        let at = tick(&mut clock, 1_000_000);
        client
            .on_coordinator_message(at, link, b"x")
            .expect("message");
        let asked = connect_addresses(&client.drain_host_commands());
        expect(
            (asked, client.held_seat().map(|s| s.address().to_owned())),
            Expected::contract(
                "long validated wss endpoint fits HeldSeat and emits Connect",
                (vec![long.clone()], Some(long)),
            ),
        );
    }
}

#[test]
fn distinct_coordinator_faults_surface_specific_notices() {
    for (fault, expected_notice) in [
        (
            FaultKind::Unavailable,
            "This build cannot reach services of this type yet. The service was told nothing.",
        ),
        (FaultKind::Unreachable, "Could not reach the service."),
        (FaultKind::Banned, "This account is banned on this service."),
        (FaultKind::BadCredentials, "Wrong login or password."),
        (FaultKind::LoginTaken, "That login is already taken."),
        (FaultKind::NotLoggedIn, "Log in first to do that."),
        (
            FaultKind::ServiceIsNewer,
            "The service requires a newer version of the game.",
        ),
    ] {
        let (mut client, mut clock, handle, _link) =
            league_client(7440, MenuCapabilities::default());
        handle.queue_reply(Err(fault.into()));
        click_panel(&mut client, &mut clock, "QueueAction3");
        step_frame(&mut client, &mut clock, 16_000_000);
        expect(
            client.menu_status_message().map(str::to_owned),
            Expected::contract(
                "distinct fault kind renders its specific localized notice",
                Some(expected_notice.to_owned()),
            ),
        );
    }
}

#[test]
fn host_supplied_game_transports_filter_match_assignments() {
    let tcp_only_caps = MenuCapabilities {
        game_transports: &[GameTransport::Tcp],
        ..MenuCapabilities::default()
    };
    let (mut client, mut clock, handle, link) = league_client(7460, tcp_only_caps);
    handle.push_event(Event::Assigned(dual_endpoint_assignment()));
    let at = tick(&mut clock, 1_000_000);
    client
        .on_coordinator_message(at, link, b"x")
        .expect("message");
    let asked = connect_addresses(&client.drain_host_commands());
    expect(
        (
            asked,
            client.phase(),
            client.menu_status_message().map(str::to_owned),
        ),
        Expected::contract(
            "host with Tcp-only game_transports refuses remote TlsTcp/Wss handoff cleanly",
            (
                vec![],
                Phase::Offline,
                Some(
                    "This build cannot connect to any transport offered by the match server."
                        .to_owned(),
                ),
            ),
        ),
    );
}

/// Two accounts of one player on the same service, the first of which is in use.
const TWO_ACCOUNTS: &str = "gemdota accounts 1
service\tdotaoss\tLocal server\t127.0.0.1:7420
service\tradovid\tHome league\tplay.example.org:7070
profile\t0\tPlayer\t
profile\t1\tMidnight\tmidnight_01
profile\t1\tJune\tjune_02
active\t1
";

fn logged_in_as_midnight(doc: u32) -> (PresentationClient, Clock<Manual>, ScriptHandle, LinkId) {
    let (mut client, mut clock, handle, link) = league_client(doc, MenuCapabilities::default());
    expect(
        client.restore_accounts(TWO_ACCOUNTS),
        Expected::contract("restore two accounts on the same service", true),
    );
    step_frame(&mut client, &mut clock, 16_000_000);
    click_panel_path(&mut client, &mut clock, &["FriendlistBottom"], 30);
    click_panel_path(&mut client, &mut clock, &["AccountsTab"], 5);
    drop(client.drain_host_commands());
    drop(handle.take_recorded());
    (client, clock, handle, link)
}

fn recorded_commands(handle: &ScriptHandle) -> Vec<CoordinatorCommand> {
    handle
        .take_recorded()
        .into_iter()
        .map(|rec| rec.command)
        .collect()
}

fn coordinator_sockets(client: &mut PresentationClient) -> Vec<HostCommand> {
    client
        .drain_host_commands()
        .into_iter()
        .filter(|cmd| matches!(cmd, HostCommand::HangUp(_) | HostCommand::Dial { .. }))
        .collect()
}

#[test]
fn playing_as_another_account_does_not_search_on_the_first_ones_session() {
    let (mut client, mut clock, handle, primary) = logged_in_as_midnight(7500);
    click_panel_path(&mut client, &mut clock, &["Profile2", "Use"], 5);
    client.set_dashboard_view(DashboardView::Home);
    for _ in 0..30 {
        step_frame(&mut client, &mut clock, 16_000_000);
    }
    click_panel(&mut client, &mut clock, "QueueAction3");
    let sockets = coordinator_sockets(&mut client);
    let recorded = handle.take_recorded();
    let hung_up_primary = sockets.contains(&HostCommand::HangUp(primary));
    let dialed_fresh = sockets
        .iter()
        .any(|cmd| matches!(cmd, HostCommand::Dial { link, .. } if *link != primary));
    let searched_as_june = recorded.iter().any(|rec| {
        rec.nickname == "June" && matches!(rec.command, CoordinatorCommand::Search { .. })
    });
    expect(
        (hung_up_primary, dialed_fresh, searched_as_june),
        Expected::contract(
            "switching to June hangs up Midnight's session, dials a new link, and searches as June",
            (true, true, true),
        ),
    );
}

#[test]
fn renaming_an_idle_account_does_not_rename_the_one_in_use() {
    let (mut client, mut clock, handle, primary) = logged_in_as_midnight(7510);
    click_panel_path(&mut client, &mut clock, &["Profile2", "Edit"], 5);
    type_into(&mut client, &mut clock, "NicknameEntry", "Night_Owl");
    click_panel_path(&mut client, &mut clock, &["SaveProfile"], 5);
    let sockets = coordinator_sockets(&mut client);
    let recorded = handle.take_recorded();
    let hung_up_primary = sockets.contains(&HostCommand::HangUp(primary));
    let dialed_side = sockets
        .iter()
        .any(|cmd| matches!(cmd, HostCommand::Dial { link, .. } if *link != primary));
    let sent_on_midnight = recorded.iter().any(|rec| rec.nickname == "Midnight");
    expect(
        (hung_up_primary, dialed_side, sent_on_midnight),
        Expected::contract(
            "renaming idle June uses a side connection and leaves Midnight's session untouched",
            (false, true, false),
        ),
    );
}

#[test]
fn deleting_an_idle_account_does_not_ask_to_delete_the_one_in_use() {
    let (mut client, mut clock, handle, primary) = logged_in_as_midnight(7520);
    click_panel_path(&mut client, &mut clock, &["Profile2", "Edit"], 5);
    type_into(&mut client, &mut clock, "PasswordEntry", "correct horse");
    click_panel_path(&mut client, &mut clock, &["DeleteAccount"], 5);
    let sockets = coordinator_sockets(&mut client);
    let recorded = handle.take_recorded();
    let hung_up_primary = sockets.contains(&HostCommand::HangUp(primary));
    let dialed_side = sockets
        .iter()
        .any(|cmd| matches!(cmd, HostCommand::Dial { link, .. } if *link != primary));
    let sent_on_midnight = recorded.iter().any(|rec| rec.nickname == "Midnight");
    expect(
        (hung_up_primary, dialed_side, sent_on_midnight),
        Expected::contract(
            "deleting idle June uses a side connection and leaves Midnight's session untouched",
            (false, true, false),
        ),
    );
}

#[test]
fn moving_the_service_in_use_ends_its_search() {
    // 1. Editing the address of the active service ends the active search cleanly.
    let (mut client, mut clock, handle, _primary) = logged_in_as_midnight(7530);
    handle.queue_reply(Ok(Answer::Done));
    client.set_dashboard_view(DashboardView::Home);
    for _ in 0..30 {
        step_frame(&mut client, &mut clock, 16_000_000);
    }
    click_panel(&mut client, &mut clock, "QueueAction3");
    expect(
        client.is_menu_searching(),
        Expected::contract("search begins before moving service", true),
    );
    drop(client.drain_host_commands());
    drop(handle.take_recorded());
    client.set_dashboard_view(DashboardView::Profile(
        gemdota_ui::menu::ProfileTab::Services,
    ));
    for _ in 0..30 {
        step_frame(&mut client, &mut clock, 16_000_000);
    }
    click_panel_path(&mut client, &mut clock, &["Service1", "Edit"], 5);
    type_into(&mut client, &mut clock, "ServiceAddress", "10.0.0.9:7070");
    click_panel_path(&mut client, &mut clock, &["SaveService"], 5);
    step_frame(&mut client, &mut clock, 600_000_000_000);
    let told = recorded_commands(&handle);
    expect(
        (
            client.is_menu_searching(),
            client.accounts().service().address.as_str(),
            told.contains(&CoordinatorCommand::CancelSearch),
        ),
        Expected::contract(
            "editing the active service address ends the search and submits CancelSearch",
            (false, "10.0.0.9:7070", true),
        ),
    );

    // 2. Removing the active profile while searching also ends the active search cleanly.
    let (mut client2, mut clock2, handle2, _primary2) = logged_in_as_midnight(7534);
    handle2.queue_reply(Ok(Answer::Done));
    client2.set_dashboard_view(DashboardView::Home);
    for _ in 0..30 {
        step_frame(&mut client2, &mut clock2, 16_000_000);
    }
    click_panel(&mut client2, &mut clock2, "QueueAction3");
    expect(
        client2.is_menu_searching(),
        Expected::contract("search begins before removing active profile", true),
    );
    drop(handle2.take_recorded());
    client2.set_dashboard_view(DashboardView::Profile(
        gemdota_ui::menu::ProfileTab::Accounts,
    ));
    for _ in 0..30 {
        step_frame(&mut client2, &mut clock2, 16_000_000);
    }
    click_panel_path(&mut client2, &mut clock2, &["Profile1", "Remove"], 5);
    click_panel_path(&mut client2, &mut clock2, &["Profile1", "Remove"], 5);
    let told2 = recorded_commands(&handle2);
    expect(
        (
            client2.is_menu_searching(),
            told2.contains(&CoordinatorCommand::CancelSearch),
        ),
        Expected::contract(
            "removing the active profile ends the search and submits CancelSearch",
            (false, true),
        ),
    );
}

#[test]
fn a_lost_connection_is_not_called_a_service_that_was_told_nothing() {
    let (mut client, mut clock, handle, link) = league_client(7540, MenuCapabilities::default());
    handle.queue_reply(Ok(Answer::Done));
    click_panel(&mut client, &mut clock, "QueueAction3");
    let at = tick(&mut clock, 1_000_000);
    client
        .on_coordinator_closed(at, link, LinkEnd::Closed)
        .expect("closed");
    let notice = client.menu_status_message().unwrap_or_default().to_owned();
    expect(
        (
            notice.as_str(),
            !notice.contains("told nothing") && !notice.contains("of this type yet"),
        ),
        Expected::contract(
            "dropped connection after an accepted search reports lost connection honestly",
            ("Connection to the service was lost.", true),
        ),
    );
}

const DIRECT_SWITCH_ACCOUNTS: &str = "gemdota accounts 1
service\tdotaoss\tLocal server\t127.0.0.1:7420
service\tdotaoss\tFriends\t10.0.0.7:7420
service\tradovid\tHome league\tplay.example.org:7070
profile\t0\tPlayer\t
profile\t1\tPlayer\t
active\t0
";

fn open_profile_tab(
    client: &mut PresentationClient,
    clock: &mut Clock<Manual>,
    tab: gemdota_ui::menu::ProfileTab,
) {
    client.set_dashboard_view(DashboardView::Profile(tab));
    for _ in 0..30 {
        step_frame(client, clock, 16_000_000);
    }
}

fn searching_directly(doc: u32) -> (PresentationClient, Clock<Manual>) {
    let connectors: Vec<Box<dyn Connector>> =
        vec![plain_server(), Box::new(Unavailable(&ACCOUNT_DESC))];
    let (mut client, mut clock) = make_client(connectors, MenuCapabilities::default(), doc);
    expect(
        client.restore_accounts(DIRECT_SWITCH_ACCOUNTS),
        Expected::contract("restore direct-switch accounts", true),
    );
    step_frame(&mut client, &mut clock, 16_000_000);
    click_panel(&mut client, &mut clock, "QueueAction0");
    let asked = connect_addresses(&client.drain_host_commands());
    expect(
        (asked, client.is_menu_searching(), client.phase()),
        Expected::contract(
            "direct search begins connecting to the first plain server",
            (vec!["127.0.0.1:7420".to_owned()], true, Phase::Connecting),
        ),
    );
    (client, clock)
}

fn pump_wire_to(
    client: &mut PresentationClient,
    link: &mut RawWire,
    clock: &mut Clock<Manual>,
    target_phase: Phase,
) {
    for _ in 0..64 {
        if client.phase() == target_phase {
            return;
        }
        let Some(msg) = link.recv().expect("server message") else {
            return;
        };
        let at = tick(clock, 1_000_000);
        client.on_server_msg(at, msg).expect("take server message");
        client.send_all(|m| link.send(m)).expect("send client msg");
    }
}

#[test]
fn choosing_another_server_does_not_leave_the_player_waiting_unseen_on_the_first() {
    let server = Server::solo();
    let accounts = format!(
        "gemdota accounts 1\nservice\tdotaoss\tLocal server\t{}\nservice\tdotaoss\tFriends\t10.0.0.7:7420\n\
         profile\t0\tPlayer\t\nactive\t0\n",
        server.address()
    );
    let connectors: Vec<Box<dyn Connector>> =
        vec![plain_server(), Box::new(Unavailable(&ACCOUNT_DESC))];
    let (mut client, mut clock) = make_client(connectors, MenuCapabilities::default(), 7700);
    expect(
        client.restore_accounts(&accounts),
        Expected::contract("restore live-server accounts", true),
    );
    step_frame(&mut client, &mut clock, 16_000_000);
    click_panel(&mut client, &mut clock, "QueueAction0");
    let mut link = server.connect_wire();
    client.send_all(|m| link.send(m)).expect("greet");
    pump_wire_to(&mut client, &mut link, &mut clock, Phase::Lobby);
    let waiting = (client.phase(), client.is_menu_searching());

    open_profile_tab(
        &mut client,
        &mut clock,
        gemdota_ui::menu::ProfileTab::Services,
    );
    drop(client.drain_host_commands());
    click_panel_path(&mut client, &mut clock, &["Service1", "Use"], 5);
    let hung_up = client
        .drain_host_commands()
        .contains(&HostCommand::Disconnect);
    let after = (client.phase(), client.is_menu_searching());

    let _opponent = server.connect("DirePlayer");
    if !hung_up {
        pump_wire_to(&mut client, &mut link, &mut clock, Phase::Selecting);
    }
    expect(
        (
            waiting,
            after,
            hung_up,
            client.phase(),
            client.accounts().service().address.as_str(),
        ),
        Expected::contract(
            "switching plain server while waiting in lobby disconnects and goes Offline so an opponent cannot pull the player into hero selection",
            (
                (Phase::Lobby, true),
                (Phase::Offline, false),
                true,
                Phase::Offline,
                "10.0.0.7:7420",
            ),
        ),
    );
}

#[test]
fn changing_or_removing_a_plain_server_during_a_direct_search_disconnects_cleanly() {
    // 1. Using another server while searching on a plain server disconnects & resets offline.
    let (mut client, mut clock) = searching_directly(7600);
    open_profile_tab(
        &mut client,
        &mut clock,
        gemdota_ui::menu::ProfileTab::Services,
    );
    click_panel_path(&mut client, &mut clock, &["Service1", "Use"], 5);
    let hung_up = client
        .drain_host_commands()
        .contains(&HostCommand::Disconnect);
    expect(
        (
            client.is_menu_searching(),
            client.phase(),
            hung_up,
            client.accounts().service().address.as_str(),
        ),
        Expected::contract(
            "UseService during direct search clears search, sends Disconnect, goes Offline, and switches service",
            (false, Phase::Offline, true, "10.0.0.7:7420"),
        ),
    );

    // 2. Using a profile of another server while searching on a plain server disconnects & resets offline.
    let (mut client, mut clock) = searching_directly(7610);
    open_profile_tab(
        &mut client,
        &mut clock,
        gemdota_ui::menu::ProfileTab::Accounts,
    );
    click_panel_path(&mut client, &mut clock, &["Profile1", "Use"], 5);
    let hung_up = client
        .drain_host_commands()
        .contains(&HostCommand::Disconnect);
    expect(
        (
            client.is_menu_searching(),
            client.phase(),
            hung_up,
            client.accounts().service().address.as_str(),
        ),
        Expected::contract(
            "UseProfile during direct search clears search, sends Disconnect, goes Offline, and switches profile",
            (false, Phase::Offline, true, "10.0.0.7:7420"),
        ),
    );

    // 3. Editing the active plain server address while searching disconnects & resets offline.
    let (mut client, mut clock) = searching_directly(7620);
    open_profile_tab(
        &mut client,
        &mut clock,
        gemdota_ui::menu::ProfileTab::Services,
    );
    click_panel_path(&mut client, &mut clock, &["Service0", "Edit"], 5);
    type_into(&mut client, &mut clock, "ServiceAddress", "10.0.0.9:7420");
    click_panel_path(&mut client, &mut clock, &["SaveService"], 5);
    let hung_up = client
        .drain_host_commands()
        .contains(&HostCommand::Disconnect);
    expect(
        (
            client.is_menu_searching(),
            client.phase(),
            hung_up,
            client.accounts().service().address.as_str(),
        ),
        Expected::contract(
            "editing active server address during direct search clears search, sends Disconnect, and goes Offline",
            (false, Phase::Offline, true, "10.0.0.9:7420"),
        ),
    );

    // 4. Removing the active profile during a plain-server search disconnects & resets offline.
    let (mut client, mut clock) = searching_directly(7624);
    open_profile_tab(
        &mut client,
        &mut clock,
        gemdota_ui::menu::ProfileTab::Accounts,
    );
    click_panel_path(&mut client, &mut clock, &["Profile0", "Remove"], 5);
    click_panel_path(&mut client, &mut clock, &["Profile0", "Remove"], 5);
    let hung_up = client
        .drain_host_commands()
        .contains(&HostCommand::Disconnect);
    expect(
        (
            client.is_menu_searching(),
            client.phase(),
            hung_up,
            client.accounts().service().address.as_str(),
        ),
        Expected::contract(
            "removing active profile during direct search clears search, sends Disconnect, and goes Offline",
            (false, Phase::Offline, true, "10.0.0.7:7420"),
        ),
    );

    // 5. Control: switching server while NOT searching (active match or direct-connect lobby)
    // NEVER sends Disconnect or ends the connection.
    let connectors: Vec<Box<dyn Connector>> =
        vec![plain_server(), Box::new(Unavailable(&ACCOUNT_DESC))];
    let (mut client, mut clock) = make_client(connectors, MenuCapabilities::default(), 7630);
    expect(
        client.restore_accounts(DIRECT_SWITCH_ACCOUNTS),
        Expected::contract(
            "restore accounts for non-searching active match control",
            true,
        ),
    );
    step_frame(&mut client, &mut clock, 16_000_000);
    let at = tick(&mut clock, 16_000_000);
    client
        .launch_demo(at, HeroId::SHADOW_FIEND)
        .expect("launch demo");
    step_frame(&mut client, &mut clock, 16_000_000);
    let at = tick(&mut clock, 16_000_000);
    client.open_dashboard_over_match(at);
    open_profile_tab(
        &mut client,
        &mut clock,
        gemdota_ui::menu::ProfileTab::Services,
    );
    drop(client.drain_host_commands());
    click_panel_path(&mut client, &mut clock, &["Service1", "Use"], 5);
    let hung_up = client
        .drain_host_commands()
        .contains(&HostCommand::Disconnect);
    expect(
        (
            client.is_menu_searching(),
            client.phase(),
            hung_up,
            client.accounts().service().address.as_str(),
        ),
        Expected::contract(
            "switching server without an active search never sends Disconnect or interrupts an active match",
            (false, Phase::Playing, false, "10.0.0.7:7420"),
        ),
    );

    // 6. Control: a non-searching network connection (direct-connect lobby) is also never disconnected.
    let server = Server::solo();
    let live_accounts = format!(
        "gemdota accounts 1\nservice\tdotaoss\tLocal server\t{}\nservice\tdotaoss\tFriends\t10.0.0.7:7420\n\
         profile\t0\tPlayer\t\nactive\t0\n",
        server.address()
    );
    let connectors: Vec<Box<dyn Connector>> =
        vec![plain_server(), Box::new(Unavailable(&ACCOUNT_DESC))];
    let (mut client, mut clock) = make_client(connectors, MenuCapabilities::default(), 7634);
    expect(
        client.restore_accounts(&live_accounts),
        Expected::contract(
            "restore accounts for non-searching network lobby control",
            true,
        ),
    );
    step_frame(&mut client, &mut clock, 16_000_000);
    let at = tick(&mut clock, 16_000_000);
    client
        .input(
            at,
            Input::Connect {
                name: "Player".into(),
                role: Role::Player,
            },
        )
        .expect("direct connect");
    let mut link = server.connect_wire();
    client.send_all(|m| link.send(m)).expect("greet");
    pump_wire_to(&mut client, &mut link, &mut clock, Phase::Lobby);
    open_profile_tab(
        &mut client,
        &mut clock,
        gemdota_ui::menu::ProfileTab::Services,
    );
    drop(client.drain_host_commands());
    click_panel_path(&mut client, &mut clock, &["Service1", "Use"], 5);
    let hung_up = client
        .drain_host_commands()
        .contains(&HostCommand::Disconnect);
    expect(
        (
            client.is_menu_searching(),
            client.phase(),
            hung_up,
            client.accounts().service().address.as_str(),
        ),
        Expected::contract(
            "switching server while connected to a lobby without searching never sends Disconnect",
            (false, Phase::Lobby, false, "10.0.0.7:7420"),
        ),
    );
}

#[test]
fn a_first_login_reaches_the_service_with_what_was_typed() {
    let text = LEGACY_ACCOUNTS.replace("midnight_01", "");
    let (mut client, mut clock, handle, _link) = league_client(7640, MenuCapabilities::default());
    expect(
        client.restore_accounts(&text),
        Expected::contract("restore profile without saved login", true),
    );
    step_frame(&mut client, &mut clock, 16_000_000);
    open_profile_tab(
        &mut client,
        &mut clock,
        gemdota_ui::menu::ProfileTab::Accounts,
    );
    drop(client.drain_host_commands());
    click_panel_path(&mut client, &mut clock, &["Profile1", "Edit"], 5);
    type_into(&mut client, &mut clock, "LoginEntry", "midnight_01");
    type_into(&mut client, &mut clock, "PasswordEntry", "correct horse");
    click_panel_path(&mut client, &mut clock, &["EnterAccount"], 5);
    let told = recorded_commands(&handle);
    let sent_typed_login = matches!(
        &told[..],
        [CoordinatorCommand::LogIn { login, password }]
            if login == "midnight_01" && password.expose() == "correct horse"
    );
    expect(
        sent_typed_login,
        Expected::contract(
            "first login of a profile without a saved login sends the typed login to the service",
            true,
        ),
    );
}

#[test]
fn starting_a_demo_in_a_queue_keeps_the_search_visible_and_cancellable() {
    let (mut client, mut clock, handle, _link) = league_client(7650, MenuCapabilities::default());
    handle.queue_reply(Ok(Answer::Done));
    click_panel(&mut client, &mut clock, "QueueAction3");
    expect(
        client.is_menu_searching(),
        Expected::contract("coordinator search begins before launching demo", true),
    );
    drop(handle.take_recorded());
    let at = tick(&mut clock, 16_000_000);
    client
        .launch_demo(at, HeroId::SHADOW_FIEND)
        .expect("launch demo");
    step_frame(&mut client, &mut clock, 16_000_000);
    let told_on_launch = recorded_commands(&handle);
    expect(
        (
            client.phase(),
            client.is_menu_searching(),
            told_on_launch.contains(&CoordinatorCommand::CancelSearch),
        ),
        Expected::contract(
            "starting a Hero Demo keeps the coordinator search visible and queued",
            (Phase::Playing, true, false),
        ),
    );

    // Opening the Dashboard over the Hero Demo lets the player cancel the coordinator search
    // cleanly without disconnecting or ending the local Hero Demo.
    let at = tick(&mut clock, 16_000_000);
    client.open_dashboard_over_match(at);
    step_frame(&mut client, &mut clock, 16_000_000);
    drop(client.drain_host_commands());
    click_panel(&mut client, &mut clock, "QueueAction3");
    step_frame(&mut client, &mut clock, 16_000_000);
    let told_on_cancel = recorded_commands(&handle);
    let hung_up = client
        .drain_host_commands()
        .contains(&HostCommand::Disconnect);
    expect(
        (
            client.phase(),
            client.is_menu_searching(),
            told_on_cancel.contains(&CoordinatorCommand::CancelSearch),
            hung_up,
        ),
        Expected::contract(
            "cancelling coordinator search from Dashboard over Hero Demo sends CancelSearch and keeps the Hero Demo running",
            (Phase::Playing, false, true, false),
        ),
    );
}

#[test]
fn a_host_or_connection_error_in_a_queue_leaves_menu_and_service_in_agreement() {
    // 1. A local host error (e.g. refusing to open a recording) must not silently hide an active
    //    coordinator search without sending CancelSearch.
    let (mut client, mut clock, handle, _link) = league_client(7900, MenuCapabilities::default());
    handle.queue_reply(Ok(Answer::Done));
    click_panel(&mut client, &mut clock, "QueueAction3");
    drop(handle.take_recorded());
    client.report_host_error("Cannot open recording: leave the match first".to_owned());
    step_frame(&mut client, &mut clock, 16_000_000);
    let cancelled = recorded_commands(&handle).contains(&CoordinatorCommand::CancelSearch);
    expect(
        (
            client.is_menu_searching(),
            cancelled,
            client.is_menu_searching() != cancelled,
            client.menu_status_message().map(str::to_owned),
        ),
        Expected::contract(
            "host error surfaces the notice while keeping the active coordinator search visible and queued",
            (
                true,
                false,
                true,
                Some("Cannot open recording: leave the match first".to_owned()),
            ),
        ),
    );

    // 2. An unrelated game-server connection error or transport close likewise leaves the
    //    coordinator queue visible in agreement with the service (which was not told CancelSearch).
    client.report_connection_error("server closed".to_owned());
    step_frame(&mut client, &mut clock, 16_000_000);
    let cancelled_after_conn =
        recorded_commands(&handle).contains(&CoordinatorCommand::CancelSearch);
    let notice_after_conn = client.menu_status_message().map(str::to_owned);
    client.on_transport_closed(Some("Connection closed by server".to_owned()));
    step_frame(&mut client, &mut clock, 16_000_000);
    let cancelled_after_close =
        recorded_commands(&handle).contains(&CoordinatorCommand::CancelSearch);
    expect(
        (
            client.is_menu_searching(),
            cancelled_after_conn,
            cancelled_after_close,
            notice_after_conn,
            client.menu_status_message().map(str::to_owned),
        ),
        Expected::contract(
            "game-server connection error and transport close keep coordinator search visible until cancelled",
            (
                true,
                false,
                false,
                Some("Disconnected: server closed".to_owned()),
                Some("Connection closed by server".to_owned()),
            ),
        ),
    );

    // 3. The player can still cancel the visible coordinator search cleanly afterwards.
    click_panel(&mut client, &mut clock, "QueueAction3");
    step_frame(&mut client, &mut clock, 16_000_000);
    expect(
        (
            client.is_menu_searching(),
            recorded_commands(&handle).contains(&CoordinatorCommand::CancelSearch),
        ),
        Expected::contract(
            "cancelling after errors still clears the queue and tells the coordinator CancelSearch",
            (false, true),
        ),
    );
}
