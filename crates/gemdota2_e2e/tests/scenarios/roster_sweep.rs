//! Full 128-hero E2E runtime hydrate/pose/pick/portrait sweep and real 10-hero 5v5
//! teamfight GPU residency & WebGPU core-limit budget stress verification.
use dotaoss_proto::{HeroId, SlotId, UnitKind, UnitTemplateId};
use gemdota2_anim::{
    Age, AnimIntent, Animator, DrawKey as AnimDrawKey, GameTime as AnimGameTime,
    InstanceId as AnimInstanceId, MatchId as AnimMatchId, OccurrenceId as AnimOccurrenceId,
    Perspective as AnimPerspective, Phase as AnimPhase, PoseSampler, Rate as AnimRate, Selection,
    SequenceGraph, Slot as AnimSlot, Timing as AnimTiming, gpu as anim_gpu,
};
use gemdota2_assets::AssetState;
use gemdota2_cooker::{CookOptions, HeroSelection, MapChoice};
use gemdota2_draw::{Bone, PORTABLE_MAX_BUFFER_BYTES};
use gemdota2_engine::api::{
    Clock, Control, Duration, Input, InstanceKey, Perspective, PickMesh, Tick,
};
use gemdota2_feed::Match;
use gemdota2_present::Presenter;
use gemdota2_render::Batching;
use gemdota2_testkit::{
    Expected, Manual, all_hero_kits,
    capture::{cases, native::mount_pack_any},
    expect, resolve_dota_dir,
};
use std::collections::BTreeSet;

const WEBGPU_MAX_STORAGE_BINDING_BYTES: u64 = 128 << 20;

#[derive(Debug, PartialEq, Eq)]
struct RosterSweepSummary {
    total_heroes: usize,
    posed_portrait_heroes: usize,
    pickable_heroes: usize,
    showcase_loadout_heroes: usize,
    distinct_pedestals_ok: bool,
    hovering_heroes_ok: bool,
    mount_errors: u32,
    rig_errors: u32,
    has_menu: bool,
    particle_defs_ok: bool,
    sound_bank_ok: bool,
    failures: Vec<String>,
}

fn quat_rotate(q: [f32; 4], v: [f32; 3]) -> [f32; 3] {
    let t = [
        2.0 * (q[1] * v[2] - q[2] * v[1]),
        2.0 * (q[2] * v[0] - q[0] * v[2]),
        2.0 * (q[0] * v[1] - q[1] * v[0]),
    ];
    [
        v[0] + q[3] * t[0] + (q[1] * t[2] - q[2] * t[1]),
        v[1] + q[3] * t[1] + (q[2] * t[0] - q[0] * t[2]),
        v[2] + q[3] * t[2] + (q[0] * t[1] - q[1] * t[0]),
    ]
}

fn mul_bone_q16(a: &[[i32; 4]; 3], b: &[[i32; 4]; 3]) -> [[i32; 4]; 3] {
    let mut out = [[0_i32; 4]; 3];
    for r in 0..3 {
        let ar = a[r];
        for c in 0..4 {
            let mut sum = i64::from(ar[0]) * i64::from(b[0][c])
                + i64::from(ar[1]) * i64::from(b[1][c])
                + i64::from(ar[2]) * i64::from(b[2][c]);
            if c == 3 {
                sum += i64::from(ar[3]) << 16;
            }
            out[r][c] = (sum >> 16).clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32;
        }
    }
    out
}

fn skin_point(
    pos_q16: [i64; 3],
    skin: Option<gemdota2_assets::model::Weights>,
    secondary: Option<gemdota2_assets::model::Weights>,
    bones: &[[[i32; 4]; 3]],
) -> [f32; 3] {
    let p = [
        pos_q16[0] as f32 / 65536.0,
        pos_q16[1] as f32 / 65536.0,
        pos_q16[2] as f32 / 65536.0,
    ];
    let Some(primary) = skin else {
        return p;
    };
    let mut acc = [0.0_f32; 3];
    let mut wsum = 0.0_f32;
    for set in [Some(primary), secondary].into_iter().flatten() {
        for (j, w_raw) in set.joints.into_iter().zip(set.weights) {
            if w_raw == 0 {
                continue;
            }
            let Some(bone) = bones.get(usize::from(j)) else {
                continue;
            };
            let w = f32::from(w_raw) / 32768.0;
            for axis in 0..3 {
                let row = bone[axis];
                let m = (row[0] as f32 * p[0]
                    + row[1] as f32 * p[1]
                    + row[2] as f32 * p[2]
                    + row[3] as f32)
                    / 65536.0;
                acc[axis] += w * m;
            }
            wsum += w;
        }
    }
    if wsum > 1e-4 {
        acc.map(|v| v / wsum)
    } else {
        p
    }
}

