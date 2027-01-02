//! Shard loading, transitions and GPU memory across screens:
//! 1. Hard transition barrier (zero pop-in / zero premature simulation on launch_demo & launch_practice)
//! 2. Zero synchronous PopupSettingsReborn mount on arbitrary Dashboard click & zero Menu <-> Match teardown
//! 3. Stop-gap request hygiene (0 combat SourceSound in Menu, Dashboard-only scene_worlds, lazy vgui fallback fonts,
//!    and single-hero ability_particles / observed projectiles in 1-hero Demo)
use super::pack_cache::pump_client_needed;
use dotaoss_proto::{HeroId, Role};
use gemdota_assets::{AssetState, BucketRole, Cache, Screen, SourcePanorama, SourceSound};
use gemdota_client::{Client, HostEvent, Modifiers, ScreenReadiness, TransitionState};
use gemdota_engine::api::{
    AllyClick, Clock, Control, Gesture, Input, Instant, Perspective, Phase, Tick,
};
use gemdota_feed::Match;
use gemdota_present::Presenter;
use gemdota_render::Batching;
use gemdota_scratch::Scratch;
use gemdota_testkit::{Expected, Manual, Server, expect};
use gemdota_ui::{Image, ImageSource, Pointer};
use std::{collections::BTreeSet, sync::Arc};

const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8UnormSrgb;
const VIEWPORT: [u32; 2] = [1280, 720];

fn at(nanos: u64) -> Instant {
    Clock::new(Manual { nanos }).now().expect("manual clock")
}

fn create_target(device: &wgpu::Device) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some("p2-loader-target"),
        size: wgpu::Extent3d {
            width: VIEWPORT[0],
            height: VIEWPORT[1],
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: FORMAT,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    })
}

#[test]
fn launch_demo_and_practice_wait_until_plan_shards_ready_with_zero_pop_in() {
    let native = super::deterministic_capture::native_harness();
    let pack_dir = super::deterministic_capture::playable_showcase_pack_dir(native);
    let cache = Cache::new(pack_dir);
    let pack = cache.open_current().expect("open playable pack");
    let pack = Arc::new(pack);

    let _gpu = super::gpu_permit();
    let mut presenter = Presenter::new(Match::network(), at(0), VIEWPORT);
    presenter
        .attach_gpu(
            native.device().clone(),
            native.queue().clone(),
            FORMAT,
            VIEWPORT,
            Batching::Indirect,
        )
        .expect("attach GPU");
    presenter
        .mount_pack(at(0), Arc::clone(&pack))
        .expect("mount pack");

    // 1. Finish Menu boot so Dashboard is live and presented, leaving match shards Pending.
    pump_client_needed(presenter.client_mut(), &cache, &pack, at(1_000_000));
    let target = create_target(native.device());
    let view = target.create_view(&wgpu::TextureViewDescriptor::default());
    let menu_presented = presenter
        .present(at(16_000_000), &view)
        .expect("present live Dashboard");

    // Verify Demo world closure is still unresolved before launching Demo.
    let demo_world_link = presenter
        .client()
        .session()
        .app()
        .boot_descriptor()
        .and_then(|d| d.map_assets(Some(dotaoss_proto::MapId(1).0), None))
        .expect("demo map assets in playable pack")
        .world;
    let demo_world_key = pack.key(demo_world_link).expect("demo world key");
    let demo_world_pending_before = !presenter
        .client()
        .session()
        .app()
        .assets()
        .expect("assets")
        .is_closure_resolved(&pack, demo_world_key);

    // 2. Request Demo Hero while Demo world/hero/HUD shards are still Pending.
    presenter
        .launch_demo(at(32_000_000), HeroId::SHADOW_FIEND)
        .expect("request launch_demo");

    // While shards are Pending: must stay TransitionState::Waiting (Phase::Offline, 0 match ticks)
    // and presenting must keep Dashboard live with 0 unready match frames!
    let waiting_state = matches!(
        presenter.transition_state(),
        TransitionState::Waiting { ready, total, .. } if ready < total
    );
    let screen_loading_while_waiting =
        matches!(presenter.screen_ready(), ScreenReadiness::Loading { .. });
    let phase_while_waiting = presenter.phase();
    let frame_while_waiting = presenter.match_snapshot(at(48_000_000)).frame.is_some();
    let mut unready_match_frames = 0usize;
    let _ = presenter
        .present(at(48_000_000), &view)
        .expect("present while waiting");
    if presenter.phase() == Phase::Playing && presenter.last_world_upload_stats().is_none() {
        unready_match_frames += 1;
    }

    // 3. Feed all Demo plan shards incrementally and step frames until committed.
    let mut t_ns = 64_000_000_u64;
    for _ in 0..96 {
        let reqs = presenter.desired_shard_requests();
        for req in reqs.into_iter().take(4) {
            if let Ok(comp) = cache.load(&pack, req) {
                presenter
                    .on_pack_ready(at(t_ns), comp)
                    .expect("publish demo shard");
            }
        }
        presenter.hydrate_pack(at(t_ns));
        let _ = presenter
            .present(at(t_ns), &view)
            .expect("present during transition");
        if presenter.phase() == Phase::Playing
            && (presenter.last_world_upload_stats().is_none()
                || presenter.hud_ui().is_none()
                || presenter.resident_model_count() == 0
                || presenter.active_ui().is_none()
                || presenter.overlay_upload_fallbacks() > 0
                || presenter.residency_failures() > 0)
        {
            unready_match_frames += 1;
        }
        t_ns += 16_000_000;
        if presenter.phase() == Phase::Playing && presenter.desired_shard_requests().is_empty() {
            break;
        }
    }

    let committed_state = presenter.transition_state();
    let committed_ready = presenter.is_screen_ready();
    let committed_phase = presenter.phase();
    let committed_world = presenter.last_world_upload_stats().is_some();
    let committed_hud = presenter.hud_ui().is_some();
    let committed_models = presenter.resident_model_count() > 0;
    let compiles_at_commit = presenter.pipeline_compiles();

    // 3b. Run steady post-commit frames + first shop open and verify 0 in-match pipeline compiles.
    for _ in 0..4 {
        t_ns += 16_000_000;
        let _ = presenter.present(at(t_ns), &view).expect("steady match");
    }
    t_ns += 16_000_000;
    let shop_opened = presenter.toggle_shop(at(t_ns)).expect("open shop");
    t_ns += 16_000_000;
    let _ = presenter
        .present(at(t_ns), &view)
        .expect("present first shop open");
    let in_match_pipeline_compiles = presenter
        .pipeline_compiles()
        .saturating_sub(compiles_at_commit);

    // 4. Leave Demo back to Menu, then request Practice (Dota map, Lina) while Dota world is Pending.
    t_ns += 16_000_000;
    presenter.client_mut().leave_to_dashboard(at(t_ns));
    t_ns += 16_000_000;
    let _ = presenter.present(at(t_ns), &view).expect("present menu");
    t_ns += 16_000_000;
    presenter
        .launch_practice(at(t_ns), HeroId::LINA)
        .expect("request launch_practice");
    let practice_phase_while_waiting = presenter.phase();
    let practice_waiting_state = matches!(
        presenter.transition_state(),
        TransitionState::Waiting { .. }
    );

    expect(
        (
            menu_presented.is_some(),
            demo_world_pending_before,
            waiting_state,
            screen_loading_while_waiting,
            phase_while_waiting,
            frame_while_waiting,
            unready_match_frames,
        ),
        Expected::contract(
            "launch_demo holds TransitionState::Waiting (Phase::Offline, 0 match ticks, 0 unready match frames) while plan shards are pending",
            (true, true, true, true, Phase::Offline, false, 0usize),
        ),
    );
    expect(
        (
            committed_state,
            committed_ready,
            committed_phase,
            committed_world,
            committed_hud,
            committed_models,
            shop_opened,
            in_match_pipeline_compiles,
            practice_phase_while_waiting,
            practice_waiting_state,
        ),
        Expected::contract(
            "Demo commits atomically once 100% ready (world, HUD, models), first shop open succeeds with 0 in-match pipeline compiles, and launch_practice waits while Dota world is pending",
            (
                TransitionState::Committed,
                true,
                Phase::Playing,
                true,
                true,
                true,
                true,
                0_u64,
                Phase::Offline,
                true,
            ),
        ),
    );
}

#[test]
fn menu_click_does_not_mount_settings_and_menu_demo_roundtrip_retains_gpu_scene_and_hud() {
    let native = super::deterministic_capture::native_harness();
    let pack_dir = super::deterministic_capture::playable_showcase_pack_dir(native);
    let cache = Cache::new(pack_dir);
    let pack = cache.open_current().expect("open playable pack");
    let pack = Arc::new(pack);

    let _gpu = super::gpu_permit();
    let mut presenter = Presenter::new(Match::network(), at(0), VIEWPORT);
    presenter
        .attach_render_device(native.render_device(), FORMAT, VIEWPORT, Batching::Indirect)
        .expect("attach GPU");
    presenter
        .mount_pack(at(0), Arc::clone(&pack))
        .expect("mount pack");
    pump_client_needed(presenter.client_mut(), &cache, &pack, at(1_000_000));

    let target = create_target(native.device());
    let view = target.create_view(&wgpu::TextureViewDescriptor::default());
    let _ = presenter
        .present(at(16_000_000), &view)
        .expect("initial Dashboard present");
    let rebuilds_menu_1 = presenter.scene_rebuild_count();

    // 1. Clicking an arbitrary non-Settings pixel on Dashboard must NOT synchronously mount
    //    PopupSettingsReborn inside on_pointer(Gesture::Up).
    let rev_before_click = presenter.client().scene_revision();
    let pages_before_click = presenter.client().overlay_page_entries().len();
    for (dt, gesture) in [
        (32_000_000_u64, Gesture::Move),
        (33_000_000, Gesture::Down),
        (34_000_000, Gesture::Up),
    ] {
        presenter
            .on_event(
                at(dt),
                HostEvent::Pointer {
                    source: Pointer::Mouse,
                    gesture,
                    pixel: [10, 10],
                    shift: false,
                },
            )
            .expect("neutral dashboard click");
    }
    let rev_after_click = presenter.client().scene_revision();
    let pages_after_click = presenter.client().overlay_page_entries().len();
    let settings_mounted_after_click = presenter.has_settings_mounted();

    // 2. Menu -> Demo -> Menu -> Demo must retain GpuScene (0 extra rebuilds) AND MatchHud!
    presenter
        .launch_demo(at(50_000_000), HeroId::SHADOW_FIEND)
        .expect("launch demo");
    let mut t_ns = 66_000_000_u64;
    for _ in 0..96 {
        pump_client_needed(presenter.client_mut(), &cache, &pack, at(t_ns));
        let _ = presenter.present(at(t_ns), &view).expect("present demo");
        t_ns += 16_000_000;
        if presenter.phase() == Phase::Playing && presenter.last_world_upload_stats().is_some() {
            break;
        }
    }
    let rebuilds_demo_1 = presenter.scene_rebuild_count();
    let hud_in_demo_1 = presenter.has_hud_mounted();

    // Leave Demo -> Menu.
    t_ns += 16_000_000;
    presenter.client_mut().leave_to_dashboard(at(t_ns));
    t_ns += 16_000_000;
    let _ = presenter
        .present(at(t_ns), &view)
        .expect("present menu after leave");
    let rebuilds_menu_2 = presenter.scene_rebuild_count();
    let hud_retained_in_menu = presenter.has_hud_mounted();

    // Re-enter Demo (Demo world & HUD already resident -> commits on frame 1 with 0 rebuilds!).
    t_ns += 16_000_000;
    presenter
        .launch_demo(at(t_ns), HeroId::SHADOW_FIEND)
        .expect("relaunch demo");
    t_ns += 16_000_000;
    pump_client_needed(presenter.client_mut(), &cache, &pack, at(t_ns));
    let _ = presenter.present(at(t_ns), &view).expect("present demo 2");
    let rebuilds_demo_2 = presenter.scene_rebuild_count();
    let demo_2_playing = presenter.phase() == Phase::Playing;

    expect(
        (
            rev_after_click == rev_before_click,
            pages_after_click == pages_before_click,
            settings_mounted_after_click,
            rebuilds_menu_1,
            rebuilds_demo_1,
            rebuilds_menu_2,
            rebuilds_demo_2,
            hud_in_demo_1,
            hud_retained_in_menu,
            demo_2_playing,
        ),
        Expected::contract(
            "arbitrary Dashboard click does not mount PopupSettingsReborn (0 revision/page bump) and Menu -> Demo -> Menu -> Demo keeps 1 GpuScene init (0 rebuilds) and retains MatchHud",
            (
                true, true, false, 1_u64, 1_u64, 1_u64, 1_u64, true, true, true,
            ),
        ),
    );
}

#[test]
fn request_hygiene_menu_zero_combat_sounds_active_scenes_only_and_demo_single_hero_fx() {
    let native = super::deterministic_capture::native_harness();
    let pack_dir = super::deterministic_capture::playable_showcase_pack_dir(native);
    let cache = Cache::new(pack_dir);
    let pack = cache.open_current().expect("open playable pack");
    let pack = Arc::new(pack);

    let mut client = Client::new(Match::network(), at(0), VIEWPORT);
    let epoch = client
        .mount_pack(at(0), Arc::clone(&pack))
        .expect("mount pack");

    // Build set of SourceSound shard ordinals in the pack. The menu has music and button sounds
    // of its own, in on-demand shards that hold nothing else.
    let sound_ordinals: BTreeSet<usize> = pack
        .keys::<SourceSound>()
        .filter_map(|k| pack.request(k, epoch))
        .map(|r| r.ordinal())
        .collect();
    let of_the_menu = |ordinal: &usize| {
        let bucket = &pack.buckets()[*ordinal];
        let theme = ["audio_music", "audio_interface"];
        bucket.role == BucketRole::Audio && theme.iter().any(|t| bucket.name.starts_with(t))
    };
    let combat_ordinals: BTreeSet<usize> = sound_ordinals
        .iter()
        .copied()
        .filter(|ordinal| !of_the_menu(ordinal))
        .collect();
    let menu_waits_for_sound = pack
        .plan_buckets(Screen::Menu)
        .iter()
        .any(|bucket| sound_ordinals.contains(&bucket.index()));

    // Collect every shard requested across all Menu boot waves.
    let mut menu_requested_ordinals = BTreeSet::new();
    for _ in 0..8 {
        let reqs = client.desired_shard_requests();
        if reqs.is_empty() {
            break;
        }
        for req in reqs {
            menu_requested_ordinals.insert(req.ordinal());
            if let Ok(comp) = cache.load(&pack, req) {
                client.on_pack_ready(at(1_000_000), comp).expect("ready");
            }
        }
        client.hydrate_pack(at(1_000_000));
    }

    let menu_combat_shards = menu_requested_ordinals
        .intersection(&combat_ordinals)
        .count();

    // Check unused scene worlds (ti2026_effigy_preview / spectate_background_default) closures were
    // NOT requested or resolved in Menu.
    let boot_desc = client
        .session()
        .app()
        .boot_descriptor()
        .expect("boot descriptor")
        .clone();
    let assets = client.session().app().assets().expect("assets");
    let unused_scenes_ready: Vec<String> = boot_desc
        .scene_worlds
        .iter()
        .filter(|sw| {
            sw.name.contains("ti2026_effigy_preview")
                || sw.name.contains("spectate_background_default")
        })
        .filter(|sw| {
            pack.key(sw.world)
                .is_some_and(|k| assets.is_closure_resolved(&pack, k))
        })
        .map(|sw| sw.name.clone())
        .collect();
    let dashboard_scenes: Vec<_> = boot_desc
        .scene_worlds
        .iter()
        .filter(|sw| {
            sw.name.contains("dashboard_parallax_test") || sw.name == "scenes/play_searching"
        })
        .collect();
    let dashboard_scenes_ready = !dashboard_scenes.is_empty()
        && dashboard_scenes.iter().all(|sw| {
            pack.key(sw.world)
                .is_some_and(|k| assets.is_closure_resolved(&pack, k))
        });

    // Check lazy fallback fonts: vgui/* fallback fonts (including 28.5 MiB arialuni.ttf + xarialuni.ttf)
    // must NOT be loaded in Menu Fonts before Frame 1.
    let primary_font_count = boot_desc
        .fonts
        .iter()
        .filter(|p| !p.starts_with("vgui/"))
        .count();
    let vgui_font_count = boot_desc.fonts.len().saturating_sub(primary_font_count);
    let menu_loaded_fonts = client.active_ui().map_or(usize::MAX, |ui| ui.fonts().len());

    // Now launch 1-hero Demo (Shadow Fiend) and load only Demo's desired shards.
    client
        .launch_demo(at(16_000_000), HeroId::SHADOW_FIEND)
        .expect("launch SF demo");
    pump_client_needed(&mut client, &cache, &pack, at(32_000_000));

    // In 1-hero Demo, compiled ability particle defs MUST compile ONLY Shadow Fiend's abilities
    // (0 other heroes' ability particles compiled from the multi-hero pack!).
    let sf_kit = gemdota_testkit::all_hero_kits()
        .into_iter()
        .find(|k| k.id == HeroId::SHADOW_FIEND)
        .expect("SF kit");
    let sf_ability_keys: BTreeSet<&str> = sf_kit
        .core_abilities
        .iter()
        .copied()
        .chain(sf_kit.visible_abilities.iter().map(|&(_, key)| key))
        .collect();
    let match_desc = client
        .session()
        .app()
        .match_descriptor()
        .expect("match descriptor hydrated");
    let sf_pack_ability_particles = match_desc
        .ability_particles
        .iter()
        .filter(|b| sf_ability_keys.contains(b.ability.as_str()))
        .count();
    let total_pack_ability_particles = match_desc.ability_particles.len();
    let demo_compiled_ability_particles = client.mount_stats().particle_defs;
    eprintln!(
        "REQUEST_HYGIENE menu_shards={}/{} menu_combat_sound_shards={} unused_scenes_ready={:?} dashboard_scenes_ready={} menu_fonts={}/{} demo_ability_fx={}/{} (sf_pack={}) selection_fx={}",
        menu_requested_ordinals.len(),
        pack.requests(epoch).len(),
        menu_combat_shards,
        unused_scenes_ready,
        dashboard_scenes_ready,
        menu_loaded_fonts,
        boot_desc.fonts.len(),
        demo_compiled_ability_particles,
        total_pack_ability_particles,
        sf_pack_ability_particles,
        client.selection_particle_def_count(),
    );

    expect(
        (
            !combat_ordinals.is_empty(),
            menu_combat_shards,
            menu_waits_for_sound,
            unused_scenes_ready.is_empty() && dashboard_scenes_ready,
            vgui_font_count > 0 && menu_loaded_fonts <= primary_font_count,
            total_pack_ability_particles > sf_pack_ability_particles,
            demo_compiled_ability_particles > 0
                && demo_compiled_ability_particles <= sf_pack_ability_particles,
            client.selection_particle_def_count() >= 2,
        ),
        Expected::contract(
            "Menu requests 0 combat SourceSound shards and waits for none of its own, excludes ti2026_effigy_preview/spectate_background_default, defers vgui/* fallback fonts, and 1-hero Demo compiles only that hero's ability particles + selection particles",
            (true, 0usize, false, true, true, true, true, true),
        ),
    );
}

