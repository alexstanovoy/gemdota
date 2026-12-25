//! Coming back to a match that goes on: by the buttons of the menu, over a connection that broke, and
//! as another process or page that knows no more than what the one before it kept.
use super::menu_lifecycle::{click_panel, mount_stock_menu_and_hud};
use dotaoss_proto::{
    Cheat, ClientMsg, FrameReader, HeroId, PREAMBLE_LEN, PickPhase, RejectReason, Role, ServerMsg,
    SlotId, Vec2, WEBSOCKET_IDLE_CLOSE, WIRE_PREAMBLE_MAGIC, encode_frame_to_vec, encode_preamble,
};
use gemdota2_client::MenuCapabilities;
use gemdota2_engine::api::{Action, AppError, Clock, Control, Input, InputError, Instant, Phase};
use gemdota2_feed::{HeldSeat, LocalConfig, Match};
use gemdota2_native::{
    link::{ServerLink, give_up},
    seat_file::SeatFile,
};
use gemdota2_present::{HostCommand, Presenter};
use gemdota2_scratch::{Scratch, hang_guard};
use gemdota2_testkit::{Client, Expected, Manual, RawWire, Relay, Server, expect};
use gemdota2_web::WebClient;
use std::{
    net::SocketAddr,
    path::{Path, PathBuf},
    sync::Arc,
    task::{Wake, Waker},
    thread::{self, JoinHandle, Thread},
};

const VIEWPORT: [u32; 2] = [1280, 720];
/// More than a server says between two things that a test waits for. It says something every second.
const PATIENCE: usize = 100;
const TICK_NANOS: u64 = 33_333_334;

struct Unpark(Thread);

impl Wake for Unpark {
    fn wake(self: Arc<Self>) {
        self.0.unpark();
    }
}

/// The game as it runs in a window, without the window.
struct Host {
    server: SocketAddr,
    presenter: Presenter,
    link: ServerLink,
    file: SeatFile,
    clock: Clock<Manual>,
    farewell: Option<JoinHandle<std::io::Result<()>>>,
}

impl Host {
    fn start(server: SocketAddr, file: &Path, documents: u32) -> Self {
        let mut clock = Clock::new(Manual::default());
        let at = clock.now().expect("scenario clock");
        let mut presenter = Presenter::new(Match::network(), at, VIEWPORT);
        mount_stock_menu_and_hud(
            presenter.client_mut(),
            MenuCapabilities::default(),
            documents,
        );
        presenter.set_connect_target(server.to_string(), "left".into());
        let (file, seat) = SeatFile::open(file.to_owned()).expect("keep seats");
        if let Some(seat) = seat {
            presenter.restore_seat(seat);
        }
        Self {
            server,
            presenter,
            link: ServerLink::default(),
            file,
            clock,
            farewell: None,
        }
    }

    fn pass(&mut self, nanos: u64) -> Instant {
        self.clock.port_mut().nanos += nanos;
        self.clock.now().expect("scenario clock")
    }

    /// Hear the server, and do what the menu asks.
    fn turn(&mut self) {
        let clock = &mut self.clock;
        self.link.sync(&mut self.presenter, || {
            clock.port_mut().nanos += 1;
            clock.now().expect("scenario clock")
        });
        for command in self.presenter.drain_host_commands() {
            let at = self.pass(1);
            match command {
                HostCommand::Connect {
                    address,
                    name,
                    role,
                } => self.dial(at, &address, name, role),
                HostCommand::Disconnect => self.link.disconnect(&mut self.presenter, at),
                HostCommand::KeepSeat(seat) => self.file.keep(seat),
                HostCommand::GiveUpSeat(seat) => self.farewell = Some(give_up(seat)),
                _ => {}
            }
        }
    }

    fn dial(&mut self, at: Instant, address: &str, name: String, role: Role) {
        self.link
            .connect(&mut self.presenter, at, address, name, role);
        let waker = Waker::from(Arc::new(Unpark(thread::current())));
        self.link.set_waker(waker);
    }

    fn until(&mut self, goal: &str, is_there: impl Fn(&Presenter) -> bool) {
        println!("waits for {goal}");
        for _ in 0..PATIENCE {
            self.turn();
            if is_there(&self.presenter) {
                return;
            }
            if !self.link.is_open() {
                break;
            }
            thread::park_timeout(hang_guard());
        }
        let status = self.presenter.client_mut().menu_status_message();
        let status = status.map(str::to_owned);
        panic!("never {goal}: {:?}, {status:?}", self.presenter.phase());
    }

    fn input(&mut self, input: Input) {
        let at = self.pass(1);
        self.presenter.input(at, input).expect("an input");
        self.link.flush(&mut self.presenter);
    }

