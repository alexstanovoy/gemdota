//! Deterministic scripted coordinator for unit and end-to-end tests.
//!
//! Enabled strictly behind `feature = "fixture"` (forbidden in product builds).

use crate::{
    Answer, Command, Connector, Coordinator, Descriptor, Dial, Event, Fault, Opened, RequestId,
};
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex},
    time::Duration,
};

/// One command submitted to a [`Scripted`] coordinator session.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecordedCommand {
    pub address: String,
    pub nickname: String,
    pub request: RequestId,
    pub command: Command,
}

/// Scripted reaction executed when a [`Scripted`] session receives a command.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Reaction {
    /// Leave the request pending until events are pushed manually via [`ScriptHandle::push_event`].
    Hold,
    /// Immediately reject [`Coordinator::submit`] with `Fault`.
    RejectSubmit(Fault),
    /// Immediately enqueue `Event::Answered { request, result }` followed by `events`.
    Answer {
        result: Result<Answer, Fault>,
        events: Vec<Event>,
    },
}

#[derive(Default)]
struct Shared {
    open_count: usize,
    dial: Option<Dial>,
    open_fault: Option<Fault>,
    recorded: Vec<RecordedCommand>,
    received_frames: Vec<Vec<u8>>,
    receive_faults: VecDeque<Fault>,
    outgoing: VecDeque<Vec<u8>>,
    events: VecDeque<Event>,
    reactions: VecDeque<Reaction>,
    default_reaction: Option<Reaction>,
    last_poll: Option<Duration>,
}

/// Shared test control handle paired with a [`Scripted`] connector.
#[derive(Clone)]
pub struct ScriptHandle {
    shared: Arc<Mutex<Shared>>,
}

impl ScriptHandle {
    /// Total number of sessions opened through this connector.
    #[must_use]
    pub fn open_count(&self) -> usize {
        self.shared.lock().expect("scripted lock").open_count
    }

    /// Snapshot of all commands recorded so far without draining them.
    #[must_use]
    pub fn recorded(&self) -> Vec<RecordedCommand> {
        self.shared.lock().expect("scripted lock").recorded.clone()
    }

    /// Drains and returns all commands submitted since the last call.
    #[must_use]
    pub fn take_recorded(&self) -> Vec<RecordedCommand> {
        std::mem::take(&mut self.shared.lock().expect("scripted lock").recorded)
    }

    /// Drains and returns all raw binary frames delivered via [`Coordinator::receive`].
    #[must_use]
    pub fn take_received_frames(&self) -> Vec<Vec<u8>> {
        std::mem::take(&mut self.shared.lock().expect("scripted lock").received_frames)
    }

    /// Most recent monotonic timestamp passed to [`Coordinator::poll`].
    #[must_use]
    pub fn last_poll(&self) -> Option<Duration> {
        self.shared.lock().expect("scripted lock").last_poll
    }

    /// Pushes an unsolicited or delayed [`Event`] to be drained by the client.
    pub fn push_event(&self, event: Event) {
        self.shared
            .lock()
            .expect("scripted lock")
            .events
            .push_back(event);
    }

    /// Pushes an outgoing binary frame to be drained via [`Coordinator::next_outgoing`].
    pub fn push_outgoing(&self, frame: Vec<u8>) {
        self.shared
            .lock()
            .expect("scripted lock")
            .outgoing
            .push_back(frame);
    }

    /// Schedules the next [`Coordinator::receive`] call to fail with `fault`.
    pub fn fail_next_receive(&self, fault: Fault) {
        self.shared
            .lock()
            .expect("scripted lock")
            .receive_faults
            .push_back(fault);
    }

    /// Queues one FIFO reaction for the next submitted command.
    pub fn queue_reaction(&self, reaction: Reaction) {
        self.shared
            .lock()
            .expect("scripted lock")
            .reactions
            .push_back(reaction);
    }

    /// Queues an immediate [`Event::Answered`] reply for the next submitted command.
    pub fn queue_reply(&self, result: Result<Answer, Fault>) {
        self.queue_reaction(Reaction::Answer {
            result,
            events: Vec::new(),
        });
    }