/// The Hero Demo icons decode last. A match HUD that waits for them is built and thrown away again
/// for every shard that lands before them.
#[test]
fn match_hud_mounts_before_hero_demo_icons_load_and_shows_them_on_arrival() {
    let native = super::deterministic_capture::native_harness();
    let cache = Cache::new(super::deterministic_capture::playable_showcase_pack_dir(
        native,
    ));
    let pack = Arc::new(cache.open_current().expect("open playable pack"));
    let mut client = Client::new(Match::network(), at(0), VIEWPORT);
    let epoch = client
        .mount_pack(at(0), Arc::clone(&pack))
        .expect("mount pack");
    pump_client_needed(&mut client, &cache, &pack, at(1_000_000));
    client
        .launch_demo(at(2_000_000), HeroId::SHADOW_FIEND)
        .expect("launch SF demo");

    // Publish the match shards one by one in the loader's own order.
    let mut mountable_after = None;
    let mut mounted_after = None;
    let mut icons_pending_at_mount = false;
    for published in 1..=pack.requests(epoch).len() {
        let Some(&next) = client.desired_shard_requests_prioritized().0.first() else {
            break;
        };
        let completion = cache.load(&pack, next).expect("load match shard");
        client
            .on_pack_ready(at(3_000_000), completion)
            .expect("publish match shard");
        client.hydrate_pack(at(3_000_000));
        let assets = client.session().app().assets().expect("assets");
        let descriptor = assets.match_descriptor(&pack);
        let hud_buckets_ready = pack
            .plan_buckets(Screen::HudIcons)
            .iter()
            .all(|&bucket| assets.is_bucket_ready(bucket));
        if hud_buckets_ready && descriptor.is_some() {
            mountable_after.get_or_insert(published);
        }
        if client.has_hud_mounted() && mounted_after.is_none() {
            mounted_after = Some(published);
            icons_pending_at_mount = descriptor
                .and_then(|match_core| match_core.hero_demo.as_ref())
                .expect("Hero Demo addon")
                .emoticons
                .iter()
                .filter_map(|emoticon| pack.key(emoticon.texture))
                .any(|key| matches!(assets.get(key), AssetState::Pending));
        }
    }
    for frame in 1..=4 {
        let now = at(3_000_000 + frame * 16_000_000);
        client.advance_frame(now).expect("advance demo");
        let _ = client.prepare_frame(now).expect("prepare demo");
    }

    let cooked: BTreeSet<_> = client
        .session()
        .app()
        .match_descriptor()
        .and_then(|match_core| match_core.hero_demo.as_ref())
        .expect("Hero Demo addon")
        .emoticons
        .iter()
        .map(|emoticon| emoticon.texture)
        .collect();
    let ui = client.hud_ui().expect("match HUD");
    let panel = ui
        .resolve(ui.root(), "HudHeroDemoRoot")
        .expect("Hero Demo panel");
    let emoticons_shown: Vec<bool> = ui
        .descendants(panel)
        .expect("Hero Demo panels")
        .iter()
        .filter(|panel| panel.kind == "DOTAEmoticon")
        .map(|panel| match panel.image.as_ref().map(Image::source) {
            Some(ImageSource::Texture(id)) => client
                .hud_texture_links()
                .get(id.get() as usize - 1)
                .is_some_and(|link| cooked.contains(link)),
            _ => false,
        })
        .collect();
    eprintln!(
        "HERO_DEMO_ICONS mountable_after={mountable_after:?} mounted_after={mounted_after:?} icons_pending_at_mount={icons_pending_at_mount} emoticons_shown={emoticons_shown:?}"
    );
    expect(
        (
            mountable_after.is_some() && mounted_after == mountable_after,
            icons_pending_at_mount,
            client.phase(),
            !emoticons_shown.is_empty() && emoticons_shown.iter().all(|&shown| shown),
        ),
        Expected::contract(
            "the match HUD mounts with the first shard that allows it, while the Hero Demo icons still load, and every emoticon in the panel gets its icon afterwards",
            (true, true, Phase::Playing, true),
        ),
    );
}

#[test]
fn cold_boot_with_rejected_dashboard_shard_surfaces_error_not_hang() {
    let native = super::deterministic_capture::native_harness();
    let pack_dir = super::deterministic_capture::playable_showcase_pack_dir(native);
    let cache = Cache::new(pack_dir);
    let pack = cache.open_current().expect("open playable pack");
    let pack = Arc::new(pack);

    let mut client = Client::new(Match::network(), at(0), VIEWPORT);
    let epoch = client
        .mount_pack(at(0), Arc::clone(&pack))
        .expect("mount pack");

    // Pick a SourcePanorama shard requested on Menu boot (Dashboard layout/CSS/scripts) and reject it.
    let panorama_ordinals: BTreeSet<usize> = pack
        .keys::<SourcePanorama>()
        .filter_map(|k| pack.request(k, epoch))
        .map(|r| r.ordinal())
        .collect();
    let initial_reqs = client.desired_shard_requests();
    let rejected_req = initial_reqs
        .iter()
        .copied()
        .find(|r| panorama_ordinals.contains(&r.ordinal()))
        .expect("Menu boot must request at least one SourcePanorama shard");

    client
        .on_pack_failed(at(1_000_000), rejected_req, true)
        .expect("mark dashboard panorama shard rejected");
    client.hydrate_pack(at(1_000_000));

    // Load all remaining desired shards cleanly.
    pump_client_needed(&mut client, &cache, &pack, at(2_000_000));

    // Boot MUST NOT hang forever in ScreenReadiness::Loading when the Dashboard shard was
    // permanently rejected — once desired_shard_requests() drains, screen_ready() must reach Ready
    // and surface an explicit boot_error() with a neutral (non-"Disconnected:") prefix.
    let pending_after = client.desired_shard_requests().len();
    let ready_after = client.screen_ready();
    let surfaced_error = client.boot_error().is_some();
    let neutral_prefix = client
        .menu_status_message()
        .is_some_and(|m| !m.starts_with("Disconnected:"));
    expect(
        (pending_after, ready_after, surfaced_error, neutral_prefix),
        Expected::contract(
            "rejected Dashboard SourcePanorama shard reaches terminal Ready and surfaces neutral boot_error",
            (0usize, ScreenReadiness::Ready, true, true),
        ),
    );
}

#[test]
fn retarget_mid_world_upload_releases_partial_world() {
    let native = super::deterministic_capture::native_harness();
    let pack_dir = super::deterministic_capture::playable_showcase_pack_dir(native);
    let cache = Cache::new(pack_dir);
    let pack = cache.open_current().expect("open playable pack");
    let pack = Arc::new(pack);

    // 1. Retargeted presenter: start Practice (dota world), upload partway (3 frames while Waiting),
    //    then retarget to Demo (Shadow Fiend) and finish commit.
    let _gpu = super::gpu_permit();
    // Fresh RenderDevice on both sides so SharedCaches texture views cannot mask partial-world release.
    let mut retargeted = Presenter::new(Match::network(), at(0), VIEWPORT);
    retargeted
        .attach_gpu(
            native.device().clone(),
            native.queue().clone(),
            FORMAT,
            VIEWPORT,
            Batching::Indirect,
        )
        .expect("attach retarget GPU");
    retargeted
        .mount_pack(at(0), Arc::clone(&pack))
        .expect("mount retarget pack");
    let target = create_target(native.device());
    let view = target.create_view(&wgpu::TextureViewDescriptor::default());
    pump_client_needed(retargeted.client_mut(), &cache, &pack, at(1_000_000));
    let _ = retargeted
        .present(at(16_000_000), &view)
        .expect("retarget menu");
    let menu_world_groups = retargeted.world_group_count();

    retargeted
        .launch_practice(at(32_000_000), HeroId::LINA)
        .expect("start practice");
    pump_client_needed(retargeted.client_mut(), &cache, &pack, at(48_000_000));
    let mut t_ns = 48_000_000_u64;
    // Step partial transition upload frames until Practice admits a non-empty partial world
    // slice while still strictly in `TransitionState::Waiting` (so retargeting cannot pass
    // vacuously with 0 partial world chunks admitted).
    let mut partial_world_admitted = false;
    for _ in 0..8 {
        let _ = retargeted
            .present(at(t_ns), &view)
            .expect("partial practice upload");
        t_ns += 16_000_000;
        if retargeted.world_group_count() > menu_world_groups
            && matches!(
                retargeted.transition_state(),
                TransitionState::Waiting { .. }
            )
        {
            partial_world_admitted = true;
            break;
        }
    }
    let still_waiting_practice = matches!(
        retargeted.transition_state(),
        TransitionState::Waiting { .. }
    );

    // Retarget mid-upload to Demo (Shadow Fiend) and finish.
    let demo_launch_ns = t_ns;
    retargeted
        .launch_demo(at(demo_launch_ns), HeroId::SHADOW_FIEND)
        .expect("retarget demo");
    t_ns += 16_000_000;
    let mut commit_ns = t_ns;
    for _ in 0..256 {
        pump_client_needed(retargeted.client_mut(), &cache, &pack, at(t_ns));
        let _ = retargeted.present(at(t_ns), &view).expect("retarget demo");
        if retargeted.phase() == Phase::Playing && retargeted.last_world_upload_stats().is_some() {
            commit_ns = t_ns;
            break;
        }
        t_ns += 16_000_000;
    }
    let retarget_snap = pollster::block_on(retargeted.snapshot(&target)).expect("retarget snap");

    // 2. Fresh reference Demo committed at the exact same timestamp `commit_ns` (so derived match
    //    seed and game_time match identically).
    let mut fresh = Presenter::new(Match::network(), at(0), VIEWPORT);
    fresh
        .attach_gpu(
            native.device().clone(),
            native.queue().clone(),
            FORMAT,
            VIEWPORT,
            Batching::Indirect,
        )
        .expect("attach fresh GPU");
    fresh
        .mount_pack(at(0), Arc::clone(&pack))
        .expect("mount fresh pack");
    let fresh_target = create_target(native.device());
    let fresh_view = fresh_target.create_view(&wgpu::TextureViewDescriptor::default());
    pump_client_needed(fresh.client_mut(), &cache, &pack, at(1_000_000));
    let _ = fresh
        .present(at(16_000_000), &fresh_view)
        .expect("fresh menu");
    fresh
        .launch_demo(at(demo_launch_ns), HeroId::SHADOW_FIEND)
        .expect("fresh launch demo");
    pump_client_needed(fresh.client_mut(), &cache, &pack, at(demo_launch_ns));
    fresh.client_mut().set_gpu_upload_barrier(false);
    // Commit at the exact same `commit_ns` timestamp and present.
    fresh
        .client_mut()
        .try_commit_pending_transition(at(commit_ns), true)
        .expect("fresh commit at commit_ns");
    let _ = fresh
        .present(at(commit_ns), &fresh_view)
        .expect("fresh present");
    let fresh_snap = pollster::block_on(fresh.snapshot(&fresh_target)).expect("fresh snapshot");

    let retarget_visible_draws: Vec<(bool, u32, usize)> = retarget_snap
        .draws
        .iter()
        .filter(|d| !d.visible.is_empty())
        .map(|d| (d.shadow, d.index_count, d.visible.len()))
        .collect();
    let fresh_visible_draws: Vec<(bool, u32, usize)> = fresh_snap
        .draws
        .iter()
        .filter(|d| !d.visible.is_empty())
        .map(|d| (d.shadow, d.index_count, d.visible.len()))
        .collect();

    // Partial Practice world MUST be released (zero stale geometry, vertex,
    // index, or slot-hole leak into Demo; exact same world_group_count, world vertex/index bytes,
    // non-actor vertex bytes, non-actor slot count, visible draws, depth, and pixels as fresh
    // Demo) with 0 rebuilds!
    let retarget_non_actor_vbytes =
        retargeted.gpu_vertex_used_bytes() - retargeted.gpu_skinned_vertex_used_bytes();
    let fresh_non_actor_vbytes =
        fresh.gpu_vertex_used_bytes() - fresh.gpu_skinned_vertex_used_bytes();
    let retarget_non_actor_slots = retargeted.gpu_slot_count() - retargeted.gpu_actor_slot_count();
    let fresh_non_actor_slots = fresh.gpu_slot_count() - fresh.gpu_actor_slot_count();
    expect(
        (
            partial_world_admitted,
            still_waiting_practice,
            retargeted.scene_rebuild_count(),
            retargeted.world_group_count() == fresh.world_group_count(),
            retarget_visible_draws == fresh_visible_draws,
            retarget_snap.depth == fresh_snap.depth,
            retarget_snap.color == fresh_snap.color,
            retargeted.gpu_world_vertex_used_bytes() == fresh.gpu_world_vertex_used_bytes(),
            retargeted.gpu_world_index_used_bytes() == fresh.gpu_world_index_used_bytes(),
            retarget_non_actor_vbytes == fresh_non_actor_vbytes,
            retarget_non_actor_slots == fresh_non_actor_slots,
        ),
        Expected::contract(
            "retargeting Practice -> Demo mid-world-upload admits a non-empty partial Practice world, releases it with zero GpuScene rebuild, and matches fresh Demo groups, world/non-actor vertex+index bytes, non-actor slots, visible draws, depth, and pixels",
            (
                true, true, 1_u64, true, true, true, true, true, true, true, true,
            ),
        ),
    );
}

#[test]
fn server_driven_hero_pick_and_match_entry_never_present_blank_or_partial() {
    let native = super::deterministic_capture::native_harness();
    let pack_dir = super::deterministic_capture::playable_showcase_pack_dir(native);
    let cache = Cache::new(pack_dir);
    let pack = cache.open_current().expect("open playable pack");
    let pack = Arc::new(pack);

    // Record a real server-driven Lobby -> Selecting -> LockIn -> Playing wire stream.
    let server = Server::demo();
    let mut left = server.connect("left");
    left.record_network();
    left.until("lobby", |app| app.phase() == Phase::Lobby);
    let mut right = server.connect("right");
    for (client, hero) in [
        (&mut left, HeroId::SHADOW_FIEND),
        (&mut right, HeroId::LINA),
    ] {
        client.until("selection", |app| app.phase() == Phase::Selecting);
        client.act(Input::LockIn(hero));
    }
    for client in [&mut left, &mut right] {
        client.until("playing", |app| app.phase() == Phase::Playing);
    }
    for _ in 0..3 {
        gemdota_testkit::Client::step(&mut left, &mut right);
    }
    let trace = left.take_network();
    let packets = trace.deliveries(|_| gemdota_engine::api::Duration::from_nanos(0));

    let _gpu = super::gpu_permit();
    let mut presenter = Presenter::new(Match::network(), at(0), VIEWPORT);
    presenter
        .attach_render_device(native.render_device(), FORMAT, VIEWPORT, Batching::Indirect)
        .expect("attach GPU");
    presenter
        .mount_pack(at(0), Arc::clone(&pack))
        .expect("mount pack");
    let target = create_target(native.device());
    let view = target.create_view(&wgpu::TextureViewDescriptor::default());

    // Boot Menu cleanly so Dashboard is live.
    pump_client_needed(presenter.client_mut(), &cache, &pack, at(1_000_000));
    let _ = presenter
        .present(at(16_000_000), &view)
        .expect("present live Dashboard");

    presenter
        .input(
            at(32_000_000),
            Input::Connect {
                name: "left".into(),
                role: Role::Player,
            },
        )
        .expect("connect");

    let mut blank_surface_frames = 0usize;
    let mut unready_match_frames = 0usize;
    let mut held_match_orders_leaked = 0usize;
    let mut saw_selecting = false;
    let mut saw_playing_presented = false;
    let mut t_ns = 48_000_000_u64;

    for (_sent, frame) in packets {
        presenter
            .on_server_frame(at(t_ns), frame)
            .expect("ingest server frame");
        if presenter.phase() == Phase::Selecting {
            saw_selecting = true;
        }
        // Present FIRST before new shards for this server phase have arrived off-thread,
        // mirroring a real client where network ServerMsg arrives ahead of disk/HTTP shard I/O.
        let stats = presenter
            .present(at(t_ns), &view)
            .expect("present during server-driven transition");

        if stats.is_some() && presenter.active_ui().is_none() {
            blank_surface_frames += 1;
        }
        if stats.is_some() && presenter.phase() == Phase::Playing {
            if presenter.is_presenting_match_hud() {
                saw_playing_presented = true;
                if presenter.last_world_upload_stats().is_none()
                    || presenter.hud_ui().is_none()
                    || presenter.resident_model_count() == 0
                {
                    unready_match_frames += 1;
                }
            } else {
                if presenter.active_ui().is_none() {
                    unready_match_frames += 1;
                }
                // Clicks and ability keys while holding Hero Pick / Dashboard in Phase::Playing
                // MUST NOT issue hidden match orders!
                presenter
                    .send_all(|_| Ok::<_, std::io::Error>(()))
                    .expect("drain pending orders before held input check");
                presenter
                    .on_event(
                        at(t_ns),
                        HostEvent::Pointer {
                            source: Pointer::Mouse,
                            gesture: Gesture::Context(AllyClick::Move),
                            pixel: [640, 360],
                            shift: false,
                        },
                    )
                    .expect("pointer during hold");
                presenter
                    .on_event(
                        at(t_ns),
                        HostEvent::Key {
                            code: "KeyQ",
                            modifiers: Modifiers::default(),
                            down: true,
                            repeat: false,
                        },
                    )
                    .expect("key during hold");
                presenter
                    .send_all(|_| {
                        held_match_orders_leaked += 1;
                        Ok::<_, std::io::Error>(())
                    })
                    .expect("drain orders after held input check");
            }
        }
        // Stream at most 1 shard per frame AFTER presenting so multi-frame streaming is exercised.
        let reqs = presenter.desired_shard_requests();
        if let Some(req) = reqs.into_iter().next()
            && let Ok(comp) = cache.load(&pack, req)
        {
            presenter
                .on_pack_ready(at(t_ns), comp)
                .expect("publish shard");
            presenter.hydrate_pack(at(t_ns));
        }
        t_ns += 16_000_000;
    }

    // Drain remaining shards so the live match commits cleanly.
    for _ in 0..96 {
        pump_client_needed(presenter.client_mut(), &cache, &pack, at(t_ns));
        let _ = presenter
            .present(at(t_ns), &view)
            .expect("present until live match ready");
        if presenter.active_ui().is_none() {
            blank_surface_frames += 1;
        }
        if presenter.phase() == Phase::Playing && presenter.is_presenting_match_hud() {
            saw_playing_presented = true;
            if presenter.last_world_upload_stats().is_none()
                || presenter.hud_ui().is_none()
                || presenter.resident_model_count() == 0
            {
                unready_match_frames += 1;
            }
            break;
        }
        t_ns += 16_000_000;
    }

    expect(
        (
            saw_selecting,
            saw_playing_presented,
            blank_surface_frames,
            unready_match_frames,
            held_match_orders_leaked,
            presenter.overlay_upload_fallbacks(),
        ),
        Expected::contract(
            "server-driven Lobby -> Selecting -> Playing never presents blank ActiveSurface::None frames, partial match frames, or leaked orders during hold",
            (true, true, 0usize, 0usize, 0usize, 0_u64),
        ),
    );
}

