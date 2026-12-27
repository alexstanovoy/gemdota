//! Cast, channeling, and fast/0s-cast-point ability animations verified on native Vulkan and
//! Chromium WebGPU against real Dota 7029 models (Enigma Black Hole windup + sustained channel,
//! Invoker Sun Strike `ACT_INVALID` named fallback, Earthshaker 0s-cast-point Echo Slam).
use super::{
    attack_projectiles::summary,
    deterministic_capture::{capture_out_dir, native_harness},
    pack_cache::ensure_dual_pack,
};
use dotaoss_proto::{AbilityId, AbilitySlot, Cheat, HeroId, SlotId, Target, Vec2};
use gemdota2_cooker::{HeroSelection, options_from_replay};
use gemdota2_engine::api::{Action, Input, Phase};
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
        let captured = native
            .capture_batch(&list)
            .expect("capture cast animation stages");
        let map: BTreeMap<String, FrameCapture> =
            list.into_iter().map(|s| s.id).zip(captured).collect();
        if let Some(out) = capture_out_dir().map(|d| d.join("casts")) {
            fs::create_dir_all(&out).expect("mkdir casts capture out");
            for (id, frame) in &map {
                let path = out.join(id).with_extension("png");
                let [w, h] = frame.meta.viewport;
                save_png(&path, w, h, &frame.rgba8).expect("save cast png");
                save_json(&path.with_extension("json"), frame).expect("save cast json");
            }
        }
        map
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
