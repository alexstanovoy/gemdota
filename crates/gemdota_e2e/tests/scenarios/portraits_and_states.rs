//! HUD portrait states, invisibility rendering, summon/illusion timed-life overlay (`#xp.ShowLifetimeBar`),
//! and dead selected-unit portrait flash (`.LocalHeroDead`) & desaturate-to-grey (`.UnitDead`) across
//! Native Vulkan and Chromium WebGPU.
use super::{
    deterministic_capture::{capture_out_dir, native_harness},
    pack_cache::ensure_dual_pack,
};
use dotaoss_proto::{
    Cheat, EffectId, HeroId, ItemId, ItemSlot, SlotId, StatusFlags, Target, UnitTemplateId, Vec2,
};
use gemdota_cooker::{CookOptions, HeroSelection, MapChoice};
use gemdota_engine::api::Action;
use gemdota_scratch::Scratch;
use gemdota_testkit::{
    Client, Expected, Server,
    capture::{
        CameraTarget, CaptureBackend, CaptureBatching, CapturePerspective, CaptureScene,
        FrameCapture, FrameSpec, NativeHarness, PanelSnapshot, ParityPolicy, PointerGesture,
        PointerStep, WebHarness, compare_captures, save_comparison_artifacts, world_actors::on_map,
    },
    expect, resolve_dota_dir,
};
use std::{collections::BTreeMap, fs, path::PathBuf, sync::OnceLock};

const VIEWPORT: [u32; 2] = [1920, 1080];
const STAGE: [i32; 2] = [-3900, -3500];
const LEAD_TICKS: u32 = 12;

use gemdota_testkit::stage::{
    capture_map_with_json, order, seat_ability_slot as slot_of, settle, setup, teleport,
};

fn item_slot_of(client: &mut Client, seat: SlotId, key: &str) -> ItemSlot {
    let item = ItemId::from_key(key).unwrap_or_else(|| panic!("unknown item {key}"));
    let frame = client.frame();
    let hero = frame.hero(seat).expect("hero in view");
    let idx = hero
        .observation()
        .items
        .iter()
        .position(|s| s.as_ref().is_some_and(|i| i.id == item))
        .unwrap_or_else(|| panic!("{key} not in inventory"));
    ItemSlot::new(idx as u8).expect("valid slot")
}

struct PortraitRecording {
    sven_aba_replay: Vec<u8>,
    plain_tick: u32,
    aba_coat_tick: u32,
    sven_manta_tick: u32,
    sven_manta_ill_xy: [i32; 2],
    sven_death_tick: u32,
    sven_flash_tick: u32,
    sven_settled_tick: u32,
    sven_xy: [i32; 2],
    bh_np_replay: Vec<u8>,
    bh_visible_tick: u32,
    bh_invis_tick: u32,
    bh_xy: [i32; 2],
    np_treant_tick: u32,
    np_treant_xy: [i32; 2],
}