#[test]
fn rejected_blocking_shard_aborts_transition_with_visible_error() {
    let native = super::deterministic_capture::native_harness();
    let pack_dir = super::deterministic_capture::playable_showcase_pack_dir(native);
    let cache = Cache::new(pack_dir);
    let pack = cache.open_current().expect("open playable pack");
    let pack = Arc::new(pack);

    let _gpu = super::gpu_permit();
    let mut presenter = Presenter::new(Match::network(), at(0), VIEWPORT);
    presenter
        .attach_render_device(native.render_device(), FORMAT, VIEWPORT, Batching::Indirect)
        .expect("attach GPU");
    let _epoch = presenter
        .mount_pack(at(0), Arc::clone(&pack))
        .expect("mount pack");
    let target = create_target(native.device());
    let view = target.create_view(&wgpu::TextureViewDescriptor::default());
    pump_client_needed(presenter.client_mut(), &cache, &pack, at(1_000_000));
    let _ = presenter.present(at(16_000_000), &view).expect("menu");

    presenter
        .launch_demo(at(32_000_000), HeroId::SHADOW_FIEND)
        .expect("launch demo");
    let pending_demo_req = presenter
        .desired_shard_requests()
        .into_iter()
        .next()
        .expect("launch_demo must have at least one pending Blocking shard");
    presenter
        .on_pack_failed(at(40_000_000), pending_demo_req, true)
        .expect("reject pending demo blocking shard");
    pump_client_needed(presenter.client_mut(), &cache, &pack, at(48_000_000));
    let _ = presenter
        .present(at(64_000_000), &view)
        .expect("present after rejected blocking shard");

    // Rejected Blocking shard MUST abort transition cleanly back to Idle /
    // Phase::Offline with a visible neutral menu error (NOT "Disconnected:") and set recoverable
    // `last_load_error()` while keeping fatal `boot_error()` None so Web hides `#notice`.
    let status = presenter.client().menu_status_message();
    expect(
        (
            presenter.phase(),
            presenter.transition_state(),
            status.is_some(),
            status.is_some_and(|m| !m.starts_with("Disconnected:")),
            presenter.boot_error().is_none(),
            presenter.last_load_error().is_some(),
        ),
        Expected::contract(
            "rejected Blocking Demo shard aborts transition to Idle / Phase::Offline with neutral recoverable error and boot_error=None",
            (
                Phase::Offline,
                TransitionState::Idle,
                true,
                true,
                true,
                true,
            ),
        ),
    );
}

#[test]
fn chunked_commit_digest_equals_instant_digest() {
    let native = super::deterministic_capture::native_harness();
    let pack_dir = super::deterministic_capture::playable_showcase_pack_dir(native);
    let cache = Cache::new(pack_dir);
    let pack = cache.open_current().expect("open playable pack");
    let pack = Arc::new(pack);

    // 1. Chunked path: present Menu first, then launch_demo and step bounded chunked upload until commit.
    let _gpu = super::gpu_permit();
    // Fresh RenderDevice on both sides so chunked vs instant GPU uploads run independently.
    let mut chunked = Presenter::new(Match::network(), at(0), VIEWPORT);
    chunked
        .attach_gpu(
            native.device().clone(),
            native.queue().clone(),
            FORMAT,
            VIEWPORT,
            Batching::Indirect,
        )
        .expect("attach chunked GPU");
    chunked
        .mount_pack(at(0), Arc::clone(&pack))
        .expect("mount chunked pack");
    let chunked_target = create_target(native.device());
    let chunked_view = chunked_target.create_view(&wgpu::TextureViewDescriptor::default());
    pump_client_needed(chunked.client_mut(), &cache, &pack, at(1_000_000));
    let _ = chunked
        .present(at(16_000_000), &chunked_view)
        .expect("chunked menu");
    chunked
        .launch_demo(at(32_000_000), HeroId::SHADOW_FIEND)
        .expect("chunked launch demo");
    let mut t_ns = 48_000_000_u64;
    let mut commit_ns = t_ns;
    for _ in 0..256 {
        pump_client_needed(chunked.client_mut(), &cache, &pack, at(t_ns));
        let _ = chunked
            .present(at(t_ns), &chunked_view)
            .expect("chunked step");
        if chunked.phase() == Phase::Playing && chunked.last_world_upload_stats().is_some() {
            commit_ns = t_ns;
            break;
        }
        t_ns += 16_000_000;
    }
    let chunked_snap = pollster::block_on(chunked.snapshot(&chunked_target)).expect("chunked snap");
    let chunked_digest = chunked.last_frame_digest().expect("chunked digest");

    // 2. Instant path: preload all Demo shards and commit at the exact same `commit_ns` via
    //    unbounded one-shot admission.
    let mut instant = Presenter::new(Match::network(), at(0), VIEWPORT);
    instant
        .attach_gpu(
            native.device().clone(),
            native.queue().clone(),
            FORMAT,
            VIEWPORT,
            Batching::Indirect,
        )
        .expect("attach instant GPU");
    instant
        .mount_pack(at(0), Arc::clone(&pack))
        .expect("mount instant pack");
    let instant_target = create_target(native.device());
    let instant_view = instant_target.create_view(&wgpu::TextureViewDescriptor::default());
    pump_client_needed(instant.client_mut(), &cache, &pack, at(1_000_000));
    let _ = instant
        .present(at(16_000_000), &instant_view)
        .expect("instant menu");
    instant
        .launch_demo(at(32_000_000), HeroId::SHADOW_FIEND)
        .expect("instant launch demo");
    pump_client_needed(instant.client_mut(), &cache, &pack, at(32_000_000));
    instant.client_mut().set_gpu_upload_barrier(false);
    instant
        .client_mut()
        .try_commit_pending_transition(at(commit_ns), true)
        .expect("instant commit");
    let _ = instant
        .present(at(commit_ns), &instant_view)
        .expect("instant present");
    let instant_snap = pollster::block_on(instant.snapshot(&instant_target)).expect("instant snap");
    let instant_digest = instant.last_frame_digest().expect("instant digest");

    expect(
        (
            chunked_digest == instant_digest,
            chunked.world_group_count() == instant.world_group_count(),
            chunked_snap.draws.len() == instant_snap.draws.len(),
            chunked_snap.color == instant_snap.color,
            chunked.overlay_upload_fallbacks(),
            chunked.residency_failures(),
            chunked.unplanned_reactive_templates(),
        ),
        Expected::contract(
            "chunked Menu->Demo commit matches instant Demo digest, groups, draws, and RGBA8 pixels with 0 fallbacks, 0 residency failures, and 0 unplanned reactive templates",
            (true, true, true, true, 0_u64, 0_u64, 0_u64),
        ),
    );
}

#[test]
fn idle_menu_premounts_settings_hidden_and_settings_click_never_commits_waiting_transition() {
    let native = super::deterministic_capture::native_harness();
    let pack_dir = super::deterministic_capture::playable_showcase_pack_dir(native);
    let cache = Cache::new(pack_dir);
    let pack = cache.open_current().expect("open playable pack");
    let pack = Arc::new(pack);

    let _gpu = super::gpu_permit();
    let mut presenter = Presenter::new(Match::network(), at(0), VIEWPORT);
    presenter
        .attach_render_device(native.render_device(), FORMAT, VIEWPORT, Batching::Indirect)
        .expect("attach GPU");
    presenter
        .mount_pack(at(0), Arc::clone(&pack))
        .expect("mount pack");
    let target = create_target(native.device());
    let view = target.create_view(&wgpu::TextureViewDescriptor::default());
    pump_client_needed(presenter.client_mut(), &cache, &pack, at(1_000_000));

    // Frame 1: Dashboard live, Settings NOT eagerly mounted yet.
    let _ = presenter.present(at(16_000_000), &view).expect("menu 1");
    let settings_after_frame_1 = presenter.has_settings_mounted();

    // After 4 idle Menu frames (with background Settings prefetch arriving as in production):
    // Settings pre-mounts hidden through the single normal mount path with 0 pending images!
    let mut t_ns = 32_000_000_u64;
    for _ in 0..4 {
        pump_client_needed(presenter.client_mut(), &cache, &pack, at(t_ns));
        let (_, prefetch) = presenter.desired_shard_requests_prioritized();
        for req in prefetch {
            if let Ok(comp) = cache.load(&pack, req) {
                presenter
                    .on_pack_ready(at(t_ns), comp)
                    .expect("publish prefetch shard");
            }
        }
        presenter.hydrate_pack(at(t_ns));
        let _ = presenter.present(at(t_ns), &view).expect("idle menu");
        t_ns += 16_000_000;
    }
    let settings_premounted_hidden = presenter.has_settings_mounted() && !presenter.settings_open();
    let settings_pending_images = presenter.settings_pending_images();

    // Start a Demo transition, load shards, and open Settings while Waiting -> MUST NOT commit
    // Demo inside open_settings!
    presenter
        .launch_demo(at(t_ns), HeroId::SHADOW_FIEND)
        .expect("launch demo");
    pump_client_needed(presenter.client_mut(), &cache, &pack, at(t_ns));
    presenter.open_settings(true);
    let phase_after_settings = presenter.phase();
    let settings_now_open = presenter.settings_open();

    expect(
        (
            settings_after_frame_1,
            settings_premounted_hidden,
            settings_pending_images,
            settings_now_open,
            phase_after_settings,
        ),
        Expected::contract(
            "Settings defers past Frame 1, pre-mounts hidden on idle Menu frames with 0 pending images once prefetched, and opening Settings while Waiting does not commit the match",
            (false, true, 0usize, true, Phase::Offline),
        ),
    );
}

#[test]
fn demo_practice_map_cycle_reclaims_world_geometry_with_zero_growth() {
    let native = super::deterministic_capture::native_harness();
    let pack_dir = super::deterministic_capture::playable_showcase_pack_dir(native);
    let cache = Cache::new(pack_dir);
    let pack = cache.open_current().expect("open playable pack");
    let pack = Arc::new(pack);

    let _gpu = super::gpu_permit();
    let mut presenter = Presenter::new(Match::network(), at(0), VIEWPORT);
    presenter
        .attach_render_device(native.render_device(), FORMAT, VIEWPORT, Batching::Indirect)
        .expect("attach GPU");
    presenter
        .mount_pack(at(0), Arc::clone(&pack))
        .expect("mount pack");
    let target = create_target(native.device());
    let view = target.create_view(&wgpu::TextureViewDescriptor::default());

    let mut t_ns = 1_000_000_u64;
    pump_client_needed(presenter.client_mut(), &cache, &pack, at(t_ns));
    t_ns += 16_000_000;
    let _ = presenter
        .present(at(t_ns), &view)
        .expect("menu with dashboard scene worlds");
    // Dashboard scene worlds MUST remain resident throughout the cycle!
    let menu_world_groups = presenter.world_group_count();

    let run_to_playing = |p: &mut Presenter, t: &mut u64| {
        for _ in 0..256 {
            *t += 16_000_000;
            pump_client_needed(p.client_mut(), &cache, &pack, at(*t));
            let _ = p.present(at(*t), &view).expect("step transition");
            if p.phase() == Phase::Playing && p.last_world_upload_stats().is_some() {
                break;
            }
        }
    };

    // Cycle 1: Menu -> Demo -> Menu -> Practice -> Menu
    t_ns += 16_000_000;
    presenter
        .launch_demo(at(t_ns), HeroId::SHADOW_FIEND)
        .expect("demo 1");
    run_to_playing(&mut presenter, &mut t_ns);
    let demo1_groups = presenter.world_group_count();
    let demo1_world_vbytes = presenter.gpu_world_vertex_used_bytes();
    let demo1_world_ibytes = presenter.gpu_world_index_used_bytes();

    t_ns += 16_000_000;
    presenter.client_mut().leave_to_dashboard(at(t_ns));
    let _ = presenter.present(at(t_ns), &view).expect("menu 1");

    t_ns += 16_000_000;
    presenter
        .launch_practice(at(t_ns), HeroId::LINA)
        .expect("practice 1");
    run_to_playing(&mut presenter, &mut t_ns);
    let practice1_vbytes = presenter.gpu_vertex_used_bytes();
    let practice1_ibytes = presenter.gpu_index_used_bytes();
    let practice1_slots = presenter.gpu_slot_count();
    let practice1_resident = presenter.gpu_resident_bytes();
    let practice1_groups = presenter.world_group_count();

    t_ns += 16_000_000;
    presenter.client_mut().leave_to_dashboard(at(t_ns));
    let _ = presenter.present(at(t_ns), &view).expect("menu 2");

    // Cycle 2: Menu -> Demo -> Menu -> Practice
    t_ns += 16_000_000;
    presenter
        .launch_demo(at(t_ns), HeroId::SHADOW_FIEND)
        .expect("demo 2");
    run_to_playing(&mut presenter, &mut t_ns);
    let demo2_vbytes = presenter.gpu_vertex_used_bytes();
    let demo2_world_vbytes = presenter.gpu_world_vertex_used_bytes();
    let demo2_world_ibytes = presenter.gpu_world_index_used_bytes();
    let demo2_groups = presenter.world_group_count();

    t_ns += 16_000_000;
    presenter.client_mut().leave_to_dashboard(at(t_ns));
    let _ = presenter.present(at(t_ns), &view).expect("menu 3");

    t_ns += 16_000_000;
    presenter
        .launch_practice(at(t_ns), HeroId::LINA)
        .expect("practice 2");
    run_to_playing(&mut presenter, &mut t_ns);
    let practice2_vbytes = presenter.gpu_vertex_used_bytes();
    let practice2_ibytes = presenter.gpu_index_used_bytes();
    let practice2_slots = presenter.gpu_slot_count();
    let practice2_resident = presenter.gpu_resident_bytes();
    let practice2_groups = presenter.world_group_count();

    // Even while Dashboard scene worlds stay resident, cycling Demo <-> Practice MUST NOT
    // leak arena vertices, indices, slots, or resident_bytes across cycles (0 rebuilds).
    expect(
        (
            menu_world_groups > 0,
            presenter.scene_rebuild_count(),
            demo2_groups == demo1_groups,
            practice2_groups == practice1_groups,
            demo2_world_vbytes == demo1_world_vbytes,
            demo2_world_ibytes == demo1_world_ibytes,
            demo2_vbytes < practice1_vbytes,
            practice2_vbytes == practice1_vbytes,
            practice2_ibytes == practice1_ibytes,
            practice2_slots == practice1_slots,
            practice2_resident == practice1_resident,
        ),
        Expected::contract(
            "Demo -> Practice -> Demo -> Practice cycle reclaims main-world vertex/index arenas, slots, and resident_bytes with zero growth while Dashboard scene worlds remain resident",
            (
                true, 1_u64, true, true, true, true, true, true, true, true, true,
            ),
        ),
    );
}

