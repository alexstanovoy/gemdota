//! Connection lifecycle, deterministic reconnect backoff, session resumption,
//! stale-socket filtering, and bounded queue supervision around [`Coordinator`].

use crate::{
    Answer, Command, Connector, Coordinator, Descriptor, Dial, Event, Fault, FaultKind, RequestId,
    Secret,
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

/// Minimum uninterrupted open duration before reconnect backoff resets (30 seconds).
const STABLE_CONNECTION_SECS: u64 = 30;

/// Upper bound on a service-supplied `retry_after` pause (5 minutes).
const MAX_RETRY_AFTER_SECS: u64 = 300;

/// FNV-1a 64-bit offset basis used for deterministic nickname jitter.
const FNV1A_BASIS: u64 = 0xcbf2_9ce4_8422_2325;

/// FNV-1a 64-bit prime used for deterministic nickname jitter.
const FNV1A_PRIME: u64 = 0x0000_0100_0000_01b3;

/// One service target the player wants to speak with.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    pub kind: &'static Descriptor,
    pub address: String,
    /// Account login on account-backed services, or `None` when not identified by a login.
    pub login: Option<String>,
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

/// One coordinator event delivered by [`Desk`], tagged with the service [`Target`] that emitted it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeskEvent {
    /// Service target that emitted [`Self::event`], or `None` when a request failed before any
    /// primary target was configured.
    pub target: Option<Target>,
    pub event: Event,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SlotRole {
    Primary,
    Side,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PendingKind {
    Normal,
    Authenticates,
    Resume,
    EndsSession,
}

struct PendingRequest {
    id: RequestId,
    kind: PendingKind,
}

struct EventOutcome {
    forward: bool,
    ended_fault: Option<Fault>,
    resume_token: Option<Secret>,
    flush_queued: bool,
    idle_unauthenticated: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ResumeGate {
    /// Commands submit directly to the coordinator session.
    Ready,
    /// Waiting for `Event::Welcome` before submitting automatic `Command::Resume`.
    WaitingWelcome,
    /// Automatic `Command::Resume` was submitted and is awaiting confirmation.
    Resuming(RequestId),
}

enum SlotState {
    Open {
        session: Box<dyn Coordinator>,
        link: Option<LinkId>,
        opened_at: Duration,
    },
    /// Account-backed primary slot with no session token; dials on demand on the next command.
    Idle,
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
    state: SlotState,
    pending: VecDeque<PendingRequest>,
    /// User commands waiting behind automatic `Welcome` -> `Resume` completion.
    queued: VecDeque<(RequestId, Command)>,
    resume_gate: ResumeGate,
    /// Internal automatic `Resume` ID whose `Event::Answered` should be swallowed after `LoggedIn`.
    suppressed_resume: Option<RequestId>,
    /// Whether a side slot has initiated `LogIn`/`Register` and should hand over `Event::LoggedIn`.
    expects_login: bool,
    backoff_attempts: u32,
}

impl Slot {
    fn active_link(&self) -> Option<LinkId> {
        match self.state {
            SlotState::Open { link, .. } => link,
            SlotState::Idle | SlotState::WaitingReconnect { .. } | SlotState::Stopped { .. } => {
                None
            }
        }
    }

    fn same_endpoint(&self, other: &Target) -> bool {
        self.target.kind.id == other.kind.id
            && self.target.address == other.address
            && self.target.login == other.login
    }

    fn reset_backoff_if_stable(&mut self, at: Duration) {
        if let SlotState::Open { opened_at, .. } = self.state
            && at.saturating_sub(opened_at) >= Duration::from_secs(STABLE_CONNECTION_SECS)
        {
            self.backoff_attempts = 0;
        }
    }

    fn handle_event(&mut self, role: SlotRole, event: &Event) -> EventOutcome {
        let mut out = EventOutcome {
            forward: role == SlotRole::Primary,
            ended_fault: None,
            resume_token: None,
            flush_queued: false,
            idle_unauthenticated: false,
        };
        match event {
            Event::Welcome { .. } => {
                if role == SlotRole::Primary && self.resume_gate == ResumeGate::WaitingWelcome {
                    if let Some(token) = self.session_token.clone() {
                        out.resume_token = Some(token);
                    } else {
                        self.resume_gate = ResumeGate::Ready;
                        out.flush_queued = true;
                    }
                }
            }
            Event::LoggedIn { session, .. } => match role {
                SlotRole::Primary => {
                    self.session_token = Some(session.clone());
                    if let ResumeGate::Resuming(req) = self.resume_gate {
                        self.resume_gate = ResumeGate::Ready;
                        self.suppressed_resume = Some(req);
                        out.flush_queued = true;
                    }
                }
                SlotRole::Side => {
                    if self.expects_login {
                        self.expects_login = false;
                        out.forward = true;
                    }
                }
            },
            Event::Answered { request, result } => {
                return self.handle_answered(role, *request, result);
            }
            Event::Ended(fault) => {
                out.ended_fault = Some(fault.clone());
                out.forward = false;
            }
            Event::Searching(_)
            | Event::SearchEnded { .. }
            | Event::Offered(_)
            | Event::OfferFailed { .. }
            | Event::AwaitingServer { .. }
            | Event::Assigned(_)
            | Event::ActiveMatch(_)
            | Event::MatchOver(_)
            | Event::Lobby(_)
            | Event::LobbyLeft(..)
            | Event::Notice(_) => {}
        }
        out
    }

    fn handle_answered(
        &mut self,
        role: SlotRole,
        request: RequestId,
        result: &Result<Answer, Fault>,
    ) -> EventOutcome {
        let mut out = EventOutcome {
            forward: role == SlotRole::Primary,
            ended_fault: None,
            resume_token: None,
            flush_queued: false,
            idle_unauthenticated: false,
        };
        let is_resuming = self.resume_gate == ResumeGate::Resuming(request);
        let is_suppressed = self.suppressed_resume == Some(request);
        if is_resuming || is_suppressed {
            if is_resuming {
                self.resume_gate = ResumeGate::Ready;
            }
            if is_suppressed {
                self.suppressed_resume = None;
            }
            out.forward = false;
            match result {
                Ok(_) => out.flush_queued = is_resuming,
                Err(fault) => {
                    if fault.kind.clears_session() {
                        self.session_token = None;
                    }
                    out.ended_fault = Some(fault.clone());
                }
            }
            return out;
        }
        let kind = self
            .pending
            .iter()
            .position(|entry| entry.id == request)
            .map(|pos| self.pending.remove(pos).expect("valid index").kind);
        match role {
            SlotRole::Primary => match result {
                Ok(_) => {
                    if kind == Some(PendingKind::EndsSession) {
                        self.session_token = None;
                        if self.target.kind.account.is_some()
                            && self.pending.is_empty()
                            && self.queued.is_empty()
                        {
                            out.idle_unauthenticated = true;
                        }
                    }
                }
                Err(fault) => {
                    let clears_resume =
                        kind == Some(PendingKind::Resume) && fault.kind.clears_session();
                    let ended_session =
                        matches!(fault.kind, FaultKind::SessionEnded | FaultKind::Banned);
                    if clears_resume || ended_session {
                        self.session_token = None;
                    }
                }
            },
            SlotRole::Side => {
                if kind == Some(PendingKind::Authenticates) && result.is_err() {
                    self.expects_login = false;
                }
                // Side links forward only answers matching their own pending requests.
                out.forward = kind.is_some();
            }
        }
        out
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
    events: VecDeque<DeskEvent>,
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
    #[must_use]
    pub fn descriptors(&self) -> &[&'static Descriptor] {
        &self.descriptors
    }

    /// Switches the primary coordinator connection to `service`, closing any previous primary link.
    pub fn turn_to(&mut self, at: Duration, service: Target, session: Option<Secret>) {
        if let Some(old) = self.primary.take() {
            self.teardown_slot(old, FaultKind::Unreachable.into());
        }
        let slot = self.open_new_slot(at, service, session, SlotRole::Primary);
        self.primary = Some(slot);
        self.drain_slot_events(at, SlotRole::Primary);
    }

    /// Updates the player nickname on the current primary connection without reconnecting.
    pub fn set_nickname(&mut self, nickname: &str) {
        let Some(slot) = &mut self.primary else {
            return;
        };
        slot.target.nickname.clear();
        slot.target.nickname.push_str(nickname);
        if let SlotState::Open { session, .. } = &mut slot.state {
            session.set_nickname(nickname);
        }
    }

    /// Submits `command` on the current primary connection.
    ///
    /// If the primary slot was previously stopped by a fault, a new user command reopens it
    /// cleanly instead of remaining dead until restart.
    pub fn ask(&mut self, at: Duration, command: Command) -> RequestId {
        let request = self.alloc_request();
        if self.primary.is_none() {
            self.push_critical_event(
                None,
                Event::Answered {
                    request,
                    result: Err(FaultKind::Unreachable.into()),
                },
            );
            return request;
        }
        self.step_slot(at, SlotRole::Primary);
        if !matches!(command, Command::CancelSearch) {
            self.ensure_primary_open(at, &command);
        }
        self.submit_on_slot(at, SlotRole::Primary, request, command);
        request
    }

    /// Submits `command` to `service`, using the primary connection if it targets the same
    /// endpoint or the bounded single side connection otherwise.
    ///
    /// Side connections forward answers to their own pending requests plus [`Event::LoggedIn`]
    /// emitted for an active [`Command::LogIn`] or [`Command::Register`] request (each tagged
    /// with its [`Target`] in [`DeskEvent`]), and hang up immediately once no side requests
    /// remain pending.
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
            let slot = self.open_new_slot(at, service, None, SlotRole::Side);
            self.side = Some(slot);
            self.drain_slot_events(at, SlotRole::Side);
        }
        self.submit_on_slot(at, SlotRole::Side, request, command);
        self.hang_up_idle_side();
        request
    }

    /// Delivers one binary frame from host-managed socket `link`. Stale links are ignored.
    pub fn message(&mut self, at: Duration, link: LinkId, bytes: &[u8]) {
        let Some(role) = self.find_slot_by_link(link) else {
            return;
        };
        let received = {
            let Some(slot) = self.slot_mut(role).as_mut() else {
                return;
            };
            slot.reset_backoff_if_stable(at);
            match &mut slot.state {
                SlotState::Open { session, .. } => session.receive(bytes),
                SlotState::Idle
                | SlotState::WaitingReconnect { .. }
                | SlotState::Stopped { .. } => return,
            }
        };
        self.drain_slot_events(at, role);
        let still_open = self
            .slot_mut(role)
            .as_ref()
            .is_some_and(|slot| slot.active_link() == Some(link));
        if let Err(fault) = received {
            if still_open {
                self.handle_slot_failure(at, role, fault, true);
            }
        } else if role == SlotRole::Side {
            self.hang_up_idle_side();
        }
    }

    /// Reports that host-managed socket `link` closed or failed to connect. Stale links are ignored.
    pub fn closed(&mut self, at: Duration, link: LinkId, why: LinkEnd) {
        let Some(role) = self.find_slot_by_link(link) else {
            return;
        };
        let fault: Fault = why.fault_kind().into();
        // Socket is already closed by the host, so do not emit a redundant HangUp.
        self.handle_slot_failure(at, role, fault, false);
    }

    /// Pulls the next outgoing binary frame queued for host-managed socket `link`.
    /// Returns `None` for stale links or when no frame is pending.
    pub fn outgoing(&mut self, link: LinkId) -> Option<Vec<u8>> {
        let role = self.find_slot_by_link(link)?;
        let slot = self.slot_mut(role).as_mut()?;
        match &mut slot.state {
            SlotState::Open { session, .. } => session.next_outgoing(),
            SlotState::Idle | SlotState::WaitingReconnect { .. } | SlotState::Stopped { .. } => {
                None
            }
        }
    }

    /// Advances reconnect timers and polls active coordinator sessions at monotonic time `at`.
    pub fn step(&mut self, at: Duration) {
        self.step_slot(at, SlotRole::Primary);
        self.step_slot(at, SlotRole::Side);
    }

    /// Next socket lifecycle instruction for the host.
    pub fn next_errand(&mut self) -> Option<Errand> {
        self.errands.pop_front()
    }

    /// Next coordinator event for the client, tagged with the service [`Target`] that emitted it.
    pub fn next_event(&mut self) -> Option<DeskEvent> {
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

    fn find_slot_by_link(&self, link: LinkId) -> Option<SlotRole> {
        if self
            .primary
            .as_ref()
            .is_some_and(|slot| slot.active_link() == Some(link))
        {
            return Some(SlotRole::Primary);
        }
        if self
            .side
            .as_ref()
            .is_some_and(|slot| slot.active_link() == Some(link))
        {
            return Some(SlotRole::Side);
        }
        None
    }

    fn slot_mut(&mut self, role: SlotRole) -> &mut Option<Slot> {
        match role {
            SlotRole::Primary => &mut self.primary,
            SlotRole::Side => &mut self.side,
        }
    }

    fn open_session(&mut self, at: Duration, target: &Target) -> Result<SlotState, Fault> {
        let connector = self
            .connectors
            .iter()
            .find(|connector| connector.descriptor().id == target.kind.id)
            .ok_or_else(|| Fault::new(FaultKind::Unavailable))?;
        let opened = connector.open(&target.address, &target.nickname)?;
        let link = opened.dial.map(|dial| {
            let link = self.alloc_link();
            self.errands.push_back(Errand::Dial { link, dial });
            link
        });
        Ok(SlotState::Open {
            session: opened.session,
            link,
            opened_at: at,
        })
    }

    fn open_new_slot(
        &mut self,
        at: Duration,
        target: Target,
        session_token: Option<Secret>,
        role: SlotRole,
    ) -> Slot {
        let (state, resume_gate) = if role == SlotRole::Primary
            && target.kind.account.is_some()
            && session_token.is_none()
        {
            // Do not hold or redial an idle unauthenticated connection; dial on demand.
            (SlotState::Idle, ResumeGate::Ready)
        } else {
            match self.open_session(at, &target) {
                Ok(state) => {
                    let gate = initial_resume_gate(role, &target, &session_token);
                    (state, gate)
                }
                Err(reason) => (SlotState::Stopped { reason }, ResumeGate::Ready),
            }
        };
        Slot {
            target,
            session_token,
            state,
            pending: VecDeque::new(),
            queued: VecDeque::new(),
            resume_gate,
            suppressed_resume: None,
            expects_login: false,
            backoff_attempts: 0,
        }
    }

    fn ensure_primary_open(&mut self, at: Duration, command: &Command) {
        let target = match self.primary.as_ref() {
            Some(slot)
                if matches!(
                    slot.state,
                    SlotState::Idle
                        | SlotState::WaitingReconnect { .. }
                        | SlotState::Stopped { .. }
                ) =>
            {
                slot.target.clone()
            }
            _ => return,
        };
        let authenticates = matches!(command, Command::LogIn { .. } | Command::Register { .. });
        match self.open_session(at, &target) {
            Ok(state) => {
                if let Some(slot) = &mut self.primary {
                    slot.state = state;
                    slot.backoff_attempts = 0;
                    slot.suppressed_resume = None;
                    slot.resume_gate = if authenticates {
                        ResumeGate::Ready
                    } else {
                        initial_resume_gate(SlotRole::Primary, &slot.target, &slot.session_token)
                    };
                }
                self.drain_slot_events(at, SlotRole::Primary);
            }
            Err(reason) => {
                if let Some(slot) = &mut self.primary {
                    slot.state = SlotState::Stopped { reason };
                }
            }
        }
    }

    fn step_slot(&mut self, at: Duration, role: SlotRole) {
        enum Action {
            None,
            Poll,
            Reconnect,
        }
        let action = match self.slot_mut(role).as_ref().map(|slot| &slot.state) {
            Some(SlotState::Open { .. }) => Action::Poll,
            Some(SlotState::WaitingReconnect { due }) if at >= *due => Action::Reconnect,
            _ => Action::None,
        };
        match action {
            Action::None => {}
            Action::Poll => {
                if let Some(slot) = self.slot_mut(role).as_mut() {
                    slot.reset_backoff_if_stable(at);
                    if let SlotState::Open { session, .. } = &mut slot.state {
                        session.poll(at);
                    }
                }
                self.drain_slot_events(at, role);
                if role == SlotRole::Side {
                    self.hang_up_idle_side();
                }
            }
            Action::Reconnect => {
                let Some(mut slot) = self.slot_mut(role).take() else {
                    return;
                };
                match self.open_session(at, &slot.target) {
                    Ok(state) => {
                        slot.state = state;
                        slot.suppressed_resume = None;
                        slot.resume_gate =
                            initial_resume_gate(role, &slot.target, &slot.session_token);
                        *self.slot_mut(role) = Some(slot);
                        self.drain_slot_events(at, role);
                    }
                    Err(reason) => {
                        if reason.kind.clears_session() {
                            slot.session_token = None;
                        }
                        slot.resume_gate = ResumeGate::Ready;
                        slot.suppressed_resume = None;
                        if role == SlotRole::Primary {
                            self.push_critical_event(
                                Some(slot.target.clone()),
                                Event::Ended(reason.clone()),
                            );
                            slot.state = next_failed_state(at, &mut slot, reason);
                            self.primary = Some(slot);
                        }
                    }
                }
            }
        }
    }

    fn submit_on_slot(
        &mut self,
        at: Duration,
        role: SlotRole,
        request: RequestId,
        command: Command,
    ) {
        let outcome = {
            let Some(slot) = self.slot_mut(role).as_mut() else {
                self.push_critical_event(
                    None,
                    Event::Answered {
                        request,
                        result: Err(FaultKind::Unreachable.into()),
                    },
                );
                return;
            };
            if slot.pending.len() + slot.queued.len() >= MAX_PENDING_REQUESTS {
                Err(Fault::new(FaultKind::Busy))
            } else {
                match &mut slot.state {
                    SlotState::Open { session, .. } => {
                        if slot.resume_gate != ResumeGate::Ready {
                            slot.queued.push_back((request, command));
                            Ok(())
                        } else {
                            let kind = pending_kind(&command);
                            match session.submit(request, command) {
                                Ok(()) => {
                                    if role == SlotRole::Side && kind == PendingKind::Authenticates
                                    {
                                        slot.expects_login = true;
                                    }
                                    slot.pending.push_back(PendingRequest { id: request, kind });
                                    Ok(())
                                }
                                Err(fault) => Err(fault),
                            }
                        }
                    }
                    SlotState::Idle if matches!(command, Command::CancelSearch) => {
                        let target = Some(slot.target.clone());
                        self.push_critical_event(
                            target,
                            Event::Answered {
                                request,
                                result: Ok(Answer::Done),
                            },
                        );
                        return;
                    }
                    SlotState::Idle | SlotState::WaitingReconnect { .. } => {
                        Err(Fault::new(FaultKind::Unreachable))
                    }
                    SlotState::Stopped { reason } => Err(reason.clone()),
                }
            }
        };
        match outcome {
            Ok(()) => self.drain_slot_events(at, role),
            Err(fault) => {
                let target = self.slot_mut(role).as_ref().map(|slot| slot.target.clone());
                self.push_critical_event(
                    target,
                    Event::Answered {
                        request,
                        result: Err(fault),
                    },
                );
            }
        }
    }

    fn drain_slot_events(&mut self, at: Duration, role: SlotRole) {
        let mut drained = 0usize;
        loop {
            let next = {
                let Some(slot) = self.slot_mut(role).as_mut() else {
                    return;
                };
                slot.reset_backoff_if_stable(at);
                match &mut slot.state {
                    SlotState::Open { session, .. } => session.next_event(),
                    SlotState::Idle
                    | SlotState::WaitingReconnect { .. }
                    | SlotState::Stopped { .. } => return,
                }
            };
            let Some(event) = next else {
                return;
            };
            drained += 1;
            if drained > MAX_QUEUED_EVENTS
                || (!is_critical_event(&event) && self.events.len() >= MAX_QUEUED_EVENTS - 1)
            {
                self.handle_slot_flood(role);
                return;
            }
            let Some(out) = self
                .slot_mut(role)
                .as_mut()
                .map(|slot| slot.handle_event(role, &event))
            else {
                return;
            };
            if out.forward {
                let target = self.slot_mut(role).as_ref().map(|slot| slot.target.clone());
                if is_critical_event(&event) {
                    self.push_critical_event(target, event);
                } else {
                    self.push_event(target, event);
                }
            }
            if let Some(token) = out.resume_token
                && let Err(fault) = self.submit_auto_resume(role, token)
            {
                self.handle_slot_failure(at, role, fault, true);
                return;
            }
            if out.flush_queued {
                self.flush_queued_commands(role);
            }
            if let Some(fault) = out.ended_fault {
                self.handle_slot_failure(at, role, fault, true);
                return;
            }
            if out.idle_unauthenticated && role == SlotRole::Primary {
                if let Some(slot) = &mut self.primary {
                    if let Some(link) = slot.active_link() {
                        self.errands.push_back(Errand::HangUp(link));
                    }
                    slot.state = SlotState::Idle;
                    slot.resume_gate = ResumeGate::Ready;
                    slot.suppressed_resume = None;
                    slot.backoff_attempts = 0;
                }
                return;
            }
        }
    }

    fn submit_auto_resume(&mut self, role: SlotRole, token: Secret) -> Result<(), Fault> {
        let resume_req = self.alloc_request();
        let Some(slot) = self.slot_mut(role).as_mut() else {
            return Ok(());
        };
        if let SlotState::Open { session, .. } = &mut slot.state {
            session.submit(resume_req, Command::Resume(token))?;
            slot.resume_gate = ResumeGate::Resuming(resume_req);
        }
        Ok(())
    }

    fn flush_queued_commands(&mut self, role: SlotRole) {
        let mut rejected = Vec::new();
        let target = if let Some(slot) = self.slot_mut(role).as_mut() {
            if let SlotState::Open { session, .. } = &mut slot.state {
                while let Some((request, command)) = slot.queued.pop_front() {
                    let kind = pending_kind(&command);
                    match session.submit(request, command) {
                        Ok(()) => slot.pending.push_back(PendingRequest { id: request, kind }),
                        Err(fault) => rejected.push((request, fault)),
                    }
                }
            }
            Some(slot.target.clone())
        } else {
            None
        };
        for (request, fault) in rejected {
            self.push_critical_event(
                target.clone(),
                Event::Answered {
                    request,
                    result: Err(fault),
                },
            );
        }
    }

    fn hang_up_idle_side(&mut self) {
        let is_idle = self
            .side
            .as_ref()
            .is_some_and(|slot| slot.pending.is_empty() && slot.queued.is_empty());
        if is_idle
            && let Some(slot) = self.side.take()
            && let Some(link) = slot.active_link()
        {
            self.errands.push_back(Errand::HangUp(link));
        }
    }

    fn fail_slot_requests(&mut self, slot: &mut Slot, fault: &Fault) {
        slot.resume_gate = ResumeGate::Ready;
        slot.suppressed_resume = None;
        slot.expects_login = false;
        let pending = std::mem::take(&mut slot.pending);
        let queued = std::mem::take(&mut slot.queued);
        for entry in pending {
            self.push_critical_event(
                Some(slot.target.clone()),
                Event::Answered {
                    request: entry.id,
                    result: Err(fault.clone()),
                },
            );
        }
        for (request, _) in queued {
            self.push_critical_event(
                Some(slot.target.clone()),
                Event::Answered {
                    request,
                    result: Err(fault.clone()),
                },
            );
        }
    }

    fn handle_slot_flood(&mut self, role: SlotRole) {
        let fault = Fault::new(FaultKind::ServiceFault);
        let Some(mut slot) = self.slot_mut(role).take() else {
            return;
        };
        if let Some(link) = slot.active_link() {
            self.errands.push_back(Errand::HangUp(link));
        }
        self.fail_slot_requests(&mut slot, &fault);
        if role == SlotRole::Side {
            return;
        }
        let target = slot.target.clone();
        slot.state = SlotState::Stopped {
            reason: fault.clone(),
        };
        self.primary = Some(slot);
        self.push_critical_event(Some(target), Event::Ended(fault));
    }

    fn handle_slot_failure(&mut self, at: Duration, role: SlotRole, fault: Fault, hang_up: bool) {
        let Some(mut slot) = self.slot_mut(role).take() else {
            return;
        };
        slot.reset_backoff_if_stable(at);
        if hang_up && let Some(link) = slot.active_link() {
            self.errands.push_back(Errand::HangUp(link));
        }
        if fault.kind.clears_session() {
            slot.session_token = None;
        }
        self.fail_slot_requests(&mut slot, &fault);
        if role == SlotRole::Side {
            return;
        }
        self.push_critical_event(Some(slot.target.clone()), Event::Ended(fault.clone()));
        slot.state = next_failed_state(at, &mut slot, fault);
        self.primary = Some(slot);
    }

    fn teardown_slot(&mut self, mut slot: Slot, fault: Fault) {
        if let Some(link) = slot.active_link() {
            self.errands.push_back(Errand::HangUp(link));
        }
        self.fail_slot_requests(&mut slot, &fault);
    }

    fn push_event(&mut self, target: Option<Target>, event: Event) {
        if self.events.len() < MAX_QUEUED_EVENTS {
            self.events.push_back(DeskEvent { target, event });
        }
    }

    fn push_critical_event(&mut self, target: Option<Target>, event: Event) {
        if self.events.len() >= MAX_QUEUED_EVENTS {
            if let Some(pos) = self
                .events
                .iter()
                .position(|ev| !is_critical_event(&ev.event))
            {
                self.events.remove(pos);
            } else {
                return;
            }
        }
        self.events.push_back(DeskEvent { target, event });
    }
}

const fn is_critical_event(event: &Event) -> bool {
    matches!(event, Event::Answered { .. } | Event::Ended(_))
}

const fn pending_kind(command: &Command) -> PendingKind {
    match command {
        Command::LogIn { .. } | Command::Register { .. } => PendingKind::Authenticates,
        Command::Resume(_) => PendingKind::Resume,
        Command::LogOut | Command::DeleteAccount { .. } => PendingKind::EndsSession,
        _ => PendingKind::Normal,
    }
}

fn next_failed_state(at: Duration, slot: &mut Slot, fault: Fault) -> SlotState {
    if fault.kind.stops_reconnect() {
        SlotState::Stopped { reason: fault }
    } else if slot.target.kind.account.is_some() && slot.session_token.is_none() {
        slot.backoff_attempts = 0;
        SlotState::Idle
    } else {
        let delay = reconnect_delay(
            slot.backoff_attempts,
            &slot.target.nickname,
            fault.retry_after,
        );
        slot.backoff_attempts = slot.backoff_attempts.saturating_add(1);
        SlotState::WaitingReconnect {
            due: at.saturating_add(delay),
        }
    }
}

fn initial_resume_gate(
    role: SlotRole,
    target: &Target,
    session_token: &Option<Secret>,
) -> ResumeGate {
    if role == SlotRole::Primary && session_token.is_some() && target.kind.account.is_some() {
        ResumeGate::WaitingWelcome
    } else {
        ResumeGate::Ready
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
    let max_retry = Duration::from_secs(MAX_RETRY_AFTER_SECS);
    retry_after.map_or(computed, |floor| computed.max(floor.min(max_retry)))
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
            login: kind.account.map(|_| nickname.to_ascii_lowercase()),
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
        assert!(matches!(
            desk.next_event().map(|ev| ev.event),
            Some(Event::Welcome { .. })
        ));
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
            desk.next_event().map(|ev| ev.event),
            Some(Event::Answered {
                request: search_req,
                result: Err(FaultKind::Unreachable.into()),
            })
        );
        assert_eq!(
            desk.next_event().map(|ev| ev.event),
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

        // LoggedIn updates the stored session token.
        log.lock().expect("lock").events.push_back(Event::LoggedIn {
            me: Me {
                player: PlayerId(7),
                login: "june".into(),
                nickname: "June".into(),
            },
            session: Secret::new("tok_2".into()),
        });
        desk.message(now, link, b"logged_in");
        assert!(matches!(
            desk.next_event().map(|ev| ev.event),
            Some(Event::LoggedIn { .. })
        ));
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
            desk.turn_to(
                Duration::ZERO,
                target(&SERVICE, "league", "June"),
                Some(Secret::new("tok".into())),
            );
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
            assert_eq!(
                desk.next_event().map(|ev| ev.event),
                Some(Event::Ended(fault.into()))
            );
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
        desk.turn_to(
            Duration::ZERO,
            target(&SERVICE, "league", "June"),
            Some(Secret::new("tok".into())),
        );
        let link = match desk.next_errand() {
            Some(Errand::Dial { link, .. }) => link,
            other => panic!("{other:?}"),
        };
        // Complete Welcome -> LoggedIn so commands submit directly instead of queuing behind Resume.
        {
            let mut guard = log.lock().expect("lock");
            guard.events.push_back(Event::Welcome {
                name: "League".into(),
                queues: vec![],
            });
            guard.events.push_back(Event::LoggedIn {
                me: Me {
                    player: PlayerId(1),
                    login: "june".into(),
                    nickname: "June".into(),
                },
                session: Secret::new("tok".into()),
            });
        }
        desk.message(Duration::ZERO, link, b"ready");
        while desk.next_event().is_some() {}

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
            desk.next_event().map(|ev| ev.event),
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
            last = Some(ev.event);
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
            desk.next_event().map(|ev| ev.event),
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
            desk.next_event().map(|ev| ev.event),
            Some(Event::Answered {
                request: search,
                result: Ok(Answer::Done),
            })
        );
        assert!(matches!(
            desk.next_event().map(|ev| ev.event),
            Some(Event::Assigned(_))
        ));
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
            desk.next_event().map(|ev| ev.event),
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
        assert!(matches!(
            desk.next_event().map(|ev| ev.event),
            Some(Event::Welcome { .. })
        ));
        let resume_req = log.lock().expect("lock").commands.last().expect("resume").0;
        log.lock().expect("lock").events.push_back(Event::Answered {
            request: resume_req,
            result: Err(FaultKind::SessionEnded.into()),
        });
        desk.message(Duration::from_secs(5), link2, b"expired");
        assert_eq!(desk.next_errand(), Some(Errand::HangUp(link2)));
        assert_eq!(
            desk.next_event().map(|ev| ev.event),
            Some(Event::Ended(FaultKind::SessionEnded.into()))
        );
        desk.step(Duration::from_secs(120));
        assert_eq!(desk.next_errand(), None);
    }
}
