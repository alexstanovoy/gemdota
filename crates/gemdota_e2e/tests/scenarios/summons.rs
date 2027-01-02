//! Summoned-unit roster coverage on Native Vulkan and Chromium WebGPU: verifies that scoped packs
//! with `include_all_units = false` and ZERO manual `extra_templates` automatically cook, partition,
//! hydrate, and render hero summons across all major summoner heroes (Nature's Prophet Treants,
//! Lone Druid Spirit Bear, Venomancer Plague Wards, Warlock Golem, Enigma Eidolons, Shadow Shaman
//! Mass Serpent Wards, Wraith King Skeletons, Tidehunter Anchor, and Beastmaster Boar/Hawk/Thunderhide).
use super::{
    deterministic_capture::{capture_out_dir, native_harness},
    pack_cache::ensure_dual_pack,
};
use dotaoss_proto::{Cheat, HeroId, SlotId, TalentSlot, Target, Vec2};
use gemdota_cooker::{CookOptions, HeroSelection, MapChoice};
use gemdota_engine::api::Action;
use gemdota_scratch::Scratch;
use gemdota_testkit::{
    Client, Expected, Server,
    capture::{
        CaptureBackend, FrameCapture, FrameSpec, NativeHarness, ParityPolicy, UnitSnapshot,
        WebHarness, compare_captures, save_comparison_artifacts, world_actors::on_map,
    },
    expect, resolve_dota_dir,
};
use std::{collections::BTreeMap, fs, path::PathBuf, sync::OnceLock};

const VIEWPORT: [u32; 2] = [1920, 1080];
const STAGE: [i32; 2] = [-3900, -3500];
const LEAD_TICKS: u32 = 12;

use gemdota_testkit::stage::{
    capture_map_with_json, order, playback_spec, seat_ability_slot as slot_of, settle, setup,
    teleport,
};

struct SummonsRecording {
    furion_ld_replay: Vec<u8>,
    furion_before_tick: u32,
    furion_summon_tick: u32,
    furion_xy: [i32; 2],
    veno_warlock_replay: Vec<u8>,
    veno_before_tick: u32,
    veno_summon_tick: u32,
    veno_xy: [i32; 2],
    enigma_ss_replay: Vec<u8>,
    enigma_ss_before_tick: u32,
    enigma_ss_summon_tick: u32,
    enigma_ss_xy: [i32; 2],
    wk_tide_replay: Vec<u8>,
    wk_tide_before_tick: u32,
    wk_tide_summon_tick: u32,
    wk_tide_xy: [i32; 2],
    bm_replay: Vec<u8>,
    bm_before_tick: u32,
    bm_summon_tick: u32,
    bm_xy: [i32; 2],
}

