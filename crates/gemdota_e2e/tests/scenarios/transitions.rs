//! What turns little by little in the game does so here: the fog as night falls and day breaks,
//! whoever walks in a recording with only some of the ticks, and what is behind a portrait. Drawn
//! from the assets of build 7029 on native Vulkan and in headless Chromium WebGPU.
use super::deterministic_capture::{capture_out_dir, native_harness};
use dotaoss_proto::{SlotId, Team};
use gemdota_cooker::{inspect_replay, options_from_replay};
use gemdota_draw::DrawFrame;
use gemdota_engine::api::{Clock, Control, Input, Instant, Perspective, Tick};
use gemdota_feed::Match;
use gemdota_present::Presenter;
use gemdota_scratch::Scratch;
use gemdota_testkit::{
    Expected, Manual,
    capture::{
        CaptureBackend, FrameCapture, FrameSpec, NativeHarness, ParityPolicy, WebHarness,
        compare_captures, save_comparison_artifacts, save_json, save_png,
        transitions::{self, Moment, PARTS, Portrayed},
    },
    expect,
};
use std::{path::Path, sync::OnceLock};

/// Parts of a tick in the quarter of a second a cell takes to go dark or to light up.
const FADE: i32 = 15 * PARTS as i32 / 2;
/// Long after that.
const SETTLED: i32 = 2 * FADE;
const TICK: i32 = PARTS as i32;

/// The names of the pictures, and what each is of.
const MOMENTS: [(&str, Moment); 24] = [
    ("fog_by_day", Moment::Dusk(-TICK)),
    ("fog_dusk_0", Moment::Dusk(0)),
    ("fog_dusk_1", Moment::Dusk(FADE / 4)),
    ("fog_dusk_2", Moment::Dusk(FADE / 2)),
    ("fog_dusk_3", Moment::Dusk(FADE * 3 / 4)),
    ("fog_dusk_4", Moment::Dusk(FADE)),
    ("fog_by_night", Moment::Dusk(SETTLED)),
    ("fog_dusk_sought_out", Moment::DuskSoughtOut(FADE / 2)),
    ("fog_dawn_0", Moment::Dawn(0)),
    ("fog_dawn_1", Moment::Dawn(FADE / 4)),
    ("fog_dawn_2", Moment::Dawn(FADE / 2)),
    ("fog_dawn_3", Moment::Dawn(FADE * 3 / 4)),
    ("fog_dawn_4", Moment::Dawn(SETTLED)),
    ("walk_0", Moment::Walk(0)),
    ("walk_1", Moment::Walk(TICK / 2)),
    ("walk_2", Moment::Walk(TICK)),
    ("walk_3", Moment::Walk(TICK * 3 / 2)),
    ("walk_4", Moment::Walk(TICK * 2)),
    ("walk_followed_0", Moment::WalkFollowed(0)),
    ("walk_followed_2", Moment::WalkFollowed(TICK)),
    ("put_0", Moment::Put(0)),
    ("put_1", Moment::Put(TICK)),
    ("put_2", Moment::Put(TICK * 3 / 2)),
    ("put_3", Moment::Put(TICK * 2)),
];

/// The portraits, and how many microseconds of the game's clock had passed in its pictures of the
/// same name since both textures behind them last lay as at first.
const PORTRAITS: [(&str, Portrayed, u32); 4] = [
    ("backdrop_enigma", Portrayed::Enigma, 15_820_000),
    ("backdrop_enigma_later", Portrayed::Enigma, 17_240_000),
    ("backdrop_bane", Portrayed::Bane, 10_040_000),
    ("backdrop_puck", Portrayed::Puck, 8_050_000),
];

fn names() -> impl Iterator<Item = &'static str> {
    let moments = MOMENTS.iter().map(|&(name, _)| name);
    moments.chain(PORTRAITS.iter().map(|&(name, ..)| name))
}