#[test]
fn menu_to_replay_same_pack_preserves_overlays_holds_dashboard_and_matches_fresh_replay() {
    let native = super::deterministic_capture::native_harness();
    let pack_dir = super::deterministic_capture::playable_showcase_pack_dir(native);
    let cache = Cache::new(pack_dir);
    let pack = cache.open_current().expect("open playable pack");
    let pack = Arc::new(pack);

    // Record a real short server match into a `.drp` byte buffer.
    let scratch = Scratch::new("menu_to_replay");
    let replay_path = scratch.join("match.drp");
    {
        let server = Server::solo_with_spectators_recording(replay_path.clone());
        let [mut rad, mut dire] = server.playing([HeroId::SHADOW_FIEND, HeroId::LINA]);
        for _ in 0..8 {
            gemdota_testkit::Client::step(&mut rad, &mut dire);
        }
        rad.act(Input::Leave);
        dire.act(Input::EndTurn);
        rad.until("match ended", |app| matches!(app.phase(), Phase::Ended(_)));
    }
    let replay_bytes = std::fs::read(&replay_path).expect("read recorded .drp");
    let target_tick = Tick::new(4);

    // 1. Menu -> Replay inside ONE Presenter reusing the same Arc<Pack> (Native host sequence).
    let _gpu = super::gpu_permit();
    // Fresh RenderDevice on both sides so same-pack Menu->Replay vs fresh replay run independent uploads.
    let mut from_menu = Presenter::new(Match::network(), at(0), VIEWPORT);
    from_menu
        .attach_gpu(
            native.device().clone(),
            native.queue().clone(),
            FORMAT,
            VIEWPORT,
            Batching::Indirect,
        )
        .expect("attach menu->replay GPU");
    from_menu
        .mount_pack(at(0), Arc::clone(&pack))
        .expect("mount pack on menu");
    let target = create_target(native.device());
    let view = target.create_view(&wgpu::TextureViewDescriptor::default());
    pump_client_needed(from_menu.client_mut(), &cache, &pack, at(1_000_000));
    let _ = from_menu
        .present(at(16_000_000), &view)
        .expect("present Dashboard");

    let replay_session =
        Match::recording(replay_bytes.clone(), at(32_000_000), Perspective::Spectator)
            .expect("open recording session");
    from_menu.install_recording_session(at(32_000_000), replay_session);
    from_menu
        .input(at(32_000_000), Input::Transport(Control::Seek(target_tick)))
        .expect("seek menu->replay");
    from_menu
        .input(at(32_000_000), Input::Transport(Control::Pause))
        .expect("pause menu->replay");
    let _ = from_menu
        .mount_pack(at(32_000_000), Arc::clone(&pack))
        .expect("remount same pack for replay");

    // Before replay shards arrive, Dashboard MUST stay held (no ActiveSurface::None blank frame!).
    let mut blank_during_hold = 0usize;
    let _ = from_menu
        .present(at(48_000_000), &view)
        .expect("present held Dashboard during replay load");
    let held_dashboard_while_loading =
        from_menu.active_ui().is_some() && !from_menu.is_presenting_match_hud();
    if from_menu.active_ui().is_none() {
        blank_during_hold += 1;
    }

    // Stream remaining replay shards and let chunked GPU upload finish cleanly.
    let mut t_ns = 64_000_000_u64;
    let mut commit_ns = None;
    for _ in 0..256 {
        pump_client_needed(from_menu.client_mut(), &cache, &pack, at(t_ns));
        let _ = from_menu
            .present(at(t_ns), &view)
            .expect("step replay load");
        if from_menu.active_ui().is_none() {
            blank_during_hold += 1;
        }
        if from_menu.is_presenting_match_hud() && from_menu.last_world_upload_stats().is_some() {
            commit_ns = Some(t_ns);
            break;
        }
        t_ns += 16_000_000;
    }
    let commit_ns = commit_ns.unwrap_or_else(|| {
        panic!(
            "menu->replay never committed in 256 frames: phase={:?} screen_ready={:?} presenting_hud={} hud_mounted={} holding={} shards_ready={} world_stats={} res_fail={} pending={:?} boot_err={:?} load_err={:?}",
            from_menu.phase(),
            from_menu.screen_ready(),
            from_menu.is_presenting_match_hud(),
            from_menu.hud_ui().is_some(),
            from_menu.client().holding_live_match_surface(),
            from_menu.client().live_match_shards_ready(),
            from_menu.last_world_upload_stats().is_some(),
            from_menu.residency_failures(),
            from_menu.desired_shard_requests().iter().map(|r| r.ordinal()).collect::<Vec<_>>(),
            from_menu.boot_error(),
            from_menu.client().last_load_error(),
        )
    });
    let eval_ns = commit_ns + 16_000_000;
    from_menu.client_mut().center_on_hero(at(eval_ns));
    let _ = from_menu
        .present(at(eval_ns), &view)
        .expect("present menu->replay at target tick");
    let from_menu_snap =
        pollster::block_on(from_menu.snapshot(&target)).expect("menu->replay snap");

    // 2. Fresh standalone replay Presenter at the exact same tick and timestamps.
    let fresh_session = Match::recording(replay_bytes, at(32_000_000), Perspective::Spectator)
        .expect("open fresh recording");
    let mut fresh = Presenter::new(fresh_session, at(32_000_000), VIEWPORT);
    fresh
        .attach_gpu(
            native.device().clone(),
            native.queue().clone(),
            FORMAT,
            VIEWPORT,
            Batching::Indirect,
        )
        .expect("attach fresh replay GPU");
    fresh
        .mount_pack(at(32_000_000), Arc::clone(&pack))
        .expect("mount fresh replay pack");
    let fresh_target = create_target(native.device());
    let fresh_view = fresh_target.create_view(&wgpu::TextureViewDescriptor::default());
    pump_client_needed(fresh.client_mut(), &cache, &pack, at(64_000_000));
    fresh
        .input(at(64_000_000), Input::Transport(Control::Seek(target_tick)))
        .expect("seek fresh replay");
    fresh
        .input(at(64_000_000), Input::Transport(Control::Pause))
        .expect("pause fresh replay");
    let _ = fresh
        .present(at(commit_ns), &fresh_view)
        .expect("present fresh replay commit frame");
    fresh.client_mut().center_on_hero(at(eval_ns));
    let _ = fresh
        .present(at(eval_ns), &fresh_view)
        .expect("present fresh replay");
    let fresh_snap = pollster::block_on(fresh.snapshot(&fresh_target)).expect("fresh replay snap");

    let f_menu = from_menu
        .client_mut()
        .build_draw_frame(at(eval_ns))
        .expect("from_menu df")
        .expect("from_menu df some");
    let f_fresh = fresh
        .client_mut()
        .build_draw_frame(at(eval_ns))
        .expect("fresh df")
        .expect("fresh df some");
    let s_menu = f_menu.draw.section_digests().expect("from_menu sections");
    let s_fresh = f_fresh.draw.section_digests().expect("fresh sections");
    // All 6 rendered DrawFrame sections (`view`, `world`, `actors`, `fog`, `particles`, `overlay_quads`)
    // plus both `draw_list_digest`s must match bit-exact (`overlay_meta` only differs by the 12 retained
    // Dashboard overlay pages kept resident so returning to Menu is zero-teardown).
    let rendered_sections_match = s_menu
        .iter()
        .zip(s_fresh.iter())
        .filter(|((name, _), _)| *name != "overlay_meta")
        .all(|(a, b)| a == b)
        && f_menu.draw.overlay.draw_list_digest == f_fresh.draw.overlay.draw_list_digest
        && f_menu.draw.world_overlay.draw_list_digest
            == f_fresh.draw.world_overlay.draw_list_digest
        && f_menu.draw.overlay.clips == f_fresh.draw.overlay.clips
        && f_menu.draw.overlay.gradients == f_fresh.draw.overlay.gradients
        && f_menu.draw.overlay.offscreen == f_fresh.draw.overlay.offscreen;

    // Leaving Replay back to Menu MUST still have Dashboard mounted (0 blank frames).
    from_menu
        .client_mut()
        .leave_to_dashboard(at(eval_ns + 16_000_000));
    let _ = from_menu
        .present(at(eval_ns + 16_000_000), &view)
        .expect("return from replay to menu");
    let back_to_dashboard_ok =
        from_menu.active_ui().is_some() && !from_menu.is_presenting_match_hud();

    // Same-pack Menu -> Replay MUST preserve overlay pages (section-digest + pixel-identical icons/portraits),
    // hold Dashboard until replay ready, incur 0 GpuScene rebuilds, and return cleanly to Dashboard.
    expect(
        (
            held_dashboard_while_loading,
            blank_during_hold,
            from_menu.scene_rebuild_count(),
            rendered_sections_match,
            from_menu_snap.depth == fresh_snap.depth,
            from_menu_snap.color == fresh_snap.color,
            back_to_dashboard_ok,
        ),
        Expected::contract(
            "same-pack Menu -> Replay holds Dashboard with 0 blank frames, preserves overlay pages with section-digest and pixel-exact parity against fresh replay, 0 GpuScene rebuilds, and returns cleanly to Dashboard",
            (true, 0usize, 1_u64, true, true, true, true),
        ),
    );
}

#[test]
fn map_changing_hold_preserves_held_dashboard_pixels_and_glyph_atlas() {
    let native = super::deterministic_capture::native_harness();
    let pack_dir = super::deterministic_capture::playable_showcase_pack_dir(native);
    let cache = Cache::new(pack_dir);
    let pack = cache.open_current().expect("open playable pack");
    let pack = Arc::new(pack);

    let _gpu = super::gpu_permit();
    let mut presenter = Presenter::new(Match::network(), at(0), VIEWPORT);
    presenter
        .attach_render_device(native.render_device(), FORMAT, VIEWPORT, Batching::Indirect)
        .expect("attach GPU");
    presenter
        .mount_pack(at(0), Arc::clone(&pack))
        .expect("mount pack");
    let target = create_target(native.device());
    let view = target.create_view(&wgpu::TextureViewDescriptor::default());

    let mut t_ns = 1_000_000_u64;
    pump_client_needed(presenter.client_mut(), &cache, &pack, at(t_ns));
    t_ns += 16_000_000;
    let _ = presenter.present(at(t_ns), &view).expect("boot menu");

    // 1. Enter Demo so MatchHud is mounted with DEMO_ID, then return cleanly to idle Menu.
    t_ns += 16_000_000;
    presenter
        .launch_demo(at(t_ns), HeroId::SHADOW_FIEND)
        .expect("launch demo");
    for _ in 0..256 {
        t_ns += 16_000_000;
        pump_client_needed(presenter.client_mut(), &cache, &pack, at(t_ns));
        let _ = presenter.present(at(t_ns), &view).expect("step demo");
        if presenter.phase() == Phase::Playing && presenter.last_world_upload_stats().is_some() {
            break;
        }
    }
    t_ns += 16_000_000;
    presenter.client_mut().leave_to_dashboard(at(t_ns));
    // Present twice on idle Menu so Dashboard's glyph atlas is warm and animations are settled.
    let _ = presenter.present(at(t_ns), &view).expect("idle menu 1");
    t_ns += 16_000_000;
    let _ = presenter.present(at(t_ns), &view).expect("idle menu 2");
    let idle_menu_snap =
        pollster::block_on(presenter.snapshot(&target)).expect("idle menu snapshot");

    // 2. Launch Practice (switches map DEMO_ID -> DOTA_ID) at the exact same timestamp `t_ns` so
    //    Dashboard's animated `<DOTAParticleScenePanel>` stays frozen at the same microsecond as
    //    `idle_menu_snap`. Hydrating Practice swaps MatchHud's minimap in place while Dashboard
    //    is still held in `TransitionState::Waiting`.
    let atlas_gen_before = presenter.client().overlay_atlas_generation();
    presenter
        .launch_practice(at(t_ns), HeroId::LINA)
        .expect("launch practice");
    pump_client_needed(presenter.client_mut(), &cache, &pack, at(t_ns));
    let mut waiting_frames_checked = 0usize;
    let mut atlas_gen_bumped_while_holding = false;
    let mut held_dashboard_pixels_match = true;
    for _ in 0..4 {
        let _ = presenter
            .present(at(t_ns), &view)
            .expect("waiting practice frame");
        if matches!(
            presenter.transition_state(),
            TransitionState::Waiting { .. }
        ) {
            waiting_frames_checked += 1;
            if presenter.client().overlay_atlas_generation() != atlas_gen_before {
                atlas_gen_bumped_while_holding = true;
            }
            let wait_snap =
                pollster::block_on(presenter.snapshot(&target)).expect("waiting menu snapshot");
            if wait_snap.color != idle_menu_snap.color {
                held_dashboard_pixels_match = false;
            }
        }
    }

    // Finish Practice commit so the surface switch cleanly bumps `overlay_atlas_generation`
    // and passes the fresh-baseline `debug_assert!` on commit.
    for _ in 0..256 {
        t_ns += 16_000_000;
        let _ = presenter
            .present(at(t_ns), &view)
            .expect("commit practice after hold");
        if presenter.phase() == Phase::Playing && presenter.last_world_upload_stats().is_some() {
            break;
        }
    }
    let committed_with_atlas_refresh = presenter.phase() == Phase::Playing
        && presenter.client().overlay_atlas_generation() > atlas_gen_before;

    // In-place minimap swap during Waiting MUST NOT clear the live Dashboard's glyph atlas;
    // Dashboard text and solid panels must remain pixel-exact while Practice streams/uploads, and
    // committing Practice must cleanly bump the atlas generation on the HUD switch.
    expect(
        (
            waiting_frames_checked > 0,
            atlas_gen_bumped_while_holding,
            held_dashboard_pixels_match,
            committed_with_atlas_refresh,
        ),
        Expected::contract(
            "map-changing Demo -> Menu -> Practice hold preserves held Dashboard glyph atlas and pixels across Waiting frames, then refreshes atlas cleanly on commit",
            (true, false, true, true),
        ),
    );
}

pub(super) fn make_synthetic_multi_screen_pack() -> (
    Arc<gemdota_assets::Pack>,
    gemdota_assets::EncodedStore,
    gemdota_assets::Link<gemdota_assets::SourceSound>,
) {
    use gemdota_assets::{
        BootDescriptor, BucketId, BucketRole, BucketSpec, HeroBuckets, Identity, Link, MapAssets,
        MapBuckets, MatchDescriptor, Pack, PartitionLayout, Screen, ScreenPlan, SourceSound, Tier,
        World, Writer, pack::bundle::compress_frame_lz4,
    };

    let id = Identity::new([7; 32], [8; 32], [9; 32], Tier::Bc);
    let mut writer = Writer::new(id, 1 << 20).unwrap();

    let world_link = Link::<World>::world("maps/hero_demo_main/world.vwrld_c").unwrap();
    let menu_snd = Link::<SourceSound>::from_digest([1; 16]);
    let settings_snd = Link::<SourceSound>::from_digest([2; 16]);
    let match_snd = Link::<SourceSound>::from_digest([3; 16]);
    let sf_snd = Link::<SourceSound>::from_digest([4; 16]);
    let lina_snd = Link::<SourceSound>::from_digest([5; 16]);

    let world = World {
        chunks: Vec::new(),
        prop_groups: Vec::new(),
        cook_stats: Default::default(),
        water_z: None,
        particles: Vec::new(),
        sky: None,
        sky_yaw_deg: 0.0,
        lighting: None,
        point_lights: Vec::new(),
        fow_blockers: Vec::new(),
        trees: Vec::new(),
        planted_tree: Vec::new(),
        tree_fall: None,
        ambient: Vec::new(),
        camps: Vec::new(),
        map_frame: None,
        heightfield: None,
    };
    let boot_desc = BootDescriptor {
        primary_map_id: dotaoss_proto::MapId::DEMO.0,
        maps: vec![MapAssets {
            map_id: dotaoss_proto::MapId::DEMO.0,
            world: world_link,
            water_flow: None,
            map_frame: None,
            minimap: None,
            realistic_minimap: None,
            placed_units: Vec::new(),
        }],
        ..BootDescriptor::default()
    };
    let boot_link = Link::boot_descriptor();
    let match_link = Link::match_descriptor();

    writer.insert(boot_link, &boot_desc).unwrap();
    writer
        .insert(match_link, &MatchDescriptor::default())
        .unwrap();
    writer.insert(world_link, &world).unwrap();
    for (link, byte) in [
        (menu_snd, 11_u8),
        (settings_snd, 22),
        (match_snd, 33),
        (sf_snd, 44),
        (lina_snd, 55),
    ] {
        writer
            .insert(
                link,
                &SourceSound {
                    bytes: vec![byte; 128].into(),
                },
            )
            .unwrap();
    }

    // Bucket 0=boot, 1=menu, 2=settings, 3=match_core, 4=map_demo, 5=hero_sf, 6=hero_lina
    let layout = PartitionLayout {
        buckets: vec![
            BucketSpec {
                role: BucketRole::Boot,
                name: "boot".into(),
                deps: Vec::new(),
                primary: vec![boot_link.id()],
                extra: Vec::new(),
            },
            BucketSpec {
                role: BucketRole::Menu,
                name: "menu".into(),
                deps: vec![BucketId(0)],
                primary: vec![menu_snd.id()],
                extra: Vec::new(),
            },
            BucketSpec {
                role: BucketRole::Settings,
                name: "settings".into(),
                deps: vec![BucketId(0), BucketId(1)],
                primary: vec![settings_snd.id()],
                extra: Vec::new(),
            },
            BucketSpec {
                role: BucketRole::MatchCore,
                name: "match_core".into(),
                deps: vec![BucketId(0)],
                primary: vec![match_link.id(), match_snd.id()],
                extra: Vec::new(),
            },
            BucketSpec {
                role: BucketRole::MapDemo,
                name: "map_demo".into(),
                deps: vec![BucketId(0)],
                primary: vec![world_link.id()],
                extra: Vec::new(),
            },
            BucketSpec {
                role: BucketRole::Hero,
                name: "hero_sf".into(),
                deps: vec![BucketId(0)],
                primary: vec![sf_snd.id()],
                extra: Vec::new(),
            },
            BucketSpec {
                role: BucketRole::Hero,
                name: "hero_lina".into(),
                deps: vec![BucketId(0)],
                primary: vec![lina_snd.id()],
                extra: Vec::new(),
            },
        ],
        plans: vec![
            ScreenPlan {
                screen: Screen::Boot,
                buckets: vec![BucketId(0)],
            },
            ScreenPlan {
                screen: Screen::Menu,
                buckets: vec![BucketId(0), BucketId(1)],
            },
            ScreenPlan {
                screen: Screen::Settings,
                buckets: vec![BucketId(0), BucketId(1), BucketId(2)],
            },
            ScreenPlan {
                screen: Screen::Selection,
                buckets: vec![BucketId(0), BucketId(1)],
            },
            ScreenPlan {
                screen: Screen::MatchCore,
                buckets: vec![BucketId(0), BucketId(3)],
            },
        ],
        heroes: vec![
            HeroBuckets {
                hero_id: HeroId::SHADOW_FIEND.0,
                buckets: vec![BucketId(5)],
            },
            HeroBuckets {
                hero_id: HeroId::LINA.0,
                buckets: vec![BucketId(6)],
            },
        ],
        maps: vec![MapBuckets {
            map_id: dotaoss_proto::MapId::DEMO.0,
            buckets: vec![BucketId(4)],
        }],
        boot_descriptor: Some(boot_link),
        match_descriptor: Some(match_link),
        ..PartitionLayout::default()
    };
    let encoded = writer
        .finish_partitioned(layout, compress_frame_lz4)
        .unwrap();
    let pack = Arc::new(Pack::open(&encoded.manifest, id).unwrap());
    (pack, encoded, sf_snd)
}

#[test]
fn transient_prefetch_failure_recovers_on_blocking_and_reject_aborts_without_commit() {
    use gemdota_assets::{AssetState, BucketId, JobOutcome, Loader};

    let (pack, encoded, sf_snd) = make_synthetic_multi_screen_pack();

    let mut client = Client::new(Match::network(), at(0), VIEWPORT);
    let epoch = client.mount_pack(at(0), Arc::clone(&pack)).unwrap();
    let mut loader = Loader::new(pack.graph(), epoch, pack.bucket_count(), 2);

    // 1. Per-screen planning on Menu only requests boot + menu (NEVER match_core, map_demo, or heroes!).
    let menu_reqs: Vec<usize> = client
        .desired_shard_requests()
        .into_iter()
        .map(|r| r.ordinal())
        .collect();
    expect(
        menu_reqs,
        Expected::contract(
            "Menu screen only requests boot + menu buckets on synthetic multi-screen pack",
            vec![0, 1],
        ),
    );
    for ord in [0_usize, 1] {
        let req = pack
            .request_for_bucket(BucketId(ord as u16), epoch)
            .unwrap();
        let comp = pack.decode(req, &encoded.bundles[ord].bytes).unwrap();
        client.on_pack_ready(at(1_000_000), comp).unwrap();
        loader.mark_ready(req);
    }
    client.hydrate_pack(at(2_000_000));

    // 2. Simulate transient failure on hero_sf (bucket 5) during earlier Prefetch.
    let sf_req = pack.request_for_bucket(BucketId(5), epoch).unwrap();
    loader.sync_wants(0, &[], &[sf_req]);
    let mut prefetch_attempts = 0_usize;
    for _ in 0..=gemdota_assets::MAX_TRANSIENT_RETRIES {
        let mut jobs = Vec::new();
        prefetch_attempts += loader.poll_jobs(&mut jobs);
        let _ = loader.complete(jobs[0].id, 0, JobOutcome::Failed { rejected: false });
    }
    client.on_pack_failed(at(3_000_000), sf_req, false).unwrap();

    // 3. Player launches Demo for Shadow Fiend: failed bucket MUST block commit AND re-queue!
    client
        .launch_demo(at(4_000_000), HeroId::SHADOW_FIEND)
        .unwrap();
    let (blocking, prefetch) = client.desired_shard_requests_prioritized();
    let blocked_on_sf = blocking.iter().any(|r| r.ordinal() == 5);
    let waiting_before_recovery =
        matches!(client.transition_state(), TransitionState::Waiting { .. });
    let phase_before_recovery = client.phase();

    // Loader promotes failed bucket 5 back to Queued and completes all Demo buckets cleanly.
    loader.sync_wants(4_000_000, &blocking, &prefetch);
    let mut rec_ns = 5_000_000_u64;
    for _ in 0..16 {
        let mut jobs = Vec::new();
        loader.poll_jobs(&mut jobs);
        if jobs.is_empty() {
            break;
        }
        for job in jobs {
            let ord = job.request.ordinal();
            let comp = pack
                .decode(job.request, &encoded.bundles[ord].bytes)
                .unwrap();
            let _ = loader.complete(job.id, rec_ns, JobOutcome::Ready);
            client.on_pack_ready(at(rec_ns), comp).unwrap();
        }
        rec_ns += 50_000;
        client.hydrate_pack(at(rec_ns));
        let (b, p) = client.desired_shard_requests_prioritized();
        loader.sync_wants(rec_ns, &b, &p);
        rec_ns += 50_000;
    }
    let phase_after_recovery = client.phase();
    let sf_key = pack.key(sf_snd).unwrap();
    let sf_ready_after_recovery = matches!(
        client.session().app().assets().unwrap().get(sf_key),
        AssetState::Ready(_)
    );

    // 4. Permanently rejected bucket (hero_lina, bucket 6) MUST abort transition instead of committing!
    client.leave_to_dashboard(at(7_000_000));
    let lina_req = pack.request_for_bucket(BucketId(6), epoch).unwrap();
    client
        .on_pack_failed(at(8_000_000), lina_req, true)
        .unwrap();
    client.launch_demo(at(9_000_000), HeroId::LINA).unwrap();
    client.hydrate_pack(at(10_000_000));
    let phase_after_reject = client.phase();
    let surfaced_reject_error = client.last_load_error().is_some();

    expect(
        (
            prefetch_attempts,
            blocked_on_sf,
            waiting_before_recovery,
            phase_before_recovery,
            phase_after_recovery,
            sf_ready_after_recovery,
            phase_after_reject,
            surfaced_reject_error,
        ),
        Expected::contract(
            "transient prefetch failure re-queues and recovers when promoted to Blocking, while permanent reject aborts transition with an error",
            (
                usize::from(gemdota_assets::MAX_TRANSIENT_RETRIES) + 1,
                true,
                true,
                Phase::Offline,
                Phase::Playing,
                true,
                Phase::Offline,
                true,
            ),
        ),
    );
}

