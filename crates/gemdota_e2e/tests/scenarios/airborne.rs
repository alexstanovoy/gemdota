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
use gemdota_cooker::{HeroSelection, options_from_replay};
use gemdota_engine::api::{Action, Input, Phase};
use gemdota_scratch::Scratch;
use gemdota_testkit::{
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

use gemdota_testkit::stage::{order, settle, setup, teleport};

struct AirborneRecording {
    replay: Vec<u8>,
    es_before_tick: u32,
    es_peak_tick: u32,
    es_peak_xy: [i32; 2],
    cyclone_tick_1: u32,
    cyclone_tick_2: u32,
    cyclone_xy: [i32; 2],
    leaps_replay: Vec<u8>,
    mirana_leap_tick: u32,
    mirana_leap_xy: [i32; 2],
    slark_pounce_tick: u32,
    slark_pounce_xy: [i32; 2],
    perch_lift_replay: Vec<u8>,
    mk_perch_tick: u32,
    mk_perch_xy: [i32; 2],
    lina_ramp_tick: u32,
    lina_full_tick: u32,
    lina_xy: [i32; 2],
    missile_replay: Vec<u8>,
    missile_airborne_tick: u32,
    missile_xy: [i32; 2],
}

fn recording() -> &'static AirborneRecording {
    static REC: OnceLock<AirborneRecording> = OnceLock::new();
    REC.get_or_init(|| {
        let scratch = Scratch::new("airborne-recording");
        let path = scratch.path().join("airborne.gdr");
        let leaps_path = scratch.path().join("leaps.gdr");
        let perch_lift_path = scratch.path().join("perch_lift.gdr");
        let missile_path = scratch.path().join("missile.gdr");
        let mut rec = record(&path, &leaps_path, &perch_lift_path, &missile_path);
        rec.replay = fs::read(&path).expect("read recorded airborne replay");
        rec.leaps_replay = fs::read(&leaps_path).expect("read recorded leaps replay");
        rec.perch_lift_replay =
            fs::read(&perch_lift_path).expect("read recorded perch_lift replay");
        rec.missile_replay = fs::read(&missile_path).expect("read recorded missile replay");
        rec
    })
}

