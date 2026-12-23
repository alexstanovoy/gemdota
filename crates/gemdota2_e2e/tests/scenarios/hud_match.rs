//! What the HUD tells of a whole match: the bars over units of each kind and the feed of kills, on
//! native Vulkan and in headless Chromium WebGPU, at the places build 7029 was filmed.
use super::deterministic_capture::{capture_out_dir, native_harness};
use gemdota2_cooker::{inspect_replay, options_from_replay};
use gemdota2_scratch::Scratch;
use gemdota2_testkit::{
    Expected,
    capture::{
        CaptureBackend, FrameCapture, FrameSpec, NativeHarness, ParityPolicy, WebHarness,
        compare_captures,
        hud_match::{self, HudStage},
        save_capture_pair, save_comparison_artifacts,
    },
    expect,
};
use std::{fs, path::PathBuf, sync::OnceLock};

fn pack_dir(native: &NativeHarness) -> &'static PathBuf {
    static PACK: OnceLock<PathBuf> = OnceLock::new();
    PACK.get_or_init(|| {
        let scratch = Scratch::new("hud_match_inspect");
        let path = scratch.join("match.drp");
        fs::write(&path, hud_match::replay()).expect("write the recording");
        let summary = inspect_replay(&path).expect("inspect the recording");
        let mut options = options_from_replay(gemdota2_testkit::resolve_dota_dir(), &summary);
        options.tier = native.asset_tier();
        options.skip_mips = 0;
        options.include_all_units = false;
        super::pack_cache::ensure_dual_pack(&options)
    })
}

fn specs(native: &NativeHarness) -> Vec<FrameSpec> {
    let pack = pack_dir(native);
    HudStage::ALL.map(|stage| stage.spec(pack)).to_vec()
}

/// The frames of all stages on native Vulkan, drawn once for every test that looks at them.
fn frames() -> &'static [FrameCapture] {
    static FRAMES: OnceLock<Vec<FrameCapture>> = OnceLock::new();
    FRAMES.get_or_init(|| {
        let native = native_harness();
        let specs = specs(native);
        let _gpu = super::gpu_permit();
        let frames = native.capture_batch(&specs).expect("capture the match");
        if let Some(out) = capture_out_dir() {
            for (stage, frame) in HudStage::ALL.iter().zip(&frames) {
                save_capture_pair(&out.join("single"), stage.id(), frame)
                    .expect("write the picture");
            }
        }
        frames
    })
}

fn frame(stage: HudStage) -> &'static FrameCapture {
    let place = HudStage::ALL.iter().position(|&other| other == stage);
    &frames()[place.expect("a stage")]
}

/// The bars of a frame of these kinds: the kind, the name over it and how big it is in pixels.
fn bars(stage: HudStage, kinds: &[&str]) -> Vec<(String, Option<String>, [i32; 2])> {
    let plates = frame(stage).ui.world_plates.iter();
    let mut found: Vec<_> = plates
        .filter(|plate| kinds.contains(&plate.class.as_str()))
        .map(|plate| {
            let [_, _, width, height] = plate.frame_q6.map(|side| side / 64);
            (plate.class.clone(), plate.name.clone(), [width, height])
        })
        .collect();
    found.sort();
    found
}

/// A bear has the bar of a hero without a name, a tombstone one of eight hits, a ward of two and
/// each of the zombies that rise at the tombstone one.
#[test]
fn each_unit_on_the_ground_has_the_bar_the_game_gives_its_kind() {
    let row =
        |kind: &str, name: Option<&str>, size| (kind.to_owned(), name.map(str::to_owned), size);
    expect(
        bars(
            HudStage::Units,
            &[
                "PlateAllyHero",
                "PlateEnemyHero",
                "PlatePipsAlly",
                "PlatePipsEnemy",
            ],
        ),
        Expected::contract(
            "the bear, the druid, the foe, the ward, three zombies and the tombstone",
            vec![
                row("PlateAllyHero", None, [102, 17]),
                row("PlateAllyHero", Some("Lone Druid"), [102, 17]),
                row("PlateEnemyHero", Some("Undying"), [102, 16]),
                row("PlatePipsAlly", None, [30, 7]),
                row("PlatePipsEnemy", None, [16, 7]),
                row("PlatePipsEnemy", None, [16, 7]),
                row("PlatePipsEnemy", None, [16, 7]),
                row("PlatePipsEnemy", None, [90, 7]),
            ],
        ),
    );
}

#[test]
fn roshan_has_a_wide_bar_and_what_nobody_can_hurt_has_none() {
    let kinds = [
        "PlateBoss",
        "PlateBarracksAlly",
        "PlateAncientAlly",
        "PlatePipsAlly",
    ];
    let row = |kind: &str, size| (kind.to_owned(), None, size);
    expect(
        (bars(HudStage::Roshan, &kinds), bars(HudStage::Base, &kinds)),
        Expected::contract(
            "Roshan in the pit; in the base only two couriers",
            (
                vec![row("PlateBoss", [221, 9])],
                vec![row("PlatePipsAlly", [30, 7]); 2],
            ),
        ),
    );
}

