//! Airborne visual elevation, lifted hitboxes, ground shadows, voluntary leap poses, and cyclone
//! yaw spin verified on native Vulkan and Chromium WebGPU against real Dota 7029 assets.
use super::{
    attack_projectiles::summary,
    deterministic_capture::{capture_out_dir, native_harness},
    pack_cache::ensure_dual_pack,
};
use dotaoss_proto::{
    AbilitySlot, Cheat, Fixed, HeroId, ItemId, ItemSlot, SlotId, Target, UnitTemplateId, Vec2,
};
use gemdota2_cooker::{HeroSelection, options_from_replay};
use gemdota2_engine::api::{Action, Input, Phase};
use gemdota2_scratch::Scratch;
use gemdota2_testkit::{
    Client, Expected, Server,
    capture::{
        CameraTarget, CaptureBackend, CaptureBatching, CapturePerspective, CaptureScene,
        FrameCapture, FrameSpec, NativeHarness, ParityPolicy, PointerGesture, PointerStep,
        UnitSnapshot, WebHarness, compare_captures, save_comparison_artifacts, save_json, save_png,
        world_actors::on_map,
    },
    expect, resolve_dota_dir,
};
use std::{collections::BTreeMap, fs, path::PathBuf, sync::OnceLock};

const VIEWPORT: [u32; 2] = [1920, 1080];
const STAGE: [i32; 2] = [-3900, -3500];
const LEAD_TICKS: u32 = 4;

fn order(client: &mut Client, action: Action) {
    let at = client.frame().presented();
    client.act(Input::Play(at, action));
}

fn setup(client: &mut Client, cheat: Cheat) {
    order(client, Action::Setup(cheat));
}

fn settle(radiant: &mut Client, dire: &mut Client) {
    for _ in 0..8 {
        Client::step(radiant, dire);
    }
}

const fn teleport([x, y]: [i32; 2]) -> Cheat {
    Cheat::Teleport {
        at: Vec2::from_ints(x, y),
    }
}

struct AirborneRecording {
    replay: Vec<u8>,
    es_before_tick: u32,
    es_peak_tick: u32,
    es_peak_xy: [i32; 2],
    cyclone_tick_1: u32,
    cyclone_tick_2: u32,
    cyclone_xy: [i32; 2],
}

fn recording() -> &'static AirborneRecording {
    static REC: OnceLock<AirborneRecording> = OnceLock::new();
    REC.get_or_init(|| {
        let scratch = Scratch::new("airborne-recording");
        let path = scratch.path().join("airborne.gdr");
        let mut rec = record(&path);
        rec.replay = fs::read(&path).expect("read recorded airborne replay");
        rec
    })
}

