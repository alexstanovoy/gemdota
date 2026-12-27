//! Deterministic GPU-rendered E2E verification for:
//! - Elder Titan Earth Splitter cast in a non-origin SE direction
//! - Target-click confirmation ring `select_unit.vpcf` lying flat horizontally on the ground
//! - Smoke of Deceit (`item_smoke_of_deceit`): cast cloud, buff aura, caster-only overhead
//!   initiation (including `smoke_initiation_glow_b.vpcf`), smoked translucency, consumed-item
//!   hydration from active effects, and clean disappearance on enemy smoke break
use super::{
    deterministic_capture::{capture_out_dir, native_harness},
    pack_cache::ensure_dual_pack,
};
use dotaoss_proto::{AbilitySlot, Cheat, HeroId, ItemSlot, Target, UnitView, Vec2};
use gemdota2_cooker::{CookOptions, HeroSelection, MapChoice};
use gemdota2_engine::api::{Action, Input, Phase};
use gemdota2_present::capture::{DuelPlace, DuelStep};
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
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    sync::OnceLock,
};

const VIEWPORT: [u32; 2] = [1920, 1080];
const AWAY: [i32; 2] = [-6200, -5600];
const LEAD_TICKS: u32 = 10;
const TICKS_A_SECOND: u32 = 30;
const FRAMES_PER_TICK: u8 = 4;

