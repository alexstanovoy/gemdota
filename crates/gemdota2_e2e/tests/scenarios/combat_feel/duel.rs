//! Axe against Pudge in the local demo, by keys and clicks, as it looks and sounds on native Vulkan
//! and in headless Chromium.
use super::super::deterministic_capture::{capture_out_dir, native_harness};
use dotaoss_proto::{Cheat, HeroId};
use gemdota2_cooker::{CookOptions, HeroSelection, MapChoice};
use gemdota2_present::capture::{DuelPlace, DuelStep, FloaterSnapshot};
use gemdota2_testkit::{
    Expected,
    capture::{
        CameraTarget, CaptureBackend, CapturePerspective, CaptureScene, FrameCapture, FrameSpec,
        save_png,
    },
    expect,
};
use std::{path::PathBuf, sync::OnceLock};

const VIEWPORT: [u32; 2] = [1920, 1080];
const ITEMS: [&str; 3] = ["moon_shard", "dagon", "power_treads"];

fn pack() -> &'static PathBuf {
    static PACK: OnceLock<PathBuf> = OnceLock::new();
    PACK.get_or_init(|| {
        let heroes = ["npc_dota_hero_axe", "npc_dota_hero_pudge"].map(str::to_owned);
        let dota = gemdota2_testkit::resolve_dota_dir();
        let heroes = HeroSelection::List(heroes.into());
        let mut options = CookOptions::for_map(dota, MapChoice::Dota, heroes);
        options.tier = native_harness().asset_tier();
        options.include_all_units = false;
        super::super::pack_cache::ensure_dual_pack(&options)
    })
}

/// Axe in arms beside Pudge, who only takes it.
fn staged(more: &[&str]) -> Vec<DuelStep> {
    let mut steps = vec![
        DuelStep::Wait(6),
        DuelStep::Cheat(Cheat::Levels { count: 11 }),
        DuelStep::Cheat(Cheat::MaxAbilities),
    ];
    steps.extend(ITEMS.iter().chain(more).map(|key| {
        let item = dotaoss_core::item_by_key(&format!("item_{key}"));
        let item = item.expect("a stock item");
        DuelStep::Cheat(Cheat::Item { item })
    }));
    steps.extend([
        DuelStep::Enemy {
            hero: HeroId::PUDGE.0,
            beside: [150, 40],
        },
        DuelStep::Cheat(Cheat::LevelBots { count: 24 }),
        DuelStep::Cheat(Cheat::Refresh),
        DuelStep::Wait(5),
    ]);
    steps
}

fn attack(place: DuelPlace) -> [DuelStep; 3] {
    [
        DuelStep::Point(place),
        DuelStep::key("KeyA"),
        DuelStep::Click,
    ]
}

/// Press a key and click the enemy.
fn cast(code: &str) -> [DuelStep; 2] {
    [DuelStep::key(code), DuelStep::Click]
}

fn wait_for(kind: &str, critical: bool) -> DuelStep {
    DuelStep::Await {
        kind: kind.to_owned(),
        critical,
        ticks: 300,
    }
}

/// The moments looked at, by name.
fn moments() -> Vec<(&'static str, Vec<DuelStep>)> {
    let armed = |more| [staged(more), attack(DuelPlace::Enemy).into()].concat();
    let fight = || armed(&[]);
    let first = [fight(), vec![wait_for("physical", false)]].concat();
    let stacked = [first.clone(), vec![DuelStep::Wait(40)]].concat();
    let struck = vec![wait_for("physical", true), DuelStep::Wait(1)];
    let critical = [armed(&["lesser_crit"]), struck].concat();
    let kinds = [
        staged(&[]),
        vec![DuelStep::Point(DuelPlace::Enemy)],
        cast("KeyX").into(),
        cast("KeyR").into(),
        vec![wait_for("pure", false)],
        attack(DuelPlace::Enemy).into(),
        vec![wait_for("physical", false), DuelStep::Wait(2)],
    ]
    .concat();
    // Axe goes for whoever stands beside him, so the fight is on before Pudge is worn down.
    let gold = [
        fight(),
        vec![
            DuelStep::Wound {
                place: DuelPlace::Enemy,
                health: 2,
            },
            wait_for("gold", false),
            DuelStep::Wait(8),
        ],
    ]
    .concat();
    let heavy = [
        armed(&["rapier", "rapier", "greater_crit"]),
        vec![wait_for("gold", false), DuelStep::Wait(2)],
    ]
    .concat();
    let aimed = [
        staged(&[]),
        vec![DuelStep::Point(DuelPlace::Enemy), DuelStep::key("KeyX")],
        vec![DuelStep::Wait(6)],
    ]
    .concat();
    let called_off = [
        aimed.clone(),
        vec![DuelStep::key("F9"), DuelStep::Wait(10)],
        vec![DuelStep::key("Escape"), DuelStep::Wait(10)],
    ]
    .concat();
    let refused = [
        staged(&[]),
        vec![DuelStep::Point(DuelPlace::Enemy)],
        cast("KeyX").into(),
        vec![DuelStep::Wait(10), DuelStep::key("KeyX"), DuelStep::Wait(8)],
    ]
    .concat();
    vec![
        ("physical", first),
        ("stacked", stacked),
        ("critical", critical),
        ("three_kinds", kinds),
        ("killing_blow_and_gold", gold),
        ("critical_kill_and_gold", heavy),
        ("dagon_aimed", aimed),
        ("dagon_called_off_in_a_pause", called_off),
        ("dagon_refused", refused),
    ]
}

