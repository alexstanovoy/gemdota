//! Permanent end-to-end scenarios exercising the real `gemdota_radovid` v27 adapter,
//! real native WebSocket coordinator transport (`CoordinatorSockets`), real `0600`
//! session token persistence (`SessionsFile`), and real local `dotaoss` match servers
//! with reserved `SeatKey`s.

use super::menu_lifecycle::mount_stock_menu_and_hud;
use dotaoss_proto::HeroId;
use gemdota_client::{BUILD_FINGERPRINT, HostCommand, MenuCapabilities, plain_server};
use gemdota_coordinator::{
    Assignment, Command as CoordinatorCommand, Connector, FaultKind, GameAddress, GameTransport,
    Mode, Queue, Secret, fixture::Scripted,
};
use gemdota_engine::api::{Clock, Input, Instant, Phase};
use gemdota_feed::Match;
use gemdota_native::{
    coordinator::CoordinatorSockets,
    link::ServerLink,
    seat_file::{AccountsFile, KeptAccounts, KeptSessions, SessionsFile},
};
use gemdota_present::Presenter;
use gemdota_radovid::fixture::{ConnId, FixtureEndpoint, ServerAction, TestCoordinator};
use gemdota_scratch::{Scratch, hang_guard};
use gemdota_testkit::{Expected, Manual, Server, expect};
use std::{
    collections::BTreeMap,
    fs,
    io::{self, Write},
    net::{Shutdown, SocketAddr, TcpListener, TcpStream},
    path::PathBuf,
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    task::{Wake, Waker},
    thread::{self, JoinHandle},
};
use tungstenite::Message;

/// Maximum deterministic turn iterations before failing a wait condition.
const PATIENCE: usize = 5_000;

/// Frames in which the menu can show what came last, before a wait goes to sleep.
const FRAMES_TO_SHOW: usize = 4;

/// What everything that comes for the players of a test rings. A ring is heard once, whether it comes
/// before somebody waits for it or while they do.
#[derive(Default)]
struct Bell {
    has_rung: Mutex<bool>,
    ringing: Condvar,
}

impl Bell {
    /// The one of all players of a test, which moves them by one thread.
    fn of_this_thread() -> Arc<Self> {
        thread_local! {
            static BELL: Arc<Bell> = Arc::default();
        }
        BELL.with(Arc::clone)
    }

    fn has_rung(&self) -> bool {
        std::mem::take(&mut *self.has_rung.lock().expect("bell lock"))
    }

    /// Sleeps until it rings. Tells whether it did before the test has to give up.
    fn sleep(&self) -> bool {
        let has_rung = self.has_rung.lock().expect("bell lock");
        let waited = self
            .ringing
            .wait_timeout_while(has_rung, hang_guard(), |has_rung| !*has_rung);
        std::mem::take(&mut *waited.expect("bell lock").0)
    }
}

impl Wake for Bell {
    fn wake(self: Arc<Self>) {
        self.wake_by_ref();
    }

    fn wake_by_ref(self: &Arc<Self>) {
        *self.has_rung.lock().expect("bell lock") = true;
        self.ringing.notify_all();
    }
}

/// How a wait goes on when nothing comes.
#[derive(Default)]
struct Vigil {
    quiet_frames: usize,
}

impl Vigil {
    /// Sleeps until something comes, once the menu had its frames. Tells whether there is more to see.
    fn goes_on(&mut self, is_connected: bool, bell: &Bell) -> bool {
        if bell.has_rung() {
            self.quiet_frames = 0;
            return true;
        }
        if self.quiet_frames < FRAMES_TO_SHOW {
            self.quiet_frames += 1;
            return true;
        }
        self.quiet_frames = 0;
        is_connected && bell.sleep()
    }
}

struct ServerHub {
    coordinator: TestCoordinator,
    peers: BTreeMap<ConnId, mpsc::Sender<ServerAction>>,
    malformed_next: bool,
}

impl ServerHub {
    fn deliver(&self, actions: Vec<(ConnId, ServerAction)>) {
        for (dest, action) in actions {
            if let Some(peer) = self.peers.get(&dest) {
                drop(peer.send(action));
            }
        }
    }
}

/// Lightweight local loopback WebSocket server driving [`TestCoordinator`].
/// Uses purely blocking socket I/O guarded by `hang_guard()` with zero sleeps or short polls.
struct LocalRadovidServer {
    addr: SocketAddr,
    hub: Arc<Mutex<ServerHub>>,
    stop: Arc<AtomicBool>,
    accept_thread: Option<JoinHandle<()>>,
    workers: Arc<Mutex<Vec<JoinHandle<()>>>>,
}

impl LocalRadovidServer {
    fn start(coordinator: TestCoordinator) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback radovid server");
        let addr = listener.local_addr().expect("local addr");
        let hub = Arc::new(Mutex::new(ServerHub {
            coordinator,
            peers: BTreeMap::new(),
            malformed_next: false,
        }));
        let stop = Arc::new(AtomicBool::new(false));
        let workers = Arc::new(Mutex::new(Vec::new()));

        let accept_hub = Arc::clone(&hub);
        let accept_stop = Arc::clone(&stop);
        let accept_workers = Arc::clone(&workers);
        let accept_thread = thread::Builder::new()
            .name("e2e-radovid-accept".into())
            .spawn(move || {
                while let Ok((tcp, _)) = listener.accept() {
                    if accept_stop.load(Ordering::Acquire) {
                        break;
                    }
                    let hub = Arc::clone(&accept_hub);
                    let stop = Arc::clone(&accept_stop);
                    let handle = thread::Builder::new()
                        .name("e2e-radovid-conn".into())
                        .spawn(move || serve_connection(tcp, hub, stop))
                        .expect("spawn conn thread");
                    accept_workers.lock().expect("workers lock").push(handle);
                }
            })
            .expect("spawn accept thread");

        Self {
            addr,
            hub,
            stop,
            accept_thread: Some(accept_thread),
            workers,
        }
    }

    fn ws_url(&self) -> String {
        format!("ws://{}", self.addr)
    }

    /// Closes every live coordinator WebSocket connection without affecting game servers.
    fn cut_all_clients(&self) {
        let hub = self.hub.lock().expect("hub lock");
        for peer in hub.peers.values() {
            drop(peer.send(ServerAction::Close));
        }
    }

    /// Lets time go by on the service.
    fn advance(&self, millis: u64) {
        let mut hub = self.hub.lock().expect("hub lock");
        let actions = hub.coordinator.advance(millis);
        hub.deliver(actions);
    }

    /// Logs players in on a device that stays connected.
    fn connect_elsewhere(&self, logins: &[&str]) {
        let mut hub = self.hub.lock().expect("hub lock");
        for login in logins {
            let conn = hub.coordinator.connect_elsewhere(login);
            conn.expect("an account of that name");
        }
    }

    fn inject_malformed_next(&self) {
        self.hub.lock().expect("hub lock").malformed_next = true;
    }
}

impl Drop for LocalRadovidServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        {
            let mut hub = self.hub.lock().expect("hub lock");
            hub.peers.clear();
        }
        drop(TcpStream::connect_timeout(&self.addr, hang_guard()));
        if let Some(handle) = self.accept_thread.take() {
            drop(handle.join());
        }
        let workers = std::mem::take(&mut *self.workers.lock().expect("workers lock"));
        for worker in workers {
            drop(worker.join());
        }
    }
}

fn serve_connection(tcp: TcpStream, hub: Arc<Mutex<ServerHub>>, stop: Arc<AtomicBool>) {
    drop(tcp.set_nodelay(true));
    drop(tcp.set_read_timeout(Some(hang_guard())));
    drop(tcp.set_write_timeout(Some(hang_guard())));
    let Ok(mut writer_tcp) = tcp.try_clone() else {
        return;
    };
    let Ok(mut ws) = tungstenite::accept(tcp) else {
        return;
    };

    let (action_tx, action_rx) = mpsc::channel::<ServerAction>();
    let conn = {
        let mut locked = hub.lock().expect("hub lock");
        let conn = locked.coordinator.connect();
        locked.peers.insert(conn, action_tx);
        conn
    };

    let writer = thread::Builder::new()
        .name("e2e-radovid-writer".into())
        .spawn(move || {
            for action in action_rx {
                match action {
                    ServerAction::Send(payload) => {
                        if write_ws_binary(&mut writer_tcp, &payload).is_err() {
                            break;
                        }
                    }
                    ServerAction::Close => {
                        drop(write_ws_close(&mut writer_tcp));
                        break;
                    }
                }
            }
            drop(writer_tcp.shutdown(Shutdown::Both));
        })
        .expect("spawn writer thread");

    loop {
        if stop.load(Ordering::Acquire) {
            break;
        }
        match ws.read() {
            Ok(Message::Binary(bytes)) => {
                let mut locked = hub.lock().expect("hub lock");
                if locked.malformed_next {
                    locked.malformed_next = false;
                    if let Some(peer) = locked.peers.get(&conn) {
                        drop(peer.send(ServerAction::Send(TestCoordinator::malformed_frame())));
                    }
                    continue;
                }
                let actions = locked.coordinator.handle_frame(conn, &bytes);
                locked.deliver(actions);
            }
            Ok(Message::Ping(_) | Message::Pong(_) | Message::Frame(_)) => {}
            Ok(Message::Close(_) | Message::Text(_)) | Err(_) => break,
        }
    }

    {
        let mut locked = hub.lock().expect("hub lock");
        locked.peers.remove(&conn);
        let actions = locked.coordinator.disconnect(conn);
        locked.deliver(actions);
    }
    drop(writer.join());
}