fn pack_dir(native: &NativeHarness) -> &'static Path {
    static PACK: OnceLock<std::path::PathBuf> = OnceLock::new();
    PACK.get_or_init(|| {
        let scratch = Scratch::new("transitions_inspect");
        let path = scratch.join("match.drp");
        std::fs::write(&path, transitions::replay()).expect("write the recording");
        let summary = inspect_replay(&path).expect("inspect the recording");
        let mut options = options_from_replay(gemdota_testkit::resolve_dota_dir(), &summary);
        options.tier = native.asset_tier();
        options.skip_mips = 0;
        options.include_all_units = false;
        super::pack_cache::ensure_dual_pack(&options)
    })
}

fn specs(native: &NativeHarness) -> Vec<FrameSpec> {
    let pack = pack_dir(native);
    let moments = MOMENTS.iter().map(|(name, moment)| moment.spec(name, pack));
    let portraits = PORTRAITS.iter();
    let portraits = portraits.map(|(name, who, micros)| who.spec(name, *micros, pack));
    moments.chain(portraits).collect()
}

/// All frames on native Vulkan, drawn once for every test that looks at them.
fn frames() -> &'static [FrameCapture] {
    static FRAMES: OnceLock<Vec<FrameCapture>> = OnceLock::new();
    FRAMES.get_or_init(|| {
        let native = native_harness();
        let specs = specs(native);
        let _gpu = super::gpu_permit();
        native.capture_batch(&specs).expect("draw the transitions")
    })
}

fn frame(name: &str) -> &'static FrameCapture {
    let mut named = names().zip(frames()).filter(|(known, _)| *known == name);
    named.next().expect("a known picture").1
}

fn pixel(frame: &FrameCapture, [x, y]: [usize; 2]) -> [u8; 3] {
    let at = 4 * (y * frame.meta.viewport[0] as usize + x);
    [0, 1, 2].map(|channel| frame.rgba8[at + channel])
}

fn brightness(frame: &FrameCapture, at: [usize; 2]) -> i32 {
    let [r, g, b] = pixel(frame, at).map(i32::from);
    (30 * r + 59 * g + 11 * b) / 100
}

/// How bright the world is on each square of 32 pixels that is clear of the panels of the HUD, by every
/// fourth pixel of it. The waves of the river even out over one so large.
fn squares(frame: &FrameCapture) -> impl Iterator<Item = i32> + '_ {
    const SIDE: usize = 32;
    let across = |from| (from..from + SIDE).step_by(4);
    let corners = (120..760).step_by(SIDE);
    let corners = corners.flat_map(|y| (20..1876).step_by(SIDE).map(move |x| [x, y]));
    corners.map(move |[left, top]| {
        let pixels = across(top).flat_map(|y| across(left).map(move |x| [x, y]));
        pixels.map(|at| brightness(frame, at)).sum()
    })
}

/// How lit the ground still is that is `lit` in one picture and `dark` in another, in hundredths.
fn lit_share(name: &str, lit: &str, dark: &str) -> i32 {
    /// What lies in the fog is at least this much darker, on each of the pixels of a square.
    const VEIL: i32 = 12 * 64;
    let [now, lit, dark] = [name, lit, dark].map(|name| squares(frame(name)));
    let (mut above, mut whole) = (0, 0);
    for ((now, lit), dark) in now.zip(lit).zip(dark) {
        if lit - dark > VEIL {
            above += now - dark;
            whole += lit - dark;
        }
    }
    if whole < 100_000 {
        panic!("night leaves only {whole} of the picture in the fog");
    }
    // Whole hundredths, the nearest.
    (100 * above + whole / 2).div_euclid(whole)
}

/// How much of it the river alone, which flows on, makes look lit.
const RIVER_FLOWS: i32 = 1;

/// Whether each is less than the one before by some, but not by nearly everything.
fn goes_down_in_steps(shares: &[i32]) -> bool {
    shares
        .windows(2)
        .all(|pair| (8..=60).contains(&(pair[0] - pair[1])))
}

