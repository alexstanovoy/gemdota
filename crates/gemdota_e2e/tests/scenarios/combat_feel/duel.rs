//! Axe against Pudge in the local demo, by keys and clicks, as it looks and sounds on native Vulkan
//! and in headless Chromium.
use super::super::deterministic_capture::{capture_out_dir, native_harness};
use dotaoss_proto::{Cheat, HeroId};
use gemdota_cooker::{CookOptions, HeroSelection, MapChoice};
use gemdota_present::capture::{DuelPlace, DuelStep, FloaterSnapshot};
use gemdota_testkit::{
    Expected,
    capture::{
        CameraTarget, CaptureBackend, CapturePerspective, CaptureScene, FrameCapture, FrameSpec,
        save_png,
    },
    expect,
};
use std::{collections::BTreeSet, path::PathBuf, sync::OnceLock};

const VIEWPORT: [u32; 2] = [1920, 1080];
/// The colour of gold in the numbers.
const GOLD: [u8; 3] = [255, 212, 20];
const ITEMS: [&str; 3] = ["moon_shard", "dagon", "power_treads"];

fn pack() -> &'static PathBuf {
    static PACK: OnceLock<PathBuf> = OnceLock::new();
    PACK.get_or_init(|| {
        let heroes = ["npc_dota_hero_axe", "npc_dota_hero_pudge"].map(str::to_owned);
        let dota = gemdota_testkit::resolve_dota_dir();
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
    // The number of the spell leaves while the gold of the kill is still in the air. That fades from the
    // first, so the spell is cast as soon as it can be old enough by the next blow.
    let spell = [
        first.clone(),
        vec![DuelStep::Point(DuelPlace::Enemy), DuelStep::Wait(2)],
        cast("KeyX").into(),
        vec![wait_for("magical", false)],
        attack(DuelPlace::Enemy).into(),
        vec![
            DuelStep::Wound {
                place: DuelPlace::Enemy,
                health: 2,
            },
            wait_for("gold", false),
            DuelStep::Wait(10),
        ],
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
        ("spell_then_kill_and_gold", spell),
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
    // Each is put up to five pixels to a side. Half the digits of gold and half those of a critical
    // blow are 20 pixels high.
    across <= 12 && up >= 22
}

fn value(number: &FloaterSnapshot) -> u32 {
    let digits = number.text.trim_start_matches('+');
    digits.parse().expect("a number")
}

/// The left, top, right and bottom of the label of a number, in pixels.
fn area(number: &FloaterSnapshot) -> [usize; 4] {
    let [x, y, width, height] = number.bounds_q6.map(|raw| (raw / 64).max(0) as usize);
    [x, y, x + width, y + height]
}

fn pixel(frame: &FrameCapture, x: usize, y: usize) -> &[u8] {
    let at = (y * VIEWPORT[0] as usize + x) * 4;
    &frame.rgba8[at..at + 3]
}

/// Whether `pixel` is no farther than `reach` from `target` in any channel.
fn near(pixel: &[u8], target: [u8; 3], reach: u8) -> bool {
    let mut channels = pixel.iter().zip(target);
    channels.all(|(a, b)| a.abs_diff(b) <= reach)
}

/// Runs of neighbouring columns that hold what is asked for: where each starts, how wide it is,
/// and from which row to which it reaches.
fn runs(area: [usize; 4], is: impl Fn(usize, usize) -> bool) -> Vec<[usize; 4]> {
    let [left, top, right, bottom] = area;
    let mut runs: Vec<[usize; 4]> = Vec::new();
    for x in left..right {
        let mut rows = (top..bottom).filter(|&y| is(x, y));
        let Some(first) = rows.next() else {
            continue;
        };
        let last = rows.next_back().unwrap_or(first);
        match runs.last_mut() {
            Some(run) if run[0] + run[1] == x => {
                *run = [run[0], run[1] + 1, run[2].min(first), run[3].max(last)];
            }
            _ => runs.push([x, 1, first, last]),
        }
    }
    runs
}

/// What gold looks like in the pixels of a frame, from the left to the right: `+`, `coin` or
/// `digit` for each mark, by its shape and colour alone.
fn marks(frame: &FrameCapture) -> Vec<&'static str> {
    let [left, top, right, bottom] = area(number(frame, "gold"));
    let area = [left.saturating_sub(50), top, right + 50, bottom];
    // Coins are of darker and redder shades than the text.
    let orange = |x, y| {
        let pixel = pixel(frame, x, y);
        let [red, green, blue] = [0, 1, 2].map(|channel| i32::from(pixel[channel]));
        red > 150 && red - green > 45 && green - blue > 45
    };
    let coins = runs(area, orange).into_iter().filter(|run| run[1] >= 8);
    let coins = coins.map(|run| (run[0], "coin"));
    let written = runs(area, |x, y| near(pixel(frame, x, y), GOLD, 24)).into_iter();
    let written: Vec<_> = written.filter(|run| run[1] >= 3).collect();
    let high = |run: &[usize; 4]| run[3] - run[2] + 1;
    let tallest = written.iter().map(high).max().unwrap_or(0);
    let text = written.iter().map(|run| {
        let low = high(run) * 10 < tallest * 7;
        (run[0], if low { "+" } else { "digit" })
    });
    let mut marks: Vec<_> = text.chain(coins).collect();
    marks.sort_unstable();
    marks.into_iter().map(|(_, mark)| mark).collect()
}

/// The pixels of a frame that a number has in its own colour.
fn ink(frame: &FrameCapture, number: &FloaterSnapshot) -> Vec<[usize; 2]> {
    let colour = match number.kind.as_str() {
        "physical" => [255, 255, 255],
        "magical" => [180, 92, 255],
        "pure" => [255, 200, 30],
        _ => GOLD,
    };
    let [left, top, right, bottom] = area(number);
    let pixels = (top..bottom).flat_map(|y| (left..right).map(move |x| [x, y]));
    let own = pixels.filter(|&[x, y]| near(pixel(frame, x, y), colour, 24));
    own.collect()
}

/// How high the digits of a number are in a frame, if it were drawn at its full size.
fn digit_height(frame: &FrameCapture, number: &FloaterSnapshot) -> f32 {
    let rows = ink(frame, number).into_iter().map(|[_, y]| y);
    let rows = rows.clone().max().zip(rows.min());
    let rows = rows.map_or(0, |(last, first)| last - first + 1);
    rows as f32 * 65536.0 / number.scale_q16 as f32
}

/// How much of the border of `ink` has a dark pixel no farther than three from it, in percent. The
/// edge of a number is black; the world behind it seldom is.
fn edged(frame: &FrameCapture, ink: &[[usize; 2]]) -> usize {
    let around = |[x, y]: [usize; 2], reach: usize| {
        let rows = y - reach..=y + reach;
        rows.flat_map(move |y| (x - reach..=x + reach).map(move |x| [x, y]))
    };
    let own: BTreeSet<_> = ink.iter().copied().collect();
    let border = ink.iter().copied();
    let border = border.filter(|&at| around(at, 1).any(|next| !own.contains(&next)));
    let border: Vec<_> = border.collect();
    let dark = |[x, y]: [usize; 2]| {
        let light = pixel(frame, x, y).iter().map(|&channel| u32::from(channel));
        light.sum::<u32>() < 3 * 30
    };
    let edged = border.iter().filter(|&&at| around(at, 3).any(dark));
    edged.count() * 100 / border.len().max(1)
}

/// Whether each number of a frame that has not begun to fade is written in its colour with a dark
/// edge around it.
fn written(frame: &FrameCapture) -> bool {
    let whole = |number: &&FloaterSnapshot| number.opacity_q16 == 65536;
    let mut numbers = frame.ui.floaters.iter().filter(whole);
    numbers.all(|number| {
        let ink = ink(frame, number);
        // At least 27 with the edge, and at most 8 without it.
        ink.len() > 60 && edged(frame, &ink) >= 18
    })
}

fn expect_numbers(frames: &[FrameCapture]) {
    let kinds = frame(frames, "three_kinds");
    let shown = ["physical", "magical", "pure"].map(|kind| value(number(kinds, kind)) > 0);
    let gold = frame(frames, "killing_blow_and_gold");
    let order = ["killing_blow_and_gold", "critical_kill_and_gold"].map(|id| {
        let frame = frame(frames, id);
        (marks(frame), value(number(frame, "gold")).to_string().len())
    });
    let plus = order.iter().all(|(marks, digits)| {
        let read = ["+"].into_iter().chain(["digit"].repeat(*digits));
        marks.iter().copied().eq(read)
    });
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
            "white, purple and gold at once; the last blow with its gold above it as a plus and \
             digits with no coin among them, also when it is a critical one of four digits; a \
             growing total; a critical strike, and none without the item for it",
            (
                ([true; 3], true, true, true, [true; 3]),
                true,
                [true, false, false],
            ),
        ),
    );
    // The banner of a pause lies over the numbers, as in the game.
    let clear = moments()
        .into_iter()
        .filter(|(id, _)| *id != "dagon_called_off_in_a_pause");
    let faults = clear.filter(|(id, _)| !written(frame(frames, id)));
    expect(
        faults.map(|(id, _)| id).collect::<Vec<_>>(),
        Expected::owner(
            "every number in the colour of its kind, with a dark edge",
            Vec::new(),
        ),
    );
}

