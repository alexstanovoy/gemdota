//! Real in-process dotaoss listener. Only the wire crosses the test boundary.
//! TCP arrival time never drives either the simulation or the presentation clock.
use crate::{Manual, ScriptedNetwork};
use dotaoss_proto::{
    EventKind, FrameReader, PREAMBLE_LEN, RulePreset, SeatKey, ServerMsg, Team, TickMode,
    WIRE_PREAMBLE_MAGIC, check_preamble, encode_frame_to_vec, encode_preamble,
};
use dotaoss_server::{
    chat::ChatOpts,
    game_loop::{self, MatchEnd, ServerOpts},
    lobby::{ReservedSeat, VersionSource},
    net::{DEFAULT_MESSAGES_PER_SEC, Listeners, WsListener},
    outside::{Clock as ServerClock, Outside, StopRequest, VirtualClock},
    spectators::Spectators,
};
use gemdota2_engine::api::{
    ClientApp, Clock, Input, Instant, Tick, TickContext, Transmission, WorldFrame,
};
use gemdota2_feed::Session;
use std::{
    io::{self, Read, Write},
    net::{SocketAddr, TcpListener, TcpStream},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
    time::Duration,
};

const IO_GUARD: Duration = gemdota2_scratch::hang_guard();

pub struct Server {
    address: SocketAddr,
    /// Where it takes the sockets of pages.
    web_address: SocketAddr,
    stop: Arc<AtomicBool>,
    task: Option<JoinHandle<io::Result<MatchEnd>>>,
}

impl Server {
    pub fn solo() -> Self {
        Self::start(solo_options())
    }

    pub fn solo_recording(replay: std::path::PathBuf) -> Self {
        Self::start(ServerOpts {
            replay: Some(replay),
            ..solo_options()
        })
    }

    pub fn solo_cheats() -> Self {
        Self::start(ServerOpts {
            cheats: true,
            ..solo_options()
        })
    }

    pub fn solo_cheats_recording(replay: std::path::PathBuf) -> Self {
        Self::start(ServerOpts {
            cheats: true,
            replay: Some(replay),
            ..solo_options()
        })
    }

    /// A whole match for two on the main map, which only an Ancient ends.
    pub fn match_cheats_recording(replay: std::path::PathBuf) -> Self {
        Self::start(ServerOpts {
            cheats: true,
            rules: RulePreset::Default,
            replay: Some(replay),
            ..solo_options()
        })
    }

    /// The same, where both sides may have the same hero.
    pub fn same_heroes_recording(replay: std::path::PathBuf) -> Self {
        Self::start(ServerOpts {
            cheats: true,
            same_heroes: true,
            rules: RulePreset::Default,
            replay: Some(replay),
            ..solo_options()
        })
    }

    pub fn solo_with_spectators() -> Self {
        Self::start(ServerOpts {
            spectators: Spectators::Open,
            max_connections: Some(4),
            ..solo_options()
        })
    }

    pub fn solo_cheats_with_spectators() -> Self {
        Self::start(ServerOpts {
            cheats: true,
            spectators: Spectators::Open,
            max_connections: Some(4),
            ..solo_options()
        })
    }

    pub fn solo_with_spectators_recording(replay: std::path::PathBuf) -> Self {
        Self::start(ServerOpts {
            spectators: Spectators::Open,
            max_connections: Some(6),
            replay: Some(replay),
            ..solo_options()
        })
    }

    pub fn demo() -> Self {
        Self::start(ServerOpts {
            map: dotaoss_core::DEMO_ID,
            rules: RulePreset::HeroDemo,
            cheats: true,
            ..solo_options()
        })
    }

    pub fn address(&self) -> SocketAddr {
        self.address
    }

    pub fn web_address(&self) -> SocketAddr {
        self.web_address
    }

