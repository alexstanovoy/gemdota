//! Cast, channeling, and fast/0s-cast-point ability animations verified on native Vulkan and
//! Chromium WebGPU against real Dota 7029 models (Enigma Black Hole windup + sustained channel,
//! Invoker Sun Strike `ACT_INVALID` named fallback, Earthshaker 0s-cast-point Echo Slam).
use super::{
    attack_projectiles::summary,
    deterministic_capture::{capture_out_dir, native_harness},
    pack_cache::ensure_dual_pack,
};
use dotaoss_proto::{AbilityId, Cheat, HeroId, SlotId, Target, Vec2};
use gemdota_cooker::{HeroSelection, options_from_replay};
use gemdota_engine::api::{Action, Input, Phase};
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

struct CastsRecording {
    enigma_replay: Vec<u8>,
    enigma_before_tick: u32,
    enigma_windup_tick: u32,
    enigma_channel_tick: u32,
    enigma_xy: [i32; 2],
    invoker_es_replay: Vec<u8>,
    invoker_before_tick: u32,
    invoker_cast_tick: u32,
    invoker_xy: [i32; 2],
    es_before_tick: u32,
    es_echo_tick: u32,
    es_xy: [i32; 2],
    mirana_replay: Vec<u8>,
    mirana_before_tick: u32,
    mirana_cast_tick: u32,
    mirana_xy: [i32; 2],
}

