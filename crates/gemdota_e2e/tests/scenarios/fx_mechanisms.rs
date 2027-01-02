//! Deterministic GPU-rendered E2E verification across spell, zone, wall, orbit, ward, portal,
//! shield/barrier, mobility, summon-orb, and upgrade-acquisition FX mechanisms on Native Vulkan
//! and Chromium WebGPU.
use super::{
    change::{
        Areas, Known, Limits, Picture, USUAL, changes, expect_alike, of_pixels, table, within,
    },
    deterministic_capture::{capture_out_dir, native_harness},
    pack_cache::ensure_dual_pack,
    viewer::Viewer,
};
use dotaoss_proto::{Cheat, ItemSlot, Target, UnitView, Vec2};
use gemdota_cooker::{CookOptions, HeroSelection, MapChoice};
use gemdota_engine::api::{Action, Input, Phase};
use gemdota_scratch::Scratch;
use gemdota_testkit::{
    Client, Expected, Server,
    capture::{
        CameraTarget, CaptureBackend, CaptureBatching, CapturePerspective, CaptureScene,
        EffectSnapshot, FrameCapture, FrameSpec, NativeHarness, ParityPolicy, WebHarness,
        compare_captures, save_comparison_artifacts, save_png, spells::STAGE, world_actors::on_map,
    },
    expect, resolve_dota_dir,
};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::OnceLock,
};

pub(super) const VIEWPORT: [u32; 2] = [1920, 1080];
pub(super) const VICTIM: &str = "npc_dota_hero_axe";
const AWAY: [i32; 2] = [-6200, -5600];
const LEAD_TICKS: u32 = 10;
const TICKS_A_SECOND: u32 = 30;
const FRAMES_PER_TICK: u8 = 4;

const HEROES: [&str; 16] = [
    "npc_dota_hero_abaddon",
    "npc_dota_hero_abyssal_underlord",
    "npc_dota_hero_axe",
    "npc_dota_hero_bane",
    "npc_dota_hero_clinkz",
    "npc_dota_hero_dark_seer",
    "npc_dota_hero_earthshaker",
    "npc_dota_hero_invoker",
    "npc_dota_hero_leshrac",
    "npc_dota_hero_luna",
    "npc_dota_hero_mirana",
    "npc_dota_hero_muerta",
    "npc_dota_hero_pugna",
    "npc_dota_hero_snapfire",
    "npc_dota_hero_sven",
    "npc_dota_hero_warlock",
];

fn fx_pack_dir(native: &NativeHarness) -> &'static PathBuf {
    static PACK: OnceLock<PathBuf> = OnceLock::new();
    PACK.get_or_init(|| {
        let heroes = HEROES.into_iter().map(str::to_owned).collect();
        let mut options = CookOptions::for_map(
            resolve_dota_dir(),
            MapChoice::Dota,
            HeroSelection::List(heroes),
        );
        options.extra_templates.extend(
            [
                "npc_dota_clinkz_skeleton_archer",
                "npc_dota_pugna_nether_ward",
                "npc_dota_unit_underlord_portal",
                "npc_dota_creep_badguys_melee",
            ]
            .into_iter()
            .map(str::to_owned),
        );
        options.extra_items.extend(
            [
                "item_lotus_orb",
                "item_pavise",
                "item_pipe",
                "item_glimmer_cape",
                "item_solar_crest",
                "item_force_staff",
                "item_hurricane_pike",
                "item_overwhelming_blink",
                "item_ultimate_scepter",
                "item_ultimate_scepter_2",
                "item_aghanims_shard",
            ]
            .into_iter()
            .map(str::to_owned),
        );
        options.include_audio = false;
        options.include_all_units = false;
        options.tier = native.asset_tier();
        ensure_dual_pack(&options)
    })
}

pub(super) struct Recorded {
    replay: Vec<u8>,
    ordered: u32,
}

struct Captured {
    pixels: Vec<u8>,
    effects: Vec<EffectSnapshot>,
    cp4: Vec<(String, [f32; 3])>,
    drawn_models: Vec<(String, [f32; 3])>,
    drawn_model_peaks: Vec<(String, f32, bool)>,
}

impl Captured {
    fn effects_named(&self, stem: &str) -> Vec<&EffectSnapshot> {
        let suffix = format!("/{stem}.vpcf");
        self.effects
            .iter()
            .filter(|e| e.root.ends_with(&suffix))
            .collect()
    }

    fn cp4_named(&self, stem: &str) -> Option<[f32; 3]> {
        let suffix = format!("/{stem}.vpcf");
        self.cp4
            .iter()
            .find(|(root, _)| root.ends_with(&suffix))
            .map(|(_, pos)| *pos)
    }
}

use gemdota_testkit::stage::{
    ability_slot_of as slot_of, dist2d, hero_id, item_slot_of, on_stage, order,
    settle_brief as settle, setup, unit_by_key, vec2_stage,
};

pub(super) fn ally_by_key<'a>(player: &'a mut Client, key: &str, caster_key: &str) -> &'a UnitView {
    let snap = player.frame().snapshot();
    let team = snap
        .units
        .iter()
        .find(|u| u.template.and_then(|t| t.key()) == Some(caster_key))
        .unwrap_or_else(|| panic!("missing caster {caster_key}"))
        .team;
    snap.units
        .iter()
        .find(|u| u.team == team && u.template.and_then(|t| t.key()) == Some(key))
        .unwrap_or_else(|| panic!("missing ally {key}"))
}

fn give_item(player: &mut Client, other: &mut Client, key: &str) {
    let item = dotaoss_core::item_by_key(key).expect("stock item");
    setup(player, Cheat::Item { item });
    settle(player, other);
}

fn invoke_invoker_spell(caster: &mut Client, victim: &mut Client, orbs: [&str; 3]) {
    setup(caster, Cheat::MaxAbilities);
    settle(caster, victim);
    invoke_invoker_orbs(caster, victim, orbs);
}

fn invoke_invoker_orbs(caster: &mut Client, victim: &mut Client, orbs: [&str; 3]) {
    for orb in orbs {
        let slot = slot_of(unit_by_key(caster, "npc_dota_hero_invoker"), orb);
        order(caster, Action::Cast(slot, Target::None));
        Client::step(caster, victim);
    }
    let invoke = slot_of(
        unit_by_key(caster, "npc_dota_hero_invoker"),
        "invoker_invoke",
    );
    order(caster, Action::Cast(invoke, Target::None));
    settle(caster, victim);
    setup(caster, Cheat::Refresh);
    settle(caster, victim);
}

pub(super) struct RecordSetup<'a> {
    pub id: &'a str,
    pub caster_key: &'a str,
    pub caster_pos: [i32; 2],
    pub victim_pos: Option<[i32; 2]>,
    pub all_vision: bool,
    pub recorded_ticks: u32,
}

pub(super) fn record_custom(
    cfg: RecordSetup<'_>,
    prepare: impl FnOnce(&mut Client, &mut Client),
    act: impl FnOnce(&mut Client, &mut Client),
    during: impl FnMut(u32, &mut Client, &mut Client),
) -> Recorded {
    record_custom_levels(
        Server::solo_cheats_recording,
        cfg,
        true,
        prepare,
        act,
        during,
    )
}

/// The same in a whole match, with all that stands on the main map.
pub(super) fn record_match(
    cfg: RecordSetup<'_>,
    prepare: impl FnOnce(&mut Client, &mut Client),
    act: impl FnOnce(&mut Client, &mut Client),
    during: impl FnMut(u32, &mut Client, &mut Client),
) -> Recorded {
    record_custom_levels(
        Server::match_cheats_recording,
        cfg,
        true,
        prepare,
        act,
        during,
    )
}

fn record_custom_levels(
    serve: fn(PathBuf) -> Server,
    cfg: RecordSetup<'_>,
    max_abilities: bool,
    prepare: impl FnOnce(&mut Client, &mut Client),
    act: impl FnOnce(&mut Client, &mut Client),
    during: impl FnMut(u32, &mut Client, &mut Client),
) -> Recorded {
    let RecordSetup {
        id,
        caster_key,
        caster_pos,
        victim_pos,
        all_vision,
        recorded_ticks,
    } = cfg;
    let scratch = Scratch::new(&format!("fxm_{id}"));
    let path = scratch.join("match.drp");
    let server = serve(path.clone());
    let mut players = server.playing([hero_id(caster_key), hero_id(VICTIM)]);
    let [caster, victim] = &mut players;

    setup(caster, Cheat::StartGame);
    setup(caster, Cheat::AllVision { on: all_vision });
    setup(caster, Cheat::CreepSpawning { on: false });
    setup(caster, Cheat::TimeOfDay { night: false });
    if max_abilities {
        setup(caster, Cheat::Levels { count: 24 });
        setup(victim, Cheat::Levels { count: 24 });
        setup(caster, Cheat::MaxAbilities);
        setup(victim, Cheat::MaxAbilities);
    } else {
        setup(caster, Cheat::Levels { count: 4 });
        setup(victim, Cheat::Levels { count: 24 });
        setup(victim, Cheat::MaxAbilities);
    }
    settle(caster, victim);

    // Orient caster east and victim west.
    setup(
        caster,
        Cheat::Teleport {
            at: vec2_stage(caster_pos),
        },
    );
    setup(
        caster,
        Cheat::SetFacing {
            target: Target::None,
            toward: vec2_stage([caster_pos[0] + 600, caster_pos[1]]),
        },
    );
    let victim_at = victim_pos.map_or_else(
        || {
            let [x, y] = on_map(AWAY);
            Vec2::from_ints(x, y)
        },
        vec2_stage,
    );
    setup(victim, Cheat::Teleport { at: victim_at });
    setup(
        victim,
        Cheat::SetFacing {
            target: Target::None,
            toward: vec2_stage([caster_pos[0], caster_pos[1]]),
        },
    );
    order(caster, Action::Stop);
    order(victim, Action::Stop);
    for _ in 0..8 {
        Client::step(caster, victim);
    }
    setup(caster, Cheat::Refresh);
    setup(victim, Cheat::Refresh);
    settle(caster, victim);

    prepare(caster, victim);
    order(caster, Action::Stop);
    order(victim, Action::Stop);
    settle(caster, victim);

    act(caster, victim);
    let ordered = caster.frame().header().tick + 1;
    let mut during = during;
    for tick in 0..recorded_ticks {
        during(tick, caster, victim);
        Client::step(caster, victim);
    }

    caster.act(Input::Leave);
    victim.act(Input::EndTurn);
    caster.until("match ended", |app| matches!(app.phase(), Phase::Ended(_)));
    drop(players);
    drop(server);
    let replay = fs::read(&path).expect("read recorded match");
    Recorded { replay, ordered }
}

pub(super) fn spec_for(
    id: &str,
    rec: &Recorded,
    pack: &Path,
    after_ms: u32,
    perspective: CapturePerspective,
) -> FrameSpec {
    let sixteenths = u64::from(after_ms * TICKS_A_SECOND) * (1 << 16) / 1000;
    let tick = rec.ordered + 1 + (sixteenths >> 16) as u32;
    FrameSpec {
        id: format!("fxm_{id}_{after_ms:04}"),
        scene: CaptureScene::Playback {
            frames_per_tick: FRAMES_PER_TICK,
        },
        replay_path: None,
        replay_bytes: Some(rec.replay.clone()),
        pack_dir: pack.to_path_buf(),
        tick,
        play_from_tick: Some(rec.ordered.saturating_sub(LEAD_TICKS)),
        fraction_q16: sixteenths as u16,
        perspective,
        viewport: VIEWPORT,
        camera: CameraTarget::FocusPoint(on_map(STAGE)),
        zoom_steps: 0,
        key_steps: Vec::new(),
        pointer_steps: Vec::new(),
        batching: CaptureBatching::Indirect,
    }
}

pub(super) fn spec_before(id: &str, rec: &Recorded, pack: &Path) -> FrameSpec {
    FrameSpec {
        id: format!("fxm_{id}_before"),
        scene: CaptureScene::Playback {
            frames_per_tick: FRAMES_PER_TICK,
        },
        replay_path: None,
        replay_bytes: Some(rec.replay.clone()),
        pack_dir: pack.to_path_buf(),
        tick: rec.ordered.saturating_sub(1),
        play_from_tick: Some(rec.ordered.saturating_sub(LEAD_TICKS)),
        fraction_q16: 0,
        perspective: CapturePerspective::Spectator,
        viewport: VIEWPORT,
        camera: CameraTarget::FocusPoint(on_map(STAGE)),
        zoom_steps: 0,
        key_steps: Vec::new(),
        pointer_steps: Vec::new(),
        batching: CaptureBatching::Indirect,
    }
}

fn film_moments(
    native: &NativeHarness,
    id: &str,
    rec: &Recorded,
    moments_ms: &[u32],
) -> (Captured, Vec<Captured>) {
    film_moments_in(native, fx_pack_dir(native), id, rec, moments_ms)
}

fn film_moments_in(
    native: &NativeHarness,
    pack: &Path,
    id: &str,
    rec: &Recorded,
    moments_ms: &[u32],
) -> (Captured, Vec<Captured>) {
    let before_spec = spec_before(id, rec, pack);
    let mut viewer = Viewer::with_screen(native, &before_spec, STAGE, VIEWPORT);
    viewer.seek(before_spec.play_from_tick.expect("lead tick"));
    let save_frame = |name: &str, pixels: &[u8]| {
        if let Some(out) = capture_out_dir() {
            let path = out.join("fx_mechanisms").join(id).join(name);
            fs::create_dir_all(path.parent().expect("dir")).expect("mkdir");
            save_png(&path, VIEWPORT[0], VIEWPORT[1], pixels).expect("save png");
        }
    };
    let cp4_of = |viewer: &Viewer| {
        let idx = gemdota_particles::CpIndex::new(4).expect("cp4");
        viewer
            .presenter
            .client()
            .live_effects()
            .map(|e| {
                let p = e.points[idx].pos;
                (e.tree.definition.path.to_string(), [p.x, p.y, p.z])
            })
            .collect()
    };
    viewer.film_to(&before_spec, |_| {});
    let before_pixels = viewer.pixels(native);
    save_frame("00_before.png", &before_pixels);
    let before = Captured {
        pixels: before_pixels,
        effects: viewer.presenter.effect_snapshots(),
        cp4: cp4_of(&viewer),
        drawn_models: viewer.presenter.drawn_particle_model_positions(".vpcf"),
        drawn_model_peaks: viewer.presenter.drawn_particle_model_peaks(".vpcf"),
    };
    let mut shots = Vec::with_capacity(moments_ms.len());
    for (idx, &ms) in moments_ms.iter().enumerate() {
        let spec = spec_for(id, rec, pack, ms, CapturePerspective::Spectator);
        viewer.film_to(&spec, |_| {});
        let pixels = viewer.pixels(native);
        save_frame(&format!("{:02}_{ms:04}ms.png", idx + 1), &pixels);
        shots.push(Captured {
            pixels,
            effects: viewer.presenter.effect_snapshots(),
            cp4: cp4_of(&viewer),
            drawn_models: viewer.presenter.drawn_particle_model_positions(".vpcf"),
            drawn_model_peaks: viewer.presenter.drawn_particle_model_peaks(".vpcf"),
        });
    }
    (before, shots)
}

fn stage_xy(world: [f32; 3]) -> [f32; 2] {
    let mid = on_map(STAGE).map(|v| v as f32);
    [world[0] - mid[0], world[1] - mid[1]]
}

fn record_invoker_emp() -> Recorded {
    record_custom(
        RecordSetup {
            id: "invoker_emp",
            caster_key: "npc_dota_hero_invoker",
            caster_pos: [-300, 0],
            victim_pos: Some([150, 0]),
            all_vision: true,
            recorded_ticks: 120,
        },
        |c, v| invoke_invoker_spell(c, v, ["invoker_wex", "invoker_wex", "invoker_wex"]),
        |c, _| {
            let slot = slot_of(unit_by_key(c, "npc_dota_hero_invoker"), "invoker_emp");
            order(c, Action::Cast(slot, Target::Pos(vec2_stage([150, 0]))));
        },
        // Once he has cast it, he stands idle on the film. Here he would attack the victim.
        |tick, c, _| {
            if tick >= 12 {
                order(c, Action::Stop);
            }
        },
    )
}

fn record_underlord_firestorm() -> Recorded {
    record_custom(
        RecordSetup {
            id: "underlord_firestorm",
            caster_key: "npc_dota_hero_abyssal_underlord",
            caster_pos: [-300, 0],
            victim_pos: Some([150, 0]),
            all_vision: true,
            recorded_ticks: 110,
        },
        |_, _| {},
        |c, _| {
            let slot = slot_of(
                unit_by_key(c, "npc_dota_hero_abyssal_underlord"),
                "abyssal_underlord_firestorm",
            );
            order(c, Action::Cast(slot, Target::Pos(vec2_stage([150, 0]))));
        },
        |_, _, _| {},
    )
}

fn record_leshrac_split_earth_shard() -> Recorded {
    record_custom(
        RecordSetup {
            id: "leshrac_split_earth_shard",
            caster_key: "npc_dota_hero_leshrac",
            caster_pos: [-300, 0],
            victim_pos: Some([150, 0]),
            all_vision: true,
            recorded_ticks: 210,
        },
        |c, v| {
            setup(c, Cheat::ToggleUpgrade { scepter: false });
            for _ in 0..35 {
                Client::step(c, v);
            }
        },
        |c, _| {
            let slot = slot_of(
                unit_by_key(c, "npc_dota_hero_leshrac"),
                "leshrac_split_earth",
            );
            order(c, Action::Cast(slot, Target::Pos(vec2_stage([150, 0]))));
        },
        |_, _, _| {},
    )
}

fn record_muerta_the_calling() -> Recorded {
    record_custom(
        RecordSetup {
            id: "muerta_the_calling",
            caster_key: "npc_dota_hero_muerta",
            caster_pos: [-350, 0],
            victim_pos: Some([150, 0]),
            all_vision: true,
            recorded_ticks: 110,
        },
        |_, _| {},
        |c, _| {
            let slot = slot_of(unit_by_key(c, "npc_dota_hero_muerta"), "muerta_the_calling");
            order(c, Action::Cast(slot, Target::Pos(vec2_stage([100, 0]))));
        },
        |_, _, _| {},
    )
}

fn record_invoker_tornado() -> Recorded {
    record_custom(
        RecordSetup {
            id: "invoker_tornado",
            caster_key: "npc_dota_hero_invoker",
            caster_pos: [-350, 0],
            victim_pos: Some([300, 0]),
            all_vision: true,
            recorded_ticks: 60,
        },
        |c, v| invoke_invoker_spell(c, v, ["invoker_quas", "invoker_wex", "invoker_wex"]),
        |c, _| {
            let slot = slot_of(unit_by_key(c, "npc_dota_hero_invoker"), "invoker_tornado");
            order(c, Action::Cast(slot, Target::Pos(vec2_stage([300, 0]))));
        },
        |_, _, _| {},
    )
}

fn record_invoker_deafening_blast() -> Recorded {
    record_custom(
        RecordSetup {
            id: "invoker_deafening_blast",
            caster_key: "npc_dota_hero_invoker",
            caster_pos: [-350, 0],
            victim_pos: Some([250, 0]),
            all_vision: true,
            recorded_ticks: 55,
        },
        |c, v| invoke_invoker_spell(c, v, ["invoker_quas", "invoker_wex", "invoker_exort"]),
        |c, _| {
            let slot = slot_of(
                unit_by_key(c, "npc_dota_hero_invoker"),
                "invoker_deafening_blast",
            );
            order(c, Action::Cast(slot, Target::Pos(vec2_stage([250, 0]))));
        },
        |_, _, _| {},
    )
}

fn record_invoker_chaos_meteor() -> Recorded {
    // Wex rank 1 (travel_distance = 465u, 1.55s roll after 1.3s fall -> crumble around 2.85s..3.5s)
    // matches the build 7029 capture and keeps both rolling boulder and crumble on stage.
    record_custom_levels(
        Server::solo_cheats_recording,
        RecordSetup {
            id: "invoker_chaos_meteor",
            caster_key: "npc_dota_hero_invoker",
            caster_pos: [-400, 0],
            victim_pos: Some([200, 0]),
            all_vision: true,
            recorded_ticks: 130,
        },
        false,
        |c, v| {
            for ab in [
                "invoker_quas",
                "invoker_wex",
                "invoker_exort",
                "invoker_exort",
            ] {
                let slot = slot_of(unit_by_key(c, "npc_dota_hero_invoker"), ab);
                order(c, Action::Learn(slot));
                Client::step(c, v);
            }
            settle(c, v);
            invoke_invoker_orbs(c, v, ["invoker_exort", "invoker_exort", "invoker_wex"]);
        },
        |c, _| {
            let slot = slot_of(
                unit_by_key(c, "npc_dota_hero_invoker"),
                "invoker_chaos_meteor",
            );
            order(c, Action::Cast(slot, Target::Pos(vec2_stage([-100, 0]))));
        },
        |_, _, _| {},
    )
}

fn record_snapfire_mortimer_kisses() -> Recorded {
    record_custom(
        RecordSetup {
            id: "snapfire_mortimer_kisses",
            caster_key: "npc_dota_hero_snapfire",
            caster_pos: [-450, 0],
            victim_pos: Some([350, 0]),
            all_vision: true,
            recorded_ticks: 130,
        },
        |_, _| {},
        |c, _| {
            let slot = slot_of(
                unit_by_key(c, "npc_dota_hero_snapfire"),
                "snapfire_mortimer_kisses",
            );
            order(c, Action::Cast(slot, Target::Pos(vec2_stage([350, 0]))));
        },
        |tick, c, _| {
            if tick == 90 {
                order(c, Action::Stop);
            }
        },
    )
}

fn record_earthshaker_fissure_shard() -> Recorded {
    record_custom(
        RecordSetup {
            id: "earthshaker_fissure_shard",
            caster_key: "npc_dota_hero_earthshaker",
            caster_pos: [-400, 0],
            victim_pos: Some([150, 0]),
            all_vision: true,
            recorded_ticks: 105,
        },
        |c, v| {
            setup(c, Cheat::ToggleUpgrade { scepter: false });
            for _ in 0..35 {
                Client::step(c, v);
            }
        },
        |c, _| {
            let slot = slot_of(
                unit_by_key(c, "npc_dota_hero_earthshaker"),
                "earthshaker_fissure",
            );
            order(c, Action::Cast(slot, Target::Pos(vec2_stage([350, 0]))));
        },
        |tick, c, _| {
            if tick == 35 {
                let totem = slot_of(
                    unit_by_key(c, "npc_dota_hero_earthshaker"),
                    "earthshaker_enchant_totem",
                );
                order(c, Action::Cast(totem, Target::None));
            }
        },
    )
}

fn record_dark_seer_wall(id: &str, aim: [i32; 2]) -> Recorded {
    record_custom(
        RecordSetup {
            id,
            caster_key: "npc_dota_hero_dark_seer",
            caster_pos: [-300, 0],
            victim_pos: Some([250, 0]),
            all_vision: true,
            recorded_ticks: 45,
        },
        |_, _| {},
        |c, _| {
            let slot = slot_of(
                unit_by_key(c, "npc_dota_hero_dark_seer"),
                "dark_seer_wall_of_replica",
            );
            order(c, Action::Cast(slot, Target::Pos(vec2_stage(aim))));
        },
        |_, _, _| {},
    )
}