fn write_ws_binary(stream: &mut TcpStream, payload: &[u8]) -> io::Result<()> {
    let mut header = Vec::with_capacity(10);
    // FIN bit + binary frame opcode (RFC 6455 section 5.2).
    header.push(0x82);
    let len = payload.len();
    if len < 126 {
        header.push(len as u8);
    } else if len <= u16::MAX as usize {
        header.push(126);
        header.extend_from_slice(&(len as u16).to_be_bytes());
    } else {
        header.push(127);
        header.extend_from_slice(&(len as u64).to_be_bytes());
    }
    stream.write_all(&header)?;
    stream.write_all(payload)?;
    stream.flush()
}

fn write_ws_close(stream: &mut TcpStream) -> io::Result<()> {
    // FIN bit + close frame opcode with zero-length payload.
    stream.write_all(&[0x88, 0x00])?;
    stream.flush()
}

struct NativeHostHarness {
    clock: Clock<Manual>,
    presenter: Presenter,
    link: ServerLink,
    coordinators: CoordinatorSockets,
    bell: Arc<Bell>,
    accounts_file: Option<AccountsFile>,
    sessions_file: Option<SessionsFile>,
    dialed_commands: Vec<HostCommand>,
}

impl NativeHostHarness {
    fn open(
        accounts_path: PathBuf,
        sessions_path: PathBuf,
        caps: MenuCapabilities,
        initial_accounts: Option<&str>,
    ) -> Self {
        let mut clock = Clock::new(Manual {
            nanos: 1_000_000_000,
        });
        let start = clock.now().expect("start clock");
        let connectors: Vec<Box<dyn Connector>> = vec![
            plain_server(),
            gemdota_radovid::connector(BUILD_FINGERPRINT),
        ];
        let mut presenter =
            Presenter::with_coordinators(Match::network(), start, [1280, 720], connectors);
        presenter.set_menu_capabilities(caps);

        let (accounts_file, kept_accounts) =
            AccountsFile::open(accounts_path).expect("open accounts file");
        if let Some(KeptAccounts(text)) = kept_accounts {
            expect(
                presenter.restore_accounts(&text),
                Expected::contract("restored accounts file is valid", true),
            );
        } else if let Some(text) = initial_accounts {
            expect(
                presenter.restore_accounts(text),
                Expected::contract("initial accounts text is valid", true),
            );
            accounts_file.keep(Some(KeptAccounts(text.to_owned())));
        }

        let (sessions_file, kept_sessions) =
            SessionsFile::open(sessions_path).expect("open sessions file");
        if let Some(KeptSessions(secret)) = kept_sessions {
            expect(
                presenter.restore_sessions(secret.expose()),
                Expected::contract("restored sessions file is valid", true),
            );
        }

        let bell = Bell::of_this_thread();
        let mut coordinators = CoordinatorSockets::default();
        coordinators.set_waker(Waker::from(Arc::clone(&bell)));

        Self {
            clock,
            presenter,
            link: ServerLink::default(),
            coordinators,
            bell,
            accounts_file: Some(accounts_file),
            sessions_file: Some(sessions_file),
            dialed_commands: Vec::new(),
        }
    }

    fn tick(&mut self, delta_nanos: u64) -> Instant {
        self.clock.port_mut().nanos += delta_nanos;
        self.clock.now().expect("manual clock")
    }

    fn step(&mut self) {
        let at = self.tick(16_000_000);
        self.presenter
            .client_mut()
            .advance_frame(at)
            .expect("advance frame");
        let clock = &mut self.clock;
        self.coordinators.sync(&mut self.presenter, || {
            clock.port_mut().nanos += 1;
            clock.now().expect("clock")
        });
        let clock = &mut self.clock;
        self.link.sync(&mut self.presenter, || {
            clock.port_mut().nanos += 1;
            clock.now().expect("clock")
        });
        if self.presenter.client().active_ui().is_some() {
            let at = self.tick(1);
            drop(
                self.presenter
                    .client_mut()
                    .build_draw_frame(at)
                    .expect("build draw frame"),
            );
        }
        for command in self.presenter.drain_host_commands() {
            let at = self.tick(1);
            match command {
                HostCommand::Connect {
                    address,
                    name,
                    role,
                } => {
                    self.dialed_commands.push(HostCommand::Connect {
                        address: address.clone(),
                        name: name.clone(),
                        role,
                    });
                    self.link
                        .connect(&mut self.presenter, at, &address, name, role);
                    self.link.set_waker(Waker::from(Arc::clone(&self.bell)));
                }
                HostCommand::Disconnect => {
                    self.dialed_commands.push(HostCommand::Disconnect);
                    self.link.disconnect(&mut self.presenter, at);
                }
                HostCommand::KeepAccounts(text) => {
                    if let Some(file) = &self.accounts_file {
                        file.keep(Some(KeptAccounts(text)));
                    }
                }
                HostCommand::KeepSessions(text) => {
                    if let Some(file) = &self.sessions_file {
                        file.keep(text.map(KeptSessions));
                    }
                }
                HostCommand::Dial { link, dial } => {
                    self.dialed_commands.push(HostCommand::Dial {
                        link,
                        dial: dial.clone(),
                    });
                    self.coordinators.dial(link, dial);
                    self.coordinators.flush(&mut self.presenter);
                }
                HostCommand::HangUp(link) => {
                    self.dialed_commands.push(HostCommand::HangUp(link));
                    self.coordinators.hang_up(link);
                }
                _ => {}
            }
        }
        self.coordinators.flush(&mut self.presenter);
        let at = self.tick(1);
        self.link.flush(&mut self.presenter, at);
    }

    fn is_connected(&self) -> bool {
        self.coordinators.has_links() || self.link.is_open()
    }

    fn wait_until(&mut self, goal: &'static str, pred: impl Fn(&mut Self) -> bool) {
        let mut vigil = Vigil::default();
        for _ in 0..PATIENCE {
            self.step();
            if pred(self) {
                return;
            }
            if !vigil.goes_on(self.is_connected(), &self.bell) {
                break;
            }
        }
        expect(Some(self.situation()), Expected::contract(goal, None));
    }

    /// Where the player is, for whoever reads why a wait was in vain.
    fn situation(&self) -> String {
        let client = self.presenter.client();
        let lobby = client.session().app().lobby();
        format!(
            "{:?}, slot {:?} of {}, service {}, server {}, notice {:?}, {:?}",
            self.presenter.phase(),
            lobby.slot,
            lobby.seats.len(),
            self.coordinators.has_links(),
            self.link.is_open(),
            client.menu_status_message(),
            self.dialed_commands.last(),
        )
    }

    fn ask(&mut self, command: CoordinatorCommand) -> gemdota_coordinator::RequestId {
        let at = self.tick(1_000_000);
        let req = self
            .presenter
            .coordinator_ask(at, command)
            .expect("coordinator ask");
        self.step();
        req
    }

    fn flush_files(&mut self) {
        self.accounts_file = None;
        self.sessions_file = None;
    }

    fn count_connects(&self) -> usize {
        self.dialed_commands
            .iter()
            .filter(|cmd| matches!(cmd, HostCommand::Connect { .. }))
            .count()
    }

    fn count_disconnects(&self) -> usize {
        self.dialed_commands
            .iter()
            .filter(|cmd| matches!(cmd, HostCommand::Disconnect))
            .count()
    }

    fn count_dials(&self) -> usize {
        self.dialed_commands
            .iter()
            .filter(|cmd| matches!(cmd, HostCommand::Dial { .. }))
            .count()
    }

    fn count_hang_ups(&self) -> usize {
        self.dialed_commands
            .iter()
            .filter(|cmd| matches!(cmd, HostCommand::HangUp(_)))
            .count()
    }
}

