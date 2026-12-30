//! Built-in connectors for direct-connect match servers and unavailable service types.

use crate::{
    Answer, Assignment, Command, Connector, Coordinator, Descriptor, Event, Fault, FaultKind,
    GameAddress, Opened, RequestId,
};
use std::{collections::VecDeque, time::Duration};

/// A match server dialed directly by its address, without accounts or a control socket.
///
/// Submitting [`Command::Search`] immediately yields [`Event::Answered`] followed by
/// [`Event::Assigned`] carrying the player-chosen address and no seat key.
pub struct Direct(pub &'static Descriptor);

struct DirectSession {
    address: GameAddress,
    nickname: String,
    events: VecDeque<Event>,
}

impl Connector for Direct {
    fn descriptor(&self) -> &'static Descriptor {
        self.0
    }

    fn open(&self, address: &str, nickname: &str) -> Result<Opened, Fault> {
        let is_bad_address = address.is_empty()
            || address
                .chars()
                .any(|ch| ch.is_control() || ch.is_whitespace());
        if is_bad_address {
            return Err(FaultKind::BadAddress.into());
        }
        if !self.0.nickname.accepts(nickname) {
            return Err(FaultKind::BadText.into());
        }
        let session = DirectSession {
            address: GameAddress::chosen_by_player(address),
            nickname: nickname.to_owned(),
            events: VecDeque::new(),
        };
        Ok(Opened {
            session: Box::new(session),
            dial: None,
        })
    }
}

impl Coordinator for DirectSession {
    fn submit(&mut self, request: RequestId, command: Command) -> Result<(), Fault> {
        match command {
            Command::Search { .. } => {
                let (address, nickname) = (self.address.clone(), self.nickname.clone());
                self.events.push_back(Event::Answered {
                    request,
                    result: Ok(Answer::Done),
                });
                self.events.push_back(Event::Assigned(Assignment {
                    match_id: None,
                    address,
                    nickname,
                    key: None,
                }));
                Ok(())
            }
            Command::CancelSearch => {
                self.events.push_back(Event::Answered {
                    request,
                    result: Ok(Answer::Done),
                });
                self.events.push_back(Event::SearchEnded {
                    cooldown: Duration::ZERO,
                });
                Ok(())
            }
            _ => Err(FaultKind::NotOffered.into()),
        }
    }

    fn receive(&mut self, _message: &[u8]) -> Result<(), Fault> {
        Err(FaultKind::NotThisService.into())
    }

    fn set_nickname(&mut self, nickname: &str) {
        self.nickname.clear();
        self.nickname.push_str(nickname);
    }

    fn next_outgoing(&mut self) -> Option<Vec<u8>> {
        None
    }

    fn next_event(&mut self) -> Option<Event> {
        self.events.pop_front()
    }
}

/// Connector for a recognized service type whose transport client is not linked into this build.
///
/// Allows existing saved account files for that service type to load and round-trip
/// cleanly while honestly reporting [`FaultKind::Unavailable`] whenever the player
/// tries to contact the service.
pub struct Unavailable(pub &'static Descriptor);

impl Connector for Unavailable {
    fn descriptor(&self) -> &'static Descriptor {
        self.0
    }

    fn open(&self, _address: &str, _nickname: &str) -> Result<Opened, Fault> {
        Err(FaultKind::Unavailable.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Features, Mode, Queue, TextRule};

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

    #[test]
    fn direct_search_produces_immediate_assignment_and_rejects_account_commands() {
        let connector = Direct(&PLAIN);
        let mut opened = connector.open("127.0.0.1:7420", "June").expect("open");
        assert_eq!(opened.dial, None);
        let queue = Queue {
            mode: Mode::SoloMid,
            is_ranked: false,
        };
        opened
            .session
            .submit(
                RequestId(1),
                Command::Search {
                    queue,
                    allows_bots: true,
                },
            )
            .expect("search");
        assert_eq!(
            opened.session.next_event(),
            Some(Event::Answered {
                request: RequestId(1),
                result: Ok(Answer::Done),
            })
        );
        assert_eq!(
            opened.session.next_event(),
            Some(Event::Assigned(Assignment {
                match_id: None,
                address: GameAddress::chosen_by_player("127.0.0.1:7420"),
                nickname: "June".into(),
                key: None,
            }))
        );
        assert_eq!(opened.session.next_event(), None);

        let refused = opened
            .session
            .submit(RequestId(2), Command::LogOut)
            .unwrap_err();
        assert_eq!(refused.kind, FaultKind::NotOffered);
    }

    #[test]
    fn direct_cancel_search_and_validation_behave_cleanly() {
        let connector = Direct(&PLAIN);
        assert_eq!(
            connector.open("", "June").err(),
            Some(FaultKind::BadAddress.into())
        );
        assert_eq!(
            connector.open("127.0.0.1 7420", "June").err(),
            Some(FaultKind::BadAddress.into())
        );
        assert_eq!(
            connector.open("127.0.0.1:7420", "").err(),
            Some(FaultKind::BadText.into())
        );

        let mut opened = connector.open("127.0.0.1:7420", "June").expect("open");
        opened
            .session
            .submit(RequestId(3), Command::CancelSearch)
            .expect("cancel");
        assert_eq!(
            opened.session.next_event(),
            Some(Event::Answered {
                request: RequestId(3),
                result: Ok(Answer::Done),
            })
        );
        assert_eq!(
            opened.session.next_event(),
            Some(Event::SearchEnded {
                cooldown: Duration::ZERO,
            })
        );
        assert_eq!(
            opened.session.receive(b"hello").err(),
            Some(FaultKind::NotThisService.into())
        );
    }

    #[test]
    fn unavailable_connector_honestly_reports_unavailable() {
        let connector = Unavailable(&PLAIN);
        assert_eq!(connector.descriptor().id, "dotaoss");
        assert_eq!(
            connector.open("play.example.org", "June").err(),
            Some(FaultKind::Unavailable.into())
        );
    }
}
