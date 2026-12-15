//! Full 128-hero E2E hydrate/pose/portrait/HUD/SoundBank sweep and real 10-hero 5v5
//! teamfight GPU residency & WebGPU core-limit budget stress verification.
use dotaoss_proto::{HeroId, SlotId, UnitKind, UnitTemplateId};
use gemdota2_anim::{
    Age, AnimIntent, Animator, DrawKey as AnimDrawKey, GameTime as AnimGameTime,
    InstanceId as AnimInstanceId, MatchId as AnimMatchId, OccurrenceId as AnimOccurrenceId,
    Perspective as AnimPerspective, Phase as AnimPhase, PoseSampler, Rate as AnimRate, Selection,
    SequenceGraph, Slot as AnimSlot, Timing as AnimTiming, gpu as anim_gpu,
};
use gemdota2_assets::{
    AssetState,
    cook::{CookOptions, HeroSelection, MapChoice},
};
use gemdota2_draw::{Bone, PORTABLE_MAX_BUFFER_BYTES};
use gemdota2_engine::api::{Clock, Control, Duration, Input, Perspective, PickMesh, Tick};
use gemdota2_feed::Match;
use gemdota2_present::Presenter;
use gemdota2_render::Batching;
use gemdota2_testkit::{
    Expected, Manual, all_hero_kits,
    capture::{cases, native::mount_pack_any},
    expect,
};
use std::collections::BTreeSet;

const WEBGPU_MAX_STORAGE_BINDING_BYTES: u64 = 128 << 20;
const MAX_ANIM_BONES_LIMIT: usize = gemdota2_render::MAX_ANIM_BONES;

#[derive(Debug, PartialEq, Eq)]
struct RosterSweepSummary {
    total_heroes: usize,
    posed_heroes: usize,
    pickable_heroes: usize,
    hero_icons: usize,
    missing_ability_icons: Vec<String>,
    heroes_with_particles: usize,
    bones_within_limit: bool,
    mount_errors: u32,
    has_menu: bool,
    compiled_particle_defs_ok: bool,
    sound_bank_ok: bool,
    failures: Vec<String>,
}

#[derive(Debug, PartialEq, Eq)]
struct FiveVFiveStressSummary {
    distinct_heroes: usize,
    visible_instances_ok: bool,
    particles_active: bool,
    bex_270_bone_gpu_pose_exact: bool,
    residency_failures: u64,
    overlay_upload_fallbacks: u64,
    particle_upload_failures: u64,
    actors_capped: u64,
    anim_bone_overflows: u64,
    live_particle_spawn_failures: u64,
    live_particle_global_wipes: u64,
    scene_rebuilds: u64,
    mount_errors: u32,
    effect_stream_bounded: bool,
    anim_rebuilds_bounded: bool,
    eval_pipeline_cached: bool,
    within_webgpu_buffer_limit: bool,
    within_webgpu_storage_limit: bool,
}

