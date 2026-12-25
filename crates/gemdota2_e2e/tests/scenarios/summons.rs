//! Summoned-unit roster coverage on Native Vulkan and Chromium WebGPU: verifies that scoped packs
//! with `include_all_units = false` and ZERO manual `extra_templates` automatically cook, partition,
//! hydrate, and render hero summons (Nature's Prophet Treants, Lone Druid Spirit Bear, Venomancer
//! Plague Wards, and Warlock Golem).
use super::{
    deterministic_capture::{capture_out_dir, native_harness},
    pack_cache::ensure_dual_pack,
};
use dotaoss_proto::{AbilityId, AbilitySlot, Cheat, HeroId, SlotId, Target, Vec2};
use gemdota2_cooker::{CookOptions, HeroSelection, MapChoice};
use gemdota2_engine::api::{Action, Input};
use gemdota2_scratch::Scratch;
use gemdota2_testkit::{
    Client, Expected, Server,
    capture::{
        CameraTarget, CaptureBackend, CaptureBatching, CapturePerspective, CaptureScene,
        FrameCapture, FrameSpec, NativeHarness, ParityPolicy, UnitSnapshot, WebHarness,
        compare_captures, save_comparison_artifacts, save_json, save_png, world_actors::on_map,
    },
    expect, resolve_dota_dir,
};
use std::{collections::BTreeMap, fs, path::PathBuf, sync::OnceLock};

const VIEWPORT: [u32; 2] = [1920, 1080];
const STAGE: [i32; 2] = [-3900, -3500];
const LEAD_TICKS: u32 = 12;

fn order(client: &mut Client, action: Action) {
    let at = client.frame().presented();
    client.act(Input::Play(at, action));
}

fn setup(client: &mut Client, cheat: Cheat) {
    order(client, Action::Setup(cheat));
}

fn settle(a: &mut Client, b: &mut Client) {
    for _ in 0..8 {
        Client::step(a, b);
    }
}

const fn teleport([x, y]: [i32; 2]) -> Cheat {
    Cheat::Teleport {
        at: Vec2::from_ints(x, y),
    }
}

fn slot_of(client: &mut Client, seat: SlotId, key: &str) -> AbilitySlot {
    let ab = AbilityId::from_key(key).unwrap_or_else(|| panic!("unknown ability {key}"));
    let frame = client.frame();
    let hero = frame.hero(seat).expect("hero in view");
    let idx = hero
        .observation()
        .abilities
        .iter()
        .position(|s| s.id == ab)
        .unwrap_or_else(|| panic!("{key} not on hero"));
    AbilitySlot(idx as u8)
}

struct SummonsRecording {
    furion_ld_replay: Vec<u8>,
    furion_before_tick: u32,
    furion_summon_tick: u32,
    furion_xy: [i32; 2],
    veno_warlock_replay: Vec<u8>,
    veno_before_tick: u32,
    veno_summon_tick: u32,
    veno_xy: [i32; 2],
}

