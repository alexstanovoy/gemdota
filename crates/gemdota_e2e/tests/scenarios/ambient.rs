//! What moves on the map by itself as players see it: a match recorded on a real server and drawn
//! from the assets of the map on native Vulkan. Each frame is drawn once more without any of it, so
//! what differs is what it covers and nothing else.
use super::deterministic_capture::{capture_out_dir, native_harness};
use dotaoss_proto::{Cheat, HeroId, Team, Vec2};
use gemdota_assets::{AmbientProp, AssetState, World};
use gemdota_client::{
    ambient::{Ambient, AmbientView},
    view::Frustum,
};
use gemdota_cooker::{inspect_replay, options_from_replay};
use gemdota_draw::AmbientDraw;
use gemdota_engine::api::{Clock, Control, Input, Instant, Perspective, Phase, Tick};
use gemdota_feed::Match;
use gemdota_present::Presenter;
use gemdota_render::Batching;
use gemdota_scratch::Scratch;
use gemdota_testkit::{
    Client, Expected, Manual, Server,
    capture::{render_and_readback, save_png},
    expect,
    stage::{settle, settle_ticks, setup},
};
use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
    sync::OnceLock,
};

const SIZE: [u32; 2] = [1280, 720];
const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8UnormSrgb;
const MID_CENTER: i32 = 9216;
/// A pond with animals around it, far from all of Dire.
const GROVE: [i32; 2] = [4900 + MID_CENTER, -8000 + MID_CENTER];
/// Has in view a frog of the pond that comes out by night, and what does by day north of it.
const NORTH_OF_GROVE: [i32; 2] = [4600 + MID_CENTER, -7250 + MID_CENTER];
/// Fewer levels of a channel than this may be the noise of another draw order.
const NOTICEABLE: u8 = 3;
/// Long enough for every frog to be somewhere else in its clip.
const LATER_TICKS: usize = 60;

/// A match with a hero of Radiant at the grove and nobody of Dire near it.
struct Recording {
    replay: Vec<u8>,
    day: u32,
    later: u32,
    night: u32,
    /// By day, when all see all of the map.
    revealed: u32,
}

fn recording() -> &'static Recording {
    static RECORDING: OnceLock<Recording> = OnceLock::new();
    RECORDING.get_or_init(record)
}

fn record() -> Recording {
    let scratch = Scratch::new("ambient");
    let path = scratch.join("match.drp");
    let [day, later, night, revealed] = play(&path);
    Recording {
        // It is whole once its server is gone.
        replay: fs::read(&path).expect("read the recorded match"),
        day,
        later,
        night,
        revealed,
    }
}

fn play(path: &Path) -> [u32; 4] {
    let server = Server::match_cheats_recording(path.to_path_buf());
    let mut players = server.playing([HeroId::AXE, HeroId::PUDGE]);
    let [radiant, dire] = &mut players;
    setup(radiant, Cheat::StartGame);
    setup(radiant, Cheat::CreepSpawning { on: false });
    let [x, y] = GROVE;
    let at = Vec2::from_ints(x, y);
    setup(radiant, Cheat::Teleport { at });
    setup(radiant, Cheat::TimeOfDay { night: false });
    let day = tick_after(radiant, dire, 10);
    let later = tick_after(radiant, dire, LATER_TICKS);
    setup(radiant, Cheat::TimeOfDay { night: true });
    let night = tick_after(radiant, dire, 10);
    setup(radiant, Cheat::TimeOfDay { night: false });
    setup(radiant, Cheat::AllVision { on: true });
    let revealed = tick_after(radiant, dire, 10);
    tick_after(radiant, dire, 10);
    radiant.act(Input::Leave);
    dire.act(Input::EndTurn);
    radiant.until("match ended", |app| matches!(app.phase(), Phase::Ended(_)));
    [day, later, night, revealed]
}

fn tick_after(radiant: &mut Client, dire: &mut Client, ticks: usize) -> u32 {
    settle(radiant, dire);
    settle_ticks(radiant, dire, ticks);
    radiant.frame().header().tick
}