    pub fn connect_wire(&self) -> RawWire {
        let mut wire = TcpStream::connect_timeout(&self.address, IO_GUARD).expect("local server");
        wire.set_read_timeout(Some(IO_GUARD)).unwrap();
        wire.set_write_timeout(Some(IO_GUARD)).unwrap();
        wire.set_nodelay(true).unwrap();
        let client_preamble = encode_preamble(WIRE_PREAMBLE_MAGIC, dotaoss_core::BUILD_ID);
        wire.write_all(&client_preamble)
            .expect("send client wire preamble");
        let mut server_preamble = [0_u8; PREAMBLE_LEN];
        wire.read_exact(&mut server_preamble)
            .expect("read server wire preamble");
        check_preamble(
            &server_preamble,
            WIRE_PREAMBLE_MAGIC,
            dotaoss_core::BUILD_ID,
        )
        .expect("server wire preamble must match client BUILD_ID");
        RawWire {
            wire,
            frames: FrameReader::new(),
        }
    }

    pub fn demo_recording(replay: std::path::PathBuf) -> Self {
        Self::start(ServerOpts {
            map: dotaoss_core::DEMO_ID,
            rules: RulePreset::HeroDemo,
            cheats: true,
            replay: Some(replay),
            ..solo_options()
        })
    }

    pub fn five_v_five_cheats_recording(replay: std::path::PathBuf) -> Self {
        Self::start(ServerOpts {
            players: 10,
            rules: RulePreset::Default,
            same_heroes: false,
            cheats: true,
            spectators: Spectators::Open,
            max_connections: Some(12),
            replay: Some(replay),
            ..solo_options()
        })
    }

    /// Whoever has no key can only watch here, for both seats are kept for somebody.
    pub fn reserved_with_spectators() -> Self {
        let seat = |key, name: &str, team| ReservedSeat {
            key: SeatKey([key; 32]),
            name: name.to_owned(),
            team,
            kind: None,
            version: VersionSource::default(),
        };
        Self::start(ServerOpts {
            reserved: vec![seat(1, "left", Team::Radiant), seat(2, "right", Team::Dire)],
            spectators: Spectators::Open,
            max_connections: Some(4),
            ..solo_options()
        })
    }

    /// A match that goes on by itself, as on any server that a page can ask. Nobody has to end a turn.
    pub fn realtime() -> Self {
        let options = ServerOpts {
            mode: TickMode::Realtime,
            max_connections: Some(4),
            ..solo_options()
        };
        Self::start_on(ServerClock::Wall, options)
    }

    fn start(options: ServerOpts) -> Self {
        Self::start_on(ServerClock::Virtual(VirtualClock::new()), options)
    }

    fn start_on(clock: ServerClock, options: ServerOpts) -> Self {
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("local test listener");
        let address = listener.local_addr().unwrap();
        let pages = TcpListener::bind(("127.0.0.1", 0)).expect("local listener for pages");
        let web_address = pages.local_addr().unwrap();
        let listeners = Listeners::with_websocket(listener, WsListener::new(pages, None));
        let stop = Arc::new(AtomicBool::new(false));
        let outside = Outside::on_clock(None, StopRequest::on(stop.clone()), clock);
        let task = thread::Builder::new()
            .name("scenario-server".into())
            .stack_size(8 * 1024 * 1024)
            .spawn(move || game_loop::run_with(listeners, options, outside))
            .expect("start server");
        Self {
            address,
            web_address,
            stop,
            task: Some(task),
        }
    }

    pub fn playing<const N: usize>(&self, heroes: [dotaoss_proto::HeroId; N]) -> [Client; N] {
        self.playing_with(heroes, |_| {})
    }

    /// The same, where `connected` is told of each client before the server says a word to it.
    pub fn playing_with<const N: usize>(
        &self,
        heroes: [dotaoss_proto::HeroId; N],
        mut connected: impl FnMut(&mut Client),
    ) -> [Client; N] {
        use gemdota2_engine::api::Phase;
        let mut clients = Vec::with_capacity(N);
        for slot in 0..N {
            let name = match (N, slot) {
                (2, 0) => "left".to_owned(),
                (2, 1) => "right".to_owned(),
                _ => format!("player{slot}"),
            };
            let mut client = self.connect(&name);
            connected(&mut client);
            client.until("player seated", |app| {
                app.lobby().slot == dotaoss_proto::SlotId::new(slot as u8)
            });
            clients.push(client);
        }
        for (client, pick) in clients.iter_mut().zip(heroes) {
            client.until("selection", |app| app.phase() == Phase::Selecting);
            client.act(Input::LockIn(pick));
        }
        for client in &mut clients {
            client.until("opening record", |app| app.phase() == Phase::Playing);
        }
        clients
            .try_into()
            .unwrap_or_else(|_| panic!("expected {N} connected clients"))
    }

