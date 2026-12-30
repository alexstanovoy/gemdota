//! The connection of a player to their server. Whoever holds the window asks it once a frame, and a
//! test does without a window.
use dotaoss_client_sdk::{Endpoint, Net, Redial, Transport};
use gemdota_present::api::{
    FarewellStep, HeldSeat, Input, Instant, Phase, Presenter, Redials, Role,
};
use std::{
    io,
    sync::mpsc::{self, RecvTimeoutError},
    task::Waker,
    thread,
    time::Duration,
};

/// How a connection that broke is made again: for about two and a half minutes, and never once the
/// match is over or the server has turned the player away.
pub const REDIAL: Redial = Redial::DEFAULT;

/// How long a server that is told of a farewell may be silent. It says something every second.
const FAREWELL_TIMEOUT: Duration = Duration::from_secs(2);
/// How often a farewell looks what there is, and how many times at most.
const FAREWELL_TURN: Duration = Duration::from_millis(100);
const FAREWELL_TURNS: usize = 130;
/// How long the game waits for its farewells as it ends. A server that has just been left lets go of
/// the connection within two seconds, and then the farewell goes through.
const LAST_WAIT: Duration = Duration::from_secs(3);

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
                self.flush(presenter, at);
            }
            Err(err) => {
                tracing::error!(address, error = %err, "connect failed");
                presenter.reset_network(at);
                presenter.report_connection_error(format!("connect to {address} failed: {err}"));
            }
        }
    }

    pub fn disconnect(&mut self, presenter: &mut Presenter, at: Instant) {
        self.flush(presenter, at);
        self.net = None;
        if presenter.phase() != Phase::Offline && presenter.client().session().is_network() {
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
        if net.is_redialing() {
            presenter.on_link_lost(now());
        }
        let messages = net.poll();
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
        self.flush(presenter, now());
    }

    /// Tell the client at once of a connection that broke since the last frame. What the player asks
    /// for from then on is turned down. The transport would keep it, and give an order minutes later.
    pub fn notice_break(&self, presenter: &mut Presenter, at: Instant) {
        if self.net.as_ref().is_some_and(Net::is_redialing) {
            presenter.on_link_lost(at);
        }
    }

    /// While the connection is made again, what the player wants waits with the client, which knows
    /// what is still true once the server has answered.
    pub fn flush(&mut self, presenter: &mut Presenter, at: Instant) {
        self.notice_break(presenter, at);
        if let Some(net) = &mut self.net
            && !presenter.is_link_lost()
            && let Err(err) = presenter.send_all(|message| net.send(message))
        {
            tracing::warn!(error = %err, "network send error");
        }
    }
}

/// The servers that are being told that the player does not come back, so that nobody waits for them.
/// That is a favour to the others: the player goes on without waiting for it, and nothing hangs on it.
pub struct Farewells {
    /// Each farewell holds a copy of this until it is over.
    under_way: mpsc::Sender<()>,
    over: mpsc::Receiver<()>,
}

impl Default for Farewells {
    fn default() -> Self {
        let (under_way, over) = mpsc::channel();
        Self { under_way, over }
    }
}

impl Farewells {
    /// Give a seat up on a connection of its own.
    pub fn say(&self, seat: HeldSeat) {
        let under_way = self.under_way.clone();
        let farewell = thread::Builder::new().name("gemdota-farewell".to_owned());
        let begun = farewell.spawn(move || {
            if let Err(err) = give_up(&seat) {
                tracing::warn!(address = seat.address(), error = %err, "seat is not given up");
            }
            drop(under_way);
        });
        if let Err(err) = begun {
            tracing::warn!(error = %err, "seat is not given up");
        }
    }

    /// Wait for those under way, for a moment and no longer. Tells whether all are over.
    pub fn finish(self) -> bool {
        drop(self.under_way);
        self.over.recv_timeout(LAST_WAIT) == Err(RecvTimeoutError::Disconnected)
    }
}

/// No server holds this up for more than some fifteen seconds, whatever it says or keeps to itself.
fn give_up(seat: &HeldSeat) -> io::Result<()> {
    let server = Endpoint::parse(seat.address())?;
    let mut net = Net::open_with_timeout(server, policy(Redials::TO_LEAVE), FAREWELL_TIMEOUT)?;
    net.send(&seat.hello())?;
    let mut is_said = false;
    for _ in 0..FAREWELL_TURNS {
        if is_said {
            // The transport sends its first probe with the first poll, so that it comes behind the
            // farewell. A server that has answered it has read both.
            drop(net.poll());
            if net.ping().is_some() || net.is_closed() {
                return Ok(());
            }
        }
        let heard = match net.recv_timeout(FAREWELL_TURN) {
            // The match may end with the farewell, and the connection with the match.
            Err(_) if is_said => return Ok(()),
            heard => heard?,
        };
        let Some(heard) = heard else {
            continue;
        };
        match seat.farewell(&heard) {
            FarewellStep::Say(word) => {
                net.send(&word)?;
                is_said = true;
            }
            FarewellStep::Listen => {}
            FarewellStep::AskAgain | FarewellStep::Over => return Ok(()),
        }
    }
    Err(io::ErrorKind::TimedOut.into())
}

fn policy(redials: Redials) -> Redial {
    Redial {
        attempts: redials.attempts,
        first_wait: Duration::from_nanos(redials.first_wait.nanos()),
        longest_wait: Duration::from_nanos(redials.longest_wait.nanos()),
    }
}

/// A page has a schedule of its own, for `Redial` is there for native only.
#[test]
fn a_page_waits_as_long_as_a_native_client() {
    assert_eq!(policy(Redials::TO_A_MATCH), REDIAL);
}