#[test]
fn the_fog_closes_in_over_a_quarter_of_a_second_as_night_falls() {
    let share = |name| lit_share(name, "fog_dusk_0", "fog_by_night");
    let shares = [
        "fog_dusk_0",
        "fog_dusk_1",
        "fog_dusk_2",
        "fog_dusk_3",
        "fog_dusk_4",
    ]
    .map(share);
    println!("lit as night falls: {shares:?}");
    expect(
        (
            goes_down_in_steps(&shares),
            shares[0],
            shares[4] <= RIVER_FLOWS,
        ),
        Expected::contract(
            "build 7029: fow_degree_fade_out_rate1 and 2 are 4, so what is out of sight goes dark \
             over 0.25 seconds and not at once",
            (true, 100, true),
        ),
    );
}

#[test]
fn the_fog_lifts_over_a_quarter_of_a_second_as_day_breaks() {
    let share = |name| 100 - lit_share(name, "fog_dawn_4", "fog_dawn_0");
    let shares = [
        "fog_dawn_0",
        "fog_dawn_1",
        "fog_dawn_2",
        "fog_dawn_3",
        "fog_dawn_4",
    ]
    .map(share);
    println!("dark as day breaks: {shares:?}");
    expect(
        (goes_down_in_steps(&shares), shares[0], shares[4]),
        Expected::contract(
            "build 7029: fow_degree_fade_in_rate1 and 2 are 4, so what comes in sight lights up \
             over 0.25 seconds and not at once",
            (true, 100, 0),
        ),
    );
}

#[test]
fn a_match_sought_out_as_the_fog_turns_shows_it_as_it_will_be() {
    let share = |name| lit_share(name, "fog_dusk_0", "fog_by_night");
    let [played, sought_out] = ["fog_dusk_2", "fog_dusk_sought_out"].map(share);
    expect(
        (played > 20, sought_out <= RIVER_FLOWS),
        Expected::contract(
            "both are of the same instant, and whoever jumps to it has not seen what was lit before",
            (true, true),
        ),
    );
}

fn at(nanos: u64) -> Instant {
    Clock::new(Manual { nanos }).now().expect("manual clock")
}

/// Somebody who watches a recording through the eyes of Radiant.
struct Watcher {
    presenter: Presenter,
    nanos: u64,
}

impl Watcher {
    fn of(spec: &FrameSpec) -> Self {
        let native = native_harness();
        let replay = spec.replay_bytes.clone().expect("a recorded match");
        let session = Match::recording(replay, at(0), Perspective::Team(Team::Radiant));
        let mut presenter = Presenter::new(session.expect("open it"), at(0), [640, 360]);
        native
            .mount_pack_cached(presenter.client_mut(), at(0), &spec.pack_dir)
            .expect("mount the pack");
        let nanos = 0;
        Self { presenter, nanos }
    }

    fn send(&mut self, control: Input) {
        self.presenter
            .input(at(self.nanos), control)
            .expect("steer the recording");
    }

    fn seek(&mut self, tick: u32) -> Vec<u8> {
        self.send(Input::Transport(Control::Seek(Tick::new(tick))));
        self.fog()
    }

    fn look(&mut self) -> DrawFrame {
        let now = at(self.nanos);
        let prepared = self.presenter.client_mut().prepare_frame(now);
        prepared.expect("prepare a frame").expect("a frame").draw
    }

    fn fog(&mut self) -> Vec<u8> {
        self.look().fog_visibility
    }

    /// Plays on for some parts of a tick in as many frames.
    fn play(&mut self, parts: u64, frames: u64) -> Vec<u8> {
        let begun = self.nanos;
        for frame in 1..=frames {
            let parts = parts * 1_000_000_000 * frame;
            self.nanos = begun + (parts / (frames * u64::from(PARTS) * 30));
            self.fog();
        }
        self.fog()
    }
}

/// Of the cells of the fog that night changes, how many are as they were by day, how many on their way
/// and how many as they are by night. Those along the edge of what is seen are never all light or all
/// dark.
fn turning(fog: &[u8], [by_day, by_night]: [&[u8]; 2]) -> [usize; 3] {
    let cells = fog.iter().zip(by_day.iter().zip(by_night));
    let changing = cells.filter(|(_, (day, night))| day != night);
    changing.fold([0; 3], |[day, between, night], (now, ends)| {
        let [is_day, is_night] = [now == ends.0, now == ends.1];
        [
            day + usize::from(is_day),
            between + usize::from(!is_day && !is_night),
            night + usize::from(is_night),
        ]
    })
}