fn pack() -> &'static PathBuf {
    static PACK: OnceLock<PathBuf> = OnceLock::new();
    PACK.get_or_init(|| {
        let scratch = Scratch::new("ambient_pack");
        let path = scratch.join("match.drp");
        fs::write(&path, &recording().replay).expect("write the match");
        let summary = inspect_replay(&path).expect("inspect the match");
        let mut options = options_from_replay(gemdota_testkit::resolve_dota_dir(), &summary);
        options.tier = native_harness().asset_tier();
        options.include_audio = false;
        super::pack_cache::ensure_dual_pack(&options)
    })
}

/// Somebody who watches the match, paused at the moment they look at.
struct Watcher {
    presenter: Presenter,
    seconds: u64,
}

/// What a frame shows, and which of its pixels what moves by itself covers.
struct Shot {
    draws: Vec<AmbientDraw>,
    pixels: Vec<u8>,
    covered: BTreeSet<[u32; 2]>,
}

impl Watcher {
    fn new() -> Self {
        let native = native_harness();
        let feed = Match::recording(recording().replay.clone(), at(0), Perspective::Spectator);
        let mut presenter = Presenter::new(feed.expect("open the match"), at(0), SIZE);
        native
            .mount_pack_cached(presenter.client_mut(), at(0), pack())
            .expect("mount the pack");
        presenter
            .attach_render_device(native.render_device(), FORMAT, SIZE, Batching::Direct)
            .expect("attach the GPU");
        presenter.hydrate_pack(at(0));
        let mut watcher = Self {
            presenter,
            seconds: 0,
        };
        watcher.tell(Input::Transport(Control::Pause));
        // The first frame of a match goes to its hero, wherever the camera was.
        watcher.render();
        watcher
    }

    fn tell(&mut self, input: Input) {
        self.seconds += 1;
        self.presenter
            .input(at(self.seconds), input)
            .expect("an input of a watcher");
    }

    fn look(&mut self, side: Team, tick: u32, place: [i32; 2]) -> Shot {
        self.tell(Input::Perspective(Perspective::Team(side)));
        self.tell(Input::Transport(Control::Seek(Tick::new(tick))));
        // The fog of a new viewer lifts within a second.
        self.seconds += 2;
        let [x, y] = place;
        let now = at(self.seconds);
        let camera = self.presenter.camera_mut();
        camera.center_on(now, Vec2::from_ints(x, y));
        // The first frame at a place asks for what the next one has.
        self.render();
        let pixels = self.render();
        let shown = self.presenter.last_capture_meta();
        let draws = shown.expect("a frame").ambient.clone();
        let nothing = self.presenter.client().ambient().without(|_| true);
        let bare = self.render_with(nothing);
        Shot {
            covered: differing(&pixels, &bare),
            draws,
            pixels,
        }
    }

    /// How many pixels of the last look only `prop` changes.
    fn covered_by(&mut self, shot: &Shot, prop: u32) -> usize {
        let ambient = self.presenter.client().ambient();
        let rest = ambient.without(|own| own == prop);
        let without = self.render_with(rest);
        differing(&shot.pixels, &without).len()
    }

    /// The last look with `ambient` in the place of what moves by itself.
    fn render_with(&mut self, mut ambient: Ambient) -> Vec<u8> {
        self.presenter.client_mut().swap_ambient(&mut ambient);
        let pixels = self.render();
        self.presenter.client_mut().swap_ambient(&mut ambient);
        pixels
    }

    fn render(&mut self) -> Vec<u8> {
        let native = native_harness();
        let (device, queue) = (native.device(), native.queue());
        let now = at(self.seconds);
        render_and_readback(device, queue, &mut self.presenter, now, SIZE, FORMAT)
            .expect("draw a frame")
    }