fn recording() -> &'static PortraitRecording {
    static REC: OnceLock<PortraitRecording> = OnceLock::new();
    REC.get_or_init(|| {
        let scratch = Scratch::new("portraits-and-states");
        let sven_aba_path = scratch.path().join("sven_abaddon.gdr");
        let bh_np_path = scratch.path().join("bh_np.gdr");

        // 1. Sven (plain, Manta illusion coat + timed life, death flash + settled) + Abaddon Borrowed Time coat
        let (
            plain_tick,
            aba_coat_tick,
            sven_manta_tick,
            sven_manta_ill_xy,
            sven_death_tick,
            sven_flash_tick,
            sven_settled_tick,
            sven_xy,
        ) = {
            let server = Server::match_cheats_recording(sven_aba_path.clone());
            let [mut sven, mut aba] = server.playing([HeroId::SVEN, HeroId::ABADDON]);
            setup(&mut sven, Cheat::AllVision { on: true });
            setup(&mut sven, Cheat::StartGame);
            setup(&mut sven, Cheat::CreepSpawning { on: false });
            setup(&mut sven, Cheat::TimeOfDay { night: false });
            setup(&mut sven, Cheat::Wtf { on: true });
            settle(&mut sven, &mut aba);
            setup(
                &mut sven,
                Cheat::Gold {
                    amount: dotaoss_proto::CheatGold::of::<5000>(),
                },
            );
            setup(&mut aba, Cheat::Levels { count: 24 });
            setup(&mut aba, Cheat::MaxAbilities);
            setup(
                &mut sven,
                Cheat::Item {
                    item: ItemId::from_key("item_manta").expect("manta"),
                },
            );
            let base = on_map(STAGE);
            let sven_spot = [base[0] - 260, base[1]];
            let aba_spot = [base[0] + 320, base[1]];
            setup(&mut sven, teleport(sven_spot));
            setup(&mut aba, teleport(aba_spot));
            settle(&mut sven, &mut aba);

            let plain_tick = sven.frame().header().tick;
            let sven_now = {
                let f = sven.frame();
                let u = f.hero(SlotId::of::<0>()).expect("sven").observation();
                [u.pos.x.raw >> 16, u.pos.y.raw >> 16]
            };

            // Abaddon activates Borrowed Time -> teal coat on world model ONLY, NOT on 3D portrait.
            let bt = slot_of(&mut aba, SlotId::of::<1>(), "abaddon_borrowed_time");
            order(&mut aba, Action::Cast(bt, Target::None));
            let bt_eff =
                EffectId::from_key("modifier_abaddon_borrowed_time").expect("borrowed time eff");
            let mut aba_coat_tick = None;
            for _ in 0..45 {
                Client::step(&mut sven, &mut aba);
                let frame = aba.frame();
                let obs = frame
                    .hero(SlotId::of::<1>())
                    .expect("abaddon")
                    .observation();
                if obs.effects.iter().any(|e| e.id == bt_eff) {
                    aba_coat_tick = Some(frame.header().tick);
                    break;
                }
            }
            let _ = aba_coat_tick.expect("Abaddon Borrowed Time active");
            for _ in 0..4 {
                Client::step(&mut sven, &mut aba);
            }
            let aba_coat_sample = aba.frame().header().tick;

            // Sven uses Manta Style -> blue illusion coat on world AND 3D portrait + timed-life bar.
            setup(&mut sven, teleport(sven_spot));
            settle(&mut sven, &mut aba);
            let manta = item_slot_of(&mut sven, SlotId::of::<0>(), "item_manta");
            order(&mut sven, Action::Use(manta, Target::None));
            let mut manta_ill_xy = None;
            for _ in 0..45 {
                Client::step(&mut sven, &mut aba);
                let frame = sven.frame();
                if let Some(ill) = frame
                    .units()
                    .map(|u| u.observation())
                    .find(|u| u.is_illusion && u.owner == Some(SlotId::of::<0>()))
                {
                    manta_ill_xy = Some([ill.pos.x.raw >> 16, ill.pos.y.raw >> 16]);
                    break;
                }
            }
            let manta_ill_xy = manta_ill_xy.expect("Sven Manta illusion spawned");
            // Move real Sven away from the illusion so clicking screen-center selects the illusion cleanly.
            setup(&mut sven, teleport([base[0] + 180, base[1]]));
            settle(&mut sven, &mut aba);
            let manta_tick = sven.frame().header().tick;

            // Bring Sven back and trigger own-hero death cleanly via Cheat::Suicide.
            setup(&mut sven, teleport(sven_spot));
            settle(&mut sven, &mut aba);
            setup(&mut sven, Cheat::Suicide);
            let mut death_tick = None;
            for _ in 0..45 {
                Client::step(&mut sven, &mut aba);
                let frame = sven.frame();
                let dead = frame
                    .players()
                    .iter()
                    .find(|p| p.slot == SlotId::of::<0>())
                    .is_some_and(|p| !p.respawn_left.is_zero());
                if dead {
                    death_tick = Some(frame.header().tick);
                    break;
                }
            }
            let death_tick = death_tick.expect("Sven died");
            for _ in 0..55 {
                Client::step(&mut sven, &mut aba);
            }
            let flash_tick = death_tick + 2;
            let settled_tick = death_tick + 45;
            drop(sven);
            drop(aba);
            drop(server);
            (
                plain_tick,
                aba_coat_sample,
                manta_tick,
                manta_ill_xy,
                death_tick,
                flash_tick,
                settled_tick,
                sven_now,
            )
        };

        // 2. Bounty Hunter Shadow Walk (StatusFlags::INVISIBLE) + NP Treant timed life
        let (bh_visible_tick, bh_invis_tick, bh_xy, np_treant_tick, np_treant_xy) = {
            let server = Server::match_cheats_recording(bh_np_path.clone());
            let [mut bh, mut np] = server.playing([HeroId::BOUNTY_HUNTER, HeroId::FURION]);
            setup(&mut bh, Cheat::AllVision { on: true });
            setup(&mut bh, Cheat::StartGame);
            setup(&mut bh, Cheat::CreepSpawning { on: false });
            setup(&mut bh, Cheat::TimeOfDay { night: false });
            setup(&mut bh, Cheat::Wtf { on: true });
            settle(&mut bh, &mut np);
            for p in [&mut bh, &mut np] {
                setup(p, Cheat::Levels { count: 24 });
                setup(p, Cheat::MaxAbilities);
            }
            let base = on_map(STAGE);
            let bh_spot = [base[0] - 260, base[1]];
            let np_spot = [base[0] + 180, base[1]];
            setup(&mut bh, teleport(bh_spot));
            setup(&mut np, teleport(np_spot));
            settle(&mut bh, &mut np);

            let bh_visible_tick = bh.frame().header().tick;
            let bh_now = {
                let f = bh.frame();
                let u = f.hero(SlotId::of::<0>()).expect("bh").observation();
                [u.pos.x.raw >> 16, u.pos.y.raw >> 16]
            };
            let wind_walk = slot_of(&mut bh, SlotId::of::<0>(), "bounty_hunter_wind_walk");
            order(&mut bh, Action::Cast(wind_walk, Target::None));
            let mut bh_invis_tick = None;
            for _ in 0..60 {
                Client::step(&mut bh, &mut np);
                let frame = bh.frame();
                let obs = frame.hero(SlotId::of::<0>()).expect("bh").observation();
                if (obs.statuses.bits & StatusFlags::INVISIBLE) != 0 {
                    // Advance 45 ticks (1.5s) past fade-in so the Shadow Walk smoke burst has
                    // completely dissipated and Bounty Hunter's clear-glass translucency is unobstructed.
                    for _ in 0..45 {
                        Client::step(&mut bh, &mut np);
                    }
                    bh_invis_tick = Some(bh.frame().header().tick);
                    break;
                }
            }
            let bh_invis_tick = bh_invis_tick.expect("Bounty Hunter entered Shadow Walk invis");

            // NP casts Sprout + Nature's Call to spawn Treants with timed life.
            let sprout = slot_of(&mut np, SlotId::of::<1>(), "furion_sprout");
            let call = slot_of(&mut np, SlotId::of::<1>(), "furion_force_of_nature");
            let sprout_at = Vec2::from_ints(np_spot[0] + 120, np_spot[1]);
            order(&mut np, Action::Cast(sprout, Target::Pos(sprout_at)));
            for _ in 0..16 {
                Client::step(&mut bh, &mut np);
            }
            order(&mut np, Action::Cast(call, Target::Pos(sprout_at)));
            let treant_tpl =
                UnitTemplateId::from_key("npc_dota_furion_treant").expect("treant template");
            let mut treant_xy = None;
            for _ in 0..45 {
                Client::step(&mut bh, &mut np);
                let frame = np.frame();
                if let Some(t) = frame
                    .units()
                    .map(|u| u.observation())
                    .find(|u| u.template == Some(treant_tpl))
                {
                    treant_xy = Some([t.pos.x.raw >> 16, t.pos.y.raw >> 16]);
                    break;
                }
            }
            let treant_xy = treant_xy.expect("NP Treant spawned");
            // Move NP far from Treant so clicking screen-center hits the Treant cleanly.
            setup(&mut np, teleport([base[0] - 260, base[1]]));
            settle(&mut bh, &mut np);
            let treant_tick = np.frame().header().tick;
            drop(bh);
            drop(np);
            drop(server);
            (
                bh_visible_tick,
                bh_invis_tick,
                bh_now,
                treant_tick,
                treant_xy,
            )
        };

        PortraitRecording {
            sven_aba_replay: fs::read(&sven_aba_path).expect("read sven_abaddon.gdr"),
            plain_tick,
            aba_coat_tick,
            sven_manta_tick,
            sven_manta_ill_xy,
            sven_death_tick,
            sven_flash_tick,
            sven_settled_tick,
            sven_xy,
            bh_np_replay: fs::read(&bh_np_path).expect("read bh_np.gdr"),
            bh_visible_tick,
            bh_invis_tick,
            bh_xy,
            np_treant_tick,
            np_treant_xy,
        }
    })
}