fn pack_dir(native: &NativeHarness) -> &'static PathBuf {
    static PACK: OnceLock<PathBuf> = OnceLock::new();
    PACK.get_or_init(|| {
        let heroes = [
            "npc_dota_hero_elder_titan",
            "npc_dota_hero_lion",
            "npc_dota_hero_sven",
            "npc_dota_hero_axe",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect();
        let mut options = CookOptions::for_map(
            resolve_dota_dir(),
            MapChoice::Dota,
            HeroSelection::List(heroes),
        );
        options
            .extra_items
            .insert("item_smoke_of_deceit".to_owned());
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
    AbilitySlot::new(u8::try_from(idx).expect("slot fits u8")).expect("valid slot")
}

fn item_slot_of(hero: &UnitView, key: &str) -> ItemSlot {
    let want = dotaoss_core::item_by_key(key).expect("stock item");
    let idx = hero
        .items
        .iter()
        .position(|it| it.as_ref().map(|it| it.id) == Some(want))
        .unwrap_or_else(|| panic!("missing item {key}"));
    ItemSlot::new(u8::try_from(idx).expect("item slot fits u8")).expect("valid slot")
}

fn et_recording() -> &'static Recorded {
    static REC: OnceLock<Recorded> = OnceLock::new();
    REC.get_or_init(|| {
        let scratch = Scratch::new("fx_et_splitter_se");
        let path = scratch.join("match.drp");
        let server = Server::solo_cheats_recording(path.clone());
        let [mut et, mut axe] = server.playing([
            hero_id("npc_dota_hero_elder_titan"),
            hero_id("npc_dota_hero_axe"),
        ]);

        setup(&mut et, Cheat::StartGame);
        setup(&mut et, Cheat::AllVision { on: true });
        setup(&mut et, Cheat::CreepSpawning { on: false });
        setup(&mut et, Cheat::TimeOfDay { night: false });
        setup(&mut et, Cheat::Levels { count: 24 });
        setup(&mut axe, Cheat::Levels { count: 24 });
        setup(&mut et, Cheat::MaxAbilities);
        setup(&mut axe, Cheat::MaxAbilities);
        settle(&mut et, &mut axe);

        // ET at (-250, +150) casts Earth Splitter SE toward (+250, -250): perpendicular to (0,0).
        setup(
            &mut et,
            Cheat::Teleport {
                at: vec2_stage([-250, 150]),
            },
        );
        setup(
            &mut et,
            Cheat::SetFacing {
                target: Target::None,
                toward: vec2_stage([250, -250]),
            },
        );
        setup(
            &mut axe,
            Cheat::Teleport {
                at: vec2_stage([250, -250]),
            },
        );
        order(&mut et, Action::Stop);
        order(&mut axe, Action::Stop);
        for _ in 0..10 {
            Client::step(&mut et, &mut axe);
        }
        setup(&mut et, Cheat::Refresh);
        settle(&mut et, &mut axe);

        let slot = slot_of(
            unit_by_key(&mut et, "npc_dota_hero_elder_titan"),
            "elder_titan_earth_splitter",
        );
        order(
            &mut et,
            Action::Cast(slot, Target::Pos(vec2_stage([250, -250]))),
        );
        let ordered = et.frame().header().tick + 1;
        for _ in 0..135 {
            Client::step(&mut et, &mut axe);
        }

        et.act(Input::Leave);
        axe.act(Input::EndTurn);
        et.until("match ended", |app| matches!(app.phase(), Phase::Ended(_)));
        drop([et, axe]);
        drop(server);
        Recorded {
            replay: fs::read(&path).expect("read ET replay"),
            ordered,
        }
    })
}

fn smoke_recording() -> &'static Recorded {
    static REC: OnceLock<Recorded> = OnceLock::new();
    REC.get_or_init(|| {
        let scratch = Scratch::new("fx_smoke_of_deceit");
        let path = scratch.join("match.drp");
        let server = Server::solo_cheats_recording(path.clone());
        let [mut lion, mut axe] =
            server.playing([hero_id("npc_dota_hero_lion"), hero_id("npc_dota_hero_axe")]);

        setup(&mut lion, Cheat::StartGame);
        setup(&mut lion, Cheat::AllVision { on: false });
        setup(&mut lion, Cheat::CreepSpawning { on: false });
        setup(&mut lion, Cheat::TimeOfDay { night: false });
        setup(&mut lion, Cheat::Levels { count: 24 });
        setup(&mut axe, Cheat::Levels { count: 24 });
        settle(&mut lion, &mut axe);

        // Lion at (-120, 0), ally Sven at (+160, 0), enemy Axe far away initially.
        setup(
            &mut lion,
            Cheat::Teleport {
                at: vec2_stage([-120, 0]),
            },
        );
        let [ax, ay] = on_map(AWAY);
        setup(
            &mut axe,
            Cheat::Teleport {
                at: Vec2::from_ints(ax, ay),
            },
        );
        setup(
            &mut lion,
            Cheat::CreateHero {
                hero: hero_id("npc_dota_hero_sven"),
                enemy: false,
                at: vec2_stage([160, 0]),
            },
        );
        let smoke = dotaoss_core::item_by_key("item_smoke_of_deceit").expect("smoke item");
        setup(&mut lion, Cheat::Item { item: smoke });
        order(&mut lion, Action::Stop);
        order(&mut axe, Action::Stop);
        for _ in 0..10 {
            Client::step(&mut lion, &mut axe);
        }

        let slot = item_slot_of(
            unit_by_key(&mut lion, "npc_dota_hero_lion"),
            "item_smoke_of_deceit",
        );
        order(&mut lion, Action::Use(slot, Target::None));
        let ordered = lion.frame().header().tick + 1;
        // Stay smoked for 3.0s (90 ticks), then move enemy Axe within 1025 break radius and
        // advance past the 2.0s max particle lifetime of `smoke_of_deceit_buff_b.vpcf`.
        for tick in 0..180 {
            if tick == 90 {
                setup(
                    &mut axe,
                    Cheat::Teleport {
                        at: vec2_stage([500, 0]),
                    },
                );
                order(&mut axe, Action::Stop);
            }
            Client::step(&mut lion, &mut axe);
        }

        lion.act(Input::Leave);
        axe.act(Input::EndTurn);
        lion.until("match ended", |app| matches!(app.phase(), Phase::Ended(_)));
        drop([lion, axe]);
        drop(server);
        Recorded {
            replay: fs::read(&path).expect("read smoke replay"),
            ordered,
        }
    })
}

