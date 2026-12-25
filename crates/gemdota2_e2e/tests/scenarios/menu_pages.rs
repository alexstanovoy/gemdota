//! How one page of the menu goes and another comes. The pages of build 7029 cross: the new one fades in
//! while the old one stays for 100 ms and fades for 350 ms more. The menu here takes the same 450 ms, and
//! the old page is gone before the new one comes.
use super::{
    deterministic_capture::native_harness,
    hud_heroes::expect_that,
    menu_screens::menu_pack_dir,
    screen::{FRAME_NANOS, Screen},
};
use dotaoss_proto::HeroId;
use gemdota2_engine::api::Gesture;
use gemdota2_testkit::{Expected, expect, hero_card};
use gemdota2_ui::Ratio;

const SIZE: [u32; 2] = [1920, 1080];
/// What every page covers, below the top bar and above the docks: left, top, width and height.
const PAGE: [usize; 4] = [300, 140, 1320, 780];
/// A second is more than both pages take.
const FRAMES: usize = 60;
/// 450 ms of sixty frames a second, and the middle of them.
const WHOLE_TURN: usize = 27;
/// The frame that is drawn right when one page has gone and the next has not come. It is half a frame early.
const HALF_TURN: usize = 15;
const PANELS: [&str; 8] = [
    "QueuePage",
    "HeroesPage",
    "HeroShowcasePage",
    "HeroAboutPage",
    "LobbiesPage",
    "LadderPage",
    "DOTAWatchDownloadsPage",
    "ProfilePage",
];
/// The top bar's buttons in the order in which they are pressed. The first page is there at once.
const TABS: [(&str, &str); 5] = [
    ("lobbies", "TopBarCollection"),
    ("ladder", "TopBarLearn"),
    ("heroes", "TopBarHeroes"),
    ("watch", "TopBarReplays"),
    ("home", "TopBarHome"),
];

fn menu() -> Screen {
    Screen::with_menu(menu_pack_dir(native_harness()), SIZE)
}

/// How much of each page is there, from 0 to 1.
fn pages(screen: &Screen) -> [f32; PANELS.len()] {
    let ui = screen.ui();
    PANELS.map(|name| {
        let page = ui.resolve(ui.root(), name).expect("a page of the menu");
        let geometry = &ui.panel(page).expect("a page that was found").geometry;
        if geometry.visible {
            geometry.opacity.raw() as f32 / Ratio::ONE.raw() as f32
        } else {
            0.0
        }
    })
}

fn seen_pages(shown: &[f32]) -> Vec<&'static str> {
    let named = PANELS.into_iter().zip(shown);
    let seen = named.filter(|(_, opacity)| **opacity > 0.0);
    seen.map(|(name, _)| name).collect()
}

fn light(colour: [u8; 3]) -> i32 {
    colour.iter().map(|&part| i32::from(part)).sum()
}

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

/// The page before the press and after each frame since then, as it looks and as it is laid out.
struct Film {
    pictures: Vec<Vec<[u8; 3]>>,
    opacities: Vec<[f32; PANELS.len()]>,
}

impl Film {
    fn of(screen: &mut Screen, name: &str, press: &[&str]) -> Self {
        let pixel = screen.middle_of(press);
        // The light of a button under the pointer is over before the page is left.
        screen.hand(Gesture::Move, pixel);
        for _ in 0..20 {
            screen.settle();
        }
        let mut film = Self {
            pictures: vec![screen.colours(PAGE)],
            opacities: vec![pages(screen)],
        };
        screen.hand(Gesture::Down, pixel);
        screen.hand(Gesture::Up, pixel);
        for frame in 1..=FRAMES {
            if frame == HALF_TURN {
                screen.now -= FRAME_NANOS / 2;
            }
            screen.settle();
            film.pictures.push(screen.colours(PAGE));
            film.opacities.push(pages(screen));
            if [4, 10, HALF_TURN, 19, 24].contains(&frame) {
                screen.save(&format!("page_to_{name}_{frame:02}"));
            }
        }
        film
    }