fn record_invoker_ice_wall() -> Recorded {
    record_custom(
        RecordSetup {
            id: "invoker_ice_wall",
            caster_key: "npc_dota_hero_invoker",
            caster_pos: [-200, 0],
            victim_pos: Some([120, 0]),
            all_vision: true,
            recorded_ticks: 60,
        },
        |c, v| invoke_invoker_spell(c, v, ["invoker_quas", "invoker_quas", "invoker_exort"]),
        |c, _| {
            let slot = slot_of(unit_by_key(c, "npc_dota_hero_invoker"), "invoker_ice_wall");
            order(c, Action::Cast(slot, Target::None));
        },
        |_, _, _| {},
    )
}

fn record_luna_lunar_orbit() -> Recorded {
    record_custom(
        RecordSetup {
            id: "luna_lunar_orbit",
            caster_key: "npc_dota_hero_luna",
            caster_pos: [0, 0],
            victim_pos: Some([180, 0]),
            all_vision: true,
            recorded_ticks: 55,
        },
        |_, _| {},
        |c, _| {
            let slot = slot_of(unit_by_key(c, "npc_dota_hero_luna"), "luna_lunar_orbit");
            order(c, Action::Cast(slot, Target::None));
        },
        |_, _, _| {},
    )
}

fn record_luna_eclipse_aghs_ally() -> Recorded {
    record_custom(
        RecordSetup {
            id: "luna_eclipse_aghs_ally",
            caster_key: "npc_dota_hero_luna",
            caster_pos: [-350, 0],
            victim_pos: Some([250, 0]),
            all_vision: true,
            recorded_ticks: 95,
        },
        |c, v| {
            setup(c, Cheat::ToggleUpgrade { scepter: true });
            setup(
                c,
                Cheat::CreateHero {
                    hero: hero_id("npc_dota_hero_sven"),
                    enemy: false,
                    at: vec2_stage([-100, 0]),
                },
            );
            for _ in 0..35 {
                Client::step(c, v);
            }
        },
        |c, _| {
            let sven_id = unit_by_key(c, "npc_dota_hero_sven").id;
            let slot = slot_of(unit_by_key(c, "npc_dota_hero_luna"), "luna_eclipse");
            order(c, Action::Cast(slot, Target::Unit(sven_id)));
        },
        |tick, c, _| {
            if tick == 24 {
                let sven_id = unit_by_key(c, "npc_dota_hero_sven").id;
                let stamp = c.frame().presented();
                c.act(Input::Select(stamp, sven_id));
            }
            if tick == 26 {
                order(c, Action::Move(vec2_stage([220, 0])));
            }
        },
    )
}

fn record_mirana_starstorm() -> Recorded {
    record_custom(
        RecordSetup {
            id: "mirana_starstorm",
            caster_key: "npc_dota_hero_mirana",
            caster_pos: [-180, 0],
            victim_pos: Some([120, 0]),
            all_vision: true,
            recorded_ticks: 70,
        },
        |_, _| {},
        |c, _| {
            let slot = slot_of(unit_by_key(c, "npc_dota_hero_mirana"), "mirana_starfall");
            order(c, Action::Cast(slot, Target::None));
        },
        |_, _, _| {},
    )
}

fn record_dark_seer_ion_shell() -> Recorded {
    record_custom(
        RecordSetup {
            id: "dark_seer_ion_shell",
            caster_key: "npc_dota_hero_dark_seer",
            caster_pos: [-250, 0],
            victim_pos: None,
            all_vision: true,
            recorded_ticks: 55,
        },
        |c, v| {
            setup(
                c,
                Cheat::CreateHero {
                    hero: hero_id(VICTIM),
                    enemy: false,
                    at: vec2_stage([50, 0]),
                },
            );
            settle(c, v);
        },
        |c, _| {
            let ally = ally_by_key(c, VICTIM, "npc_dota_hero_dark_seer").id;
            let ds = unit_by_key(c, "npc_dota_hero_dark_seer");
            let slot = slot_of(ds, "dark_seer_ion_shell");
            order(c, Action::Cast(slot, Target::Unit(ally)));
        },
        |_, _, _| {},
    )
}

fn record_pugna_nether_ward() -> Recorded {
    record_custom(
        RecordSetup {
            id: "pugna_nether_ward",
            caster_key: "npc_dota_hero_pugna",
            caster_pos: [-250, 0],
            victim_pos: Some([180, 0]),
            all_vision: true,
            recorded_ticks: 70,
        },
        |_, _| {},
        |c, _| {
            let slot = slot_of(unit_by_key(c, "npc_dota_hero_pugna"), "pugna_nether_ward");
            order(c, Action::Cast(slot, Target::Pos(vec2_stage([-80, 0]))));
        },
        |tick, _, v| {
            if tick == 24 {
                let slot = slot_of(unit_by_key(v, VICTIM), "axe_berserkers_call");
                order(v, Action::Cast(slot, Target::None));
            }
        },
    )
}

fn record_underlord_fiends_gate() -> Recorded {
    record_custom(
        RecordSetup {
            id: "underlord_fiends_gate",
            caster_key: "npc_dota_hero_abyssal_underlord",
            caster_pos: [-313, 0],
            victim_pos: Some([450, 0]),
            all_vision: true,
            recorded_ticks: 95,
        },
        |_, _| {},
        |c, _| {
            let slot = slot_of(
                unit_by_key(c, "npc_dota_hero_abyssal_underlord"),
                "abyssal_underlord_dark_portal",
            );
            order(c, Action::Cast(slot, Target::Pos(vec2_stage([2200, 0]))));
        },
        |_, _, _| {},
    )
}

fn record_warlock_upheaval() -> Recorded {
    record_custom(
        RecordSetup {
            id: "warlock_upheaval",
            caster_key: "npc_dota_hero_warlock",
            caster_pos: [-350, 0],
            victim_pos: Some([120, 0]),
            all_vision: true,
            recorded_ticks: 75,
        },
        |_, _| {},
        |c, _| {
            let slot = slot_of(unit_by_key(c, "npc_dota_hero_warlock"), "warlock_upheaval");
            order(c, Action::Cast(slot, Target::Pos(vec2_stage([120, 0]))));
        },
        |_, _, _| {},
    )
}

fn record_bane_fiends_grip() -> Recorded {
    record_custom(
        RecordSetup {
            id: "bane_fiends_grip",
            caster_key: "npc_dota_hero_bane",
            caster_pos: [-320, 0],
            victim_pos: Some([80, 0]),
            all_vision: true,
            recorded_ticks: 90,
        },
        |_, _| {},
        |c, _| {
            let victim = unit_by_key(c, VICTIM).id;
            let slot = slot_of(unit_by_key(c, "npc_dota_hero_bane"), "bane_fiends_grip");
            order(c, Action::Cast(slot, Target::Unit(victim)));
        },
        |_, _, _| {},
    )
}

fn record_item_on_ally(id: &str, item_key: &str) -> Recorded {
    record_custom(
        RecordSetup {
            id,
            caster_key: "npc_dota_hero_sven",
            caster_pos: [-220, 0],
            victim_pos: None,
            all_vision: true,
            recorded_ticks: 45,
        },
        |c, v| {
            setup(
                c,
                Cheat::CreateHero {
                    hero: hero_id(VICTIM),
                    enemy: false,
                    at: vec2_stage([80, 0]),
                },
            );
            give_item(c, v, item_key);
        },
        |c, _| {
            let ally = ally_by_key(c, VICTIM, "npc_dota_hero_sven").id;
            let sven = unit_by_key(c, "npc_dota_hero_sven");
            let slot = item_slot_of(sven, item_key);
            let target = if item_key == "item_pipe" {
                Target::None
            } else {
                Target::Unit(ally)
            };
            order(c, Action::Use(slot, target));
        },
        |_, _, _| {},
    )
}

fn record_abaddon_aphotic_shield() -> Recorded {
    record_custom(
        RecordSetup {
            id: "abaddon_aphotic_shield",
            caster_key: "npc_dota_hero_abaddon",
            caster_pos: [-220, 0],
            victim_pos: None,
            all_vision: true,
            recorded_ticks: 45,
        },
        |c, v| {
            setup(
                c,
                Cheat::CreateHero {
                    hero: hero_id(VICTIM),
                    enemy: false,
                    at: vec2_stage([80, 0]),
                },
            );
            settle(c, v);
        },
        |c, _| {
            let ally = ally_by_key(c, VICTIM, "npc_dota_hero_abaddon").id;
            let ab = unit_by_key(c, "npc_dota_hero_abaddon");
            let slot = slot_of(ab, "abaddon_aphotic_shield");
            order(c, Action::Cast(slot, Target::Unit(ally)));
        },
        |_, _, _| {},
    )
}

fn record_force_item_on_enemy(id: &str, item_key: &str) -> Recorded {
    record_custom(
        RecordSetup {
            id,
            caster_key: "npc_dota_hero_sven",
            caster_pos: [-120, 0],
            victim_pos: Some([120, 0]),
            all_vision: true,
            recorded_ticks: 45,
        },
        |c, v| {
            give_item(c, v, item_key);
            if item_key == "item_force_staff" {
                setup(
                    v,
                    Cheat::SetFacing {
                        target: Target::None,
                        toward: vec2_stage([600, 0]),
                    },
                );
                settle(c, v);
            }
        },
        |c, _| {
            let foe = unit_by_key(c, VICTIM).id;
            let slot = item_slot_of(unit_by_key(c, "npc_dota_hero_sven"), item_key);
            order(c, Action::Use(slot, Target::Unit(foe)));
        },
        |_, _, _| {},
    )
}

fn record_clinkz_skeletons_searing() -> Recorded {
    record_custom(
        RecordSetup {
            id: "clinkz_skeletons_searing",
            caster_key: "npc_dota_hero_clinkz",
            caster_pos: [-250, 0],
            victim_pos: Some([160, 0]),
            all_vision: true,
            recorded_ticks: 105,
        },
        |c, v| {
            setup(c, Cheat::ToggleUpgrade { scepter: true });
            for _ in 0..35 {
                Client::step(c, v);
            }
        },
        |c, _| {
            let slot = slot_of(
                unit_by_key(c, "npc_dota_hero_clinkz"),
                "clinkz_burning_army",
            );
            order(c, Action::Cast(slot, Target::Pos(vec2_stage([-120, 0]))));
        },
        |_, _, _| {},
    )
}

fn record_upgrade_acquire(id: &str, scepter: bool) -> Recorded {
    record_custom(
        RecordSetup {
            id,
            caster_key: "npc_dota_hero_sven",
            caster_pos: [0, 0],
            victim_pos: None,
            all_vision: true,
            recorded_ticks: 45,
        },
        |_, _| {},
        |c, _| {
            setup(c, Cheat::ToggleUpgrade { scepter });
        },
        |_, _, _| {},
    )
}

fn record_scepter_backpack_round_trip() -> Recorded {
    record_custom(
        RecordSetup {
            id: "item_scepter_backpack_round_trip",
            caster_key: "npc_dota_hero_sven",
            caster_pos: [0, 0],
            victim_pos: None,
            all_vision: true,
            recorded_ticks: 255,
        },
        |_, _| {},
        |c, _| {
            let item = dotaoss_core::item_by_key("item_ultimate_scepter").expect("scepter");
            setup(c, Cheat::Item { item });
        },
        |tick, c, _| {
            // Move Scepter to backpack slot 6 (`scepter_active` becomes false), then back to slot 0
            // so the 6-second backpack mute expires around tick 210 (`scepter_active` returns true).
            if tick == 20 {
                let slot = item_slot_of(
                    unit_by_key(c, "npc_dota_hero_sven"),
                    "item_ultimate_scepter",
                );
                order(c, Action::MoveItem(slot, ItemSlot::of::<6>()));
            }
            if tick == 30 {
                order(
                    c,
                    Action::MoveItem(ItemSlot::of::<6>(), ItemSlot::of::<0>()),
                );
            }
        },
    )
}

#[test]
fn opposing_team_sees_fissure() {
    let native = native_harness();
    let _gpu = super::gpu_permit();
    let pack = fx_pack_dir(native);

    let rec_fis = record_custom(
        RecordSetup {
            id: "dire_sees_fissure",
            caster_key: "npc_dota_hero_earthshaker",
            caster_pos: [-250, 0],
            victim_pos: Some([150, 0]),
            all_vision: false,
            recorded_ticks: 45,
        },
        |_, _| {},
        |c, _| {
            let slot = slot_of(
                unit_by_key(c, "npc_dota_hero_earthshaker"),
                "earthshaker_fissure",
            );
            order(c, Action::Cast(slot, Target::Pos(vec2_stage([250, 0]))));
        },
        |_, _, _| {},
    );
    let frames = native
        .capture_batch(&[spec_for(
            "dire_sees_fissure",
            &rec_fis,
            pack,
            800,
            CapturePerspective::Dire,
        )])
        .expect("capture Dire Fissure visibility");
    let has_fissure = frames[0].effects.iter().any(|e| {
        e.root.ends_with("/earthshaker_fissure.vpcf")
            && e.draws
                .iter()
                .any(|d| d.system.ends_with("/earthshaker_fissure.vpcf") && d.count >= 16)
    });
    expect(
        has_fissure,
        Expected::contract(
            "opposing team sees Fissure rock wall when caster is in vision",
            true,
        ),
    );
}

#[test]
fn opposing_team_sees_tornado() {
    let native = native_harness();
    let _gpu = super::gpu_permit();
    let pack = fx_pack_dir(native);

    let rec_torn = record_custom(
        RecordSetup {
            id: "dire_sees_tornado",
            caster_key: "npc_dota_hero_invoker",
            caster_pos: [-250, 0],
            victim_pos: Some([150, 0]),
            all_vision: false,
            recorded_ticks: 45,
        },
        |c, v| invoke_invoker_spell(c, v, ["invoker_quas", "invoker_wex", "invoker_wex"]),
        |c, _| {
            let slot = slot_of(unit_by_key(c, "npc_dota_hero_invoker"), "invoker_tornado");
            order(c, Action::Cast(slot, Target::Pos(vec2_stage([250, 0]))));
        },
        |_, _, _| {},
    );
    let frames = native
        .capture_batch(&[spec_for(
            "dire_sees_tornado",
            &rec_torn,
            pack,
            500,
            CapturePerspective::Dire,
        )])
        .expect("capture Dire Tornado visibility");
    let has_tornado = frames[0]
        .effects
        .iter()
        .any(|e| e.root.ends_with("/invoker_tornado.vpcf"));
    expect(
        has_tornado,
        Expected::contract(
            "opposing team sees Tornado wave when caster is in vision",
            true,
        ),
    );
}

#[test]
fn opposing_team_sees_overwhelming_blink() {
    let native = native_harness();
    let _gpu = super::gpu_permit();
    let pack = fx_pack_dir(native);

    let rec_blink = record_custom(
        RecordSetup {
            id: "dire_sees_overwhelming_blink",
            caster_key: "npc_dota_hero_sven",
            caster_pos: [-250, 0],
            victim_pos: Some([150, 0]),
            all_vision: false,
            recorded_ticks: 35,
        },
        |c, v| give_item(c, v, "item_overwhelming_blink"),
        |c, _| {
            let slot = item_slot_of(
                unit_by_key(c, "npc_dota_hero_sven"),
                "item_overwhelming_blink",
            );
            order(c, Action::Use(slot, Target::Pos(vec2_stage([80, 0]))));
        },
        |_, _, _| {},
    );
    let frames = native
        .capture_batch(&[spec_for(
            "dire_sees_overwhelming_blink",
            &rec_blink,
            pack,
            250,
            CapturePerspective::Dire,
        )])
        .expect("capture Dire Overwhelming Blink visibility");
    let has_blink_burst = frames[0].effects.iter().any(|e| {
        e.root.ends_with("/blink_overwhelming_burst.vpcf")
            && dist2d(stage_xy(e.points[0]), [80.0, 0.0]) < 150.0
    });
    expect(
        has_blink_burst,
        Expected::contract(
            "opposing team sees Overwhelming Blink burst when caster is in vision",
            true,
        ),
    );
}

#[test]
fn withheld_enemy_sun_strike_never_falls_back_to_caster() {
    let native = native_harness();
    let _gpu = super::gpu_permit();
    let pack = fx_pack_dir(native);

    // Enemy Invoker casts Sun Strike while Dire watches without all-vision: `point` is withheld,
    // so zero sun_strike effects may spawn on Invoker's position even at the 1.7s landing window.
    let rec_ss = record_custom(
        RecordSetup {
            id: "enemy_sun_strike_withheld",
            caster_key: "npc_dota_hero_invoker",
            caster_pos: [-250, 0],
            victim_pos: Some([250, 0]),
            all_vision: false,
            recorded_ticks: 85,
        },
        |c, v| invoke_invoker_spell(c, v, ["invoker_exort", "invoker_exort", "invoker_exort"]),
        |c, _| {
            let slot = slot_of(
                unit_by_key(c, "npc_dota_hero_invoker"),
                "invoker_sun_strike",
            );
            order(c, Action::Cast(slot, Target::Pos(vec2_stage([250, 0]))));
        },
        |_, _, _| {},
    );
    let dire_frames: Vec<FrameCapture> = native
        .capture_batch(&[
            spec_for(
                "enemy_sun_strike_withheld",
                &rec_ss,
                pack,
                600,
                CapturePerspective::Dire,
            ),
            spec_for(
                "enemy_sun_strike_withheld",
                &rec_ss,
                pack,
                1900,
                CapturePerspective::Dire,
            ),
        ])
        .expect("capture Dire view");
    if let Some(out) = capture_out_dir() {
        let dir = out.join("fx_mechanisms").join("enemy_sun_strike_withheld");
        fs::create_dir_all(&dir).expect("mkdir");
        save_png(
            &dir.join("01_0600ms_dire.png"),
            VIEWPORT[0],
            VIEWPORT[1],
            &dire_frames[0].rgba8,
        )
        .expect("save png");
        save_png(
            &dir.join("02_1900ms_dire.png"),
            VIEWPORT[0],
            VIEWPORT[1],
            &dire_frames[1].rgba8,
        )
        .expect("save png");
    }
    let ss_on_caster = dire_frames.iter().any(|frame| {
        frame.effects.iter().any(|e| {
            e.root.contains("invoker_sun_strike")
                && dist2d(stage_xy(e.points[0]), [-250.0, 0.0]) < 150.0
        })
    });
    expect(
        ss_on_caster,
        Expected::contract(
            "enemy Sun Strike never falls back to Invoker's position during charge or 1.9s strike when point is withheld",
            false,
        ),
    );
}

#[test]
fn snapfire_mortimer_kisses_never_falls_back_to_caster() {
    let native = native_harness();
    let _gpu = super::gpu_permit();

    let rec_snap = record_snapfire_mortimer_kisses();
    let (_, shots) = film_moments(
        native,
        "snapfire_mortimer_kisses",
        &rec_snap,
        &[1200, 2600, 3400],
    );
    let snap_on_caster = shots.iter().any(|shot| {
        shot.effects.iter().any(|e| {
            (e.root.contains("hero_snapfire_ultimate_impact")
                || e.root.contains("hero_snapfire_ultimate_linger"))
                && dist2d(stage_xy(e.points[0]), [-450.0, 0.0]) < 180.0
        })
    });
    expect(
        snap_on_caster,
        Expected::contract(
            "Snapfire Mortimer Kisses impacts and magma pools never drop on Snapfire herself",
            false,
        ),
    );
}

#[test]
fn invoker_emp_charges_and_detonates_without_legacy_fx() {
    let native = native_harness();
    let _gpu = super::gpu_permit();

    let rec_emp = record_invoker_emp();
    let (_, emp_shots) = film_moments(native, "invoker_emp", &rec_emp, &[1500, 3050]);
    let emp_charge_ok = !emp_shots[0].effects_named("invoker_emp").is_empty();
    let emp_explode_ok = !emp_shots[1].effects_named("invoker_emp_explode").is_empty();
    let emp_no_enigma = emp_shots.iter().all(|s| {
        s.effects
            .iter()
            .all(|e| !e.root.contains("enigma_black_hole"))
    });
    expect(
        (emp_charge_ok, emp_explode_ok, emp_no_enigma),
        Expected::contract(
            "EMP charges visibly at 1.5s, detonates around 2.9s, and has zero borrowed Enigma FX",
            (true, true, true),
        ),
    );
}

#[test]
fn underlord_firestorm_waves_and_two_cast_anchor_isolation() {
    let native = native_harness();
    let _gpu = super::gpu_permit();

    let rec_fs = record_underlord_firestorm();
    let (_, fs_shots) = film_moments(native, "underlord_firestorm", &rec_fs, &[600, 1600, 2600]);
    let fs_waves = fs_shots.iter().all(|s| {
        !s.effects_named("abyssal_underlord_firestorm_wave")
            .is_empty()
    });
    let rec_fs2 = record_custom(
        RecordSetup {
            id: "underlord_firestorm_two_casts",
            caster_key: "npc_dota_hero_abyssal_underlord",
            caster_pos: [-300, 0],
            victim_pos: Some([250, 0]),
            all_vision: true,
            recorded_ticks: 130,
        },
        |_, _| {},
        |c, _| {
            let slot = slot_of(
                unit_by_key(c, "npc_dota_hero_abyssal_underlord"),
                "abyssal_underlord_firestorm",
            );
            order(c, Action::Cast(slot, Target::Pos(vec2_stage([-150, 0]))));
        },
        |tick, c, _| {
            if tick == 42 {
                setup(c, Cheat::Refresh);
            }
            if tick == 45 {
                let slot = slot_of(
                    unit_by_key(c, "npc_dota_hero_abyssal_underlord"),
                    "abyssal_underlord_firestorm",
                );
                order(c, Action::Cast(slot, Target::Pos(vec2_stage([250, 0]))));
            }
        },
    );
    let (_, fs2_shots) = film_moments(
        native,
        "underlord_firestorm_two_casts",
        &rec_fs2,
        &[2400, 3400],
    );
    let second_cast_start = fs2_shots
        .iter()
        .flat_map(|s| s.effects_named("abyssal_underlord_firestorm_wave"))
        .filter(|e| dist2d(stage_xy(e.points[0]), [250.0, 0.0]) < 80.0)
        .map(|e| e.started_micros)
        .min();
    let cast1_wave_started_after_cast2 = second_cast_start.is_some_and(|second_start| {
        fs2_shots.iter().any(|s| {
            s.effects_named("abyssal_underlord_firestorm_wave")
                .iter()
                .any(|e| {
                    e.started_micros > second_start
                        && dist2d(stage_xy(e.points[0]), [-150.0, 0.0]) < 80.0
                })
        })
    });
    expect(
        (
            fs_waves,
            second_cast_start.is_some(),
            cast1_wave_started_after_cast2,
        ),
        Expected::contract(
            "Firestorm emits repeated waves and spawns post-second-cast waves at the first cast origin",
            (true, true, true),
        ),
    );
}

