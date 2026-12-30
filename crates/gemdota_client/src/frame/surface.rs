//! Active surface selection, FoW/minimap updates, HUD/menu binding, and overlay atlas generation.
use super::subjects::FrameSubjects;
use crate::{
    ActiveSurface, Client, ClientError, fog, hud, hydrate, link_hud_images, menu,
    register_hud_dynamic_stock_images,
};
use gemdota_assets::MapFrame;
use gemdota_draw::OverlayFrame;
use gemdota_engine::api::{Instant, Phase};
use gemdota_ui::menu::LoadingProgress;

pub(super) struct FrameSurface {
    pub(super) target_surface: ActiveSurface,
    pub(super) map_frame: Option<MapFrame>,
    pub(super) fog_bounds_opt: Option<[f32; 4]>,
    pub(super) fog_patch: Option<fog::FogPatch>,
    pub(super) ui_ready: bool,
    pub(super) overlay: OverlayFrame,
    pub(super) detected_offscreen: hud::DetectedOffscreen,
    pub(super) overlay_atlas_fresh_baseline: bool,
}

impl Client {
    pub(super) fn build_frame_surface(
        &mut self,
        at: Instant,
        subjects: &FrameSubjects,
    ) -> Result<Option<FrameSurface>, ClientError> {
        let snap = self.session.snapshot(at);
        let phase = subjects.phase;
        let hero_pos = subjects.hero_pos;
        let offscreen_avail = subjects.offscreen_avail;

        let held_surface = match self.last_ready_surface {
            ActiveSurface::Selection | ActiveSurface::ModalOverSelection
                if self.menu.has_selection() =>
            {
                ActiveSurface::Selection
            }
            ActiveSurface::Dashboard | ActiveSurface::ModalOverDashboard
                if self.menu.has_dashboard() =>
            {
                ActiveSurface::Dashboard
            }
            _ if self.menu.has_dashboard() => ActiveSurface::Dashboard,
            _ if self.menu.has_selection() => ActiveSurface::Selection,
            _ => ActiveSurface::None,
        };
        let shows_ready_check = self.menu.shows_ready_check();
        let shows_modal = shows_ready_check || self.menu.shows_settings();
        let modal_kind = if shows_ready_check {
            menu::MenuSurfaceKind::ReadyCheck
        } else {
            menu::MenuSurfaceKind::Settings
        };
        let modal_surface = if !shows_modal {
            None
        } else if phase == Phase::Selecting && self.menu.has_selection() {
            Some(ActiveSurface::ModalOverSelection)
        } else if self.menu.shows_dashboard(phase) && self.menu.has_dashboard() {
            Some(ActiveSurface::ModalOverDashboard)
        } else if snap.frame.is_some()
            && self.hud.is_mounted()
            && !self.holding_live_match_surface()
        {
            Some(ActiveSurface::ModalOverHud)
        } else {
            None
        };
        let target_surface = if self.is_on_loading_screen() {
            if !self.boot_shader_loading_active() {
                let (loaded, total) = self.desired_shard_progress();
                self.menu
                    .show_loading(LoadingProgress::Files(loaded, total))?;
            }
            ActiveSurface::BootLoading
        } else if let Some(modal) = modal_surface {
            modal
        } else if shows_ready_check {
            ActiveSurface::ReadyCheck
        } else if self.menu.settings_open() {
            ActiveSurface::Settings
        } else if phase == Phase::Selecting {
            if self.menu.has_selection() {
                ActiveSurface::Selection
            } else {
                held_surface
            }
        } else if self.menu.shows_dashboard(phase) && self.menu.has_dashboard() {
            ActiveSurface::Dashboard
        } else if matches!(phase, Phase::Starting | Phase::Playing | Phase::Ended(_))
            && self.holding_live_match_surface()
        {
            held_surface
        } else if snap.frame.is_some() && self.hud.is_mounted() {
            ActiveSurface::Hud
        } else {
            ActiveSurface::None
        };
        let modal_changed = shows_modal && self.last_modal_is_ready_check != shows_ready_check;
        if target_surface != self.last_active_surface || modal_changed {
            self.modal_surface = None;
            match target_surface {
                ActiveSurface::BootLoading => self.menu.invalidate_boot_loading()?,
                ActiveSurface::Dashboard => self.menu.invalidate_dashboard()?,
                ActiveSurface::ReadyCheck => self.menu.invalidate_ready_check()?,
                ActiveSurface::Settings => self.menu.invalidate_settings()?,
                ActiveSurface::Selection => self.menu.invalidate_selection()?,
                ActiveSurface::Hud => self.hud.invalidate()?,
                ActiveSurface::ModalOverDashboard
                | ActiveSurface::ModalOverSelection
                | ActiveSurface::ModalOverHud
                | ActiveSurface::None => {}
            }
            self.last_active_surface = target_surface;
            self.last_modal_is_ready_check = shows_ready_check;
        }
        if matches!(
            target_surface,
            ActiveSurface::Dashboard | ActiveSurface::Selection | ActiveSurface::Hud
        ) {
            self.last_ready_surface = target_surface;
            self.menu.drop_loading();
        }

        let map_frame = {
            let app = self.session.app();
            app.pack().zip(app.assets()).and_then(|(pack, assets)| {
                hydrate::ready_map_frame(pack, assets, app.boot_descriptor(), self.active_map_id)
            })
        };
        let fog_bounds_opt = map_frame.map(MapFrame::fog_bounds_f32);
        let fog_span = tracing::trace_span!("fog").entered();
        let fog_patch = self.fog.update(snap.frame.as_ref(), fog_bounds_opt);
        let minimap_fog =
            map_frame.and_then(|mf| self.fog.minimap_fog(mf.minimap_bounds, mf.fog_bounds_f32()));
        self.hud.set_minimap_fog(minimap_fog);
        drop(fog_span);

        if phase == Phase::Selecting {
            self.menu.sync_selection_chat(snap.chat)?;
        }
        if matches!(
            target_surface,
            ActiveSurface::Hud | ActiveSurface::ModalOverHud
        ) {
            let _span = tracing::trace_span!("hud_bind").entered();
            let frustum = self.project_minimap_frustum(at, hero_pos);
            self.hud.set_minimap_frustum(frustum);
            if let Some(hud) = self.hud.match_hud_mut() {
                hud.set_keys(self.router.keys());
                hud.set_pending_slot(self.router.pending_slot());
                let settings = self.menu.settings();
                hud.set_hero_marks(settings.hero_marks());
                hud.set_colorblind(settings.on("dota_hud_colorblind"));
                let minimap = settings.minimap();
                hud.flip(minimap.on_right);
                hud.set_minimap_looks(minimap.is_large, minimap.has_picture, minimap.deaf_for);
            }
            let app = self.session.app();
            if self.hud.bind_snapshot(app, &snap)? {
                // The HUD itself links its new images as it paints.
                if target_surface == ActiveSurface::ModalOverHud {
                    register_hud_dynamic_stock_images(
                        app.pack(),
                        app.assets(),
                        &mut self.hydrated,
                        &mut self.overlay_pages,
                        &mut self.hud,
                        &mut self.modal_surface,
                    )?;
                }
                if let Some((match_hud, _)) = &self.hud.hud
                    && hydrate::collect_ui_scene_refs(
                        match_hud.ui(),
                        &mut self.hydrated.hud_scene_worlds,
                        &mut self.hydrated.hud_ui_particles,
                    )
                {
                    self.hydrated.bump_hud_links_rev();
                }
            }
        }
        let menu_bound = match target_surface {
            ActiveSurface::BootLoading => self.menu.bind_surface_for_frame(
                menu::MenuSurfaceKind::BootLoading,
                at,
                phase,
                snap.lobby,
            )?,
            ActiveSurface::ReadyCheck => self.menu.bind_surface_for_frame(
                menu::MenuSurfaceKind::ReadyCheck,
                at,
                phase,
                snap.lobby,
            )?,
            ActiveSurface::Settings => self.menu.bind_surface_for_frame(
                menu::MenuSurfaceKind::Settings,
                at,
                phase,
                snap.lobby,
            )?,
            ActiveSurface::Selection => self.menu.bind_surface_for_frame(
                menu::MenuSurfaceKind::Selection,
                at,
                phase,
                snap.lobby,
            )?,
            ActiveSurface::Dashboard => self.menu.bind_surface_for_frame(
                menu::MenuSurfaceKind::Dashboard,
                at,
                phase,
                snap.lobby,
            )?,
            ActiveSurface::ModalOverDashboard => {
                let base = self.menu.bind_surface_for_frame(
                    menu::MenuSurfaceKind::Dashboard,
                    at,
                    phase,
                    snap.lobby,
                )?;
                let modal = self
                    .menu
                    .bind_surface_for_frame(modal_kind, at, phase, snap.lobby)?;
                base && modal
            }
            ActiveSurface::ModalOverSelection => {
                let base = self.menu.bind_surface_for_frame(
                    menu::MenuSurfaceKind::Selection,
                    at,
                    phase,
                    snap.lobby,
                )?;
                let modal = self
                    .menu
                    .bind_surface_for_frame(modal_kind, at, phase, snap.lobby)?;
                base && modal
            }
            ActiveSurface::ModalOverHud => self
                .menu
                .bind_surface_for_frame(modal_kind, at, phase, snap.lobby)?,
            ActiveSurface::Hud | ActiveSurface::None => false,
        };
        if menu_bound {
            let app = self.session.app();
            if let (Some(pack), Some(assets)) = (app.pack(), app.assets()) {
                let shared_ref = self.hydrated.panorama_shared.as_deref();
                let mut menu_links_added = false;
                let mut scene_refs_added = false;
                if let Some(ui) = self.menu.active_ui_mut(phase) {
                    scene_refs_added |= hydrate::collect_ui_scene_refs(
                        ui,
                        &mut self.hydrated.needed_scene_worlds,
                        &mut self.hydrated.needed_ui_particles,
                    );
                    menu_links_added |= hydrate::collect_stock_image_links_for_ui(
                        pack,
                        assets,
                        ui,
                        &mut self.hydrated.hud_image_links,
                        shared_ref,
                    );
                }
                if (shows_ready_check || self.menu.settings_open())
                    && let Some(base_ui) = self.menu.base_ui_mut(phase)
                {
                    scene_refs_added |= hydrate::collect_ui_scene_refs(
                        base_ui,
                        &mut self.hydrated.needed_scene_worlds,
                        &mut self.hydrated.needed_ui_particles,
                    );
                    menu_links_added |= hydrate::collect_stock_image_links_for_ui(
                        pack,
                        assets,
                        base_ui,
                        &mut self.hydrated.hud_image_links,
                        shared_ref,
                    );
                }
                self.hydrated.await_ui_textures(pack, assets);
                if scene_refs_added && !menu_links_added {
                    self.hydrated.bump_hud_links_rev();
                }
                if menu_links_added {
                    self.hydrated.bump_hud_links_rev();
                    let (_, regions) = hydrate::register_overlay_textures(
                        &mut self.overlay_pages,
                        pack,
                        assets,
                        &[],
                        &self.hydrated.hud_image_links,
                    );
                    let overlay_pages = &mut self.overlay_pages;
                    self.menu.refresh_surface_regions(
                        |links| {
                            links
                                .iter()
                                .map(|&l| overlay_pages.register_pack_texture(pack, assets, l))
                                .collect()
                        },
                        &regions,
                    )?;
                    self.modal_surface = None;
                }
            }
        }
        let page_keys = self.overlay_pages.keys();
        let (ui_ready, overlay, detected_offscreen) = match target_surface {
            ActiveSurface::BootLoading
            | ActiveSurface::ReadyCheck
            | ActiveSurface::Settings
            | ActiveSurface::Selection
            | ActiveSurface::Dashboard => {
                let kind = match target_surface {
                    ActiveSurface::BootLoading => menu::MenuSurfaceKind::BootLoading,
                    ActiveSurface::ReadyCheck => menu::MenuSurfaceKind::ReadyCheck,
                    ActiveSurface::Settings => menu::MenuSurfaceKind::Settings,
                    ActiveSurface::Selection => menu::MenuSurfaceKind::Selection,
                    ActiveSurface::Dashboard => menu::MenuSurfaceKind::Dashboard,
                    _ => unreachable!(),
                };
                if !menu_bound {
                    (
                        false,
                        OverlayFrame::default(),
                        hud::DetectedOffscreen::default(),
                    )
                } else {
                    match self
                        .menu
                        .refresh_bound_surface(kind, page_keys, offscreen_avail)?
                    {
                        Some((frame, detected)) => (true, frame, detected),
                        None => (
                            false,
                            OverlayFrame::default(),
                            hud::DetectedOffscreen::default(),
                        ),
                    }
                }
            }
            ActiveSurface::ModalOverDashboard
            | ActiveSurface::ModalOverSelection
            | ActiveSurface::ModalOverHud => {
                let (base_list, paths, tex_links, tex_regions, mut regions) = match target_surface {
                    ActiveSurface::ModalOverDashboard => {
                        let Some((ui, surf)) =
                            self.menu.bind_dashboard_for_frame(at, phase, snap.lobby)?
                        else {
                            return Ok(None);
                        };
                        (
                            ui.draw_list(),
                            surf.paths.clone(),
                            surf.texture_links.clone(),
                            surf.texture_regions.clone(),
                            surf.regions.clone(),
                        )
                    }
                    ActiveSurface::ModalOverSelection => {
                        let Some((ui, surf)) =
                            self.menu.bind_selection_for_frame(at, snap.lobby)?
                        else {
                            return Ok(None);
                        };
                        (
                            ui.draw_list(),
                            surf.paths.clone(),
                            surf.texture_links.clone(),
                            surf.texture_regions.clone(),
                            surf.regions.clone(),
                        )
                    }
                    ActiveSurface::ModalOverHud => {
                        let Some((hud, surf)) = &self.hud.hud else {
                            return Ok(None);
                        };
                        (
                            hud.ui().draw_list(),
                            surf.paths.clone(),
                            surf.texture_links.clone(),
                            surf.texture_regions.clone(),
                            surf.regions.clone(),
                        )
                    }
                    _ => unreachable!(),
                };
                let modal_regions = if shows_ready_check {
                    self.menu.ready_check_regions()
                } else {
                    self.menu.settings_regions()
                };
                if let Some(modal_regions) = modal_regions {
                    regions.extend(modal_regions.clone());
                }
                let modal_ui = if shows_ready_check {
                    self.menu.bind_ready_check_for_frame(at)?
                } else {
                    self.menu.present_settings(at)?
                };
                if let Some(modal_ui) = modal_ui {
                    let modal_list = modal_ui.draw_list();
                    let composed =
                        gemdota_ui::draw::DrawList::composite_over(&base_list, &modal_list);
                    let (surface, detected) = match &mut self.modal_surface {
                        Some(s) => {
                            s.paths = paths;
                            s.texture_links = tex_links;
                            s.texture_regions = tex_regions;
                            s.regions = regions;
                            let detected =
                                s.refresh_draw_list_with_offscreen(composed, offscreen_avail)?;
                            (s, detected)
                        }
                        slot @ None => {
                            let mut s = hud::UiSurface::from_draw_list(composed, paths, regions)?;
                            s.texture_links = tex_links;
                            s.texture_regions = tex_regions;
                            let detected = s.refresh_current_with_offscreen(offscreen_avail)?;
                            (slot.insert(s), detected)
                        }
                    };
                    (true, surface.overlay_frame(page_keys), detected)
                } else {
                    (
                        false,
                        OverlayFrame::default(),
                        hud::DetectedOffscreen::default(),
                    )
                }
            }
            ActiveSurface::Hud => {
                let _span = tracing::trace_span!("hud_paint").entered();
                let app = self.session.app();
                let (hydrated, overlay_pages) = (&mut self.hydrated, &mut self.overlay_pages);
                let detected = self.hud.refresh_surface(offscreen_avail, |hud, new| {
                    link_hud_images(
                        app.pack(),
                        app.assets(),
                        hydrated,
                        overlay_pages,
                        hud,
                        new.iter(),
                    )
                })?;
                let frame = self.hud.overlay_frame(self.overlay_pages.keys());
                match frame.zip(detected) {
                    Some((frame, detected)) => (true, frame, detected),
                    None => (
                        false,
                        OverlayFrame::default(),
                        hud::DetectedOffscreen::default(),
                    ),
                }
            }
            ActiveSurface::None => (
                false,
                OverlayFrame::default(),
                hud::DetectedOffscreen::default(),
            ),
        };
        // Bump `overlay_atlas_generation` IF AND ONLY IF the actually published surface just
        // emitted a fresh `Panorama::new` baseline (including the `(0, 0) = 255` solid texel and
        // all active glyphs), so hidden-surface invalidations (e.g. minimap swap during Waiting)
        // never wipe the live held surface's glyph atlas.
        let overlay_atlas_fresh_baseline =
            ui_ready && self.active_surface_fresh_atlas_baseline(target_surface);
        if ui_ready {
            self.overlay_glyph_side = self.active_surface_glyph_atlas_side(target_surface);
        }
        if overlay_atlas_fresh_baseline {
            self.overlay_atlas_generation = self.overlay_atlas_generation.wrapping_add(1);
        }

        Ok(Some(FrameSurface {
            target_surface,
            map_frame,
            fog_bounds_opt,
            fog_patch,
            ui_ready,
            overlay,
            detected_offscreen,
            overlay_atlas_fresh_baseline,
        }))
    }
}
