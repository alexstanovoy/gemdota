//! World bodies that a dash hides, as the match tells it by `HIDDEN_BODY` and `OUT_OF_GAME`
//! (Morphling Waveform, Storm Spirit Ball Lightning, Void Spirit Dissimilate), and
//! real-match Morphling Morph into Axe (`morphling_replicate`) + revert (`morphling_morph_replicate`)
//! across both own and enemy views on Native Vulkan and Chromium WebGPU.
use super::{
    deterministic_capture::{capture_out_dir, native_harness},
    pack_cache::ensure_dual_pack,
};
use dotaoss_proto::{Cheat, EffectId, HeroId, SlotId, Target, Vec2};
use gemdota_cooker::{CookOptions, HeroSelection, MapChoice};
use gemdota_engine::api::Action;
use gemdota_scratch::Scratch;
use gemdota_testkit::{
    Client, Expected, Server,
    capture::{
        CameraTarget, CaptureBackend, CaptureBatching, CapturePerspective, CaptureScene,
        FrameCapture, FrameSpec, NativeHarness, ParityPolicy, UnitSnapshot, WebHarness,
        compare_captures, save_comparison_artifacts, world_actors::on_map,
    },
    expect, resolve_dota_dir,
};
use std::{collections::BTreeMap, fs, path::PathBuf, sync::OnceLock};

const VIEWPORT: [u32; 2] = [1920, 1080];
const STAGE: [i32; 2] = [-3900, -3500];
const LEAD_TICKS: u32 = 10;

use gemdota_testkit::stage::{
    capture_map_with_json, order, seat_ability_slot as slot_of, settle, setup, teleport,
};

struct HiddenAndFormsRecording {
    morph_replay: Vec<u8>,
    morph_before_tick: u32,
    morph_wave_tick: u32,
    morph_after_tick: u32,
    morph_swap_tick: u32,
    morph_revert_tick: u32,
    morph_xy: [i32; 2],
    storm_void_replay: Vec<u8>,
    storm_before_tick: u32,
    storm_ball_tick: u32,
    void_dissim_tick: u32,
    storm_void_xy: [i32; 2],
}

