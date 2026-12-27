//! Deterministic GPU-rendered E2E verification for:
//! - Observer Ward vs Sentry Ward distinct models (`npc_units.txt` `skin` + default `wearable`
//!   ambient particles `ward.vpcf` vs `ward_true_sight.vpcf`)
//! - Stock center-screen channeling progress bar (`DOTAChannelBar`) for hero abilities (Enigma
//!   Black Hole), Town Portal Scroll (`item_tpscroll`), and channeled items (`item_meteor_hammer`),
//!   verifying smooth right-to-left shrink and clean disappearance on cancel/completion
use super::{
    deterministic_capture::{capture_out_dir, native_harness},
    pack_cache::ensure_dual_pack,
};
use dotaoss_proto::{AbilitySlot, Cheat, HeroId, ItemSlot, Target, Team, UnitKind, UnitView, Vec2};
use gemdota2_cooker::{CookOptions, HeroSelection, MapChoice};
use gemdota2_engine::api::{Action, Input, Phase};
use gemdota2_scratch::Scratch;
use gemdota2_testkit::{
    Client, Expected, Server,
    capture::{
        CameraTarget, CaptureBackend, CaptureBatching, CapturePerspective, CaptureScene,
        EffectSnapshot, FrameCapture, FrameSpec, NativeHarness, ParityPolicy, WebHarness,
        compare_captures, save_comparison_artifacts, save_png, spells::STAGE, world_actors::on_map,
    },
    expect, resolve_dota_dir,
};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    sync::OnceLock,
};

const VIEWPORT: [u32; 2] = [1920, 1080];
const LEAD_TICKS: u32 = 12;
const FRAMES_PER_TICK: u8 = 2;

fn pack_dir(native: &NativeHarness) -> &'static PathBuf {
    static PACK: OnceLock<PathBuf> = OnceLock::new();
    PACK.get_or_init(|| {
        let heroes = ["npc_dota_hero_enigma", "npc_dota_hero_axe"]
            .into_iter()
            .map(str::to_owned)
            .collect();
        let mut options = CookOptions::for_map(
            resolve_dota_dir(),
            MapChoice::Dota,
            HeroSelection::List(heroes),
        );
        for tpl in ["npc_dota_observer_wards", "npc_dota_sentry_wards"] {
            options.extra_templates.insert(tpl.to_owned());
        }
        for item in [
            "item_ward_observer",
            "item_ward_sentry",
            "item_tpscroll",
            "item_meteor_hammer",
        ] {
            options.extra_items.insert(item.to_owned());
        }
        options.include_audio = false;
        options.include_all_units = false;
        options.tier = native.asset_tier();
        ensure_dual_pack(&options)
    })
}

fn on_stage([x, y]: [i32; 2]) -> [i32; 2] {
    on_map([STAGE[0] + x, STAGE[1] + y])
}

fn vec2_stage(offset: [i32; 2]) -> Vec2 {
    let [x, y] = on_stage(offset);
    Vec2::from_ints(x, y)
}

fn hero_id(key: &str) -> HeroId {
    dotaoss_core::hero_by_key(key).expect("stock hero")
}

fn order(player: &mut Client, action: Action) {
    let stamp = player.frame().presented();
    player.act(Input::Play(stamp, action));
}

fn setup(player: &mut Client, cheat: Cheat) {
    order(player, Action::Setup(cheat));
}

fn settle(a: &mut Client, b: &mut Client, ticks: usize) {
    for _ in 0..ticks {
        Client::step(a, b);
    }
}

fn unit_by_key<'a>(player: &'a mut Client, key: &str) -> &'a UnitView {
    player
        .frame()
        .snapshot()
        .units
        .iter()
        .find(|u| u.template.and_then(|t| t.key()) == Some(key))
        .unwrap_or_else(|| panic!("missing unit {key}"))
}

fn slot_of(hero: &UnitView, key: &str) -> AbilitySlot {
    let idx = hero
        .abilities
        .iter()
        .position(|ab| dotaoss_core::ability_def(ab.id).is_some_and(|d| d.key == key))
        .unwrap_or_else(|| panic!("missing ability {key}"));
    AbilitySlot::new(u8::try_from(idx).expect("slot fits u8")).expect("valid slot")
}

