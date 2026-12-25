//! A hero on their page is turned by hand, as on a turntable.
use super::{
    deterministic_capture::native_harness,
    hud_heroes::{expect_that, panel},
    menu_screens::menu_pack_dir,
    screen::Screen,
};
use dotaoss_proto::HeroId;
use gemdota2_engine::api::Gesture;
use gemdota2_testkit::{Expected, expect, hero_card};
use gemdota2_ui::draw::{OffscreenSource, Source};

const SCREEN: [u32; 2] = [1920, 1080];
const NOWHERE: [u32; 2] = [960, 1070];
/// Where nothing stands over the scene, and the hero does not either.
const BESIDE: [u32; 2] = [1300, 700];
/// Among the texts over the scene, with room for a full circle to the right.
const AT_THE_LEFT: [u32; 2] = [500, 640];
/// Left, top, width and height of what the hero stands in.
const HERO: [usize; 4] = [660, 200, 600, 620];
/// Some of the backdrop, which does not turn.
const BACKDROP: [usize; 4] = [1500, 200, 300, 300];

const LOADOUT: &[&str] = &["HeroesSecondaryNav", "HeroesLoadout"];
const ABOUT: &[&str] = &["HeroesSecondaryNav", "HeroesAbout"];
const NEXT: &[&str] = &["HeroesSecondaryNav", "NextHero"];
const PREVIOUS: &[&str] = &["HeroesSecondaryNav", "PreviousHero"];

fn wait(screen: &mut Screen, frames: usize) {
    for _ in 0..frames {
        screen.settle();
    }
}

/// The page of Axe once the hero has entered it.
fn page_of_axe() -> Screen {
    let mut screen = Screen::with_menu(menu_pack_dir(native_harness()), SCREEN);
    screen.click(&["TopBarHeroes"], 30);
    screen.click(&["HeroGrid", &hero_card(HeroId::AXE)], 0);
    screen.hand(Gesture::Move, NOWHERE);
    wait(&mut screen, 240);
    screen
}

/// The hero that is shown, and how far they are turned, in degrees to the right of the player.
fn turned(screen: &Screen) -> Option<(String, f32)> {
    let quads = screen.ui().draw_list();
    let mut scenes = quads.quads().iter().filter_map(|quad| match &quad.source {
        Source::Offscreen(OffscreenSource::ScenePanel { attrs, .. }) => {
            Some((attrs.unit.as_deref()?.to_owned(), attrs.yaw_q6))
        }
        _ => None,
    });
    scenes.next().map(|(unit, yaw)| (unit, yaw as f32 / 64.0))
}

fn yaw(screen: &Screen) -> f32 {
    turned(screen).expect("a hero is shown").1
}

/// Presses, moves so far to the side in ten steps, and lets go.
fn drag(screen: &mut Screen, from: [u32; 2], by: i32) {
    let step = |step: i32| [from[0].strict_add_signed(by * step / 10), from[1]];
    screen.hand(Gesture::Move, from);
    screen.hand(Gesture::Down, from);
    screen.settle();
    for n in 1..=10 {
        screen.hand(Gesture::Move, step(n));
        screen.settle();
    }
    screen.hand(Gesture::Up, step(10));
    screen.settle();
    screen.hand(Gesture::Move, NOWHERE);
    wait(screen, 120);
}

/// How far two pictures are apart, in steps of 255 for a pixel.
fn difference(one: &[[u8; 3]], other: &[[u8; 3]]) -> f32 {
    let pixels = one.iter().flatten().zip(other.iter().flatten());
    let apart: u64 = pixels.map(|(a, b)| u64::from(a.abs_diff(*b))).sum();
    apart as f32 / (3 * one.len()) as f32
}

