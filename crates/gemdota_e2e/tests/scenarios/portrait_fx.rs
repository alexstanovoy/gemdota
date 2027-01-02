//! What plays on portraits, as a spectator has it who goes from one player to the next: beams, smoke
//! and fire around bodies, from the moment each of them comes up.
use super::{
    deterministic_capture::{capture_out_dir, native_harness},
    looks::hold,
    pack_cache::ensure_dual_pack,
    viewer::Viewer,
};
use dotaoss_proto::Cheat;
use gemdota_cooker::{CookOptions, HeroSelection, MapChoice};
use gemdota_scratch::Scratch;
use gemdota_testkit::{
    Client, Expected, Server,
    capture::{NativeHarness, save_png},
    expect, resolve_dota_dir,
    stage::{hero_id, playback_spec, setup},
};
use std::{path::PathBuf, sync::OnceLock};

const SCREEN: [u32; 2] = [1920, 1080];
/// The portrait of the HUD, clear of what lies over its edges: its top left, and its size.
const PORTRAIT: [u32; 4] = [530, 900, 118, 150];
/// Whose portraits have beams, smoke and fire of their own, and one that has none, by their seats.
const CHEN: u8 = 0;
const SHADOW_DEMON: u8 = 1;
const LINA: u8 = 2;
const PLAIN: u8 = 3;
const HEROES: [&str; 10] = [
    "npc_dota_hero_chen",
    "npc_dota_hero_shadow_demon",
    "npc_dota_hero_lina",
    "npc_dota_hero_axe",
    "npc_dota_hero_queenofpain",
    "npc_dota_hero_slark",
    "npc_dota_hero_undying",
    "npc_dota_hero_storm_spirit",
    "npc_dota_hero_terrorblade",
    "npc_dota_hero_bex",
];
/// Ticks for which the match is recorded.
const RECORDED: usize = 240;
/// Half a second, one and a half, and two after a portrait has come up, in ticks.
const AGES: [u32; 3] = [15, 45, 60];

struct Recording {
    replay: Vec<u8>,
    began: u32,
}

fn recording() -> &'static Recording {
    static RECORDING: OnceLock<Recording> = OnceLock::new();
    RECORDING.get_or_init(|| {
        let scratch = Scratch::new("portrait-fx");
        let path = scratch.join("match.drp");
        let began = {
            let server = Server::five_v_five_cheats_recording(path.clone());
            let mut players = server.playing(HEROES.map(hero_id));
            for cheat in [
                Cheat::StartGame,
                Cheat::AllVision { on: true },
                Cheat::CreepSpawning { on: false },
                Cheat::TimeOfDay { night: false },
            ] {
                setup(&mut players[0], cheat);
            }
            let mut step = |ticks| (0..ticks).for_each(|_| Client::step_many(&mut players));
            step(8);
            step(RECORDED);
            players[0].frame().header().tick - RECORDED as u32
        };
        Recording {
            replay: std::fs::read(&path).expect("read the recording"),
            began,
        }
    })
}

fn pack(native: &NativeHarness) -> &'static PathBuf {
    static PACK: OnceLock<PathBuf> = OnceLock::new();
    PACK.get_or_init(|| {
        let heroes = HEROES.map(str::to_owned).to_vec();
        let mut options = CookOptions::for_map(
            resolve_dota_dir(),
            MapChoice::Dota,
            HeroSelection::List(heroes),
        );
        options.include_all_units = false;
        options.include_demo_map = false;
        options.include_audio = false;
        options.tier = native.asset_tier();
        ensure_dual_pack(&options)
    })
}

/// A viewer of the match who has watched the plain one for a while.
fn viewer(native: &NativeHarness, has_effects: bool) -> Viewer {
    let Recording { replay, began } = recording();
    let spec = playback_spec("portraits", replay, *began, 0, [0, 0], SCREEN, pack(native));
    let mut viewer = Viewer::with_screen(native, &spec, [0, 0], SCREEN);
    if !has_effects {
        viewer.presenter.client_mut().bare_portraits();
    }
    viewer.seek(*began);
    viewer.watch(PLAIN);
    viewer.play_to(began + 10, false);
    viewer
}

type Rgb = [i32; 3];

