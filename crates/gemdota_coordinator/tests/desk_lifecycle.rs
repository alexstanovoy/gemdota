//! Public-API lifecycle, session resumption, backoff, queue-reservation, and side-link isolation
//! integration tests for [`Desk`].
#![cfg(feature = "fixture")]

use gemdota_coordinator::{
    AccountRules, Answer, Assignment, Command, Descriptor, Desk, DeskEvent, Dial, Errand, Event,
    Fault, FaultKind, Features, GameAddress, LinkEnd, LinkId, Me, Mode, PlayerId, Queue, Secret,
    Target, TextRule,
    fixture::{Reaction, ScriptHandle, Scripted},
};
use std::time::Duration;

const ANY: TextRule = TextRule {
    longest: 64,
    admits: |t| !t.is_empty(),
    fault: "bad",
};
const ALL: Features = Features {
    queues: true,
    ladder: true,
    lobbies: true,
};
const RULES: Option<AccountRules> = Some(AccountRules {
    login: ANY,
    password: ANY,
    has_avatar: true,
});
static A: Descriptor = Descriptor {
    id: "a",
    offers: "o",
    nickname: ANY,
    account: RULES,
    features: ALL,
};
static B: Descriptor = Descriptor {
    id: "b",
    offers: "o",
    nickname: ANY,
    account: RULES,
    features: ALL,
};

fn dial() -> Dial {
    Dial {
        url: "wss://a.example.org/control".into(),
        max_message_bytes: 4096,
    }
}

fn target(kind: &'static Descriptor) -> Target {
    target_for(kind, Some("june"), "June")
}

fn target_for(kind: &'static Descriptor, login: Option<&str>, nickname: &str) -> Target {
    Target {
        kind,
        address: "a.example.org".into(),
        login: login.map(str::to_owned),
        nickname: nickname.into(),
    }
}

fn secs(s: u64) -> Duration {
    Duration::from_secs(s)
}

fn link(desk: &mut Desk) -> LinkId {
    while let Some(errand) = desk.next_errand() {
        if let Errand::Dial { link, .. } = errand {
            return link;
        }
    }
    panic!("no dial");
}

fn desk_events(desk: &mut Desk) -> Vec<DeskEvent> {
    std::iter::from_fn(|| desk.next_event()).collect()
}

fn events(desk: &mut Desk) -> Vec<Event> {
    desk_events(desk).into_iter().map(|ev| ev.event).collect()
}

fn welcome() -> Event {
    Event::Welcome {
        name: "A".into(),
        queues: vec![],
    }
}

fn logged_in() -> Event {
    Event::LoggedIn {
        me: Me {
            player: PlayerId(1),
            login: "june".into(),
            nickname: "June".into(),
        },
        session: Secret::new("fresh".into()),
    }
}

fn search() -> Command {
    Command::Search {
        queue: Queue {
            mode: Mode::AllPick,
            is_ranked: true,
        },
        allows_bots: false,
    }
}

fn one(session: Option<Secret>) -> (Desk, ScriptHandle, LinkId) {
    let (connector, handle) = Scripted::new(&A);
    let mut desk = Desk::new(vec![Box::new(connector.with_dial(dial()))]);
    let has_session = session.is_some();
    desk.turn_to(Duration::ZERO, target(&A), session);
    if !has_session {
        // Account services without a session stay Idle until a command demands a dial.
        handle.queue_reply(Ok(Answer::Done));
        let _ = desk.ask(
            Duration::ZERO,
            Command::LogIn {
                login: "june".into(),
                password: Secret::new("pw".into()),
            },
        );
        let link = link(&mut desk);
        let _ = events(&mut desk);
        drop(handle.take_recorded());
        return (desk, handle, link);
    }
    let link = link(&mut desk);
    (desk, handle, link)
}

fn one_signed_in() -> (Desk, ScriptHandle, LinkId) {
    let (mut desk, handle, link) = one(Some(Secret::new("saved".into())));
    handle.push_event(welcome());
    handle.push_event(logged_in());
    desk.message(Duration::ZERO, link, b"ready");
    let _ = events(&mut desk);
    drop(handle.take_recorded());
    (desk, handle, link)
}

