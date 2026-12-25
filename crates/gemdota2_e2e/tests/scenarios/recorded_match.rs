//! Recordings as the desktop client is started with them: their files load while they play, and all
//! who fight in them are there and move.
use super::{
    attack_projectiles::attack_pack_dir,
    combat_feel::coins::coins_in_the_air,
    deterministic_capture::{five_v_five_pack_dir, native_harness},
    gpu_permit,
    looks::{hold, looks_pack_dir},
    pack_cache::ensure_dual_pack,
    screen::{Screen, at},
};
use dotaoss_proto::{Fixed, StatusFlags, UnitKind, UnitView, Vec2};
use gemdota2_cooker::{inspect_replay, options_from_replay};
use gemdota2_engine::api::{Control, Input, Perspective, Tick};
use gemdota2_feed::Match;
use gemdota2_testkit::{
    Expected,
    capture::{
        cases::five_v_five_replay,
        looks,
        world_actors::{self, WORLD_STAGES},
    },
    expect,
};
use std::{collections::BTreeSet, env, fs, path::PathBuf};

/// Of those with a body in the world, how many are drawn, and how many their animations move.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Bodies {
    there: usize,
    drawn: usize,
    moving: usize,
}

impl Bodies {
    /// Of the units of some kinds.
    fn of(screen: &Screen, is_counted: impl Fn(UnitKind) -> bool) -> Self {
        let shown = screen.presenter.match_snapshot(at(screen.now));
        let frame = shown.frame.as_ref().expect("the recording is on");
        let mut bodies = Self::default();
        for unit in frame.units() {
            let seen = unit.observation();
            let is_away =
                !seen.has_world_body() || seen.statuses.bits & StatusFlags::OUT_OF_GAME != 0;
            if seen.hp <= 0 || is_away || !is_counted(seen.kind) {
                continue;
            }
            let [is_drawn, moves] = screen.presenter.body_of(unit.key());
            bodies.there += 1;
            bodies.drawn += usize::from(is_drawn);
            bodies.moving += usize::from(moves);
        }
        bodies
    }

    fn are_all_moving(self) -> bool {
        self.there > 0 && self.drawn == self.there && self.moving == self.there
    }
}

fn is_hero(kind: UnitKind) -> bool {
    kind == UnitKind::Hero
}

fn is_lane_creep(kind: UnitKind) -> bool {
    matches!(
        kind,
        UnitKind::CreepMelee | UnitKind::CreepRanged | UnitKind::CreepSiege
    )
}

fn play(recording: Vec<u8>, pack: &std::path::Path, size: [u32; 2]) -> Screen {
    let session = Match::recording(recording, at(0), Perspective::Spectator);
    Screen::of(session.expect("open the recording"), pack, size)
}

/// Of the players in the top bar, how many there are and how many show the face of their hero, which
/// is of more colours than an empty box.
fn faces(screen: &Screen) -> [usize; 2] {
    let ui = screen.ui();
    let sides = ["RadiantPlayer", "DirePlayer"].into_iter();
    let places = sides.flat_map(|side| (0..5).map(move |place| format!("{side}{place}")));
    let shown = places.filter_map(|place| {
        let player = ui.resolve(ui.root(), &place).ok()?;
        let image = ui.panel(ui.resolve(player, "HeroImage").ok()?).ok()?;
        let [x, y] = image.geometry.rect.origin.map(|at| at.raw() as usize / 64);
        let [width, height] = image
            .geometry
            .rect
            .size
            .map(|side| side.raw() as usize / 64);
        let is_there = image.geometry.visible && width > 8 && height > 8;
        is_there.then(|| {
            let inside = [x + 4, y + 4, width - 8, height - 8];
            let colours: BTreeSet<_> = screen.colours(inside).into_iter().collect();
            usize::from(colours.len() > 60)
        })
    });
    shown.fold([0; 2], |[all, seen], is_seen| [all + 1, seen + is_seen])
}

