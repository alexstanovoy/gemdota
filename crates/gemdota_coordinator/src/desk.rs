//! Connection lifecycle, deterministic reconnect backoff, session resumption,
//! stale-socket filtering, and bounded queue supervision around [`Coordinator`].

use crate::{
    Command, Connector, Coordinator, Descriptor, Dial, Event, Fault, FaultKind, RequestId, Secret,
};
use std::{collections::VecDeque, fmt, time::Duration};

/// Maximum unanswered requests allowed concurrently on one connection.
pub const MAX_PENDING_REQUESTS: usize = 64;

/// Maximum unread coordinator events buffered in [`Desk`] before dropping a flooding link.
pub const MAX_QUEUED_EVENTS: usize = 256;

/// Initial reconnect pause after a transient link drop (1 second).
const INITIAL_BACKOFF_SECS: u64 = 1;

/// Maximum reconnect pause after repeated transient link drops (60 seconds).
const MAX_BACKOFF_SECS: u64 = 60;

/// Maximum shift exponent before capping backoff at [`MAX_BACKOFF_SECS`].
const MAX_BACKOFF_SHIFT: u32 = 6;

/// Upper bound on deterministic per-nickname reconnect jitter (250 milliseconds).
const MAX_JITTER_MILLIS: u64 = 250;

/// FNV-1a 64-bit offset basis used for deterministic nickname jitter.
const FNV1A_BASIS: u64 = 0xcbf2_9ce4_8422_2325;

/// FNV-1a 64-bit prime used for deterministic nickname jitter.
const FNV1A_PRIME: u64 = 0x0000_0100_0000_01b3;

/// One service target the player wants to speak with.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    pub kind: &'static Descriptor,
    pub address: String,
    pub nickname: String,
}

/// Monotonic identifier of one host-managed coordinator socket. Never reused.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct LinkId(u32);

impl LinkId {
    #[must_use]
    pub const fn from_raw(raw: u32) -> Self {
        Self(raw)
    }

    #[must_use]
    pub const fn raw(self) -> u32 {
        self.0
    }
}

impl fmt::Display for LinkId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// Why a host-managed coordinator socket closed or failed to connect.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LinkEnd {
    Unreachable,
    NotTrusted,
    NotThisService,
    Closed,
}

impl LinkEnd {
    const fn fault_kind(self) -> FaultKind {
        match self {
            Self::Unreachable | Self::Closed => FaultKind::Unreachable,
            Self::NotTrusted => FaultKind::NotTrusted,
            Self::NotThisService => FaultKind::NotThisService,
        }
    }
}

/// Socket lifecycle action requested by [`Desk`] from the host.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Errand {
    Dial { link: LinkId, dial: Dial },
    HangUp(LinkId),
}

enum SlotState {
    Open {
        session: Box<dyn Coordinator>,
        link: Option<LinkId>,
    },
    WaitingReconnect {
        due: Duration,
    },
    Stopped {
        reason: Fault,
    },
}

struct Slot {
    target: Target,
    session_token: Option<Secret>,
    is_primary: bool,
    state: SlotState,
    pending: VecDeque<RequestId>,
    /// Internal automatic `Resume` request ID not originated by [`Desk::ask`].
    auto_resume: Option<RequestId>,
    backoff_attempts: u32,
}

impl Slot {
    fn active_link(&self) -> Option<LinkId> {
        match self.state {
            SlotState::Open { link, .. } => link,
            SlotState::WaitingReconnect { .. } | SlotState::Stopped { .. } => None,
        }
    }

    fn same_endpoint(&self, other: &Target) -> bool {
        self.target.kind.id == other.kind.id && self.target.address == other.address
    }
}

/// Coordinator supervisor managing one primary connection and one side-request connection.
pub struct Desk {
    connectors: Vec<Box<dyn Connector>>,
    descriptors: Vec<&'static Descriptor>,
    next_link: u32,
    next_request: u32,
    primary: Option<Slot>,
    side: Option<Slot>,
    errands: VecDeque<Errand>,
    events: VecDeque<Event>,
}