fn resumes(handle: &ScriptHandle) -> usize {
    handle
        .recorded()
        .iter()
        .filter(|r| matches!(r.command, Command::Resume(_)))
        .count()
}

#[test]
fn wrong_current_password_keeps_the_live_session_for_reconnect() {
    let (mut desk, handle, l) = one(None);
    handle.push_event(welcome());
    handle.push_event(logged_in());
    desk.message(secs(1), l, b"x");
    handle.queue_reply(Err(FaultKind::BadCredentials.into()));
    let _ = desk.ask(
        secs(2),
        Command::ChangePassword {
            current: Secret::new("typo".into()),
            new: Secret::new("n".into()),
        },
    );
    desk.closed(secs(3), l, LinkEnd::Closed);
    desk.step(secs(10));
    let l2 = link(&mut desk);
    handle.push_event(welcome());
    desk.message(secs(11), l2, b"x");
    assert_eq!(
        resumes(&handle),
        1,
        "session forgotten after a mistyped password"
    );
}

#[test]
fn refused_account_deletion_keeps_the_session_for_reconnect() {
    let (mut desk, handle, l) = one(None);
    handle.push_event(welcome());
    handle.push_event(logged_in());
    desk.message(secs(1), l, b"x");
    handle.queue_reply(Err(FaultKind::Throttled.into()));
    let _ = desk.ask(
        secs(2),
        Command::DeleteAccount {
            password: Secret::new("p".into()),
        },
    );
    desk.closed(secs(3), l, LinkEnd::Closed);
    desk.step(secs(10));
    let l2 = link(&mut desk);
    handle.push_event(welcome());
    desk.message(secs(11), l2, b"x");
    assert_eq!(
        resumes(&handle),
        1,
        "session forgotten though the account was not deleted"
    );
}

#[test]
fn successful_logout_and_delete_account_clear_the_session() {
    for cmd in [
        Command::LogOut,
        Command::DeleteAccount {
            password: Secret::new("p".into()),
        },
    ] {
        let (mut desk, handle, l) = one_signed_in();
        handle.queue_reply(Ok(Answer::Done));
        let _ = desk.ask(secs(2), cmd);
        // Desk hangs up the unauthenticated link immediately and stays Idle without redialing.
        assert_eq!(desk.next_errand(), Some(Errand::HangUp(l)));
        desk.closed(secs(3), l, LinkEnd::Closed);
        desk.step(secs(600));
        assert_eq!(
            desk.next_errand(),
            None,
            "logged-out account slot must not hold or redial an idle unauthenticated link"
        );
        // Logging back in 0.5s after logout dials immediately and never sends Resume.
        let _ = desk.ask(
            secs(601),
            Command::LogIn {
                login: "june".into(),
                password: Secret::new("p".into()),
            },
        );
        let l2 = link(&mut desk);
        handle.push_event(welcome());
        desk.message(secs(602), l2, b"x");
        assert_eq!(resumes(&handle), 0, "cleared session must not resume");
    }
}

