//! The attributes of a hero in windows of sizes that are no fraction of 1080p, where edges of panels fall
//! between pixels and in their middles.
use super::{
    hud_heroes::{demo_pack_dir, expect_that, panel},
    screen::Screen,
};
use dotaoss_proto::HeroId;
use gemdota2_engine::api::Gesture;
use gemdota2_testkit::hero_card;
use gemdota2_ui::{Panel, PanelId};

const WINDOWS: [[u32; 2]; 5] = [
    [1280, 720],
    [1440, 900],
    [1600, 900],
    [1920, 1000],
    [1366, 768],
];

fn rest(screen: &mut Screen) {
    screen.hand(Gesture::Move, [2, screen.size[1] / 2]);
    for _ in 0..30 {
        screen.settle();
    }
}

fn light(colour: [u8; 3]) -> i32 {
    colour.iter().map(|&part| i32::from(part)).sum()
}

/// In how many of a hundred lines beside a panel the pixels on its left edge are brighter or darker than
/// those on both sides of them. A line that is drawn there is so in all of them, and what is behind the
/// panel hardly ever.
fn line_on_the_left(screen: &Screen, id: PanelId) -> usize {
    let ui = screen.ui();
    let bounds = ui
        .panel(id)
        .expect("a panel that was found")
        .geometry
        .bounds();
    let [left, top, _, height] = ui
        .viewport()
        .physical(bounds)
        .map(|edge| (edge.raw() as usize + 32) / 64);
    let from = left.max(3) - 3;
    let height = height.min(screen.size[1] as usize - top);
    let colours = screen.colours([from, top, 7, height]);
    let on_column = |column: usize| {
        let rows = colours.as_chunks::<7>().0.iter().filter(|row| {
            let [before, here, after] = [column - 1, column, column + 1].map(|x| light(row[x]));
            let [over, under] = [here - before, here - after];
            over.signum() == under.signum() && over.abs().min(under.abs()) > 24
        });
        100 * rows.count() / height
    };
    // The edge can be on either side of where it rounds to.
    (2..=4).map(on_column).max().expect("some columns")
}

fn with_class(screen: &Screen, class: &str) -> PanelId {
    let mut panels = screen.ui().panels().iter();
    let has_class = |panel: &&Panel| panel.classes.iter().any(|held| held == class);
    panels.find(has_class).expect("a panel of the class").id
}

/// The ground of the numbers in the bar of the hero has a border on its right alone. At 1920 by 1000 its
/// left edge falls right on the middle of a pixel.
#[test]
fn no_line_stands_left_of_the_attributes_in_the_bar_of_the_hero() {
    let _gpu = super::gpu_permit();
    for size in WINDOWS {
        let mut screen = Screen::with_menu(demo_pack_dir(), size);
        screen.play_demo(HeroId::AXE);
        rest(&mut screen);
        let [width, height] = size;
        screen.save(&format!("windowed_hud_{width}x{height}"));
        let grounds = ["stats_container_bg", "stragiint"];
        let lines = grounds.map(|name| line_on_the_left(&screen, panel(screen.ui(), &[name])));
        expect_that(
            (size, lines),
            lines.iter().all(|&share| share < 40),
            "no line on the left of the numbers",
        );
    }
}

/// The same attributes over the grid of all heroes and on the page of one.
#[test]
fn no_line_stands_left_of_the_attributes_in_the_menu() {
    let _gpu = super::gpu_permit();
    for size in WINDOWS {
        let mut screen = Screen::with_menu(demo_pack_dir(), size);
        let [width, height] = size;
        screen.click(&["TopBarHeroes"], 30);
        rest(&mut screen);
        screen.save(&format!("windowed_heroes_{width}x{height}"));
        let categories = ["Strength", "Agility", "Intelligence", "All"];
        let columns = categories.map(|name| {
            let category = panel(screen.ui(), &["HeroGrid", &format!("Category{name}")]);
            line_on_the_left(&screen, category)
        });
        screen.click(&["HeroGrid", &hero_card(HeroId::AXE)], 30);
        rest(&mut screen);
        screen.save(&format!("windowed_loadout_{width}x{height}"));
        let attributes = line_on_the_left(&screen, with_class(&screen, "HeroStatsLeftCol"));
        expect_that(
            (size, columns, attributes),
            columns.iter().chain([&attributes]).all(|&share| share < 40),
            "no line on the left of the attributes",
        );
    }
}