fn recording() -> &'static CastsRecording {
    static REC: OnceLock<CastsRecording> = OnceLock::new();
    REC.get_or_init(|| {
        let scratch = Scratch::new("casts-recording");
        let enigma_path = scratch.path().join("enigma.gdr");
        let invoker_es_path = scratch.path().join("invoker_es.gdr");
        let mirana_path = scratch.path().join("mirana.gdr");

        // 1. Enigma Black Hole windup + sustained channel
        let (enigma_before_tick, enigma_windup_tick, enigma_channel_tick, enigma_xy) = {
            let server = Server::match_cheats_recording(enigma_path.clone());
            let [mut enigma, mut pudge] = server.playing([HeroId::ENIGMA, HeroId::PUDGE]);
            setup(&mut enigma, Cheat::AllVision { on: true });
            setup(&mut enigma, Cheat::StartGame);
            setup(&mut enigma, Cheat::CreepSpawning { on: false });
            setup(&mut enigma, Cheat::TimeOfDay { night: false });
            setup(&mut enigma, Cheat::Wtf { on: true });
            for p in [&mut enigma, &mut pudge] {
                setup(p, Cheat::Levels { count: 24 });
                setup(p, Cheat::MaxAbilities);
            }
            let e_pos = on_map([STAGE[0] - 120, STAGE[1]]);
            let p_pos = on_map([STAGE[0] + 220, STAGE[1]]);
            setup(&mut enigma, teleport(e_pos));
            setup(&mut pudge, teleport(p_pos));
            settle(&mut enigma, &mut pudge);
            for _ in 0..8 {
                Client::step(&mut enigma, &mut pudge);
            }
            let before_tick = enigma.frame().header().tick;
            let r_slot = slot_of(&mut enigma, SlotId::of::<0>(), "enigma_black_hole");
            order(
                &mut enigma,
                Action::Cast(r_slot, Target::Pos(Vec2::from_ints(p_pos[0], p_pos[1]))),
            );
            let mut windup_tick = None;
            let mut channel_tick = None;
            for _ in 0..90 {
                Client::step(&mut enigma, &mut pudge);
                let frame = enigma.frame();
                let obs = frame.hero(SlotId::of::<0>()).expect("enigma").observation();
                let now_tick = dotaoss_proto::Tick::new(frame.header().tick);
                if windup_tick.is_none()
                    && obs.action.is_some_and(|act| {
                        act.phase == dotaoss_proto::ActionPhase::CastPoint
                            && act.inflictor
                                == Some(dotaoss_proto::Inflictor::Ability(AbilityId::BLACK_HOLE))
                    })
                {
                    windup_tick = Some(frame.header().tick);
                }
                if channel_tick.is_none()
                    && obs.action.is_some_and(|act| {
                        act.phase == dotaoss_proto::ActionPhase::Channel
                            && act.inflictor
                                == Some(dotaoss_proto::Inflictor::Ability(AbilityId::BLACK_HOLE))
                            && act.phase_zero.until(now_tick) >= 18 * dotaoss_proto::Beat::PER_TICK
                    })
                {
                    channel_tick = Some(frame.header().tick);
                }
            }
            for _ in 0..6 {
                Client::step(&mut enigma, &mut pudge);
            }
            enigma.act(Input::Leave);
            pudge.act(Input::EndTurn);
            enigma.until("enigma match ended", |app| {
                matches!(app.phase(), Phase::Ended(_))
            });
            (
                before_tick,
                windup_tick.expect("enigma black hole windup tick"),
                channel_tick.expect("enigma black hole sustained channel tick"),
                e_pos,
            )
        };

        // 2. Invoker Sun Strike (ACT_INVALID named fallback, 0.05s cast point) + Earthshaker Echo Slam (0s cast point)
        let (
            invoker_before_tick,
            invoker_cast_tick,
            invoker_xy,
            es_before_tick,
            es_echo_tick,
            es_xy,
        ) = {
            let server = Server::match_cheats_recording(invoker_es_path.clone());
            let [mut invoker, mut es] = server.playing([HeroId::INVOKER, HeroId::EARTHSHAKER]);
            setup(&mut invoker, Cheat::AllVision { on: true });
            setup(&mut invoker, Cheat::StartGame);
            setup(&mut invoker, Cheat::CreepSpawning { on: false });
            setup(&mut invoker, Cheat::TimeOfDay { night: false });
            setup(&mut invoker, Cheat::Wtf { on: true });
            for p in [&mut invoker, &mut es] {
                setup(p, Cheat::Levels { count: 24 });
                setup(p, Cheat::MaxAbilities);
            }
            let i_pos = on_map([STAGE[0] - 600, STAGE[1]]);
            let e_pos = on_map([STAGE[0] + 600, STAGE[1]]);
            setup(&mut invoker, teleport(i_pos));
            setup(&mut es, teleport(e_pos));
            settle(&mut invoker, &mut es);
            order(&mut invoker, Action::Hold);
            order(&mut es, Action::Hold);
            settle(&mut invoker, &mut es);
            // Invoke Sun Strike: Exort x3 -> Invoke
            let exort = slot_of(&mut invoker, SlotId::of::<0>(), "invoker_exort");
            let invoke = slot_of(&mut invoker, SlotId::of::<0>(), "invoker_invoke");
            for _ in 0..3 {
                order(&mut invoker, Action::Cast(exort, Target::None));
                Client::step(&mut invoker, &mut es);
                Client::step(&mut invoker, &mut es);
            }
            order(&mut invoker, Action::Cast(invoke, Target::None));
            settle(&mut invoker, &mut es);
            for _ in 0..6 {
                Client::step(&mut invoker, &mut es);
            }
            let inv_before = invoker.frame().header().tick;
            let sun_strike = slot_of(&mut invoker, SlotId::of::<0>(), "invoker_sun_strike");
            let target_spot = on_map([STAGE[0] - 400, STAGE[1]]);
            order(
                &mut invoker,
                Action::Cast(
                    sun_strike,
                    Target::Pos(Vec2::from_ints(target_spot[0], target_spot[1])),
                ),
            );
            let mut inv_cast_tick = None;
            for _ in 0..20 {
                let mut saw_ss = false;
                Client::step_observing(&mut invoker, &mut es, |tick| {
                    saw_ss |= tick.facts().any(|fact| {
                        matches!(
                            fact.event(),
                            dotaoss_proto::EventKind::AbilityCast { ability, .. }
                                if *ability == AbilityId::SUN_STRIKE
                        )
                    });
                });
                if inv_cast_tick.is_none() && saw_ss {
                    // Capture 2 ticks after Sun Strike casts so the raised-arm sun_strike pose is clear.
                    inv_cast_tick = Some(invoker.frame().header().tick + 2);
                }
            }
            let es_before = es.frame().header().tick;
            let echo = slot_of(&mut es, SlotId::of::<1>(), "earthshaker_echo_slam");
            order(&mut es, Action::Cast(echo, Target::None));
            let mut es_cast_tick = None;
            for _ in 0..20 {
                let mut saw_echo = false;
                Client::step_observing(&mut es, &mut invoker, |tick| {
                    saw_echo |= tick.facts().any(|fact| {
                        matches!(
                            fact.event(),
                            dotaoss_proto::EventKind::AbilityCast { ability, .. }
                                if *ability == AbilityId::ECHO_SLAM
                        )
                    });
                });
                if es_cast_tick.is_none() && saw_echo {
                    es_cast_tick = Some(es.frame().header().tick + 3);
                }
            }
            for _ in 0..6 {
                Client::step(&mut invoker, &mut es);
            }
            invoker.act(Input::Leave);
            es.act(Input::EndTurn);
            invoker.until("invoker/es match ended", |app| {
                matches!(app.phase(), Phase::Ended(_))
            });
            (
                inv_before,
                inv_cast_tick.expect("invoker sun strike cast tick"),
                i_pos,
                es_before,
                es_cast_tick.expect("earthshaker echo slam cast tick"),
                e_pos,
            )
        };

        // 3. Mirana Moonlight Shadow (mirana_invis) cast animation
        let (mirana_before_tick, mirana_cast_tick, mirana_xy) = {
            let server = Server::match_cheats_recording(mirana_path.clone());
            let [mut mirana, mut pudge] = server.playing([HeroId::MIRANA, HeroId::PUDGE]);
            setup(&mut mirana, Cheat::AllVision { on: true });
            setup(&mut mirana, Cheat::StartGame);
            setup(&mut mirana, Cheat::CreepSpawning { on: false });
            setup(&mut mirana, Cheat::TimeOfDay { night: false });
            setup(&mut mirana, Cheat::Wtf { on: true });
            for p in [&mut mirana, &mut pudge] {
                setup(p, Cheat::Levels { count: 24 });
                setup(p, Cheat::MaxAbilities);
            }
            let m_pos = on_map(STAGE);
            setup(&mut mirana, teleport(m_pos));
            setup(&mut pudge, teleport(on_map([STAGE[0] + 600, STAGE[1]])));
            settle(&mut mirana, &mut pudge);
            order(&mut mirana, Action::Hold);
            order(&mut pudge, Action::Hold);
            settle(&mut mirana, &mut pudge);
            let before = mirana.frame().header().tick;
            let r_slot = slot_of(&mut mirana, SlotId::of::<0>(), "mirana_invis");
            let ms_eff = dotaoss_proto::EffectId::from_key("modifier_mirana_moonlight_shadow")
                .expect("moonlight shadow modifier");
            order(&mut mirana, Action::Cast(r_slot, Target::None));
            let mut cast_tick = None;
            for _ in 0..60 {
                Client::step(&mut mirana, &mut pudge);
                let f = mirana.frame();
                let obs = f.hero(SlotId::of::<0>()).expect("mirana").observation();
                if cast_tick.is_none() && obs.effects.iter().any(|e| e.id == ms_eff) {
                    // Capture a few ticks after Moonlight Shadow lands so the crescent moon
                    // effect and moonlight shadow buff are active (matching build 7029).
                    for _ in 0..6 {
                        Client::step(&mut mirana, &mut pudge);
                    }
                    cast_tick = Some(mirana.frame().header().tick);
                    break;
                }
            }
            let cast_tick = cast_tick.expect("Mirana Moonlight Shadow active tick");
            for _ in 0..6 {
                Client::step(&mut mirana, &mut pudge);
            }
            mirana.act(Input::Leave);
            pudge.act(Input::EndTurn);
            mirana.until("mirana match ended", |app| {
                matches!(app.phase(), Phase::Ended(_))
            });
            (before, cast_tick, m_pos)
        };

        CastsRecording {
            enigma_replay: fs::read(&enigma_path).expect("read enigma replay"),
            enigma_before_tick,
            enigma_windup_tick,
            enigma_channel_tick,
            enigma_xy,
            invoker_es_replay: fs::read(&invoker_es_path).expect("read invoker/es replay"),
            invoker_before_tick,
            invoker_cast_tick,
            invoker_xy,
            es_before_tick,
            es_echo_tick,
            es_xy,
            mirana_replay: fs::read(&mirana_path).expect("read mirana replay"),
            mirana_before_tick,
            mirana_cast_tick,
            mirana_xy,
        }
    })
}