fn portraits_pack_dir(native: &NativeHarness) -> &'static PathBuf {
    static PACK: OnceLock<PathBuf> = OnceLock::new();
    PACK.get_or_init(|| {
        let mut opts = CookOptions::for_map(
            resolve_dota_dir(),
            MapChoice::Dota,
            HeroSelection::List(vec![
                "npc_dota_hero_sven".into(),
                "npc_dota_hero_abaddon".into(),
                "npc_dota_hero_bounty_hunter".into(),
                "npc_dota_hero_furion".into(),
            ]),
        );
        opts.include_all_units = false;
        opts.include_demo_map = false;
        opts.include_audio = false;
        opts.tier = native.asset_tier();
        ensure_dual_pack(&opts)
    })
}

fn click_center() -> Vec<PointerStep> {
    let pt = [VIEWPORT[0] / 2, VIEWPORT[1] / 2 - 20];
    vec![
        PointerStep::move_pixel(pt, 0),
        PointerStep::pixel_gesture(pt, PointerGesture::Down, 0),
        PointerStep::pixel_gesture(pt, PointerGesture::Up, 50_000_000),
    ]
}

fn spec(
    id: &str,
    replay: &[u8],
    (tick, play_from): (u32, u32),
    camera: CameraTarget,
    perspective: CapturePerspective,
    pointer_steps: Vec<PointerStep>,
    pack: &std::path::Path,
) -> FrameSpec {
    FrameSpec {
        id: id.to_owned(),
        scene: CaptureScene::Playback { frames_per_tick: 1 },
        replay_path: None,
        replay_bytes: Some(replay.to_vec()),
        pack_dir: pack.to_path_buf(),
        tick,
        play_from_tick: Some(play_from),
        fraction_q16: 0,
        perspective,
        viewport: VIEWPORT,
        camera,
        zoom_steps: 0,
        key_steps: Vec::new(),
        pointer_steps,
        batching: CaptureBatching::Indirect,
    }
}