fn wait_both(
    a: &mut NativeHostHarness,
    b: &mut NativeHostHarness,
    goal: &'static str,
    pred: impl Fn(&NativeHostHarness, &NativeHostHarness) -> bool,
) {
    let mut vigil = Vigil::default();
    for _ in 0..PATIENCE {
        a.step();
        b.step();
        if pred(a, b) {
            return;
        }
        if !vigil.goes_on(a.is_connected() || b.is_connected(), &a.bell) {
            break;
        }
    }
    let situations = [a, b].map(|player| player.situation());
    expect(Some(situations), Expected::contract(goal, None));
}

fn accounts_doc(address: &str, nickname: &str, login: &str) -> String {
    format!(
        "gemdota accounts 1\n\
         service\tdotaoss\tLocal server\t127.0.0.1:7420\n\
         service\tradovid\tTest Arena\t{address}\n\
         profile\t0\tPlayer\t\n\
         profile\t1\t{nickname}\t{login}\n\
         active\t1\n"
    )
}

#[test]
fn radovid_accounts_lifecycle_persists_0600_session_resumes_and_deletes_account() {
    let server = LocalRadovidServer::start(TestCoordinator::new(BUILD_FINGERPRINT));
    let scratch = Scratch::new("radovid_accounts_e2e");
    let accounts_path = scratch.join("state/accounts");
    let sessions_path = scratch.join("state/sessions");
    let initial = accounts_doc(&server.ws_url(), "AlicePrime", "alice_one");

    // 1. Register over real native WebSocket and persist 0600 sessions file.
    {
        let mut host = NativeHostHarness::open(
            accounts_path.clone(),
            sessions_path.clone(),
            MenuCapabilities::default(),
            Some(&initial),
        );
        host.step();
        let req = host.ask(CoordinatorCommand::Register {
            login: "alice_one".into(),
            password: Secret::new("password123".into()),
            nickname: "AlicePrime".into(),
        });
        host.wait_until("register succeeds", |h| {
            h.presenter.last_coordinator_answer() == Some((req, Ok(())))
                && h.presenter.coordinator_me().is_some()
        });
        let me = host.presenter.coordinator_me().expect("logged in");
        expect(
            (me.login.as_str(), me.nickname.as_str()),
            Expected::contract(
                "register sets login and nickname",
                ("alice_one", "AlicePrime"),
            ),
        );
        host.flush_files();
    }

    // Verify sessions file exists with strict 0600 Unix permissions (0700 parent dir).
    expect(
        sessions_path.exists(),
        Expected::contract("sessions file written on login", true),
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let dir_mode = fs::metadata(sessions_path.parent().expect("state dir"))
            .expect("dir meta")
            .permissions()
            .mode()
            & 0o777;
        let file_mode = fs::metadata(&sessions_path)
            .expect("sessions meta")
            .permissions()
            .mode()
            & 0o777;
        expect(
            (dir_mode, file_mode),
            Expected::contract(
                "sessions storage enforces 0700 dir and 0600 file",
                (0o700, 0o600),
            ),
        );
    }

    // 2. Restart fresh client loading persisted accounts + 0600 sessions -> automatic Resume!
    //    Then ChangeNickname -> ChangePassword -> LogOut (clearing sessions file).
    {
        let mut host = NativeHostHarness::open(
            accounts_path.clone(),
            sessions_path.clone(),
            MenuCapabilities::default(),
            None,
        );
        host.wait_until("automatic session resume succeeds", |h| {
            h.presenter.coordinator_me().is_some()
        });
        let resumed = host.presenter.coordinator_me().expect("resumed account");
        expect(
            (resumed.login.as_str(), resumed.nickname.as_str()),
            Expected::contract("resumed account matches", ("alice_one", "AlicePrime")),
        );

        let nick_req = host.ask(CoordinatorCommand::ChangeNickname("AliceTwo".into()));
        host.wait_until("nickname change succeeds", |h| {
            h.presenter.last_coordinator_answer() == Some((nick_req, Ok(())))
        });

        let pw_req = host.ask(CoordinatorCommand::ChangePassword {
            current: Secret::new("password123".into()),
            new: Secret::new("new_password_456".into()),
        });
        host.wait_until("password change succeeds", |h| {
            h.presenter.last_coordinator_answer() == Some((pw_req, Ok(())))
        });

        let logout_req = host.ask(CoordinatorCommand::LogOut);
        host.wait_until("logout succeeds", |h| {
            h.presenter.last_coordinator_answer() == Some((logout_req, Ok(())))
                && h.presenter.coordinator_me().is_none()
        });
        let dials_after_logout = host.count_dials();
        let hangups_after_logout = host.count_hang_ups();
        // Advance 0.5 s without restarting: idle logged-out client stays hung up (no reconnect spam),
        // then an immediate same-process LogIn dials cleanly and succeeds with zero Unreachable.
        let _ = host.tick(500_000_000);
        host.step();
        expect(
            (
                hangups_after_logout >= 1,
                host.count_dials(),
                host.coordinators.has_links(),
            ),
            Expected::contract(
                "after LogOut the unauthenticated slot hangs up and stays idle without redialing",
                (true, dials_after_logout, false),
            ),
        );

        let relogin_req = host.ask(CoordinatorCommand::LogIn {
            login: "alice_one".into(),
            password: Secret::new("new_password_456".into()),
        });
        host.wait_until(
            "same-process re-login after logout dials immediately and succeeds",
            |h| {
                h.presenter.last_coordinator_answer() == Some((relogin_req, Ok(())))
                    && h.presenter.coordinator_me().is_some()
            },
        );
        expect(
            (
                host.count_dials() > dials_after_logout,
                host.presenter
                    .coordinator_me()
                    .expect("relogged in")
                    .nickname
                    .as_str(),
            ),
            Expected::contract(
                "same-process re-login after logout dials fresh socket and restores updated nickname",
                (true, "AliceTwo"),
            ),
        );

        let logout_again = host.ask(CoordinatorCommand::LogOut);
        host.wait_until("second logout succeeds before restart", |h| {
            h.presenter.last_coordinator_answer() == Some((logout_again, Ok(())))
                && h.presenter.coordinator_me().is_none()
        });
        host.flush_files();
    }

    expect(
        sessions_path.exists(),
        Expected::contract("sessions file removed after logout", false),
    );

    // 3. Re-login with old password fails, new password succeeds (confirming updated nickname),
    //    then DeleteAccount permanently removes the account and clears sessions.
    {
        let mut host = NativeHostHarness::open(
            accounts_path.clone(),
            sessions_path.clone(),
            MenuCapabilities::default(),
            None,
        );
        host.step();
        let bad_req = host.ask(CoordinatorCommand::LogIn {
            login: "alice_one".into(),
            password: Secret::new("password123".into()),
        });
        host.wait_until("old password rejected", |h| {
            h.presenter.last_coordinator_answer() == Some((bad_req, Err(FaultKind::BadCredentials)))
        });

        let ok_req = host.ask(CoordinatorCommand::LogIn {
            login: "alice_one".into(),
            password: Secret::new("new_password_456".into()),
        });
        host.wait_until("new password login succeeds", |h| {
            h.presenter.last_coordinator_answer() == Some((ok_req, Ok(())))
                && h.presenter.coordinator_me().is_some()
        });
        expect(
            host.presenter
                .coordinator_me()
                .expect("logged in")
                .nickname
                .as_str(),
            Expected::contract("updated nickname persisted on service", "AliceTwo"),
        );

        let del_req = host.ask(CoordinatorCommand::DeleteAccount {
            password: Secret::new("new_password_456".into()),
        });
        host.wait_until("delete account succeeds", |h| {
            h.presenter.last_coordinator_answer() == Some((del_req, Ok(())))
                && h.presenter.coordinator_me().is_none()
        });
        host.flush_files();
    }

    expect(
        sessions_path.exists(),
        Expected::contract("sessions file removed after account deletion", false),
    );

    // Confirm deleted account can no longer log in.
    let mut verify = NativeHostHarness::open(
        accounts_path,
        sessions_path,
        MenuCapabilities::default(),
        None,
    );
    verify.step();
    let gone_req = verify.ask(CoordinatorCommand::LogIn {
        login: "alice_one".into(),
        password: Secret::new("new_password_456".into()),
    });
    verify.wait_until("deleted account cannot log in", |h| {
        h.presenter.last_coordinator_answer() == Some((gone_req, Err(FaultKind::BadCredentials)))
    });
}