#[test]
fn leshrac_split_earth_shard_renders_brown_spikes_ring_and_survives_scrub() {
    let native = native_harness();
    let _gpu = super::gpu_permit();
    let pack = fx_pack_dir(native);

    let rec_lesh = record_leshrac_split_earth_shard();
    let (lesh_before, lesh_shots) = film_moments(
        native,
        "leshrac_split_earth_shard",
        &rec_lesh,
        &[1150, 2600, 6200],
    );
    let lesh_rock_spikes = lesh_shots[0]
        .effects_named("leshrac_split_earth")
        .iter()
        .any(|e| {
            e.draws.iter().any(|d| {
                d.system.contains("split_earth")
                    && d.primitive == gemdota_testkit::capture::EffectPrimitive::Models
                    && d.count >= 30
            })
        });
    let lesh_shard_zone = !lesh_shots[1]
        .effects_named("leshrac_split_earth_aoe")
        .is_empty();
    let lesh_shard_pulse = !lesh_shots[2]
        .effects_named("leshrac_split_earth")
        .is_empty();

    // Direct spike colour & lava visibility check on the 2600ms frame (brown rock spikes, not olive
    // green, and clear fiery orange lava between spikes).
    let mut spike_sum = [0.0_f64; 3];
    let mut spike_px = 0usize;
    let mut lava_px = 0usize;
    let w = VIEWPORT[0] as usize;
    for y in 120..760 {
        for x in 240..1680 {
            let i = (y * w + x) * 4;
            let a = [
                lesh_shots[1].pixels[i] as i32,
                lesh_shots[1].pixels[i + 1] as i32,
                lesh_shots[1].pixels[i + 2] as i32,
            ];
            let b = [
                lesh_before.pixels[i] as i32,
                lesh_before.pixels[i + 1] as i32,
                lesh_before.pixels[i + 2] as i32,
            ];
            let chg = (a[0] - b[0])
                .abs()
                .max((a[1] - b[1]).abs())
                .max((a[2] - b[2]).abs())
                > 20;
            if !chg {
                continue;
            }
            if a[0] > 160 && a[0] - a[2] > 60 {
                lava_px += 1;
            }
            if (35..150).contains(&a[0]) && a[1] < 120 && a[2] < 65 {
                spike_px += 1;
                spike_sum[0] += f64::from(a[0]);
                spike_sum[1] += f64::from(a[1]);
                spike_sum[2] += f64::from(a[2]);
            }
        }
    }
    let spike_mean = if spike_px > 0 {
        spike_sum.map(|s| s / spike_px as f64)
    } else {
        [0.0; 3]
    };
    let spikes_are_brown = spike_px >= 10_000
        && (spike_mean[0] - spike_mean[1]) >= 15.0
        && (spike_mean[1] - spike_mean[2]) >= 15.0;
    let lava_visible = lava_px >= 5_000;

    // Scrub forward past 4s then back to 2.6s: live Shard ground zone must remain present.
    let mut scrub_viewer = Viewer::with_screen(
        native,
        &spec_before("leshrac_split_earth_scrub", &rec_lesh, pack),
        STAGE,
        [640, 360],
    );
    let spec_late = spec_for(
        "leshrac_split_earth_scrub",
        &rec_lesh,
        pack,
        4200,
        CapturePerspective::Spectator,
    );
    let spec_mid = spec_for(
        "leshrac_split_earth_scrub",
        &rec_lesh,
        pack,
        2600,
        CapturePerspective::Spectator,
    );
    scrub_viewer.seek(spec_late.play_from_tick.expect("lead"));
    scrub_viewer.film_to(&spec_late, |_| {});
    scrub_viewer.seek(spec_mid.tick.saturating_sub(15));
    scrub_viewer.play_to(spec_mid.tick, false);
    let scrub_keeps_zone = scrub_viewer
        .presenter
        .effect_snapshots()
        .iter()
        .any(|e| e.root.ends_with("/leshrac_split_earth_aoe.vpcf"));
    expect(
        (
            lesh_rock_spikes,
            lesh_shard_zone,
            lesh_shard_pulse,
            spikes_are_brown,
            lava_visible,
            scrub_keeps_zone,
        ),
        Expected::contract(
            "Split Earth renders >=30 brown rock spike models with visible lava, Shard expanding ring, repeat pulse, and survives replay scrub",
            (true, true, true, true, true, true),
        ),
    );
}

#[test]
fn muerta_the_calling_orbits_four_drawn_ghosts_ccw_and_accelerating() {
    let native = native_harness();
    let _gpu = super::gpu_permit();

    let rec_muerta = record_muerta_the_calling();
    let (_, mu_shots) = film_moments(
        native,
        "muerta_the_calling",
        &rec_muerta,
        &[400, 1200, 2400],
    );
    let ring_ok = !mu_shots[0].effects_named("muerta_calling_aoe").is_empty();
    let rev0 = mu_shots[0].effects_named("muerta_calling");
    let rev1 = mu_shots[1].effects_named("muerta_calling");
    let rev2 = mu_shots[2].effects_named("muerta_calling");
    let center = [100.0_f32, 0.0_f32];
    let angle_of_xy = |p: [f32; 2]| (p[1] - center[1]).atan2(p[0] - center[0]);
    let delta_ccw = |a: f32, b: f32| {
        let mut d = b - a;
        while d <= -std::f32::consts::PI {
            d += std::f32::consts::TAU;
        }
        while d > std::f32::consts::PI {
            d -= std::f32::consts::TAU;
        }
        d
    };
    let drawn_ghosts = |shot: &Captured| -> Vec<[f32; 2]> {
        shot.drawn_models
            .iter()
            .filter(|(sys, _)| sys.contains("muerta_calling"))
            .map(|&(_, pos)| stage_xy(pos))
            .collect()
    };
    let ghosts_follow_cp = |shot: &Captured, revs: &[&EffectSnapshot]| {
        let drawn = drawn_ghosts(shot);
        drawn.len() == 4
            && revs.len() == 4
            && revs.iter().all(|e| {
                let cp = stage_xy(e.points[0]);
                drawn.iter().any(|&g| dist2d(g, cp) < 25.0)
            })
    };
    let drawn_0 = drawn_ghosts(&mu_shots[0]);
    let drawn_1 = drawn_ghosts(&mu_shots[1]);
    let drawn_2 = drawn_ghosts(&mu_shots[2]);
    let all_three_follow = ghosts_follow_cp(&mu_shots[0], &rev0)
        && ghosts_follow_cp(&mu_shots[1], &rev1)
        && ghosts_follow_cp(&mu_shots[2], &rev2);
    let nearest_drawn = |cp: [f32; 2], drawn: &[[f32; 2]]| {
        drawn
            .iter()
            .copied()
            .min_by(|a, b| dist2d(*a, cp).total_cmp(&dist2d(*b, cp)))
            .expect("drawn ghost")
    };
    let drawn_ccw_and_accel = all_three_follow && {
        let g0 = nearest_drawn(stage_xy(rev0[0].points[0]), &drawn_0);
        let g1 = nearest_drawn(stage_xy(rev1[0].points[0]), &drawn_1);
        let g2 = nearest_drawn(stage_xy(rev2[0].points[0]), &drawn_2);
        let d01 = delta_ccw(angle_of_xy(g0), angle_of_xy(g1));
        let d12 = delta_ccw(angle_of_xy(g1), angle_of_xy(g2));
        let omega_early = d01 / 0.8;
        let omega_late = d12 / 1.2;
        let r0 = dist2d(g0, center);
        (420.0..=500.0).contains(&r0) && d01 > 0.15 && d12 > 0.6 && omega_late > omega_early * 1.35
    };
    expect(
        (
            ring_ok,
            drawn_0.len(),
            all_three_follow,
            drawn_ccw_and_accel,
        ),
        Expected::contract(
            "Muerta The Calling draws 4 revenant models tracking their CCW accelerating orbit at 0.4s, 1.2s, and 2.4s",
            (true, 4, true, true),
        ),
    );
}

#[test]
fn invoker_tornado_renders() {
    let native = native_harness();
    let _gpu = super::gpu_permit();

    let rec_torn = record_invoker_tornado();
    let (_, t_shots) = film_moments(native, "invoker_tornado", &rec_torn, &[450, 950]);
    expect(
        !t_shots[0].effects_named("invoker_tornado").is_empty(),
        Expected::contract("Invoker Tornado wave renders", true),
    );
}

#[test]
fn invoker_deafening_blast_renders() {
    let native = native_harness();
    let _gpu = super::gpu_permit();

    let rec_blast = record_invoker_deafening_blast();
    let (_, b_shots) = film_moments(native, "invoker_deafening_blast", &rec_blast, &[350, 750]);
    expect(
        !b_shots[0]
            .effects_named("invoker_deafening_blast")
            .is_empty(),
        Expected::contract("Invoker Deafening Blast wave renders", true),
    );
}

#[test]
fn invoker_chaos_meteor_rolls_and_crumbles() {
    let native = native_harness();
    let _gpu = super::gpu_permit();

    // Wex rank 1: rolling boulder at 2100ms and crumble end-cap at 3050ms/3500ms.
    let rec_met = record_invoker_chaos_meteor();
    let (_, m_shots) = film_moments(
        native,
        "invoker_chaos_meteor",
        &rec_met,
        &[2100, 3050, 3500],
    );
    let m_roll = m_shots[0]
        .effects_named("invoker_chaos_meteor")
        .iter()
        .any(|e| {
            e.draws
                .iter()
                .any(|d| d.system.ends_with("/invoker_chaos_meteor.vpcf") && d.count >= 1)
        });
    let m_crumble = m_shots[1..].iter().any(|s| {
        s.effects_named("invoker_chaos_meteor").iter().any(|e| {
            e.draws
                .iter()
                .any(|d| d.system.ends_with("/invoker_chaos_meteor_crumble.vpcf") && d.count >= 1)
        })
    });
    expect(
        (m_roll, m_crumble),
        Expected::contract(
            "Chaos Meteor rolls and plays its crumble end-cap",
            (true, true),
        ),
    );
}

#[test]
fn snapfire_mortimer_kisses_arcs_and_lingers() {
    let native = native_harness();
    let _gpu = super::gpu_permit();

    let rec_snap = record_snapfire_mortimer_kisses();
    let (_, s_shots) = film_moments(native, "snapfire_mortimer_kisses", &rec_snap, &[650, 1800]);
    let s_blob = !s_shots[0]
        .effects_named("snapfire_lizard_blobs_arced")
        .is_empty();
    let s_ground = !s_shots[1]
        .effects_named("hero_snapfire_ultimate_linger")
        .is_empty();
    expect(
        (s_blob, s_ground),
        Expected::contract(
            "Snapfire Mortimer Kisses launches arced blobs and leaves magma linger",
            (true, true),
        ),
    );
}

#[test]
fn moving_blob_holds_fixed_mesh_budget_over_300_frames() {
    let native = native_harness();
    let _gpu = super::gpu_permit();
    let pack = fx_pack_dir(native);

    let rec_snap = record_custom(
        RecordSetup {
            id: "snapfire_blob_budget",
            caster_key: "npc_dota_hero_snapfire",
            caster_pos: [-450, 0],
            victim_pos: Some([350, 0]),
            all_vision: true,
            recorded_ticks: 245,
        },
        |_, _| {},
        |c, _| {
            let slot = slot_of(
                unit_by_key(c, "npc_dota_hero_snapfire"),
                "snapfire_mortimer_kisses",
            );
            order(c, Action::Cast(slot, Target::Pos(vec2_stage([350, 0]))));
        },
        |_, _, _| {},
    );
    let before_spec = spec_before("snapfire_blob_budget", &rec_snap, pack);
    let mut viewer = Viewer::with_screen(native, &before_spec, STAGE, [640, 360]);
    viewer.seek(before_spec.play_from_tick.expect("lead tick"));
    viewer.film_to(&before_spec, |_| {});
    let baseline_models = viewer.presenter.resident_model_count();
    let baseline_budget = viewer
        .presenter
        .available_budget()
        .expect("residency budget");

    let mut total_frames = 0usize;
    let mut frames_with_blobs = 0usize;
    let mut peak_blobs = 0usize;
    let mut peak_models = baseline_models;
    let mut min_buckets = baseline_budget.remaining_buckets;
    let mut min_payload = baseline_budget.remaining_payload_bytes;

    let end_spec = spec_for(
        "snapfire_blob_budget",
        &rec_snap,
        pack,
        3500,
        CapturePerspective::Spectator,
    );
    viewer.film_to(&end_spec, |presenter| {
        total_frames += 1;
        let blobs = presenter.resident_blob_count();
        if blobs > 0 {
            frames_with_blobs += 1;
        }
        peak_blobs = peak_blobs.max(blobs);
        peak_models = peak_models.max(presenter.resident_model_count());
        if let Some(budget) = presenter.available_budget() {
            min_buckets = min_buckets.min(budget.remaining_buckets);
            min_payload = min_payload.min(budget.remaining_payload_bytes);
        }
    });

    // Advance past the full 6.0s Mortimer Kisses duration and final glob impact/drain so every
    // blob emitter ends and all resident blob pools are reaped back to zero.
    let done_spec = spec_for(
        "snapfire_blob_budget_done",
        &rec_snap,
        pack,
        7800,
        CapturePerspective::Spectator,
    );
    viewer.film_to(&done_spec, |_| {});
    let remaining_blobs_after_end = viewer.presenter.resident_blob_count();

    let model_growth = peak_models.saturating_sub(baseline_models);
    let bucket_drop = baseline_budget
        .remaining_buckets
        .saturating_sub(min_buckets);
    let payload_drop = baseline_budget
        .remaining_payload_bytes
        .saturating_sub(min_payload);
    expect(
        (
            total_frames >= 300,
            frames_with_blobs >= 300,
            peak_blobs <= 8,
            model_growth <= 12,
            bucket_drop <= 16,
            payload_drop <= 12 << 20,
            remaining_blobs_after_end == 0,
        ),
        Expected::contract(
            "moving blobs update in place and reap cleanly across >=300 frames with bounded models, draw buckets, and GPU memory",
            (true, true, true, true, true, true, true),
        ),
    );
}

#[test]
fn earthshaker_fissure_and_shard_aftershock_render() {
    let native = native_harness();
    let _gpu = super::gpu_permit();

    let rec_es = record_earthshaker_fissure_shard();
    let (_, es_shots) = film_moments(native, "earthshaker_fissure_shard", &rec_es, &[950, 2000]);
    let fis = es_shots[0].effects_named("earthshaker_fissure");
    let fis_len = fis.first().map_or(0.0, |e| {
        dist2d(stage_xy(e.points[0]), stage_xy(e.points[1]))
    });
    let fis_has_rock_models = |shot: &Captured| {
        shot.effects_named("earthshaker_fissure")
            .first()
            .is_some_and(|e| {
                e.draws
                    .iter()
                    .any(|d| d.system.ends_with("/earthshaker_fissure.vpcf") && d.count >= 16)
            })
    };
    let aftershocks = es_shots[1].effects_named("earthshaker_aftershock");
    expect(
        (
            fis_len > 900.0,
            fis_has_rock_models(&es_shots[0]),
            fis_has_rock_models(&es_shots[1]),
            aftershocks.len() >= 3,
        ),
        Expected::contract(
            "Fissure spans full cast length, keeps 24 rock models past Shard Totem, and pulses Aftershock",
            (true, true, true, true),
        ),
    );
}

#[test]
fn dark_seer_wall_rotates_perpendicular_to_cast_direction() {
    let native = native_harness();
    let _gpu = super::gpu_permit();

    let rec_east = record_dark_seer_wall("dark_seer_wall_east", [150, 0]);
    let (_, east_shots) = film_moments(native, "dark_seer_wall_east", &rec_east, &[550]);
    let rec_north = record_dark_seer_wall("dark_seer_wall_north", [-300, 350]);
    let (_, north_shots) = film_moments(native, "dark_seer_wall_north", &rec_north, &[550]);
    let wall_dir = |shot: &Captured| {
        let w = shot
            .effects_named("dark_seer_wall_of_replica")
            .into_iter()
            .next()
            .expect("wall effect");
        let a = stage_xy(w.points[0]);
        let b = stage_xy(w.points[1]);
        let dx = b[0] - a[0];
        let dy = b[1] - a[1];
        let len = (dx * dx + dy * dy).sqrt();
        ([dx / len.max(1.0), dy / len.max(1.0)], len)
    };
    let (dir_e, len_e) = wall_dir(&east_shots[0]);
    let (dir_n, len_n) = wall_dir(&north_shots[0]);
    let dot = (dir_e[0] * dir_n[0] + dir_e[1] * dir_n[1]).abs();
    expect(
        (len_e > 900.0, len_n > 900.0, dot < 0.25),
        Expected::contract(
            "Wall of Replica spans full width and rotates 90 degrees between East and North casts",
            (true, true, true),
        ),
    );
}

#[test]
fn invoker_ice_wall_renders_solid_blue_grey_metaball_body() {
    let native = native_harness();
    let _gpu = super::gpu_permit();

    let rec_ice = record_invoker_ice_wall();
    let (ice_before, ice_shots) = film_moments(native, "invoker_ice_wall", &rec_ice, &[650]);
    let ice_wall = ice_shots[0].effects_named("invoker_ice_wall");
    let ice_len = ice_wall.first().map_or(0.0, |e| {
        dist2d(stage_xy(e.points[0]), stage_xy(e.points[1]))
    });
    let ice_has_blobs = ice_wall.iter().any(|e| {
        e.draws
            .iter()
            .any(|d| d.system.ends_with("/invoker_ice_wall.vpcf") && d.count >= 40)
    });

    // Direct Ice Wall colour check over changed 8x8 squares: solid blue-grey glass close to build
    // 7029 (+18, +16, +50), rejecting washed-out white (+30, +36, +69).
    let before_pic = of_pixels(VIEWPORT, &ice_before.pixels);
    let after_pic = of_pixels(VIEWPORT, &ice_shots[0].pixels);
    let mut sum = [0.0_f64; 3];
    let mut changed_squares = 0usize;
    for (a, b) in after_pic.iter().zip(&before_pic) {
        let d = [a[0] - b[0], a[1] - b[1], a[2] - b[2]];
        if d[0].abs().max(d[1].abs()).max(d[2].abs()) > 16.0 {
            changed_squares += 1;
            sum[0] += f64::from(d[0]);
            sum[1] += f64::from(d[1]);
            sum[2] += f64::from(d[2]);
        }
    }
    let mean = if changed_squares > 0 {
        sum.map(|v| v / changed_squares as f64)
    } else {
        [0.0; 3]
    };
    let blue_grey_glass = changed_squares >= 700
        && (0.0..=26.0).contains(&mean[0])
        && (6.0..=28.0).contains(&mean[1])
        && (38.0..=62.0).contains(&mean[2])
        && (mean[2] - mean[1]) >= 22.0;
    expect(
        (ice_len > 700.0, ice_has_blobs, blue_grey_glass),
        Expected::contract(
            "Invoker Ice Wall spans perpendicular with >=40 metaball blobs and solid blue-grey glass colour",
            (true, true, true),
        ),
    );
}

#[test]
fn luna_lunar_orbit_expands_and_orbits_clockwise() {
    let native = native_harness();
    let _gpu = super::gpu_permit();

    let rec_lo = record_luna_lunar_orbit();
    let (_, lo_shots) = film_moments(native, "luna_lunar_orbit", &rec_lo, &[300, 900]);
    let g0 = lo_shots[0].effects_named("luna_moon_glaive_shield");
    let g1 = lo_shots[1].effects_named("luna_moon_glaive_shield");
    let luna_origin = [0.0_f32, 0.0_f32];
    let orbit_kinematics_ok = g0.len() == 4 && g1.len() == 4 && {
        let r0 = dist2d(stage_xy(g0[0].points[0]), luna_origin);
        let r1 = dist2d(stage_xy(g1[0].points[0]), luna_origin);
        let a0 = stage_xy(g0[0].points[0])[1].atan2(stage_xy(g0[0].points[0])[0]);
        let a1 = stage_xy(g1[0].points[0])[1].atan2(stage_xy(g1[0].points[0])[0]);
        let mut cw = a0 - a1;
        while cw < 0.0 {
            cw += std::f32::consts::TAU;
        }
        (75.0..=195.0).contains(&r0)
            && (220.0..=275.0).contains(&r1)
            && r1 > r0 + 50.0
            && (0.8..=2.0).contains(&cw)
    };
    expect(
        (g0.len(), orbit_kinematics_ok),
        Expected::contract(
            "Luna Lunar Orbit spawns 4 glaives expanding outward to 250u and orbiting clockwise",
            (4, true),
        ),
    );
}

#[test]
fn luna_aghs_ally_eclipse_tracks_ally_and_strikes_foes() {
    let native = native_harness();
    let _gpu = super::gpu_permit();

    let rec_ec = record_luna_eclipse_aghs_ally();
    let (_, ec_shots) = film_moments(native, "luna_eclipse_aghs_ally", &rec_ec, &[750, 1750]);
    let ec0 = ec_shots[0].effects_named("luna_eclipse_cast");
    let ec1 = ec_shots[1].effects_named("luna_eclipse_cast");
    let tracked = ec0.len() == 1
        && ec1.len() == 1
        && dist2d(stage_xy(ec0[0].points[0]), stage_xy(ec1[0].points[0])) > 80.0;
    let beams = ec_shots
        .iter()
        .any(|s| !s.effects_named("luna_lucent_beam").is_empty());
    expect(
        (tracked, beams),
        Expected::contract(
            "Aghs ally Eclipse follows the moving ally host and triggers Lucent Beam hits",
            (true, true),
        ),
    );
}

#[test]
fn mirana_starstorm_launches_primary_and_secondary_stars_on_foes() {
    let native = native_harness();
    let _gpu = super::gpu_permit();

    let rec_mir = record_mirana_starstorm();
    let (_, mir_shots) = film_moments(native, "mirana_starstorm", &rec_mir, &[550, 1350]);
    let early_stars = mir_shots[0].effects_named("mirana_starfall_attack");
    let late_stars = mir_shots[1].effects_named("mirana_starfall_attack");
    let primary_started = early_stars.iter().map(|e| e.started_micros).min();
    let early_on_enemy = !early_stars.is_empty()
        && early_stars
            .iter()
            .all(|e| dist2d(stage_xy(e.points[0]), [120.0, 0.0]) < 120.0);
    let secondary_on_enemy = primary_started.is_some_and(|first| {
        late_stars.iter().any(|e| {
            e.started_micros > first && dist2d(stage_xy(e.points[0]), [120.0, 0.0]) < 120.0
        })
    });
    expect(
        (early_on_enemy, secondary_on_enemy),
        Expected::contract(
            "Mirana Starstorm launches primary falling star at cast and secondary star at 1350ms on enemy targets",
            (true, true),
        ),
    );
}

#[test]
fn dark_seer_ion_shell_renders_on_ally_with_body_hugging_radius() {
    let native = native_harness();
    let _gpu = super::gpu_permit();

    let rec_ion = record_dark_seer_ion_shell();
    let (_, ion_shots) = film_moments(native, "dark_seer_ion_shell", &rec_ion, &[700]);
    let ion = ion_shots[0].effects_named("dark_seer_ion_shell");
    let ion_ok = ion.first().is_some_and(|e| {
        (50.0..=90.0).contains(&e.points[1][0]) && dist2d(stage_xy(e.points[0]), [50.0, 0.0]) < 80.0
    });
    expect(
        ion_ok,
        Expected::contract(
            "Dark Seer Ion Shell renders on ally Axe with body-hugging CP1 radius matching build 7029",
            true,
        ),
    );
}

