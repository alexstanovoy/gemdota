//! Full 128-hero E2E runtime hydrate/pose/pick/portrait sweep and real 10-hero 5v5
//! teamfight GPU residency & WebGPU core-limit budget stress verification.
use dotaoss_proto::{AbilityId, HeroId, SlotId, UnitKind, UnitTemplateId};
use gemdota_anim::{
    Age, AnimIntent, Animator, DrawKey as AnimDrawKey, GameTime as AnimGameTime,
    InstanceId as AnimInstanceId, MatchId as AnimMatchId, OccurrenceId as AnimOccurrenceId,
    Perspective as AnimPerspective, Phase as AnimPhase, PoseSampler, Rate as AnimRate, Selection,
    SequenceGraph, Slot as AnimSlot, Timing as AnimTiming, gpu as anim_gpu,
};
use gemdota_assets::AssetState;
use gemdota_cooker::{CookOptions, HeroSelection, MapChoice};
use gemdota_draw::{Bone, PORTABLE_MAX_BUFFER_BYTES};
use gemdota_engine::api::{
    Clock, Control, Duration, Input, InstanceKey, Perspective, PickMesh, Tick,
};
use gemdota_feed::Match;
use gemdota_present::Presenter;
use gemdota_render::Batching;
use gemdota_testkit::{
    Expected, Manual, all_hero_kits, capture::cases, expect, hero_card, resolve_dota_dir,
};
use std::collections::BTreeSet;

const WEBGPU_MAX_STORAGE_BINDING_BYTES: u64 = 128 << 20;

/// Exact 15 stock hovering heroes that intentionally omit `PortraitBackgroundModel` in
/// `scripts/npc/portraits_full_body_loadout.txt` (build 7029).
const EXPECTED_HOVERING_HEROES: &[&str] = &[
    "npc_dota_hero_bane",
    "npc_dota_hero_batrider",
    "npc_dota_hero_grimstroke",
    "npc_dota_hero_gyrocopter",
    "npc_dota_hero_jakiro",
    "npc_dota_hero_lich",
    "npc_dota_hero_lina",
    "npc_dota_hero_obsidian_destroyer",
    "npc_dota_hero_oracle",
    "npc_dota_hero_phoenix",
    "npc_dota_hero_razor",
    "npc_dota_hero_skywrath_mage",
    "npc_dota_hero_viper",
    "npc_dota_hero_visage",
    "npc_dota_hero_winter_wyvern",
];

/// Exact 5 heroes with no `ACT_DOTA_LOADOUT` activity in their base VMDL (build 7029),
/// falling back via `pick_portrait_activity` to cooked `DefaultActivity` (`ACT_DOTA_CAPTURE`).
const EXPECTED_NO_LOADOUT_ACTIVITY_HEROES: &[&str] = &[
    "npc_dota_hero_lone_druid",
    "npc_dota_hero_magnataur",
    "npc_dota_hero_morphling",
    "npc_dota_hero_pugna",
    "npc_dota_hero_spectre",
];

/// Exact 7 heroes whose `ACT_DOTA_LOADOUT` variants are all modifier-gated in base VMDL (build 7029),
/// causing `pick_portrait_activity` pass 1 to fall back to unconditional `ACT_DOTA_CAPTURE`.
const EXPECTED_GATED_ONLY_LOADOUT_HEROES: &[&str] = &[
    "npc_dota_hero_bounty_hunter",
    "npc_dota_hero_hoodwink",
    "npc_dota_hero_kez",
    "npc_dota_hero_necrolyte",
    "npc_dota_hero_razor",
    "npc_dota_hero_shadow_demon",
    "npc_dota_hero_witch_doctor",
];

#[derive(Debug, PartialEq, Eq)]
struct RosterSweepSummary {
    total_heroes: usize,
    posed_portrait_heroes: usize,
    pickable_heroes: usize,
    showcase_loadout_heroes: usize,
    distinct_base_pedestals: usize,
    hovering_heroes: Vec<String>,
    no_loadout_activity_heroes: Vec<String>,
    gated_only_loadout_heroes: Vec<String>,
    mount_errors: u32,
    rig_errors: u32,
    has_menu: bool,
    particle_defs_ok: bool,
    sound_bank_ok: bool,
    failures: Vec<String>,
}

fn click_dashboard_panel(
    presenter: &mut Presenter,
    view: &wgpu::TextureView,
    at: &mut gemdota_engine::api::Instant,
    path: &[&str],
) {
    let ui = presenter.client().active_ui().expect("active dashboard UI");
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
    presenter
        .client_mut()
        .on_pointer(
            *at,
            gemdota_ui::Pointer::Mouse,
            gemdota_engine::api::Gesture::Down,
            px,
            false,
        )
        .expect("pointer down");
    presenter
        .client_mut()
        .on_pointer(
            *at,
            gemdota_ui::Pointer::Mouse,
            gemdota_engine::api::Gesture::Up,
            px,
            false,
        )
        .expect("pointer up");
    presenter.present(*at, view).expect("present at click");
    *at = at
        .after(Duration::from_nanos(300_000_000))
        .expect("advance");
    presenter.present(*at, view).expect("present after click");
}