fn playback_spec(
    id: &str,
    rec: &Recorded,
    pack: &Path,
    after_ms: Option<u32>,
    play_from_tick: Option<u32>,
    perspective: CapturePerspective,
) -> FrameSpec {
    let (tick, fraction_q16) = match after_ms {
        Some(ms) => {
            let sixteenths = u64::from(ms * TICKS_A_SECOND) * (1 << 16) / 1000;
            (
                rec.ordered + 1 + (sixteenths >> 16) as u32,
                sixteenths as u16,
            )
        }
        None => (rec.ordered.saturating_sub(1), 0),
    };
    FrameSpec {
        id: id.to_owned(),
        scene: CaptureScene::Playback {
            frames_per_tick: FRAMES_PER_TICK,
        },
        replay_path: None,
        replay_bytes: Some(rec.replay.clone()),
        pack_dir: pack.to_path_buf(),
        tick,
        play_from_tick,
        fraction_q16,
        perspective,
        viewport: VIEWPORT,
        camera: CameraTarget::FocusPoint(on_map(STAGE)),
        zoom_steps: 0,
        key_steps: Vec::new(),
        pointer_steps: Vec::new(),
        batching: CaptureBatching::Indirect,
    }
}

fn ring_duel_base() -> Vec<DuelStep> {
    vec![
        DuelStep::Wait(4),
        DuelStep::Cheat(Cheat::TimeOfDay { night: false }),
        DuelStep::Enemy {
            hero: HeroId::AXE.0,
            beside: [280, 160],
        },
        DuelStep::key("KeyH"),
        DuelStep::Wait(8),
    ]
}

fn ring_spec(id: &str, pack: &Path, extra: &[DuelStep]) -> FrameSpec {
    let mut script = ring_duel_base();
    script.extend_from_slice(extra);
    FrameSpec {
        id: id.to_owned(),
        scene: CaptureScene::Duel {
            hero_id: HeroId::SVEN.0,
            script,
        },
        replay_path: None,
        replay_bytes: None,
        pack_dir: pack.to_path_buf(),
        tick: 0,
        play_from_tick: None,
        fraction_q16: 0,
        perspective: CapturePerspective::Radiant,
        viewport: VIEWPORT,
        camera: CameraTarget::KeepInitial,
        zoom_steps: 0,
        key_steps: Vec::new(),
        pointer_steps: Vec::new(),
        batching: CaptureBatching::Indirect,
    }
}

fn all_specs(pack: &Path) -> Vec<FrameSpec> {
    let et = et_recording();
    let smoke = smoke_recording();
    let et_lead = Some(et.ordered.saturating_sub(LEAD_TICKS));
    let smoke_lead = Some(smoke.ordered.saturating_sub(LEAD_TICKS));
    vec![
        // 1. Elder Titan Earth Splitter cast SE (perpendicular to vector to map origin).
        playback_spec(
            "et_before",
            et,
            pack,
            None,
            et_lead,
            CapturePerspective::Spectator,
        ),
        playback_spec(
            "et_0600ms",
            et,
            pack,
            Some(600),
            et_lead,
            CapturePerspective::Spectator,
        ),
        playback_spec(
            "et_1500ms",
            et,
            pack,
            Some(1500),
            et_lead,
            CapturePerspective::Spectator,
        ),
        playback_spec(
            "et_3300ms",
            et,
            pack,
            Some(3300),
            et_lead,
            CapturePerspective::Spectator,
        ),
        // 2. Target-click confirmation ring (before, attack-order click, left-click selection).
        // Move pointer off Axe after clicking so Axe has zero hover `selected_ring.vpcf` and
        // identical tick count (`+2`) to `ring_before`, isolating pure `select_unit.vpcf`.
        ring_spec(
            "ring_before",
            pack,
            &[DuelStep::Point(DuelPlace::Hero), DuelStep::Wait(2)],
        ),
        ring_spec(
            "ring_attack_order",
            pack,
            &[
                DuelStep::Point(DuelPlace::Enemy),
                DuelStep::key("KeyA"),
                DuelStep::Click,
                DuelStep::Point(DuelPlace::Hero),
                DuelStep::Wait(2),
            ],
        ),
        ring_spec(
            "ring_left_click",
            pack,
            &[
                DuelStep::Point(DuelPlace::Enemy),
                DuelStep::Click,
                DuelStep::Point(DuelPlace::Hero),
                DuelStep::Wait(2),
            ],
        ),
        // 3. Smoke of Deceit (before, cast+initiation, smoked buff, broken by enemy, late-join
        //    hydration after the 1-charge consumable has already left inventory).
        playback_spec(
            "smoke_before",
            smoke,
            pack,
            None,
            smoke_lead,
            CapturePerspective::Radiant,
        ),
        playback_spec(
            "smoke_0150ms",
            smoke,
            pack,
            Some(150),
            smoke_lead,
            CapturePerspective::Radiant,
        ),
        playback_spec(
            "smoke_1350ms",
            smoke,
            pack,
            Some(1350),
            smoke_lead,
            CapturePerspective::Radiant,
        ),
        playback_spec(
            "smoke_5500ms",
            smoke,
            pack,
            Some(5500),
            smoke_lead,
            CapturePerspective::Radiant,
        ),
        playback_spec(
            "smoke_late_hydrate",
            smoke,
            pack,
            Some(1500),
            // Start playback AFTER Smoke was consumed so no hero holds it in inventory.
            Some(smoke.ordered + 30),
            CapturePerspective::Radiant,
        ),
    ]
}