#[test]
fn radovid_two_clients_search_offer_accept_multi_endpoint_match_with_seat_key() {
    let game_server = Server::reserved_with_spectators();
    let mut coord = TestCoordinator::new(BUILD_FINGERPRINT);
    let tcp_url = format!("tcp://{}", game_server.address());
    let ws_url = format!("ws://{}", game_server.web_address());
    coord.set_handoff_endpoints(vec![
        // Unsupported by native -> skipped cleanly in favor of dialable endpoints.
        FixtureEndpoint {
            transport: GameTransport::TlsTcp,
            url: "tls://game.example.org:7420".into(),
        },
        FixtureEndpoint {
            transport: GameTransport::Ws,
            url: ws_url.clone(),
        },
        FixtureEndpoint {
            transport: GameTransport::Tcp,
            url: tcp_url.clone(),
        },
    ]);
    coord.set_seat_tickets(vec![[1u8; 32], [2u8; 32]]);
    let coord_server = LocalRadovidServer::start(coord);

    let scratch = Scratch::new("radovid_matchmaking_e2e");
    let accounts_a = accounts_doc(&coord_server.ws_url(), "left", "left_one");
    let accounts_b = accounts_doc(&coord_server.ws_url(), "right", "right_two");

    // Client A advertises native transport priority [Wss, Tcp, Ws] -> picks tcp://.
    let caps_a = MenuCapabilities {
        game_transports: &[GameTransport::Wss, GameTransport::Tcp, GameTransport::Ws],
        ..MenuCapabilities::default()
    };
    // Client B advertises WebSocket-only priority [Wss, Ws] -> picks ws://.
    let caps_b = MenuCapabilities {
        game_transports: &[GameTransport::Wss, GameTransport::Ws],
        ..MenuCapabilities::default()
    };

    let mut client_a = NativeHostHarness::open(
        scratch.join("a/accounts"),
        scratch.join("a/sessions"),
        caps_a,
        Some(&accounts_a),
    );
    let mut client_b = NativeHostHarness::open(
        scratch.join("b/accounts"),
        scratch.join("b/sessions"),
        caps_b,
        Some(&accounts_b),
    );

    let reg_a = client_a.ask(CoordinatorCommand::Register {
        login: "left_one".into(),
        password: Secret::new("password123".into()),
        nickname: "left".into(),
    });
    let reg_b = client_b.ask(CoordinatorCommand::Register {
        login: "right_two".into(),
        password: Secret::new("password456".into()),
        nickname: "right".into(),
    });

    wait_both(
        &mut client_a,
        &mut client_b,
        "both clients registered",
        |a, b| {
            a.presenter.last_coordinator_answer() == Some((reg_a, Ok(())))
                && b.presenter.last_coordinator_answer() == Some((reg_b, Ok(())))
        },
    );

    let queue = Queue {
        mode: Mode::SoloMid,
        is_ranked: false,
    };
    let _ = client_a.ask(CoordinatorCommand::Search {
        queue,
        allows_bots: false,
    });
    let _ = client_b.ask(CoordinatorCommand::Search {
        queue,
        allows_bots: false,
    });

    wait_both(
        &mut client_a,
        &mut client_b,
        "both clients receive MatchProposed offer",
        |a, b| a.presenter.pending_offer().is_some() && b.presenter.pending_offer().is_some(),
    );

    let offer_a = client_a.presenter.pending_offer().expect("offer a");
    let offer_b = client_b.presenter.pending_offer().expect("offer b");
    expect(
        offer_a.offer,
        Expected::contract("both clients see the same proposal ID", offer_b.offer),
    );

    let _ = client_a.ask(CoordinatorCommand::Answer {
        offer: offer_a.offer,
        accepts: true,
    });
    let _ = client_b.ask(CoordinatorCommand::Answer {
        offer: offer_b.offer,
        accepts: true,
    });

    wait_both(
        &mut client_a,
        &mut client_b,
        "both clients connect with SeatKey to real dotaoss Server and reach Selecting",
        |a, b| a.presenter.phase() == Phase::Selecting && b.presenter.phase() == Phase::Selecting,
    );

    let picked_a = client_a.dialed_commands.iter().find_map(|cmd| match cmd {
        HostCommand::Connect { address, .. } => Some(address.clone()),
        _ => None,
    });
    let picked_b = client_b.dialed_commands.iter().find_map(|cmd| match cmd {
        HostCommand::Connect { address, .. } => Some(address.clone()),
        _ => None,
    });
    expect(
        (picked_a, picked_b),
        Expected::contract(
            "each client dials its preferred compatible game endpoint",
            (Some(tcp_url), Some(ws_url)),
        ),
    );

    // Lock in heroes and confirm the real dotaoss match reaches Phase::Playing.
    let at_a = client_a.tick(1_000_000);
    client_a
        .presenter
        .input(at_a, Input::LockIn(HeroId::AXE))
        .expect("lock axe");
    let at_b = client_b.tick(1_000_000);
    client_b
        .presenter
        .input(at_b, Input::LockIn(HeroId::PUDGE))
        .expect("lock pudge");

    wait_both(
        &mut client_a,
        &mut client_b,
        "real dotaoss match reaches Playing for both players",
        |a, b| a.presenter.phase() == Phase::Playing && b.presenter.phase() == Phase::Playing,
    );

    // Mid-match coordinator drop + reconnect: both clients Resume -> receive activities.matches
    // -> MyMatches -> Reply::Handoffs -> Event::Assigned for their already-active seat, yet
    // NEITHER client disconnects or redials the live dotaoss game server!
    let dials_before_a = client_a.count_dials();
    let dials_before_b = client_b.count_dials();
    coord_server.cut_all_clients();
    wait_both(
        &mut client_a,
        &mut client_b,
        "both clients observe coordinator disconnect while staying in Playing",
        |a, b| !a.coordinators.has_links() && !b.coordinators.has_links(),
    );

    // Advance manual clock past Desk's 1 s initial reconnect backoff so both clients redial.
    let _ = client_a.tick(2_000_000_000);
    let _ = client_b.tick(2_000_000_000);
    wait_both(
        &mut client_a,
        &mut client_b,
        "both clients reconnect and auto-resume coordinator mid-match",
        |a, b| {
            a.count_dials() > dials_before_a
                && b.count_dials() > dials_before_b
                && a.presenter.coordinator_me().is_some()
                && b.presenter.coordinator_me().is_some()
        },
    );

    // Flush a FIFO command after Resume so the preceding MyMatches -> Reply::Handoffs ->
    // Event::Assigned round-trip is guaranteed completely processed on both clients.
    let nick_a = client_a.ask(CoordinatorCommand::ChangeNickname("left_live".into()));
    let nick_b = client_b.ask(CoordinatorCommand::ChangeNickname("right_live".into()));
    wait_both(
        &mut client_a,
        &mut client_b,
        "post-resume coordinator round-trip completes while match continues uninterrupted",
        |a, b| {
            a.presenter.last_coordinator_answer() == Some((nick_a, Ok(())))
                && b.presenter.last_coordinator_answer() == Some((nick_b, Ok(())))
        },
    );

    expect(
        (
            client_a.presenter.phase(),
            client_b.presenter.phase(),
            client_a.count_connects(),
            client_b.count_connects(),
            client_a.count_disconnects(),
            client_b.count_disconnects(),
        ),
        Expected::contract(
            "coordinator reconnect mid-match re-delivering active handoff never redials or kicks the live match",
            (Phase::Playing, Phase::Playing, 1, 1, 0, 0),
        ),
    );

    // Intentional leave to Offline (seat kept) followed by another coordinator drop + reconnect:
    // MyMatches -> Reply::Handoffs -> Event::ActiveMatch MUST keep Client A in Phase::Offline
    // with the Reconnect/Abandon dock populated and ZERO unwanted auto-reconnect (`connects == 1`).
    mount_stock_menu_and_hud(
        client_a.presenter.client_mut(),
        MenuCapabilities {
            game_transports: &[GameTransport::Wss, GameTransport::Tcp, GameTransport::Ws],
            ..MenuCapabilities::default()
        },
        8050,
    );
    let at_leave = client_a.tick(16_000_000);
    client_a.presenter.client_mut().leave_to_dashboard(at_leave);
    client_a.step();
    expect(
        (
            client_a.presenter.phase(),
            client_a.presenter.client().held_seat().is_some(),
        ),
        Expected::contract(
            "intentional leave returns Client A to Offline while keeping its seat",
            (Phase::Offline, true),
        ),
    );

    let dials_after_leave = client_a.count_dials();
    coord_server.cut_all_clients();
    client_a.wait_until("offline Client A observes coordinator disconnect", |h| {
        !h.coordinators.has_links()
    });
    let _ = client_a.tick(2_000_000_000);
    client_a.wait_until(
        "offline Client A reconnects and auto-resumes coordinator",
        |h| h.count_dials() > dials_after_leave && h.presenter.coordinator_me().is_some(),
    );
    let nick_offline = client_a.ask(CoordinatorCommand::ChangeNickname("left_offline".into()));
    client_a.wait_until(
        "post-resume MyMatches handoff round-trip finishes for offline Client A",
        |h| h.presenter.last_coordinator_answer() == Some((nick_offline, Ok(()))),
    );
    let at_frame = client_a.tick(16_000_000);
    client_a
        .presenter
        .client_mut()
        .prepare_frame(at_frame)
        .expect("prepare dashboard frame after resume");
    let ui = client_a
        .presenter
        .client()
        .active_ui()
        .expect("dashboard active ui");
    let dock_visible = |name: &str| {
        ui.resolve(ui.root(), name)
            .ok()
            .and_then(|p| ui.panel(p).ok())
            .is_some_and(|p| p.geometry.visible)
    };
    expect(
        (
            client_a.presenter.phase(),
            client_a.count_connects(),
            client_a.presenter.client().held_seat().is_some(),
            dock_visible("ActiveMatchDock"),
            dock_visible("ReconnectButton"),
            dock_visible("AbandonButton"),
        ),
        Expected::contract(
            "coordinator reconnect after intentional leave keeps player Offline with Reconnect/Abandon dock populated and zero auto-reconnect",
            (Phase::Offline, 1, true, true, true, true),
        ),
    );
}