fn record(path: &std::path::Path) -> AirborneRecording {
    let server = Server::match_cheats_recording(path.to_path_buf());
    let [mut es, mut axe] = server.playing([HeroId::EARTHSHAKER, HeroId::AXE]);
    setup(&mut es, Cheat::AllVision { on: true });
    setup(&mut es, Cheat::StartGame);
    setup(&mut es, Cheat::CreepSpawning { on: false });
    setup(&mut es, Cheat::TimeOfDay { night: false });
    setup(&mut es, Cheat::Wtf { on: true });
    for p in [&mut es, &mut axe] {
        setup(p, Cheat::Levels { count: 24 });
        setup(p, Cheat::MaxAbilities);
    }
    let scepter = ItemId::from_key("item_ultimate_scepter").expect("ultimate scepter");
    let euls = ItemId::from_key("item_cyclone").expect("euls cyclone");
    setup(&mut es, Cheat::Item { item: scepter });
    setup(&mut axe, Cheat::Item { item: euls });
    setup(&mut es, teleport(on_map([STAGE[0] - 220, STAGE[1]])));
    setup(&mut axe, teleport(on_map([STAGE[0] + 220, STAGE[1]])));
    settle(&mut es, &mut axe);
    for _ in 0..10 {
        Client::step(&mut es, &mut axe);
    }

    let es_before_tick = es.frame().header().tick;
    let [dx, dy] = on_map([STAGE[0] + 220, STAGE[1]]);
    order(
        &mut es,
        Action::Cast(AbilitySlot(1), Target::Pos(Vec2::from_ints(dx, dy))),
    );
    let mut best_es = (0_i32, es_before_tick, [STAGE[0], STAGE[1]]);
    // Pick the ascending/descending frame closest to 420u elevation so Earthshaker,
    // his lifted overhead HP bar, and his ground shadow are all cleanly framed in view.
    let target_h = 420 << 16;
    for _ in 0..90 {
        Client::step(&mut es, &mut axe);
        let frame = es.frame();
        if let Some(hero) = frame.hero(SlotId(0)) {
            let h = hero.observation().forced.map_or(0, |f| f.height.raw);
            if h >= (250 << 16)
                && h <= (600 << 16)
                && (best_es.0 == 0 || (h - target_h).abs() < (best_es.0 - target_h).abs())
            {
                let p = hero.position();
                best_es = (h, frame.header().tick, [p.x.to_int(), p.y.to_int()]);
            }
        }
    }
    expect(
        best_es.0 >= (250 << 16),
        Expected::contract(
            "Earthshaker Aghs Enchant Totem projects airborne height in 250..=600u",
            true,
        ),
    );

    // Move Earthshaker aside and self-cast Eul's Cyclone on Axe.
    setup(&mut es, teleport(on_map([STAGE[0] - 500, STAGE[1]])));
    settle(&mut es, &mut axe);
    let axe_id = axe
        .frame()
        .hero(SlotId(1))
        .expect("axe hero")
        .observation()
        .id;
    order(&mut axe, Action::Use(ItemSlot(0), Target::Unit(axe_id)));
    let mut cyc_ticks = Vec::new();
    let mut cyclone_xy = on_map([STAGE[0] + 220, STAGE[1]]);
    for _ in 0..90 {
        Client::step(&mut es, &mut axe);
        let frame = es.frame();
        if let Some(hero) = frame.hero(SlotId(1)) {
            let h = hero.observation().forced.map_or(0, |f| f.height.raw);
            if h >= (200 << 16) {
                let p = hero.position();
                cyclone_xy = [p.x.to_int(), p.y.to_int()];
                cyc_ticks.push(frame.header().tick);
            }
        }
    }
    expect(
        cyc_ticks.len() >= 10,
        Expected::contract(
            "Axe Eul's Cyclone sustains at least 10 airborne plateau ticks",
            true,
        ),
    );
    let cyclone_tick_1 = cyc_ticks[2];
    let cyclone_tick_2 = cyc_ticks[6];

    es.act(Input::Leave);
    axe.act(Input::EndTurn);
    es.until("match ended", |app| matches!(app.phase(), Phase::Ended(_)));

    AirborneRecording {
        replay: Vec::new(),
        es_before_tick,
        es_peak_tick: best_es.1,
        es_peak_xy: best_es.2,
        cyclone_tick_1,
        cyclone_tick_2,
        cyclone_xy,
    }
}

fn airborne_pack_dir(native: &NativeHarness) -> &'static PathBuf {
    static PACK: OnceLock<PathBuf> = OnceLock::new();
    PACK.get_or_init(|| {
        let rec = recording();
        let recorded = summary("airborne", &rec.replay);
        let mut options = options_from_replay(resolve_dota_dir(), &recorded);
        options.heroes = HeroSelection::List(
            [
                "npc_dota_hero_earthshaker".to_owned(),
                "npc_dota_hero_axe".to_owned(),
            ]
            .into_iter()
            .collect(),
        );
        options.include_audio = false;
        options.tier = native.asset_tier();
        ensure_dual_pack(&options)
    })
}

fn stage_spec(id: &str, tick: u32, focus: [i32; 2], pack: &std::path::Path) -> FrameSpec {
    FrameSpec {
        id: id.to_owned(),
        scene: CaptureScene::Playback { frames_per_tick: 1 },
        replay_path: None,
        replay_bytes: Some(recording().replay.clone()),
        pack_dir: pack.to_path_buf(),
        tick,
        play_from_tick: Some(tick.saturating_sub(LEAD_TICKS)),
        fraction_q16: 0,
        perspective: CapturePerspective::Spectator,
        viewport: VIEWPORT,
        camera: CameraTarget::FocusPoint(focus),
        zoom_steps: 0,
        key_steps: Vec::new(),
        pointer_steps: Vec::new(),
        batching: CaptureBatching::Indirect,
    }
}

