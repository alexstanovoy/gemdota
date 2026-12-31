//! World actors, selection rings, cast aims, markers, particles, lighting/view assembly, and
//! `DrawFrame` / `PreparedFrame` construction.
use super::{portraits::pose_portrait_faces, subjects::FrameSubjects, surface::FrameSurface};
use crate::{
    ActiveSurface, Client, ClientError, PreparedFrame, alt_overlay, ambient::AmbientView, cast,
    combat_floaters, effects, face, hydrate, view, world_overlay,
};
use dotaoss_proto::{EntityId, UnitKind};
use gemdota_assets::{
    MapFrame,
    constants::{LOTUS_POOL_ACTIVE_PARTICLE, RUNE_WISDOM_PARTICLE},
};
use gemdota_draw::{ActorDraw, DrawFrame, OverlayFrame, ResidencyKey};
use gemdota_engine::api::Instant;
use gemdota_gpu_types::{GameTime, InstanceKey};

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
                picker.set_active_unit(snap.squad.active());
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
            let mut outcries = Vec::new();
            let (world_overlay_ready, world_overlay) = if matches!(
                target_surface,
                ActiveSurface::Hud | ActiveSurface::ModalOverHud
            ) && self.world_overlay.is_mounted()
                && let Some(frame) = snap.frame.as_ref()
            {
                let _span = tracing::trace_span!("unit_plates").entered();
                let page_keys = self.overlay_pages.keys();
                let stage = combat_floaters::Stage {
                    frame,
                    camera: &camera,
                    terrain: &self.terrain,
                    viewport: self.viewport,
                    combat_meta: &self.unit_combat_meta,
                };
                self.floaters.advance(&stage);
                outcries = self.floaters.outcries(&stage);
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
                self.floaters.look_away(game_micros);
                (false, OverlayFrame::default())
            };
            let effects_span = tracing::trace_span!("effects").entered();
            let cues = self.cast.take_windup_cues();
            let poses = cast::ActorPoses::new(&self.cast, GameTime::from_micros(game_micros));
            let shown_match = snap.frame.as_ref().filter(|_| !suppress_world);
            let forest = shown_match.map(|frame| self.trees.forest(frame, &self.terrain));
            let markers = shown_match.filter(|_| target_surface == ActiveSurface::Hud);
            let ambient = shown_match.map(|frame| {
                let _span = tracing::trace_span!("ambient").entered();
                self.ambient.draws(&AmbientView {
                    map: frame.map_id(),
                    game_micros,
                    is_night: frame.night(),
                    frustum: &view::Frustum::of(&camera),
                    fog: &self.fog,
                    bounds: fog_bounds_opt,
                })
            });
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
            let mut markers = markers.unwrap_or_default();
            markers.append(&mut outcries);
            let world_props = shown_match
                .map(|frame| collect_world_prop_effects(&self.cast, frame, &self.terrain))
                .unwrap_or_default();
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
                world_props,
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
                    ambient: ambient.unwrap_or_default(),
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

/// World-prop particle key tag for ground runes.
const PROP_FX_TAG_RUNE: u64 = 1 << 60;
/// World-prop particle key tag for dropped ground items.
const PROP_FX_TAG_LOOT: u64 = 2 << 60;
/// World-prop particle key tag for active Lotus Pool glow.
const PROP_FX_TAG_POOL_ACTIVE: u64 = 3 << 60;
/// World-prop particle key tag for ready Wisdom Shrines.
const PROP_FX_TAG_WISDOM_SHRINE: u64 = 4 << 60;

/// Low 28-bit generation mask kept inside tagged world-prop particle keys.
const PROP_FX_GENERATION_MASK: u32 = (1_u32 << 28) - 1;

fn entity_prop_key(tag: u64, id: EntityId) -> u64 {
    tag | (u64::from(id.generation() & PROP_FX_GENERATION_MASK) << 32) | u64::from(id.index())
}

fn fixed_xyz(x_raw: i32, y_raw: i32, z_raw: i32) -> [f32; 3] {
    [
        x_raw as f32 / 65536.0,
        y_raw as f32 / 65536.0,
        z_raw as f32 / 65536.0,
    ]
}

