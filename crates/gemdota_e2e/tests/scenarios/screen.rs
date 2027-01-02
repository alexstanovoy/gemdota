//! A client as a player has it before them, played frame by frame: what is on the screen, the hand on
//! the mouse, and files that take their time to load.
use super::{
    deterministic_capture::{capture_out_dir, native_harness},
    hud_heroes::panel,
    hud_interactions::resolve_panel_center,
};
use dotaoss_proto::{
    GameSpan, HeroId, LobbySlot, PickPhase, PlayerId, Role, SeatKey, ServerMsg, SlotId, Team,
    TickMode,
};
use gemdota_assets::{BucketRole, Cache, Pack, Request};
use gemdota_audio::{DeviceReader, SAMPLE_RATE};
use gemdota_client::{AudioGains, audio::Sounded, overlay_pages::OverlayPageSource};
use gemdota_engine::api::{Action, Clock, Gesture, Input, Instant, Phase};
use gemdota_feed::Match;
use gemdota_particles::bridge::SystemDefinition;
use gemdota_present::{HostEvent, Modifiers, Presenter, capture::EffectSnapshot};
use gemdota_render::Batching;
use gemdota_testkit::{
    Expected, Manual,
    capture::{PlayedPage, decode_png, save_png},
    expect,
};
use gemdota_ui::{Pointer, Ui, draw::Source};
use std::{
    collections::{BTreeSet, VecDeque},
    path::Path,
    sync::Arc,
};

const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8UnormSrgb;
pub(super) const FRAME_NANOS: u64 = 16_666_667;
/// How many frames a file takes to load.
pub(super) const LOADING: usize = 9;

pub(super) fn at(nanos: u64) -> Instant {
    Clock::new(Manual { nanos }).now().expect("manual clock")
}

/// What two speakers have played since somebody last asked, each with the tick on the screen.
struct Ear {
    device: DeviceReader,
    block: Vec<f32>,
    heard: Vec<(u32, Sounded)>,
    peak: f32,
}

fn system_is_whole(system: &SystemDefinition) -> bool {
    system.unsupported == 0
        && system.unbound_renderers == 0
        && system
            .children
            .iter()
            .all(|child| system_is_whole(&child.definition))
}

/// A presenter on a GPU target of its own.
pub(super) struct Screen {
    pub presenter: Presenter,
    pub now: u64,
    pub frame: usize,
    pub size: [u32; 2],
    target: wgpu::Texture,
    cache: Cache,
    pack: Arc<Pack>,
    loading: VecDeque<(usize, Request)>,
    ear: Option<Ear>,
    /// No more files come, as from a disk that has stopped to answer.
    pub is_cut_off: bool,
}

impl Screen {
    pub fn new(pack_dir: &Path, size: [u32; 2]) -> Self {
        Self::of(Match::network(), pack_dir, size)
    }

    /// With something that is already on, such as a recording that the client was started with.
    pub fn of(session: Match, pack_dir: &Path, size: [u32; 2]) -> Self {
        Self::of_with_coordinators(
            session,
            pack_dir,
            size,
            vec![gemdota_present::api::plain_server()],
        )
    }