    /// The first frame without any page.
    fn gone(&self) -> Option<usize> {
        let mut shown = self.opacities.iter();
        shown.position(|shown| seen_pages(shown).is_empty())
    }

    /// The first frame that looks as all after it do, but for the embers.
    fn end(&self) -> usize {
        let last = &self.pictures[FRAMES];
        let whole = difference(&self.pictures[0], last);
        let is_apart = |frame: &Vec<[u8; 3]>| difference(frame, last) > whole * 0.01;
        self.pictures
            .iter()
            .rposition(is_apart)
            .map_or(0, |last| last + 1)
    }

    /// The most that a frame shows of one page where it paints and the other one leaves the backdrop bare:
    /// of the page that comes in the first half, and of the page that goes in the second. A page that the
    /// other one covers cannot be told from it by its colours.
    fn overlap(&self) -> [Option<f32>; 2] {
        let bare = &self.pictures[HALF_TURN];
        let apart = |picture: &[[u8; 3]], at: usize| (light(picture[at]) - light(bare[at])).abs();
        let shown = |page: usize, frames: core::ops::Range<usize>| {
            let (page, other) = (&self.pictures[page], &self.pictures[FRAMES - page]);
            let alone: Vec<usize> = (0..bare.len())
                .filter(|&at| apart(page, at) > 90 && apart(other, at) < 2)
                .collect();
            if alone.len() < 500 {
                return None;
            }
            let ink = |picture: &[[u8; 3]]| alone.iter().map(|&at| apart(picture, at)).sum::<i32>();
            let most = frames.map(|frame| ink(&self.pictures[frame])).max()?;
            Some(most as f32 / ink(page) as f32)
        };
        [shown(FRAMES, 1..HALF_TURN), shown(0, HALF_TURN + 1..FRAMES)]
    }
}

/// The page that is left goes for half of the time and the next one comes for the other half. Returns in how
/// many of the halves the colours told so too.
fn expect_one_after_the_other(name: &str, film: &Film) -> usize {
    let together = film
        .opacities
        .iter()
        .position(|shown| seen_pages(shown).len() > 1);
    expect(
        together,
        Expected::contract("no frame has two pages in it", None),
    );
    let overlap = film.overlap();
    expect_that(
        (name, overlap),
        overlap.iter().flatten().all(|&share| share < 0.05),
        "nothing of the next page is drawn before the last one is gone, nor the other way round",
    );
    let gone = film.gone();
    expect_that(
        (name, gone, &film.opacities[HALF_TURN]),
        gone == Some(HALF_TURN),
        "the last page is gone after 225 ms",
    );
    let end = film.end();
    expect_that(
        (name, end),
        end.abs_diff(WHOLE_TURN) <= 2,
        "the next page is there 450 ms after the press, as long as both took when they crossed",
    );
    overlap.iter().flatten().count()
}

#[test]
fn every_page_of_the_menu_is_gone_before_the_next_one_comes() {
    let _gpu = super::gpu_permit();
    let mut screen = menu();
    let mut told = 0;
    let films = TABS.map(|(name, tab)| {
        let film = Film::of(&mut screen, name, &[tab]);
        told += expect_one_after_the_other(name, &film);
        film.pictures[HALF_TURN].clone()
    });
    expect_that(
        told,
        told > TABS.len(),
        "the colours tell of most pages that they are alone",
    );
    // Between them lies the backdrop alone, whichever the two pages are.
    let apart = films.iter().map(|bare| difference(bare, &films[0]));
    let apart: Vec<_> = apart.collect();
    expect_that(
        &apart,
        apart.iter().all(|&apart| apart < 1.5),
        "the same bare backdrop between any two pages",
    );
}