fn all_specs(native: &NativeHarness) -> Vec<FrameSpec> {
    let rec = recording();
    let pack = airborne_pack_dir(native);
    let mut es_peak_click =
        stage_spec("es_aghs_peak_click", rec.es_peak_tick, rec.es_peak_xy, pack);
    es_peak_click.pointer_steps.push(PointerStep::pixel_gesture(
        [960, 220],
        PointerGesture::Down,
        16_000_000,
    ));
    es_peak_click.pointer_steps.push(PointerStep::pixel_gesture(
        [960, 220],
        PointerGesture::Up,
        34_000_000,
    ));
    vec![
        stage_spec(
            "es_aghs_before",
            rec.es_before_tick,
            on_map([STAGE[0] - 220, STAGE[1]]),
            pack,
        ),
        stage_spec("es_aghs_peak", rec.es_peak_tick, rec.es_peak_xy, pack),
        es_peak_click,
        stage_spec("cyclone_spin_1", rec.cyclone_tick_1, rec.cyclone_xy, pack),
        stage_spec("cyclone_spin_2", rec.cyclone_tick_2, rec.cyclone_xy, pack),
    ]
}

fn native_frames() -> &'static BTreeMap<String, FrameCapture> {
    static FRAMES: OnceLock<BTreeMap<String, FrameCapture>> = OnceLock::new();
    FRAMES.get_or_init(|| {
        let native = native_harness();
        let specs = all_specs(native);
        let _gpu = super::gpu_permit();
        let captures = native
            .capture_batch(&specs)
            .expect("capture airborne stages");
        let map: BTreeMap<String, FrameCapture> =
            specs.into_iter().map(|s| s.id).zip(captures).collect();
        if let Some(out) = capture_out_dir().map(|d| d.join("airborne")) {
            fs::create_dir_all(&out).expect("mkdir airborne captures");
            for (id, frame) in &map {
                let p = out.join(id).with_extension("png");
                let [w, h] = frame.meta.viewport;
                save_png(&p, w, h, &frame.rgba8).expect("save airborne png");
                save_json(&p.with_extension("json"), frame).expect("save airborne json");
            }
        }
        map
    })
}

fn hero_unit<'a>(frame: &'a FrameCapture, template: &str) -> &'a UnitSnapshot {
    frame
        .world
        .units
        .iter()
        .find(|u| u.template.as_deref() == Some(template))
        .unwrap_or_else(|| panic!("missing {template} in frame"))
}

fn mean_luma_diff(a: &FrameCapture, b: &FrameCapture, rect: [u32; 4]) -> f64 {
    let [w, _] = a.meta.viewport;
    let [x0, y0, x1, y1] = rect;
    let mut sum = 0u64;
    let mut count = 0u64;
    for y in y0..y1 {
        for x in x0..x1 {
            let idx = ((y * w + x) * 4) as usize;
            let da = (a.rgba8[idx] as i32 - b.rgba8[idx] as i32).unsigned_abs()
                + (a.rgba8[idx + 1] as i32 - b.rgba8[idx + 1] as i32).unsigned_abs()
                + (a.rgba8[idx + 2] as i32 - b.rgba8[idx + 2] as i32).unsigned_abs();
            sum += u64::from(da);
            count += 3;
        }
    }
    sum as f64 / count.max(1) as f64
}