fn specs(native: &NativeHarness) -> Vec<FrameSpec> {
    let rec = recording();
    let pack = portraits_pack_dir(native);
    vec![
        spec(
            "sven_plain",
            &rec.sven_aba_replay,
            (rec.plain_tick, rec.plain_tick.saturating_sub(LEAD_TICKS)),
            CameraTarget::FocusPoint(rec.sven_xy),
            CapturePerspective::Radiant,
            Vec::new(),
            pack,
        ),
        spec(
            "abaddon_plain",
            &rec.sven_aba_replay,
            (rec.plain_tick, rec.plain_tick.saturating_sub(LEAD_TICKS)),
            CameraTarget::FocusSeat(1),
            CapturePerspective::Dire,
            Vec::new(),
            pack,
        ),
        spec(
            "abaddon_borrowed_time",
            &rec.sven_aba_replay,
            (rec.aba_coat_tick, rec.plain_tick),
            CameraTarget::FocusSeat(1),
            CapturePerspective::Dire,
            Vec::new(),
            pack,
        ),
        spec(
            "sven_manta_illusion",
            &rec.sven_aba_replay,
            (
                rec.sven_manta_tick,
                rec.sven_manta_tick.saturating_sub(LEAD_TICKS),
            ),
            CameraTarget::FocusPoint(rec.sven_manta_ill_xy),
            CapturePerspective::Radiant,
            click_center(),
            pack,
        ),
        spec(
            "sven_dead_flash",
            &rec.sven_aba_replay,
            (rec.sven_flash_tick, rec.sven_death_tick.saturating_sub(6)),
            CameraTarget::FocusPoint(rec.sven_xy),
            CapturePerspective::Radiant,
            Vec::new(),
            pack,
        ),
        spec(
            "sven_dead_settled",
            &rec.sven_aba_replay,
            (rec.sven_settled_tick, rec.sven_death_tick.saturating_sub(6)),
            CameraTarget::FocusPoint(rec.sven_xy),
            CapturePerspective::Radiant,
            Vec::new(),
            pack,
        ),
        spec(
            "sven_dead_enemy",
            &rec.sven_aba_replay,
            (rec.sven_settled_tick, rec.sven_death_tick.saturating_sub(6)),
            CameraTarget::FocusSeat(0),
            CapturePerspective::Dire,
            Vec::new(),
            pack,
        ),
        spec(
            "bh_visible",
            &rec.bh_np_replay,
            (
                rec.bh_visible_tick,
                rec.bh_visible_tick.saturating_sub(LEAD_TICKS),
            ),
            CameraTarget::FocusPoint(rec.bh_xy),
            CapturePerspective::Radiant,
            Vec::new(),
            pack,
        ),
        spec(
            "bh_invisible",
            &rec.bh_np_replay,
            (rec.bh_invis_tick, rec.bh_visible_tick),
            CameraTarget::FocusPoint(rec.bh_xy),
            CapturePerspective::Radiant,
            Vec::new(),
            pack,
        ),
        spec(
            "np_treant_lifetime",
            &rec.bh_np_replay,
            (
                rec.np_treant_tick,
                rec.np_treant_tick.saturating_sub(LEAD_TICKS),
            ),
            CameraTarget::FocusPoint(rec.np_treant_xy),
            CapturePerspective::Dire,
            click_center(),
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
            capture_out_dir().map(|d| d.join("portraits_and_states")),
            "portrait states, invisibility, timed-life, and death stages",
        )
    })
}