pub fn collect_world_prop_effects(
    cast: &cast::Cast,
    frame: &gemdota_engine::api::WorldFrame<'_>,
    terrain: &gemdota_engine::api::TerrainGrid,
) -> Vec<effects::WorldPropEffect> {
    let mut out = Vec::new();
    for rune in frame.runes() {
        let z = terrain.height_at(rune.pos).raw;
        out.push(effects::WorldPropEffect {
            key: entity_prop_key(PROP_FX_TAG_RUNE, rune.id),
            system: cast::Cast::rune_particle(rune.kind).to_owned(),
            pos: fixed_xyz(rune.pos.x.raw, rune.pos.y.raw, z),
        });
    }
    for loot in frame.loot() {
        let z = terrain.height_at(loot.pos).raw;
        out.push(effects::WorldPropEffect {
            key: entity_prop_key(PROP_FX_TAG_LOOT, loot.id),
            system: cast.loot_particle(loot.item),
            pos: fixed_xyz(loot.pos.x.raw, loot.pos.y.raw, z),
        });
    }
    for pool in frame.pools() {
        let Some(unit) = frame.unit(pool.id) else {
            continue;
        };
        if pool.lotuses > 0 {
            let tf = unit.transform();
            let z = unit.elevation(terrain).raw;
            let pos = fixed_xyz(tf.xy[0], tf.xy[1], z);
            out.push(effects::WorldPropEffect {
                key: entity_prop_key(PROP_FX_TAG_POOL_ACTIVE, pool.id),
                system: LOTUS_POOL_ACTIVE_PARTICLE.to_owned(),
                pos,
            });
        }
    }
    for unit in frame.units() {
        let obs = unit.observation();
        if obs.kind == UnitKind::Shrine && obs.objective_ready.is_some_and(|r| r.radiant || r.dire)
        {
            let tf = unit.transform();
            let z = unit.elevation(terrain).raw;
            out.push(effects::WorldPropEffect {
                key: entity_prop_key(PROP_FX_TAG_WISDOM_SHRINE, obs.id),
                system: RUNE_WISDOM_PARTICLE.to_owned(),
                pos: fixed_xyz(tf.xy[0], tf.xy[1], z),
            });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use dotaoss_proto::WorldView;

    /// Exhaustive compile-time gate over every field of `WorldView` (NO `..` wildcard!).
    /// Whenever a new spatial world collection is added to `WorldView`, this destructuring
    /// fails to compile until the collection is explicitly classified and wired into
    /// `assemble_world_frame` (actors, props, particles, trees, or overlays).
    #[test]
    fn world_view_spatial_collections_are_exhaustively_accounted_for() {
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        enum FieldDisposition {
            WorldActorsAndProps,
            WorldParticles,
            WorldTrees,
            HudOrMinimapOnly,
            MetadataOrAudioOnly,
        }

        let view = WorldView::default();
        let WorldView {
            tick,
            viewer,
            units,
            projectiles,
            players,
            felled_trees,
            planted_trees,
            loot,
            aggro,
            order_delays,
            skipped_ticks,
            stock,
            talents,
            teleports,
            glyphs,
            clock,
            scores,
            runes,
            pools,
            lairs,
            tethers,
            cheats,
            predicted_power_rune,
            relocate_warnings,
            ground_zones,
            portals,
            sights,
            pause,
            scans,
            later,
        } = &view;

        let audit: &[(&str, FieldDisposition, usize)] = &[
            // 3D actors & world props staged by `Cast::stage_actors` + `collect_world_prop_effects`
            ("units", FieldDisposition::WorldActorsAndProps, units.len()),
            ("runes", FieldDisposition::WorldActorsAndProps, runes.len()),
            ("loot", FieldDisposition::WorldActorsAndProps, loot.len()),
            ("pools", FieldDisposition::WorldActorsAndProps, pools.len()),
            // World particles driven by `EffectStage::sync_frame`
            (
                "projectiles",
                FieldDisposition::WorldParticles,
                projectiles.len(),
            ),
            ("tethers", FieldDisposition::WorldParticles, tethers.len()),
            (
                "ground_zones",
                FieldDisposition::WorldParticles,
                ground_zones.len(),
            ),
            (
                "teleports",
                FieldDisposition::WorldParticles,
                teleports.len(),
            ),
            ("portals", FieldDisposition::WorldParticles, portals.len()),
            (
                "relocate_warnings",
                FieldDisposition::WorldParticles,
                relocate_warnings.len(),
            ),
            // Dynamic forest state driven by `Trees::forest`
            (
                "felled_trees",
                FieldDisposition::WorldTrees,
                felled_trees.len(),
            ),
            (
                "planted_trees",
                FieldDisposition::WorldTrees,
                planted_trees.len(),
            ),
            // HUD / Minimap / FoW overlays
            ("players", FieldDisposition::HudOrMinimapOnly, players.len()),
            ("stock", FieldDisposition::HudOrMinimapOnly, stock.len()),
            ("talents", FieldDisposition::HudOrMinimapOnly, talents.len()),
            ("glyphs", FieldDisposition::HudOrMinimapOnly, glyphs.len()),
            ("scores", FieldDisposition::HudOrMinimapOnly, scores.len()),
            ("lairs", FieldDisposition::HudOrMinimapOnly, lairs.len()),
            ("sights", FieldDisposition::HudOrMinimapOnly, sights.len()),
            ("scans", FieldDisposition::HudOrMinimapOnly, scans.len()),
            (
                "predicted_power_rune",
                FieldDisposition::HudOrMinimapOnly,
                usize::from(predicted_power_rune.is_some()),
            ),
            (
                "pause",
                FieldDisposition::HudOrMinimapOnly,
                usize::from(pause.is_some()),
            ),
            // Match metadata, timing, and audio
            (
                "tick",
                FieldDisposition::MetadataOrAudioOnly,
                usize::from(tick.index() > 0),
            ),
            (
                "viewer",
                FieldDisposition::MetadataOrAudioOnly,
                usize::from(viewer.is_some()),
            ),
            ("aggro", FieldDisposition::MetadataOrAudioOnly, aggro.len()),
            (
                "order_delays",
                FieldDisposition::MetadataOrAudioOnly,
                order_delays.len(),
            ),
            (
                "skipped_ticks",
                FieldDisposition::MetadataOrAudioOnly,
                skipped_ticks.len(),
            ),
            (
                "clock",
                FieldDisposition::MetadataOrAudioOnly,
                usize::from(clock.game > 0),
            ),
            (
                "cheats",
                FieldDisposition::MetadataOrAudioOnly,
                usize::from(cheats.is_some()),
            ),
            ("later", FieldDisposition::MetadataOrAudioOnly, later.len()),
        ];
        assert_eq!(audit.len(), 30);
        assert!(
            audit
                .iter()
                .filter(|(_, d, _)| *d == FieldDisposition::WorldActorsAndProps)
                .count()
                == 4,
            "units, runes, loot, and pools must all be rendered as 3D world actors/props"
        );
    }
}
