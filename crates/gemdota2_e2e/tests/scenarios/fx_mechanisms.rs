//! Deterministic GPU-rendered E2E verification across spell, zone, wall, orbit, ward, portal,
//! shield/barrier, mobility, summon-orb, and upgrade-acquisition FX mechanisms on Native Vulkan
//! and Chromium WebGPU.
use super::{
    change::{Areas, Known, Picture, changes, expect_alike, of_pixels, table, within},
    deterministic_capture::{capture_out_dir, native_harness},
    pack_cache::ensure_dual_pack,
    viewer::Viewer,
};
use dotaoss_proto::{AbilitySlot, Cheat, HeroId, ItemSlot, Target, UnitView, Vec2};
use gemdota2_cooker::{CookOptions, HeroSelection, MapChoice};
use gemdota2_engine::api::{Action, Input, Phase};
use gemdota2_scratch::Scratch;
use gemdota2_testkit::{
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

const VIEWPORT: [u32; 2] = [1920, 1080];
const VICTIM: &str = "npc_dota_hero_axe";
const AWAY: [i32; 2] = [-6200, -5600];
const LEAD_TICKS: u32 = 10;
const TICKS_A_SECOND: u32 = 30;
const FRAMES_PER_TICK: u8 = 4;

const HEROES: [&str; 15] = [
    "npc_dota_hero_abaddon",
    "npc_dota_hero_abyssal_underlord",
    "npc_dota_hero_axe",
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

struct Recorded {
    replay: Vec<u8>,
    ordered: u32,
}

struct Captured {
    pixels: Vec<u8>,
    effects: Vec<EffectSnapshot>,
}

impl Captured {
    fn effects_named(&self, stem: &str) -> Vec<&EffectSnapshot> {
        let suffix = format!("/{stem}.vpcf");
        self.effects
            .iter()
            .filter(|e| e.root.ends_with(&suffix))
            .collect()
    }
}

fn on_stage([x, y]: [i32; 2]) -> [i32; 2] {
    on_map([STAGE[0] + x, STAGE[1] + y])
}

fn vec2_stage(offset: [i32; 2]) -> Vec2 {
    let [x, y] = on_stage(offset);
    Vec2::from_ints(x, y)
}

fn hero_id(key: &str) -> HeroId {
    dotaoss_core::hero_by_key(key).expect("stock hero")
}

fn setup(player: &mut Client, cheat: Cheat) {
    order(player, Action::Setup(cheat));
}

fn order(player: &mut Client, action: Action) {
    let stamp = player.frame().presented();
    player.act(Input::Play(stamp, action));
}

fn settle(a: &mut Client, b: &mut Client) {
    for _ in 0..3 {
        Client::step(a, b);
    }
}

fn unit_by_key<'a>(player: &'a mut Client, key: &str) -> &'a UnitView {
    player
        .frame()
        .snapshot()
        .units
        .iter()
        .find(|u| u.template.and_then(|t| t.key()) == Some(key))
        .unwrap_or_else(|| panic!("missing unit {key}"))
}

fn slot_of(hero: &UnitView, key: &str) -> AbilitySlot {
    let idx = hero
        .abilities
        .iter()
        .position(|ab| dotaoss_core::ability_def(ab.id).is_some_and(|d| d.key == key))
        .unwrap_or_else(|| panic!("missing ability {key}"));
    AbilitySlot(u8::try_from(idx).expect("slot fits u8"))
}

fn item_slot_of(hero: &UnitView, key: &str) -> ItemSlot {
    let want = dotaoss_core::item_by_key(key).expect("stock item");
    let idx = hero
        .items
        .iter()
        .position(|it| it.as_ref().map(|it| it.id) == Some(want))
        .unwrap_or_else(|| panic!("missing item {key}"));
    ItemSlot(u8::try_from(idx).expect("item slot fits u8"))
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

struct RecordSetup<'a> {
    id: &'a str,
    caster_key: &'a str,
    caster_pos: [i32; 2],
    victim_pos: Option<[i32; 2]>,
    all_vision: bool,
    recorded_ticks: u32,
}