    fn order(&mut self, action: Action) -> Result<(), String> {
        let at = self.pass(1);
        let shown = self.presenter.match_snapshot(at);
        let stamp = shown.frame.expect("a frame").presented();
        let given = self.presenter.input(at, Input::Play(stamp, action));
        self.link.flush(&mut self.presenter);
        given.map_err(|error| error.to_string())
    }

    fn draw(&mut self) {
        let at = self.pass(1);
        let drawn = self.presenter.client_mut().build_draw_frame(at);
        drawn.expect("draw a frame");
    }

    fn click(&mut self, button: &str) {
        self.draw();
        click_panel(self.presenter.client_mut(), &mut self.clock, button);
        self.turn();
    }

    /// Which of the buttons of a match the menu shows.
    fn dock(&mut self) -> Vec<&'static str> {
        self.draw();
        let ui = self.presenter.client_mut().active_ui().expect("the menu");
        let mut buttons = vec![
            "ReturnToGameButton",
            "DisconnectButton",
            "ReconnectButton",
            "AbandonButton",
        ];
        buttons.retain(|name| {
            let button = ui.resolve(ui.root(), name).expect("a button");
            ui.panel(button).expect("a panel").geometry.visible
        });
        buttons
    }

    fn tick(&self) -> u32 {
        let app = self.presenter.client().session().app();
        app.latest_tick().map_or(0, |tick| tick.index())
    }

    fn place(&mut self) -> Vec2 {
        let at = self.pass(1);
        let shown = self.presenter.match_snapshot(at);
        let hero = shown.frame.as_ref().and_then(|frame| frame.hero(SlotId(0)));
        hero.expect("the hero is there").position()
    }

    fn seat(&self) -> (Option<SlotId>, Phase) {
        let app = self.presenter.client().session().app();
        (app.lobby().slot, self.presenter.phase())
    }

    /// End the process as the window is closed.
    fn quit(self) {}
}

const BACK: (Option<SlotId>, Phase) = (Some(SlotId(0)), Phase::Playing);
const WAY_BACK: [&str; 2] = ["ReconnectButton", "AbandonButton"];

fn play(server: &Server, host: &mut Host) -> Client {
    let address = host.server.to_string();
    let at = host.pass(1);
    host.dial(at, &address, "left".into(), Role::Player);
    host.until("a seat", |it| it.phase() == Phase::Lobby);
    let mut right = server.connect("right");
    host.until("the draft", |it| it.phase() == Phase::Selecting);
    host.input(Input::LockIn(HeroId::AXE));
    right.until("the draft", |app| app.phase() == Phase::Selecting);
    right.act(Input::LockIn(HeroId::PUDGE));
    host.until("the match", |it| it.phase() == Phase::Playing);
    right.until("the match", |app| app.phase() == Phase::Playing);
    right
}

fn reach(right: &mut Client, tick: u32) {
    right.until("the next tick", |app| {
        app.latest_tick().is_some_and(|now| now.index() >= tick)
    });
}

/// The server waits in lockstep for everybody who is there. So once one plays on alone, it has let go
/// of the connection of the other.
fn play_alone(right: &mut Client) {
    let next = right.app().latest_tick().map_or(0, |tick| tick.index()) + 1;
    right.act(Input::EndTurn);
    reach(right, next);
}

fn step(host: &mut Host, right: &mut Client) {
    let next = host.tick() + 1;
    host.pass(TICK_NANOS);
    host.input(Input::EndTurn);
    right.act(Input::EndTurn);
    host.until("the next tick", |it| {
        let now = it.client().session().app().latest_tick();
        now.is_some_and(|now| now.index() >= next)
    });
    reach(right, next);
}

fn steps(host: &mut Host, right: &mut Client, count: usize) {
    for _ in 0..count {
        step(host, right);
    }
}

/// Wait until the server has given the seat back, and for the first tick after that, which it makes
/// once the other has ended their turn.
fn come_back(host: &mut Host, right: &mut Client) {
    host.until("the match again", |it| {
        !it.is_link_lost() && matches!(it.phase(), Phase::Starting | Phase::Playing)
    });
    right.act(Input::EndTurn);
    host.until("a tick again", |it| it.phase() == Phase::Playing);
    let tick = host.tick();
    reach(right, tick);
}

fn walks(host: &mut Host, right: &mut Client) -> bool {
    let from = host.place();
    host.order(Action::Move(Vec2::ZERO)).expect("an order");
    steps(host, right, 20);
    host.place() != from
}

/// A place for the file, which goes away with it.
fn seat_path(scratch: &Scratch) -> PathBuf {
    scratch.join("state/gemdota2/seat")
}