fn find_panel<'a>(frame: &'a FrameCapture, id: &str) -> Option<&'a PanelSnapshot> {
    frame.ui.panels.iter().find(|p| p.id == id && p.visible)
}

fn portrait_interior_rgb(frame: &FrameCapture) -> [f64; 3] {
    let p = find_panel(frame, "portraitHUD").expect("visible portraitHUD");
    let [w, h] = frame.meta.viewport;
    let x0 = ((p.rect_q6[0] >> 6).max(0) as u32).min(w);
    let y0 = ((p.rect_q6[1] >> 6).max(0) as u32).min(h);
    let pw = ((p.rect_q6[2] >> 6).max(0) as u32).min(w - x0);
    let ph = ((p.rect_q6[3] >> 6).max(0) as u32).min(h - y0);
    let sx0 = x0 + pw / 8;
    let sx1 = x0 + (pw * 5) / 8;
    let sy0 = y0 + ph / 6;
    let sy1 = y0 + (ph * 5) / 6;
    let mut sum = [0.0f64; 3];
    let mut n = 0.0f64;
    for y in sy0..sy1 {
        for x in sx0..sx1 {
            let idx = ((y * w + x) * 4) as usize;
            sum[0] += f64::from(frame.rgba8[idx]);
            sum[1] += f64::from(frame.rgba8[idx + 1]);
            sum[2] += f64::from(frame.rgba8[idx + 2]);
            n += 1.0;
        }
    }
    [
        sum[0] / n.max(1.0),
        sum[1] / n.max(1.0),
        sum[2] / n.max(1.0),
    ]
}

fn rect_mean_diff(a: &FrameCapture, b: &FrameCapture, rect: [u32; 4]) -> f64 {
    let [w, _] = a.meta.viewport;
    let [x0, y0, x1, y1] = rect;
    let mut sum = 0.0f64;
    let mut n = 0.0f64;
    for y in y0..y1 {
        for x in x0..x1 {
            let idx = ((y * w + x) * 4) as usize;
            let dr = f64::from(a.rgba8[idx].abs_diff(b.rgba8[idx]));
            let dg = f64::from(a.rgba8[idx + 1].abs_diff(b.rgba8[idx + 1]));
            let db = f64::from(a.rgba8[idx + 2].abs_diff(b.rgba8[idx + 2]));
            sum += (dr + dg + db) / 3.0;
            n += 1.0;
        }
    }
    sum / n.max(1.0)
}

#[test]
fn invisibility_renders_translucent_world_body_while_keeping_opaque_hud_portrait() {
    let map = frames();
    let vis = &map["bh_visible"];
    let inv = &map["bh_invisible"];

    // Center world box around BH visibly changes when BH turns translucent & drops ground shadow.
    let world_diff = rect_mean_diff(vis, inv, [820, 400, 1100, 680]);
    // HUD 3D portrait stays opaque full-color (no invisibility wash or desaturation).
    let vis_rgb = portrait_interior_rgb(vis);
    let inv_rgb = portrait_interior_rgb(inv);
    let portrait_delta = (vis_rgb[0] - inv_rgb[0])
        .abs()
        .max((vis_rgb[1] - inv_rgb[1]).abs())
        .max((vis_rgb[2] - inv_rgb[2]).abs());

    expect(
        (world_diff > 2.5, inv_rgb[0] > 40.0, portrait_delta < 25.0),
        Expected::contract(
            "StatusFlags::INVISIBLE renders Bounty Hunter translucent in the world while keeping his 3D HUD portrait opaque",
            (true, true, true),
        ),
    );
}