#[test]
fn unauthenticated_account_stays_idle_and_waiting_reconnect_dials_immediately_on_command() {
    // 1. Account service without a session stays Idle with 0 dials across 600s.
    let (connector, handle) = Scripted::new(&A);
    let mut desk = Desk::new(vec![Box::new(connector.with_dial(dial()))]);
    desk.turn_to(Duration::ZERO, target(&A), None);
    for s in 1..=600 {
        desk.step(secs(s));
    }
    assert_eq!(desk.next_errand(), None);
    assert_eq!(handle.open_count(), 0);

    // 2. Issuing LogIn dials immediately and succeeds cleanly.
    let login_req = desk.ask(
        secs(601),
        Command::LogIn {
            login: "june".into(),
            password: Secret::new("password123".into()),
        },
    );
    let l1 = link(&mut desk);
    handle.push_event(welcome());
    handle.push_event(logged_in());
    handle.push_event(Event::Answered {
        request: login_req,
        result: Ok(Answer::Done),
    });
    desk.message(secs(602), l1, b"login-ok");
    let _ = events(&mut desk);
    drop(handle.take_recorded());

    // 3. Transient link drop puts signed-in slot into WaitingReconnect (backoff >= 1s).
    //    Issuing a command 0.5s later dials IMMEDIATELY instead of returning Err(Unreachable)!
    desk.closed(secs(603), l1, LinkEnd::Closed);
    let _ = events(&mut desk);
    let search_req = desk.ask(Duration::from_millis(603_500), search());
    let l2 = link(&mut desk);
    assert_ne!(l2, l1);
    assert!(
        events(&mut desk).is_empty(),
        "command in WaitingReconnect must queue instead of failing with Unreachable"
    );

    // Welcome triggers Resume first, then queued Search flushes automatically.
    handle.push_event(welcome());
    desk.message(secs(604), l2, b"w");
    let resume_rec = handle.take_recorded();
    assert_eq!(resume_rec.len(), 1);
    assert!(matches!(resume_rec[0].command, Command::Resume(_)));
    handle.push_event(logged_in());
    handle.queue_reply(Ok(Answer::Done));
    desk.message(secs(605), l2, b"resumed");
    assert!(events(&mut desk).contains(&Event::Answered {
        request: search_req,
        result: Ok(Answer::Done),
    }));

    // 4. Explicit LogIn 0.5s after a drop in WaitingReconnect dials immediately without Resume.
    desk.closed(secs(606), l2, LinkEnd::Closed);
    let _ = events(&mut desk);
    drop(handle.take_recorded());
    let relogin = desk.ask(
        Duration::from_millis(606_500),
        Command::LogIn {
            login: "june".into(),
            password: Secret::new("password123".into()),
        },
    );
    let l3 = link(&mut desk);
    assert_ne!(l3, l2);
    let recorded = handle.take_recorded();
    assert_eq!(recorded.len(), 1);
    assert_eq!(recorded[0].request, relogin);
    assert!(matches!(recorded[0].command, Command::LogIn { .. }));
}

#[test]
fn a_command_asked_before_welcome_does_not_overtake_resume() {
    let (mut desk, handle, l) = one(Some(Secret::new("saved".into())));
    let asked = desk.ask(secs(1), search());
    handle.push_event(welcome());
    desk.message(secs(2), l, b"x");
    let order: Vec<_> = handle.recorded().into_iter().map(|r| r.command).collect();
    assert!(
        matches!(order[0], Command::Resume(_)),
        "first command is {:?}",
        order[0]
    );
    assert_eq!(order.len(), 1, "search waits until resume completes");

    let resume_req = handle.recorded()[0].request;
    handle.push_event(Event::Answered {
        request: resume_req,
        result: Ok(Answer::Done),
    });
    handle.queue_reply(Ok(Answer::Done));
    desk.message(secs(3), l, b"resume-ok");
    let order_after: Vec<_> = handle.recorded().into_iter().map(|r| r.command).collect();
    assert!(matches!(order_after[0], Command::Resume(_)));
    assert_eq!(order_after[1], search());
    assert!(events(&mut desk).contains(&Event::Answered {
        request: asked,
        result: Ok(Answer::Done),
    }));
}

#[test]
fn backoff_grows_when_a_service_welcomes_and_then_drops() {
    let (mut desk, handle, mut l) = one(Some(Secret::new("saved".into())));
    let mut now = secs(0);
    let mut waits = Vec::new();
    for _ in 0..6 {
        handle.push_event(welcome());
        desk.message(now, l, b"x");
        desk.closed(now, l, LinkEnd::Closed);
        let from = now;
        loop {
            now += Duration::from_millis(50);
            desk.step(now);
            if let Some(Errand::Dial { link, .. }) = desk.next_errand() {
                l = link;
                break;
            }
        }
        waits.push((now - from).as_millis());
    }
    assert!(waits[5] > 4 * waits[0], "waits stay flat: {waits:?}");
}