/// The game turns a hero by half a degree for each pixel, and nothing else that is in the scene.
#[test]
fn a_hero_turns_with_the_hand_that_holds_the_scene() {
    let _gpu = super::gpu_permit();
    let mut screen = page_of_axe();
    let backdrop = screen.colours(BACKDROP);
    screen.save("hero_turned_by_0");
    let mut seen = vec![yaw(&screen)];
    for (by, name) in [(100, "50"), (80, "90"), (-280, "minus_50"), (820, "360")] {
        drag(&mut screen, if by > 500 { AT_THE_LEFT } else { BESIDE }, by);
        screen.save(&format!("hero_turned_by_{name}"));
        seen.push(yaw(&screen));
    }
    expect(
        seen,
        Expected::contract(
            "build 7029: 100 pixels to the right turn the front of the hero 50 degrees to the right",
            vec![0.0, 50.0, 90.0, 310.0, 0.0],
        ),
    );
    let apart = difference(&backdrop, &screen.colours(BACKDROP));
    expect_that(apart, apart < 0.5, "the backdrop stays where it is");
}

/// A hero breathes, so these are all looked at after the same time.
#[test]
fn a_turned_hero_looks_another_way_and_after_a_full_circle_the_same() {
    let _gpu = super::gpu_permit();
    let turned = [0, 100, 100, -100, 720].map(|by| {
        let mut screen = page_of_axe();
        drag(&mut screen, AT_THE_LEFT, by);
        (yaw(&screen), screen.colours(HERO))
    });
    let yaws = turned.each_ref().map(|(yaw, _)| *yaw);
    let [ahead, right, right_again, left, around] = turned.each_ref().map(|(_, look)| look);
    expect(
        yaws,
        Expected::contract("half a degree a pixel", [0.0, 50.0, 50.0, 310.0, 0.0]),
    );
    expect(
        right == right_again,
        Expected::contract("every pixel is alike after the same turn", true),
    );
    let circle = difference(ahead, around);
    expect_that(circle, circle < 0.5, "a full circle leaves nothing to see");
    let apart = [(ahead, right), (ahead, left), (left, right)];
    let apart = apart.map(|(one, other)| difference(one, other));
    expect_that(
        apart,
        apart.iter().all(|&by| by > 10.0),
        "three ways to look",
    );
}

#[test]
fn a_step_of_the_wheel_spins_a_hero_a_quarter_around() {
    let _gpu = super::gpu_permit();
    let mut screen = page_of_axe();
    screen.hand(Gesture::Move, BESIDE);
    let mut seen = Vec::new();
    for steps in [-1, 1, 1] {
        screen.wheel(steps);
        wait(&mut screen, 180);
        seen.push(yaw(&screen).round() as i32);
    }
    expect(
        seen,
        Expected::contract(
            "build 7029: 92 degrees to the left for a step down, and as many back",
            vec![268, 0, 92],
        ),
    );
}

#[test]
fn what_stands_over_a_hero_does_not_turn_them() {
    let _gpu = super::gpu_permit();
    let mut screen = page_of_axe();
    let mut seen = Vec::new();
    let page = |button| screen.middle_of(&["HeroShowcasePage", button]);
    let [arrow, demo] = ["DemoMapButton", "DemoHeroStartButton"].map(page);
    let [about, home] = [ABOUT, &["TopBarHome"]].map(|path| screen.middle_of(path));
    for from in [arrow, demo, about, home] {
        drag(&mut screen, from, 120);
        seen.push(yaw(&screen));
    }
    // Within the open menu, on a map and between them, and on the arrow again.
    screen.click(&["DemoMapButton"], 10);
    let is_open = |screen: &Screen| {
        let ui = screen.ui();
        let menu = ui.panel(panel(ui, &["DemoMapMenu"]));
        menu.is_ok_and(|menu| menu.geometry.visible)
    };
    let title = screen.middle_of(&["DemoMapMenu", "ContextMenuBody"]);
    let map = screen.middle_of(&["DemoMapMenu", "DemoMap"]);
    let opened = is_open(&screen);
    for from in [title, map] {
        drag(&mut screen, from, 120);
        seen.push(yaw(&screen));
    }
    expect(
        (opened, is_open(&screen), seen),
        Expected::contract(
            "the hero stays, and so does the menu",
            (true, true, vec![0.0; 6]),
        ),
    );
}