#[test]
fn the_fog_turns_the_same_way_again_after_a_jump_back_and_at_any_frame_rate() {
    let spec = Moment::Dusk(0).spec("fog_turns", pack_dir(native_harness()));
    let before = spec.tick - 2;
    let halfway = 2 * u64::from(PARTS) + FADE as u64 / 2;
    let mut watcher = Watcher::of(&spec);
    let by_day = watcher.seek(before);
    let first = watcher.play(halfway, 12);
    let by_night = watcher.play(2 * FADE as u64, 12);
    let taken_back = watcher.seek(before);
    let again = watcher.play(halfway, 12);
    watcher.seek(before);
    let at_a_high_rate = watcher.play(halfway, 90);
    watcher.send(Input::Transport(Control::Pause));
    let paused = watcher.fog();
    watcher.nanos += 1_000_000_000;
    let paused_for_a_second = watcher.fog();
    watcher.send(Input::Perspective(Perspective::Team(Team::Dire)));
    let of_the_others = watcher.fog();
    let mut newcomer = Watcher::of(&spec);
    newcomer.send(Input::Perspective(Perspective::Team(Team::Dire)));
    newcomer.seek(spec.tick + 3);
    let of_the_others_alone = newcomer.fog();

    let [day, between, night] = turning(&first, [&by_day, &by_night]);
    println!("halfway {day} cells are as by day, {between} on their way, {night} as by night");
    expect(
        [
            between > 4 * (day + night),
            taken_back == by_day,
            again == first,
            at_a_high_rate == first,
            paused_for_a_second == paused,
            of_the_others == of_the_others_alone,
        ],
        Expected::contract(
            "the fog follows the clock of the match, and a jump or other eyes leave nothing of what \
             was seen before",
            [true; 6],
        ),
    );
}

/// How far a camera that stays with a walking hero goes in each quarter of the way from one
/// recorded tick to the next, in 65536ths of a unit, if only every `stride`-th tick is recorded.
fn quarters_followed(stride: u32) -> [i32; 4] {
    let mut spec = Moment::Walk(0).spec("follow", pack_dir(native_harness()));
    let start = spec.tick;
    let replay = transitions::leave_out(transitions::replay(), |tick| {
        tick.abs_diff(start) % stride != 0
    });
    spec.replay_bytes = Some(replay);
    let mut watcher = Watcher::of(&spec);
    watcher.seek(start);
    watcher.send(Input::Focus(Some(SlotId::of::<0>())));
    let now = at(watcher.nanos);
    watcher.presenter.camera_mut().set_follow(now, true, None);
    let mut last = watcher.look().view.eye[0];
    [0; 4].map(|_| {
        watcher.play(u64::from(stride * PARTS) / 4, 1);
        let from = std::mem::replace(&mut last, watcher.look().view.eye[0]);
        last - from
    })
}

#[test]
fn a_camera_that_follows_a_hero_goes_on_between_the_ticks_a_recording_has() {
    /// 260 to 290 units a second in 30 ticks.
    const PACE: std::ops::Range<i32> = 8 << 16..10 << 16;
    let strides = [1, 2, 3, 8];
    let followed = strides.map(quarters_followed);
    println!("a camera goes on by, in 65536ths of a unit: {followed:?}");
    let goes_evenly = |(steps, stride): ([i32; 4], i32)| {
        let is_even = steps
            .iter()
            .all(|step| (step - steps[0]).abs() <= steps[0] / 1000);
        (
            is_even,
            PACE.contains(&(steps.iter().sum::<i32>() / stride)),
        )
    };
    let mut ways = followed
        .into_iter()
        .zip(strides.map(|stride| stride as i32));
    expect(
        strides.map(|_| ways.next().map(goes_evenly)),
        Expected::contract(
            "a hero walks at the same even pace however few ticks are recorded, and the camera \
             with it",
            [Some((true, true)); 4],
        ),
    );
}