/// The portrait on the screen, row by row.
fn picture(native: &NativeHarness, viewer: &Viewer) -> Vec<Rgb> {
    let screen = viewer.pixels(native);
    let [left, top, width, height] = PORTRAIT;
    let places = (top..top + height).flat_map(|y| (left..left + width).map(move |x| [x, y]));
    let pixel = |[x, y]: [u32; 2]| {
        let at = ((y * SCREEN[0] + x) * 4) as usize;
        [0, 1, 2].map(|channel| i32::from(screen[at + channel]))
    };
    places.map(pixel).collect()
}

fn save(name: &str, picture: &[Rgb]) {
    let Some(out) = capture_out_dir().map(|out| out.join("portrait_fx")) else {
        return;
    };
    std::fs::create_dir_all(&out).expect("make a directory");
    let bytes = picture.iter();
    let bytes = bytes.flat_map(|pixel| [pixel[0] as u8, pixel[1] as u8, pixel[2] as u8, 255]);
    let [_, _, width, height] = PORTRAIT;
    let path = out.join(name).with_extension("png");
    save_png(&path, width, height, &bytes.collect::<Vec<_>>()).expect("write a portrait");
}

/// The portrait of a seat at each of `AGES` after it has come up.
fn film(native: &NativeHarness, seat: u8, has_effects: bool) -> Vec<Vec<Rgb>> {
    let mut viewer = viewer(native, has_effects);
    let comes_up = recording().began + 10;
    viewer.watch(seat);
    let ages = AGES.iter().map(|age| {
        viewer.play_to(comes_up + age, false);
        let picture = picture(native, &viewer);
        let kind = if has_effects { "drawn" } else { "bare" };
        let hero = HEROES[usize::from(seat)].trim_start_matches("npc_dota_hero_");
        save(&format!("{hero}_{age:02}_{kind}"), &picture);
        picture
    });
    ages.collect()
}

fn light([r, g, b]: Rgb) -> i32 {
    (30 * r + 59 * g + 11 * b) / 100
}

/// How much of a portrait is all but white, in parts of ten thousand.
fn white(picture: &[Rgb]) -> usize {
    let white = picture
        .iter()
        .filter(|pixel| pixel.iter().sum::<i32>() >= 720);
    white.count() * 10_000 / picture.len()
}

/// How much of what can be seen of a bare body its effects change so, in parts of ten thousand.
fn changed(drawn: &[Rgb], bare: &[Rgb], is_so: impl Fn(i32, i32) -> bool) -> usize {
    let pairs = drawn.iter().zip(bare);
    let pairs = pairs.map(|(drawn, bare)| (light(*drawn), light(*bare)));
    let lit: Vec<_> = pairs.filter(|(_, bare)| *bare > 40).collect();
    let changed = lit.iter().filter(|(drawn, bare)| is_so(*drawn, *bare));
    changed.count() * 10_000 / lit.len()
}

/// Beams fall behind him. On the portrait of the game 50 to 100 parts of ten thousand are white, and
/// 160 to 370 are where the beams run over his body.
#[test]
fn the_beams_of_a_priest_stand_behind_him_on_his_portrait() {
    let native = native_harness();
    let _gpu = super::gpu_permit();
    let whites: Vec<_> = film(native, CHEN, true).iter().map(|p| white(p)).collect();
    hold(
        "no beam runs over him",
        whites.iter().all(|white| *white < 100),
        whites,
    );
}

/// From its very first frame across its opening second, his portrait keeps natural lighting rather
/// than flaring white before settling.
#[test]
fn the_portrait_of_a_priest_is_never_washed_out_at_first() {
    const OPENING: [u32; 6] = [1, 4, 8, 12, 20, 30];
    let native = native_harness();
    let _gpu = super::gpu_permit();
    let mut viewer = viewer(native, true);
    let comes_up = recording().began + 10;
    viewer.watch(CHEN);
    let mut whites = Vec::with_capacity(OPENING.len());
    let mut means = Vec::with_capacity(OPENING.len());
    for age in OPENING {
        viewer.play_to(comes_up + age, false);
        let shot = picture(native, &viewer);
        save(&format!("chen_open_{age:02}"), &shot);
        whites.push(white(&shot));
        let mean = shot.iter().map(|pixel| light(*pixel)).sum::<i32>() / shot.len() as i32;
        means.push(mean);
    }
    hold(
        "opening frames are never clipped white",
        whites.iter().all(|share| *share < 100),
        &whites,
    );
    hold(
        "opening exposure stays near the game's natural brightness",
        means.iter().all(|mean| (60..=135).contains(mean)),
        &means,
    );
}