fn record_custom(
    cfg: RecordSetup<'_>,
    prepare: impl FnOnce(&mut Client, &mut Client),
    act: impl FnOnce(&mut Client, &mut Client),
    during: impl FnMut(u32, &mut Client, &mut Client),
) -> Recorded {
    record_custom_levels(cfg, true, prepare, act, during)
}

fn record_custom_levels(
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
    let server = Server::solo_cheats_recording(path.clone());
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

fn spec_for(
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

fn spec_before(id: &str, rec: &Recorded, pack: &Path) -> FrameSpec {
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
    let pack = fx_pack_dir(native);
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
    viewer.film_to(&before_spec, |_| {});
    let before_pixels = viewer.pixels(native);
    save_frame("00_before.png", &before_pixels);
    let before = Captured {
        pixels: before_pixels,
        effects: viewer.presenter.effect_snapshots(),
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
        });
    }
    (before, shots)
}

fn stage_xy(world: [f32; 3]) -> [f32; 2] {
    let mid = on_map(STAGE).map(|v| v as f32);
    [world[0] - mid[0], world[1] - mid[1]]
}

fn dist2d(a: [f32; 2], b: [f32; 2]) -> f32 {
    let dx = a[0] - b[0];
    let dy = a[1] - b[1];
    (dx * dx + dy * dy).sqrt()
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
            caster_pos: [-220, 0],
            victim_pos: Some([150, 0]),
            all_vision: true,
            recorded_ticks: 55,
        },
        |_, _| {},
        |c, _| {
            let ds = unit_by_key(c, "npc_dota_hero_dark_seer");
            let id = ds.id;
            let slot = slot_of(ds, "dark_seer_ion_shell");
            order(c, Action::Cast(slot, Target::Unit(id)));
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
            caster_pos: [-250, 0],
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

fn record_item_on_self(id: &str, item_key: &str) -> Recorded {
    record_custom(
        RecordSetup {
            id,
            caster_key: "npc_dota_hero_sven",
            caster_pos: [0, 0],
            victim_pos: Some([300, 0]),
            all_vision: true,
            recorded_ticks: 45,
        },
        |c, v| give_item(c, v, item_key),
        |c, _| {
            let sven = unit_by_key(c, "npc_dota_hero_sven");
            let id = sven.id;
            let slot = item_slot_of(sven, item_key);
            let target = if item_key == "item_pipe" {
                Target::None
            } else {
                Target::Unit(id)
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
            caster_pos: [-180, 0],
            victim_pos: Some([180, 0]),
            all_vision: true,
            recorded_ticks: 45,
        },
        |_, _| {},
        |c, _| {
            let ab = unit_by_key(c, "npc_dota_hero_abaddon");
            let id = ab.id;
            let slot = slot_of(ab, "abaddon_aphotic_shield");
            order(c, Action::Cast(slot, Target::Unit(id)));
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
                order(c, Action::MoveItem(slot, ItemSlot(6)));
            }
            if tick == 30 {
                order(c, Action::MoveItem(ItemSlot(6), ItemSlot(0)));
            }
        },
    )
}

#[test]
fn opposing_team_sees_ground_casts_and_blink_bursts() {
    let native = native_harness();
    let _gpu = super::gpu_permit();
    let pack = fx_pack_dir(native);

    // 1. Radiant Earthshaker Fissure observed from Dire without all-vision.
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
    // 2. Radiant Invoker Tornado observed from Dire without all-vision.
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
    // 3. Radiant Overwhelming Blink observed from Dire without all-vision.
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
        .capture_batch(&[
            spec_for(
                "dire_sees_fissure",
                &rec_fis,
                pack,
                800,
                CapturePerspective::Dire,
            ),
            spec_for(
                "dire_sees_tornado",
                &rec_torn,
                pack,
                500,
                CapturePerspective::Dire,
            ),
            spec_for(
                "dire_sees_overwhelming_blink",
                &rec_blink,
                pack,
                250,
                CapturePerspective::Dire,
            ),
        ])
        .expect("capture Dire cast visibility");
    let has_fissure = frames[0].effects.iter().any(|e| {
        e.root.ends_with("/earthshaker_fissure.vpcf")
            && e.draws
                .iter()
                .any(|d| d.system.ends_with("/earthshaker_fissure.vpcf") && d.count >= 16)
    });
    let has_tornado = frames[1]
        .effects
        .iter()
        .any(|e| e.root.ends_with("/invoker_tornado.vpcf"));
    let has_blink_burst = frames[2].effects.iter().any(|e| {
        e.root.ends_with("/blink_overwhelming_burst.vpcf")
            && dist2d(stage_xy(e.points[0]), [80.0, 0.0]) < 150.0
    });
    expect(
        (has_fissure, has_tornado, has_blink_burst),
        Expected::contract(
            "opposing team sees Fissure rock wall, Tornado wave, and Overwhelming Blink burst when caster is in vision",
            (true, true, true),
        ),
    );
}

#[test]
fn withheld_ground_point_never_falls_back_to_caster() {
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

    // Snapfire Mortimer Kisses landing/linger FX must never fall back to Snapfire's position.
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
fn delayed_and_periodic_zones_render_at_authored_cadence() {
    let native = native_harness();
    let _gpu = super::gpu_permit();
    let pack = fx_pack_dir(native);

    // 1. Invoker EMP: charge at 1500ms, detonation around 3050ms, zero borrowed Enigma pull.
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

    // 2. Underlord Firestorm: repeated waves + two-cast aim isolation (Cast 1 at [-150, 0] keeps
    // landing at [-150, 0] even after Cast 2 is cast at [+250, 0] 1.5s later).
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
    let cast1_kept_origin = fs2_shots.iter().any(|s| {
        s.effects_named("abyssal_underlord_firestorm_wave")
            .iter()
            .any(|e| dist2d(stage_xy(e.points[0]), [-150.0, 0.0]) < 80.0)
    });
    let cast2_at_second = fs2_shots.iter().any(|s| {
        s.effects_named("abyssal_underlord_firestorm_wave")
            .iter()
            .any(|e| dist2d(stage_xy(e.points[0]), [250.0, 0.0]) < 80.0)
    });
    expect(
        (fs_waves, cast1_kept_origin, cast2_at_second),
        Expected::contract(
            "Firestorm emits repeated waves and keeps earlier cast waves anchored when cast again elsewhere",
            (true, true, true),
        ),
    );

    // 3. Leshrac Split Earth + Shard: >=30 Phyllotaxis rock spike models, expanding ring, repeat
    // Shard pulse, and live ground zone surviving backward scrub.
    let rec_lesh = record_leshrac_split_earth_shard();
    let (_, lesh_shots) = film_moments(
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
                    && d.primitive == gemdota2_testkit::capture::EffectPrimitive::Models
                    && d.count >= 30
            })
        });
    let lesh_shard_zone = !lesh_shots[1]
        .effects_named("leshrac_split_earth_aoe")
        .is_empty();
    let lesh_shard_pulse = !lesh_shots[2]
        .effects_named("leshrac_split_earth")
        .is_empty();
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
            scrub_keeps_zone,
        ),
        Expected::contract(
            "Split Earth renders >=30 rock spike models, Shard expanding ring, repeat pulse, and survives replay scrub",
            (true, true, true, true),
        ),
    );

    // 4. Muerta The Calling: zone ring + 4 revenants orbiting CCW and accelerating over time.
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
    let angle_of = |e: &EffectSnapshot| {
        let p = stage_xy(e.points[0]);
        (p[1] - center[1]).atan2(p[0] - center[0])
    };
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
    let ccw_and_accel = rev0.len() == 4 && rev1.len() == 4 && rev2.len() == 4 && {
        let d01 = delta_ccw(angle_of(rev0[0]), angle_of(rev1[0]));
        let d12 = delta_ccw(angle_of(rev1[0]), angle_of(rev2[0]));
        let omega_early = d01 / 0.8;
        let omega_late = d12 / 1.2;
        let r0 = dist2d(stage_xy(rev0[0].points[0]), center);
        (420.0..=500.0).contains(&r0) && d01 > 0.15 && d12 > 0.6 && omega_late > omega_early * 1.35
    };
    expect(
        (ring_ok, rev0.len(), ccw_and_accel),
        Expected::contract(
            "Muerta The Calling spawns zone ring and 4 revenants orbiting counter-clockwise and accelerating at 460u",
            (true, 4, true),
        ),
    );
}