#[test]
fn cold_boot_rejected_menu_bucket_surfaces_boot_error_not_hang() {
    use gemdota_assets::BucketId;

    let (pack, encoded, _) = make_synthetic_multi_screen_pack();
    let mut client = Client::new(Match::network(), at(0), VIEWPORT);
    let epoch = client.mount_pack(at(0), Arc::clone(&pack)).unwrap();

    // Load bucket 0 (boot) cleanly, then permanently reject bucket 1 (menu).
    let boot_req = pack.request_for_bucket(BucketId(0), epoch).unwrap();
    let boot_comp = pack.decode(boot_req, &encoded.bundles[0].bytes).unwrap();
    client.on_pack_ready(at(1_000_000), boot_comp).unwrap();
    client.hydrate_pack(at(1_000_000));

    let menu_req = pack.request_for_bucket(BucketId(1), epoch).unwrap();
    client
        .on_pack_failed(at(2_000_000), menu_req, true)
        .unwrap();
    client.hydrate_pack(at(2_000_000));

    expect(
        (
            client.boot_error().is_some(),
            client.screen_ready(),
            client.desired_shard_requests().is_empty(),
        ),
        Expected::contract(
            "permanently rejected Menu bucket on cold boot surfaces boot_error and reaches terminal Ready without hanging",
            (true, ScreenReadiness::Ready, true),
        ),
    );
}

#[test]
fn cold_boot_transient_exhaustion_surfaces_error_then_recovers_after_backoff() {
    use gemdota_assets::{BLOCKING_RETRY_BASE_NS, BucketId, CompleteOutcome, JobOutcome, Loader};

    let (pack, encoded, _) = make_synthetic_multi_screen_pack();
    let mut client = Client::new(Match::network(), at(0), VIEWPORT);
    let epoch = client.mount_pack(at(0), Arc::clone(&pack)).unwrap();
    let mut loader = Loader::new(pack.graph(), epoch, pack.bucket_count(), 2);

    let (b0, p0) = client.desired_shard_requests_prioritized();
    loader.sync_wants(0, &b0, &p0);

    // Deliver bucket 1 (menu) cleanly, while bucket 0 (boot) exhausts all 3 transient retries.
    let mut boot_exhausted = false;
    for _ in 0..16 {
        let mut jobs = Vec::new();
        loader.poll_jobs(&mut jobs);
        if jobs.is_empty() {
            break;
        }
        for job in jobs {
            if job.request.ordinal() == 1 {
                let comp = pack.decode(job.request, &encoded.bundles[1].bytes).unwrap();
                let _ = loader.complete(job.id, 0, JobOutcome::Ready);
                client.on_pack_ready(at(1_000_000), comp).unwrap();
            } else if let Some(CompleteOutcome::Failed { request, rejected }) =
                loader.complete(job.id, 0, JobOutcome::Failed { rejected: false })
            {
                boot_exhausted = !rejected;
                client
                    .on_pack_failed(at(2_000_000), request, rejected)
                    .unwrap();
            }
        }
    }
    client.hydrate_pack(at(2_000_000));

    // Exhausted cold-boot failure surfaces boot_error & reaches terminal Ready (no silent hang!),
    // while scheduling a host-time backoff retry anchored to `now_ns = 0` (`BLOCKING_RETRY_BASE_NS`).
    let (b_mid, p_mid) = client.desired_shard_requests_prioritized();
    loader.sync_wants(10_000_000, &b_mid, &p_mid);
    let error_surfaced = client.boot_error().is_some();
    let terminal_not_hung = client.screen_ready() == ScreenReadiness::Ready;
    let scheduled_retry_at = loader.next_retry_at_ns();

    // Before backoff expires, zero jobs dispatch.
    loader.sync_wants(BLOCKING_RETRY_BASE_NS - 1, &b_mid, &p_mid);
    let mut early = Vec::new();
    loader.poll_jobs(&mut early);

    // Once host time advances past backoff, bucket 0 automatically re-queues while staying blocking!
    let retry_now = scheduled_retry_at.unwrap_or(BLOCKING_RETRY_BASE_NS);
    loader.sync_wants(retry_now, &b_mid, &p_mid);
    let mut recovered_jobs = Vec::new();
    loader.poll_jobs(&mut recovered_jobs);
    let retried_boot = recovered_jobs.len() == 1 && recovered_jobs[0].request.ordinal() == 0;
    let mut boot_error_cleared_on_recovery = false;
    if let Some(job) = recovered_jobs.into_iter().next() {
        let comp = pack.decode(job.request, &encoded.bundles[0].bytes).unwrap();
        let _ = loader.complete(job.id, retry_now, JobOutcome::Ready);
        client.on_pack_ready(at(retry_now), comp).unwrap();
        boot_error_cleared_on_recovery = client.boot_error().is_none();
        client.hydrate_pack(at(retry_now));
    }
    let boot_ready = pack
        .request_for_bucket(BucketId(0), epoch)
        .is_some_and(|_| client.desired_shard_requests().is_empty());

    expect(
        (
            boot_exhausted,
            error_surfaced,
            terminal_not_hung,
            scheduled_retry_at,
            early.is_empty(),
            retried_boot,
            boot_ready,
            boot_error_cleared_on_recovery,
            client.last_load_error().is_none(),
        ),
        Expected::contract(
            "exhausted cold-boot transient failure surfaces boot_error without hanging, then recovers cleanly after host-time backoff while staying blocking",
            (
                true,
                true,
                true,
                Some(BLOCKING_RETRY_BASE_NS),
                true,
                true,
                true,
                true,
                true,
            ),
        ),
    );
}

#[test]
fn prefetch_pack_ready_never_wipes_permanent_hydration_boot_error_or_abort_error() {
    use gemdota_assets::BucketId;

    let (pack, encoded, _) = make_synthetic_multi_screen_pack();
    let mut client = Client::new(Match::network(), at(0), VIEWPORT);
    let epoch = client.mount_pack(at(0), Arc::clone(&pack)).unwrap();

    // 1. Deliver ALL blocking Menu buckets (0 = boot, 1 = menu) cleanly without any loader error.
    //    Synthetic BootDescriptor has no stock Panorama shared XML, so hydrate_pack latches a
    //    permanent PanoramaShared hydration boot_error (and dashboard_hydrated = true).
    for ord in [0_usize, 1] {
        let req = pack
            .request_for_bucket(BucketId(ord as u16), epoch)
            .unwrap();
        let comp = pack.decode(req, &encoded.bundles[ord].bytes).unwrap();
        client.on_pack_ready(at(1_000_000), comp).unwrap();
    }
    client.hydrate_pack(at(2_000_000));
    let had_hydration_boot_error = client.boot_error().is_some();

    // 2. Deliver an unrelated prefetch bucket (2 = settings) that bumps residency_version:
    //    on_pack_ready MUST NOT wipe the permanent hydration boot_error!
    let res_before = client.session().app().residency_version();
    let prefetch_req = pack.request_for_bucket(BucketId(2), epoch).unwrap();
    let prefetch_comp = pack
        .decode(prefetch_req, &encoded.bundles[2].bytes)
        .unwrap();
    client.on_pack_ready(at(3_000_000), prefetch_comp).unwrap();
    let res_bumped_1 = client.session().app().residency_version() > res_before;
    let boot_error_preserved = client.boot_error().is_some();

    // 3. Also verify "match launch aborted" last_load_error survives an unrelated on_pack_ready!
    let lina_req = pack.request_for_bucket(BucketId(6), epoch).unwrap();
    client
        .on_pack_failed(at(4_000_000), lina_req, true)
        .unwrap();
    client.launch_demo(at(5_000_000), HeroId::LINA).unwrap();
    client.hydrate_pack(at(5_000_000));
    let had_abort_error = client
        .last_load_error()
        .is_some_and(|m| m.contains("aborted"));

    let res_before_2 = client.session().app().residency_version();
    let sf_req = pack.request_for_bucket(BucketId(5), epoch).unwrap();
    let sf_comp = pack.decode(sf_req, &encoded.bundles[5].bytes).unwrap();
    client.on_pack_ready(at(6_000_000), sf_comp).unwrap();
    let res_bumped_2 = client.session().app().residency_version() > res_before_2;
    let abort_error_preserved = client
        .last_load_error()
        .is_some_and(|m| m.contains("aborted"));

    expect(
        (
            had_hydration_boot_error,
            res_bumped_1,
            boot_error_preserved,
            had_abort_error,
            res_bumped_2,
            abort_error_preserved,
        ),
        Expected::contract(
            "unrelated prefetch on_pack_ready never wipes permanent PanoramaShared hydration boot_error or match-launch-aborted last_load_error",
            (true, true, true, true, true, true),
        ),
    );
}

#[test]
fn post_boot_settings_bucket_reject_preserves_dashboard_without_boot_error() {
    use gemdota_assets::BucketRole;

    let native = super::deterministic_capture::native_harness();
    let pack_dir = super::deterministic_capture::playable_showcase_pack_dir(native);
    let cache = Cache::new(pack_dir);
    let pack = Arc::new(cache.open_current().expect("open playable pack"));

    let mut client = Client::new(Match::network(), at(0), VIEWPORT);
    let epoch = client
        .mount_pack(at(0), Arc::clone(&pack))
        .expect("mount pack");

    // 1. Complete clean cold boot so the stock Dashboard is mounted and interactive.
    pump_client_needed(&mut client, &cache, &pack, at(1_000_000));
    client.hydrate_pack(at(2_000_000));
    let booted_cleanly =
        client.boot_error().is_none() && client.screen_ready() == ScreenReadiness::Ready;

    // 2. Post-boot, open Settings and permanently reject the Settings bucket:
    //    Dashboard must remain usable (boot_error = None, ScreenReadiness::Ready), while
    //    non-blocking last_load_error records the missing Settings shard.
    let settings_ordinals: BTreeSet<usize> = pack
        .buckets()
        .iter()
        .enumerate()
        .filter(|(_, b)| b.role == BucketRole::Settings)
        .map(|(idx, _)| idx)
        .collect();
    client.open_settings(true);
    let settings_req = client
        .desired_shard_requests()
        .into_iter()
        .find(|r| settings_ordinals.contains(&r.ordinal()))
        .or_else(|| {
            settings_ordinals.iter().next().and_then(|&ord| {
                pack.request_for_bucket(gemdota_assets::BucketId(ord as u16), epoch)
            })
        })
        .expect("playable pack must have a Settings bucket");
    let settings_was_requested = client
        .desired_shard_requests()
        .iter()
        .any(|r| r.ordinal() == settings_req.ordinal());

    client
        .on_pack_failed(at(3_000_000), settings_req, true)
        .expect("reject settings bucket");
    // Load any remaining healthy Settings dependencies (e.g. hud_icons) while the rejected
    // Settings bucket stays missing; this also verifies on_pack_ready for healthy siblings
    // never wipes last_load_error while settings_req remains failed.
    pump_client_needed(&mut client, &cache, &pack, at(3_500_000));
    client.hydrate_pack(at(4_000_000));

    expect(
        (
            booted_cleanly,
            settings_was_requested,
            client.boot_error().is_none(),
            client.last_load_error().is_some(),
            client.screen_ready(),
        ),
        Expected::contract(
            "post-boot Settings bucket rejection keeps boot_error=None and ScreenReadiness::Ready while surfacing non-blocking last_load_error",
            (true, true, true, true, ScreenReadiness::Ready),
        ),
    );
}

/// These start a browser. Gates find them by the name of this module.
mod chromium {
    use super::*;

    #[test]
    fn web_end_user_index_html_cold_boot_failures_and_broken_worker_deploy_surface_visible_errors()
    {
        let native = super::super::deterministic_capture::native_harness();
        let pack_dir = super::super::deterministic_capture::playable_showcase_pack_dir(native);
        let report = gemdota_testkit::capture::run_end_user_web_boot_checks(pack_dir)
            .expect("run real headless Chromium end-user index.html boot checks");

        expect(
            (
                report.cold_boot_404_notice.is_some(),
                report.cold_boot_503_exhaust_notice.is_some(),
                report.cold_boot_503_recovered_hidden,
                report.cold_boot_503_hits >= 13,
                report.broken_worker_notice.is_some(),
                (4..=12).contains(&report.broken_worker_hits),
                report.broken_worker_hits_stable_after_pause,
                report.cross_origin_notice.is_some(),
                report.audio_device_404_booted_cleanly,
            ),
            Expected::contract(
                "End-user index.html in headless Chromium surfaces visible errors on 404 menu bucket, 503 exhaustion (>=13 hits, then recovers via host-time backoff and hides #notice), broken 404 pack_worker.js (capped <= 12 hits, stable across >=500ms wall-clock pause), cross-origin ?pack=, and still boots cleanly to Main Menu when /audio/device.js returns HTTP 404",
                (true, true, true, true, true, true, true, true, true),
            ),
        );
        expect(
            (
                report.audio_404_requested_by_click,
                report.audio_404_notice.as_deref(),
                report.audio_404_menu_still_navigates,
                report.audio_404_page_errors,
            ),
            Expected::contract(
                "when /audio/device.js returns HTTP 404, the first click requests it and shows a sound notice, and the menu keeps responding",
                (
                    true,
                    Some("Sound is unavailable. Reload the page to try again."),
                    true,
                    Vec::<String>::new(),
                ),
            ),
        );
    }

    #[test]
    fn web_end_user_release_blobs_and_lru_multi_transition_cycle() {
        let native = super::super::deterministic_capture::native_harness();
        let pack_dir = super::super::deterministic_capture::playable_showcase_pack_dir(native);
        let report = gemdota_testkit::capture::run_end_user_web_lifecycle_check(pack_dir)
            .expect("run real headless Chromium WebGPU lifecycle check");

        // Hero Demo starts with lane creeps halted so unspawned UnitsLane blobs stay resident
        // until Practice uploads them (>40% drop on Demo 1, >50% on Practice and Demo 2).
        let demo1_dropped = report.demo1_peak_resident_bytes > 0
            && report.demo1_steady_resident_bytes * 5 < report.demo1_peak_resident_bytes * 3
            && report.demo2_steady_resident_bytes * 2 < report.demo1_peak_resident_bytes;
        let practice_dropped = report.practice_peak_resident_bytes > 0
            && report.practice_steady_resident_bytes * 2 < report.practice_peak_resident_bytes;
        let steady_bounded = report.demo2_steady_resident_bytes
            <= report.demo1_steady_resident_bytes.saturating_add(16 << 20);

        expect(
            (
                report.ok,
                report.error.as_deref(),
                demo1_dropped,
                practice_dropped,
                steady_bounded,
                report.total_pop_in,
                report.rebuilds,
                report.residency_failures,
            ),
            Expected::contract(
                "Headless Chromium WebGPU Menu -> Demo -> Menu -> Practice -> Menu -> Demo drops >40% CPU RAM on Demo 1 (with creeps halted) and >50% on Practice and Demo 2 via Assets::release_blobs(), keeps steady RAM bounded across map switch & re-entry, 0 pop-in, 1 GpuScene init, and 0 residency failures",
                (true, None, true, true, true, 0_u32, 1_u64, 0_u64),
            ),
        );
    }

    #[test]
    fn web_end_user_late_spawn_summons_and_neutrals_after_blob_release() {
        let native = super::super::deterministic_capture::native_harness();
        let (drp_bytes, pack_dir) = late_spawn_summons_and_neutrals_replay_and_pack(native);
        let report =
            gemdota_testkit::capture::run_end_user_web_late_spawn_check(pack_dir, drp_bytes)
                .expect("run headless Chromium WebGPU late-spawn check");

        let dropped_cpu_ram = report.peak_resident_bytes > 0
            && report.steady_resident_bytes * 2 < report.peak_resident_bytes;
        let built_late_actors = report.actors_after >= report.actors_before.saturating_add(4);

        expect(
            (
                report.ok,
                report.error.is_none(),
                dropped_cpu_ram,
                built_late_actors,
                report.rig_errors,
                report.residency_failures,
                report.missing,
            ),
            Expected::contract(
                "Headless Chromium WebGPU replay drops >50% CPU RAM after >=64 steady frames and cleanly builds rigs & GPU models for late-spawned Lycan wolves, Beastmaster boar, and 1:00 neutral creeps with 0 rig errors and 0 residency failures",
                (true, true, true, true, 0_u64, 0_u64, 0_u64),
            ),
        );
    }
}