fn item_slot_of(hero: &UnitView, key: &str) -> ItemSlot {
    let want = dotaoss_core::item_by_key(key).expect("stock item");
    let idx = hero
        .items
        .iter()
        .position(|it| it.as_ref().map(|it| it.id) == Some(want))
        .unwrap_or_else(|| panic!("missing item {key}"));
    ItemSlot::new(u8::try_from(idx).expect("item slot fits u8")).expect("valid slot")
}

struct WardsRecording {
    replay: Vec<u8>,
    ready_tick: u32,
}

fn wards_recording() -> &'static WardsRecording {
    static REC: OnceLock<WardsRecording> = OnceLock::new();
    REC.get_or_init(|| {
        let scratch = Scratch::new("wards_side_by_side");
        let path = scratch.join("match.drp");
        let server = Server::solo_cheats_recording(path.clone());
        let [mut enigma, mut axe] = server.playing([
            hero_id("npc_dota_hero_enigma"),
            hero_id("npc_dota_hero_axe"),
        ]);

        setup(&mut enigma, Cheat::StartGame);
        setup(&mut enigma, Cheat::AllVision { on: true });
        setup(&mut enigma, Cheat::CreepSpawning { on: false });
        setup(&mut enigma, Cheat::TimeOfDay { night: false });
        setup(&mut enigma, Cheat::Levels { count: 24 });
        setup(&mut enigma, Cheat::MaxAbilities);
        setup(
            &mut enigma,
            Cheat::Teleport {
                at: vec2_stage([0, -240]),
            },
        );
        setup(
            &mut axe,
            Cheat::Teleport {
                at: vec2_stage([-1800, -1800]),
            },
        );
        order(&mut enigma, Action::Hold);
        order(&mut axe, Action::Hold);
        settle(&mut enigma, &mut axe, 8);

        // Give and place Observer Ward first, then Sentry Ward, so the two items do not combine
        // into `item_ward_dispenser` in inventory.
        setup(
            &mut enigma,
            Cheat::Item {
                item: dotaoss_core::item_by_key("item_ward_observer").expect("observer"),
            },
        );
        settle(&mut enigma, &mut axe, 4);
        let obs_slot = item_slot_of(
            unit_by_key(&mut enigma, "npc_dota_hero_enigma"),
            "item_ward_observer",
        );
        order(
            &mut enigma,
            Action::Use(obs_slot, Target::Pos(vec2_stage([-90, 0]))),
        );
        settle(&mut enigma, &mut axe, 10);

        setup(
            &mut enigma,
            Cheat::Item {
                item: dotaoss_core::item_by_key("item_ward_sentry").expect("sentry"),
            },
        );
        settle(&mut enigma, &mut axe, 4);
        let sen_slot = item_slot_of(
            unit_by_key(&mut enigma, "npc_dota_hero_enigma"),
            "item_ward_sentry",
        );
        order(
            &mut enigma,
            Action::Use(sen_slot, Target::Pos(vec2_stage([90, 0]))),
        );
        settle(&mut enigma, &mut axe, 10);

        // Move Enigma well outside the ward camera framing so both wards stand cleanly on ground.
        setup(
            &mut enigma,
            Cheat::Teleport {
                at: vec2_stage([-900, -900]),
            },
        );
        order(&mut enigma, Action::Hold);
        settle(&mut enigma, &mut axe, 16);

        let snap = enigma.frame().snapshot();
        let has_obs = snap
            .units
            .iter()
            .any(|u| u.template.and_then(|t| t.key()) == Some("npc_dota_observer_wards"));
        let has_sen = snap
            .units
            .iter()
            .any(|u| u.template.and_then(|t| t.key()) == Some("npc_dota_sentry_wards"));
        if !(has_obs && has_sen) {
            panic!(
                "expected both Observer and Sentry Wards spawned (obs={has_obs}, sen={has_sen})"
            );
        }
        let ready_tick = enigma.frame().header().tick;
        settle(&mut enigma, &mut axe, 10);

        enigma.act(Input::Leave);
        axe.act(Input::EndTurn);
        enigma.until("match ended", |app| matches!(app.phase(), Phase::Ended(_)));
        drop([enigma, axe]);
        drop(server);
        WardsRecording {
            replay: fs::read(&path).expect("read wards replay"),
            ready_tick,
        }
    })
}

struct ChannelRecording {
    replay: Vec<u8>,
    bh_early_tick: u32,
    bh_mid_tick: u32,
    bh_cancelled_tick: u32,
    tp_early_tick: u32,
    tp_mid_tick: u32,
    tp_cancelled_tick: u32,
    meteor_tick: u32,
    meteor_done_tick: u32,
}