fn recording() -> &'static HiddenAndFormsRecording {
    static REC: OnceLock<HiddenAndFormsRecording> = OnceLock::new();
    REC.get_or_init(|| {
        let scratch = Scratch::new("hidden-and-forms-recording");
        let morph_path = scratch.path().join("morph_axe.gdr");
        let storm_void_path = scratch.path().join("storm_void.gdr");

        // 1. Morphling Waveform (before, mid-dash, after) + REAL live-match Morph into Axe + revert
        let (
            morph_before_tick,
            morph_wave_tick,
            morph_after_tick,
            morph_swap_tick,
            morph_revert_tick,
            morph_xy,
        ) = {
            let server = Server::match_cheats_recording(morph_path.clone());
            let [mut morph, mut axe] = server.playing([HeroId::MORPHLING, HeroId::AXE]);
            setup(&mut morph, Cheat::AllVision { on: true });
            setup(&mut morph, Cheat::StartGame);
            setup(&mut morph, Cheat::CreepSpawning { on: false });
            setup(&mut morph, Cheat::TimeOfDay { night: false });
            setup(&mut morph, Cheat::Wtf { on: true });
            for p in [&mut morph, &mut axe] {
                setup(p, Cheat::Levels { count: 24 });
                setup(p, Cheat::MaxAbilities);
            }
            let base = on_map(STAGE);
            setup(&mut morph, teleport([base[0] - 260, base[1]]));
            setup(&mut axe, teleport([base[0] + 240, base[1]]));
            settle(&mut morph, &mut axe);
            order(&mut morph, Action::Hold);
            order(&mut axe, Action::Hold);
            settle(&mut morph, &mut axe);

            let before_tick = morph.frame().header().tick;
            let wave_slot = slot_of(&mut morph, SlotId::of::<0>(), "morphling_waveform");
            order(
                &mut morph,
                Action::Cast(
                    wave_slot,
                    Target::Pos(Vec2::from_ints(base[0] + 80, base[1])),
                ),
            );
            let wave_eff = EffectId::from_key("modifier_morphling_waveform").expect("waveform eff");
            let mut wave_tick = None;
            let mut after_tick = None;
            for _ in 0..80 {
                Client::step(&mut morph, &mut axe);
                let frame = morph.frame();
                let hero = frame.hero(SlotId::of::<0>()).expect("morphling");
                let in_wave = hero.observation().effects.iter().any(|e| e.id == wave_eff);
                if in_wave && wave_tick.is_none() {
                    for _ in 0..4 {
                        Client::step(&mut morph, &mut axe);
                    }
                    let mid_frame = morph.frame();
                    let mid_hero = mid_frame.hero(SlotId::of::<0>()).expect("morph mid");
                    if mid_hero
                        .observation()
                        .effects
                        .iter()
                        .any(|e| e.id == wave_eff)
                    {
                        wave_tick = Some(mid_frame.header().tick);
                    }
                } else if wave_tick.is_some() && !in_wave && after_tick.is_none() {
                    for _ in 0..8 {
                        Client::step(&mut morph, &mut axe);
                    }
                    after_tick = Some(morph.frame().header().tick);
                    break;
                }
            }
            let wave_tick = wave_tick.expect("Morphling mid-Waveform tick");
            let after_tick = after_tick.expect("Morphling post-Waveform tick");

            // Reposition cleanly so Morphling and Axe stand side-by-side inside the center frame,
            // then cast REAL `morphling_replicate` on Axe!
            setup(&mut morph, teleport([base[0] - 110, base[1]]));
            setup(&mut axe, teleport([base[0] + 140, base[1]]));
            settle(&mut morph, &mut axe);
            order(&mut morph, Action::Hold);
            order(&mut axe, Action::Hold);
            settle(&mut morph, &mut axe);
            let axe_id = morph
                .frame()
                .hero(SlotId::of::<1>())
                .expect("axe")
                .observation()
                .id;
            let morph_slot = slot_of(&mut morph, SlotId::of::<0>(), "morphling_replicate");
            order(&mut morph, Action::Cast(morph_slot, Target::Unit(axe_id)));
            let mut swap_tick = None;
            for _ in 0..60 {
                Client::step(&mut morph, &mut axe);
                let frame = morph.frame();
                let obs = frame.hero(SlotId::of::<0>()).expect("morph").observation();
                if obs.effects.iter().any(|e| e.id == EffectId::MORPH) {
                    for _ in 0..10 {
                        Client::step(&mut morph, &mut axe);
                    }
                    swap_tick = Some(morph.frame().header().tick);
                    break;
                }
            }
            let swap_tick = swap_tick.expect("Morphling morphed into Axe");

            // Now cast REAL `morphling_morph_replicate` to toggle back to Morphling!
            let toggle_slot = slot_of(&mut morph, SlotId::of::<0>(), "morphling_morph_replicate");
            order(&mut morph, Action::Cast(toggle_slot, Target::None));
            for _ in 0..16 {
                Client::step(&mut morph, &mut axe);
            }
            let revert_tick = morph.frame().header().tick;
            for _ in 0..6 {
                Client::step(&mut morph, &mut axe);
            }
            drop(morph);
            drop(axe);
            drop(server);
            (
                before_tick,
                wave_tick,
                after_tick,
                swap_tick,
                revert_tick,
                base,
            )
        };

        // 2. Storm Spirit Ball Lightning + Void Spirit Dissimilate
        let (storm_before_tick, storm_ball_tick, void_dissim_tick, storm_void_xy) = {
            let server = Server::match_cheats_recording(storm_void_path.clone());
            let [mut storm, mut void_s] =
                server.playing([HeroId::STORM_SPIRIT, HeroId::VOID_SPIRIT]);
            setup(&mut storm, Cheat::AllVision { on: true });
            setup(&mut storm, Cheat::StartGame);
            setup(&mut storm, Cheat::CreepSpawning { on: false });
            setup(&mut storm, Cheat::TimeOfDay { night: false });
            setup(&mut storm, Cheat::Wtf { on: true });
            for p in [&mut storm, &mut void_s] {
                setup(p, Cheat::Levels { count: 24 });
                setup(p, Cheat::MaxAbilities);
            }
            let base = on_map(STAGE);
            setup(&mut storm, teleport([base[0] - 260, base[1]]));
            setup(&mut void_s, teleport([base[0] + 180, base[1]]));
            settle(&mut storm, &mut void_s);

            let before_tick = storm.frame().header().tick;
            let ball = slot_of(&mut storm, SlotId::of::<0>(), "storm_spirit_ball_lightning");
            let dissim = slot_of(&mut void_s, SlotId::of::<1>(), "void_spirit_dissimilate");
            order(
                &mut storm,
                Action::Cast(ball, Target::Pos(Vec2::from_ints(base[0] + 340, base[1]))),
            );
            order(&mut void_s, Action::Cast(dissim, Target::None));
            let ball_eff =
                EffectId::from_key("modifier_storm_spirit_ball_lightning").expect("ball eff");
            let dissim_eff =
                EffectId::from_key("modifier_void_spirit_dissimilate_phase").expect("dissim eff");
            let mut ball_tick = None;
            let mut dissim_tick = None;
            for _ in 0..80 {
                Client::step(&mut storm, &mut void_s);
                let s_frame = storm.frame();
                let v_frame = void_s.frame();
                let s_obs = s_frame
                    .hero(SlotId::of::<0>())
                    .expect("storm")
                    .observation();
                let v_obs = v_frame.hero(SlotId::of::<1>()).expect("void").observation();
                if ball_tick.is_none() && s_obs.effects.iter().any(|e| e.id == ball_eff) {
                    ball_tick = Some(s_frame.header().tick);
                }
                if dissim_tick.is_none() && v_obs.effects.iter().any(|e| e.id == dissim_eff) {
                    dissim_tick = Some(v_frame.header().tick);
                }
                if ball_tick.is_some() && dissim_tick.is_some() {
                    break;
                }
            }
            let ball_tick = ball_tick.expect("Storm Ball Lightning tick");
            let dissim_tick = dissim_tick.expect("Void Spirit Dissimilate tick");
            for _ in 0..6 {
                Client::step(&mut storm, &mut void_s);
            }
            drop(storm);
            drop(void_s);
            drop(server);
            (before_tick, ball_tick, dissim_tick, base)
        };

        HiddenAndFormsRecording {
            morph_replay: fs::read(&morph_path).expect("read morph_axe.gdr"),
            morph_before_tick,
            morph_wave_tick,
            morph_after_tick,
            morph_swap_tick,
            morph_revert_tick,
            morph_xy,
            storm_void_replay: fs::read(&storm_void_path).expect("read storm_void.gdr"),
            storm_before_tick,
            storm_ball_tick,
            void_dissim_tick,
            storm_void_xy,
        }
    })
}

