//! The connection of a player to their server. Whoever holds the window asks it once a frame, and a
//! test does without a window.
use dotaoss_client::{DEFAULT_IO_TIMEOUT, Link, Net, Redial, Transport};
use dotaoss_proto::{ClientMsg, MatchAction};
use gemdota2_present::api::{HeldSeat, Input, Instant, Phase, Presenter, Role};
use std::{io, task::Waker, thread};

/// How a connection that broke is made again: for about two and a half minutes, and never once the
/// match is over or the server has turned the player away.
pub const REDIAL: Redial = Redial::DEFAULT;

/// How much is still heard of a server that was told that a seat is given up. Hanging up at once
/// could take the word back on its way.
const LAST_WORDS: usize = 8;

#[derive(Default)]
pub struct ServerLink {
    net: Option<Net>,
}

impl ServerLink {
    /// Connect to a server that the client has greeted already.
    pub fn open(address: &str) -> io::Result<Self> {
        let net = Net::connect_with(address, REDIAL)?;
        Ok(Self { net: Some(net) })
    }

    /// Let `waker` know of all that comes.
    pub fn set_waker(&self, waker: Waker) {
        if let Some(net) = &self.net {
            net.set_waker(waker);
        }
    }

    #[must_use]
    pub fn is_open(&self) -> bool {
        self.net.is_some()
    }

    /// Connect as the menu asks. The menu tells why if that fails.
    pub fn connect(
        &mut self,
        presenter: &mut Presenter,
        at: Instant,
        address: &str,
        name: String,
        role: Role,
    ) {
        self.net = None;
        let opened = Self::open(address).map_err(|err| err.to_string());
        let greeted = opened.and_then(|link| {
            // The menu greets by itself, and with the key of the seat if there is one to come back to.
            if presenter.phase() != Phase::Connecting {
                if presenter.phase() != Phase::Offline {
                    presenter.reset_network(at);
                }
                let greeted = presenter.input(at, Input::Connect { name, role });
                greeted.map_err(|err| err.to_string())?;
            }
            Ok(link)
        });
        match greeted {
            Ok(link) => {
                *self = link;
                self.flush(presenter);
            }
            Err(err) => {
                tracing::error!(address, error = %err, "connect failed");
                presenter.reset_network(at);
                presenter.report_connection_error(format!("connect to {address} failed: {err}"));
            }
        }
    }

    pub fn disconnect(&mut self, presenter: &mut Presenter, at: Instant) {
        self.flush(presenter);
        self.net = None;
        if presenter.phase() != Phase::Offline {
            presenter.reset_network(at);
        }
    }

    /// Drop the connection for something else that is on now.
    pub fn hang_up(&mut self) {
        self.net = None;
    }

    /// Take in what the server has said, and tell it what the player wants.
    pub fn sync(&mut self, presenter: &mut Presenter, mut now: impl FnMut() -> Instant) {
        let Some(net) = &mut self.net else {
            return;
        };
        // Asked first: a link that has closed has nothing to say but what is there by then, and the
        // end of a match is the last of it.
        let closed = net.is_closed();
        let mismatch = net.build_mismatch().filter(|_| closed);
        let is_redialing = net.is_redialing();
        let messages = net.poll();
        if is_redialing {
            presenter.on_link_lost(now());
        }
        for message in messages {
            if let Err(err) = presenter.on_server_msg(now(), message) {
                tracing::error!(error = %err, "server message error");
                self.net = None;
                if presenter.phase() != Phase::Offline {
                    presenter.on_transport_closed(None);
                }
                return;
            }
        }
        if closed {
            self.net = None;
            let reason = mismatch.map_or_else(
                || "Connection closed by server".to_owned(),
                |err| format!("Server build mismatch: {err}"),
            );
            presenter.on_transport_closed(Some(reason));
            return;
        }
        self.flush(presenter);
    }

    /// While the connection is made again, what the player wants waits with the client, which knows
    /// what is still true once the server has answered.
    pub fn flush(&mut self, presenter: &mut Presenter) {
        if let Some(net) = &mut self.net
            && !presenter.is_link_lost()
            && let Err(err) = presenter.send_all(|message| net.send(message))
        {
            tracing::warn!(error = %err, "network send error");
        }
    }
}

/// Tell the server that the player does not come back, so that nobody waits for them. This is a
/// favour to the others: the player goes on without waiting for it, and nothing hangs on it.
pub fn give_up(seat: HeldSeat) -> thread::JoinHandle<io::Result<()>> {
    thread::spawn(move || {
        let link = Link::connect(seat.address(), DEFAULT_IO_TIMEOUT)?;
        let mut link = link.with_redial(REDIAL);
        dotaoss_client::greet(&mut link, Role::Player, seat.name(), Some(seat.key()))?;
        link.send(&ClientMsg::Match(MatchAction::Leave))?;
        for _ in 0..LAST_WORDS {
            if link.recv()?.is_none() {
                break;
            }
        }
        Ok(())
    })
}

/// A page has a schedule of its own, for `Redial` is there for native only.
#[test]
fn a_page_waits_as_long_as_a_native_client() {
    use gemdota2_present::api::Redials;
    use std::time::Duration;
    let of_a_page = Redial {
        attempts: Redials::ATTEMPTS,
        first_wait: Duration::from_nanos(Redials::FIRST_WAIT.nanos()),
        longest_wait: Duration::from_nanos(Redials::LONGEST_WAIT.nanos()),
    };
    assert_eq!(of_a_page, REDIAL);
}