#[test]
fn a_seat_that_was_lost_with_its_connection_is_taken_back_by_the_button() {
    let scratch = Scratch::new("reconnect_lost");
    let server = Server::solo_cheats_with_spectators();
    let mut host = Host::start(server.address(), &seat_path(&scratch), 1_100);
    let mut right = play(&server, &mut host);
    host.link.hang_up();
    let closed = Some("Connection closed by server".to_owned());
    host.presenter.on_transport_closed(closed);
    play_alone(&mut right);
    let mut stranger = server.connect_wire();
    let hello = ClientMsg::hello(Role::Player, "left", None);
    stranger.send(&hello).expect("greet the server");
    let mut said = (0..8).map(|_| stranger.recv().expect("read").expect("an answer"));
    let reason = RejectReason::NotAdmitted;
    expect(
        said.find(|message| *message != ServerMsg::Ping),
        Expected::contract(
            "whoever comes without the key is turned away",
            Some(ServerMsg::Refused { reason }),
        ),
    );
    expect(
        host.dock(),
        Expected::contract("the menu offers the way back", WAY_BACK.to_vec()),
    );
    host.click("ReconnectButton");
    come_back(&mut host, &mut right);
    expect(
        (host.seat(), walks(&mut host, &mut right)),
        Expected::contract("the same seat, whose hero obeys", (BACK, true)),
    );
}

#[test]
fn the_buttons_leave_a_match_and_take_its_seat_back() {
    let scratch = Scratch::new("reconnect_buttons");
    let server = Server::solo_cheats();
    let mut host = Host::start(server.address(), &seat_path(&scratch), 1_110);
    let mut right = play(&server, &mut host);
    let at = host.pass(1);
    host.presenter.client_mut().open_dashboard_over_match(at);
    host.click("DisconnectButton");
    expect(
        (host.presenter.phase(), host.link.is_open(), host.dock()),
        Expected::contract(
            "the menu without a connection, and the way back",
            (Phase::Offline, false, WAY_BACK.to_vec()),
        ),
    );
    play_alone(&mut right);
    host.click("ReconnectButton");
    come_back(&mut host, &mut right);
    expect(
        (host.seat(), walks(&mut host, &mut right)),
        Expected::contract("the same seat, whose hero obeys", (BACK, true)),
    );
}

/// Have the line break as the server tells the next tick, and nobody get through until it is let go.
fn break_line(relay: &Relay, host: &mut Host, right: &mut Client) {
    relay.hold();
    relay.cut();
    let next = host.tick() + 1;
    host.input(Input::EndTurn);
    right.act(Input::EndTurn);
    reach(right, next);
    host.until("a broken line", Presenter::is_link_lost);
}

#[test]
fn a_line_that_breaks_is_dialed_again_and_no_order_is_given_meanwhile() {
    let scratch = Scratch::new("reconnect_redial");
    let server = Server::solo_cheats();
    let relay = Relay::to(server.address());
    let mut host = Host::start(relay.address(), &seat_path(&scratch), 1_120);
    let mut right = play(&server, &mut host);
    steps(&mut host, &mut right, 5);
    let from = host.place();
    break_line(&relay, &mut host, &mut right);
    let order = host.order(Action::Move(Vec2::ZERO));
    let lost = AppError::<gemdota2_feed::Fault>::Input(InputError::LinkLost);
    host.draw();
    let status = host.presenter.client_mut().menu_status_message();
    expect(
        (status.map(str::to_owned), order, host.seat(), host.place()),
        Expected::contract(
            "the match stays on the screen, says why it stands still and takes no order",
            (
                Some("Connection lost. Reconnecting...".to_owned()),
                Err(format!("match: app: {lost:?}")),
                BACK,
                from,
            ),
        ),
    );
    relay.let_go();
    come_back(&mut host, &mut right);
    steps(&mut host, &mut right, 20);
    let status = host.presenter.client_mut().menu_status_message();
    expect(
        (status.map(str::to_owned), host.seat(), host.place()),
        Expected::contract("the order was never given", (None, BACK, from)),
    );
    expect(
        walks(&mut host, &mut right),
        Expected::contract("but one that is given now is", true),
    );
}