fn recording() -> &'static SummonsRecording {
    static REC: OnceLock<SummonsRecording> = OnceLock::new();
    REC.get_or_init(|| {
        let scratch = Scratch::new("summons-recording");
        let furion_ld_path = scratch.path().join("furion_ld.gdr");
        let veno_warlock_path = scratch.path().join("veno_warlock.gdr");
        let enigma_ss_path = scratch.path().join("enigma_ss.gdr");
        let wk_tide_path = scratch.path().join("wk_tide.gdr");
        let bm_path = scratch.path().join("bm.gdr");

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
            let sprout = slot_of(&mut furion, SlotId::of::<0>(), "furion_sprout");
            let treants = slot_of(&mut furion, SlotId::of::<0>(), "furion_force_of_nature");
            let bear = slot_of(&mut ld, SlotId::of::<1>(), "lone_druid_spirit_bear");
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
            let ward = slot_of(&mut veno, SlotId::of::<0>(), "venomancer_plague_ward");
            let golem = slot_of(&mut warlock, SlotId::of::<1>(), "warlock_rain_of_chaos");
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

        // 3. Enigma Eidolons & Shadow Shaman Mass Serpent Wards
        let (enigma_ss_before_tick, enigma_ss_summon_tick, enigma_ss_xy) = {
            let server = Server::match_cheats_recording(enigma_ss_path.clone());
            let [mut enigma, mut shaman] = server.playing([HeroId::ENIGMA, HeroId::SHADOW_SHAMAN]);
            setup(&mut enigma, Cheat::AllVision { on: true });
            setup(&mut enigma, Cheat::StartGame);
            setup(&mut enigma, Cheat::CreepSpawning { on: false });
            setup(&mut enigma, Cheat::TimeOfDay { night: false });
            setup(&mut enigma, Cheat::Wtf { on: true });
            for p in [&mut enigma, &mut shaman] {
                setup(p, Cheat::Levels { count: 24 });
                setup(p, Cheat::MaxAbilities);
            }
            let base = on_map(STAGE);
            setup(&mut enigma, teleport([base[0] - 200, base[1]]));
            setup(&mut shaman, teleport([base[0] + 200, base[1]]));
            settle(&mut enigma, &mut shaman);
            order(&mut enigma, Action::Hold);
            order(&mut shaman, Action::Hold);
            settle(&mut enigma, &mut shaman);

            let before_tick = enigma.frame().header().tick;
            let eidolons = slot_of(&mut enigma, SlotId::of::<0>(), "enigma_demonic_conversion");
            let wards = slot_of(
                &mut shaman,
                SlotId::of::<1>(),
                "shadow_shaman_mass_serpent_ward",
            );
            order(
                &mut enigma,
                Action::Cast(
                    eidolons,
                    Target::Pos(Vec2::from_ints(base[0] - 90, base[1])),
                ),
            );
            order(
                &mut shaman,
                Action::Cast(wards, Target::Pos(Vec2::from_ints(base[0] + 90, base[1]))),
            );
            let mut summon_tick = None;
            for _ in 0..90 {
                Client::step(&mut enigma, &mut shaman);
                let frame = enigma.frame();
                let has_eidolon = frame.units().any(|u| {
                    u.observation()
                        .template
                        .and_then(|t| t.key())
                        .is_some_and(|k| k.contains("eidolon"))
                });
                let has_ward = frame.units().any(|u| {
                    u.observation()
                        .template
                        .and_then(|t| t.key())
                        .is_some_and(|k| k.starts_with("npc_dota_shadow_shaman_ward"))
                });
                if has_eidolon && has_ward {
                    for _ in 0..10 {
                        Client::step(&mut enigma, &mut shaman);
                    }
                    summon_tick = Some(enigma.frame().header().tick);
                    break;
                }
            }
            let summon_tick = summon_tick.expect("Enigma Eidolons and Serpent Wards spawned");
            for _ in 0..6 {
                Client::step(&mut enigma, &mut shaman);
            }
            drop(enigma);
            drop(shaman);
            drop(server);
            (before_tick, summon_tick, base)
        };

        // 4. Wraith King Skeleton Warriors & Tidehunter Dead in the Water Anchor
        let (wk_tide_before_tick, wk_tide_summon_tick, wk_tide_xy) = {
            let server = Server::match_cheats_recording(wk_tide_path.clone());
            let [mut wk, mut tide] = server.playing([HeroId::WRAITH_KING, HeroId::TIDEHUNTER]);
            setup(&mut wk, Cheat::AllVision { on: true });
            setup(&mut wk, Cheat::StartGame);
            setup(&mut wk, Cheat::CreepSpawning { on: false });
            setup(&mut wk, Cheat::TimeOfDay { night: false });
            setup(&mut wk, Cheat::Wtf { on: true });
            for p in [&mut wk, &mut tide] {
                setup(p, Cheat::Levels { count: 29 });
                setup(p, Cheat::MaxAbilities);
            }
            setup(&mut tide, Cheat::ToggleUpgrade { scepter: false });
            let base = on_map(STAGE);
            setup(&mut wk, teleport([base[0] - 180, base[1]]));
            setup(&mut tide, teleport([base[0] + 180, base[1]]));
            settle(&mut wk, &mut tide);
            for slot in 0..8 {
                order(
                    &mut wk,
                    Action::LearnTalent(TalentSlot::new(slot).expect("valid slot")),
                );
                Client::step(&mut wk, &mut tide);
            }
            order(&mut wk, Action::Hold);
            order(&mut tide, Action::Hold);
            settle(&mut wk, &mut tide);

            let before_tick = wk.frame().header().tick;
            let wk_id = tide
                .frame()
                .hero(SlotId::of::<0>())
                .expect("wk")
                .observation()
                .id;
            let bone_guard = slot_of(&mut wk, SlotId::of::<0>(), "skeleton_king_bone_guard");
            let anchor = slot_of(&mut tide, SlotId::of::<1>(), "tidehunter_dead_in_the_water");
            order(&mut wk, Action::Cast(bone_guard, Target::None));
            order(&mut tide, Action::Cast(anchor, Target::Unit(wk_id)));
            let mut summon_tick = None;
            for _ in 0..90 {
                Client::step(&mut wk, &mut tide);
                let frame = wk.frame();
                let has_skel = frame.units().any(|u| {
                    u.observation()
                        .template
                        .and_then(|t| t.key())
                        .is_some_and(|k| k.starts_with("npc_dota_wraith_king_skeleton"))
                });
                let has_anchor = frame.units().any(|u| {
                    u.observation()
                        .template
                        .and_then(|t| t.key())
                        .is_some_and(|k| k.contains("tidehunter_anchor"))
                });
                if has_skel && has_anchor {
                    for _ in 0..8 {
                        Client::step(&mut wk, &mut tide);
                    }
                    summon_tick = Some(wk.frame().header().tick);
                    break;
                }
            }
            let summon_tick = summon_tick.expect("WK Skeletons and Tidehunter Anchor spawned");
            for _ in 0..6 {
                Client::step(&mut wk, &mut tide);
            }
            drop(wk);
            drop(tide);
            drop(server);
            (before_tick, summon_tick, base)
        };

        // 5. Beastmaster Boar, Hawk & Thunderhide
        let (bm_before_tick, bm_summon_tick, bm_xy) = {
            let server = Server::match_cheats_recording(bm_path.clone());
            let [mut bm, mut axe] = server.playing([HeroId::BEASTMASTER, HeroId::AXE]);
            setup(&mut bm, Cheat::AllVision { on: true });
            setup(&mut bm, Cheat::StartGame);
            setup(&mut bm, Cheat::CreepSpawning { on: false });
            setup(&mut bm, Cheat::TimeOfDay { night: false });
            setup(&mut bm, Cheat::Wtf { on: true });
            for p in [&mut bm, &mut axe] {
                setup(p, Cheat::Levels { count: 29 });
                setup(p, Cheat::MaxAbilities);
            }
            setup(&mut bm, Cheat::ToggleUpgrade { scepter: true });
            setup(&mut bm, Cheat::ToggleUpgrade { scepter: false });
            let base = on_map(STAGE);
            setup(&mut bm, teleport([base[0] - 80, base[1]]));
            setup(&mut axe, teleport([base[0] + 420, base[1]]));
            settle(&mut bm, &mut axe);
            order(&mut bm, Action::Hold);
            order(&mut axe, Action::Hold);
            settle(&mut bm, &mut axe);

            let before_tick = bm.frame().header().tick;
            let boar = slot_of(&mut bm, SlotId::of::<0>(), "beastmaster_summon_razorback");
            let hawk = slot_of(&mut bm, SlotId::of::<0>(), "beastmaster_summon_raptor");
            let thunderhide = slot_of(&mut bm, SlotId::of::<0>(), "beastmaster_summon_thunderhide");
            order(&mut bm, Action::Cast(boar, Target::None));
            for _ in 0..16 {
                Client::step(&mut bm, &mut axe);
            }
            order(&mut bm, Action::Cast(hawk, Target::None));
            for _ in 0..16 {
                Client::step(&mut bm, &mut axe);
            }
            order(&mut bm, Action::Cast(thunderhide, Target::None));
            let mut summon_tick = None;
            for _ in 0..90 {
                Client::step(&mut bm, &mut axe);
                let frame = bm.frame();
                let has = |key: &str| {
                    frame.units().any(|u| {
                        u.observation()
                            .template
                            .and_then(|t| t.key())
                            .is_some_and(|k| k.starts_with(key))
                    })
                };
                if has("npc_dota_beastmaster_boar")
                    && has("npc_dota_beastmaster_hawk")
                    && has("npc_dota_beastmaster_thunderhide")
                {
                    for _ in 0..10 {
                        Client::step(&mut bm, &mut axe);
                    }
                    summon_tick = Some(bm.frame().header().tick);
                    break;
                }
            }
            let summon_tick = summon_tick.expect("Beastmaster Boar, Hawk, and Thunderhide spawned");
            for _ in 0..6 {
                Client::step(&mut bm, &mut axe);
            }
            drop(bm);
            drop(axe);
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
            enigma_ss_replay: fs::read(&enigma_ss_path).expect("read enigma_ss.gdr"),
            enigma_ss_before_tick,
            enigma_ss_summon_tick,
            enigma_ss_xy,
            wk_tide_replay: fs::read(&wk_tide_path).expect("read wk_tide.gdr"),
            wk_tide_before_tick,
            wk_tide_summon_tick,
            wk_tide_xy,
            bm_replay: fs::read(&bm_path).expect("read bm.gdr"),
            bm_before_tick,
            bm_summon_tick,
            bm_xy,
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
                "npc_dota_hero_enigma".into(),
                "npc_dota_hero_shadow_shaman".into(),
                "npc_dota_hero_skeleton_king".into(),
                "npc_dota_hero_tidehunter".into(),
                "npc_dota_hero_beastmaster".into(),
                "npc_dota_hero_axe".into(),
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
    playback_spec(id, replay, tick, lead, camera_xy, VIEWPORT, pack)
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
        spec(
            "enigma_ss_before",
            &rec.enigma_ss_replay,
            rec.enigma_ss_before_tick,
            LEAD_TICKS,
            rec.enigma_ss_xy,
            pack,
        ),
        spec(
            "enigma_ss_summons",
            &rec.enigma_ss_replay,
            rec.enigma_ss_summon_tick,
            LEAD_TICKS,
            rec.enigma_ss_xy,
            pack,
        ),
        spec(
            "wk_tide_before",
            &rec.wk_tide_replay,
            rec.wk_tide_before_tick,
            LEAD_TICKS,
            rec.wk_tide_xy,
            pack,
        ),
        spec(
            "wk_tide_summons",
            &rec.wk_tide_replay,
            rec.wk_tide_summon_tick,
            LEAD_TICKS,
            rec.wk_tide_xy,
            pack,
        ),
        spec(
            "bm_before",
            &rec.bm_replay,
            rec.bm_before_tick,
            LEAD_TICKS,
            rec.bm_xy,
            pack,
        ),
        spec(
            "bm_summons",
            &rec.bm_replay,
            rec.bm_summon_tick,
            LEAD_TICKS,
            rec.bm_xy,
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
            capture_out_dir().map(|d| d.join("summons")),
            "summon stages",
        )
    })
}