#[test]
fn portrait_status_coats_apply_only_to_illusions_and_timed_life_bar_shows_for_illusions_and_summons()
 {
    let map = frames();
    let plain = &map["sven_plain"];
    let aba_plain = &map["abaddon_plain"];
    let aba_coat = &map["abaddon_borrowed_time"];
    let manta = &map["sven_manta_illusion"];
    let treant = &map["np_treant_lifetime"];

    // Abaddon Borrowed Time coats his world model teal, NOT his 3D HUD portrait.
    let coat_world_diff = rect_mean_diff(aba_plain, aba_coat, [780, 380, 1140, 700]);
    let aba_plain_rgb = portrait_interior_rgb(aba_plain);
    let aba_coat_rgb = portrait_interior_rgb(aba_coat);
    let coat_portrait_delta = (aba_plain_rgb[0] - aba_coat_rgb[0])
        .abs()
        .max((aba_plain_rgb[1] - aba_coat_rgb[1]).abs())
        .max((aba_plain_rgb[2] - aba_coat_rgb[2]).abs());

    // Manta illusion paints Sven's 3D portrait blue AND shows #xp.ShowLifetimeBar + countdown.
    let plain_rgb = portrait_interior_rgb(plain);
    let manta_rgb = portrait_interior_rgb(manta);
    let manta_blue_shift = (manta_rgb[2] - manta_rgb[0]) - (plain_rgb[2] - plain_rgb[0]);

    let check_lifetime_bar = |frame: &FrameCapture| -> (bool, bool, bool) {
        let xp_cls = find_panel(frame, "xp")
            .is_some_and(|p| p.classes.iter().any(|c| c == "ShowLifetimeBar"));
        let bar_vis = find_panel(frame, "LifetimeProgress").is_some();
        let label_ok = find_panel(frame, "LifetimeLabel")
            .and_then(|p| p.text.as_deref())
            .is_some_and(|t| t.contains(':') && t.chars().any(|c| c.is_ascii_digit()));
        (xp_cls, bar_vis, label_ok)
    };

    let treant_named = find_panel(treant, "UnitNameLabel")
        .and_then(|p| p.text.as_deref())
        .is_some_and(|t| t.eq_ignore_ascii_case("treant"));

    expect(
        (
            coat_world_diff > 2.5,
            coat_portrait_delta < 25.0,
            manta_blue_shift > 15.0,
            check_lifetime_bar(manta),
            check_lifetime_bar(treant),
            treant_named,
        ),
        Expected::contract(
            "Borrowed Time coats only the world body, Manta illusion coats the 3D portrait blue, and both Manta illusions and NP Treants show #xp.ShowLifetimeBar with progress, countdown, and summon name",
            (
                true,
                true,
                true,
                (true, true, true),
                (true, true, true),
                true,
            ),
        ),
    );
}