/// Somebody else has the address by now, with a match that knows nothing of the player, or with a
/// lobby that would give them a seat they never asked for.
#[test]
fn a_seat_that_is_gone_ends_the_dialing_and_leaves_no_way_back() {
    for is_lobby in [false, true] {
        let scratch = Scratch::new("reconnect_gone");
        let path = seat_path(&scratch);
        let server = Server::solo_cheats();
        let other = Server::solo_with_spectators();
        let players = (!is_lobby).then(|| other.playing([HeroId::AXE, HeroId::PUDGE]));
        let relay = Relay::to(server.address());
        let documents = 1_130 + u32::from(is_lobby) * 10;
        let mut host = Host::start(relay.address(), &path, documents);
        let mut right = play(&server, &mut host);
        break_line(&relay, &mut host, &mut right);
        relay.lead_to(other.address());
        relay.let_go();
        host.until("turned away", |it| it.phase() == Phase::Offline);
        host.turn();
        let status = host.presenter.client_mut().menu_status_message();
        let gone = "Disconnected: the match is over, or your seat in it was given up";
        expect(
            (
                status.map(str::to_owned),
                host.dock(),
                host.link.is_open(),
                relay.dialed(),
            ),
            Expected::contract(
                "the player is told, and nobody dials again",
                (Some(gone.to_owned()), Vec::new(), false, 2),
            ),
        );
        host.quit();
        expect(
            path.exists(),
            Expected::contract("the next start knows of no match", false),
        );
        drop(players);
    }
}

#[test]
fn a_game_that_is_started_again_takes_its_seat_back_until_the_match_ends() {
    let scratch = Scratch::new("reconnect_restart");
    let path = seat_path(&scratch);
    let server = Server::solo_cheats();
    let mut host = Host::start(server.address(), &path, 1_150);
    let mut right = play(&server, &mut host);
    steps(&mut host, &mut right, 3);
    host.quit();
    play_alone(&mut right);
    // It is told of no server, so that it asks the one that was kept.
    let nobody = SocketAddr::from(([127, 0, 0, 1], 9));
    let mut host = Host::start(nobody, &path, 1_160);
    expect(
        (host.presenter.phase(), host.dock()),
        Expected::contract(
            "the menu offers the way back",
            (Phase::Offline, WAY_BACK.to_vec()),
        ),
    );
    host.click("ReconnectButton");
    come_back(&mut host, &mut right);
    expect(
        (host.seat(), walks(&mut host, &mut right)),
        Expected::contract("the same seat, whose hero obeys", (BACK, true)),
    );
    right.act(Input::Leave);
    host.input(Input::EndTurn);
    host.until("the end", |it| matches!(it.phase(), Phase::Ended(_)));
    host.turn();
    host.quit();
    expect(
        path.exists(),
        Expected::contract("a match that is over is not kept", false),
    );
}

#[test]
fn a_seat_that_is_abandoned_is_given_up_on_the_server_too() {
    let scratch = Scratch::new("reconnect_abandon");
    let path = seat_path(&scratch);
    let server = Server::solo_cheats();
    let mut host = Host::start(server.address(), &path, 1_170);
    let mut right = play(&server, &mut host);
    let at = host.pass(1);
    host.presenter.client_mut().open_dashboard_over_match(at);
    host.click("DisconnectButton");
    play_alone(&mut right);
    host.click("AbandonButton");
    expect(
        (host.presenter.phase(), host.dock()),
        Expected::contract("nothing to come back to", (Phase::Offline, Vec::new())),
    );
    right.act(Input::EndTurn);
    right.until("the end", |app| matches!(app.phase(), Phase::Ended(_)));
    let farewell = host.farewell.take().expect("a farewell to the server");
    let said = farewell.join().expect("no panic");
    expect(
        said.is_ok(),
        Expected::contract("the server was told", true),
    );
    host.quit();
    expect(
        path.exists(),
        Expected::contract("the next start knows of no match", false),
    );
}

/// The one who stayed pauses for the one who is gone. In a pause no tick comes, so whoever waited for one
/// would look at nothing until it ends.
#[test]
fn whoever_comes_back_in_a_pause_sees_the_match_at_once() {
    let scratch = Scratch::new("reconnect_pause");
    let server = Server::solo_cheats();
    let relay = Relay::to(server.address());
    let mut host = Host::start(relay.address(), &seat_path(&scratch), 1_180);
    let mut right = play(&server, &mut host);
    steps(&mut host, &mut right, 3);
    break_line(&relay, &mut host, &mut right);
    play_alone(&mut right);
    right.act(Input::Transport(Control::Pause));
    right.until("a pause", |app| app.pause().is_some());
    let tick = right.app().latest_tick().map(|tick| tick.index());
    relay.let_go();
    let is_back = |it: &Presenter| !it.is_link_lost() && it.phase() == Phase::Playing;
    let is_paused = |it: &Presenter| it.client().session().app().pause().is_some();
    host.until("the match again", is_back);
    let first = (host.seat(), Some(host.tick()), is_paused(&host.presenter));
    // The same tick is told once more, for none comes after it.
    relay.cut();
    host.until("a broken line", Presenter::is_link_lost);
    host.until("the match again", is_back);
    let second = (host.seat(), Some(host.tick()), is_paused(&host.presenter));
    expect(
        [first, second],
        Expected::contract("the tick of the pause", [(BACK, tick, true); 2]),
    );
}

