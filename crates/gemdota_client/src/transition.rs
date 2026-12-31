//! Atomic prepare-then-commit transition barrier and screen readiness tracking.
use crate::{Client, ClientError, plan};
use dotaoss_proto::{HeroId, MapId};
use gemdota_engine::api::{Instant, Phase};
use std::collections::BTreeSet;

/// Readiness state of the currently targeted screen (Boot+Menu or active/pending Match).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScreenReadiness {
    Ready,
    Loading { ready: u32, total: u32 },
}

impl ScreenReadiness {
    #[must_use]
    pub const fn is_ready(self) -> bool {
        matches!(self, Self::Ready)
    }
}

/// Atomic prepare-then-commit transition lifecycle (e.g. Menu -> Demo or Menu -> Practice).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TransitionState {
    Idle,
    Waiting {
        since: Instant,
        ready: u32,
        total: u32,
    },
    Committed,
}

/// Target match map currently being prepared while the previous screen stays live.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PendingTransitionTarget {
    pub map_id: MapId,
    pub shards_ready: bool,
    pub rigs_ready: bool,
}

pub(crate) struct PendingLocalMatch {
    pub cfg: gemdota_feed::LocalConfig,
    pub since: Instant,
    pub planned_templates: BTreeSet<String>,
    pub all_planned_templates: BTreeSet<String>,
    pub templates_planned: bool,
    pub rigs_prewarmed: bool,
    pub prepared_local: Option<gemdota_feed::PreparedLocalMatch>,
    pub prepared_local_failed: bool,
}

impl Client {
    /// Start an embedded Hero Demo match for `hero` (prefers `demo` map when present in pack).
    pub fn launch_demo(&mut self, at: Instant, hero: HeroId) -> Result<(), ClientError> {
        let map = if self.pack_supports_map(dotaoss_core::DEMO_ID) {
            dotaoss_core::DEMO_ID
        } else {
            dotaoss_core::DOTA_ID
        };
        self.launch_demo_on(at, hero, map)
    }

    /// Start an embedded Hero Demo match for `hero` on `map`.
    pub fn launch_demo_on(
        &mut self,
        at: Instant,
        hero: HeroId,
        map: MapId,
    ) -> Result<(), ClientError> {
        let cfg = gemdota_feed::LocalConfig::hero_demo(map, hero, self.menu.player_name());
        self.launch_local(at, cfg)
    }

    /// Start an embedded solo local practice match on the full Dota map.
    pub fn launch_practice(&mut self, at: Instant, hero: HeroId) -> Result<(), ClientError> {
        if !self.pack_supports_map(dotaoss_core::DOTA_ID) {
            return Err(ClientError::MissingMap(dotaoss_core::DOTA_ID));
        }
        let cfg = gemdota_feed::LocalConfig::practice(hero, self.menu.player_name());
        self.launch_local(at, cfg)
    }

    /// Start an embedded full 5v5 10-hero All Pick match on the full Dota map.
    pub fn launch_all_pick_5v5(
        &mut self,
        at: Instant,
        heroes: [HeroId; 10],
    ) -> Result<(), ClientError> {
        if !self.pack_supports_map(dotaoss_core::DOTA_ID) {
            return Err(ClientError::MissingMap(dotaoss_core::DOTA_ID));
        }
        let cfg = gemdota_feed::LocalConfig::all_pick_5v5(heroes, self.menu.player_name());
        self.launch_local(at, cfg)
    }