#[test]
fn radovid_rejects_missing_seat_key_non_loopback_ws_and_malformed_wire_frames() {
    // 1. Non-loopback ws:// is refused by both gemdota_radovid and CoordinatorSockets.
    {
        let scratch = Scratch::new("radovid_non_loopback");
        let bad_accounts = accounts_doc("ws://remote.example.org:4460", "Alice", "alice_one");
        let mut host = NativeHostHarness::open(
            scratch.join("accounts"),
            scratch.join("sessions"),
            MenuCapabilities::default(),
            Some(&bad_accounts),
        );
        host.step();
        let any_dial = host
            .dialed_commands
            .iter()
            .any(|cmd| matches!(cmd, HostCommand::Dial { .. }));
        expect(
            (
                any_dial,
                CoordinatorSockets::is_allowed_url("ws://remote.example.org:4460/control"),
                CoordinatorSockets::is_allowed_url("ws://localhost:4460/control"),
            ),
            Expected::contract("non-loopback ws:// is never dialed", (false, false, false)),
        );
    }

    // 2. Non-direct Assignment with missing SeatKey (`key: None`) is strictly refused by MenuStage.
    {
        let mut clock = Clock::new(Manual {
            nanos: 1_000_000_000,
        });
        let start = clock.now().expect("start");
        let (scripted, handle) = Scripted::new(&gemdota_radovid::DESCRIPTOR);
        let mut presenter = Presenter::with_coordinators(
            Match::network(),
            start,
            [1280, 720],
            vec![plain_server(), Box::new(scripted)],
        );
        let accounts = accounts_doc("wss://arena.example.org", "Alice", "alice_one");
        expect(
            presenter.restore_accounts(&accounts),
            Expected::contract("restore accounts for keyless assignment check", true),
        );
        let at = clock.now().expect("t");
        presenter
            .client_mut()
            .advance_frame(at)
            .expect("sync target");
        drop(presenter.drain_host_commands());

        let address = GameAddress::told_by("wss://game.example.org:7421", false).expect("valid");
        handle.push_event(gemdota_coordinator::Event::Assigned(Assignment {
            match_id: None,
            address,
            nickname: "Alice".into(),
            key: None,
        }));
        clock.port_mut().nanos += 16_000_000;
        let at = clock.now().expect("t2");
        presenter
            .client_mut()
            .advance_frame(at)
            .expect("pump assignment");
        let connects = presenter
            .drain_host_commands()
            .into_iter()
            .filter(|cmd| matches!(cmd, HostCommand::Connect { .. }))
            .count();
        expect(
            (
                connects,
                presenter.phase(),
                presenter.client().held_seat().is_some(),
            ),
            Expected::contract(
                "non-direct Assignment with key: None never dials or stores a seat",
                (0, Phase::Offline, false),
            ),
        );
    }

    // 3. Zero-ticket MatchFound from a protocol-v27 server surfaces a non-fatal notice,
    //    never connects to a game server, and keeps the coordinator session alive.
    {
        let mut coord = TestCoordinator::new(BUILD_FINGERPRINT);
        coord.set_inject_zero_ticket(true);
        let server = LocalRadovidServer::start(coord);
        let scratch = Scratch::new("radovid_zero_ticket");
        let acc_a = accounts_doc(&server.ws_url(), "Alice", "alice_z");
        let acc_b = accounts_doc(&server.ws_url(), "BobTwo", "bob_z");
        let mut a = NativeHostHarness::open(
            scratch.join("a/accounts"),
            scratch.join("a/sessions"),
            MenuCapabilities::default(),
            Some(&acc_a),
        );
        mount_stock_menu_and_hud(a.presenter.client_mut(), MenuCapabilities::default(), 8100);
        let mut b = NativeHostHarness::open(
            scratch.join("b/accounts"),
            scratch.join("b/sessions"),
            MenuCapabilities::default(),
            Some(&acc_b),
        );
        mount_stock_menu_and_hud(b.presenter.client_mut(), MenuCapabilities::default(), 8110);
        let req_a = a.ask(CoordinatorCommand::Register {
            login: "alice_z".into(),
            password: Secret::new("password123".into()),
            nickname: "Alice".into(),
        });
        let req_b = b.ask(CoordinatorCommand::Register {
            login: "bob_z".into(),
            password: Secret::new("password456".into()),
            nickname: "BobTwo".into(),
        });
        wait_both(
            &mut a,
            &mut b,
            "both registered for zero-ticket test",
            |a, b| {
                a.presenter.last_coordinator_answer() == Some((req_a, Ok(())))
                    && b.presenter.last_coordinator_answer() == Some((req_b, Ok(())))
            },
        );
        let queue = Queue {
            mode: Mode::SoloMid,
            is_ranked: false,
        };
        let _ = a.ask(CoordinatorCommand::Search {
            queue,
            allows_bots: false,
        });
        let _ = b.ask(CoordinatorCommand::Search {
            queue,
            allows_bots: false,
        });
        wait_both(
            &mut a,
            &mut b,
            "both receive proposal for zero-ticket test",
            |a, b| a.presenter.pending_offer().is_some() && b.presenter.pending_offer().is_some(),
        );
        let offer = a.presenter.pending_offer().expect("offer").offer;
        let _ = a.ask(CoordinatorCommand::Answer {
            offer,
            accepts: true,
        });
        let _ = b.ask(CoordinatorCommand::Answer {
            offer,
            accepts: true,
        });
        wait_both(
            &mut a,
            &mut b,
            "zero-ticket MatchFound surfaces non-fatal notice without hanging up",
            |a, b| {
                a.presenter.client().menu_status_message().is_some()
                    && b.presenter.client().menu_status_message().is_some()
            },
        );
        expect(
            (
                a.count_connects(),
                a.count_hang_ups(),
                a.presenter.phase(),
                a.presenter.coordinator_me().is_some(),
                a.presenter
                    .client()
                    .menu_status_message()
                    .map(str::to_owned),
            ),
            Expected::contract(
                "zero-ticket MatchFound reports notice, never connects, and keeps coordinator link alive",
                (
                    0,
                    0,
                    Phase::Offline,
                    true,
                    Some("The service encountered an unexpected error.".to_owned()),
                ),
            ),
        );

        // Prove the coordinator session is still live after the rejected handoff.
        let alive_req = a.ask(CoordinatorCommand::ChangeNickname("AliceStillAlive".into()));
        a.wait_until(
            "follow-up command succeeds on live coordinator session",
            |h| h.presenter.last_coordinator_answer() == Some((alive_req, Ok(()))),
        );
    }

    // 4. Malformed wire frame over live WebSocket closes coordinator link cleanly without panic.
    {
        let server = LocalRadovidServer::start(TestCoordinator::new(BUILD_FINGERPRINT));
        let scratch = Scratch::new("radovid_malformed_frame");
        let accounts = accounts_doc(&server.ws_url(), "Alice", "alice_m");
        let mut host = NativeHostHarness::open(
            scratch.join("accounts"),
            scratch.join("sessions"),
            MenuCapabilities::default(),
            Some(&accounts),
        );
        mount_stock_menu_and_hud(
            host.presenter.client_mut(),
            MenuCapabilities::default(),
            8120,
        );
        let reg = host.ask(CoordinatorCommand::Register {
            login: "alice_m".into(),
            password: Secret::new("password123".into()),
            nickname: "Alice".into(),
        });
        host.wait_until("registered before malformed frame injection", |h| {
            h.presenter.last_coordinator_answer() == Some((reg, Ok(())))
                && h.presenter.coordinator_me().is_some()
        });
        server.inject_malformed_next();
        let search_req = host.ask(CoordinatorCommand::Search {
            queue: Queue {
                mode: Mode::SoloMid,
                is_ranked: false,
            },
            allows_bots: false,
        });
        host.wait_until(
            "malformed wire frame closes link and fails pending search",
            |h| {
                h.count_hang_ups() >= 1
                    && h.presenter.last_coordinator_answer()
                        == Some((search_req, Err(FaultKind::ServiceFault)))
            },
        );
        expect(
            (
                host.count_hang_ups() >= 1,
                host.count_connects(),
                host.presenter.phase(),
                host.presenter.coordinator_me().is_none(),
                host.presenter.last_coordinator_answer(),
            ),
            Expected::contract(
                "malformed wire frame hangs up coordinator, clears live session, rejects pending request as ServiceFault, and stays Offline",
                (
                    true,
                    0,
                    Phase::Offline,
                    true,
                    Some((search_req, Err(FaultKind::ServiceFault))),
                ),
            ),
        );
    }
}

