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
        |_, _, _| {},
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

/// Visual parity against clean live build 7029 captures using `scenarios::change` (changed area,
/// centroid, spread, and sRGB colour delta across 8x8 arena squares).
#[test]
fn fx_mechanisms_match_build_7029_changes() {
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
            "Invoker attack bolt, flared cast/attack cape, and floating mana-burn numbers at 3050ms slightly exceed 5/3 changed area while centroid, spread, and colour match",
            &[(
                "invoker_emp/02_3050ms",
                within(1.72, USUAL.place, USUAL.colour),
            )],
        ),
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