    pub fn connect(&self, name: &str) -> Client {
        self.connect_role(name, dotaoss_proto::Role::Player)
    }

    pub fn connect_spectator(&self, name: &str) -> Client {
        self.connect_role(name, dotaoss_proto::Role::Spectator)
    }

    fn connect_role(&self, name: &str, role: dotaoss_proto::Role) -> Client {
        let mut wire = TcpStream::connect_timeout(&self.address, IO_GUARD).expect("local server");
        wire.set_read_timeout(Some(IO_GUARD)).unwrap();
        wire.set_write_timeout(Some(IO_GUARD)).unwrap();
        wire.set_nodelay(true).unwrap();
        let client_preamble = encode_preamble(WIRE_PREAMBLE_MAGIC, dotaoss_core::BUILD_ID);
        wire.write_all(&client_preamble)
            .expect("send client wire preamble");
        let mut server_preamble = [0_u8; PREAMBLE_LEN];
        wire.read_exact(&mut server_preamble)
            .expect("read server wire preamble");
        check_preamble(
            &server_preamble,
            WIRE_PREAMBLE_MAGIC,
            dotaoss_core::BUILD_ID,
        )
        .expect("server wire preamble must match client BUILD_ID");
        let mut client = Client {
            wire,
            server_preamble,
            match_start: 0,
            frames: FrameReader::new(),
            clock: Clock::new(Manual::default()),
            app: ClientApp::new(Session::default()),
            events: Vec::new(),
            network: None,
        };
        client.act(Input::Connect {
            name: name.into(),
            role,
        });
        client
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        let result = self.task.take().expect("one server thread").join();
        if !thread::panicking() {
            result.expect("server panic").expect("server failure");
        }
    }
}

fn solo_options() -> ServerOpts {
    let hz = dotaoss_core::rules::TICKS_PER_SECOND;
    ServerOpts {
        mode: TickMode::Lockstep,
        tick_rate: hz as u16,
        players: 2,
        seed: Some(5),
        match_id: Some(1),
        map: dotaoss_core::DOTA_ID,
        rules: RulePreset::SoloMid,
        chat: ChatOpts::DEFAULT,
        same_heroes: true,
        pick_time: game_loop::MAX_PICK_TIME,
        pick_penalty_time: Duration::ZERO,
        tactical_time: Duration::ZERO,
        ack_timeout_ticks: hz * 60,
        idle_timeout: None,
        order_delays: Vec::new(),
        messages_per_sec: DEFAULT_MESSAGES_PER_SEC,
        spectators: Spectators::Off,
        max_spectators_per_seat: 0,
        replay: None,
        replay_max_bytes: None,
        meta: None,
        referee_key: None,
        reserved: vec![],
        start_after: None,
        max_connections: Some(2),
        dummy_seat: false,
        seated_start: false,
        cheats: false,
        lobby_cheats: false,
        immortal_structures: false,
        immortal_heroes: false,
        neutral_items: false,
        objectives: None,
        runes: None,
        heroes: None,
        abandon_unjoined: false,
        empty_after: None,
        ability_draft: false,
    }
}

pub fn all_hero_ids() -> Vec<dotaoss_proto::HeroId> {
    dotaoss_core::HEROES.iter().map(|h| h.id).collect()
}

pub struct RawWire {
    wire: TcpStream,
    frames: FrameReader,
}

impl RawWire {
    /// Send a frame that somebody else has made.
    pub fn send_frame(&mut self, frame: &[u8]) -> io::Result<()> {
        self.wire.write_all(frame)
    }