fn channel_recording() -> &'static ChannelRecording {
    static REC: OnceLock<ChannelRecording> = OnceLock::new();
    REC.get_or_init(|| {
        let scratch = Scratch::new("channelbar_scenarios");
        let path = scratch.join("match.drp");
        let server = Server::solo_cheats_recording(path.clone());
        let [mut enigma, mut axe] = server.playing([
            hero_id("npc_dota_hero_enigma"),
            hero_id("npc_dota_hero_axe"),
        ]);

        setup(&mut enigma, Cheat::StartGame);
        setup(&mut enigma, Cheat::AllVision { on: true });
        setup(&mut enigma, Cheat::CreepSpawning { on: false });
        setup(&mut enigma, Cheat::TimeOfDay { night: false });
        setup(&mut enigma, Cheat::Wtf { on: true });
        setup(&mut enigma, Cheat::Levels { count: 24 });
        setup(&mut enigma, Cheat::MaxAbilities);
        setup(
            &mut enigma,
            Cheat::Item {
                item: dotaoss_core::item_by_key("item_meteor_hammer").expect("meteor hammer"),
            },
        );
        setup(
            &mut enigma,
            Cheat::Teleport {
                at: vec2_stage([0, 0]),
            },
        );
        setup(
            &mut axe,
            Cheat::Teleport {
                at: vec2_stage([450, 0]),
            },
        );
        order(&mut enigma, Action::Hold);
        order(&mut axe, Action::Hold);
        settle(&mut enigma, &mut axe, 10);

        // 1. Hero channeled ability: Enigma Black Hole (4.0s channel).
        let bh_slot = slot_of(
            unit_by_key(&mut enigma, "npc_dota_hero_enigma"),
            "enigma_black_hole",
        );
        order(
            &mut enigma,
            Action::Cast(bh_slot, Target::Pos(vec2_stage([160, 0]))),
        );
        let mut bh_start = None;
        for _ in 0..30 {
            Client::step(&mut enigma, &mut axe);
            if unit_by_key(&mut enigma, "npc_dota_hero_enigma")
                .channel
                .is_some()
            {
                bh_start = Some(enigma.frame().header().tick);
                break;
            }
        }
        let bh_start = bh_start.expect("Enigma Black Hole entered channel");
        settle(&mut enigma, &mut axe, 12);
        let bh_early_tick = enigma.frame().header().tick;
        if unit_by_key(&mut enigma, "npc_dota_hero_enigma")
            .channel
            .is_none()
        {
            panic!("Black Hole no longer channeling at early tick (start={bh_start})");
        }
        settle(&mut enigma, &mut axe, 54);
        let bh_mid_tick = enigma.frame().header().tick;
        if unit_by_key(&mut enigma, "npc_dota_hero_enigma")
            .channel
            .is_none()
        {
            panic!("Black Hole no longer channeling at mid tick");
        }
        order(&mut enigma, Action::Stop);
        settle(&mut enigma, &mut axe, 6);
        let bh_cancelled_tick = enigma.frame().header().tick;
        if unit_by_key(&mut enigma, "npc_dota_hero_enigma")
            .channel
            .is_some()
        {
            panic!("Black Hole channel did not clear after Stop");
        }

        // 2. Town Portal Scroll (`item_tpscroll`) toward allied Radiant tower.
        setup(&mut enigma, Cheat::Refresh);
        settle(&mut enigma, &mut axe, 4);
        let radiant_tower_pos = enigma
            .frame()
            .snapshot()
            .units
            .iter()
            .find(|u| u.team == Team::Radiant && u.kind == UnitKind::Tower)
            .expect("Radiant tower")
            .pos;
        order(
            &mut enigma,
            Action::Use(ItemSlot::TOWN_PORTAL, Target::Pos(radiant_tower_pos)),
        );
        let mut tp_started = false;
        for _ in 0..20 {
            Client::step(&mut enigma, &mut axe);
            if !enigma.frame().snapshot().teleports.is_empty() {
                tp_started = true;
                break;
            }
        }
        if !tp_started {
            panic!("Town Portal Scroll did not enter teleport channel");
        }
        settle(&mut enigma, &mut axe, 12);
        let tp_early_tick = enigma.frame().header().tick;
        if enigma.frame().snapshot().teleports.is_empty() {
            panic!("TP no longer channeling at early tick");
        }
        settle(&mut enigma, &mut axe, 45);
        let tp_mid_tick = enigma.frame().header().tick;
        if enigma.frame().snapshot().teleports.is_empty() {
            panic!("TP no longer channeling at mid tick");
        }
        order(&mut enigma, Action::Stop);
        settle(&mut enigma, &mut axe, 6);
        let tp_cancelled_tick = enigma.frame().header().tick;
        if !enigma.frame().snapshot().teleports.is_empty() {
            panic!("TP did not clear after Stop");
        }

        // 3. Channeled item: Meteor Hammer (`item_meteor_hammer`, 2.0s channel).
        setup(&mut enigma, Cheat::Refresh);
        settle(&mut enigma, &mut axe, 4);
        let meteor_slot = item_slot_of(
            unit_by_key(&mut enigma, "npc_dota_hero_enigma"),
            "item_meteor_hammer",
        );
        order(
            &mut enigma,
            Action::Use(meteor_slot, Target::Pos(vec2_stage([220, 0]))),
        );
        let mut meteor_started = false;
        for _ in 0..20 {
            Client::step(&mut enigma, &mut axe);
            if unit_by_key(&mut enigma, "npc_dota_hero_enigma")
                .action_phase
                .is_some_and(|p| p.phase == dotaoss_proto::UnitActionPhase::Channel)
            {
                meteor_started = true;
                break;
            }
        }
        if !meteor_started {
            panic!("Meteor Hammer did not enter item channel");
        }
        settle(&mut enigma, &mut axe, 18);
        let meteor_tick = enigma.frame().header().tick;
        if !unit_by_key(&mut enigma, "npc_dota_hero_enigma")
            .action_phase
            .is_some_and(|p| p.phase == dotaoss_proto::UnitActionPhase::Channel)
        {
            panic!("Meteor Hammer no longer channeling at capture tick");
        }
        settle(&mut enigma, &mut axe, 65);
        let meteor_done_tick = enigma.frame().header().tick;
        if unit_by_key(&mut enigma, "npc_dota_hero_enigma")
            .action_phase
            .is_some_and(|p| p.phase == dotaoss_proto::UnitActionPhase::Channel)
        {
            panic!("Meteor Hammer channel did not finish cleanly");
        }

        enigma.act(Input::Leave);
        axe.act(Input::EndTurn);
        enigma.until("match ended", |app| matches!(app.phase(), Phase::Ended(_)));
        drop([enigma, axe]);
        drop(server);
        ChannelRecording {
            replay: fs::read(&path).expect("read channelbar replay"),
            bh_early_tick,
            bh_mid_tick,
            bh_cancelled_tick,
            tp_early_tick,
            tp_mid_tick,
            tp_cancelled_tick,
            meteor_tick,
            meteor_done_tick,
        }
    })
}