impl Desk {
    /// Creates a new supervisor over the host-supplied connectors (deduplicating by descriptor `id`).
    #[must_use]
    pub fn new(connectors: Vec<Box<dyn Connector>>) -> Self {
        let mut unique_connectors = Vec::with_capacity(connectors.len());
        let mut descriptors: Vec<&'static Descriptor> = Vec::with_capacity(connectors.len());
        for connector in connectors {
            let desc = connector.descriptor();
            if !descriptors.iter().any(|existing| existing.id == desc.id) {
                descriptors.push(desc);
                unique_connectors.push(connector);
            }
        }
        Self {
            connectors: unique_connectors,
            descriptors,
            next_link: 1,
            next_request: 1,
            primary: None,
            side: None,
            errands: VecDeque::new(),
            events: VecDeque::new(),
        }
    }

    /// Registered coordinator descriptors in host registration order.
    pub fn descriptors(&self) -> impl Iterator<Item = &'static Descriptor> + '_ {
        self.descriptors.iter().copied()
    }

    /// Slice of registered coordinator descriptors.
    #[must_use]
    pub fn descriptor_slice(&self) -> &[&'static Descriptor] {
        &self.descriptors
    }

    /// Switches the primary coordinator connection to `service`, closing any previous primary link.
    pub fn turn_to(&mut self, at: Duration, service: Target, session: Option<Secret>) {
        if let Some(old) = self.primary.take() {
            self.teardown_slot(old, FaultKind::Unreachable.into());
        }
        let slot = self.open_new_slot(service, session, true);
        self.primary = Some(slot);
        self.drain_slot_events(at, true);
    }

    /// Submits `command` on the current primary connection.
    pub fn ask(&mut self, at: Duration, command: Command) -> RequestId {
        let request = self.alloc_request();
        if self.primary.is_none() {
            self.push_event(Event::Answered {
                request,
                result: Err(FaultKind::Unreachable.into()),
            });
            return request;
        }
        self.step_slot(at, true);
        self.submit_on_slot(at, true, request, command);
        request
    }

    /// Submits `command` to `service`, using the primary connection if it targets the same
    /// endpoint or the bounded single side connection otherwise.
    pub fn ask_at(&mut self, at: Duration, service: Target, command: Command) -> RequestId {
        if self
            .primary
            .as_ref()
            .is_some_and(|slot| slot.same_endpoint(&service))
        {
            return self.ask(at, command);
        }
        let request = self.alloc_request();
        let reuse_side = self.side.as_ref().is_some_and(|slot| {
            slot.same_endpoint(&service) && matches!(slot.state, SlotState::Open { .. })
        });
        if !reuse_side {
            if let Some(old) = self.side.take() {
                self.teardown_slot(old, FaultKind::Unreachable.into());
            }
            let slot = self.open_new_slot(service, None, false);
            self.side = Some(slot);
            self.drain_slot_events(at, false);
        }
        self.submit_on_slot(at, false, request, command);
        request
    }

    /// Delivers one binary frame from host-managed socket `link`. Stale links are ignored.
    pub fn message(&mut self, at: Duration, link: LinkId, bytes: &[u8]) {
        let Some(is_primary) = self.find_slot_by_link(link) else {
            return;
        };
        let received = {
            let slot = self.slot_mut(is_primary);
            match slot.as_mut().map(|s| &mut s.state) {
                Some(SlotState::Open { session, .. }) => session.receive(bytes),
                _ => return,
            }
        };
        self.drain_slot_events(at, is_primary);
        if let Err(fault) = received {
            self.handle_slot_failure(at, is_primary, fault, true);
        }
    }

    /// Reports that host-managed socket `link` closed or failed to connect. Stale links are ignored.
    pub fn closed(&mut self, at: Duration, link: LinkId, why: LinkEnd) {
        let Some(is_primary) = self.find_slot_by_link(link) else {
            return;
        };
        let fault: Fault = why.fault_kind().into();
        // Socket is already closed by the host, so do not emit a redundant HangUp.
        self.handle_slot_failure(at, is_primary, fault, false);
    }

    /// Pulls the next outgoing binary frame queued for host-managed socket `link`.
    /// Returns `None` for stale links or when no frame is pending.
    pub fn outgoing(&mut self, link: LinkId) -> Option<Vec<u8>> {
        let is_primary = self.find_slot_by_link(link)?;
        let slot = self.slot_mut(is_primary).as_mut()?;
        match &mut slot.state {
            SlotState::Open { session, .. } => session.next_outgoing(),
            SlotState::WaitingReconnect { .. } | SlotState::Stopped { .. } => None,
        }
    }