fn specs() -> Vec<FrameSpec> {
    let spec = |(id, script): (&str, Vec<DuelStep>)| FrameSpec {
        id: format!("combat_feel_{id}"),
        scene: CaptureScene::Duel {
            hero_id: HeroId::AXE.0,
            script,
        },
        replay_path: None,
        replay_bytes: None,
        pack_dir: pack().clone(),
        tick: 0,
        play_from_tick: None,
        fraction_q16: 0,
        perspective: CapturePerspective::Radiant,
        viewport: VIEWPORT,
        camera: CameraTarget::KeepInitial,
        zoom_steps: 0,
        key_steps: Vec::new(),
        pointer_steps: Vec::new(),
        batching: Default::default(),
    };
    moments().into_iter().map(spec).collect()
}

/// Every moment on native Vulkan, drawn once for all tests that look at them.
fn native() -> &'static [FrameCapture] {
    static FRAMES: OnceLock<Vec<FrameCapture>> = OnceLock::new();
    FRAMES.get_or_init(|| {
        let native = native_harness();
        let specs = specs();
        let _gpu = super::super::gpu_permit();
        let frames = native.capture_batch(&specs).expect("capture the duel");
        save(&frames, "native");
        frames
    })
}

fn save(frames: &[FrameCapture], backend: &str) {
    let Some(dir) = capture_out_dir() else {
        return;
    };
    std::fs::create_dir_all(&dir).expect("the directory for pictures");
    for ((id, _), frame) in moments().iter().zip(frames) {
        let path = dir.join(format!("{id}_{backend}.png"));
        let [width, height] = VIEWPORT;
        save_png(&path, width, height, &frame.rgba8).expect("save a picture");
    }
}

fn frame<'a>(frames: &'a [FrameCapture], id: &str) -> &'a FrameCapture {
    let at = moments().iter().position(|(name, _)| *name == id);
    &frames[at.expect("a known moment")]
}

#[track_caller]
fn number<'a>(frame: &'a FrameCapture, kind: &str) -> &'a FloaterSnapshot {
    let mut numbers = frame.ui.floaters.iter();
    let found = numbers.find(|number| number.kind == kind);
    found.unwrap_or_else(|| panic!("no {kind} in {:?}", frame.ui.floaters))
}

/// Whether gold is right above the damage of the blow that earned it, clear of its digits.
fn above(gold: &FloaterSnapshot, blow: &FloaterSnapshot) -> bool {
    let middle = |number: &FloaterSnapshot, axis: usize| {
        (number.bounds_q6[axis] + number.bounds_q6[axis + 2] / 2) / 64
    };
    let across = (middle(gold, 0) - middle(blow, 0)).abs();
    let up = middle(blow, 1) - middle(gold, 1);
    // The coin before the number takes the middle of the digits half its width to the right.
    across < 45 && up >= 40
}

fn value(number: &FloaterSnapshot) -> u32 {
    let digits = number.text.trim_start_matches('+');
    digits.parse().expect("a number")
}

/// How many pixels of a number are of its own colour, and how many are of its dark edge.
fn ink(frame: &FrameCapture, number: &FloaterSnapshot) -> [usize; 2] {
    let wanted: [u8; 3] = match number.kind.as_str() {
        "physical" => [255, 255, 255],
        "magical" => [180, 92, 255],
        "pure" => [255, 200, 30],
        _ => [255, 216, 74],
    };
    let [x, y, width, height] = number.bounds_q6.map(|raw| (raw / 64).max(0) as usize);
    let row = VIEWPORT[0] as usize;
    let rows = (y..(y + height).min(VIEWPORT[1] as usize)).map(|line| line * row);
    let pixels = rows.flat_map(|line| (x..(x + width).min(row)).map(move |column| line + column));
    let pixels = pixels.map(|at| &frame.rgba8[at * 4..at * 4 + 3]);
    let mut ink = [0; 2];
    for pixel in pixels {
        let near = |target: [u8; 3], reach: u8| {
            pixel
                .iter()
                .zip(target)
                .all(|(a, b)| a.abs_diff(b) <= reach)
        };
        ink[0] += usize::from(near(wanted, 24));
        ink[1] += usize::from(near([0; 3], 40));
    }
    ink
}

/// Whether each number of a frame is written in its colour with a dark edge around it.
fn written(frame: &FrameCapture) -> bool {
    let mut numbers = frame.ui.floaters.iter();
    numbers.all(|number| {
        let [own, edge] = ink(frame, number);
        own > 60 && edge > 60
    })
}