fn hidden_pack_dir(native: &NativeHarness) -> &'static PathBuf {
    static PACK: OnceLock<PathBuf> = OnceLock::new();
    PACK.get_or_init(|| {
        let mut opts = CookOptions::for_map(
            resolve_dota_dir(),
            MapChoice::Dota,
            HeroSelection::List(vec![
                "npc_dota_hero_morphling".into(),
                "npc_dota_hero_axe".into(),
                "npc_dota_hero_storm_spirit".into(),
                "npc_dota_hero_void_spirit".into(),
            ]),
        );
        opts.include_all_units = false;
        opts.include_demo_map = false;
        opts.include_audio = false;
        opts.tier = native.asset_tier();
        ensure_dual_pack(&opts)
    })
}

fn spec(
    id: &str,
    replay: &[u8],
    tick: u32,
    lead: u32,
    camera_xy: [i32; 2],
    perspective: CapturePerspective,
    pack: &std::path::Path,
) -> FrameSpec {
    FrameSpec {
        id: id.to_owned(),
        scene: CaptureScene::Playback { frames_per_tick: 1 },
        replay_path: None,
        replay_bytes: Some(replay.to_vec()),
        pack_dir: pack.to_path_buf(),
        tick,
        play_from_tick: Some(tick.saturating_sub(lead)),
        fraction_q16: 0,
        perspective,
        viewport: VIEWPORT,
        camera: CameraTarget::FocusPoint(camera_xy),
        zoom_steps: 0,
        key_steps: Vec::new(),
        pointer_steps: Vec::new(),
        batching: CaptureBatching::Indirect,
    }
}

fn specs(native: &NativeHarness) -> Vec<FrameSpec> {
    let rec = recording();
    let pack = hidden_pack_dir(native);
    let p0 = CapturePerspective::Radiant;
    vec![
        spec(
            "morph_before",
            &rec.morph_replay,
            rec.morph_before_tick,
            LEAD_TICKS,
            rec.morph_xy,
            p0,
            pack,
        ),
        spec(
            "morph_waveform_mid",
            &rec.morph_replay,
            rec.morph_wave_tick,
            rec.morph_wave_tick
                .saturating_sub(rec.morph_before_tick)
                .max(LEAD_TICKS),
            rec.morph_xy,
            p0,
            pack,
        ),
        spec(
            "morph_waveform_after",
            &rec.morph_replay,
            rec.morph_after_tick,
            LEAD_TICKS,
            rec.morph_xy,
            p0,
            pack,
        ),
        spec(
            "morph_into_axe",
            &rec.morph_replay,
            rec.morph_swap_tick,
            rec.morph_swap_tick
                .saturating_sub(rec.morph_after_tick)
                .max(LEAD_TICKS),
            rec.morph_xy,
            p0,
            pack,
        ),
        spec(
            "morph_into_axe_enemy",
            &rec.morph_replay,
            rec.morph_swap_tick,
            rec.morph_swap_tick
                .saturating_sub(rec.morph_after_tick)
                .max(LEAD_TICKS),
            rec.morph_xy,
            CapturePerspective::Dire,
            pack,
        ),
        spec(
            "morph_reverted",
            &rec.morph_replay,
            rec.morph_revert_tick,
            rec.morph_revert_tick
                .saturating_sub(rec.morph_swap_tick)
                .max(LEAD_TICKS),
            rec.morph_xy,
            p0,
            pack,
        ),
        spec(
            "storm_before",
            &rec.storm_void_replay,
            rec.storm_before_tick,
            LEAD_TICKS,
            rec.storm_void_xy,
            CapturePerspective::Spectator,
            pack,
        ),
        spec(
            "storm_ball_mid",
            &rec.storm_void_replay,
            rec.storm_ball_tick,
            rec.storm_ball_tick
                .saturating_sub(rec.storm_before_tick)
                .max(LEAD_TICKS),
            rec.storm_void_xy,
            CapturePerspective::Spectator,
            pack,
        ),
        spec(
            "void_dissim_mid",
            &rec.storm_void_replay,
            rec.void_dissim_tick,
            rec.void_dissim_tick
                .saturating_sub(rec.storm_before_tick)
                .max(LEAD_TICKS),
            rec.storm_void_xy,
            CapturePerspective::Spectator,
            pack,
        ),
    ]
}

fn frames() -> &'static BTreeMap<String, FrameCapture> {
    static FRAMES: OnceLock<BTreeMap<String, FrameCapture>> = OnceLock::new();
    FRAMES.get_or_init(|| {
        let native = native_harness();
        let list = specs(native);
        let _gpu = super::gpu_permit();
        capture_map_with_json(
            native,
            list,
            capture_out_dir().map(|d| d.join("hidden_and_forms")),
            "hidden-in-dash and template-swap stages",
        )
    })
}

fn unit_by_team_template<'a>(
    frame: &'a FrameCapture,
    team: &str,
    template: &str,
) -> Option<&'a UnitSnapshot> {
    frame
        .world
        .units
        .iter()
        .find(|u| u.team == team && u.template.as_deref() == Some(template))
}

