//! The screens of the menu as a player opens them, beside the same screens of build 7029: where text
//! stands, what a pressed filter looks like, and the page of a hero. On native Vulkan and in headless
//! Chromium WebGPU.
use super::deterministic_capture::{capture_out_dir, native_harness};
use dotaoss_proto::HeroId;
use gemdota2_cooker::{CookOptions, HeroSelection, MapChoice};
use gemdota2_testkit::{
    Expected,
    capture::{
        CaptureBackend, FrameCapture, FrameSpec, NativeHarness, PanelSnapshot, ParityPolicy,
        WebHarness, compare_captures,
        menus::{MENU_STAGES, SHOWN_HEROES},
        save_capture_pair, save_comparison_artifacts,
    },
    expect,
};
use std::{path::PathBuf, sync::OnceLock};

/// A pack with everything the menu shows of a few heroes.
pub(super) fn menu_pack_dir(native: &NativeHarness) -> &'static PathBuf {
    static PACK: OnceLock<PathBuf> = OnceLock::new();
    PACK.get_or_init(|| {
        let heroes = HeroSelection::List(SHOWN_HEROES.map(str::to_owned).to_vec());
        let dota_dir = gemdota2_testkit::resolve_dota_dir();
        let mut options = CookOptions::for_map(dota_dir, MapChoice::Demo, heroes);
        options.tier = native.asset_tier();
        options.include_all_units = false;
        super::pack_cache::ensure_dual_pack(&options)
    })
}

fn specs(native: &NativeHarness) -> Vec<FrameSpec> {
    let pack = menu_pack_dir(native);
    MENU_STAGES.iter().map(|stage| stage.spec(pack)).collect()
}

/// The frames of all stages on native Vulkan, drawn once for every test that looks at them.
fn frames() -> &'static [FrameCapture] {
    static FRAMES: OnceLock<Vec<FrameCapture>> = OnceLock::new();
    FRAMES.get_or_init(|| {
        let native = native_harness();
        let specs = specs(native);
        let _gpu = super::gpu_permit();
        let frames = native.capture_batch(&specs).expect("capture the menu");
        if let Some(out) = capture_out_dir() {
            for (stage, frame) in MENU_STAGES.iter().zip(&frames) {
                let name = format!("menu_{}", stage.id);
                save_capture_pair(&out.join("single"), &name, frame).expect("write the picture");
            }
        }
        frames
    })
}

fn frame(id: &str) -> &'static FrameCapture {
    let mut named = MENU_STAGES.iter().zip(frames());
    let found = named.find(|(stage, _)| stage.id == id);
    found.expect("a known stage").1
}

fn panel<'a>(frame: &'a FrameCapture, id: &str) -> &'a PanelSnapshot {
    let mut shown = frame.ui.panels.iter().filter(|panel| panel.visible);
    let found = shown.find(|panel| panel.id == id);
    found.unwrap_or_else(|| panic!("{id} is on the screen"))
}

/// The brightest colour in the middle of a panel: the ink of an icon. Buttons lean, so the corners of
/// one lie over its neighbour.
fn ink(frame: &FrameCapture, panel: &PanelSnapshot) -> [u8; 3] {
    let [x, y, width, height] = panel.rect_q6.map(|edge| (edge / 64) as usize);
    let [x, width] = [x + width / 4, width / 2];
    let across = frame.meta.viewport[0] as usize;
    let pixels = (y..y + height).flat_map(|row| {
        let line = &frame.rgba8[4 * (row * across + x)..][..4 * width];
        line.as_chunks::<4>()
            .0
            .iter()
            .map(|&[r, g, b, _]| [r, g, b])
    });
    pixels
        .max_by_key(|colour| colour.map(u32::from).iter().sum::<u32>())
        .expect("a panel with pixels")
}

/// The stylesheet of the grid washes a filter in `#616d7e`, and one that is on in `#c5dcff`. The
/// game shows both to the letter.
#[test]
fn a_filter_that_is_on_stands_out_as_in_the_game() {
    const OFF: [u8; 3] = [0x61, 0x6d, 0x7e];
    const ON: [u8; 3] = [0xc5, 0xdc, 0xff];
    let near = |colour: [u8; 3], wanted: [u8; 3]| {
        colour.iter().zip(wanted).all(|(&a, b)| a.abs_diff(b) <= 2)
    };
    let filters = [
        ("CarryButton", true),
        ("SupportButton", false),
        ("Complexity1Button", true),
        ("Complexity2Button", false),
        ("MeleeButton", true),
        ("RangedButton", false),
    ];
    let mut wrong = Vec::new();
    for (stage, pressed) in [("heroes", false), ("heroes_filtered", true)] {
        let frame = frame(stage);
        for (id, on) in filters {
            let shown = ink(frame, panel(frame, id));
            if !near(shown, if on && pressed { ON } else { OFF }) {
                wrong.push(format!("{stage} {id} {shown:?}"));
            }
        }
    }
    expect(
        wrong,
        Expected::contract(
            "filters have the colours of the stylesheet",
            Vec::<String>::new(),
        ),
    );
}

