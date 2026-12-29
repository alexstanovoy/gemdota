//! World actors, selection rings, cast aims, markers, particles, lighting/view assembly, and
//! `DrawFrame` / `PreparedFrame` construction.
use super::{portraits::pose_portrait_faces, subjects::FrameSubjects, surface::FrameSurface};
use crate::{
    ActiveSurface, Client, ClientError, PreparedFrame, alt_overlay, cast, combat_floaters, effects,
    face, hydrate, view, world_overlay,
};
use dotaoss_proto::EntityId;
use gemdota2_assets::MapFrame;
use gemdota2_draw::{ActorDraw, DrawFrame, OverlayFrame, ResidencyKey};
use gemdota2_engine::api::Instant;
use gemdota2_gpu_types::{GameTime, InstanceKey};

impl Client {
    pub(super) fn assemble_world_frame(
        &mut self,
        at: Instant,
        subjects: FrameSubjects,
        surface: FrameSurface,
    ) -> Result<Option<PreparedFrame>, ClientError> {
        let FrameSubjects {
            phase,
            cut,
            game_micros,
            focus,
            camera,
            viewer_team,
            active_marquee,
            sample,
            inspected_unit_id,
            ..
        } = subjects;
        let FrameSurface {
            target_surface,
            map_frame,
            fog_bounds_opt,
            fog_patch,
            ui_ready,
            mut overlay,
            overlay_atlas_fresh_baseline,
            ..
        } = surface;

        let (draw, world_overlay_ready) = {
            let snap = self.session.snapshot(at);
            let app = self.session.app();
            let sim_offset_q16 = map_frame.map_or([0, 0], MapFrame::sim_offset_q16);
            let suppress_world =
                self.holding_live_match_surface() || target_surface == ActiveSurface::BootLoading;
            let world_key = if suppress_world {
                None
            } else {
                app.pack()
                    .zip(app.assets())
                    .and_then(|(pack, assets)| {
                        hydrate::ready_world_link(
                            pack,
                            assets,
                            app.boot_descriptor(),
                            self.active_map_id,
                        )
                    })
                    .map(ResidencyKey::from_link)
            };

            let mut actors = match &snap.frame {
                Some(frame) if !suppress_world => {
                    let _span = tracing::trace_span!("actors").entered();
                    let audio = &mut self.audio;
                    let reached = &mut |marker: cast::ReachedMarker<'_>| audio.reach(&marker);
                    self.cast
                        .stage_actors(frame, &self.terrain, &self.unit_combat_meta, reached)
                }
                _ => Vec::new(),
            };
            let faces_span = tracing::trace_span!("faces").entered();
            let track = self.audio.soundtrack.as_ref();
            let voice = |speaker| track.map(|track| face::Voice { track, speaker });
            let anim_time = GameTime::from_micros(game_micros);
            let has_face = |actor: &ActorDraw| {
                let face = self.hydrated.faces.get(&actor.model);
                face.filter(|face| !face.is_empty()).cloned()
            };
            for actor in &mut actors {
                let Some(face) = has_face(actor) else {
                    continue;
                };
                let InstanceKey { slot, generation } = actor.draw_key.instance_key;
                let unit = EntityId::new(slot, generation);
                let body = self.cast.animator(unit);
                let state = body.and_then(|body| body.state(anim_time));
                let mover = face::Mover {
                    body: state,
                    // Build 7029 plays the scenes of faces on portraits alone.
                    scene: None,
                    voice: voice(unit),
                };
                self.faces.hold(&face, mover, actor);
            }
            pose_portrait_faces(
                &mut self.faces,
                &self.hydrated.faces,
                &self.portrait_animators,
                track,
                anim_time,
                inspected_unit_id,
                &mut overlay.offscreen.scene_panels,
            );
            drop(faces_span);
            let mut cast_aims = Vec::new();
            if target_surface == ActiveSurface::Hud
                && self.pointer_in_world
                && self.marquee.is_none()
                && let Some(frame) = snap.frame.as_ref()
                && let Ok(depth) = self.terrain.ray_depth(&camera, self.cursor)
                && let Ok(mut picker) = frame.picker(&camera, self.cursor, depth)
            {
                picker.set_active_unit(snap.selected_unit);
                self.cast.consider_posed_units(
                    &mut picker,
                    frame,
                    &self.terrain,
                    &self.unit_combat_meta,
                );
                self.hovered_unit = self.router.hovered_unit(&picker);
                self.world_cursor = self.router.cursor(&picker);
                cast_aims = self.router.cast_aims(&picker);
            } else if target_surface != ActiveSurface::Hud {
                self.hovered_unit = None;
            }
            let (world_overlay_ready, world_overlay) = if matches!(
                target_surface,
                ActiveSurface::Hud | ActiveSurface::ModalOverHud
            ) && self.world_overlay.is_mounted()
                && let Some(frame) = snap.frame.as_ref()
            {
                let _span = tracing::trace_span!("unit_plates").entered();
                let page_keys = self.overlay_pages.keys();
                self.floaters.advance(&combat_floaters::Stage {
                    frame,
                    camera: &camera,
                    terrain: &self.terrain,
                    viewport: self.viewport,
                    combat_meta: &self.unit_combat_meta,
                });
                self.world_overlay.show_floaters(self.floaters.shown())?;
                let is_colorblind = self.menu.settings().on("dota_hud_colorblind");
                self.world_overlay.set_colorblind(is_colorblind)?;
                let wo = self.world_overlay.refresh(
                    &world_overlay::WorldOverlayContext {
                        frame,
                        camera: &camera,
                        terrain: &self.terrain,
                        viewport: self.viewport,
                        viewer_team,
                        seat: snap.authority.seat,
                        hovered_unit: self.hovered_unit,
                        active_unit: snap.selected_unit,
                        marquee: active_marquee,
                        combat_meta: &self.unit_combat_meta,
                    },
                    page_keys,
                    at,
                )?;
                (true, wo)
            } else {
                (false, OverlayFrame::default())
            };
            let effects_span = tracing::trace_span!("effects").entered();
            let cues = self.cast.take_windup_cues();
            let poses = cast::ActorPoses::new(&self.cast, GameTime::from_micros(game_micros));
            let shown_match = snap.frame.as_ref().filter(|_| !suppress_world);
            let forest = shown_match.map(|frame| self.trees.forest(frame, &self.terrain));
            let markers = shown_match.filter(|_| target_surface == ActiveSurface::Hud);
            let looked_at = self.camera.focus_at(at);
            let markers = markers.map(|frame| {
                let overlay = &self.alt_overlay;
                let settings = self.menu.settings();
                let shown = alt_overlay::Shown {
                    tower_ranges: settings.on("dota_alt_shows_tower_attack_range"),
                    camps: settings.on("dota_alt_shows_neutral_spawn_boxes"),
                };
                overlay.markers(frame, &self.terrain, viewer_team, looked_at, shown)
            });
            let markers = markers.unwrap_or_default();
            let particles = self.effects.sync_frame(effects::EffectSyncContext {
                frame: if suppress_world {
                    None
                } else {
                    snap.frame.as_ref()
                },
                terrain: &self.terrain,
                game_micros,
                selection: effects::SelectionRingInputs {
                    seat: snap.authority.seat,
                    viewer_team,
                    primary_unit: snap.selected_unit,
                    selected_units: snap.selected_units,
                    hovered_unit: self.hovered_unit,
                    combat_meta: &self.unit_combat_meta,
                },
                cast_range: snap
                    .frame
                    .as_ref()
                    .and_then(|frame| self.router.marked_reach(frame))
                    .map(|(unit, range)| effects::CastRange { unit, range }),
                cast_aims,
                poses: &poses,
                cues,
                markers,
                view: effects::MapView {
                    focus: looked_at,
                    fog: &self.fog,
                    bounds: fog_bounds_opt,
                },
                falls: self.trees.take_falls(),
                pings: self.audio.take_pings(),
            });

            drop(effects_span);

            let fog_size = self.fog.dimensions();
            let fog_visibility = self.fog.texels().to_vec();

            let lighting = app.pack().zip(app.assets()).and_then(|(pack, assets)| {
                hydrate::ready_lighting(pack, assets, app.boot_descriptor(), self.active_map_id)
            });
            let lighting_origin = map_frame.map_or([0.0, 0.0], MapFrame::sim_offset_f32);
            let mut render_view = view::camera_view(
                &camera,
                focus,
                snap.frame.as_ref(),
                lighting,
                lighting_origin,
                sample,
                fog_bounds_opt.unwrap_or([0.0, 0.0, 1.0, 1.0]),
            );
            let ready_world = app.pack().zip(app.assets()).and_then(|(pack, assets)| {
                hydrate::ready_world(pack, assets, app.boot_descriptor(), self.active_map_id)
            });
            if let (Some(env), Some(world)) = (render_view.environment.as_mut(), ready_world) {
                env.water_z = world.water_z.unwrap_or(0.0);
                env.sky_yaw_rad = world.sky_yaw_deg.to_radians();
            }
            if snap.frame.is_some()
                && snap.authority.seat.is_none()
                && !self.spectator_atmospheric_haze
                && let Some(env) = render_view.environment.as_mut()
            {
                env.disable_atmospheric_haze();
            }
            let point_lights = ready_world.map_or_else(Vec::new, |world| {
                view::select_visible_point_lights(&camera, &world.point_lights, lighting_origin)
            });

            (
                DrawFrame {
                    viewport: self.viewport,
                    game_time: GameTime::from_micros(game_micros),
                    view: render_view,
                    world_key,
                    sim_offset_q16,
                    forest: forest.unwrap_or_default(),
                    point_lights,
                    actors,
                    fog_size,
                    fog_visibility,
                    particles,
                    world_overlay,
                    overlay,
                },
                world_overlay_ready,
            )
        };
        #[cfg(feature = "snapshot")]
        let digest = draw.digest()?;
        #[cfg(feature = "snapshot")]
        {
            self.last_digest = Some(digest);
        }
        self.check_missing_glyphs();
        let sound_span = tracing::trace_span!("sound").entered();
        self.sound_frame(at)?;
        drop(sound_span);

        Ok(Some(PreparedFrame {
            draw,
            #[cfg(feature = "snapshot")]
            digest,
            cut,
            phase,
            fog_patch,
            ui_ready,
            overlay_atlas_fresh_baseline,
            world_overlay_ready,
            camera,
        }))
    }
}
