//! Summoned-unit roster coverage on Native Vulkan and Chromium WebGPU: verifies that scoped packs
//! with `include_all_units = false` and ZERO manual `extra_templates` automatically cook, partition,
//! hydrate, and render hero summons across all major summoner heroes (Nature's Prophet Treants,
//! Lone Druid Spirit Bear, Venomancer Plague Wards, Warlock Golem, Enigma Eidolons, Shadow Shaman
//! Mass Serpent Wards, Wraith King Skeletons, Tidehunter Anchor, and Beastmaster Boar/Hawk/Thunderhide).
use super::{
    deterministic_capture::{capture_out_dir, native_harness},
    pack_cache::ensure_dual_pack,
};
use dotaoss_proto::{AbilityId, AbilitySlot, Cheat, HeroId, SlotId, TalentSlot, Target, Vec2};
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
    AbilitySlot::new(idx as u8).expect("valid slot")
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