/// The middle of what stands where nobody does in `put_3`, in hundredths of a pixel from the left.
fn walker(name: &str) -> i64 {
    const APART: u32 = 90;
    let [now, empty] = [name, "put_3"].map(frame);
    let rows = 430..600;
    let pixels = rows.flat_map(|y| (840..1300).map(move |x| [x, y]));
    let is_body = |at: &[usize; 2]| {
        let [now, empty] = [now, empty].map(|frame| pixel(frame, *at));
        let apart = now.iter().zip(empty).map(|(a, b)| u32::from(a.abs_diff(b)));
        apart.sum::<u32>() > APART
    };
    let columns: Vec<_> = pixels.filter(is_body).map(|[x, _]| x as i64).collect();
    if columns.len() < 500 {
        panic!("a hero of {} pixels", columns.len());
    }
    100 * columns.iter().sum::<i64>() / columns.len() as i64
}

#[test]
fn a_hero_walks_on_between_the_ticks_a_recording_has() {
    let places = ["walk_0", "walk_1", "walk_2", "walk_3", "walk_4"].map(walker);
    println!("the walker is at, in hundredths of a pixel: {places:?}");
    let whole = places[4] - places[0];
    let off = [1, 2, 3].map(|quarter| {
        let expected = places[0] + whole * quarter as i64 / 4;
        (places[quarter] - expected).abs()
    });
    expect(
        (whole > 800, off.iter().all(|&off| off <= 150)),
        Expected::contract(
            "every other tick is recorded, and a quarter, half and three quarters of the way to the \
             next one a hero is drawn as far along, to a pixel and a half",
            (true, true),
        ),
    );
}

/// Where the bar over the only hero of Radiant is drawn, in 64ths of a pixel, and whether it is there.
fn bar(name: &str) -> ([i32; 2], bool) {
    let frame = frame(name);
    let mut plates = frame.ui.world_plates.iter();
    let plate = plates.find(|plate| plate.class.contains("Ally") || plate.class.contains("Self"));
    let [x, y, width, height] = plate.expect("the bar of the hero").hp_bar_q6;
    let middle = [x + width / 4, y + height / 2].map(|at| (at >> 6) as usize);
    let [r, g, b] = pixel(frame, middle);
    (
        [x, y],
        g > 90 && g > r.saturating_add(40) && g > b.saturating_add(40),
    )
}

#[test]
fn a_hero_put_somewhere_else_between_two_recorded_ticks_does_not_slide_there() {
    let [first, second, third, last] = ["put_0", "put_1", "put_2", "put_3"].map(bar);
    let gone = [0, 1]
        .map(|axis| (last.0[axis] - first.0[axis]).abs())
        .iter()
        .sum::<i32>()
        >> 6;
    expect(
        (
            second == first,
            third == first,
            first.1 && last.1,
            gone > 100,
        ),
        Expected::contract(
            "whoever is put somewhere else in an instant is at the one place or the other, though \
             the recording left out the tick it happened on",
            (true, true, true, true),
        ),
    );
}

#[test]
fn a_camera_put_over_a_walking_hero_finds_it_between_the_ticks_a_recording_has() {
    let [first, second] = ["walk_followed_0", "walk_followed_2"];
    let along = i64::from(frame(second).camera.eye_q16[0] - frame(first).camera.eye_q16[0]) >> 16;
    let [first, second] = [first, second].map(|name| bar(name).0[0] >> 6);
    expect(
        ((8..=12).contains(&along), (first - second).abs() <= 1),
        Expected::contract(
            "half of the 20 units it walks, with the hero in the middle",
            (true, true),
        ),
    );
}

/// The upper left corner of the portrait on the HUD, which is wider for some heroes than for others.
fn portrait_corner(frame: &FrameCapture) -> [usize; 2] {
    let mut panels = frame.ui.panels.iter();
    let portrait = panels.find(|panel| panel.kind == "DOTAPortrait" && panel.visible);
    let [x, y, ..] = portrait.expect("a portrait on the HUD").clip_q6;
    [x, y].map(|at| (at >> 6) as usize)
}

