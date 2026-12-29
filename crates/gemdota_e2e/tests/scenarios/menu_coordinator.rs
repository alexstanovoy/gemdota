//! Coordinator integration end-to-end scenarios against the real stock Panorama Dashboard:
//! direct-connect parity, unavailable service honesty, multi-endpoint native vs web match
//! handoffs with seat keys, host-managed socket framing/reconnect, and account/avatar flows.
use super::menu_lifecycle::{click_panel, mount_stock_menu_and_hud};
use dotaoss_proto::{ClientMsg, FrameReader, Role, SeatKey as WireSeatKey};
use gemdota_client::{
    Accounts, Client as PresentationClient, HostCommand, HostEvent, MenuCapabilities, Modifiers,
    PLAIN_SERVER, plain_server,
};
use gemdota_coordinator::{
    AccountRules, Assignment, Command as CoordinatorCommand, Connector, Descriptor, Dial, Event,
    FaultKind, Features, GameAddress, GameTransport, LinkEnd, MatchId, Mode, Offer, OfferId, Queue,
    Searching, SeatKey, TextRule, Unavailable, fixture::Scripted,
};
use gemdota_engine::api::{Clock, Gesture, Instant, Phase};
use gemdota_feed::Match;
use gemdota_present::Presenter;
use gemdota_testkit::{Expected, Manual, expect};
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

fn admits_word(text: &str) -> bool {
    (3..=20).contains(&text.len())
        && text
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
}

fn admits_lower_word(text: &str) -> bool {
    (3..=20).contains(&text.len())
        && text
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_')
}

fn admits_password(text: &str) -> bool {
    (8..=128).contains(&text.len())
}

static ACCOUNT_DESC: Descriptor = Descriptor {
    id: "radovid",
    offers: "DotaOSS_Services_OffersAccount",
    nickname: TextRule {
        longest: 20,
        admits: admits_word,
        fault: "DotaOSS_Accounts_BadNickname",
    },
    account: Some(AccountRules {
        login: TextRule {
            longest: 20,
            admits: admits_lower_word,
            fault: "DotaOSS_Accounts_BadLogin",
        },
        password: TextRule {
            longest: 128,
            admits: admits_password,
            fault: "DotaOSS_Accounts_BadPassword",
        },
        has_avatar: true,
    }),
    features: Features {
        queues: true,
        ladder: true,
        lobbies: true,
    },
};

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
        Expected::contract("turning to socket-backed coordinator emits Dial", 1),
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
            web_reject
                .menu_status_message()
                .is_some_and(|line| line.starts_with("This build cannot reach services")),
        ),
        Expected::contract(
            "web refuses unsupported TlsTcp-only assignment cleanly",
            (vec![], Phase::Offline, true),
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
    handle.queue_reply(Err(FaultKind::Unreachable.into()));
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