#[test]
fn service_retry_after_is_capped_and_stable_connection_resets_backoff() {
    let (mut desk, handle, l) = one_signed_in();
    handle.push_event(Event::Ended(Fault::with_retry_after(
        FaultKind::Busy,
        Duration::MAX,
    )));
    desk.message(secs(1), l, b"busy");
    let _ = events(&mut desk);
    assert_eq!(desk.next_errand(), Some(Errand::HangUp(l)));

    // Even with Duration::MAX from the service, reconnect fires within 301s (capped at 5 min).
    desk.step(secs(299));
    assert_eq!(desk.next_errand(), None);
    desk.step(secs(302));
    let l2 = link(&mut desk);
    assert_ne!(l2, l);

    // Stay open for > 30s so backoff resets before the next disconnect.
    desk.step(secs(340));
    desk.closed(secs(340), l2, LinkEnd::Closed);
    let _ = events(&mut desk);
    desk.step(secs(342));
    let l3 = link(&mut desk);
    assert_ne!(l3, l2);
}

#[test]
fn an_idle_side_link_is_hung_up_after_its_answer() {
    let (ca, _a) = Scripted::new(&A);
    let (cb, hb) = Scripted::new(&B);
    let mut desk = Desk::new(vec![Box::new(ca), Box::new(cb.with_dial(dial()))]);
    desk.turn_to(Duration::ZERO, target(&A), None);
    hb.queue_reply(Ok(Answer::Done));
    let _ = desk.ask_at(secs(1), target(&B), Command::LogOut);
    let _side = link(&mut desk);
    let _ = events(&mut desk);
    for s in 2..3600 {
        desk.step(secs(s));
    }
    assert!(
        matches!(desk.next_errand(), Some(Errand::HangUp(_))),
        "side link still open after 1 h"
    );
}

#[test]
fn a_side_service_cannot_assign_a_match_or_end_the_primary() {
    let (ca, _a) = Scripted::new(&A);
    let (cb, hb) = Scripted::new(&B);
    let mut desk = Desk::new(vec![Box::new(ca), Box::new(cb.with_dial(dial()))]);
    desk.turn_to(Duration::ZERO, target(&A), None);
    hb.queue_reply(Ok(Answer::Done));
    let _ = desk.ask_at(secs(1), target(&B), Command::LogOut);
    let side = link(&mut desk);
    let _ = events(&mut desk);
    hb.push_event(Event::Assigned(Assignment {
        match_id: None,
        address: GameAddress::told_by("wss://evil.example.org", false).expect("valid"),
        nickname: "June".into(),
        key: None,
    }));
    desk.message(secs(2), side, b"x");
    desk.closed(secs(3), side, LinkEnd::Closed);
    let seen = events(&mut desk);
    assert!(
        seen.is_empty(),
        "client cannot tell these from the primary: {seen:?}"
    );

    // Even while a side request is actively in flight, Assigned and Ended never leak as primary.
    let pending_side = desk.ask_at(secs(4), target(&B), Command::LogOut);
    let side2 = link(&mut desk);
    hb.push_event(Event::Assigned(Assignment {
        match_id: None,
        address: GameAddress::told_by("wss://evil.example.org", false).expect("valid"),
        nickname: "June".into(),
        key: None,
    }));
    desk.message(secs(5), side2, b"inject");
    assert!(events(&mut desk).is_empty());
    desk.closed(secs(6), side2, LinkEnd::Closed);
    assert_eq!(
        events(&mut desk),
        vec![Event::Answered {
            request: pending_side,
            result: Err(FaultKind::Unreachable.into()),
        }]
    );
}

#[test]
fn a_flood_still_answers_pending_requests() {
    let (mut desk, handle, l) = one(None);
    let asked = desk.ask(secs(1), search());
    for ahead in 0..300 {
        handle.push_event(Event::AwaitingServer { ahead });
    }
    desk.message(secs(2), l, b"x");
    let seen = events(&mut desk);
    assert!(
        seen.iter()
            .any(|e| matches!(e, Event::Answered { request, .. } if *request == asked)),
        "request {asked:?} is never answered"
    );
}