/// Pixels of the pictures of build 7029 that show what is behind a portrait and nothing in front,
/// from its upper left corner. The first texture alone would be at least 66 bright at all of them.
const BACKDROPS: [(&str, [usize; 2], [u8; 3]); 16] = [
    ("backdrop_enigma", [78, 8], [35, 8, 37]),
    ("backdrop_enigma", [1, 2], [21, 4, 23]),
    ("backdrop_enigma", [9, 49], [4, 1, 4]),
    ("backdrop_enigma", [4, 52], [11, 3, 11]),
    ("backdrop_enigma_later", [13, 47], [86, 40, 92]),
    ("backdrop_enigma_later", [79, 4], [28, 6, 25]),
    ("backdrop_enigma_later", [1, 21], [22, 5, 22]),
    ("backdrop_bane", [1, 12], [25, 1, 27]),
    ("backdrop_bane", [81, 19], [19, 2, 26]),
    ("backdrop_bane", [9, 6], [17, 0, 21]),
    ("backdrop_puck", [7, 36], [18, 21, 58]),
    ("backdrop_puck", [69, 9], [13, 21, 44]),
    ("backdrop_puck", [19, 9], [6, 11, 32]),
    ("backdrop_puck", [1, 89], [16, 9, 42]),
    ("backdrop_puck", [15, 129], [4, 3, 5]),
    ("backdrop_puck", [124, 121], [2, 2, 5]),
];

#[test]
fn a_portrait_stands_before_both_textures_the_game_puts_behind_it() {
    /// A pixel of the game is up to nine levels off its neighbours.
    const TOLERANCE: u8 = 8;
    let far = BACKDROPS.iter().filter_map(|&(name, at, game)| {
        let [left, top] = portrait_corner(frame(name));
        let drawn = pixel(frame(name), [left + at[0], top + at[1]]);
        let is_near = drawn
            .iter()
            .zip(game)
            .all(|(a, b)| a.abs_diff(b) <= TOLERANCE);
        (!is_near).then_some((name, at, drawn, game))
    });
    expect(
        far.collect::<Vec<_>>(),
        Expected::contract(
            "build 7029 while it runs: ui_twotexture.vfx multiplies both textures and the tint in \
             linear light, and the second one goes on by g_vTexCoord2Offset, frac(float2(0.2, 0.85) \
             * time())",
            Vec::new(),
        ),
    );
}

/// Saves every frame, for whoever wants to look at them beside those of the game.
#[test]
fn every_transition_can_be_looked_at() {
    let Some(out) = capture_out_dir() else {
        return;
    };
    let out = out.join("transitions");
    std::fs::create_dir_all(&out).expect("make a directory");
    for (name, frame) in names().zip(frames()) {
        let path = out.join(name).with_extension("png");
        let [width, height] = [frame.meta.viewport[0], frame.meta.viewport[1]];
        save_png(&path, width, height, &frame.rgba8).expect("write a frame");
        save_json(&path.with_extension("json"), frame).expect("write what is known of a frame");
    }
}

/// These start a browser. Gates find them by the name of this module.
mod chromium {
    use super::*;

    #[test]
    fn transitions_look_alike_on_native_vulkan_and_chromium_webgpu() {
        let specs = specs(native_harness());
        let frames = frames();
        let out = capture_out_dir();
        let _gpu = super::super::gpu_permit();
        let web = WebHarness::discover().expect("Chromium WebGPU harness");
        let web = web.capture_batch(&specs).expect("draw them in the browser");
        let mut failures = Vec::new();
        for ((name, native), web) in names().zip(frames).zip(&web) {
            let compared = compare_captures(native, web, &ParityPolicy::native_vs_web());
            if let Some(out) = &out {
                save_comparison_artifacts(out, name, native, web, &compared)
                    .expect("write the comparison");
            }
            failures.extend(compared.failures.iter().map(|why| format!("{name}: {why}")));
        }
        expect(
            failures,
            Expected::contract(
                "the browser draws the same fog, walk and backdrops as the desktop",
                Vec::<String>::new(),
            ),
        );
    }
}
