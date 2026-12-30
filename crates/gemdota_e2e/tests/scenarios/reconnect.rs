//! Coming back to a match that goes on: by the buttons of the menu, over a connection that broke, and
//! as another process or page that knows no more than what the one before it kept.
use super::menu_lifecycle::{click_panel, mount_stock_menu_and_hud, panel_center_px};
use dotaoss_proto::{
    Audience, Cheat, ClientMsg, FrameReader, HeroId, PREAMBLE_LEN, RejectReason, Role, SeatKey,
    ServerMsg, SlotId, Vec2, WEBSOCKET_IDLE_CLOSE, WIRE_PREAMBLE_MAGIC, encode_frame_to_vec,
    encode_preamble,
};
use gemdota_client::MenuCapabilities;
use gemdota_engine::api::{Action, AppError, Clock, Control, Input, InputError, Instant, Phase};
use gemdota_feed::{HeldSeat, LocalConfig, Match};
use gemdota_native::{
    link::{Farewells, ServerLink},
    seat_file::{AccountsFile, KeptAccounts, SeatFile},
};
use gemdota_present::{HostCommand, Presenter};
use gemdota_scratch::{Scratch, hang_guard};
use gemdota_testkit::{Client, Expected, Manual, RawWire, Relay, Server, expect};
use gemdota_ui::{LocalMoment, Ui};
use gemdota_web::{SeatFarewell, WebClient};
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
    /// The services and the profiles lie beside the seat.
    accounts: AccountsFile,
    clock: Clock<Manual>,
    farewells: Farewells,
}

/// What the clock of the player shows when a match ends.
const EVENING: LocalMoment = LocalMoment {
    year: 2025,
    month: 12,
    day: 24,
    hour: 21,
    minute: 5,
};

fn file_of_accounts(seat: &Path) -> PathBuf {
    seat.with_file_name("accounts")
}

impl Host {
    fn start(server: SocketAddr, place: &Path, documents: u32) -> Self {
        let mut clock = Clock::new(Manual::default());
        let at = clock.now().expect("scenario clock");
        let mut presenter = Presenter::new(Match::network(), at, VIEWPORT);
        mount_stock_menu_and_hud(
            presenter.client_mut(),
            MenuCapabilities::default(),
            documents,
        );
        presenter.set_connect_target(server.to_string(), "left".into());
        let (file, seat) = SeatFile::open(place.to_owned()).expect("keep seats");
        if let Some(seat) = seat {
            presenter.restore_seat(seat);
        }
        let beside = file_of_accounts(place);
        let (accounts, kept) = AccountsFile::open(beside).expect("keep accounts");
        if let Some(KeptAccounts(text)) = kept {
            presenter.restore_accounts(&text);
        }
        presenter.set_local_clock(|| EVENING);
        Self {
            server,
            presenter,
            link: ServerLink::default(),
            file,
            accounts,
            clock,
            farewells: Farewells::default(),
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
                HostCommand::KeepAccounts(text) => self.accounts.keep(Some(KeptAccounts(text))),
                HostCommand::GiveUpSeat(seat) => self.farewells.say(seat),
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
        self.link.flush(&mut self.presenter, at);
    }

    fn order(&mut self, action: Action) -> Result<(), String> {
        let at = self.pass(1);
        self.link.notice_break(&mut self.presenter, at);
        let shown = self.presenter.match_snapshot(at);
        let stamp = shown.frame.expect("a frame").presented();
        let given = self.presenter.input(at, Input::Play(stamp, action));
        self.link.flush(&mut self.presenter, at);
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
        dock(self.presenter.client_mut().active_ui().expect("the menu"))
    }

    fn tick(&self) -> u32 {
        let app = self.presenter.client().session().app();
        app.latest_tick().map_or(0, |tick| tick.index())
    }

    fn place(&mut self) -> Vec2 {
        let at = self.pass(1);
        let shown = self.presenter.match_snapshot(at);
        let hero = shown
            .frame
            .as_ref()
            .and_then(|frame| frame.hero(SlotId::of::<0>()));
        hero.expect("the hero is there").position()
    }

    fn seat(&self) -> (Option<SlotId>, Phase) {
        let app = self.presenter.client().session().app();
        (app.lobby().slot, self.presenter.phase())
    }

    /// End the process as the window is closed. Tells whether every server was heard out before.
    fn quit(self) -> bool {
        let Self { farewells, .. } = self;
        farewells.finish()
    }
}

fn dock(menu: &Ui) -> Vec<&'static str> {
    let mut buttons = vec![
        "ReturnToGameButton",
        "DisconnectButton",
        "ReconnectButton",
        "AbandonButton",
    ];
    buttons.retain(|name| {
        let button = menu.resolve(menu.root(), name).expect("a button");
        menu.panel(button).expect("a panel").geometry.visible
    });
    buttons
}