#[test]
fn a_failed_reopen_is_told() {
    let (mut desk, handle, l) = one_signed_in();
    desk.closed(secs(1), l, LinkEnd::Closed);
    let _ = events(&mut desk);
    handle.set_open_fault(Some(Fault::new(FaultKind::BadAddress)));
    desk.step(secs(10));
    let seen = events(&mut desk);
    assert!(!seen.is_empty(), "desk stopped for good without an event");
    assert_eq!(seen, vec![Event::Ended(FaultKind::BadAddress.into())]);
}

#[test]
fn a_transient_failure_of_a_self_driven_session_is_retried() {
    let (connector, handle) = Scripted::new(&A);
    let mut desk = Desk::new(vec![Box::new(connector)]);
    desk.turn_to(
        Duration::ZERO,
        target(&A),
        Some(Secret::new("saved".into())),
    );
    handle.push_event(Event::Ended(FaultKind::Unreachable.into()));
    for s in 1..600 {
        desk.step(secs(s));
    }
    assert!(
        handle.open_count() > 1,
        "opened {} time(s)",
        handle.open_count()
    );
}

#[test]
fn a_full_event_queue_does_not_lose_answers_or_the_end() {
    let (mut desk, handle, l) = one(None);
    let asked: Vec<_> = (0..64).map(|_| desk.ask(secs(1), search())).collect();
    for ahead in 0..250 {
        handle.push_event(Event::AwaitingServer { ahead });
    }
    desk.message(secs(2), l, b"x");
    desk.closed(secs(3), l, LinkEnd::Closed);
    let seen = events(&mut desk);
    let answered = seen
        .iter()
        .filter(|e| matches!(e, Event::Answered { .. }))
        .count();
    let ended = seen.iter().any(|e| matches!(e, Event::Ended(_)));
    assert_eq!((answered, ended), (asked.len(), true));
}

#[test]
fn a_rejected_submit_is_answered_once() {
    let (mut desk, handle, _l) = one(None);
    handle.queue_reaction(Reaction::RejectSubmit(FaultKind::Busy.into()));
    let asked = desk.ask(secs(1), search());
    assert_eq!(
        events(&mut desk),
        vec![Event::Answered {
            request: asked,
            result: Err(FaultKind::Busy.into()),
        }]
    );
}

#[test]
fn a_stopped_primary_slot_reopens_on_a_new_player_request() {
    let (mut desk, handle, l) = one(None);
    desk.closed(secs(1), l, LinkEnd::NotThisService);
    let _ = events(&mut desk);
    desk.step(secs(600));
    assert_eq!(desk.next_errand(), None);

    handle.queue_reply(Ok(Answer::Done));
    let asked = desk.ask(secs(601), search());
    let l2 = link(&mut desk);
    assert_ne!(l2, l);
    assert_eq!(
        events(&mut desk),
        vec![Event::Answered {
            request: asked,
            result: Ok(Answer::Done),
        }]
    );
}

#[test]
fn a_ban_told_with_a_failed_receive_ends_once_and_is_not_redialed() {
    let (mut desk, handle, l) = one(None);
    handle.push_event(Event::Ended(FaultKind::Banned.into()));
    handle.fail_next_receive(FaultKind::Unreachable.into());
    desk.message(secs(1), l, b"x");
    let ended = events(&mut desk);
    for s in 2..600 {
        desk.step(secs(s));
    }
    let redials = std::iter::from_fn(|| desk.next_errand())
        .filter(|e| matches!(e, Errand::Dial { .. }))
        .count();
    assert_eq!(
        (ended, redials),
        (vec![Event::Ended(FaultKind::Banned.into())], 0)
    );
}