fn casts_pack_dir(native: &NativeHarness) -> &'static PathBuf {
    static PACK: OnceLock<PathBuf> = OnceLock::new();
    PACK.get_or_init(|| {
        let rec = recording();
        let recorded = summary("casts", &rec.enigma_replay);
        let mut options = options_from_replay(resolve_dota_dir(), &recorded);
        options.heroes = HeroSelection::List(
            [
                "npc_dota_hero_enigma",
                "npc_dota_hero_pudge",
                "npc_dota_hero_invoker",
                "npc_dota_hero_earthshaker",
                "npc_dota_hero_mirana",
            ]
            .into_iter()
            .map(str::to_owned)
            .collect(),
        );
        options.include_audio = false;
        options.tier = native.asset_tier();
        ensure_dual_pack(&options)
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
    let pack = casts_pack_dir(native);
    vec![
        spec(
            "enigma_before",
            &rec.enigma_replay,
            rec.enigma_before_tick,
            LEAD_TICKS,
            rec.enigma_xy,
            pack,
        ),
        spec(
            "enigma_windup",
            &rec.enigma_replay,
            rec.enigma_windup_tick,
            LEAD_TICKS,
            rec.enigma_xy,
            pack,
        ),
        spec(
            "enigma_channel",
            &rec.enigma_replay,
            rec.enigma_channel_tick,
            rec.enigma_channel_tick
                .saturating_sub(rec.enigma_before_tick)
                .max(LEAD_TICKS),
            rec.enigma_xy,
            pack,
        ),
        spec(
            "invoker_before",
            &rec.invoker_es_replay,
            rec.invoker_before_tick,
            LEAD_TICKS,
            rec.invoker_xy,
            pack,
        ),
        spec(
            "invoker_sun_strike",
            &rec.invoker_es_replay,
            rec.invoker_cast_tick,
            LEAD_TICKS,
            rec.invoker_xy,
            pack,
        ),
        spec(
            "es_before",
            &rec.invoker_es_replay,
            rec.es_before_tick,
            LEAD_TICKS,
            rec.es_xy,
            pack,
        ),
        spec(
            "es_echo_slam",
            &rec.invoker_es_replay,
            rec.es_echo_tick,
            LEAD_TICKS,
            rec.es_xy,
            pack,
        ),
        spec(
            "mirana_before",
            &rec.mirana_replay,
            rec.mirana_before_tick,
            LEAD_TICKS,
            rec.mirana_xy,
            pack,
        ),
        spec(
            "mirana_moonlight_shadow",
            &rec.mirana_replay,
            rec.mirana_cast_tick,
            LEAD_TICKS,
            rec.mirana_xy,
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
            capture_out_dir().map(|d| d.join("casts")),
            "cast animation stages",
        )
    })
}