/// The dock at the lower left opens the profile, which has no button in the top bar.
#[test]
fn the_profile_comes_and_goes_like_the_other_pages() {
    let _gpu = super::gpu_permit();
    let mut screen = menu();
    for (name, button) in [
        ("profile", "FriendlistBottom"),
        ("home_again", "TopBarHome"),
    ] {
        let film = Film::of(&mut screen, name, &[button]);
        let told = expect_one_after_the_other(name, &film);
        expect(
            told,
            Expected::contract("the colours tell it of both pages", 2),
        );
    }
}

/// From the grid to a hero, on to what there is to read about it, and back again.
#[test]
fn the_pages_of_a_hero_come_and_go_like_the_other_pages() {
    let _gpu = super::gpu_permit();
    let mut screen = menu();
    screen.click(&["TopBarHeroes"], FRAMES);
    let axe = hero_card(HeroId::AXE);
    let steps: [(&str, &[&str], &str); 4] = [
        ("hero", &["HeroGrid", &axe], "HeroShowcasePage"),
        (
            "about",
            &["HeroesSecondaryNav", "HeroesAbout"],
            "HeroAboutPage",
        ),
        (
            "loadout",
            &["HeroesSecondaryNav", "HeroesLoadout"],
            "HeroShowcasePage",
        ),
        ("grid", &["TopBarHeroes"], "HeroesPage"),
    ];
    for (name, press, page) in steps {
        let film = Film::of(&mut screen, name, press);
        let together = film
            .opacities
            .iter()
            .position(|shown| seen_pages(shown).len() > 1);
        let gone = film.gone();
        expect(
            (together, seen_pages(&film.opacities[FRAMES])),
            Expected::contract(
                "one page at a time, and the wanted one in the end",
                (None, vec![page]),
            ),
        );
        expect_that(
            (name, gone),
            gone == Some(HALF_TURN),
            "the last page is gone after 225 ms",
        );
    }
}

/// Whoever presses one tab after another without a rest sees one page at most in any frame, and the last
/// one that was asked for is there half a second later, all of it.
#[test]
fn tabs_that_are_pressed_in_haste_leave_the_last_page_and_no_other() {
    let _gpu = super::gpu_permit();
    let mut screen = menu();
    let slow = TABS.map(|(_, tab)| {
        screen.click(&[tab], FRAMES);
        screen.hand(Gesture::Move, [960, 1070]);
        for _ in 0..20 {
            screen.settle();
        }
        (tab, seen_pages(&pages(&screen))[0], screen.colours(PAGE))
    });
    // Rests of so many frames after each press, with the tabs that are pressed.
    let hasty: [&[(usize, usize)]; 6] = [
        &[(0, 3), (1, 3), (2, 0)],
        &[(3, 0), (0, 0), (3, 0)],
        &[(0, 5), (2, 0)],
        &[(1, 16), (3, 2), (1, 0)],
        &[(4, 9), (1, 9), (4, 9), (1, 9), (4, 0)],
        &[(0, 0), (1, 0), (0, 0), (1, 0), (0, 0)],
    ];
    for presses in hasty {
        let mut together = None;
        let mut watch = |screen: &Screen| {
            let shown = seen_pages(&pages(screen));
            if shown.len() > 1 {
                together.get_or_insert(shown);
            }
        };
        for &(tab, rest) in presses {
            let pixel = screen.middle_of(&[slow[tab].0]);
            for gesture in [Gesture::Move, Gesture::Down, Gesture::Up] {
                screen.hand(gesture, pixel);
            }
            for _ in 0..rest {
                screen.settle();
                watch(&screen);
            }
        }
        screen.hand(Gesture::Move, [960, 1070]);
        for _ in 0..FRAMES {
            screen.settle();
            watch(&screen);
        }
        let (last, _) = presses[presses.len() - 1];
        let (tab, page, picture) = &slow[last];
        let shown = pages(&screen);
        let whole = shown.iter().sum::<f32>();
        expect(
            (together, seen_pages(&shown), whole),
            Expected::contract(
                "the page of the last press alone, all of it",
                (None, vec![*page], 1.0),
            ),
        );
        let apart = difference(&screen.colours(PAGE), picture);
        expect_that(
            (*tab, apart),
            apart < 1.5,
            "it looks as it does after a single press",
        );
    }
}