/// What shines of the gear of the settings: its first and last column, its first row, and the brightest
/// colour of each of its rows. The wood behind it is brown and dark, and the gear a bluish grey.
fn gear(stage: &str) -> ([usize; 2], usize, Vec<[u8; 3]>) {
    let frame = frame(stage);
    let [left, top, width, height] = rect(frame, "DOTASettingsRebornButton").map(|v| v as usize);
    let across = frame.meta.viewport[0] as usize;
    let mut lit = Vec::new();
    for y in top..top + height {
        for x in left..left + width {
            let at = 4 * (y * across + x);
            let [r, g, b] = [0, 1, 2].map(|channel| frame.rgba8[at + channel]);
            if b >= 0x30 && b >= r {
                lit.push((y, x, [r, g, b]));
            }
        }
    }
    let columns = lit.iter().map(|(_, x, _)| *x);
    let (first, last) = (columns.clone().min(), columns.max());
    let rows = lit.chunk_by(|a, b| a.0 == b.0);
    let colours = rows.clone().map(|row| {
        let colours = row.iter().map(|(.., colour)| *colour);
        let brightest = colours.max_by_key(|colour| colour.map(u32::from).iter().sum::<u32>());
        brightest.expect("a row with a pixel")
    });
    let columns = [first, last].map(|column| column.expect("a gear"));
    (columns, lit[0].0, colours.collect())
}

/// Build 7029 was filmed with the gear at rest, under the pointer and held down. The game spreads its
/// brush over the whole button and we over the picture alone. So the two agree in the middle row, and
/// above and below it only in which end is the brighter one. In the game the row of buttons is a little
/// taller, for one that is hidden, and the gear stands up to two pixels lower.
#[test]
fn the_gear_of_the_settings_has_the_size_and_the_middle_colour_of_the_game() {
    // The columns it takes, its first row below the top of the bar, the number of its rows, the colour of
    // the middle one, and whether it is brighter above than below.
    let filmed = [
        ("settings_gear", [66, 89], 18, 25, [0x56, 0x5b, 0x62], true),
        (
            "settings_gear_pointed",
            [65, 90],
            18,
            25,
            [0x8a, 0x92, 0x9c],
            true,
        ),
        (
            "settings_gear_pressed",
            [66, 89],
            18,
            24,
            [0x5c, 0x62, 0x69],
            false,
        ),
    ];
    let mut wrong = Vec::new();
    for (stage, columns, first, rows, colour, from_above) in filmed {
        let (across, top, shown) = gear(stage);
        println!(
            "{stage}: {across:?}, {} rows from {top} on, {shown:x?}",
            shown.len()
        );
        let middle = shown.len() / 2;
        let light = |row: usize| shown[row].map(u32::from).iter().sum::<u32>();
        let (above, below) = (light(middle - 10), light(middle + 10));
        let apart = shown[middle].iter().zip(colour).map(|(a, b)| a.abs_diff(b));
        let is_as_filmed = across == columns
            && top.abs_diff(first) <= 2
            && shown.len().abs_diff(rows) <= 1
            && apart.max() <= Some(8)
            && above != below
            && (above > below) == from_above;
        if !is_as_filmed {
            wrong.push(stage);
        }
    }
    expect(
        wrong,
        Expected::contract("each is as it was filmed", Vec::<&str>::new()),
    );
}