struct SeededLadderFixture {
    server: LocalRadovidServer,
    valk: gemdota_radovid::fixture::AccountId,
    glitch: gemdota_radovid::fixture::AccountId,
    bomb: gemdota_radovid::fixture::AccountId,
    valk_v1: gemdota_radovid::fixture::AvatarVersion,
    glitch_bad: gemdota_radovid::fixture::AvatarVersion,
    bomb_bad: gemdota_radovid::fixture::AvatarVersion,
}

fn seed_radovid_ladder_server() -> SeededLadderFixture {
    use gemdota_radovid::fixture::{AccountKind, SeedRating};
    let mut coord = TestCoordinator::new(BUILD_FINGERPRINT);
    let standing = |rating, deviation, games, wins, losses| SeedRating {
        rating,
        deviation,
        games,
        wins,
        losses,
    };
    let alice = coord.seed_account("alice_ld", "Alice", "password123", AccountKind::Human);
    let valk = coord.seed_account("valk_ld", "Valkyrie", "password123", AccountKind::Human);
    let sage = coord.seed_account("sage_ld", "Sage", "password123", AccountKind::Human);
    let glitch = coord.seed_account("glitch_ld", "Glitcher", "password123", AccountKind::Human);
    let bomb = coord.seed_account("bomb_ld", "BombPeer", "password123", AccountKind::Human);
    let bot = coord.seed_account("bot_ld", "AlphaBot", "password123", AccountKind::Bot);
    coord.set_rating(valk, "solo_mid_ranked", standing(2380.0, 48.0, 36, 26, 10));
    coord.set_rating(valk, "all_pick_ranked", standing(2520.0, 41.0, 52, 39, 13));
    coord.set_rating(sage, "solo_mid_ranked", standing(2240.0, 50.0, 28, 18, 10));
    coord.set_rating(glitch, "solo_mid_ranked", standing(2110.0, 55.0, 22, 13, 9));
    coord.set_rating(bomb, "solo_mid_ranked", standing(1950.0, 60.0, 18, 10, 8));
    coord.set_rating(alice, "solo_mid_ranked", standing(1640.0, 64.0, 14, 8, 6));
    coord.set_rating(alice, "all_pick_ranked", standing(1715.0, 58.0, 20, 12, 8));
    coord.set_rating(bot, "all_pick_ranked", standing(2640.0, 32.0, 110, 92, 18));

    let valk_v1 = coord.set_raw_avatar(
        valk,
        super::menu_coordinator::solid_wire_avatar_png([40, 185, 110]).into_bytes(),
    );
    let _ = coord.set_raw_avatar(
        sage,
        super::menu_coordinator::solid_wire_avatar_png([180, 90, 230]).into_bytes(),
    );
    // Hostile SVG payload and zlib decompression bomb under peer accounts.
    let glitch_bad = coord.set_raw_avatar(
        glitch,
        b"<svg xmlns='http://www.w3.org/2000/svg'><script>alert(1)</script></svg>".to_vec(),
    );
    let bomb_bad =
        coord.set_raw_avatar(bomb, super::menu_coordinator::decompression_bomb_wire_png());
    let _ = coord.set_raw_avatar(
        bot,
        super::menu_coordinator::solid_wire_avatar_png([70, 130, 235]).into_bytes(),
    );
    // Force multi-batch GetAvatars pagination over the live WebSocket transport (2 accounts/page).
    coord.set_max_avatars_per_page(Some(2));
    SeededLadderFixture {
        server: LocalRadovidServer::start(coord),
        valk,
        glitch,
        bomb,
        valk_v1,
        glitch_bad,
        bomb_bad,
    }
}

fn click_radovid_panel(host: &mut NativeHostHarness, path: &[&str], frames: usize) {
    super::menu_coordinator::click_panel_path(
        host.presenter.client_mut(),
        &mut host.clock,
        path,
        frames,
    );
    host.step();
}

fn switch_radovid_ladder_roundtrip(host: &mut NativeHostHarness) {
    use super::menu_coordinator::panel_text;
    click_radovid_panel(host, &["LadderMode1"], 1);
    host.wait_until("all pick humans ladder arrives", |h| {
        panel_text(h.presenter.client(), &["LadderRow0"])
            .iter()
            .any(|s| s == "2520")
    });
    click_radovid_panel(host, &["LadderMode0"], 1);
    host.wait_until("solo mid humans ladder arrives", |h| {
        panel_text(h.presenter.client(), &["LadderRow0"])
            .iter()
            .any(|s| s == "2380")
    });
}

/// Waits until no lookup of pictures is under way. A player who is looked up when the page opens
/// again is not looked up anew, and a lookup asks for one part after the other.
fn settle_picture_lookups(server: &LocalRadovidServer, host: &mut NativeHostHarness) {
    let lookups = || {
        let hub = server.hub.lock().expect("hub");
        hub.coordinator.peek_avatar_queries().len()
    };
    let mut quiet_turns = 0;
    for _ in 0..PATIENCE {
        let before = lookups();
        let search = String::new();
        let request = host.ask(CoordinatorCommand::Lobbies { search });
        host.wait_until("the service answers in turn", |h| {
            h.presenter.last_coordinator_answer() == Some((request, Ok(())))
        });
        // What the answer to a part asks for next is counted a turn later.
        quiet_turns = if lookups() == before {
            quiet_turns + 1
        } else {
            0
        };
        if quiet_turns == 2 {
            return;
        }
    }
    panic!("the menu asks for pictures without an end");
}

fn verify_radovid_avatar_updates_and_own_avatar(
    server: &LocalRadovidServer,
    host: &mut NativeHostHarness,
    valk: gemdota_radovid::fixture::AccountId,
    glitch: gemdota_radovid::fixture::AccountId,
    valk_v1: gemdota_radovid::fixture::AvatarVersion,
) -> bool {
    use super::menu_coordinator::{
        panel_avatar_bound, panel_avatar_cell_rgb, solid_wire_avatar_png,
    };
    let mut bad_trailing = solid_wire_avatar_png([220, 40, 40]).into_bytes();
    bad_trailing.extend_from_slice(b"TRAILING_JUNK");
    settle_picture_lookups(server, host);
    let valk_v2 = {
        let mut hub = server.hub.lock().expect("hub");
        let _ = hub.coordinator.set_raw_avatar(glitch, bad_trailing);
        hub.coordinator
            .set_raw_avatar(valk, solid_wire_avatar_png([220, 160, 40]).into_bytes())
    };
    switch_radovid_ladder_roundtrip(host);
    host.wait_until(
        "revisit queries updated avatar with prior valk_v1 version",
        |_| {
            server
                .hub
                .lock()
                .expect("hub")
                .coordinator
                .peek_avatar_queries()
                .iter()
                .any(|batch| batch.contains(&(valk, Some(valk_v1))))
        },
    );
    // A picture that is still to be decoded is not asked for again.
    host.wait_until("the updated avatar is shown", |h| {
        let client = h.presenter.client_mut();
        panel_avatar_cell_rgb(client, &mut h.clock, &["LadderRow0"]) == Some([220, 160, 40])
    });
    settle_picture_lookups(server, host);
    // Wait until a subsequent revisit sends valk_v2, proving the updated avatar reply was applied.
    drop(
        server
            .hub
            .lock()
            .expect("hub")
            .coordinator
            .take_avatar_queries(),
    );
    switch_radovid_ladder_roundtrip(host);
    host.wait_until("subsequent revisit sends updated valk_v2 version", |_| {
        server
            .hub
            .lock()
            .expect("hub")
            .coordinator
            .peek_avatar_queries()
            .iter()
            .any(|batch| batch.contains(&(valk, Some(valk_v2))))
    });
    let trailing_garbage_placeholder =
        !panel_avatar_bound(host.presenter.client(), &["LadderRow2"]);
    verify_radovid_avatar_removal_and_own_avatar(server, host, valk);
    trailing_garbage_placeholder
}