#[test]
fn dead_selected_unit_portrait_flashes_desaturates_and_keeps_frozen_3d_portrait() {
    let map = frames();
    let alive = &map["sven_plain"];
    let flash = &map["sven_dead_flash"];
    let settled = &map["sven_dead_settled"];
    let enemy = &map["sven_dead_enemy"];

    let has_class = |frame: &FrameCapture, id: &str, cls: &str| {
        find_panel(frame, id).is_some_and(|p| p.classes.iter().any(|c| c == cls))
    };

    let alive_rgb = portrait_interior_rgb(alive);
    let flash_rgb = portrait_interior_rgb(flash);
    let settled_rgb = portrait_interior_rgb(settled);
    let enemy_rgb = portrait_interior_rgb(enemy);

    let luma = |rgb: [f64; 3]| 0.2126 * rgb[0] + 0.7152 * rgb[1] + 0.0722 * rgb[2];
    // Alive Sven is red-dominant; dead portrait applies cyan-grey wash (.UnitDead #portraitHUD).
    let alive_red_bias = alive_rgb[0] - alive_rgb[1];
    let settled_red_bias = settled_rgb[0] - settled_rgb[1];
    // `@keyframes DeathHUDPulse` peaks at 5% (~60ms) with `brightness: 1.5; wash-color: #64FF9D`,
    // pulsing `#center_block` brightly emerald-green relative to the settled dead HUD.
    let flash_green_pulse = (flash_rgb[1] - flash_rgb[0]) - (settled_rgb[1] - settled_rgb[0]);
    let hud_flash_diff = rect_mean_diff(flash, settled, [700, 910, 1220, 1060]);

    // Tight band around live Dota 7029 dead portrait brightness (~29.5 mean left of respawn
    // digits): dim enough that #DeathGradient crimson dominates the lower dead portrait, never
    // bright teal (~80) and never pitch black.
    let settled_luma = luma(settled_rgb);
    let enemy_luma = luma(enemy_rgb);
    let settled_in_dota_band = (22.0..=40.0).contains(&settled_luma);
    let enemy_in_dota_band = (22.0..=40.0).contains(&enemy_luma);
    // Verify `#DeathGradient` crimson wash is visible across the lower third of the dead portrait.
    let lower_dead_red_tint = {
        let p = find_panel(settled, "portraitHUD").expect("visible portraitHUD");
        let [w, h] = settled.meta.viewport;
        let x0 = ((p.rect_q6[0] >> 6).max(0) as u32).min(w);
        let y0 = ((p.rect_q6[1] >> 6).max(0) as u32).min(h);
        let pw = ((p.rect_q6[2] >> 6).max(0) as u32).min(w - x0);
        let ph = ((p.rect_q6[3] >> 6).max(0) as u32).min(h - y0);
        let mut r_sum = 0.0f64;
        let mut g_sum = 0.0f64;
        let mut n = 0.0f64;
        for y in (y0 + (ph * 3) / 4)..(y0 + ph.saturating_sub(2)) {
            for x in (x0 + pw / 8)..(x0 + (pw * 7) / 8) {
                let idx = ((y * w + x) * 4) as usize;
                r_sum += f64::from(settled.rgba8[idx]);
                g_sum += f64::from(settled.rgba8[idx + 1]);
                n += 1.0;
            }
        }
        (r_sum - g_sum) / n.max(1.0) > 8.0
    };

    expect(
        (
            has_class(flash, "center_block", "UnitDead"),
            has_class(flash, "center_block", "LocalHeroDead"),
            has_class(settled, "center_block", "UnitDead"),
            has_class(settled, "center_block", "LocalHeroDead"),
            has_class(enemy, "center_block", "UnitDead"),
            !has_class(enemy, "center_block", "LocalHeroDead"),
            settled_red_bias < alive_red_bias - 8.0,
            settled_in_dota_band,
            enemy_in_dota_band,
            lower_dead_red_tint,
            flash_green_pulse > 12.0 && hud_flash_diff > 6.0,
        ),
        Expected::contract(
            "dead own hero sets .UnitDead + .LocalHeroDead with emerald flash then dimmed desaturated 3D portrait matching build 7029 brightness (~29.5) and #DeathGradient crimson wash, while dead enemy sets .UnitDead without .LocalHeroDead",
            (
                true, true, true, true, true, true, true, true, true, true, true,
            ),
        ),
    );
}

mod chromium {
    use super::*;

    #[test]
    fn portraits_invis_lifetime_and_death_match_in_browser_webgpu() {
        let native = native_harness();
        let list: Vec<_> = specs(native)
            .into_iter()
            .filter(|s| {
                matches!(
                    s.id.as_str(),
                    "bh_invisible"
                        | "sven_manta_illusion"
                        | "np_treant_lifetime"
                        | "sven_dead_settled"
                )
            })
            .collect();
        let native_map = frames();
        let out = capture_out_dir();
        let _gpu = super::super::gpu_permit();
        let web = WebHarness::discover().expect("Chromium WebGPU harness");
        let web_frames = web
            .capture_batch(&list)
            .expect("capture portrait/state frames in Chromium WebGPU");
        let mut failures = Vec::new();
        for (spec, wf) in list.iter().zip(&web_frames) {
            let nf = &native_map[&spec.id];
            let cmp = compare_captures(nf, wf, &ParityPolicy::native_vs_web());
            if let Some(out) = &out {
                save_comparison_artifacts(out, &spec.id, nf, wf, &cmp)
                    .expect("save portraits_and_states parity comparison");
            }
            failures.extend(cmp.failures.iter().map(|why| format!("{}: {why}", spec.id)));
        }
        expect(
            failures,
            Expected::contract(
                "invisibility, Manta portrait coat, timed-life bar, and dead portrait match between Native Vulkan and Chromium WebGPU",
                Vec::<String>::new(),
            ),
        );
    }
}