fn slot_of(client: &mut Client, seat: SlotId, key: &str) -> AbilitySlot {
    let ab =
        dotaoss_proto::AbilityId::from_key(key).unwrap_or_else(|| panic!("unknown ability {key}"));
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

fn record(
    path: &std::path::Path,
    leaps_path: &std::path::Path,
    perch_lift_path: &std::path::Path,
    missile_path: &std::path::Path,
) -> AirborneRecording {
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
        Action::Cast(AbilitySlot::of::<1>(), Target::Pos(Vec2::from_ints(dx, dy))),
    );
    let mut best_es = (0_i32, es_before_tick, [STAGE[0], STAGE[1]]);
    // Pick the ascending/descending frame closest to 420u elevation so Earthshaker,
    // his lifted overhead HP bar, and his ground shadow are all cleanly framed in view.
    let target_h = 420 << 16;
    for _ in 0..90 {
        Client::step(&mut es, &mut axe);
        let frame = es.frame();
        if let Some(hero) = frame.hero(SlotId::of::<0>()) {
            let h = hero.observation().forced.map_or(0, |f| f.height.raw);
            if ((250 << 16)..=(600 << 16)).contains(&h)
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
        .hero(SlotId::of::<1>())
        .expect("axe hero")
        .observation()
        .id;
    order(
        &mut axe,
        Action::Use(ItemSlot::of::<0>(), Target::Unit(axe_id)),
    );
    let mut cyc_ticks = Vec::new();
    let mut cyclone_xy = on_map([STAGE[0] + 220, STAGE[1]]);
    for _ in 0..90 {
        Client::step(&mut es, &mut axe);
        let frame = es.frame();
        if let Some(hero) = frame.hero(SlotId::of::<1>()) {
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

    // 2. Paired live Dota 7029 leaps: Mirana Leap + Slark Pounce
    let (mirana_leap_tick, mirana_leap_xy, slark_pounce_tick, slark_pounce_xy) = {
        let server = Server::match_cheats_recording(leaps_path.to_path_buf());
        let [mut mirana, mut slark] = server.playing([HeroId::MIRANA, HeroId::SLARK]);
        setup(&mut mirana, Cheat::AllVision { on: true });
        setup(&mut mirana, Cheat::StartGame);
        setup(&mut mirana, Cheat::CreepSpawning { on: false });
        setup(&mut mirana, Cheat::TimeOfDay { night: false });
        setup(&mut mirana, Cheat::Wtf { on: true });
        for p in [&mut mirana, &mut slark] {
            setup(p, Cheat::Levels { count: 24 });
            setup(p, Cheat::MaxAbilities);
        }
        setup(
            &mut mirana,
            teleport(on_map([STAGE[0] - 240, STAGE[1] + 240])),
        );
        setup(
            &mut slark,
            teleport(on_map([STAGE[0] + 600, STAGE[1] + 600])),
        );
        settle(&mut mirana, &mut slark);
        order(&mut mirana, Action::Hold);
        order(&mut slark, Action::Hold);
        settle(&mut mirana, &mut slark);

        let leap_slot = slot_of(&mut mirana, SlotId::of::<0>(), "mirana_leap");
        order(&mut mirana, Action::Cast(leap_slot, Target::None));
        let mut best_mirana = (0_i32, 0_u32, on_map(STAGE));
        for _ in 0..40 {
            Client::step(&mut mirana, &mut slark);
            let f = mirana.frame();
            if let Some(h) = f.hero(SlotId::of::<0>()) {
                let z = h.lift().raw;
                if z > best_mirana.0 {
                    let p = h.position();
                    best_mirana = (z, f.header().tick, [p.x.to_int(), p.y.to_int()]);
                }
            }
        }
        expect(
            best_mirana.0 >= (50 << 16),
            Expected::contract("Mirana Leap reaches airborne height >= 50u", true),
        );

        // Move Mirana well aside so Slark completes an unlatched Pounce arc.
        setup(
            &mut mirana,
            teleport(on_map([STAGE[0] + 600, STAGE[1] + 600])),
        );
        setup(
            &mut slark,
            teleport(on_map([STAGE[0] - 240, STAGE[1] - 240])),
        );
        order(&mut mirana, Action::Hold);
        order(&mut slark, Action::Hold);
        settle(&mut mirana, &mut slark);

        let pounce_slot = slot_of(&mut slark, SlotId::of::<1>(), "slark_pounce");
        order(&mut slark, Action::Cast(pounce_slot, Target::None));
        let mut best_slark = (0_i32, 0_u32, on_map(STAGE));
        for _ in 0..40 {
            Client::step(&mut mirana, &mut slark);
            let f = slark.frame();
            if let Some(h) = f.hero(SlotId::of::<1>()) {
                let z = h
                    .observation()
                    .forced
                    .map_or_else(|| h.lift().raw, |v| v.height.raw);
                if z > best_slark.0 {
                    let p = h.position();
                    best_slark = (z, f.header().tick, [p.x.to_int(), p.y.to_int()]);
                }
            }
        }
        expect(
            best_slark.0 >= (50 << 16),
            Expected::contract("Slark Pounce reaches airborne height >= 50u", true),
        );

        mirana.act(Input::Leave);
        slark.act(Input::EndTurn);
        mirana.until("leaps match ended", |app| {
            matches!(app.phase(), Phase::Ended(_))
        });
        (best_mirana.1, best_mirana.2, best_slark.1, best_slark.2)
    };

    // 3. Monkey King Tree Dance perch + Lina Flame Cloak smooth ~0.3s lift ramp
    let (mk_perch_tick, mk_perch_xy, lina_ramp_tick, lina_full_tick, lina_xy) = {
        let server = Server::match_cheats_recording(perch_lift_path.to_path_buf());
        let [mut mk, mut lina] = server.playing([HeroId::MONKEY_KING, HeroId::LINA]);
        setup(&mut mk, Cheat::AllVision { on: true });
        setup(&mut mk, Cheat::StartGame);
        setup(&mut mk, Cheat::CreepSpawning { on: false });
        setup(&mut mk, Cheat::TimeOfDay { night: false });
        setup(&mut mk, Cheat::Wtf { on: true });
        for p in [&mut mk, &mut lina] {
            setup(p, Cheat::Levels { count: 24 });
            setup(p, Cheat::MaxAbilities);
        }
        setup(&mut lina, Cheat::Item { item: scepter });
        let branch = ItemId::from_key("item_branches").expect("iron branch");
        setup(&mut mk, Cheat::Item { item: branch });

        let base = on_map(STAGE);
        let mk_pos = [base[0] - 240, base[1]];
        let tree_spot = [base[0] - 60, base[1]];
        let lina_pos = [base[0] + 240, base[1]];
        setup(&mut mk, teleport(mk_pos));
        setup(&mut lina, teleport(lina_pos));
        settle(&mut mk, &mut lina);
        order(&mut mk, Action::Hold);
        order(&mut lina, Action::Hold);
        settle(&mut mk, &mut lina);

        // Plant a Happy Little Tree at `tree_spot` and Tree Dance onto it.
        order(
            &mut mk,
            Action::Use(
                ItemSlot::of::<0>(),
                Target::Pos(Vec2::from_ints(tree_spot[0], tree_spot[1])),
            ),
        );
        for _ in 0..8 {
            Client::step(&mut mk, &mut lina);
        }
        let td_slot = slot_of(&mut mk, SlotId::of::<0>(), "monkey_king_tree_dance");
        order(
            &mut mk,
            Action::Cast(
                td_slot,
                Target::Pos(Vec2::from_ints(tree_spot[0], tree_spot[1])),
            ),
        );
        let perch_eff = dotaoss_proto::EffectId::from_key("modifier_monkey_king_bounce_perch")
            .expect("mk perch");
        let mut mk_perch_tick = None;
        let mut mk_perch_xy = tree_spot;
        for _ in 0..80 {
            Client::step(&mut mk, &mut lina);
            let f = mk.frame();
            if let Some(h) = f.hero(SlotId::of::<0>())
                && h.observation().effects.iter().any(|e| e.id == perch_eff)
            {
                for _ in 0..18 {
                    Client::step(&mut mk, &mut lina);
                }
                let f2 = mk.frame();
                let h2 = f2.hero(SlotId::of::<0>()).expect("mk perched");
                let p = h2.position();
                mk_perch_xy = [p.x.to_int(), p.y.to_int()];
                mk_perch_tick = Some(f2.header().tick);
                break;
            }
        }
        let mk_perch_tick = mk_perch_tick.expect("Monkey King perched on tree");

        // Lina activates Flame Cloak (100u lift at 350 u/s -> ~0.286s ramp = ~9 ticks).
        let cloak_slot = slot_of(&mut lina, SlotId::of::<1>(), "lina_flame_cloak");
        order(&mut lina, Action::Cast(cloak_slot, Target::None));
        let cloak_eff =
            dotaoss_proto::EffectId::from_key("modifier_lina_flame_cloak").expect("flame cloak");
        let mut lina_ramp_tick = None;
        let mut lina_full_tick = None;
        for _ in 0..60 {
            Client::step(&mut mk, &mut lina);
            let f = lina.frame();
            if let Some(h) = f.hero(SlotId::of::<1>())
                && h.observation().effects.iter().any(|e| e.id == cloak_eff)
            {
                // Tick 3 into Flame Cloak (~100ms) is mid-ramp; tick 16 (~533ms) is full 100u.
                for _ in 0..3 {
                    Client::step(&mut mk, &mut lina);
                }
                lina_ramp_tick = Some(lina.frame().header().tick);
                for _ in 0..13 {
                    Client::step(&mut mk, &mut lina);
                }
                lina_full_tick = Some(lina.frame().header().tick);
                break;
            }
        }
        let lina_ramp_tick = lina_ramp_tick.expect("Lina Flame Cloak mid-ramp tick");
        let lina_full_tick = lina_full_tick.expect("Lina Flame Cloak full-lift tick");

        mk.act(Input::Leave);
        lina.act(Input::EndTurn);
        mk.until("perch_lift match ended", |app| {
            matches!(app.phase(), Phase::Ended(_))
        });
        (
            mk_perch_tick,
            mk_perch_xy,
            lina_ramp_tick,
            lina_full_tick,
            lina_pos,
        )
    };

    // 4. Homing missile curving upward toward an airborne target (Venge Magic Missile vs Aghs-leaping ES)
    let (missile_airborne_tick, missile_xy) = {
        let server = Server::match_cheats_recording(missile_path.to_path_buf());
        let [mut vs, mut es] = server.playing([HeroId::VENGEFUL_SPIRIT, HeroId::EARTHSHAKER]);
        setup(&mut vs, Cheat::AllVision { on: true });
        setup(&mut vs, Cheat::StartGame);
        setup(&mut vs, Cheat::CreepSpawning { on: false });
        setup(&mut vs, Cheat::TimeOfDay { night: false });
        setup(&mut vs, Cheat::Wtf { on: true });
        for p in [&mut vs, &mut es] {
            setup(p, Cheat::Levels { count: 24 });
            setup(p, Cheat::MaxAbilities);
        }
        setup(&mut es, Cheat::Item { item: scepter });
        let base = on_map(STAGE);
        setup(&mut vs, teleport([base[0] - 280, base[1]]));
        setup(&mut es, teleport([base[0] + 140, base[1]]));
        settle(&mut vs, &mut es);
        order(&mut vs, Action::Hold);
        order(&mut es, Action::Hold);
        settle(&mut vs, &mut es);

        let es_id = vs
            .frame()
            .hero(SlotId::of::<1>())
            .expect("es")
            .observation()
            .id;
        let mm_slot = slot_of(&mut vs, SlotId::of::<0>(), "vengefulspirit_magic_missile");
        let totem_slot = slot_of(&mut es, SlotId::of::<1>(), "earthshaker_enchant_totem");
        let leap_dest = [base[0] + 640, base[1] + 240];
        // Start Venge's 0.3s Magic Missile cast point first, then launch ES's zero-cast-point
        // Scepter Enchant Totem leap 6 ticks later so the missile launches right as ES rockets
        // skyward and climbs while ES ascends to peak height!
        order(&mut vs, Action::Cast(mm_slot, Target::Unit(es_id)));
        for _ in 0..6 {
            Client::step(&mut vs, &mut es);
        }
        order(
            &mut es,
            Action::Cast(
                totem_slot,
                Target::Pos(Vec2::from_ints(leap_dest[0], leap_dest[1])),
            ),
        );
        let mut best_mid: Option<(i32, u32)> = None;
        for _ in 0..55 {
            Client::step(&mut vs, &mut es);
            let f = vs.frame();
            let es_z = f
                .hero(SlotId::of::<1>())
                .and_then(|h| h.observation().forced)
                .map_or(0, |v| v.height.raw);
            let has_missile = !f.snapshot().projectiles.is_empty();
            if es_z >= (200 << 16) && has_missile && best_mid.is_none_or(|(z, _)| es_z >= z) {
                best_mid = Some((es_z, f.header().tick));
            }
            if !has_missile && best_mid.is_some() {
                break;
            }
        }
        let (_, mid_tick) =
            best_mid.expect("Venge Magic Missile flying toward Aghs-leaping Earthshaker");
        for _ in 0..8 {
            Client::step(&mut vs, &mut es);
        }
        vs.act(Input::Leave);
        es.act(Input::EndTurn);
        vs.until("missile match ended", |app| {
            matches!(app.phase(), Phase::Ended(_))
        });
        (mid_tick, [base[0] + 60, base[1] + 80])
    };

    AirborneRecording {
        replay: Vec::new(),
        es_before_tick,
        es_peak_tick: best_es.1,
        es_peak_xy: best_es.2,
        cyclone_tick_1,
        cyclone_tick_2,
        cyclone_xy,
        leaps_replay: Vec::new(),
        mirana_leap_tick,
        mirana_leap_xy,
        slark_pounce_tick,
        slark_pounce_xy,
        perch_lift_replay: Vec::new(),
        mk_perch_tick,
        mk_perch_xy,
        lina_ramp_tick,
        lina_full_tick,
        lina_xy,
        missile_replay: Vec::new(),
        missile_airborne_tick,
        missile_xy,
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
                "npc_dota_hero_mirana".to_owned(),
                "npc_dota_hero_slark".to_owned(),
                "npc_dota_hero_monkey_king".to_owned(),
                "npc_dota_hero_lina".to_owned(),
                "npc_dota_hero_vengefulspirit".to_owned(),
            ]
            .into_iter()
            .collect(),
        );
        options.include_audio = false;
        options.tier = native.asset_tier();
        ensure_dual_pack(&options)
    })
}

fn stage_spec_of(
    id: &str,
    replay: &[u8],
    tick: u32,
    lead: u32,
    focus: [i32; 2],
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
        camera: CameraTarget::FocusPoint(focus),
        zoom_steps: 0,
        key_steps: Vec::new(),
        pointer_steps: Vec::new(),
        batching: CaptureBatching::Indirect,
    }
}