fn rect_diff_pixels(a: &FrameCapture, b: &FrameCapture, rect: [u32; 4]) -> usize {
    let [w, _] = a.meta.viewport;
    let [x0, y0, x1, y1] = rect;
    let mut changed = 0usize;
    for y in y0..y1 {
        for x in x0..x1 {
            let idx = ((y * w + x) * 4) as usize;
            let dr = a.rgba8[idx].abs_diff(b.rgba8[idx]);
            let dg = a.rgba8[idx + 1].abs_diff(b.rgba8[idx + 1]);
            let db = a.rgba8[idx + 2].abs_diff(b.rgba8[idx + 2]);
            if dr.max(dg).max(db) >= 16 {
                changed += 1;
            }
        }
    }
    changed
}

#[test]
fn hidden_in_dash_abilities_hide_world_mesh_while_keeping_hud_portrait() {
    let map = frames();
    let m_before =
        unit_by_team_template(&map["morph_before"], "Radiant", "npc_dota_hero_morphling")
            .expect("morph before");
    let m_wave = unit_by_team_template(
        &map["morph_waveform_mid"],
        "Radiant",
        "npc_dota_hero_morphling",
    )
    .expect("morph mid wave");
    let m_after = unit_by_team_template(
        &map["morph_waveform_after"],
        "Radiant",
        "npc_dota_hero_morphling",
    )
    .expect("morph after wave");
    let s_before = unit_by_team_template(
        &map["storm_before"],
        "Radiant",
        "npc_dota_hero_storm_spirit",
    )
    .expect("storm before");
    let s_ball = unit_by_team_template(
        &map["storm_ball_mid"],
        "Radiant",
        "npc_dota_hero_storm_spirit",
    )
    .expect("storm mid ball");
    let v_dissim =
        unit_by_team_template(&map["void_dissim_mid"], "Dire", "npc_dota_hero_void_spirit")
            .expect("void mid dissim");

    // HUD portrait stays rendered during Waveform (non-black pixels inside bottom portrait box).
    let portrait_box = [490, 910, 650, 1070];
    let wave_frame = &map["morph_waveform_mid"];
    let [w, _] = wave_frame.meta.viewport;
    let mut non_black = 0usize;
    for y in portrait_box[1]..portrait_box[3] {
        for x in portrait_box[0]..portrait_box[2] {
            let idx = ((y * w + x) * 4) as usize;
            if wave_frame.rgba8[idx] > 20
                || wave_frame.rgba8[idx + 1] > 20
                || wave_frame.rgba8[idx + 2] > 20
            {
                non_black += 1;
            }
        }
    }

    expect(
        (
            m_before.drawn,
            m_wave.drawn,
            m_after.drawn,
            s_before.drawn,
            s_ball.drawn,
            v_dissim.drawn,
            non_black > 1000,
        ),
        Expected::contract(
            "Waveform, Ball Lightning, and Dissimilate hide world bodies mid-ability while Morphling HUD portrait stays rendered",
            (true, false, true, true, false, false, true),
        ),
    );
}

#[test]
fn real_match_morph_swaps_world_model_coat_and_portrait_while_keeping_morphling_identity() {
    let map = frames();
    let before = &map["morph_waveform_after"];
    let swapped = &map["morph_into_axe"];
    let enemy = &map["morph_into_axe_enemy"];
    let reverted = &map["morph_reverted"];

    let morph_after =
        unit_by_team_template(before, "Radiant", "npc_dota_hero_morphling").expect("morph after");
    let morph_swapped =
        unit_by_team_template(swapped, "Radiant", "npc_dota_hero_axe").expect("morph swapped");
    let morph_enemy =
        unit_by_team_template(enemy, "Radiant", "npc_dota_hero_axe").expect("morph enemy view");
    let morph_back = unit_by_team_template(reverted, "Radiant", "npc_dota_hero_morphling")
        .expect("morph reverted");

    // 1. Real live-match `morphling_replicate` swaps Morphling's 3D world model & animation to Axe
    //    (visible to BOTH own team and enemy team) and swaps his 3D HUD portrait to Axe.
    let world_changed = rect_diff_pixels(before, swapped, [400, 200, 1520, 820]);
    let portrait_changed = rect_diff_pixels(before, swapped, [490, 910, 650, 1070]);
    let portrait_reverted = rect_diff_pixels(swapped, reverted, [490, 910, 650, 1070]);

    // 2. HUD name stays "MORPHLING" (never "AXE"), and overhead plates for BOTH own and enemy
    //    perspectives keep Morphling's identity (never renamed to Axe).
    let hud_name = swapped
        .ui
        .panels
        .iter()
        .find(|p| p.id == "UnitNameLabel" && p.visible)
        .and_then(|p| p.text.as_deref())
        .unwrap_or("");
    let own_plate_is_morph = swapped.ui.world_plates.iter().any(|p| {
        p.name
            .as_deref()
            .is_some_and(|n| n.eq_ignore_ascii_case("morphling"))
    });
    let enemy_plate_is_morph = enemy.ui.world_plates.iter().any(|p| {
        p.name
            .as_deref()
            .is_some_and(|n| n.eq_ignore_ascii_case("morphling"))
    });

    // 3. Sequences confirm Axe's rig plays while morphed (own & enemy) and reverts to Morphling.
    let morphed_uses_axe_seq = morph_swapped.sequence.as_deref().is_some_and(|s| {
        s.to_ascii_lowercase().contains("axe") || s != morph_after.sequence.as_deref().unwrap_or("")
    });
    let enemy_uses_axe_seq = morph_enemy
        .sequence
        .as_deref()
        .is_some_and(|s| s == morph_swapped.sequence.as_deref().unwrap_or(""));
    let reverted_uses_morph_seq = morph_back.sequence != morph_swapped.sequence;

    expect(
        (
            morph_after.id == morph_swapped.id && morph_swapped.id == morph_back.id,
            morph_swapped.drawn && morph_enemy.drawn && morph_back.drawn,
            morphed_uses_axe_seq && enemy_uses_axe_seq && reverted_uses_morph_seq,
            world_changed > 300,
            portrait_changed > 500 && portrait_reverted > 500,
            hud_name.eq_ignore_ascii_case("morphling"),
            own_plate_is_morph && enemy_plate_is_morph,
        ),
        Expected::contract(
            "real-match morphling_replicate swaps 3D world model and portrait to Axe for own and enemy views while keeping MORPHLING HUD name and overhead plate, and morphling_morph_replicate cleanly reverts back to Morphling",
            (true, true, true, true, true, true, true),
        ),
    );
}

