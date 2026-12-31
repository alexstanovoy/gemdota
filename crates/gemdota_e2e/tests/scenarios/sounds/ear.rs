//! A client with a device attached, and everything it has been heard to play.
use dotaoss_proto::{Cheat, EventKind, HeroId, ServerMsg, SlotId, UnitView};
use gemdota_assets::{BucketId, BucketRole, Cache, Pack};
use gemdota_audio::{DeviceReader, SAMPLE_RATE};
use gemdota_client::{Client, ClientError, HostEvent, Modifiers, audio::Sounded};
use gemdota_draw::{ActorDraw, DrawFrame};
use gemdota_engine::api::{Action, Clock, Gesture, Input, Instant, Perspective};
use gemdota_feed::Match;
use gemdota_testkit::{Manual, capture::native::mount_pack_any};
use gemdota_ui::Pointer;
use std::{
    collections::{BTreeSet, VecDeque},
    sync::Arc,
};

use super::super::deterministic_capture::{native_harness, playable_showcase_pack_dir};

const VIEWPORT: [u32; 2] = [1280, 720];
pub const FRAME_NANOS: u64 = 1_000_000_000 / 30;
const FRAME_SAMPLES: usize = SAMPLE_RATE as usize / 30;

/// Every sound so far, with the tick on screen when it started.
pub type Heard = Vec<(u32, Sounded)>;

pub fn times(heard: &[(u32, Sounded)], event: &str) -> usize {
    let named = |(_, sound): &&(u32, Sounded)| sound.event == event;
    heard.iter().filter(named).count()
}

/// The events of what was heard, in order.
pub fn names(heard: &[(u32, Sounded)]) -> Vec<&str> {
    let events = heard.iter().map(|(_, sound)| sound.event.as_str());
    events.collect()
}

pub struct Ear {
    pub client: Client,
    pub clock: Clock<Manual>,
    pub device: DeviceReader,
    block: Vec<f32>,
    /// What the server sent and the client has not received yet, by arrival.
    pub wire: VecDeque<(u64, Vec<u8>)>,
    pub heard: Heard,
    pub peak: f32,
    /// Whether a face moved on the last frame, in the world and on the portrait.
    pub lips: [bool; 2],
    /// The most bytes of sound samples that one frame has unpacked.
    pub unpacked: u64,
}

impl Ear {
    /// Mount the playable pack, as a host does at its start and for every recording it opens.
    fn mount(client: &mut Client, at: Instant) {
        let pack = playable_showcase_pack_dir(native_harness());
        mount_pack_any(client, at, pack).expect("mount the playable pack");
        client.hydrate_pack(at);
    }

    pub fn open(&mut self, recording: Vec<u8>, side: Perspective) {
        let at = self.now();
        let opened = self.client.open_recording(at, recording, side);
        opened.expect("open the recording");
        Self::mount(&mut self.client, at);
        self.forget();
    }

    pub fn at_menu() -> Self {
        Self::start(Self::mount)
    }

    /// At the menu with a pack that is yet to be fetched.
    pub fn before(pack: Arc<Pack>) -> Self {
        Self::start(|client, at| {
            client.mount_pack(at, pack).expect("mount a pack");
        })
    }

    fn start(mount: impl FnOnce(&mut Client, Instant)) -> Self {
        let mut clock = Clock::new(Manual::default());
        clock.port_mut().nanos = 1_000_000_000;
        let at = clock.now().expect("scenario clock");
        let mut client = Client::new(Match::network(), at, VIEWPORT);
        mount(&mut client, at);
        client.take_sounded();
        let device = client.supervisor_mut().attach(SAMPLE_RATE, 2);
        Self {
            client,
            clock,
            device: device.expect("attach a stereo device"),
            block: Vec::new(),
            wire: VecDeque::new(),
            heard: Vec::new(),
            peak: 0.,
            lips: [false; 2],
            unpacked: 0,
        }
    }

    pub fn in_demo(hero: HeroId) -> Self {
        let mut ear = Self::at_menu();
        let at = ear.now();
        ear.client.launch_demo(at, hero).expect("launch the demo");
        ear.frames(3);
        ear.forget();
        ear
    }