    /// With custom coordinator connectors registered before the menu boots.
    pub fn of_with_coordinators(
        session: Match,
        pack_dir: &Path,
        size: [u32; 2],
        connectors: Vec<Box<dyn gemdota_coordinator::Connector>>,
    ) -> Self {
        let native = native_harness();
        let cache = Cache::new(pack_dir);
        let pack = Arc::new(cache.open_current().expect("open the pack"));
        let mut presenter = Presenter::with_coordinators(session, at(0), size, connectors);
        presenter
            .attach_render_device(native.render_device(), FORMAT, size, Batching::Indirect)
            .expect("attach a headless GPU");
        presenter
            .mount_pack(at(0), Arc::clone(&pack))
            .expect("mount the pack");
        let target = native.device().create_texture(&wgpu::TextureDescriptor {
            label: Some("screen"),
            size: wgpu::Extent3d {
                width: size[0],
                height: size[1],
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        Self {
            presenter,
            now: 0,
            frame: 0,
            size,
            target,
            cache,
            pack,
            loading: VecDeque::new(),
            ear: None,
            is_cut_off: false,
        }
    }

    /// The menu once it is there and nothing on it moves any more.
    pub fn with_menu(pack_dir: &Path, size: [u32; 2]) -> Self {
        let mut screen = Self::new(pack_dir, size);
        for _ in 0..60 {
            screen.settle();
        }
        screen
    }

    /// The settled menu with custom coordinator connectors registered.
    pub fn with_coordinators(
        pack_dir: &Path,
        size: [u32; 2],
        connectors: Vec<Box<dyn gemdota_coordinator::Connector>>,
    ) -> Self {
        let mut screen = Self::of_with_coordinators(Match::network(), pack_dir, size, connectors);
        for _ in 0..60 {
            screen.settle();
        }
        screen
    }

    /// The courier brings nothing until it is told to.
    pub fn keep_the_courier_waiting(&mut self) {
        let client = self.presenter.client_mut();
        client.set_setting("dota_courier_autodeliver", false);
        self.settle();
    }

    fn present(&mut self) {
        self.now += FRAME_NANOS;
        self.frame += 1;
        let view = self
            .target
            .create_view(&wgpu::TextureViewDescriptor::default());
        let shown = self.presenter.present(at(self.now), &view);
        shown.expect("present a frame");
        self.hear();
    }

    /// Listens from now on, without the music, which alone is louder than most of what is listened
    /// for.
    pub fn listen(&mut self) {
        let client = self.presenter.client_mut();
        let gains = AudioGains {
            music: 0,
            ..client.audio_gains()
        };
        client.set_audio_gains(gains);
        let device = self.presenter.supervisor_mut().attach(SAMPLE_RATE, 2);
        self.ear = Some(Ear {
            device: device.expect("attach a stereo device"),
            block: vec![0.; 2 * SAMPLE_RATE as usize / 60],
            heard: Vec::new(),
            peak: 0.,
        });
        self.forget();
    }

    /// Plays the sound of a frame.
    fn hear(&mut self) {
        let tick = self.tick();
        let Some(ear) = &mut self.ear else {
            return;
        };
        ear.device.fill(&mut ear.block);
        let loudest = ear.block.iter().fold(0., |peak: f32, v| peak.max(v.abs()));
        ear.peak = ear.peak.max(loudest);
        let client = self.presenter.client_mut();
        let heard = client.take_sounded().into_iter();
        ear.heard.extend(heard.map(|sound| (tick, sound)));
    }

    fn ear(&self) -> &Ear {
        self.ear.as_ref().expect("a screen that one listens to")
    }

    /// How often a sound has started since somebody last forgot.
    pub fn heard(&self, event: &str) -> usize {
        let named = |(_, sound): &&(u32, Sounded)| sound.event == event;
        self.ear().heard.iter().filter(named).count()
    }

    /// The match ticks on which a sound started since somebody last forgot.
    pub fn heard_at(&self, event: &str) -> Vec<u32> {
        self.ear()
            .heard
            .iter()
            .filter_map(|(tick, sound)| (sound.event == event).then_some(*tick))
            .collect()
    }

    /// The loudest sample since somebody last forgot, of 1.
    pub fn peak(&self) -> f32 {
        self.ear().peak
    }

    /// Listens afresh from here on.
    pub fn forget(&mut self) {
        let client = self.presenter.client_mut();
        client.take_sounded();
        if let Some(ear) = &mut self.ear {
            ear.heard.clear();
            ear.peak = 0.;
        }
    }

    pub fn tick(&self) -> u32 {
        let seen = self.presenter.match_snapshot(at(self.now));
        seen.frame.map_or(0, |frame| frame.header().tick)
    }

    /// The effects at work whose root has `part` in its name.
    pub fn effects(&self, part: &str) -> Vec<EffectSnapshot> {
        let mut all = self.presenter.effect_snapshots();
        all.retain(|effect| effect.root.contains(part));
        all
    }

    /// How many particles they draw. An effect that lives and draws nothing is not seen.
    pub fn drawn(&self, part: &str) -> u32 {
        let effects = self.effects(part);
        let draws = effects.iter().flat_map(|effect| &effect.draws);
        draws.map(|draw| draw.count).sum()
    }

    /// Like [`Self::drawn`], and zero if any part of a matching live system was refused.
    pub fn drawn_whole(&self, part: &str) -> u32 {
        let mut live = self
            .presenter
            .client()
            .live_effects()
            .filter(|effect| effect.tree.definition.path.contains(part));
        if live.all(|effect| system_is_whole(&effect.tree.definition)) {
            self.drawn(part)
        } else {
            0
        }
    }

    /// A frame before which all that the screen waits for has loaded, and what it wants to have at
    /// hand as well.
    pub fn settle(&mut self) {
        const WAVES: usize = 8;
        for _ in 0..WAVES {
            let (blocking, prefetch) = self.presenter.desired_shard_requests_prioritized();
            if self.is_cut_off || blocking.is_empty() && prefetch.is_empty() {
                break;
            }
            for request in blocking.into_iter().chain(prefetch) {
                self.load(request);
            }
            self.presenter.hydrate_pack(at(self.now));
        }
        self.present();
    }

    fn load(&mut self, request: Request) {
        let loaded = self.cache.load(&self.pack, request).expect("load a file");
        let taken = self.presenter.on_pack_ready(at(self.now), loaded);
        taken.expect("publish a file");
    }

    /// A frame while files load in the background, as a host has them.
    pub fn stream(&mut self) {
        let (blocking, prefetch) = self.presenter.desired_shard_requests_prioritized();
        self.load_late(blocking.into_iter().chain(prefetch));
    }

    /// A frame before which one more of the files that the screen waits for has come. What maps share
    /// comes last, so a map is there before all that it is built with.
    pub fn trickle(&mut self) {
        let (blocking, _) = self.presenter.desired_shard_requests_prioritized();
        let is_shared = |request: &Request| {
            let bucket = &self.pack.buckets()[request.bucket().index()];
            bucket.role == BucketRole::MapCommon
        };
        if let Some(request) = blocking.into_iter().min_by_key(is_shared) {
            self.load(request);
        }
        self.presenter.hydrate_pack(at(self.now));
        self.present();
    }

    /// A frame of a host so slow that it never gets to files before a screen waits for them.
    pub fn starve(&mut self) {
        let (blocking, _) = self.presenter.desired_shard_requests_prioritized();
        self.load_late(blocking);
    }

    fn load_late(&mut self, requests: impl IntoIterator<Item = Request>) {
        for request in requests {
            if !self.loading.iter().any(|(_, known)| *known == request) {
                self.loading.push_back((self.frame + LOADING, request));
            }
        }
        while let Some((_, request)) = self.loading.pop_front_if(|(due, _)| *due <= self.frame) {
            self.load(request);
        }
        self.presenter.hydrate_pack(at(self.now));
        self.present();
    }

    /// Lets go of the files of all pictures of the screens, as a host does that is short of memory.
    pub fn let_go_of_pictures(&mut self) {
        let client = self.presenter.client();
        let buckets: BTreeSet<_> = client
            .overlay_page_entries()
            .iter()
            .filter_map(|entry| match entry {
                OverlayPageSource::Pack(link) => {
                    self.pack.entry_bucket(self.pack.lookup(link.id())?)
                }
                _ => None,
            })
            .collect();
        let now = at(self.now);
        let client = self.presenter.client_mut();
        let evicted = client.evict_buckets(now, buckets.into_iter().collect());
        expect(
            evicted.is_empty(),
            Expected::contract("there are pictures to let go of", false),
        );
    }

    /// Mounts the pack again, as a host does once something else is on.
    pub fn mount_again(&mut self) {
        let mounted = self
            .presenter
            .mount_pack(at(self.now), Arc::clone(&self.pack));
        mounted.expect("mount the pack again");
    }

    /// Whether the screen waits for files.
    pub fn is_waiting(&mut self) -> bool {
        let (blocking, _) = self.presenter.desired_shard_requests_prioritized();
        !blocking.is_empty()
    }

    /// Starts the demo of a hero and waits for it.
    pub fn play_demo(&mut self, hero: HeroId) {
        let launched = self.presenter.launch_demo(at(self.now), hero);
        launched.expect("launch the demo");
        for _ in 0..600 {
            self.settle();
            if self.presenter.phase() == Phase::Playing {
                break;
            }
        }
        expect(
            self.presenter.phase(),
            Expected::contract("the demo starts", Phase::Playing),
        );
        for _ in 0..20 {
            self.settle();
        }
    }

    /// Joins a draft in which nobody has a hero yet.
    pub fn join_draft(&mut self) {
        let join = Input::Connect {
            name: "Player".into(),
            role: Role::Player,
        };
        self.presenter.input(at(self.now), join).expect("join");
        let welcome = ServerMsg::Welcome {
            player_id: PlayerId(1),
            slot: Some(SlotId::of::<0>()),
            tick_rate: 30,
            mode: TickMode::Realtime,
            rejoin: SeatKey([0; 32]),
        };
        let slots = (0..10).map(|slot| LobbySlot {
            slot: SlotId::new(slot).expect("valid slot"),
            team: if slot < 5 { Team::Radiant } else { Team::Dire },
            name: format!("Player{slot}"),
            role: Some(Role::Player),
            hero: None,
            ready: false,
        });
        let lobby = ServerMsg::LobbyState {
            slots: slots.collect(),
            same_heroes: false,
            pick: Box::new(PickPhase::Selecting {
                left: GameSpan::from_millis(60_000),
            }),
            heroes: dotaoss_core::HEROES.iter().map(|hero| hero.id).collect(),
        };
        for message in [welcome, lobby] {
            self.settle();
            let heard = self.presenter.on_server_msg(at(self.now), message);
            heard.expect("a message of the server");
        }
        for _ in 0..60 {
            self.settle();
        }
        expect(
            self.presenter.phase(),
            Expected::contract("the draft is on", Phase::Selecting),
        );
    }

    /// What is on the screen, four sRGB bytes a pixel.
    pub fn picture(&self) -> Vec<u8> {
        let snapshot = pollster::block_on(self.presenter.snapshot(&self.target));
        snapshot.expect("a picture").color
    }

    /// Writes what is on the screen where the pictures of a run are asked for.
    pub fn save(&self, name: &str) {
        self.save_in("single", &format!("hands_{name}"));
    }

    /// Writes what is on the screen under `$GEMDOTA_CAPTURE_OUT/<stage>/<name>.png`, and nowhere
    /// else.
    pub fn save_in(&self, stage: &str, name: &str) {
        let Some(out) = capture_out_dir() else {
            return;
        };
        let file = out.join(stage).join(format!("{name}.png"));
        let [width, height] = self.size;
        save_png(&file, width, height, &self.picture()).expect("write the picture");
    }

    /// The colours of a part of the screen, row by row.
    pub fn colours(&self, [x, y, width, height]: [usize; 4]) -> Vec<[u8; 3]> {
        let picture = self.picture();
        let across = self.size[0] as usize;
        let row = |row: usize| &picture[4 * (row * across + x)..][..4 * width];
        let pixels = (y..y + height).flat_map(|y| row(y).as_chunks::<4>().0);
        pixels.map(|&[r, g, b, _]| [r, g, b]).collect()
    }

    /// The brightness of the pixels of a part of the screen, row by row.
    pub fn brightness(&self, part: [usize; 4]) -> Vec<f32> {
        let colours = self.colours(part).into_iter();
        colours
            .map(|colour| colour.map(f32::from).iter().sum())
            .collect()
    }

    pub fn ui(&self) -> &Ui {
        self.presenter.active_ui().expect("a screen is up")
    }

    pub fn hand(&mut self, gesture: Gesture, pixel: [u32; 2]) {
        self.point(gesture, pixel, false);
    }

    /// A press of the left button while Shift is held.
    pub fn click_with_shift(&mut self, pixel: [u32; 2]) {
        for gesture in [Gesture::Move, Gesture::Down, Gesture::Up] {
            self.point(gesture, pixel, true);
            self.settle();
        }
    }

    fn point(&mut self, gesture: Gesture, pixel: [u32; 2], shift: bool) {
        let event = HostEvent::Pointer {
            source: Pointer::Mouse,
            gesture,
            pixel,
            shift,
        };
        let taken = self.presenter.on_event(at(self.now), event);
        taken.expect("a movement of the hand");
    }

    pub fn key(&mut self, code: &str, modifiers: Modifiers, down: bool) {
        let event = HostEvent::Key {
            code,
            modifiers,
            down,
            repeat: false,
        };
        let taken = self.presenter.on_event(at(self.now), event);
        taken.expect("a key");
    }

    /// Types letters, digits and a few signs into the field that has the focus.
    pub fn write(&mut self, text: &str) {
        for letter in text.chars() {
            let (code, has_shift) = match letter {
                '0'..='9' => (format!("Digit{letter}"), false),
                ' ' => ("Space".to_owned(), false),
                '.' => ("Period".to_owned(), false),
                ':' => ("Semicolon".to_owned(), true),
                '-' => ("Minus".to_owned(), false),
                '_' => ("Minus".to_owned(), true),
                _ => {
                    let key = letter.to_ascii_uppercase();
                    (format!("Key{key}"), letter.is_ascii_uppercase())
                }
            };
            let modifiers = Modifiers {
                shift: has_shift,
                ..Modifiers::default()
            };
            self.key(&code, modifiers, true);
            self.key(&code, modifiers, false);
        }
        self.settle();
    }

    /// Takes so many letters away from the end of the field that has the focus.
    pub fn erase(&mut self, letters: usize) {
        for _ in 0..letters {
            self.key("Backspace", Modifiers::default(), true);
            self.key("Backspace", Modifiers::default(), false);
        }
        self.settle();
    }

    /// Orders something in a match and waits until it is done.
    pub fn act(&mut self, action: Action) {
        self.order(action);
        for _ in 0..12 {
            self.settle();
        }
    }

    pub fn order(&mut self, action: Action) {
        let now = at(self.now);
        let match_now = self.presenter.match_snapshot(now);
        let seen = match_now.frame.as_ref().expect("a match is on").presented();
        let ordered = self.presenter.input(now, Input::Play(seen, action));
        ordered.expect("an order");
    }

    /// Turns the wheel by so many steps, away from the hand when they are positive.
    pub fn wheel(&mut self, steps: i32) {
        let taken = self
            .presenter
            .on_event(at(self.now), HostEvent::Wheel { steps });
        taken.expect("a turn of the wheel");
    }

    pub fn middle_of(&self, path: &[&str]) -> [u32; 2] {
        resolve_panel_center(self.ui(), path)
    }

    /// What one can read on a panel and within it, in the order of its layout.
    pub fn says(&self, path: &[&str]) -> Vec<String> {
        let ui = self.ui();
        let id = panel(ui, path);
        let itself = ui.panel(id).expect("a panel that was found");
        let within = ui.descendants(id).expect("what is in it").iter();
        let shown = std::iter::once(itself).chain(within);
        let shown = shown.filter(|row| row.geometry.visible);
        let texts = shown.filter_map(|row| row.text.as_deref().map(str::trim));
        texts
            .filter(|text| !text.is_empty())
            .map(str::to_owned)
            .collect()
    }

    /// Clicks a panel and waits so many frames.
    pub fn click(&mut self, path: &[&str], frames: usize) {
        for gesture in [Gesture::Move, Gesture::Down, Gesture::Up] {
            let pixel = self.middle_of(path);
            self.hand(gesture, pixel);
            self.settle();
        }
        for _ in 0..frames {
            self.settle();
        }
    }

    /// How many letters on the screen are boxes for want of a font.
    pub fn boxes(&self) -> usize {
        let boxed = |ui: &Ui| {
            let list = ui.draw_list();
            let layers = list.blur_layers().iter().flat_map(|layer| &layer.quads);
            let boxed = list.quads().iter().chain(layers).filter(|quad| {
                matches!(quad.source, Source::Glyph { key, .. } if key.glyph == 0)
                    && quad.tint[3] > 0
            });
            boxed.count()
        };
        let shown = &self.presenter;
        let screens = [shown.base_ui(), shown.active_ui(), shown.fading_ui()];
        screens.into_iter().flatten().map(boxed).sum()
    }
}

/// The colours of any part of what a page in a browser shows, row by row. The picture is written where those
/// of a run are asked for.
pub(super) fn look_at_page(
    page: &mut PlayedPage,
    name: &str,
    [across, _]: [u32; 2],
) -> impl Fn([usize; 4]) -> Vec<[u8; 3]> + use<> {
    let file = page.picture().expect("a picture of the page");
    if let Some(out) = capture_out_dir() {
        let out = out.join("chromium");
        std::fs::create_dir_all(&out).expect("a directory for pictures");
        std::fs::write(out.join(format!("{name}.png")), &file).expect("write the picture");
    }
    let picture = decode_png(&file).expect("a sound picture");
    move |[x, y, width, height]| {
        let row = |y: usize| &picture[4 * (y * across as usize + x)..][..4 * width];
        let pixels = (y..y + height).flat_map(|y| row(y).as_chunks::<4>().0);
        pixels.map(|&[r, g, b, _]| [r, g, b]).collect()
    }
}