mod chromium {
    use super::*;

    #[test]
    fn hidden_dash_and_template_swap_match_in_browser_webgpu() {
        let native = native_harness();
        let list: Vec<_> = specs(native)
            .into_iter()
            .filter(|s| {
                matches!(
                    s.id.as_str(),
                    "morph_waveform_mid" | "storm_ball_mid" | "morph_into_axe"
                )
            })
            .collect();
        let native_map = frames();
        let out = capture_out_dir();
        let _gpu = super::super::gpu_permit();
        let web = WebHarness::discover().expect("Chromium WebGPU harness");
        let web_frames = web
            .capture_batch(&list)
            .expect("capture hidden-and-forms stages in Chromium WebGPU");
        let mut failures = Vec::new();
        for (spec, wf) in list.iter().zip(&web_frames) {
            let nf = &native_map[&spec.id];
            let cmp = compare_captures(nf, wf, &ParityPolicy::native_vs_web());
            if let Some(out) = &out {
                save_comparison_artifacts(out, &spec.id, nf, wf, &cmp)
                    .expect("save hidden_and_forms parity comparison");
            }
            failures.extend(cmp.failures.iter().map(|why| format!("{}: {why}", spec.id)));
        }
        expect(
            failures,
            Expected::contract(
                "hidden-in-dash and dynamic template-swap frames match between native Vulkan and Chromium WebGPU",
                Vec::<String>::new(),
            ),
        );
    }
}

#[test]
fn a_hexed_hero_is_a_pig_that_is_heard_and_then_himself_again() {
    use super::bodies::stage::Stage;

    let mut stage = Stage::against(HeroId::BLOODSEEKER, HeroId::AXE, [450, 0]);
    stage.give("item_sheepstick");
    stage.forget();
    let foe = stage.foe().id;
    stage.cast("item_sheepstick", Target::Unit(foe));
    stage.ticks(40);
    stage.expect_aloud(0.05);
    let cast = stage.screen.presenter.client().cast();
    let pig_form = cast.drawn_form(foe).is_some();
    let pig_seq = cast.sequence(foe).map(str::to_owned);
    expect(
        (
            pig_form,
            pig_seq.as_deref(),
            stage.heard("DOTA_Item.Sheepstick.Activate") > 0,
        ),
        Expected::contract(
            "Scythe of Vyse turns the foe into a pig with pig_idle and plays its activation sound",
            (true, Some("pig_idle"), true),
        ),
    );
    stage.cheat(Cheat::Dispel {
        target: Target::Unit(foe),
        strong: true,
        buffs: false,
    });
    stage.ticks(150);
    let restored = stage
        .screen
        .presenter
        .client()
        .cast()
        .drawn_form(foe)
        .is_none();
    expect(
        restored,
        Expected::contract("dispelling hex restores the hero's own body", true),
    );
}

/// The ground is seen through the spirit, bent as by glass.
#[test]
#[ignore = "red: GD-G07-018: the Ancestral Spirit is a solid cyan body"]
fn the_ancestral_spirit_is_a_ghost_that_one_sees_through() {
    use super::bodies::stage::Stage;

    let mut stage = Stage::alone(HeroId::ELDER_TITAN);
    let spot = stage.spot([400, 0]);
    stage.cast("elder_titan_ancestral_spirit", Target::Pos(spot));
    let mut spirit_pos = None;
    for _ in 0..60 {
        stage.ticks(1);
        if let Some(unit) = stage.unit_by_key("npc_dota_elder_titan_ancestral_spirit") {
            spirit_pos = Some(unit.pos);
            break;
        }
    }
    expect(
        spirit_pos.is_some(),
        Expected::contract("the Ancestral Spirit spawns", true),
    );
    stage.ticks(45);
    stage.expect_heard(&[("Hero_ElderTitan.AncestralSpirit.Spawn", 1)]);
    let pos = stage
        .unit_by_key("npc_dota_elder_titan_ancestral_spirit")
        .expect("Ancestral Spirit in sight")
        .pos;
    let solid = stage.colored_above(pos, 120, 70, |[r, g, b]| r < 110 && g > 200 && b > 170);
    expect(
        (solid, solid < 400),
        Expected::contract(
            "the Ancestral Spirit is translucent rather than a solid cyan shape",
            (solid, true),
        ),
    );
}