    /// Advances reconnect timers and polls active coordinator sessions at monotonic time `at`.
    pub fn step(&mut self, at: Duration) {
        self.step_slot(at, true);
        self.step_slot(at, false);
    }

    /// Next socket lifecycle instruction for the host.
    pub fn next_errand(&mut self) -> Option<Errand> {
        self.errands.pop_front()
    }

    /// Next coordinator event for the client.
    pub fn next_event(&mut self) -> Option<Event> {
        self.events.pop_front()
    }

    fn alloc_link(&mut self) -> LinkId {
        let id = LinkId(self.next_link);
        self.next_link = self.next_link.wrapping_add(1).max(1);
        id
    }

    fn alloc_request(&mut self) -> RequestId {
        let id = RequestId(self.next_request);
        self.next_request = self.next_request.wrapping_add(1).max(1);
        id
    }

    fn find_slot_by_link(&self, link: LinkId) -> Option<bool> {
        if self
            .primary
            .as_ref()
            .is_some_and(|slot| slot.active_link() == Some(link))
        {
            return Some(true);
        }
        if self
            .side
            .as_ref()
            .is_some_and(|slot| slot.active_link() == Some(link))
        {
            return Some(false);
        }
        None
    }

    fn slot_mut(&mut self, is_primary: bool) -> &mut Option<Slot> {
        if is_primary {
            &mut self.primary
        } else {
            &mut self.side
        }
    }

    fn open_new_slot(
        &mut self,
        target: Target,
        session_token: Option<Secret>,
        is_primary: bool,
    ) -> Slot {
        let opened = self
            .connectors
            .iter()
            .find(|connector| connector.descriptor().id == target.kind.id)
            .ok_or_else(|| Fault::new(FaultKind::Unreachable))
            .and_then(|connector| connector.open(&target.address, &target.nickname));
        let state = match opened {
            Ok(opened) => {
                let link = opened.dial.map(|dial| {
                    let link = self.alloc_link();
                    self.errands.push_back(Errand::Dial { link, dial });
                    link
                });
                SlotState::Open {
                    session: opened.session,
                    link,
                }
            }
            Err(reason) => SlotState::Stopped { reason },
        };
        Slot {
            target,
            session_token,
            is_primary,
            state,
            pending: VecDeque::new(),
            auto_resume: None,
            backoff_attempts: 0,
        }
    }

    fn step_slot(&mut self, at: Duration, is_primary: bool) {
        enum Action {
            None,
            Poll,
            Reconnect,
        }
        let action = match self.slot_mut(is_primary).as_ref().map(|slot| &slot.state) {
            Some(SlotState::Open { .. }) => Action::Poll,
            Some(SlotState::WaitingReconnect { due }) if at >= *due => Action::Reconnect,
            _ => Action::None,
        };
        match action {
            Action::None => {}
            Action::Poll => {
                if let Some(Slot {
                    state: SlotState::Open { session, .. },
                    ..
                }) = self.slot_mut(is_primary).as_mut()
                {
                    session.poll(at);
                }
                self.drain_slot_events(at, is_primary);
            }
            Action::Reconnect => {
                let Some(mut slot) = self.slot_mut(is_primary).take() else {
                    return;
                };
                let reopened = self.open_new_slot(
                    slot.target.clone(),
                    slot.session_token.clone(),
                    slot.is_primary,
                );
                slot.state = reopened.state;
                slot.auto_resume = None;
                *self.slot_mut(is_primary) = Some(slot);
                self.drain_slot_events(at, is_primary);
            }
        }
    }

    fn submit_on_slot(
        &mut self,
        at: Duration,
        is_primary: bool,
        request: RequestId,
        command: Command,
    ) {
        let clears_token = matches!(command, Command::LogOut | Command::DeleteAccount { .. });
        let outcome = {
            let Some(slot) = self.slot_mut(is_primary).as_mut() else {
                self.push_event(Event::Answered {
                    request,
                    result: Err(FaultKind::Unreachable.into()),
                });
                return;
            };
            if clears_token {
                slot.session_token = None;
            }
            if slot.pending.len() >= MAX_PENDING_REQUESTS {
                Err(Fault::new(FaultKind::Busy))
            } else {
                match &mut slot.state {
                    SlotState::Open { session, .. } => match session.submit(request, command) {
                        Ok(()) => {
                            slot.pending.push_back(request);
                            Ok(())
                        }
                        Err(fault) => Err(fault),
                    },
                    SlotState::WaitingReconnect { .. } => Err(Fault::new(FaultKind::Unreachable)),
                    SlotState::Stopped { reason } => Err(reason.clone()),
                }
            }
        };
        match outcome {
            Ok(()) => self.drain_slot_events(at, is_primary),
            Err(fault) => self.push_event(Event::Answered {
                request,
                result: Err(fault),
            }),
        }
    }