#[test]
fn linear_waves_meteor_crumble_and_arced_artillery_render() {
    let native = native_harness();
    let _gpu = super::gpu_permit();

    // 1. Invoker Tornado
    let rec_torn = record_invoker_tornado();
    let (_, t_shots) = film_moments(native, "invoker_tornado", &rec_torn, &[450, 950]);
    let t_has = !t_shots[0].effects_named("invoker_tornado").is_empty();

    // 2. Invoker Deafening Blast
    let rec_blast = record_invoker_deafening_blast();
    let (_, b_shots) = film_moments(native, "invoker_deafening_blast", &rec_blast, &[350, 750]);
    let b_has = !b_shots[0]
        .effects_named("invoker_deafening_blast")
        .is_empty();

    // 3. Invoker Chaos Meteor (Wex 1): rolling boulder at 2100ms and crumble end-cap at 3050ms/3500ms.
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

    // 4. Snapfire Mortimer Kisses arced blobs + ground impact/linger
    let rec_snap = record_snapfire_mortimer_kisses();
    let (_, s_shots) = film_moments(native, "snapfire_mortimer_kisses", &rec_snap, &[650, 1800]);
    let s_blob = !s_shots[0]
        .effects_named("snapfire_lizard_blobs_arced")
        .is_empty();
    let s_ground = !s_shots[1]
        .effects_named("hero_snapfire_ultimate_linger")
        .is_empty();

    expect(
        (t_has, b_has, m_roll, m_crumble, s_blob, s_ground),
        Expected::contract(
            "Tornado, Deafening Blast, Chaos Meteor roll + crumble end-cap, and Snapfire globs + linger all render",
            (true, true, true, true, true, true),
        ),
    );
}