/// Smoke rises behind him and round his horns.
#[test]
fn the_face_of_a_demon_can_be_seen_through_his_smoke() {
    let native = native_harness();
    let _gpu = super::gpu_permit();
    let [drawn, bare] = [true, false].map(|has_effects| film(native, SHADOW_DEMON, has_effects));
    let dark = drawn.iter().zip(&bare);
    let dark = dark.map(|(drawn, bare)| changed(drawn, bare, |drawn, bare| drawn * 2 < bare));
    let dark: Vec<_> = dark.collect();
    hold(
        "most of him is as light as without it",
        dark.iter().all(|dark| *dark < 3000),
        &dark,
    );
    hold("there is smoke", dark.iter().any(|dark| *dark > 200), &dark);
}

#[test]
fn the_fire_of_a_mage_burns_behind_her_on_her_portrait() {
    let native = native_harness();
    let _gpu = super::gpu_permit();
    let [drawn, bare] = [true, false].map(|has_effects| film(native, LINA, has_effects));
    let burnt = drawn.iter().zip(&bare);
    let burnt = burnt.map(|(drawn, bare)| changed(drawn, bare, |drawn, bare| drawn > bare + 60));
    let burnt: Vec<_> = burnt.collect();
    hold(
        "it covers little of her",
        burnt.iter().all(|burnt| *burnt < 300),
        &burnt,
    );
    hold("it burns", drawn != bare, &burnt);
}

/// How large the pieces are that play on the portrait of a seat, so many ticks after it comes up on a
/// tick of the recording. Where they are is up to the pose of the body as well.
fn pieces(native: &NativeHarness, seat: u8, comes_up: u32, age: u32) -> Vec<u32> {
    let mut viewer = viewer(native, true);
    viewer.play_to(recording().began + comes_up, false);
    viewer.watch(seat);
    viewer.play_to(recording().began + comes_up + age, false);
    let pieces = viewer.portrait().rows.into_iter();
    pieces.map(|row| row.radius.to_bits()).collect()
}

#[test]
fn a_portrait_never_comes_up_twice_alike_and_yet_the_same_in_every_viewing() {
    let native = native_harness();
    let _gpu = super::gpu_permit();
    let [first, again, later] = [20, 20, 31].map(|tick| pieces(native, CHEN, tick, 45));
    expect(
        (first.is_empty(), first == again, first == later),
        Expected::contract(
            "the pieces on a portrait depend on when it comes up, and on nothing else",
            (false, true, false),
        ),
    );
}

#[test]
fn a_portrait_that_comes_up_begins_to_play_and_one_that_time_is_cut_to_has_long_since() {
    let native = native_harness();
    let _gpu = super::gpu_permit();
    let [new, settled] = [1, 75].map(|age| pieces(native, CHEN, 20, age).len());
    let mut viewer = viewer(native, true);
    viewer.watch(CHEN);
    viewer.seek(recording().began + 60);
    viewer.play_to(recording().began + 60, false);
    let cut_to = viewer.portrait().rows.len();
    let seen = (new, settled, cut_to);
    hold("much is yet to come at first", new * 3 < settled, seen);
    hold(
        "all of it is there after a cut",
        cut_to * 4 > settled * 3,
        seen,
    );
}

/// The interface may lay itself out a frame or two after the match has gone elsewhere.
#[test]
fn a_portrait_that_is_up_a_frame_after_a_cut_in_time_has_played_all_along_as_well() {
    let native = native_harness();
    let _gpu = super::gpu_permit();
    let settled = pieces(native, CHEN, 20, 75).len();
    let mut viewer = viewer(native, true);
    let cut_to = recording().began + 60;
    viewer.seek(cut_to);
    viewer.play_to(cut_to, false);
    viewer.watch(CHEN);
    viewer.play_to(cut_to + 1, false);
    let late = viewer.portrait().rows.len();
    let seen = (settled, late);
    hold("all of it is there", late * 4 > settled * 3, seen);
}