    pub(crate) fn launch_local(
        &mut self,
        at: Instant,
        cfg: gemdota_feed::LocalConfig,
    ) -> Result<(), ClientError> {
        let map = cfg.map;
        let heroes = cfg.all_heroes();
        if !self.pack_supports_map(map) {
            return Err(ClientError::MissingMap(map));
        }
        let Some(pack) = self.session.app().pack() else {
            return self.commit_local_match(at, at, cfg, None);
        };
        let boot_desc = self.session.app().boot_descriptor();
        let all_planned_templates = plan::planned_templates_for_map(pack, boot_desc, map, &heroes);
        let planned_templates = if pack.map_buckets(map.0).is_empty() {
            all_planned_templates.clone()
        } else {
            heroes
                .iter()
                .filter_map(|&h| dotaoss_core::hero_def(h).map(|d| d.key.to_owned()))
                .collect()
        };
        let target_buckets: Vec<gemdota_assets::BucketId> = {
            let mut seeds = Vec::new();
            seeds.extend_from_slice(pack.plan_buckets(gemdota_assets::Screen::MatchCore));
            seeds.extend_from_slice(pack.map_buckets(map.0));
            for &hero in &heroes {
                seeds.extend_from_slice(pack.hero_buckets(hero.0));
            }
            pack.expand_bucket_requests(&seeds, gemdota_assets::Epoch::new(1))
                .into_iter()
                .map(|r| r.bucket())
                .collect()
        };
        let released_targets: Vec<gemdota_assets::BucketId> = self
            .session
            .app()
            .assets()
            .map(|assets| {
                target_buckets
                    .iter()
                    .copied()
                    .filter(|&bid| assets.is_bucket_blob_released(bid))
                    .collect()
            })
            .unwrap_or_default();
        self.pending_transition = Some(PendingLocalMatch {
            cfg,
            since: at,
            planned_templates,
            all_planned_templates,
            templates_planned: false,
            rigs_prewarmed: false,
            prepared_local: None,
            prepared_local_failed: false,
        });
        if !released_targets.is_empty() {
            let _ = self.evict_buckets(at, released_targets);
        }
        self.touch_buckets(at, target_buckets);
        self.menu_idle_frames = 0;
        self.is_turnover_due = true;
        self.transition_committed = false;
        self.last_load_error = None;
        self.load_error_from_loader = false;
        self.failed_load_ordinals.clear();
        self.invalidate_shard_plan_cache();
        // When no GPU upload barrier is active (headless/instant test callers), commit immediately
        // if all shards are already resident.
        if !self.gpu_upload_barrier {
            let _ = self.try_commit_pending_transition(at, true)?;
        }
        Ok(())
    }

    /// Abort any in-flight local-match transition and surface a visible menu error.
    pub fn abort_pending_transition(&mut self, reason: impl Into<String>) {
        if let Some(aborted) = self.pending_transition.take() {
            if self.ambient.is_of(aborted.cfg.map) {
                self.ambient.leave_unless(self.active_map_id);
            }
            let msg = format!("Asset load error: {}", reason.into());
            self.transition_committed = false;
            self.last_load_error = Some(msg.clone());
            self.load_error_from_loader = false;
            self.failed_load_ordinals.clear();
            self.menu.report_host_error(msg);
            self.invalidate_shard_plan_cache();
            self.bump_scene_revision();
        }
    }

    /// Pre-warm up to `max_rigs` planned actor rigs incrementally while a transition is Waiting
    /// so the commit frame incurs zero rig re-parsing. Also overlaps `dotaoss_world`
    /// `LocalMatch` construction onto the first idle wait frame behind background asset decoding.
    /// Returns `true` when all planned templates have been attempted or built.
    pub fn prewarm_transition_rigs(&mut self, max_rigs: usize) -> bool {
        if let Some(pending) = &mut self.pending_transition
            && pending.prepared_local.is_none()
            && !pending.prepared_local_failed
        {
            match gemdota_feed::PreparedLocalMatch::build(pending.cfg.clone(), pending.since) {
                Ok(prepared) => pending.prepared_local = Some(prepared),
                Err(_) => pending.prepared_local_failed = true,
            }
        }
        if let Some(pending) = &mut self.pending_transition
            && !pending.templates_planned
            && let Some(pack) = self.session.app().pack()
            && let Some(boot) = self.session.app().boot_descriptor()
        {
            let heroes = pending.cfg.all_heroes();
            let all = plan::planned_templates_for_map(pack, Some(boot), pending.cfg.map, &heroes);
            let blocking = if pack.map_buckets(pending.cfg.map.0).is_empty() {
                all.clone()
            } else if let Some(prepared) = &pending.prepared_local {
                let mut initial = prepared.initial_spawn_templates();
                for &h in &heroes {
                    if let Some(def) = dotaoss_core::hero_def(h) {
                        initial.insert(def.key.to_owned());
                    }
                }
                initial
                    .into_iter()
                    .filter(|name| {
                        all.contains(name)
                            && !pack
                                .unit_buckets(gemdota_assets::TemplateId::named(name))
                                .iter()
                                .any(|b| {
                                    pack.buckets().get(b.index()).is_some_and(|spec| {
                                        spec.role == gemdota_assets::BucketRole::UnitsNeutrals
                                    })
                                })
                    })
                    .collect()
            } else {
                all.clone()
            };
            pending.planned_templates = blocking;
            pending.all_planned_templates = all;
            pending.templates_planned = true;
        }
        let Some(planned) = self
            .pending_transition
            .as_ref()
            .map(|p| p.planned_templates.clone())
        else {
            return true;
        };
        let app = self.session.app();
        let (added, all_done) =
            self.cast
                .prewarm_planned_rigs(&mut self.hydrated, app, &planned, max_rigs);
        if added {
            self.bump_scene_revision();
        }
        if let Some(pending) = &mut self.pending_transition {
            pending.rigs_prewarmed = all_done;
        }
        all_done
    }