fn tick_spec(
    id: &str,
    replay: &[u8],
    pack: &Path,
    tick: u32,
    play_from_tick: u32,
    perspective: CapturePerspective,
    zoom_steps: i32,
) -> FrameSpec {
    FrameSpec {
        id: id.to_owned(),
        scene: CaptureScene::Playback {
            frames_per_tick: FRAMES_PER_TICK,
        },
        replay_path: None,
        replay_bytes: Some(replay.to_vec()),
        pack_dir: pack.to_path_buf(),
        tick,
        play_from_tick: Some(play_from_tick),
        fraction_q16: 0,
        perspective,
        viewport: VIEWPORT,
        camera: CameraTarget::FocusPoint(on_map(STAGE)),
        zoom_steps,
        key_steps: Vec::new(),
        pointer_steps: Vec::new(),
        batching: CaptureBatching::Indirect,
    }
}

fn all_specs(pack: &Path) -> Vec<FrameSpec> {
    let wards = wards_recording();
    let ch = channel_recording();
    let ward_lead = wards.ready_tick.saturating_sub(LEAD_TICKS);
    let ch_lead = ch.bh_early_tick.saturating_sub(LEAD_TICKS + 15);
    vec![
        tick_spec(
            "wards_side_by_side",
            &wards.replay,
            pack,
            wards.ready_tick,
            ward_lead,
            CapturePerspective::Radiant,
            0,
        ),
        tick_spec(
            "wards_closeup",
            &wards.replay,
            pack,
            wards.ready_tick,
            ward_lead,
            CapturePerspective::Radiant,
            4,
        ),
        tick_spec(
            "channel_black_hole_early",
            &ch.replay,
            pack,
            ch.bh_early_tick,
            ch_lead,
            CapturePerspective::Radiant,
            0,
        ),
        tick_spec(
            "channel_black_hole_mid",
            &ch.replay,
            pack,
            ch.bh_mid_tick,
            ch_lead,
            CapturePerspective::Radiant,
            0,
        ),
        tick_spec(
            "channel_black_hole_cancelled",
            &ch.replay,
            pack,
            ch.bh_cancelled_tick,
            ch_lead,
            CapturePerspective::Radiant,
            0,
        ),
        tick_spec(
            "channel_tpscroll_early",
            &ch.replay,
            pack,
            ch.tp_early_tick,
            ch.tp_early_tick.saturating_sub(LEAD_TICKS + 15),
            CapturePerspective::Radiant,
            0,
        ),
        tick_spec(
            "channel_tpscroll_mid",
            &ch.replay,
            pack,
            ch.tp_mid_tick,
            ch.tp_early_tick.saturating_sub(LEAD_TICKS + 15),
            CapturePerspective::Radiant,
            0,
        ),
        tick_spec(
            "channel_tpscroll_cancelled",
            &ch.replay,
            pack,
            ch.tp_cancelled_tick,
            ch.tp_early_tick.saturating_sub(LEAD_TICKS + 15),
            CapturePerspective::Radiant,
            0,
        ),
        tick_spec(
            "channel_meteor_hammer",
            &ch.replay,
            pack,
            ch.meteor_tick,
            ch.meteor_tick.saturating_sub(LEAD_TICKS + 15),
            CapturePerspective::Radiant,
            0,
        ),
        tick_spec(
            "channel_meteor_done",
            &ch.replay,
            pack,
            ch.meteor_done_tick,
            ch.meteor_tick.saturating_sub(LEAD_TICKS + 15),
            CapturePerspective::Radiant,
            0,
        ),
    ]
}