#[test]
fn a_login_on_the_side_connection_hands_its_session_over() {
    let (ca, _a) = Scripted::new(&A);
    let (cb, hb) = Scripted::new(&B);
    let mut desk = Desk::new(vec![Box::new(ca), Box::new(cb.with_dial(dial()))]);
    desk.turn_to(Duration::ZERO, target(&A), None);
    let asked = desk.ask_at(
        secs(1),
        target(&B),
        Command::LogIn {
            login: "june".into(),
            password: Secret::new("p".into()),
        },
    );
    let side = link(&mut desk);
    hb.push_event(logged_in());
    hb.push_event(Event::Answered {
        request: asked,
        result: Ok(Answer::Done),
    });
    desk.message(secs(2), side, b"x");
    let seen = events(&mut desk);
    assert!(
        seen.iter().any(|e| matches!(e, Event::LoggedIn { .. })),
        "the caller sees only {seen:?}"
    );
    assert!(
        seen.contains(&Event::Answered {
            request: asked,
            result: Ok(Answer::Done),
        }),
        "the login answer must also arrive: {seen:?}"
    );
    assert_eq!(desk.next_errand(), Some(Errand::HangUp(side)));

    // An unsolicited LoggedIn on a non-auth side command must still be blocked.
    let logout = desk.ask_at(secs(3), target(&B), Command::LogOut);
    let side2 = link(&mut desk);
    hb.push_event(logged_in());
    hb.push_event(Event::Answered {
        request: logout,
        result: Ok(Answer::Done),
    });
    desk.message(secs(4), side2, b"y");
    let seen2 = events(&mut desk);
    assert_eq!(
        seen2,
        vec![Event::Answered {
            request: logout,
            result: Ok(Answer::Done),
        }]
    );
}

#[test]
fn backoff_grows_when_a_service_resumes_and_then_drops() {
    let (mut desk, handle, mut l) = one(Some(Secret::new("saved".into())));
    let mut now = secs(0);
    let mut waits = Vec::new();
    for _ in 0..6 {
        handle.push_event(welcome());
        handle.push_event(logged_in());
        desk.message(now, l, b"x");
        desk.closed(now, l, LinkEnd::Closed);
        let from = now;
        loop {
            now += Duration::from_millis(50);
            desk.step(now);
            if let Some(Errand::Dial { link, .. }) = desk.next_errand() {
                l = link;
                break;
            }
        }
        waits.push((now - from).as_millis());
    }
    assert!(waits[5] > 4 * waits[0], "waits stay flat: {waits:?}");
}

#[test]
fn same_service_with_different_login_routes_to_side_connection() {
    let (connector, handle) = Scripted::new(&A);
    let mut desk = Desk::new(vec![Box::new(connector.with_dial(dial()))]);
    desk.turn_to(
        Duration::ZERO,
        target_for(&A, Some("midnight_01"), "Midnight"),
        Some(Secret::new("tok".into())),
    );
    let primary = link(&mut desk);
    handle.push_event(welcome());
    handle.push_event(logged_in());
    desk.message(Duration::ZERO, primary, b"ready");
    let _ = events(&mut desk);
    drop(handle.take_recorded());

    let side_req = desk.ask_at(
        secs(1),
        target_for(&A, Some("june_02"), "June"),
        Command::ChangeNickname("Night_Owl".into()),
    );
    let side = link(&mut desk);
    assert_ne!(side, primary);
    let recorded = handle.take_recorded();
    assert_eq!(recorded.len(), 1);
    assert_eq!(recorded[0].nickname, "June");
    assert_eq!(recorded[0].request, side_req);

    // Same login targets the primary connection without opening a new link.
    let primary_req = desk.ask_at(
        secs(2),
        target_for(&A, Some("midnight_01"), "Midnight"),
        Command::ChangeNickname("Midnight_Renamed".into()),
    );
    assert_eq!(desk.next_errand(), None);
    let recorded_primary = handle.take_recorded();
    assert_eq!(recorded_primary.len(), 1);
    assert_eq!(recorded_primary[0].nickname, "Midnight");
    assert_eq!(recorded_primary[0].request, primary_req);
}