    pub fn send(&mut self, msg: &dotaoss_proto::ClientMsg) -> io::Result<()> {
        let bytes = encode_frame_to_vec(msg).map_err(|e| io::Error::other(e.to_string()))?;
        self.wire.write_all(&bytes)
    }

    pub fn recv(&mut self) -> io::Result<Option<ServerMsg>> {
        let mut buf = [0_u8; 16384];
        for _ in 0..=dotaoss_proto::MAX_PAYLOAD_LEN + 4 {
            if let Some(msg) = self
                .frames
                .next_message()
                .map_err(|e| io::Error::other(e.to_string()))?
            {
                return Ok(Some(msg));
            }
            let n = self.wire.read(&mut buf)?;
            if n == 0 {
                return Ok(None);
            }
            self.frames
                .push(&buf[..n])
                .map_err(|e| io::Error::other(e.to_string()))?;
        }
        Err(io::Error::other("oversized server message"))
    }
}

pub struct Client {
    wire: TcpStream,
    server_preamble: [u8; PREAMBLE_LEN],
    match_start: u64,
    frames: FrameReader,
    clock: Clock<Manual>,
    app: ClientApp<Session>,
    events: Vec<EventKind>,
    network: Option<ScriptedNetwork>,
}

impl Client {
    pub fn record_network(&mut self) {
        assert!(self.network.is_none(), "recording already active");
        let mut trace = ScriptedNetwork::default();
        let now = self.now();
        trace.record_raw(now, self.server_preamble.to_vec());
        self.network = Some(trace);
    }

    pub fn take_network(&mut self) -> ScriptedNetwork {
        self.network.take().expect("recording was not active")
    }