    pub fn now(&mut self) -> Instant {
        self.clock.now().expect("scenario clock")
    }

    pub fn tick(&mut self) -> u32 {
        let at = self.now();
        let snap = self.client.match_snapshot(at);
        snap.frame.map_or(0, |frame| frame.header().tick)
    }

    pub fn frame(&mut self) {
        self.advance(1);
    }

    /// Receive what has arrived by the last of `frames`, draw that one as a host does, and let the
    /// device play meanwhile.
    fn advance(&mut self, frames: usize) {
        let end = self.clock.port_mut().nanos + frames as u64 * FRAME_NANOS;
        while self.wire.front().is_some_and(|(due, _)| *due <= end) {
            let (due, packet) = self.wire.pop_front().expect("a packet that has arrived");
            self.clock.port_mut().nanos = due;
            let at = self.now();
            let received = self.client.on_server_frame(at, &packet);
            received.expect("receive a server frame");
        }
        self.clock.port_mut().nanos = end;
        let at = self.now();
        let before = self.client.unpacked_sound_bytes();
        let drawn = self.client.prepare_frame(at).expect("prepare a frame");
        let unpacked = self.client.unpacked_sound_bytes().saturating_sub(before);
        self.unpacked = self.unpacked.max(unpacked);
        self.lips = drawn.map_or([false; 2], |frame| lips(&frame.draw));
        self.block.resize(frames * FRAME_SAMPLES * 2, 0.);
        self.device.fill(&mut self.block);
        let samples = self.block.iter();
        self.peak = samples.fold(self.peak, |peak, v| peak.max(v.abs()));
        let tick = self.tick();
        let sounded = self.client.take_sounded();
        self.heard
            .extend(sounded.into_iter().map(|sound| (tick, sound)));
    }

    /// Keep the camera on a hero, by default the player's own.
    pub fn watch(&mut self, hero: Option<SlotId>) {
        let at = self.now();
        if hero.is_some() {
            let watched = self.client.input(at, Input::Focus(hero));
            watched.expect("watch a hero");
        }
        self.client.center_on_hero(at);
    }

    /// Get to where nothing is on its way any more, at half the frames.
    pub fn catch_up(&mut self) {
        while !self.wire.is_empty() {
            self.advance(2);
        }
    }

    pub fn frames(&mut self, count: usize) {
        for _ in 0..count {
            self.frame();
        }
    }

    pub fn seconds(&mut self, seconds: usize) {
        self.frames(seconds * 30);
    }

    /// Listen afresh from here on.
    pub fn forget(&mut self) {
        self.heard.clear();
        self.peak = 0.;
        self.client.take_unheard();
    }

    /// Load all that the client asks for, as a host does behind the screen.
    pub fn fetch(&mut self, cache: &Cache, pack: &Pack) {
        loop {
            let at = self.now();
            let (screen, background) = self.client.desired_shard_requests_prioritized();
            if screen.is_empty() && background.is_empty() {
                return;
            }
            for request in screen.into_iter().chain(background) {
                let loaded = cache.load(pack, request).expect("load a bundle");
                self.client
                    .on_pack_ready(at, loaded)
                    .expect("publish a bundle");
            }
            self.client.hydrate_pack(at);
            self.frame();
        }
    }

    /// The sound bundles the client asks for once it holds none.
    pub fn wants(&mut self) -> BTreeSet<BucketId> {
        self.asks().into_iter().collect()
    }

    /// The same, the most urgent first.
    pub fn asks(&mut self) -> Vec<BucketId> {
        let at = self.now();
        let pack = self.client.session().app().pack().expect("a mounted pack");
        let buckets = pack.buckets().iter().zip(0..);
        let sounds = buckets.filter(|(bucket, _)| bucket.role == BucketRole::Audio);
        let sounds: Vec<BucketId> = sounds.map(|(_, index)| BucketId(index)).collect();
        self.client.evict_buckets(at, sounds.clone());
        let (_, asked) = self.client.desired_shard_requests_prioritized();
        let asked = asked.iter().map(|request| request.bucket());
        asked.filter(|bucket| sounds.contains(bucket)).collect()
    }