fn recording() -> &'static SummonsRecording {
    static REC: OnceLock<SummonsRecording> = OnceLock::new();
    REC.get_or_init(|| {
        let scratch = Scratch::new("summons-recording");
        let furion_ld_path = scratch.path().join("furion_ld.gdr");
        let veno_warlock_path = scratch.path().join("veno_warlock.gdr");

        // 1. Nature's Prophet Treants (Sprout + Force of Nature) & Lone Druid Spirit Bear
        let (furion_before_tick, furion_summon_tick, furion_xy) = {
            let server = Server::match_cheats_recording(furion_ld_path.clone());
            let [mut furion, mut ld] = server.playing([HeroId::FURION, HeroId::LONE_DRUID]);
            setup(&mut furion, Cheat::AllVision { on: true });
            setup(&mut furion, Cheat::StartGame);
            setup(&mut furion, Cheat::CreepSpawning { on: false });
            setup(&mut furion, Cheat::TimeOfDay { night: false });
            setup(&mut furion, Cheat::Wtf { on: true });
            for p in [&mut furion, &mut ld] {
                setup(p, Cheat::Levels { count: 24 });
                setup(p, Cheat::MaxAbilities);
            }
            let base = on_map(STAGE);
            let np_pos = [base[0] - 180, base[1]];
            let ld_pos = [base[0] + 180, base[1]];
            setup(&mut furion, teleport(np_pos));
            setup(&mut ld, teleport(ld_pos));
            settle(&mut furion, &mut ld);

            let before_tick = furion.frame().header().tick;
            let sprout = slot_of(&mut furion, SlotId(0), "furion_sprout");
            let treants = slot_of(&mut furion, SlotId(0), "furion_force_of_nature");
            let bear = slot_of(&mut ld, SlotId(1), "lone_druid_spirit_bear");
            order(
                &mut furion,
                Action::Cast(sprout, Target::Pos(Vec2::from_ints(base[0], base[1]))),
            );
            for _ in 0..20 {
                Client::step(&mut furion, &mut ld);
            }
            order(
                &mut furion,
                Action::Cast(treants, Target::Pos(Vec2::from_ints(base[0], base[1]))),
            );
            order(&mut ld, Action::Cast(bear, Target::None));
            let mut summon_tick = None;
            for _ in 0..90 {
                Client::step(&mut furion, &mut ld);
                let frame = furion.frame();
                let has_treant = frame.units().any(|u| {
                    u.observation()
                        .template
                        .and_then(|t| t.key())
                        .is_some_and(|k| k.starts_with("npc_dota_furion_treant"))
                });
                let has_bear = frame.units().any(|u| {
                    u.observation()
                        .template
                        .and_then(|t| t.key())
                        .is_some_and(|k| k.starts_with("npc_dota_lone_druid_bear"))
                });
                if has_treant && has_bear {
                    for _ in 0..10 {
                        Client::step(&mut furion, &mut ld);
                    }
                    summon_tick = Some(furion.frame().header().tick);
                    break;
                }
            }
            let summon_tick = summon_tick.expect("Treants and Spirit Bear spawned");
            for _ in 0..6 {
                Client::step(&mut furion, &mut ld);
            }
            drop(furion);
            drop(ld);
            drop(server);
            (before_tick, summon_tick, base)
        };

        // 2. Venomancer Plague Ward & Warlock Golem
        let (veno_before_tick, veno_summon_tick, veno_xy) = {
            let server = Server::match_cheats_recording(veno_warlock_path.clone());
            let [mut veno, mut warlock] = server.playing([HeroId::VENOMANCER, HeroId::WARLOCK]);
            setup(&mut veno, Cheat::AllVision { on: true });
            setup(&mut veno, Cheat::StartGame);
            setup(&mut veno, Cheat::CreepSpawning { on: false });
            setup(&mut veno, Cheat::TimeOfDay { night: false });
            setup(&mut veno, Cheat::Wtf { on: true });
            for p in [&mut veno, &mut warlock] {
                setup(p, Cheat::Levels { count: 24 });
                setup(p, Cheat::MaxAbilities);
            }
            let base = on_map(STAGE);
            setup(&mut veno, teleport([base[0] - 180, base[1]]));
            setup(&mut warlock, teleport([base[0] + 180, base[1]]));
            settle(&mut veno, &mut warlock);

            let before_tick = veno.frame().header().tick;
            let ward = slot_of(&mut veno, SlotId(0), "venomancer_plague_ward");
            let golem = slot_of(&mut warlock, SlotId(1), "warlock_rain_of_chaos");
            order(
                &mut veno,
                Action::Cast(ward, Target::Pos(Vec2::from_ints(base[0] - 40, base[1]))),
            );
            order(
                &mut warlock,
                Action::Cast(golem, Target::Pos(Vec2::from_ints(base[0] + 80, base[1]))),
            );
            let mut summon_tick = None;
            for _ in 0..90 {
                Client::step(&mut veno, &mut warlock);
                let frame = veno.frame();
                let has_ward = frame.units().any(|u| {
                    u.observation()
                        .template
                        .and_then(|t| t.key())
                        .is_some_and(|k| k.starts_with("npc_dota_venomancer_plague_ward"))
                });
                let has_golem = frame.units().any(|u| {
                    u.observation()
                        .template
                        .and_then(|t| t.key())
                        .is_some_and(|k| k.starts_with("npc_dota_warlock_golem"))
                });
                if has_ward && has_golem {
                    for _ in 0..15 {
                        Client::step(&mut veno, &mut warlock);
                    }
                    summon_tick = Some(veno.frame().header().tick);
                    break;
                }
            }
            let summon_tick = summon_tick.expect("Plague Ward and Warlock Golem spawned");
            for _ in 0..6 {
                Client::step(&mut veno, &mut warlock);
            }
            drop(veno);
            drop(warlock);
            drop(server);
            (before_tick, summon_tick, base)
        };

        SummonsRecording {
            furion_ld_replay: fs::read(&furion_ld_path).expect("read furion_ld.gdr"),
            furion_before_tick,
            furion_summon_tick,
            furion_xy,
            veno_warlock_replay: fs::read(&veno_warlock_path).expect("read veno_warlock.gdr"),
            veno_before_tick,
            veno_summon_tick,
            veno_xy,
        }
    })
}

