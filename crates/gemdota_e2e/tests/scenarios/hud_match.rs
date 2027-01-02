//! What the HUD tells of a whole match: the bars over units of each kind and the feed of kills, on
//! native Vulkan and in headless Chromium WebGPU, at the places build 7029 was filmed.
use super::{
    deterministic_capture::{capture_out_dir, native_harness},
    duel::{Aim, Duel},
    hud_heroes::{expect_that, hero, texts},
    screen::{Screen, at},
};
use dotaoss_proto::{
    AbilityId, AbilitySlot, ActionPhase, Cheat, CheatHitDamage, ControlKind, DamageKind, DemoUnit,
    HeroId, ModifierTicks, NeutralId, SlotId, Target, Team, UnitKind, Vec2,
};
use gemdota_cooker::{inspect_replay, options_from_replay};
use gemdota_engine::api::{Action, Input};
use gemdota_scratch::Scratch;
use gemdota_testkit::{
    Expected,
    capture::{
        CaptureBackend, FrameCapture, FrameSpec, NativeHarness, ParityPolicy, WebHarness,
        compare_captures,
        hud_match::{self, HudStage},
        pips::{self, PIP_STAGES, PipStage},
        save_capture_pair, save_comparison_artifacts,
    },
    expect,
};
use gemdota_ui::{Panel, hud::WorldBars};
use std::{fs, path::PathBuf, sync::OnceLock};

/// A pack with what a recording has in it.
pub(super) fn pack_of(native: &NativeHarness, name: &str, replay: &[u8]) -> PathBuf {
    let scratch = Scratch::new(&format!("{name}_inspect"));
    let path = scratch.join("match.drp");
    fs::write(&path, replay).expect("write the recording");
    let summary = inspect_replay(&path).expect("inspect the recording");
    let mut options = options_from_replay(gemdota_testkit::resolve_dota_dir(), &summary);
    options.tier = native.asset_tier();
    options.skip_mips = 0;
    options.include_all_units = false;
    super::pack_cache::ensure_dual_pack(&options)
}