fn unit<'a>(frame: &'a FrameCapture, template: &str) -> &'a UnitSnapshot {
    frame
        .world
        .units
        .iter()
        .find(|u| u.template.as_deref() == Some(template))
        .unwrap_or_else(|| panic!("{template} in {}", frame.meta.id))
}

#[test]
fn enigma_black_hole_plays_cast_animation_through_windup_and_sustained_channel() {
    let map = frames();
    let before = unit(&map["enigma_before"], "npc_dota_hero_enigma");
    let windup = unit(&map["enigma_windup"], "npc_dota_hero_enigma");
    let channel = unit(&map["enigma_channel"], "npc_dota_hero_enigma");
    let is_bh = |u: &UnitSnapshot| {
        u.sequence
            .as_deref()
            .is_some_and(|s| s.contains("black_hole"))
    };
    expect(
        (before.drawn, is_bh(windup), is_bh(channel)),
        Expected::contract(
            "Enigma plays cast4_black_hole_anim during windup and continues it through sustained channel",
            (true, true, true),
        ),
    );
}

#[test]
fn invoker_sun_strike_and_earthshaker_echo_slam_play_their_cast_animations() {
    let map = frames();
    let inv_cast = unit(&map["invoker_sun_strike"], "npc_dota_hero_invoker");
    let es_cast = unit(&map["es_echo_slam"], "npc_dota_hero_earthshaker");
    let inv_ok = inv_cast
        .sequence
        .as_deref()
        .is_some_and(|s| s.contains("sun_strike"));
    let es_ok = es_cast
        .sequence
        .as_deref()
        .is_some_and(|s| s.contains("echo_slam") || s.contains("cast4"));
    // `mirana.vmdl` has no `cast4` clip in build 7029; Moonlight Shadow keeps her mounted pose
    // while spawning the moonlight crescent/cast particles and applying `modifier_mirana_moonlight_shadow`.
    let mirana_frame = &map["mirana_moonlight_shadow"];
    let mirana_cast = unit(mirana_frame, "npc_dota_hero_mirana");
    let mirana_has_buff = mirana_cast
        .buffs
        .iter()
        .any(|b| b.key.as_deref() == Some("modifier_mirana_moonlight_shadow"));
    let mirana_has_fx = mirana_frame
        .effects
        .iter()
        .any(|fx| fx.root.contains("mirana_moonlight"));
    let mirana_ok = mirana_cast.drawn && mirana_has_buff && mirana_has_fx;
    expect(
        (inv_ok, es_ok, mirana_ok),
        Expected::contract(
            "Invoker Sun Strike resolves ACT_DOTA_CAST_SUN_STRIKE, 0s-cast-point Echo Slam plays cast4, and Mirana Moonlight Shadow activates its buff and moonlight particles",
            (true, true, true),
        ),
    );
}