    /// Sets the fallback reaction used when the FIFO reaction queue is empty.
    pub fn set_default_reaction(&self, reaction: Reaction) {
        self.shared.lock().expect("scripted lock").default_reaction = Some(reaction);
    }

    /// Configures subsequent [`Connector::open`] calls to fail with `fault` (or succeed if `None`).
    pub fn set_open_fault(&self, fault: Option<Fault>) {
        self.shared.lock().expect("scripted lock").open_fault = fault;
    }
}

/// Scriptable [`Connector`] for deterministic unit and end-to-end tests.
pub struct Scripted {
    descriptor: &'static Descriptor,
    shared: Arc<Mutex<Shared>>,
}

impl Scripted {
    /// Creates a new scripted connector and its shared [`ScriptHandle`].
    #[must_use]
    pub fn new(descriptor: &'static Descriptor) -> (Self, ScriptHandle) {
        let shared = Arc::new(Mutex::new(Shared::default()));
        (
            Self {
                descriptor,
                shared: Arc::clone(&shared),
            },
            ScriptHandle { shared },
        )
    }

    /// Configures [`Connector::open`] to request a host-managed socket via [`Dial`].
    #[must_use]
    pub fn with_dial(self, dial: Dial) -> Self {
        self.shared.lock().expect("scripted lock").dial = Some(dial);
        self
    }

    /// Configures [`Connector::open`] to fail immediately with `fault`.
    #[must_use]
    pub fn with_open_fault(self, fault: Fault) -> Self {
        self.shared.lock().expect("scripted lock").open_fault = Some(fault);
        self
    }
}

struct ScriptedSession {
    address: String,
    nickname: String,
    shared: Arc<Mutex<Shared>>,
}

impl Connector for Scripted {
    fn descriptor(&self) -> &'static Descriptor {
        self.descriptor
    }

    fn open(&self, address: &str, nickname: &str) -> Result<Opened, Fault> {
        let mut state = self.shared.lock().expect("scripted lock");
        state.open_count += 1;
        if let Some(fault) = state.open_fault.clone() {
            return Err(fault);
        }
        let dial = state.dial.clone();
        drop(state);
        Ok(Opened {
            session: Box::new(ScriptedSession {
                address: address.to_owned(),
                nickname: nickname.to_owned(),
                shared: Arc::clone(&self.shared),
            }),
            dial,
        })
    }
}

impl Coordinator for ScriptedSession {
    fn submit(&mut self, request: RequestId, command: Command) -> Result<(), Fault> {
        let mut state = self.shared.lock().expect("scripted lock");
        state.recorded.push(RecordedCommand {
            address: self.address.clone(),
            nickname: self.nickname.clone(),
            request,
            command,
        });
        let reaction = state
            .reactions
            .pop_front()
            .or_else(|| state.default_reaction.clone())
            .unwrap_or(Reaction::Hold);
        match reaction {
            Reaction::Hold => Ok(()),
            Reaction::RejectSubmit(fault) => Err(fault),
            Reaction::Answer { result, events } => {
                state.events.push_back(Event::Answered { request, result });
                state.events.extend(events);
                Ok(())
            }
        }
    }

    fn receive(&mut self, message: &[u8]) -> Result<(), Fault> {
        let mut state = self.shared.lock().expect("scripted lock");
        state.received_frames.push(message.to_vec());
        if let Some(fault) = state.receive_faults.pop_front() {
            return Err(fault);
        }
        Ok(())
    }

    fn poll(&mut self, at: Duration) {
        self.shared.lock().expect("scripted lock").last_poll = Some(at);
    }

    fn next_outgoing(&mut self) -> Option<Vec<u8>> {
        self.shared
            .lock()
            .expect("scripted lock")
            .outgoing
            .pop_front()
    }

    fn next_event(&mut self) -> Option<Event> {
        self.shared
            .lock()
            .expect("scripted lock")
            .events
            .pop_front()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        AccountRules, Assignment, Desk, Features, GameAddress, GameTransport, MatchId, MatchOver,
        Mode, Offer, OfferId, Queue, SeatKey, Target, TextRule,
    };