#[test]
#[ignore = "red: GD-G09-024: the HUD is not told that the unit is silenced, muted or stunned"]
fn a_silenced_hero_wears_a_mask_over_its_portrait() {
    use super::{
        duel::{Aim, Duel},
        hud_heroes::place,
        screen::at,
    };
    use dotaoss_proto::{Cheat, ControlKind, ModifierTicks, Target};
    use gemdota_engine::api::Input;

    let white_of_portrait = |screen: &super::screen::Screen| {
        let portrait = place(screen.ui(), &["PortraitContainer"]);
        screen
            .colours(portrait)
            .into_iter()
            .filter(|c| c.iter().all(|&part| part > 190))
            .count()
    };
    let root_has = |screen: &super::screen::Screen, class: &str| {
        let ui = screen.ui();
        ui.panel(ui.root())
            .expect("HUD root")
            .classes
            .iter()
            .any(|c| c == class)
    };

    let mut duel = Duel::against(HeroId::HUSKAR, HeroId::AXE, [450, 0]);
    duel.give("item_mask_of_madness");
    duel.ticks(10);
    let before = white_of_portrait(&duel.screen);
    duel.screen.forget();
    duel.cast("item_mask_of_madness", Aim::Nobody);
    duel.ticks(25);
    duel.expect_heard(&[("DOTA_Item.MaskOfMadness.Activate", 1)]);
    let own_silenced = root_has(&duel.screen, "UnitSilenced");
    let mask_visible = white_of_portrait(&duel.screen) > before + 300;
    duel.ticks(200);

    let own = duel.own();
    duel.cheat(Cheat::Control {
        target: Target::Unit(own),
        control: ControlKind::Mute,
        ticks: ModifierTicks::new(60).expect("ticks"),
    });
    duel.ticks(10);
    let own_muted = root_has(&duel.screen, "UnitMuted");
    duel.ticks(65);

    duel.cheat(Cheat::Control {
        target: Target::Unit(own),
        control: ControlKind::Stun,
        ticks: ModifierTicks::new(60).expect("ticks"),
    });
    duel.ticks(10);
    let own_stunned = root_has(&duel.screen, "UnitStunned");
    duel.ticks(65);

    // Inspected silenced enemy also sets UnitSilenced on the HUD root.
    let foe = duel.foe.expect("enemy Axe");
    duel.cheat(Cheat::Control {
        target: Target::Unit(foe),
        control: ControlKind::Silence,
        ticks: ModifierTicks::new(120).expect("ticks"),
    });
    let now = at(duel.screen.now);
    let stamp = duel
        .screen
        .presenter
        .match_snapshot(now)
        .frame
        .expect("frame")
        .presented();
    duel.screen
        .presenter
        .input(now, Input::Select(stamp, foe))
        .expect("select silenced enemy");
    duel.ticks(10);
    let foe_silenced = root_has(&duel.screen, "UnitSilenced");

    expect(
        (
            own_silenced,
            mask_visible,
            own_muted,
            own_stunned,
            foe_silenced,
        ),
        Expected::contract(
            "HUD root sets UnitSilenced (with portrait mask), UnitMuted, and UnitStunned for own and inspected units",
            (true, true, true, true, true),
        ),
    );
}

#[test]
#[ignore = "red: GD-G21-013: nothing throws a shadow on a portrait"]
fn sven_stands_in_his_own_shadow_on_his_portrait_as_he_answers() {
    use super::{
        hud_heroes::{expect_that, place, roster_pack},
        roster_sweep::AudioWatch,
        screen::{Screen, at},
    };
    let _gpu = super::gpu_permit();
    let mut screen = Screen::new(roster_pack(), [1920, 1080]);
    screen.play_demo(HeroId::SVEN);
    let mut audio = AudioWatch::attach(&mut screen);
    audio.wait_quiet(&mut screen, 210);
    let start = screen
        .presenter
        .match_snapshot(at(screen.now))
        .frame
        .expect("frame")
        .hero(SlotId::of::<0>())
        .expect("Sven")
        .observation()
        .pos;
    let portrait_rect = place(screen.ui(), &["PortraitContainer"]);
    let flooded = |screen: &Screen| {
        let colours = screen.colours(portrait_rect);
        let orange = colours
            .iter()
            .filter(|[r, g, _]| *r > 110 && u32::from(*r) > 2 * u32::from(*g))
            .count();
        orange as f64 / colours.len().max(1) as f64
    };
    audio.forget(&mut screen);
    screen.order(Action::Move(start + Vec2::from_ints(300, 0)));
    let mut shares = Vec::new();
    for _ in 0..6 {
        audio.ticks(&mut screen, 15);
        shares.push(flooded(&screen));
    }
    let answers = audio.heard_prefix("sven_sven_");
    expect(
        (answers, audio.peak > 0.05),
        Expected::contract("Sven answers the move order once aloud", (1, true)),
    );
    let most = shares.iter().copied().fold(0.0, f64::max);
    expect_that(
        &shares,
        most < 0.06,
        "Sven's portrait stays under 6% orange key-light flood thanks to self-shadowing",
    );
}