struct ShowcaseProjector {
    hero_rot: [f32; 4],
    hero_scale: f32,
    vp: [[f32; 4]; 4],
    panel_rect: [f32; 4],
}

fn project_model_bounds(
    model: &gemdota2_assets::Model,
    bones: &[[[i32; 4]; 3]],
    proj: &ShowcaseProjector,
    bounds: &mut [f32; 4],
    projected: &mut usize,
) {
    let Some(lvl) = model.levels().next() else {
        return;
    };
    let vp = &proj.vp;
    let panel_rect = proj.panel_rect;
    for mesh in model.visible(lvl, model.default_mask) {
        for buf in &mesh.buffers {
            let n = buf.positions.len();
            for i in 0..n {
                let Some(pos) = buf.positions.get(i) else {
                    continue;
                };
                let skinned = skin_point(
                    pos,
                    buf.skin.get(i).copied(),
                    buf.secondary.get(i).copied(),
                    bones,
                );
                let rotated = quat_rotate(proj.hero_rot, skinned).map(|v| v * proj.hero_scale);
                let cx = vp[0][0] * rotated[0]
                    + vp[1][0] * rotated[1]
                    + vp[2][0] * rotated[2]
                    + vp[3][0];
                let cy = vp[0][1] * rotated[0]
                    + vp[1][1] * rotated[1]
                    + vp[2][1] * rotated[2]
                    + vp[3][1];
                let cw = vp[0][3] * rotated[0]
                    + vp[1][3] * rotated[1]
                    + vp[2][3] * rotated[2]
                    + vp[3][3];
                if !cw.is_finite() || cw <= 1e-3 {
                    continue;
                }
                let sx = panel_rect[0] + (cx / cw + 1.0) * 0.5 * panel_rect[2];
                let sy = panel_rect[1] + (1.0 - cy / cw) * 0.5 * panel_rect[3];
                if !sx.is_finite() || !sy.is_finite() {
                    continue;
                }
                bounds[0] = bounds[0].min(sx);
                bounds[1] = bounds[1].max(sx);
                bounds[2] = bounds[2].min(sy);
                bounds[3] = bounds[3].max(sy);
                *projected += 1;
            }
        }
    }
}

fn resolve_showcase_layout_rects(
    client: &mut gemdota2_client::Client,
    mut at: gemdota2_engine::api::Instant,
) -> ([f32; 4], f32) {
    let _ = client.prepare_frame(at).expect("initial dashboard frame");
    let click_panel = |client: &mut gemdota2_client::Client,
                       at: &mut gemdota2_engine::api::Instant,
                       path: &[&str]| {
        let ui = client.active_ui().expect("active dashboard UI");
        let mut cursor = ui.root();
        for seg in path {
            cursor = ui
                .resolve(cursor, seg)
                .unwrap_or_else(|e| panic!("resolve {path:?} at {seg}: {e:?}"));
        }
        let phys = ui
            .viewport()
            .physical(ui.panel(cursor).expect("panel").geometry.bounds());
        let px = [
            ((phys[0].raw() + phys[2].raw() / 2) / 64).max(0) as u32,
            ((phys[1].raw() + phys[3].raw() / 2) / 64).max(0) as u32,
        ];
        client
            .on_pointer(
                *at,
                gemdota2_ui::Pointer::Mouse,
                gemdota2_engine::api::Gesture::Down,
                px,
                false,
            )
            .expect("pointer down");
        client
            .on_pointer(
                *at,
                gemdota2_ui::Pointer::Mouse,
                gemdota2_engine::api::Gesture::Up,
                px,
                false,
            )
            .expect("pointer up");
        let _ = client.prepare_frame(*at).expect("frame at click");
        *at = at
            .after(Duration::from_nanos(250_000_000))
            .expect("advance");
        let _ = client.prepare_frame(*at).expect("frame after click");
    };
    click_panel(client, &mut at, &["TopBarHeroes"]);
    click_panel(client, &mut at, &["HeroGrid", "Card1"]);
    let ui = client.active_ui().expect("showcase UI");
    let rect_of = |name: &str| -> [f32; 4] {
        let id = ui.resolve(ui.root(), name).expect(name);
        let phys = ui
            .viewport()
            .physical(ui.panel(id).expect(name).geometry.bounds());
        phys.map(|v| v.raw() as f32 / 64.0)
    };
    let preview = rect_of("FocusedHeroSetPreview");
    let nav = rect_of("TopBarSecondaryContainer");
    (preview, nav[1] + nav[3])
}