mod chromium {
    use super::*;

    #[test]
    fn cast_and_channel_stages_match_in_browser_webgpu() {
        let native = native_harness();
        let list = specs(native);
        let native_map = frames();
        let out = capture_out_dir();
        let _gpu = super::super::gpu_permit();
        let web = WebHarness::discover().expect("Chromium WebGPU harness");
        let web_frames = web
            .capture_batch(&list)
            .expect("capture cast stages in Chromium WebGPU");
        let mut failures = Vec::new();
        for (spec, wf) in list.iter().zip(&web_frames) {
            let nf = &native_map[&spec.id];
            let cmp = compare_captures(nf, wf, &ParityPolicy::native_vs_web());
            if let Some(out) = &out {
                save_comparison_artifacts(out, &spec.id, nf, wf, &cmp)
                    .expect("save cast parity comparison");
            }
            failures.extend(cmp.failures.iter().map(|why| format!("{}: {why}", spec.id)));
        }
        expect(
            failures,
            Expected::contract(
                "cast and channel frames match between native Vulkan and Chromium WebGPU",
                Vec::<String>::new(),
            ),
        );
    }
}

#[derive(Clone, Copy)]
enum SheetAim {
    Nothing,
    Own,
    Foe,
    Offset([i32; 2]),
}

fn verify_sheet_casts(hero: HeroId, foe: Option<[i32; 2]>, casts: &[(&str, SheetAim, &str, &str)]) {
    use super::bodies::stage::Stage;

    let mut stage = match foe {
        Some(away) => Stage::against(hero, HeroId::AXE, away),
        None => Stage::alone(hero),
    };
    let own = stage.own().id;
    stage.order(Action::Hold);
    if foe.is_some() {
        let foe_id = stage.foe().id;
        stage.select(foe_id);
        stage.order(Action::Hold);
        stage.select(own);
    }
    stage.ticks(10);
    let mut missed = Vec::new();
    for &(ability, aim, sequence_prefix, sound) in casts {
        stage.forget();
        let target = match aim {
            SheetAim::Nothing => Target::None,
            SheetAim::Own => Target::Unit(own),
            SheetAim::Foe => Target::Unit(stage.foe().id),
            SheetAim::Offset(off) => Target::Pos(stage.spot(off)),
        };
        stage.cast(ability, target);
        let film = stage.film_ticks(40);
        stage.expect_aloud(0.05);
        expect(
            (ability, stage.heard(sound) > 0),
            Expected::contract("cast sound is heard", (ability, true)),
        );
        let mut seqs = film.sequences_of(own);
        seqs.extend(film.gestures_of(own));
        seqs.extend(film.overlays_of(own));
        if !seqs.iter().any(|seq| seq.starts_with(sequence_prefix)) {
            missed.push(format!("{ability}: wanted {sequence_prefix}, saw {seqs:?}"));
        }
        stage.ticks(120);
        stage.order(Action::Hold);
        stage.ticks(4);
    }
    expect(
        missed,
        Expected::contract(
            "each cast plays the gesture sequence named on its sheet",
            Vec::<String>::new(),
        ),
    );
}

