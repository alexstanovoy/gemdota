//! Portrait and scene-panel staging, isolated actors, face/expression posing, and portrait/UI
//! particle effects.
use super::{subjects::FrameSubjects, surface::FrameSurface};
use crate::{
    Client, PORTRAIT_INSTANCE_GENERATION, PortraitAnim, PortraitRigRequest, UiParticleEvalState,
    UiParticleQuery, append_portrait_background_model, drawable_form, evaluate_ui_particle_scene,
    face, hydrate, menu, named_camera, opaque_invis_effects, portrait_effects, resolve_appearance,
    resolve_portrait_background, scene_panel_residency_key, stage_isolated_portrait_actors, view,
};
use dotaoss_proto::EntityId;
use gemdota_assets::{Link, Model};
use gemdota_draw::{
    ActorDraw, OverlayPageId, ParticleFrame, ParticleScenePass, ResidencyKey, ScenePanelPass,
};
use gemdota_engine::api::{Instant, MatchSnapshot, Phase, Soundtrack};
use gemdota_gpu_types::{GameTime, InstanceKey};
use glam::Mat4;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

/// Where time is as portraits see it: once it is cut to amid a match, they have long been playing.
fn moment_of(snap: &MatchSnapshot<'_>, micros: i64) -> portrait_effects::Moment {
    let began_at = snap.authority.seek.map(|(first, _)| first.index());
    let shown = snap.frame.as_ref().map(|frame| frame.header());
    portrait_effects::Moment {
        micros,
        timeline: shown.map(|shown| shown.epoch),
        is_amid: shown.is_some_and(|shown| began_at.is_some_and(|tick| shown.tick > tick)),
    }
}