#[test]
fn pugna_nether_ward_renders_ambient_and_zaps_enemy_caster() {
    let native = native_harness();
    let _gpu = super::gpu_permit();

    let rec_ward = record_pugna_nether_ward();
    let (_, ward_shots) = film_moments(native, "pugna_nether_ward", &rec_ward, &[500, 1300]);
    let has_single_ambient = ward_shots[0].effects_named("pugna_ward_ambient").len() == 1;
    let zap = ward_shots[1].effects_named("pugna_ward_attack_medium");
    let zap_from_ward = zap.first().is_some_and(|e| {
        dist2d(stage_xy(e.points[0]), [-80.0, 0.0]) < 180.0
            && dist2d(stage_xy(e.points[1]), [180.0, 0.0]) < 180.0
    });
    expect(
        (has_single_ambient, zap_from_ward),
        Expected::contract(
            "Pugna Nether Ward renders exactly one ambient FX instance and zaps enemy spellcaster from ward to target",
            (true, true),
        ),
    );
}

#[test]
fn underlord_fiends_gate_renders_both_portals_without_tombstone() {
    let native = native_harness();
    let _gpu = super::gpu_permit();

    let rec_gate = record_underlord_fiends_gate();
    let (_, g_shots) = film_moments(native, "underlord_fiends_gate", &rec_gate, &[1600]);
    let entry_portals = g_shots[0].effects_named("abbysal_underlord_portal_ambient");
    let pack = fx_pack_dir(native);
    let mut exit_spec = spec_for(
        "underlord_fiends_gate_exit",
        &rec_gate,
        pack,
        1600,
        CapturePerspective::Spectator,
    );
    exit_spec.camera = CameraTarget::FocusPoint(on_stage([2200, 0]));
    let exit_frame = native
        .capture_batch(&[exit_spec])
        .expect("capture exit portal")
        .into_iter()
        .next()
        .expect("exit frame");
    if let Some(out) = capture_out_dir() {
        let p = out
            .join("fx_mechanisms")
            .join("underlord_fiends_gate")
            .join("02_1600ms_exit.png");
        fs::create_dir_all(p.parent().expect("dir")).expect("mkdir");
        save_png(&p, VIEWPORT[0], VIEWPORT[1], &exit_frame.rgba8).expect("save png");
    }
    let exit_portals: Vec<_> = exit_frame
        .effects
        .iter()
        .filter(|e| e.root.ends_with("/abbysal_underlord_portal_ambient.vpcf"))
        .collect();
    let max_sep = entry_portals
        .iter()
        .flat_map(|a| {
            exit_portals
                .iter()
                .map(move |b| dist2d(stage_xy(a.points[0]), stage_xy(b.points[0])))
        })
        .fold(0.0_f32, f32::max);
    let distinct_pair = !entry_portals.is_empty() && !exit_portals.is_empty() && max_sep > 1800.0;
    let no_tombstone = g_shots[0]
        .effects
        .iter()
        .chain(&exit_frame.effects)
        .all(|e| !e.root.contains("undying_tombstone"));
    expect(
        (
            !entry_portals.is_empty(),
            !exit_portals.is_empty(),
            distinct_pair,
            no_tombstone,
        ),
        Expected::contract(
            "Underlord Fiend's Gate renders both caster and destination portals cleanly",
            (true, true, true, true),
        ),
    );
}

#[test]
fn warlock_upheaval_renders_ground_pool() {
    let native = native_harness();
    let _gpu = super::gpu_permit();

    let rec_uph = record_warlock_upheaval();
    let (_, u_shots) = film_moments(native, "warlock_upheaval", &rec_uph, &[1200]);
    expect(
        !u_shots[0].effects_named("warlock_upheaval").is_empty(),
        Expected::contract("Warlock Upheaval renders its ground AoE pool cleanly", true),
    );
}

#[test]
fn bane_fiends_grip_renders_rising_animated_hands() {
    let native = native_harness();
    let _gpu = super::gpu_permit();

    let rec = record_bane_fiends_grip();
    let (_, shots) = film_moments(native, "bane_fiends_grip", &rec, &[1200]);
    let hands: Vec<(f32, bool)> = shots[0]
        .drawn_model_peaks
        .iter()
        .filter(|(sys, _, _)| sys.ends_with("/bane_fiendsgrip_hands.vpcf"))
        .map(|(_, height, animated)| (*height, *animated))
        .collect();
    let animated_hands = hands.iter().filter(|(_, anim)| *anim).count();
    let risen_hands = hands.iter().filter(|(h, anim)| *anim && *h >= 80.0).count();
    let max_above_ground = hands
        .iter()
        .map(|(h, _)| *h)
        .fold(f32::NEG_INFINITY, f32::max);
    expect(
        (
            animated_hands >= 3,
            risen_hands >= 3,
            (80.0..=160.0).contains(&max_above_ground),
        ),
        Expected::contract(
            "Bane Fiend's Grip renders >= 3 animated grip hands rising >= 80 units above terrain (80..=160 u relative to ground)",
            (true, true, true),
        ),
    );
}

#[test]
fn item_lotus_orb_renders_body_centered_shield() {
    let native = native_harness();
    let _gpu = super::gpu_permit();

    let rec_lotus = record_item_on_ally("item_lotus_orb", "item_lotus_orb");
    let (_, ls) = film_moments(native, "item_lotus_orb", &rec_lotus, &[500]);
    let lotus_ok = ls[0]
        .effects_named("lotus_orb_shield")
        .first()
        .is_some_and(|e| {
            e.points[0][2] > 160.0 && dist2d(stage_xy(e.points[0]), [80.0, 0.0]) < 80.0
        });
    expect(
        lotus_ok,
        Expected::contract("Lotus Orb renders body-centered shield on ally Axe", true),
    );
}

#[test]
fn item_pavise_renders_physical_barrier_on_ally() {
    let native = native_harness();
    let _gpu = super::gpu_permit();

    let rec_pavise = record_item_on_ally("item_pavise", "item_pavise");
    let (_, ps) = film_moments(native, "item_pavise", &rec_pavise, &[500]);
    let pavise_ok = ps[0]
        .effects_named("pavise_friend")
        .first()
        .is_some_and(|e| dist2d(stage_xy(e.points[1]), [80.0, 0.0]) < 80.0);
    expect(
        pavise_ok,
        Expected::contract("Pavise renders physical barrier on ally Axe", true),
    );
}

#[test]
fn item_pipe_renders_barrier_dome_on_allies() {
    let native = native_harness();
    let _gpu = super::gpu_permit();

    let rec_pipe = record_item_on_ally("item_pipe", "item_pipe");
    let (_, pis) = film_moments(native, "item_pipe", &rec_pipe, &[500, 1000]);
    let pipes = pis[1].effects_named("pipe_of_insight_v2");
    let sized_ok = !pipes.is_empty()
        && pipes
            .iter()
            .all(|e| (80.0..=100.0).contains(&e.points[2][0]));
    let on_ally = pipes
        .iter()
        .any(|e| dist2d(stage_xy(e.points[1]), [80.0, 0.0]) < 80.0);
    expect(
        (sized_ok, on_ally),
        Expected::contract(
            "Pipe of Insight renders ~90u magic barrier domes on caster and ally Axe",
            (true, true),
        ),
    );
}

#[test]
fn item_glimmer_cape_renders_cloak_barrier_on_ally() {
    let native = native_harness();
    let _gpu = super::gpu_permit();

    let rec_glim = record_item_on_ally("item_glimmer_cape", "item_glimmer_cape");
    let (_, gs) = film_moments(native, "item_glimmer_cape", &rec_glim, &[350]);
    let glim_ok = gs[0]
        .effects_named("glimmer_cape_initial")
        .first()
        .is_some_and(|e| dist2d(stage_xy(e.points[1]), [80.0, 0.0]) < 80.0);
    expect(
        glim_ok,
        Expected::contract("Glimmer Cape renders cloak barrier on ally Axe", true),
    );
}

#[test]
fn item_solar_crest_renders_emblem_and_barrier_on_ally() {
    let native = native_harness();
    let _gpu = super::gpu_permit();

    let rec_solar = record_item_on_ally("item_solar_crest", "item_solar_crest");
    let (_, ss) = film_moments(native, "item_solar_crest", &rec_solar, &[500]);
    let solar_ok = !ss[0].effects_named("star_emblem_friend").is_empty()
        && !ss[0].effects_named("pavise_friend").is_empty();
    expect(
        solar_ok,
        Expected::contract(
            "Solar Crest renders both emblem and physical barrier on ally Axe",
            true,
        ),
    );
}

#[test]
fn abaddon_aphotic_shield_renders_sphere_and_plasma_trails_on_ally() {
    let native = native_harness();
    let _gpu = super::gpu_permit();

    let rec_aph = record_abaddon_aphotic_shield();
    let (_, ashot) = film_moments(native, "abaddon_aphotic_shield", &rec_aph, &[500]);
    let aph_ok = ashot[0]
        .effects_named("abaddon_aphotic_shield")
        .first()
        .is_some_and(|e| {
            dist2d(stage_xy(e.points[0]), [80.0, 0.0]) < 80.0
                && e.points[1][0] >= 70.0
                && e.points[1][2] >= 0.5
                && e.draws
                    .iter()
                    .any(|d| d.system.ends_with("/abaddon_aphotic_shield_b.vpcf") && d.count >= 8)
        });
    expect(
        aph_ok,
        Expected::contract(
            "Aphotic Shield renders sphere and active plasma trails on ally Axe",
            true,
        ),
    );
}

#[test]
fn item_force_staff_renders_push_trail() {
    let native = native_harness();
    let _gpu = super::gpu_permit();

    let rec_fs = record_force_item_on_enemy("item_force_staff", "item_force_staff");
    let (_, fss) = film_moments(native, "item_force_staff", &rec_fs, &[250]);
    expect(
        fss[0].effects_named("force_staff").len(),
        Expected::contract("Force Staff trails the pushed target", 1),
    );
}

#[test]
fn item_hurricane_pike_renders_dual_push_trails() {
    let native = native_harness();
    let _gpu = super::gpu_permit();

    let rec_hp = record_force_item_on_enemy("item_hurricane_pike", "item_hurricane_pike");
    let (_, hps) = film_moments(native, "item_hurricane_pike", &rec_hp, &[250]);
    let hp_trails = hps[0].effects_named("force_staff");
    let hp_ok = hp_trails.len() == 2
        && dist2d(
            stage_xy(hp_trails[0].points[0]),
            stage_xy(hp_trails[1].points[0]),
        ) > 180.0;
    expect(
        hp_ok,
        Expected::contract("Hurricane Pike trails both caster and enemy", true),
    );
}

#[test]
fn clinkz_skeleton_archers_fire_searing_arrows() {
    let native = native_harness();
    let _gpu = super::gpu_permit();

    let rec_clinkz = record_clinkz_skeletons_searing();
    let (_, cs) = film_moments(
        native,
        "clinkz_skeletons_searing",
        &rec_clinkz,
        &[900, 1200, 1500],
    );
    let searing = cs
        .iter()
        .any(|s| !s.effects_named("clinkz_searing_arrow").is_empty());
    expect(
        searing,
        Expected::contract(
            "Clinkz Skeleton Archers fire Searing Arrows projectile FX",
            true,
        ),
    );
}

#[test]
fn aghanims_scepter_fires_once_without_backpack_replay() {
    let native = native_harness();
    let _gpu = super::gpu_permit();

    let rec_scep = record_upgrade_acquire("item_aghanims_scepter_acquire", true);
    let (_, scs) = film_moments(native, "item_aghanims_scepter_acquire", &rec_scep, &[500]);
    let scep_single = scs[0].effects_named("scepter_aura").len() == 1;

    let rec_bp = record_scepter_backpack_round_trip();
    let (_, bps) = film_moments(
        native,
        "item_scepter_backpack_round_trip",
        &rec_bp,
        &[500, 7500],
    );
    let bp_initial = bps[0].effects_named("scepter_aura");
    let bp_initial_one = bp_initial.len() == 1;
    let first_started = bp_initial.first().map(|e| e.started_micros);
    let bp_no_refire = first_started.is_some_and(|first| {
        !bps[1]
            .effects_named("scepter_aura")
            .iter()
            .any(|e| e.started_micros > first)
    });
    expect(
        (scep_single, bp_initial_one, bp_no_refire),
        Expected::contract(
            "Scepter fires one aura on first acquisition and never replays after backpack round-trip",
            (true, true, true),
        ),
    );
}

#[test]
fn aghanims_shard_acquire_emits_no_world_beam() {
    let native = native_harness();
    let _gpu = super::gpu_permit();

    let rec_shd = record_upgrade_acquire("item_aghanims_shard_acquire", false);
    let (_, shs) = film_moments(native, "item_aghanims_shard_acquire", &rec_shd, &[500]);
    expect(
        shs[0].effects_named("aghanims_shard").is_empty(),
        Expected::contract(
            "Aghanim's Shard acquisition emits zero world beam matching build 7029",
            true,
        ),
    );
}

/// Visual parity against clean live reference captures using `scenarios::change` (changed area,
/// centroid, spread, and sRGB colour delta across 8x8 arena squares).
#[test]
fn fx_mechanisms_match_reference_changes() {
    let native = native_harness();
    let _gpu = super::gpu_permit();

    let stages: [(&str, Recorded, &[u32]); 18] = [
        ("invoker_emp", record_invoker_emp(), &[3050]),
        ("underlord_firestorm", record_underlord_firestorm(), &[1600]),
        (
            "leshrac_split_earth_shard",
            record_leshrac_split_earth_shard(),
            &[2600],
        ),
        ("muerta_the_calling", record_muerta_the_calling(), &[1200]),
        ("invoker_tornado", record_invoker_tornado(), &[450]),
        (
            "invoker_deafening_blast",
            record_invoker_deafening_blast(),
            &[350],
        ),
        (
            "invoker_chaos_meteor",
            record_invoker_chaos_meteor(),
            &[2100, 3050],
        ),
        (
            "snapfire_mortimer_kisses",
            record_snapfire_mortimer_kisses(),
            &[1800],
        ),
        ("invoker_ice_wall", record_invoker_ice_wall(), &[650]),
        ("luna_lunar_orbit", record_luna_lunar_orbit(), &[900]),
        ("dark_seer_ion_shell", record_dark_seer_ion_shell(), &[700]),
        (
            "underlord_fiends_gate",
            record_underlord_fiends_gate(),
            &[1600],
        ),
        ("warlock_upheaval", record_warlock_upheaval(), &[1200]),
        (
            "item_pavise",
            record_item_on_ally("item_pavise", "item_pavise"),
            &[500],
        ),
        (
            "item_pipe",
            record_item_on_ally("item_pipe", "item_pipe"),
            &[1000],
        ),
        (
            "item_glimmer_cape",
            record_item_on_ally("item_glimmer_cape", "item_glimmer_cape"),
            &[350],
        ),
        (
            "abaddon_aphotic_shield",
            record_abaddon_aphotic_shield(),
            &[500],
        ),
        (
            "item_lotus_orb",
            record_item_on_ally("item_lotus_orb", "item_lotus_orb"),
            &[500],
        ),
    ];

    let mut before_pics: Vec<Picture> = Vec::with_capacity(stages.len());
    let mut taken: Vec<(String, usize)> = Vec::new();
    let mut after_pics: Vec<Picture> = Vec::new();
    for (stage_idx, (id, rec, moments)) in stages.iter().enumerate() {
        let (before, shots) = film_moments(native, id, rec, moments);
        before_pics.push(of_pixels(VIEWPORT, &before.pixels));
        for (shot_idx, (&ms, shot)) in moments.iter().zip(&shots).enumerate() {
            let label = match (*id, shot_idx) {
                ("invoker_emp", 0) => "invoker_emp/02_3050ms".to_owned(),
                ("underlord_firestorm", 0) => "underlord_firestorm/02_1600ms".to_owned(),
                ("leshrac_split_earth_shard", 0) => {
                    "leshrac_split_earth_shard/02_2600ms".to_owned()
                }
                ("muerta_the_calling", 0) => "muerta_the_calling/02_1200ms".to_owned(),
                ("snapfire_mortimer_kisses", 0) => "snapfire_mortimer_kisses/02_1800ms".to_owned(),
                ("luna_lunar_orbit", 0) => "luna_lunar_orbit/02_0900ms".to_owned(),
                ("item_pipe", 0) => "item_pipe/02_1000ms".to_owned(),
                _ => format!("{id}/{:02}_{ms:04}ms", shot_idx + 1),
            };
            taken.push((label, stage_idx));
            after_pics.push(of_pixels(VIEWPORT, &shot.pixels));
        }
    }

    const AREAS: &Areas = &[];
    let ours = changes(&taken, &after_pics, &before_pics, AREAS);
    let game = table(include_str!("fx_mechanisms_change.tsv"));
    const KNOWN: &Known = &[
        (
            "falling Firestorm meteors extend slightly higher vertically on build 7029",
            &[("underlord_firestorm/02_1600ms", within(1.75, 80.0, 26.0))],
        ),
        (
            "entry portal golden glow is slightly warmer than build 7029 while position and size match",
            &[("underlord_fiends_gate/01_1600ms", within(1.67, 65.0, 32.0))],
        ),
        (
            "caster pose motion on the left in build 7029 shifts whole-arena diff left of ally Axe",
            &[
                ("dark_seer_ion_shell/01_0700ms", within(1.75, 145.0, 34.0)),
                (
                    "abaddon_aphotic_shield/01_0500ms",
                    within(2.25, 100.0, 24.0),
                ),
                (
                    "item_glimmer_cape/01_0350ms",
                    Limits {
                        place: 65.0,
                        share: 0.6,
                        ..USUAL
                    },
                ),
            ],
        ),
    ];
    expect_alike(&ours, &game, KNOWN);
}

fn axe_call_tooltip_and_width(caster: &mut Client) -> (String, i32) {
    let frame = caster.frame();
    let axe = frame
        .units()
        .find(|u| u.observation().hero == Some(dotaoss_proto::HeroId::AXE))
        .expect("axe unit");
    let growth = frame.growth(axe.observation().id);
    let call_id =
        dotaoss_proto::AbilityId::from_key("axe_berserkers_call").expect("berserkers call id");
    let width_units = growth
        .width(
            dotaoss_proto::Inflictor::Ability(call_id),
            "radius",
            Some(4),
        )
        .expect("radius width")
        .to_int();
    let bonus_ctx = gemdota_engine::api::HeroBonusContext::of_growth(growth);
    let tooltip_radius = gemdota_engine::api::ability_specials_from_core(
        "axe_berserkers_call",
        &bonus_ctx,
        &[],
        &[],
    )
    .into_iter()
    .find(|s| s.name.eq_ignore_ascii_case("radius"))
    .and_then(|s| s.levels.last().map(|v| v.to_string()))
    .expect("radius tooltip special");
    (tooltip_radius, width_units)
}

fn record_axe_berserkers_call(id: &str, with_aoe_talent: bool) -> (Recorded, String, i32) {
    let scratch = Scratch::new(&format!("fxm_{id}"));
    let path = scratch.join("match.drp");
    let server = Server::solo_cheats_recording(path.clone());
    let mut players = server.playing([hero_id("npc_dota_hero_axe"), hero_id("npc_dota_hero_sven")]);
    let [caster, victim] = &mut players;
    setup(caster, Cheat::StartGame);
    setup(caster, Cheat::AllVision { on: true });
    setup(caster, Cheat::CreepSpawning { on: false });
    setup(caster, Cheat::TimeOfDay { night: false });
    setup(caster, Cheat::Levels { count: 29 });
    setup(victim, Cheat::Levels { count: 24 });
    setup(caster, Cheat::MaxAbilities);
    setup(victim, Cheat::MaxAbilities);
    settle(caster, victim);
    setup(
        caster,
        Cheat::Teleport {
            at: vec2_stage([0, 0]),
        },
    );
    setup(
        victim,
        Cheat::Teleport {
            at: vec2_stage([340, 0]),
        },
    );
    order(caster, Action::Stop);
    order(victim, Action::Stop);
    settle(caster, victim);
    if with_aoe_talent {
        order(
            caster,
            Action::LearnTalent(dotaoss_proto::TalentSlot::of::<7>()),
        );
        settle(caster, victim);
    }
    let (tooltip_radius, width_units) = axe_call_tooltip_and_width(caster);
    let slot = slot_of(
        unit_by_key(caster, "npc_dota_hero_axe"),
        "axe_berserkers_call",
    );
    order(caster, Action::Cast(slot, Target::None));
    let ordered = caster.frame().header().tick + 1;
    for _ in 0..45 {
        Client::step(caster, victim);
    }
    caster.act(Input::Leave);
    victim.act(Input::EndTurn);
    caster.until("match ended", |app| matches!(app.phase(), Phase::Ended(_)));
    drop(players);
    drop(server);
    let replay = fs::read(&path).expect("read recorded match");
    (Recorded { replay, ordered }, tooltip_radius, width_units)
}

#[test]
fn talent_radius_upgrade_updates_tooltip_and_rendered_fx_identically() {
    let native = native_harness();
    let (base_rec, base_tip, base_width) = record_axe_berserkers_call("axe_call_base", false);
    let (tal_rec, tal_tip, tal_width) = record_axe_berserkers_call("axe_call_talent", true);

    expect(
        (base_tip.as_str(), base_width, tal_tip.as_str(), tal_width),
        Expected::contract(
            "Berserker's Call talent updates tooltip and Growth width from 315 to 385 identically",
            ("315", 315, "385", 385),
        ),
    );

    let _gpu = super::gpu_permit();
    let (before_base, shots_base) = film_moments(native, "axe_call_base", &base_rec, &[450]);
    let (_before_tal, shots_tal) = film_moments(native, "axe_call_talent", &tal_rec, &[450]);

    let base_fx = shots_base[0]
        .effects_named("axe_beserkers_call_owner")
        .into_iter()
        .next()
        .expect("base Berserker's Call FX active");
    let tal_fx = shots_tal[0]
        .effects_named("axe_beserkers_call_owner")
        .into_iter()
        .next()
        .expect("talented Berserker's Call FX active");
    let base_particles: u32 = base_fx.draws.iter().map(|d| d.count).sum();
    let tal_particles: u32 = tal_fx.draws.iter().map(|d| d.count).sum();
    expect(
        (
            base_fx.points[2],
            tal_fx.points[2],
            base_particles > 0,
            tal_particles > 0,
        ),
        Expected::contract(
            "rendered Berserker's Call FX CP2 matches tooltip radius before (315) and after (385) talent",
            ([315.0; 3], [385.0; 3], true, true),
        ),
    );

    let changed_squares = |a: &Picture, b: &Picture| -> usize {
        a.iter()
            .zip(b)
            .filter(|(p, q)| {
                (p[0] - q[0])
                    .abs()
                    .max((p[1] - q[1]).abs())
                    .max((p[2] - q[2]).abs())
                    > 8.0
            })
            .count()
    };
    let pic_before = of_pixels(VIEWPORT, &before_base.pixels);
    let pic_base = of_pixels(VIEWPORT, &shots_base[0].pixels);
    let pic_tal = of_pixels(VIEWPORT, &shots_tal[0].pixels);
    let base_diff = changed_squares(&pic_before, &pic_base);
    let upgrade_diff = changed_squares(&pic_base, &pic_tal);
    expect(
        (base_diff > 0, upgrade_diff > 0),
        Expected::contract(
            "talent radius upgrade produces visibly distinct GPU-rendered FX pixels",
            (true, true),
        ),
    );
}