fn native_frames() -> &'static BTreeMap<String, FrameCapture> {
    static FRAMES: OnceLock<BTreeMap<String, FrameCapture>> = OnceLock::new();
    FRAMES.get_or_init(|| {
        let native = native_harness();
        let specs = all_specs(pack_dir(native));
        let _gpu = super::gpu_permit();
        let captured = native
            .capture_batch(&specs)
            .expect("capture native Vulkan frames");
        if let Some(dir) = capture_out_dir() {
            fs::create_dir_all(&dir).expect("create capture output dir");
            for (spec, frame) in specs.iter().zip(&captured) {
                let path = dir.join(format!("{}_native.png", spec.id));
                save_png(&path, VIEWPORT[0], VIEWPORT[1], &frame.rgba8).expect("save native png");
            }
        }
        specs
            .into_iter()
            .zip(captured)
            .map(|(spec, frame)| (spec.id, frame))
            .collect()
    })
}

fn effects_matching<'a>(frame: &'a FrameCapture, needle: &str) -> Vec<&'a EffectSnapshot> {
    frame
        .effects
        .iter()
        .filter(|e| e.root.contains(needle))
        .collect()
}

fn total_draws(effect: &EffectSnapshot) -> u32 {
    effect.draws.iter().map(|d| d.count).sum()
}

fn luma_diff_pixels(
    before: &[u8],
    after: &[u8],
    x_range: std::ops::Range<u32>,
    y_range: std::ops::Range<u32>,
    threshold: i32,
) -> usize {
    let w = VIEWPORT[0];
    let mut count = 0usize;
    for y in y_range {
        for x in x_range.clone() {
            let i = ((y * w + x) * 4) as usize;
            let dr = (i32::from(after[i]) - i32::from(before[i])).abs();
            let dg = (i32::from(after[i + 1]) - i32::from(before[i + 1])).abs();
            let db = (i32::from(after[i + 2]) - i32::from(before[i + 2])).abs();
            if dr.max(dg).max(db) >= threshold {
                count += 1;
            }
        }
    }
    count
}

struct RingFootprint {
    red_pixels: usize,
    mid_width: u32,
    height: u32,
    left_arc: usize,
    right_arc: usize,
}