/// Scoped pack with `include_all_units = false` and ZERO manual `extra_templates` — proves hero
/// summons are discovered, cooked, and loaded automatically by the cooker and client.
fn summons_pack_dir(native: &NativeHarness) -> &'static PathBuf {
    static PACK: OnceLock<PathBuf> = OnceLock::new();
    PACK.get_or_init(|| {
        let mut opts = CookOptions::for_map(
            resolve_dota_dir(),
            MapChoice::Dota,
            HeroSelection::List(vec![
                "npc_dota_hero_furion".into(),
                "npc_dota_hero_lone_druid".into(),
                "npc_dota_hero_venomancer".into(),
                "npc_dota_hero_warlock".into(),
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
        perspective: CapturePerspective::Spectator,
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
    let pack = summons_pack_dir(native);
    vec![
        spec(
            "furion_ld_before",
            &rec.furion_ld_replay,
            rec.furion_before_tick,
            LEAD_TICKS,
            rec.furion_xy,
            pack,
        ),
        spec(
            "furion_ld_summons",
            &rec.furion_ld_replay,
            rec.furion_summon_tick,
            LEAD_TICKS,
            rec.furion_xy,
            pack,
        ),
        spec(
            "veno_warlock_before",
            &rec.veno_warlock_replay,
            rec.veno_before_tick,
            LEAD_TICKS,
            rec.veno_xy,
            pack,
        ),
        spec(
            "veno_warlock_summons",
            &rec.veno_warlock_replay,
            rec.veno_summon_tick,
            LEAD_TICKS,
            rec.veno_xy,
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
        let captured = native.capture_batch(&list).expect("capture summon stages");
        let map: BTreeMap<String, FrameCapture> =
            list.into_iter().map(|s| s.id).zip(captured).collect();
        if let Some(out) = capture_out_dir().map(|d| d.join("summons")) {
            fs::create_dir_all(&out).expect("mkdir summons capture out");
            for (id, frame) in &map {
                let path = out.join(id).with_extension("png");
                let [w, h] = frame.meta.viewport;
                save_png(&path, w, h, &frame.rgba8).expect("save summon png");
                save_json(&path.with_extension("json"), frame).expect("save summon json");
            }
        }
        map
    })
}

fn find_unit_prefix<'a>(frame: &'a FrameCapture, prefix: &str) -> Option<&'a UnitSnapshot> {
    frame
        .world
        .units
        .iter()
        .find(|u| u.template.as_deref().is_some_and(|t| t.starts_with(prefix)))
}

fn changed_pixels_center(a: &FrameCapture, b: &FrameCapture) -> usize {
    let [w, h] = a.meta.viewport;
    let x0 = w / 4;
    let x1 = (w * 3) / 4;
    let y0 = h / 5;
    let y1 = (h * 4) / 5;
    let mut changed = 0usize;
    for y in y0..y1 {
        for x in x0..x1 {
            let idx = ((y * w + x) * 4) as usize;
            let dr = a.rgba8[idx].abs_diff(b.rgba8[idx]);
            let dg = a.rgba8[idx + 1].abs_diff(b.rgba8[idx + 1]);
            let db = a.rgba8[idx + 2].abs_diff(b.rgba8[idx + 2]);
            if dr.max(dg).max(db) >= 12 {
                changed += 1;
            }
        }
    }
    changed
}

#[test]
fn hero_summons_cook_hydrate_and_render_visible_models_without_extra_templates() {
    let map = frames();
    let fl_before = &map["furion_ld_before"];
    let fl_after = &map["furion_ld_summons"];
    let vw_before = &map["veno_warlock_before"];
    let vw_after = &map["veno_warlock_summons"];

    for (label, before, after, prefix) in [
        ("NP Treant", fl_before, fl_after, "npc_dota_furion_treant"),
        (
            "Lone Druid Spirit Bear",
            fl_before,
            fl_after,
            "npc_dota_lone_druid_bear",
        ),
        (
            "Venomancer Plague Ward",
            vw_before,
            vw_after,
            "npc_dota_venomancer_plague_ward",
        ),
        (
            "Warlock Golem",
            vw_before,
            vw_after,
            "npc_dota_warlock_golem",
        ),
    ] {
        let u = find_unit_prefix(after, prefix)
            .unwrap_or_else(|| panic!("{label} ({prefix}) missing from rendered scene"));
        let changed = changed_pixels_center(before, after);
        expect(
            (
                label,
                u.drawn,
                u.scale_q16 > 0,
                u.sequence.is_some(),
                changed > 400,
            ),
            Expected::contract(
                "hero summon draws a real animated 3D model with visible pixels without manual extra_templates",
                (label, true, true, true, true),
            ),
        );
    }
}

mod chromium {
    use super::*;

    #[test]
    fn hero_summons_match_in_browser_webgpu() {
        let native = native_harness();
        let list: Vec<_> = specs(native)
            .into_iter()
            .filter(|s| s.id.ends_with("_summons"))
            .collect();
        let native_map = frames();
        let out = capture_out_dir();
        let _gpu = super::super::gpu_permit();
        let web = WebHarness::discover().expect("Chromium WebGPU harness");
        let web_frames = web
            .capture_batch(&list)
            .expect("capture summon stages in Chromium WebGPU");
        let mut failures = Vec::new();
        for (spec, wf) in list.iter().zip(&web_frames) {
            let nf = &native_map[&spec.id];
            let cmp = compare_captures(nf, wf, &ParityPolicy::native_vs_web());
            if let Some(out) = &out {
                save_comparison_artifacts(out, &spec.id, nf, wf, &cmp)
                    .expect("save summon parity comparison");
            }
            failures.extend(cmp.failures.iter().map(|why| format!("{}: {why}", spec.id)));
        }
        expect(
            failures,
            Expected::contract(
                "summoned hero units match between native Vulkan and Chromium WebGPU",
                Vec::<String>::new(),
            ),
        );
    }
}