    fn world(&self) -> &World {
        let app = self.presenter.session().app();
        let (pack, assets) = (app.pack().unwrap(), app.assets().unwrap());
        let map = app.boot_descriptor().unwrap().map_assets(None, None);
        let world = map.and_then(|map| pack.key(map.world));
        let AssetState::Ready(world) = assets.get(world.expect("a map")) else {
            panic!("the map of the match is not there");
        };
        world
    }

    fn prop(&self, draw: &AmbientDraw) -> &AmbientProp {
        &self.world().ambient[draw.prop as usize]
    }

    /// Those that may be in view at the last look, also where the fog hides them.
    fn all_there_are(&self) -> Vec<AmbientDraw> {
        let shown = self.presenter.last_capture_meta().expect("a frame");
        let client = self.presenter.client();
        let rig = self.presenter.camera();
        let camera = rig.camera(at(self.seconds), SIZE, client.terrain(), None);
        client.ambient().draws(&AmbientView {
            map: dotaoss_core::DOTA_ID,
            game_micros: shown.game_micros,
            is_night: false,
            frustum: &Frustum::of(&camera.expect("a camera")),
            fog: client.fog(),
            bounds: None,
        })
    }

    fn is_in_sight(&self, [x, y, _]: [f32; 3]) -> bool {
        let frame = self.world().map_frame.expect("the frame of the map");
        let fog = self.presenter.client().fog();
        fog.shows(frame.fog_bounds_f32(), [x, y])
    }

    /// Where the bone that most of a body hangs on is on the map.
    fn whereabouts(&self, draw: &AmbientDraw) -> [f32; 3] {
        let model = self.presenter.client().model(draw.kind.model);
        let bones = &model.expect("the model of what is drawn").bones;
        let bone = self.prop(draw).bone;
        let mut at_rest = [0.0; 3];
        let mut next = Some(bone);
        while let Some(joint) = next.map(|joint| &bones[usize::from(joint)]) {
            let scaled = at_rest.map(|axis| axis * joint.scale);
            at_rest = moved(joint.position, turned(joint.rotation, scaled));
            next = joint.parent;
        }
        let posed = draw.pose[usize::from(bone)].0.map(|row| {
            let [x, y, z, off] = row.map(whole);
            x * at_rest[0] + y * at_rest[1] + z * at_rest[2] + off
        });
        let place = draw.instance.from;
        let scaled = posed.map(|axis| axis * place.scale);
        moved(place.origin.map(whole), turned(place.rotation, scaled))
    }
}

fn whole(q16: i32) -> f32 {
    q16 as f32 / 65536.0
}

fn moved([x, y, z]: [f32; 3], [a, b, c]: [f32; 3]) -> [f32; 3] {
    [x + a, y + b, z + c]
}

/// How far one place is from another on the map, whatever their heights.
fn apart([x, y, _]: [f32; 3], [a, b, _]: [f32; 3]) -> f32 {
    (x - a).hypot(y - b)
}

fn turned([x, y, z, w]: [f32; 4], [a, b, c]: [f32; 3]) -> [f32; 3] {
    let t = [y * c - z * b, z * a - x * c, x * b - y * a].map(|part| part * 2.0);
    [
        a + w * t[0] + y * t[2] - z * t[1],
        b + w * t[1] + z * t[0] - x * t[2],
        c + w * t[2] + x * t[1] - y * t[0],
    ]
}

fn at(seconds: u64) -> Instant {
    let nanos = seconds * 1_000_000_000;
    Clock::new(Manual { nanos }).now().expect("a manual clock")
}

/// The pixels that are not the same in both pictures.
fn differing(one: &[u8], other: &[u8]) -> BTreeSet<[u32; 2]> {
    let pairs = one.as_chunks::<4>().0.iter().zip(other.as_chunks::<4>().0);
    let differ = (0_u32..).zip(pairs).filter(|(_, (one, other))| {
        let channels = one.iter().zip(other.iter());
        channels.map(|(one, other)| one.abs_diff(*other)).max() > Some(NOTICEABLE)
    });
    differ
        .map(|(index, _)| [index % SIZE[0], index / SIZE[0]])
        .collect()
}