/// How high digits are drawn, in pixels of the frame.
fn expect_sizes(frames: &[FrameCapture]) {
    let height = |id: &str, kind: &str| {
        let frame = frame(frames, id);
        digit_height(frame, number(frame, kind))
    };
    let plain = height("stacked", "physical");
    let critical = ["critical", "critical_kill_and_gold"].map(|id| height(id, "physical"));
    let gold = ["killing_blow_and_gold", "critical_kill_and_gold"].map(|id| height(id, "gold"));
    expect(
        (
            (11.0..=14.0).contains(&plain),
            critical.map(|height| (15.0..=18.5).contains(&height)),
            gold.map(|height| (19.5..=23.0).contains(&height)),
        ),
        Expected::owner(
            "digits of damage are 12 pixels high, 17 after a critical blow, and those of gold 22 \
             as in the game",
            (true, [true; 2], [true; 2]),
        ),
    );
}

/// The gold of a kill and the purple number of the spell before it, which is fading and on its way
/// up, by the colours of the frame.
fn expect_apart(frames: &[FrameCapture]) {
    let frame = frame(frames, "spell_then_kill_and_gold");
    let [gold, spell] = ["gold", "magical"].map(|kind| number(frame, kind));
    let rows = ink(frame, gold).into_iter().map(|[_, y]| y);
    let rows = rows.clone().min().zip(rows.max());
    let (first, last) = rows.expect("ink of gold");
    // Fading, it is mixed with the world, which has no purple of its own here.
    let purple = |x, y| {
        let pixel = pixel(frame, x, y);
        let [red, green, blue] = [0, 1, 2].map(|channel| i32::from(pixel[channel]));
        blue - green > 40 && red - green > 10
    };
    let digits = runs(area(spell), purple).into_iter();
    let digits: Vec<_> = digits.filter(|run| run[1] >= 3).collect();
    let top = digits.iter().map(|run| run[2]).min();
    expect(
        (
            marks(frame),
            (19..=23).contains(&(last - first + 1)),
            spell.opacity_q16 < 65536,
            digits.len(),
            top.is_some_and(|top| top > last + 2),
        ),
        Expected::owner(
            "gold about 22 pixels high, and all three digits of the spell clear below it",
            (vec!["+", "digit", "digit", "digit"], true, true, 3, true),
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
    let rings = rings.filter(|effect| effect.root.contains("range_display"));
    let rings = rings.map(|ring| {
        let drawn = ring.draws.iter().filter(|draw| draw.count > 0);
        (ring.points[1][0], drawn.count())
    });
    expect(
        rings.collect::<Vec<_>>(),
        Expected::contract(
            "one ring, 700 units wide with Dagon's cast range bonus, of an edge, the light in it and its shade",
            vec![(700.0, 3)],
        ),
    );
    let called_off = &self::frame(frames, "dagon_called_off_in_a_pause").effects;
    let left = called_off
        .iter()
        .filter(|effect| effect.root.contains("range_display"));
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
fn the_numbers_of_a_live_duel_are_as_large_as_they_should_be() {
    expect_sizes(native());
}

#[test]
fn the_gold_of_a_kill_stays_clear_of_the_spell_before_it() {
    expect_apart(native());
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
    use gemdota_testkit::capture::web::WebHarness;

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
        expect_sizes(&web);
        expect_apart(&web);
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

#[test]
#[ignore = "red: GD-G01-011: nothing starts the blood and the flash of a blow"]
fn a_blow_on_a_hero_draws_blood_and_flashes() {
    use super::super::{
        duel::Duel,
        hud_heroes::{expect_that, hero},
    };
    use dotaoss_proto::Target;
    use gemdota_engine::api::Action;

    let mut duel = Duel::against(hero("abaddon"), HeroId::AXE, [140, 0]);
    let foe = duel.foe.expect("enemy Axe");
    duel.screen.forget();
    duel.screen.order(Action::Attack(Target::Unit(foe)));
    let mut blood = 0u32;
    let mut flash = 0u32;
    for _ in 0..48 {
        duel.ticks(1);
        blood = blood.max(duel.screen.drawn("generic_hit_blood"));
        flash = flash.max(duel.screen.drawn("damage_flash"));
    }
    expect_that(
        (duel.screen.heard("Hero_Abaddon.Attack"), duel.screen.peak()),
        duel.screen.heard("Hero_Abaddon.Attack") > 0 && duel.screen.peak() > 0.05,
        "Abaddon's attack is heard",
    );
    expect(
        [
            ("generic_hit_blood.vpcf", blood > 0),
            ("damage_flash.vpcf", flash > 0),
        ],
        Expected::contract(
            "a melee blow on a hero draws both blood and a damage flash",
            [
                ("generic_hit_blood.vpcf", true),
                ("damage_flash.vpcf", true),
            ],
        ),
    );
}