fn native_frames() -> &'static BTreeMap<String, FrameCapture> {
    static FRAMES: OnceLock<BTreeMap<String, FrameCapture>> = OnceLock::new();
    FRAMES.get_or_init(|| {
        let native = native_harness();
        let specs = all_specs(pack_dir(native));
        let _gpu = super::gpu_permit();
        let captured = native
            .capture_batch(&specs)
            .expect("capture native Vulkan wards & channelbar frames");
        if let Some(dir) = capture_out_dir() {
            fs::create_dir_all(&dir).expect("create capture output dir");
            for (spec, frame) in specs.iter().zip(&captured) {
                let path = dir.join(format!("{}_native.png", spec.id));
                save_png(&path, VIEWPORT[0], VIEWPORT[1], &frame.rgba8).expect("save native png");
            }
        }
        specs
            .into_iter()
            .zip(captured)
            .map(|(spec, frame)| (spec.id, frame))
            .collect()
    })
}

fn effects_matching<'a>(frame: &'a FrameCapture, needle: &str) -> Vec<&'a EffectSnapshot> {
    frame
        .effects
        .iter()
        .filter(|e| e.root.contains(needle))
        .collect()
}

fn total_draws(effect: &EffectSnapshot) -> u32 {
    effect.draws.iter().map(|d| d.count).sum()
}

fn count_pixels(
    rgba: &[u8],
    x_range: std::ops::Range<u32>,
    y_range: std::ops::Range<u32>,
    pred: impl Fn([i32; 3]) -> bool,
) -> usize {
    let mut hits = 0usize;
    let w = VIEWPORT[0];
    for y in y_range {
        let row = (y * w) as usize;
        for x in x_range.clone() {
            let idx = (row + x as usize) * 4;
            let rgb = [
                i32::from(rgba[idx]),
                i32::from(rgba[idx + 1]),
                i32::from(rgba[idx + 2]),
            ];
            if pred(rgb) {
                hits += 1;
            }
        }
    }
    hits
}