#[test]
fn all_128_heroes_hydrate_pose_pick_portrait_hud_and_sound_bank() {
    let native = super::deterministic_capture::native_harness();
    let dota_dir = super::deterministic_capture::resolve_dota_dir();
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
    // residency!) to prove zero Panorama/Audio/HUD/Particle hydration errors and verify all
    // 128 heroes directly from the client's live resident `Assets` store.
    let mut clock = Clock::new(Manual::default());
    let base = clock.now().expect("base clock");
    let mut client = gemdota2_client::Client::new(Match::network(), base, [1280, 720]);
    mount_pack_any(&mut client, base, &pack_dir).expect("mount 128-hero pack into Client");
    client.hydrate_pack(base);
    let mount_stats = client.mount_stats();
    let app = client.session().app();
    let pack = app.pack().expect("mounted 128-hero pack");
    let assets = app.assets().expect("mounted 128-hero assets");
    let desc = app.descriptor().expect("mounted 128-hero descriptor");

    let hero_icon_ids: BTreeSet<u16> = desc
        .hud_art
        .heroes
        .iter()
        .filter(|h| {
            h.portrait.is_some() && h.selection_portrait.is_some() && h.minimap_icon.is_some()
        })
        .map(|h| h.hero_id)
        .collect();
    let ability_icon_ids: BTreeSet<u16> = desc.hud_art.abilities.iter().map(|a| a.id).collect();
    let particle_abilities: BTreeSet<&str> = desc
        .ability_particles
        .iter()
        .map(|b| b.ability.as_str())
        .collect();

    let kits = all_hero_kits();
    let mut failures = Vec::new();
    let mut max_hero_bones = 0usize;
    let mut posed_heroes = 0usize;
    let mut pickable_heroes = 0usize;
    let mut heroes_with_particles = 0usize;
    let mut missing_ability_icons = Vec::new();

    for hero_def in &kits {
        let key = hero_def.key;
        let Ok(idx) = desc
            .appearances
            .binary_search_by(|b| b.name.as_str().cmp(key))
        else {
            failures.push(format!("{key}: missing appearance binding in descriptor"));
            continue;
        };
        let app_link = desc.appearances[idx].appearance;
        let Some(app_key) = pack.key(app_link) else {
            failures.push(format!("{key}: appearance link missing from pack"));
            continue;
        };
        let AssetState::Ready(appearance) = assets.get(app_key) else {
            failures.push(format!("{key}: appearance not ready in Assets"));
            continue;
        };
        if appearance.anim.attack.point_us.is_none() || appearance.anim.casts.is_empty() {
            failures.push(format!(
                "{key}: incomplete AnimBindings (attack={:?}, casts={})",
                appearance.anim.attack.point_us,
                appearance.anim.casts.len()
            ));
        }
        let Some(portrait) = &appearance.portrait else {
            failures.push(format!("{key}: missing cooked Portrait framing"));
            continue;
        };
        if portrait.activity.is_empty() || !portrait.fov.is_finite() || portrait.fov <= 0.0 {
            failures.push(format!(
                "{key}: invalid Portrait framing activity={:?} fov={}",
                portrait.activity, portrait.fov
            ));
        }
        let Some(model_key) = pack.key(appearance.base.model) else {
            failures.push(format!("{key}: base model link missing"));
            continue;
        };
        let AssetState::Ready(model) = assets.get(model_key) else {
            failures.push(format!("{key}: base model not ready"));
            continue;
        };
        let Some(src_link) = model.source else {
            failures.push(format!("{key}: base model missing SourceModel link"));
            continue;
        };
        let Some(src_key) = pack.key(src_link) else {
            failures.push(format!("{key}: base source model link missing from pack"));
            continue;
        };
        let AssetState::Ready(src) = assets.get(src_key) else {
            failures.push(format!("{key}: base source model not ready"));
            continue;
        };
        max_hero_bones = max_hero_bones.max(model.bones.len());
        if model.bones.is_empty() || model.bones.len() > MAX_ANIM_BONES_LIMIT {
            failures.push(format!(
                "{key}: invalid bone count {} (limit {MAX_ANIM_BONES_LIMIT})",
                model.bones.len()
            ));
            continue;
        }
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

        // Verify PickMesh builds cleanly for hitbox picking.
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

        // Drive Animator + PoseSampler + Palette solver on real portrait / idle / run / attack
        // activity and verify a valid full-skeleton skinning palette solves cleanly.
        let mut animator = Animator::new(&graph);
        let chosen_seq = [
            portrait.activity.as_str(),
            "ACT_DOTA_IDLE",
            "ACT_DOTA_RUN",
            "ACT_DOTA_ATTACK",
        ]
        .into_iter()
        .find_map(|act_name| {
            let act = graph.activity(act_name)?;
            let variants = graph.variants(act)?;
            variants
                .iter()
                .find(|v| v.required.is_empty())
                .or_else(|| variants.first())
                .map(|v| v.sequence)
        })
        .or_else(|| graph.sequences().next().map(|(seq, _)| seq));

        if let Some(seq) = chosen_seq {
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
                    selection: Selection::Named(seq),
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
            let posed_ok = animator.state(AnimGameTime(350_000)).and_then(|state| {
                let mut sampler = PoseSampler::new(&graph);
                sampler.sample(state).ok()?;
                let mut solver = anim_gpu::Palette::new(&graph).ok()?;
                let solved = solver.solve(sampler.local()).ok()?;
                Some(solved.len())
            });
            if posed_ok == Some(model.bones.len()) {
                posed_heroes += 1;
            } else {
                failures.push(format!(
                    "{key}: Animator+Palette solve mismatch (got {posed_ok:?}, expected {})",
                    model.bones.len()
                ));
            }
        } else {
            failures.push(format!(
                "{key}: no playable animation sequence in SequenceGraph"
            ));
        }

        if !hero_icon_ids.contains(&hero_def.id.0) {
            failures.push(format!(
                "{key}: missing hero portrait/selection/minimap HUD icons"
            ));
        }
        for &(ab_id, ab_key) in &hero_def.visible_abilities {
            if !ability_icon_ids.contains(&ab_id.0) {
                missing_ability_icons.push(format!("{key}:{ab_key}"));
            }
        }
        if hero_def
            .core_abilities
            .iter()
            .any(|ab_key| particle_abilities.contains(ab_key))
        {
            heroes_with_particles += 1;
        }
    }

    // Verify SoundBank decodes cleanly from the 128-hero pack.
    let sound_bank_ok = desc
        .sound_bank
        .and_then(|link| pack.key(link))
        .and_then(|key| match assets.get(key) {
            AssetState::Ready(blob) => gemdota2_audio::SoundBank::decode(&blob.bytes).ok(),
            _ => None,
        })
        .is_some_and(|bank| bank.bound_abilities.len() >= 550);

    expect(
        RosterSweepSummary {
            total_heroes: kits.len(),
            posed_heroes,
            pickable_heroes,
            hero_icons: hero_icon_ids.len(),
            missing_ability_icons,
            heroes_with_particles,
            bones_within_limit: max_hero_bones <= MAX_ANIM_BONES_LIMIT,
            mount_errors: mount_stats.errors.total(),
            has_menu: mount_stats.has_menu,
            compiled_particle_defs_ok: mount_stats.particle_defs >= 700,
            sound_bank_ok,
            failures,
        },
        Expected::contract(
            "all 128/128 Dota 7.42a heroes hydrate, pose, build PickMesh, frame 3D portraits, bind HUD hero & ability icons, compile particles, and decode SoundBank with zero errors",
            RosterSweepSummary {
                total_heroes: 128,
                posed_heroes: 128,
                pickable_heroes: 128,
                hero_icons: 128,
                missing_ability_icons: Vec::new(),
                heroes_with_particles: 128,
                bones_within_limit: true,
                mount_errors: 0,
                has_menu: true,
                compiled_particle_defs_ok: true,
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
            Input::Transport(Control::Seek(Tick::from_record(
                start_tick.saturating_sub(2),
            ))),
        )
        .expect("seek to 5v5 teamfight start");
    presenter
        .input(t, Input::Focus(Some(SlotId(0))))
        .expect("focus seat 0 (Bex, 270 bones)");
    presenter.center_on_hero(t);

    let frame_step = Duration::from_nanos(16_666_667);
    let mut max_visible_instances = 0usize;
    let mut max_particles = 0usize;
    let mut max_active_effects = 0usize;
    let mut saw_bex_270_bone_gpu_pose = false;
    let mut distinct_heroes_observed = BTreeSet::new();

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
        max_active_effects = max_active_effects.max(presenter.client().active_effect_count());

        if frame.is_multiple_of(10) || frame == 24 || frame == 89 {
            let snap = pollster::block_on(presenter.snapshot(&target)).expect("5v5 GPU snapshot");
            let visible: usize = snap.draws.iter().map(|d| d.visible.len()).sum();
            max_visible_instances = max_visible_instances.max(visible);
            max_particles = max_particles.max(snap.particles.len());
            if let Some(view) = presenter.world_view(t) {
                for unit in &view.units {
                    if unit.kind == UnitKind::Hero
                        && let Some(hid) = unit.hero
                    {
                        distinct_heroes_observed.insert(hid);
                    }
                    if unit.hero == Some(HeroId::BEX)
                        && let Some(palette) = presenter.actor_pose_palette(unit.id)
                        && palette.len() == 270
                        && palette.iter().any(|b| *b != Bone::IDENTITY)
                        && snap
                            .palettes
                            .windows(palette.len())
                            .any(|w| w == palette.as_slice())
                    {
                        saw_bex_270_bone_gpu_pose = true;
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
    eprintln!(
        "5V5_STRESS: heroes={} visible={} max_particles={} active_effects_peak={} scene_rebuilds={} anim_rebuilds={} bone_overflows={} eval_compiles={} resident_mib={} max_buf_mib={} max_storage_mib={}",
        distinct_heroes_observed.len(),
        max_visible_instances,
        max_particles,
        max_active_effects,
        presenter.scene_rebuild_count(),
        presenter.anim_program_rebuild_count(),
        presenter.anim_bone_overflow_count(),
        presenter.particle_eval_pipeline_compiles(),
        resident_bytes >> 20,
        max_buf >> 20,
        max_storage >> 20,
    );

    expect(
        FiveVFiveStressSummary {
            distinct_heroes: distinct_heroes_observed.len(),
            visible_instances_ok: max_visible_instances >= 10,
            particles_active: max_particles > 0,
            bex_270_bone_gpu_pose_exact: saw_bex_270_bone_gpu_pose,
            residency_failures: presenter.residency_failures(),
            overlay_upload_fallbacks: presenter.overlay_upload_fallbacks(),
            particle_upload_failures: presenter.particle_upload_failures(),
            actors_capped: presenter.actors_capped(),
            anim_bone_overflows: presenter.anim_bone_overflow_count(),
            live_particle_spawn_failures: presenter.live_particle_spawn_failures(),
            live_particle_global_wipes: presenter.live_particle_global_wipes(),
            scene_rebuilds: presenter.scene_rebuild_count(),
            mount_errors,
            effect_stream_bounded: max_active_effects <= 48,
            anim_rebuilds_bounded: presenter.anim_program_rebuild_count() <= 96,
            eval_pipeline_cached: presenter.particle_eval_pipeline_compiles() <= 1,
            within_webgpu_buffer_limit: max_buf <= PORTABLE_MAX_BUFFER_BYTES,
            within_webgpu_storage_limit: max_storage <= WEBGPU_MAX_STORAGE_BINDING_BYTES,
        },
        Expected::contract(
            "10-hero 5v5 teamfight renders all 10 heroes (including 270-bone Bex bit-exact on GPU) + casts/projectiles/illusions/creeps/wards with 0 residency failures, 0 errors, 0 bone overflows, 0 mid-match rebuilds, 0 LiveParticleEngine global wipes, bounded EffectStream & anim rebuilds, and buffers within WebGPU core limits (256 MiB / 128 MiB)",
            FiveVFiveStressSummary {
                distinct_heroes: 10,
                visible_instances_ok: true,
                particles_active: true,
                bex_270_bone_gpu_pose_exact: true,
                residency_failures: 0,
                overlay_upload_fallbacks: 0,
                particle_upload_failures: 0,
                actors_capped: 0,
                anim_bone_overflows: 0,
                live_particle_spawn_failures: 0,
                live_particle_global_wipes: 0,
                scene_rebuilds: 1,
                mount_errors: 0,
                effect_stream_bounded: true,
                anim_rebuilds_bounded: true,
                eval_pipeline_cached: true,
                within_webgpu_buffer_limit: true,
                within_webgpu_storage_limit: true,
            },
        ),
    );
}