/// A filter turns the heroes that it leaves out dark and grey: in the game the brightest red on the
/// cards of Shadow Fiend and Queen of Pain goes from 201 to about 50. By the cards alone, half clear, it
/// would be 150.
#[test]
fn heroes_that_a_filter_leaves_out_are_dark_and_grey() {
    let brightest_red = |stage: &str, hero: HeroId| {
        let frame = frame(stage);
        let across = frame.meta.viewport[0] as usize;
        let card = gemdota2_testkit::hero_card(hero);
        let [x, y, width, height] = rect(frame, &card).map(|edge| edge as usize);
        let rows = (y + 3..y + height - 3).map(|row| {
            let line = &frame.rgba8[4 * (row * across + x + 3)..];
            line[..4 * (width - 6)].as_chunks::<4>().0
        });
        let mut reds: Vec<u8> = rows.flatten().map(|pixel| pixel[0]).collect();
        reds.sort_unstable();
        reds[reds.len() * 99 / 100]
    };
    let heroes = [HeroId::SHADOW_FIEND, HeroId::QUEEN_OF_PAIN];
    let shown = heroes.map(|hero| {
        let [before, after] = ["heroes", "heroes_filtered"].map(|stage| brightest_red(stage, hero));
        (before > 180, after < 75)
    });
    expect(
        shown,
        Expected::contract(
            "bright before the filter and dark after it",
            [(true, true); 2],
        ),
    );
}

/// What the body on a hero page is doing.
fn activities(stage: &str) -> Vec<&str> {
    let regions = frame(stage).ui.scene_panel_regions.iter();
    let named = regions.filter(|region| region.panel_id == "FocusedHeroSetPreview");
    named
        .flat_map(|region| region.activities.iter().map(String::as_str))
        .collect()
}

#[test]
fn a_hero_comes_onto_its_page_as_on_spawning_and_then_stands_there() {
    expect(
        ["loadout_bane_enters", "loadout_bane"].map(activities),
        Expected::contract(
            "build 7029: the page of a hero plays its spawn, then its stance of the loadout",
            [vec!["ACT_DOTA_SPAWN"], vec!["ACT_DOTA_LOADOUT"]],
        ),
    );
}

/// Left, top, width and height of a panel in pixels.
fn rect(frame: &FrameCapture, id: &str) -> [f32; 4] {
    panel(frame, id).rect_q6.map(|edge| edge as f32 / 64.0)
}

#[test]
fn heroes_stand_by_their_attribute_and_there_is_no_order_to_choose() {
    let orders = ["heroes", "draft_pointed"].map(|stage| {
        let panels = frame(stage).ui.panels.iter();
        let shown = panels.filter(|panel| panel.visible && panel.id.contains("Arrange"));
        shown.count()
    });
    expect(
        orders,
        Expected::contract("no control for the order of heroes", [0, 0]),
    );
}

/// The body of a hero is drawn as large as it is shown, or it would be blurred or in blocks.
#[test]
fn a_hero_is_drawn_pixel_for_pixel_on_its_page() {
    let sides = [
        ("loadout_axe", "FocusedHeroSetPreview"),
        ("loadout_bane", "FocusedHeroSetPreview"),
        ("about_axe", "AboutHeroScenePanel"),
    ]
    .map(|(stage, id)| {
        let frame = frame(stage);
        let [_, _, width, height] = rect(frame, id);
        let regions = frame.ui.scene_panel_regions.iter();
        let mut drawn = regions.filter(|region| region.panel_id == id);
        let drawn = drawn.next().expect("a hero is drawn").atlas_rect;
        [width - drawn[2] as f32, height - drawn[3] as f32].map(|by| by.abs() <= 1.0)
    });
    expect(
        sides,
        Expected::contract("as many pixels as the panel has", [[true; 2]; 3]),
    );
}

/// The photograph behind a hero on its page, where neither the hero nor text stands.
fn backdrop(stage: &str) -> Vec<[u8; 3]> {
    const CLEAR: [usize; 4] = [1300, 150, 500, 150];
    let frame = frame(stage);
    let [x, y, width, height] = CLEAR;
    let across = frame.meta.viewport[0] as usize;
    let rows = (y..y + height).map(|y| &frame.rgba8[4 * (y * across + x)..][..4 * width]);
    let pixels = rows.flat_map(|row| row.as_chunks::<4>().0);
    pixels.map(|&[r, g, b, _]| [r, g, b]).collect()
}

#[test]
fn each_hero_has_the_backdrop_of_its_own_on_its_page() {
    let [axe, bane] = ["loadout_axe", "loadout_bane"].map(backdrop);
    let differ = |a: &[[u8; 3]], b: &[[u8; 3]]| {
        let pairs = a.as_flattened().iter().zip(b.as_flattened());
        pairs.map(|(a, b)| u32::from(a.abs_diff(*b))).sum::<u32>() as usize / (3 * a.len())
    };
    let is_plain = |colours: &[[u8; 3]]| colours.iter().all(|colour| *colour == colours[0]);
    expect(
        (differ(&axe, &bane) >= 4, is_plain(&axe), is_plain(&bane)),
        Expected::contract("two photographs", (true, false, false)),
    );
}