fn legion_commander_pack_dir(native: &NativeHarness) -> &'static PathBuf {
    static PACK: OnceLock<PathBuf> = OnceLock::new();
    PACK.get_or_init(|| {
        let heroes = [
            "npc_dota_hero_legion_commander".to_owned(),
            "npc_dota_hero_sven".to_owned(),
        ]
        .into_iter()
        .collect();
        let mut options = CookOptions::for_map(
            resolve_dota_dir(),
            MapChoice::Dota,
            HeroSelection::List(heroes),
        );
        options.extra_items.insert("item_aghanims_shard".to_owned());
        options.include_audio = false;
        options.include_all_units = false;
        options.tier = native.asset_tier();
        ensure_dual_pack(&options)
    })
}

fn overwhelming_odds_tooltip_and_width(caster: &mut Client) -> (String, i32) {
    let frame = caster.frame();
    let lc = frame
        .units()
        .find(|u| u.observation().hero == Some(dotaoss_proto::HeroId::LEGION_COMMANDER))
        .expect("legion commander unit");
    let growth = frame.growth(lc.observation().id);
    let odds_id = dotaoss_proto::AbilityId::from_key("legion_commander_overwhelming_odds")
        .expect("overwhelming odds id");
    let width_units = growth
        .width(
            dotaoss_proto::Inflictor::Ability(odds_id),
            "radius",
            Some(4),
        )
        .expect("radius width")
        .to_int();
    let bonus_ctx = gemdota_engine::api::HeroBonusContext::of_growth(growth);
    let tooltip_radius = gemdota_engine::api::ability_specials_from_core(
        "legion_commander_overwhelming_odds",
        &bonus_ctx,
        &[],
        &[],
    )
    .into_iter()
    .find(|s| s.name.eq_ignore_ascii_case("radius"))
    .and_then(|s| s.levels.last().map(|v| v.to_string()))
    .expect("radius tooltip special");
    (tooltip_radius, width_units)
}

fn record_legion_overwhelming_odds(id: &str, with_shard: bool) -> (Recorded, String, i32) {
    let scratch = Scratch::new(&format!("fxm_{id}"));
    let path = scratch.join("match.drp");
    let server = Server::solo_cheats_recording(path.clone());
    let mut players = server.playing([
        hero_id("npc_dota_hero_legion_commander"),
        hero_id("npc_dota_hero_sven"),
    ]);
    let [caster, victim] = &mut players;
    setup(caster, Cheat::StartGame);
    setup(caster, Cheat::AllVision { on: true });
    setup(caster, Cheat::CreepSpawning { on: false });
    setup(caster, Cheat::TimeOfDay { night: false });
    setup(caster, Cheat::Levels { count: 24 });
    setup(victim, Cheat::Levels { count: 24 });
    setup(caster, Cheat::MaxAbilities);
    setup(victim, Cheat::MaxAbilities);
    settle(caster, victim);
    setup(
        caster,
        Cheat::Teleport {
            at: vec2_stage([0, 0]),
        },
    );
    setup(
        victim,
        Cheat::Teleport {
            at: vec2_stage([340, 0]),
        },
    );
    order(caster, Action::Stop);
    order(victim, Action::Stop);
    settle(caster, victim);
    if with_shard {
        setup(caster, Cheat::ToggleUpgrade { scepter: false });
        for _ in 0..35 {
            Client::step(caster, victim);
        }
    }
    let (tooltip_radius, width_units) = overwhelming_odds_tooltip_and_width(caster);
    let slot = slot_of(
        unit_by_key(caster, "npc_dota_hero_legion_commander"),
        "legion_commander_overwhelming_odds",
    );
    order(caster, Action::Cast(slot, Target::None));
    let ordered = caster.frame().header().tick + 1;
    for _ in 0..45 {
        Client::step(caster, victim);
    }
    caster.act(Input::Leave);
    victim.act(Input::EndTurn);
    caster.until("match ended", |app| matches!(app.phase(), Phase::Ended(_)));
    drop(players);
    drop(server);
    let replay = fs::read(&path).expect("read recorded match");
    (Recorded { replay, ordered }, tooltip_radius, width_units)
}

#[test]
fn shard_radius_upgrade_updates_tooltip_and_rendered_fx_identically() {
    let native = native_harness();
    let (base_rec, base_tip, base_width) = record_legion_overwhelming_odds("lc_odds_base", false);
    let (shard_rec, shard_tip, shard_width) =
        record_legion_overwhelming_odds("lc_odds_shard", true);

    expect(
        (
            base_tip.as_str(),
            base_width,
            shard_tip.as_str(),
            shard_width,
        ),
        Expected::contract(
            "Overwhelming Odds Shard updates tooltip and Growth width from 600 to 700 identically",
            ("600", 600, "700", 700),
        ),
    );

    let _gpu = super::gpu_permit();
    let pack = legion_commander_pack_dir(native);
    let (before_base, shots_base) =
        film_moments_in(native, pack, "lc_odds_base", &base_rec, &[450]);
    let (_before_shard, shots_shard) =
        film_moments_in(native, pack, "lc_odds_shard", &shard_rec, &[450]);

    let base_fx = shots_base[0]
        .effects_named("legion_commander_odds")
        .into_iter()
        .next()
        .expect("base Overwhelming Odds FX active");
    let shard_fx = shots_shard[0]
        .effects_named("legion_commander_odds")
        .into_iter()
        .next()
        .expect("Shard Overwhelming Odds FX active");
    let base_cp4 = shots_base[0]
        .cp4_named("legion_commander_odds")
        .expect("base Overwhelming Odds CP4");
    let shard_cp4 = shots_shard[0]
        .cp4_named("legion_commander_odds")
        .expect("Shard Overwhelming Odds CP4");
    let base_particles: u32 = base_fx.draws.iter().map(|d| d.count).sum();
    let shard_particles: u32 = shard_fx.draws.iter().map(|d| d.count).sum();
    expect(
        (base_cp4, shard_cp4, base_particles > 0, shard_particles > 0),
        Expected::contract(
            "rendered Overwhelming Odds FX CP4 matches tooltip radius before (600) and after (700) Shard",
            ([600.0; 3], [700.0; 3], true, true),
        ),
    );

    let changed_squares = |a: &Picture, b: &Picture| -> usize {
        a.iter()
            .zip(b)
            .filter(|(p, q)| {
                (p[0] - q[0])
                    .abs()
                    .max((p[1] - q[1]).abs())
                    .max((p[2] - q[2]).abs())
                    > 8.0
            })
            .count()
    };
    let pic_before = of_pixels(VIEWPORT, &before_base.pixels);
    let pic_base = of_pixels(VIEWPORT, &shots_base[0].pixels);
    let pic_shard = of_pixels(VIEWPORT, &shots_shard[0].pixels);
    let base_diff = changed_squares(&pic_before, &pic_base);
    let upgrade_diff = changed_squares(&pic_base, &pic_shard);
    expect(
        (base_diff > 0, upgrade_diff > 0),
        Expected::contract(
            "Shard radius upgrade produces visibly distinct GPU-rendered FX pixels",
            (true, true),
        ),
    );
}

/// These start a browser. Gates find them by the name of this module.
mod chromium {
    use super::*;

    #[test]
    fn fx_mechanisms_match_between_native_vulkan_and_chromium_webgpu() {
        let native = native_harness();
        let pack = fx_pack_dir(native);
        let cases: Vec<(&'static str, Recorded, u32)> = vec![
            ("invoker_emp", record_invoker_emp(), 1500),
            ("underlord_firestorm", record_underlord_firestorm(), 1600),
            (
                "leshrac_split_earth_shard",
                record_leshrac_split_earth_shard(),
                2600,
            ),
            ("muerta_the_calling", record_muerta_the_calling(), 1200),
            ("invoker_tornado", record_invoker_tornado(), 550),
            ("invoker_chaos_meteor", record_invoker_chaos_meteor(), 3050),
            (
                "snapfire_mortimer_kisses",
                record_snapfire_mortimer_kisses(),
                1800,
            ),
            (
                "earthshaker_fissure_shard",
                record_earthshaker_fissure_shard(),
                2000,
            ),
            (
                "dark_seer_wall_east",
                record_dark_seer_wall("dark_seer_wall_east", [150, 0]),
                550,
            ),
            ("invoker_ice_wall", record_invoker_ice_wall(), 650),
            ("luna_lunar_orbit", record_luna_lunar_orbit(), 900),
            ("dark_seer_ion_shell", record_dark_seer_ion_shell(), 700),
            (
                "underlord_fiends_gate",
                record_underlord_fiends_gate(),
                1600,
            ),
            ("warlock_upheaval", record_warlock_upheaval(), 1200),
            (
                "item_pavise",
                record_item_on_ally("item_pavise", "item_pavise"),
                500,
            ),
            (
                "item_pipe",
                record_item_on_ally("item_pipe", "item_pipe"),
                1000,
            ),
            (
                "abaddon_aphotic_shield",
                record_abaddon_aphotic_shield(),
                500,
            ),
            (
                "item_hurricane_pike",
                record_force_item_on_enemy("item_hurricane_pike", "item_hurricane_pike"),
                250,
            ),
            (
                "item_aghanims_scepter_acquire",
                record_upgrade_acquire("item_aghanims_scepter_acquire", true),
                500,
            ),
        ];
        let specs: Vec<FrameSpec> = cases
            .iter()
            .map(|(id, rec, ms)| spec_for(id, rec, pack, *ms, CapturePerspective::Spectator))
            .collect();
        let _gpu = super::super::gpu_permit();
        let ours = native
            .capture_batch(&specs)
            .expect("capture fx mechanisms on native Vulkan");
        let web = WebHarness::discover().expect("Chromium WebGPU harness");
        let browser = web
            .capture_batch(&specs)
            .expect("capture fx mechanisms on Chromium WebGPU");
        let mut failures = Vec::new();
        for (((id, _, _), native_frame), web_frame) in cases.iter().zip(&ours).zip(&browser) {
            let compared =
                compare_captures(native_frame, web_frame, &ParityPolicy::native_vs_web());
            if let Some(out) = capture_out_dir() {
                save_comparison_artifacts(&out, id, native_frame, web_frame, &compared)
                    .expect("save comparison artifacts");
            }
            failures.extend(compared.failures.iter().map(|why| format!("{id}: {why}")));
        }
        expect(
            failures,
            Expected::contract(
                "all FX mechanisms render identically across Native Vulkan and Chromium WebGPU",
                Vec::<String>::new(),
            ),
        );
    }
}

fn mech_hero(key: &str) -> dotaoss_proto::HeroId {
    dotaoss_core::hero_by_key(key).unwrap_or_else(|| panic!("stock hero {key}"))
}

fn mech_green_pixels(stage: &super::bodies::stage::Stage) -> usize {
    let [width, height] = stage.screen.size.map(|side| side as usize);
    let picture = stage.screen.picture();
    let free = &picture[width * 4 * (height / 10)..width * 4 * (height * 8 / 10)];
    free.as_chunks::<4>()
        .0
        .iter()
        .filter(|px| {
            let [r, g, b] = [px[0], px[1], px[2]].map(i32::from);
            g > 140 && g - r > 70 && g - b > 70
        })
        .count()
}

fn mech_darkened_share(
    stage: &super::bodies::stage::Stage,
    before: &[u8],
    [left, top, right, bottom]: [usize; 4],
) -> f64 {
    let [width, height] = stage.screen.size.map(|side| side as usize);
    let now = stage.screen.picture();
    let x0 = left.min(width);
    let x1 = right.min(width);
    let y0 = top.min(height);
    let y1 = bottom.min(height);
    if x1 <= x0 || y1 <= y0 {
        return 0.0;
    }
    let luma = |pic: &[u8], x: usize, y: usize| {
        let at = (y * width + x) * 4;
        let [r, g, b] = [0, 1, 2].map(|c| u32::from(pic[at + c]));
        (54 * r + 183 * g + 19 * b) / 256
    };
    let mut dark = 0usize;
    let total = (y1 - y0) * (x1 - x0);
    for y in y0..y1 {
        for x in x0..x1 {
            if luma(before, x, y) > luma(&now, x, y) + 40 {
                dark += 1;
            }
        }
    }
    dark as f64 / total as f64
}

fn mech_changed_around(
    stage: &super::bodies::stage::Stage,
    before: &[u8],
    spot: Vec2,
    above: i64,
    reach: u32,
) -> usize {
    let [cx, cy] = stage.pixel_of(spot, above);
    let [width, height] = stage.screen.size;
    let now = stage.screen.picture();
    let mut changed = 0usize;
    for y in cy.saturating_sub(reach)..(cy + reach).min(height) {
        for x in cx.saturating_sub(reach)..(cx + reach).min(width) {
            let at = ((y * width + x) * 4) as usize;
            if (0..3).any(|c| now[at + c].abs_diff(before[at + c]) > 24) {
                changed += 1;
            }
        }
    }
    changed
}

fn mech_blazing_above(
    stage: &super::bodies::stage::Stage,
    before: &[u8],
    spot: Vec2,
    above: i64,
    reach: u32,
) -> usize {
    let [cx, cy] = stage.pixel_of(spot, above);
    let [width, height] = stage.screen.size;
    let now = stage.screen.picture();
    let is_bright = |pic: &[u8], at: usize| (0..3).all(|c| pic[at + c] >= 240);
    let mut count = 0usize;
    for y in cy.saturating_sub(reach)..(cy + reach).min(height) {
        for x in cx.saturating_sub(reach)..(cx + reach).min(width) {
            let at = ((y * width + x) * 4) as usize;
            if is_bright(&now, at) && !is_bright(before, at) {
                count += 1;
            }
        }
    }
    count
}

fn mech_roughness(picture: &[u8], stride_w: usize, [left, top, w, h]: [usize; 4]) -> f64 {
    let green = |x: usize, y: usize| f64::from(picture[(y * stride_w + x) * 4 + 1]);
    let mut sum = 0.0;
    for y in top..top + h {
        for x in left + 1..left + w - 1 {
            sum += (2.0 * green(x, y) - green(x - 1, y) - green(x + 1, y)).abs();
        }
    }
    sum / ((w - 2) * h).max(1) as f64
}

fn mech_model_draw_check(
    hero_key: &str,
    ability: &str,
    reach: Option<i32>,
    system: &str,
    model_sub: &str,
    sound: &str,
) -> (bool, bool, usize) {
    use super::bodies::stage::{Film, Stage};
    use gemdota_present::capture::EffectPrimitive;

    let mut stage = Stage::alone(mech_hero(hero_key));
    stage.order(Action::Hold);
    stage.ticks(10);
    stage.forget();
    let target = match reach {
        Some(dx) => Target::Pos(stage.spot([dx, 0])),
        None => Target::None,
    };
    stage.cast(ability, target);
    let mut film = Film::default();
    let mut model_draws = 0u32;
    for _ in 0..60 {
        stage.record_ticks(1, &mut film);
        for fx in stage.effects(system) {
            for draw in &fx.draws {
                if draw.system.contains(model_sub)
                    && matches!(draw.primitive, EffectPrimitive::Models)
                {
                    model_draws += draw.count;
                }
            }
        }
    }
    stage.expect_aloud(0.05);
    (film.saw(system), model_draws > 0, stage.heard(sound))
}

/// Three live Dota captures show 7,980 to 11,401 green pixels on Firestorm beams; without random
/// strength on the beam width our beams fall well below 5,000.
#[test]
#[ignore = "red: GD-G01-020: Firestorm beams drop random width strength and render too thin"]
fn the_chunks_of_a_firestorm_fall_on_beams_of_green() {
    use super::bodies::stage::{Film, Stage};
    use dotaoss_proto::HeroId;

    let mut stage = Stage::against(
        mech_hero("npc_dota_hero_abyssal_underlord"),
        HeroId::AXE,
        [400, 0],
    );
    stage.ticks(2);
    let before = mech_green_pixels(&stage);
    let aim = stage.spot([200, 0]);
    stage.cast("abyssal_underlord_firestorm", Target::Pos(aim));
    let mut film = Film::default();
    let mut most = 0usize;
    for _ in 0..100 {
        stage.record_ticks(1, &mut film);
        most = most.max(mech_green_pixels(&stage).saturating_sub(before));
    }
    stage.expect_aloud(0.05);
    expect(
        (
            film.saw("abyssal_underlord_firestorm_wave.vpcf"),
            stage.heard("Hero_AbyssalUnderlord.Firestorm.Cast") > 0,
        ),
        Expected::contract("Firestorm wave draws and cast sound plays", (true, true)),
    );
    let [width, height] = stage.screen.size.map(|s| s as usize);
    let floor = 5_000 * (width * height) / (1280 * 720);
    expect(
        (most > floor, most, floor),
        Expected::contract(
            "Firestorm green beams cover more than the viewport-scaled beam floor at peak",
            (true, most, floor),
        ),
    );
}

#[test]
#[ignore = "red: GD-G02-015: Brain Sap strands that fly to Bane are dropped when bound to another hitbox"]
fn a_brain_sap_draws_the_blood_of_its_victim_to_bane() {
    use super::bodies::stage::Stage;
    use dotaoss_proto::HeroId;

    let mut stage = Stage::against(HeroId::BANE, HeroId::SVEN, [450, 0]);
    let own = stage.own().id;
    let foe = stage.foe().id;
    stage.select(foe);
    stage.order(Action::Hold);
    stage.select(own);
    stage.ticks(10);
    stage.forget();
    stage.cast("bane_brain_sap", Target::Unit(foe));
    let first = stage.film_ticks(30);
    stage.expect_aloud(0.05);
    expect(
        (
            stage.heard("Hero_Bane.BrainSap") > 0,
            stage.heard("Hero_Bane.BrainSap.Target") > 0,
            first.drawn_part("bane_sap_goop_stay") > 0,
        ),
        Expected::contract(
            "Brain Sap sounds and draws the blood around its victim",
            (true, true, true),
        ),
    );
    stage.ticks(60);
    stage.cast("bane_brain_sap", Target::Unit(foe));
    let second = stage.film_ticks(36);
    let fly = second.drawn_part("bane_sap_goop.vpcf");
    expect(
        (fly > 20, fly),
        Expected::contract(
            "Brain Sap draws more than 20 flying strands back to Bane",
            (true, fly),
        ),
    );
}

#[test]
#[ignore = "red: GD-G02-016: two Firefly ground-trail layers are refused and draw nothing"]
fn a_firefly_leaves_all_of_its_fire_on_the_ground() {
    use super::bodies::stage::Stage;
    use dotaoss_proto::HeroId;

    let mut stage = Stage::against(HeroId::BATRIDER, HeroId::AXE, [900, 0]);
    stage.cast("batrider_firefly", Target::None);
    stage.ticks(6);
    let dest = stage.spot([500, 0]);
    stage.order(Action::Move(dest));
    let film = stage.film_ticks(120);
    stage.expect_aloud(0.05);
    expect(
        (
            stage.heard("Hero_Batrider.Firefly.Cast") > 0,
            stage.heard("Hero_Batrider.Firefly.loop") > 0,
        ),
        Expected::contract("Firefly cast and loop sounds play", (true, true)),
    );
    let layers = [
        "batrider_firefly_path_groundfire.vpcf",
        "batrider_firefly_path_groundfire_b.vpcf",
        "batrider_firefly_path_fleks.vpcf",
    ];
    let missing: Vec<_> = layers
        .into_iter()
        .filter(|layer| film.drawn_part(layer) == 0)
        .collect();
    expect(
        missing,
        Expected::contract(
            "all three Firefly ground trail and fleck layers draw",
            Vec::<&str>::new(),
        ),
    );
}

#[test]
#[ignore = "red: GD-G03-003: Cosmic Horrors root tentacles draw nothing on the rooted foe"]
fn tentacles_hold_whom_the_horrors_root() {
    use super::bodies::stage::Stage;
    use dotaoss_proto::HeroId;

    let mut stage = Stage::against(HeroId::BEX, HeroId::AXE, [350, -60]);
    let foe = stage.foe().id;
    let aim = stage.foe().pos;
    stage.cast("bex_cosmic_horrors", Target::Pos(aim));
    let film = stage.film_ticks(75);
    stage.expect_aloud(0.05);
    expect(
        stage.wears(foe, "modifier_bex_cosmic_horrors_rooted"),
        Expected::contract("Axe is rooted by Cosmic Horrors", true),
    );
    expect(
        film.saw("bex_cosmic_horrors_root.vpcf"),
        Expected::contract("bex_cosmic_horrors_root tentacles draw on Axe", true),
    );
}

#[test]
#[ignore = "red: GD-G03-017: Eldritch Grasp draws no tether cable to the grasped enemy"]
fn a_rope_ties_the_spirit_to_whom_it_grasps() {
    use super::bodies::stage::Stage;
    use dotaoss_proto::HeroId;

    let mut stage = Stage::against(HeroId::BEX, HeroId::AXE, [350, -60]);
    let own = stage.own().id;
    let foe = stage.foe().id;
    stage.cast("bex_eldritch_grasp", Target::Unit(own));
    let film = stage.film_ticks(48);
    stage.expect_aloud(0.05);
    let grasped = stage.unit(foe).effects.iter().any(|fx| {
        fx.id
            .key()
            .is_some_and(|k| k.starts_with("modifier_bex_eldritch_grasp"))
    });
    expect(
        (
            grasped,
            stage.heard("Hero_Bex.EldritchGrasp.Cast") > 0,
            stage.heard("Hero_Bex.EldritchGrasp.Target") > 0,
        ),
        Expected::contract("Eldritch Grasp holds Axe and sounds", (true, true, true)),
    );
    expect(
        film.drawn_part("bex_eldritch_grasp_cable.vpcf") > 0,
        Expected::contract("bex_eldritch_grasp_cable draws the tying rope", true),
    );
}

#[test]
#[ignore = "red: GD-G03-018: Eldritch Grasp cast floods the ground with dark marbling"]
fn the_ground_stays_light_under_the_cast_of_a_grasp() {
    use super::bodies::stage::{Film, Stage};
    use dotaoss_proto::HeroId;

    let mut stage = Stage::against(HeroId::BEX, HeroId::AXE, [350, -60]);
    let own = stage.own().id;
    let [width, height] = stage.screen.size.map(|s| s as usize);
    let world = [0, 0, width, height * 3 / 4];
    let before = stage.screen.picture();
    stage.cast("bex_eldritch_grasp", Target::Unit(own));
    let mut film = Film::default();
    let mut darkest = 0.0_f64;
    for _ in 0..12 {
        stage.record_ticks(2, &mut film);
        darkest = darkest.max(mech_darkened_share(&stage, &before, world));
    }
    stage.expect_aloud(0.05);
    expect(
        (
            film.saw("bex_eldritch_grasp_cast.vpcf"),
            stage.heard("Hero_Bex.EldritchGrasp.Cast") > 0,
        ),
        Expected::contract("Eldritch Grasp cast draws and sounds", (true, true)),
    );
    expect(
        (darkest < 0.05, darkest),
        Expected::contract(
            "less than 5 percent of the ground darkens under Eldritch Grasp cast",
            (true, darkest),
        ),
    );
}