#[test]
fn walls_and_shard_aftershock_orient_to_cast_direction() {
    let native = native_harness();
    let _gpu = super::gpu_permit();

    // 1. Earthshaker Fissure + Shard Aftershock along wall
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

    // 2. Dark Seer Wall of Replica rotates perpendicular to cast direction (East vs North)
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

    // 3. Invoker Ice Wall: full perpendicular span + >=40 solid metaball blob particles.
    let rec_ice = record_invoker_ice_wall();
    let (_, ice_shots) = film_moments(native, "invoker_ice_wall", &rec_ice, &[650]);
    let ice_wall = ice_shots[0].effects_named("invoker_ice_wall");
    let ice_len = ice_wall.first().map_or(0.0, |e| {
        dist2d(stage_xy(e.points[0]), stage_xy(e.points[1]))
    });
    let ice_has_blobs = ice_wall.iter().any(|e| {
        e.draws
            .iter()
            .any(|d| d.system.ends_with("/invoker_ice_wall.vpcf") && d.count >= 40)
    });
    expect(
        (ice_len > 700.0, ice_has_blobs),
        Expected::contract(
            "Invoker Ice Wall spans perpendicular in front of Invoker with >=40 metaball body blobs",
            (true, true),
        ),
    );
}

#[test]
fn orbits_ally_tracking_starstorm_ion_shell_and_wards_render() {
    let native = native_harness();
    let _gpu = super::gpu_permit();

    // 1. Luna Lunar Orbit: 4 glaives expanding linearly outward over 0.56s to 250u and orbiting CW.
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

    // 2. Luna Aghs Ally Eclipse tracks walking ally and strikes enemies with Lucent Beam.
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

    // 3. Mirana Starstorm launches falling star at cast completion (400ms cast point, so already
    // live at 550ms well before the 933ms damage tick!) on enemy Axe, plus secondary star after
    // 800ms (live at 1350ms before the 1733ms secondary hit), never on Mirana.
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
            "Mirana Starstorm launches primary falling star at cast (live by 550ms before 933ms hit) and secondary star at 1350ms on enemy targets",
            (true, true),
        ),
    );

    // 4. Dark Seer Ion Shell has body-hugging CP1 radius (~65u, matching build 7029).
    let rec_ion = record_dark_seer_ion_shell();
    let (_, ion_shots) = film_moments(native, "dark_seer_ion_shell", &rec_ion, &[700]);
    let ion = ion_shots[0].effects_named("dark_seer_ion_shell");
    let ion_radius_ok = ion
        .first()
        .is_some_and(|e| (50.0..=90.0).contains(&e.points[1][0]));
    expect(
        ion_radius_ok,
        Expected::contract(
            "Dark Seer Ion Shell uses body-hugging CP1 radius matching build 7029",
            true,
        ),
    );

    // 5. Pugna Nether Ward ambient + zap beam from ward to enemy caster.
    let rec_ward = record_pugna_nether_ward();
    let (_, ward_shots) = film_moments(native, "pugna_nether_ward", &rec_ward, &[500, 1300]);
    let has_ambient = !ward_shots[0].effects_named("pugna_ward_ambient").is_empty();
    let zap = ward_shots[1].effects_named("pugna_ward_attack_medium");
    let zap_from_ward = zap.first().is_some_and(|e| {
        dist2d(stage_xy(e.points[0]), [-80.0, 0.0]) < 180.0
            && dist2d(stage_xy(e.points[1]), [180.0, 0.0]) < 180.0
    });
    expect(
        (has_ambient, zap_from_ward),
        Expected::contract(
            "Pugna Nether Ward renders ambient FX and zaps enemy spellcaster from ward to target",
            (true, true),
        ),
    );
}