#[test]
fn a_match_that_the_client_plays_with_itself_is_nothing_to_come_back_to() {
    let hero = LocalConfig::hero_demo(dotaoss_core::DEMO_ID, HeroId::AXE, "left");
    let practice = LocalConfig::practice(HeroId::AXE, "left");
    let at = Clock::new(Manual::default()).now().expect("scenario clock");
    let kept = [hero, practice].map(|config| {
        let session = Match::local(config, at).expect("a local match");
        (session.app().phase(), session.running_seat().is_some())
    });
    expect(
        kept,
        Expected::contract("no seat is kept", [(Phase::Playing, false); 2]),
    );
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Way {
    Stays,
    LineBreaks,
    Button,
    Restart,
}

/// What the HUD shows, by where it stands in the layout.
fn shown(host: &mut Host) -> Vec<String> {
    // The picture comes to rest at the last tick, and what faded in or out has.
    for _ in 0..40 {
        host.pass(100_000_000);
        host.draw();
    }
    let ui = host.presenter.client_mut().active_ui().expect("the HUD");
    let panels = ui.panels().iter();
    let shown = panels.filter(|panel| panel.geometry.visible);
    let lines = shown.map(|panel| {
        let mut classes = panel.classes.clone();
        classes.sort();
        let name = panel.name.as_deref().unwrap_or_default();
        format!(
            "{}#{name}.{} {:?}",
            panel.kind,
            classes.join("."),
            panel.text
        )
    });
    lines.collect()
}

/// The same match each time, for its server is the same and everybody does the same in it. Who writes has
/// a line begun and the talents open by the time that the ways part.
fn played(way: Way, writes: bool, documents: u32) -> (Vec<String>, Vec2) {
    let scratch = Scratch::new("reconnect_twin");
    let path = seat_path(&scratch);
    let server = Server::solo_cheats();
    let relay = Relay::to(server.address());
    let mut host = Host::start(relay.address(), &path, documents);
    let mut right = play(&server, &mut host);
    let levels = Action::Setup(Cheat::Levels { count: 5 });
    host.order(levels).expect("levels");
    steps(&mut host, &mut right, 2);
    host.order(Action::Learn(dotaoss_proto::AbilitySlot(0)))
        .expect("learn");
    host.order(Action::Move(Vec2::ZERO)).expect("walk");
    steps(&mut host, &mut right, 30);
    if writes {
        let hud = host.presenter.client_mut().match_hud_mut().expect("a HUD");
        hud.open_chat(dotaoss_proto::Audience::Team);
        hud.chat_push_char('x');
        hud.set_talents_open(true);
    }
    match way {
        Way::Stays => step(&mut host, &mut right),
        Way::LineBreaks => {
            break_line(&relay, &mut host, &mut right);
            relay.let_go();
        }
        Way::Button => {
            let at = host.pass(1);
            host.presenter.client_mut().leave_to_dashboard(at);
            host.turn();
            play_alone(&mut right);
            host.click("ReconnectButton");
        }
        Way::Restart => {
            host.quit();
            play_alone(&mut right);
            host = Host::start(relay.address(), &path, documents + 5);
            host.click("ReconnectButton");
        }
    }
    if way == Way::Stays {
        step(&mut host, &mut right);
    } else {
        come_back(&mut host, &mut right);
    }
    steps(&mut host, &mut right, 60);
    let place = host.place();
    (shown(&mut host), place)
}

fn expect_alike((stayed, place): &(Vec<String>, Vec2), back: &(Vec<String>, Vec2)) {
    let (seen, there) = back;
    let missing: Vec<_> = stayed.iter().filter(|line| !seen.contains(line)).collect();
    let stale: Vec<_> = seen.iter().filter(|line| !stayed.contains(line)).collect();
    expect(
        (there, missing, stale),
        Expected::contract("the same HUD", (place, Vec::new(), Vec::new())),
    );
}

/// Whoever left has closed all that was open, and nothing of the time before may show.
#[test]
fn whoever_comes_back_to_a_match_sees_what_whoever_stayed_does() {
    let stayed = played(Way::Stays, false, 1_200);
    expect_alike(&stayed, &played(Way::Button, true, 1_210));
    expect_alike(&stayed, &played(Way::Restart, true, 1_220));
}

#[test]
fn a_line_that_breaks_takes_nothing_from_the_screen_of_the_player() {
    let stayed = played(Way::Stays, true, 1_230);
    expect_alike(&stayed, &played(Way::LineBreaks, true, 1_240));
}

/// What a page does with its client, by a clock of its own.
struct Page {
    client: WebClient,
    micros: u64,
}

impl Page {
    fn open() -> Self {
        let client = WebClient::open_menu(0).expect("open the menu");
        Self { client, micros: 0 }
    }

    fn join(&mut self, server: &Server) -> RawWire {
        let begun = self.client.begin_connect(self.micros, "left".into(), 0);
        begun.expect("greet the server");
        self.meet(server)
    }

    /// A socket of its own for what the client says from the build that it is of on.
    fn meet(&mut self, server: &Server) -> RawWire {
        let preamble = self.client.outgoing().expect("a frame").expect("the build");
        expect(
            preamble.len(),
            Expected::contract("each socket begins with the build", PREAMBLE_LEN),
        );
        let preamble = encode_preamble(WIRE_PREAMBLE_MAGIC, dotaoss_core::BUILD_ID);
        let goes_on = self.client.incoming(self.micros, &preamble);
        expect(
            goes_on,
            Expected::self_check("the server is of the same build", Ok(true)),
        );
        let mut wire = server.connect_wire();
        self.flush(&mut wire);
        wire
    }

    fn flush(&mut self, wire: &mut RawWire) {
        while let Some(frame) = self.client.outgoing().expect("a frame") {
            wire.send_frame(&frame).expect("write to the server");
        }
    }

    fn hear(&mut self, message: &ServerMsg) -> bool {
        self.micros += 1;
        let frame = encode_frame_to_vec(message).expect("a frame");
        let goes_on = self.client.incoming(self.micros, &frame);
        goes_on.expect("what the server says")
    }

    fn until(&mut self, wire: &mut RawWire, phase: &str) {
        for _ in 0..PATIENCE {
            if self.client.phase() == phase {
                return;
            }
            let message = wire.recv().expect("read").expect("the server says more");
            let goes_on = self.hear(&message);
            let rule = Expected::contract("the page goes on listening", true);
            expect(goes_on, rule);
            self.flush(wire);
        }
        panic!("never {phase}: {}", self.client.phase());
    }

    fn lose(&mut self, was_clean: bool, code: u16) {
        let reason = "Connection closed by server".to_owned();
        let closed = self
            .client
            .on_disconnect(self.micros, was_clean, code, reason);
        closed.expect("a socket that has closed");
    }

    /// In how many milliseconds it dials, by asking on each. Nothing if that takes a minute.
    fn dials_in(&mut self) -> Option<u32> {
        let from = self.micros;
        (0..60_000).find(|millis| {
            self.micros = from + u64::from(*millis) * 1_000;
            self.client.redials(self.micros).expect("ask the client")
        })
    }

    /// What it says on a new socket, and forgets it.
    fn greeting(&mut self) -> Vec<ClientMsg> {
        let mut frames = FrameReader::new();
        while let Some(frame) = self.client.outgoing().expect("a frame") {
            if frame.len() != PREAMBLE_LEN {
                frames.push(&frame).expect("a whole frame");
            }
        }
        std::iter::from_fn(|| frames.next_message().expect("a message")).collect()
    }
}

/// Both players in a match, the first of them on a page.
fn page_in_a_match(server: &Server) -> (Page, RawWire, Client) {
    let mut page = Page::open();
    let mut wire = page.join(server);
    page.until(&mut wire, "Lobby");
    let mut right = server.connect("right");
    page.until(&mut wire, "Selecting");
    for pick in [
        dotaoss_proto::DraftAction::PickHero(HeroId::AXE),
        dotaoss_proto::DraftAction::SetReady(true),
    ] {
        wire.send(&ClientMsg::Draft(pick)).expect("pick a hero");
    }
    right.until("the draft", |app| app.phase() == Phase::Selecting);
    right.act(Input::LockIn(HeroId::PUDGE));
    page.until(&mut wire, "Playing");
    right.until("the match", |app| app.phase() == Phase::Playing);
    (page, wire, right)
}

fn kept_seat(page: &mut Page) -> HeldSeat {
    let commands = page.client.take_host_commands();
    let told = commands.iter().position(|word| word == "keep_seat");
    let text = &commands[told.expect("the page is told to keep the seat") + 1];
    HeldSeat::from_text(text).expect("a seat")
}

#[test]
fn a_page_dials_again_with_the_key_of_its_seat_and_gives_up_in_the_end() {
    let server = Server::solo();
    let (mut page, wire, mut right) = page_in_a_match(&server);
    let key = kept_seat(&mut page).key();
    drop(wire);
    play_alone(&mut right);
    page.lose(false, 1006);
    expect(
        (page.client.phase(), page.dials_in()),
        Expected::contract(
            "the match stays on, and it dials soon",
            ("Playing".to_owned(), Some(100)),
        ),
    );
    let mut wire = page.meet(&server);
    page.until(&mut wire, "Starting");
    right.act(Input::EndTurn);
    page.until(&mut wire, "Playing");
    drop(wire);
    let mut waits = Vec::new();
    page.lose(false, 1006);
    while let Some(wait) = page.dials_in() {
        let hello = ClientMsg::hello(Role::Player, "left", Some(key));
        expect(
            page.greeting(),
            Expected::contract("it asks for its seat each time", vec![hello]),
        );
        waits.push(wait);
        page.lose(false, 1006);
    }
    expect(
        (waits.len(), waits[..7].to_vec(), page.client.phase()),
        Expected::contract(
            "it waits longer each time, and leaves the rest to the player",
            (
                40,
                vec![100, 200, 400, 800, 1600, 3200, 4000],
                "Disconnected".to_owned(),
            ),
        ),
    );
}

#[test]
fn a_page_dials_again_only_for_what_broke() {
    for (was_clean, code, dials) in [
        (true, 1000, false),
        (true, WEBSOCKET_IDLE_CLOSE, true),
        (false, 1006, true),
    ] {
        let server = Server::solo();
        let (mut page, _wire, _right) = page_in_a_match(&server);
        page.lose(was_clean, code);
        expect(
            (code, page.dials_in().is_some()),
            Expected::contract("whether it dials", (code, dials)),
        );
    }
}

#[test]
fn a_page_asks_again_for_a_seat_that_is_held_and_never_for_one_that_is_gone() {
    let server = Server::solo();
    let (mut page, _wire, _right) = page_in_a_match(&server);
    kept_seat(&mut page);
    page.lose(false, 1006);
    page.dials_in().expect("it dials");
    page.greeting();
    let refusal = |reason| ServerMsg::Refused { reason };
    let goes_on = page.hear_on_a_new_socket(&refusal(RejectReason::SeatHeld));
    page.lose(false, 1006);
    expect(
        (goes_on, page.client.phase(), page.dials_in()),
        Expected::contract(
            "the old connection is not let go of yet",
            (false, "Playing".to_owned(), Some(200)),
        ),
    );
    page.greeting();
    let goes_on = page.hear_on_a_new_socket(&refusal(RejectReason::NotAdmitted));
    page.lose(false, 1006);
    let told = page.client.take_host_commands();
    expect(
        (
            goes_on,
            page.client.phase(),
            page.dials_in(),
            told.contains(&"forget_seat".to_owned()),
        ),
        Expected::contract(
            "back at the menu, with nothing kept",
            (false, "Offline".to_owned(), None, true),
        ),
    );
}

impl Page {
    fn hear_on_a_new_socket(&mut self, message: &ServerMsg) -> bool {
        let preamble = encode_preamble(WIRE_PREAMBLE_MAGIC, dotaoss_core::BUILD_ID);
        let goes_on = self.client.incoming(self.micros, &preamble);
        expect(
            goes_on,
            Expected::self_check("the server is of the same build", Ok(true)),
        );
        self.hear(message)
    }
}

#[test]
fn a_page_takes_no_damaged_text_for_a_seat() {
    let mut page = Page::open();
    let taken = ["", "{}", "dotaoss-seat 1\n", "dotaoss-seat 1\n00\na\nb\n"]
        .map(|text| page.client.restore_seat(text));
    expect(taken, Expected::contract("none of them", [false; 4]));
}

/// These start a browser. Gates find them by the name of this module.
#[cfg(all(feature = "render", not(target_arch = "wasm32")))]
mod chromium {
    use super::*;
    use crate::scenarios::{
        deterministic_capture::{capture_out_dir, native_harness, playable_showcase_pack_dir},
        gpu_permit,
        screen::Screen,
    };
    use gemdota2_testkit::{capture::PlayedPage, hero_card};

    const SCREEN: [u32; 2] = [1920, 1080];
    const PLAYS: &str =
        "window.__client.phase() === 'Playing' && window.__client.is_screen_ready() || null";
    /// The port that stands in the field for the address of a server at first.
    const USUAL_PORT: &str = "7420";

    /// Picks a hero as soon as it can, and goes on until the match is over.
    fn opponent(server: &Server) -> JoinHandle<bool> {
        let mut wire = server.connect_wire();
        let hello = ClientMsg::hello(Role::Player, "right", None);
        wire.send(&hello).expect("greet the server");
        thread::spawn(move || {
            let mut has_picked = false;
            while let Some(message) = wire.recv().expect("read") {
                match message {
                    ServerMsg::LobbyState { pick, .. }
                        if !has_picked && *pick != PickPhase::Waiting =>
                    {
                        has_picked = true;
                        for pick in [
                            dotaoss_proto::DraftAction::PickHero(HeroId::PUDGE),
                            dotaoss_proto::DraftAction::SetReady(true),
                        ] {
                            wire.send(&ClientMsg::Draft(pick)).expect("pick a hero");
                        }
                    }
                    ServerMsg::MatchOver { .. } => return true,
                    _ => {}
                }
            }
            false
        })
    }

    fn is_kept(page: &mut PlayedPage) -> bool {
        let kept = page.eval("sessionStorage.getItem('gemdota2.seat')");
        !kept.expect("ask for the kept seat").is_null()
    }

    fn save(page: &mut PlayedPage, name: &str) {
        let picture = page.picture().expect("a picture of the page");
        if let Some(out) = capture_out_dir() {
            let out = out.join("chromium");
            std::fs::create_dir_all(&out).expect("a directory for pictures");
            let kept = std::fs::write(out.join(format!("{name}.png")), picture);
            kept.expect("write the picture");
        }
    }

    /// Type the address of the server, and play a hero on it.
    fn join(page: &mut PlayedPage, pack: &Path, address: SocketAddr) {
        let mut menu = Screen::with_menu(pack, SCREEN);
        let lobbies = menu.middle_of(&["TopBarCollection"]);
        menu.click(&["TopBarCollection"], 40);
        page.click(lobbies).expect("go to the lobbies");
        page.frames(40).expect("let the page change");
        page.click(menu.middle_of(&["ServerAddress"]))
            .expect("click the field");
        for _ in USUAL_PORT.chars() {
            page.key("Backspace", "").expect("press a key");
        }
        for digit in address.port().to_string().chars() {
            let key = page.key(&format!("Digit{digit}"), &digit.to_string());
            key.expect("press a key");
        }
        page.click(menu.middle_of(&["JoinServer"])).expect("join");
        page.wait_for("window.__client.phase() === 'Selecting' || null")
            .expect("the draft");
        page.frames(60).expect("let the page change");
        let mut draft = Screen::with_menu(pack, SCREEN);
        draft.join_draft();
        let card = hero_card(HeroId::SHADOW_FIEND);
        page.click(draft.middle_of(&[&card])).expect("a hero");
        page.click(draft.middle_of(&["LockInButton"]))
            .expect("lock it in");
        page.wait_for(PLAYS).expect("the match");
    }

    /// The buttons of the dock, where a page has them that knows of a match.
    fn way_back(pack: &Path) -> [[u32; 2]; 2] {
        let mut menu = Screen::with_menu(pack, SCREEN);
        let key = dotaoss_proto::SeatKey([1; 32]);
        let seat = HeldSeat::new("127.0.0.1:1", "left", key).expect("a seat");
        menu.presenter.restore_seat(seat);
        for _ in 0..40 {
            menu.settle();
        }
        WAY_BACK.map(|button| menu.middle_of(&[button]))
    }

    #[test]
    fn a_page_comes_back_after_its_socket_broke_and_after_it_was_loaded_anew() {
        let _gpu = gpu_permit();
        let pack = playable_showcase_pack_dir(native_harness());
        let server = Server::realtime();
        let relay = Relay::to(server.web_address());
        let mut page = PlayedPage::open(pack, "", SCREEN).expect("open the menu");
        let right = opponent(&server);
        join(&mut page, pack, relay.address());
        let was_kept = is_kept(&mut page);
        relay.cut();
        relay.until_dialed(2);
        page.wait_for(PLAYS).expect("the match again");
        page.frames(30).expect("play on");
        save(&mut page, "reconnect_redialed");
        expect(
            (
                was_kept,
                is_kept(&mut page),
                page.errors().expect("the console"),
            ),
            Expected::contract(
                "the seat stays kept, and all is well",
                (true, true, Vec::new()),
            ),
        );

        let [reconnect, abandon] = way_back(pack);
        page.reload().expect("load the page anew");
        page.frames(40).expect("let the menu come to rest");
        save(&mut page, "reconnect_dock");
        let at_menu = page.phase().expect("the phase");
        page.click(reconnect).expect("click");
        page.wait_for(PLAYS).expect("the match again");
        page.frames(30).expect("play on");
        save(&mut page, "reconnect_reloaded");
        expect(
            (at_menu, is_kept(&mut page), relay.dialed()),
            Expected::contract("back in the seat", ("Offline".to_owned(), true, 3)),
        );

        page.reload().expect("load the page anew");
        page.frames(40).expect("let the menu come to rest");
        page.click(abandon).expect("click");
        page.frames(10).expect("let the page change");
        expect(
            (is_kept(&mut page), right.join().expect("no panic")),
            Expected::contract("nothing is kept, and the other has won", (false, true)),
        );
        page.reload().expect("load the page anew");
        page.frames(40).expect("let the menu come to rest");
        page.click(reconnect).expect("click where the button was");
        page.frames(10).expect("let the page change");
        expect(
            page.phase().expect("the phase"),
            Expected::contract("there is no way back", "Offline".to_owned()),
        );
    }
}