fn keep(name: &str, shot: &Shot) {
    if let Some(dir) = capture_out_dir() {
        save_png(&dir.join(name), SIZE[0], SIZE[1], &shot.pixels).expect("save a picture");
    }
}

fn numbers(shot: &Shot) -> BTreeSet<u32> {
    shot.draws.iter().map(|draw| draw.prop).collect()
}

#[test]
fn what_lives_at_a_pond_moves_and_is_the_same_again_after_a_seek_back() {
    let _gpu = super::gpu_permit();
    let mut watcher = Watcher::new();
    let Recording { day, later, .. } = *recording();
    let first = watcher.look(Team::Radiant, day, GROVE);
    let then = watcher.look(Team::Radiant, later, GROVE);
    let again = watcher.look(Team::Radiant, day, GROVE);
    keep("grove_day.png", &first);
    keep("grove_day_2s_later.png", &then);

    let left = first.covered.difference(&then.covered).count();
    let shared: BTreeSet<_> = numbers(&first)
        .intersection(&numbers(&then))
        .copied()
        .collect();
    let pose = |shot: &Shot, prop| {
        let mut draws = shot.draws.iter();
        draws.find(|draw| draw.prop == prop).unwrap().pose.clone()
    };
    let moved = shared
        .iter()
        .filter(|&&prop| pose(&first, prop) != pose(&then, prop));
    // A frog may sit still for as long.
    let moved = moved.count();
    println!(
        "{moved} of {} move, {left} of {} pixels are left",
        shared.len(),
        first.covered.len()
    );
    expect(
        moved * 2 > shared.len(),
        Expected::owner("most of what lives at the pond is never still", true),
    );
    expect(
        left > 100,
        Expected::owner("two seconds later it is seen elsewhere", true),
    );
    expect(
        first.draws == again.draws,
        Expected::contract("a moment of a match has the poses it had before", true),
    );
    expect(
        first.covered == again.covered,
        Expected::contract("a moment of a match looks as it did before", true),
    );
}

#[test]
fn a_pond_has_some_animals_by_day_and_others_by_night() {
    let _gpu = super::gpu_permit();
    let mut watcher = Watcher::new();
    let Recording { day, night, .. } = *recording();
    let (always, day_only, night_only) = ((true, true), (true, false), (false, true));
    for (tick, own, name) in [
        (day, day_only, "north_of_grove_day.png"),
        (night, night_only, "north_of_grove_night.png"),
    ] {
        let shot = watcher.look(Team::Radiant, tick, NORTH_OF_GROVE);
        keep(name, &shot);
        let hours = shot.draws.iter().map(|draw| {
            let prop = watcher.prop(draw);
            (draw.prop, (prop.by_day, prop.by_night))
        });
        let hours: Vec<_> = hours.collect();
        let mut others = hours.clone();
        others.retain(|&(_, of)| of != always && of != own);
        expect(
            others,
            Expected::contract("showatday and showatnight say when it shows", Vec::new()),
        );
        let of_the_hour = hours.iter().filter(|&&(_, of)| of == own);
        let covered = of_the_hour.map(|&(prop, _)| (prop, watcher.covered_by(&shot, prop)));
        let covered: Vec<_> = covered.collect();
        println!("only then: {covered:?}");
        let most = covered.iter().map(|&(_, pixels)| pixels).max();
        expect(
            most > Some(100),
            Expected::contract("an animal of the hour is seen", true),
        );
    }
}