#[derive(Debug, PartialEq, Eq)]
struct FiveVFiveStressSummary {
    drawn_distinct_heroes: usize,
    particles_active: bool,
    bex_every_sample_exact: bool,
    residency_failures: u64,
    overlay_upload_fallbacks: u64,
    particle_upload_failures: u64,
    actors_capped: u64,
    live_particle_spawn_failures: u64,
    live_particle_global_wipes: u64,
    evicted_effects: u64,
    scene_rebuilds: u64,
    mount_errors: u32,
    anim_rebuilds_bounded: bool,
    eval_pipeline_compiles: u64,
    resident_headroom_positive: bool,
    vertex_headroom_positive: bool,
    within_webgpu_buffer_limit: bool,
    within_webgpu_storage_limit: bool,
}

#[test]
fn all_128_heroes_hydrate_pose_pick_portrait_hud_and_sound_bank() {
    let native = super::deterministic_capture::native_harness();
    let dota_dir = resolve_dota_dir();
    let mut options = CookOptions::for_map(dota_dir, MapChoice::Dota, HeroSelection::All);
    options.tier = native.asset_tier();
    options.skip_mips = 2;
    options.include_world = false;
    options.include_all_units = false;
    options.include_hud = true;
    options.include_particles = true;
    options.include_audio = true;

    let pack_dir = super::pack_cache::ensure_dual_pack(&options);

    // Mount and hydrate through a real `Client` on the cached 128-hero pack (single pack
    // residency; cook-level catalog/icon/particle/SoundBank coverage lives in `roster_audit`).
    let mut clock = Clock::new(Manual::default());
    let base = clock.now().expect("base clock");
    let mut client = gemdota2_client::Client::new(Match::network(), base, [1280, 720]);
    mount_pack_any(&mut client, base, &pack_dir).expect("mount 128-hero pack into Client");
    client.hydrate_pack(base);
    let (showcase_rect, nav_bottom_y) = resolve_showcase_layout_rects(&mut client, base);
    let showcase_aspect = showcase_rect[2] / showcase_rect[3].max(1.0);
    let mount_stats = client.mount_stats();
    let app = client.session().app();
    let pack = app.pack().expect("mounted 128-hero pack");
    let assets = app.assets().expect("mounted 128-hero assets");
    let desc = app
        .boot_descriptor()
        .expect("mounted 128-hero boot descriptor");

    let kits = all_hero_kits();
    let mut failures = Vec::new();
    let mut posed_portrait_heroes = 0usize;
    let mut pickable_heroes = 0usize;
    let mut showcase_loadout_heroes = 0usize;
    let mut distinct_pedestals = BTreeSet::new();
    let mut hovering_heroes = 0usize;

    for hero_def in &kits {
        let key = hero_def.key;
        let Ok(idx) = desc
            .appearances
            .binary_search_by(|b| b.name.as_str().cmp(key))
        else {
            failures.push(format!("{key}: missing appearance binding in descriptor"));
            continue;
        };
        let Some(app_key) = pack.key(desc.appearances[idx].appearance) else {
            failures.push(format!("{key}: appearance link missing from pack"));
            continue;
        };
        let AssetState::Ready(appearance) = assets.get(app_key) else {
            failures.push(format!("{key}: appearance not ready in Assets"));
            continue;
        };
        let Some(portrait) = &appearance.portrait else {
            failures.push(format!("{key}: missing cooked Portrait framing"));
            continue;
        };
        let Some(model_key) = pack.key(appearance.base.model) else {
            failures.push(format!("{key}: base model link missing"));
            continue;
        };
        let AssetState::Ready(model) = assets.get(model_key) else {
            failures.push(format!("{key}: base model not ready"));
            continue;
        };
        let Some(src_key) = model.source.and_then(|s| pack.key(s)) else {
            failures.push(format!("{key}: base source model link missing"));
            continue;
        };
        let AssetState::Ready(src) = assets.get(src_key) else {
            failures.push(format!("{key}: base source model not ready"));
            continue;
        };
        let Ok(res) = heatel::Resource::parse(&src.bytes) else {
            failures.push(format!("{key}: SourceModel resource parse failed"));
            continue;
        };
        let Ok(graph) = SequenceGraph::read(&res) else {
            failures.push(format!("{key}: SequenceGraph::read failed"));
            continue;
        };
        if graph.bind_pose().len() != model.bones.len() {
            failures.push(format!(
                "{key}: bind_pose len {} != model bones {}",
                graph.bind_pose().len(),
                model.bones.len()
            ));
            continue;
        }

        if let Some(template) = UnitTemplateId::of_key(key)
            && let Some(level) = model.levels().next()
            && PickMesh::from_model(
                template,
                appearance.scale.q16(),
                model,
                &graph,
                level,
                model.default_mask,
                "default",
            )
            .or_else(|_| {
                PickMesh::from_model(
                    template,
                    appearance.scale.q16(),
                    model,
                    &graph,
                    level,
                    model.default_mask,
                    "select_low",
                )
            })
            .is_ok()
        {
            pickable_heroes += 1;
        } else {
            failures.push(format!("{key}: PickMesh::from_model failed"));
        }

        // Strict portrait activity resolution (zero silent fallback to unrelated sequences).
        let Some(portrait_seq) = graph
            .activity(portrait.activity.as_str())
            .and_then(|act| graph.variants(act))
            .and_then(|variants| {
                variants
                    .iter()
                    .find(|v| v.required.is_empty())
                    .or_else(|| variants.first())
                    .map(|v| v.sequence)
            })
        else {
            failures.push(format!(
                "{key}: cooked Portrait activity {:?} did not resolve in SequenceGraph",
                portrait.activity
            ));
            continue;
        };

        let mut animator = Animator::new(&graph);
        let draw_key = AnimDrawKey {
            match_id: AnimMatchId(1),
            perspective: AnimPerspective(0),
            instance: AnimInstanceId(u64::from(hero_def.id.0) + 1),
            occurrence: AnimOccurrenceId(1),
            role: 0,
            path: 0,
            ordinal: 0,
        };
        if let Err(err) = animator.start(
            AnimSlot::Base,
            AnimIntent {
                selection: Selection::Named(portrait_seq),
                phase: AnimPhase::Rest,
                key: draw_key,
                timing: AnimTiming {
                    at: AnimGameTime(0),
                    age: Age::ZERO,
                    rate: AnimRate::NORMAL,
                },
            },
        ) {
            failures.push(format!("{key}: animator.start failed: {err:?}"));
            continue;
        }
        let posed_bones = animator.state(AnimGameTime(350_000)).and_then(|state| {
            let mut sampler = PoseSampler::new(&graph);
            sampler.sample(state).ok()?;
            let mut solver = anim_gpu::Palette::new(&graph).ok()?;
            let solved = solver.solve(sampler.local()).ok()?;
            Some(solved.to_vec())
        });
        if posed_bones.as_ref().map(Vec::len) == Some(model.bones.len()) {
            posed_portrait_heroes += 1;
        } else {
            failures.push(format!(
                "{key}: Animator+Palette solve mismatch (got {:?}, expected {})",
                posed_bones.as_ref().map(Vec::len),
                model.bones.len()
            ));
        }

        // Data-driven full-body showcase sweep (portraits_full_body_loadout.txt).
        let loadout = desc
            .hero_art
            .binary_search_by_key(&hero_def.id.0, |entry| entry.hero_id)
            .ok()
            .and_then(|i| desc.hero_art[i].loadout.as_ref());
        let Some(loadout) = loadout else {
            failures.push(format!("{key}: missing cooked HeroArt::loadout"));
            continue;
        };
        if let Some(bg_link) = loadout.background_model {
            distinct_pedestals.insert(bg_link.id());
            let bg_ready = pack
                .key(bg_link)
                .is_some_and(|k| matches!(assets.get(k), AssetState::Ready(_)));
            if !bg_ready {
                failures.push(format!("{key}: cooked loadout background_model not ready"));
            }
        } else {
            hovering_heroes += 1;
        }
        let loadout_seq = graph
            .activity(loadout.portrait.activity.as_str())
            .and_then(|act| graph.variants(act))
            .and_then(|variants| {
                variants
                    .iter()
                    .find(|v| v.required.is_empty())
                    .or_else(|| variants.first())
                    .map(|v| v.sequence)
            })
            .unwrap_or(portrait_seq);
        let loadout_bones = {
            let mut la = Animator::new(&graph);
            la.start(
                AnimSlot::Base,
                AnimIntent {
                    selection: Selection::Named(loadout_seq),
                    phase: AnimPhase::Rest,
                    key: draw_key,
                    timing: AnimTiming {
                        at: AnimGameTime(0),
                        age: Age::ZERO,
                        rate: AnimRate::NORMAL,
                    },
                },
            )
            .ok()
            .and_then(|_| la.state(AnimGameTime(350_000)))
            .and_then(|state| {
                let mut sampler = PoseSampler::new(&graph);
                sampler.sample(state).ok()?;
                let mut solver = anim_gpu::Palette::new(&graph).ok()?;
                Some(solver.solve(sampler.local()).ok()?.to_vec())
            })
        };
        if let Some(bones) = loadout_bones.as_deref() {
            let (pview, _) = gemdota2_client::view::portrait_view(
                &loadout.portrait,
                &gemdota2_ui::draw::ScenePanelAttrs::default(),
                true,
                gemdota2_draw::Sample::START,
                showcase_aspect,
                false,
            );
            let hero_rot =
                gemdota2_client::view::portrait_hero_rotation_quat(loadout.hero_rotation);
            let mut bounds = [
                f32::INFINITY,
                f32::NEG_INFINITY,
                f32::INFINITY,
                f32::NEG_INFINITY,
            ];
            let mut projected = 0usize;
            let projector = ShowcaseProjector {
                hero_rot,
                hero_scale: loadout.hero_scale.q16() as f32 / 65536.0,
                vp: pview.view_projection,
                panel_rect: showcase_rect,
            };
            project_model_bounds(model, bones, &projector, &mut bounds, &mut projected);
            let base_min_y = bounds[2];
            for equip in &appearance.equipment {
                for part in equip.wearable.iter().chain(&equip.additional) {
                    let Some(w_key) = pack.key(part.model) else {
                        continue;
                    };
                    let AssetState::Ready(w_model) = assets.get(w_key) else {
                        continue;
                    };
                    let resolved = gemdota2_client::cast::resolve_wearable_bone_merge(
                        &model.bones,
                        &w_model.bones,
                        &part.bone_merge,
                    );
                    let w_bones: Vec<[[i32; 4]; 3]> = resolved
                        .bone_merge
                        .iter()
                        .zip(&resolved.bind_deltas)
                        .map(|(&parent_idx, delta)| {
                            let parent = parent_idx
                                .and_then(|idx| bones.get(usize::from(idx)))
                                .copied()
                                .unwrap_or(Bone::IDENTITY.0);
                            match delta {
                                Some(d) => mul_bone_q16(&parent, d),
                                None => parent,
                            }
                        })
                        .collect();
                    project_model_bounds(
                        w_model,
                        &w_bones,
                        &projector,
                        &mut bounds,
                        &mut projected,
                    );
                }
            }
            let width = bounds[1] - bounds[0];
            let height = bounds[3] - bounds[2];
            let inside_x =
                bounds[1] > showcase_rect[0] && bounds[0] < showcase_rect[0] + showcase_rect[2];
            // Base body of all 128/128 heroes must stay strictly below `TopBarSecondaryContainer`,
            // the full silhouette (including tall weapons/wings) must never clip off the top of
            // `#FocusedHeroSetPreview`, and the hero must visibly overlap the panel.
            // (Some heroes such as Kez stash inactive alternate-stance weapons below z = 0.)
            let base_below_nav = base_min_y >= nav_bottom_y;
            let top_inside_panel = bounds[2] >= showcase_rect[1];
            let visible_y =
                bounds[3] > showcase_rect[1] && bounds[2] < showcase_rect[1] + showcase_rect[3];
            if projected > 0
                && width >= 16.0
                && height >= 40.0
                && inside_x
                && base_below_nav
                && top_inside_panel
                && visible_y
            {
                showcase_loadout_heroes += 1;
            } else {
                failures.push(format!(
                    "{key}: showcase bounds out of frame (proj={projected}, x=[{:.1},{:.1}], base_min_y={base_min_y:.1}, y=[{:.1},{:.1}], nav_bottom={nav_bottom_y:.1}, panel={showcase_rect:?})",
                    bounds[0], bounds[1], bounds[2], bounds[3]
                ));
            }
        } else {
            failures.push(format!("{key}: loadout pose solve failed"));
        }
    }

    let sound_bank_ok = desc
        .sound_bank
        .and_then(|link| pack.key(link))
        .and_then(|key| match assets.get(key) {
            AssetState::Ready(blob) => gemdota2_audio::SoundBank::decode(&blob.bytes).ok(),
            _ => None,
        })
        .is_some_and(|bank| bank.bound_abilities.len() == 567);

    // Offline Menu keeps combat ability particles uncompiled (`mount_stats.particle_defs == 0`);
    // explicitly compile all 715 cooked ability ParticleSets here to verify full-roster parity.
    let match_desc = app
        .match_descriptor()
        .expect("mounted 128-hero match descriptor");
    let mut all_ability_particles = std::collections::BTreeMap::new();
    let mut all_particle_textures = std::collections::BTreeSet::new();
    let particles_pending = gemdota2_client::hydrate::compile_ability_particles(
        pack,
        assets,
        match_desc,
        &mut all_ability_particles,
        &mut all_particle_textures,
    );
    let particle_defs_ok = mount_stats.particle_defs == 0
        && !particles_pending
        && all_ability_particles.len() == match_desc.ability_particles.len();

    expect(
        RosterSweepSummary {
            total_heroes: kits.len(),
            posed_portrait_heroes,
            pickable_heroes,
            showcase_loadout_heroes,
            distinct_pedestals_ok: distinct_pedestals.len() >= 4,
            hovering_heroes_ok: hovering_heroes >= 10,
            mount_errors: mount_stats.errors.total(),
            rig_errors: mount_stats.errors.rig,
            has_menu: mount_stats.has_menu,
            particle_defs_ok,
            sound_bank_ok,
            failures,
        },
        Expected::contract(
            "all 128/128 Dota 7.42a heroes hydrate in Client with 0 errors, resolve their cooked Portrait activity without fallback, solve full-skeleton Animator+Palette poses, frame inside FocusedHeroSetPreview strictly below TopBarSecondaryContainer using cooked portraits_full_body_loadout.txt (with >=4 distinct pedestals + hovering heroes), build PickMesh, compile every cooked ability particle, and decode SoundBank",
            RosterSweepSummary {
                total_heroes: 128,
                posed_portrait_heroes: 128,
                pickable_heroes: 128,
                showcase_loadout_heroes: 128,
                distinct_pedestals_ok: true,
                hovering_heroes_ok: true,
                mount_errors: 0,
                rig_errors: 0,
                has_menu: true,
                particle_defs_ok: true,
                sound_bank_ok: true,
                failures: Vec::new(),
            },
        ),
    );
}