/// What is around a hero in the portrait of its About page: the mean colour of small squares above the
/// hero, left, right and in the middle, and of one under it.
fn about_ground(stage: &str) -> [[f32; 3]; 4] {
    const SIDE: usize = 20;
    let frame = frame(stage);
    let across = frame.meta.viewport[0] as usize;
    [[290, 280], [500, 280], [700, 280], [720, 875]].map(|[x, y]| {
        let rows = (y..y + SIDE).map(|y| &frame.rgba8[4 * (y * across + x)..][..4 * SIDE]);
        let pixels = rows.flat_map(|row| row.as_chunks::<4>().0);
        let sum = pixels.fold([0.0; 3], |sum: [f32; 3], pixel| {
            std::array::from_fn(|channel| sum[channel] + f32::from(pixel[channel]))
        });
        sum.map(|channel| channel / (SIDE * SIDE) as f32)
    })
}

/// The stock sheet has a picture for each hero, washed in black at 85%. These are its colours on the
/// screen of build 7029.
#[test]
fn a_hero_has_the_ground_of_the_game_on_its_about_page() {
    let measured = [
        (
            "about_axe",
            [
                [5.0, 1.0, 2.0],
                [5.4, 1.0, 3.0],
                [3.8, 1.0, 2.1],
                [8.1, 1.0, 1.8],
            ],
        ),
        (
            "about_batrider",
            [
                [13.5, 2.6, 0.0],
                [22.2, 4.2, 0.0],
                [12.2, 2.2, 0.0],
                [8.7, 1.0, 0.0],
            ],
        ),
    ];
    let off = measured.map(|(stage, wanted)| {
        let shown = about_ground(stage);
        let pairs = shown.as_flattened().iter().zip(wanted.as_flattened());
        let off = pairs.map(|(a, b)| (a - b).abs()).fold(0.0, f32::max);
        if off <= 1.0 {
            String::new()
        } else {
            format!("{stage} {shown:?}")
        }
    });
    expect(
        off,
        Expected::contract(
            "the colours of the game to within one of 255",
            ["", ""].map(String::from),
        ),
    );
}

/// The portrait of the About page is higher than wide. Axe stands in it as large as in the game, where
/// his feet are at the 868th row of pixels; were he filmed by the width they would be at the 797th.
#[test]
fn a_hero_stands_in_its_about_portrait_as_large_as_in_the_game() {
    const INSIDE: [usize; 4] = [284, 264, 456, 634];
    let frame = frame("about_axe");
    let across = frame.meta.viewport[0] as usize;
    let [x, y, width, height] = INSIDE;
    let has_hero = |&row: &usize| {
        let pixels = &frame.rgba8[4 * (row * across + x)..][..4 * width];
        let bright = pixels.as_chunks::<4>().0.iter();
        let bright = bright.filter(|[r, g, b, _]| *r.max(g).max(b) > 45);
        bright.count() > width / 50
    };
    let feet = (y..y + height).rev().find(has_hero).expect("a hero");
    expect(
        feet.abs_diff(868) <= 4,
        Expected::contract("Axe's feet where the game has them", true),
    );
}

/// These start a browser. Gates find them by the name of this module.
mod chromium {
    use super::*;

    #[test]
    fn the_menu_looks_alike_on_native_vulkan_and_chromium_webgpu() {
        let native = native_harness();
        let specs = specs(native);
        let frames = frames();
        let out = capture_out_dir();
        let _gpu = super::super::gpu_permit();
        let web = WebHarness::discover().expect("Chromium WebGPU harness");
        let web = web
            .capture_batch(&specs)
            .expect("capture the menu in the browser");
        let mut failures = Vec::new();
        for ((stage, native), web) in MENU_STAGES.iter().zip(frames).zip(&web) {
            let compared = compare_captures(native, web, &ParityPolicy::native_vs_web());
            if let Some(out) = &out {
                let name = format!("menu_{}", stage.id);
                save_comparison_artifacts(out, &name, native, web, &compared)
                    .expect("write the comparison");
            }
            let failed = compared.failures.iter();
            failures.extend(failed.map(|why| format!("{}: {why}", stage.id)));
        }
        expect(
            failures,
            Expected::contract(
                "the browser draws the same menu as the desktop",
                Vec::<String>::new(),
            ),
        );
    }
}