/// Measures the screen-space horizontal ring geometry of bright pure-red additive
/// confirmation-ring pixels in `after` relative to `before` around enemy Axe on open stone.
/// A horizontal ground ring projects as a wide hollow ellipse (`mid_width > height`, with strong
/// left and right outer arcs >=35px from center), whereas a vertical sprite collapses to a narrow
/// vertical sliver (`mid_width < 30`, zero outer arcs).
fn measure_red_ring_footprint(before: &[u8], after: &[u8]) -> RingFootprint {
    let w = VIEWPORT[0];
    let mut pts = Vec::new();
    for y in 200..660_u32 {
        for x in 1050..1500_u32 {
            let i = ((y * w + x) * 4) as usize;
            let dr = i32::from(after[i]) - i32::from(before[i]);
            let dg = (i32::from(after[i + 1]) - i32::from(before[i + 1])).abs();
            let db = (i32::from(after[i + 2]) - i32::from(before[i + 2])).abs();
            if dr >= 45 && dg <= 15 && db <= 15 {
                pts.push((x, y));
            }
        }
    }
    let red_pixels = pts.len();
    if red_pixels < 20 {
        return RingFootprint {
            red_pixels,
            mid_width: 0,
            height: 0,
            left_arc: 0,
            right_arc: 0,
        };
    }
    let mut ys: Vec<u32> = pts.iter().map(|&(_, y)| y).collect();
    ys.sort_unstable();
    let y_med = ys[red_pixels / 2];
    let y_lo = ys[(red_pixels * 12 / 100).min(red_pixels - 1)];
    let y_hi = ys[(red_pixels * 98 / 100).min(red_pixels - 1)];
    let band_xs: Vec<u32> = pts
        .iter()
        .filter_map(|&(x, y)| (y.abs_diff(y_med) <= 15).then_some(x))
        .collect();
    let (Some(&x_min), Some(&x_max)) = (band_xs.iter().min(), band_xs.iter().max()) else {
        return RingFootprint {
            red_pixels,
            mid_width: 0,
            height: y_hi.saturating_sub(y_lo),
            left_arc: 0,
            right_arc: 0,
        };
    };
    let x_mid = u32::midpoint(x_min, x_max);
    let left_arc = band_xs
        .iter()
        .filter(|&&x| x <= x_mid.saturating_sub(35))
        .count();
    let right_arc = band_xs
        .iter()
        .filter(|&&x| x >= x_mid.saturating_add(35))
        .count();
    RingFootprint {
        red_pixels,
        mid_width: x_max.saturating_sub(x_min),
        height: y_hi.saturating_sub(y_lo),
        left_arc,
        right_arc,
    }
}

fn is_horizontal_ground_ring(fp: &RingFootprint) -> bool {
    fp.red_pixels >= 250
        && fp.mid_width >= 85
        && fp.height >= 40
        && fp.mid_width > fp.height
        && fp.left_arc >= 30
        && fp.right_arc >= 30
}

#[test]
fn elder_titan_earth_splitter_cracks_toward_cast_target() {
    let frames = native_frames();
    let before = &frames["et_before"];
    let crack_600 = &frames["et_0600ms"];
    let crack_1500 = &frames["et_1500ms"];
    let detonate = &frames["et_3300ms"];

    let splitters_1500 = effects_matching(crack_1500, "elder_titan_earth_splitter");
    let cp_ok = splitters_1500.iter().any(|e| {
        let cp0 = e.points[0];
        let cp1 = e.points[1];
        let dx = cp1[0] - cp0[0];
        let dy = cp1[1] - cp0[1];
        let len = (dx * dx + dy * dy).sqrt();
        // Cast vector is (+500, -400) -> unit SE direction ~(0.781, -0.625).
        let ray_len = (500.0_f32 * 500.0 + 400.0 * 400.0).sqrt();
        let dot = if len > 1.0 {
            (dx * (500.0 / ray_len) + dy * (-400.0 / ray_len)) / len
        } else {
            0.0
        };
        let cp1_dist_origin = (cp1[0] * cp1[0] + cp1[1] * cp1[1]).sqrt();
        total_draws(e) > 0 && (len - 2400.0).abs() < 120.0 && dot > 0.99 && cp1_dist_origin > 1000.0
    });
    expect(
        (
            !effects_matching(crack_600, "elder_titan_earth_splitter").is_empty(),
            cp_ok,
        ),
        Expected::contract(
            "Earth Splitter binds CP1 2400 units along the SE cast ray instead of map origin (0,0,0) with active particle draws",
            (true, true),
        ),
    );

    // ET is upper-left-center (~760, 390), Axe is SE (~1150, 700), map origin (0,0,0) is SW.
    let se_1500 = luma_diff_pixels(&before.rgba8, &crack_1500.rgba8, 860..1650, 480..920, 25);
    let sw_1500 = luma_diff_pixels(&before.rgba8, &crack_1500.rgba8, 120..700, 520..920, 25);
    let se_3300 = luma_diff_pixels(&before.rgba8, &detonate.rgba8, 860..1650, 480..920, 25);
    let sw_3300 = luma_diff_pixels(&before.rgba8, &detonate.rgba8, 120..700, 520..920, 25);
    expect(
        (
            se_1500 >= 1500 && se_1500 > sw_1500.saturating_mul(4),
            se_3300 >= 4000 && se_3300 > sw_3300.saturating_mul(3),
            (se_1500, sw_1500, se_3300, sw_3300).0 >= 1500,
        ),
        Expected::contract(
            "rendered crack and detonation illuminate the SE target corridor rather than shooting SW toward map origin",
            (true, true, true),
        ),
    );
}