#[test]
fn the_waves_of_a_shriek_follow_one_another_to_its_end() {
    use super::bodies::stage::Stage;
    use dotaoss_proto::HeroId;

    let mut stage = Stage::against(HeroId::BEX, HeroId::AXE, [350, -60]);
    let aim = stage.foe().pos;
    stage.cast("bex_shriek", Target::Pos(aim));
    let mut waves = Vec::new();
    for _ in 0..12 {
        let slice = stage.film_ticks(9);
        waves.push(slice.drawn_part("bex_shriek_projectile_sound.vpcf"));
    }
    stage.expect_aloud(0.05);
    let most = waves.iter().copied().max().unwrap_or(0);
    let late_active = waves[7..].iter().all(|&count| count > 0);
    expect(
        (
            stage.heard("Hero_Bex.Shriek.Cast") > 0,
            most <= 10,
            late_active,
        ),
        Expected::contract(
            "Shriek sounds and emits bounded waves continuing past two seconds",
            (true, true, true),
        ),
    );
}

#[test]
#[ignore = "red: GD-G03-020: Blood Rite spokes run through the middle instead of outside its inner ring"]
fn the_middle_of_a_blood_rite_stays_clear() {
    use super::bodies::stage::Stage;
    use dotaoss_proto::HeroId;

    let mut stage = Stage::against(HeroId::BLOODSEEKER, HeroId::AXE, [350, -60]);
    let aim = stage.spot([-150, -70]);
    let [cx, cy] = stage.pixel_of(aim, 0).map(|v| v as usize);
    let middle = [
        cx.saturating_sub(70),
        cy.saturating_sub(30),
        cx + 70,
        cy + 30,
    ];
    let before = stage.screen.picture();
    stage.cast("bloodseeker_blood_bath", Target::Pos(aim));
    let film = stage.film_ticks(30);
    let dark = mech_darkened_share(&stage, &before, middle);
    stage.ticks(45);
    stage.expect_aloud(0.05);
    expect(
        (
            film.saw("bloodseeker_bloodritual_ring.vpcf"),
            stage.heard("Hero_Bloodseeker.BloodRite.Cast") > 0,
            stage.heard("hero_bloodseeker.bloodRite") > 0,
        ),
        Expected::contract(
            "Blood Rite ring draws and both sounds play",
            (true, true, true),
        ),
    );
    expect(
        (dark < 0.25, dark),
        Expected::contract(
            "the center of Blood Rite stays mostly clear before detonation",
            (true, dark),
        ),
    );
}

#[test]
#[ignore = "red: GD-G04-006: Spider's Milk draws no healing thread back to Broodmother"]
fn a_thread_of_milk_runs_from_a_kill_to_the_mother() {
    use super::bodies::stage::Stage;
    use dotaoss_proto::{DamageKind, HeroId};

    let mut stage = Stage::against(
        mech_hero("npc_dota_hero_broodmother"),
        HeroId::AXE,
        [450, 0],
    );
    let foe = stage.foe().id;
    stage.cast("broodmother_spawn_spiderlings", Target::Unit(foe));
    stage.ticks(40);
    stage.forget();
    stage.hit(foe, 99_999, DamageKind::Pure, true);
    let film = stage.film_ticks(22);
    stage.expect_aloud(0.05);
    expect(
        film.copies("mothers_love_heal") > 0,
        Expected::contract("Spider's Milk heal effect starts", true),
    );
    let threads = [
        film.drawn_part("mothers_love_heala"),
        film.drawn_part("mothers_love_healc"),
    ];
    expect(
        (threads[0] > 0 && threads[1] > 0, threads),
        Expected::contract(
            "both Spider's Milk heal thread sub-systems draw particles",
            (true, threads),
        ),
    );
}

#[test]
#[ignore = "red: GD-G04-005: Spawn Spiderlings sac projectile has lost its bright green glow"]
fn a_sac_of_spiderlings_glows_green_as_it_flies() {
    use super::bodies::stage::Stage;
    use dotaoss_proto::HeroId;

    let mut stage = Stage::against(
        mech_hero("npc_dota_hero_broodmother"),
        HeroId::AXE,
        [650, 0],
    );
    let foe = stage.foe().id;
    stage.cast("broodmother_spawn_spiderlings", Target::Unit(foe));
    let mut greenest = 0usize;
    let is_green = |[r, g, b]: [u8; 3]| g > 200 && g - r.min(g) > 50 && g - b.min(g) > 90;
    for _ in 0..40 {
        stage.ticks(1);
        let effects = stage.effects("broodmother_web_cast");
        let Some([x, y, _]) = effects.first().map(|fx| fx.points[3]) else {
            continue;
        };
        let spot = Vec2::from_ints(x as i32, y as i32);
        greenest = greenest.max(stage.colored_above(spot, 90, 60, is_green));
    }
    stage.expect_heard(&[("Hero_Broodmother.SpawnSpiderlingsCast", 1)]);
    expect(
        (greenest > 60, greenest),
        Expected::contract(
            "the flying spiderling sac shows more than 60 bright green pixels",
            (true, greenest),
        ),
    );
}

#[test]
#[ignore = "red: GD-G04-028: no phantom riders draw while Chaos Knight Armageddon winds up"]
fn phantom_riders_run_ahead_as_armageddon_winds_up() {
    use super::bodies::stage::Stage;

    let mut stage = Stage::alone(mech_hero("npc_dota_hero_chaos_knight"));
    stage.cast("chaos_knight_phantasm", Target::None);
    stage.ticks(60);
    stage.forget();
    let ahead = stage.spot([900, 0]);
    stage.cast("chaos_knight_armageddon", Target::Pos(ahead));
    let film = stage.film_ticks(30);
    stage.expect_aloud(0.05);
    expect(
        (
            film.copies("chaos_knight_armageddon_charge_cast") > 0,
            stage.heard("Hero_ChaosKnight.Armageddon.Stampede") > 0,
        ),
        Expected::contract("Armageddon wind-up starts and hooves sound", (true, true)),
    );
    let riders = film.drawn_part("chaos_knight_armageddon_charge_cast_model_running_single");
    expect(
        (riders > 0, riders),
        Expected::contract(
            "phantom rider models draw ahead during wind-up",
            (true, riders),
        ),
    );
}

#[test]
#[ignore = "red: GD-G04-003: Infernal Shred debuff runs without drawing any fire particles"]
fn infernal_shred_burns_on_whom_clinkz_strikes() {
    use super::bodies::stage::Stage;
    use dotaoss_proto::HeroId;

    let mut stage = Stage::against(mech_hero("npc_dota_hero_clinkz"), HeroId::AXE, [450, 0]);
    let foe = stage.foe().id;
    stage.order(Action::Attack(Target::Unit(foe)));
    let film = stage.film_ticks(90);
    stage.expect_aloud(0.05);
    expect(
        (
            stage.heard("Hero_Clinkz.Attack") > 1,
            stage.heard("Hero_Clinkz.ProjectileImpact") > 1,
        ),
        Expected::contract("Clinkz lands multiple shots on Axe", (true, true)),
    );
    expect(
        film.saw("clinkz_infernal_shred_debuff"),
        Expected::contract("clinkz_infernal_shred_debuff draws fire on Axe", true),
    );
}

#[test]
#[ignore = "red: GD-G05-037: Solar Guardian renders a neon green square instead of golden fire"]
fn solar_guardian_burns_in_gold_and_not_in_green() {
    use super::bodies::stage::Stage;
    use dotaoss_proto::HeroId;

    let mut stage = Stage::against(HeroId::DAWNBREAKER, HeroId::AXE, [700, 0]);
    let friend = stage.summon(HeroId::CRYSTAL_MAIDEN, false, [600, 200]);
    stage.ticks(40);
    stage.forget();
    let is_neon = |[r, g, b]: [u8; 3]| g > 200 && r < 170 && b < 80;
    let is_gold = |[r, g, b]: [u8; 3]| r > 180 && g > 110 && b < 100 && r > b + 90;
    let to = stage.unit(friend).pos;
    let before_green = stage.colored_above(to, 0, 280, is_neon);
    let before_gold = stage.colored_above(to, 0, 280, is_gold);
    stage.cast("dawnbreaker_solar_guardian", Target::Pos(to));
    let film = stage.film_ticks(40);
    stage.expect_heard(&[("Hero_Dawnbreaker.Solar_Guardian.Channel", 1)]);
    let green = stage
        .colored_above(to, 0, 280, is_neon)
        .saturating_sub(before_green);
    let gold = stage
        .colored_above(to, 0, 280, is_gold)
        .saturating_sub(before_gold);
    expect(
        (
            film.saw("dawnbreaker_solar_guardian_aoe"),
            gold > 200,
            green < 500,
            gold,
            green,
        ),
        Expected::contract(
            "Solar Guardian draws its AoE in golden fire (>200 added gold pixels) with fewer than 500 added neon-green pixels",
            (true, true, true, gold, green),
        ),
    );
}

#[test]
#[ignore = "red: GD-G06-037a: single-sequence particle models like Glacier ice blocks are omitted"]
fn a_glacier_is_made_of_ice() {
    use super::bodies::stage::{Film, Stage};
    use dotaoss_proto::HeroId;
    use gemdota_present::capture::EffectPrimitive;

    let mut stage = Stage::alone(HeroId::DROW_RANGER);
    stage.upgrade(false);
    stage.order(Action::Hold);
    stage.ticks(10);
    stage.forget();
    stage.cast("drow_ranger_glacier", Target::None);
    let mut film = Film::default();
    let mut ramp_models = 0u32;
    for _ in 0..60 {
        stage.record_ticks(1, &mut film);
        for fx in stage.effects("drow_glacier_hilltop") {
            for draw in &fx.draws {
                if draw.system.contains("drow_glacier_hilltop_ramp")
                    && matches!(draw.primitive, EffectPrimitive::Models)
                {
                    ramp_models += draw.count;
                }
            }
        }
    }
    stage.expect_heard(&[("Hero_Drow.Glacier", 1)]);
    expect(
        (
            film.saw("drow_glacier_hilltop"),
            ramp_models > 0,
            ramp_models,
        ),
        Expected::contract(
            "Glacier draws its hilltop effect and ice ramp models",
            (true, true, ramp_models),
        ),
    );
}

#[test]
#[ignore = "red: GD-G06-037b: single-sequence particle models like Sharpshooter crossbow are omitted"]
fn a_sharpshooter_shows_its_models_of_one_sequence() {
    let crossbow = mech_model_draw_check(
        "npc_dota_hero_hoodwink",
        "hoodwink_sharpshooter",
        Some(900),
        "hoodwink_sharpshooter",
        "hoodwink_sharpshooter_model1",
        "Hero_Hoodwink.Sharpshooter.Channel",
    );
    expect(
        crossbow,
        Expected::contract(
            "Sharpshooter draws its effect and single-sequence crossbow model and sounds once",
            (true, true, 1),
        ),
    );
}

#[test]
fn a_true_form_shows_its_model_of_two_sequences() {
    let bear = mech_model_draw_check(
        "npc_dota_hero_lone_druid",
        "lone_druid_true_form",
        None,
        "lone_druid_true_form",
        "lone_druid_true_form_model",
        "Hero_LoneDruid.TrueForm.Cast",
    );
    expect(
        bear,
        Expected::contract(
            "True Form draws its effect and two-sequence bear model and sounds once",
            (true, true, 1),
        ),
    );
}

#[test]
#[ignore = "red: GD-G07-029: Fissure rocks disappear quickly instead of sinking slowly for over a second"]
fn the_rocks_of_a_fissure_sink_slowly_once_it_has_ended() {
    use super::bodies::stage::{Film, Stage};
    use dotaoss_proto::HeroId;

    let mut stage = Stage::alone(HeroId::EARTHSHAKER);
    let aim = stage.spot([700, 0]);
    stage.cast("earthshaker_fissure", Target::Pos(aim));
    stage.ticks(200);
    let rocks_now = |stage: &Stage| -> Vec<[f32; 3]> {
        stage
            .screen
            .presenter
            .drawn_particle_model_positions("earthshaker_fissure.vpcf")
            .into_iter()
            .map(|(_, pos)| pos)
            .collect()
    };
    let whole = rocks_now(&stage);
    expect(
        (whole.len() >= 10, whole.len()),
        Expected::contract(
            "Fissure rock particle models stand along the wall",
            (true, whole.len()),
        ),
    );
    let mean_z = |pts: &[[f32; 3]]| -> f32 {
        pts.iter().map(|p| p[2]).sum::<f32>() / pts.len().max(1) as f32
    };
    let standing_z = mean_z(&whole);
    let mut film = Film::default();
    let mut ended = false;
    for _ in 0..120 {
        stage.record_ticks(1, &mut film);
        if film.drawn_part("earthshaker_fissure_cracks_c.vpcf") > 0 {
            ended = true;
            break;
        }
    }
    expect(
        ended,
        Expected::contract("Fissure reaches its end cap", true),
    );
    stage.ticks(27);
    stage.expect_aloud(0.05);
    let left = rocks_now(&stage);
    let left_z = mean_z(&left);
    expect(
        (
            left.len() > whole.len() / 2,
            left_z < standing_z - 5.0,
            left.len(),
            whole.len(),
            left_z,
            standing_z,
        ),
        Expected::contract(
            "more than half of the Fissure rock models remain drawn and sinking 0.9 s after ending",
            (true, true, left.len(), whole.len(), left_z, standing_z),
        ),
    );
}

#[test]
#[ignore = "red: GD-G07-017: Sleight of Fist draws no standing caster copy and plays no Damage hits"]
fn a_copy_of_him_stands_where_he_set_out_while_his_fists_fly() {
    use super::bodies::stage::{Film, Stage};
    use dotaoss_proto::HeroId;

    let mut stage = Stage::alone(HeroId::EMBER_SPIRIT);
    for place in [[350, 90], [420, -120]] {
        stage.summon(HeroId::AXE, true, place);
    }
    stage.cheat(Cheat::LevelBots { count: 29 });
    stage.ticks(20);
    stage.forget();
    let aim = stage.spot([380, 0]);
    stage.cast("ember_spirit_sleight_of_fist", Target::Pos(aim));
    let root = "ember_spirit_sleight_of_fist_caster.vpcf";
    let mut film = Film::default();
    let mut began = false;
    let mut copies = 0u32;
    for _ in 0..38 {
        stage.record_ticks(1, &mut film);
        if !stage.effects(root).is_empty() {
            began = true;
        }
        copies = copies.max(film.drawn_part(root));
    }
    stage.expect_heard(&[("Hero_EmberSpirit.SleightOfFist.Cast", 1)]);
    expect(
        began,
        Expected::contract("Sleight of Fist caster effect starts", true),
    );
    let blows = stage.heard("Hero_EmberSpirit.SleightOfFist.Damage");
    expect(
        (copies > 0, blows > 0),
        Expected::contract(
            "Ember Spirit's copy draws where he stood and Sleight of Fist damage hits sound",
            (true, true),
        ),
    );
}

#[test]
#[ignore = "red: GD-G07-011: Nature's Attendants wisps stay on Enchantress instead of orbiting out around her"]
fn the_wisps_of_natures_attendants_fly_round_her() {
    use super::bodies::stage::Stage;
    use dotaoss_proto::HeroId;

    let mut stage = Stage::alone(HeroId::ENCHANTRESS);
    stage.cast("enchantress_natures_attendants", Target::None);
    let film = stage.film_ticks(45);
    stage.expect_aloud(0.05);
    expect(
        (
            film.saw("enchantress_natures_attendants"),
            stage.heard("Hero_Enchantress.NaturesAttendantsCast") > 0,
        ),
        Expected::contract("Nature's Attendants starts and sounds", (true, true)),
    );
    let own_pos = stage.own().pos;
    let [ox, oy] = [own_pos.x.to_f32(), own_pos.y.to_f32()];
    let mut farthest_wisp = 0.0_f32;
    for (sys, positions, _) in
        stage.evaluate_live_particles("enchantress_natures_attendants_count14.vpcf", 120)
    {
        if !sys.contains("wisp") {
            continue;
        }
        for [x, y, _] in positions {
            farthest_wisp = farthest_wisp.max((x - ox).hypot(y - oy));
        }
    }
    expect(
        (farthest_wisp > 200.0, farthest_wisp),
        Expected::contract(
            "Nature's Attendants wisp particles orbit over 200 units away from Enchantress",
            (true, farthest_wisp),
        ),
    );
}

#[test]
#[ignore = "red: GD-G07-034: Kobold Cup ripple renders as a bright white glare disc"]
fn a_kobold_cup_ripples_without_glare() {
    use super::bodies::stage::Stage;
    use dotaoss_proto::HeroId;

    let mut stage = Stage::alone(HeroId::SVEN);
    stage.equip_neutral("item_kobold_cup", None);
    stage.forget();
    let is_glare = |[r, g, b]: [u8; 3]| r > 140 && g > 200 && b > 200;
    let feet = stage.own().pos;
    let before = stage.colored_above(feet, 0, 60, is_glare);
    stage.cast("item_kobold_cup", Target::None);
    let film = stage.film_ticks(12);
    stage.expect_heard(&[("item_kobold_cup.activate", 1)]);
    expect(
        film.saw("kobold_cup_caster_aoe.vpcf"),
        Expected::contract("Kobold Cup ripple draws", true),
    );
    let after = stage.colored_above(feet, 0, 60, is_glare);
    expect(
        (after < before + 500, before, after),
        Expected::contract(
            "Kobold Cup ripple adds fewer than 500 glare pixels around Sven's feet",
            (true, before, after),
        ),
    );
}

#[test]
#[ignore = "red: GD-G08-016: animation-triggered cast particles like Grimstroke brush blur and Earthshaker totem blur are omitted"]
fn grimstroke_brush_sweeps_as_he_strokes() {
    use super::bodies::stage::Stage;
    use dotaoss_proto::HeroId;

    let mut grim = Stage::against(HeroId::GRIMSTROKE, HeroId::AXE, [450, 0]);
    let aim = grim.spot([700, 0]);
    grim.cast("grimstroke_dark_artistry", Target::Pos(aim));
    let grim_film = grim.film_ticks(50);
    grim.expect_heard(&[("Hero_Grimstroke.DarkArtistry.Cast", 1)]);
    expect(
        grim_film.saw("grimstroke_cast2_ground"),
        Expected::contract("Dark Artistry ink draws on the ground", true),
    );
    drop(grim);

    // Second row: Earthshaker's animation-started Enchant Totem swirl (`earthshaker_totem_blur.vpcf`).
    let mut shaker = Stage::against(HeroId::EARTHSHAKER, HeroId::AXE, [150, 0]);
    let foe = Target::Unit(shaker.foe().id);
    shaker.cast("earthshaker_enchant_totem", Target::None);
    let mut shaker_film = shaker.film_ticks(20);
    shaker.order(Action::Attack(foe));
    shaker.record_ticks(35, &mut shaker_film);
    shaker.expect_aloud(0.05);
    expect(
        shaker.heard("Hero_EarthShaker.Totem") > 0,
        Expected::contract("Enchant Totem sounds when cast", true),
    );

    expect(
        (
            grim_film.saw("grimstroke_cast2_brush_blur"),
            shaker_film.saw("earthshaker_totem_blur.vpcf"),
        ),
        Expected::contract(
            "Grimstroke's cast sweeps grimstroke_cast2_brush_blur and Earthshaker's totem swing draws earthshaker_totem_blur.vpcf",
            (true, true),
        ),
    );
}

#[test]
#[ignore = "red: GD-G08-005: Time Walk pre-image particles with m_nModelCP draw nothing"]
fn faceless_void_time_walk_leaves_images_of_him() {
    use super::bodies::stage::Stage;
    use dotaoss_proto::HeroId;

    let mut stage = Stage::alone(HeroId::FACELESS_VOID);
    let dest = stage.spot([700, 0]);
    stage.cast("faceless_void_time_walk", Target::Pos(dest));
    let film = stage.film_ticks(24);
    stage.expect_heard(&[("Hero_FacelessVoid.TimeWalk", 1)]);
    let images = film.drawn("faceless_void_time_walk_preimage");
    expect(
        (images > 1, images),
        Expected::contract(
            "Time Walk leaves fading pre-image models behind",
            (true, images),
        ),
    );
}

#[test]
#[ignore = "red: GD-G10-013: Catchy Lick cable renderer draws no tongue between Largo and his target"]
fn a_catchy_lick_shows_the_tongue_that_is_heard_to_snap() {
    use super::bodies::stage::Stage;

    let mut stage = Stage::against(
        mech_hero("npc_dota_hero_largo"),
        mech_hero("npc_dota_hero_pudge"),
        [450, 0],
    );
    let foe = stage.foe().id;
    stage.cast("largo_catchy_lick", Target::Unit(foe));
    let film = stage.film_ticks(16);
    stage.expect_aloud(0.05);
    expect(
        (
            stage.heard("Hero_Largo.CatchyLick.Cast") > 0,
            stage.heard("Hero_Largo.CatchyLick.Target") > 0,
            film.copies("largo_catchy_lick") >= 1,
        ),
        Expected::contract("Catchy Lick sounds and runs its system", (true, true, true)),
    );
    expect(
        film.drawn_whole("largo_catchy_lick") > 0,
        Expected::contract(
            "Catchy Lick draws its cable tongue whole with zero unbound cable renderers",
            true,
        ),
    );
}

#[test]
fn froglings_fly_out_and_dance_to_each_stomp_that_is_heard() {
    use super::bodies::stage::Stage;

    let mut stage = Stage::against(
        mech_hero("npc_dota_hero_largo"),
        mech_hero("npc_dota_hero_pudge"),
        [150, 400],
    );
    let aim = stage.spot([450, -100]);
    stage.cast("largo_frogstomp", Target::Pos(aim));
    let mut flown = 0.0_f32;
    let mut dancing = 0usize;
    let mut left_from: Option<[f32; 3]> = None;
    for _ in 0..60 {
        stage.ticks(1);
        for (_, [x, y, _]) in stage
            .screen
            .presenter
            .drawn_particle_model_positions("largo_frogstomp_projectile.vpcf")
        {
            let [fx, fy, _] = *left_from.get_or_insert([x, y, 0.0]);
            flown = flown.max((x - fx).hypot(y - fy));
        }
        let frogs = stage
            .screen
            .presenter
            .drawn_particle_model_positions("largo_frogstomp.vpcf")
            .into_iter()
            .filter(|(sys, _)| sys.contains("froglings_model"))
            .count();
        dancing = dancing.max(frogs);
    }
    stage.expect_aloud(0.05);
    expect(
        (
            stage.heard("Hero_Largo.Frogstomp.Cast") > 0,
            stage.heard("Hero_Largo.Frogstomp.Stomp") > 0,
            flown > 200.0,
            dancing >= 2,
        ),
        Expected::contract(
            "Frogstomp sounds, launches a frogling >200 units, and dances >=2 froglings",
            (true, true, true, true),
        ),
    );
}