/// Plays on until the recording is on the screen, and tells how all of it looks there.
fn first_look(screen: &mut Screen, go_on: fn(&mut Screen)) -> (Bodies, [usize; 2]) {
    /// Longer than all of it takes to load.
    const FRAMES: usize = 1200;
    for _ in 0..FRAMES {
        go_on(screen);
        if screen.presenter.client().is_presenting_match_hud() {
            // The map itself draws its fountains and its pools.
            let of_map = |kind| matches!(kind, UnitKind::Fountain | UnitKind::LotusPool);
            return (Bodies::of(screen, |kind| !of_map(kind)), faces(screen));
        }
    }
    panic!("the recording never shows");
}

/// What a host is called, and how it goes on by a frame.
type Host = (&'static str, fn(&mut Screen));

/// Whoever starts the client with a recording once saw it at once, with ten grey boxes for the heroes
/// of the top bar and a map without a soul, who then came one by one with their arms out.
#[test]
fn a_recording_shows_once_all_who_are_in_it_have_come() {
    const SIZE: [u32; 2] = [1920, 1080];
    let native = native_harness();
    let pack = five_v_five_pack_dir(native);
    let recording = &five_v_five_replay().0;
    let _gpu = gpu_permit();
    let session = |now| {
        let session = Match::recording(recording.clone(), at(now), Perspective::Spectator);
        session.expect("open the recording")
    };
    let hosts: [Host; 2] = [
        ("a quick host", Screen::stream),
        ("a slow host", Screen::starve),
    ];
    for (host, go_on) in hosts {
        let mut started = Screen::of(session(0), pack, SIZE);
        let mut chosen = Screen::with_menu(pack, SIZE);
        let now = chosen.now;
        chosen
            .presenter
            .install_recording_session(at(now), session(now));
        chosen.mount_again();
        for (way, screen) in [
            ("started with", &mut started),
            ("chosen in the menu", &mut chosen),
        ] {
            let (bodies, faces) = first_look(screen, go_on);
            screen.save(&format!("recording_{}", way.replace(' ', "_")));
            hold(
                "everybody is there and moves",
                bodies.are_all_moving(),
                (host, way, bodies),
            );
            hold(
                "all ten faces are in the top bar",
                faces == [10; 2],
                (host, way, faces),
            );
        }
    }
}

/// Models once took all the memory there was, and left none for the poses of a single one: all
/// stood there with their arms out for the rest of the match.
#[test]
fn whoever_there_is_memory_to_draw_also_moves() {
    const SIZE: [u32; 2] = [1920, 1080];
    /// By then all that is asked for has come.
    const FRAMES: usize = 90;
    let native = native_harness();
    let pack = looks_pack_dir(native);
    let _gpu = gpu_permit();
    let whole = {
        let mut screen = play(looks::replay().to_vec(), pack, SIZE);
        for _ in 0..FRAMES {
            screen.settle();
        }
        let heroes = Bodies::of(&screen, is_hero);
        hold(
            "with room for all, all move",
            heroes.are_all_moving(),
            heroes,
        );
        screen.presenter.gpu_resident_bytes()
    };
    // Room for all but some of the models, whichever come last.
    for short_of in [16 << 20, 48 << 20, 96 << 20] {
        let mut screen = play(looks::replay().to_vec(), pack, SIZE);
        screen.presenter.set_gpu_max_bytes(whole - short_of);
        for _ in 0..FRAMES {
            screen.settle();
        }
        let all = Bodies::of(&screen, |_| true);
        let heroes = Bodies::of(&screen, is_hero);
        let missing = short_of >> 20;
        let is_drawn = heroes.drawn > 0 && all.drawn > 0;
        hold("some are drawn", is_drawn, (missing, heroes, all));
        let moves = heroes.moving == heroes.drawn;
        hold("whoever is drawn moves", moves, (missing, heroes));
        let refused = screen.presenter.residency_failures();
        hold("something had no room", refused > 0, (missing, refused));
        for _ in 0..FRAMES / 3 {
            screen.settle();
        }
        let again = screen.presenter.residency_failures() - refused;
        hold(
            "what had no room is not tried again in every frame",
            again == 0,
            (missing, refused, again),
        );
        // The match goes on as if there had always been room.
        screen.presenter.set_gpu_max_bytes(2 * whole);
        for _ in 0..FRAMES {
            screen.settle();
        }
        let heroes = Bodies::of(&screen, is_hero);
        let all_move = heroes.are_all_moving();
        hold("with more room all come", all_move, (missing, heroes));
        let refused_since = screen.presenter.residency_failures() - refused;
        hold("and nothing is refused", refused_since == 0, refused_since);
    }
}

/// Coins fly up from a creep as the recording plays over its fall. Whoever jumps over that sees a
/// creep that has been gone for some time.
#[test]
fn coins_fly_from_a_last_hit_that_is_played_and_from_none_that_is_jumped_over() {
    const SIZE: [u32; 2] = [640, 360];
    const BEFORE: u32 = 20;
    const AFTER: u32 = 6;
    let native = native_harness();
    let pack = looks_pack_dir(native);
    let _gpu = gpu_permit();
    let fell = looks::last_hit_tick();
    let mut screen = play(looks::replay().to_vec(), pack, SIZE);
    let jump = |screen: &mut Screen, tick: u32| {
        let seek = Input::Transport(Control::Seek(Tick::new(tick)));
        let now = at(screen.now);
        screen.presenter.input(now, seek).expect("jump there");
        for _ in 0..4 {
            screen.settle();
        }
    };
    let coins = |screen: &Screen| coins_in_the_air(screen.presenter.client());
    let tick = |screen: &Screen| {
        let shown = screen.presenter.match_snapshot(at(screen.now));
        shown.frame.expect("the recording is on").header().tick
    };
    jump(&mut screen, fell - BEFORE);
    let before = coins(&screen);
    // The coins are in the air for over a second.
    while tick(&screen) < fell + AFTER {
        screen.settle();
    }
    let played = coins(&screen);
    jump(&mut screen, fell - BEFORE);
    let back = coins(&screen);
    jump(&mut screen, fell + AFTER);
    let jumped = coins(&screen);
    expect(
        [before, played, back, jumped],
        Expected::contract("coins only where the fall itself is seen", [0, 1, 0, 0]),
    );
}

/// How many pixels in the middle of the screen change while whoever the camera is on walks or
/// breathes there.
fn stirring(screen: &mut Screen, place: Vec2) -> usize {
    const SIDE: usize = 200;
    let [width, height] = screen.size.map(|side| side as usize);
    let middle = [(width - SIDE) / 2, (height - SIDE) / 2, SIDE, SIDE];
    screen.presenter.focus_point(at(screen.now), place);
    for _ in 0..2 {
        screen.settle();
    }
    let before = screen.colours(middle);
    for _ in 0..12 {
        screen.settle();
    }
    let after = screen.colours(middle);
    let is_changed =
        |(a, b): (&[u8; 3], &[u8; 3])| a.iter().zip(b).any(|(a, b)| a.abs_diff(*b) > 24);
    before
        .iter()
        .zip(&after)
        .filter(|pair| is_changed(*pair))
        .count()
}

/// A recording to watch, and how.
struct Watched {
    recording: Vec<u8>,
    pack: PathBuf,
    size: [u32; 2],
    /// The ticks to look at. None for some all through it.
    moments: Option<BTreeSet<u32>>,
}

impl Watched {
    /// A stage, or the public match that GEMDOTA_BENCH_REPLAY names. That is watched on the largest of
    /// desktops, whose screens take the most memory themselves.
    fn new() -> Self {
        let native = native_harness();
        let Some(path) = env::var_os("GEMDOTA_BENCH_REPLAY").map(PathBuf::from) else {
            let pack = attack_pack_dir(native).clone();
            let moments = WORLD_STAGES.iter().map(|stage| stage.spec(&pack).tick);
            let mut moments: BTreeSet<_> = moments.collect();
            // The recording is over soon after that, and all stand still.
            moments.pop_last();
            return Self {
                recording: world_actors::replay().to_vec(),
                size: [1920, 1080],
                moments: Some(moments),
                pack,
            };
        };
        let summary = inspect_replay(&path).expect("inspect the recording");
        let mut options = options_from_replay(gemdota2_testkit::resolve_dota_dir(), &summary);
        options.include_audio = false;
        options.tier = native.asset_tier();
        Self {
            recording: fs::read(&path).expect("read the recording"),
            pack: ensure_dual_pack(&options),
            size: [3840, 2160],
            moments: None,
        }
    }
}

/// The middle between the two living heroes that are the nearest to each other.
fn where_heroes_meet(screen: &Screen) -> Option<Vec2> {
    let shown = screen.presenter.match_snapshot(at(screen.now));
    let units = shown.frame.as_ref()?.units().map(|unit| unit.observation());
    let is_there = |unit: &&UnitView| {
        let is_away = unit.statuses.bits & StatusFlags::OUT_OF_GAME != 0;
        is_hero(unit.kind) && !unit.is_illusion && unit.hp > 0 && !is_away
    };
    let heroes: Vec<Vec2> = units.filter(is_there).map(|unit| unit.pos).collect();
    let pairs = heroes.iter().enumerate().flat_map(|(at, one)| {
        let others = heroes[at + 1..].iter();
        others.map(|other| [*one, *other])
    });
    let [one, other] = pairs.min_by_key(|[one, other]| (*one - *other).length_squared())?;
    let middle = |a: Fixed, b: Fixed| Fixed {
        raw: a.raw / 2 + b.raw / 2,
    };
    Some(Vec2 {
        x: middle(one.x, other.x),
        y: middle(one.y, other.y),
    })
}

#[test]
fn heroes_and_lane_creeps_move_wherever_a_recording_is_sought_to() {
    let watched = Watched::new();
    let _gpu = gpu_permit();
    let mut screen = play(watched.recording, &watched.pack, watched.size);
    for _ in 0..30 {
        screen.settle();
    }
    let moments = watched.moments.unwrap_or_else(|| {
        let shown = screen.presenter.match_snapshot(at(screen.now));
        let (_, last) = shown.authority.seek.expect("a recording can be sought");
        (1..=8).map(|part| last.index() / 9 * part).collect()
    });
    let refused = screen.presenter.residency_failures();
    let mut creeps_seen = 0;
    for tick in moments {
        let seek = Input::Transport(Control::Seek(Tick::new(tick)));
        screen.presenter.input(at(screen.now), seek).expect("seek");
        for _ in 0..60 {
            screen.settle();
        }
        if let Some(place) = where_heroes_meet(&screen) {
            screen.presenter.focus_point(at(screen.now), place);
            for _ in 0..4 {
                screen.settle();
            }
            screen.save(&format!("recorded_match_{tick}"));
        }
        let heroes = Bodies::of(&screen, is_hero);
        hold("all heroes move", heroes.are_all_moving(), (tick, heroes));
        let creeps = Bodies::of(&screen, is_lane_creep);
        let march = creeps.moving == creeps.there;
        hold("all lane creeps move", march, (tick, creeps));
        let place = {
            let shown = screen.presenter.match_snapshot(at(screen.now));
            let frame = shown.frame.as_ref().expect("the recording is on");
            let mut units = frame.units().map(|unit| unit.observation());
            let creep = units.find(|unit| unit.hp > 0 && is_lane_creep(unit.kind));
            creep.map(|creep| creep.pos)
        };
        if let Some(place) = place {
            let stirred = stirring(&mut screen, place);
            hold("a creep stirs", stirred > 200, (tick, stirred));
            creeps_seen += 1;
        }
        println!("tick {tick}: heroes {heroes:?}, creeps {creeps:?}");
    }
    hold("there are lane creeps", creeps_seen > 0, creeps_seen);
    let later = screen.presenter.residency_failures() - refused;
    hold("whatever comes later has room", later == 0, later);
}