    fn drain_slot_events(&mut self, at: Duration, is_primary: bool) {
        loop {
            let next = {
                let Some(slot) = self.slot_mut(is_primary).as_mut() else {
                    return;
                };
                match &mut slot.state {
                    SlotState::Open { session, .. } => session.next_event(),
                    SlotState::WaitingReconnect { .. } | SlotState::Stopped { .. } => return,
                }
            };
            let Some(event) = next else {
                return;
            };
            if self.events.len() >= MAX_QUEUED_EVENTS - 1 {
                self.handle_slot_flood(is_primary);
                return;
            }
            let mut forward = true;
            let mut ended_fault: Option<Fault> = None;
            let mut resume_token: Option<Secret> = None;

            if let Some(slot) = self.slot_mut(is_primary).as_mut() {
                match &event {
                    Event::Welcome { .. } => {
                        slot.backoff_attempts = 0;
                        if slot.is_primary {
                            resume_token = slot.session_token.clone();
                        }
                    }
                    Event::LoggedIn { session, .. } => {
                        slot.backoff_attempts = 0;
                        slot.session_token = Some(session.clone());
                    }
                    Event::Answered { request, result } => {
                        if let Some(pos) = slot.pending.iter().position(|id| id == request) {
                            slot.pending.remove(pos);
                        }
                        if let Err(fault) = result
                            && fault.kind.clears_session()
                        {
                            slot.session_token = None;
                        }
                        if slot.auto_resume == Some(*request) {
                            slot.auto_resume = None;
                            forward = false;
                            if let Err(fault) = result {
                                ended_fault = Some(fault.clone());
                            }
                        }
                    }
                    Event::Ended(fault) => {
                        ended_fault = Some(fault.clone());
                        forward = false;
                    }
                    Event::Searching(_)
                    | Event::SearchEnded { .. }
                    | Event::Offered(_)
                    | Event::OfferFailed { .. }
                    | Event::AwaitingServer { .. }
                    | Event::Assigned(_)
                    | Event::MatchOver(_)
                    | Event::Lobby(_)
                    | Event::LobbyLeft(_) => {}
                }
            }

            if forward {
                self.push_event(event);
            }
            if let Some(token) = resume_token {
                let resume_req = self.alloc_request();
                let submitted = match self.slot_mut(is_primary).as_mut() {
                    Some(slot) => match &mut slot.state {
                        SlotState::Open { session, .. } => {
                            let res = session.submit(resume_req, Command::Resume(token));
                            if res.is_ok() {
                                slot.auto_resume = Some(resume_req);
                            }
                            res
                        }
                        _ => Ok(()),
                    },
                    None => Ok(()),
                };
                if let Err(fault) = submitted {
                    self.handle_slot_failure(at, is_primary, fault, true);
                    return;
                }
            }
            if let Some(fault) = ended_fault {
                self.handle_slot_failure(at, is_primary, fault, true);
                return;
            }
        }
    }

    fn handle_slot_flood(&mut self, is_primary: bool) {
        let fault = Fault::new(FaultKind::ServiceFault);
        let Some(mut slot) = self.slot_mut(is_primary).take() else {
            return;
        };
        if let Some(link) = slot.active_link() {
            self.errands.push_back(Errand::HangUp(link));
        }
        slot.pending.clear();
        slot.auto_resume = None;
        slot.state = SlotState::Stopped {
            reason: fault.clone(),
        };
        if is_primary {
            self.primary = Some(slot);
        }
        if self.events.len() >= MAX_QUEUED_EVENTS {
            self.events.pop_front();
        }
        self.events.push_back(Event::Ended(fault));
    }