#[test]
#[ignore = "red: GD-G10-017: Echo Slash draws no running echo model of Kez"]
fn an_echo_of_kez_runs_along_with_the_slash_that_is_heard() {
    use super::bodies::stage::Stage;
    use std::collections::BTreeMap;

    let mut stage = Stage::against(
        mech_hero("npc_dota_hero_kez"),
        mech_hero("npc_dota_hero_pudge"),
        [150, 0],
    );
    stage.cast("kez_echo_slash", Target::None);
    let mut ways: BTreeMap<String, Vec<[f32; 3]>> = BTreeMap::new();
    for _ in 0..30 {
        stage.ticks(1);
        for root in [
            "kez_katana_echo_strike.vpcf",
            "kez_katana_echo_strike_cast.vpcf",
        ] {
            for (sys, place) in stage.screen.presenter.drawn_particle_model_positions(root) {
                ways.entry(sys).or_default().push(place);
            }
        }
    }
    stage.expect_aloud(0.05);
    expect(
        stage.heard("Hero_Kez.EchoSlash.Katana.Start") > 0,
        Expected::contract("Echo Slash katana start sound plays", true),
    );
    let run = ways
        .iter()
        .filter(|(sys, _)| sys.contains("echo_strike_hero"))
        .flat_map(|(_, way)| {
            way.iter()
                .map(move |[x, y, _]| (x - way[0][0]).hypot(y - way[0][1]))
        })
        .fold(0.0_f32, f32::max);
    expect(
        (run > 200.0, run),
        Expected::contract(
            "Kez's echo model runs more than 200 units along the slash",
            (true, run),
        ),
    );
}

#[test]
#[ignore = "red: GD-G13-001: Arena of Blood walls draw but its scorched floor decal is missing"]
fn mars_arena_of_blood_raises_its_ring_of_walls_and_is_heard_to_open() {
    use super::bodies::stage::{Film, Stage};
    use dotaoss_proto::HeroId;

    const ARENA_WALLS: usize = 14;
    let mut stage = Stage::against(HeroId::MARS, HeroId::AXE, [300, 0]);
    let aim = stage.spot([100, 0]);
    stage.focus(aim);
    stage.ticks(10);
    stage.forget();
    let [cx, cy] = stage.pixel_of(aim, 0).map(|v| v as usize);
    let floor_box = [
        cx.saturating_sub(140),
        cy.saturating_sub(80),
        cx + 140,
        cy + 80,
    ];
    let before = stage.screen.picture();
    stage.cast("mars_arena_of_blood", Target::Pos(aim));
    let mut film = Film::default();
    let mut max_walls = 0usize;
    let mut scorched = 0.0_f64;
    let root = "mars_arena_of_blood.vpcf";
    for _ in 0..60 {
        stage.record_ticks(1, &mut film);
        let walls = stage
            .screen
            .presenter
            .drawn_particle_model_positions(root)
            .into_iter()
            .filter(|(sys, _)| sys.contains("colosseum_columns"))
            .count();
        max_walls = max_walls.max(walls);
        scorched = scorched.max(mech_darkened_share(&stage, &before, floor_box));
    }
    stage.expect_heard(&[("Hero_Mars.ArenaOfBlood.Start", 1)]);
    // Without the scorched floor decal, Arena walls and shadows alone darken ~0.133 of floor_box;
    // the scorched floor decal darkens well over 0.35 of the interior ground.
    expect(
        (
            max_walls,
            film.drawn_whole(root) > 0,
            scorched > 0.35,
            scorched,
        ),
        Expected::contract(
            "Arena of Blood draws whole, raises all 14 colosseum walls, and scorches >35% of the arena floor",
            (ARENA_WALLS, true, true, scorched),
        ),
    );
}

#[test]
#[ignore = "red: GD-G13-008: Mars Spear smoke sub-system is refused for fade longer than lifetime"]
fn mars_spear_leaves_its_smoke_behind_where_it_is_heard_to_fly() {
    use super::bodies::stage::Stage;
    use dotaoss_proto::HeroId;

    let mut stage = Stage::alone(HeroId::MARS);
    let look = stage.spot([450, 0]);
    stage.focus(look);
    stage.ticks(20);
    stage.forget();
    let aim = stage.spot([1000, 0]);
    stage.cast("mars_spear", Target::Pos(aim));
    let film = stage.film_ticks(44);
    stage.expect_heard(&[("Hero_Mars.Spear", 1)]);
    expect(
        (
            film.drawn_whole("mars_spear.vpcf") > 0,
            film.saw_any_part_whole("mars_spear_sparks"),
            film.saw_any_part_whole("mars_spear_smoke"),
        ),
        Expected::contract(
            "Mars Spear draws whole with both sparks and smoke trail",
            (true, true, true),
        ),
    );
}

#[test]
#[ignore = "red: GD-G13-003: Gorgon's Grasp rings lack place, radius, and rope-spring operators"]
fn medusa_gorgon_grasp_marks_the_ground_it_is_about_to_strike() {
    use super::bodies::stage::{Film, Stage};
    use dotaoss_proto::HeroId;

    let mut stage = Stage::alone(HeroId::MEDUSA);
    let aim = stage.spot([450, 0]);
    let own_pos = stage.own().pos;
    stage.focus(stage.spot([225, 0]));
    stage.ticks(20);
    stage.forget();
    let before = stage.screen.picture();
    stage.cast("medusa_gorgon_grasp", Target::Pos(aim));
    let mut film = Film::default();
    let mut most = 0usize;
    let mut hands = 0usize;
    for _ in 0..75 {
        stage.record_ticks(1, &mut film);
        most = most.max(mech_changed_around(&stage, &before, aim, 0, 90));
        hands = hands.max(mech_changed_around(&stage, &before, own_pos, 120, 60));
    }
    stage.expect_heard(&[("Hero_Medusa.GorgonsGrasp.Cast", 1)]);
    expect(
        (hands > 400, most > 400, hands, most),
        Expected::contract(
            "Gorgon's Grasp lights Medusa's hands and visibly marks the aimed ground",
            (true, true, hands, most),
        ),
    );
}

#[test]
#[ignore = "red: GD-G13-006: Starstorm control points are overwritten so stars glow at feet instead of falling"]
fn mirana_starfall_falls_from_the_sky_onto_the_foe_it_is_heard_to_hit() {
    use super::bodies::stage::{Film, Stage};
    use dotaoss_proto::HeroId;

    let mut stage = Stage::against(HeroId::MIRANA, HeroId::AXE, [400, 0]);
    let foe_pos = stage.foe().pos;
    stage.focus(foe_pos + Vec2::from_ints(0, 300));
    stage.ticks(10);
    stage.forget();
    let before = stage.screen.picture();
    stage.cast("mirana_starfall", Target::None);
    let mut film = Film::default();
    let mut aloft = 0usize;
    let mut landed = 0usize;
    for _ in 0..34 {
        stage.record_ticks(1, &mut film);
        aloft = aloft.max(mech_blazing_above(&stage, &before, foe_pos, 550, 45));
        landed = landed.max(mech_blazing_above(&stage, &before, foe_pos, 0, 45));
    }
    stage.expect_heard(&[("Ability.Starfall", 1)]);
    expect(
        (landed > 100, aloft > 100, landed, aloft),
        Expected::contract(
            "Starstorm blazes halfway down from the sky as well as where it lands",
            (true, true, landed, aloft),
        ),
    );
}

#[test]
#[ignore = "red: GD-G14-004: ropes ignore m_bUseScalarForTextureCoordinate leaving radial spokes in The Calling and Guardian Angel"]
fn the_calling_is_heard_and_its_mist_has_no_spokes() {
    use super::bodies::stage::Stage;
    use dotaoss_proto::HeroId;

    // 1. Muerta's The Calling mist: must draw visibly and stay smooth without spoke bands.
    let mut stage = Stage::alone(HeroId::MUERTA);
    let spot = stage.spot([350, 0]);
    stage.ticks(15);
    stage.forget();
    let [cx, cy] = stage.pixel_of(spot, 0).map(|v| v as usize);
    let [width, height] = stage.screen.size.map(|s| s as usize);
    let left = cx.saturating_sub(15);
    let top = (cy + 90).min(height.saturating_sub(120));
    let inside = [left, top, 180.min(width.saturating_sub(left)), 120];
    let before = stage.screen.picture();
    stage.cast("muerta_the_calling", Target::Pos(spot));
    let calling_film = stage.film_ticks(60);
    let during = stage.screen.picture();
    stage.expect_heard(&[("Hero_Muerta.Revenants", 1)]);
    let calling_changed = mech_changed_around(&stage, &before, spot, 0, 120);
    let bare = mech_roughness(&before, width, inside);
    let misty = mech_roughness(&during, width, inside);
    drop(stage);

    // 2. Omniknight's Guardian Angel ring: shares m_bUseScalarForTextureCoordinate ropes.
    let mut omni = Stage::alone(mech_hero("npc_dota_hero_omniknight"));
    let center = omni.own().pos;
    omni.focus(center);
    omni.ticks(10);
    omni.forget();
    let [ox, oy] = omni.pixel_of(center, 0).map(|v| v as usize);
    let [ow, oh] = omni.screen.size.map(|s| s as usize);
    let o_left = ox.saturating_sub(140);
    let o_top = oy.saturating_sub(60);
    let omni_box = [
        o_left,
        o_top,
        280.min(ow.saturating_sub(o_left)),
        140.min(oh.saturating_sub(o_top)),
    ];
    let omni_before = omni.screen.picture();
    omni.cast("omniknight_guardian_angel", Target::None);
    let omni_film = omni.film_ticks(20);
    let omni_during = omni.screen.picture();
    omni.expect_aloud(0.05);
    let omni_changed = mech_changed_around(&omni, &omni_before, center, 0, 140);
    let omni_bare = mech_roughness(&omni_before, ow, omni_box);
    let omni_ring = mech_roughness(&omni_during, ow, omni_box);

    expect(
        (
            calling_film.saw("muerta_calling_aoe"),
            calling_changed > 200,
            misty < 1.3 * bare,
            omni_film.saw("omniknight_guardian_angel_aura"),
            omni_changed > 200,
            omni_ring < 1.3 * omni_bare,
            bare,
            misty,
            omni_bare,
            omni_ring,
        ),
        Expected::contract(
            "The Calling mist and Guardian Angel ring both draw visibly and stay smooth without radial spoke bands",
            (
                true, true, true, true, true, true, bare, misty, omni_bare, omni_ring,
            ),
        ),
    );
}

#[test]
#[ignore = "red: GD-G15-025: debris born on the ground collides immediately so Burrow throws no clods"]
fn a_burrow_throws_clods_of_earth_behind_him() {
    use super::bodies::stage::Stage;

    let mut stage = Stage::against(
        mech_hero("npc_dota_hero_nyx_assassin"),
        dotaoss_proto::HeroId::AXE,
        [500, 0],
    );
    stage.upgrade(true);
    stage.ticks(10);
    stage.forget();
    let own_pos = stage.own().pos;
    let [cx, cy] = stage.pixel_of(own_pos, 0).map(|v| v as usize);
    let [width, height] = stage.screen.size.map(|s| s as usize);
    let before = stage.screen.picture();
    stage.cast("nyx_assassin_burrow", Target::None);
    let film = stage.film_ticks(50);
    let after = stage.screen.picture();
    stage.expect_aloud(0.05);
    expect(
        (
            stage.heard("Hero_NyxAssassin.Burrow.In") > 0,
            film.drawn_whole("nyx_assassin_burrow.vpcf") > 0,
        ),
        Expected::contract(
            "Nyx Burrow sounds and draws its burrow system whole",
            (true, true),
        ),
    );
    let x0 = cx.saturating_sub(190);
    let y0 = cy.saturating_sub(100);
    let x1 = (x0 + 120).min(width);
    let y1 = (y0 + 130).min(height);
    let mut clods = 0usize;
    for y in y0..y1 {
        for x in x0..x1 {
            let at = (y * width + x) * 4;
            let diff: i32 = (0..3)
                .map(|c| (i32::from(before[at + c]) - i32::from(after[at + c])).abs())
                .sum();
            if diff > 90 {
                clods += 1;
            }
        }
    }
    expect(
        (clods > 300, clods),
        Expected::contract(
            "Nyx Burrow scatters more than 300 pixels of dirt clods behind him",
            (true, clods),
        ),
    );
}

fn film_fortunes_end_at_medallion() -> (
    super::bodies::stage::Stage,
    super::bodies::stage::Film,
    Vec2,
) {
    use super::bodies::stage::Stage;
    use dotaoss_proto::HeroId;

    // Radiant mid-lane medallion on the full map (Valve [-3800, -3500] relative to map middle 9216).
    const RADIANT_MEDALLION: [i32; 2] = [9216 - 3800, 9216 - 3500];
    let mut stage = Stage::on_map(mech_hero("npc_dota_hero_oracle"));
    let medallion = Vec2::from_ints(RADIANT_MEDALLION[0], RADIANT_MEDALLION[1]);
    let oracle_at = medallion + Vec2::from_ints(-400, 0);
    stage.cheat(Cheat::Teleport { at: oracle_at });
    stage.ticks(5);
    let foe = stage.summon(HeroId::AXE, true, [400, 0]);
    stage.cheat(Cheat::LevelBots { count: 29 });
    stage.ticks(20);
    let foe_pos = stage.unit(foe).pos;
    stage.focus(foe_pos);
    stage.ticks(15);
    stage.forget();
    stage.cast("oracle_fortunes_end", Target::Unit(foe));
    let mut film = stage.film_ticks(82);
    stage.order(Action::Hold);
    stage.record_ticks(38, &mut film);
    (stage, film, foe_pos)
}

fn fortunes_end_share_around(
    stage: &super::bodies::stage::Stage,
    foe_pos: Vec2,
    pred: fn([i32; 3]) -> bool,
) -> usize {
    let [cx, cy] = stage.pixel_of(foe_pos, 0).map(|v| v as usize);
    let [width, height] = stage.screen.size.map(|s| s as usize);
    let pic = stage.screen.picture();
    let (mut all, mut hit) = (0usize, 0usize);
    for row in cy.saturating_sub(110)..(cy + 110).min(height) {
        for col in cx.saturating_sub(145)..(cx + 145).min(width) {
            if col.abs_diff(cx) < 67 && row < cy + 30 {
                continue;
            }
            let at = (row * width + col) * 4;
            let rgb = [0, 1, 2].map(|c| i32::from(pic[at + c]));
            all += 1;
            if pred(rgb) {
                hit += 1;
            }
        }
    }
    100 * hit / all.max(1)
}

#[test]
#[ignore = "red: GD-G15-020a: Fortune's End point 0 sits at feet instead of attach_hitloc so its decal glows crimson on the ground"]
fn fortunes_end_leaves_a_dark_swirl_that_neither_glows_nor_smokes() {
    let (stage, film, foe_pos) = film_fortunes_end_at_medallion();
    let crimson = fortunes_end_share_around(&stage, foe_pos, |[r, g, b]| r - g.max(b) > 50);
    stage.expect_aloud(0.05);
    expect(
        (
            stage.heard("Hero_Oracle.FortunesEnd.Target") > 0,
            film.drawn_whole("oracle_fortune_aoe.vpcf") > 0,
        ),
        Expected::contract(
            "Fortune's End hits with sound and draws oracle_fortune_aoe whole",
            (true, true),
        ),
    );
    expect(
        (crimson <= 4, crimson),
        Expected::contract(
            "Fortune's End ground swirl stays <=4% crimson at 1 s on the Radiant medallion",
            (true, crimson),
        ),
    );
}

#[test]
#[ignore = "red: GD-G15-020b: unclamped ground decal falloff turns Fortune's End into black smoke at 3 s"]
fn fortunes_end_leaves_a_dark_swirl_without_black_smoke() {
    let (mut stage, mut film, foe_pos) = film_fortunes_end_at_medallion();
    stage.record_ticks(54, &mut film);
    let black = fortunes_end_share_around(&stage, foe_pos, |rgb| rgb.iter().all(|&c| c < 24));
    stage.expect_aloud(0.05);
    expect(
        (
            stage.heard("Hero_Oracle.FortunesEnd.Target") > 0,
            film.drawn_whole("oracle_fortune_aoe.vpcf") > 0,
        ),
        Expected::contract(
            "Fortune's End hits with sound and draws oracle_fortune_aoe whole",
            (true, true),
        ),
    );
    expect(
        (black <= 4, black),
        Expected::contract(
            "Fortune's End ground swirl stays <=4% black at 3 s on the Radiant medallion",
            (true, black),
        ),
    );
}

#[test]
#[ignore = "red: GD-G15-016: tiled cloud texture smears Guardian Angel glow into an axis-aligned cross"]
fn the_glow_of_a_guardian_angel_is_round() {
    use super::bodies::stage::Stage;
    use dotaoss_proto::HeroId;

    let mut stage = Stage::against(mech_hero("npc_dota_hero_omniknight"), HeroId::AXE, [600, 0]);
    let middle = stage.own().pos;
    stage.focus(middle);
    stage.ticks(6);
    stage.forget();
    stage.cast("omniknight_guardian_angel", Target::None);
    let mut film = stage.film_ticks(9);
    let before = stage.screen.picture();
    stage.record_ticks(6, &mut film);
    let lit = stage.screen.picture();
    stage.expect_aloud(0.05);
    expect(
        (
            stage.heard("Hero_Omniknight.GuardianAngel.Cast") > 0,
            film.drawn_whole("omniknight_guardian_angel_aura.vpcf") > 0,
        ),
        Expected::contract(
            "Guardian Angel cast sounds and draws its aura whole",
            (true, true),
        ),
    );
    let [width, _] = stage.screen.size.map(|s| s as usize);
    let blue_gain = |away: [i32; 2]| -> i32 {
        let spot = middle + Vec2::from_ints(away[0], away[1]);
        let [px, py] = stage.pixel_of(spot, 0).map(|v| v as usize);
        let at = (py * width + px) * 4 + 2;
        i32::from(lit[at]) - i32::from(before[at])
    };
    let straight = [[500, 0], [-500, 0], [0, 500], [0, -500]].map(blue_gain);
    let slanting = [[354, 354], [-354, 354], [354, -354], [-354, -354]].map(blue_gain);
    let most = straight.iter().copied().max().unwrap_or(0);
    let least = slanting.iter().copied().min().unwrap_or(0);
    let apart = most - least;
    expect(
        (apart < 25, straight, slanting),
        Expected::contract(
            "Guardian Angel ground glow fades evenly along axes and diagonals",
            (true, straight, slanting),
        ),
    );
}

#[test]
#[ignore = "red: GD-G16-029: a debuff effect on a foe restarts when its caster leaves sight, returns, or dies"]
fn what_is_put_on_a_foe_goes_on_through_the_death_of_who_did_it() {
    use super::bodies::stage::{DirectStage, Stage};
    use dotaoss_proto::{AbilitySlot, HeroId, Order, RulePreset, Team};

    const DEBUFF: &str = "phantom_assassin_stifling_dagger_debuff.vpcf";
    let pa_hero = mech_hero("npc_dota_hero_phantom_assassin");
    // Real two-sided match on the full Dota map with fog of war: Radiant Axe (seat 0) views Dire PA
    // (seat 1) cast Stifling Dagger on Axe, then PA teleports into Dire fog, returns to mid, and dies.
    let mut direct = DirectStage::new(
        dotaoss_core::DOTA_ID,
        RulePreset::Default,
        false,
        &[HeroId::AXE, pa_hero],
    );
    direct.cheat(0, None, Cheat::StartGame);
    direct.cheat(0, None, Cheat::CreepSpawning { on: false });
    direct.step_ticks(2, None);
    direct.cheat(0, None, Cheat::Levels { count: 24 });
    direct.cheat(1, None, Cheat::Levels { count: 24 });
    direct.step_ticks(2, None);
    direct.cheat(0, None, Cheat::MaxAbilities);
    direct.cheat(1, None, Cheat::MaxAbilities);
    direct.step_ticks(2, None);
    let mid = Vec2::from_ints(9216, 9216);
    let pa_near = Vec2::from_ints(9216 + 400, 9216);
    let pa_fog = Vec2::from_ints(9216 + 5000, 9216 + 5000);
    direct.cheat(0, None, Cheat::Teleport { at: mid });
    direct.cheat(1, None, Cheat::Teleport { at: pa_near });
    direct.step_ticks(20, None);
    direct.stage.focus(mid);
    direct.step_ticks(6, None);

    // Radiant-side ID for PA (to check fog-of-war visibility in Radiant's view).
    let pa_rad = direct
        .stage
        .units()
        .into_iter()
        .find(|u| u.hero == Some(pa_hero) && u.team == Team::Dire)
        .expect("Dire PA visible to Radiant at mid")
        .id;
    // Dire-side IDs for PA and Axe (seat 1 orders use Dire's projected entity IDs).
    let pa_dire = direct
        .seat1_units
        .iter()
        .find(|u| u.hero == Some(pa_hero) && u.team == Team::Dire)
        .expect("PA in Dire view")
        .clone();
    let axe_dire_id = direct
        .seat1_units
        .iter()
        .find(|u| u.hero == Some(HeroId::AXE) && u.team == Team::Radiant)
        .expect("Axe visible to Dire at mid")
        .id;
    let dagger_slot = pa_dire
        .abilities
        .iter()
        .position(|ab| ab.id.key() == Some("phantom_assassin_stifling_dagger"))
        .expect("PA has Stifling Dagger");
    let slot = AbilitySlot::new(dagger_slot as u8).expect("valid slot");

    direct.stage.forget();
    direct.order(
        1,
        Some(pa_dire.id),
        Order::Cast {
            slot,
            target: Target::Unit(axe_dire_id),
        },
    );
    let mut struck = false;
    for _ in 0..45 {
        direct.step_ticks(1, None);
        if direct.stage.heard("Hero_PhantomAssassin.Dagger.Target") > 0
            && !direct.stage.effects(DEBUFF).is_empty()
        {
            struck = true;
            break;
        }
    }
    expect(
        (
            struck,
            direct.stage.heard("Hero_PhantomAssassin.Dagger.Target"),
        ),
        Expected::contract(
            "Stifling Dagger hits Axe once and starts its debuff",
            (true, 1),
        ),
    );
    let started = |stage: &Stage| -> Vec<i64> {
        stage
            .effects(DEBUFF)
            .into_iter()
            .map(|fx| fx.started_micros)
            .collect()
    };
    let before_started = started(&direct.stage);

    // 1. PA teleports deep into Dire fog of war -> leaves Radiant sight.
    direct.cheat(1, None, Cheat::Teleport { at: pa_fog });
    let mut pa_hidden = false;
    for _ in 0..60 {
        direct.step_ticks(1, None);
        if !direct.stage.units().iter().any(|u| u.id == pa_rad) {
            pa_hidden = true;
            break;
        }
    }
    let while_hidden = started(&direct.stage);

    // 2. PA teleports back to mid -> returns to Radiant sight.
    direct.cheat(1, None, Cheat::Teleport { at: pa_near });
    let mut pa_back = false;
    for _ in 0..20 {
        direct.step_ticks(1, None);
        if direct
            .stage
            .units()
            .iter()
            .any(|u| u.hero == Some(pa_hero) && u.team == Team::Dire)
        {
            pa_back = true;
            break;
        }
    }
    let when_back = started(&direct.stage);

    // 3. PA dies in sight.
    direct.stage.forget();
    direct.cheat(1, None, Cheat::Suicide);
    direct.step_ticks(10, None);
    direct.stage.expect_aloud(0.05);
    let after_death = started(&direct.stage);

    expect(
        (pa_hidden, pa_back),
        Expected::contract(
            "Phantom Assassin leaves Radiant sight and returns before dying",
            (true, true),
        ),
    );
    expect(
        (while_hidden, when_back, after_death),
        Expected::contract(
            "Stifling Dagger debuff keeps running with the same start time when PA leaves sight, returns, and dies",
            (
                before_started.clone(),
                before_started.clone(),
                before_started,
            ),
        ),
    );
}