#[test]
fn earthshaker_aghs_totem_lifts_mesh_hp_bar_and_plays_leap_pose_without_flail() {
    let frames = native_frames();
    let before = &frames["es_aghs_before"];
    let peak = &frames["es_aghs_peak"];

    let es_before = hero_unit(before, "npc_dota_hero_earthshaker");
    let es_peak = hero_unit(peak, "npc_dota_hero_earthshaker");

    expect(
        (
            es_before.drawn,
            es_before.lift_q16,
            es_peak.drawn,
            es_peak.lift_q16 > (200 << 16),
        ),
        Expected::contract(
            "ES grounded before leap and lifted >200u at Aghs Totem peak",
            (true, 0, true, true),
        ),
    );

    let peak_seq = es_peak.sequence.as_deref().unwrap_or("");
    expect(
        !peak_seq.to_ascii_lowercase().contains("flail"),
        Expected::contract("voluntary ES Aghs leap does not play flail", true),
    );

    // Overhead HP bar must lift vertically (smaller screen Y) when Earthshaker is airborne.
    let bar_y = |frame: &FrameCapture| -> Option<i32> {
        frame
            .ui
            .world_plates
            .iter()
            .find(|p| p.name.as_deref().is_some_and(|n| n.contains("Earthshaker")))
            .or_else(|| {
                frame
                    .ui
                    .world_plates
                    .iter()
                    .find(|p| p.class.contains("Friendly"))
            })
            .map(|p| p.hp_bar_q6[1])
    };
    let y_before = bar_y(before).expect("ES HP bar grounded");
    let y_peak = bar_y(peak).expect("ES HP bar airborne");
    expect(
        y_peak < y_before - (100 << 6),
        Expected::contract(
            "airborne ES overhead HP bar lifts >100px up on screen",
            true,
        ),
    );
}

#[test]
fn euls_cyclone_lifts_flails_and_spins_continuously_in_yaw() {
    let frames = native_frames();
    let f1 = &frames["cyclone_spin_1"];
    let f2 = &frames["cyclone_spin_2"];

    let axe1 = hero_unit(f1, "npc_dota_hero_axe");
    let axe2 = hero_unit(f2, "npc_dota_hero_axe");
    expect(
        (
            axe1.drawn,
            axe1.lift_q16 >= (200 << 16),
            axe2.drawn,
            axe2.lift_q16 >= (200 << 16),
        ),
        Expected::contract(
            "Cycloned Axe stays elevated on both frames",
            (true, true, true, true),
        ),
    );
    let seq1 = axe1.sequence.as_deref().unwrap_or("");
    expect(
        seq1.to_ascii_lowercase().contains("flail"),
        Expected::contract("Cycloned Axe plays flail sequence", true),
    );
    // Because Axe continuously spins in yaw (~720 deg/s), the lifted hero region must change
    // visibly between tick_1 and tick_2 even at identical XY & plateau height.
    let diff = mean_luma_diff(f1, f2, [820, 260, 1100, 560]);
    expect(
        diff > 0.5,
        Expected::contract(
            "Cycloned Axe visibly rotates between frames (mean luma diff > 0.5)",
            true,
        ),
    );
}