    pub fn give(&mut self, action: Action) -> Result<(), ClientError> {
        let at = self.now();
        let snap = self.client.match_snapshot(at);
        let frame = snap.frame.as_ref().expect("a match to order in");
        let stamp = frame.presented();
        self.client.input(at, Input::Play(stamp, action))
    }

    pub fn order(&mut self, action: Action) {
        self.give(action).expect("an order the client admits");
    }

    pub fn cheat(&mut self, cheat: Cheat) {
        self.order(Action::Setup(cheat));
        self.frames(3);
    }

    pub fn hero(&mut self) -> UnitView {
        let at = self.now();
        let snap = self.client.match_snapshot(at);
        let frame = snap.frame.as_ref().expect("a match in view");
        let hero = frame.hero(SlotId::of::<0>()).expect("the player's hero");
        hero.observation().clone()
    }

    pub fn pointer(&mut self, gesture: Gesture, pixel: [u32; 2]) {
        self.pointer_shift(gesture, pixel, false);
    }

    pub fn pointer_shift(&mut self, gesture: Gesture, pixel: [u32; 2], shift: bool) {
        let at = self.now();
        let moved = self
            .client
            .on_pointer(at, Pointer::Mouse, gesture, pixel, shift);
        moved.expect("move the pointer");
        self.frame();
    }

    pub fn click(&mut self, path: &[&str]) {
        let pixel = self.panel(path);
        for gesture in [Gesture::Move, Gesture::Down, Gesture::Up] {
            self.pointer(gesture, pixel);
        }
    }

    pub fn shift_click(&mut self, path: &[&str]) {
        let pixel = self.panel(path);
        for gesture in [Gesture::Move, Gesture::Down, Gesture::Up] {
            self.pointer_shift(gesture, pixel, true);
        }
    }

    pub fn right_click(&mut self, path: &[&str]) {
        let pixel = self.panel(path);
        self.pointer(Gesture::Move, pixel);
        self.pointer(
            Gesture::Context(gemdota_engine::api::AllyClick::Move),
            pixel,
        );
    }

    /// Press a key as a person does. The client may turn the order it stands for down.
    pub fn press(&mut self, code: &'static str) -> Result<(), ClientError> {
        let at = self.now();
        let key = HostEvent::Key {
            code,
            modifiers: Modifiers::default(),
            down: true,
            repeat: false,
        };
        let answer = self.client.on_event(at, key);
        self.frame();
        answer.map(drop)
    }

    /// The middle of a panel, by the names of the panels it is in, or by the first of a kind.
    pub fn panel(&self, path: &[&str]) -> [u32; 2] {
        let ui = self.client.active_ui().expect("an interface on screen");
        let id = super::super::hud_heroes::panel(ui, path);
        let bounds = ui.panel(id).expect("panel").geometry.bounds();
        let [x, y, width, height] = ui.viewport().physical(bounds).map(|v| i64::from(v.raw()));
        [(x + width / 2) / 64, (y + height / 2) / 64].map(|v| v.max(0) as u32)
    }

    /// Tell the seat one more tick, in which only `events` happen.
    pub fn tell(
        &mut self,
        record: &mut dotaoss_proto::SideRecord,
        events: impl IntoIterator<Item = EventKind>,
    ) {
        record.tick = dotaoss_proto::Tick::new(record.tick.index() + 1);
        record.view.tick = record.tick;
        record.view.clock.game += 1;
        record.view.clock.day = dotaoss_proto::Ticks::new(record.view.clock.day.count() + 1);
        record.events = events.into_iter().collect();
        self.receive(&ServerMsg::Tick(Box::new(record.clone())));
        self.frame();
    }

    /// Let a message of the server arrive with the next frame.
    pub fn receive(&mut self, message: &ServerMsg) {
        let packet = dotaoss_proto::encode_frame_to_vec(message);
        let due = self.clock.port_mut().nanos + 1;
        self.wire.push_back((due, packet.expect("a server frame")));
    }
}

fn lips(draw: &DrawFrame) -> [bool; 2] {
    let speaks = |actor: &ActorDraw| !actor.face.is_empty();
    let panels = draw.overlay.offscreen.scene_panels.iter();
    let portrait = panels.flat_map(|panel| &panel.actors).any(speaks);
    [draw.actors.iter().any(speaks), portrait]
}