/// Lina bursts into flames once when slain by enemies, and not on `Suicide`.
#[test]
fn lina_burns_up_as_she_is_slain() {
    use super::bodies::stage::{Film, Stage};
    use dotaoss_proto::{CheatHp, CheatVitals};

    let mut stage = Stage::alone(HeroId::LINA);
    let own_id = stage.own().id;
    let at = stage.spot([150, 0]);
    stage.cheat(Cheat::CreateCreeps { enemy: true, at });
    let low_hp = CheatHp::new((stage.own().max_hp * 2 / 100).max(1)).expect("low hp");
    stage.cheat(Cheat::SetVitals {
        target: Target::Unit(own_id),
        vitals: CheatVitals::Hp(low_hp),
    });
    stage.forget();
    let mut film = Film::default();
    for _ in 0..30 {
        stage.record_ticks(10, &mut film);
        if stage.screen.presenter.client().cast().active_corpse_count() > 0 {
            break;
        }
    }
    stage.record_ticks(30, &mut film);
    let cries = stage
        .heard_events()
        .iter()
        .filter(|(_, event)| event.contains("_death_"))
        .count();
    stage.expect_aloud(0.05);
    expect(
        (
            cries,
            film.drawn_whole("lina_death") > 0,
            film.copies("lina_death"),
        ),
        Expected::contract(
            "Lina cries out once as she is slain and burns up once in whole lina_death",
            (1, true, 1),
        ),
    );
}

/// A wolf that falls turns into a man on its way to the ground.
#[test]
#[ignore = "red: GD-G12-013: Lycan falls as a man from the first moment, though he is a wolf"]
fn a_wolf_that_falls_turns_back_into_lycan_on_the_way() {
    use super::bodies::stage::Stage;

    let mut stage = Stage::against(HeroId::LYCAN, HeroId::AXE, [500, 0]);
    let own = stage.own().id;
    stage.cast("lycan_shapeshift", Target::None);
    stage.ticks(60);
    stage.forget();
    stage.cheat(Cheat::Suicide);
    let film = stage.film_ticks(90);
    stage.expect_aloud(0.05);
    expect(
        stage.heard_prefix("lycan_lycan_death_") > 0,
        Expected::contract("Lycan's last words are heard", true),
    );
    expect(
        (
            film.played(own, "die_forward_transform"),
            film.drawn_whole("lycan_shapeshift_death_fwd.vpcf") > 0,
        ),
        Expected::contract(
            "a falling wolf plays die_forward_transform and draws lycan_shapeshift_death_fwd whole",
            (true, true),
        ),
    );
}

fn cast_meepo_petrify() -> (
    super::bodies::stage::Stage,
    super::bodies::stage::Film,
    bool,
    bool,
) {
    use super::bodies::stage::Stage;
    use dotaoss_proto::AbilityListIndex;

    let mut stage = Stage::demo(HeroId::MEEPO);
    stage.give("item_ultimate_scepter");
    stage.cheat(Cheat::Wtf { on: true });
    let slot = AbilityListIndex::new(0).expect("a slot");
    stage.cheat(Cheat::LearnAbility { slot });
    stage.ticks(30);
    stage.forget();
    let own = stage.own().id;
    let body_drawn = |stage: &Stage| {
        stage
            .screen
            .presenter
            .client()
            .actor_pose_palette(own)
            .is_some()
    };
    let stood = body_drawn(&stage);
    stage.cast("meepo_petrify", Target::None);
    let film = stage.film_ticks(45);
    let is_hidden = !body_drawn(&stage);
    stage.expect_heard(&[("Hero_Meepo.Petrify.Cast", 1)]);
    (stage, film, stood, is_hidden)
}

#[test]
#[ignore = "red: GD-G13-013a: meepo_burrow lacks named-model-sequence operators so its mound is not drawn whole"]
fn meepo_petrify_puts_him_under_a_mound_where_he_is_heard_to_dig() {
    let (_stage, film, stood, _is_hidden) = cast_meepo_petrify();
    expect(
        (
            stood,
            film.drawn_whole("meepo_burrow.vpcf") > 0,
            film.saw_any_part("meepo_burrow_model"),
        ),
        Expected::contract(
            "Meepo stood before and meepo_burrow draws whole with its meepo_burrow_model mound",
            (true, true, true),
        ),
    );
}

#[test]
#[ignore = "red: GD-G13-013b: nothing hides Meepo's body underground during Petrify"]
fn meepo_petrify_hides_his_body_underground() {
    let (_stage, _film, stood, is_hidden) = cast_meepo_petrify();
    expect(
        (stood, is_hidden),
        Expected::contract(
            "Meepo's body is drawn before Petrify and hidden underground while burrowed",
            (true, true),
        ),
    );
}