/// These start a browser. Gates find them by the name of this module.
mod chromium {
    use super::*;
    use crate::scenarios::deterministic_capture::capture_out_dir;
    use gemdota2_testkit::capture::{PlayedPage, decode_png};

    fn picture(page: &mut PlayedPage, name: &str) -> Vec<[u8; 3]> {
        let file = page.picture().expect("a picture of the page");
        if let Some(out) = capture_out_dir() {
            let out = out.join("chromium");
            std::fs::create_dir_all(&out).expect("a directory for pictures");
            let kept = std::fs::write(out.join(format!("menu_{name}.png")), &file);
            kept.expect("write the picture");
        }
        let picture = decode_png(&file).expect("a sound picture");
        let pixels = picture.as_chunks::<4>().0.iter();
        pixels.map(|&[r, g, b, _]| [r, g, b]).collect()
    }

    /// The browser shows every page as the desktop does. A hero who moves is left out.
    #[test]
    fn every_page_of_the_menu_looks_in_a_browser_as_it_does_on_the_desktop() {
        const NOWHERE: [u32; 2] = [960, 1070];
        /// The menu of the maps, and the texts about a hero.
        const MAPS: [usize; 4] = [205, 645, 260, 120];
        const TEXTS: [usize; 4] = [760, 270, 860, 620];
        let _gpu = super::super::gpu_permit();
        let pack = menu_pack_dir(native_harness());
        let mut twin = menu();
        let mut page = PlayedPage::open(pack, "", SIZE).expect("open the menu in a browser");
        let axe = hero_card(HeroId::AXE);
        let steps: [(&str, &[&str], [usize; 4]); 12] = [
            ("home", &["TopBarHome"], PAGE),
            ("heroes", &["TopBarHeroes"], PAGE),
            ("maps", &["HeroGrid", &axe], MAPS),
            ("maps_open", &["DemoMapButton"], MAPS),
            ("about", &["HeroesSecondaryNav", "HeroesAbout"], TEXTS),
            ("ladder", &["TopBarLearn"], PAGE),
            ("watch", &["TopBarReplays"], PAGE),
            ("history", &["FriendlistBottom"], PAGE),
            ("services", &["ServicesTab"], PAGE),
            ("accounts", &["AccountsTab"], PAGE),
            ("lobbies", &["TopBarCollection"], PAGE),
            ("direct", &["DirectConnectButton"], PAGE),
        ];
        let mut off = Vec::new();
        for (name, press, part) in steps {
            page.click(twin.middle_of(press)).expect("click");
            page.point(NOWHERE).expect("move the pointer away");
            twin.click(press, 30);
            twin.hand(Gesture::Move, NOWHERE);
            for _ in 0..30 {
                twin.settle();
            }
            page.frames(60).expect("let the page change");
            let shown = picture(&mut page, name);
            twin.save(&format!("beside_{name}"));
            let [x, y, width, height] = part;
            let across = SIZE[0] as usize;
            let rows = (y..y + height).flat_map(|y| &shown[y * across + x..][..width]);
            let ours: Vec<_> = rows.copied().collect();
            let wanted = twin.colours(part);
            let is_off = |(a, b): &(&[u8; 3], &[u8; 3])| (light(**a) - light(**b)).abs() > 90;
            let differ = ours.iter().zip(&wanted).filter(is_off).count();
            let mean = difference(&ours, &wanted);
            if mean > 1.0 || 1000 * differ > ours.len() * 5 {
                off.push(format!("{name}: {mean} apart, {differ} pixels by far"));
            }
        }
        expect(
            (off, page.errors().expect("read the console")),
            Expected::contract("no page looks another way", (vec![], vec![])),
        );
    }
}