#[test]
fn target_click_confirmation_ring_lies_horizontally_on_ground() {
    let frames = native_frames();
    let before = &frames["ring_before"];
    let attack = &frames["ring_attack_order"];
    let left_click = &frames["ring_left_click"];

    let before_rings = effects_matching(before, "select_unit");
    let attack_rings = effects_matching(attack, "select_unit");
    let click_rings = effects_matching(left_click, "select_unit");
    let attack_draws = attack_rings.iter().map(|e| total_draws(e)).sum::<u32>();
    let click_draws = click_rings.iter().map(|e| total_draws(e)).sum::<u32>();
    let attack_is_red = attack_rings
        .iter()
        .any(|e| e.points[1][0] > 200.0 && e.points[1][1] < 10.0 && e.points[1][2] < 10.0);
    expect(
        (
            before_rings.is_empty(),
            attack_draws > 0 && attack_is_red,
            click_draws > 0,
        ),
        Expected::contract(
            "select_unit.vpcf fires red on enemy unit-targeted attack order and also fires on left-click selection",
            (true, true, true),
        ),
    );

    // Measure pure select_unit.vpcf screen footprint on the attack-order frame (where Axe is NOT
    // selected so selected_ring.vpcf is absent on Axe). A vertical sprite collapses to a tall
    // narrow sliver (width < height * 0.4); a flat ground ring projects as a wide horizontal
    // ellipse (width > height, ~1.15..1.35 aspect under Dota's isometric camera).
    let fp = measure_red_ring_footprint(&before.rgba8, &attack.rgba8);
    let horizontal_ok = is_horizontal_ground_ring(&fp);
    eprintln!(
        "native select_unit footprint: pixels={} mid_width={} height={} left_arc={} right_arc={}",
        fp.red_pixels, fp.mid_width, fp.height, fp.left_arc, fp.right_arc
    );
    expect(
        horizontal_ok,
        Expected::contract(
            "select_unit.vpcf renders as a wide horizontal ground ellipse rather than a vertical sliver",
            true,
        ),
    );
}