fn pack_dir(native: &NativeHarness) -> &'static PathBuf {
    static PACK: OnceLock<PathBuf> = OnceLock::new();
    PACK.get_or_init(|| pack_of(native, "hud_match", hud_match::replay()))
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
            "the bear, the druid, the foe, the ward, two zombies and the tombstone",
            vec![
                row("PlateAllyHero", None, [102, 17]),
                row("PlateAllyHero", Some("Lone Druid"), [102, 17]),
                row("PlateEnemyHero", Some("Undying"), [102, 16]),
                row("PlatePipsAlly", None, [30, 7]),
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

/// Nothing protects them once the towers before them are gone, and Dota's pictures have bars as
/// large over them.
#[test]
fn what_can_be_hurt_in_the_base_and_the_tormentor_have_the_bars_of_the_game() {
    let sizes = |stage, kind: &str| {
        let found = bars(stage, &[kind]).into_iter();
        let mut sizes: Vec<_> = found.map(|(.., size)| size).collect();
        sizes.dedup();
        sizes
    };
    expect(
        [
            sizes(HudStage::Barracks, "PlateBarracksAlly"),
            sizes(HudStage::Ancient, "PlateAncientAlly"),
            sizes(HudStage::Tormentor, "PlateBoss"),
        ],
        Expected::contract(
            "the barracks, the Ancient with the glow around its frame, and the Tormentor with \
             its shield",
            [vec![[181, 11]], vec![[447, 22]], vec![[225, 16]]],
        ),
    );
}

/// The shield of a Tormentor has a dark mark at each 1000 of its 5000 points.
#[test]
fn the_marks_on_a_shield_are_as_dark_as_in_the_game() {
    let mut plates = frame(HudStage::Tormentor).ui.world_plates.iter();
    let plate = plates.find(|plate| plate.class == "PlateBoss");
    let [left, top, width, _] = plate
        .expect("a Tormentor")
        .frame_q6
        .map(|side| side as usize / 64);
    let shield = [left + 3, top + 2, width - 6, 2];
    expect(
        columns(HudStage::Tormentor, shield, [80, 63, 26]).len(),
        Expected::contract("four marks of two columns", 8),
    );
}

/// The colour of each row of the health and of the mana under it in the bar of a kind with this
/// name over it: the middle one of the pixels in the left part of the bar, which is full. Of the bars
/// that are whole in the picture and clear of the panels it is the one nearest to whole pixels, as
/// all of the game are.
fn rows(stage: HudStage, kind: &str, name: Option<&str>) -> Vec<[u8; 3]> {
    let frame = frame(stage);
    let [across, down] = [frame.image.width, frame.image.height].map(|side| side as i32);
    let is_whole = |[x, y, width, height]: [i32; 4]| {
        x >= 0 && y >= 0 && x + width <= across && y + height <= down * 3 / 4
    };
    let plates = frame.ui.world_plates.iter();
    let plate = plates
        .filter(|plate| plate.class == kind && plate.name.as_deref() == name)
        .filter(|plate| is_whole(plate.frame_q6.map(|side| side / 64)))
        .min_by_key(|plate| plate.frame_q6[1] % 64)
        .expect(kind);
    let [x, y, _, height] = plate.frame_q6.map(|side| (side / 64) as usize);
    let row = |line: usize| {
        let mut pixels: Vec<[u8; 3]> = (x + 4..x + 24)
            .map(|column| (line * across as usize + column) * 4)
            .map(|at| [0, 1, 2].map(|part| frame.rgba8[at + part]))
            .collect();
        pixels.sort_by_key(|pixel| pixel.iter().map(|part| u32::from(*part)).sum::<u32>());
        pixels[pixels.len() / 2]
    };
    let rows: Vec<_> = (y..y + height).map(row).collect();
    let is_lit = |row: &[u8; 3]| row.iter().any(|part| *part > 80);
    if !kind.starts_with("PlateCreep") {
        return rows.into_iter().filter(is_lit).collect();
    }
    // The picture of a creep's bar has the ground above and under its black edges.
    let from_edge = rows.into_iter().skip_while(is_lit);
    let inside = from_edge.skip_while(|row| !is_lit(row));
    inside.take_while(is_lit).collect()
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
    let creep = [
        [75, 139, 54],
        [74, 133, 53],
        [64, 117, 45],
        [64, 117, 45],
        [64, 117, 45],
    ];
    let foe_creep = [
        [122, 68, 50],
        [120, 65, 49],
        [105, 57, 42],
        [105, 57, 42],
        [105, 57, 42],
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
        (HudStage::Creeps, "PlateCreepAlly", None, creep.to_vec()),
        (
            HudStage::Creeps,
            "PlateCreepEnemy",
            None,
            foe_creep.to_vec(),
        ),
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

/// How many columns and rows of the minimap around a place have a pixel that `is_it` picks.
fn extent(stage: HudStage, at: [i32; 2], is_it: impl Fn(&[u8; 3]) -> bool) -> [usize; 2] {
    let half = 8;
    let side = 2 * half as usize + 1;
    let around = on_minimap(stage, at, half);
    let has = |column: usize, row: usize| is_it(&around[row * side + column]);
    let columns = (0..side).filter(|&column| (0..side).any(|row| has(column, row)));
    let rows = (0..side).filter(|&row| (0..side).any(|column| has(column, row)));
    [columns.count(), rows.count()]
}

/// The icon of a tower is an upright square of 9 pixels with a black edge. In the pictures of build
/// 7029 the colour within it takes 6 or 7 columns and 7 rows, by day and by night.
#[test]
fn a_tower_is_as_large_on_the_minimap_as_in_the_game_by_day_and_by_night() {
    let map = dotaoss_core::map_of(dotaoss_proto::MapId::DOTA);
    let is_green = |[r, g, b]: &[u8; 3]| *g > 120 && *g > r.saturating_add(*b);
    let is_red = |[r, g, b]: &[u8; 3]| *r > 120 && *r > g.saturating_add(*b);
    // Those in the middle lane stand on a corner.
    let outer = |towers: &[(u8, u8, dotaoss_proto::Vec2)]| -> Vec<[i32; 2]> {
        let towers = towers.iter();
        let towers =
            towers.filter(|(lane, tier, _)| *lane != dotaoss_core::rules::LANE_MID && *tier < 3);
        towers
            .map(|(.., at)| [at.x.to_int(), at.y.to_int()])
            .collect()
    };
    for stage in [HudStage::Units, HudStage::Night] {
        let own = outer(map.radiant_towers).into_iter();
        let own = own.map(|at| extent(stage, at, is_green));
        let foes = outer(map.dire_towers).into_iter();
        let foes = foes.map(|at| extent(stage, at, is_red));
        let sizes: Vec<_> = own.chain(foes).collect();
        println!("{stage:?}: {sizes:?}");
        let fits = |size: &&[usize; 2]| matches!(size, [6 | 7, 7]);
        expect(
            (stage, sizes.len(), sizes.iter().filter(fits).count()),
            Expected::contract("every tower of the side lanes", (stage, 8, 8)),
        );
    }
}

/// The columns and rows that these marks take in the pictures of build 7029, counted by the same rule
/// around the same places. Two inner towers stand before their barracks, and the gate is marked at
/// the edge of the map, beyond which it is.
#[test]
fn what_stands_on_the_map_is_marked_where_and_as_large_as_in_the_game() {
    type Rule = fn(&[u8; 3]) -> bool;
    type Mark = (&'static str, HudStage, [i32; 2], Rule, [usize; 2]);
    let is_shop: Rule = |[r, g, b]| *r > 95 && r.abs_diff(*b) < 12 && r.abs_diff(*g) < 12;
    let is_red: Rule = |[r, g, b]| *r > 120 && *r > g.saturating_add(*b);
    let is_due: Rule = |[r, g, b]| *r > 85 && r.abs_diff(*b) < 4 && r.abs_diff(*g) < 4;
    let is_boss: Rule = |[r, g, b]| (110..200).contains(r) && *g < 40 && *b < 40;
    let is_light: Rule = |[r, g, b]| *r.min(g).min(b) > 130;
    // The Tormentor comes at 15:00, and nobody looks at it in the picture of the barracks.
    let (early, late) = (HudStage::Units, HudStage::Barracks);
    let chasm = [16_960, 3_008];
    let marks: [Mark; 6] = [
        (
            "the home shop of Dire",
            early,
            [15_657, 16_025],
            is_shop,
            [8, 8],
        ),
        (
            "the top inner tower",
            early,
            [12_896, 15_200],
            is_red,
            [11, 12],
        ),
        (
            "the bottom inner tower",
            early,
            [15_680, 12_700],
            is_red,
            [12, 12],
        ),
        ("the Tormentor to come", early, chasm, is_due, [6, 7]),
        (
            "the Tormentor that has come",
            late,
            chasm,
            is_boss,
            [11, 11],
        ),
        ("the upper gate", early, [6_387, 17_306], is_light, [12, 11]),
    ];
    for (what, stage, at, is_it, size) in marks {
        expect(
            (what, extent(stage, at, is_it)),
            Expected::contract("columns and rows of its colour", (what, size)),
        );
    }
}

/// By night a side sees less far, and the minimap has more fog.
#[test]
fn the_minimap_is_darker_by_night() {
    let map = dotaoss_core::map_of(dotaoss_proto::MapId::DOTA);
    let middle = map.fountains.map(|at| [at.x.to_int(), at.y.to_int()]);
    let middle = [0, 1].map(|axis| (middle[0][axis] + middle[1][axis]) / 2);
    let light = |stage| {
        let pixels = on_minimap(stage, middle, 110);
        let light = pixels.iter().flatten().map(|part| u64::from(*part));
        light.sum::<u64>() / pixels.len() as u64
    };
    let [day, night] = [HudStage::Units, HudStage::Night].map(light);
    println!("{day} by day, {night} by night");
    expect(
        night < day,
        Expected::contract("less of the map is in sight", true),
    );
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
    // Roshan is of a darker red than the towers of Dire.
    let is_red: fn(&[u8; 3]) -> bool = |[r, g, b]| (120..200).contains(r) && *g < 40 && *b < 40;
    let is_white: fn(&[u8; 3]) -> bool = |pixel| pixel.iter().all(|part| *part > 200);
    let is_grey: fn(&[u8; 3]) -> bool =
        |[r, g, b]| *r > 95 && r.abs_diff(*b) < 12 && r.abs_diff(*g) < 12;
    let is_orange: fn(&[u8; 3]) -> bool = |[r, g, b]| *r > 180 && *g > 90 && *b < 90;
    let pit = whole(dotaoss_core::ROSHAN_DAY_PIT);
    let roshan = extent(HudStage::Roshan, pit, is_red);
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
    println!("Roshan {roshan:?}, shops {shops:?}, camps {camps}, bounties {bounties:?}");
    expect(
        (
            matches!(roshan, [12 | 13, 11]),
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

    /// Where a bar falls between two pixels, the browser is to choose the same one.
    #[test]
    fn couriers_and_wards_have_the_pips_of_the_game_pixel_by_pixel_in_the_browser() {
        let pack = pack_of(native_harness(), "pips", pips::replay());
        let specs = PIP_STAGES.map(|stage| stage.spec(&pack));
        let _gpu = super::super::gpu_permit();
        let web = WebHarness::discover().expect("Chromium WebGPU harness");
        let frames = web.capture_batch(&specs);
        expect_pips_of_the_game(&frames.expect("capture the pips in the browser"));
    }
}

/// The three rows of a pip in build 7029 from left to right, by whether it is full.
fn pip_rows(is_ally: bool) -> [[[u32; 12]; 2]; 3] {
    if is_ally {
        return [
            [
                [
                    0x1f3f14, 0x244618, 0x284d1b, 0x2b521d, 0x2f5c20, 0x336024, 0x325e23, 0x2f5920,
                    0x29501c, 0x264a1a, 0x234417, 0x1e3d14,
                ],
                [
                    0x59a141, 0x62b347, 0x6dc450, 0x78d558, 0x81e65f, 0x8df968, 0x8af266, 0x81e35f,
                    0x75d156, 0x69c04d, 0x61ab47, 0x579b3f,
                ],
            ],
            [
                [
                    0x1e3e14, 0x244518, 0x284c1b, 0x2d551f, 0x2f5920, 0x336224, 0x325e22, 0x2e5720,
                    0x294e1c, 0x264a19, 0x224216, 0x1e3c13,
                ],
                [
                    0x589e40, 0x65b149, 0x6ec350, 0x78d458, 0x82e760, 0x8df968, 0x8af266, 0x81e05f,
                    0x74cd55, 0x68bd4c, 0x60a946, 0x55993d,
                ],
            ],
            [
                [
                    0x1f3e14, 0x244518, 0x284c1b, 0x2c551e, 0x305b21, 0x346224, 0x325d22, 0x2e5720,
                    0x294f1c, 0x254919, 0x214416, 0x1d3912,
                ],
                [
                    0x589e40, 0x65b149, 0x6ec350, 0x77d557, 0x81e85f, 0x8dfa68, 0x8af264, 0x80df5c,
                    0x75ce55, 0x69bb4c, 0x60aa46, 0x53983c,
                ],
            ],
        ];
    }
    [
        [
            [
                0x371c12, 0x3f1f16, 0x442319, 0x49261b, 0x4f2b1e, 0x562d21, 0x542c20, 0x4f291d,
                0x47251a, 0x422117, 0x3c1e15, 0x361a12,
            ],
            [
                0x973925, 0xa5402a, 0xb7472f, 0xc84e35, 0xd75539, 0xea5c3f, 0xe55a3e, 0xd75439,
                0xc34c33, 0xb1452d, 0xa33d29, 0x943724,
            ],
        ],
        [
            [
                0x361b12, 0x3e1f16, 0x442319, 0x4b271c, 0x502a1e, 0x562e21, 0x532c20, 0x4e291d,
                0x46241a, 0x412117, 0x3b1d14, 0x351a11,
            ],
            [
                0x953825, 0xa93f2b, 0xb7472f, 0xc84e35, 0xd8553a, 0xea5d3f, 0xe55a3d, 0xd65239,
                0xc24b33, 0xaf442d, 0xa23c29, 0x903623,
            ],
        ],
        [
            [
                0x361b12, 0x3e1f16, 0x442218, 0x4b271c, 0x512b1e, 0x562e21, 0x532c20, 0x4e281d,
                0x47241a, 0x402117, 0x3a1e14, 0x331811,
            ],
            [
                0x953825, 0xa93f2b, 0xb7472f, 0xc74e34, 0xd65639, 0xea5d3f, 0xe45a3d, 0xd65237,
                0xc34b33, 0xaf432d, 0xa23c29, 0x8d3522,
            ],
        ],
    ]
}

/// The pixel of build 7029 at a place in a bar of two pips: they are 12 by 3 with 2 between them, in
/// an edge of 2 that is black as all that is no pip.
fn pip_pixel(is_ally: bool, quarters: u32, [x, y]: [usize; 2]) -> u32 {
    let (Some(x), Some(y @ 0..3)) = (x.checked_sub(2), y.checked_sub(2)) else {
        return 0;
    };
    let (pip, column) = (x / 14, x % 14);
    if pip > 1 || column > 11 {
        return 0;
    }
    let is_full = pip * 4 + column / 3 < quarters as usize;
    pip_rows(is_ally)[y][usize::from(is_full)][column]
}

fn pip_frames() -> &'static [FrameCapture] {
    static FRAMES: OnceLock<Vec<FrameCapture>> = OnceLock::new();
    FRAMES.get_or_init(|| {
        let native = native_harness();
        let pack = pack_of(native, "pips", pips::replay());
        let specs = PIP_STAGES.map(|stage| stage.spec(&pack));
        let _gpu = super::gpu_permit();
        let frames = native.capture_batch(&specs).expect("capture the pips");
        if let Some(out) = capture_out_dir() {
            for (stage, frame) in PIP_STAGES.iter().zip(&frames) {
                save_capture_pair(&out.join("single"), stage.id, frame).expect("write the picture");
            }
        }
        frames
    })
}

/// The most a channel is off from the game anywhere in a bar.
fn off_from_the_game(frame: &FrameCapture, plate: [i32; 4], stage: PipStage, is_ally: bool) -> i32 {
    let [left, top, width, height] = plate.map(|side| (side / 64) as usize);
    let places = (0..height).flat_map(|y| (0..width).map(move |x| [x, y]));
    let off = places.map(|[x, y]| {
        let at = ((top + y) * frame.image.width as usize + left + x) * 4;
        let [_, wanted @ ..] = pip_pixel(is_ally, stage.quarters, [x, y]).to_be_bytes();
        let drawn = frame.rgba8[at..].iter().zip(wanted);
        let off = drawn.map(|(drawn, wanted)| i32::from(*drawn) - i32::from(wanted));
        off.map(i32::abs).max().unwrap_or(0)
    });
    off.max().expect("a bar")
}

/// A courier has the bar of a ward, whether it walks or flies and whoever looks at it.
#[test]
fn couriers_and_wards_have_the_pips_of_the_game_pixel_by_pixel() {
    expect_pips_of_the_game(pip_frames());
}

fn expect_pips_of_the_game(frames: &[FrameCapture]) {
    for (stage, frame) in PIP_STAGES.into_iter().zip(frames) {
        for (kind, is_ally) in [("PlatePipsAlly", true), ("PlatePipsEnemy", false)] {
            let plates = frame.ui.world_plates.iter();
            let plates: Vec<_> = plates.filter(|plate| plate.class == kind).collect();
            let sizes: Vec<_> = plates
                .iter()
                .map(|plate| plate.frame_q6)
                .map(|[x, y, width, height]| [x % 64, y % 64, width, height])
                .collect();
            expect(
                (stage.id, kind, sizes),
                Expected::contract(
                    "a courier and two wards have bars of 30 by 7 on whole pixels",
                    (stage.id, kind, vec![[0, 0, 30 * 64, 7 * 64]; 3]),
                ),
            );
            for plate in plates {
                let off = off_from_the_game(frame, plate.frame_q6, stage, is_ally);
                expect(
                    (stage.id, kind, (off > 4).then_some(off)),
                    Expected::contract("within 4 of 255 of the game", (stage.id, kind, None)),
                );
            }
        }
    }
}

fn world_bars(screen: &Screen) -> &WorldBars {
    screen
        .presenter
        .client()
        .world_overlay()
        .bars()
        .expect("world bars are mounted")
}

fn bar_panels<'a>(screen: &'a Screen, name: &str) -> Vec<&'a Panel> {
    world_bars(screen)
        .ui()
        .panels()
        .iter()
        .filter(|panel| panel.name.as_deref() == Some(name) && panel.geometry.visible)
        .collect()
}

fn status_words(screen: &Screen) -> Vec<String> {
    bar_panels(screen, "StatusLabel")
        .into_iter()
        .filter_map(|label| label.text.clone())
        .collect()
}

fn status_plates_count(screen: &Screen) -> usize {
    let bars = world_bars(screen);
    (0..)
        .map_while(|index| bars.plate_root(index))
        .filter_map(|root| bars.ui().panel(root).ok())
        .filter(|panel| panel.geometry.visible && panel.classes.iter().any(|c| c == "StatusShown"))
        .count()
}

fn neutral_unit(kind: &str) -> DemoUnit {
    let key = format!("npc_dota_neutral_{kind}");
    let index = dotaoss_core::NEUTRALS
        .iter()
        .position(|def| def.unit == key)
        .unwrap_or_else(|| panic!("unknown neutral {key}"));
    DemoUnit::Neutral {
        id: NeutralId(u16::try_from(index).expect("neutral id")),
    }
}

fn frostbitten_duel() -> Duel {
    let mut duel = Duel::against(HeroId::CRYSTAL_MAIDEN, HeroId::AXE, [350, 0]);
    duel.cast("crystal_maiden_frostbite", Aim::Foe);
    duel.ticks(30);
    duel.expect_heard(&[("hero_Crystal.frostbite", 1)]);
    duel
}

#[test]
#[ignore = "red: GD-G01-009: the change into Chemical Rage writes STUNNED over Alchemist"]
fn alchemist_does_not_look_stunned_as_he_rages() {
    let mut duel = Duel::against(HeroId::ALCHEMIST, HeroId::AXE, [900, 0]);
    duel.cast("alchemist_chemical_rage", Aim::Nobody);
    let mut rage_drawn = 0u32;
    let mut stun_drawn = 0u32;
    let mut words = Vec::new();
    for _ in 0..26 {
        duel.ticks(1);
        rage_drawn = rage_drawn.max(duel.screen.drawn("alchemist_chemical_rage"));
        stun_drawn = stun_drawn.max(duel.screen.drawn("generic_stunned"));
        words.extend(status_words(&duel.screen));
    }
    duel.expect_heard(&[("Hero_Alchemist.ChemicalRage.Cast", 1)]);
    expect_that(
        rage_drawn,
        rage_drawn > 0,
        "Chemical Rage particles are drawn",
    );
    expect(
        (stun_drawn, words),
        Expected::contract(
            "Chemical Rage shows neither stun stars nor a status word over Alchemist",
            (0, Vec::<String>::new()),
        ),
    );
}

#[test]
#[ignore = "red: GD-G04-018: CHANNELING is written over a creep that channels"]
fn a_creep_that_channels_has_no_text_over_it() {
    let mut duel = Duel::alone(HeroId::CHAOS_KNIGHT);
    let middle = duel.read(duel.own(), |u| u.pos);
    duel.cheat(Cheat::Teleport {
        at: middle + Vec2::from_ints(-700, -500),
    });
    duel.screen
        .presenter
        .focus_point(at(duel.screen.now), middle);
    duel.cheat(Cheat::SpawnUnit {
        unit: neutral_unit("wildkin"),
        team: Team::Radiant,
        at: middle,
    });
    duel.ticks(40);
    duel.screen.forget();
    let wildkin = duel
        .units(|u| {
            u.template
                .and_then(|t| t.key())
                .is_some_and(|k| k.contains("wildkin"))
                .then_some((u.id, u.abilities.clone()))
        })
        .into_iter()
        .next()
        .expect("wildkin");
    let tornado = wildkin
        .1
        .iter()
        .position(|a| {
            a.id == AbilityId::from_key("enraged_wildkin_tornado").expect("tornado ability")
        })
        .expect("wildkin tornado slot");
    let now = at(duel.screen.now);
    let stamp = duel
        .screen
        .presenter
        .match_snapshot(now)
        .frame
        .expect("frame")
        .presented();
    duel.screen
        .presenter
        .input(now, Input::Select(stamp, wildkin.0))
        .expect("select wildkin");
    duel.ticks(2);
    duel.screen.order(Action::Cast(
        AbilitySlot::new(tornado as u8).expect("slot"),
        Target::Pos(middle + Vec2::from_ints(250, 0)),
    ));
    duel.ticks(40);
    duel.expect_heard(&[("n_creep_Wildkin.SummonTornado", 1)]);
    expect(
        status_plates_count(&duel.screen),
        Expected::contract("a channeling neutral creep has no overhead status text", 0),
    );
}

#[test]
#[ignore = "red: GD-G05-003: the name of a hero stays over the text of its state"]
fn the_name_of_a_hero_gives_way_to_its_state() {
    let duel = frostbitten_duel();
    let states = bar_panels(&duel.screen, "StatusLabel").len();
    let names: Vec<_> = bar_panels(&duel.screen, "NameLabel")
        .into_iter()
        .filter_map(|panel| panel.text.clone())
        .collect();
    expect(
        states,
        Expected::contract("the foe shows one status label", 1),
    );
    expect(
        names,
        Expected::contract(
            "the hero name is collapsed while a status label is shown",
            Vec::<String>::new(),
        ),
    );
}

#[test]
#[ignore = "red: GD-G05-038: a hero in the ice of Frostbite is told to be ROOTED and not BOUND"]
fn a_frostbitten_hero_is_told_to_be_bound() {
    let duel = frostbitten_duel();
    expect(
        status_words(&duel.screen),
        Expected::contract("Frostbite labels the foe BOUND", vec!["BOUND".to_owned()]),
    );
}

#[test]
#[ignore = "red: GD-G05-004: the text of a state is small, upright and plain white"]
fn the_state_over_a_hero_is_written_as_in_the_stock_sheet() {
    let duel = frostbitten_duel();
    let labels = bar_panels(&duel.screen, "StatusLabel");
    let style = &labels.first().expect("StatusLabel shown").style.text;
    let told = (
        style.size.raw() / 64,
        style.italic,
        style.spacing.raw() / 64,
        style.color_gradient.is_some(),
    );
    expect(
        told,
        Expected::contract(
            "StatusLabel uses 16px italic, 2px letter spacing, and a vertical color gradient",
            (16, true, 2, true),
        ),
    );
    let progress = bar_panels(&duel.screen, "StatusProgress");
    let bar = progress.first().expect("StatusProgress shown");
    let bounds = bar.geometry.bounds();
    let size = [bounds.size[0].raw() / 64, bounds.size[1].raw() / 64];
    let has_border = bar.style.layout.border.iter().any(|side| side.raw() > 0);
    expect(
        (size, has_border),
        Expected::contract(
            "StatusProgress below StatusLabel is 105x3 without a frame",
            ([105, 3], false),
        ),
    );
}

#[test]
#[ignore = "red: GD-G05-005: health that was just lost leaves no white trail"]
fn health_just_lost_is_white_for_a_moment() {
    use super::roster_sweep::AudioWatch;
    let _gpu = super::gpu_permit();
    let mut screen = Screen::new(super::hud_heroes::roster_pack(), [1920, 1080]);
    screen.play_demo(HeroId::CRYSTAL_MAIDEN);
    let mut audio = AudioWatch::attach(&mut screen);
    screen.order(Action::Setup(Cheat::CreepSpawning { on: false }));
    screen.order(Action::Setup(Cheat::Levels { count: 29 }));
    audio.ticks(&mut screen, 2);
    screen.order(Action::Setup(Cheat::MaxAbilities));
    screen.order(Action::Setup(Cheat::Wtf { on: true }));
    audio.ticks(&mut screen, 5);
    let own_pos = screen
        .presenter
        .match_snapshot(at(screen.now))
        .frame
        .expect("frame")
        .hero(SlotId::of::<0>())
        .expect("own hero")
        .observation()
        .pos;
    screen.order(Action::Setup(Cheat::CreateHero {
        hero: HeroId::AXE,
        enemy: true,
        at: own_pos + Vec2::from_ints(350, 0),
    }));
    audio.ticks(&mut screen, 10);
    let (own, foe) = {
        let snap = screen.presenter.match_snapshot(at(screen.now));
        let frame = snap.frame.as_ref().expect("frame");
        let own = frame.hero(SlotId::of::<0>()).expect("own").observation().id;
        let foe = frame
            .units()
            .find(|u| {
                u.observation().hero == Some(HeroId::AXE) && u.observation().team == Team::Dire
            })
            .expect("enemy Axe")
            .observation()
            .id;
        (own, foe)
    };
    audio.forget(&mut screen);
    screen.order(Action::Attack(Target::Unit(foe)));
    audio.ticks(&mut screen, 20);
    screen.order(Action::Setup(Cheat::Hit {
        target: Target::Unit(own),
        amount: CheatHitDamage::new(900).expect("damage"),
        kind: DamageKind::Pure,
        attributed: false,
    }));
    audio.ticks(&mut screen, 3);
    let (hp, max_hp) = {
        let snap = screen.presenter.match_snapshot(at(screen.now));
        let obs = snap
            .frame
            .as_ref()
            .expect("frame")
            .hero(SlotId::of::<0>())
            .expect("own")
            .observation();
        (obs.hp, obs.max_hp)
    };
    let lost = max_hp.saturating_sub(hp);
    expect_that(lost, lost > 500, "the hit removed over 500 health");
    expect_that(
        (audio.heard_prefix("hero_Crystal"), audio.peak),
        audio.heard_prefix("hero_Crystal") > 0 && audio.peak > 0.05,
        "Crystal Maiden's attack sound is heard aloud",
    );
    let bar_width = screen
        .presenter
        .client()
        .world_overlay()
        .bars()
        .expect("world bars")
        .shown_plates()
        .find(|p| p.kind == gemdota_ui::hud::PlateKind::OwnHero)
        .map_or(0, |p| p.hp_bar.geometry.bounds().size[0].raw() / 64);
    expect_that(
        bar_width,
        bar_width > 50,
        "own overhead health bar has width",
    );
    let expected_trail =
        ((f64::from(bar_width) * f64::from(lost)) / f64::from(max_hp.max(1))).round() as i32;
    let trail_width = |screen: &Screen| -> i32 {
        let bars = world_bars(screen);
        let Some(plate) = bars
            .shown_plates()
            .find(|p| p.kind == gemdota_ui::hud::PlateKind::OwnHero)
        else {
            return 0;
        };
        let hp = plate.hp_bar.value.map_or(0, gemdota_ui::Ratio::raw);
        let width = plate.hp_bar.geometry.bounds().size[0].raw() / 64;
        let Ok(children) = bars.ui().descendants(plate.frame.id) else {
            return 0;
        };
        children
            .iter()
            .find(|panel| {
                panel.name.as_deref() == Some("HPDamageBar")
                    && panel.geometry.visible
                    && panel.geometry.bounds().size[0].raw() > 0
            })
            .map_or(0, |panel| {
                let damage = panel.value.map_or(0, gemdota_ui::Ratio::raw);
                let white = (damage - hp).max(0);
                ((f64::from(width) * f64::from(white)) / f64::from(gemdota_ui::Ratio::ONE.raw()))
                    .round() as i32
            })
    };
    let immediate = trail_width(&screen);
    audio.ticks(&mut screen, 60);
    let later = trail_width(&screen);
    expect_that(
        (immediate, expected_trail, bar_width, lost, max_hp, later),
        immediate.abs_diff(expected_trail) <= 4 && later == 0,
        "HPDamageBar white trail matches the width of the health lost immediately after a hit and disappears later",
    );
}

#[test]
fn a_stun_is_told_over_the_head_of_a_foe() {
    use super::roster_sweep::AudioWatch;
    let _gpu = super::gpu_permit();
    let mut screen = Screen::new(super::hud_heroes::roster_pack(), [1920, 1080]);
    screen.play_demo(HeroId::CRYSTAL_MAIDEN);
    let mut audio = AudioWatch::attach(&mut screen);
    screen.order(Action::Setup(Cheat::CreepSpawning { on: false }));
    screen.order(Action::Setup(Cheat::Levels { count: 29 }));
    audio.ticks(&mut screen, 2);
    screen.order(Action::Setup(Cheat::MaxAbilities));
    screen.order(Action::Setup(Cheat::Wtf { on: true }));
    audio.ticks(&mut screen, 5);
    let own_pos = screen
        .presenter
        .match_snapshot(at(screen.now))
        .frame
        .expect("frame")
        .hero(SlotId::of::<0>())
        .expect("own hero")
        .observation()
        .pos;
    screen.order(Action::Setup(Cheat::CreateHero {
        hero: HeroId::AXE,
        enemy: true,
        at: own_pos + Vec2::from_ints(350, 0),
    }));
    audio.ticks(&mut screen, 10);
    let foe = screen
        .presenter
        .match_snapshot(at(screen.now))
        .frame
        .expect("frame")
        .units()
        .find(|u| u.observation().hero == Some(HeroId::AXE) && u.observation().team == Team::Dire)
        .expect("enemy Axe")
        .observation()
        .id;
    audio.forget(&mut screen);
    screen.order(Action::Attack(Target::Unit(foe)));
    screen.order(Action::Setup(Cheat::Control {
        target: Target::Unit(foe),
        control: ControlKind::Stun,
        ticks: ModifierTicks::new(90).expect("ticks"),
    }));
    audio.ticks(&mut screen, 20);
    expect(
        status_words(&screen),
        Expected::contract("a stunned enemy shows STUNNED", vec!["STUNNED".to_owned()]),
    );
    expect_that(
        (audio.heard_prefix("hero_Crystal"), audio.peak),
        audio.heard_prefix("hero_Crystal") > 0 && audio.peak > 0.05,
        "Crystal Maiden's attack sound is heard aloud",
    );
}

#[test]
#[ignore = "red: GD-G05-015: the channel of an item has no text over the hero"]
fn a_town_portal_scroll_is_told_over_the_head_of_who_reads_it() {
    let mut duel = Duel::against(HeroId::CRYSTAL_MAIDEN, HeroId::AXE, [900, 0]);
    duel.give("item_tpscroll");
    duel.screen.forget();
    duel.cast("item_tpscroll", Aim::Ground([300, -2800]));
    duel.ticks(30);
    let phase = duel.read(duel.own(), |u| u.action.map(|a| a.phase));
    expect(
        phase,
        Expected::contract(
            "the hero is channeling Town Portal Scroll",
            Some(ActionPhase::Channel),
        ),
    );
    duel.expect_heard(&[("Portal.Loop_Disappear", 1)]);
    expect(
        status_words(&duel.screen),
        Expected::contract(
            "a hero channeling Town Portal Scroll shows TELEPORTING",
            vec!["TELEPORTING".to_owned()],
        ),
    );
}

#[test]
#[ignore = "red: GD-G05-026: the bar over her says DISARMED during her own Fire Wreath"]
fn fire_wreath_does_not_call_her_disarmed() {
    let mut duel = Duel::against(HeroId::DAWNBREAKER, HeroId::AXE, [300, 0]);
    duel.cast("dawnbreaker_fire_wreath", Aim::UnderFoe);
    let mut told = Vec::new();
    for _ in 0..50 {
        duel.ticks(1);
        told.extend(status_words(&duel.screen));
    }
    duel.expect_heard(&[("Hero_Dawnbreaker.Fire_Wreath.Cast", 1)]);
    expect_that(
        &told,
        told.iter().any(|word| word == "STUNNED"),
        "the slam stuns the foe",
    );
    let disarmed = told.iter().filter(|word| *word == "DISARMED").count();
    expect(
        disarmed,
        Expected::contract("Dawnbreaker is never labelled DISARMED by Fire Wreath", 0),
    );
}

#[test]
#[ignore = "red: GD-G05-035: the body that he left is told to be STUNNED"]
fn the_body_that_he_left_keeps_its_name() {
    let mut duel = Duel::against(HeroId::DAZZLE, HeroId::AXE, [900, 300]);
    duel.cast("dazzle_nothl_projection", Aim::Ground([400, 200]));
    duel.ticks(60);
    duel.expect_heard(&[("Hero_Dazzle.NothlProjection.Soul", 1)]);
    expect(
        status_words(&duel.screen),
        Expected::contract(
            "Dazzle's left-behind body has no overhead status word",
            Vec::<String>::new(),
        ),
    );
}

#[test]
#[ignore = "red: GD-G07-010: a hero who leaps is called stunned"]
fn a_hero_who_leaps_is_not_called_stunned() {
    let mut duel = Duel::alone(HeroId::EARTHSHAKER);
    duel.cheat(Cheat::ToggleUpgrade { scepter: true });
    duel.ticks(30);
    duel.screen.forget();
    let origin_x = duel.read(duel.own(), |u| u.pos.x.to_int());
    duel.cast("earthshaker_enchant_totem", Aim::Ground([700, 0]));
    let mut leaped = false;
    for _ in 0..60 {
        duel.ticks(1);
        if duel.read(duel.own(), |u| u.pos.x.to_int()) > origin_x + 20 {
            leaped = true;
            break;
        }
    }
    expect(
        leaped,
        Expected::contract("Earthshaker leaps forward", true),
    );
    duel.ticks(3);
    expect_that(
        (
            duel.screen.heard("Hero_EarthShaker.Totem"),
            duel.screen.peak(),
        ),
        duel.screen.heard("Hero_EarthShaker.Totem") > 0 && duel.screen.peak() > 0.05,
        "Enchant Totem leap is heard",
    );
    expect(
        status_words(&duel.screen),
        Expected::contract(
            "Earthshaker is not labelled STUNNED while leaping",
            Vec::<String>::new(),
        ),
    );
}

#[test]
#[ignore = "red: GD-G07-005: whoever sleeps is called stunned"]
fn whom_an_echo_stomp_puts_to_sleep_is_called_asleep() {
    let mut duel = Duel::against(HeroId::ELDER_TITAN, HeroId::AXE, [330, 0]);
    duel.cast("elder_titan_echo_stomp", Aim::Nobody);
    let mut stomped = false;
    for _ in 0..120 {
        duel.ticks(1);
        if duel.screen.drawn("elder_titan_echo_stomp_physical") > 0 {
            stomped = true;
            break;
        }
    }
    expect(stomped, Expected::contract("Echo Stomp is drawn", true));
    duel.ticks(6);
    duel.expect_drawn("generic_sleep", 1);
    duel.expect_heard(&[("Hero_ElderTitan.EchoStomp.Channel", 1)]);
    let words: Vec<String> = status_words(&duel.screen)
        .into_iter()
        .map(|w| w.to_ascii_lowercase())
        .collect();
    expect(
        words,
        Expected::contract(
            "a sleeping enemy is labelled asleep",
            vec!["asleep".to_owned()],
        ),
    );
}

#[test]
#[ignore = "red: GD-G08-014: the word over a bar is told for channels only, and his teleport is a wind-up"]
fn furion_teleportation_is_told_over_his_bar() {
    // Case 1: Nature's Prophet Teleportation (wind-up).
    let mut duel = Duel::alone(HeroId::FURION);
    duel.screen.forget();
    duel.cast("furion_teleportation", Aim::Ground([300, -300]));
    let mut windup_words = Vec::new();
    for _ in 0..45 {
        duel.ticks(1);
        windup_words = status_words(&duel.screen);
    }
    expect_that(
        (
            duel.screen.heard("Hero_Furion.Teleport_Grow"),
            duel.screen.peak(),
        ),
        duel.screen.heard("Hero_Furion.Teleport_Grow") > 0 && duel.screen.peak() > 0.05,
        "Teleportation is heard",
    );
    drop(duel);

    // Case 2: Town Portal Scroll channel.
    let mut scroll = Duel::alone(HeroId::FURION);
    scroll.give("item_tpscroll");
    scroll.screen.forget();
    scroll.cast("item_tpscroll", Aim::Ground([300, -2800]));
    scroll.ticks(30);
    scroll.expect_heard(&[("Portal.Loop_Disappear", 1)]);
    let scroll_words = status_words(&scroll.screen);
    drop(scroll);

    // Case 3: Boots of Travel channel onto an allied creep (Boots of Travel upgrades TOWN_PORTAL).
    let mut boots = Duel::alone(HeroId::FURION);
    boots.give("item_travel_boots");
    boots.give("item_tpscroll");
    let creep_spot = boots.read(boots.own(), |u| u.pos) + Vec2::from_ints(1200, 0);
    boots.cheat(Cheat::CreateCreeps {
        enemy: false,
        at: creep_spot,
    });
    boots.ticks(8);
    let ally_creep = boots
        .units(|u| (u.kind == UnitKind::CreepMelee && u.team == Team::Radiant).then_some(u.id))
        .into_iter()
        .next()
        .expect("allied Radiant creep for Boots of Travel");
    boots.screen.forget();
    boots.screen.order(Action::Use(
        dotaoss_proto::ItemSlot::TOWN_PORTAL,
        Target::Unit(ally_creep),
    ));
    boots.ticks(30);
    boots.expect_heard(&[("Portal.Loop_Disappear", 1)]);
    let boots_words = status_words(&boots.screen);

    let want = vec!["TELEPORTING".to_owned()];
    expect(
        (windup_words, scroll_words, boots_words),
        Expected::contract(
            "Teleportation wind-up, Town Portal Scroll, and Boots of Travel all write TELEPORTING over the bar",
            (want.clone(), want.clone(), want),
        ),
    );
}

#[test]
#[ignore = "red: GD-G09-002: the bar over a spinning Juggernaut says DISARMED"]
fn juggernaut_wears_no_word_over_his_head_while_he_spins() {
    use super::roster_sweep::AudioWatch;
    let _gpu = super::gpu_permit();
    let mut screen = Screen::new(super::hud_heroes::roster_pack(), [1920, 1080]);
    screen.play_demo(HeroId::JUGGERNAUT);
    let mut audio = AudioWatch::attach(&mut screen);
    screen.order(Action::Setup(Cheat::CreepSpawning { on: false }));
    screen.order(Action::Setup(Cheat::Levels { count: 29 }));
    audio.ticks(&mut screen, 2);
    screen.order(Action::Setup(Cheat::MaxAbilities));
    screen.order(Action::Setup(Cheat::Wtf { on: true }));
    audio.wait_quiet(&mut screen, 210);
    expect(
        status_words(&screen),
        Expected::contract(
            "nobody has a status label before casting",
            Vec::<String>::new(),
        ),
    );
    let slot = screen
        .presenter
        .match_snapshot(at(screen.now))
        .frame
        .expect("frame")
        .hero(SlotId::of::<0>())
        .expect("own")
        .observation()
        .abilities
        .iter()
        .position(|a| {
            dotaoss_core::ability_def(a.id).is_some_and(|d| d.key == "juggernaut_blade_fury")
        })
        .expect("Blade Fury slot");
    audio.forget(&mut screen);
    screen.order(Action::Cast(
        dotaoss_proto::AbilitySlot::new(slot as u8).expect("slot"),
        Target::None,
    ));
    let mut blades = 0u32;
    for _ in 0..30 {
        audio.ticks(&mut screen, 1);
        blades = blades.max(screen.drawn("juggernaut_blade_fury"));
    }
    expect_that(blades, blades > 20, "Blade Fury is drawn");
    expect_that(
        (audio.heard_prefix("juggernaut_jug"), audio.peak),
        audio.heard_prefix("juggernaut_jug") > 0 && audio.peak > 0.05,
        "Juggernaut's Blade Fury line is heard aloud",
    );
    expect(
        status_words(&screen),
        Expected::contract(
            "Juggernaut wears no status word while spinning",
            Vec::<String>::new(),
        ),
    );
}

#[test]
#[ignore = "red: GD-G16-010: Primal Beast is called disarmed by his own Trample"]
fn trample_does_not_call_him_disarmed() {
    let mut duel = Duel::against(hero("primal_beast"), HeroId::AXE, [900, 0]);
    duel.cast("primal_beast_trample", Aim::Nobody);
    let mut sign = 0u32;
    for _ in 0..15 {
        duel.ticks(1);
        sign = sign.max(duel.screen.drawn("primal_beast_disarm"));
    }
    expect_that(sign, sign > 0, "the Trample disarm sign is drawn");
    expect_that(
        (
            duel.screen.heard("Hero_PrimalBeast.Trample"),
            duel.screen.peak(),
        ),
        duel.screen.heard("Hero_PrimalBeast.Trample") > 0 && duel.screen.peak() > 0.05,
        "Trample is heard",
    );
    expect(
        status_words(&duel.screen),
        Expected::contract(
            "Primal Beast has no overhead status word during Trample",
            Vec::<String>::new(),
        ),
    );
}

#[test]
#[ignore = "red: GD-G16-012: the bar over a ghost says that it is disarmed"]
fn the_bar_over_a_ghost_says_ethereal() {
    let mut duel = Duel::against(HeroId::SVEN, HeroId::AXE, [700, 0]);
    duel.give("item_ghost");
    duel.ticks(20);
    duel.screen.forget();
    duel.cast("item_ghost", Aim::Nobody);
    duel.ticks(20);
    duel.expect_heard(&[("DOTA_Item.GhostScepter.Activate", 1)]);
    let words: Vec<String> = status_words(&duel.screen)
        .into_iter()
        .map(|w| w.to_ascii_lowercase())
        .collect();
    expect(
        words,
        Expected::contract(
            "Ghost Scepter writes ethereal over its bearer",
            vec!["ethereal".to_owned()],
        ),
    );
}

#[test]
#[ignore = "red: GD-G16-008: Pangolier is shown as stunned by his own Swashbuckle"]
fn swashbuckle_does_not_show_him_as_stunned() {
    let mut duel = Duel::against(HeroId::PANGOLIER, HeroId::AXE, [700, 0]);
    duel.cast("pangolier_swashbuckle", Aim::Drag([200, 0], [700, 0]));
    let mut said = Vec::new();
    let mut stars = 0u32;
    for _ in 0..20 {
        duel.ticks(1);
        stars = stars.max(duel.screen.drawn("generic_stunned"));
        said.extend(status_words(&duel.screen));
    }
    expect_that(
        (
            duel.screen.heard("Hero_Pangolier.Swashbuckle.Cast"),
            duel.screen.peak(),
        ),
        duel.screen.heard("Hero_Pangolier.Swashbuckle.Cast") > 0 && duel.screen.peak() > 0.05,
        "Swashbuckle is heard",
    );
    expect(
        (stars, said),
        Expected::contract(
            "Swashbuckle shows neither stun stars nor a status word over Pangolier",
            (0, Vec::<String>::new()),
        ),
    );
}

#[test]
#[ignore = "red: GD-G16-009: Pangolier is shown as stunned by his own Shield Crash"]
fn shield_crash_does_not_show_him_as_stunned() {
    let mut duel = Duel::against(HeroId::PANGOLIER, HeroId::AXE, [300, 0]);
    duel.cast("pangolier_shield_crash", Aim::Nobody);
    let mut said = Vec::new();
    let mut ring = 0u32;
    for _ in 0..26 {
        duel.ticks(1);
        ring = ring.max(duel.screen.drawn("pangolier_tailthump"));
        said.extend(status_words(&duel.screen));
    }
    expect_that(
        (
            duel.screen.heard("Hero_Pangolier.TailThump.Cast"),
            duel.screen.peak(),
        ),
        duel.screen.heard("Hero_Pangolier.TailThump.Cast") > 0 && duel.screen.peak() > 0.05,
        "Shield Crash is heard",
    );
    expect_that(ring, ring > 0, "Shield Crash ring is drawn");
    expect(
        said,
        Expected::contract(
            "Shield Crash writes no status word over Pangolier",
            Vec::<String>::new(),
        ),
    );
}

#[test]
#[ignore = "red: GD-G16-011: Phoenix is called disarmed by its own Sun Ray"]
fn sun_ray_does_not_call_phoenix_disarmed() {
    let mut duel = Duel::against(hero("phoenix"), HeroId::AXE, [700, 0]);
    duel.cast("phoenix_sun_ray", Aim::UnderFoe);
    let mut ray = 0u32;
    for _ in 0..25 {
        duel.ticks(1);
        ray = ray.max(duel.screen.drawn("phoenix_sunray"));
    }
    expect_that(ray, ray > 0, "Sun Ray is drawn");
    expect_that(
        (
            duel.screen.heard("Hero_Phoenix.SunRay.Loop"),
            duel.screen.peak(),
        ),
        duel.screen.heard("Hero_Phoenix.SunRay.Loop") > 0 && duel.screen.peak() > 0.05,
        "Sun Ray is heard",
    );
    expect(
        status_words(&duel.screen),
        Expected::contract(
            "Phoenix is not called disarmed by its own Sun Ray",
            Vec::<String>::new(),
        ),
    );
}

#[test]
#[ignore = "red: GD-G19-015: nothing shows who killed the player: the stock panel is always collapsed"]
fn whoever_killed_the_player_is_shown() {
    use super::roster_sweep::AudioWatch;
    let _gpu = super::gpu_permit();
    let mut screen = Screen::new(super::hud_heroes::roster_pack(), [1920, 1080]);
    screen.play_demo(HeroId::SILENCER);
    let mut audio = AudioWatch::attach(&mut screen);
    screen.order(Action::Setup(Cheat::CreepSpawning { on: false }));
    screen.order(Action::Setup(Cheat::Levels { count: 29 }));
    audio.ticks(&mut screen, 60);
    audio.forget(&mut screen);
    screen.order(Action::Setup(Cheat::Suicide));
    audio.ticks(&mut screen, 60);
    expect(
        (
            audio.heard_prefix("silencer_silen_death"),
            audio.peak > 0.05,
        ),
        Expected::contract("Silencer's death voice is heard once aloud", (1, true)),
    );
    let ui = screen.ui();
    let killcam_root = ui.resolve(ui.root(), "KillCam").ok();
    let killcam_visible = killcam_root.is_some_and(|id| ui.is_panel_shown(id));
    let killcam_said: Vec<String> = if killcam_visible {
        texts(ui, &["KillCam"])
            .into_iter()
            .map(|t| t.to_ascii_lowercase())
            .collect()
    } else {
        Vec::new()
    };
    let has_killer_portrait = killcam_root.is_some_and(|root| {
        killcam_visible
            && ui
                .descendants(root)
                .expect("KillCam descendants")
                .iter()
                .any(|p| {
                    p.geometry.visible
                        && (p.kind == "DOTAHeroImage"
                            || p.name
                                .as_deref()
                                .is_some_and(|n| n.contains("Portrait") || n.contains("Hero")))
                })
    });
    expect_that(
        (&killcam_said, killcam_visible, has_killer_portrait),
        killcam_visible
            && killcam_said.iter().any(|t| t.contains("killed by"))
            && killcam_said.iter().any(|t| t.contains("silencer"))
            && has_killer_portrait,
        "KillCam itself displays who killed the player with their name and portrait",
    );
}

#[test]
#[ignore = "red: GD-G19-033: Timbersaw is called DISARMED while his own saw is out"]
fn timbersaw_is_not_called_disarmed_by_his_own_saw() {
    let mut duel = Duel::against(hero("shredder"), HeroId::PUDGE, [600, 0]);
    duel.cast("shredder_chakram", Aim::Ground([500, 300]));
    let mut saw = 0u32;
    for _ in 0..60 {
        duel.ticks(1);
        saw = saw.max(duel.screen.drawn("shredder_chakram_stay"));
    }
    expect_that(saw, saw > 0, "Chakram stays on the ground");
    expect_that(
        duel.screen.peak(),
        duel.screen.peak() > 0.05,
        "Chakram is heard",
    );
    let labels: Vec<String> = status_words(&duel.screen)
        .into_iter()
        .map(|w| w.to_ascii_lowercase())
        .collect();
    expect_that(
        &labels,
        !labels.iter().any(|label| label == "disarmed"),
        "Timbersaw is not labelled DISARMED while his saw is out",
    );
}