#[test]
fn release_blobs_and_lru_eviction_cycle_stays_bounded_with_clean_reentry() {
    use gemdota_assets::{BucketRole, JobOutcome, Loader};

    let native = super::deterministic_capture::native_harness();
    let pack_dir = super::deterministic_capture::playable_showcase_pack_dir(native);
    let cache = Cache::new(pack_dir);
    let pack = Arc::new(cache.open_current().expect("open playable Pack v14"));

    let _gpu = super::gpu_permit();
    // Fresh RenderDevice so post-release/eviction re-entry exercises genuine texture uploads.
    let mut presenter = Presenter::new(Match::network(), at(0), VIEWPORT);
    presenter
        .attach_gpu(
            native.device().clone(),
            native.queue().clone(),
            FORMAT,
            VIEWPORT,
            Batching::Indirect,
        )
        .expect("attach GPU");
    let epoch = presenter
        .mount_pack(at(0), Arc::clone(&pack))
        .expect("mount pack");
    let mut loader = Loader::new(pack.graph(), epoch, pack.bucket_count(), 4);

    let target = create_target(native.device());
    let view = target.create_view(&wgpu::TextureViewDescriptor::default());
    let mut t_ns = 16_000_000_u64;

    let pump_and_present =
        |presenter: &mut Presenter, loader: &mut Loader, t_ns: &mut u64| -> (u64, bool) {
            let mut jobs = Vec::new();
            for bid in presenter.take_evicted_buckets() {
                loader.mark_evicted(bid.index());
            }
            let _ = presenter.take_released_blob_buckets();
            let (blocking, prefetch) = presenter.desired_shard_requests_prioritized();
            loader.sync_wants(*t_ns, &blocking, &prefetch);
            loader.poll_jobs(&mut jobs);
            for job in jobs {
                let comp = cache
                    .load(&pack, job.request)
                    .expect("load playable pack bucket");
                let _ = loader.complete(job.id, *t_ns, JobOutcome::Ready);
                presenter
                    .on_pack_ready(at(*t_ns), comp)
                    .expect("publish pack bucket");
            }
            presenter.hydrate_pack(at(*t_ns));
            let _ = presenter.present(at(*t_ns), &view).expect("present");
            let pop = presenter.phase() == Phase::Playing && !presenter.is_screen_ready();
            let res_bytes = presenter.pack_census().map_or(0, |c| c.resident_bytes);
            *t_ns += 16_000_000;
            (res_bytes, pop)
        };

    // 1. Cold Boot -> Menu.
    for _ in 0..96 {
        let _ = pump_and_present(&mut presenter, &mut loader, &mut t_ns);
        if presenter.is_screen_ready() && presenter.desired_shard_requests().is_empty() {
            break;
        }
    }

    let drive_match =
        |presenter: &mut Presenter, loader: &mut Loader, t_ns: &mut u64| -> (u64, u64, u32, bool) {
            let mut peak = 0_u64;
            let mut pop_in = 0_u32;
            let mut committed = false;
            for _ in 0..240 {
                let (bytes, pop) = pump_and_present(presenter, loader, t_ns);
                peak = peak.max(bytes);
                if pop {
                    pop_in += 1;
                }
                if presenter.phase() == Phase::Playing {
                    committed = true;
                    break;
                }
            }
            let mut steady = 0_u64;
            for _ in 0..24 {
                let (bytes, pop) = pump_and_present(presenter, loader, t_ns);
                peak = peak.max(bytes);
                steady = bytes;
                if pop {
                    pop_in += 1;
                }
            }
            (peak, steady, pop_in, committed)
        };

    // 2. Menu -> Demo (Shadow Fiend): verify steady frames trigger Assets::release_blobs()
    //    and drop CPU resident_bytes significantly.
    presenter
        .launch_demo(at(t_ns), HeroId::SHADOW_FIEND)
        .expect("launch demo 1");
    let (demo1_peak, demo1_steady, demo1_pop, demo1_ok) =
        drive_match(&mut presenter, &mut loader, &mut t_ns);

    // 3. Demo -> Menu -> Practice (Lina on full Dota map): verifies Demo map/hero buckets
    //    evict cleanly, Dota map loads & releases blobs, and CPU RAM stays bounded.
    presenter.client_mut().leave_to_dashboard(at(t_ns));
    for _ in 0..3 {
        let _ = pump_and_present(&mut presenter, &mut loader, &mut t_ns);
    }
    presenter
        .launch_practice(at(t_ns), HeroId::LINA)
        .expect("launch practice");
    let (practice_peak, practice_steady, practice_pop, practice_ok) =
        drive_match(&mut presenter, &mut loader, &mut t_ns);

    // Confirm MapDemo was evicted when switching to MapDota!
    let map_demo_evicted_during_practice = pack.buckets().iter().enumerate().any(|(i, spec)| {
        spec.role == BucketRole::MapDemo
            && presenter
                .client()
                .session()
                .app()
                .assets()
                .is_some_and(|a| !a.is_bucket_ready(gemdota_assets::BucketId(i as u16)))
    });

    // 4. Practice -> Menu -> Demo (Shadow Fiend) re-entry: evicted MapDemo & Hero(SF) must
    //    cleanly re-request via Loader, re-hydrate, upload, and commit with 0 pop-in!
    presenter.client_mut().leave_to_dashboard(at(t_ns));
    for _ in 0..3 {
        let _ = pump_and_present(&mut presenter, &mut loader, &mut t_ns);
    }
    presenter
        .launch_demo(at(t_ns), HeroId::SHADOW_FIEND)
        .expect("relaunch demo 2");
    let (_demo2_peak, demo2_steady, demo2_pop, demo2_ok) =
        drive_match(&mut presenter, &mut loader, &mut t_ns);

    // Hero Demo starts with lane creeps halted so unspawned UnitsLane blobs stay resident until
    // Practice uploads them (>40% drop on Demo 1, >50% on Practice and Demo 2).
    let demo1_dropped_cpu_ram =
        demo1_peak > 0 && demo1_steady * 5 < demo1_peak * 3 && demo2_steady * 2 < demo1_peak;
    let practice_dropped_cpu_ram = practice_peak > 0 && practice_steady * 2 < practice_peak;
    // Steady CPU RAM after Demo 2 must stay bounded (no cumulative growth across cycles).
    let steady_bounded = demo2_steady <= demo1_steady.saturating_add(16 << 20);

    expect(
        (
            demo1_ok,
            practice_ok,
            demo2_ok,
            demo1_dropped_cpu_ram,
            practice_dropped_cpu_ram,
            map_demo_evicted_during_practice,
            steady_bounded,
            demo1_pop + practice_pop + demo2_pop,
            presenter.scene_rebuild_count(),
            presenter.residency_failures(),
        ),
        Expected::contract(
            "Menu -> Demo -> Menu -> Practice -> Menu -> Demo drops >40% CPU RAM on Demo 1 (with creeps halted) and >50% on Practice and Demo 2 via Assets::release_blobs(), evicts MapDemo on map switch, re-hydrates Demo cleanly with bounded RAM, 0 pop-in, 1 GpuScene init, and 0 residency failures",
            (
                true, true, true, true, true, true, true, 0_u32, 1_u64, 0_u64,
            ),
        ),
    );
}

#[test]
fn tiered_idle_menu_prefetch_triggers_after_idle_and_preempts_on_launch() {
    use gemdota_assets::BucketRole;

    let native = super::deterministic_capture::native_harness();
    let pack_dir = super::deterministic_capture::playable_showcase_pack_dir(native);
    let cache = Cache::new(pack_dir);
    let pack = Arc::new(cache.open_current().expect("open playable Pack v14"));

    let mut client = Client::new(Match::network(), at(0), VIEWPORT);
    let _epoch = client.mount_pack(at(0), Arc::clone(&pack)).expect("mount");
    pump_client_needed(&mut client, &cache, &pack, at(1_000_000));

    let role_of = |ord: usize| pack.buckets().get(ord).map(|b| b.role);

    // Step 5 idle frames (< 10): Tier 0 -> MatchCore & MapDemo must NOT be prefetched yet.
    // Pump blocking requests (e.g. idle Settings pre-mount at frame 3) just like a live host;
    // prefetch requests are never pumped here so we can observe Tier 1 / Tier 2 queues directly.
    let mut t_ns = 16_000_000_u64;
    for _ in 0..5 {
        client.advance_frame(at(t_ns)).expect("idle menu frame");
        pump_client_needed(&mut client, &cache, &pack, at(t_ns));
        t_ns += 16_000_000;
    }
    let (_, prefetch_t0) = client.desired_shard_requests_prioritized();
    let t0_has_match_core = prefetch_t0
        .iter()
        .any(|r| role_of(r.ordinal()) == Some(BucketRole::MatchCore));
    let t0_has_map_demo = prefetch_t0
        .iter()
        .any(|r| role_of(r.ordinal()) == Some(BucketRole::MapDemo));

    // Advance to >= 10 idle frames: Tier 1 -> MatchCore MUST appear in prefetch, MapDemo still absent.
    for _ in 0..6 {
        client.advance_frame(at(t_ns)).expect("idle menu frame t1");
        pump_client_needed(&mut client, &cache, &pack, at(t_ns));
        t_ns += 16_000_000;
    }
    let (_, prefetch_t1) = client.desired_shard_requests_prioritized();
    let t1_has_match_core = prefetch_t1
        .iter()
        .any(|r| role_of(r.ordinal()) == Some(BucketRole::MatchCore));
    let t1_has_map_demo = prefetch_t1
        .iter()
        .any(|r| role_of(r.ordinal()) == Some(BucketRole::MapDemo));

    // Advance to >= 30 idle frames: Tier 2 -> MapDemo MUST also appear in prefetch.
    for _ in 0..20 {
        client.advance_frame(at(t_ns)).expect("idle menu frame t2");
        pump_client_needed(&mut client, &cache, &pack, at(t_ns));
        t_ns += 16_000_000;
    }
    let (_, prefetch_t2) = client.desired_shard_requests_prioritized();
    let t2_has_map_demo = prefetch_t2
        .iter()
        .any(|r| role_of(r.ordinal()) == Some(BucketRole::MapDemo));

    // Immediately launch Practice (Dota map): prefetch MUST be immediately preempted/cleared
    // while Blocking requests carry the Practice match plan!
    client
        .launch_practice(at(t_ns), HeroId::LINA)
        .expect("launch practice");
    let (blocking_after_launch, prefetch_after_launch) =
        client.desired_shard_requests_prioritized();

    expect(
        (
            t0_has_match_core,
            t0_has_map_demo,
            t1_has_match_core,
            t1_has_map_demo,
            t2_has_map_demo,
            !blocking_after_launch.is_empty(),
            prefetch_after_launch.is_empty(),
        ),
        Expected::contract(
            "Menu idle prefetch stays silent at <10 frames, queues MatchCore at >=10 frames, queues MapDemo at >=30 frames, and immediately preempts prefetch on match launch",
            (false, false, true, false, true, true, true),
        ),
    );
}

pub(super) fn late_spawn_summons_and_neutrals_replay_and_pack(
    native: &gemdota_testkit::capture::NativeHarness,
) -> (&'static [u8], &'static std::path::PathBuf) {
    use dotaoss_proto::{AbilitySlot, Cheat, Target};
    use gemdota_cooker::{inspect_replay, options_from_replay};
    use gemdota_engine::api::{Action, Input};
    use std::sync::OnceLock;

    static FIXTURE: OnceLock<(Vec<u8>, std::path::PathBuf)> = OnceLock::new();
    let (bytes, pack_dir) = FIXTURE.get_or_init(|| {
        let scratch = Scratch::new("late_spawn");
        let path = scratch.join("match.drp");
        {
            let server = gemdota_testkit::Server::solo_cheats_recording(path.clone());
            let [mut radiant, mut dire] = server.playing([HeroId::LYCAN, HeroId::BEASTMASTER]);
            let rs = radiant.frame().presented();
            radiant.act(Input::Play(
                rs,
                Action::Setup(Cheat::AllVision { on: true }),
            ));
            // Hold ~3.5 s (105 ticks) at t=0 with zero summons and zero neutrals so clients
            // run >= 64 steady frames and trigger blob release well before late spawns occur.
            for _ in 0..105 {
                gemdota_testkit::Client::step(&mut radiant, &mut dire);
            }
            // Spawn Lycan wolves + Beastmaster boar via cheat levels + real ability casts.
            let rs = radiant.frame().presented();
            let ds = dire.frame().presented();
            radiant.act(Input::Play(rs, Action::Setup(Cheat::Levels { count: 6 })));
            dire.act(Input::Play(ds, Action::Setup(Cheat::Levels { count: 6 })));
            gemdota_testkit::Client::step(&mut radiant, &mut dire);
            let rs = radiant.frame().presented();
            let ds = dire.frame().presented();
            radiant.act(Input::Play(rs, Action::Learn(AbilitySlot::of::<0>())));
            dire.act(Input::Play(ds, Action::Learn(AbilitySlot::of::<1>())));
            gemdota_testkit::Client::step(&mut radiant, &mut dire);
            let rs = radiant.frame().presented();
            let ds = dire.frame().presented();
            radiant.act(Input::Play(
                rs,
                Action::Cast(AbilitySlot::of::<0>(), Target::None),
            ));
            dire.act(Input::Play(
                ds,
                Action::Cast(AbilitySlot::of::<1>(), Target::None),
            ));
            for _ in 0..30 {
                gemdota_testkit::Client::step(&mut radiant, &mut dire);
            }
            // Start game clock and advance past the 1:00 neutral camp spawn tick.
            let rs = radiant.frame().presented();
            radiant.act(Input::Play(rs, Action::Setup(Cheat::StartGame)));
            for _ in 0..1830 {
                gemdota_testkit::Client::step(&mut radiant, &mut dire);
            }
        }
        let bytes = std::fs::read(&path).expect("read late-spawn replay");
        let summary = inspect_replay(&path).expect("inspect late-spawn replay");
        let dota_dir = gemdota_testkit::resolve_dota_dir();
        let mut options = options_from_replay(dota_dir, &summary);
        options.tier = native.asset_tier();
        options.skip_mips = 0;
        options.include_all_units = false;
        let pack_dir = super::pack_cache::ensure_dual_pack(&options);
        (bytes, pack_dir)
    });
    (bytes.as_slice(), pack_dir)
}

#[test]
fn late_spawn_summons_and_neutrals_after_blob_release_render_cleanly() {
    use dotaoss_proto::UnitTemplateId;
    use gemdota_assets::{JobOutcome, Loader};
    use gemdota_engine::api::Perspective;
    use std::collections::BTreeMap;

    let native = super::deterministic_capture::native_harness();
    let (drp_bytes, pack_dir) = late_spawn_summons_and_neutrals_replay_and_pack(native);
    let cache = Cache::new(pack_dir);
    let pack = Arc::new(cache.open_current().expect("open late-spawn Pack v14"));

    let _gpu = super::gpu_permit();
    // Fresh RenderDevice so late-spawn summons/neutrals after blob release exercise real uploads.
    let mut presenter = Presenter::new(
        Match::recording(drp_bytes.to_vec(), at(0), Perspective::Spectator)
            .expect("open late-spawn replay"),
        at(0),
        VIEWPORT,
    );
    presenter
        .attach_gpu(
            native.device().clone(),
            native.queue().clone(),
            FORMAT,
            VIEWPORT,
            Batching::Indirect,
        )
        .expect("attach GPU");
    let epoch = presenter
        .mount_pack(at(0), Arc::clone(&pack))
        .expect("mount pack");
    let mut loader = Loader::new(pack.graph(), epoch, pack.bucket_count(), 4);
    let target = create_target(native.device());
    let view = target.create_view(&wgpu::TextureViewDescriptor::default());

    let mut t_ns = 1_000_000_u64;
    let pump_and_present =
        |presenter: &mut Presenter, loader: &mut Loader, t_ns: &mut u64, dt_ns: u64| {
            let mut jobs = Vec::new();
            for bid in presenter.take_evicted_buckets() {
                loader.mark_evicted(bid.index());
            }
            let _ = presenter.take_released_blob_buckets();
            let (blocking, prefetch) = presenter.desired_shard_requests_prioritized();
            loader.sync_wants(*t_ns, &blocking, &prefetch);
            loader.poll_jobs(&mut jobs);
            for job in jobs {
                let comp = cache
                    .load(&pack, job.request)
                    .expect("load late-spawn pack bucket");
                let _ = loader.complete(job.id, *t_ns, JobOutcome::Ready);
                presenter
                    .on_pack_ready(at(*t_ns), comp)
                    .expect("publish pack bucket");
            }
            presenter.hydrate_pack(at(*t_ns));
            let _ = presenter.present(at(*t_ns), &view).expect("present frame");
            *t_ns += dt_ns;
            presenter.mount_stats().census.resident_bytes
        };

    // 1. Wait for initial t=0 world & heroes to commit and run >= 64 steady frames (before
    //    tick 105 = 3.5 s) so blob release triggers and drops CPU RAM > 50%.
    let mut peak_bytes = 0_u64;
    let mut steady_bytes = 0_u64;
    for _ in 0..96 {
        let bytes = pump_and_present(&mut presenter, &mut loader, &mut t_ns, 16_000_000);
        peak_bytes = peak_bytes.max(bytes);
        if presenter.is_screen_ready() && presenter.phase() == Phase::Playing {
            break;
        }
    }
    for _ in 0..64 {
        let bytes = pump_and_present(&mut presenter, &mut loader, &mut t_ns, 16_000_000);
        peak_bytes = peak_bytes.max(bytes);
        steady_bytes = bytes;
    }
    let (repacks_before_late, repacked_bytes_before_late) = presenter
        .client()
        .session()
        .app()
        .assets()
        .map_or((0, 0), |a| (a.repack_count(), a.repacked_bytes()));

    // 2. Advance playback past tick 105 (Lycan wolves + Beastmaster boar) and past the 1:00
    //    neutral spawn clock (~65 s total), collecting every spawned summon & neutral template.
    let mut observed_wolves: BTreeMap<String, UnitTemplateId> = BTreeMap::new();
    let mut observed_boars: BTreeMap<String, UnitTemplateId> = BTreeMap::new();
    let mut observed_neutrals: BTreeMap<String, UnitTemplateId> = BTreeMap::new();
    let mut all_late_rigs_and_gpu_ok = true;
    for step in 0..180 {
        let dt_ns = if step < 40 {
            100_000_000 // 100 ms steps across summon window (t = 1..5 s)
        } else {
            500_000_000 // 500 ms steps across 1:00 neutral spawn (t = 5..75 s)
        };
        let _ = pump_and_present(&mut presenter, &mut loader, &mut t_ns, dt_ns);
        let snap = presenter.client().match_snapshot(at(t_ns));
        if let Some(frame) = snap.frame {
            for unit in frame.units() {
                let Some(tpl) = unit.observation().template else {
                    continue;
                };
                let Some(key) = tpl.key() else {
                    continue;
                };
                if key.contains("lycan_wolf") {
                    observed_wolves.insert(key.to_owned(), tpl);
                } else if key.contains("beastmaster_boar") {
                    observed_boars.insert(key.to_owned(), tpl);
                } else if key.starts_with("npc_dota_neutral_") {
                    observed_neutrals.insert(key.to_owned(), tpl);
                }
            }
        }
    }
    // Pump 16 more frames so any just-arrived UnitsNeutrals prefetch shards hydrate & upload.
    for _ in 0..16 {
        let _ = pump_and_present(&mut presenter, &mut loader, &mut t_ns, 16_000_000);
    }

    let built_rigs: BTreeMap<UnitTemplateId, (gemdota_assets::Link<gemdota_assets::Model>, u16)> =
        presenter
            .client()
            .cast()
            .ordered_rigs()
            .map(|(tpl, rig)| (tpl, (rig.model, rig.skin)))
            .collect();
    let mut missing_rigs = Vec::new();
    let mut missing_gpu = Vec::new();
    for (key, tpl) in observed_wolves
        .iter()
        .chain(observed_boars.iter())
        .chain(observed_neutrals.iter())
    {
        match built_rigs.get(tpl) {
            Some(&(model, skin)) => {
                if !presenter.has_gpu_actor_model(model, skin) {
                    all_late_rigs_and_gpu_ok = false;
                    missing_gpu.push(key.clone());
                }
            }
            None => {
                all_late_rigs_and_gpu_ok = false;
                missing_rigs.push(key.clone());
            }
        }
    }

    let (repacks_after_late, repacked_bytes_after_late) = presenter
        .client()
        .session()
        .app()
        .assets()
        .map_or((0, 0), |a| (a.repack_count(), a.repacked_bytes()));
    let late_repacks = repacks_after_late.saturating_sub(repacks_before_late);
    let late_repacked_bytes = repacked_bytes_after_late.saturating_sub(repacked_bytes_before_late);

    let stats = presenter.mount_stats();
    let dropped_cpu_ram = peak_bytes > 0 && steady_bytes * 2 < peak_bytes;
    let repacks_amortized = late_repacks <= 12 && late_repacked_bytes <= 64 << 20;
    expect(
        (
            dropped_cpu_ram,
            repacks_amortized,
            !observed_wolves.is_empty(),
            !observed_boars.is_empty(),
            !observed_neutrals.is_empty(),
            all_late_rigs_and_gpu_ok,
            missing_rigs,
            missing_gpu,
            stats.errors.rig,
            presenter.residency_failures(),
        ),
        Expected::contract(
            "After >= 64 steady frames with >50% CPU RAM release, late-spawned Lycan wolves, Beastmaster boar, and 1:00 neutral creeps all build rigs and GPU models with amortized repacking (<= 12 repacks, <= 64 MiB copied), 0 rig errors, and 0 residency failures",
            (
                true,
                true,
                true,
                true,
                true,
                true,
                Vec::<String>::new(),
                Vec::<String>::new(),
                0_u32,
                0_u64,
            ),
        ),
    );
}