fn stage_spec(id: &str, tick: u32, focus: [i32; 2], pack: &std::path::Path) -> FrameSpec {
    stage_spec_of(id, &recording().replay, tick, LEAD_TICKS, focus, pack)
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
        stage_spec_of(
            "mirana_leap_midair",
            &rec.leaps_replay,
            rec.mirana_leap_tick,
            10,
            rec.mirana_leap_xy,
            pack,
        ),
        stage_spec_of(
            "slark_pounce_midair",
            &rec.leaps_replay,
            rec.slark_pounce_tick,
            10,
            rec.slark_pounce_xy,
            pack,
        ),
        stage_spec_of(
            "mk_tree_dance_perch",
            &rec.perch_lift_replay,
            rec.mk_perch_tick,
            24,
            rec.mk_perch_xy,
            pack,
        ),
        stage_spec_of(
            "lina_flame_cloak_ramp",
            &rec.perch_lift_replay,
            rec.lina_ramp_tick,
            12,
            rec.lina_xy,
            pack,
        ),
        stage_spec_of(
            "lina_flame_cloak_full",
            &rec.perch_lift_replay,
            rec.lina_full_tick,
            24,
            rec.lina_xy,
            pack,
        ),
        stage_spec_of(
            "homing_missile_airborne",
            &rec.missile_replay,
            rec.missile_airborne_tick,
            16,
            rec.missile_xy,
            pack,
        ),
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
fn euls_cyclone_lifts_flails_hides_overhead_plate_and_spins_continuously_in_yaw() {
    let frames = native_frames();
    let f1 = &frames["cyclone_spin_1"];
    let f2 = &frames["cyclone_spin_2"];

    let axe1 = hero_unit(f1, "npc_dota_hero_axe");
    let axe2 = hero_unit(f2, "npc_dota_hero_axe");
    let has_axe_plate = |frame: &FrameCapture| {
        frame.ui.world_plates.iter().any(|p| {
            p.name
                .as_deref()
                .is_some_and(|n| n.eq_ignore_ascii_case("axe"))
        })
    };
    expect(
        (
            axe1.drawn,
            axe1.lift_q16 >= (200 << 16),
            axe2.drawn,
            axe2.lift_q16 >= (200 << 16),
            has_axe_plate(f1),
            has_axe_plate(f2),
        ),
        Expected::contract(
            "Cycloned Axe stays elevated and hides his overhead world plate on both frames",
            (true, true, true, true, false, false),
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
fn leaps_tree_dance_flame_cloak_ramp_and_airborne_homing_missile() {
    let frames = native_frames();

    // 1. Mirana Leap & Slark Pounce: lifted voluntary leap poses (not flail) WITH visible plates!
    let mirana_frame = &frames["mirana_leap_midair"];
    let mirana = hero_unit(mirana_frame, "npc_dota_hero_mirana");
    let mirana_plate = mirana_frame.ui.world_plates.iter().any(|p| {
        p.name
            .as_deref()
            .is_some_and(|n| n.eq_ignore_ascii_case("mirana"))
    });
    let mirana_not_flail = !mirana
        .sequence
        .as_deref()
        .unwrap_or("")
        .to_ascii_lowercase()
        .contains("flail");

    let slark_frame = &frames["slark_pounce_midair"];
    let slark = hero_unit(slark_frame, "npc_dota_hero_slark");
    let slark_plate = slark_frame.ui.world_plates.iter().any(|p| {
        p.name
            .as_deref()
            .is_some_and(|n| n.eq_ignore_ascii_case("slark"))
    });
    let slark_not_flail = !slark
        .sequence
        .as_deref()
        .unwrap_or("")
        .to_ascii_lowercase()
        .contains("flail");

    // 2. Monkey King Tree Dance perch: ~192u lift, perch sequence, visible overhead plate.
    let mk_frame = &frames["mk_tree_dance_perch"];
    let mk = hero_unit(mk_frame, "npc_dota_hero_monkey_king");
    let mk_plate = mk_frame.ui.world_plates.iter().any(|p| {
        p.name
            .as_deref()
            .is_some_and(|n| n.to_ascii_lowercase().contains("monkey"))
    });

    // 3. Lina Flame Cloak smooth ~0.3s ramp (0u -> intermediate -> 100u, NOT 1-tick snap).
    let lina_ramp = hero_unit(&frames["lina_flame_cloak_ramp"], "npc_dota_hero_lina");
    let lina_full = hero_unit(&frames["lina_flame_cloak_full"], "npc_dota_hero_lina");

    // 4. Homing Magic Missile tracks airborne Aghs-leaping Earthshaker (elevated missile Z).
    let missile_frame = &frames["homing_missile_airborne"];
    let es_air = hero_unit(missile_frame, "npc_dota_hero_earthshaker");
    let missile_elevated = missile_frame.effects.iter().any(|fx| {
        (fx.root.contains("magic_missle") || fx.root.contains("magic_missile"))
            && fx.points.iter().any(|p| p[2] > 300.0)
    });

    expect(
        (
            mirana.drawn && mirana.lift_q16 >= (50 << 16) && mirana_not_flail && mirana_plate,
            slark.drawn && slark.lift_q16 >= (50 << 16) && slark_not_flail && slark_plate,
            mk.drawn && mk.lift_q16 >= (150 << 16) && mk_plate,
            lina_ramp.lift_q16 > 0 && lina_ramp.lift_q16 < lina_full.lift_q16,
            lina_full.lift_q16 == (100 << 16),
            es_air.lift_q16 >= (200 << 16) && missile_elevated,
        ),
        Expected::contract(
            "Mirana Leap and Slark Pounce keep plates and leap poses, MK Tree Dance perches at ~192u, Lina Flame Cloak smoothly ramps to 100u, and Magic Missile tracks upward toward airborne Earthshaker",
            (true, true, true, true, true, true),
        ),
    );
}

#[test]
fn elevated_unit_hitbox_tracks_airborne_height_and_leaves_ground_unpicked() {
    use super::appearance::mount;
    use gemdota_anim::SequenceGraph;
    use gemdota_client::hydrate::{Hydrated, pick_mesh};
    use gemdota_engine::api::{Camera, ClientApp, WorldPoint};
    use gemdota_feed::synthetic::{ingest_tick, start_live_seat};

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
        phase: dotaoss_proto::ForcedPhase::Airborne,
        height: Fixed::from_int(520),
        inflictor: Some(dotaoss_proto::Inflictor::Ability(
            dotaoss_proto::AbilityId::ENCHANT_TOTEM,
        )),
    });
    view.units = vec![es.clone()];
    view.tick = view.tick.next().expect("next tick");

    let mut app: ClientApp<gemdota_feed::synthetic::SyntheticSession> =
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

#[test]
fn primal_spring_and_crystal_clone_airborne_flights_do_not_flail() {
    use dotaoss_proto::{AbilityId, ForcedPhase};
    use gemdota_assets::Tier;
    use gemdota_client::{Client as PureCpuClient, feed_all_shards};
    use gemdota_cooker::inspect_replay;
    use gemdota_engine::api::{Clock, Control, Duration, Perspective, Tick};
    use gemdota_feed::Match;
    use gemdota_testkit::Manual;
    use std::sync::Arc;

    let scratch = Scratch::new("primal-spring-crystal-clone");
    let replay_path = scratch.path().join("voluntary_hops.gdr");
    let base = on_map(STAGE);

    let (mk_airborne_ticks, cm_airborne_ticks) = {
        let server = Server::match_cheats_recording(replay_path.clone());
        let [mut mk, mut cm] = server.playing([HeroId::MONKEY_KING, HeroId::CRYSTAL_MAIDEN]);
        setup(&mut mk, Cheat::AllVision { on: true });
        setup(&mut mk, Cheat::StartGame);
        setup(&mut mk, Cheat::CreepSpawning { on: false });
        setup(&mut mk, Cheat::TimeOfDay { night: false });
        setup(&mut mk, Cheat::Wtf { on: true });
        for p in [&mut mk, &mut cm] {
            setup(p, Cheat::Levels { count: 24 });
            setup(p, Cheat::MaxAbilities);
        }
        setup(&mut cm, Cheat::ToggleUpgrade { scepter: false });
        let branch = ItemId::from_key("item_branches").expect("iron branch");
        setup(&mut mk, Cheat::Item { item: branch });

        let mk_pos = [base[0] - 240, base[1]];
        let tree_spot = [base[0] - 60, base[1]];
        let spring_dest = [base[0] + 340, base[1]];
        let cm_pos = [base[0] + 900, base[1]];
        setup(&mut mk, teleport(mk_pos));
        setup(&mut cm, teleport(cm_pos));
        settle(&mut mk, &mut cm);
        order(&mut mk, Action::Hold);
        order(&mut cm, Action::Hold);
        settle(&mut mk, &mut cm);

        // Plant a tree and Tree Dance onto it, then channel & release Primal Spring.
        order(
            &mut mk,
            Action::Use(
                ItemSlot::of::<0>(),
                Target::Pos(Vec2::from_ints(tree_spot[0], tree_spot[1])),
            ),
        );
        for _ in 0..8 {
            Client::step(&mut mk, &mut cm);
        }
        let td_slot = slot_of(&mut mk, SlotId::of::<0>(), "monkey_king_tree_dance");
        order(
            &mut mk,
            Action::Cast(
                td_slot,
                Target::Pos(Vec2::from_ints(tree_spot[0], tree_spot[1])),
            ),
        );
        let perch_eff = dotaoss_proto::EffectId::from_key("modifier_monkey_king_bounce_perch")
            .expect("mk perch");
        let mut perched = false;
        for _ in 0..80 {
            Client::step(&mut mk, &mut cm);
            if mk
                .frame()
                .hero(SlotId::of::<0>())
                .is_some_and(|h| h.observation().effects.iter().any(|e| e.id == perch_eff))
            {
                perched = true;
                break;
            }
        }
        expect(
            perched,
            Expected::self_check("Monkey King perches on planted tree", true),
        );
        for _ in 0..10 {
            Client::step(&mut mk, &mut cm);
        }
        let ps_slot = slot_of(&mut mk, SlotId::of::<0>(), "monkey_king_primal_spring");
        order(
            &mut mk,
            Action::Cast(
                ps_slot,
                Target::Pos(Vec2::from_ints(spring_dest[0], spring_dest[1])),
            ),
        );
        let mut mk_ticks = Vec::new();
        for _ in 0..120 {
            Client::step(&mut mk, &mut cm);
            let f = mk.frame();
            if let Some(h) = f.hero(SlotId::of::<0>())
                && let Some(forced) = h.observation().forced
                && forced.phase == ForcedPhase::Airborne
                && forced.inflictor
                    == Some(dotaoss_proto::Inflictor::Ability(AbilityId::PRIMAL_SPRING))
            {
                mk_ticks.push(f.header().tick);
            }
        }

        // Cast Crystal Maiden Crystal Clone (Shard).
        let cc_slot = slot_of(&mut cm, SlotId::of::<1>(), "crystal_maiden_crystal_clone");
        order(
            &mut cm,
            Action::Cast(
                cc_slot,
                Target::Pos(Vec2::from_ints(cm_pos[0] + 200, cm_pos[1])),
            ),
        );
        let mut cm_ticks = Vec::new();
        for _ in 0..40 {
            Client::step(&mut mk, &mut cm);
            let f = cm.frame();
            if let Some(h) = f.hero(SlotId::of::<1>())
                && let Some(forced) = h.observation().forced
                && forced.phase == ForcedPhase::Airborne
                && forced.inflictor
                    == Some(dotaoss_proto::Inflictor::Ability(AbilityId::CRYSTAL_CLONE))
            {
                cm_ticks.push(f.header().tick);
            }
        }
        for _ in 0..8 {
            Client::step(&mut mk, &mut cm);
        }

        mk.act(Input::Leave);
        cm.act(Input::EndTurn);
        mk.until("voluntary_hops ended", |app| {
            matches!(app.phase(), Phase::Ended(_))
        });
        (mk_ticks, cm_ticks)
    };

    expect(
        (!mk_airborne_ticks.is_empty(), !cm_airborne_ticks.is_empty()),
        Expected::contract(
            "both Monkey King Primal Spring and Crystal Maiden Crystal Clone enter ForcedPhase::Airborne",
            (true, true),
        ),
    );

    let summary = inspect_replay(&replay_path).expect("inspect voluntary_hops replay");
    let mut options = options_from_replay(resolve_dota_dir(), &summary);
    options.tier = Tier::Bc;
    options.skip_mips = 1;
    options.include_all_units = false;
    options.include_audio = false;
    let (_pack_dir, cache, pack) = super::pack_cache::open_cached_pack(&options);
    let replay_bytes = fs::read(&replay_path).expect("read voluntary_hops replay");

    let mut clock = Clock::new(Manual::default());
    let t0 = clock.now().expect("t0");
    let eval_at = t0.after(Duration::from_nanos(1_000_000_000)).expect("eval");
    let check_airborne_seqs = |ticks: &[u32], hero: HeroId| -> Vec<String> {
        let start_tick = ticks[0].saturating_sub(8);
        let mut c = PureCpuClient::new(
            Match::recording(replay_bytes.clone(), t0, Perspective::Spectator)
                .expect("open recording"),
            t0,
            [1280, 720],
        );
        feed_all_shards(&mut c, eval_at, Arc::clone(&pack), |p, req| {
            cache.load(p, req)
        })
        .expect("mount pack");
        c.focus_point(eval_at, Vec2::from_ints(base[0], base[1]));
        let mut at = eval_at;
        let mut seqs = Vec::new();
        for t in start_tick..=*ticks.last().unwrap() {
            c.input(at, Input::Transport(Control::Seek(Tick::new(t))))
                .expect("seek");
            c.input(at, Input::Transport(Control::Pause))
                .expect("pause");
            c.prepare_frame(at).expect("prepare");
            if ticks.contains(&t) {
                let id = c
                    .match_snapshot(at)
                    .frame
                    .and_then(|f| {
                        f.units()
                            .find(|u| u.observation().hero == Some(hero))
                            .map(|u| u.observation().id)
                    })
                    .expect("hero in frame");
                let seq = c.cast().sequence(id).unwrap_or("").to_owned();
                seqs.push(seq);
            }
            at = at.after(Duration::from_nanos(33_333_333)).expect("advance");
        }
        seqs
    };

    let mk_seqs = check_airborne_seqs(&mk_airborne_ticks, HeroId::MONKEY_KING);
    let cm_seqs = check_airborne_seqs(&cm_airborne_ticks, HeroId::CRYSTAL_MAIDEN);
    let mk_no_flail = !mk_seqs.is_empty()
        && mk_seqs
            .iter()
            .all(|s| !s.is_empty() && !s.to_ascii_lowercase().contains("flail"));
    let cm_no_flail = !cm_seqs.is_empty()
        && cm_seqs
            .iter()
            .all(|s| !s.is_empty() && !s.to_ascii_lowercase().contains("flail"));

    expect(
        (mk_no_flail, cm_no_flail),
        Expected::contract(
            "Monkey King Primal Spring and Crystal Maiden Crystal Clone never play flail sequences during airborne flight",
            (true, true),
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

/// Invoker's Deafening Blast pushes Axe back, lets him finish flailing cleanly even when he
/// tries to walk away mid-push, and allows him to walk and cast normally afterward.
#[test]
fn deafening_blast_knocks_back_and_lets_the_victim_act_again() {
    use super::bodies::stage::{Film, Stage};

    let mut stage = Stage::against(HeroId::INVOKER, HeroId::AXE, [300, 0]);
    let axe = stage.foe().id;
    for orb in [
        "invoker_quas",
        "invoker_wex",
        "invoker_exort",
        "invoker_invoke",
    ] {
        stage.cast(orb, Target::None);
        stage.ticks(3);
    }
    stage.ticks(10);
    stage.forget();
    let start_pos = stage.unit(axe).pos;
    let dist_from = |a: Vec2, b: Vec2| {
        ((a.x.raw - b.x.raw) as f32 / 65536.0).hypot((a.y.raw - b.y.raw) as f32 / 65536.0)
    };
    stage.cast("invoker_deafening_blast", Target::Pos(start_pos));
    let mut film = Film::default();
    let mut peak_push = 0.0_f32;
    for tick in 1..=90 {
        if tick == 14 {
            // Order Axe to walk back away from the push aim mid-knockback so any push lacking a
            // duration clock gets stuck dragging and flailing him indefinitely.
            let retreat = start_pos + Vec2::from_ints(-400, 0);
            stage.select(axe);
            stage.order(Action::Move(retreat));
        }
        stage.record_ticks(1, &mut film);
        peak_push = peak_push.max(dist_from(stage.unit(axe).pos, start_pos));
    }
    stage.expect_aloud(0.05);
    let flailed = film.played(axe, "flail");
    let seq_after = stage
        .screen
        .presenter
        .client()
        .cast()
        .sequence(axe)
        .unwrap_or("")
        .to_owned();
    let after_pos = stage.unit(axe).pos;
    let walk_to = after_pos + Vec2::from_ints(300, 0);
    stage.select(axe);
    stage.order(Action::Move(walk_to));
    stage.ticks(25);
    let moved = dist_from(stage.unit(axe).pos, after_pos);
    stage.cast_by(axe, "axe_berserkers_call", Target::None);
    let call_film = stage.film_ticks(30);
    expect(
        (
            peak_push > 100.0,
            flailed,
            !seq_after.contains("flail"),
            moved > 50.0,
            call_film.saw("axe_beserkers_call_owner"),
        ),
        Expected::contract(
            "Deafening Blast knocks back, finishes flailing on time even when the victim walks away mid-push, and lets the victim move and cast",
            (true, true, true, true, true),
        ),
    );
}

/// The hill lifts her: she stands on top of it.
#[test]
#[ignore = "red: GD-G06-039: Drow Ranger stands on the ground in the midst of her Glacier"]
fn a_glacier_lifts_her() {
    use super::bodies::stage::Stage;

    let mut stage = Stage::alone(HeroId::DROW_RANGER);
    stage.upgrade(false);
    stage.order(Action::Hold);
    stage.ticks(10);
    stage.forget();
    let own = stage.own().id;
    let before = stage.lift(own);
    stage.cast("drow_ranger_glacier", Target::None);
    let mut peak_lift = 0.0_f32;
    for _ in 0..60 {
        stage.ticks(1);
        peak_lift = peak_lift.max(stage.lift(own) - before);
    }
    stage.expect_heard(&[("Hero_Drow.Glacier", 1)]);
    expect(
        (peak_lift, peak_lift > 90.0),
        Expected::contract(
            "Glacier lifts Drow Ranger above the ground by the height of the hill",
            (peak_lift, true),
        ),
    );
}

/// The game lifts the body alone: the storm, shadow, and selection ring stand on the ground beneath it.
#[test]
#[ignore = "red: GD-G06-011: the storm is lifted together with who is in it, and leaves the screen"]
fn a_cyclone_rises_from_the_ground_beneath_who_it_lifts() {
    use super::bodies::stage::Stage;

    let mut stage = Stage::against(HeroId::SVEN, HeroId::AXE, [450, 0]);
    let own = stage.own().id;
    let foe = stage.foe().id;
    let uses = [
        ("item_cyclone", foe, "modifier_eul_cyclone"),
        ("item_wind_waker", own, "modifier_wind_waker"),
    ];
    let has_ground_shadow = |stage: &Stage, place: Vec2| -> bool {
        let [cx, cy] = stage.pixel_of(place, 0);
        let [width, height] = stage.screen.size;
        let x0 = cx.saturating_sub(70) as usize;
        let y0 = cy.saturating_sub(70) as usize;
        let w = (cx + 70).min(width).saturating_sub(x0 as u32) as usize;
        let h = (cy + 70).min(height).saturating_sub(y0 as u32) as usize;
        let px = stage.screen.colours([x0, y0, w.max(1), h.max(1)]);
        let mut lumas: Vec<u32> = px
            .iter()
            .map(|&[r, g, b]| (30 * u32::from(r) + 59 * u32::from(g) + 11 * u32::from(b)) / 100)
            .collect();
        lumas.sort_unstable();
        let p10 = lumas[lumas.len() / 10];
        let median = lumas[lumas.len() / 2];
        p10 + 12 < median
    };
    let results = uses.map(|(item, whom, effect)| {
        stage.give(item);
        stage.ticks(10);
        stage.forget();
        stage.cast(item, Target::Unit(whom));
        stage.select(whom);
        stage.ticks(30);
        let is_up = stage.wears(whom, effect);
        let whom_pos = stage.unit(whom).pos;
        let ground = stage
            .screen
            .presenter
            .client()
            .terrain()
            .height_at(whom_pos)
            .to_f32();
        let storms = stage.effects("items_fx/cyclone");
        let foot = storms.first().expect("a cyclone storm").points[0][2];
        let gap = (foot - ground).abs();
        let ring_on_ground = stage
            .effects("selected_ring.vpcf")
            .iter()
            .any(|ring| (ring.points[0][2] - ground).abs() < 32.0);
        let shadow_on_ground = has_ground_shadow(&stage, whom_pos);
        let heard = stage.heard("DOTA_Item.Cyclone.Activate");
        let loud = stage.peak() > 0.05;
        stage.select(own);
        stage.ticks(90);
        (
            is_up,
            gap < 32.0,
            ring_on_ground,
            shadow_on_ground,
            heard,
            loud,
        )
    });
    expect(
        results,
        Expected::contract(
            "whoever is cycloned is lifted while the storm foot, selection ring, and shadow stay on the ground, heard once",
            [(true, true, true, true, 1, true); 2],
        ),
    );
}

#[test]
fn sand_king_burrowstrike_throws_its_victim_into_the_air() {
    use super::bodies::stage::Stage;

    let mut stage = Stage::against(HeroId::SAND_KING, HeroId::AXE, [450, 0]);
    let foe = stage.foe().id;
    let target = Target::Pos(stage.unit(foe).pos);
    stage.cast("sandking_burrowstrike", target);
    let mut hit = false;
    for _ in 0..40 {
        stage.ticks(1);
        if stage.wears(foe, "modifier_sandking_impale") {
            hit = true;
            break;
        }
    }
    expect(hit, Expected::contract("Burrowstrike hits Axe", true));
    let mut highest = 0.0_f32;
    for _ in 0..24 {
        stage.ticks(1);
        highest = highest.max(stage.lift(foe));
    }
    stage.expect_aloud(0.05);
    expect(
        (
            stage.heard("Ability.SandKing_BurrowStrike") > 0,
            highest > 150.0,
        ),
        Expected::contract(
            "Burrowstrike is heard and throws its victim high into the air",
            (true, true),
        ),
    );
}

#[test]
fn rubick_telekinesis_lifts_its_target() {
    use super::bodies::stage::Stage;

    let mut stage = Stage::against(HeroId::RUBICK, HeroId::AXE, [450, 0]);
    let foe = stage.foe().id;
    stage.cast("rubick_telekinesis", Target::Unit(foe));
    let mut held = false;
    for _ in 0..40 {
        stage.ticks(1);
        if stage.wears(foe, "modifier_rubick_telekinesis") {
            held = true;
            break;
        }
    }
    expect(held, Expected::contract("Telekinesis holds Axe", true));
    let mut highest = 0.0_f32;
    for _ in 0..45 {
        stage.ticks(1);
        highest = highest.max(stage.lift(foe));
    }
    stage.expect_aloud(0.05);
    expect(
        (
            stage.heard("Hero_Rubick.Telekinesis.Target") > 0,
            highest > 100.0,
        ),
        Expected::contract("Telekinesis is heard and lifts its target", (true, true)),
    );
}

#[test]
fn ravage_throws_its_victims_into_the_air() {
    use super::bodies::stage::Stage;

    let mut stage = Stage::against(HeroId::TIDEHUNTER, HeroId::AXE, [400, 0]);
    let foe = stage.foe().id;
    stage.cast("tidehunter_ravage", Target::None);
    let mut highest = 0.0_f32;
    let mut hit_drawn = false;
    for _ in 0..35 {
        let film = stage.film_ticks(1);
        hit_drawn |= film.saw("tidehunter_spell_ravage_hit");
        highest = highest.max(stage.lift(foe));
    }
    stage.expect_heard(&[("Ability.Ravage", 1)]);
    expect(
        (hit_drawn, highest > 100.0),
        Expected::contract(
            "Ravage hit draws and throws its victim into the air",
            (true, true),
        ),
    );
}

#[test]
fn tossed_hero_flies_in_an_arc() {
    use super::bodies::stage::Stage;

    let mut stage = Stage::against(HeroId::TINY, HeroId::AXE, [200, 0]);
    let foe = stage.foe().id;
    stage.cast("tiny_toss", Target::Unit(foe));
    let mut highest = 0.0_f32;
    let mut blur_drawn = false;
    for _ in 0..40 {
        let film = stage.film_ticks(1);
        blur_drawn |= film.saw("tiny_toss_blur");
        highest = highest.max(stage.lift(foe));
    }
    stage.expect_heard(&[("Ability.TossThrow", 1)]);
    expect(
        (blur_drawn, highest > 100.0),
        Expected::contract(
            "Toss blur draws and throws the victim in an arc",
            (true, true),
        ),
    );
}

#[test]
#[ignore = "red: GD-G24-004: Viper slides over the ground during Nosedive and lands without impact sound"]
fn nose_dive_takes_viper_up_and_ends_in_a_shock_that_is_heard() {
    use super::bodies::stage::Stage;

    let mut stage = Stage::against(HeroId::VIPER, HeroId::AXE, [450, 0]);
    stage.upgrade(true);
    stage.upgrade(false);
    stage.ticks(10);
    stage.forget();
    let own = stage.own().id;
    let on_ground = stage.lift(own);
    let dest = Target::Pos(stage.spot([350, -100]));
    stage.cast("viper_nose_dive", dest);
    let mut highest = 0.0_f32;
    let mut dived = false;
    let mut shock_drawn = false;
    for _ in 0..45 {
        let film = stage.film_ticks(1);
        highest = highest.max(stage.lift(own) - on_ground);
        dived |= film.played(own, "vipr_cast_nose_dive");
        shock_drawn |= film.saw("viper_nose_dive_aoe.vpcf");
    }
    stage.expect_aloud(0.05);
    expect(
        stage.heard("Hero_Viper.NoseDive.Start"),
        Expected::contract("Nosedive start is heard once", 1),
    );
    let lands = stage.heard("Hero_Viper.NoseDive.Impact");
    expect(
        (highest > 150.0, dived, shock_drawn, lands),
        Expected::contract(
            "Viper arcs high in his dive pose and lands with shock and impact sound",
            (true, true, true, 1),
        ),
    );
}
