//! A wire between a client and a server that a test can break. Both sides have a real socket, so what
//! they do about it is what they do on a bad line.
use std::{
    io::{Read, Write},
    net::{Shutdown, SocketAddr, TcpListener, TcpStream},
    sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError},
    thread,
    time::Duration,
};

struct Line {
    server: SocketAddr,
    /// Whether the line breaks as the server says the next thing.
    is_cut: bool,
    /// Nobody gets through until it is let go.
    is_held: bool,
    is_over: bool,
    /// How many have dialed.
    dialed: usize,
}

struct Shared {
    line: Mutex<Line>,
    changed: Condvar,
}

impl Shared {
    fn line(&self) -> MutexGuard<'_, Line> {
        self.line.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn change(&self, how: impl FnOnce(&mut Line)) {
        how(&mut self.line());
        self.changed.notify_all();
    }

    fn wait(&self, is_there: impl Fn(&Line) -> bool) -> MutexGuard<'_, Line> {
        let waited =
            self.changed
                .wait_timeout_while(self.line(), gemdota2_scratch::hang_guard(), |line| {
                    !is_there(line)
                });
        let (line, waited) = waited.unwrap_or_else(PoisonError::into_inner);
        assert!(!waited.timed_out(), "the relay waits for nothing");
        line
    }
}

pub struct Relay {
    address: SocketAddr,
    shared: Arc<Shared>,
}

impl Relay {
    #[must_use]
    pub fn to(server: SocketAddr) -> Self {
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("a port for the relay");
        let address = listener.local_addr().expect("its address");
        let shared = Arc::new(Shared {
            line: Mutex::new(Line {
                server,
                is_cut: false,
                is_held: false,
                is_over: false,
                dialed: 0,
            }),
            changed: Condvar::new(),
        });
        let accepts = Arc::clone(&shared);
        thread::spawn(move || {
            for client in listener.incoming().flatten() {
                accepts.change(|line| line.dialed += 1);
                let line = accepts.wait(|line| !line.is_held || line.is_over);
                let (server, is_over) = (line.server, line.is_over);
                drop(line);
                if is_over {
                    return;
                }
                if let Ok(server) = TcpStream::connect(server) {
                    join(client, server, &accepts);
                }
            }
        });
        Self { address, shared }
    }

    #[must_use]
    pub fn address(&self) -> SocketAddr {
        self.address
    }

    /// Break the line as the server says the next thing, which the client does not hear.
    pub fn cut(&self) {
        self.shared.change(|line| line.is_cut = true);
    }

    /// Keep whoever dials from here on waiting.
    pub fn hold(&self) {
        self.shared.change(|line| line.is_held = true);
    }

    pub fn let_go(&self) {
        self.shared.change(|line| line.is_held = false);
    }

    /// Have whoever dials from here on get through to another server at the same address.
    pub fn lead_to(&self, server: SocketAddr) {
        self.shared.change(|line| line.server = server);
    }

    #[must_use]
    pub fn dialed(&self) -> usize {
        self.shared.line().dialed
    }

    /// Wait until so many have dialed since the relay is there.
    pub fn until_dialed(&self, count: usize) {
        drop(self.shared.wait(|line| line.dialed >= count));
    }
}

impl Drop for Relay {
    fn drop(&mut self) {
        self.shared.change(|line| line.is_over = true);
        // It wakes up for whoever dials.
        drop(TcpStream::connect(self.address));
    }
}

/// An end of a line that goes the usual way is a farewell of the server. One that breaks says so with a
/// reset, which a socket sends that lingers for no time.
fn reset(stream: &TcpStream) {
    let lingers = rustix::net::sockopt::set_socket_linger(stream, Some(Duration::ZERO));
    lingers.expect("a socket that can be reset");
    // Every handle of it has to go. The other one is where the client is heard, who ends that.
    let gone = rustix::net::connect_unspec(stream);
    gone.expect("reset the connection");
}

fn join(client: TcpStream, server: TcpStream, shared: &Arc<Shared>) {
    let both = |stream: &TcpStream| stream.try_clone().expect("another handle of a socket");
    let (mut said, mut to_server) = (both(&client), both(&server));
    thread::spawn(move || {
        let mut bytes = [0; 16384];
        while let Ok(count @ 1..) = said.read(&mut bytes) {
            if to_server.write_all(&bytes[..count]).is_err() {
                break;
            }
        }
        drop(to_server.shutdown(Shutdown::Both));
    });
    let (mut heard, mut to_client) = (server, client);
    let shared = Arc::clone(shared);
    thread::spawn(move || {
        let mut bytes = [0; 16384];
        while let Ok(count @ 1..) = heard.read(&mut bytes) {
            if std::mem::take(&mut shared.line().is_cut) {
                drop(heard.shutdown(Shutdown::Both));
                reset(&to_client);
                return;
            }
            if to_client.write_all(&bytes[..count]).is_err() {
                break;
            }
        }
        for stream in [&heard, &to_client] {
            drop(stream.shutdown(Shutdown::Both));
        }
    });
}