#[test]
#[ignore = "red: GD-G03-006: Bex stands idle while her spirit shrieks"]
fn bex_holds_her_spirit_open_mouthed_for_the_whole_shriek() {
    use super::bodies::stage::Stage;

    let mut stage = Stage::against(HeroId::BEX, HeroId::AXE, [500, 0]);
    let own = stage.own().id;
    let dest = stage.spot([350, -60]);
    stage.cast("bex_shriek", Target::Pos(dest));
    stage.ticks(24);
    let film = stage.film_ticks(72);
    stage.expect_aloud(0.05);
    expect(
        (
            film.saw("bex_shriek.vpcf"),
            stage.heard("Hero_Bex.Shriek.Cast") > 0,
        ),
        Expected::contract("Shriek effect draws and cast sound is heard", (true, true)),
    );
    let seqs = film.sequences_of(own);
    let holds = seqs.len() == 1 && seqs.contains("shriek_shuffle");
    let impact = stage.heard("Hero_Bex.Shriek.Impact") > 0;
    expect(
        (holds, impact, &seqs),
        Expected::contract(
            "Bex holds shriek_shuffle throughout Shriek and impact sound is heard",
            (true, true, &seqs),
        ),
    );
}

/// Each spell of Sven that has a gesture of its own is seen and heard.
#[test]
fn sven_cries_out_and_raises_his_sword() {
    verify_sheet_casts(
        HeroId::SVEN,
        None,
        &[
            (
                "sven_warcry",
                SheetAim::Nothing,
                "warcry",
                "Hero_Sven.WarCry",
            ),
            (
                "sven_gods_strength",
                SheetAim::Nothing,
                "gods_strength",
                "Hero_Sven.GodsStrength",
            ),
        ],
    );
}

#[test]
fn spectre_casts_with_the_gestures_of_her_sheet() {
    verify_sheet_casts(
        HeroId::SPECTRE,
        Some([900, 0]),
        &[
            (
                "spectre_spectral_dagger",
                SheetAim::Offset([800, 200]),
                "cast_dagger_ani",
                "Hero_Spectre.DaggerCast",
            ),
            (
                "spectre_shadow_step",
                SheetAim::Foe,
                "cast_shadow_step",
                "Hero_Spectre.ShadowStep",
            ),
            (
                "spectre_haunt",
                SheetAim::Nothing,
                "cast_haunt_anim",
                "Hero_Spectre.Haunt",
            ),
        ],
    );
}