#[test]
fn a_session_says_which_service_it_belongs_to() {
    let dial_for = |host: &str| Dial {
        url: format!("wss://{host}/control"),
        max_message_bytes: 4096,
    };
    let target_at = |kind: &'static Descriptor, address: &str| Target {
        kind,
        address: address.into(),
        login: Some("june".into()),
        nickname: "June".into(),
    };
    let login_cmd = || Command::LogIn {
        login: "june".into(),
        password: Secret::new("p".into()),
    };

    // 1. Different service descriptors with identical login and token produce distinct DeskEvents.
    let (ca, ha) = Scripted::new(&A);
    let (cb, hb) = Scripted::new(&B);
    let mut desk = Desk::new(vec![
        Box::new(ca.with_dial(dial_for("a.example.org"))),
        Box::new(cb.with_dial(dial_for("b.example.org"))),
    ]);
    let target_a = target_at(&A, "a.example.org");
    let target_b = target_at(&B, "b.example.org");
    desk.turn_to(
        Duration::ZERO,
        target_a.clone(),
        Some(Secret::new("tok".into())),
    );
    let primary = link(&mut desk);

    ha.push_event(logged_in());
    desk.message(secs(1), primary, b"x");
    let of_primary = desk.next_event().expect("login on the primary");

    let asked = desk.ask_at(secs(2), target_b.clone(), login_cmd());
    let side = link(&mut desk);
    hb.push_event(logged_in());
    hb.push_event(Event::Answered {
        request: asked,
        result: Ok(Answer::Done),
    });
    desk.message(secs(3), side, b"x");
    let of_side = desk.next_event().expect("login on the side");
    assert_ne!(of_primary, of_side);
    assert_eq!(of_primary.target, Some(target_a));
    assert_eq!(of_side.target, Some(target_b));

    // 2. Same service descriptor on two different endpoints with identical login also stays distinct.
    let (ca2, ha2) = Scripted::new(&A);
    let mut desk2 = Desk::new(vec![Box::new(ca2.with_dial(dial_for("a1.example.org")))]);
    let target_a1 = target_at(&A, "a1.example.org");
    let target_a2 = target_at(&A, "a2.example.org");
    desk2.turn_to(
        Duration::ZERO,
        target_a1.clone(),
        Some(Secret::new("tok".into())),
    );
    let p2 = link(&mut desk2);
    ha2.push_event(logged_in());
    desk2.message(secs(1), p2, b"x");
    let ev_a1 = desk2.next_event().expect("login on a1");

    let asked2 = desk2.ask_at(secs(2), target_a2.clone(), login_cmd());
    let s2 = link(&mut desk2);
    ha2.push_event(logged_in());
    ha2.push_event(Event::Answered {
        request: asked2,
        result: Ok(Answer::Done),
    });
    desk2.message(secs(3), s2, b"x");
    let ev_a2 = desk2.next_event().expect("login on a2");
    assert_ne!(ev_a1, ev_a2);
    assert_eq!(ev_a1.target, Some(target_a1));
    assert_eq!(ev_a2.target, Some(target_a2));
}

#[test]
fn a_side_login_is_handed_over_in_either_order() {
    let (ca, _ha) = Scripted::new(&A);
    let (cb, hb) = Scripted::new(&B);
    let mut desk = Desk::new(vec![
        Box::new(ca.with_dial(dial())),
        Box::new(cb.with_dial(Dial {
            url: "wss://b.example.org/control".into(),
            max_message_bytes: 4096,
        })),
    ]);
    desk.turn_to(Duration::ZERO, target(&A), Some(Secret::new("tok".into())));
    let _primary = link(&mut desk);
    let target_b = Target {
        kind: &B,
        address: "b.example.org".into(),
        login: Some("june".into()),
        nickname: "June".into(),
    };
    let asked = desk.ask_at(
        secs(1),
        target_b.clone(),
        Command::LogIn {
            login: "june".into(),
            password: Secret::new("p".into()),
        },
    );
    let side = link(&mut desk);
    hb.push_event(Event::Answered {
        request: asked,
        result: Ok(Answer::Done),
    });
    hb.push_event(logged_in());
    desk.message(secs(2), side, b"x");
    let seen = desk_events(&mut desk);
    assert_eq!(seen.len(), 2, "{seen:?}");
    assert_eq!(seen[0].target, Some(target_b.clone()));
    assert_eq!(
        seen[0].event,
        Event::Answered {
            request: asked,
            result: Ok(Answer::Done),
        }
    );
    assert_eq!(seen[1].target, Some(target_b));
    assert!(matches!(seen[1].event, Event::LoggedIn { .. }));
    assert_eq!(desk.next_errand(), Some(Errand::HangUp(side)));
}