impl Client {
    pub(super) fn stage_frame_portraits(
        &mut self,
        at: Instant,
        subjects: &FrameSubjects,
        surface: &mut FrameSurface,
    ) {
        let snap = self.session.snapshot(at);
        let phase = subjects.phase;
        let game_micros = subjects.game_micros;
        let sample = subjects.sample;
        let inspected_match_unit_dead = subjects.inspected_match_unit_dead;
        let inspected_form = subjects.inspected_form;
        let inspected_match_unit_name = subjects.inspected_match_unit_name.as_deref();
        let inspected_pick_hero_name = subjects.inspected_pick_hero_name.as_deref();
        let ui_ready = surface.ui_ready;
        let overlay = &mut surface.overlay;
        let detected_offscreen = std::mem::take(&mut surface.detected_offscreen);

        let mut active_portrait_panels = BTreeSet::new();
        self.illusion_portraits.clear();
        self.invisible_units.clear();
        if let Some(frame) = snap.frame.as_ref() {
            for unit in frame.units() {
                let obs = unit.observation();
                // Wards, traps, mines, and data-listed solid-form modifiers stay visually opaque
                // to allies/spectators in Dota 7029 even while `StatusFlags::INVISIBLE` hides them
                // from enemies; other invisible heroes, creeps, summons, and couriers render
                // translucent via `Finish::Invisible`.
                let opaque_invis = opaque_invis_effects();
                let keeps_opaque_form = obs
                    .effects
                    .iter()
                    .any(|effect| opaque_invis.binary_search(&effect.id).is_ok());
                if (obs.statuses.bits & dotaoss_proto::StatusFlags::INVISIBLE) != 0
                    && !keeps_opaque_form
                    && !matches!(
                        obs.kind,
                        dotaoss_proto::UnitKind::Ward
                            | dotaoss_proto::UnitKind::WardSentry
                            | dotaoss_proto::UnitKind::WardCombat
                    )
                {
                    self.invisible_units.insert(InstanceKey {
                        slot: obs.id.index(),
                        generation: obs.id.generation(),
                    });
                }
            }
        }
        if ui_ready {
            let _span = tracing::trace_span!("portraits").entered();
            let app = self.session.app();
            let (pack_opt, assets_opt, desc_opt) =
                (app.pack(), app.assets(), app.boot_descriptor());
            let default_portrait = desc_opt.and_then(|d| d.default_portrait.as_ref());
            let hud = self.hud.match_hud();
            let in_strip = hud.into_iter().flat_map(|hud| hud.units_in_strip());
            let in_strip: BTreeMap<_, _> =
                in_strip.map(|(panel, unit)| (panel.slot(), unit)).collect();
            let anim_time = GameTime(game_micros);
            const PRE_HORN_BIAS_MICROS: i64 = 3_600_000_000;
            let ui_fx_micros = if snap.frame.is_some() {
                game_micros.saturating_add(PRE_HORN_BIAS_MICROS).max(0)
            } else {
                (at.nanos() / 1_000).min(i64::MAX as u64) as i64
            };
            self.portrait_effects
                .turn_to(moment_of(&snap, ui_fx_micros));
            overlay.offscreen.blur = detected_offscreen.blur;
            overlay.offscreen.scene_atlas_size = detected_offscreen.scene_atlas_size;
            self.films
                .set_still(menu::avatar::SHEET, self.menu.avatars());
            self.films.set_still(
                gemdota_ui::hud::MINIMAP_FOG_LIVE,
                self.fog.minimap_picture(),
            );
            overlay.offscreen.films = self.films.show(
                &detected_offscreen.films,
                at.nanos() / 1000,
                desc_opt,
                pack_opt.zip(assets_opt),
            );
            for (place_in_line, panel) in detected_offscreen.scene_panels.into_iter().enumerate() {
                let scene_key = scene_panel_residency_key(
                    b"offscreen.scene_panel.",
                    panel.doc_id,
                    panel.panel_id,
                    &panel.kind,
                    &panel.attrs,
                );
                if let Some(unit_attr) = panel.attrs.unit.as_deref()
                    && !unit_attr.is_empty()
                    && self.requested_templates.insert(unit_attr.to_owned())
                {
                    self.requested_templates_rev = self.requested_templates_rev.wrapping_add(1);
                }
                if let Some(map_raw) = panel.attrs.map.as_deref() {
                    let norm_map = gemdota_assets::descriptor::normalize_scene_map_name(map_raw);
                    let matched_world = norm_map.as_deref().and_then(|norm| {
                        desc_opt.and_then(|d| {
                            d.scene_worlds
                                .iter()
                                .find(|sw| sw.name.eq_ignore_ascii_case(norm))
                        })
                    });
                    let cam = matched_world.and_then(|scene| named_camera(scene, &panel.attrs));
                    let opaque_bg = matched_world.is_some();
                    let (sview, clear_color) = view::scene_panel_view(
                        &panel.attrs,
                        cam,
                        default_portrait,
                        sample,
                        panel.aspect,
                        opaque_bg,
                    );
                    let world_link = matched_world.map(|sw| sw.world);
                    let world_key = world_link.map(ResidencyKey::from_link);
                    overlay.offscreen.scene_panels.push(ScenePanelPass {
                        panel_id: panel.panel_id,
                        target_page: OverlayPageId::SCENE_PORTRAIT,
                        atlas_rect: panel.atlas_rect,
                        actor_key: None,
                        model_key: None,
                        scene_key,
                        view: sview,
                        clear_color,
                        smooth_edges: true,
                        background: None,
                        actors: Vec::new(),
                        effect: ParticleFrame::default(),
                        world_link,
                        world_key,
                    });
                    continue;
                }
                let unit_target = panel
                    .attrs
                    .unit
                    .as_deref()
                    .filter(|s| !s.is_empty())
                    .or_else(|| {
                        if panel.kind == "DOTAPortrait" || phase == Phase::Playing {
                            inspected_match_unit_name
                        } else if phase == Phase::Selecting {
                            inspected_pick_hero_name
                        } else {
                            None
                        }
                    });
                let is_inspected = unit_target.is_some()
                    && unit_target == inspected_match_unit_name
                    && panel.kind == "DOTAPortrait";
                let form = inspected_form.filter(|_| is_inspected);
                if let Some(target_name) = unit_target
                    && let (Some(pack), Some(assets)) = (pack_opt, assets_opt)
                    && let own = resolve_appearance(pack, assets, desc_opt, target_name)
                    && let form = form.and_then(|form| {
                        Some((form, drawable_form(pack, assets, form.appearance)?))
                    })
                    && let Some(appearance) = match form {
                        Some((form, looks)) if !form.shows_own_face => Some(looks),
                        _ => own,
                    }
                {
                    let has_pedestal = panel.kind == "DOTALargeModelLoadout";
                    let loadout = (has_pedestal || panel.attrs.full_body)
                        .then(|| {
                            let hero_id = dotaoss_core::HEROES
                                .iter()
                                .find(|h| h.key == target_name)
                                .map(|h| h.id.0)?;
                            desc_opt?
                                .hero_art
                                .binary_search_by_key(&hero_id, |entry| entry.hero_id)
                                .ok()
                                .and_then(|idx| desc_opt?.hero_art[idx].loadout.as_ref())
                        })
                        .flatten();
                    let of_form = form.and_then(|(_, looks)| looks.portrait.as_ref());
                    let portrait = loadout
                        .map(|l| &l.portrait)
                        .or(of_form)
                        .or(appearance.portrait.as_ref())
                        .or(default_portrait);
                    let isolated_key = InstanceKey {
                        slot: panel.panel_id,
                        generation: PORTRAIT_INSTANCE_GENERATION,
                    };
                    let shown = match &*panel.kind {
                        "DOTAPortrait" if is_inspected => subjects.inspected_unit_id,
                        "DOTAMultiUnitFrame" => in_strip.get(&panel.panel_id).copied(),
                        _ => None,
                    };
                    let shown = shown.zip(snap.frame.as_ref());
                    let shown = shown.and_then(|(id, frame)| frame.unit(id));
                    if let Some(unit) = shown.map(|unit| unit.observation())
                        && unit.is_illusion
                    {
                        self.illusion_portraits.insert(isolated_key, unit.id);
                    }
                    let activity = portrait.map_or("", |p| p.activity.as_str());
                    let fallback_activity =
                        portrait.map_or("", |portrait| portrait.fallback_activity.as_str());
                    let [pitch, yaw, roll] = loadout.map_or([0.0; 3], |l| {
                        view::preset_turn(l.hero_rotation, has_pedestal)
                    });
                    let yaw = yaw + panel.attrs.yaw_q6 as f32 / 64.0;
                    let hero_rotation = view::portrait_hero_rotation_quat([pitch, yaw, roll]);
                    let hero_scale = loadout.map_or(1.0, |l| l.hero_scale.q16() as f32 / 65536.0);
                    let portrait_dead = is_inspected && inspected_match_unit_dead;
                    let portrait_anim_time = if portrait_dead {
                        *self
                            .portrait_frozen_times
                            .entry(panel.panel_id)
                            .or_insert_with(|| {
                                self.portrait_alive_times
                                    .get(&panel.panel_id)
                                    .copied()
                                    .unwrap_or(GameTime(0))
                            })
                    } else {
                        self.portrait_frozen_times.remove(&panel.panel_id);
                        self.portrait_alive_times.insert(panel.panel_id, anim_time);
                        anim_time
                    };
                    let mut isolated_actors = stage_isolated_portrait_actors(
                        &mut self.hydrated,
                        pack,
                        assets,
                        PortraitRigRequest {
                            panel_id: panel.panel_id,
                            appearance,
                            instance_key: isolated_key,
                            preferred_activity: activity,
                            fallback_activity,
                            pose: portrait.and_then(|portrait| portrait.pose.as_deref()),
                            hero_rotation,
                            hero_scale,
                            anim_time: portrait_anim_time,
                            plays_entrance: has_pedestal,
                        },
                        &mut self.portrait_graphs,
                        &mut self.portrait_animators,
                    );
                    if has_pedestal && let Some(bg_model) = loadout.and_then(|l| l.background_model)
                    {
                        append_portrait_background_model(
                            pack,
                            assets,
                            isolated_key,
                            bg_model,
                            &mut isolated_actors,
                        );
                    }
                    // The HUD has one square picture of a unit and shows a part of it.
                    let part = match &*panel.kind {
                        "DOTAPortrait" => Some(view::hud_portrait_window()),
                        "DOTAMultiUnitFrame" => Some(view::strip_portrait_window()),
                        _ => None,
                    };
                    let window = part.unwrap_or([[1.0; 2], [0.0; 2]]);
                    let seconds = portrait_anim_time.0 as f64 / 1_000_000.0;
                    let mut background = portrait.and_then(|p| {
                        resolve_portrait_background(pack, assets, p, window, seconds)
                    });
                    let opaque_bg = background.is_some();
                    let (mut pview, clear_color) = if let Some(p) = portrait {
                        if let Some(part) = part {
                            view::square_portrait_view(p, part, sample, opaque_bg)
                        } else {
                            view::portrait_view(p, &panel.attrs, sample, panel.aspect, opaque_bg)
                        }
                    } else {
                        view::scene_panel_view(
                            &panel.attrs,
                            None,
                            default_portrait,
                            sample,
                            panel.aspect,
                            opaque_bg,
                        )
                    };
                    if portrait_dead {
                        // Build 7029 dims dead 3D portraits before Panorama applies `.UnitDead`
                        // (`brightness: 2; saturation: .5; wash-color: #5Bddcc`) and `#DeathGradient`.
                        const DEAD_PORTRAIT_EXPOSURE: f32 = 0.23;
                        pview.exposure *= DEAD_PORTRAIT_EXPOSURE;
                        if let Some(bg) = &mut background {
                            bg.intensity *= DEAD_PORTRAIT_EXPOSURE;
                        }
                    }
                    if !isolated_actors.is_empty() {
                        active_portrait_panels.insert(panel.panel_id);
                    }
                    let mut effect = ParticleFrame::default();
                    let own = portrait.and_then(|portrait| portrait.effect.as_ref());
                    let own = own.map(|system| portrait_effects::Plays {
                        system,
                        anchors: None,
                    });
                    let worn = appearance.worn_effects.iter().map(|worn| {
                        let anchors = worn.points.iter().filter_map(hydrate::Anchor::cooked);
                        portrait_effects::Plays {
                            system: &worn.system,
                            anchors: Some(anchors.collect()),
                        }
                    });
                    if !portrait_dead
                        && let Some(anim) = self.portrait_animators.get(&panel.panel_id)
                    {
                        let body = portrait_effects::Body {
                            panel: panel.panel_id,
                            place_in_line,
                            of: target_name,
                            anim,
                            place: Mat4::from_scale_rotation_translation(
                                glam::Vec3::splat(hero_scale),
                                glam::Quat::from_array(hero_rotation),
                                glam::Vec3::ZERO,
                            ),
                            at: portrait_anim_time,
                        };
                        let known = (pack, assets);
                        let hydrated = &mut self.hydrated;
                        let effects = &mut self.portrait_effects;
                        let plays: Vec<_> = own.into_iter().chain(worn).collect();
                        effect = effects.play(known, hydrated, &plays, &body, ui_fx_micros);
                    }
                    overlay.offscreen.scene_panels.push(ScenePanelPass {
                        panel_id: panel.panel_id,
                        target_page: OverlayPageId::SCENE_PORTRAIT,
                        atlas_rect: panel.atlas_rect,
                        actor_key: Some(isolated_key),
                        model_key: Some(ResidencyKey::from_link(appearance.base.model)),
                        scene_key,
                        view: pview,
                        clear_color,
                        // The portrait of the HUD has hard edges in the game, and so has the strip.
                        smooth_edges: part.is_none(),
                        background,
                        actors: isolated_actors,
                        effect,
                        world_link: None,
                        world_key: None,
                    });
                } else {
                    let (sview, clear_color) = view::scene_panel_view(
                        &panel.attrs,
                        None,
                        default_portrait,
                        sample,
                        panel.aspect,
                        false,
                    );
                    overlay.offscreen.scene_panels.push(ScenePanelPass {
                        panel_id: panel.panel_id,
                        target_page: OverlayPageId::SCENE_PORTRAIT,
                        atlas_rect: panel.atlas_rect,
                        actor_key: None,
                        model_key: None,
                        scene_key,
                        view: sview,
                        clear_color,
                        smooth_edges: true,
                        background: None,
                        actors: Vec::new(),
                        effect: ParticleFrame::default(),
                        world_link: None,
                        world_key: None,
                    });
                }
            }
            let mut active_ui_fx = BTreeSet::new();
            let mut ui_particle_draws_dropped = 0u64;
            let before_ui_ptex = self.hydrated.particle_textures.len();
            for ps in detected_offscreen.particle_scenes {
                let scene_key = scene_panel_residency_key(
                    b"offscreen.particle_scene.",
                    ps.doc_id,
                    ps.panel_id,
                    ps.particle.as_deref().unwrap_or(""),
                    &ps.attrs,
                );
                let (cam, particles) = if let (Some(pack), Some(assets), Some(desc)) =
                    (pack_opt, assets_opt, desc_opt)
                {
                    let mut fx_state = UiParticleEvalState {
                        defs: &mut self.ui_particle_defs,
                        sims: &mut self.ui_particle_sims,
                        hydrated: &mut self.hydrated,
                        active_keys: &mut active_ui_fx,
                        draws_dropped: &mut ui_particle_draws_dropped,
                    };
                    let query = UiParticleQuery {
                        panel_id: ps.panel_id,
                        particle_attr: ps.particle.as_deref(),
                        attrs: &ps.attrs,
                        now_micros: ui_fx_micros,
                    };
                    evaluate_ui_particle_scene(pack, assets, desc, query, &mut fx_state)
                } else {
                    (None, ParticleFrame::default())
                };
                overlay.offscreen.particle_scenes.push(ParticleScenePass {
                    panel_id: ps.panel_id,
                    target_page: OverlayPageId::SCENE_PARTICLE,
                    atlas_rect: ps.atlas_rect,
                    scene_key,
                    view: view::particle_scene_view(
                        &ps.attrs,
                        cam,
                        default_portrait,
                        sample,
                        ps.aspect,
                    ),
                    clear_color: [0.0, 0.0, 0.0, 0.0],
                    particles,
                });
            }
            self.ui_particle_sims
                .retain(|key, _| active_ui_fx.contains(key));
            if self.hydrated.particle_textures.len() != before_ui_ptex {
                self.scene_revision = self.scene_revision.wrapping_add(1).max(1);
            }
            if ui_particle_draws_dropped > 0 {
                self.effects.record_draws_dropped(ui_particle_draws_dropped);
            }
        }
        self.portrait_animators
            .retain(|id, _| active_portrait_panels.contains(id));
        self.portrait_alive_times
            .retain(|id, _| active_portrait_panels.contains(id));
        self.portrait_frozen_times
            .retain(|id, _| active_portrait_panels.contains(id));
        let effects = &mut self.portrait_effects;
        effects.keep(|panel| active_portrait_panels.contains(&panel));
        let dropped = std::mem::take(&mut effects.draws_dropped);
        self.effects.record_draws_dropped(dropped);
    }
}

pub(super) fn pose_portrait_faces(
    faces: &mut face::Faces,
    hydrated_faces: &BTreeMap<Link<Model>, Arc<[face::Piece]>>,
    portrait_animators: &BTreeMap<u32, PortraitAnim>,
    track: Option<&Soundtrack>,
    anim_time: GameTime,
    shown: Option<EntityId>,
    scene_panels: &mut [ScenePanelPass],
) {
    let voice = |speaker| track.map(|track| face::Voice { track, speaker });
    let has_face = |actor: &ActorDraw| {
        let face = hydrated_faces.get(&actor.model);
        face.filter(|face| !face.is_empty()).cloned()
    };
    for panel in scene_panels {
        let Some(portrait) = portrait_animators.get(&panel.panel_id) else {
            continue;
        };
        for actor in &mut panel.actors {
            if let Some(face) = has_face(actor) {
                let mover = face::Mover {
                    body: portrait.animator.state(anim_time),
                    scene: portrait.scene(anim_time),
                    voice: shown.and_then(voice),
                };
                faces.hold(&face, mover, actor);
            }
        }
    }
}