fn verify_radovid_avatar_removal_and_own_avatar(
    server: &LocalRadovidServer,
    host: &mut NativeHostHarness,
    valk: gemdota_radovid::fixture::AccountId,
) {
    use super::menu_coordinator::{panel_avatar_bound, solid_wire_avatar_png};
    settle_picture_lookups(server, host);
    server
        .hub
        .lock()
        .expect("hub")
        .coordinator
        .clear_avatar(valk);
    switch_radovid_ladder_roundtrip(host);
    host.wait_until("removed peer avatar restores placeholder", |h| {
        !panel_avatar_bound(h.presenter.client(), &["LadderRow0"])
    });

    let own_set = host.ask(CoordinatorCommand::SetAvatar(solid_wire_avatar_png([
        55, 190, 210,
    ])));
    host.wait_until(
        "own SetAvatar succeeds and displays own avatar on ladder",
        |h| {
            h.presenter.last_coordinator_answer() == Some((own_set, Ok(())))
                && panel_avatar_bound(h.presenter.client(), &["LadderOwnRow"])
        },
    );
    let own_rm = host.ask(CoordinatorCommand::RemoveAvatar);
    host.wait_until("own RemoveAvatar clears own avatar cleanly", |h| {
        h.presenter.last_coordinator_answer() == Some((own_rm, Ok(())))
            && !panel_avatar_bound(h.presenter.client(), &["LadderOwnRow"])
    });
}

fn verify_radovid_player_card(host: &mut NativeHostHarness) -> (bool, bool, bool) {
    use super::menu_coordinator::{
        panel_avatar_cell_rgb, panel_avatar_size, panel_text, panel_visible, send_key,
    };
    click_radovid_panel(host, &["LadderRow0"], 2);
    host.wait_until("player card shows both rated modes in exact rows", |h| {
        panel_visible(h.presenter.client(), &["PlayerCardHost"])
            && panel_text(h.presenter.client(), &["PlayerCardRating0"]).len() >= 3
            && panel_text(h.presenter.client(), &["PlayerCardRating1"]).len() >= 3
    });
    let card_rows = [
        panel_text(host.presenter.client(), &["PlayerCardRating0"]),
        panel_text(host.presenter.client(), &["PlayerCardRating1"]),
    ];
    let card_modes_paired = card_rows
        .iter()
        .any(|r| r == &["Solo Mid", "#1", "2380", "±48", "36", "26-10"])
        && card_rows
            .iter()
            .any(|r| r == &["All Pick", "#1", "2520", "±41", "52", "39-13"]);
    let card_avatar = panel_avatar_cell_rgb(
        host.presenter.client_mut(),
        &mut host.clock,
        &["PlayerCardHost"],
    ) == Some([40, 185, 110])
        && panel_avatar_size(host.presenter.client(), &["PlayerCardHost"]) == Some([128, 128]);
    send_key(host.presenter.client_mut(), &mut host.clock, "Escape", true);
    send_key(
        host.presenter.client_mut(),
        &mut host.clock,
        "Escape",
        false,
    );
    host.step();
    let card_closed = !panel_visible(host.presenter.client(), &["PlayerCardHost"]);
    (card_modes_paired, card_avatar, card_closed)
}

fn verify_radovid_filters_and_conditional_revisit(
    fx: &SeededLadderFixture,
    host: &mut NativeHostHarness,
) {
    use super::menu_coordinator::{panel_text, type_into};
    click_radovid_panel(host, &["LadderMode1"], 1);
    click_radovid_panel(host, &["BotsTab"], 1);
    type_into(
        host.presenter.client_mut(),
        &mut host.clock,
        "LadderSearch",
        "Alpha",
    );
    let _ = host.tick(200_000_000);
    host.wait_until("bot leaderboard filtered by prefix", |h| {
        panel_text(h.presenter.client(), &["LadderRow0"])
            .get(1)
            .is_some_and(|name| name == "AlphaBot")
    });
    type_into(
        host.presenter.client_mut(),
        &mut host.clock,
        "LadderSearch",
        "",
    );
    click_radovid_panel(host, &["HumansTab"], 1);
    click_radovid_panel(host, &["LadderMode0"], 1);
    host.wait_until(
        "revisit sends conditional cached versions for valid, SVG, and decompression-bomb peers",
        |_| {
            let qs = fx
                .server
                .hub
                .lock()
                .expect("hub")
                .coordinator
                .peek_avatar_queries();
            qs.iter().any(|b| b.contains(&(fx.valk, Some(fx.valk_v1))))
                && qs
                    .iter()
                    .any(|b| b.contains(&(fx.glitch, Some(fx.glitch_bad))))
                && qs.iter().any(|b| b.contains(&(fx.bomb, Some(fx.bomb_bad))))
        },
    );
    drop(
        fx.server
            .hub
            .lock()
            .expect("hub")
            .coordinator
            .take_avatar_queries(),
    );
}

fn open_radovid_ladder_host(fx: &SeededLadderFixture, scratch: &Scratch) -> NativeHostHarness {
    let accounts = accounts_doc(&fx.server.ws_url(), "Alice", "alice_ld");
    let mut host = NativeHostHarness::open(
        scratch.join("accounts"),
        scratch.join("sessions"),
        MenuCapabilities::default(),
        Some(&accounts),
    );
    mount_stock_menu_and_hud(
        host.presenter.client_mut(),
        MenuCapabilities::default(),
        8140,
    );
    let login = host.ask(CoordinatorCommand::LogIn {
        login: "alice_ld".into(),
        password: Secret::new("password123".into()),
    });
    host.wait_until("logged into live radovid ladder server", |h| {
        h.presenter.last_coordinator_answer() == Some((login, Ok(())))
            && h.presenter.coordinator_me().is_some()
    });
    host
}

#[test]
fn radovid_ladder_profile_card_remote_avatars_and_hostile_payload_resilience() {
    use super::menu_coordinator::{panel_avatar_bound, panel_avatar_cell_rgb, panel_text};
    let fx = seed_radovid_ladder_server();
    let scratch = Scratch::new("radovid_ladder_avatars");
    let mut host = open_radovid_ladder_host(&fx, &scratch);

    click_radovid_panel(&mut host, &["TopBarLearn"], 20);
    host.wait_until(
        "solo mid humans rows and paginated valid avatars arrive",
        |h| {
            panel_text(h.presenter.client(), &["LadderRow0"])
                .get(1)
                .is_some_and(|name| name == "Valkyrie")
                && panel_avatar_bound(h.presenter.client(), &["LadderRow0"])
                && panel_avatar_bound(h.presenter.client(), &["LadderRow1"])
        },
    );
    host.wait_until(
        "multi-batch pagination sends >= 3 wire avatar pages",
        |_| {
            fx.server
                .hub
                .lock()
                .expect("hub")
                .coordinator
                .peek_avatar_queries()
                .len()
                >= 3
        },
    );
    for _ in 0..8 {
        host.step();
    }
    let row0_rgb = panel_avatar_cell_rgb(
        host.presenter.client_mut(),
        &mut host.clock,
        &["LadderRow0"],
    );
    let row1_rgb = panel_avatar_cell_rgb(
        host.presenter.client_mut(),
        &mut host.clock,
        &["LadderRow1"],
    );
    let hostile_svg = !panel_avatar_bound(host.presenter.client(), &["LadderRow2"]);
    let hostile_bomb = !panel_avatar_bound(host.presenter.client(), &["LadderRow3"]);
    let own_rank = panel_text(host.presenter.client(), &["LadderOwnRow"])
        .first()
        .cloned();
    let paginated = fx
        .server
        .hub
        .lock()
        .expect("hub")
        .coordinator
        .take_avatar_queries()
        .len()
        >= 3;

    let (card_modes, card_avatar, card_closed) = verify_radovid_player_card(&mut host);
    verify_radovid_filters_and_conditional_revisit(&fx, &mut host);
    let trailing_placeholder = verify_radovid_avatar_updates_and_own_avatar(
        &fx.server, &mut host, fx.valk, fx.glitch, fx.valk_v1,
    );
    expect(
        (
            paginated,
            row0_rgb,
            row1_rgb,
            hostile_svg,
            hostile_bomb,
            own_rank.as_deref(),
            card_modes,
            card_avatar,
            card_closed,
            trailing_placeholder,
        ),
        Expected::contract(
            "real radovid v27 paginated ladder, per-row avatars, SVG & decompression-bomb resilience, paired player card, and own avatar roundtrip succeed",
            (
                true,
                Some([40, 185, 110]),
                Some([180, 90, 230]),
                true,
                true,
                Some("#5"),
                true,
                true,
                true,
                true,
            ),
        ),
    );
}