fn expect_numbers(frames: &[FrameCapture]) {
    let kinds = frame(frames, "three_kinds");
    let shown = ["physical", "magical", "pure"].map(|kind| value(number(kinds, kind)) > 0);
    let gold = frame(frames, "killing_blow_and_gold");
    let plus = number(gold, "gold").text.starts_with('+');
    let blow = number(gold, "physical");
    let over_the_kill = above(number(gold, "gold"), blow);
    let heavy = frame(frames, "critical_kill_and_gold");
    let heavy_blow = number(heavy, "physical");
    let heavy = [
        value(heavy_blow) > 999,
        heavy_blow.critical,
        above(number(heavy, "gold"), heavy_blow),
    ];
    let [first, more] = ["physical", "stacked"].map(|id| number(frame(frames, id), "physical"));
    let struck = ["critical", "physical", "stacked"];
    let struck = struck.map(|id| number(frame(frames, id), "physical").critical);
    expect(
        (
            (shown, plus, value(blow) > 0, over_the_kill, heavy),
            value(more) > value(first),
            struck,
        ),
        Expected::owner(
            "white, purple and gold at once; the last blow with its gold above it, also when it is \
             a critical one of four digits; a growing total; a critical strike, and none without \
             the item for it",
            (
                ([true; 3], true, true, true, [true; 3]),
                true,
                [true, false, false],
            ),
        ),
    );
    let faults = moments()
        .into_iter()
        .filter(|(id, _)| !written(frame(frames, id)));
    expect(
        faults.map(|(id, _)| id).collect::<Vec<_>>(),
        Expected::owner(
            "every number in the colour of its kind, with a dark edge",
            Vec::new(),
        ),
    );
}

fn expect_coins(frames: &[FrameCapture]) {
    let sound = &frame(frames, "killing_blow_and_gold").sound;
    let coins = sound
        .started
        .iter()
        .filter(|(_, event)| event == "General.Coins");
    expect(
        (coins.count(), sound.peak_millionths > 50_000),
        Expected::owner("the kill rings once, in a loud fight", (1, true)),
    );
}

fn expect_spent_dagon(frames: &[FrameCapture]) {
    let frame = frame(frames, "dagon_refused");
    let cue = |event: &str| frame.sound.started.iter().any(|(_, heard)| heard == event);
    let dagon = frame.world.units.iter().flat_map(|unit| &unit.items);
    let dagon = dagon.filter(|item| item.key.as_deref().is_some_and(|key| key.contains("dagon")));
    let resting = dagon.map(|item| item.cooldown_left > 0).collect::<Vec<_>>();
    expect(
        (
            resting,
            value(number(frame, "magical")) > 0,
            cue("General.CastFail_ItemInCooldown"),
        ),
        Expected::owner(
            "used once by its key, with its damage, and refused once",
            (vec![true], true, true),
        ),
    );
}

fn expect_reach(frames: &[FrameCapture]) {
    let frame = frame(frames, "dagon_aimed");
    let rings = frame.effects.iter();
    let rings = rings.filter(|effect| effect.root.contains("range_ring"));
    let rings = rings.map(|ring| {
        let drawn = ring.draws.iter().filter(|draw| draw.count > 0);
        (ring.points[1][0], drawn.count())
    });
    expect(
        rings.collect::<Vec<_>>(),
        Expected::contract(
            "one ring, 640 units wide as the item says, of a line and the ground it shades",
            vec![(640.0, 2)],
        ),
    );
    let called_off = &self::frame(frames, "dagon_called_off_in_a_pause").effects;
    let left = called_off
        .iter()
        .filter(|effect| effect.root.contains("range_ring"));
    expect(
        left.count(),
        Expected::owner(
            "no ring once the aim is called off, though the game stands",
            0,
        ),
    );
}

#[test]
fn the_numbers_of_a_live_duel_are_drawn_in_their_colours() {
    expect_numbers(native());
}

#[test]
fn a_kill_in_a_live_duel_rings_its_gold() {
    expect_coins(native());
}

#[test]
fn a_spent_dagon_hurts_rests_and_is_refused_a_second_time() {
    expect_spent_dagon(native());
}

#[test]
fn an_aimed_dagon_shows_how_far_it_reaches() {
    expect_reach(native());
}

/// These start a browser. Gates find them by the name of this module.
mod chromium {
    use super::*;
    use gemdota2_testkit::capture::web::WebHarness;

    #[test]
    fn a_browser_uses_the_same_items_shows_the_same_numbers_and_plays_the_same_coins() {
        let specs = specs();
        let _gpu = super::super::super::gpu_permit();
        let web = WebHarness::discover().expect("Chromium WebGPU harness");
        let web = web
            .capture_batch(&specs)
            .expect("capture the duel in a browser");
        drop(_gpu);
        save(&web, "chromium");
        expect_numbers(&web);
        expect_coins(&web);
        expect_spent_dagon(&web);
        expect_reach(&web);
        let told = |frames: &[FrameCapture]| {
            let told = frames
                .iter()
                .map(|frame| (frame.ui.floaters.clone(), frame.sound.clone()));
            told.collect::<Vec<_>>()
        };
        expect(
            told(&web) == told(native()),
            Expected::owner(
                "the same numbers in the same places, and the same samples",
                true,
            ),
        );
    }
}