    pub fn app(&self) -> &ClientApp<Session> {
        &self.app
    }
    pub fn events(&self) -> &[EventKind] {
        &self.events
    }
    pub fn now(&mut self) -> Instant {
        self.clock.now().unwrap()
    }
    pub fn elapse(&mut self, wait: gemdota2_engine::api::Duration) {
        let now = self.now().after(wait).unwrap();
        self.clock.port_mut().nanos = now.nanos();
        self.pump(now, &mut |_| {});
    }
    pub fn frame(&mut self) -> WorldFrame<'_> {
        let now = self.now();
        self.app.sample(now).expect("presented world")
    }

    /// A worker completion is a separate host callback, even when no
    /// simulator step or presentation occurred between the two events.
    pub fn asset(&mut self, event: gemdota2_engine::api::AssetEvent) {
        let at = self
            .now()
            .after(gemdota2_engine::api::Duration::from_nanos(1))
            .unwrap();
        self.clock.port_mut().nanos = at.nanos();
        self.app.push_asset(at, event).unwrap();
        self.pump(at, &mut |_| {});
    }

    pub fn act(&mut self, input: Input) -> Vec<Transmission> {
        self.try_act(input).expect("admitted input")
    }

    pub fn try_act(
        &mut self,
        input: Input,
    ) -> Result<Vec<Transmission>, gemdota2_engine::api::AppError<gemdota2_feed::Fault>> {
        let now = self.now();
        self.app.push_input(now, input)?;
        self.app.advance_to(now, |_| {})?;
        Ok(self.send())
    }

    /// Sends an order for the own hero that the app has no input for.
    pub fn order(&mut self, order: dotaoss_proto::Order) {
        let order = dotaoss_proto::ClientMsg::Order {
            seq: 0,
            unit: None,
            order,
            seen: None,
            layout: None,
            queue: dotaoss_proto::QueueMode::Now,
        };
        let frame = encode_frame_to_vec(&order).expect("an order");
        self.wire.write_all(&frame).expect("send an order");
    }

    fn pump(
        &mut self,
        now: Instant,
        observe: &mut impl FnMut(&TickContext<'_>),
    ) -> Vec<Transmission> {
        self.app
            .advance_to(now, |context| {
                observe(&context);
                self.events
                    .extend(context.facts().map(|fact| fact.event().clone()))
            })
            .expect("advance client");
        self.send()
    }

    fn send(&mut self) -> Vec<Transmission> {
        let mut sent = Vec::new();
        while let Some(out) = self.app.pop_outgoing() {
            self.wire
                .write_all(&encode_frame_to_vec(out.message()).unwrap())
                .expect("send client frame");
            sent.push(out);
        }
        sent
    }

    fn receive(&mut self) -> ServerMsg {
        let mut bytes = [0; 16384];
        for _ in 0..=dotaoss_proto::MAX_PAYLOAD_LEN + 4 {
            if let Some(message) = self.frames.next_message().expect("valid server frame") {
                return message;
            }
            let n = self.wire.read(&mut bytes).expect("server read guard");
            assert!(n > 0, "server closed before the expected event");
            self.frames.push(&bytes[..n]).expect("server frame buffer");
        }
        panic!("oversized server message");
    }

    pub fn until(&mut self, goal: &str, predicate: impl Fn(&ClientApp<Session>) -> bool) {
        self.receive_until(goal, predicate, |_| {});
    }

    fn receive_until(
        &mut self,
        goal: &str,
        predicate: impl Fn(&ClientApp<Session>) -> bool,
        mut observe: impl FnMut(&TickContext<'_>),
    ) {
        let mut pings = 0;
        let mut last = None;
        let mut told = 0;
        // It pings once a second, also while the test is busy with something else.
        while told < 128 && pings < IO_GUARD.as_secs() {
            if predicate(&self.app) {
                return;
            }
            let message = self.receive();
            if matches!(message, ServerMsg::Ping) {
                pings += 1;
            } else {
                told += 1;
            }
            last = Some(std::mem::discriminant(&message));
            // Distinct causal receipts get one ns in the script. Complete ticks
            // are anchored by index, independent of TCP fragmentation and pings.
            self.clock.port_mut().nanos = match &message {
                ServerMsg::MatchStart { .. } => {
                    self.match_start = self.clock.port_mut().nanos + 1;
                    self.match_start
                }
                ServerMsg::Tick(rec) => {
                    let nominal = self.match_start
                        + (u64::from(rec.tick.index()) * 1_000_000_000)
                            .div_ceil(u64::from(self.app.rate().unwrap().per_second()));
                    nominal.max(self.clock.port_mut().nanos + 1)
                }
                ServerMsg::Spectate(rec) => {
                    let nominal = self.match_start
                        + (u64::from(rec.tick.index()) * 1_000_000_000)
                            .div_ceil(u64::from(self.app.rate().unwrap().per_second()));
                    nominal.max(self.clock.port_mut().nanos + 1)
                }
                _ => self.clock.port_mut().nanos + 1,
            };
            let now = self.now();
            if let Some(trace) = &mut self.network {
                trace.record(now, &message);
            }
            self.app.push_server(now, message).unwrap();
            self.pump(now, &mut observe);
        }
        panic!(
            "did not reach {goal}, last {last:?}, {:?} at {:?}, refusal {:?}",
            self.app.phase(),
            self.app.latest_tick(),
            self.app.rejection()
        );
    }

    pub fn step(a: &mut Client, b: &mut Client) {
        Self::step_observing(a, b, |_| {});
    }
    pub fn step_many(clients: &mut [Client]) {
        assert!(
            !clients.is_empty(),
            "step_many requires at least one client"
        );
        let next = Tick::new(clients[0].app.latest_tick().expect("opening tick").index() + 1);
        for client in clients.iter_mut() {
            client.act(Input::EndTurn);
        }
        for client in clients.iter_mut() {
            client.until("next complete tick", |app| app.latest_tick() == Some(next));
        }
    }
    pub fn step_observing(a: &mut Client, b: &mut Client, observe: impl FnMut(&TickContext<'_>)) {
        let next = Tick::new(a.app.latest_tick().expect("opening tick").index() + 1);
        a.act(Input::EndTurn);
        b.act(Input::EndTurn);
        a.receive_until(
            "next complete tick",
            |app| app.latest_tick() == Some(next),
            observe,
        );
        b.until("next complete tick", |app| app.latest_tick() == Some(next));
    }
}