#[test]
#[ignore = "red: GD-G13-017: what a hero wears overhead stays there while he is disguised, and gives him away"]
fn monkey_king_in_disguise_has_no_flare_above_him_when_he_is_heard_to_change() {
    use super::bodies::stage::{Film, Stage};

    let mut stage = Stage::against(HeroId::MONKEY_KING, HeroId::AXE, [200, 0]);
    let foe = Target::Unit(stage.foe().id);
    stage.order(Action::Attack(foe));
    let mut mastery_film = Film::default();
    let mut has_mastery = false;
    for _ in 0..400 {
        stage.record_ticks(1, &mut mastery_film);
        if mastery_film.drawn_whole("monkey_king_quad_tap_overhead") > 0 {
            has_mastery = true;
            break;
        }
    }
    expect(
        has_mastery,
        Expected::contract(
            "four blows activate Jingu Mastery overhead drawn whole",
            true,
        ),
    );
    stage.order(Action::Stop);
    stage.ticks(30);
    stage.forget();
    let place = stage.own().pos;
    let is_golden = |[r, g, b]: [u8; 3]| r > 180 && g > 130 && b < 110 && r > b + 90;
    let plain = stage.colored_above(place, 330, 60, is_golden);
    stage.cast("monkey_king_mischief", Target::None);
    stage.ticks(60);
    let disguised = stage.colored_above(place, 330, 60, is_golden);
    stage.expect_heard(&[("Hero_MonkeyKing.Transform.On", 1)]);
    expect(
        (plain > 100, disguised < 20, plain, disguised),
        Expected::contract(
            "Jingu Mastery flare burns before Mischief and is hidden while disguised",
            (true, true, plain, disguised),
        ),
    );
}

#[test]
#[ignore = "red: GD-G14-010: nothing tells of the swap back, so ReplicateEnd never starts"]
fn morphling_is_heard_and_seen_to_turn_back() {
    use super::bodies::stage::Stage;

    let mut stage = Stage::against(HeroId::MORPHLING, HeroId::AXE, [350, 0]);
    let own = stage.own().id;
    let foe_id = stage.foe().id;
    let morph_model = stage.actor_model(own).expect("Morphling model staged");
    let axe_model = stage.actor_model(foe_id).expect("Axe model staged");
    stage.cast("morphling_replicate", Target::Unit(foe_id));
    stage.ticks(40);
    let morphed_model = stage.actor_model(own);
    expect(
        (
            stage.heard("Hero_Morphling.Replicate"),
            stage.own().hero,
            morphed_model == Some(axe_model) && morphed_model != Some(morph_model),
        ),
        Expected::contract(
            "Morphling replicates Axe, is drawn as Axe, and plays Replicate sound",
            (1, Some(HeroId::MORPHLING), true),
        ),
    );
    stage.cast("morphling_morph_replicate", Target::None);
    stage.ticks(30);
    stage.expect_aloud(0.05);
    expect(
        stage.heard("Hero_Morphling.ReplicateEnd"),
        Expected::contract("reverting from Morph plays Hero_Morphling.ReplicateEnd", 1),
    );
}

#[test]
fn morphling_is_drawn_as_a_foe_who_has_learned_nothing() {
    use super::bodies::stage::Stage;
    use gemdota_engine::api::InstanceKey;

    let mut stage = Stage::alone(HeroId::MORPHLING);
    let own = stage.own().id;
    // Unlevelled enemy Axe has learned zero abilities.
    let foe_id = stage.summon(HeroId::AXE, true, [350, 0]);
    stage.ticks(30);
    expect(
        stage
            .unit(foe_id)
            .abilities
            .iter()
            .all(|a| a.level.unwrap_or(0) == 0),
        Expected::contract("the summoned Axe has learned zero abilities", true),
    );
    let axe_model = stage.actor_model(foe_id).expect("unlevelled Axe model");
    stage.forget();
    stage.cast("morphling_replicate", Target::Unit(foe_id));
    stage.ticks(40);
    stage.expect_heard(&[("Hero_Morphling.Replicate", 1)]);
    let own_key = InstanceKey {
        slot: own.index(),
        generation: own.generation(),
    };
    let drawn = stage.screen.presenter.body_of(own_key)[0];
    let morphed_model = stage.actor_model(own);
    expect(
        (drawn, morphed_model == Some(axe_model)),
        Expected::contract(
            "Morphling stays drawn as Axe even when the replicated Axe has learned no abilities",
            (true, true),
        ),
    );
}

fn hero_dies_in_effect(
    hero: HeroId,
    words_prefix: &str,
    system: &str,
    ignore_decode_failed: &[&str],
) {
    use super::bodies::stage::Stage;

    let mut stage = Stage::against(hero, HeroId::AXE, [400, 0]);
    stage.forget();
    stage.cheat(Cheat::Suicide);
    let film = stage.film_ticks(50);
    stage.expect_aloud_ignoring(0.05, ignore_decode_failed);
    expect(
        stage.heard_prefix(words_prefix),
        Expected::contract("hero death voice line plays once", 1),
    );
    expect(
        (system, film.drawn_whole(system) > 0),
        Expected::contract("hero death particle system draws whole", (system, true)),
    );
}

#[test]
#[ignore = "red: GD-G15-023: Oracle dies as any other body"]
fn oracle_goes_back_to_the_stars_as_he_dies() {
    let hero = dotaoss_core::hero_by_key("npc_dota_hero_oracle").expect("Oracle");
    hero_dies_in_effect(hero, "oracle_orac_death", "oracle_death.vpcf", &[]);
}

#[test]
#[ignore = "red: GD-G15-022: Outworld Destroyer dies as any other body"]
fn outworld_destroyer_goes_up_in_smoke_as_he_dies() {
    // `Hero_ObsidianDestroyer.Death` currently hits `DecodeFailed` in the audio mixer (a separate
    // product audio fault); exclude only that clip here so other drops remain caught.
    hero_dies_in_effect(
        HeroId::OBSIDIAN_DESTROYER,
        "outworld_destroyer_odest_death",
        "obsidian_death_swap.vpcf",
        &["Hero_ObsidianDestroyer.Death"],
    );
}

