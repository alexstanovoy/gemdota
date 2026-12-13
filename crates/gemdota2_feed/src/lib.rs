#![deny(clippy::float_arithmetic)]
//! Adapter for bota's current seat API. Socket and replay code in that
//! dependency must stay out of the engine's feature graph.
use bota_client_core::{
    Ingested, IssuedOrder, Lobby, Seat, SessionError, SessionOptions, order_legality::Verdict,
};
use bota_proto::{OutgoingOrder, RejectReason, ServerMsg};
use gemdota2_engine::api::{
    LobbyView, Outcome, RoutedOrder, SessionPort, TickRate, TimingError, Update,
};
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
    pending: Option<Box<Pending>>,
}

struct Pending {
    view: bota_proto::WorldView,
    workshop: Option<bota_proto::WorkshopCastabilityView>,
}

impl Session {
    // Hold the incomplete suffix outside Seat. Order checks and ledger writes
    // continue against the previous complete record even during a long stall.
    fn stage(&mut self, message: ServerMsg) -> Result<Option<ServerMsg>, Fault> {
        match message {
            ServerMsg::Snapshot { view } => {
                if self.pending.is_some() || self.seat.as_ref().and_then(Seat::session).is_none() {
                    return Err(Fault::IncompleteTick);
                }
                self.pending = Some(Box::new(Pending {
                    view,
                    workshop: None,
                }));
                Ok(None)
            }
            ServerMsg::WorkshopCastability(extra) => {
                let pending = self.pending.as_mut().ok_or(Fault::IncompleteTick)?;
                if pending.workshop.is_some() {
                    return Err(Fault::IncompleteTick);
                }
                pending.workshop = Some(extra);
                Ok(None)
            }
            ServerMsg::Events { tick, .. } => {
                let pending = self.pending.take().ok_or(Fault::IncompleteTick)?;
                if pending.view.tick != tick {
                    return Err(Fault::IncompleteTick);
                }
                let seat = self.seat.as_mut().ok_or(Fault::NotSeated)?;
                seat.ingest(ServerMsg::Snapshot { view: pending.view }, &mut ())
                    .map_err(|e| Fault::Session(e.into()))?;
                if let Some(extra) = pending.workshop {
                    seat.ingest(ServerMsg::WorkshopCastability(extra), &mut ())
                        .map_err(|e| Fault::Session(e.into()))?;
                }
                Ok(Some(message))
            }
            ServerMsg::MatchOver { .. } | ServerMsg::MatchAborted { .. }
                if self.pending.is_some() =>
            {
                Err(Fault::IncompleteTick)
            }
            ServerMsg::Welcome { .. } => {
                self.pending = None;
                Ok(Some(message))
            }
            other => Ok(Some(other)),
        }
    }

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
            same_heroes: self.lobby.same_heroes,
            connection: self.seat.as_ref().and_then(Seat::seated).map(|s| s.player),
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
        let Some(message) = self.stage(message)? else {
            return Ok(Update::Other);
        };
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
                ServerMsg::OrderReceived { seq, tick, .. } if seat.session().is_some() => {
                    Update::Receipt {
                        seq,
                        earliest: gemdota2_engine::api::Tick::from_record(tick),
                    }
                }
                ServerMsg::Heard(heard) => Update::Heard(heard),
                ServerMsg::PauseChanged { tick, .. } => {
                    Update::Paused(gemdota2_engine::api::Tick::from_record(tick))
                }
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
            Ingested::Snapshot { .. } => return Err(Fault::IncompleteTick),
            Ingested::TickComplete { .. } => {
                let view = seat
                    .session()
                    .and_then(|s| s.current_arc())
                    .ok_or(Fault::IncompleteTick)?;
                let scan = view
                    .viewer
                    .and_then(|team| seat.session()?.scan(team))
                    .map(|side| gemdota2_engine::api::ScanState {
                        charges: side.ledger.charges,
                        available: matches!(
                            bota_client_core::order_legality::scan_legality(Some(&side)),
                            Verdict::Legal
                        ),
                    });
                Update::Complete {
                    scan,
                    view: Arc::clone(view),
                    events,
                }
            }
            Ingested::Rejected { seq, reason } => Update::Rejected { seq, reason },
            Ingested::Over { winner, .. } => Update::End(Outcome::Finished(winner)),
            Ingested::Aborted { reason, .. } => Update::End(Outcome::Aborted(reason)),
            Ingested::Resumed { .. } | Ingested::Unheard => Update::Other,
        })
    }

    fn quotes<'a>(
        &'a self,
        view: &'a bota_proto::WorldView,
        seat: bota_proto::SlotId,
    ) -> Option<impl Fn(bota_proto::ItemId) -> gemdota2_engine::api::Quote + 'a> {
        use bota_client_core::shop;
        let statics = self.seat.as_ref()?.session()?.statics();
        let player = view.player(seat)?;
        if Some(player.team) != view.viewer || self.lobby.slot != Some(seat) {
            return None;
        }
        let held = shop::held_items(view, player);
        let primary = shop::primary_of(player);
        Some(move |id| gemdota2_engine::api::Quote {
            cost: shop::price_for(id, &held, primary).max(0) as u32,
            stock: view
                .stock
                .iter()
                .find(|s| s.team == player.team && s.item == id)
                .map(|s| u16::from(s.left)),
            owned: held.contains(&id),
            available: shop::purchase_availability(view, player, statics, id)
                == shop::PurchaseAvailability::Available,
        })
    }

    fn issue(&mut self, order: RoutedOrder) -> Result<OutgoingOrder, Fault> {
        let session = self
            .seat
            .as_mut()
            .and_then(Seat::session_mut)
            .ok_or(Fault::NotSeated)?;
        let context = session.order_context().ok_or(Fault::IncompleteTick)?;
        if let Verdict::Illegal(reason) = context.check(order.unit(), order.order(), order.queued())
        {
            return Err(Fault::Illegal(reason));
        }
        // Generic snapshot admission cannot see the scan ledger. The
        // authoritative session has already folded the event-only suffix.
        if matches!(order.order(), bota_proto::Order::Scan { .. }) {
            let side = session
                .current()
                .and_then(|v| v.viewer)
                .and_then(|team| session.scan(team));
            if let Verdict::Illegal(reason) =
                bota_client_core::order_legality::scan_legality(side.as_ref())
            {
                return Err(Fault::Illegal(reason));
            }
        }
        let mut request = match order.unit() {
            Some(unit) => IssuedOrder::courier(unit, order.order()),
            None => IssuedOrder::hero(order.order()),
        };
        if order.queued() {
            request = request.queued();
        }
        let mut sent = session.issue(request).map_err(Fault::Session)?;
        // The pinned session stamps the latest receipt. Preserve the actual
        // observed tick on the wire until issue accepts it directly.
        sent.seen = order.seen();
        Ok(sent)
    }

    fn pause(&self) -> Option<bota_proto::PauseView> {
        self.seat.as_ref()?.session()?.pause()
    }

    fn end_turn(&mut self) -> Option<u32> {
        self.seat.as_mut()?.session_mut()?.end_turn()
    }
}

mod replay;
mod wire;
pub use replay::{ReplayError, ReplayFeed};
pub use wire::{Wire, WireError};