fn shared_cubemap_summons_replay_and_pack(
    native: &gemdota_testkit::capture::NativeHarness,
) -> (&'static [u8], &'static std::path::PathBuf) {
    use dotaoss_proto::{AbilitySlot, Cheat, Target, Vec2};
    use gemdota_cooker::{inspect_replay, options_from_replay};
    use gemdota_engine::api::{Action, Input};
    use std::sync::OnceLock;

    static FIXTURE: OnceLock<(Vec<u8>, std::path::PathBuf)> = OnceLock::new();
    let (bytes, pack_dir) = FIXTURE.get_or_init(|| {
        let scratch = Scratch::new("shared_cube_summons");
        let path = scratch.join("match.drp");
        {
            let server = gemdota_testkit::Server::solo_cheats_recording(path.clone());
            let [mut radiant, mut dire] = server.playing([HeroId::ELDER_TITAN, HeroId::GYROCOPTER]);
            let rs = radiant.frame().presented();
            radiant.act(Input::Play(
                rs,
                Action::Setup(Cheat::AllVision { on: true }),
            ));
            // Hold >= 64 steady frames so initial match blob release runs first.
            for _ in 0..105 {
                gemdota_testkit::Client::step(&mut radiant, &mut dire);
            }
            let rs = radiant.frame().presented();
            let ds = dire.frame().presented();
            radiant.act(Input::Play(rs, Action::Setup(Cheat::Levels { count: 6 })));
            dire.act(Input::Play(ds, Action::Setup(Cheat::Levels { count: 6 })));
            radiant.act(Input::Play(
                rs,
                Action::Setup(Cheat::Teleport {
                    at: Vec2::from_ints(7600, 7600),
                }),
            ));
            dire.act(Input::Play(
                ds,
                Action::Setup(Cheat::Teleport {
                    at: Vec2::from_ints(7800, 7600),
                }),
            ));
            gemdota_testkit::Client::step(&mut radiant, &mut dire);
            let rs = radiant.frame().presented();
            let ds = dire.frame().presented();
            radiant.act(Input::Play(rs, Action::Learn(AbilitySlot::of::<1>())));
            dire.act(Input::Play(ds, Action::Learn(AbilitySlot::of::<1>())));
            for _ in 0..4 {
                gemdota_testkit::Client::step(&mut radiant, &mut dire);
            }
            // 1. Elder Titan casts Astral Spirit (first late user of shared cubemap).
            let rs = radiant.frame().presented();
            radiant.act(Input::Play(
                rs,
                Action::Cast(
                    AbilitySlot::of::<1>(),
                    Target::Pos(Vec2::from_ints(7600, 7900)),
                ),
            ));
            for _ in 0..90 {
                gemdota_testkit::Client::step(&mut radiant, &mut dire);
            }
            // 2. ~3s later, Gyrocopter casts Homing Missile sharing the same cubemap.
            let et_id = dire
                .frame()
                .units()
                .find(|u| u.observation().hero == Some(HeroId::ELDER_TITAN))
                .expect("Elder Titan visible")
                .observation()
                .id;
            let ds = dire.frame().presented();
            dire.act(Input::Play(
                ds,
                Action::Cast(AbilitySlot::of::<1>(), Target::Unit(et_id)),
            ));
            for _ in 0..240 {
                gemdota_testkit::Client::step(&mut radiant, &mut dire);
            }
        }
        let bytes = std::fs::read(&path).expect("read shared-cubemap summons replay");
        let summary = inspect_replay(&path).expect("inspect shared-cubemap summons replay");
        let dota_dir = gemdota_testkit::resolve_dota_dir();
        let mut options = options_from_replay(dota_dir, &summary);
        options.tier = native.asset_tier();
        options.skip_mips = 0;
        options.include_all_units = false;
        let pack_dir = super::pack_cache::ensure_dual_pack(&options);
        (bytes, pack_dir)
    });
    (bytes.as_slice(), pack_dir)
}

#[test]
fn shared_cubemap_late_spawn_after_blob_release_renders_cleanly() {
    use dotaoss_proto::UnitTemplateId;
    use gemdota_assets::{JobOutcome, Loader};
    use gemdota_engine::api::Perspective;
    use std::collections::BTreeMap;

    let native = super::deterministic_capture::native_harness();
    let (drp_bytes, pack_dir) = shared_cubemap_summons_replay_and_pack(native);
    let cache = Cache::new(pack_dir);
    let pack = Arc::new(cache.open_current().expect("open shared-cubemap pack"));

    let _gpu = super::gpu_permit();
    // Fresh RenderDevice so shared-cubemap late spawns after blob release exercise real uploads.
    let mut presenter = Presenter::new(
        Match::recording(drp_bytes.to_vec(), at(0), Perspective::Spectator)
            .expect("open shared-cubemap replay"),
        at(0),
        VIEWPORT,
    );
    presenter
        .attach_gpu(
            native.device().clone(),
            native.queue().clone(),
            FORMAT,
            VIEWPORT,
            Batching::Indirect,
        )
        .expect("attach GPU");
    let epoch = presenter
        .mount_pack(at(0), Arc::clone(&pack))
        .expect("mount pack");
    let mut loader = Loader::new(pack.graph(), epoch, pack.bucket_count(), 4);
    let target = create_target(native.device());
    let view = target.create_view(&wgpu::TextureViewDescriptor::default());

    let mut t_ns = 1_000_000_u64;
    let pump = |presenter: &mut Presenter, loader: &mut Loader, t_ns: &mut u64, dt_ns: u64| {
        let mut jobs = Vec::new();
        for bid in presenter.take_evicted_buckets() {
            loader.mark_evicted(bid.index());
        }
        let _ = presenter.take_released_blob_buckets();
        let (blocking, prefetch) = presenter.desired_shard_requests_prioritized();
        loader.sync_wants(*t_ns, &blocking, &prefetch);
        loader.poll_jobs(&mut jobs);
        for job in jobs {
            let comp = cache.load(&pack, job.request).expect("load bucket");
            let _ = loader.complete(job.id, *t_ns, JobOutcome::Ready);
            presenter.on_pack_ready(at(*t_ns), comp).expect("publish");
        }
        presenter.hydrate_pack(at(*t_ns));
        let _ = presenter.present(at(*t_ns), &view).expect("present");
        *t_ns += dt_ns;
        presenter.mount_stats().census.resident_bytes
    };

    let mut peak_bytes = 0_u64;
    let mut steady_bytes = 0_u64;
    for _ in 0..96 {
        peak_bytes = peak_bytes.max(pump(&mut presenter, &mut loader, &mut t_ns, 16_000_000));
        if presenter.is_screen_ready() && presenter.phase() == Phase::Playing {
            break;
        }
    }
    for _ in 0..64 {
        let b = pump(&mut presenter, &mut loader, &mut t_ns, 16_000_000);
        peak_bytes = peak_bytes.max(b);
        steady_bytes = b;
    }

    let mut observed: BTreeMap<String, UnitTemplateId> = BTreeMap::new();
    for _ in 0..120 {
        let _ = pump(&mut presenter, &mut loader, &mut t_ns, 100_000_000);
        let snap = presenter.client().match_snapshot(at(t_ns));
        if let Some(frame) = snap.frame {
            for unit in frame.units() {
                let Some(tpl) = unit.observation().template else {
                    continue;
                };
                let Some(key) = tpl.key() else {
                    continue;
                };
                if key.contains("ancestral_spirit") || key.contains("homing_missile") {
                    observed.insert(key.to_owned(), tpl);
                }
            }
        }
    }
    for _ in 0..16 {
        let _ = pump(&mut presenter, &mut loader, &mut t_ns, 16_000_000);
    }

    let rigs: BTreeMap<UnitTemplateId, (gemdota_assets::Link<gemdota_assets::Model>, u16)> =
        presenter
            .client()
            .cast()
            .ordered_rigs()
            .map(|(tpl, rig)| (tpl, (rig.model, rig.skin)))
            .collect();
    let mut missing_rigs = Vec::new();
    let mut missing_gpu = Vec::new();
    for (key, tpl) in &observed {
        match rigs.get(tpl) {
            Some(&(model, skin)) => {
                if !presenter.has_gpu_actor_model(model, skin) {
                    missing_gpu.push(key.clone());
                }
            }
            None => missing_rigs.push(key.clone()),
        }
    }

    let stats = presenter.mount_stats();
    let dropped_cpu_ram = peak_bytes > 0 && steady_bytes * 2 < peak_bytes;
    expect(
        (
            dropped_cpu_ram,
            observed.len() >= 2,
            missing_rigs,
            missing_gpu,
            stats.errors.rig,
            presenter.residency_failures(),
        ),
        Expected::contract(
            "After >= 64 steady frames with >50% CPU RAM drop, late-spawned Elder Titan Astral Spirit and Gyrocopter Homing Missile sharing a cubemap both reuse the GPU cubemap and build GPU actor models with 0 rig errors and 0 residency failures",
            (
                true,
                true,
                Vec::<String>::new(),
                Vec::<String>::new(),
                0_u32,
                0_u64,
            ),
        ),
    );
}

fn sequential_frog_tiers_replay_and_pack(
    native: &gemdota_testkit::capture::NativeHarness,
) -> (&'static [u8], &'static std::path::PathBuf) {
    use dotaoss_proto::{Cheat, DemoUnit, NeutralId, Team, Vec2};
    use gemdota_cooker::{inspect_replay, options_from_replay};
    use gemdota_engine::api::{Action, Input};
    use std::sync::OnceLock;

    static FIXTURE: OnceLock<(Vec<u8>, std::path::PathBuf)> = OnceLock::new();
    let (bytes, pack_dir) = FIXTURE.get_or_init(|| {
        let scratch = Scratch::new("frog_tiers_cube");
        let path = scratch.join("match.drp");
        {
            let server = gemdota_testkit::Server::solo_cheats_recording(path.clone());
            let [mut radiant, mut dire] = server.playing([HeroId::SHADOW_FIEND, HeroId::LINA]);
            let rs = radiant.frame().presented();
            radiant.act(Input::Play(
                rs,
                Action::Setup(Cheat::AllVision { on: true }),
            ));
            // Hold >= 64 steady frames so initial match blob release runs before any frogs appear.
            for _ in 0..105 {
                gemdota_testkit::Client::step(&mut radiant, &mut dire);
            }
            let stages: &[(&[&str], i32)] = &[
                (
                    &["npc_dota_neutral_froglet", "npc_dota_neutral_froglet_mage"],
                    0,
                ),
                (
                    &[
                        "npc_dota_neutral_grown_frog",
                        "npc_dota_neutral_grown_frog_mage",
                    ],
                    200,
                ),
                (
                    &[
                        "npc_dota_neutral_ancient_frog",
                        "npc_dota_neutral_ancient_frog_mage",
                    ],
                    400,
                ),
            ];
            for &(tier_keys, dy) in stages {
                for (dx_idx, key) in tier_keys.iter().enumerate() {
                    let id = NeutralId::from_key(key)
                        .unwrap_or_else(|| panic!("missing NeutralId for {key}"));
                    let rs = radiant.frame().presented();
                    radiant.act(Input::Play(
                        rs,
                        Action::Setup(Cheat::SpawnUnit {
                            unit: DemoUnit::Neutral { id },
                            team: Team::Neutral,
                            at: Vec2::from_ints(7500 + (dx_idx as i32) * 160, 7500 + dy),
                        }),
                    ));
                }
                // Wait ~3s between tiers so the prior tier admits and releases shared cubemap blobs.
                for _ in 0..90 {
                    gemdota_testkit::Client::step(&mut radiant, &mut dire);
                }
            }
        }
        let bytes = std::fs::read(&path).expect("read frog-tiers replay");
        let summary = inspect_replay(&path).expect("inspect frog-tiers replay");
        let dota_dir = gemdota_testkit::resolve_dota_dir();
        let mut options = options_from_replay(dota_dir, &summary);
        options.tier = native.asset_tier();
        options.skip_mips = 0;
        options.include_all_units = false;
        let pack_dir = super::pack_cache::ensure_dual_pack(&options);
        (bytes, pack_dir)
    });
    (bytes.as_slice(), pack_dir)
}

#[test]
fn sequential_frog_tiers_shared_cubemap_after_blob_release_render_cleanly() {
    use dotaoss_proto::UnitTemplateId;
    use gemdota_assets::{JobOutcome, Loader};
    use gemdota_engine::api::Perspective;
    use std::collections::BTreeMap;

    let native = super::deterministic_capture::native_harness();
    let (drp_bytes, pack_dir) = sequential_frog_tiers_replay_and_pack(native);
    let cache = Cache::new(pack_dir);
    let pack = Arc::new(cache.open_current().expect("open frog-tiers pack"));

    let _gpu = super::gpu_permit();
    // Fresh RenderDevice so sequential frog-tier cubemaps after blob release exercise real uploads.
    let mut presenter = Presenter::new(
        Match::recording(drp_bytes.to_vec(), at(0), Perspective::Spectator)
            .expect("open frog-tiers replay"),
        at(0),
        VIEWPORT,
    );
    presenter
        .attach_gpu(
            native.device().clone(),
            native.queue().clone(),
            FORMAT,
            VIEWPORT,
            Batching::Indirect,
        )
        .expect("attach GPU");
    let epoch = presenter
        .mount_pack(at(0), Arc::clone(&pack))
        .expect("mount pack");
    let mut loader = Loader::new(pack.graph(), epoch, pack.bucket_count(), 4);
    let target = create_target(native.device());
    let view = target.create_view(&wgpu::TextureViewDescriptor::default());

    let mut t_ns = 1_000_000_u64;
    let pump = |presenter: &mut Presenter, loader: &mut Loader, t_ns: &mut u64, dt_ns: u64| {
        let mut jobs = Vec::new();
        for bid in presenter.take_evicted_buckets() {
            loader.mark_evicted(bid.index());
        }
        let _ = presenter.take_released_blob_buckets();
        let (blocking, prefetch) = presenter.desired_shard_requests_prioritized();
        loader.sync_wants(*t_ns, &blocking, &prefetch);
        loader.poll_jobs(&mut jobs);
        for job in jobs {
            let comp = cache.load(&pack, job.request).expect("load bucket");
            let _ = loader.complete(job.id, *t_ns, JobOutcome::Ready);
            presenter.on_pack_ready(at(*t_ns), comp).expect("publish");
        }
        presenter.hydrate_pack(at(*t_ns));
        let _ = presenter.present(at(*t_ns), &view).expect("present");
        *t_ns += dt_ns;
        presenter.mount_stats().census.resident_bytes
    };

    let mut peak_bytes = 0_u64;
    let mut steady_bytes = 0_u64;
    for _ in 0..96 {
        peak_bytes = peak_bytes.max(pump(&mut presenter, &mut loader, &mut t_ns, 16_000_000));
        if presenter.is_screen_ready() && presenter.phase() == Phase::Playing {
            break;
        }
    }
    for _ in 0..64 {
        let b = pump(&mut presenter, &mut loader, &mut t_ns, 16_000_000);
        peak_bytes = peak_bytes.max(b);
        steady_bytes = b;
    }
    let (repacks_before_frogs, repacked_bytes_before_frogs) = presenter
        .client()
        .session()
        .app()
        .assets()
        .map_or((0, 0), |a| (a.repack_count(), a.repacked_bytes()));

    let mut observed: BTreeMap<String, UnitTemplateId> = BTreeMap::new();
    for _ in 0..140 {
        let _ = pump(&mut presenter, &mut loader, &mut t_ns, 100_000_000);
        let snap = presenter.client().match_snapshot(at(t_ns));
        if let Some(frame) = snap.frame {
            for unit in frame.units() {
                let Some(tpl) = unit.observation().template else {
                    continue;
                };
                let Some(key) = tpl.key() else {
                    continue;
                };
                if key.contains("frog") {
                    observed.insert(key.to_owned(), tpl);
                }
            }
        }
    }
    for _ in 0..16 {
        let _ = pump(&mut presenter, &mut loader, &mut t_ns, 16_000_000);
    }

    let rigs: BTreeMap<UnitTemplateId, (gemdota_assets::Link<gemdota_assets::Model>, u16)> =
        presenter
            .client()
            .cast()
            .ordered_rigs()
            .map(|(tpl, rig)| (tpl, (rig.model, rig.skin)))
            .collect();
    let mut missing_rigs = Vec::new();
    let mut missing_gpu = Vec::new();
    for (key, tpl) in &observed {
        match rigs.get(tpl) {
            Some(&(model, skin)) => {
                if !presenter.has_gpu_actor_model(model, skin) {
                    missing_gpu.push(key.clone());
                }
            }
            None => missing_rigs.push(key.clone()),
        }
    }

    let (repacks_after_frogs, repacked_bytes_after_frogs) = presenter
        .client()
        .session()
        .app()
        .assets()
        .map_or((0, 0), |a| (a.repack_count(), a.repacked_bytes()));
    let frog_repacks = repacks_after_frogs.saturating_sub(repacks_before_frogs);
    let frog_repacked_bytes =
        repacked_bytes_after_frogs.saturating_sub(repacked_bytes_before_frogs);

    let stats = presenter.mount_stats();
    let dropped_cpu_ram = peak_bytes > 0 && steady_bytes * 2 < peak_bytes;
    let frog_repacks_amortized = frog_repacks <= 6 && frog_repacked_bytes <= 32 << 20;
    expect(
        (
            dropped_cpu_ram,
            frog_repacks_amortized,
            observed.len() >= 6,
            missing_rigs,
            missing_gpu,
            stats.errors.rig,
            presenter.residency_failures(),
        ),
        Expected::contract(
            "After >= 64 steady frames with >50% CPU RAM drop, sequentially spawned froglet/grown/ancient frog neutral tiers sharing cubemaps all reuse GPU cubemaps and build GPU actor models with amortized repacking (<= 6 repacks, <= 32 MiB copied), 0 rig errors, and 0 residency failures",
            (
                true,
                true,
                true,
                Vec::<String>::new(),
                Vec::<String>::new(),
                0_u32,
                0_u64,
            ),
        ),
    );
}