/// The colour of each row of the health and of the mana under it in the bar of a kind with this
/// name over it: the middle one of the pixels in the left part of the bar, which is full.
fn rows(stage: HudStage, kind: &str, name: Option<&str>) -> Vec<[u8; 3]> {
    let frame = frame(stage);
    let mut plates = frame.ui.world_plates.iter();
    let plate = plates
        .find(|plate| plate.class == kind && plate.name.as_deref() == name)
        .expect(kind);
    let [x, y, _, height] = plate.frame_q6.map(|side| (side / 64) as usize);
    let across = frame.image.width as usize;
    let row = |line: usize| {
        let mut pixels: Vec<[u8; 3]> = (x + 4..x + 24)
            .map(|column| (line * across + column) * 4)
            .map(|at| [0, 1, 2].map(|part| frame.rgba8[at + part]))
            .collect();
        pixels.sort_by_key(|pixel| pixel.iter().map(|part| u32::from(*part)).sum::<u32>());
        pixels[pixels.len() / 2]
    };
    let is_lit = |row: &[u8; 3]| row.iter().any(|part| *part > 80);
    (y..y + height).map(row).filter(is_lit).collect()
}

/// Each row of a bar has the colour the same row has in build 7029: the shades of health from the
/// top down, and flat mana that begins half a pixel down.
#[test]
fn the_bars_have_the_shades_of_the_game_row_by_row() {
    let mana = [
        [39, 62, 135],
        [78, 119, 247],
        [79, 120, 250],
        [79, 120, 249],
    ];
    let ally = [
        [118, 230, 56],
        [111, 218, 52],
        [106, 210, 50],
        [96, 191, 44],
        [94, 186, 44],
        [92, 182, 42],
        [90, 180, 41],
        [87, 170, 40],
    ];
    let foe = [
        [227, 56, 0],
        [214, 52, 0],
        [206, 50, 0],
        [187, 45, 0],
        [184, 43, 0],
        [181, 42, 0],
        [177, 41, 0],
        [170, 39, 0],
    ];
    let boss = [
        [212, 61, 2],
        [159, 43, 1],
        [143, 37, 1],
        [120, 31, 1],
        [103, 24, 1],
        [85, 17, 0],
    ];
    let hero = |health: [[u8; 3]; 8]| [&health[..], &mana[..]].concat();
    let bars = [
        (
            HudStage::Units,
            "PlateEnemyHero",
            Some("Undying"),
            hero(foe),
        ),
        (
            HudStage::Units,
            "PlateAllyHero",
            Some("Lone Druid"),
            hero(ally),
        ),
        (HudStage::Roshan, "PlateBoss", None, boss.to_vec()),
    ];
    for (stage, kind, name, wanted) in bars {
        let seen = rows(stage, kind, name);
        println!("{kind}: {seen:?}");
        let is_near = |(seen, wanted): (&[u8; 3], &[u8; 3])| {
            (0..3).all(|part| seen[part].abs_diff(wanted[part]) <= 18)
        };
        expect(
            (
                kind,
                seen.len(),
                seen.iter()
                    .zip(&wanted)
                    .filter(|pair| !is_near(*pair))
                    .count(),
            ),
            Expected::contract("as many rows, each of its shade", (kind, wanted.len(), 0)),
        );
    }
}

/// The columns of a part of a frame, `[x, y, width, height]`, that have a pixel of a colour.
fn columns(stage: HudStage, [x, y, width, height]: [usize; 4], colour: [u8; 3]) -> Vec<usize> {
    let frame = frame(stage);
    let row = frame.image.width as usize;
    let is_near = |pixel: &[u8]| (0..3).all(|part| pixel[part].abs_diff(colour[part]) < 24);
    let has = |column: usize| {
        (y..y + height).any(|line| is_near(&frame.rgba8[(line * row + column) * 4..][..3]))
    };
    (x..x + width).filter(|&column| has(column)).collect()
}

/// The pixels of the minimap within `half` of a place of the world.
fn on_minimap(stage: HudStage, [x, y]: [i32; 2], half: i32) -> Vec<[u8; 3]> {
    let frame = frame(stage);
    let map = frame.ui.panels.iter().find(|panel| panel.id == "minimap");
    let [left, top, width, height] = map
        .expect("the minimap")
        .rect_q6
        .map(|side| side as f32 / 64.0);
    let [min_x, min_y, span_x, span_y] = frame.view.fog_bounds;
    let across = left + (x as f32 - min_x) / span_x * width;
    let down = top + (min_y + span_y - y as f32) / span_y * height;
    let [across, down] = [across, down].map(|side| side.round() as i32);
    let row = frame.image.width as usize;
    let spots = (down - half..=down + half)
        .flat_map(|line| (across - half..=across + half).map(move |column| [column, line]));
    let pixel = |[column, line]: [i32; 2]| {
        let at = (line as usize * row + column as usize) * 4;
        [0, 1, 2].map(|part| frame.rgba8[at + part])
    };
    spots.map(pixel).collect()
}

