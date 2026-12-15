//! Real in-process dotaoss listener. Only the wire crosses the test boundary.
//! TCP arrival time never drives either the simulation or the presentation clock.
use crate::{Manual, ScriptedNetwork};
use dotaoss_proto::{
    EventKind, FrameReader, PREAMBLE_LEN, RulePreset, ServerMsg, TickMode, WIRE_PREAMBLE_MAGIC,
    check_preamble, encode_frame_to_vec, encode_preamble,
};
use dotaoss_server::{
    chat::ChatOpts,
    game_loop::{self, MatchEnd, ServerOpts},
    net::DEFAULT_MESSAGES_PER_SEC,
    outside::{LimitClock, ManualClock, Outside, StopRequest},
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

const IO_GUARD: Duration = Duration::from_secs(10);

pub struct Server {
    address: SocketAddr,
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

    pub fn solo_with_spectators() -> Self {
        Self::start(ServerOpts {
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

    fn start(options: ServerOpts) -> Self {
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("local test listener");
        let address = listener.local_addr().unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let outside = Outside::on_clock(
            None,
            StopRequest::on(stop.clone()),
            LimitClock::Manual(ManualClock::new()),
        );
        let task = thread::Builder::new()
            .name("scenario-server".into())
            .stack_size(8 * 1024 * 1024)
            .spawn(move || game_loop::run_with(listener, options, outside))
            .expect("start server");
        Self {
            address,
            stop,
            task: Some(task),
        }
    }

    pub fn playing(&self, heroes: [dotaoss_proto::HeroId; 2]) -> [Client; 2] {
        use gemdota2_engine::api::Phase;
        let mut left = self.connect("left");
        left.until("first player seated", |app| {
            app.lobby().slot == Some(dotaoss_proto::SlotId(0))
        });
        let right = self.connect("right");
        let mut clients = [left, right];
        for (client, pick) in clients.iter_mut().zip(heroes) {
            client.until("selection", |app| app.phase() == Phase::Selecting);
            client.act(Input::LockIn(pick));
        }
        for client in &mut clients {
            client.until("opening record", |app| app.phase() == Phase::Playing);
        }
        clients
    }

    pub fn playing_ten(&self, heroes: [dotaoss_proto::HeroId; 10]) -> Vec<Client> {
        use gemdota2_engine::api::Phase;
        let mut clients = Vec::with_capacity(10);
        for slot in 0..10u8 {
            let mut client = self.connect(&format!("player{slot}"));
            client.until("player seated", |app| {
                app.lobby().slot == Some(dotaoss_proto::SlotId(slot))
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
    }
}

pub fn all_hero_ids() -> Vec<dotaoss_proto::HeroId> {
    dotaoss_core::HEROES.iter().map(|h| h.id).collect()
}

pub struct HeroKitInfo {
    pub id: dotaoss_proto::HeroId,
    pub key: &'static str,
    pub visible_abilities: Vec<(dotaoss_proto::AbilityId, &'static str)>,
    pub core_abilities: Vec<&'static str>,
}

pub fn all_hero_kits() -> Vec<HeroKitInfo> {
    use std::collections::BTreeSet;
    dotaoss_core::HEROES
        .iter()
        .map(|hero_def| {
            let mut kit = BTreeSet::new();
            for &ab in hero_def.abilities.iter().chain(&hero_def.innate) {
                kit.insert(ab);
            }
            if let Some(hdata) = dotaoss_core::hero_data(hero_def.id) {
                for &ab_key in hdata.abilities.iter().chain(hdata.script_slots) {
                    if ab_key.is_empty()
                        || ab_key == "generic_hidden"
                        || ab_key.starts_with("special_bonus_")
                    {
                        continue;
                    }
                    if let Some(ab_id) = dotaoss_proto::AbilityId::from_key(ab_key) {
                        kit.insert(ab_id);
                    }
                }
            }
            let visible_abilities = kit
                .into_iter()
                .filter_map(|ab_id| {
                    let ab_def = dotaoss_core::ability_def(ab_id)?;
                    if ab_def.retired
                        || (ab_def.hidden
                            && !ab_def.granted_by_scepter
                            && !ab_def.granted_by_shard
                            && !ab_def.innate)
                    {
                        return None;
                    }
                    Some((ab_id, ab_def.key))
                })
                .collect();
            let core_abilities = hero_def
                .abilities
                .iter()
                .filter_map(|&id| dotaoss_core::ability_def(id).map(|d| d.key))
                .collect();
            HeroKitInfo {
                id: hero_def.id,
                key: hero_def.key,
                visible_abilities,
                core_abilities,
            }
        })
        .collect()
}

pub struct RawWire {
    wire: TcpStream,
    frames: FrameReader,
}

impl RawWire {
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
        self.receive_until(goal, |app, _| predicate(app), |_| {});
    }

    pub fn until_snapshot(&mut self) {
        self.receive_until("snapshot before its events", |_, snapshot| snapshot, |_| {});
    }

    fn receive_until(
        &mut self,
        goal: &str,
        predicate: impl Fn(&ClientApp<Session>, bool) -> bool,
        mut observe: impl FnMut(&TickContext<'_>),
    ) {
        let mut snapshot = false;
        let mut pings = 0;
        let mut last = None;
        for _ in 0..128 {
            if predicate(&self.app, snapshot) {
                return;
            }
            let message = self.receive();
            if matches!(message, ServerMsg::Ping) {
                pings += 1;
                if pings == 8 {
                    break;
                }
            }
            snapshot = matches!(message, ServerMsg::Snapshot { .. });
            last = Some(std::mem::discriminant(&message));
            // Distinct causal receipts get one ns in the script. Complete ticks
            // are anchored by index, independent of TCP fragmentation and pings.
            self.clock.port_mut().nanos = match &message {
                ServerMsg::MatchStart { .. } => {
                    self.match_start = self.clock.port_mut().nanos + 1;
                    self.match_start
                }
                ServerMsg::Events { tick, .. } => {
                    let nominal = self.match_start
                        + (u64::from(*tick) * 1_000_000_000)
                            .div_ceil(u64::from(self.app.rate().unwrap().hz()));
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
        let next =
            Tick::from_record(clients[0].app.latest_tick().expect("opening tick").index() + 1);
        for client in clients.iter_mut() {
            client.act(Input::EndTurn);
        }
        for client in clients.iter_mut() {
            client.until("next complete tick", |app| app.latest_tick() == Some(next));
        }
    }
    pub fn step_observing(a: &mut Client, b: &mut Client, observe: impl FnMut(&TickContext<'_>)) {
        let next = Tick::from_record(a.app.latest_tick().expect("opening tick").index() + 1);
        a.act(Input::EndTurn);
        b.act(Input::EndTurn);
        a.receive_until(
            "next complete tick",
            |app, _| app.latest_tick() == Some(next),
            observe,
        );
        b.until("next complete tick", |app| app.latest_tick() == Some(next));
    }
}