#[test]
fn a_fish_thousands_of_units_from_its_place_shows_where_it_swims() {
    /// Much further than a player sees at once.
    const FAR: f32 = 5_000.0;
    let _gpu = super::gpu_permit();
    let mut watcher = Watcher::new();
    let day = recording().revealed;
    let from_afar = watcher.look(Team::Radiant, day, GROVE);
    let places = from_afar.draws.iter().map(|draw| {
        let place = watcher.whereabouts(draw);
        let off = apart(place, draw.instance.from.origin.map(whole));
        (draw.prop, off, place)
    });
    let far: Vec<_> = places.filter(|&(_, off, _)| off > FAR).collect();

    let mut most = 0;
    for (prop, off, [x, y, z]) in far {
        let there = watcher.look(Team::Radiant, day, [x as i32, y as i32]);
        expect(
            numbers(&there).contains(&prop),
            Expected::contract("it is drawn wherever its clip takes it", true),
        );
        // Some are behind a rock or below the sand of the river.
        let covered = watcher.covered_by(&there, prop);
        println!("{prop} is {off:.0} off at {x:.0} {y:.0} {z:.0} and covers {covered} pixels");
        if covered > most {
            most = covered;
            keep("fish_far_from_its_place.png", &there);
        }
    }
    expect(
        most > 50,
        Expected::contract("a fish is seen where its clip took it", true),
    );
}

#[test]
fn an_animal_shows_by_where_it_is_and_not_by_where_it_was_put() {
    let _gpu = super::gpu_permit();
    let mut watcher = Watcher::new();
    let later = recording().later;
    let (mut out_of_the_fog, mut into_it) = (0, 0);
    for side in [Team::Radiant, Team::Dire] {
        let shot = watcher.look(side, later, GROVE);
        let shown = numbers(&shot);
        let there = watcher.all_there_are();
        let animals = there.iter().filter(|draw| !watcher.prop(draw).in_fog);
        for draw in animals {
            let put = draw.instance.from.origin.map(whole);
            let is_at = watcher.whereabouts(draw);
            let [was_seen, is_seen] = [put, is_at].map(|place| watcher.is_in_sight(place));
            expect(
                shown.contains(&draw.prop),
                Expected::owner(
                    "an animal shows if whoever watches sees where it is",
                    is_seen,
                ),
            );
            out_of_the_fog += usize::from(!was_seen && is_seen);
            into_it += usize::from(was_seen && !is_seen);
        }
    }
    println!("{out_of_the_fog} have come out of the fog, {into_it} have gone into it");
    expect(
        out_of_the_fog > 0 && into_it > 0,
        Expected::owner("some have come out of the fog and some gone into it", true),
    );
}

#[test]
fn the_fog_of_a_side_hides_animals_and_leaves_plants() {
    /// Past the edges of the picture. Some fish that begin here are long in the sight of Dire.
    const AROUND: f32 = 2_500.0;
    let _gpu = super::gpu_permit();
    let mut watcher = Watcher::new();
    let day = recording().day;
    let seen = watcher.look(Team::Radiant, day, GROVE);
    let fogged = watcher.look(Team::Dire, day, GROVE);
    keep("grove_in_fog.png", &fogged);

    let [x, y] = GROVE.map(|axis| axis as f32);
    let of_kind = |shot: &Shot, in_fog| {
        let draws = shot.draws.iter();
        let here = draws.filter(|draw| apart(watcher.whereabouts(draw), [x, y, 0.0]) < AROUND);
        let own = here.filter(|draw| watcher.prop(draw).in_fog == in_fog);
        let own: BTreeSet<_> = own.map(|draw| draw.prop).collect();
        own
    };
    println!(
        "{} pixels in sight, {} in the fog",
        seen.covered.len(),
        fogged.covered.len()
    );
    let (animals, plants) = (of_kind(&seen, false), of_kind(&seen, true));
    expect(
        animals.is_empty() || plants.is_empty(),
        Expected::owner("the pond has both animals and plants", false),
    );
    expect(
        of_kind(&fogged, false),
        Expected::owner("no animal shows in the fog", BTreeSet::new()),
    );
    expect(
        of_kind(&fogged, true),
        Expected::owner("plants show in the fog as the scenery does", plants),
    );
    expect(
        fogged.covered.is_empty(),
        Expected::owner("plants in the fog are drawn", false),
    );
}