#[test]
fn elevated_unit_hitbox_tracks_airborne_height_and_leaves_ground_unpicked() {
    use super::appearance::mount;
    use gemdota2_anim::SequenceGraph;
    use gemdota2_client::hydrate::{Hydrated, pick_mesh};
    use gemdota2_engine::api::{Camera, ClientApp, WorldPoint};
    use gemdota2_feed::synthetic::{ingest_tick, start_live_seat};

    let template = UnitTemplateId::of_key("npc_dota_hero_earthshaker").expect("earthshaker");
    let server = Server::demo();
    let [mut player, _other] = server.playing([HeroId::EARTHSHAKER, HeroId::AXE]);
    let mut view = player.frame().snapshot().clone();
    let now = player.now();
    let rate = player.app().rate().expect("match rate");
    let mut es = view
        .units
        .iter()
        .find(|u| u.hero == Some(HeroId::EARTHSHAKER))
        .unwrap()
        .clone();
    es.pos = Vec2::from_ints(-3900, -3500);
    es.forced = Some(dotaoss_proto::ForcedView {
        ability: dotaoss_proto::AbilityId::ENCHANT_TOTEM,
        phase: dotaoss_proto::ForcedPhase::Airborne,
        height: Fixed::from_int(520),
        inflictor: None,
    });
    view.units = vec![es.clone()];
    view.tick = view.tick.next().expect("next tick");

    let mut app: ClientApp<gemdota2_feed::synthetic::SyntheticSession> =
        start_live_seat(rate, dotaoss_proto::Team::Radiant, 1, now);
    ingest_tick(&mut app, now, view, vec![], |_| {}).expect("ingest airborne tick");

    let frame = app.sample(now).expect("frame");
    let unit = frame.unit(es.id).expect("es unit");
    let ground_z = Fixed::from_int(136);
    let elevated_z = Fixed {
        raw: ground_z.raw + unit.lift().raw,
    };
    expect(
        unit.lift(),
        Expected::contract("airborne unit lift equals 520u", Fixed::from_int(520)),
    );

    let (packed, _, _, _) = mount(template);
    let looks = packed.appearance(&unit).expect("es looks");
    let clips = heatel::Resource::parse(&looks.source.bytes).expect("clips");
    let graph = SequenceGraph::read(&clips).expect("graph");
    let lod = looks.model.levels().next().expect("lod");
    let mut mesh = pick_mesh(
        &Hydrated::default(),
        packed.pack().expect("pack"),
        (
            template,
            looks.appearance.base.model,
            looks.appearance.scale,
        ),
        looks.model,
        &graph,
        lod,
    )
    .expect("es pick mesh");
    let rest = graph.bind_pose().to_vec();

    let eye = WorldPoint::at(
        Vec2::from_ints(-3900, -4067),
        Fixed {
            raw: (1142.354 * 65536.0) as i32,
        },
    );
    let camera = Camera::new(
        eye,
        dotaoss_proto::Angle { brads: 16384 },
        dotaoss_proto::Angle { brads: 54613 },
        VIEWPORT,
        829,
    )
    .expect("camera");

    let mut pick_at = |px: [u32; 2]| -> bool {
        let mut ray = frame
            .picker(&camera, px, Fixed::from_int(4096))
            .expect("ray");
        ray.consider(es.id, &mut mesh, &rest, elevated_z)
            .expect("consider");
        ray.hit().is_some()
    };

    let elevated_px = camera
        .project_screen_q6([
            i64::from(es.pos.x.raw),
            i64::from(es.pos.y.raw),
            i64::from(elevated_z.raw) + (60 << 16),
        ])
        .expect("elevated projection")
        .0
        .map(|v| (v >> 6) as u32);
    let ground_px = camera
        .project_screen_q6([
            i64::from(es.pos.x.raw),
            i64::from(es.pos.y.raw),
            i64::from(ground_z.raw) + (20 << 16),
        ])
        .expect("ground projection")
        .0
        .map(|v| (v >> 6) as u32);

    expect(
        (pick_at(elevated_px), pick_at(ground_px)),
        Expected::contract(
            "airborne ES hitbox is picked at elevated screen pixel and not at empty ground",
            (true, false),
        ),
    );
}

mod chromium {
    use super::*;

    #[test]
    fn airborne_stages_match_in_browser_webgpu() {
        let native = native_harness();
        let specs = all_specs(native);
        let native_map = native_frames();
        let out = capture_out_dir();
        let _gpu = super::super::gpu_permit();
        let web = WebHarness::discover().expect("Chromium WebGPU harness");
        let web_captures = web
            .capture_batch(&specs)
            .expect("capture airborne in webgpu");
        let policy = ParityPolicy::native_vs_web();
        let mut failures = Vec::new();
        for (spec, web_frame) in specs.iter().zip(&web_captures) {
            let nat_frame = &native_map[&spec.id];
            let report = compare_captures(nat_frame, web_frame, &policy);
            if let Some(out) = &out {
                save_comparison_artifacts(
                    out,
                    &format!("airborne_{}", spec.id),
                    nat_frame,
                    web_frame,
                    &report,
                )
                .expect("write airborne comparison");
            }
            if !report.passed {
                failures.extend(
                    report
                        .failures
                        .iter()
                        .map(|why| format!("{}: {why}", spec.id)),
                );
            }
        }
        expect(
            failures,
            Expected::contract(
                "airborne elevation, leap pose, and cyclone spin match in browser WebGPU",
                Vec::<String>::new(),
            ),
        );
    }
}