/// The marks of the minimap are those build 7029 has on the same map: Roshan in red, the secret
/// shops in white or, in the fog, grey, no camp of neutrals, and a rune that nobody has seen yet.
#[test]
fn the_minimap_marks_what_the_game_marks_and_no_camps() {
    let map = dotaoss_core::map_of(dotaoss_proto::MapId::DOTA);
    let whole = |at: dotaoss_proto::Vec2| [at.x.to_int(), at.y.to_int()];
    let count = |stage, at, half, is_it: fn(&[u8; 3]) -> bool| {
        on_minimap(stage, at, half)
            .iter()
            .filter(|pixel| is_it(pixel))
            .count()
    };
    let is_red: fn(&[u8; 3]) -> bool = |[r, g, b]| *r > 120 && *g < 40 && *b < 40;
    let is_white: fn(&[u8; 3]) -> bool = |pixel| pixel.iter().all(|part| *part > 200);
    let is_grey: fn(&[u8; 3]) -> bool =
        |[r, g, b]| *r > 95 && r.abs_diff(*b) < 12 && r.abs_diff(*g) < 12;
    let is_orange: fn(&[u8; 3]) -> bool = |[r, g, b]| *r > 180 && *g > 90 && *b < 90;
    let roshan = count(
        HudStage::Roshan,
        whole(dotaoss_core::ROSHAN_DAY_PIT),
        8,
        is_red,
    );
    let shops = map
        .secret_shops
        .iter()
        .map(|shop| count(HudStage::Units, whole(shop.pos), 6, is_grey));
    let shops: Vec<_> = shops.collect();
    let camps = map
        .camps
        .iter()
        .map(|camp| count(HudStage::Units, whole(camp.pos), 2, is_white));
    let camps: usize = camps.sum();
    let bounties = map
        .rune_spots
        .iter()
        .filter(|spot| spot.kind != dotaoss_core::RuneSpotKind::River);
    let bounties = bounties.map(|spot| count(HudStage::Units, whole(spot.at), 6, is_orange));
    let bounties: Vec<_> = bounties.collect();
    println!("Roshan {roshan}, shops {shops:?}, camps {camps}, bounties {bounties:?}");
    expect(
        (
            roshan > 60,
            shops.iter().all(|grey| *grey > 8),
            camps < 5,
            bounties.iter().all(|orange| *orange > 10),
        ),
        Expected::contract("as in the pictures of the game", (true, true, true, true)),
    );
}

/// The feed names the players in their colours, as the top bar has them, and leaves some room
/// before the gold.
#[test]
fn a_kill_is_told_in_the_colours_of_the_players_with_a_gap_before_the_gold() {
    let feed = [0, 730, 300, 60];
    let of = |colour| columns(HudStage::Feed, feed, colour);
    let (killer, victim) = (of([52, 118, 255]), of([254, 134, 194]));
    let gold = of([255, 216, 38]);
    let ends = |columns: &[usize]| (columns.first().copied(), columns.last().copied());
    let gap = ends(&gold)
        .0
        .zip(ends(&victim).1)
        .map(|(gold, name)| gold - name);
    expect(
        (
            killer.len() > 10,
            victim.len() > 10,
            ends(&killer).1 < ends(&victim).0,
            gap.is_some_and(|gap| (4..=12).contains(&gap)),
        ),
        Expected::contract(
            "the killer in blue, the victim in pink, and the gold some pixels on",
            (true, true, true, true),
        ),
    );
}

/// These start a browser. Gates find them by the name of this module.
mod chromium {
    use super::*;

    #[test]
    fn the_hud_of_a_match_looks_alike_on_native_vulkan_and_chromium_webgpu() {
        let native = native_harness();
        let specs = specs(native);
        let frames = frames();
        let out = capture_out_dir();
        let _gpu = super::super::gpu_permit();
        let web = WebHarness::discover().expect("Chromium WebGPU harness");
        let web = web
            .capture_batch(&specs)
            .expect("capture the match in the browser");
        let mut failures = Vec::new();
        for ((stage, native), web) in HudStage::ALL.iter().zip(frames).zip(&web) {
            let compared = compare_captures(native, web, &ParityPolicy::native_vs_web());
            if let Some(out) = &out {
                save_comparison_artifacts(out, stage.id(), native, web, &compared)
                    .expect("write the comparison");
            }
            let told = compared.failures.iter();
            failures.extend(told.map(|why| format!("{}: {why}", stage.id())));
        }
        expect(
            failures,
            Expected::contract(
                "the browser draws the same bars, map and feed as the desktop",
                Vec::<String>::new(),
            ),
        );
    }
}
