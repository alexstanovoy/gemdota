#![deny(clippy::float_arithmetic)]
//! Adapter for bota's current seat API. Socket and replay code in that
//! dependency must stay out of the engine's feature graph.
use bota_client_core::{
    Ingested, IssuedOrder, Lobby, Seat, SessionError, SessionOptions, order_legality::Verdict,
};
use bota_proto::{OutgoingOrder, RejectReason, ServerMsg};
use gemdota2_engine::api::{LobbyView, RoutedOrder, SessionPort, TickRate, TimingError, Update};
use std::sync::Arc;

#[derive(Debug, PartialEq, Eq)]
pub enum Fault {
    ExpectedWelcome,
    NotSeated,
    IncompleteTick,
    Timing(TimingError),
    Session(SessionError),
    Illegal(RejectReason),
}

#[derive(Default)]
pub struct Session {
    lobby: Lobby,
    seat: Option<Seat>,
    incomplete: bool,
}

impl Session {
    fn welcome(&mut self, message: &ServerMsg) -> Result<(), Fault> {
        match message {
            ServerMsg::Welcome { .. } => self.lobby.observe(message),
            ServerMsg::WireMismatch { server_fingerprint } => {
                return Err(Fault::Session(SessionError::WireMismatch {
                    server: *server_fingerprint,
                }));
            }
            ServerMsg::Refused { reason } => {
                return Err(Fault::Session(SessionError::Refused(*reason)));
            }
            _ => return Err(Fault::ExpectedWelcome),
        }
        let seated = self.lobby.seated().ok_or(Fault::NotSeated)?;
        self.seat = Some(Seat::new(seated, SessionOptions::default()));
        Ok(())
    }
}

impl SessionPort for Session {
    type Error = Fault;

    fn lobby(&self) -> LobbyView<'_> {
        LobbyView {
            slot: self.lobby.slot,
            seats: &self.lobby.slots,
            heroes: &self.lobby.heroes,
            pick: &self.lobby.pick,
        }
    }

    fn ingest(&mut self, message: ServerMsg) -> Result<Update, Fault> {
        if self.seat.is_none() {
            self.welcome(&message)?;
        }
        let seat = self.seat.as_mut().ok_or(Fault::NotSeated)?;
        let start = if let ServerMsg::MatchStart { info } = &message {
            Some((
                TickRate::announced(info).map_err(Fault::Timing)?,
                info.rules.pregame_ticks,
                info.match_id,
            ))
        } else {
            None
        };
        // Retain the live batch across Seat's consuming fold. Skipped prefixes
        // remain in the shared view and are dispatched separately by World.
        let events = match &message {
            ServerMsg::Events { events, .. } => events.clone(),
            _ => Vec::new(),
        };
        let result = seat
            .ingest(message, &mut ())
            .map_err(|e| Fault::Session(e.into()))?;
        Ok(match result {
            Ingested::Passed(msg) => match *msg {
                ServerMsg::Welcome { .. } if seat.session().is_some() => Update::Resume,
                ServerMsg::Welcome { .. } | ServerMsg::LobbyState { .. } => {
                    self.lobby.observe(&msg);
                    Update::Lobby
                }
                ServerMsg::Heard(heard) => Update::Heard(heard),
                ServerMsg::Ping => Update::Ping,
                _ => Update::Other,
            },
            Ingested::Started { team, .. } => {
                let (rate, pregame, match_id) = start.ok_or(Fault::ExpectedWelcome)?;
                Update::Start {
                    match_id,
                    rate,
                    pregame,
                    team,
                }
            }
            Ingested::Snapshot { .. } => {
                self.incomplete = true;
                Update::Other
            }
            Ingested::TickComplete { .. } => {
                let view = seat
                    .session()
                    .and_then(|s| s.current_arc())
                    .ok_or(Fault::IncompleteTick)?;
                self.incomplete = false;
                Update::Complete {
                    view: Arc::clone(view),
                    events,
                }
            }
            Ingested::Rejected { seq, reason } => Update::Rejected { seq, reason },
            Ingested::Over { .. } | Ingested::Aborted { .. } => Update::End,
            Ingested::Resumed { .. } | Ingested::Unheard => Update::Other,
        })
    }

    fn issue(&mut self, order: RoutedOrder) -> Result<OutgoingOrder, Fault> {
        if self.incomplete {
            return Err(Fault::IncompleteTick);
        }
        let session = self
            .seat
            .as_mut()
            .and_then(Seat::session_mut)
            .ok_or(Fault::NotSeated)?;
        let context = session.order_context().ok_or(Fault::IncompleteTick)?;
        if let Verdict::Illegal(reason) = context.check(None, order.order(), false) {
            return Err(Fault::Illegal(reason));
        }
        let mut sent = session
            .issue(IssuedOrder::hero(order.order()))
            .map_err(Fault::Session)?;
        // The pinned session stamps the latest receipt. Preserve the actual
        // observed tick on the wire until issue accepts it directly.
        sent.seen = order.seen();
        Ok(sent)
    }

    fn end_turn(&mut self) -> Option<u32> {
        if self.incomplete {
            return None;
        }
        self.seat.as_mut()?.session_mut()?.end_turn()
    }
}

mod wire;
pub use wire::{Wire, WireError};