    /// Every unit that may be seen in the match to come, or in the one that has just begun. None until
    /// that is known.
    fn templates_of_match(&self, at: Instant) -> Option<BTreeSet<String>> {
        if let Some(pending) = &self.pending_transition {
            let planned = &pending.all_planned_templates;
            return pending.templates_planned.then(|| planned.clone());
        }
        let app = self.session.app();
        let (pack, map) = (app.pack()?, self.target_match_map_id()?);
        self.session.snapshot(at).frame.as_ref()?;
        let (heroes, _) = self.active_heroes_and_abilities();
        let heroes: Vec<_> = heroes.into_iter().collect();
        let mut templates =
            plan::planned_templates_for_map(pack, app.boot_descriptor(), map, &heroes);
        templates.extend(self.needed_template_names());
        Some(templates)
    }

    /// Forget what only earlier matches had, as soon as it is known what this one needs. Until then it
    /// stays, for whoever plays the same again. Returns whether that was now.
    pub fn turn_over(&mut self, at: Instant) -> bool {
        if !self.is_turnover_due {
            return false;
        }
        let Some(templates) = self.templates_of_match(at) else {
            return false;
        };
        self.is_turnover_due = false;
        let needed = templates.iter();
        let needed = needed.filter_map(|name| dotaoss_proto::UnitTemplateId::of_key(name));
        let needed: BTreeSet<_> = needed.collect();
        self.cast.retain_rigs(|template| needed.contains(&template));
        let hydrated = &mut self.hydrated;
        hydrated
            .particle_textures
            .clone_from(&hydrated.interface_textures);
        hydrated.particle_models.clear();
        hydrated.compiled_fx_rev = 0;
        hydrated.particles_hydrated = false;
        // The files of the next map may be late, and only what is not asked for is let go of now.
        self.ambient.leave_unless(self.target_match_map_id());
        self.hydrate_pack_inner(at);
        self.bump_scene_revision();
        true
    }

    /// Commit the pending local-match transition once shards, CPU hydration, planned rigs, and
    /// caller-verified `gpu_ready` are ALL 100% ready (recomputed every frame; zero sticky latch).
    pub fn try_commit_pending_transition(
        &mut self,
        at: Instant,
        gpu_ready: bool,
    ) -> Result<bool, ClientError> {
        if self.pending_transition.is_none() {
            return Ok(false);
        }
        if let Some(rejected_req) = self.permanently_failed_blocking_shard() {
            self.abort_pending_transition(format!(
                "Asset shard {} rejected; match launch aborted",
                rejected_req.ordinal()
            ));
            return Ok(false);
        }
        if !self.desired_shard_requests().is_empty() {
            return Ok(false);
        }
        self.hydrate_pack_inner(at);
        if !self.desired_shard_requests().is_empty() {
            return Ok(false);
        }
        let rigs_ready = self
            .pending_transition
            .as_ref()
            .is_some_and(|p| p.rigs_prewarmed);
        if !rigs_ready && !self.prewarm_transition_rigs(usize::MAX) {
            return Ok(false);
        }
        if self.gpu_upload_barrier && (!gpu_ready || !self.shaders_ready()) {
            return Ok(false);
        }
        let Some(pending) = self.pending_transition.take() else {
            return Ok(false);
        };
        self.active_match_plan = pending.all_planned_templates;
        for name in pending.planned_templates {
            if self.requested_templates.insert(name) {
                self.requested_templates_rev = self.requested_templates_rev.wrapping_add(1);
            }
        }
        self.commit_local_match(at, pending.since, pending.cfg, pending.prepared_local)?;
        Ok(true)
    }