    const ANY_NAME: TextRule = TextRule {
        longest: 32,
        admits: |text| !text.is_empty(),
        fault: "bad_name",
    };

    static FIXTURE_DESC: Descriptor = Descriptor {
        id: "scripted",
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

    #[test]
    fn scripted_drives_search_offer_assignment_and_match_over() {
        let (connector, handle) = Scripted::new(&FIXTURE_DESC);
        let mut desk = Desk::new(vec![Box::new(connector)]);
        desk.turn_to(
            Duration::ZERO,
            Target {
                kind: &FIXTURE_DESC,
                address: "play.example.org".into(),
                nickname: "Midnight".into(),
            },
            None,
        );
        let queue = Queue {
            mode: Mode::AllPick,
            is_ranked: true,
        };
        handle.queue_reaction(Reaction::Answer {
            result: Ok(Answer::Done),
            events: vec![Event::Offered(Offer {
                offer: OfferId(9),
                queue,
                answer_within: Duration::from_secs(30),
                accepted: 1,
                of: 10,
            })],
        });
        let req = desk.ask(
            Duration::from_secs(1),
            Command::Search {
                queue,
                allows_bots: false,
            },
        );
        assert_eq!(
            desk.next_event(),
            Some(Event::Answered {
                request: req,
                result: Ok(Answer::Done),
            })
        );
        assert!(matches!(desk.next_event(), Some(Event::Offered(_))));

        let addr = GameAddress::told_endpoints(
            [
                (GameTransport::TlsTcp, "tls://game.example.org:20003"),
                (GameTransport::Wss, "wss://game.example.org:20004/m42"),
            ],
            false,
        )
        .expect("multi-endpoint");
        handle.push_event(Event::Assigned(Assignment {
            match_id: Some(MatchId(42)),
            address: addr,
            nickname: "Midnight".into(),
            key: Some(SeatKey([0x77; 32])),
        }));
        handle.push_event(Event::MatchOver(MatchOver {
            match_id: MatchId(42),
            is_won: Some(true),
            rating: Some([1500, 1525]),
        }));
        desk.step(Duration::from_secs(2));
        assert!(matches!(desk.next_event(), Some(Event::Assigned(_))));
        assert!(matches!(desk.next_event(), Some(Event::MatchOver(_))));
        assert_eq!(handle.take_recorded().len(), 1);
        assert_eq!(handle.last_poll(), Some(Duration::from_secs(2)));
    }

    #[test]
    fn scripted_supports_host_managed_dial_frames_and_receive_faults() {
        let dial = Dial {
            url: "wss://scripted.example.org/control".into(),
            max_message_bytes: 4096,
        };
        let (connector, handle) = Scripted::new(&FIXTURE_DESC);
        let connector = connector.with_dial(dial.clone());
        let mut desk = Desk::new(vec![Box::new(connector)]);
        desk.turn_to(
            Duration::ZERO,
            Target {
                kind: &FIXTURE_DESC,
                address: "scripted.example.org".into(),
                nickname: "Midnight".into(),
            },
            None,
        );
        let link = match desk.next_errand() {
            Some(crate::Errand::Dial { link, dial: got }) => {
                assert_eq!(got, dial);
                link
            }
            other => panic!("expected Dial, got {other:?}"),
        };
        handle.push_outgoing(b"hello-frame".to_vec());
        assert_eq!(desk.outgoing(link), Some(b"hello-frame".to_vec()));

        handle.fail_next_receive(crate::FaultKind::NotThisService.into());
        desk.message(Duration::from_secs(1), link, b"garbage");
        assert_eq!(handle.take_received_frames(), vec![b"garbage".to_vec()]);
        assert_eq!(desk.next_errand(), Some(crate::Errand::HangUp(link)));
        assert_eq!(
            desk.next_event(),
            Some(Event::Ended(crate::FaultKind::NotThisService.into()))
        );
        assert_eq!(handle.open_count(), 1);
    }
}