/// Every loading frame costs a whole display refresh, so short frames must take on more shaders.
/// A slow shader compiler must still not freeze the loading screen.
#[test]
fn boot_compiles_more_shaders_per_frame_while_frames_are_short_and_fewer_after_a_long_one() {
    let _gpu = super::gpu_permit();
    let native = super::deterministic_capture::native_harness();
    let cache = Cache::new(super::deterministic_capture::playable_showcase_pack_dir(
        native,
    ));
    let pack = Arc::new(cache.open_current().expect("open playable pack"));
    let target = create_target(native.device());
    let view = target.create_view(&wgpu::TextureViewDescriptor::default());

    // `frame_millis` tells how long the frame before the given one took.
    let shaders_per_frame = |frame_millis: fn(usize) -> u64| {
        let mut presenter = Presenter::new(Match::network(), at(0), VIEWPORT);
        presenter.set_incremental_shader_precompile(true);
        presenter
            .attach_gpu(
                native.device().clone(),
                native.queue().clone(),
                FORMAT,
                VIEWPORT,
                Batching::Indirect,
            )
            .expect("attach fresh RenderDevice");
        presenter
            .mount_pack(at(0), Arc::clone(&pack))
            .expect("mount playable pack");
        pump_client_needed(presenter.client_mut(), &cache, &pack, at(1_000_000));
        let mut now = 1_000_000;
        let mut compiled = 0;
        let mut shaders_per_frame = Vec::new();
        while !presenter.shaders_ready() && shaders_per_frame.len() < 64 {
            now += frame_millis(shaders_per_frame.len() + 1) * 1_000_000;
            let _ = presenter
                .present(at(now), &view)
                .expect("boot loading frame");
            let progress = presenter.shader_warm_progress().expect("GPU attached");
            shaders_per_frame.push(progress.compiled - compiled);
            compiled = progress.compiled;
        }
        shaders_per_frame
    };

    expect(
        (
            shaders_per_frame(|_| 16),
            shaders_per_frame(|frame| if frame == 4 { 120 } else { 16 }),
            shaders_per_frame(|_| 120),
        ),
        Expected::contract(
            "slices double at 16 ms per frame, halve after one 120 ms frame, and stay at four when every frame takes 120 ms",
            (
                vec![2, 4, 8, 16, 28],
                vec![2, 4, 8, 4, 8, 16, 16],
                vec![2, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4],
            ),
        ),
    );
}

#[test]
fn boot_shader_precompile_blocks_menu_shows_progress_and_eliminates_match_compile_stalls() {
    let _gpu = super::gpu_permit();
    let native = super::deterministic_capture::native_harness();
    let pack_dir = super::deterministic_capture::playable_showcase_pack_dir(native);
    let cache = Cache::new(pack_dir);
    let pack = Arc::new(cache.open_current().expect("open playable pack"));

    let mut presenter = Presenter::new(Match::network(), at(0), VIEWPORT);
    presenter.set_incremental_shader_precompile(true);
    presenter
        .attach_gpu(
            native.device().clone(),
            native.queue().clone(),
            FORMAT,
            VIEWPORT,
            Batching::Indirect,
        )
        .expect("attach fresh Vulkan RenderDevice");
    presenter
        .mount_pack(at(0), Arc::clone(&pack))
        .expect("mount playable pack");
    pump_client_needed(presenter.client_mut(), &cache, &pack, at(1_000_000));

    let total = gemdota_present::api::RenderDevice::precompile_total();
    let initial_progress = presenter.shader_warm_progress().expect("gpu attached");
    let initial_ready = presenter.is_screen_ready();
    let initial_readiness = presenter.screen_ready();

    let target = create_target(native.device());
    let view = target.create_view(&wgpu::TextureViewDescriptor::default());

    // Frame 1: compiles Overlay + Composite (2 steps) and renders the visible #BootLoadingOverlay
    // progress card without stalling or entering Main Menu.
    let mut t_ns = 16_000_000_u64;
    let first_present = presenter.present(at(t_ns), &view).expect("boot frame 1");
    let after_frame_1 = presenter.shader_warm_progress().expect("frame 1 progress");
    let (overlay_vis_1, bar_vis_1, label_1) = {
        let ui = presenter.active_ui().expect("dashboard UI");
        let ov = ui
            .resolve(ui.root(), "BootLoadingOverlay")
            .expect("overlay");
        let bar = ui.resolve(ui.root(), "BootShaderProgressBar").expect("bar");
        let lbl = ui
            .resolve(ui.root(), "BootShaderProgressLabel")
            .expect("label");
        (
            ui.panel(ov).expect("ov").geometry.visible,
            ui.panel(bar).expect("bar").geometry.visible,
            ui.panel(lbl).expect("lbl").text.clone().unwrap_or_default(),
        )
    };

    // Interactive Dashboard clicks and keys MUST be blocked while shaders are compiling:
    // clicking TopBarHeroes (or pressing Escape/Settings) must not navigate or open Settings.
    let topbar_heroes_px = {
        let ui = presenter
            .client()
            .dashboard_ui()
            .expect("dashboard UI mounted");
        let id = ui.resolve(ui.root(), "TopBarHeroes").expect("TopBarHeroes");
        let phys = ui
            .viewport()
            .physical(ui.panel(id).expect("p").geometry.bounds());
        [
            ((phys[0].raw() + phys[2].raw() / 2) / 64).max(0) as u32,
            ((phys[1].raw() + phys[3].raw() / 2) / 64).max(0) as u32,
        ]
    };
    for gesture in [Gesture::Move, Gesture::Down, Gesture::Up] {
        t_ns += 1_000_000;
        let _ = presenter
            .on_event(
                at(t_ns),
                HostEvent::Pointer {
                    source: Pointer::Mouse,
                    gesture,
                    pixel: topbar_heroes_px,
                    shift: false,
                },
            )
            .expect("blocked click during shader compile");
    }
    let blocked_view_unchanged =
        presenter.client().dashboard_view() == gemdota_present::DashboardView::Home;
    let blocked_settings_closed = !presenter.settings_open();

    let mut mid_label = String::new();
    let mut progress_steps = vec![after_frame_1.compiled];
    let mut frames = 1u32;
    while !presenter.shaders_ready() && frames < 64 {
        t_ns += 16_000_000;
        let _ = presenter
            .present(at(t_ns), &view)
            .expect("incremental boot shader frame");
        frames += 1;
        let p = presenter.shader_warm_progress().expect("progress");
        progress_steps.push(p.compiled);
        if mid_label.is_empty() && p.compiled > after_frame_1.compiled && p.compiled < p.total {
            let ui = presenter.active_ui().expect("dashboard UI");
            let lbl = ui
                .resolve(ui.root(), "BootShaderProgressLabel")
                .expect("label");
            mid_label = ui.panel(lbl).expect("lbl").text.clone().unwrap_or_default();
        }
    }

    let final_progress = presenter.shader_warm_progress().expect("final progress");
    let ready_after_compile = presenter.is_screen_ready();
    let overlay_hidden_after_compile = {
        let ui = presenter.active_ui().expect("dashboard UI");
        ui.resolve(ui.root(), "BootLoadingOverlay")
            .ok()
            .and_then(|ov| ui.panel(ov).ok())
            .is_none_or(|p| !p.geometry.visible)
    };
    let screen_dropped_after_compile = presenter.client().boot_loading_ui().is_none();
    let strictly_monotonic = progress_steps.windows(2).all(|w| w[1] > w[0]);

    // Main Menu MUST now be interactive: clicking TopBarHeroes navigates to Heroes grid.
    for gesture in [Gesture::Move, Gesture::Down, Gesture::Up] {
        t_ns += 1_000_000;
        let _ = presenter
            .on_event(
                at(t_ns),
                HostEvent::Pointer {
                    source: Pointer::Mouse,
                    gesture,
                    pixel: topbar_heroes_px,
                    shift: false,
                },
            )
            .expect("unlocked TopBarHeroes click");
    }
    let unlocked_navigated_heroes =
        presenter.client().dashboard_view() == gemdota_present::DashboardView::Heroes;

    // Now launch Hero Demo -> commit -> steady frames -> open Shop: MUST incur ZERO additional
    // shader pipeline compiles because 100% of render & compute pipelines compiled during boot!
    let compiles_after_boot = presenter.pipeline_compiles();
    t_ns += 16_000_000;
    presenter
        .launch_demo(at(t_ns), HeroId::SHADOW_FIEND)
        .expect("launch Hero Demo after boot precompile");
    for _ in 0..96 {
        t_ns += 16_000_000;
        pump_client_needed(presenter.client_mut(), &cache, &pack, at(t_ns));
        let _ = presenter.present(at(t_ns), &view).expect("step demo");
        if presenter.phase() == Phase::Playing && presenter.last_world_upload_stats().is_some() {
            break;
        }
    }
    for _ in 0..4 {
        t_ns += 16_000_000;
        let _ = presenter.present(at(t_ns), &view).expect("steady demo");
    }
    t_ns += 16_000_000;
    let shop_opened = presenter.toggle_shop(at(t_ns)).expect("open shop");
    t_ns += 16_000_000;
    let _ = presenter.present(at(t_ns), &view).expect("present shop");
    let demo_additional_compiles = presenter
        .pipeline_compiles()
        .saturating_sub(compiles_after_boot);

    // Return to Dashboard and launch full `dota` map All Pick practice: MUST ALSO incur ZERO
    // additional shader pipeline compiles (covers water, terrain, reflections, and all blends).
    t_ns += 16_000_000;
    presenter.client_mut().leave_to_dashboard(at(t_ns));
    let _ = presenter.present(at(t_ns), &view).expect("return to menu");
    let compiles_before_all_pick = presenter.pipeline_compiles();
    t_ns += 16_000_000;
    presenter
        .launch_all_pick_5v5(
            at(t_ns),
            [
                HeroId::SHADOW_FIEND,
                HeroId::LINA,
                HeroId::SHADOW_FIEND,
                HeroId::LINA,
                HeroId::SHADOW_FIEND,
                HeroId::LINA,
                HeroId::SHADOW_FIEND,
                HeroId::LINA,
                HeroId::SHADOW_FIEND,
                HeroId::LINA,
            ],
        )
        .expect("launch All Pick practice on full dota map");
    for _ in 0..96 {
        t_ns += 16_000_000;
        pump_client_needed(presenter.client_mut(), &cache, &pack, at(t_ns));
        let _ = presenter.present(at(t_ns), &view).expect("step all pick");
        if presenter.phase() == Phase::Playing && presenter.last_world_upload_stats().is_some() {
            break;
        }
    }
    for _ in 0..4 {
        t_ns += 16_000_000;
        let _ = presenter.present(at(t_ns), &view).expect("steady all pick");
    }
    let all_pick_phase = presenter.phase();
    let all_pick_additional_compiles = presenter
        .pipeline_compiles()
        .saturating_sub(compiles_before_all_pick);
    let post_boot_keys = presenter.post_boot_compile_keys().to_vec();

    // A replacement GPU compiles everything again, so the dropped screen must come back.
    presenter
        .attach_gpu(
            native.device().clone(),
            native.queue().clone(),
            FORMAT,
            VIEWPORT,
            Batching::Indirect,
        )
        .expect("attach a replacement RenderDevice");
    t_ns += 16_000_000;
    let _ = presenter
        .present(at(t_ns), &view)
        .expect("first frame on the replacement GPU");
    let screen_returns_for_new_gpu =
        !presenter.shaders_ready() && presenter.client().boot_loading_ui().is_some();

    // Replay deep link on a fresh GPU MUST ALSO show in-canvas #BootLoadingOverlay while
    // compiling shaders and then transition cleanly to Playing with 0 post-boot compiles.
    let replay_rec = gemdota_testkit::capture::cases::playable_combat_replay();
    let mut replay_boot = Presenter::new(
        Match::recording(replay_rec.bytes.clone(), at(0), Perspective::Spectator)
            .expect("open playable replay"),
        at(0),
        VIEWPORT,
    );
    replay_boot.set_incremental_shader_precompile(true);
    replay_boot
        .attach_gpu(
            native.device().clone(),
            native.queue().clone(),
            FORMAT,
            VIEWPORT,
            Batching::Indirect,
        )
        .expect("attach fresh GPU for replay deep link");
    replay_boot
        .mount_pack(at(0), Arc::clone(&pack))
        .expect("mount pack for replay deep link");
    pump_client_needed(replay_boot.client_mut(), &cache, &pack, at(1_000_000));
    let mut rt_ns = 16_000_000_u64;
    let mut replay_saw_overlay = false;
    let mut replay_compiles_at_ready = None;
    for _ in 0..64 {
        let _ = replay_boot
            .present(at(rt_ns), &view)
            .expect("present replay boot");
        if !replay_boot.shaders_ready() {
            if replay_boot
                .active_ui()
                .and_then(|ui| {
                    let ov = ui.resolve(ui.root(), "BootLoadingOverlay").ok()?;
                    Some(ui.panel(ov).ok()?.geometry.visible)
                })
                .unwrap_or(false)
            {
                replay_saw_overlay = true;
            }
        } else {
            replay_compiles_at_ready.get_or_insert_with(|| replay_boot.pipeline_compiles());
            if replay_boot.phase() == Phase::Playing
                && replay_boot.last_world_upload_stats().is_some()
            {
                break;
            }
        }
        rt_ns += 16_000_000;
    }
    let replay_post_boot_compiles = replay_compiles_at_ready.map_or(u64::MAX, |c| {
        replay_boot.pipeline_compiles().saturating_sub(c)
    });

    // Direct match launch queued while shaders are still compiling (e.g. `?mode=demo`):
    // even with 100% of Demo shards resident, match commit MUST stay blocked until shaders == 100%.
    let mut direct_demo = Presenter::new(Match::network(), at(0), VIEWPORT);
    direct_demo.set_incremental_shader_precompile(true);
    direct_demo
        .attach_gpu(
            native.device().clone(),
            native.queue().clone(),
            FORMAT,
            VIEWPORT,
            Batching::Indirect,
        )
        .expect("attach fresh GPU for direct demo launch");
    direct_demo
        .mount_pack(at(0), Arc::clone(&pack))
        .expect("mount pack for direct demo");
    pump_client_needed(direct_demo.client_mut(), &cache, &pack, at(1_000_000));
    direct_demo
        .launch_demo(at(2_000_000), HeroId::SHADOW_FIEND)
        .expect("queue launch_demo during boot");
    pump_client_needed(direct_demo.client_mut(), &cache, &pack, at(3_000_000));
    let mut dt_ns = 16_000_000_u64;
    let mut saw_blocked_match_with_overlay = false;
    let mut committed_before_shaders_ready = false;
    for _ in 0..64 {
        let _ = direct_demo
            .present(at(dt_ns), &view)
            .expect("present direct demo boot");
        if !direct_demo.shaders_ready() {
            if direct_demo.phase() == Phase::Playing {
                committed_before_shaders_ready = true;
            }
            if direct_demo.phase() == Phase::Offline
                && direct_demo
                    .active_ui()
                    .and_then(|ui| {
                        let ov = ui.resolve(ui.root(), "BootLoadingOverlay").ok()?;
                        Some(ui.panel(ov).ok()?.geometry.visible)
                    })
                    .unwrap_or(false)
            {
                saw_blocked_match_with_overlay = true;
            }
        } else if direct_demo.phase() == Phase::Playing
            && direct_demo.last_world_upload_stats().is_some()
        {
            break;
        }
        dt_ns += 16_000_000;
    }

    expect(
        (
            total >= 35,
            initial_progress.compiled == 0 && initial_progress.total == total,
            initial_ready,
            initial_readiness == ScreenReadiness::Loading { ready: 0, total },
            first_present.is_some(),
            after_frame_1.compiled == 2 && after_frame_1.total == total,
            overlay_vis_1 && bar_vis_1,
            label_1 == format!("Compiling shaders (2 / {total})"),
            mid_label.starts_with("Compiling shaders (")
                && mid_label.ends_with(&format!(" / {total})")),
            strictly_monotonic && frames >= 5,
            blocked_view_unchanged && blocked_settings_closed,
        ),
        Expected::contract(
            "fresh RenderDevice starts at 0/total, blocks Main Menu input, steps shader precompilation incrementally across frames with live #BootLoadingOverlay progress label",
            (
                true, true, false, true, true, true, true, true, true, true, true,
            ),
        ),
    );
    expect(
        (
            final_progress.compiled == total && final_progress.total == total,
            ready_after_compile,
            overlay_hidden_after_compile && screen_dropped_after_compile,
            unlocked_navigated_heroes,
            shop_opened,
            demo_additional_compiles,
            all_pick_phase,
            all_pick_additional_compiles,
            post_boot_keys,
            screen_returns_for_new_gpu,
        ),
        Expected::contract(
            "once 100% shaders compile, #BootLoadingOverlay is dropped, Main Menu unlocks, and Demo + All Pick incur 0 post-boot pipeline compiles; a new GPU brings it back",
            (
                true,
                true,
                true,
                true,
                true,
                0_u64,
                Phase::Playing,
                0_u64,
                Vec::<String>::new(),
                true,
            ),
        ),
    );
    expect(
        (
            replay_saw_overlay,
            replay_post_boot_compiles,
            saw_blocked_match_with_overlay,
            committed_before_shaders_ready,
            direct_demo.phase(),
            direct_demo.shaders_ready(),
        ),
        Expected::contract(
            "Replay deep links show in-canvas #BootLoadingOverlay while compiling with 0 post-boot compiles, and direct match launch stays blocked until 100% shaders compile",
            (true, 0_u64, true, false, Phase::Playing, true),
        ),
    );
}
