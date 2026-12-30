//! Public-API lifecycle, session resumption, backoff, queue-reservation, and side-link isolation
//! integration tests for [`Desk`].
#![cfg(feature = "fixture")]

use gemdota_coordinator::{
    AccountRules, Answer, Assignment, Command, Descriptor, Desk, Dial, Errand, Event, Fault,
    FaultKind, Features, GameAddress, LinkEnd, LinkId, Me, Mode, PlayerId, Queue, Secret, Target,
    TextRule,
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

fn events(desk: &mut Desk) -> Vec<Event> {
    std::iter::from_fn(|| desk.next_event()).collect()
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
    desk.turn_to(Duration::ZERO, target(&A), session);
    let link = link(&mut desk);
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
        let (mut desk, handle, l) = one(None);
        handle.push_event(welcome());
        handle.push_event(logged_in());
        desk.message(secs(1), l, b"x");
        handle.queue_reply(Ok(Answer::Done));
        let _ = desk.ask(secs(2), cmd);
        desk.closed(secs(3), l, LinkEnd::Closed);
        desk.step(secs(10));
        let l2 = link(&mut desk);
        handle.push_event(welcome());
        desk.message(secs(11), l2, b"x");
        assert_eq!(resumes(&handle), 0, "cleared session must not resume");
    }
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
    let (mut desk, handle, mut l) = one(None);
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
    let (mut desk, handle, l) = one(None);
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
    let (mut desk, handle, l) = one(None);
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
    desk.turn_to(Duration::ZERO, target(&A), None);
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
        None,
    );
    let primary = link(&mut desk);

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