    fn handle_slot_failure(&mut self, at: Duration, is_primary: bool, fault: Fault, hang_up: bool) {
        let Some(mut slot) = self.slot_mut(is_primary).take() else {
            return;
        };
        let had_socket = slot.active_link().is_some();
        if hang_up && let Some(link) = slot.active_link() {
            self.errands.push_back(Errand::HangUp(link));
        }
        if fault.kind.clears_session() {
            slot.session_token = None;
        }
        let pending = std::mem::take(&mut slot.pending);
        slot.auto_resume = None;
        for request in pending {
            self.push_event(Event::Answered {
                request,
                result: Err(fault.clone()),
            });
        }
        self.push_event(Event::Ended(fault.clone()));

        if slot.is_primary && had_socket && !fault.kind.stops_reconnect() {
            let delay = reconnect_delay(
                slot.backoff_attempts,
                &slot.target.nickname,
                fault.retry_after,
            );
            slot.backoff_attempts = slot.backoff_attempts.saturating_add(1);
            slot.state = SlotState::WaitingReconnect {
                due: at.saturating_add(delay),
            };
            self.primary = Some(slot);
        } else if slot.is_primary {
            slot.state = SlotState::Stopped { reason: fault };
            self.primary = Some(slot);
        }
    }

    fn teardown_slot(&mut self, mut slot: Slot, fault: Fault) {
        if let Some(link) = slot.active_link() {
            self.errands.push_back(Errand::HangUp(link));
        }
        for request in slot.pending.drain(..) {
            self.push_event(Event::Answered {
                request,
                result: Err(fault.clone()),
            });
        }
    }

    fn push_event(&mut self, event: Event) {
        if self.events.len() < MAX_QUEUED_EVENTS {
            self.events.push_back(event);
        }
    }
}

fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut hash = FNV1A_BASIS;
    for &byte in bytes {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(FNV1A_PRIME);
    }
    hash
}