#[test]
fn ten_hero_5v5_teamfight_residency_and_budget_stress() {
    let native = super::deterministic_capture::native_harness();
    let pack_dir = super::deterministic_capture::five_v_five_pack_dir(native);
    let (replay_bytes, start_tick, _showcase_tick) = cases::five_v_five_replay();

    let viewport = [1280, 720];
    let format = wgpu::TextureFormat::Rgba8UnormSrgb;
    let target = native.device().create_texture(&wgpu::TextureDescriptor {
        label: Some("e2e-5v5-stress-target"),
        size: wgpu::Extent3d {
            width: viewport[0],
            height: viewport[1],
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let target_view = target.create_view(&wgpu::TextureViewDescriptor::default());

    let mut clock = Clock::new(Manual::default());
    let base = clock.now().expect("base clock");
    let session = Match::recording(replay_bytes.clone(), base, Perspective::Spectator)
        .expect("open 5v5 replay");
    let mut presenter = Presenter::new(session, base, viewport);
    mount_pack_any(presenter.client_mut(), base, pack_dir).expect("mount 5v5 pack");
    presenter.hydrate_pack(base);
    presenter
        .attach_gpu(
            native.device().clone(),
            native.queue().clone(),
            format,
            viewport,
            Batching::Indirect,
        )
        .expect("attach Vulkan GPU for 5v5 stress");

    let mut t = base.after(Duration::from_nanos(1_000_000_000)).unwrap();
    presenter
        .input(
            t,
            Input::Transport(Control::Seek(Tick::new(start_tick.saturating_sub(2)))),
        )
        .expect("seek to 5v5 teamfight start");
    presenter
        .input(t, Input::Focus(Some(SlotId(0))))
        .expect("focus seat 0 (Bex, 270 bones)");
    presenter.center_on_hero(t);

    let frame_step = Duration::from_nanos(16_666_667);
    let mut max_particles = 0usize;
    let mut bex_samples_checked = 0usize;
    let mut bex_samples_exact = 0usize;
    let mut drawn_heroes_observed = BTreeSet::new();

    for frame in 0..90u32 {
        // Rotate focus across diverse heroes (Bex 270-bone, Void Spirit 164-bone wearable,
        // Axe, Naga Siren) to exercise 3D portrait switching mid-teamfight.
        if frame == 25 {
            presenter
                .input(t, Input::Focus(Some(SlotId(2))))
                .expect("focus seat 2 (Void Spirit)");
        } else if frame == 45 {
            presenter
                .input(t, Input::Focus(Some(SlotId(6))))
                .expect("focus seat 6 (Axe)");
        } else if frame == 65 {
            presenter
                .input(t, Input::Focus(Some(SlotId(5))))
                .expect("focus seat 5 (Naga Siren)");
        } else if frame == 80 {
            presenter
                .input(t, Input::Focus(Some(SlotId(0))))
                .expect("focus seat 0 (Bex)");
        }
        presenter
            .present(t, &target_view)
            .expect("present 5v5 teamfight frame");

        if frame.is_multiple_of(10) || frame == 24 || frame == 89 {
            let snap = pollster::block_on(presenter.snapshot(&target)).expect("5v5 GPU snapshot");
            max_particles = max_particles.max(snap.particles.len());
            let drawn_slots: BTreeSet<u32> = snap
                .draws
                .iter()
                .filter(|d| !d.shadow)
                .flat_map(|d| d.visible.iter().map(|v| v[0]))
                .collect();
            if let Some(view) = presenter.world_view(t) {
                for unit in &view.units {
                    if unit.kind != UnitKind::Hero {
                        continue;
                    }
                    let key = InstanceKey {
                        slot: unit.id.index(),
                        generation: unit.id.generation(),
                    };
                    if let Some(hid) = unit.hero
                        && presenter
                            .drawn_instance_slot(key)
                            .is_some_and(|slot| drawn_slots.contains(&slot))
                    {
                        drawn_heroes_observed.insert(hid);
                    }
                    if unit.hero == Some(HeroId::BEX)
                        && let Some(palette) = presenter.actor_pose_palette(unit.id)
                    {
                        bex_samples_checked += 1;
                        if palette.len() == 270
                            && palette.iter().any(|b| *b != Bone::IDENTITY)
                            && snap
                                .palettes
                                .windows(palette.len())
                                .any(|w| w == palette.as_slice())
                        {
                            bex_samples_exact += 1;
                        }
                    }
                }
            }
        }
        t = t.after(frame_step).unwrap();
    }

    let mount_errors = presenter.mount_stats().errors.total();
    let max_buf = presenter.gpu_max_buffer_bytes();
    let max_storage = presenter.gpu_max_storage_binding_bytes();
    let resident_bytes = presenter.gpu_resident_bytes();
    let resident_remaining = presenter.gpu_resident_remaining_bytes();
    let vertex_used = presenter.gpu_vertex_used_bytes();
    let vertex_remaining = presenter.gpu_vertex_remaining_bytes();
    eprintln!(
        "5V5_STRESS: drawn_heroes={} max_particles={} bex_exact={}/{} evicted_fx={} scene_rebuilds={} anim_rebuilds={} eval_compiles={} resident_mib={} resident_free_mib={} vertex_used_mib={} vertex_free_kib={} max_buf_mib={} max_storage_mib={}",
        drawn_heroes_observed.len(),
        max_particles,
        bex_samples_exact,
        bex_samples_checked,
        presenter.client().evicted_effects(),
        presenter.scene_rebuild_count(),
        presenter.anim_program_rebuild_count(),
        presenter.particle_eval_pipeline_compiles(),
        resident_bytes >> 20,
        resident_remaining >> 20,
        vertex_used >> 20,
        vertex_remaining >> 10,
        max_buf >> 20,
        max_storage >> 20,
    );

    expect(
        FiveVFiveStressSummary {
            drawn_distinct_heroes: drawn_heroes_observed.len(),
            particles_active: max_particles > 0,
            bex_every_sample_exact: bex_samples_checked > 0
                && bex_samples_exact == bex_samples_checked,
            residency_failures: presenter.residency_failures(),
            overlay_upload_fallbacks: presenter.overlay_upload_fallbacks(),
            particle_upload_failures: presenter.particle_upload_failures(),
            actors_capped: presenter.actors_capped(),
            live_particle_spawn_failures: presenter.live_particle_spawn_failures(),
            live_particle_global_wipes: presenter.live_particle_global_wipes(),
            evicted_effects: presenter.client().evicted_effects(),
            scene_rebuilds: presenter.scene_rebuild_count(),
            mount_errors,
            anim_rebuilds_bounded: presenter.anim_program_rebuild_count() <= 50,
            eval_pipeline_compiles: presenter.particle_eval_pipeline_compiles(),
            resident_headroom_positive: resident_remaining > 0,
            vertex_headroom_positive: vertex_remaining > 0,
            within_webgpu_buffer_limit: max_buf <= PORTABLE_MAX_BUFFER_BYTES,
            within_webgpu_storage_limit: max_storage <= WEBGPU_MAX_STORAGE_BINDING_BYTES,
        },
        Expected::contract(
            "10-hero 5v5 teamfight actually draws all 10 distinct heroes (with every sampled 270-bone Bex GPU palette bit-exact) + casts/projectiles/illusions/creeps/wards with 0 failures/evictions/wipes, 1 scene rebuild, <= 50 anim rebuilds, 1 eval compile, positive resident & vertex headroom, and all buffers within WebGPU core limits (256 MiB / 128 MiB)",
            FiveVFiveStressSummary {
                drawn_distinct_heroes: 10,
                particles_active: true,
                bex_every_sample_exact: true,
                residency_failures: 0,
                overlay_upload_fallbacks: 0,
                particle_upload_failures: 0,
                actors_capped: 0,
                live_particle_spawn_failures: 0,
                live_particle_global_wipes: 0,
                evicted_effects: 0,
                scene_rebuilds: 1,
                mount_errors: 0,
                anim_rebuilds_bounded: true,
                eval_pipeline_compiles: 1,
                resident_headroom_positive: true,
                vertex_headroom_positive: true,
                within_webgpu_buffer_limit: true,
                within_webgpu_storage_limit: true,
            },
        ),
    );
}