/// Measure horizontal span of `#ChannelBarProgress` teal-blue gradient fill inside the stock
/// `#ChannelBarChannel` region (`x=[844..1130], y=[754..780]` at 1920x1080).
fn channel_bar_fill_span(rgba: &[u8]) -> (usize, Option<u32>, Option<u32>) {
    let w = VIEWPORT[0];
    let mut count = 0usize;
    let mut min_x = None::<u32>;
    let mut max_x = None::<u32>;
    // Sample interior rows avoiding top/bottom 2px dark border and centered white text band.
    for y in [756_u32, 757, 758, 775, 776, 777] {
        let row = (y * w) as usize;
        for x in 844..1130_u32 {
            let idx = (row + x as usize) * 4;
            let [r, g, b] = [
                i32::from(rgba[idx]),
                i32::from(rgba[idx + 1]),
                i32::from(rgba[idx + 2]),
            ];
            // Stock gradient `#5D787E -> #9DC0CB -> #96BAC3 -> #688B8F` (cool teal-slate).
            let is_fill = b >= 110 && g >= 105 && r >= 75 && b > r + 15 && g > r + 10;
            if is_fill {
                count += 1;
                min_x = Some(min_x.map_or(x, |m| m.min(x)));
                max_x = Some(max_x.map_or(x, |m| m.max(x)));
            }
        }
    }
    (count, min_x, max_x)
}

/// Count dark `#000000ee` top/bottom border pixels along `#ChannelBarChannel` (`x=[846..1126]`,
/// `y in {752, 753, 780, 781}` at 1920x1080): hundreds when shown, `0` when collapsed.
fn channel_bar_border_pixels(rgba: &[u8]) -> usize {
    let w = VIEWPORT[0];
    let mut hits = 0usize;
    for y in [752_u32, 753, 780, 781] {
        let row = (y * w) as usize;
        for x in 846..1126_u32 {
            let idx = (row + x as usize) * 4;
            if rgba[idx] < 35 && rgba[idx + 1] < 35 && rgba[idx + 2] < 35 {
                hits += 1;
            }
        }
    }
    hits
}

#[test]
fn observer_and_sentry_wards_render_distinct_models_skins_and_ambient_fx() {
    let frames = native_frames();
    let closeup = &frames["wards_closeup"];
    let wide = &frames["wards_side_by_side"];

    let obs_fx = effects_matching(closeup, "/ward.vpcf");
    let sen_fx = effects_matching(closeup, "ward_true_sight.vpcf");
    let obs_draws: u32 = obs_fx.iter().map(|e| total_draws(e)).sum();
    let sen_draws: u32 = sen_fx.iter().map(|e| total_draws(e)).sum();

    // Observer Ward sits left of screen center (`x < 960`), Sentry Ward sits right (`x > 960`).
    let is_warm_yellow = |[r, g, b]: [i32; 3]| r > 170 && g > 130 && r - b > 60;
    let is_sentry_blue = |[r, _, b]: [i32; 3]| b > 175 && b - r > 55;

    let left_yellow = count_pixels(&closeup.rgba8, 600..955, 220..760, is_warm_yellow);
    let right_yellow = count_pixels(&closeup.rgba8, 965..1320, 220..760, is_warm_yellow);
    let left_blue = count_pixels(&closeup.rgba8, 600..955, 220..760, is_sentry_blue);
    let right_blue = count_pixels(&closeup.rgba8, 965..1320, 220..760, is_sentry_blue);
    let wide_right_blue = count_pixels(&wide.rgba8, 965..1320, 250..750, is_sentry_blue);

    expect(
        (
            obs_draws > 0,
            sen_draws > 0,
            left_yellow >= 1000 && left_yellow > right_yellow * 4,
            right_blue >= 1000 && right_blue > left_blue * 3,
            wide_right_blue >= 100,
        ),
        Expected::contract(
            "Observer Ward (left) renders skin 0 + warm yellow glow + ward.vpcf while Sentry Ward (right) renders skin 1 + bright cyan/blue eye + ward_true_sight.vpcf",
            (true, true, true, true, true),
        ),
    );
}