#[test]
fn dual_portals_and_upheaval_render_without_legacy_artifacts() {
    let native = native_harness();
    let _gpu = super::gpu_permit();

    // 1. Underlord Fiend's Gate: BOTH entry portal (on stage) and exit portal (at destination)
    // render their stock portal ambient, with zero borrowed Undying Tombstone.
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

    // 2. Warlock Upheaval: ground pool renders cleanly.
    let rec_uph = record_warlock_upheaval();
    let (_, u_shots) = film_moments(native, "warlock_upheaval", &rec_uph, &[1200]);
    let uph_ok = !u_shots[0].effects_named("warlock_upheaval").is_empty();
    expect(
        uph_ok,
        Expected::contract("Warlock Upheaval renders its ground AoE pool cleanly", true),
    );
}

#[test]
fn shields_barriers_force_pike_skeleton_arrows_and_upgrades_render() {
    let native = native_harness();
    let _gpu = super::gpu_permit();

    // 1. Shields & Barriers: Lotus, Pavise (alone!), Pipe, Glimmer, Solar Crest, Aphotic Shield
    let rec_lotus = record_item_on_self("item_lotus_orb", "item_lotus_orb");
    let (_, ls) = film_moments(native, "item_lotus_orb", &rec_lotus, &[500]);
    let lotus_ok = ls[0]
        .effects_named("lotus_orb_shield")
        .first()
        .is_some_and(|e| e.points[0][2] > 160.0);

    let rec_pavise = record_item_on_self("item_pavise", "item_pavise");
    let (_, ps) = film_moments(native, "item_pavise", &rec_pavise, &[500]);
    let pavise_ok = !ps[0].effects_named("pavise_friend").is_empty();

    let rec_pipe = record_item_on_self("item_pipe", "item_pipe");
    let (_, pis) = film_moments(native, "item_pipe", &rec_pipe, &[500, 1000]);
    let pipe_ok = pis[1]
        .effects_named("pipe_of_insight_v2")
        .first()
        .is_some_and(|e| e.points[2][0] >= 100.0);

    let rec_glim = record_item_on_self("item_glimmer_cape", "item_glimmer_cape");
    let (_, gs) = film_moments(native, "item_glimmer_cape", &rec_glim, &[350]);
    let glim_ok = gs[0]
        .effects_named("glimmer_cape_initial")
        .first()
        .is_some_and(|e| dist2d(stage_xy(e.points[1]), [0.0, 0.0]) < 80.0);

    let rec_solar = record_item_on_self("item_solar_crest", "item_solar_crest");
    let (_, ss) = film_moments(native, "item_solar_crest", &rec_solar, &[500]);
    let solar_ok = !ss[0].effects_named("star_emblem_friend").is_empty()
        && !ss[0].effects_named("pavise_friend").is_empty();

    let rec_aph = record_abaddon_aphotic_shield();
    let (_, ashot) = film_moments(native, "abaddon_aphotic_shield", &rec_aph, &[500]);
    let aph_ok = ashot[0]
        .effects_named("abaddon_aphotic_shield")
        .first()
        .is_some_and(|e| {
            e.points[1][0] >= 70.0
                && e.points[1][2] >= 0.5
                && e.draws
                    .iter()
                    .any(|d| d.system.ends_with("/abaddon_aphotic_shield_b.vpcf") && d.count >= 8)
        });

    expect(
        (lotus_ok, pavise_ok, pipe_ok, glim_ok, solar_ok, aph_ok),
        Expected::contract(
            "Lotus Orb, Pavise, Pipe, Glimmer Cape, Solar Crest, and Aphotic Shield (with active plasma trails) all render",
            (true, true, true, true, true, true),
        ),
    );

    // 2. Force Staff & Hurricane Pike
    let rec_fs = record_force_item_on_enemy("item_force_staff", "item_force_staff");
    let (_, fss) = film_moments(native, "item_force_staff", &rec_fs, &[250]);
    let fs_ok = fss[0].effects_named("force_staff").len() == 1;

    let rec_hp = record_force_item_on_enemy("item_hurricane_pike", "item_hurricane_pike");
    let (_, hps) = film_moments(native, "item_hurricane_pike", &rec_hp, &[250]);
    let hp_trails = hps[0].effects_named("force_staff");
    let hp_ok = hp_trails.len() == 2
        && dist2d(
            stage_xy(hp_trails[0].points[0]),
            stage_xy(hp_trails[1].points[0]),
        ) > 180.0;

    expect(
        (fs_ok, hp_ok),
        Expected::contract(
            "Force Staff trails the pushed target and Hurricane Pike trails both caster and enemy",
            (true, true),
        ),
    );

    // 3. Clinkz Skeleton Archers fire Searing Arrows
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

    // 4. Aghanim's Scepter Acquire FX: fires exactly once on acquisition, never replays on
    // backpack round-trip; Aghanim's Shard emits zero world beam (matching build 7029).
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

    let rec_shd = record_upgrade_acquire("item_aghanims_shard_acquire", false);
    let (_, shs) = film_moments(native, "item_aghanims_shard_acquire", &rec_shd, &[500]);
    let shard_no_world_beam = shs[0].effects_named("aghanims_shard").is_empty();

    expect(
        (
            scep_single,
            bp_initial_one,
            bp_no_refire,
            shard_no_world_beam,
        ),
        Expected::contract(
            "Scepter fires one aura on first acquisition and never replays after backpack round-trip; Shard emits no world beam",
            (true, true, true, true),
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
            record_item_on_self("item_pavise", "item_pavise"),
            &[500],
        ),
        (
            "item_pipe",
            record_item_on_self("item_pipe", "item_pipe"),
            &[1000],
        ),
        (
            "item_glimmer_cape",
            record_item_on_self("item_glimmer_cape", "item_glimmer_cape"),
            &[350],
        ),
        (
            "abaddon_aphotic_shield",
            record_abaddon_aphotic_shield(),
            &[500],
        ),
        (
            "item_lotus_orb",
            record_item_on_self("item_lotus_orb", "item_lotus_orb"),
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
            "caster stands slightly right of the build 7029 capture position on self-cast items, shells and portals",
            &[
                ("dark_seer_ion_shell/01_0700ms", within(1.75, 145.0, 26.0)),
                ("underlord_fiends_gate/01_1600ms", within(1.75, 130.0, 36.0)),
                ("item_pipe/02_1000ms", within(1.75, 130.0, 22.0)),
                ("item_glimmer_cape/01_0350ms", within(1.75, 90.0, 22.0)),
            ],
        ),
        (
            "falling Firestorm meteors extend slightly higher vertically on build 7029",
            &[("underlord_firestorm/02_1600ms", within(1.75, 80.0, 26.0))],
        ),
    ];
    expect_alike(&ours, &game, KNOWN);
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
                record_item_on_self("item_pavise", "item_pavise"),
                500,
            ),
            (
                "item_pipe",
                record_item_on_self("item_pipe", "item_pipe"),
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
