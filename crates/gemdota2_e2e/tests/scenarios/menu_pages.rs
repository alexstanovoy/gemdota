//! How one page of the menu goes and another comes. Build 7029 has one way for all of its pages: the
//! new one fades in over 150 ms, and the old one stays for 100 ms and then fades away.
use super::{
    deterministic_capture::native_harness, hud_heroes::expect_that, menu_screens::menu_pack_dir,
    screen::Screen,
};
use gemdota2_engine::api::Gesture;
use gemdota2_testkit::{Expected, expect};

const SIZE: [u32; 2] = [1920, 1080];
/// What every page covers, below the top bar and above the docks: left, top, width and height.
const PAGE: [usize; 4] = [300, 140, 1320, 780];
/// A second is more than both pages take.
const FRAMES: usize = 60;
/// The top bar's buttons in the order in which they are pressed. The first page is there at once.
const TABS: [(&str, &str); 4] = [
    ("lobbies", "TopBarCollection"),
    ("ladder", "TopBarLearn"),
    ("heroes", "TopBarHeroes"),
    ("home", "TopBarHome"),
];

/// How much two pictures of a page differ: the mean over its colours.
fn difference(one: &[[u8; 3]], other: &[[u8; 3]]) -> f32 {
    let apart = |(a, b): (&[u8; 3], &[u8; 3])| {
        let channels = a.iter().zip(b);
        channels
            .map(|(a, b)| u32::from(a.abs_diff(*b)))
            .sum::<u32>()
    };
    let total: u32 = one.iter().zip(other).map(apart).sum();
    total as f32 / (3 * one.len()) as f32
}

/// The page after each frame since `press`, from the frame before it.
fn film(screen: &mut Screen, name: &str, press: &str) -> Vec<Vec<[u8; 3]>> {
    let pixel = screen.middle_of(&[press]);
    // The light of a button under the pointer is over before the page is left.
    screen.hand(Gesture::Move, pixel);
    for _ in 0..20 {
        screen.settle();
    }
    let mut frames = vec![screen.colours(PAGE)];
    screen.hand(Gesture::Down, pixel);
    screen.hand(Gesture::Up, pixel);
    for frame in 1..=FRAMES {
        screen.settle();
        frames.push(screen.colours(PAGE));
        if [2, 4, 7, 10].contains(&frame) {
            screen.save(&format!("page_to_{name}_{frame:02}"));
        }
    }
    frames
}

/// The frames that show neither the page before nor the one after it as they are.
fn between(frames: &[Vec<[u8; 3]>]) -> Vec<usize> {
    let (first, last) = (&frames[0], &frames[FRAMES]);
    let whole = difference(first, last);
    expect_that(whole, whole > 1.0, "the two pages differ");
    let is_between = |frame: &Vec<[u8; 3]>| {
        let least = whole * 0.03;
        difference(frame, first) > least && difference(frame, last) > least
    };
    let seen = frames.iter().enumerate();
    seen.filter(|(_, frame)| is_between(frame))
        .map(|(index, _)| index)
        .collect()
}

/// The page that is left lies under the new one for 100 ms as it was: a frame differs from it by as
/// much of the new page as has come. Cut off at once, it is a tenth of the way off in the first
/// frame already, and a sixth after 50 ms, whichever the two pages are.
fn expect_old_page_stays(name: &str, frames: &[Vec<[u8; 3]>]) {
    let whole = difference(&frames[0], &frames[FRAMES]);
    let gone = [1, 3].map(|frame| difference(&frames[0], &frames[frame]) / whole);
    expect_that(
        (name, gone),
        gone[0] < 0.05 && gone[1] < 0.14,
        "the page that is left is still there after 50 ms",
    );
}

#[test]
fn every_page_of_the_menu_fades_away_while_the_next_one_fades_in() {
    let _gpu = super::gpu_permit();
    let mut screen = Screen::with_menu(menu_pack_dir(native_harness()), SIZE);
    for (name, tab) in TABS {
        let frames = film(&mut screen, name, tab);
        let seen = between(&frames);
        // 100 ms of rest, and most of the way at once after it.
        expect_that(
            (name, &seen),
            seen.len() >= 6 && seen.iter().all(|&frame| frame <= 32),
            "at least 100 ms and at most half a second between one page and the next",
        );
        expect_old_page_stays(name, &frames);
    }
}

/// The dock at the lower left opens the profile, which has no button in the top bar.
#[test]
fn the_profile_comes_and_goes_like_the_other_pages() {
    let _gpu = super::gpu_permit();
    let mut screen = Screen::with_menu(menu_pack_dir(native_harness()), SIZE);
    for (name, button) in [
        ("profile", "FriendlistBottom"),
        ("home_again", "TopBarHome"),
    ] {
        let frames = film(&mut screen, name, button);
        expect(
            between(&frames).len() >= 6,
            Expected::contract("the profile fades like the others", true),
        );
        expect_old_page_stays(name, &frames);
    }
}