/// Render a hero's real `DOTAHeroPageNewV2` showcase at 1920x1080 through the Vulkan `Presenter`
/// product path and return `(projected_floor_norm, rendered_bottom_norm, body_height_px, prev, next)`
/// measured directly from the rendered `#FocusedHeroSetPreview` framebuffer and live `portrait_view`.
fn measure_showcase_product_framing_1080p(
    native: &gemdota_testkit::capture::native::NativeHarness,
    pack_dir: &std::path::Path,
    hero_id: HeroId,
    loadout: &gemdota_assets::LoadoutPortrait,
) -> (f32, f32, u32, Option<HeroId>, Option<HeroId>) {
    let vp = [1920u32, 1080u32];
    let mut clock = Clock::new(Manual::default());
    let mut at = clock.now().expect("t0");
    let mut presenter = Presenter::new(Match::network(), at, vp);
    native
        .mount_pack_cached(presenter.client_mut(), at, pack_dir)
        .expect("mount pack on Presenter");
    // How a body is framed does not depend on the smoke around it, which hides the ends of some.
    presenter.client_mut().bare_portraits();
    presenter.hydrate_pack(at);
    presenter
        .attach_render_device(
            native.render_device(),
            wgpu::TextureFormat::Rgba8UnormSrgb,
            vp,
            Batching::Indirect,
        )
        .expect("attach Vulkan GPU");
    let target = native.device().create_texture(&wgpu::TextureDescriptor {
        label: Some("showcase-framing-1080p"),
        size: wgpu::Extent3d {
            width: vp[0],
            height: vp[1],
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8UnormSrgb,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let view = target.create_view(&wgpu::TextureViewDescriptor::default());
    presenter.present(at, &view).expect("initial menu frame");
    click_dashboard_panel(&mut presenter, &view, &mut at, &["TopBarHeroes"]);
    let card_id = hero_card(hero_id);
    click_dashboard_panel(&mut presenter, &view, &mut at, &["HeroGrid", &card_id]);
    // A hero comes onto its page as on spawning. Wait until it stands there.
    for _ in 0..60 {
        at = at
            .after(Duration::from_nanos(100_000_000))
            .expect("settle showcase");
        presenter.present(at, &view).expect("showcase frame");
    }
    // A hero that hovers sways. Its pictures over a while tell how low it comes.
    let pictures: Vec<_> = (0..10)
        .map(|_| {
            at = at
                .after(Duration::from_nanos(300_000_000))
                .expect("settle showcase");
            presenter.present(at, &view).expect("showcase frame");
            pollster::block_on(presenter.snapshot(&target)).expect("readback 1080p showcase")
        })
        .collect();

    // Measure actual `#FocusedHeroSetPreview` bounds from mounted stock Panorama UI and
    // project model origin `(0, 0, 0)` through production `portrait_view`.
    let ui = presenter.client().active_ui().expect("showcase UI");
    let preview_id = ui
        .resolve(ui.root(), "FocusedHeroSetPreview")
        .expect("FocusedHeroSetPreview");
    let phys = ui
        .viewport()
        .physical(ui.panel(preview_id).expect("preview").geometry.bounds());
    let rect = phys.map(|v| v.raw() as f32 / 64.0);
    let aspect = rect[2] / rect[3].max(1.0);
    let (pview, _) = gemdota_client::view::portrait_view(
        &loadout.portrait,
        &gemdota_ui::draw::ScenePanelAttrs::default(),
        gemdota_draw::Sample::START,
        aspect,
        false,
    );
    let origin_clip_y = pview.view_projection[3][1];
    let origin_clip_w = pview.view_projection[3][3];
    let floor_y_px = rect[1] + (1.0 - origin_clip_y / origin_clip_w) * 0.5 * rect[3];
    let floor_y_norm = floor_y_px / vp[1] as f32;

    // Scan rendered hero silhouette below `TopBarSecondaryContainer` in the center showcase band
    // (`x in 680..1320`) using horizontal edge contrast `|rgb(x) - rgb(x+4)| >= 10` so smooth
    // dashboard radial gradients never false-trigger while real rendered 3D geometry hits sharply.
    let nav_id = ui
        .resolve(ui.root(), "TopBarSecondaryContainer")
        .expect("TopBarSecondaryContainer");
    let nav_phys = ui
        .viewport()
        .physical(ui.panel(nav_id).expect("nav").geometry.bounds());
    let scan_y0 = (((nav_phys[1].raw() + nav_phys[3].raw()) / 64).max(0) as u32) + 8;
    let scan_y1 = ((floor_y_px.round() as u32) + 24).min(vp[1]);
    let rows_of = |color: &[u8]| {
        let mut top_y: Option<u32> = None;
        let mut bottom_y: u32 = 0;
        for y in scan_y0..scan_y1 {
            let mut edge_hits = 0u32;
            for x in 680..1320 {
                let o0 = ((y * vp[0] + x) * 4) as usize;
                let o1 = ((y * vp[0] + x + 4) * 4) as usize;
                let diff = color[o0]
                    .abs_diff(color[o1])
                    .max(color[o0 + 1].abs_diff(color[o1 + 1]))
                    .max(color[o0 + 2].abs_diff(color[o1 + 2]));
                if diff >= 10 {
                    edge_hits += 1;
                }
            }
            if edge_hits >= 8 {
                if top_y.is_none() {
                    top_y = Some(y);
                }
                bottom_y = y;
            }
        }
        (bottom_y, top_y)
    };
    // The first of the pictures that show it lowest.
    let rows = pictures.iter().rev().map(|picture| rows_of(&picture.color));
    let (bottom_y, top_y) = rows.max_by_key(|&(bottom, _)| bottom).expect("a picture");
    let body_height_px = top_y.map(|ty| bottom_y.saturating_sub(ty)).unwrap_or(0);
    let rendered_bottom_norm = if bottom_y > 0 {
        bottom_y as f32 / vp[1] as f32
    } else {
        floor_y_norm
    };

    // Also probe stock global alphabetical Prev/Next right on this live showcase.
    click_dashboard_panel(
        &mut presenter,
        &view,
        &mut at,
        &["HeroesSecondaryNav", "PreviousHero"],
    );
    let prev_hero = presenter.client().selected_dashboard_hero_id();
    click_dashboard_panel(
        &mut presenter,
        &view,
        &mut at,
        &["HeroesSecondaryNav", "NextHero"],
    );
    click_dashboard_panel(
        &mut presenter,
        &view,
        &mut at,
        &["HeroesSecondaryNav", "NextHero"],
    );
    let next_hero = presenter.client().selected_dashboard_hero_id();

    (
        floor_y_norm,
        rendered_bottom_norm,
        body_height_px,
        prev_hero,
        next_hero,
    )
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
    let mut client = gemdota_client::Client::new(Match::network(), base, [1280, 720]);
    native
        .mount_pack_cached(&mut client, base, &pack_dir)
        .expect("mount 128-hero pack into Client");
    client.hydrate_pack(base);
    let mount_stats = client.mount_stats();
    let app = client.session().app();
    let pack = app.pack().expect("mounted 128-hero pack");
    let assets = app.assets().expect("mounted 128-hero assets");
    let desc = app
        .boot_descriptor()
        .expect("mounted 128-hero boot descriptor");
    let default_portrait_activity = desc
        .default_portrait
        .as_ref()
        .map_or("", |p| p.activity.as_str());

    #[derive(Default)]
    struct HeroSweep {
        failures: Vec<String>,
        posed_portrait: bool,
        pickable: bool,
        showcase_loadout: bool,
        pedestal: Option<gemdota_assets::Id>,
        hovering: bool,
        no_loadout_activity: bool,
        gated_only_loadout: bool,
        axe_loadout: Option<gemdota_assets::LoadoutPortrait>,
        sf_loadout: Option<gemdota_assets::LoadoutPortrait>,
        lina_loadout: Option<gemdota_assets::LoadoutPortrait>,
    }

    #[derive(Default)]
    struct SweepTotals {
        failures: Vec<String>,
        posed_portrait_heroes: usize,
        pickable_heroes: usize,
        showcase_loadout_heroes: usize,
        distinct_pedestals: BTreeSet<gemdota_assets::Id>,
        hovering_heroes: Vec<String>,
        no_loadout_activity_heroes: Vec<String>,
        gated_only_loadout_heroes: Vec<String>,
        axe_loadout: Option<gemdota_assets::LoadoutPortrait>,
        sf_loadout: Option<gemdota_assets::LoadoutPortrait>,
        lina_loadout: Option<gemdota_assets::LoadoutPortrait>,
    }

    impl SweepTotals {
        fn merge(&mut self, key: &str, hero: HeroSweep) {
            self.failures.extend(hero.failures);
            self.posed_portrait_heroes += usize::from(hero.posed_portrait);
            self.pickable_heroes += usize::from(hero.pickable);
            self.showcase_loadout_heroes += usize::from(hero.showcase_loadout);
            if let Some(ped) = hero.pedestal {
                self.distinct_pedestals.insert(ped);
            }
            if hero.hovering {
                self.hovering_heroes.push(key.to_owned());
            }
            if hero.no_loadout_activity {
                self.no_loadout_activity_heroes.push(key.to_owned());
            }
            if hero.gated_only_loadout {
                self.gated_only_loadout_heroes.push(key.to_owned());
            }
            if hero.axe_loadout.is_some() {
                self.axe_loadout = hero.axe_loadout;
            }
            if hero.sf_loadout.is_some() {
                self.sf_loadout = hero.sf_loadout;
            }
            if hero.lina_loadout.is_some() {
                self.lina_loadout = hero.lina_loadout;
            }
        }
    }

    let kits = all_hero_kits();
    let per_hero = gemdota_testkit::par_map(&kits, 12, |_, hero_def| {
        let mut out = HeroSweep::default();
        let key = hero_def.key;
        let Ok(idx) = desc
            .appearances
            .binary_search_by(|b| b.name.as_str().cmp(key))
        else {
            out.failures
                .push(format!("{key}: missing appearance binding in descriptor"));
            return out;
        };
        let Some(app_key) = pack.key(desc.appearances[idx].appearance) else {
            out.failures
                .push(format!("{key}: appearance link missing from pack"));
            return out;
        };
        let AssetState::Ready(appearance) = assets.get(app_key) else {
            out.failures
                .push(format!("{key}: appearance not ready in Assets"));
            return out;
        };
        let Some(portrait) = &appearance.portrait else {
            out.failures
                .push(format!("{key}: missing cooked Portrait framing"));
            return out;
        };
        let Some(model_key) = pack.key(appearance.base.model) else {
            out.failures.push(format!("{key}: base model link missing"));
            return out;
        };
        let AssetState::Ready(model) = assets.get(model_key) else {
            out.failures.push(format!("{key}: base model not ready"));
            return out;
        };
        let Some(src_key) = model.source.and_then(|s| pack.key(s)) else {
            out.failures
                .push(format!("{key}: base source model link missing"));
            return out;
        };
        let AssetState::Ready(src) = assets.get(src_key) else {
            out.failures
                .push(format!("{key}: base source model not ready"));
            return out;
        };
        let Ok(res) = heatel::Resource::parse(&src.bytes) else {
            out.failures
                .push(format!("{key}: SourceModel resource parse failed"));
            return out;
        };
        let Ok(graph) = SequenceGraph::read(&res) else {
            out.failures
                .push(format!("{key}: SequenceGraph::read failed"));
            return out;
        };
        if graph.bind_pose().len() != model.bones.len() {
            out.failures.push(format!(
                "{key}: bind_pose len {} != model bones {}",
                graph.bind_pose().len(),
                model.bones.len()
            ));
            return out;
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
            out.pickable = true;
        } else {
            out.failures
                .push(format!("{key}: PickMesh::from_model failed"));
        }

        let Some(portrait_seq) =
            gemdota_client::pick_portrait_activity(&graph, &portrait.activity, "")
        else {
            out.failures.push(format!(
                "{key}: cooked Portrait activity {:?} did not resolve in SequenceGraph",
                portrait.activity
            ));
            return out;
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
            out.failures
                .push(format!("{key}: animator.start failed: {err:?}"));
            return out;
        }
        if let Some(seg) = animator.current(AnimSlot::Base) {
            if !seg.looping {
                out.failures.push(format!(
                    "{key}: resting portrait segment must loop continuously"
                ));
            } else if seg.duration.0 > 0 {
                let dur = i64::from(seg.duration.0);
                let q1 = seg.sample(AnimGameTime(dur / 4)).map(|s| s.cycle);
                let past_two = seg.sample(AnimGameTime(dur * 2 + dur / 4)).map(|s| s.cycle);
                if q1 != past_two {
                    out.failures.push(format!(
                        "{key}: resting portrait froze past 2x duration ({q1:?} != {past_two:?})"
                    ));
                }
            }
        }
        let posed_bones = animator.state(AnimGameTime(350_000)).and_then(|state| {
            let mut sampler = PoseSampler::new(&graph);
            sampler.sample(state).ok()?;
            let mut solver = anim_gpu::Palette::new(&graph).ok()?;
            let solved = solver.solve(sampler.local()).ok()?;
            Some(solved.to_vec())
        });
        if posed_bones.as_ref().map(Vec::len) == Some(model.bones.len()) {
            out.posed_portrait = true;
        } else {
            out.failures.push(format!(
                "{key}: Animator+Palette solve mismatch (got {:?}, expected {})",
                posed_bones.as_ref().map(Vec::len),
                model.bones.len()
            ));
        }

        // Data-driven full-body showcase sweep via exact production `pick_portrait_activity` and
        // `view::portrait_view` (scripts/npc/portraits_full_body_loadout.txt).
        let loadout = desc
            .hero_art
            .binary_search_by_key(&hero_def.id.0, |entry| entry.hero_id)
            .ok()
            .and_then(|i| desc.hero_art[i].loadout.as_ref());
        let Some(loadout) = loadout else {
            out.failures
                .push(format!("{key}: missing cooked HeroArt::loadout"));
            return out;
        };
        if hero_def.id == HeroId::AXE {
            out.axe_loadout = Some(loadout.clone());
        } else if hero_def.id == HeroId::SHADOW_FIEND {
            out.sf_loadout = Some(loadout.clone());
        } else if hero_def.id == HeroId::LINA {
            out.lina_loadout = Some(loadout.clone());
        }
        if let Some(bg_link) = loadout.background_model {
            out.pedestal = Some(bg_link.id());
            let bg_ready = pack
                .key(bg_link)
                .is_some_and(|k| matches!(assets.get(k), AssetState::Ready(_)));
            if !bg_ready {
                out.failures
                    .push(format!("{key}: cooked loadout background_model not ready"));
            }
        } else {
            out.hovering = true;
        }
        match graph
            .activity(loadout.portrait.activity.as_str())
            .and_then(|act| graph.variants(act))
        {
            None => out.no_loadout_activity = true,
            Some(variants)
                if !variants
                    .iter()
                    .any(|v| v.required.is_empty() && v.weight > 0) =>
            {
                out.gated_only_loadout = true;
            }
            Some(_) => {}
        }
        let Some(loadout_seq) = gemdota_client::pick_portrait_activity(
            &graph,
            &loadout.portrait.activity,
            default_portrait_activity,
        ) else {
            out.failures.push(format!(
                "{key}: production pick_portrait_activity returned None"
            ));
            return out;
        };
        let loadout_pose_ok = {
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
            .filter(|_| la.current(AnimSlot::Base).is_some_and(|seg| seg.looping))
            .and_then(|_| la.state(AnimGameTime(350_000)))
            .and_then(|state| {
                let mut sampler = PoseSampler::new(&graph);
                sampler.sample(state).ok()?;
                let mut solver = anim_gpu::Palette::new(&graph).ok()?;
                Some(solver.solve(sampler.local()).ok()?.len())
            }) == Some(model.bones.len())
        };
        let (pview, _) = gemdota_client::view::portrait_view(
            &loadout.portrait,
            &gemdota_ui::draw::ScenePanelAttrs::default(),
            gemdota_draw::Sample::START,
            16.0 / 9.0,
            false,
        );
        let origin_w = pview.view_projection[3][3];
        let origin_ndc_y = pview.view_projection[3][1] / origin_w;
        let vp_finite = pview
            .view_projection
            .iter()
            .flatten()
            .all(|v| v.is_finite());
        let ndc_floor_min = if loadout.background_model.is_some() {
            -0.98
        } else {
            // Hovering heroes (e.g. Gyrocopter, Bane) float above z=0 so their ground origin
            // can sit just below the bottom frustum edge (~ -1.005).
            -1.10
        };
        if loadout_pose_ok
            && vp_finite
            && origin_w > 1.0
            && (ndc_floor_min..=0.0).contains(&origin_ndc_y)
        {
            out.showcase_loadout = true;
        } else {
            out.failures.push(format!(
                "{key}: loadout pose/camera check failed (pose_ok={loadout_pose_ok}, finite={vp_finite}, w={origin_w:.2}, ndc_y={origin_ndc_y:.3})"
            ));
        }
        out
    });

    let mut totals = SweepTotals::default();
    for (hero_def, sweep) in kits.iter().zip(per_hero) {
        totals.merge(hero_def.key, sweep);
    }
    let SweepTotals {
        mut failures,
        posed_portrait_heroes,
        pickable_heroes,
        showcase_loadout_heroes,
        distinct_pedestals,
        mut hovering_heroes,
        mut no_loadout_activity_heroes,
        mut gated_only_loadout_heroes,
        axe_loadout,
        sf_loadout,
        lina_loadout,
    } = totals;

    hovering_heroes.sort();
    no_loadout_activity_heroes.sort();
    gated_only_loadout_heroes.sort();

    // Real Vulkan `Presenter` product-path framing pins at 1920x1080 against the real Dota 2
    // 7.42a (build 7029) client:
    // - Axe hero page (1920x1080): boots floor ~0.89 (+-1%), body height ~770px (+-3%),
    //   and global alphabetical Prev/Next = `ARC_WARDEN` / `BANE`.
    // - Shadow Fiend hero page (1920x1080): pedestal floor ~0.908, hovering tail bottom
    //   ~0.86..0.90, and global alphabetical Prev/Next = `SHADOW_DEMON` / `SHADOW_SHAMAN`.
    let _gpu = super::gpu_permit();
    let (axe_proj_floor, axe_bottom, axe_height, axe_prev, axe_next) =
        measure_showcase_product_framing_1080p(
            native,
            &pack_dir,
            HeroId::AXE,
            axe_loadout.as_ref().expect("Axe LoadoutPortrait"),
        );
    eprintln!(
        "SHOWCASE_1080P_PRODUCT: axe proj_floor={axe_proj_floor:.4} bottom={axe_bottom:.4} height={axe_height}px prev={axe_prev:?} next={axe_next:?}"
    );
    if !(0.880..=0.905).contains(&axe_bottom) || !(748..=793).contains(&axe_height) {
        failures.push(format!(
            "Axe 1080p showcase framing out of real-Dota bounds: bottom={axe_bottom:.4} (expected 0.880..=0.905), height={axe_height}px (expected 748..=793)"
        ));
    }
    if axe_prev != Some(HeroId::ARC_WARDEN) || axe_next != Some(HeroId::BANE) {
        failures.push(format!(
            "Axe Prev/Next must match stock global alphabetical order (ARC_WARDEN / BANE), got ({axe_prev:?}, {axe_next:?})"
        ));
    }
    let (sf_proj_floor, sf_bottom, sf_height, sf_prev, sf_next) =
        measure_showcase_product_framing_1080p(
            native,
            &pack_dir,
            HeroId::SHADOW_FIEND,
            sf_loadout.as_ref().expect("Shadow Fiend LoadoutPortrait"),
        );
    eprintln!(
        "SHOWCASE_1080P_PRODUCT: sf proj_floor={sf_proj_floor:.4} bottom={sf_bottom:.4} height={sf_height}px prev={sf_prev:?} next={sf_next:?}"
    );
    if !(0.898..=0.918).contains(&sf_proj_floor)
        || !(0.850..=0.905).contains(&sf_bottom)
        || !(740..=840).contains(&sf_height)
    {
        failures.push(format!(
            "Shadow Fiend 1080p showcase framing out of real-Dota bounds: proj_floor={sf_proj_floor:.4} (expected 0.898..=0.918), bottom={sf_bottom:.4} (expected 0.850..=0.905), height={sf_height}px (expected 740..=840)"
        ));
    }
    // Lina hovers too, with fire but no smoke: in a picture of her page in build 7029 the edges end at
    // 0.829 of the height and are 697 px apart. Where she sways the lowest is not much below that.
    let (_, lina_bottom, lina_height, _, _) = measure_showcase_product_framing_1080p(
        native,
        &pack_dir,
        HeroId::LINA,
        lina_loadout.as_ref().expect("Lina LoadoutPortrait"),
    );
    eprintln!("SHOWCASE_1080P_PRODUCT: lina bottom={lina_bottom:.4} height={lina_height}px");
    if !(0.825..=0.860).contains(&lina_bottom) || !(669..=725).contains(&lina_height) {
        failures.push(format!(
            "Lina 1080p showcase framing out of real-Dota bounds: bottom={lina_bottom:.4} (expected 0.825..=0.860), height={lina_height}px (expected 669..=725)"
        ));
    }
    if sf_prev != Some(HeroId::SHADOW_DEMON) || sf_next != Some(HeroId::SHADOW_SHAMAN) {
        failures.push(format!(
            "Shadow Fiend Prev/Next must match stock global alphabetical order (SHADOW_DEMON / SHADOW_SHAMAN), got ({sf_prev:?}, {sf_next:?})"
        ));
    }

    let sound_bank_ok = desc
        .sound_bank
        .and_then(|link| pack.key(link))
        .and_then(|key| match assets.get(key) {
            AssetState::Ready(blob) => gemdota_audio::SoundBank::decode(&blob.bytes).ok(),
            _ => None,
        })
        .is_some_and(|bank| {
            let abilities = |role| bank.bindings.subjects(role).filter_map(AbilityId::from_key);
            let cast: BTreeSet<_> = abilities(gemdota_audio::Trigger::AbilityCast).collect();
            let results = bank.bindings.results().flat_map(abilities);
            let used: BTreeSet<_> = results.chain(cast.iter().copied()).collect();
            (cast.len(), used.len()) == (576, 600)
        });

    // Offline Menu keeps combat ability particles uncompiled (`mount_stats.particle_defs == 0`);
    // explicitly compile every cooked ability ParticleSet here to verify full-roster parity.
    let match_desc = app
        .match_descriptor()
        .expect("mounted 128-hero match descriptor");
    let mut stage = gemdota_client::effects::EffectStage::default();
    let mut hydrated = gemdota_client::hydrate::Hydrated::default();
    let everything = gemdota_client::effects::EffectHydrationScope::default();
    let particles_pending =
        stage.hydrate_scoped(pack, assets, match_desc, everything, &mut hydrated);
    let of_abilities = match_desc
        .ability_particles
        .iter()
        .filter(|binding| AbilityId::from_key(&binding.ability).is_some());
    let particle_defs_ok = mount_stats.particle_defs == 0
        && !particles_pending
        && stage.def_count() == of_abilities.count();

    expect(
        RosterSweepSummary {
            total_heroes: kits.len(),
            posed_portrait_heroes,
            pickable_heroes,
            showcase_loadout_heroes,
            distinct_base_pedestals: distinct_pedestals.len(),
            hovering_heroes,
            no_loadout_activity_heroes,
            gated_only_loadout_heroes,
            mount_errors: mount_stats.errors.total(),
            rig_errors: mount_stats.errors.rig,
            has_menu: mount_stats.has_menu,
            particle_defs_ok,
            sound_bank_ok,
            failures,
        },
        Expected::contract(
            "all 128/128 Dota 7.42a heroes hydrate with 0 errors, resolve production pick_portrait_activity & Source 4:3-horizontal portrait_view with exact stock pedestal/hovering/fallback-hero sets and real-Dota 1080p Presenter framing for Axe & Shadow Fiend, build PickMesh, compile every ability particle, and decode SoundBank",
            RosterSweepSummary {
                total_heroes: 128,
                posed_portrait_heroes: 128,
                pickable_heroes: 128,
                showcase_loadout_heroes: 128,
                distinct_base_pedestals: 4,
                hovering_heroes: EXPECTED_HOVERING_HEROES
                    .iter()
                    .map(|s| (*s).to_owned())
                    .collect(),
                no_loadout_activity_heroes: EXPECTED_NO_LOADOUT_ACTIVITY_HEROES
                    .iter()
                    .map(|s| (*s).to_owned())
                    .collect(),
                gated_only_loadout_heroes: EXPECTED_GATED_ONLY_LOADOUT_HEROES
                    .iter()
                    .map(|s| (*s).to_owned())
                    .collect(),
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
    let _gpu = super::gpu_permit();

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
    native
        .mount_pack_cached(presenter.client_mut(), base, pack_dir)
        .expect("mount 5v5 pack");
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
        .input(t, Input::Focus(Some(SlotId::of::<0>())))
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
                .input(t, Input::Focus(Some(SlotId::of::<2>())))
                .expect("focus seat 2 (Void Spirit)");
        } else if frame == 45 {
            presenter
                .input(t, Input::Focus(Some(SlotId::of::<6>())))
                .expect("focus seat 6 (Axe)");
        } else if frame == 65 {
            presenter
                .input(t, Input::Focus(Some(SlotId::of::<5>())))
                .expect("focus seat 5 (Naga Siren)");
        } else if frame == 80 {
            presenter
                .input(t, Input::Focus(Some(SlotId::of::<0>())))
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

pub(super) struct AudioWatch {
    device: gemdota_audio::DeviceReader,
    block: Vec<f32>,
    pub heard: Vec<gemdota_client::audio::Sounded>,
    pub peak: f32,
}

impl AudioWatch {
    pub fn attach(screen: &mut super::screen::Screen) -> Self {
        use gemdota_audio::SAMPLE_RATE;
        use gemdota_client::AudioGains;

        let client = screen.presenter.client_mut();
        client.set_audio_gains(AudioGains {
            music: 0,
            ..client.audio_gains()
        });
        let device = screen
            .presenter
            .supervisor_mut()
            .attach(SAMPLE_RATE, 2)
            .expect("attach stereo audio device");
        let mut watch = Self {
            device,
            block: vec![0.0; 2 * SAMPLE_RATE as usize / 60],
            heard: Vec::new(),
            peak: 0.0,
        };
        watch.forget(screen);
        watch
    }

    pub fn ticks(&mut self, screen: &mut super::screen::Screen, count: usize) {
        for _ in 0..2 * count {
            screen.settle();
            self.device.fill(&mut self.block);
            let loudest = self.block.iter().fold(0.0f32, |p, &v| p.max(v.abs()));
            self.peak = self.peak.max(loudest);
            self.heard
                .extend(screen.presenter.client_mut().take_sounded());
        }
    }

    pub fn forget(&mut self, screen: &mut super::screen::Screen) {
        screen.presenter.client_mut().take_sounded();
        self.heard.clear();
        self.peak = 0.0;
    }

    pub fn wait_quiet(&mut self, screen: &mut super::screen::Screen, max_ticks: usize) {
        let mut quiet = 0usize;
        for tick in 0..max_ticks {
            let mut tick_peak = 0.0f32;
            for _ in 0..2 {
                screen.settle();
                self.device.fill(&mut self.block);
                let loudest = self.block.iter().fold(0.0f32, |p, &v| p.max(v.abs()));
                tick_peak = tick_peak.max(loudest);
                self.peak = self.peak.max(loudest);
                self.heard
                    .extend(screen.presenter.client_mut().take_sounded());
            }
            if tick >= 60 && tick_peak < 0.005 {
                quiet += 1;
                if quiet >= 20 {
                    break;
                }
            } else {
                quiet = 0;
            }
        }
    }

    pub fn heard_event(&self, event: &str) -> usize {
        self.heard.iter().filter(|s| s.event == event).count()
    }

    pub fn heard_prefix(&self, prefix: &str) -> usize {
        self.heard
            .iter()
            .filter(|s| s.event.starts_with(prefix))
            .count()
    }

    pub fn heard_clip_folder(&self, folder: &str) -> usize {
        self.heard
            .iter()
            .filter(|s| s.clip.starts_with(folder))
            .count()
    }
}

struct VoiceStage {
    screen: super::screen::Screen,
    audio: AudioWatch,
    foe: dotaoss_proto::EntityId,
}

impl VoiceStage {
    fn duel(hero_id: HeroId, reach: i32) -> Self {
        use super::{
            hud_heroes::roster_pack,
            screen::{Screen, at},
        };
        use dotaoss_proto::{Cheat, Vec2};
        use gemdota_engine::api::Action;

        let mut screen = Screen::new(roster_pack(), [1920, 1080]);
        screen.play_demo(hero_id);
        let audio = AudioWatch::attach(&mut screen);
        let mut stage = Self {
            screen,
            audio,
            foe: dotaoss_proto::EntityId::new(1, 0),
        };
        stage.order(Action::Setup(Cheat::CreepSpawning { on: false }));
        stage.order(Action::Setup(Cheat::Levels { count: 29 }));
        stage.order(Action::Setup(Cheat::MaxAbilities));
        stage.order(Action::Setup(Cheat::Wtf { on: true }));
        stage.ticks(4);
        let own_pos = stage.own().pos;
        stage.order(Action::Setup(Cheat::CreateHero {
            hero: HeroId::AXE,
            enemy: true,
            at: own_pos + Vec2::from_ints(reach, 0),
        }));
        stage.ticks(6);
        stage.order(Action::Setup(Cheat::LevelBots { count: 29 }));
        stage.order(Action::Stop);
        stage.ticks(15);
        stage.foe = stage
            .units()
            .into_iter()
            .find(|u| u.hero == Some(HeroId::AXE) && u.team == dotaoss_proto::Team::Dire)
            .expect("spawned Axe")
            .id;
        stage
            .screen
            .presenter
            .focus_point(at(stage.screen.now), stage.own().pos);
        stage.forget();
        stage
    }

    fn order(&mut self, action: gemdota_engine::api::Action) {
        self.screen.order(action);
    }

    fn ticks(&mut self, count: usize) {
        self.audio.ticks(&mut self.screen, count);
    }

    fn forget(&mut self) {
        self.audio.forget(&mut self.screen);
    }

    fn units(&self) -> Vec<dotaoss_proto::UnitView> {
        self.screen
            .presenter
            .match_snapshot(super::screen::at(self.screen.now))
            .frame
            .expect("frame")
            .snapshot()
            .units
            .clone()
    }

    fn own(&self) -> dotaoss_proto::UnitView {
        self.screen
            .presenter
            .match_snapshot(super::screen::at(self.screen.now))
            .frame
            .expect("frame")
            .hero(SlotId::of::<0>())
            .expect("own hero")
            .observation()
            .clone()
    }

    fn enemy(&self) -> dotaoss_proto::UnitView {
        self.units()
            .into_iter()
            .find(|u| u.id == self.foe)
            .expect("enemy Axe")
    }

    fn heard_event(&self, event: &str) -> usize {
        self.audio.heard_event(event)
    }

    fn heard_prefix(&self, prefix: &str) -> usize {
        self.audio.heard_prefix(prefix)
    }

    fn heard_clip_folder(&self, folder: &str) -> usize {
        self.audio.heard_clip_folder(folder)
    }
}

struct HeroLife {
    hero: HeroId,
    voice: &'static str,
    way: Option<&'static str>,
    bolt: Option<&'static str>,
    attack: &'static str,
}

fn verify_hero_life(life: &HeroLife) {
    use super::hud_heroes::{expect_that, place};
    use dotaoss_proto::{Target, Vec2};
    use gemdota_engine::api::Action;

    let _gpu = super::gpu_permit();
    let mut stage = VoiceStage::duel(life.hero, 350);
    let portrait_rect = place(stage.screen.ui(), &["PortraitContainer"]);
    let before_face = stage.screen.colours(portrait_rect);
    stage.ticks(20);
    let own_id = stage.own().id;
    let has_pose = stage
        .screen
        .presenter
        .client()
        .cast()
        .sequence(own_id)
        .is_some();
    expect(
        (has_pose, stage.screen.colours(portrait_rect) != before_face),
        Expected::contract("standing hero is posed and portrait animates", (true, true)),
    );

    let pose = |s: &VoiceStage| {
        s.screen
            .presenter
            .client()
            .cast()
            .sequence(own_id)
            .map(str::to_owned)
    };
    let stood = pose(&stage);
    let start_pos = stage.own().pos;
    stage.forget();
    stage.order(Action::Move(start_pos + Vec2::from_ints(-250, -100)));
    stage.ticks(18);
    expect(
        (pose(&stage) != stood, stage.own().pos != start_pos),
        Expected::contract("hero changes pose and moves when walking", (true, true)),
    );
    stage.ticks(27);
    if let Some(way) = life.way {
        expect_that(
            (way, stage.heard_event(way)),
            stage.heard_event(way) > 0,
            "footstep sound is heard",
        );
    }
    expect_that(
        stage.audio.peak,
        stage.audio.peak > 0.05,
        "walking produces audible sound",
    );

    stage.forget();
    let foe_max = stage.enemy().max_hp;
    let foe_id = stage.foe;
    stage.order(Action::Attack(Target::Unit(foe_id)));
    let mut bolt_drawn = 0u32;
    for _ in 0..80 {
        stage.ticks(1);
        if let Some(bolt) = life.bolt {
            bolt_drawn = bolt_drawn.max(stage.screen.drawn(bolt));
        }
        if stage.enemy().hp < foe_max && stage.heard_event(life.attack) > 0 {
            break;
        }
    }
    expect(
        (
            stage.enemy().hp < foe_max,
            stage.heard_event(life.attack) > 0,
            life.bolt.is_none() || bolt_drawn > 0,
            stage.audio.peak > 0.05,
        ),
        Expected::contract(
            "hero attacks deal damage, play attack sound, and draw attack projectile if ranged",
            (true, true, true, true),
        ),
    );

    stage.forget();
    let mut answered = false;
    for turn in 0..8 {
        let side = if turn % 2 == 0 { 200 } else { -200 };
        let to = stage.own().pos + Vec2::from_ints(side, 0);
        stage.order(Action::Move(to));
        stage.ticks(45);
        if stage.heard_prefix(life.voice) > 0 {
            answered = true;
            break;
        }
    }
    expect(
        answered,
        Expected::contract("hero answers move orders with a voice line", true),
    );
}

#[test]
fn leshrac_is_seen_and_heard_to_stand_to_walk_and_to_strike() {
    verify_hero_life(&HeroLife {
        hero: HeroId::LESHRAC,
        voice: "leshrac_",
        way: Some("Hero_Leshrac.Footsteps"),
        bolt: Some("leshrac_base_attack"),
        attack: "Hero_Leshrac.Attack",
    });
}

#[test]
fn lich_is_seen_and_heard_to_stand_to_float_and_to_strike() {
    verify_hero_life(&HeroLife {
        hero: HeroId::LICH,
        voice: "lich_",
        way: None,
        bolt: Some("lich_base_attack"),
        attack: "Hero_Lich.Attack",
    });
}

#[test]
fn lifestealer_is_seen_and_heard_to_stand_to_walk_and_to_strike() {
    verify_hero_life(&HeroLife {
        hero: HeroId::LIFE_STEALER,
        voice: "life_stealer_",
        way: Some("Hero_LifeStealer.Footsteps"),
        bolt: None,
        attack: "Hero_LifeStealer.Attack",
    });
}

#[test]
fn lina_is_seen_and_heard_to_stand_to_float_and_to_strike() {
    verify_hero_life(&HeroLife {
        hero: HeroId::LINA,
        voice: "lina_",
        way: None,
        bolt: Some("lina_base_attack"),
        attack: "Hero_Lina.attack",
    });
}

#[test]
#[ignore = "red: GD-G11-032: Lion walks without Hero_Lion.Footsteps"]
fn lion_is_seen_and_heard_to_stand_to_walk_and_to_strike() {
    verify_hero_life(&HeroLife {
        hero: HeroId::LION,
        voice: "lion_",
        way: Some("Hero_Lion.Footsteps"),
        bolt: Some("lion_base_attack"),
        attack: "Hero_Lion.Attack",
    });
}

struct RosterHeroSpec {
    slug: &'static str,
    title: &'static str,
    reach: i32,
    blow: &'static [&'static str],
    voice: &'static str,
    has_last_words: bool,
}

fn verify_roster_hero(spec: &RosterHeroSpec) {
    use super::hud_heroes::{expect_that, hero, hover_panel, panel, texts};
    use dotaoss_proto::{Cheat, Target, Vec2};
    use gemdota_engine::api::Action;

    let is_raw = |text: &str| {
        ["DOTA_", "%%", "{s:", "{d:", "special_bonus"]
            .iter()
            .any(|mark| text.contains(mark))
    };
    let _gpu = super::gpu_permit();
    let mut stage = VoiceStage::duel(hero(spec.slug), spec.reach);
    let center_texts = texts(stage.screen.ui(), &["center_block"]);
    expect_that(
        (&center_texts, spec.title),
        center_texts
            .iter()
            .any(|t| t.eq_ignore_ascii_case(spec.title)),
        "hero title is displayed on the HUD",
    );
    let bar = panel(stage.screen.ui(), &["abilities"]);
    let btns: Vec<_> = stage
        .screen
        .ui()
        .descendants(bar)
        .expect("abilities")
        .iter()
        .filter(|p| p.name.as_deref() == Some("AbilityButton") && p.geometry.visible)
        .map(|p| p.id)
        .collect();
    expect_that(btns.len(), btns.len() >= 4, "at least four ability buttons");
    for btn in btns {
        hover_panel(&mut stage.screen, btn);
        let tip = texts(stage.screen.ui(), &["Tooltips"]);
        expect_that(
            &tip,
            !tip.is_empty() && !tip.iter().any(|t| is_raw(t)),
            "ability tooltip is populated without raw tokens",
        );
    }
    stage.screen.click(&["StatBranch"], 15);
    let talents = texts(stage.screen.ui(), &["StatBranchDrawer"]);
    expect_that(
        &talents,
        talents.len() >= 8 && !talents.iter().any(|t| is_raw(t)),
        "talent drawer lists all 8 localized talents without raw tokens",
    );
    stage.screen.click(&["StatBranch"], 15);

    let own_id = stage.own().id;
    let start = stage.own().pos;
    // Wait out the hero's initial spawn greeting before checking walk voice answers.
    stage.ticks(120);
    stage.forget();
    let mut saw_run = false;
    let mut answered = false;
    for turn in 0..4 {
        let off = if turn % 2 == 0 { [-450, -100] } else { [0, 0] };
        stage.order(Action::Move(start + Vec2::from_ints(off[0], off[1])));
        for _ in 0..35 {
            stage.ticks(1);
            if stage
                .screen
                .presenter
                .client()
                .cast()
                .sequence(own_id)
                .is_some_and(|s| s.to_ascii_lowercase().contains("run"))
            {
                saw_run = true;
            }
            if stage.heard_prefix(spec.voice) > 0 {
                answered = true;
            }
        }
        if saw_run && answered {
            break;
        }
    }
    expect(
        (saw_run, answered, stage.audio.peak > 0.05),
        Expected::contract("hero runs and answers walk order", (true, true, true)),
    );

    stage.order(Action::Move(start));
    stage.ticks(60);
    stage.forget();
    let foe_id = stage.foe;
    stage.order(Action::Attack(Target::Unit(foe_id)));
    let mut saw_attack = false;
    for _ in 0..50 {
        stage.ticks(1);
        if stage
            .screen
            .presenter
            .client()
            .cast()
            .sequence(own_id)
            .is_some_and(|s| s.to_ascii_lowercase().contains("attack"))
        {
            saw_attack = true;
        }
    }
    let unheard: Vec<&str> = spec
        .blow
        .iter()
        .copied()
        .filter(|ev| stage.heard_event(ev) == 0)
        .collect();
    expect(
        (saw_attack, unheard),
        Expected::contract(
            "hero plays attack animation and sound",
            (true, Vec::<&str>::new()),
        ),
    );

    stage.forget();
    stage.order(Action::Setup(Cheat::Suicide));
    stage.ticks(60);
    expect(
        stage.heard_prefix(spec.voice) > 0,
        Expected::contract("hero death voice matches expectation", spec.has_last_words),
    );
}

#[test]
fn lone_druid_walks_strikes_falls_and_is_told_of() {
    verify_roster_hero(&RosterHeroSpec {
        slug: "lone_druid",
        title: "Lone Druid",
        reach: 500,
        blow: &["Hero_LoneDruid.preAttack", "Hero_LoneDruid.Attack"],
        voice: "lone_druid_lone_druid_",
        has_last_words: true,
    });
}

#[test]
fn luna_walks_strikes_falls_and_is_told_of() {
    verify_roster_hero(&RosterHeroSpec {
        slug: "luna",
        title: "Luna",
        reach: 300,
        blow: &["Hero_Luna.Attack", "Hero_Luna.ProjectileImpact"],
        voice: "luna_luna_",
        has_last_words: true,
    });
}

#[test]
fn lycan_walks_strikes_falls_and_is_told_of() {
    verify_roster_hero(&RosterHeroSpec {
        slug: "lycan",
        title: "Lycan",
        reach: 150,
        blow: &["Hero_Lycan.PreAttack", "Hero_Lycan.Attack"],
        voice: "lycan_lycan_",
        has_last_words: true,
    });
}

#[test]
fn magnus_walks_strikes_falls_and_is_told_of() {
    verify_roster_hero(&RosterHeroSpec {
        slug: "magnataur",
        title: "Magnus",
        reach: 200,
        blow: &["Hero_Magnataur.PreAttack", "Hero_Magnataur.Attack"],
        voice: "magnataur_magn_",
        has_last_words: true,
    });
}

#[test]
fn marci_walks_strikes_falls_and_is_told_of() {
    verify_roster_hero(&RosterHeroSpec {
        slug: "marci",
        title: "Marci",
        reach: 150,
        blow: &["Hero_Marci.PreAttack", "Hero_Marci.Attack"],
        voice: "marci_",
        has_last_words: false,
    });
}

#[test]
fn each_hero_walks_strikes_and_dies_in_sight_and_in_hearing() {
    use super::{hud_gameplay::pixel, hud_heroes::hero};
    use dotaoss_proto::{Cheat, Target, Vec2};
    use gemdota_engine::api::Action;

    let _gpu = super::gpu_permit();
    let mut amiss = Vec::new();
    for slug in ["mars", "medusa", "mirana", "monkey_king"] {
        let mut stage = VoiceStage::duel(hero(slug), 300);
        let start = stage.own().pos;
        stage.order(Action::Move(start + Vec2::from_ints(-200, 0)));
        stage.ticks(20);
        stage.order(Action::Move(start));
        stage.ticks(20);
        stage.forget();
        let foe_id = stage.foe;
        stage.order(Action::Attack(Target::Unit(foe_id)));
        stage.ticks(55);
        let strikes = stage
            .audio
            .heard
            .iter()
            .filter(|s| s.event.starts_with("Hero_") && s.event.contains("ttack"))
            .count();
        stage.order(Action::Setup(Cheat::Invulnerable { on: false }));
        let spot = stage.own().pos;
        stage
            .screen
            .presenter
            .focus_point(super::screen::at(stage.screen.now), spot);
        stage.ticks(6);
        stage.forget();
        let before = stage.screen.picture();
        let [cx, cy] = pixel(&stage.screen, spot, 0);
        stage.order(Action::Setup(Cheat::Suicide));
        stage.ticks(60);
        let after = stage.screen.picture();
        let [w, h] = stage.screen.size;
        let radius = 80u32;
        let x0 = cx.saturating_sub(radius);
        let x1 = (cx + radius).min(w);
        let y0 = cy.saturating_sub(radius);
        let y1 = (cy + radius).min(h);
        let mut changed = 0usize;
        for y in y0..y1 {
            for x in x0..x1 {
                let off = ((y * w + x) * 4) as usize;
                if (0..3).any(|c| before[off + c].abs_diff(after[off + c]) > 14) {
                    changed += 1;
                }
            }
        }
        let cries = stage.heard_clip_folder(&format!("sounds/vo/{slug}/"));
        if strikes == 0 || cries != 1 || changed < 400 || stage.audio.peak <= 0.05 {
            amiss.push(format!(
                "{slug}: strikes={strikes}, cries={cries}, changed={changed}, peak={:.3}",
                stage.audio.peak
            ));
        }
    }
    expect(
        amiss,
        Expected::contract(
            "Mars, Medusa, Mirana, and Monkey King each walk, strike, and die visibly and audibly",
            Vec::<String>::new(),
        ),
    );
}