#[test]
#[ignore = "red: GD-G17-015: Pudge Dismember draws no blood particles on its victim"]
fn pudge_dismember_is_heard_and_spills_blood() {
    use super::bodies::stage::Stage;
    use dotaoss_proto::HeroId;

    let mut stage = Stage::against(mech_hero("npc_dota_hero_pudge"), HeroId::AXE, [150, 0]);
    let foe = stage.foe().id;
    stage.cast("pudge_dismember", Target::Unit(foe));
    let film = stage.film_ticks(75);
    stage.expect_aloud(0.05);
    expect(
        (
            stage.heard("Hero_Pudge.Dismember") > 1,
            stage.heard("Hero_Pudge.DismemberSwings") > 1,
        ),
        Expected::contract(
            "Dismember and its swings are heard repeatedly",
            (true, true),
        ),
    );
    expect(
        film.saw("pudge_dismember"),
        Expected::contract("Dismember draws blood particles on Axe", true),
    );
}

#[test]
#[ignore = "red: GD-G17-047: Aghanim's Scepter light goes out after three seconds instead of staying while held"]
fn the_light_of_the_scepter_stays_with_who_has_it() {
    use super::bodies::stage::Stage;
    use dotaoss_proto::ItemSlot;

    let mut stage = Stage::alone(mech_hero("npc_dota_hero_queenofpain"));
    stage.forget();
    stage.give("item_ultimate_scepter");
    let initial = stage.film_ticks(30);
    stage.expect_aloud(0.05);
    expect(
        (
            initial.saw("scepter_aura"),
            stage.heard("hud.equip.agh_scepter") > 0,
        ),
        Expected::contract("Scepter aura draws and equips aloud at first", (true, true)),
    );
    stage.ticks(240);
    let later = stage.film_ticks(30);
    expect(
        later.saw("scepter_aura"),
        Expected::contract(
            "Scepter aura stays visible ten seconds later while held in main inventory",
            true,
        ),
    );
    // Moving the Scepter into the backpack removes the active upgrade and its ring.
    let scepter_slot = item_slot_of(&stage.own(), "item_ultimate_scepter");
    stage.order(Action::MoveItem(scepter_slot, ItemSlot::of::<6>()));
    stage.ticks(15);
    let backpacked = stage.film_ticks(20);
    expect(
        backpacked.saw("scepter_aura"),
        Expected::contract(
            "Scepter aura goes away when the Scepter is moved into the backpack",
            false,
        ),
    );
}

#[test]
#[ignore = "red: GD-G20-013: enemies neither see slark_shadow_dance_dummy nor hear Shadow Dance"]
fn the_other_side_sees_the_cloud_of_a_shadow_dance() {
    use super::bodies::stage::Stage;
    use dotaoss_proto::{HeroId, Team};
    use gemdota_engine::api::{Input, Perspective, Phase};
    use gemdota_testkit::{
        Client, Server,
        stage::{ability_slot_of, order, settle, setup, unit_by_key, vec2_stage},
    };

    let path =
        std::env::temp_dir().join(format!("gemdota_shadow_dance_{}.drp", std::process::id()));
    let server = Server::solo_cheats_recording(path.clone());
    let mut players = server.playing([mech_hero("npc_dota_hero_slark"), HeroId::AXE]);
    let [first, second] = &mut players;
    setup(first, Cheat::StartGame);
    setup(first, Cheat::CreepSpawning { on: false });
    for (player, x) in [(&mut *first, 0), (&mut *second, 350)] {
        setup(player, Cheat::Levels { count: 29 });
        setup(player, Cheat::MaxAbilities);
        setup(
            player,
            Cheat::Teleport {
                at: vec2_stage([x, 0]),
            },
        );
        setup(
            player,
            Cheat::SetFacing {
                target: Target::None,
                toward: vec2_stage([350 - x, 0]),
            },
        );
        order(player, Action::Stop);
    }
    settle(first, second);
    setup(first, Cheat::Refresh);
    for _ in 0..90 {
        Client::step(first, second);
    }
    let dance_tick = first.frame().header().tick;
    let slark_unit = unit_by_key(first, "npc_dota_hero_slark");
    let slot = ability_slot_of(slark_unit, "slark_shadow_dance");
    order(first, Action::Cast(slot, Target::None));
    for _ in 0..90 {
        Client::step(first, second);
    }
    first.act(Input::Leave);
    second.act(Input::EndTurn);
    first.until("match ends", |app| matches!(app.phase(), Phase::Ended(_)));
    drop(players);
    drop(server);
    let bytes = std::fs::read(&path).expect("recorded match");
    std::fs::remove_file(&path).expect("remove temporary recording");

    let mut stage = Stage::from_recording(
        bytes,
        Perspective::Team(Team::Dire),
        super::bodies::stage::VIEW,
    );
    for _ in 0..3000 {
        if stage.tick() >= dance_tick.saturating_sub(2) {
            break;
        }
        stage.ticks(1);
    }
    stage.focus(vec2_stage([175, 0]));
    stage.forget();
    let slark_id = mech_hero("npc_dota_hero_slark");
    expect(
        stage.units().iter().any(|u| u.hero == Some(slark_id)),
        Expected::contract("Slark is visible to Dire before Shadow Dance", true),
    );
    let film = stage.film_ticks(60);
    expect(
        stage.units().iter().all(|u| u.hero != Some(slark_id)),
        Expected::contract(
            "Slark himself is hidden from Dire during Shadow Dance",
            true,
        ),
    );
    expect(
        (
            film.saw("slark_shadow_dance_dummy"),
            stage.heard("Hero_Slark.ShadowDance") > 0,
        ),
        Expected::contract(
            "Dire sees the slark_shadow_dance_dummy cloud and hears Hero_Slark.ShadowDance",
            (true, true),
        ),
    );
}

#[test]
#[ignore = "red: GD-G21-002: Static Remnant vanishes after two ticks and explodes silently"]
fn static_remnant_stands_until_it_goes_off_with_its_own_sound() {
    use super::bodies::stage::Stage;
    use dotaoss_proto::HeroId;

    let mut stage = Stage::against(HeroId::STORM_SPIRIT, HeroId::AXE, [700, 0]);
    stage.cast("storm_spirit_static_remnant", Target::None);
    let mut stands = 0usize;
    for _ in 0..60 {
        let slice = stage.film_ticks(1);
        if slice.saw("stormspirit_moving_remnant") {
            stands += 1;
        }
    }
    stage.ticks(360);
    stage.expect_heard(&[("Hero_StormSpirit.StaticRemnantPlant", 1)]);
    let blasts = stage.heard("Hero_StormSpirit.StaticRemnantExplode");
    expect(
        (stands >= 50, blasts, stands),
        Expected::contract(
            "Static Remnant stays drawn for at least 50 of 60 ticks and plays its explode sound once",
            (true, 1, stands),
        ),
    );
}

#[test]
#[ignore = "red: GD-G21-023: Techies death barrel is untold so its trigger, blast, and sound are missing"]
fn techies_leave_a_barrel_that_is_seen_and_heard_to_go_off() {
    use super::bodies::stage::Stage;
    use dotaoss_proto::HeroId;

    let mut stage = Stage::against(HeroId::TECHIES, HeroId::AXE, [250, 0]);
    let foe = stage.foe().id;
    stage.cheat(Cheat::Suicide);
    let mut film = stage.film_ticks(10);
    let whole = stage.unit(foe).hp;
    let mut least = whole;
    for _ in 0..70 {
        stage.record_ticks(1, &mut film);
        least = least.min(stage.unit(foe).hp);
    }
    stage.expect_aloud(0.05);
    expect(
        whole - least > 150,
        Expected::contract("Techies death barrel damages Axe", true),
    );
    expect(
        (
            film.saw("techies_mad_trigger"),
            film.saw("techies_mad_explode"),
            stage.heard("Hero_Techies.RemoteMine.Detonate"),
        ),
        Expected::contract(
            "Techies death barrel draws trigger and explode effects and plays Detonate once",
            (true, true, 1),
        ),
    );
}

#[test]
#[ignore = "red: GD-G22-014: Psionic Projection arrival draws no blast and plays no explode sound"]
fn psionic_projection_is_seen_and_heard() {
    use super::bodies::stage::Stage;
    use dotaoss_proto::HeroId;

    let mut stage = Stage::against(HeroId::TEMPLAR_ASSASSIN, HeroId::AXE, [700, 0]);
    stage.upgrade(true);
    let spot = stage.foe().pos + Vec2::from_ints(0, 150);
    stage.cast("templar_assassin_psionic_trap", Target::Pos(spot));
    stage.ticks(60);
    stage.forget();
    stage.cast("templar_assassin_trap_teleport", Target::Pos(spot));
    let film = stage.film_ticks(86);
    let moved = stage.own().pos;
    let off = (moved.x.to_f32() - spot.x.to_f32()).hypot(moved.y.to_f32() - spot.y.to_f32());
    expect(
        off < 200.0,
        Expected::contract("Templar Assassin arrives at the trap", true),
    );
    expect(
        (
            film.saw("templar_assassin_trap_explode"),
            stage.heard("Hero_TemplarAssassin.Trap.Explode") > 0,
        ),
        Expected::contract(
            "Psionic Projection arrival draws trap_explode and plays Trap.Explode",
            (true, true),
        ),
    );
}

#[test]
#[ignore = "red: GD-G23-003: Ice Shards wall is never drawn and Hero_Tusk.IceShards is silent"]
fn ice_shards_leave_a_wall_that_is_seen_and_heard() {
    use super::bodies::stage::Stage;
    use dotaoss_proto::HeroId;

    let mut stage = Stage::against(mech_hero("npc_dota_hero_tusk"), HeroId::AXE, [700, 0]);
    let aim = stage.spot([500, 0]);
    stage.cast("tusk_ice_shards", Target::Pos(aim));
    let film = stage.film_ticks(60);
    stage.expect_heard(&[("Hero_Tusk.IceShards.Cast", 1)]);
    let wall = film.drawn("hero_tusk/tusk_ice_shards.vpcf") + film.drawn("tusk_ice_shards_crystal");
    expect(
        (wall > 0, stage.heard("Hero_Tusk.IceShards") > 0),
        Expected::contract(
            "Ice Shards raises a drawn crystal wall and plays Hero_Tusk.IceShards",
            (true, true),
        ),
    );
}

#[test]
#[ignore = "red: GD-G23-007: melee Whirling Axes vanish immediately instead of circling Troll Warlord"]
fn whirling_axes_circle_a_troll_for_as_long_as_they_whirl() {
    use super::bodies::stage::Stage;
    use dotaoss_proto::HeroId;

    let mut stage = Stage::against(
        mech_hero("npc_dota_hero_troll_warlord"),
        HeroId::AXE,
        [700, 0],
    );
    stage.cast("troll_warlord_switch_stance", Target::None);
    stage.ticks(40);
    stage.forget();
    stage.cast("troll_warlord_whirling_axes_melee", Target::None);
    stage.ticks(30);
    stage.expect_heard(&[("Hero_TrollWarlord.WhirlingAxes.Melee", 1)]);
    let axes = stage
        .effects("troll_warlord_whirling_axe_melee.vpcf")
        .into_iter()
        .filter(|fx| {
            fx.draws
                .iter()
                .any(|draw| draw.count > 0 && draw.system == fx.root)
        })
        .count();
    expect(
        axes,
        Expected::contract(
            "two whirling melee axes remain drawn one second after cast",
            2,
        ),
    );
}

#[test]
#[ignore = "red: GD-G24-006: Dissimilate draws only one portal instead of all seven"]
fn dissimilate_shows_every_portal_he_may_come_out_of() {
    use super::bodies::stage::Stage;
    use dotaoss_proto::HeroId;

    const PORTALS: usize = 7;
    let mut stage = Stage::against(
        mech_hero("npc_dota_hero_void_spirit"),
        HeroId::AXE,
        [300, 0],
    );
    stage.cast("void_spirit_dissimilate", Target::None);
    let film = stage.film_ticks(30);
    stage.expect_heard(&[("Hero_VoidSpirit.Dissimilate.Portals", 1)]);
    expect(
        film.copies("void_spirit_dissimilate.vpcf"),
        Expected::contract("all seven Dissimilate portals draw simultaneously", PORTALS),
    );
}

#[test]
#[ignore = "red: GD-G24-026: The Swarm draws main bugs without their surrounding small beetles"]
fn the_swarm_has_its_small_beetles() {
    use super::bodies::stage::Stage;
    use dotaoss_proto::HeroId;

    let mut stage = Stage::against(mech_hero("npc_dota_hero_weaver"), HeroId::AXE, [450, 0]);
    let aim = stage.spot([700, 0]);
    stage.cast("weaver_the_swarm", Target::Pos(aim));
    let mut bugs = 0usize;
    let mut beetles = 0usize;
    let root = "weaver_swarm_projectile.vpcf";
    for _ in 0..24 {
        stage.ticks(1);
        let drawn = stage.screen.presenter.drawn_particle_model_positions(root);
        let cur_bugs = drawn.iter().filter(|(p, _)| p.ends_with(root)).count();
        let cur_beetles = drawn
            .iter()
            .filter(|(p, _)| p.ends_with("weaver_bug_swarm_b.vpcf"))
            .count();
        bugs = bugs.max(cur_bugs);
        beetles = beetles.max(cur_beetles);
    }
    stage.expect_heard(&[("Hero_Weaver.Swarm.Cast", 1)]);
    expect(
        (bugs >= 10, beetles >= 4 * bugs, bugs, beetles),
        Expected::contract(
            "Swarm launches >=10 bugs accompanied by >=4x surrounding small beetles",
            (true, true, bugs, beetles),
        ),
    );
}

#[test]
#[ignore = "red: GD-G24-027: Shukuchi trail begins with a sharp step instead of fading smoothly"]
fn the_trail_of_shukuchi_fades_out_behind_him() {
    use super::bodies::stage::{Film, Stage};

    let mut stage = Stage::alone(mech_hero("npc_dota_hero_weaver"));
    let start_pos = stage.own().pos;
    stage.cast("weaver_shukuchi", Target::None);
    let mut film = Film::default();
    stage.record_ticks(8, &mut film);
    let dest = stage.spot([700, 0]);
    stage.order(Action::Move(dest));
    stage.record_ticks(14, &mut film);
    let running = stage.screen.picture();
    stage.expect_heard(&[("Hero_Weaver.Shukuchi", 1)]);
    stage.ticks(90);
    let gone = stage.screen.picture();
    let [sx, sy] = stage.pixel_of(start_pos, 0).map(|v| v as usize);
    let [width, height] = stage.screen.size.map(|s| s as usize);
    // Measure only the opening 12 columns where the Shukuchi trail begins at `start_pos`
    // (`sx - 10 .. sx + 2`). Without Shukuchi cast, Weaver's walking body has already moved far
    // to the right (`sx + 76`) so these 12 columns are 0; with Shukuchi cast, the trail opens
    // with a sharp step inside this exact 12-column window.
    let x0 = sx.saturating_sub(10);
    let head_len = 12usize.min(width.saturating_sub(x0));
    let y0 = sy.saturating_sub(52);
    let y1 = (sy + 38).min(height);
    let profile: Vec<i32> = (0..head_len)
        .map(|dx| {
            let x = x0 + dx;
            (y0..y1)
                .map(|y| {
                    let at = (y * width + x) * 4;
                    (i32::from(running[at]) - i32::from(gone[at])).abs()
                })
                .sum()
        })
        .collect();
    let most = profile.iter().copied().max().unwrap_or(0);
    expect(
        (film.saw("weaver_shukuchi"), most > 200, most),
        Expected::contract(
            "Shukuchi draws its trail effect and leaves a visible trail in the opening 12 columns",
            (true, true, most),
        ),
    );
    let steepest = profile
        .windows(4)
        .map(|w| (w[3] - w[0]).abs())
        .max()
        .unwrap_or(0);
    expect(
        (3 * steepest < most, steepest, most, &profile),
        Expected::contract(
            "the Shukuchi trail opening 12 columns fade smoothly without a hard step",
            (true, steepest, most, &profile),
        ),
    );
}

#[test]
#[ignore = "red: GD-G24-028: Aether Remnant never draws its running or watching particle phases"]
fn an_aether_remnant_runs_to_where_it_is_planted() {
    use super::bodies::stage::Stage;

    let mut stage = Stage::alone(mech_hero("npc_dota_hero_void_spirit"));
    let start = stage.spot([500, -40]);
    let end = stage.spot([800, -40]);
    stage.cast("void_spirit_aether_remnant", Target::Vector { start, end });
    let film = stage.film_ticks(40);
    stage.expect_heard(&[("Hero_VoidSpirit.AetherRemnant.Cast", 1)]);
    let drawn = ["run", "pre", "watch"]
        .map(|phase| film.saw(&format!("void_spirit_aether_remnant_{phase}.vpcf")));
    expect(
        drawn,
        Expected::contract(
            "Aether Remnant draws run, pre, and watch particle phases in sequence",
            [true; 3],
        ),
    );
}

#[test]
#[ignore = "red: GD-G24-040: standing Aether Remnant draws only its glow without Void Spirit's body model"]
fn a_standing_remnant_has_the_shape_of_void_spirit() {
    use super::bodies::stage::{Film, Stage};

    let mut stage = Stage::alone(mech_hero("npc_dota_hero_void_spirit"));
    let start = stage.spot([500, -40]);
    let end = stage.spot([800, -40]);
    stage.cast("void_spirit_aether_remnant", Target::Vector { start, end });
    let root = "void_spirit_aether_remnant_pre.vpcf";
    let mut film = Film::default();
    let mut ever_had_body = false;
    // Check every tick during the first second since the pre-remnant body only lives 0.5 s.
    for _ in 0..30 {
        stage.record_ticks(1, &mut film);
        if !stage
            .screen
            .presenter
            .drawn_particle_model_positions(root)
            .is_empty()
        {
            ever_had_body = true;
        }
    }
    stage.expect_heard(&[("Hero_VoidSpirit.AetherRemnant.Cast", 1)]);
    expect(
        film.saw(root),
        Expected::contract("Aether Remnant glow draws", true),
    );
    expect(
        ever_had_body,
        Expected::contract(
            "Void Spirit's remnant model draws during the standing remnant phase",
            true,
        ),
    );
}

#[test]
#[ignore = "red: GD-G25-007: Scepter passive Spirits around Io draw no wisp_guardian and play no loop"]
fn the_spirits_that_a_scepter_keeps_around_io_are_seen_and_heard() {
    use super::bodies::stage::Stage;
    use dotaoss_proto::HeroId;

    let mut stage = Stage::against(HeroId::WISP, HeroId::AXE, [350, 0]);
    stage.summon(HeroId::SVEN, true, [350, 200]);
    stage.cheat(Cheat::LevelBots { count: 29 });
    stage.upgrade(true);
    stage.forget();
    let film = stage.film_ticks(90);
    stage.expect_aloud(0.05);
    expect(
        (
            film.saw("wisp_guardian.vpcf"),
            stage.heard("Hero_Wisp.Spirits.Loop") > 0,
        ),
        Expected::contract(
            "Aghanim's Scepter passive Spirits draw wisp_guardian and play Spirits.Loop",
            (true, true),
        ),
    );
}

#[test]
#[ignore = "red: GD-G25-022: Io leaves a bright streak across the ground back to its Relocate origin"]
fn io_leaves_no_streak_to_where_it_relocated_from() {
    use super::bodies::stage::Stage;
    use dotaoss_proto::HeroId;

    let mut stage = Stage::alone(HeroId::WISP);
    let short_of_it = stage.spot([750, 0]);
    let [cx, cy] = stage.pixel_of(short_of_it, 128).map(|v| v as usize);
    let [width, height] = stage.screen.size.map(|s| s as usize);
    let before = stage.screen.picture();
    let dest = stage.spot([1000, 0]);
    stage.cast("wisp_relocate", Target::Pos(dest));
    let film = stage.film_ticks(150);
    stage.expect_aloud(0.05);
    expect(
        (
            film.saw("wisp_relocate_channel"),
            stage.heard("Hero_Wisp.Relocate") > 0,
        ),
        Expected::contract("Relocate channels and sounds", (true, true)),
    );
    let after = [0; 3].map(|_| {
        stage.ticks(10);
        stage.screen.picture()
    });
    let mut lit = 0usize;
    for y in cy.saturating_sub(90)..(cy + 60).min(height) {
        for x in cx.saturating_sub(8)..(cx + 8).min(width) {
            let at = (y * width + x) * 4;
            let stays_bright = after.iter().all(|pic| {
                pic[at] > before[at].saturating_add(70)
                    && pic[at + 1] > before[at + 1].saturating_add(70)
            });
            if stays_bright {
                lit += 1;
            }
        }
    }
    expect(
        lit,
        Expected::contract(
            "Relocate leaves no glowing wisp_ambient streak across the map",
            0,
        ),
    );
}

#[test]
fn a_bloodstone_a_blade_mail_and_an_armlet_are_seen_and_heard_when_used() {
    use super::bodies::stage::Stage;
    use dotaoss_proto::HeroId;

    for (item, effect, event) in [
        (
            "item_bloodstone",
            "bloodstone_heal",
            "DOTA_Item.Bloodstone.Cast",
        ),
        (
            "item_blade_mail",
            "blademail",
            "DOTA_Item.BladeMail.Activate",
        ),
        ("item_armlet", "armlet", "DOTA_Item.Armlet.Activate"),
    ] {
        let mut stage =
            Stage::against(mech_hero("npc_dota_hero_windrunner"), HeroId::AXE, [350, 0]);
        stage.give(item);
        stage.forget();
        stage.cast(item, Target::None);
        let film = stage.film_ticks(45);
        stage.expect_aloud(0.05);
        expect(
            (item, film.saw(effect), stage.heard(event) > 0),
            Expected::contract(
                "item draws its active effect and plays its activate sound",
                (item, true, true),
            ),
        );
    }
}

#[test]
fn a_mage_slayer_marks_whom_its_bearer_strikes() {
    use super::bodies::stage::Stage;
    use dotaoss_proto::HeroId;

    let mut stage = Stage::against(mech_hero("npc_dota_hero_windrunner"), HeroId::AXE, [350, 0]);
    stage.give("item_mage_slayer");
    stage.forget();
    let foe = stage.foe().id;
    stage.order(Action::Attack(Target::Unit(foe)));
    let film = stage.film_ticks(60);
    stage.expect_aloud(0.05);
    expect(
        (
            film.saw("mage_slayer_debuff"),
            stage.heard("Hero_Windrunner.ProjectileImpact") > 0,
        ),
        Expected::contract(
            "Mage Slayer marks the struck enemy with mage_slayer_debuff",
            (true, true),
        ),
    );
}