fn reconnect_delay(attempts: u32, nickname: &str, retry_after: Option<Duration>) -> Duration {
    let shift = attempts.min(MAX_BACKOFF_SHIFT);
    let secs = (INITIAL_BACKOFF_SECS << shift).min(MAX_BACKOFF_SECS);
    let jitter_ms = fnv1a_64(nickname.as_bytes()) % MAX_JITTER_MILLIS;
    let computed = Duration::from_secs(secs).saturating_add(Duration::from_millis(jitter_ms));
    retry_after.map_or(computed, |floor| computed.max(floor))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        AccountRules, Answer, Direct, Features, Me, Mode, Opened, PlayerId, Queue, TextRule,
    };
    use std::sync::{Arc, Mutex};

    const ANY_NAME: TextRule = TextRule {
        longest: 32,
        admits: |text| !text.is_empty(),
        fault: "bad_name",
    };

    static PLAIN: Descriptor = Descriptor {
        id: "dotaoss",
        offers: "offers_name",
        nickname: ANY_NAME,
        account: None,
        features: Features {
            queues: true,
            ladder: false,
            lobbies: false,
        },
    };

    static SERVICE: Descriptor = Descriptor {
        id: "league",
        offers: "offers_account",
        nickname: ANY_NAME,
        account: Some(AccountRules {
            login: ANY_NAME,
            password: ANY_NAME,
            has_avatar: true,
        }),
        features: Features {
            queues: true,
            ladder: true,
            lobbies: true,
        },
    };

    #[derive(Default)]
    struct MockLog {
        opens: usize,
        commands: Vec<(RequestId, Command)>,
        received: Vec<Vec<u8>>,
        events: VecDeque<Event>,
        outgoing: VecDeque<Vec<u8>>,
        receive_err: Option<Fault>,
    }

    struct MockConnector {
        desc: &'static Descriptor,
        dial: Option<Dial>,
        log: Arc<Mutex<MockLog>>,
    }

    struct MockSession {
        log: Arc<Mutex<MockLog>>,
    }

    impl Connector for MockConnector {
        fn descriptor(&self) -> &'static Descriptor {
            self.desc
        }

        fn open(&self, _address: &str, _nickname: &str) -> Result<Opened, Fault> {
            self.log.lock().expect("lock").opens += 1;
            Ok(Opened {
                session: Box::new(MockSession {
                    log: Arc::clone(&self.log),
                }),
                dial: self.dial.clone(),
            })
        }
    }

    impl Coordinator for MockSession {
        fn submit(&mut self, request: RequestId, command: Command) -> Result<(), Fault> {
            self.log
                .lock()
                .expect("lock")
                .commands
                .push((request, command));
            Ok(())
        }

        fn receive(&mut self, message: &[u8]) -> Result<(), Fault> {
            let mut log = self.log.lock().expect("lock");
            log.received.push(message.to_vec());
            if let Some(err) = log.receive_err.take() {
                return Err(err);
            }
            Ok(())
        }

        fn next_outgoing(&mut self) -> Option<Vec<u8>> {
            self.log.lock().expect("lock").outgoing.pop_front()
        }

        fn next_event(&mut self) -> Option<Event> {
            self.log.lock().expect("lock").events.pop_front()
        }
    }

    fn target(kind: &'static Descriptor, address: &str, nickname: &str) -> Target {
        Target {
            kind,
            address: address.into(),
            nickname: nickname.into(),
        }
    }

    #[test]
    fn reconnect_backoff_doubles_to_sixty_seconds_and_resumes_session() {
        let log = Arc::new(Mutex::new(MockLog::default()));
        let dial = Dial {
            url: "wss://league.example.org/control".into(),
            max_message_bytes: 4 * 1024 * 1024,
        };
        let mut desk = Desk::new(vec![Box::new(MockConnector {
            desc: &SERVICE,
            dial: Some(dial.clone()),
            log: Arc::clone(&log),
        })]);

        let t0 = Duration::ZERO;
        desk.turn_to(
            t0,
            target(&SERVICE, "league.example.org", "June"),
            Some(Secret::new("tok_1".into())),
        );
        let first_link = match desk.next_errand() {
            Some(Errand::Dial { link, dial: got }) => {
                assert_eq!(got, dial);
                link
            }
            other => panic!("expected Dial, got {other:?}"),
        };

        // Welcome automatically triggers Command::Resume with stored session token.
        log.lock().expect("lock").events.push_back(Event::Welcome {
            name: "League".into(),
            queues: vec![],
        });
        desk.message(Duration::from_secs(1), first_link, b"welcome");
        assert!(matches!(desk.next_event(), Some(Event::Welcome { .. })));
        let cmds = log.lock().expect("lock").commands.clone();
        assert_eq!(cmds.len(), 1);
        assert_eq!(cmds[0].1, Command::Resume(Secret::new("tok_1".into())));

        // Pending caller request fails cleanly on disconnect and is NOT auto-retried.
        let search_req = desk.ask(
            Duration::from_secs(2),
            Command::Search {
                queue: Queue {
                    mode: Mode::SoloMid,
                    is_ranked: true,
                },
                allows_bots: false,
            },
        );
        desk.closed(Duration::from_secs(3), first_link, LinkEnd::Closed);
        assert_eq!(
            desk.next_event(),
            Some(Event::Answered {
                request: search_req,
                result: Err(FaultKind::Unreachable.into()),
            })
        );
        assert_eq!(
            desk.next_event(),
            Some(Event::Ended(FaultKind::Unreachable.into()))
        );

        // Stale messages and closes on first_link are ignored.
        desk.message(Duration::from_secs(3), first_link, b"stale");
        assert_eq!(log.lock().expect("lock").received.len(), 1);

        // Reconnect fires after ~1s (+ deterministic jitter < 250ms).
        desk.step(Duration::from_millis(3500));
        assert_eq!(desk.next_errand(), None);
        desk.step(Duration::from_millis(4500));
        let second_link = match desk.next_errand() {
            Some(Errand::Dial { link, .. }) => link,
            other => panic!("expected reconnect Dial, got {other:?}"),
        };
        assert_ne!(second_link, first_link);

        // Repeated drops double backoff up to 60s.
        let mut now = Duration::from_secs(5);
        let mut link = second_link;
        for expected_secs in [2_u64, 4, 8, 16, 32, 60, 60] {
            desk.closed(now, link, LinkEnd::Unreachable);
            while desk.next_event().is_some() {}
            desk.step(now + Duration::from_secs(expected_secs) - Duration::from_millis(1));
            assert_eq!(desk.next_errand(), None, "too early at {expected_secs}s");
            now += Duration::from_secs(expected_secs) + Duration::from_millis(MAX_JITTER_MILLIS);
            desk.step(now);
            link = match desk.next_errand() {
                Some(Errand::Dial { link, .. }) => link,
                other => panic!("expected dial after {expected_secs}s, got {other:?}"),
            };
        }

        // LoggedIn updates the token and resets backoff.
        log.lock().expect("lock").events.push_back(Event::LoggedIn {
            me: Me {
                player: PlayerId(7),
                login: "june".into(),
                nickname: "June".into(),
            },
            session: Secret::new("tok_2".into()),
        });
        desk.message(now, link, b"logged_in");
        assert!(matches!(desk.next_event(), Some(Event::LoggedIn { .. })));
    }

    #[test]
    fn permanent_faults_never_reconnect() {
        for fault in [
            FaultKind::ServiceIsNewer,
            FaultKind::ServiceIsOlder,
            FaultKind::NotThisService,
            FaultKind::NotTrusted,
            FaultKind::Banned,
            FaultKind::BadCredentials,
        ] {
            let log = Arc::new(Mutex::new(MockLog::default()));
            let mut desk = Desk::new(vec![Box::new(MockConnector {
                desc: &SERVICE,
                dial: Some(Dial {
                    url: "wss://league.example.org/control".into(),
                    max_message_bytes: 1024,
                }),
                log: Arc::clone(&log),
            })]);
            desk.turn_to(Duration::ZERO, target(&SERVICE, "league", "June"), None);
            let link = match desk.next_errand() {
                Some(Errand::Dial { link, .. }) => link,
                other => panic!("{other:?}"),
            };
            log.lock()
                .expect("lock")
                .events
                .push_back(Event::Ended(fault.into()));
            desk.message(Duration::from_secs(1), link, b"end");
            assert_eq!(desk.next_errand(), Some(Errand::HangUp(link)));
            assert_eq!(desk.next_event(), Some(Event::Ended(fault.into())));
            desk.step(Duration::from_secs(120));
            assert_eq!(
                desk.next_errand(),
                None,
                "must not reconnect after {fault:?}"
            );
        }
    }

    #[test]
    fn pending_requests_and_event_flood_are_strictly_bounded() {
        let log = Arc::new(Mutex::new(MockLog::default()));
        let mut desk = Desk::new(vec![Box::new(MockConnector {
            desc: &SERVICE,
            dial: Some(Dial {
                url: "wss://league.example.org/control".into(),
                max_message_bytes: 1024,
            }),
            log: Arc::clone(&log),
        })]);
        desk.turn_to(Duration::ZERO, target(&SERVICE, "league", "June"), None);
        let link = match desk.next_errand() {
            Some(Errand::Dial { link, .. }) => link,
            other => panic!("{other:?}"),
        };

        // 64 requests accepted, 65th fails immediately with Busy.
        for _ in 0..MAX_PENDING_REQUESTS {
            let _ = desk.ask(
                Duration::ZERO,
                Command::Lobbies {
                    search: String::new(),
                },
            );
        }
        assert_eq!(desk.next_event(), None);
        let overflow = desk.ask(
            Duration::ZERO,
            Command::Lobbies {
                search: String::new(),
            },
        );
        assert_eq!(
            desk.next_event(),
            Some(Event::Answered {
                request: overflow,
                result: Err(FaultKind::Busy.into()),
            })
        );

        // Flooding > 256 unread events hangs up the link and records ServiceFault.
        {
            let mut guard = log.lock().expect("lock");
            for i in 0..(MAX_QUEUED_EVENTS + 10) {
                guard
                    .events
                    .push_back(Event::AwaitingServer { ahead: i as u32 });
            }
        }
        desk.message(Duration::from_secs(1), link, b"flood");
        assert_eq!(desk.next_errand(), Some(Errand::HangUp(link)));
        let mut count = 0;
        let mut last = None;
        while let Some(ev) = desk.next_event() {
            count += 1;
            last = Some(ev);
        }
        assert!(count <= MAX_QUEUED_EVENTS);
        assert_eq!(last, Some(Event::Ended(FaultKind::ServiceFault.into())));
    }

    #[test]
    fn side_connection_handles_other_service_without_disturbing_primary() {
        let log = Arc::new(Mutex::new(MockLog::default()));
        let mut desk = Desk::new(vec![
            Box::new(Direct(&PLAIN)),
            Box::new(MockConnector {
                desc: &SERVICE,
                dial: Some(Dial {
                    url: "wss://league.example.org/control".into(),
                    max_message_bytes: 1024,
                }),
                log: Arc::clone(&log),
            }),
        ]);
        desk.turn_to(
            Duration::ZERO,
            target(&PLAIN, "127.0.0.1:7420", "Player"),
            None,
        );
        assert_eq!(desk.next_errand(), None);

        let req = desk.ask_at(
            Duration::from_secs(1),
            target(&SERVICE, "league.example.org", "Midnight"),
            Command::ChangeNickname("Midnight".into()),
        );
        let side_link = match desk.next_errand() {
            Some(Errand::Dial { link, .. }) => link,
            other => panic!("expected side Dial, got {other:?}"),
        };
        log.lock().expect("lock").events.push_back(Event::Answered {
            request: req,
            result: Ok(Answer::Done),
        });
        desk.message(Duration::from_secs(2), side_link, b"ok");
        assert_eq!(
            desk.next_event(),
            Some(Event::Answered {
                request: req,
                result: Ok(Answer::Done),
            })
        );

        // Primary Direct session still works untouched.
        let search = desk.ask(
            Duration::from_secs(3),
            Command::Search {
                queue: Queue {
                    mode: Mode::AllPick,
                    is_ranked: false,
                },
                allows_bots: true,
            },
        );
        assert_eq!(
            desk.next_event(),
            Some(Event::Answered {
                request: search,
                result: Ok(Answer::Done),
            })
        );
        assert!(matches!(desk.next_event(), Some(Event::Assigned(_))));
    }

    #[test]
    fn outgoing_and_session_ended_and_turn_to_cleanup_behave_cleanly() {
        let log = Arc::new(Mutex::new(MockLog::default()));
        let mut desk = Desk::new(vec![
            Box::new(Direct(&PLAIN)),
            Box::new(MockConnector {
                desc: &SERVICE,
                dial: Some(Dial {
                    url: "wss://league.example.org/control".into(),
                    max_message_bytes: 1024,
                }),
                log: Arc::clone(&log),
            }),
        ]);
        desk.turn_to(
            Duration::ZERO,
            target(&SERVICE, "league.example.org", "June"),
            Some(Secret::new("tok_saved".into())),
        );
        let link = match desk.next_errand() {
            Some(Errand::Dial { link, .. }) => link,
            other => panic!("expected Dial, got {other:?}"),
        };

        // Outgoing frames pull from active link and return None for stale links.
        log.lock().expect("lock").outgoing.push_back(vec![1, 2, 3]);
        assert_eq!(desk.outgoing(LinkId::from_raw(999)), None);
        assert_eq!(desk.outgoing(link), Some(vec![1, 2, 3]));
        assert_eq!(desk.outgoing(link), None);

        // Switching primary hangs up old link and fails pending requests.
        let pending = desk.ask(Duration::from_secs(1), Command::LogOut);
        desk.turn_to(
            Duration::from_secs(2),
            target(&PLAIN, "127.0.0.1:7420", "Player"),
            None,
        );
        assert_eq!(desk.next_errand(), Some(Errand::HangUp(link)));
        assert_eq!(
            desk.next_event(),
            Some(Event::Answered {
                request: pending,
                result: Err(FaultKind::Unreachable.into()),
            })
        );
        assert_eq!(desk.outgoing(link), None);

        // SessionEnded clears the stored session token and stops reconnecting.
        desk.turn_to(
            Duration::from_secs(3),
            target(&SERVICE, "league.example.org", "June"),
            Some(Secret::new("tok_expired".into())),
        );
        let link2 = match desk.next_errand() {
            Some(Errand::Dial { link, .. }) => link,
            other => panic!("expected Dial, got {other:?}"),
        };
        {
            let mut guard = log.lock().expect("lock");
            guard.events.push_back(Event::Welcome {
                name: "League".into(),
                queues: vec![],
            });
        }
        desk.message(Duration::from_secs(4), link2, b"hi");
        assert!(matches!(desk.next_event(), Some(Event::Welcome { .. })));
        let resume_req = log.lock().expect("lock").commands.last().expect("resume").0;
        log.lock().expect("lock").events.push_back(Event::Answered {
            request: resume_req,
            result: Err(FaultKind::SessionEnded.into()),
        });
        desk.message(Duration::from_secs(5), link2, b"expired");
        assert_eq!(desk.next_errand(), Some(Errand::HangUp(link2)));
        assert_eq!(
            desk.next_event(),
            Some(Event::Ended(FaultKind::SessionEnded.into()))
        );
        desk.step(Duration::from_secs(120));
        assert_eq!(desk.next_errand(), None);
    }
}