/// In the game a hero is as the player left them until another one comes onto the page.
#[test]
fn a_hero_stays_turned_until_another_one_comes() {
    let _gpu = super::gpu_permit();
    let mut screen = page_of_axe();
    let mut seen = Vec::new();
    let steps: [(&str, &[&[&str]]); 5] = [
        ("about", &[ABOUT]),
        ("loadout", &[LOADOUT]),
        (
            "grid and back",
            &[&["TopBarHeroes"], &["HeroGrid", &hero_card(HeroId::AXE)]],
        ),
        ("next", &[NEXT]),
        ("previous", &[PREVIOUS]),
    ];
    drag(&mut screen, BESIDE, 100);
    for (step, presses) in steps {
        for press in presses {
            screen.click(press, 40);
        }
        screen.hand(Gesture::Move, NOWHERE);
        wait(&mut screen, 60);
        let (unit, yaw) = turned(&screen).expect("a hero is shown");
        seen.push((step, unit == "npc_dota_hero_axe", yaw));
    }
    expect(
        seen,
        Expected::contract(
            "build 7029: the hero of the text looks ahead, and so does one who comes anew",
            vec![
                ("about", true, 0.0),
                ("loadout", true, 50.0),
                ("grid and back", true, 50.0),
                ("next", false, 0.0),
                ("previous", true, 0.0),
            ],
        ),
    );
}

/// These start a browser. Gates find them by the name of this module.
mod chromium {
    use super::*;
    use crate::scenarios::screen::look_at_page;
    use gemdota2_testkit::capture::PlayedPage;

    fn picture(page: &mut PlayedPage, yaw: &str) -> Vec<[u8; 3]> {
        look_at_page(page, &format!("hero_turned_by_{yaw}"), SCREEN)(HERO)
    }

    /// The hero of a page breathes at another moment than the one of the screen beside it, which is
    /// therefore looked at several times.
    #[test]
    fn a_hero_turns_on_a_page_as_far_as_on_the_desktop() {
        const YAWS: [&str; 4] = ["0", "50", "90", "minus_50"];
        let _gpu = super::super::gpu_permit();
        let pack = menu_pack_dir(native_harness());
        let mut page = PlayedPage::open(pack, "", SCREEN).expect("open the menu in a browser");
        let mut twin = Screen::with_menu(pack, SCREEN);
        let axe = hero_card(HeroId::AXE);
        for press in [&["TopBarHeroes"][..], &["HeroGrid", &axe]] {
            page.click(twin.middle_of(press)).expect("click");
            page.frames(40).expect("let the page change");
            twin.click(press, 40);
        }
        twin.hand(Gesture::Move, NOWHERE);
        wait(&mut twin, 240);
        page.frames(240).expect("let the hero enter");
        let breaths = |twin: &mut Screen| {
            [(); 8].map(|()| {
                wait(twin, 25);
                twin.colours(HERO)
            })
        };
        let mut ours = vec![picture(&mut page, YAWS[0])];
        let mut wanted = vec![breaths(&mut twin)];
        for (by, name) in [100, 80, -280].into_iter().zip(&YAWS[1..]) {
            let to = [BESIDE[0].strict_add_signed(by), BESIDE[1]];
            page.drag(BESIDE, to).expect("drag the hero");
            page.point(NOWHERE).expect("move the pointer away");
            page.frames(120).expect("let the hero come to rest");
            drag(&mut twin, BESIDE, by);
            ours.push(picture(&mut page, name));
            twin.save(&format!("beside_hero_turned_by_{name}"));
            wanted.push(breaths(&mut twin));
        }
        let nearest = ours.iter().map(|shown| {
            let apart = wanted.iter().map(|breaths| {
                let apart = breaths.iter().map(|wanted| difference(shown, wanted));
                apart.fold(f32::INFINITY, f32::min)
            });
            let nearest = apart.enumerate().min_by(|(_, a), (_, b)| a.total_cmp(b));
            YAWS[nearest.expect("four pictures").0]
        });
        expect(
            (
                nearest.collect::<Vec<_>>(),
                page.errors().expect("read the console"),
            ),
            Expected::contract("each looks most like its twin", (YAWS.to_vec(), vec![])),
        );
    }
}