/// Nobody hears animation-marker sounds from any body hidden by a modifier (Supernova egg,
/// Astral Imprisonment, Disruption).
#[test]
#[ignore = "red: GD-G16-014: animation-marker sounds like Phoenix wings keep playing while a hero's body is hidden"]
fn no_wings_are_heard_from_inside_the_egg() {
    use super::bodies::stage::Stage;

    let phoenix = dotaoss_core::hero_by_key("npc_dota_hero_phoenix").expect("Phoenix");
    let shadow_demon =
        dotaoss_core::hero_by_key("npc_dota_hero_shadow_demon").expect("Shadow Demon");

    // 1. Phoenix inside Supernova egg.
    let egg_flaps = {
        let mut egg_stage = Stage::against(phoenix, HeroId::AXE, [600, 0]);
        egg_stage.cast("phoenix_supernova", Target::None);
        let begin = egg_stage.film_ticks(20);
        expect(
            (
                begin.saw("phoenix_supernova_egg.vpcf"),
                egg_stage.heard("Hero_Phoenix.SuperNova.Begin"),
            ),
            Expected::contract("Supernova egg draws and begin sound plays", (true, 1)),
        );
        egg_stage.forget();
        egg_stage.ticks(120);
        egg_stage.expect_aloud(0.05);
        egg_stage.heard("Hero_Phoenix.Flap")
    };

    // 2. Phoenix hidden inside Outworld Destroyer's Astral Imprisonment.
    let astral_flaps = {
        let mut astral_stage = Stage::against(HeroId::OBSIDIAN_DESTROYER, phoenix, [450, 0]);
        let astral_phoenix = astral_stage.foe().id;
        astral_stage.cast(
            "obsidian_destroyer_astral_imprisonment",
            Target::Unit(astral_phoenix),
        );
        astral_stage.ticks(15);
        astral_stage.forget();
        astral_stage.ticks(95);
        astral_stage.heard("Hero_Phoenix.Flap")
    };

    // 3. Phoenix hidden inside Shadow Demon's Disruption.
    let disrupt_flaps = {
        let mut disrupt_stage = Stage::against(shadow_demon, phoenix, [450, 0]);
        let disrupt_phoenix = disrupt_stage.foe().id;
        disrupt_stage.cast("shadow_demon_disruption", Target::Unit(disrupt_phoenix));
        disrupt_stage.ticks(15);
        disrupt_stage.forget();
        disrupt_stage.ticks(65);
        disrupt_stage.heard("Hero_Phoenix.Flap")
    };

    expect(
        (egg_flaps, astral_flaps, disrupt_flaps),
        Expected::contract(
            "Phoenix wings stay silent under every body-hiding modifier (Supernova, Astral Imprisonment, Disruption)",
            (0, 0, 0),
        ),
    );
}

/// A Hex on the enemy first shows that another body has other bones; Fowl Play must put the
/// chicken on Shadow Shaman and on both of his images.
#[test]
#[ignore = "red: GD-G19-041: whom Fowl Play saves keeps his own body instead of a chicken's"]
fn shadow_shaman_cheats_death_as_a_chicken() {
    use super::bodies::stage::Stage;
    use dotaoss_proto::{CheatHp, CheatVitals};

    let mut stage = Stage::against(HeroId::SHADOW_SHAMAN, HeroId::PUDGE, [400, 0]);
    let own = stage.own().id;
    let foe = stage.foe().id;
    let bones = |stage: &Stage, id| {
        stage
            .screen
            .presenter
            .client()
            .actor_pose_palette(id)
            .map_or(0, |pose| pose.len())
    };
    let [hero_bones, foe_bones] = [bones(&stage, own), bones(&stage, foe)];
    stage.cast("shadow_shaman_voodoo", Target::Unit(foe));
    stage.ticks(20);
    let chicken_bones = bones(&stage, foe);
    expect(
        chicken_bones != foe_bones && chicken_bones > 0,
        Expected::contract("hexing the foe swaps its skeleton to a chicken", true),
    );
    stage.ticks(120);
    let at = stage.spot([120, 60]);
    stage.cheat(Cheat::CreateCreeps { enemy: true, at });
    let vitals = CheatVitals::Hp(CheatHp::of::<1>());
    for _ in 0..90 {
        if !stage.own().effects.is_empty() {
            break;
        }
        stage.cheat(Cheat::SetVitals {
            target: Target::Unit(own),
            vitals,
        });
        stage.ticks(1);
    }
    stage.ticks(10);
    let labels = stage.labels();
    stage.expect_aloud(0.05);
    expect(
        labels.iter().any(|label| label == "hexed"),
        Expected::contract("Fowl Play labels Shadow Shaman HEXED", true),
    );
    let after_bones = bones(&stage, own);
    let image_bones: Vec<usize> = stage
        .units()
        .into_iter()
        .filter(|unit| unit.is_illusion && unit.hero == Some(HeroId::SHADOW_SHAMAN))
        .map(|unit| bones(&stage, unit.id))
        .collect();
    let all_images_chicken = image_bones.len() >= 2
        && image_bones
            .iter()
            .all(|&count| count == chicken_bones && count != hero_bones);
    expect(
        (
            after_bones == chicken_bones && after_bones != hero_bones,
            all_images_chicken,
            after_bones,
            chicken_bones,
            &image_bones,
        ),
        Expected::contract(
            "Fowl Play transforms Shadow Shaman and both of his images into chicken bodies",
            (true, true, after_bones, chicken_bones, &image_bones),
        ),
    );
}