#[test]
fn channel_bar_renders_advances_and_hides_for_abilities_tp_and_items() {
    let frames = native_frames();
    let (bh_early_px, bh_early_l, bh_early_r) =
        channel_bar_fill_span(&frames["channel_black_hole_early"].rgba8);
    let (bh_mid_px, bh_mid_l, bh_mid_r) =
        channel_bar_fill_span(&frames["channel_black_hole_mid"].rgba8);
    let bh_early_border = channel_bar_border_pixels(&frames["channel_black_hole_early"].rgba8);
    let bh_cancel_border = channel_bar_border_pixels(&frames["channel_black_hole_cancelled"].rgba8);
    let (bh_cancel_px, _, _) = channel_bar_fill_span(&frames["channel_black_hole_cancelled"].rgba8);

    let (tp_early_px, tp_early_l, tp_early_r) =
        channel_bar_fill_span(&frames["channel_tpscroll_early"].rgba8);
    let (tp_mid_px, tp_mid_l, tp_mid_r) =
        channel_bar_fill_span(&frames["channel_tpscroll_mid"].rgba8);
    let tp_early_border = channel_bar_border_pixels(&frames["channel_tpscroll_early"].rgba8);
    let tp_cancel_border = channel_bar_border_pixels(&frames["channel_tpscroll_cancelled"].rgba8);
    let (tp_cancel_px, _, _) = channel_bar_fill_span(&frames["channel_tpscroll_cancelled"].rgba8);

    let (meteor_px, meteor_l, meteor_r) =
        channel_bar_fill_span(&frames["channel_meteor_hammer"].rgba8);
    let meteor_border = channel_bar_border_pixels(&frames["channel_meteor_hammer"].rgba8);
    let meteor_done_border = channel_bar_border_pixels(&frames["channel_meteor_done"].rgba8);
    let (meteor_done_px, _, _) = channel_bar_fill_span(&frames["channel_meteor_done"].rgba8);

    let bh_shrinks = bh_early_l == bh_mid_l
        && bh_early_r
            .zip(bh_mid_r)
            .is_some_and(|(er, mr)| er > mr + 40);
    let tp_shrinks = tp_early_l == tp_mid_l
        && tp_early_r
            .zip(tp_mid_r)
            .is_some_and(|(er, mr)| er > mr + 40);
    let meteor_shown = meteor_px >= 600
        && meteor_border >= 400
        && meteor_l.zip(meteor_r).is_some_and(|(l, r)| r > l + 60);

    expect(
        (
            bh_early_px >= 1000 && bh_early_border >= 400,
            bh_mid_px >= 400 && bh_mid_px < bh_early_px,
            bh_shrinks,
            bh_cancel_border == 0 && bh_cancel_px < 40,
            tp_early_px >= 1000 && tp_early_border >= 400,
            tp_mid_px >= 400 && tp_mid_px < tp_early_px,
            tp_shrinks,
            tp_cancel_border == 0 && tp_cancel_px < 40,
            meteor_shown,
            meteor_done_border == 0 && meteor_done_px < 40,
        ),
        Expected::contract(
            "stock DOTAChannelBar renders, shrinks smoothly right-to-left, and hides cleanly on cancel/completion for Black Hole, TP Scroll, and Meteor Hammer",
            (true, true, true, true, true, true, true, true, true, true),
        ),
    );
}

/// Browser parity tests discovered by gate tooling via module name `chromium`.
mod chromium {
    use super::*;

    #[test]
    fn wards_and_channel_bar_match_in_chromium_webgpu() {
        let native = native_harness();
        let pack = pack_dir(native);
        let native_map = native_frames();
        let parity_ids = [
            "wards_side_by_side",
            "wards_closeup",
            "channel_black_hole_early",
            "channel_black_hole_mid",
            "channel_black_hole_cancelled",
            "channel_tpscroll_early",
            "channel_tpscroll_mid",
            "channel_meteor_hammer",
        ];
        let specs: Vec<FrameSpec> = all_specs(pack)
            .into_iter()
            .filter(|s| parity_ids.contains(&s.id.as_str()))
            .collect();
        let out = capture_out_dir();
        let _gpu = super::super::gpu_permit();
        let web = WebHarness::discover().expect("Chromium WebGPU harness");
        let web_frames = web
            .capture_batch(&specs)
            .expect("capture wards and channelbar frames in Chromium WebGPU");

        let mut failures = Vec::new();
        for (spec, wf) in specs.iter().zip(web_frames) {
            let nf = &native_map[&spec.id];
            let cmp = compare_captures(nf, &wf, &ParityPolicy::native_vs_web());
            if let Some(dir) = &out {
                save_comparison_artifacts(dir, &spec.id, nf, &wf, &cmp)
                    .expect("save native vs web comparison");
            }
            failures.extend(cmp.failures.iter().map(|why| format!("{}: {why}", spec.id)));
        }
        expect(
            failures,
            Expected::contract(
                "Observer/Sentry Wards and stock DOTAChannelBar match bit-for-bit between native Vulkan and Chromium WebGPU",
                Vec::<String>::new(),
            ),
        );
    }
}