fn find_unit_match<'a>(frame: &'a FrameCapture, needle: &str) -> Option<&'a UnitSnapshot> {
    frame
        .world
        .units
        .iter()
        .find(|u| u.template.as_deref().is_some_and(|t| t.contains(needle)))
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
    let es_before = &map["enigma_ss_before"];
    let es_after = &map["enigma_ss_summons"];
    let wt_before = &map["wk_tide_before"];
    let wt_after = &map["wk_tide_summons"];
    let bm_before = &map["bm_before"];
    let bm_after = &map["bm_summons"];

    for (label, before, after, needle) in [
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
        ("Enigma Eidolon", es_before, es_after, "eidolon"),
        (
            "Shadow Shaman Serpent Ward",
            es_before,
            es_after,
            "npc_dota_shadow_shaman_ward",
        ),
        (
            "Wraith King Skeleton",
            wt_before,
            wt_after,
            "npc_dota_wraith_king_skeleton",
        ),
        (
            "Tidehunter Anchor",
            wt_before,
            wt_after,
            "tidehunter_anchor",
        ),
        (
            "Beastmaster Boar",
            bm_before,
            bm_after,
            "npc_dota_beastmaster_boar",
        ),
        (
            "Beastmaster Hawk",
            bm_before,
            bm_after,
            "npc_dota_beastmaster_hawk",
        ),
        (
            "Beastmaster Thunderhide",
            bm_before,
            bm_after,
            "npc_dota_beastmaster_thunderhide",
        ),
    ] {
        let u = find_unit_match(after, needle)
            .unwrap_or_else(|| panic!("{label} ({needle}) missing from rendered scene"));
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

#[test]
fn each_beast_that_is_called_comes_with_its_sound_and_dies_with_its_own() {
    use super::bodies::stage::Stage;

    let mut stage = Stage::alone(HeroId::BEASTMASTER);
    let beasts = [
        (
            "beastmaster_summon_razorback",
            "npc_dota_beastmaster_boar",
            "Hero_Beastmaster.Call.Boar",
            "Hero_Beastmaster_Boar.Death",
        ),
        (
            "beastmaster_summon_raptor",
            "npc_dota_beastmaster_hawk",
            "Hero_Beastmaster.Call.Hawk",
            "Hero_Beastmaster_Bird.Death",
        ),
    ];
    for (ability, beast, called, died) in beasts {
        stage.forget();
        stage.cast(ability, Target::None);
        stage.ticks(30);
        let unit = stage.unit_by_key(beast).expect("the beast is summoned");
        expect(
            (ability, stage.heard(called) > 0),
            Expected::contract("the summon call is heard", (ability, true)),
        );
        stage.cheat(Cheat::Destroy {
            target: Target::Unit(unit.id),
        });
        stage.ticks(15);
        stage.expect_aloud(0.05);
        expect(
            (ability, stage.heard(died) > 0),
            Expected::contract("the beast death is heard", (ability, true)),
        );
    }
}

/// The missile stands on the ground with its fuse lit before it takes off, and is there to be shot.
#[test]
#[ignore = "red: GD-G08-017a: what is summoned never plays ACT_DOTA_SPAWN, and the missile idles in an empty pose"]
fn gyrocopter_homing_missile_stands_there_before_it_flies() {
    use super::bodies::stage::Stage;

    let mut stage = Stage::against(HeroId::GYROCOPTER, HeroId::AXE, [600, 0]);
    let before = stage.screen.picture();
    let foe = Target::Unit(stage.foe().id);
    stage.cast("gyrocopter_homing_missile", foe);
    let mut waiting = std::collections::BTreeSet::new();
    for _ in 0..50 {
        let film = stage.film_ticks(1);
        if let Some(missile) = stage.unit_by_key("homing_missile") {
            waiting.extend(film.sequences_of(missile.id));
        }
    }
    stage.ticks(36);
    let flying = stage
        .unit_by_key("homing_missile")
        .expect("a missile that flies");
    let [cx, cy] = stage.pixel_of(flying.pos, 50);
    let [width, height] = stage.screen.size;
    let now = stage.screen.picture();
    let mut changed = 0_usize;
    let reach = 14_u32;
    for y in cy.saturating_sub(reach)..(cy + reach).min(height) {
        for x in cx.saturating_sub(reach)..(cx + reach).min(width) {
            let idx = ((y * width + x) * 4) as usize;
            if (0..3).any(|c| now[idx + c].abs_diff(before[idx + c]) > 24) {
                changed += 1;
            }
        }
    }
    let body_permille = changed * 1000 / (4 * reach as usize * reach as usize);
    stage.ticks(60);
    stage.expect_heard(&[("Hero_Gyrocopter.HomingMissile.Target", 1)]);
    expect(
        (body_permille > 250, waiting.contains("drop"), &waiting),
        Expected::contract(
            "Homing Missile is visible in flight and plays its drop spawn sequence before launch",
            (true, true, &waiting),
        ),
    );
}

/// Eidolons and treants form out of something, and do not just stand there.
#[test]
#[ignore = "red: GD-G08-017b: ACT_DOTA_SPAWN is played in portraits only, never by what is summoned"]
fn what_is_summoned_plays_how_it_comes() {
    use super::bodies::stage::Stage;

    let mut enigma = Stage::alone(HeroId::ENIGMA);
    let spot = enigma.spot([200, 0]);
    enigma.cast("enigma_demonic_conversion", Target::Pos(spot));
    let mut eidolon = std::collections::BTreeSet::new();
    for _ in 0..30 {
        let film = enigma.film_ticks(1);
        if let Some(unit) = enigma.unit_by_key("eidolon") {
            eidolon.extend(film.sequences_of(unit.id));
        }
    }
    enigma.expect_heard(&[("Hero_Enigma.Demonic_Conversion", 1)]);
    drop(enigma);

    let mut furion = Stage::against(HeroId::FURION, HeroId::AXE, [400, 0]);
    let foe = Target::Unit(furion.foe().id);
    furion.cast("furion_sprout", foe);
    furion.ticks(25);
    let tree_spot = furion.foe().pos;
    furion.forget();
    furion.cast("furion_force_of_nature", Target::Pos(tree_spot));
    let mut treant = std::collections::BTreeSet::new();
    for _ in 0..40 {
        let film = furion.film_ticks(1);
        if let Some(unit) = furion.unit_by_key("furion_treant") {
            treant.extend(film.sequences_of(unit.id));
        }
    }
    furion.expect_heard(&[("Hero_Furion.ForceOfNature", 1)]);

    let spawned =
        |seqs: &std::collections::BTreeSet<String>| seqs.iter().any(|name| name.contains("spawn"));
    expect(
        (spawned(&eidolon), spawned(&treant), &eidolon, &treant),
        Expected::contract(
            "summoned eidolons and treants play their spawn sequences on arrival",
            (true, true, &eidolon, &treant),
        ),
    );
}

/// Its master hands it a pair of boots, and it puts them on and runs with the whole Phase Boots
/// effect drawn.
#[test]
fn a_bear_is_handed_boots_and_is_seen_and_heard_to_use_them() {
    use super::bodies::stage::Stage;
    use gemdota_testkit::stage::item_slot_of;

    let mut stage = Stage::against(HeroId::LONE_DRUID, HeroId::AXE, [900, 0]);
    stage.cast("lone_druid_spirit_bear", Target::None);
    stage.ticks(60);
    let bear_id = stage
        .unit_by_key("npc_dota_lone_druid_bear")
        .expect("the Spirit Bear")
        .id;
    stage.give("item_phase_boots");
    let boots = item_slot_of(&stage.own(), "item_phase_boots");
    stage.order(Action::Put(boots, Target::Unit(bear_id)));
    stage.ticks(60);
    let bear = stage.unit(bear_id);
    let bear_boots = item_slot_of(&bear, "item_phase_boots");
    let dest = bear.pos + Vec2::from_ints(700, 200);
    stage.forget();
    stage.select(bear_id);
    stage.order(Action::Move(dest));
    stage.ticks(2);
    stage.order(Action::Use(bear_boots, Target::None));
    let film = stage.film_ticks(35);
    stage.expect_aloud(0.05);
    expect(
        (
            stage.heard("DOTA_Item.PhaseBoots.Activate") > 0,
            film.played(bear_id, "run"),
            film.drawn_whole("phase_boots") > 0,
        ),
        Expected::contract(
            "Spirit Bear activates Phase Boots, runs, and draws the whole phase_boots system",
            (true, true, true),
        ),
    );
}

/// It stands in the ring of a teleport, and a light bursts where it leaves and where its master is.
#[test]
#[ignore = "red: GD-G12-011: a Spirit Bear goes home without a light, a sound or a gesture"]
fn a_bear_that_returns_is_seen_and_heard_to_leave_and_to_arrive() {
    use super::bodies::stage::Stage;

    let mut stage = Stage::against(HeroId::LONE_DRUID, HeroId::AXE, [900, 0]);
    stage.cast("lone_druid_spirit_bear", Target::None);
    stage.ticks(60);
    let bear_id = stage
        .unit_by_key("npc_dota_lone_druid_bear")
        .expect("the Spirit Bear")
        .id;
    let away = stage.spot([500, 250]);
    stage.select(bear_id);
    stage.order(Action::Move(away));
    stage.ticks(75);
    let before_pos = stage.unit(bear_id).pos;
    stage.forget();
    stage.cast_by(bear_id, "lone_druid_spirit_bear_return", Target::None);
    let film = stage.film_ticks(110);
    let after_pos = stage.unit(bear_id).pos;
    expect(
        after_pos != before_pos,
        Expected::contract("Spirit Bear returns to Lone Druid", true),
    );
    let lights = [
        "teleport_start.vpcf",
        "lone_druid_bear_blink_start.vpcf",
        "lone_druid_bear_blink_end.vpcf",
    ];
    let sounds = [
        "LoneDruid_SpiritBear.ReturnStart",
        "LoneDruid_SpiritBear.Return",
    ];
    let missing_lights: Vec<&str> = lights
        .into_iter()
        .filter(|name| film.drawn_whole(name) == 0)
        .collect();
    let missing_sounds: Vec<&str> = sounds
        .into_iter()
        .filter(|event| stage.heard(event) == 0)
        .collect();
    let gestures = film.gestures_of(bear_id);
    let gestured = gestures
        .iter()
        .any(|name| name.contains("return") || name.contains("teleport"))
        || film.played(bear_id, "teleport");
    expect(
        (missing_lights, missing_sounds, gestured, &gestures),
        Expected::contract(
            "Spirit Bear return draws its teleport lights whole, plays both sounds, and plays its return gesture",
            (Vec::<&str>::new(), Vec::<&str>::new(), true, &gestures),
        ),
    );
}

/// Two wolves come out of the ground beside him, and each has a bar of its own.
#[test]
fn wolves_are_seen_and_heard_to_come_and_have_a_bar_of_their_own() {
    use super::bodies::stage::Stage;

    let mut stage = Stage::against(HeroId::LYCAN, HeroId::AXE, [600, 0]);
    stage.cast("lycan_summon_wolves", Target::None);
    let film = stage.film_ticks(40);
    stage.expect_aloud(0.05);
    expect(
        (
            stage.heard("Hero_Lycan.SummonWolves") > 0,
            film.drawn_whole("lycan_summon_wolves") > 0,
        ),
        Expected::contract("Summon Wolves is heard and drawn whole", (true, true)),
    );
    let wolf = stage
        .unit_by_key("npc_dota_lycan_wolf")
        .expect("a summoned wolf");
    stage.select(wolf.id);
    stage.ticks(30);
    let ui = stage.screen.ui();
    let has_attrs = ui
        .resolve(ui.root(), "stragiint")
        .ok()
        .and_then(|id| ui.panel(id).ok())
        .is_some_and(|panel| panel.geometry.visible);
    let hud_buttons = stage.hud_ability_buttons();
    expect(
        (has_attrs, hud_buttons > 0, hud_buttons),
        Expected::contract(
            "selected wolf has no hero attributes and shows its ability buttons in the HUD",
            (false, true, hud_buttons),
        ),
    );
}

#[test]
#[ignore = "red: GD-G21-025: no view tells of the Minefield Sign, which the kit keeps to itself"]
fn minefield_sign_stands_where_it_was_planted() {
    use super::bodies::stage::Stage;

    let mut stage = Stage::alone(HeroId::TECHIES);
    stage.upgrade(true);
    stage.ticks(20);
    stage.forget();
    let spot = stage.spot([150, 0]);
    stage.cast("techies_minefield_sign", Target::Pos(spot));
    let film = stage.film_ticks(70);
    stage.expect_aloud(0.05);
    expect(
        stage.heard("Hero_Techies.Sign.Start") > 0,
        Expected::contract("Minefield Sign start is heard", true),
    );
    let hammer = film.saw("techies_minefield_agh");
    let sign = stage
        .effects("techies_minefield.vpcf")
        .iter()
        .any(|fx| fx.draws.iter().any(|draw| draw.count > 0));
    let planted = stage.heard("Hero_Techies.Sign");
    expect(
        (hammer, sign, planted),
        Expected::contract(
            "the Minefield Sign hammer, standing sign, and plant sound all play",
            (true, true, 1),
        ),
    );
}

/// The chain lies between the victim and who threw the anchor.
#[test]
fn chain_lies_between_tidehunter_and_his_victim() {
    use super::bodies::stage::Stage;

    let mut stage = Stage::against(HeroId::TIDEHUNTER, HeroId::AXE, [600, 0]);
    stage.upgrade(false);
    let foe = Target::Unit(stage.foe().id);
    stage.forget();
    stage.cast("tidehunter_dead_in_the_water", foe);
    stage.ticks(30);
    stage.expect_heard(&[("Hero_Tidehunter.DeadInTheWater.Target", 1)]);
    let anchor = stage
        .unit_by_key("npc_dota_unit_tidehunter_anchor")
        .expect("the anchor is there");
    let own = stage.own().pos;
    let victim = stage.foe().pos;
    let dist = |a: Vec2, b: Vec2| {
        let dx = (a.x.raw - b.x.raw) as f32 / 65536.0;
        let dy = (a.y.raw - b.y.raw) as f32 / 65536.0;
        dx.hypot(dy)
    };
    let near = dist(anchor.pos, own);
    let far = dist(victim, own);
    expect(
        (near, far, near < far - 50.0),
        Expected::contract(
            "the anchor lands between Tidehunter and his victim",
            (near, far, true),
        ),
    );
}

#[test]
fn serpent_wards_stand_attack_and_are_heard() {
    use super::bodies::stage::Stage;

    let mut stage = Stage::against(HeroId::SHADOW_SHAMAN, HeroId::AXE, [450, 0]);
    let spot = stage.spot([250, 0]);
    stage.cast("shadow_shaman_mass_serpent_ward", Target::Pos(spot));
    stage.ticks(75);
    let wards: Vec<_> = stage
        .units()
        .into_iter()
        .filter(|unit| {
            unit.template
                .and_then(|template| template.key())
                .is_some_and(|key| key.contains("npc_dota_shadow_shaman_ward"))
        })
        .collect();
    let all_drawn = wards.iter().all(|ward| {
        stage
            .screen
            .presenter
            .client()
            .actor_pose_palette(ward.id)
            .is_some()
    });
    let client = stage.screen.presenter.client();
    let pip_bars = client
        .world_overlay()
        .bars()
        .expect("bars")
        .shown_plates()
        .filter(|plate| !plate.kind.is_hero())
        .count();
    stage.expect_aloud(0.05);
    expect(
        (
            wards.len(),
            all_drawn,
            pip_bars,
            stage.heard("Hero_ShadowShaman.SerpentWard"),
            stage.heard("ShadowShaman_Ward.Attack") > 0,
        ),
        Expected::contract(
            "all ten Serpent Wards are drawn with exactly ten pip bars, heard on summon, and heard attacking",
            (10, true, 10, 1, true),
        ),
    );
}
