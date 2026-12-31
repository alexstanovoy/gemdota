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

pub(super) fn midnight_me() -> Me {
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

pub(super) fn tick(clock: &mut Clock<Manual>, delta_nanos: u64) -> Instant {
    clock.port_mut().nanos += delta_nanos;
    clock.now().expect("manual clock")
}

pub(super) fn step_frame(
    client: &mut PresentationClient,
    clock: &mut Clock<Manual>,
    delta_nanos: u64,
) {
    let at = tick(clock, delta_nanos);
    client.advance_frame(at).expect("advance frame");
    drop(client.build_draw_frame(at).expect("build draw frame"));
}

pub(super) fn click_panel_path(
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

pub(super) fn panel_text(client: &PresentationClient, path: &[&str]) -> Vec<String> {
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

pub(super) fn type_into(
    client: &mut PresentationClient,
    clock: &mut Clock<Manual>,
    id: &str,
    text: &str,
) {
    type_at(client, clock, &[id], text);
}

/// Types something else into a field.
pub(super) fn type_at(
    client: &mut PresentationClient,
    clock: &mut Clock<Manual>,
    path: &[&str],
    text: &str,
) {
    click_panel_path(client, clock, path, 2);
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
    type_letters(client, clock, text);
}

/// Types into whatever has the focus.
pub(super) fn type_letters(client: &mut PresentationClient, clock: &mut Clock<Manual>, text: &str) {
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

pub(super) fn dual_endpoint_assignment() -> Assignment {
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

pub(super) fn league_client(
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

pub(super) fn dial_links(cmds: &[HostCommand]) -> Vec<LinkId> {
    cmds.iter()
        .filter_map(|cmd| match cmd {
            HostCommand::Dial { link, .. } => Some(*link),
            _ => None,
        })
        .collect()
}

pub(super) fn connect_addresses(cmds: &[HostCommand]) -> Vec<String> {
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

pub(super) fn panel_visible(client: &PresentationClient, path: &[&str]) -> bool {
    let ui = client.active_ui().expect("active ui");
    let mut node = ui.root();
    for segment in path {
        node = ui.resolve(node, segment).expect("resolve panel path");
    }
    ui.panel(node).expect("panel").geometry.visible
}

#[test]
fn ready_check_accept_decline_cooldown_and_profile_logout_work_from_the_dashboard() {
    let (mut client, mut clock, handle, link) = league_client(7920, MenuCapabilities::default());
    let queue = Queue {
        mode: Mode::AllPick,
        is_ranked: true,
    };

    // 1. Ready-check Accept: Event::Offered surfaces centered ReadyCheckDialog with live countdown
    //    and Accept/Decline buttons; a second Event::Offered for the same offer id updates the
    //    acceptance count without resetting the countdown; clicking AcceptMatchButton submits
    //    Command::Answer(true).
    handle.queue_reply(Ok(Answer::Done));
    click_panel(&mut client, &mut clock, "QueueAction3");
    drop(handle.take_recorded());

    handle.push_event(Event::Offered(Offer {
        offer: OfferId(77),
        queue,
        answer_within: Duration::from_secs(30),
        accepted: 4,
        of: 10,
    }));
    let at = tick(&mut clock, 1_000_000);
    client
        .on_coordinator_message(at, link, b"offer1")
        .expect("deliver offer 1");
    step_frame(&mut client, &mut clock, 16_000_000);

    let offer_status_initial = panel_text(&client, &["MatchOfferStatus"]);
    expect(
        (
            panel_visible(&client, &["ReadyCheckDialog"]),
            panel_visible(&client, &["AcceptMatchButton"]),
            panel_visible(&client, &["DeclineMatchButton"]),
            offer_status_initial
                .iter()
                .any(|line| line == "4/10 ready — 30s"),
            offer_status_initial
                .iter()
                .any(|line| line.starts_with("Match ready")),
            client.clamped_frames(),
        ),
        Expected::contract(
            "MatchOffer renders centered stock ReadyCheckDialog, Accept/Decline buttons, concise ratio/countdown without duplicate title prefix, and 0 clamped frames",
            (true, true, true, true, false, 0),
        ),
    );

    // Advancing the manual clock ticks down the ready-check countdown live.
    step_frame(&mut client, &mut clock, 5_000_000_000);
    let offer_status_after = panel_text(&client, &["MatchOfferStatus"]);
    expect(
        offer_status_after.iter().any(|line| line.contains("25s")),
        Expected::contract("ready-check countdown ticks down over manual clock", true),
    );

    // Another player accepts: a second Event::Offered for the same offer id repeating the
    // original 30s answer_within MUST update accepted/of without resetting the countdown!
    handle.push_event(Event::Offered(Offer {
        offer: OfferId(77),
        queue,
        answer_within: Duration::from_secs(30),
        accepted: 5,
        of: 10,
    }));
    let at = tick(&mut clock, 1_000_000);
    client
        .on_coordinator_message(at, link, b"offer1_update")
        .expect("deliver offer 1 update");
    step_frame(&mut client, &mut clock, 2_000_000_000);
    let offer_status_updated = panel_text(&client, &["MatchOfferStatus"]);
    expect(
        (
            offer_status_updated
                .iter()
                .any(|line| line.contains("5/10") && line.contains("23s")),
            offer_status_updated.iter().any(|line| line.contains("30s")),
        ),
        Expected::contract(
            "subsequent Event::Offered for the same offer id preserves original arrival time and keeps counting down",
            (true, false),
        ),
    );

    handle.queue_reply(Ok(Answer::Done));
    click_panel_path(&mut client, &mut clock, &["AcceptMatchButton"], 2);
    let told_accept = recorded_commands(&handle);
    expect(
        told_accept,
        Expected::contract(
            "clicking AcceptMatchButton submits Command::Answer { accepts: true }",
            vec![CoordinatorCommand::Answer {
                offer: OfferId(77),
                accepts: true,
            }],
        ),
    );

    // 2. Ready-check Decline + Matchmaking Cooldown: clicking DeclineMatchButton submits
    //    Command::Answer(false); SearchEnded { cooldown: Some(15s) } hides the dock, renders
    //    a live countdown notice, and clears it automatically once expired.
    handle.push_event(Event::Offered(Offer {
        offer: OfferId(88),
        queue,
        answer_within: Duration::from_secs(20),
        accepted: 1,
        of: 2,
    }));
    let at = tick(&mut clock, 1_000_000);
    client
        .on_coordinator_message(at, link, b"offer2")
        .expect("deliver offer 2");
    step_frame(&mut client, &mut clock, 16_000_000);

    handle.queue_reply(Ok(Answer::Done));
    click_panel_path(&mut client, &mut clock, &["DeclineMatchButton"], 2);
    let told_decline = recorded_commands(&handle);
    expect(
        (told_decline, client.pending_offer().is_none()),
        Expected::contract(
            "clicking DeclineMatchButton submits Command::Answer { accepts: false } and closes modal immediately",
            (
                vec![CoordinatorCommand::Answer {
                    offer: OfferId(88),
                    accepts: false,
                }],
                true,
            ),
        ),
    );

    handle.push_event(Event::SearchEnded {
        cooldown: Duration::from_secs(15),
    });
    let at = tick(&mut clock, 1_000_000);
    client
        .on_coordinator_message(at, link, b"cooldown")
        .expect("deliver cooldown");
    step_frame(&mut client, &mut clock, 16_000_000);
    let cooldown_15 = client.menu_status_message().map(str::to_owned);
    step_frame(&mut client, &mut clock, 5_000_000_000);
    let cooldown_10 = client.menu_status_message().map(str::to_owned);
    step_frame(&mut client, &mut clock, 11_000_000_000);
    let cooldown_done = client.menu_status_message().map(str::to_owned);
    expect(
        (
            panel_visible(&client, &["ActiveMatchDock"]),
            cooldown_15.as_deref(),
            cooldown_10.as_deref(),
            cooldown_done.as_deref(),
        ),
        Expected::contract(
            "SearchEnded with cooldown hides dock, displays ticking cooldown notice, and clears at expiry",
            (
                false,
                Some("Matchmaking cooldown: 15s"),
                Some("Matchmaking cooldown: 10s"),
                None,
            ),
        ),
    );

    // 3. Profile Log Out: visible when signed in; clicking LogOutAccount submits Command::LogOut,
    //    clears coordinator_me(), emits KeepSessions(None), and hides LogOutAccount.
    open_profile_tab(
        &mut client,
        &mut clock,
        gemdota_ui::menu::ProfileTab::Accounts,
    );
    expect(
        (
            client.coordinator_me().is_some(),
            panel_visible(&client, &["LogOutAccount"]),
        ),
        Expected::contract(
            "signed-in profile displays LogOutAccount button in Accounts tab",
            (true, true),
        ),
    );

    drop(client.drain_host_commands());
    handle.queue_reply(Ok(Answer::Done));
    click_panel_path(&mut client, &mut clock, &["LogOutAccount"], 4);
    let told_logout = recorded_commands(&handle);
    let cleared_sessions = client
        .drain_host_commands()
        .iter()
        .any(|cmd| matches!(cmd, HostCommand::KeepSessions(None)));
    expect(
        (
            told_logout,
            client.coordinator_me().is_none(),
            cleared_sessions,
            panel_visible(&client, &["LogOutAccount"]),
        ),
        Expected::contract(
            "clicking LogOutAccount submits LogOut, clears session and persisted tokens, and hides button",
            (vec![CoordinatorCommand::LogOut], true, true, false),
        ),
    );
}

#[test]
fn ready_check_offer_arriving_during_hero_demo_is_visible_and_clickable() {
    let (mut client, mut clock, handle, link) = league_client(7940, MenuCapabilities::default());
    let queue = Queue {
        mode: Mode::AllPick,
        is_ranked: true,
    };

    // 1. Start a matchmaking search and launch Hero Demo while waiting.
    handle.queue_reply(Ok(Answer::Done));
    click_panel(&mut client, &mut clock, "QueueAction3");
    drop(handle.take_recorded());

    let at = tick(&mut clock, 16_000_000);
    client
        .launch_demo(at, HeroId::SHADOW_FIEND)
        .expect("launch hero demo");
    step_frame(&mut client, &mut clock, 16_000_000);
    expect(
        (
            client.phase(),
            client.is_menu_searching(),
            client.is_presenting_match_hud(),
        ),
        Expected::contract(
            "Hero Demo runs with Match HUD active while coordinator queue continues",
            (Phase::Playing, true, true),
        ),
    );

    // 2. Receive Event::Offered while actively playing Hero Demo: centered ReadyCheck modal
    //    MUST appear over the Hero Demo HUD with visible countdown and Accept/Decline buttons.
    handle.push_event(Event::Offered(Offer {
        offer: OfferId(91),
        queue,
        answer_within: Duration::from_secs(30),
        accepted: 1,
        of: 2,
    }));
    let at = tick(&mut clock, 1_000_000);
    client
        .on_coordinator_message(at, link, b"demo_offer")
        .expect("deliver offer during demo");
    step_frame(&mut client, &mut clock, 16_000_000);

    let status_initial = panel_text(&client, &["MatchOfferStatus"]);
    expect(
        (
            client.phase(),
            client.is_presenting_match_hud(),
            client.wants_cursor_confine(),
            panel_visible(&client, &["ReadyCheckDialog"]),
            panel_visible(&client, &["AcceptMatchButton"]),
            panel_visible(&client, &["DeclineMatchButton"]),
            status_initial
                .iter()
                .any(|line| line.contains("1/2") && line.contains("30s")),
            client.clamped_frames(),
        ),
        Expected::contract(
            "offer arriving during Hero Demo overlays visible ReadyCheck modal over HUD with unlocked cursor",
            (Phase::Playing, true, false, true, true, true, true, 0),
        ),
    );

    // 3. Advance clock + deliver peer accept update -> countdown keeps counting down, then click
    //    AcceptMatchButton directly from inside Hero Demo.
    step_frame(&mut client, &mut clock, 6_000_000_000);
    handle.push_event(Event::Offered(Offer {
        offer: OfferId(91),
        queue,
        answer_within: Duration::from_secs(30),
        accepted: 2,
        of: 2,
    }));
    let at = tick(&mut clock, 1_000_000);
    client
        .on_coordinator_message(at, link, b"demo_offer_update")
        .expect("deliver offer update during demo");
    step_frame(&mut client, &mut clock, 16_000_000);
    let status_updated = panel_text(&client, &["MatchOfferStatus"]);
    expect(
        status_updated
            .iter()
            .any(|line| line.contains("2/2") && line.contains("24s")),
        Expected::contract(
            "ready-check update during Hero Demo updates ratio and keeps original countdown",
            true,
        ),
    );

    handle.queue_reply(Ok(Answer::Done));
    click_panel_path(&mut client, &mut clock, &["AcceptMatchButton"], 2);
    expect(
        recorded_commands(&handle),
        Expected::contract(
            "clicking AcceptMatchButton from inside Hero Demo submits Command::Answer(true)",
            vec![CoordinatorCommand::Answer {
                offer: OfferId(91),
                accepts: true,
            }],
        ),
    );

    // 4. If the offer fails and returns the player to queue, the modal closes cleanly back to Hero Demo.
    handle.push_event(Event::OfferFailed {
        offer: OfferId(91),
        still_searching: true,
    });
    let at = tick(&mut clock, 1_000_000);
    client
        .on_coordinator_message(at, link, b"demo_offer_failed")
        .expect("deliver offer failed");
    step_frame(&mut client, &mut clock, 16_000_000);
    expect(
        (
            client.pending_offer().is_none(),
            client.phase(),
            client.is_menu_searching(),
            client.wants_cursor_confine(),
        ),
        Expected::contract(
            "OfferFailed closes ReadyCheck modal and restores live Hero Demo input",
            (true, Phase::Playing, true, true),
        ),
    );
}

#[test]
fn recovered_active_match_fills_reconnect_dock_unless_just_accepted() {
    // 1. Offline player who did NOT just accept a ready check receives Event::ActiveMatch on resume:
    //    must populate held_seat + Reconnect/Abandon dock without auto-connecting.
    let (mut client, mut clock, handle, link) = league_client(7960, MenuCapabilities::default());
    drop(client.drain_host_commands());

    handle.push_event(Event::ActiveMatch(dual_endpoint_assignment()));
    let at = tick(&mut clock, 1_000_000);
    client
        .on_coordinator_message(at, link, b"recovered_handoff")
        .expect("deliver recovered handoff");
    step_frame(&mut client, &mut clock, 16_000_000);

    let cmds = client.drain_host_commands();
    let connects = cmds
        .iter()
        .filter(|c| matches!(c, HostCommand::Connect { .. }))
        .count();
    let kept_seat = cmds
        .iter()
        .any(|c| matches!(c, HostCommand::KeepSeat(Some(_))));
    expect(
        (
            client.phase(),
            connects,
            kept_seat,
            client.held_seat().is_some(),
            panel_visible(&client, &["ActiveMatchDock"]),
            panel_visible(&client, &["ReconnectButton"]),
            panel_visible(&client, &["AbandonButton"]),
        ),
        Expected::contract(
            "Event::ActiveMatch populates Reconnect/Abandon dock without auto-connecting",
            (Phase::Offline, 0, true, true, true, true, true),
        ),
    );

    // 2. Player who accepted a ready check right before a transient coordinator drop DOES
    //    auto-connect when Event::ActiveMatch arrives on reconnect/resume.
    let (mut client2, mut clock2, handle2, link2) =
        league_client(7970, MenuCapabilities::default());
    let queue = Queue {
        mode: Mode::AllPick,
        is_ranked: true,
    };
    handle2.queue_reply(Ok(Answer::Done));
    click_panel(&mut client2, &mut clock2, "QueueAction3");
    drop(handle2.take_recorded());
    handle2.push_event(Event::Offered(Offer {
        offer: OfferId(95),
        queue,
        answer_within: Duration::from_secs(30),
        accepted: 1,
        of: 2,
    }));
    let at = tick(&mut clock2, 1_000_000);
    client2
        .on_coordinator_message(at, link2, b"offer_pre_drop")
        .expect("deliver offer before drop");
    step_frame(&mut client2, &mut clock2, 16_000_000);
    handle2.queue_reply(Ok(Answer::Done));
    click_panel_path(&mut client2, &mut clock2, &["AcceptMatchButton"], 2);
    drop(client2.drain_host_commands());

    // Simulate transient link drop + reconnect -> resume -> MyMatches -> Event::ActiveMatch.
    let at = tick(&mut clock2, 1_000_000);
    client2
        .on_coordinator_closed(at, link2, LinkEnd::Closed)
        .expect("transient drop");
    let new_link = loop {
        step_frame(&mut client2, &mut clock2, 500_000_000);
        if let Some(id) = client2.drain_host_commands().into_iter().find_map(|cmd| {
            if let HostCommand::Dial { link, .. } = cmd {
                Some(link)
            } else {
                None
            }
        }) {
            break id;
        }
    };
    handle2.push_event(Event::Welcome {
        name: "League".into(),
        queues: vec![queue],
    });
    handle2.push_event(Event::LoggedIn {
        me: gemdota_coordinator::Me {
            player: gemdota_coordinator::PlayerId(1),
            login: "midnight_01".into(),
            nickname: "Midnight".into(),
        },
        session: Secret::new("resumed-tok".into()),
    });
    handle2.push_event(Event::ActiveMatch(dual_endpoint_assignment()));
    let at = tick(&mut clock2, 1_000_000);
    client2
        .on_coordinator_message(at, new_link, b"resumed_accepted_match")
        .expect("deliver recovered accepted handoff");
    let connects_after_accept = client2
        .drain_host_commands()
        .iter()
        .filter(|c| matches!(c, HostCommand::Connect { .. }))
        .count();
    expect(
        (client2.phase(), connects_after_accept),
        Expected::contract(
            "Event::ActiveMatch auto-connects when player accepted an offer right before coordinator drop",
            (Phase::Connecting, 1),
        ),
    );

    // 3. Even when the coordinator link drops BEFORE the Answer reply arrives (e.g. while in
    //    Hero Demo), awaiting_match_start stays set so resumed Event::ActiveMatch joins the match.
    let (mut client3, mut clock3, handle3, link3) =
        league_client(7975, MenuCapabilities::default());
    handle3.queue_reply(Ok(Answer::Done));
    click_panel(&mut client3, &mut clock3, "QueueAction3");
    drop(handle3.take_recorded());
    let at = tick(&mut clock3, 16_000_000);
    client3
        .launch_demo(at, HeroId::SHADOW_FIEND)
        .expect("launch demo before accept drop");
    step_frame(&mut client3, &mut clock3, 16_000_000);

    handle3.push_event(Event::Offered(Offer {
        offer: OfferId(96),
        queue,
        answer_within: Duration::from_secs(30),
        accepted: 1,
        of: 2,
    }));
    let at = tick(&mut clock3, 1_000_000);
    client3
        .on_coordinator_message(at, link3, b"offer_reply_lost")
        .expect("deliver offer");
    step_frame(&mut client3, &mut clock3, 16_000_000);
    // Defer reply so Answer is still in-flight when the link drops.
    handle3.queue_reaction(Reaction::Hold);
    click_panel_path(&mut client3, &mut clock3, &["AcceptMatchButton"], 1);
    drop(client3.drain_host_commands());

    let at = tick(&mut clock3, 1_000_000);
    client3
        .on_coordinator_closed(at, link3, LinkEnd::Closed)
        .expect("drop while Answer in flight");
    let link3_resumed = loop {
        step_frame(&mut client3, &mut clock3, 500_000_000);
        if let Some(id) = client3.drain_host_commands().into_iter().find_map(|cmd| {
            if let HostCommand::Dial { link, .. } = cmd {
                Some(link)
            } else {
                None
            }
        }) {
            break id;
        }
    };
    handle3.push_event(Event::Welcome {
        name: "League".into(),
        queues: vec![queue],
    });
    handle3.push_event(Event::LoggedIn {
        me: midnight_me(),
        session: Secret::new("resumed-tok-3".into()),
    });
    handle3.push_event(Event::ActiveMatch(dual_endpoint_assignment()));
    let at = tick(&mut clock3, 1_000_000);
    client3
        .on_coordinator_message(at, link3_resumed, b"resumed_after_lost_reply")
        .expect("deliver recovered handoff after lost Answer reply");
    let connects_after_lost_reply = client3
        .drain_host_commands()
        .iter()
        .filter(|c| matches!(c, HostCommand::Connect { .. }))
        .count();
    expect(
        (client3.phase(), connects_after_lost_reply),
        Expected::contract(
            "Accept whose reply was lost in a transient coordinator drop still auto-joins Event::ActiveMatch from Hero Demo",
            (Phase::Connecting, 1),
        ),
    );
}

fn mount_stock_settings(client: &mut PresentationClient, doc_id: u32) {
    let data = gemdota_testkit::panorama::install();
    let stock = data.mount(
        gemdota_ui::DocumentId::new(doc_id).expect("doc id"),
        gemdota_ui::Viewport::new(1280, 720).expect("viewport"),
        gemdota_ui::UiTime::ZERO,
    );
    let caps = MenuCapabilities::default();
    let settings = gemdota_ui::menu::Settings::mount(stock, |k| {
        gemdota_client::menu::accept_setting_key(k, &caps)
    })
    .expect("mount stock Settings");
    client
        .mount_settings(settings, std::collections::BTreeMap::new())
        .expect("attach Settings");
}

pub(super) fn send_key(
    client: &mut PresentationClient,
    clock: &mut Clock<Manual>,
    code: &str,
    down: bool,
) {
    let at = tick(clock, 1_000_000);
    client
        .on_event(
            at,
            HostEvent::Key {
                code,
                modifiers: Modifiers::default(),
                down,
                repeat: false,
            },
        )
        .expect("key event");
}

#[test]
fn ready_check_decline_closes_immediately_even_when_service_stays_silent() {
    let (mut client, mut clock, handle, link) = league_client(7980, MenuCapabilities::default());
    mount_stock_settings(&mut client, 7996);
    let queue = Queue {
        mode: Mode::AllPick,
        is_ranked: true,
    };
    handle.queue_reply(Ok(Answer::Done));
    click_panel(&mut client, &mut clock, "QueueAction3");
    drop(handle.take_recorded());

    let at = tick(&mut clock, 16_000_000);
    client
        .launch_demo(at, HeroId::SHADOW_FIEND)
        .expect("launch hero demo");
    step_frame(&mut client, &mut clock, 16_000_000);

    handle.push_event(Event::Offered(Offer {
        offer: OfferId(101),
        queue,
        answer_within: Duration::from_secs(30),
        accepted: 1,
        of: 2,
    }));
    let at = tick(&mut clock, 1_000_000);
    client
        .on_coordinator_message(at, link, b"offer_decline_silent")
        .expect("deliver offer");
    step_frame(&mut client, &mut clock, 16_000_000);
    expect(
        (
            panel_visible(&client, &["ReadyCheckDialog"]),
            client.wants_cursor_confine(),
        ),
        Expected::contract(
            "offer opens ReadyCheckDialog over Hero Demo and releases cursor confine",
            (true, false),
        ),
    );

    // Service confirms Decline and stays completely silent afterwards (no OfferFailed/SearchEnded).
    handle.queue_reply(Ok(Answer::Done));
    click_panel_path(&mut client, &mut clock, &["DeclineMatchButton"], 1);
    let declined_cmd = recorded_commands(&handle);

    // Even after 10 minutes of silence and a late duplicate update for the declined offer, the
    // modal stays closed and gameplay + Escape input work normally.
    step_frame(&mut client, &mut clock, 600_000_000_000);
    handle.push_event(Event::Offered(Offer {
        offer: OfferId(101),
        queue,
        answer_within: Duration::from_secs(30),
        accepted: 2,
        of: 2,
    }));
    let at = tick(&mut clock, 1_000_000);
    client
        .on_coordinator_message(at, link, b"late_update_for_declined")
        .expect("late update ignored");
    step_frame(&mut client, &mut clock, 16_000_000);

    send_key(&mut client, &mut clock, "Escape", true);
    send_key(&mut client, &mut clock, "Escape", false);
    step_frame(&mut client, &mut clock, 16_000_000);
    let settings_opened = client.settings_open();
    send_key(&mut client, &mut clock, "Escape", true);
    send_key(&mut client, &mut clock, "Escape", false);
    step_frame(&mut client, &mut clock, 16_000_000);
    let settings_closed = !client.settings_open();

    let before_pan = client.camera().focus_at(clock.now().expect("now")).x;
    send_key(&mut client, &mut clock, "ArrowRight", true);
    for _ in 0..10 {
        step_frame(&mut client, &mut clock, 16_000_000);
    }
    send_key(&mut client, &mut clock, "ArrowRight", false);
    let after_pan = client.camera().focus_at(clock.now().expect("now")).x;

    expect(
        (
            declined_cmd,
            client.pending_offer().is_none(),
            client.wants_cursor_confine(),
            settings_opened,
            settings_closed,
            after_pan > before_pan,
        ),
        Expected::contract(
            "Declining an offer closes modal immediately even if service stays silent, and restores Escape and gameplay keys",
            (
                vec![CoordinatorCommand::Answer {
                    offer: OfferId(101),
                    accepts: false,
                }],
                true,
                true,
                true,
                true,
                true,
            ),
        ),
    );
}

#[test]
fn ready_check_expires_automatically_after_deadline_plus_grace_with_silent_service() {
    let (mut client, mut clock, handle, link) = league_client(7985, MenuCapabilities::default());
    mount_stock_settings(&mut client, 7997);
    let queue = Queue {
        mode: Mode::AllPick,
        is_ranked: true,
    };
    handle.queue_reply(Ok(Answer::Done));
    click_panel(&mut client, &mut clock, "QueueAction3");
    drop(handle.take_recorded());

    let at = tick(&mut clock, 16_000_000);
    client
        .launch_demo(at, HeroId::SHADOW_FIEND)
        .expect("launch hero demo");
    step_frame(&mut client, &mut clock, 16_000_000);

    // 1. Unanswered offer with silent service stays open during grace (32s) and auto-closes once
    //    answer_within (30s) + grace (5s) elapses.
    handle.push_event(Event::Offered(Offer {
        offer: OfferId(102),
        queue,
        answer_within: Duration::from_secs(30),
        accepted: 1,
        of: 2,
    }));
    let at = tick(&mut clock, 1_000_000);
    client
        .on_coordinator_message(at, link, b"offer_timeout")
        .expect("deliver offer");
    step_frame(&mut client, &mut clock, 16_000_000);

    step_frame(&mut client, &mut clock, 32_000_000_000);
    let open_during_grace = client.pending_offer().is_some() && !client.wants_cursor_confine();

    step_frame(&mut client, &mut clock, 4_000_000_000);
    let closed_after_grace = client.pending_offer().is_none() && client.wants_cursor_confine();

    send_key(&mut client, &mut clock, "Escape", true);
    send_key(&mut client, &mut clock, "Escape", false);
    step_frame(&mut client, &mut clock, 16_000_000);
    let escape_works = client.settings_open();
    send_key(&mut client, &mut clock, "Escape", true);
    send_key(&mut client, &mut clock, "Escape", false);
    step_frame(&mut client, &mut clock, 16_000_000);

    // 2. Accepted offer whose service stalls afterwards also auto-closes at answer_within + grace.
    handle.push_event(Event::Offered(Offer {
        offer: OfferId(103),
        queue,
        answer_within: Duration::from_secs(20),
        accepted: 1,
        of: 2,
    }));
    let at = tick(&mut clock, 1_000_000);
    client
        .on_coordinator_message(at, link, b"offer_accept_stalled")
        .expect("deliver second offer");
    step_frame(&mut client, &mut clock, 16_000_000);
    handle.queue_reply(Ok(Answer::Done));
    click_panel_path(&mut client, &mut clock, &["AcceptMatchButton"], 1);
    step_frame(&mut client, &mut clock, 26_000_000_000);

    expect(
        (
            open_during_grace,
            closed_after_grace,
            escape_works,
            client.pending_offer().is_none(),
            client.wants_cursor_confine(),
        ),
        Expected::contract(
            "stalled ready-check modal expires automatically after answer_within + grace and restores input",
            (true, true, true, true, true),
        ),
    );
}

#[test]
fn ready_check_releases_held_pan_and_scoreboard_keys_in_hero_demo() {
    let (mut client, mut clock, handle, link) = league_client(7990, MenuCapabilities::default());
    let queue = Queue {
        mode: Mode::AllPick,
        is_ranked: true,
    };
    handle.queue_reply(Ok(Answer::Done));
    click_panel(&mut client, &mut clock, "QueueAction3");
    drop(handle.take_recorded());

    let at = tick(&mut clock, 16_000_000);
    client
        .launch_demo(at, HeroId::SHADOW_FIEND)
        .expect("launch hero demo");
    for _ in 0..4 {
        step_frame(&mut client, &mut clock, 16_000_000);
    }

    // Hold Right Arrow and Scoreboard (`) in Hero Demo and confirm camera pans & scoreboard opens.
    let focus_start = client.camera().focus_at(clock.now().expect("now"));
    send_key(&mut client, &mut clock, "ArrowRight", true);
    send_key(&mut client, &mut clock, "Backquote", true);
    for _ in 0..12 {
        step_frame(&mut client, &mut clock, 16_000_000);
    }
    let focus_while_panning = client.camera().focus_at(clock.now().expect("now"));
    let scores_before_offer = client.scores_open();

    // Offer arrives while both keys are still held down.
    handle.push_event(Event::Offered(Offer {
        offer: OfferId(104),
        queue,
        answer_within: Duration::from_secs(30),
        accepted: 1,
        of: 2,
    }));
    let at = tick(&mut clock, 1_000_000);
    client
        .on_coordinator_message(at, link, b"offer_while_held")
        .expect("deliver offer while keys held");
    step_frame(&mut client, &mut clock, 16_000_000);
    let modal_shown = panel_visible(&client, &["ReadyCheckDialog"]);
    let scores_during_offer = client.scores_open();

    // Release both keys while the ready-check modal is visible, then close the offer.
    send_key(&mut client, &mut clock, "ArrowRight", false);
    send_key(&mut client, &mut clock, "Backquote", false);
    handle.push_event(Event::OfferFailed {
        offer: OfferId(104),
        still_searching: true,
    });
    let at = tick(&mut clock, 1_000_000);
    client
        .on_coordinator_message(at, link, b"offer_failed_after_release")
        .expect("deliver offer failed");
    step_frame(&mut client, &mut clock, 16_000_000);

    // Advance 0.5 s with no keys held: camera MUST NOT keep panning and scoreboard MUST stay closed.
    let focus_after_close = client.camera().focus_at(clock.now().expect("now"));
    for _ in 0..32 {
        step_frame(&mut client, &mut clock, 16_000_000);
    }
    let focus_half_second_later = client.camera().focus_at(clock.now().expect("now"));

    expect(
        (
            focus_while_panning.x > focus_start.x,
            scores_before_offer,
            modal_shown,
            scores_during_offer,
            client.pending_offer().is_none(),
            focus_half_second_later == focus_after_close,
            client.scores_open(),
        ),
        Expected::contract(
            "ready-check modal releases held pan and scoreboard keys so camera stops panning and scoreboard stays closed",
            (true, true, true, false, true, true, false),
        ),
    );
}

/// Pure-Rust CRC-32 used to assemble valid `256x256` indexed wire PNG fixtures without external crates.
fn png_crc32(bytes: &[u8]) -> u32 {
    /// Exponents of the IEEE 802.3 / PNG CRC-32 generator polynomial.
    const POWERS: [u32; 14] = [0, 1, 2, 4, 5, 7, 8, 10, 11, 12, 16, 22, 23, 26];
    let poly = POWERS.iter().fold(0u32, |sum, p| sum | (1 << (31 - p)));
    let bit = |sum: u32, _| (sum >> 1) ^ (poly & (sum & 1).wrapping_neg());
    let byte = |sum: u32, b: &u8| (0..8).fold(sum ^ u32::from(*b), bit);
    !bytes.iter().fold(!0u32, byte)
}

pub(super) fn png_chunk(kind: &[u8; 4], data: &[u8]) -> Vec<u8> {
    let mut body = Vec::with_capacity(4 + data.len());
    body.extend_from_slice(kind);
    body.extend_from_slice(data);
    let mut out = Vec::with_capacity(12 + data.len());
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(&body);
    out.extend_from_slice(&png_crc32(&body).to_be_bytes());
    out
}

/// Encodes a valid `256x256` 8-bit indexed solid-color PNG accepted by `Avatar::from_wire`.
pub(super) fn solid_wire_avatar_png(rgb: [u8; 3]) -> gemdota_coordinator::AvatarBytes {
    /// Standard 8-byte PNG signature.
    const PNG_SIG: [u8; 8] = *b"\x89PNG\r\n\x1a\n";
    /// Valid zlib stream expanding to exactly `256 * (1 + 256) = 65,792` zero bytes (all palette index 0).
    const ZERO_SCANLINES_ZLIB: [u8; 84] = [
        120, 218, 237, 193, 1, 1, 0, 0, 0, 128, 144, 254, 175, 238, 8, 10, 0, 0, 0, 0, 0, 0, 0, 0,
        0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
        0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 24, 1, 15, 0, 1,
    ];
    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&256u32.to_be_bytes());
    ihdr.extend_from_slice(&256u32.to_be_bytes());
    ihdr.extend_from_slice(&[8, 3, 0, 0, 0]);
    let mut out = PNG_SIG.to_vec();
    out.extend(png_chunk(b"IHDR", &ihdr));
    out.extend(png_chunk(b"PLTE", &rgb));
    out.extend(png_chunk(b"IDAT", &ZERO_SCANLINES_ZLIB));
    out.extend(png_chunk(b"IEND", &[]));
    gemdota_coordinator::AvatarBytes::new(out).expect("valid bounded solid PNG")
}

/// Builds a bounded (< 400 byte) PNG whose valid zlib stream expands past the `262,400`-byte
/// scanline ceiling (`327,936` bytes) to verify decompression-bomb rejection over the wire.
pub(super) fn decompression_bomb_wire_png() -> Vec<u8> {
    const PNG_SIG: [u8; 8] = *b"\x89PNG\r\n\x1a\n";
    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&256u32.to_be_bytes());
    ihdr.extend_from_slice(&256u32.to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
    let mut idat = vec![0u8; 340];
    idat[..17].copy_from_slice(&[
        120, 218, 237, 193, 49, 1, 0, 0, 0, 194, 160, 245, 79, 237, 111, 6, 160,
    ]);
    idat[334..].copy_from_slice(&[128, 55, 1, 75, 0, 1]);
    let mut out = PNG_SIG.to_vec();
    out.extend(png_chunk(b"IHDR", &ihdr));
    out.extend(png_chunk(b"IDAT", &idat));
    out.extend(png_chunk(b"IEND", &[]));
    out
}

pub(super) fn panel_avatar_bound(client: &PresentationClient, path: &[&str]) -> bool {
    panel_avatar_image(client, path).is_some()
}

fn panel_avatar_image(client: &PresentationClient, path: &[&str]) -> Option<gemdota_ui::Image> {
    let ui = client.active_ui().expect("active ui");
    let mut node = ui.root();
    for segment in path {
        node = ui.resolve(node, segment).expect("resolve panel path");
    }
    ui.descendants(node)
        .expect("descendants")
        .iter()
        .find(|p| p.kind == "Image" && p.name.as_deref() == Some("AvatarImage"))
        .and_then(|p| p.image.clone())
        .filter(|img| {
            matches!(
                img.source(),
                gemdota_ui::ImageSource::Live(name) if name.as_ref() == "avatars"
            )
        })
}

pub(super) fn panel_avatar_size(client: &PresentationClient, path: &[&str]) -> Option<[u16; 2]> {
    panel_avatar_image(client, path)?.dimensions()
}

/// Samples the center RGB pixel of the dynamic `"avatars"` sheet cell bound to `path`.
pub(super) fn panel_avatar_cell_rgb(
    client: &mut PresentationClient,
    clock: &mut Clock<Manual>,
    path: &[&str],
) -> Option<[u8; 3]> {
    let img = panel_avatar_image(client, path)?;
    let [u0, v0, u1, v1] = img.uv_q16()?;
    let at = tick(clock, 1_000_000);
    let frame = client.build_draw_frame(at).expect("build draw frame")?;
    let pic = frame
        .draw
        .overlay
        .offscreen
        .films
        .iter()
        .flatten()
        .find(|pic| pic.size == [512, 512])?;
    let w = pic.size[0] as usize;
    let h = pic.size[1] as usize;
    let cx = (((u64::from(u0) + u64::from(u1)) / 2) * w as u64 / 65_536) as usize;
    let cy = (((u64::from(v0) + u64::from(v1)) / 2) * h as u64 / 65_536) as usize;
    let base = (cy * w + cx) * 4;
    Some([pic.pixels[base], pic.pixels[base + 1], pic.pixels[base + 2]])
}

pub(super) fn pointer_event(
    client: &mut PresentationClient,
    clock: &mut Clock<Manual>,
    gesture: Gesture,
    pixel: [u32; 2],
) {
    let at = tick(clock, 1_000_000);
    client
        .on_event(
            at,
            HostEvent::Pointer {
                source: Pointer::Mouse,
                gesture,
                pixel,
                shift: false,
            },
        )
        .expect("pointer event");
    step_frame(client, clock, 16_000_000);
}

#[test]
fn ready_check_opening_releases_hud_minimap_drag_capture() {
    let (mut client, mut clock, handle, link) = league_client(8010, MenuCapabilities::default());
    let data = gemdota_testkit::panorama::install();
    let hud_stock = data.mount(
        gemdota_ui::DocumentId::new(8019).expect("doc id"),
        gemdota_ui::Viewport::new(1280, 720).expect("viewport"),
        gemdota_ui::UiTime::ZERO,
    );
    let mut match_hud = gemdota_engine::api::MatchHud::new(
        gemdota_ui::hud::Hud::with_history(hud_stock, 6, &[], 8).expect("hud"),
    );
    match_hud.set_minimap(None, Some([-8192, -8192, 16384, 16384]));
    client
        .mount_hud(match_hud, Vec::new(), std::collections::BTreeMap::new())
        .expect("mount hud with minimap bounds");
    let queue = Queue {
        mode: Mode::AllPick,
        is_ranked: true,
    };
    handle.queue_reply(Ok(Answer::Done));
    click_panel(&mut client, &mut clock, "QueueAction3");
    drop(handle.take_recorded());

    let at = tick(&mut clock, 16_000_000);
    client
        .launch_demo(at, HeroId::SHADOW_FIEND)
        .expect("launch hero demo");
    for _ in 0..4 {
        step_frame(&mut client, &mut clock, 16_000_000);
    }

    let ui = client.active_ui().expect("hud ui");
    let map_id = ui.resolve(ui.root(), "minimap").expect("minimap panel");
    let bounds = ui.panel(map_id).expect("minimap").geometry.bounds();
    let phys = ui.viewport().physical(bounds);
    let corner_a = [
        ((i64::from(phys[0].raw()) + i64::from(phys[2].raw()) / 4) / 64).max(0) as u32,
        ((i64::from(phys[1].raw()) + i64::from(phys[3].raw()) / 4) / 64).max(0) as u32,
    ];
    let corner_b = [
        ((i64::from(phys[0].raw()) + i64::from(phys[2].raw()) * 3 / 4) / 64).max(0) as u32,
        ((i64::from(phys[1].raw()) + i64::from(phys[3].raw()) * 3 / 4) / 64).max(0) as u32,
    ];

    // Press and hold mouse on the minimap so the HUD router captures the pointer for camera drag.
    let focus_start = client.camera().focus_at(clock.now().expect("now"));
    pointer_event(&mut client, &mut clock, Gesture::Move, corner_a);
    pointer_event(&mut client, &mut clock, Gesture::Down, corner_a);
    let focus_after_down = client.camera().focus_at(clock.now().expect("now"));

    // Ready-check modal opens while mouse button is still held down on minimap.
    handle.push_event(Event::Offered(Offer {
        offer: OfferId(201),
        queue,
        answer_within: Duration::from_secs(30),
        accepted: 1,
        of: 2,
    }));
    let at = tick(&mut clock, 1_000_000);
    client
        .on_coordinator_message(at, link, b"offer_during_minimap_drag")
        .expect("deliver offer");
    step_frame(&mut client, &mut clock, 16_000_000);
    let modal_visible = panel_visible(&client, &["ReadyCheckDialog"]);

    // Release button while modal is up, then close modal.
    pointer_event(&mut client, &mut clock, Gesture::Up, corner_a);
    handle.push_event(Event::OfferFailed {
        offer: OfferId(201),
        still_searching: true,
    });
    let at = tick(&mut clock, 1_000_000);
    client
        .on_coordinator_message(at, link, b"offer_failed_after_minimap")
        .expect("close offer");
    step_frame(&mut client, &mut clock, 16_000_000);

    // Moving mouse across minimap with no button held MUST NOT drag the camera.
    let focus_before_hover = client.camera().focus_at(clock.now().expect("now"));
    pointer_event(&mut client, &mut clock, Gesture::Move, corner_b);
    let focus_after_hover = client.camera().focus_at(clock.now().expect("now"));

    expect(
        (
            focus_after_down != focus_start,
            modal_visible,
            focus_after_down == focus_before_hover,
            focus_after_hover == focus_before_hover,
        ),
        Expected::contract(
            "ready-check opening releases HUD minimap drag capture so later hover does not drag camera",
            (true, true, true, true),
        ),
    );
}

#[test]
fn excessive_ready_check_offer_deadline_is_capped_and_expires() {
    let (mut client, mut clock, handle, link) = league_client(8020, MenuCapabilities::default());
    let queue = Queue {
        mode: Mode::AllPick,
        is_ranked: true,
    };
    handle.queue_reply(Ok(Answer::Done));
    click_panel(&mut client, &mut clock, "QueueAction3");
    drop(handle.take_recorded());

    handle.push_event(Event::Offered(Offer {
        offer: OfferId(202),
        queue,
        answer_within: Duration::from_millis(u64::from(u32::MAX)),
        accepted: 1,
        of: 2,
    }));
    let at = tick(&mut clock, 1_000_000);
    client
        .on_coordinator_message(at, link, b"huge_deadline_offer")
        .expect("deliver huge offer");
    step_frame(&mut client, &mut clock, 16_000_000);
    let opened = panel_visible(&client, &["ReadyCheckDialog"]);
    let capped_deadline = client
        .pending_offer()
        .is_some_and(|offer| offer.answer_within <= Duration::from_secs(120));

    // Advance 121s: still inside 120s + 5s grace. Advance another 5s: modal expires cleanly.
    step_frame(&mut client, &mut clock, 121_000_000_000);
    let still_open_in_grace = client.pending_offer().is_some();
    step_frame(&mut client, &mut clock, 5_000_000_000);

    expect(
        (
            opened,
            capped_deadline,
            still_open_in_grace,
            client.pending_offer().is_none(),
        ),
        Expected::contract(
            "u32::MAX ms ready-check deadline is clamped to 120s and expires cleanly after grace",
            (true, true, true, true),
        ),
    );
}

#[test]
fn multi_recovered_active_matches_deterministically_select_newest_match_id() {
    let make_match = |id: u64, key: u8| {
        let url = format!("wss://game.example.org:7421/m{id}");
        Assignment {
            match_id: Some(MatchId(id)),
            address: GameAddress::told_endpoints([(GameTransport::Wss, url.as_str())], false)
                .expect("valid endpoint"),
            nickname: "Midnight".into(),
            key: Some(SeatKey([key; 32])),
        }
    };

    let mut chosen = Vec::new();
    for (doc, order) in [(8030, [10u64, 42u64]), (8035, [42u64, 10u64])] {
        let (mut client, mut clock, handle, link) = league_client(doc, MenuCapabilities::default());
        handle.push_event(Event::ActiveMatch(make_match(order[0], 0x11)));
        handle.push_event(Event::ActiveMatch(make_match(order[1], 0x22)));
        let at = tick(&mut clock, 1_000_000);
        client
            .on_coordinator_message(at, link, b"multi_active_matches")
            .expect("deliver active matches");
        step_frame(&mut client, &mut clock, 16_000_000);
        chosen.push(client.held_seat().map(|seat| seat.address().to_owned()));
    }

    expect(
        chosen,
        Expected::contract(
            "both wire arrival orders deterministically pick newest MatchId 42",
            vec![
                Some("wss://game.example.org:7421/m42".to_owned()),
                Some("wss://game.example.org:7421/m42".to_owned()),
            ],
        ),
    );
}

#[test]
fn hidden_tab_web_client_defers_coordinator_redial_until_focus_return() {
    let mut web = WebClient::open_menu(1_000_000).expect("open web client");
    expect(
        (
            web.as_mut().restore_sessions(LEGACY_SESSIONS),
            web.restore_accounts(LEGACY_ACCOUNTS),
        ),
        Expected::contract("restore web accounts and session", (true, true)),
    );
    let _ = web.redials(1_016_000).expect("initial step");
    // Drain initial Dial (which closes cleanly in hostless test env) and resulting close event.
    let _ = web.take_host_commands();
    let _ = web.take_host_commands();

    // While hidden, no frame/redials calls occur: zero premature Dial commands are emitted.
    let mut hidden_dials = 0usize;
    for _ in 0..3 {
        let _ = web.take_host_commands();
        hidden_dials += web
            .as_mut()
            .drain_host_commands()
            .into_iter()
            .filter(|cmd| matches!(cmd, HostCommand::Dial { .. }))
            .count();
    }

    // Returning to visibility invokes `redials` past backoff and immediately redials.
    let _ = web.redials(6_000_000).expect("focus return redials");
    let woken_dials: Vec<String> = web
        .as_mut()
        .drain_host_commands()
        .into_iter()
        .filter_map(|cmd| match cmd {
            HostCommand::Dial { dial, .. } => Some(dial.url),
            _ => None,
        })
        .collect();
    expect(
        (hidden_dials, woken_dials.len()),
        Expected::contract(
            "zero coordinator redials while tab hidden; immediate redial on visibility return",
            (0, 1),
        ),
    );
}

fn scripted_ladder_row(
    id: u64,
    rank: u32,
    nick: &str,
    rating: i32,
) -> gemdota_coordinator::LadderRow {
    gemdota_coordinator::LadderRow {
        player: PlayerId(id),
        rank,
        nickname: nick.into(),
        rating,
        deviation: 52,
        games: 30,
        wins: 21,
        losses: 9,
    }
}

fn deliver_ladder_and_check_avatars(
    client: &mut PresentationClient,
    clock: &mut Clock<Manual>,
    handle: &ScriptHandle,
    link: LinkId,
    page: gemdota_coordinator::LadderPage,
) -> Vec<gemdota_coordinator::RequestId> {
    let ladder_reqs = handle.take_recorded();
    let ladder_req = ladder_reqs
        .iter()
        .rev()
        .find(|r| matches!(r.command, CoordinatorCommand::Ladder { .. }))
        .expect("ladder request")
        .request;
    handle.push_event(Event::Answered {
        request: ladder_req,
        result: Ok(Answer::Ladder(page)),
    });
    let at = tick(clock, 1_000_000);
    client
        .on_coordinator_message(at, link, b"ladder_page")
        .expect("deliver ladder page");
    step_frame(client, clock, 16_000_000);
    handle
        .take_recorded()
        .into_iter()
        .map(|r| r.request)
        .collect()
}

pub(super) fn deliver_msg(
    client: &mut PresentationClient,
    clock: &mut Clock<Manual>,
    link: LinkId,
    tag: &[u8],
) {
    let at = tick(clock, 1_000_000);
    client
        .on_coordinator_message(at, link, tag)
        .expect("deliver scripted message");
    step_frame(client, clock, 16_000_000);
}

fn verify_player_card_and_peer_removal(
    client: &mut PresentationClient,
    clock: &mut Clock<Manual>,
    handle: &ScriptHandle,
    link: LinkId,
    peer_v2: gemdota_coordinator::AvatarVersion,
) -> (bool, bool, bool, bool, bool, bool) {
    use gemdota_coordinator::{AvatarDelta, Group, LadderPage, PlayerCard};
    click_panel_path(client, clock, &["LadderRow0"], 2);
    let card_req = handle.take_recorded()[0].request;
    handle.push_event(Event::Answered {
        request: card_req,
        result: Ok(Answer::Player(PlayerCard {
            player: PlayerId(10),
            nickname: "AlphaPrime".into(),
            avatar: Some(peer_v2),
            ratings: vec![
                (
                    Mode::SoloMid,
                    scripted_ladder_row(10, 1, "AlphaPrime", 2420),
                ),
                (
                    Mode::AllPick,
                    scripted_ladder_row(10, 1, "AlphaPrime", 2610),
                ),
            ],
        })),
    });
    deliver_msg(client, clock, link, b"card_reply");
    let card_open = panel_visible(client, &["PlayerCardHost"]);
    let card_rgb = panel_avatar_cell_rgb(client, clock, &["PlayerCardHost"]);
    let card_size = panel_avatar_size(client, &["PlayerCardHost"]);
    let card_row0 = panel_text(client, &["PlayerCardRating0"]);
    let card_row1 = panel_text(client, &["PlayerCardRating1"]);
    let card_has_avatar = card_rgb == Some([50, 200, 90]) && card_size == Some([128, 128]);
    let card_has_ratings = card_row0 == ["Solo Mid", "#1", "2420", "±52", "30", "21-9"]
        && card_row1 == ["All Pick", "#1", "2610", "±52", "30", "21-9"];
    send_key(client, clock, "Escape", true);
    send_key(client, clock, "Escape", false);
    step_frame(client, clock, 16_000_000);
    let card_closed = !panel_visible(client, &["PlayerCardHost"]);

    // Peer removes avatar -> placeholder restored on revisit.
    click_panel_path(client, clock, &["LadderMode0"], 1);
    let rm_reqs = deliver_ladder_and_check_avatars(
        client,
        clock,
        handle,
        link,
        LadderPage {
            mode: Mode::SoloMid,
            group: Group::Bots,
            prefix: "Alpha".into(),
            rows: vec![scripted_ladder_row(10, 1, "AlphaPrime", 2420)],
            own: Some(scripted_ladder_row(1, 38, "Midnight", 1680)),
        },
    );
    handle.push_event(Event::Answered {
        request: rm_reqs[0],
        result: Ok(Answer::Avatars(vec![AvatarDelta {
            player: PlayerId(10),
            avatar: None,
        }])),
    });
    deliver_msg(client, clock, link, b"peer_av_removed");
    let peer_placeholder_restored = !panel_avatar_bound(client, &["LadderRow0"]);

    // Own RemoveAvatar clears own avatar placeholder cleanly.
    let at = tick(clock, 1_000_000);
    let own_rm_req = client
        .coordinator_ask(at, CoordinatorCommand::RemoveAvatar)
        .expect("ask remove avatar");
    drop(handle.take_recorded());
    handle.push_event(Event::Answered {
        request: own_rm_req,
        result: Ok(Answer::Done),
    });
    deliver_msg(client, clock, link, b"own_av_removed");
    let own_placeholder_restored = !panel_avatar_bound(client, &["LadderOwnRow"]);
    (
        card_open,
        card_has_avatar,
        card_has_ratings,
        card_closed,
        peer_placeholder_restored,
        own_placeholder_restored,
    )
}

#[test]
fn scripted_ladder_profile_card_and_remote_avatars_roundtrip() {
    use gemdota_coordinator::{
        AvatarData, AvatarDelta, AvatarQuery, AvatarVersion, Group, LadderPage,
    };
    let (mut client, mut clock, handle, link) = league_client(8040, MenuCapabilities::default());
    let (peer_v1, peer_v2, own_v1) = (
        AvatarVersion([0x31; 32]),
        AvatarVersion([0x32; 32]),
        AvatarVersion([0x41; 32]),
    );

    click_panel_path(&mut client, &mut clock, &["TopBarLearn"], 20);
    let av_reqs = deliver_ladder_and_check_avatars(
        &mut client,
        &mut clock,
        &handle,
        link,
        LadderPage {
            mode: Mode::SoloMid,
            group: Group::Humans,
            prefix: String::new(),
            rows: vec![
                scripted_ladder_row(10, 1, "Valkyrie", 2420),
                scripted_ladder_row(11, 2, "Obsidian", 2290),
            ],
            own: Some(scripted_ladder_row(1, 38, "Midnight", 1680)),
        },
    );
    handle.push_event(Event::Answered {
        request: av_reqs[0],
        result: Ok(Answer::Avatars(vec![
            AvatarDelta {
                player: PlayerId(10),
                avatar: Some(AvatarData {
                    version: peer_v1,
                    bytes: solid_wire_avatar_png([210, 60, 50]),
                }),
            },
            AvatarDelta {
                player: PlayerId(1),
                avatar: Some(AvatarData {
                    version: own_v1,
                    bytes: solid_wire_avatar_png([40, 140, 220]),
                }),
            },
        ])),
    });
    deliver_msg(&mut client, &mut clock, link, b"avatars_v1");
    let row0_avatar_loaded = panel_avatar_cell_rgb(&mut client, &mut clock, &["LadderRow0"])
        == Some([210, 60, 50])
        && panel_avatar_size(&client, &["LadderRow0"]) == Some([64, 64]);
    let own_avatar_loaded = panel_avatar_cell_rgb(&mut client, &mut clock, &["LadderOwnRow"])
        == Some([40, 140, 220])
        && panel_avatar_size(&client, &["FriendlistBottom"]) == Some([128, 128]);
    let own_rank_shown = panel_text(&client, &["LadderOwnRow"]).first().cloned();

    // Switch mode/group, search prefix, and drop an out-of-order stale Ladder reply.
    click_panel_path(&mut client, &mut clock, &["LadderMode1"], 1);
    let stale_req = handle.take_recorded()[0].request;
    click_panel_path(&mut client, &mut clock, &["BotsTab"], 1);
    type_into(&mut client, &mut clock, "LadderSearch", "Alpha");
    step_frame(&mut client, &mut clock, 200_000_000);
    let latest_req = handle
        .take_recorded()
        .into_iter()
        .rev()
        .find(|r| matches!(r.command, CoordinatorCommand::Ladder { .. }))
        .expect("latest prefix ladder req")
        .request;
    handle.push_event(Event::Answered {
        request: latest_req,
        result: Ok(Answer::Ladder(LadderPage {
            mode: Mode::AllPick,
            group: Group::Bots,
            prefix: "Alpha".into(),
            rows: vec![scripted_ladder_row(10, 1, "AlphaPrime", 2610)],
            own: Some(scripted_ladder_row(1, 38, "Midnight", 1680)),
        })),
    });
    handle.push_event(Event::Answered {
        request: stale_req,
        result: Ok(Answer::Ladder(LadderPage {
            mode: Mode::AllPick,
            group: Group::Humans,
            prefix: String::new(),
            rows: vec![scripted_ladder_row(99, 1, "StaleGhost", 9999)],
            own: None,
        })),
    });
    deliver_msg(&mut client, &mut clock, link, b"stale_drop");
    let row0_after_stale = panel_text(&client, &["LadderRow0"])
        .get(1)
        .cloned()
        .unwrap_or_default();

    let revisit_reqs = handle.take_recorded();
    let sent_cached = revisit_reqs.iter().any(|r| {
        matches!(
            &r.command,
            CoordinatorCommand::Avatars(qs) if qs.contains(&AvatarQuery {
                player: PlayerId(10),
                cached: Some(peer_v1),
            })
        )
    });
    handle.push_event(Event::Answered {
        request: revisit_reqs[0].request,
        result: Ok(Answer::Avatars(vec![AvatarDelta {
            player: PlayerId(10),
            avatar: Some(AvatarData {
                version: peer_v2,
                bytes: solid_wire_avatar_png([50, 200, 90]),
            }),
        }])),
    });
    deliver_msg(&mut client, &mut clock, link, b"peer_av_v2");

    let card_and_rm =
        verify_player_card_and_peer_removal(&mut client, &mut clock, &handle, link, peer_v2);
    expect(
        (
            row0_avatar_loaded,
            own_avatar_loaded,
            own_rank_shown.as_deref(),
            row0_after_stale.as_str(),
            sent_cached,
            card_and_rm,
        ),
        Expected::contract(
            "scripted ladder, own rank, stale drop, player card, conditional cached avatar fetch, update and removals all work",
            (
                true,
                true,
                Some("#38"),
                "AlphaPrime",
                true,
                (true, true, true, true, true, true),
            ),
        ),
    );
}

pub(super) fn panel_phys_rect(client: &PresentationClient, path: &[&str]) -> [u32; 4] {
    let ui = client.active_ui().expect("active ui");
    let mut node = ui.root();
    for segment in path {
        node = ui.resolve(node, segment).expect("resolve panel path");
    }
    let bounds = ui.panel(node).expect("panel").geometry.bounds();
    let phys = ui.viewport().physical(bounds);
    [
        (i64::from(phys[0].raw()) / 64).max(0) as u32,
        (i64::from(phys[1].raw()) / 64).max(0) as u32,
        (i64::from(phys[2].raw()) / 64).max(0) as u32,
        (i64::from(phys[3].raw()) / 64).max(0) as u32,
    ]
}

fn visible_ladder_rows(client: &PresentationClient, total: usize) -> Vec<usize> {
    let [_, top, _, height] = panel_phys_rect(client, &["LadderRows"]);
    let mut out = Vec::new();
    for idx in 0..total {
        let name = format!("LadderRow{idx}");
        if !panel_visible(client, &[&name]) {
            continue;
        }
        let [_, y, _, h] = panel_phys_rect(client, &[&name]);
        if y + h / 2 >= top && y + h / 2 < top + height {
            out.push(idx);
        }
    }
    out
}

fn player_rgb(player: PlayerId) -> [u8; 3] {
    let i = (player.0 % 200) as u8;
    [
        30u8.wrapping_add(i.wrapping_mul(7)) % 210 + 25,
        40u8.wrapping_add(i.wrapping_mul(13)) % 210 + 25,
        50u8.wrapping_add(i.wrapping_mul(19)) % 210 + 25,
    ]
}

fn answer_recorded_avatar_batches(
    client: &mut PresentationClient,
    clock: &mut Clock<Manual>,
    handle: &ScriptHandle,
    link: LinkId,
) -> usize {
    use gemdota_coordinator::{AvatarData, AvatarDelta, AvatarVersion};
    let mut answered = 0usize;
    for rec in handle.take_recorded() {
        let CoordinatorCommand::Avatars(queries) = rec.command else {
            continue;
        };
        answered += 1;
        let deltas: Vec<AvatarDelta> = queries
            .into_iter()
            .filter_map(|q| {
                let mut tag = [0u8; 32];
                tag[..8].copy_from_slice(&q.player.0.to_le_bytes());
                let ver = AvatarVersion(tag);
                (q.cached != Some(ver)).then(|| AvatarDelta {
                    player: q.player,
                    avatar: Some(AvatarData {
                        version: ver,
                        bytes: solid_wire_avatar_png(player_rgb(q.player)),
                    }),
                })
            })
            .collect();
        handle.push_event(Event::Answered {
            request: rec.request,
            result: Ok(Answer::Avatars(deltas)),
        });
        deliver_msg(client, clock, link, b"scroll_av_batch");
    }
    // Step enough frames to drain the per-frame avatar decode budget for a full 16-avatar batch.
    for _ in 0..10 {
        step_frame(client, clock, 16_000_000);
    }
    answered
}

fn scroll_ladder(client: &mut PresentationClient, clock: &mut Clock<Manual>, steps: i32) {
    let [x, y, w, h] = panel_phys_rect(client, &["LadderRows"]);
    let center = [x + w / 2, y + h / 2];
    pointer_event(client, clock, Gesture::Move, center);
    let at = tick(clock, 1_000_000);
    client
        .on_event(at, HostEvent::Wheel { steps })
        .expect("wheel scroll");
    for _ in 0..4 {
        step_frame(client, clock, 16_000_000);
    }
}

fn all_visible_rows_match_rgb(
    client: &mut PresentationClient,
    clock: &mut Clock<Manual>,
    rows: &[usize],
    base_player_id: u64,
) -> bool {
    !rows.is_empty()
        && rows.iter().all(|&idx| {
            let row = format!("LadderRow{idx}");
            panel_avatar_cell_rgb(client, clock, &[&row])
                == Some(player_rgb(PlayerId(base_player_id + idx as u64)))
        })
}

fn open_ladder_with_rows(
    client: &mut PresentationClient,
    clock: &mut Clock<Manual>,
    handle: &ScriptHandle,
    link: LinkId,
    count: u64,
    base_id: u64,
    prefix: &str,
) -> Vec<gemdota_coordinator::RequestId> {
    use gemdota_coordinator::{Group, LadderPage};
    let rows: Vec<_> = (0..count)
        .map(|i| {
            scripted_ladder_row(
                base_id + i,
                (i + 1) as u32,
                &format!("{prefix}_{:03}", i + 1),
                3000 - i as i32 * 5,
            )
        })
        .collect();
    click_panel_path(client, clock, &["TopBarLearn"], 20);
    deliver_ladder_and_check_avatars(
        client,
        clock,
        handle,
        link,
        LadderPage {
            mode: Mode::SoloMid,
            group: Group::Humans,
            prefix: String::new(),
            rows,
            own: None,
        },
    )
}

#[test]
fn ladder_scroll_100_rows_evicts_and_refetches_visible_avatars() {
    use gemdota_coordinator::{Group, LadderPage};
    let (mut client, mut clock, handle, link) = league_client(8050, MenuCapabilities::default());
    let rows: Vec<_> = (0..100u64)
        .map(|i| {
            scripted_ladder_row(
                1001 + i,
                (i + 1) as u32,
                &format!("Player_{:03}", i + 1),
                3000 - i as i32,
            )
        })
        .collect();
    click_panel_path(&mut client, &mut clock, &["TopBarLearn"], 20);
    let ladder_req = handle
        .take_recorded()
        .into_iter()
        .rev()
        .find(|r| matches!(r.command, CoordinatorCommand::Ladder { .. }))
        .expect("ladder req")
        .request;
    handle.push_event(Event::Answered {
        request: ladder_req,
        result: Ok(Answer::Ladder(LadderPage {
            mode: Mode::SoloMid,
            group: Group::Humans,
            prefix: String::new(),
            rows,
            own: None,
        })),
    });
    deliver_msg(&mut client, &mut clock, link, b"hundred_rows");
    let _ = answer_recorded_avatar_batches(&mut client, &mut clock, &handle, link);

    let top_visible = visible_ladder_rows(&client, 100);
    let top_initially_matched =
        all_visible_rows_match_rgb(&mut client, &mut clock, &top_visible, 1001);
    for _ in 0..40 {
        scroll_ladder(&mut client, &mut clock, -5);
        let _ = answer_recorded_avatar_batches(&mut client, &mut clock, &handle, link);
        if visible_ladder_rows(&client, 100).contains(&99) {
            break;
        }
    }
    let bottom_visible = visible_ladder_rows(&client, 100);
    let bottom_matched = bottom_visible.contains(&99)
        && all_visible_rows_match_rgb(&mut client, &mut clock, &bottom_visible, 1001);

    scroll_ladder(&mut client, &mut clock, 300);
    let refetch_batches = answer_recorded_avatar_batches(&mut client, &mut clock, &handle, link);
    let top_after = visible_ladder_rows(&client, 100);
    let top_repopulated = top_after == top_visible
        && all_visible_rows_match_rgb(&mut client, &mut clock, &top_after, 1001);

    expect(
        (
            top_initially_matched,
            bottom_matched,
            refetch_batches > 0,
            top_repopulated,
        ),
        Expected::contract(
            "scrolling a 100-row ladder to bottom and back re-requests evicted avatars and repopulates every visible row with exact colors",
            (true, true, true, true),
        ),
    );
}

#[test]
fn avatars_evicted_while_the_service_calls_them_unchanged_are_fetched_again() {
    let (mut client, mut clock, handle, link) = league_client(8052, MenuCapabilities::default());
    let page = || gemdota_coordinator::LadderPage {
        mode: Mode::SoloMid,
        group: gemdota_coordinator::Group::Humans,
        prefix: String::new(),
        rows: (0..100u64)
            .map(|i| scripted_ladder_row(1001 + i, i as u32 + 1, &format!("P_{i:03}"), 3000))
            .collect(),
        own: None,
    };
    click_panel_path(&mut client, &mut clock, &["TopBarLearn"], 20);
    let of_page = answer_ladder(&mut client, &mut clock, &handle, link, page());
    let _ = answer_recorded_avatar_batches(&mut client, &mut clock, &handle, link);
    let top = visible_ladder_rows(&client, 100);

    // The rows come again, and the service takes its time to say that no picture has changed.
    click_panel_path(&mut client, &mut clock, &["LadderMode0"], 0);
    let of_mode = answer_ladder(&mut client, &mut clock, &handle, link, page());
    expect(
        [of_page, of_mode],
        Expected::contract(
            "the page and the tab of the mode ask for the rows",
            [true; 2],
        ),
    );
    let held: Vec<_> = handle
        .take_recorded()
        .into_iter()
        .filter_map(|asked| match asked.command {
            CoordinatorCommand::Avatars(queries) => Some((asked.request, queries)),
            _ => None,
        })
        .collect();
    let asks_by_version = held
        .iter()
        .flat_map(|(_, queries)| queries)
        .filter(|query| query.cached.is_some())
        .count();
    while !visible_ladder_rows(&client, 100).contains(&99) {
        scroll_ladder(&mut client, &mut clock, -5);
        let _ = answer_recorded_avatar_batches(&mut client, &mut clock, &handle, link);
    }
    scroll_ladder(&mut client, &mut clock, 300);
    let _ = answer_recorded_avatar_batches(&mut client, &mut clock, &handle, link);
    let evicted = top
        .iter()
        .filter(|row| !panel_avatar_bound(&client, &[&format!("LadderRow{row}")]))
        .count();
    for (request, _) in held {
        handle.push_event(Event::Answered {
            request,
            result: Ok(Answer::Avatars(Vec::new())),
        });
    }
    deliver_msg(&mut client, &mut clock, link, b"unchanged");
    let _ = answer_recorded_avatar_batches(&mut client, &mut clock, &handle, link);
    expect(
        (
            asks_by_version >= top.len(),
            evicted == top.len(),
            visible_ladder_rows(&client, 100) == top,
            all_visible_rows_match_rgb(&mut client, &mut clock, &top, 1001),
        ),
        Expected::contract(
            "every row that lost its picture while the service was asked about it has it again",
            (true, true, true, true),
        ),
    );
}

/// Answers the last query for a ladder, if there is one.
fn answer_ladder(
    client: &mut PresentationClient,
    clock: &mut Clock<Manual>,
    handle: &ScriptHandle,
    link: LinkId,
    page: gemdota_coordinator::LadderPage,
) -> bool {
    let asked = handle.take_recorded().into_iter().rev();
    let mut ladders = asked.filter(|r| matches!(r.command, CoordinatorCommand::Ladder { .. }));
    let Some(ladder) = ladders.next() else {
        return false;
    };
    handle.push_event(Event::Answered {
        request: ladder.request,
        result: Ok(Answer::Ladder(page)),
    });
    deliver_msg(client, clock, link, b"ladder");
    true
}

/// What the service says at once in reply to a search takes effect with the key, not a frame later.
#[test]
fn enter_in_the_ladder_search_applies_a_match_assigned_with_the_reply() {
    let (mut client, mut clock, handle, _) = league_client(8053, MenuCapabilities::default());
    click_panel_path(&mut client, &mut clock, &["TopBarLearn"], 20);
    type_into(&mut client, &mut clock, "LadderSearch", "mid");
    drop(handle.take_recorded());
    drop(client.drain_host_commands());
    handle.queue_reaction(Reaction::Answer {
        result: Err(FaultKind::AlreadyPlaying.into()),
        events: vec![Event::Assigned(dual_endpoint_assignment())],
    });
    send_key(&mut client, &mut clock, "Enter", true);
    let asked: Vec<_> = recorded_commands(&handle);
    expect(
        (
            asked,
            connect_addresses(&client.drain_host_commands()),
            client.phase(),
        ),
        Expected::contract(
            "Enter asks for the prefix, and the match that comes with the reply is joined",
            (
                vec![CoordinatorCommand::Ladder {
                    mode: Mode::SoloMid,
                    group: gemdota_coordinator::Group::Humans,
                    prefix: "mid".into(),
                }],
                vec!["tls://game.example.org:20003".to_owned()],
                Phase::Connecting,
            ),
        ),
    );
}

#[test]
fn throttled_avatar_batch_honors_retry_after_and_recovers() {
    use gemdota_coordinator::Fault;
    let (mut client, mut clock, handle, link) = league_client(8055, MenuCapabilities::default());
    let av_reqs = open_ladder_with_rows(&mut client, &mut clock, &handle, link, 12, 2001, "Thr");
    handle.push_event(Event::Answered {
        request: av_reqs[0],
        result: Err(Fault {
            kind: FaultKind::Throttled,
            retry_after: Some(Duration::from_millis(500)),
        }),
    });
    deliver_msg(&mut client, &mut clock, link, b"av_throttled");
    let visible = visible_ladder_rows(&client, 12);
    let none_before_retry = visible
        .iter()
        .all(|&idx| !panel_avatar_bound(&client, &[&format!("LadderRow{idx}")]));

    for _ in 0..18 {
        step_frame(&mut client, &mut clock, 16_000_000);
    }
    let premature_retries = handle
        .take_recorded()
        .into_iter()
        .filter(|r| matches!(r.command, CoordinatorCommand::Avatars(_)))
        .count();

    for _ in 0..16 {
        step_frame(&mut client, &mut clock, 16_000_000);
    }
    let retry_batches = answer_recorded_avatar_batches(&mut client, &mut clock, &handle, link);
    let all_recovered = all_visible_rows_match_rgb(&mut client, &mut clock, &visible, 2001);

    expect(
        (
            none_before_retry,
            premature_retries,
            retry_batches > 0,
            all_recovered,
        ),
        Expected::contract(
            "throttled avatar batch waits for retry_after before re-requesting and recovers all visible avatars",
            (true, 0, true, true),
        ),
    );
}

fn click_pixel(client: &mut PresentationClient, clock: &mut Clock<Manual>, pixel: [u32; 2]) {
    for gesture in [Gesture::Move, Gesture::Down, Gesture::Up] {
        pointer_event(client, clock, gesture, pixel);
    }
}

#[test]
fn player_card_backdrop_blocks_clicks_on_ladder_rows_and_top_tabs() {
    use gemdota_coordinator::PlayerCard;
    let (mut client, mut clock, handle, link) = league_client(8060, MenuCapabilities::default());
    let _ = open_ladder_with_rows(&mut client, &mut clock, &handle, link, 10, 3000, "CardPeer");
    click_panel_path(&mut client, &mut clock, &["LadderRow0"], 2);
    let card_req = handle
        .take_recorded()
        .into_iter()
        .find(|r| matches!(r.command, CoordinatorCommand::Player(_)))
        .expect("initial player card request")
        .request;
    handle.push_event(Event::Answered {
        request: card_req,
        result: Ok(Answer::Player(PlayerCard {
            player: PlayerId(3000),
            nickname: "CardPeer_001".into(),
            avatar: None,
            ratings: vec![(
                Mode::SoloMid,
                scripted_ladder_row(3000, 1, "CardPeer_001", 3000),
            )],
        })),
    });
    deliver_msg(&mut client, &mut clock, link, b"card_open");

    let row5 = panel_phys_rect(&client, &["LadderRow5"]);
    let dialog = panel_phys_rect(&client, &["PlayerCardDialog"]);
    click_pixel(
        &mut client,
        &mut clock,
        [
            (row5[0] + 20).min(dialog[0].saturating_sub(12)),
            row5[1] + row5[3] / 2,
        ],
    );
    let leaked_player_reqs = handle
        .take_recorded()
        .into_iter()
        .filter(|r| matches!(r.command, CoordinatorCommand::Player(_)))
        .count();
    let still_peer0 = panel_visible(&client, &["PlayerCardHost"])
        && panel_text(&client, &["PlayerCardName"]) == vec!["CardPeer_001".to_owned()];

    let replays = panel_phys_rect(&client, &["TopBarReplays"]);
    click_pixel(
        &mut client,
        &mut clock,
        [replays[0] + replays[2] / 2, replays[1] + replays[3] / 2],
    );
    let stayed_on_ladder = client.dashboard_view() == DashboardView::Ladder
        && panel_visible(&client, &["PlayerCardHost"])
        && panel_text(&client, &["PlayerCardName"]) == vec!["CardPeer_001".to_owned()];

    click_panel_path(&mut client, &mut clock, &["ClosePlayerCard"], 2);
    let closed = !panel_visible(&client, &["PlayerCardHost"]);
    click_panel_path(&mut client, &mut clock, &["TopBarReplays"], 10);

    expect(
        (
            leaked_player_reqs,
            still_peer0,
            stayed_on_ladder,
            closed,
            client.dashboard_view() == DashboardView::Watch,
        ),
        Expected::contract(
            "player card backdrop blocks clicks over ladder rows and top tabs until closed",
            (0, true, true, true, true),
        ),
    );
}

fn verify_own_ratings_on_profile(
    client: &mut PresentationClient,
    clock: &mut Clock<Manual>,
    handle: &ScriptHandle,
    link: LinkId,
    login_profile_req: gemdota_coordinator::RequestId,
) -> (Vec<String>, Vec<String>, bool, bool) {
    use gemdota_coordinator::{MatchOver, PlayerCard};
    click_panel_path(client, clock, &["FriendlistBottom"], 30);
    let before_solo = panel_text(client, &["RatingSoloMid", "MMRValue"]);
    let before_all = panel_text(client, &["RatingAllPick", "MMRValue"]);

    handle.push_event(Event::Answered {
        request: login_profile_req,
        result: Ok(Answer::Player(PlayerCard {
            player: PlayerId(1),
            nickname: "Midnight".into(),
            avatar: None,
            ratings: vec![
                (Mode::SoloMid, scripted_ladder_row(1, 20, "Midnight", 1840)),
                (Mode::AllPick, scripted_ladder_row(1, 14, "Midnight", 1925)),
            ],
        })),
    });
    deliver_msg(client, clock, link, b"own_login_ratings");
    let synced_after_login = panel_text(client, &["RatingSoloMid", "MMRValue"])
        == vec!["1840".to_owned()]
        && panel_text(client, &["RatingAllPick", "MMRValue"]) == vec!["1925".to_owned()];

    handle.push_event(Event::MatchOver(MatchOver {
        match_id: MatchId(404),
        is_won: Some(true),
        rating: Some([1840, 1865]),
    }));
    deliver_msg(client, clock, link, b"match_over_sync");
    let match_over_req = handle
        .take_recorded()
        .into_iter()
        .find(|r| r.command == CoordinatorCommand::Player(PlayerId(1)))
        .expect("MatchOver requests own profile")
        .request;
    handle.push_event(Event::Answered {
        request: match_over_req,
        result: Ok(Answer::Player(PlayerCard {
            player: PlayerId(1),
            nickname: "Midnight".into(),
            avatar: None,
            ratings: vec![
                (Mode::SoloMid, scripted_ladder_row(1, 18, "Midnight", 1865)),
                (Mode::AllPick, scripted_ladder_row(1, 11, "Midnight", 1950)),
            ],
        })),
    });
    deliver_msg(client, clock, link, b"own_match_over_ratings");
    let synced_after_match = panel_text(client, &["RatingSoloMid", "MMRValue"])
        == vec!["1865".to_owned()]
        && panel_text(client, &["RatingAllPick", "MMRValue"]) == vec!["1950".to_owned()];
    (
        before_solo,
        before_all,
        synced_after_login,
        synced_after_match,
    )
}

fn press_escape(client: &mut PresentationClient, clock: &mut Clock<Manual>) {
    send_key(client, clock, "Escape", true);
    send_key(client, clock, "Escape", false);
    step_frame(client, clock, 16_000_000);
}

fn request_card_for_row(
    client: &mut PresentationClient,
    clock: &mut Clock<Manual>,
    handle: &ScriptHandle,
    row: &str,
    player: PlayerId,
) -> gemdota_coordinator::RequestId {
    click_panel_path(client, clock, &[row], 2);
    handle
        .take_recorded()
        .into_iter()
        .find(|r| r.command == CoordinatorCommand::Player(player))
        .expect("player card request")
        .request
}

fn verify_stale_player_card_replies(
    client: &mut PresentationClient,
    clock: &mut Clock<Manual>,
    handle: &ScriptHandle,
    link: LinkId,
) -> (bool, bool) {
    use gemdota_coordinator::PlayerCard;
    let _ = open_ladder_with_rows(client, clock, handle, link, 2, 10, "Peer");
    let stale_req = request_card_for_row(client, clock, handle, "LadderRow0", PlayerId(10));
    press_escape(client, clock);
    let fresh_req = request_card_for_row(client, clock, handle, "LadderRow1", PlayerId(11));
    handle.push_event(Event::Answered {
        request: fresh_req,
        result: Ok(Answer::Player(PlayerCard {
            player: PlayerId(11),
            nickname: "Beta".into(),
            avatar: None,
            ratings: vec![
                (Mode::AllPick, scripted_ladder_row(11, 1, "Beta", 2510)),
                (Mode::SoloMid, scripted_ladder_row(11, 2, "Beta", 2340)),
            ],
        })),
    });
    handle.push_event(Event::Answered {
        request: stale_req,
        result: Ok(Answer::Player(PlayerCard {
            player: PlayerId(10),
            nickname: "AlphaStale".into(),
            avatar: None,
            ratings: vec![(
                Mode::AllPick,
                scripted_ladder_row(10, 1, "AlphaStale", 2999),
            )],
        })),
    });
    deliver_msg(client, clock, link, b"fresh_then_stale_card");
    let fresh_kept = panel_text(client, &["PlayerCardName"]) == vec!["Beta".to_owned()]
        && panel_text(client, &["PlayerCardRating0"])
            == ["All Pick", "#1", "2510", "±52", "30", "21-9"]
        && panel_text(client, &["PlayerCardRating1"])
            == ["Solo Mid", "#2", "2340", "±52", "30", "21-9"];

    press_escape(client, clock);
    let closed_req = request_card_for_row(client, clock, handle, "LadderRow0", PlayerId(10));
    press_escape(client, clock);
    handle.push_event(Event::Answered {
        request: closed_req,
        result: Ok(Answer::Player(PlayerCard {
            player: PlayerId(10),
            nickname: "LateGhost".into(),
            avatar: None,
            ratings: vec![],
        })),
    });
    deliver_msg(client, clock, link, b"late_closed_card");
    (fresh_kept, !panel_visible(client, &["PlayerCardHost"]))
}

#[test]
fn stale_player_card_replies_rejected_and_own_ratings_sync_to_profile_page() {
    let (scripted, handle) = Scripted::new(&ACCOUNT_DESC);
    let scripted = scripted.with_dial(Dial {
        url: "wss://play.example.org:7070/control".into(),
        max_message_bytes: 4096,
    });
    let (mut client, mut clock) = make_client(
        vec![plain_server(), Box::new(scripted)],
        MenuCapabilities::default(),
        8065,
    );
    expect(
        (
            client.restore_sessions(LEGACY_SESSIONS),
            client.restore_accounts(LEGACY_ACCOUNTS),
        ),
        Expected::contract("restore sessions and accounts", (true, true)),
    );
    step_frame(&mut client, &mut clock, 16_000_000);
    let link = dial_links(&client.drain_host_commands())[0];
    handle.push_event(Event::Welcome {
        name: "League".into(),
        queues: vec![],
    });
    handle.push_event(Event::LoggedIn {
        me: midnight_me(),
        session: Secret::new("tok_midnight".into()),
    });
    deliver_msg(&mut client, &mut clock, link, b"login_with_own_sync");
    let login_profile_req = handle
        .take_recorded()
        .into_iter()
        .find(|r| r.command == CoordinatorCommand::Player(PlayerId(1)))
        .expect("LoggedIn requests own profile")
        .request;
    let (before_solo, before_all, synced_after_login, synced_after_match) =
        verify_own_ratings_on_profile(&mut client, &mut clock, &handle, link, login_profile_req);
    let (fresh_kept, stayed_closed) =
        verify_stale_player_card_replies(&mut client, &mut clock, &handle, link);

    expect(
        (
            before_solo,
            before_all,
            synced_after_login,
            synced_after_match,
            fresh_kept,
            stayed_closed,
        ),
        Expected::contract(
            "own ratings sync to Profile page after LoggedIn and MatchOver and stale/late Player Card replies are rejected",
            (
                vec!["UNCALIBRATED".to_owned()],
                vec!["UNCALIBRATED".to_owned()],
                true,
                true,
                true,
                true,
            ),
        ),
    );
}