#[test]
fn spirit_breaker_casts_with_the_gestures_of_his_sheet() {
    verify_sheet_casts(
        HeroId::SPIRIT_BREAKER,
        Some([600, 0]),
        &[(
            "spirit_breaker_nether_strike",
            SheetAim::Foe,
            "ultimate_anim",
            "Hero_Spirit_Breaker.NetherStrike.Begin",
        )],
    );
}

#[test]
fn storm_spirit_casts_with_the_gestures_of_his_sheet() {
    verify_sheet_casts(
        HeroId::STORM_SPIRIT,
        Some([400, 0]),
        &[
            (
                "storm_spirit_static_remnant",
                SheetAim::Nothing,
                "static_remnant",
                "Hero_StormSpirit.StaticRemnantPlant",
            ),
            (
                "storm_spirit_electric_vortex",
                SheetAim::Foe,
                "vortex_anim",
                "Hero_StormSpirit.ElectricVortexCast",
            ),
            (
                "storm_spirit_ball_lightning",
                SheetAim::Offset([-900, 0]),
                "Roll_pre",
                "Hero_StormSpirit.BallLightning",
            ),
        ],
    );
}

#[test]
fn techies_cast_with_the_gestures_of_their_sheet() {
    verify_sheet_casts(
        HeroId::TECHIES,
        Some([1500, 600]),
        &[
            (
                "techies_reactive_tazer",
                SheetAim::Own,
                "cast_reactive_tazer",
                "Hero_Techies.ReactiveTazer.Cast",
            ),
            (
                "techies_land_mines",
                SheetAim::Offset([-300, 0]),
                "landmines_anim",
                "Hero_Techies.RemoteMine.Plant",
            ),
            (
                "techies_suicide",
                SheetAim::Offset([500, 0]),
                "cast_blast_off",
                "Hero_Techies.BlastOff.Cast",
            ),
        ],
    );
}

#[test]
fn spirit_breaker_stamps_the_ground_as_he_casts_bulldoze_from_rest() {
    verify_sheet_casts(
        HeroId::SPIRIT_BREAKER,
        None,
        &[(
            "spirit_breaker_bulldoze",
            SheetAim::Nothing,
            "cast_bulldoze",
            "Hero_Spirit_Breaker.Bulldoze.Cast",
        )],
    );
}

/// While channelling Psionic Projection she stays crouched in meld_anim rather than standing up.
#[test]
#[ignore = "red: GD-G22-028: she stands up from her crouch while she channels Psionic Projection"]
fn projection_is_channelled_in_the_crouch_of_its_cast() {
    use super::bodies::stage::Stage;

    let mut stage = Stage::against(HeroId::TEMPLAR_ASSASSIN, HeroId::AXE, [700, 0]);
    stage.upgrade(true);
    let own = stage.own().id;
    let spot = stage.foe().pos + Vec2::from_ints(0, 150);
    stage.cast("templar_assassin_psionic_trap", Target::Pos(spot));
    stage.ticks(60);
    stage.forget();
    stage.cast("templar_assassin_trap_teleport", Target::Pos(spot));
    let mut poses = Vec::new();
    for _ in 0..4 {
        stage.ticks(11);
        let pose = stage
            .screen
            .presenter
            .client()
            .cast()
            .sequence(own)
            .unwrap_or("")
            .to_owned();
        poses.push(pose);
    }
    let channel_bar_visible = stage
        .screen
        .presenter
        .client()
        .match_hud()
        .and_then(|hud| hud.ui().panel(hud.hud().channel_bar_panel()).ok())
        .is_some_and(|panel| panel.geometry.visible);
    expect(
        (!stage.heard_events().is_empty(), channel_bar_visible),
        Expected::contract("Psionic Projection is heard and channels", (true, true)),
    );
    expect(
        poses[3].as_str(),
        Expected::contract(
            "Templar Assassin remains crouched in meld_anim while channelling Psionic Projection",
            "meld_anim",
        ),
    );
}