#[test]
fn smoke_of_deceit_cast_buff_initiation_translucency_and_break() {
    let frames = native_frames();
    let before = &frames["smoke_before"];
    let cast = &frames["smoke_0150ms"];
    let buff = &frames["smoke_1350ms"];
    let broken = &frames["smoke_5500ms"];
    let late = &frames["smoke_late_hydrate"];

    let cast_clouds = effects_matching(cast, "smoke_of_deceit.vpcf");
    let cast_buffs = effects_matching(cast, "smoke_of_deceit_buff");
    let cast_inits = effects_matching(cast, "smoke_initiation");
    let has_glow_b = cast_inits.iter().any(|e| {
        e.draws
            .iter()
            .any(|d| d.system.contains("smoke_initiation_glow_b") && d.count > 0)
    });
    expect(
        (
            cast_clouds.iter().any(|e| total_draws(e) > 0),
            cast_buffs.len() == 2 && cast_buffs.iter().all(|e| total_draws(e) > 0),
            cast_inits.len() == 1 && has_glow_b,
        ),
        Expected::contract(
            "Smoke of Deceit renders cast cloud, buff aura on both smoked allies, and caster-only initiation overhead including smoke_initiation_glow_b.vpcf",
            (true, true, true),
        ),
    );

    let buff_inits = effects_matching(buff, "smoke_initiation");
    let buff_auras = effects_matching(buff, "smoke_of_deceit_buff");
    let buff_diff = luma_diff_pixels(&before.rgba8, &buff.rgba8, 400..1520, 180..860, 20);
    eprintln!(
        "smoke buff_diff={buff_diff} auras={} inits={}",
        buff_auras.len(),
        buff_inits.len()
    );
    expect(
        (
            buff_auras.len() == 2,
            buff_inits.len() == 1,
            buff_diff >= 2000,
        ),
        Expected::contract(
            "active Smoke keeps both buff auras, caster-only initiation, and visible smoked visuals",
            (true, true, true),
        ),
    );

    let broken_buffs = effects_matching(broken, "smoke_of_deceit_buff");
    let broken_inits = effects_matching(broken, "smoke_initiation");
    expect(
        (broken_buffs.is_empty(), broken_inits.is_empty()),
        Expected::contract(
            "Smoke buff and initiation particles clear cleanly when an enemy hero enters break radius",
            (true, true),
        ),
    );

    // Late hydration: playback starts AFTER Smoke was consumed so no hero carries it in inventory.
    let late_buffs = effects_matching(late, "smoke_of_deceit_buff");
    let late_inits = effects_matching(late, "smoke_initiation");
    expect(
        (
            late_buffs.len() == 2 && late_buffs.iter().all(|e| total_draws(e) > 0),
            late_inits.len() == 1 && late_inits.iter().all(|e| total_draws(e) > 0),
        ),
        Expected::contract(
            "consumed Smoke of Deceit still hydrates and renders its buff and initiation effects from active unit modifier inflictors",
            (true, true),
        ),
    );
}

/// Browser parity tests discovered by gate tooling via module name `chromium`.
mod chromium {
    use super::*;

    #[test]
    fn earth_splitter_target_ring_and_smoke_match_in_chromium_webgpu() {
        let native = native_harness();
        let pack = pack_dir(native);
        let native_map = native_frames();
        let parity_ids = [
            "et_1500ms",
            "et_3300ms",
            "ring_before",
            "ring_attack_order",
            "ring_left_click",
            "smoke_0150ms",
            "smoke_1350ms",
            "smoke_5500ms",
        ];
        let specs: Vec<FrameSpec> = all_specs(pack)
            .into_iter()
            .filter(|s| parity_ids.contains(&s.id.as_str()))
            .collect();
        let out = capture_out_dir();
        let _gpu = super::super::gpu_permit();
        let web = WebHarness::discover().expect("Chromium WebGPU harness");
        let web_frames = web
            .capture_batch(&specs)
            .expect("capture Earth Splitter, target ring, and Smoke frames in Chromium WebGPU");

        let mut web_by_id = BTreeMap::new();
        let mut failures = Vec::new();
        for (spec, wf) in specs.iter().zip(web_frames) {
            let nf = &native_map[&spec.id];
            let cmp = compare_captures(nf, &wf, &ParityPolicy::native_vs_web());
            if let Some(dir) = &out {
                save_comparison_artifacts(dir, &spec.id, nf, &wf, &cmp)
                    .expect("save native vs web comparison");
            }
            failures.extend(cmp.failures.iter().map(|why| format!("{}: {why}", spec.id)));
            web_by_id.insert(spec.id.clone(), wf);
        }

        // Also assert the horizontal confirmation-ring footprint directly on Chromium WebGPU pixels.
        let web_fp = measure_red_ring_footprint(
            &web_by_id["ring_before"].rgba8,
            &web_by_id["ring_attack_order"].rgba8,
        );
        let web_ring_ok = is_horizontal_ground_ring(&web_fp);
        eprintln!(
            "web select_unit footprint: pixels={} mid_width={} height={} left_arc={} right_arc={}",
            web_fp.red_pixels, web_fp.mid_width, web_fp.height, web_fp.left_arc, web_fp.right_arc
        );
        expect(
            (failures, web_ring_ok),
            Expected::contract(
                "Earth Splitter, horizontal target-click ring, and Smoke of Deceit match between native Vulkan and Chromium WebGPU",
                (Vec::<String>::new(), true),
            ),
        );
    }
}