    pub(crate) fn commit_local_match(
        &mut self,
        at: Instant,
        seed_at: Instant,
        cfg: gemdota_feed::LocalConfig,
        prepared: Option<gemdota_feed::PreparedLocalMatch>,
    ) -> Result<(), ClientError> {
        let map = cfg.map;
        let heroes = cfg.all_heroes();
        // Preserve already pre-warmed actor rigs; only clear per-entity pose animators
        // and corpse state before tick 0 of the new match is observed.
        self.cast.reset_match_entities();
        let prepared = match prepared {
            Some(p) => p,
            None => gemdota_feed::PreparedLocalMatch::build(cfg, seed_at)?,
        };
        // The first tick already belongs to the new match and to the seat taken in it.
        if self.menu.is_plain_target()
            && self.menu.is_searching()
            && self.session.is_network()
            && matches!(self.phase(), Phase::Connecting | Phase::Lobby)
        {
            self.menu.hang_up();
        }
        self.leave_match();
        self.observe_session_from(Some(prepared.seat()), |session, obs| {
            session.start_local_prepared(prepared, at, obs)
        })?;
        self.reset_session_state(at, false);
        self.hud.reset_match_state();
        self.last_epoch = None;
        self.initial_camera_framed = false;
        self.live_match_gpu_ready = true;
        self.set_active_map(Some(map));
        for hero in heroes {
            if self.requested_heroes.insert(hero) {
                self.requested_templates_rev = self.requested_templates_rev.wrapping_add(1);
            }
            if let Some(def) = dotaoss_core::hero_def(hero)
                && self.requested_templates.insert(def.key.to_owned())
            {
                self.requested_templates_rev = self.requested_templates_rev.wrapping_add(1);
            }
        }
        self.transition_committed = true;
        self.invalidate_shard_plan_cache();
        self.hydrate_pack_inner(at);
        self.update_audio_listener(at);
        self.bump_scene_revision();
        Ok(())
    }

    /// Whether `template` belongs to the currently pending local-match transition's planned set
    /// (prevents stale rigs from a previous/aborted transition from blocking GPU commit).
    #[must_use]
    pub fn is_template_planned_for_pending(&self, template: dotaoss_proto::UnitTemplateId) -> bool {
        self.pending_transition.as_ref().is_some_and(|p| {
            p.planned_templates
                .iter()
                .any(|name| dotaoss_proto::UnitTemplateId::of_key(name) == Some(template))
        })
    }

    pub(crate) fn pending_progress_with_gpu(&self) -> Option<(Instant, u32, u32)> {
        let pending = self.pending_transition.as_ref()?;
        let (ready, total) = self.desired_shard_progress();
        let total_with_barrier = if self.gpu_upload_barrier || !pending.rigs_prewarmed {
            total.saturating_add(1)
        } else {
            total
        };
        Some((pending.since, ready, total_with_barrier))
    }

    /// Current atomic transition barrier state (Menu -> Demo/Practice).
    #[must_use]
    pub fn transition_state(&self) -> TransitionState {
        if let Some((since, ready, total)) = self.pending_progress_with_gpu() {
            TransitionState::Waiting {
                since,
                ready,
                total,
            }
        } else if self.transition_committed {
            TransitionState::Committed
        } else {
            TransitionState::Idle
        }
    }