/// Two players at their menus, logged in on one service, whose matches are played on `game`.
struct Friends {
    service: LocalRadovidServer,
    host: NativeHostHarness,
    guest: NativeHostHarness,
    _scratch: Scratch,
}

impl Friends {
    fn log_in(doc: u32, game: &Server) -> Self {
        let mut coordinator = TestCoordinator::new(BUILD_FINGERPRINT);
        coordinator.set_handoff_endpoints(vec![FixtureEndpoint {
            transport: GameTransport::Tcp,
            url: format!("tcp://{}", game.address()),
        }]);
        coordinator.set_seat_tickets(vec![[1; 32], [2; 32]]);
        let service = LocalRadovidServer::start(coordinator);
        let scratch = Scratch::new("radovid_lobby_e2e");
        let open = |name: &str, login: &str, doc| {
            let mut player = NativeHostHarness::open(
                scratch.join(format!("{name}/accounts")),
                scratch.join(format!("{name}/sessions")),
                MenuCapabilities::default(),
                Some(&accounts_doc(&service.ws_url(), name, login)),
            );
            let client = player.presenter.client_mut();
            mount_stock_menu_and_hud(client, MenuCapabilities::default(), doc);
            let request = player.ask(CoordinatorCommand::Register {
                login: login.into(),
                password: Secret::new("password123".into()),
                nickname: name.into(),
            });
            player.wait_until("an account of its own", |player| {
                player.presenter.last_coordinator_answer() == Some((request, Ok(())))
            });
            player
        };
        let (host, guest) = (
            open("Aurora", "aurora_1", doc),
            open("Comet", "comet_2", doc + 5),
        );
        Self {
            service,
            host,
            guest,
            _scratch: scratch,
        }
    }

    /// The host makes a lobby with a password, and the guest finds it and gets in.
    fn meet_in_lobby(&mut self) {
        let host = &mut self.host;
        click_radovid_panel(host, &["TopBarCollection"], 40);
        click_radovid_panel(host, &["CreateLobbyButton"], 30);
        type_radovid_text(host, &["LobbySettings", "GameNameTextEntry"], "Friday");
        type_radovid_text(host, &["LobbySettings", "PasswordTextEntry"], "sesame");
        click_radovid_panel(host, &["LobbySettings", "CreateButton"], 1);
        host.wait_until("the host is in the new lobby", |host| {
            reads(host, &["Lobby", "LobbySlot0", "LobbyPlayerName"], "Aurora")
        });
        let guest = &mut self.guest;
        click_radovid_panel(guest, &["TopBarCollection"], 40);
        guest.wait_until("the lobby is listed for the guest", |guest| {
            reads(guest, &["LobbyRow0"], "All Pick Friday 1 / 10 Dota Aurora")
        });
        click_radovid_panel(guest, &["LobbyRow0"], 2);
        click_radovid_panel(guest, &["LobbyBrowser", "ConnectButton"], 20);
        let field = ["LobbyPassword", "PasswordTextEntry"];
        type_radovid_text(guest, &field, "simsim");
        click_radovid_panel(guest, &["LobbyPassword", "OKButton"], 1);
        guest.wait_until("a wrong password is refused", |guest| {
            reads(guest, &["LobbyPasswordStatus"], "Wrong lobby password.")
        });
        type_radovid_text(guest, &field, "sesame");
        click_radovid_panel(guest, &["LobbyPassword", "OKButton"], 1);
        self.wait("both see the guest on the other side", |player| {
            reads(player, &["Lobby", "LobbySlot5", "LobbyPlayerName"], "Comet")
        });
    }

    fn wait(&mut self, goal: &'static str, is_so: impl Fn(&NativeHostHarness) -> bool) {
        let (host, guest) = (&mut self.host, &mut self.guest);
        wait_both(host, guest, goal, |host, guest| is_so(host) && is_so(guest));
    }
}

fn type_radovid_text(player: &mut NativeHostHarness, path: &[&str], text: &str) {
    let client = player.presenter.client_mut();
    super::menu_coordinator::type_at(client, &mut player.clock, path, text);
    player.step();
}

/// Whether a panel of the menu says just that.
fn reads(player: &NativeHostHarness, path: &[&str], words: &str) -> bool {
    let client = player.presenter.client();
    super::menu_coordinator::panel_visible(client, path)
        && super::menu_coordinator::panel_text(client, path).join(" ") == words
}

#[test]
fn friends_go_from_a_locked_lobby_into_a_match_over_websockets() {
    let game = Server::reserved_with_spectators();
    let mut friends = Friends::log_in(8400, &game);
    friends.meet_in_lobby();
    let seat = ["Lobby", "LobbySlot7", "LobbySlotBackground"];
    click_radovid_panel(&mut friends.guest, &seat, 1);
    friends.wait("both see the guest on another seat", |player| {
        reads(player, &["Lobby", "LobbySlot7", "LobbyPlayerName"], "Comet")
    });
    click_radovid_panel(&mut friends.guest, &["LobbyPlayButton"], 1);
    friends.host.wait_until("the host may start", |host| {
        reads(host, &["LobbyPlayButton"], "START GAME")
    });
    click_radovid_panel(&mut friends.host, &["LobbyPlayButton"], 1);
    friends.guest.wait_until("the countdown runs", |guest| {
        super::menu_coordinator::panel_text(guest.presenter.client(), &["LobbyPlayButton"])
            .join(" ")
            .starts_with("STARTING IN")
    });
    friends.service.advance(5_000);
    friends.wait("both are on their seats at the match server", |player| {
        player.presenter.phase() == Phase::Selecting
    });
    for (player, hero) in [
        (&mut friends.host, HeroId::AXE),
        (&mut friends.guest, HeroId::PUDGE),
    ] {
        let at = player.tick(1_000_000);
        let locked = player.presenter.input(at, Input::LockIn(hero));
        locked.expect("lock a hero");
    }
    friends.wait("the match begins", |player| {
        player.presenter.phase() == Phase::Playing
    });
    let dialed = [&friends.host, &friends.guest]
        .map(|player| (player.count_connects(), player.count_disconnects()));
    expect(
        dialed,
        Expected::contract("each went to the server once and stayed", [(1, 0); 2]),
    );
}

#[test]
fn friends_are_back_in_their_lobby_after_their_connections_break() {
    let game = Server::reserved_with_spectators();
    let mut friends = Friends::log_in(8415, &game);
    friends.meet_in_lobby();
    // Another device keeps each of them in the lobby, which the service would take them out of.
    friends.service.connect_elsewhere(&["aurora_1", "comet_2"]);
    friends.service.cut_all_clients();
    friends.wait("nobody stays in a room that is not there", |player| {
        !player.coordinators.has_links()
            && !super::menu_coordinator::panel_visible(player.presenter.client(), &["Lobby"])
    });
    for player in [&mut friends.host, &mut friends.guest] {
        let _ = player.tick(2_000_000_000);
    }
    friends.wait("both are back without a click", |player| {
        reads(
            player,
            &["Lobby", "LobbySlot0", "LobbyPlayerName"],
            "Aurora",
        ) && reads(player, &["Lobby", "LobbySlot5", "LobbyPlayerName"], "Comet")
    });
}

#[test]
fn a_guest_is_told_when_the_host_closes_the_lobby_over_a_websocket() {
    let game = Server::reserved_with_spectators();
    let mut friends = Friends::log_in(8430, &game);
    friends.meet_in_lobby();
    click_radovid_panel(&mut friends.host, &["Lobby", "LeaveLobbyButton"], 1);
    friends.wait("both are back at the list, which is empty", |player| {
        reads(player, &["LobbyListNotice"], "No Lobbies Found")
    });
    let notices = [&friends.host, &friends.guest].map(|player| {
        let client = player.presenter.client();
        client.menu_status_message().map(str::to_owned)
    });
    expect(
        notices,
        Expected::contract(
            "only who did not close it has to be told",
            [None, Some("The host closed the lobby.".to_owned())],
        ),
    );
}