const BACK: (Option<SlotId>, Phase) = (Some(SlotId::of::<0>()), Phase::Playing);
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
    let next = right.app().latest_tick().map_or(0, |tick| tick.index()) + 1;
    right.act(Input::EndTurn);
    host.until("a tick again", |it| {
        it.phase() == Phase::Playing
            && it
                .client()
                .session()
                .app()
                .latest_tick()
                .is_some_and(|now| now.index() >= next)
    });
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
    scratch.join("state/gemdota/seat")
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
    drop(stranger);
    // Let the server's parting reader observe EOF and release the rejected stranger's slot.
    play_alone(&mut right);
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
    let lost = AppError::<gemdota_feed::Fault>::Input(InputError::LinkLost);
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
            (status.map(str::to_owned), host.dock(), host.link.is_open()),
            Expected::contract(
                "the player is told, and there is nothing left that could dial",
                (Some(gone.to_owned()), Vec::new(), false),
            ),
        );
        let dialed = relay.dialed();
        host.pass(600_000_000_000);
        for _ in 0..10 {
            host.turn();
        }
        expect(
            (dialed >= 2, relay.dialed() - dialed),
            Expected::contract("it was dialed again before, and never after", (true, 0)),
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

/// The match that the player saw to its end is among theirs, once, and still is after the next start.
#[test]
fn a_match_that_is_played_to_its_end_is_in_the_history_of_the_player() {
    let scratch = Scratch::new("reconnect_history");
    let path = seat_path(&scratch);
    let server = Server::solo();
    let mut host = Host::start(server.address(), &path, 1_165);
    let mut right = play(&server, &mut host);
    let played = |host: &Host| host.presenter.client().accounts().profile().played.clone();
    let while_it_goes_on = played(&host).len();
    right.act(Input::Leave);
    host.input(Input::EndTurn);
    host.until("the end", |it| matches!(it.phase(), Phase::Ended(_)));
    for _ in 0..5 {
        let at = host.pass(17_000_000);
        let advanced = host.presenter.client_mut().advance_frame(at);
        advanced.expect("a frame after the end");
        host.turn();
    }
    let seen = played(&host);
    host.quit();
    let nobody = SocketAddr::from(([127, 0, 0, 1], 9));
    let host = Host::start(nobody, &path, 1_166);
    expect(
        (while_it_goes_on, seen.len(), played(&host) == seen),
        Expected::contract("one match, now and after the next start", (0, 1, true)),
    );
    let last = &seen[0];
    expect(
        (
            last.hero.as_str(),
            last.is_won,
            last.ended,
            last.seconds < 60,
        ),
        Expected::contract(
            "the hero, how it ended and when",
            ("npc_dota_hero_axe", true, EVENING, true),
        ),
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
    expect(
        host.quit(),
        Expected::contract("the server was told before the process ends", true),
    );
    expect(
        path.exists(),
        Expected::contract("the next start knows of no match", false),
    );
}

/// The courier is told whether it brings by itself what the player buys. Nobody takes that order once the match
/// is over, and the player can still open the settings then.
#[test]
fn a_setting_that_is_changed_after_the_end_of_a_match_costs_no_frame() {
    let scratch = Scratch::new("reconnect_setting");
    let server = Server::solo();
    let mut host = Host::start(server.address(), &seat_path(&scratch), 1_168);
    let mut right = play(&server, &mut host);
    let frame_with = |host: &mut Host, brings: bool| {
        let at = host.pass(17_000_000);
        let client = host.presenter.client_mut();
        client.set_setting("dota_courier_autodeliver", brings);
        client.advance_frame(at).map_err(|error| error.to_string())
    };
    let before = frame_with(&mut host, true);
    right.act(Input::Leave);
    host.input(Input::EndTurn);
    host.until("the end", |it| matches!(it.phase(), Phase::Ended(_)));
    let after = [false, true].map(|brings| frame_with(&mut host, brings));
    expect(
        (before, after),
        Expected::contract("a frame each time", (Ok(()), [Ok(()), Ok(())])),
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

/// The game was told of a server with its first words, as from a command line, and has a seat elsewhere.
#[test]
fn a_server_that_turns_the_player_away_takes_no_seat_on_another_one() {
    let scratch = Scratch::new("reconnect_elsewhere");
    let path = seat_path(&scratch);
    let (server, other) = (Server::solo_cheats(), Server::solo_with_spectators());
    let players = other.playing([HeroId::AXE, HeroId::PUDGE]);
    let mut host = Host::start(server.address(), &path, 1_270);
    let mut right = play(&server, &mut host);
    host.quit();
    play_alone(&mut right);
    let mut host = Host::start(server.address(), &path, 1_280);
    let at = host.pass(1);
    host.dial(
        at,
        &other.address().to_string(),
        "left".into(),
        Role::Player,
    );
    let while_it_asks = (host.presenter.phase(), host.dock());
    host.until("turned away", |it| it.phase() == Phase::Offline);
    expect(
        (while_it_asks, host.dock()),
        Expected::contract(
            "the way back is there all the time",
            ((Phase::Connecting, WAY_BACK.to_vec()), WAY_BACK.to_vec()),
        ),
    );
    drop(players);
    host.click("ReconnectButton");
    come_back(&mut host, &mut right);
    expect(
        host.seat(),
        Expected::contract("and it leads to the seat", BACK),
    );
}

/// Whoever asks for a seat that the server still holds for a dead connection asks for some seconds.
#[test]
fn the_menu_stays_locked_on_the_seat_while_a_server_is_asked_for_it() {
    let scratch = Scratch::new("reconnect_asks");
    let server = Server::solo_cheats();
    let relay = Relay::to(server.address());
    let mut host = Host::start(relay.address(), &seat_path(&scratch), 1_290);
    let mut right = play(&server, &mut host);
    let at = host.pass(1);
    host.presenter.client_mut().leave_to_dashboard(at);
    host.turn();
    play_alone(&mut right);
    relay.hold();
    host.click("ReconnectButton");
    let asks = (host.presenter.phase(), host.dock());
    host.click("TopBarCollection");
    // The page before it goes first.
    for _ in 0..30 {
        host.pass(17_000_000);
        host.draw();
    }
    host.click("DirectConnectButton");
    host.draw();
    host.click("JoinServer");
    let still_asks = (host.presenter.phase(), host.dock(), relay.dialed());
    expect(
        (asks, still_asks),
        Expected::contract(
            "the player can ask anew or give the seat up, and join nobody else",
            (
                (Phase::Connecting, WAY_BACK.to_vec()),
                (Phase::Connecting, WAY_BACK.to_vec(), 2),
            ),
        ),
    );
    relay.let_go();
    come_back(&mut host, &mut right);
    expect(host.seat(), Expected::contract("the same seat", BACK));
}

/// The transport keeps what it is given while it dials. The order would come true minutes later.
#[test]
fn an_order_before_the_next_frame_after_a_break_is_turned_down_and_not_kept_for_later() {
    let scratch = Scratch::new("reconnect_instant");
    let server = Server::solo_cheats();
    let relay = Relay::to(server.address());
    let mut host = Host::start(relay.address(), &seat_path(&scratch), 1_300);
    let mut right = play(&server, &mut host);
    steps(&mut host, &mut right, 5);
    let from = host.place();
    relay.hold();
    relay.cut();
    let next = host.tick() + 1;
    host.input(Input::EndTurn);
    right.act(Input::EndTurn);
    reach(&mut right, next);
    // The transport knows by now, and no frame has asked it.
    relay.until_dialed(2);
    let order = host.order(Action::Move(Vec2::ZERO));
    relay.let_go();
    come_back(&mut host, &mut right);
    steps(&mut host, &mut right, 20);
    expect(
        (order.is_err(), host.place()),
        Expected::contract("the hero stands where it stood", (true, from)),
    );
}

/// Whoever has another match or a lobby at the address of the seat by now is left alone.
fn is_left_alone(give_up: impl FnOnce(&Server, HeldSeat) -> bool) -> bool {
    let server = Server::solo_with_spectators();
    let mut innocent = Page::open();
    let mut line = innocent.join(&server);
    innocent.until(&mut line, "Lobby");
    let address = server.address().to_string();
    let seat = HeldSeat::new(&address, "old", SeatKey([0xaa; 32])).expect("a seat");
    let is_over = give_up(&server, seat);
    // The seat that the stranger had for a moment is free again once the server has seen them go, and
    // the match goes ahead with somebody else.
    let mut tries = 0;
    let (mut other, mut others_line) = loop {
        let mut other = Page::open();
        let mut others_line = other.join(&server);
        let answer = first_answer(&mut others_line);
        if other.hear(&answer) {
            break (other, others_line);
        }
        tries += 1;
        let seat_is_free = Expected::contract("the seat is free again soon", true);
        expect(tries < PATIENCE, seat_is_free);
        // It says something every second.
        let message = line
            .recv()
            .expect("read")
            .expect("the lobby is still there");
        innocent.hear(&message);
        innocent.flush(&mut line);
    };
    other.until(&mut others_line, "Selecting");
    innocent.until(&mut line, "Selecting");
    pick(&mut line, HeroId::AXE);
    pick(&mut others_line, HeroId::PUDGE);
    other.until(&mut others_line, "Playing");
    innocent.until(&mut line, "Playing");
    is_over
}

/// What the server says first, but for whether anybody is there.
fn first_answer(wire: &mut RawWire) -> ServerMsg {
    let said = std::iter::from_fn(|| wire.recv().expect("read"));
    let mut words = said.filter(|message| *message != ServerMsg::Ping);
    words.next().expect("an answer")
}

fn pick(wire: &mut RawWire, hero: HeroId) {
    for pick in [
        dotaoss_proto::DraftAction::PickHero(hero),
        dotaoss_proto::DraftAction::SetReady(true),
    ] {
        wire.send(&ClientMsg::Draft(pick)).expect("pick a hero");
    }
}

#[test]
fn to_give_up_a_seat_of_a_match_that_is_gone_calls_off_nobody_elses() {
    let native = is_left_alone(|_, seat| {
        let farewells = Farewells::default();
        farewells.say(seat);
        farewells.finish()
    });
    let page = is_left_alone(|server, seat| {
        let mut farewell = PageFarewell::of(&seat);
        farewell.dials_in().expect("it dials");
        farewell.talk(&mut server.connect_wire());
        farewell.words.is_over()
    });
    expect(
        (native, page),
        Expected::contract("both hang up without a word", (true, true)),
    );
}

/// The connection of the player is still there for the server, as after one that broke.
#[test]
fn a_seat_that_the_server_still_holds_is_given_up_once_it_lets_go() {
    for is_page in [false, true] {
        let server = Server::solo_with_spectators();
        let (mut page, wire, mut right) = page_in_a_match(&server);
        let kept = kept_seat(&mut page);
        let address = server.address().to_string();
        let seat = HeldSeat::new(&address, kept.name(), kept.key()).expect("a seat");
        let is_told = if is_page {
            let mut farewell = PageFarewell::of(&seat);
            let first = farewell.dials_in();
            farewell.talk(&mut server.connect_wire());
            drop(wire);
            play_alone(&mut right);
            let second = farewell.dials_in();
            farewell.talk(&mut server.connect_wire());
            (first, second) == (Some(0), Some(100)) && farewell.words.is_over()
        } else {
            let farewells = Farewells::default();
            farewells.say(seat);
            drop(wire);
            farewells.finish()
        };
        right.act(Input::EndTurn);
        right.until("the end", |app| matches!(app.phase(), Phase::Ended(_)));
        expect(
            is_told,
            Expected::contract("the server is asked until it has heard it", true),
        );
    }
}

#[test]
fn a_farewell_that_nobody_hears_ends_by_itself() {
    let seat = HeldSeat::new("127.0.0.1:9", "left", SeatKey([1; 32])).expect("a seat");
    let mut farewell = PageFarewell::of(&seat);
    let mut waits = Vec::new();
    while let Some(wait) = farewell.dials_in() {
        waits.push(wait);
        let closed = farewell.words.on_disconnect(farewell.micros);
        closed.expect("a socket that has closed");
    }
    // One that is taken in and then never answered.
    let mut silent = PageFarewell::of(&seat);
    silent.dials_in().expect("it dials");
    silent.micros += 15_000_000;
    let dials = silent.words.redials(silent.micros);
    expect(
        (
            waits,
            farewell.words.is_over(),
            dials,
            silent.words.is_over(),
        ),
        Expected::contract(
            "after nine attempts, and after fifteen seconds",
            (
                vec![0, 100, 200, 400, 800, 1600, 2000, 2000, 2000],
                true,
                Ok(false),
                true,
            ),
        ),
    );
}

/// What a page does to give a seat up, by a clock of its own.
struct PageFarewell {
    words: SeatFarewell,
    micros: u64,
}

impl PageFarewell {
    fn of(seat: &HeldSeat) -> Self {
        let words = Page::open().client.farewell(0, &seat.to_text());
        Self {
            words: words.expect("a farewell"),
            micros: 0,
        }
    }

    fn dials_in(&mut self) -> Option<u32> {
        let from = self.micros;
        (0..5_000).find(|millis| {
            self.micros = from + u64::from(*millis) * 1_000;
            self.words.redials(self.micros).expect("ask when to dial")
        })
    }

    /// Say and hear all that there is to it on this connection, and hang up.
    fn talk(&mut self, wire: &mut RawWire) {
        let first = self.words.outgoing().expect("a frame").expect("the build");
        expect(
            first.len(),
            Expected::contract("each socket begins with the build", PREAMBLE_LEN),
        );
        let preamble = encode_preamble(WIRE_PREAMBLE_MAGIC, dotaoss_core::BUILD_ID);
        let mut goes_on = self.words.incoming(&preamble);
        for _ in 0..PATIENCE {
            while let Some(frame) = self.words.outgoing().expect("a frame") {
                wire.send_frame(&frame).expect("write to the server");
            }
            if !goes_on {
                let closed = self.words.on_disconnect(self.micros);
                return closed.expect("a socket that has closed");
            }
            let message = wire.recv().expect("read").expect("the server says more");
            let frame = encode_frame_to_vec(&message).expect("a frame");
            goes_on = self.words.incoming(&frame);
        }
        panic!("the farewell never ends");
    }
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
    host.order(Action::Learn(dotaoss_proto::AbilitySlot::of::<0>()))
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

    fn with_screens(documents: u32) -> Self {
        let mut page = Self::open();
        mount_stock_menu_and_hud(
            page.client.as_mut().client_mut(),
            MenuCapabilities::web(),
            documents,
        );
        page
    }

    fn draw(&mut self) {
        self.micros += 1;
        let nanos = self.micros * 1_000;
        let at = Clock::new(Manual { nanos }).now().expect("scenario clock");
        let drawn = self.client.as_mut().client_mut().build_draw_frame(at);
        drawn.expect("draw a frame");
    }

    fn click(&mut self, button: &str) {
        self.draw();
        let menu = self.client.as_mut().client_mut();
        let [x, y] = panel_center_px(menu.active_ui().expect("the menu"), button);
        for kind in [1, 2] {
            self.micros += 1_000;
            let clicked = self.client.pointer_event(self.micros, kind, x, y, false);
            clicked.expect("a click");
        }
    }

    fn press(&mut self, code: &str) -> Result<(), String> {
        self.client.key_event(self.micros, code, 0, true).map(drop)
    }

    fn shows(&mut self, button: &str) -> bool {
        self.draw();
        let ui = self.client.as_mut().client_mut().active_ui();
        let ui = ui.expect("the menu");
        let button = ui.resolve(ui.root(), button).expect("a button");
        ui.panel(button).expect("a panel").geometry.visible
    }

    fn status(&mut self) -> Option<String> {
        let menu = self.client.as_mut().client_mut();
        menu.menu_status_message().map(str::to_owned)
    }

    fn watch(&mut self, server: &Server) -> RawWire {
        let begun = self.client.begin_connect(self.micros, "watcher".into(), 1);
        begun.expect("greet the server");
        self.meet(server)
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
    let wire = page.join(server);
    let (wire, right) = page_plays(&mut page, wire, server);
    (page, wire, right)
}

/// Goes on from the greeting of the page to the first tick of the match.
fn page_plays(page: &mut Page, mut wire: RawWire, server: &Server) -> (RawWire, Client) {
    page.until(&mut wire, "Lobby");
    let mut right = server.connect("right");
    page.until(&mut wire, "Selecting");
    pick(&mut wire, HeroId::AXE);
    right.until("the draft", |app| app.phase() == Phase::Selecting);
    right.act(Input::LockIn(HeroId::PUDGE));
    page.until(&mut wire, "Playing");
    right.until("the match", |app| app.phase() == Phase::Playing);
    (wire, right)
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

/// The server has not seen yet that the page before this one is gone, as after a quick reload.
#[test]
fn a_page_that_was_loaded_anew_asks_by_the_key_until_the_server_lets_go_of_the_seat() {
    let server = Server::solo_with_spectators();
    let (mut before, wire, mut right) = page_in_a_match(&server);
    let kept = kept_seat(&mut before);
    let mut page = Page::with_screens(1_310);
    let is_seat = page.client.restore_seat(&kept.to_text());
    page.click("ReconnectButton");
    let asked = page.client.take_host_commands();
    expect(
        (is_seat, asked.first().map(String::as_str)),
        Expected::contract("the button asks for a socket", (true, Some("connect"))),
    );
    let mut line = page.join(&server);
    let answer = first_answer(&mut line);
    let goes_on = page.hear(&answer);
    drop(line);
    page.lose(false, 1006);
    let reason = RejectReason::SeatHeld;
    expect(
        (answer, goes_on, page.client.phase(), page.dials_in()),
        Expected::contract(
            "the seat is still held, and is asked for again",
            (
                ServerMsg::Refused { reason },
                false,
                "Connecting".to_owned(),
                Some(100),
            ),
        ),
    );
    drop(wire);
    play_alone(&mut right);
    let mut line = page.meet(&server);
    page.until(&mut line, "Starting");
    right.act(Input::EndTurn);
    page.until(&mut line, "Playing");
    let told = page.client.take_host_commands();
    expect(
        (
            told.contains(&"forget_seat".to_owned()),
            kept_key(&mut page),
        ),
        Expected::contract(
            "it is the same seat, and stays kept",
            (false, Some(kept.key())),
        ),
    );
}

fn kept_key(page: &mut Page) -> Option<SeatKey> {
    let client = page.client.as_mut().client_mut();
    client.held_seat().map(HeldSeat::key)
}

/// Such a server tells whoever watches of a key that opens nothing, and turns away whoever brings it.
#[test]
fn a_page_that_watches_a_server_with_reserved_seats_is_let_in_again() {
    let server = Server::reserved_with_spectators();
    let mut page = Page::open();
    let mut line = page.watch(&server);
    page.until(&mut line, "Lobby");
    drop(line);
    page.lose(false, 1006);
    let dials = page.dials_in();
    let mut line = page.meet(&server);
    for _ in 0..PATIENCE {
        if !page.client.as_mut().is_link_lost() {
            break;
        }
        let message = line.recv().expect("read").expect("the server says more");
        page.hear(&message);
        page.flush(&mut line);
    }
    expect(
        (
            dials,
            page.client.as_mut().is_link_lost(),
            page.client.phase(),
        ),
        Expected::contract("it watches on", (Some(100), false, "Lobby".to_owned())),
    );
}

#[test]
fn a_page_that_reaches_nobody_is_back_at_a_menu_where_one_can_join() {
    let mut page = Page::with_screens(1_320);
    let begun = page.client.begin_connect(0, "left".into(), 0);
    begun.expect("greet the server");
    page.greeting();
    let reason = "Connection failed (ws://127.0.0.1:9)".to_owned();
    let closed = page.client.on_disconnect(1, false, 1006, reason.clone());
    closed.expect("a socket that never opened");
    expect(
        (
            page.client.phase(),
            page.dials_in(),
            page.shows("ActiveMatchDock"),
            page.status(),
        ),
        Expected::contract(
            "the player is told why, and nothing is locked",
            (
                "Offline".to_owned(),
                None,
                false,
                Some(format!("Disconnected: {reason}")),
            ),
        ),
    );
}

/// An error that leaves the client is one that nobody has expected, and the console of the page has it.
#[test]
fn a_page_takes_what_the_player_does_while_the_link_is_down_and_tells_them_why_nothing_comes_of_it()
{
    let server = Server::solo_cheats();
    let mut page = Page::with_screens(1_330);
    let line = page.join(&server);
    let (_line, _right) = page_plays(&mut page, line, &server);
    for _ in 0..5 {
        page.micros += TICK_NANOS / 1_000;
        page.draw();
    }
    page.lose(false, 1006);
    let by_hand = [
        page.client.pointer_event(page.micros, 3, 640, 300, false),
        page.press("KeyS"),
        page.press("KeyA"),
        page.client.pointer_event(page.micros, 1, 600, 300, false),
    ];
    expect(
        by_hand.to_vec(),
        Expected::contract("no error", vec![Ok(()); 4]),
    );

    let at = Clock::new(Manual {
        nanos: page.micros * 1_000,
    })
    .now()
    .expect("scenario clock");
    let client = page.client.as_mut().client_mut();
    let snapshot = client.session().snapshot(at);
    let stamp = snapshot.frame.as_ref().expect("a frame").presented();
    let inputs = [
        Input::Play(stamp, Action::Stop),
        Input::QueueOrder(stamp, Action::Move(Vec2::ZERO)),
        Input::Chat {
            audience: Audience::All,
            text: "hello".to_owned(),
        },
        Input::Transport(Control::Pause),
        Input::EndTurn,
    ];
    let lost = AppError::<gemdota_feed::Fault>::Input(InputError::LinkLost);
    let given = inputs.map(|input| {
        let given = client.input(at, input);
        given.map_err(|error| error.to_string())
    });
    let denied = Err(format!("match: app: {lost:?}"));
    expect(
        given.to_vec(),
        Expected::contract("each is turned down", vec![denied; 5]),
    );
    page.draw();
    let client = page.client.as_mut().client();
    let ui = client.match_hud().expect("a HUD").ui();
    let line = ui.resolve(ui.root(), "ErrorMsg").expect("the stock line");
    let line = ui.panel(line).expect("a panel that was found");
    let is_told = line.text.as_deref() == Some("Connection lost. Reconnecting...");
    expect(is_told, Expected::contract("the HUD says why", true));
}

#[test]
fn a_page_takes_no_damaged_text_for_a_seat() {
    let mut page = Page::open();
    let taken = ["", "{}", "dotaoss-seat 1\n", "dotaoss-seat 1\n00\na\nb\n"]
        .map(|text| page.client.restore_seat(text));
    expect(taken, Expected::contract("none of them", [false; 4]));
}

/// Starting a local Hero Demo while searching on a plain server emits `Disconnect` for the old
/// socket; neither native `ServerLink::disconnect` nor `WebClient::disconnect` may end the local
/// demo that replaced it.
#[test]
fn a_local_match_launched_while_searching_on_a_plain_server_goes_on() {
    // 1. Native host waiting in a plain-server lobby.
    let server = Server::solo();
    let scratch = Scratch::new("demo_while_waiting");
    let mut host = Host::start(server.address(), &seat_path(&scratch), 7_820);
    host.click("QueueAction0");
    host.until("the lobby", |presenter| presenter.phase() == Phase::Lobby);
    let was_searching_lobby = host.presenter.client_mut().is_menu_searching();
    let at = host.pass(16_000_000);
    host.presenter
        .launch_demo(at, HeroId::SHADOW_FIEND)
        .expect("launch demo from lobby search");
    let started_lobby = host.presenter.phase();
    for _ in 0..3 {
        host.turn();
    }
    expect(
        (
            was_searching_lobby,
            started_lobby,
            host.presenter.phase(),
            host.link.is_open(),
            host.presenter.client_mut().is_menu_searching(),
        ),
        Expected::contract(
            "native disconnect closes the old lobby socket while the local demo keeps playing",
            (true, Phase::Playing, Phase::Playing, false, false),
        ),
    );

    // 2. Native host still connecting to a silent server that accepted the socket.
    let silent = std::net::TcpListener::bind("127.0.0.1:0").expect("bind silent listener");
    let silent_addr = silent.local_addr().expect("silent listener address");
    let scratch_silent = Scratch::new("demo_while_connecting");
    let mut silent_host = Host::start(silent_addr, &seat_path(&scratch_silent), 7_825);
    silent_host.click("QueueAction0");
    let was_connecting = (
        silent_host.presenter.phase(),
        silent_host.presenter.client_mut().is_menu_searching(),
        silent_host.link.is_open(),
    );
    let at = silent_host.pass(16_000_000);
    silent_host
        .presenter
        .launch_demo(at, HeroId::SHADOW_FIEND)
        .expect("launch demo while connecting");
    for _ in 0..3 {
        silent_host.turn();
    }
    expect(
        (
            was_connecting,
            silent_host.presenter.phase(),
            silent_host.link.is_open(),
            silent_host.presenter.client_mut().is_menu_searching(),
        ),
        Expected::contract(
            "native disconnect closes the unanswered socket while the local demo keeps playing",
            (
                (Phase::Connecting, true, true),
                Phase::Playing,
                false,
                false,
            ),
        ),
    );

    // 3. Browser host carrying out the Disconnect emitted by commit_local_match.
    let mut page = Page::with_screens(7_830);
    page.client
        .as_mut()
        .set_connect_target(silent_addr.to_string(), "left".into());
    page.click("QueueAction0");
    let _ = page.client.take_host_commands();
    page.client
        .begin_connect(page.micros, "left".into(), 0)
        .expect("begin browser connect");
    let at = Clock::new(Manual {
        nanos: page.micros * 1_000,
    })
    .now()
    .expect("scenario clock");
    page.client
        .as_mut()
        .launch_demo(at, HeroId::SHADOW_FIEND)
        .expect("launch browser demo");
    let asked_disconnect = page
        .client
        .take_host_commands()
        .contains(&"disconnect".to_owned());
    page.micros += 1_000;
    page.client
        .disconnect(page.micros)
        .expect("browser disconnect");
    // Control: disconnecting an active network connection still returns to Offline.
    let mut net_page = Page::open();
    net_page
        .client
        .begin_connect(0, "left".into(), 0)
        .expect("begin network connect");
    net_page.client.disconnect(1_000).expect("disconnect");
    expect(
        (
            asked_disconnect,
            page.client.phase(),
            net_page.client.phase(),
        ),
        Expected::contract(
            "browser disconnect preserves the local demo while still resetting a network session",
            (true, "Playing".to_owned(), "Offline".to_owned()),
        ),
    );
}

/// The next match counts its epochs and its frames from the beginning too, so that neither tells what is
/// of which.
#[cfg(all(feature = "render", not(target_arch = "wasm32")))]
mod on_a_screen {
    use super::*;
    use crate::scenarios::{
        deterministic_capture::{native_harness, playable_showcase_pack_dir},
        gpu_permit,
        screen::{Screen, at},
    };
    use gemdota_engine::api::Gesture;
    use gemdota_testkit::hero_card;

    #[test]
    fn a_demo_that_the_menu_starts_and_leaves_is_nothing_to_come_back_to() {
        let _gpu = gpu_permit();
        let scratch = Scratch::new("reconnect_demo");
        let path = seat_path(&scratch);
        let (file, _) = SeatFile::open(path.clone()).expect("keep seats");
        let pack = playable_showcase_pack_dir(native_harness());
        let mut screen = Screen::with_menu(pack, [1920, 1080]);
        screen.click(&["TopBarHeroes"], 40);
        screen.click(&["HeroGrid", &hero_card(HeroId::SHADOW_FIEND)], 40);
        screen.click(&["HeroShowcasePage", "DemoHeroStartButton"], 1);
        for _ in 0..600 {
            screen.settle();
            if screen.presenter.phase() == Phase::Playing {
                break;
            }
        }
        let begun = screen.presenter.phase();
        let now = at(screen.now);
        screen.presenter.client_mut().open_dashboard_over_match(now);
        for _ in 0..30 {
            screen.settle();
        }
        let over_the_match = dock(screen.ui());
        screen.click(&["DisconnectButton"], 40);
        let mut seats = 0;
        for command in screen.presenter.drain_host_commands() {
            if let HostCommand::KeepSeat(seat) = command {
                seats += 1;
                file.keep(seat);
            }
        }
        drop(file);
        expect(
            (
                (begun, over_the_match),
                (screen.presenter.phase(), dock(screen.ui())),
                (seats, path.exists()),
            ),
            Expected::contract(
                "it is left like any match, and then there is no way back and nothing is kept",
                (
                    (
                        Phase::Playing,
                        vec!["ReturnToGameButton", "DisconnectButton"],
                    ),
                    (Phase::Offline, Vec::new()),
                    (0, false),
                ),
            ),
        );
    }

    /// The epoch and the number of the frame that is on the screen, and the hero in it.
    fn shown(screen: &Screen) -> (u64, u64, Input) {
        let shown = screen.presenter.match_snapshot(at(screen.now));
        let frame = shown.frame.as_ref().expect("a match");
        let hero = frame
            .hero(SlotId::of::<0>())
            .expect("the hero")
            .observation()
            .id;
        let header = frame.header();
        let select = Input::Select(frame.presented(), hero);
        (header.epoch, header.sequence, select)
    }

    #[test]
    fn what_is_under_way_in_a_match_does_not_go_on_in_the_next_one() {
        let _gpu = gpu_permit();
        let pack = playable_showcase_pack_dir(native_harness());
        let mut screen = Screen::with_menu(pack, VIEWPORT);
        screen.play_demo(HeroId::SHADOW_FIEND);
        let (epoch, _, select) = shown(&screen);
        let selected = screen.presenter.input(at(screen.now), select);
        selected.expect("select the hero");
        screen.settle();
        let effects = screen.presenter.client().active_effect_count();
        let now = at(screen.now);
        screen.presenter.client_mut().leave_to_dashboard(now);
        let left = screen.presenter.client().active_effect_count();
        screen.play_demo(HeroId::SHADOW_FIEND);
        expect(
            (epoch, effects > 0, left, shown(&screen).0),
            Expected::contract(
                "the flash under the hero ends with the match",
                (0, true, 0, 0),
            ),
        );
    }

    #[test]
    fn a_match_that_was_drawn_once_leaves_nothing_on_the_gpu() {
        let _gpu = gpu_permit();
        let pack = playable_showcase_pack_dir(native_harness());
        let mut screen = Screen::with_menu(pack, VIEWPORT);
        let launched = screen
            .presenter
            .launch_demo(at(screen.now), HeroId::SHADOW_FIEND);
        launched.expect("launch the demo");
        while screen.presenter.phase() != Phase::Playing {
            screen.settle();
        }
        let (_, sequence, _) = shown(&screen);
        let before = screen.presenter.scene_rebase_count();
        let now = at(screen.now);
        screen.presenter.client_mut().leave_to_dashboard(now);
        screen.settle();
        let rebases = screen.presenter.scene_rebase_count() - before;
        expect(
            sequence,
            Expected::self_check("the menu has the number of the frame before it", 0),
        );
        expect(rebases, Expected::contract("the scene starts over", 1));
    }

    fn step_screen_with_link(screen: &mut Screen, link: &mut ServerLink) {
        screen.settle();
        let now = at(screen.now);
        link.sync(&mut screen.presenter, || now);
        for command in screen.presenter.drain_host_commands() {
            match command {
                HostCommand::Connect {
                    address,
                    name,
                    role,
                } => {
                    link.connect(&mut screen.presenter, now, &address, name, role);
                    let waker = Waker::from(Arc::new(Unpark(thread::current())));
                    link.set_waker(waker);
                }
                HostCommand::Disconnect => link.disconnect(&mut screen.presenter, now),
                _ => {}
            }
        }
    }

    fn click_with_link(screen: &mut Screen, link: &mut ServerLink, path: &[&str], frames: usize) {
        for gesture in [Gesture::Move, Gesture::Down, Gesture::Up] {
            let pixel = screen.middle_of(path);
            screen.hand(gesture, pixel);
            step_screen_with_link(screen, link);
        }
        for _ in 0..frames {
            step_screen_with_link(screen, link);
        }
    }

    fn demo_with_host_link(server: SocketAddr, until: Phase, by_hand: bool) -> (bool, bool, Phase) {
        let _gpu = gpu_permit();
        let pack = playable_showcase_pack_dir(native_harness());
        let mut screen = Screen::with_menu(pack, [1920, 1080]);
        let mut link = ServerLink::default();
        screen
            .presenter
            .set_connect_target(server.to_string(), "left".into());
        screen.click(&["QueueAction0"], 1);
        for _ in 0..PATIENCE {
            step_screen_with_link(&mut screen, &mut link);
            if screen.presenter.phase() == until || !link.is_open() {
                break;
            }
            thread::park_timeout(hang_guard());
        }
        let is_searching = screen.presenter.client_mut().is_menu_searching();
        if by_hand {
            click_with_link(&mut screen, &mut link, &["TopBarHeroes"], 40);
            click_with_link(
                &mut screen,
                &mut link,
                &["HeroGrid", &hero_card(HeroId::SHADOW_FIEND)],
                40,
            );
            click_with_link(
                &mut screen,
                &mut link,
                &["HeroShowcasePage", "DemoHeroStartButton"],
                0,
            );
        } else {
            let now = at(screen.now);
            screen
                .presenter
                .launch_demo(now, HeroId::SHADOW_FIEND)
                .expect("launch demo");
        }
        let mut played = 0;
        for _ in 0..600 {
            step_screen_with_link(&mut screen, &mut link);
            played = if screen.presenter.phase() == Phase::Playing {
                played + 1
            } else {
                0
            };
            if played > 5 {
                break;
            }
        }
        (is_searching, link.is_open(), screen.presenter.phase())
    }

    /// A server accepts the socket and never answers while the player opens Heroes and clicks Demo Hero.
    #[test]
    fn a_demo_started_from_the_menu_while_a_server_does_not_answer_goes_on() {
        let silent = std::net::TcpListener::bind("127.0.0.1:0").expect("bind silent listener");
        let address = silent.local_addr().expect("silent listener address");
        let outcome = demo_with_host_link(address, Phase::Connecting, true);
        expect(
            outcome,
            Expected::contract(
                "clicking Demo Hero while a server does not answer closes the socket and plays the demo",
                (true, false, Phase::Playing),
            ),
        );
    }

    #[test]
    fn a_demo_launched_with_a_pack_while_waiting_for_an_opponent_goes_on() {
        let server = Server::solo();
        let outcome = demo_with_host_link(server.address(), Phase::Lobby, false);
        expect(
            outcome,
            Expected::contract(
                "launching Demo Hero with a pack while in a plain-server lobby closes the socket and plays the demo",
                (true, false, Phase::Playing),
            ),
        );
    }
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
    use dotaoss_proto::PickPhase;
    use gemdota_testkit::{capture::PlayedPage, hero_card};

    const SCREEN: [u32; 2] = [1920, 1080];
    const PLAYS: &str =
        "window.__client.phase() === 'Playing' && window.__client.is_screen_ready() || null";
    const MIDDLE: [u32; 2] = [SCREEN[0] / 2, SCREEN[1] / 2];
    /// Counts what the client hears of the server from then on.
    const LISTENS: &str = "(client => {
        const hear = client.incoming;
        window.__heard = 0;
        client.incoming = function(...given) {
            window.__heard += 1;
            return hear.apply(this, given);
        };
        return true;
    })(Object.getPrototypeOf(window.__client))";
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
                    ServerMsg::Ping => {
                        wire.send(&ClientMsg::Pong).expect("answer ping");
                    }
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
        let kept = page.eval("sessionStorage.getItem('gemdota.seat')");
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
        page.click(menu.middle_of(&["DirectConnectButton"]))
            .expect("open the dialog");
        menu.click(&["DirectConnectButton"], 20);
        page.frames(20).expect("let the dialog come");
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
        let key = SeatKey([1; 32]);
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
        page.eval(LISTENS).expect("listen to the server too");
        relay.hold();
        relay.cut();
        relay.until_dialed(2);
        for pixel in [MIDDLE, [MIDDLE[0] + 200, MIDDLE[1]]] {
            page.right_click(pixel).expect("order the hero to go");
        }
        page.key("KeyS", "s").expect("order the hero to stop");
        save(&mut page, "reconnect_link_lost");
        page.eval("window.__heard = 0").expect("listen anew");
        relay.let_go();
        page.wait_for("window.__heard > 60 || null")
            .expect("the server goes on");
        page.wait_for(PLAYS).expect("the match again");
        let dialed = relay.dialed();
        page.frames(30).expect("play on");
        save(&mut page, "reconnect_redialed");
        expect(
            (
                was_kept,
                is_kept(&mut page),
                page.errors().expect("the console"),
                relay.dialed() - dialed,
            ),
            Expected::contract(
                "the seat stays kept, no order is an error, and nobody dials again",
                (true, true, Vec::new(), 0),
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
            (at_menu, is_kept(&mut page), relay.dialed() > dialed),
            Expected::contract("back in the seat", ("Offline".to_owned(), true, true)),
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