    /// Whether the active target screen (Boot+Menu, Hero Pick, or Match) has 100% of its closed
    /// blocking asset plan resolved and hydrated.
    #[must_use]
    pub fn screen_ready(&self) -> ScreenReadiness {
        if self.boot_error.is_none()
            && let Some((compiled, total)) = self.shader_warm_progress
            && total > 0
            && compiled < total
        {
            return ScreenReadiness::Loading {
                ready: compiled,
                total,
            };
        }
        if let Some((_, ready, total)) = self.pending_progress_with_gpu() {
            return ScreenReadiness::Loading { ready, total };
        }
        let app = self.session.app();
        if app.pack().is_none() {
            return ScreenReadiness::Ready;
        }
        let (ready, total) = self.desired_shard_progress();
        let terminal_blocking_failure = (self.boot_error.is_some()
            || self.last_load_error.is_some())
            && self.all_unready_blocking_failed();
        if ready < total && !terminal_blocking_failure {
            return ScreenReadiness::Loading { ready, total };
        }
        let phase = app.phase();
        let ui_ready = if self.menu.shows_dashboard(phase) {
            self.menu.has_dashboard()
                || self.hydrated.dashboard_hydrated
                || self.boot_error.is_some()
        } else if phase == Phase::Selecting {
            self.menu.has_selection() || self.hydrated.selection_hydrated
        } else if matches!(phase, Phase::Starting | Phase::Playing | Phase::Ended(_)) {
            self.hud.is_mounted() || self.hydrated.hud_hydrated || self.hydrated.hud_failed
        } else {
            true
        };
        if !ui_ready {
            return ScreenReadiness::Loading {
                ready,
                total: total.saturating_add(1),
            };
        }
        ScreenReadiness::Ready
    }

    #[must_use]
    pub fn is_screen_ready(&self) -> bool {
        self.screen_ready().is_ready()
    }

    /// Permanent boot/hydration error surfaced when cold boot terminates without Dashboard.
    #[must_use]
    pub fn boot_error(&self) -> Option<&str> {
        self.boot_error.as_deref()
    }

    /// Last shard/transition load error surfaced by an aborted transition.
    #[must_use]
    pub fn last_load_error(&self) -> Option<&str> {
        self.last_load_error.as_deref()
    }

    /// Count of runtime match units whose templates were not in the pre-computed match plan.
    #[must_use]
    pub fn unplanned_reactive_templates(&self) -> u64 {
        self.unplanned_reactive_templates
    }

    /// Effective match map targeted by either a pending local-match transition or the active match
    /// (`None` while idle in Menu).
    #[must_use]
    pub fn target_match_map_id(&self) -> Option<MapId> {
        self.pending_transition
            .as_ref()
            .map(|p| p.cfg.map)
            .or(self.active_map_id)
    }

    /// Pending transition target map & CPU readiness for `Presenter` chunked GPU admission.
    #[must_use]
    pub fn pending_transition_target(&self) -> Option<PendingTransitionTarget> {
        let pending = self.pending_transition.as_ref()?;
        Some(PendingTransitionTarget {
            map_id: pending.cfg.map,
            shards_ready: self.desired_shard_requests().is_empty(),
            rigs_ready: pending.rigs_prewarmed,
        })
    }

    /// Enable or disable the GPU upload readiness gate on pending transitions.
    pub fn set_gpu_upload_barrier(&mut self, enabled: bool) {
        self.gpu_upload_barrier = enabled;
    }

    /// Inform `Client` whether a server-driven live match's GPU world & initial overlays are ready
    /// so `build_draw_frame` holds the previous live screen until ready.
    pub fn set_live_match_gpu_ready(&mut self, ready: bool) {
        self.live_match_gpu_ready = ready;
    }

    /// Whether all blocking shards for a server-driven live match have resolved.
    #[must_use]
    pub fn live_match_shards_ready(&self) -> bool {
        self.desired_shard_requests().is_empty()
    }

    /// Hydrate CPU `ActorRig`s for observed/requested units in a live server-driven match BEFORE
    /// `sync_residency` admits models to GPU. Returns `true` when every observed/requested
    /// template whose appearance is resident has a hydrated rig.
    pub fn prewarm_live_match_rigs(&mut self, max_rigs: usize) -> bool {
        let app = self.session.app();
        let (added, all_done) = self.cast.prewarm_planned_rigs(
            &mut self.hydrated,
            app,
            &self.requested_templates,
            max_rigs,
        );
        if added {
            self.bump_scene_revision();
        }
        all_done
    }
}
