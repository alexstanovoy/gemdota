//! Pack v13 bucket plan derivation and residency-independent plan caching.
//!
//! Partitioned Pack v13 stores carry cooked closed [`ScreenPlan`]s and direct lookup tables
//! (`maps`, `heroes`, `units`, `scenes`, `ui_particles`) in their manifest, eliminating
//! ad-hoc shard hunting, icon over-blocking, and second-wave shard requests.
use crate::{audio::Turn, hydrate};
use dotaoss_proto::{HeroId, MapId};
use gemdota2_assets::{
    Asset, AssetKey, Assets, BootDescriptor, BucketId, Epoch as AssetEpoch, Link, MissingReason,
    Pack, ParticleSet, Request, Screen, SourcePanorama, TemplateId,
};
use gemdota2_engine::api::Phase;
use std::collections::{BTreeMap, BTreeSet};

/// Residency-independent cache key for the full closed bucket plan.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct ShardPlanKey {
    pub pack_graph: [u8; 32],
    pub epoch: AssetEpoch,
    pub phase: Phase,
    pub active_map_id: Option<MapId>,
    pub pending_map_id: Option<MapId>,
    pub pending_hero: Option<HeroId>,
    pub showcase_hero: Option<HeroId>,
    pub requested_templates_rev: u64,
    pub lobby_heroes_hash: u64,
    pub hud_links_rev: u64,
    pub has_boot_descriptor: bool,
    pub has_match_descriptor: bool,
    pub compiled_audio_ready: bool,
    pub fallback_fonts_requested: bool,
    pub audio_needed_hash: u64,
    pub audio_library_rev: u64,
    pub menu_dashboard_mounted: bool,
    pub settings_open: bool,
    pub menu_idle_tier: u8,
    pub films: Vec<Link<SourcePanorama>>,
}

/// Cached full bucket plan split into critical-path (`blocking`) and background (`prefetch`)
/// requests, independent of `residency_version`.
#[derive(Clone, Default)]
pub(crate) struct CachedShardPlan {
    pub blocking: Vec<Request>,
    pub prefetch: Vec<Request>,
}

impl CachedShardPlan {
    /// Blocking requests that still need fetching (Pending OR transiently failed so a promoted
    /// transient failure re-queues; permanently `Rejected` buckets are excluded from further
    /// fetch attempts because `Assets::publish` refuses overwriting them, while `blocking_progress`
    /// and `first_rejected_blocking` still treat them as unready/terminal).
    pub(crate) fn pending_blocking(&self, assets: &Assets) -> Vec<Request> {
        self.blocking
            .iter()
            .copied()
            .filter(|&req| {
                !assets.is_request_ready(req)
                    && assets.request_failure(req) != Some(MissingReason::Rejected)
            })
            .collect()
    }

    /// Prefetch requests that are still `Pending` (failed prefetch buckets are never re-queued
    /// unless promoted to `Blocking`).
    pub(crate) fn pending_prefetch(&self, assets: &Assets) -> Vec<Request> {
        self.prefetch
            .iter()
            .copied()
            .filter(|&req| assets.is_request_pending(req))
            .collect()
    }

    /// Count `(ready, total)` strictly from `Assets::is_request_ready` (failed blocking buckets
    /// NEVER count as ready).
    pub(crate) fn blocking_progress(&self, assets: &Assets) -> (u32, u32) {
        let total = self.blocking.len() as u32;
        let ready = self
            .blocking
            .iter()
            .filter(|&&req| assets.is_request_ready(req))
            .count() as u32;
        (ready, total)
    }

    /// First blocking request that failed permanently (`MissingReason::Rejected`).
    pub(crate) fn first_rejected_blocking(&self, assets: &Assets) -> Option<Request> {
        self.blocking
            .iter()
            .copied()
            .find(|&req| assets.request_failure(req) == Some(MissingReason::Rejected))
    }

    /// True when every unready blocking request is already in a failed state (permanent
    /// `Rejected` or transient-exhausted `FetchFailed`) so cold boot reaches terminal error
    /// state rather than hanging forever in `Loading`.
    pub(crate) fn all_unready_blocking_failed(&self, assets: &Assets) -> bool {
        let mut any_failed = false;
        for &req in &self.blocking {
            if assets.is_request_ready(req) {
                continue;
            }
            if assets.request_failure(req).is_some() {
                any_failed = true;
            } else {
                return false;
            }
        }
        any_failed
    }

    pub(crate) fn contains_blocking_ordinal(&self, ordinal: usize) -> bool {
        self.blocking.iter().any(|r| r.ordinal() == ordinal)
    }
}

/// Derive every spawnable template key for `map_id` and picked `heroes` directly from the
/// cooked manifest (`pack.map_buckets(map_id)` ∩ `pack.unit_buckets(name)`), eliminating
/// runtime duplication of the cooker's unit enumeration.
pub(crate) fn planned_templates_for_map(
    pack: &Pack,
    boot_desc: Option<&BootDescriptor>,
    map_id: MapId,
    heroes: &[HeroId],
) -> BTreeSet<String> {
    let mut all = BTreeSet::new();
    let map_buckets = pack.map_buckets(map_id.0);
    let mut root_buckets = Vec::new();
    root_buckets.extend_from_slice(pack.plan_buckets(Screen::Boot));
    root_buckets.extend_from_slice(pack.plan_buckets(Screen::MatchCore));
    root_buckets.extend_from_slice(map_buckets);
    for &hero in heroes {
        root_buckets.extend_from_slice(pack.hero_buckets(hero.0));
    }
    let covered_buckets: BTreeSet<BucketId> = pack
        .expand_bucket_requests(&root_buckets, AssetEpoch::new(1))
        .into_iter()
        .map(|r| r.bucket())
        .collect();
    if let Some(desc) = boot_desc {
        if map_buckets.is_empty() {
            // Minimal synthetic pack without cooked maps: prewarm all declared appearances.
            for app in &desc.appearances {
                all.insert(app.name.clone());
            }
        } else {
            for app in &desc.appearances {
                let unit_bids = pack.unit_buckets(TemplateId::named(&app.name));
                if !unit_bids.is_empty() && unit_bids.iter().all(|b| covered_buckets.contains(b)) {
                    all.insert(app.name.clone());
                }
            }
        }
    }
    for &hero in heroes {
        if let Some(def) = dotaoss_core::hero_def(hero) {
            all.insert(def.key.to_owned());
        }
    }
    all
}

pub(crate) struct PlanInputs<'a> {
    pub pack: &'a Pack,
    pub epoch: AssetEpoch,
    pub boot_desc: Option<&'a BootDescriptor>,
    pub phase: Phase,
    pub target_map: Option<MapId>,
    pub preparing_match: bool,
    pub hydrated: &'a hydrate::Hydrated,
    pub active_heroes: &'a BTreeSet<HeroId>,
    pub needed_templates: &'a BTreeSet<String>,
    pub audio_needed_clips: &'a [&'a str],
    /// The effects of the items in sight.
    pub item_effects: &'a [Link<ParticleSet>],
    /// Bundles of sounds that may be heard in this match, and when each is fetched.
    pub sounds: &'a BTreeMap<BucketId, Turn>,
    pub menu_dashboard_mounted: bool,
    pub settings_open: bool,
    pub menu_idle_tier: u8,
    pub showcase_hero: Option<HeroId>,
    /// What a lost GPU held and the next one needs, whichever screen first asked for it.
    pub readmitted: &'a BTreeSet<BucketId>,
    /// Films that are on the screen but not loaded.
    pub films: &'a [Link<SourcePanorama>],
}

/// Build the full residency-independent `blocking` + `prefetch` bucket plan using cooked
/// manifest `ScreenPlan`s and direct `maps`/`heroes`/`units`/`scenes` lookup tables.
pub(crate) fn build_shard_plan(inputs: &PlanInputs<'_>) -> CachedShardPlan {
    let pack = inputs.pack;
    if pack.plans().is_empty() {
        return CachedShardPlan::default();
    }
    let epoch = inputs.epoch;
    let mut blocking_bids: Vec<BucketId> = Vec::new();
    let mut prefetch_bids: Vec<BucketId> = Vec::new();

    let in_match = matches!(
        inputs.phase,
        Phase::Starting | Phase::Playing | Phase::Ended(_)
    );
    let want_match_assets = in_match || inputs.preparing_match;
    let default_map_id = inputs
        .target_map
        .map(|m| m.0)
        .or_else(|| inputs.boot_desc.map(|d| d.primary_map_id))
        .or_else(|| pack.maps().first().map(|m| m.map_id));

    blocking_bids.extend_from_slice(pack.plan_buckets(Screen::Boot));
    blocking_bids.extend(inputs.readmitted);

    if want_match_assets {
        blocking_bids.extend_from_slice(pack.plan_buckets(Screen::MatchCore));
        if let Some(map_id) = default_map_id {
            for &bid in pack.map_buckets(map_id) {
                if pack
                    .buckets()
                    .get(bid.index())
                    .is_some_and(|b| b.role == gemdota2_assets::BucketRole::UnitsNeutrals)
                {
                    prefetch_bids.push(bid);
                } else {
                    blocking_bids.push(bid);
                }
            }
        }
        for &hero in inputs.active_heroes {
            blocking_bids.extend_from_slice(pack.hero_buckets(hero.0));
        }
        for tpl in inputs.needed_templates {
            blocking_bids.extend_from_slice(pack.unit_buckets(TemplateId::named(tpl)));
        }
        if inputs.settings_open {
            blocking_bids.extend_from_slice(pack.plan_buckets(Screen::Settings));
        } else {
            prefetch_bids.extend_from_slice(pack.plan_buckets(Screen::Settings));
        }
    } else if inputs.phase == Phase::Selecting {
        // Slim Selection blocks on Boot+Menu+HudIcons (NOT MatchCore); warm MatchCore + map +
        // picked heroes asynchronously in the background while players draft!
        blocking_bids.extend_from_slice(pack.plan_buckets(Screen::Selection));
        prefetch_bids.extend_from_slice(pack.plan_buckets(Screen::MatchCore));
        if inputs.settings_open {
            blocking_bids.extend_from_slice(pack.plan_buckets(Screen::Settings));
        } else {
            prefetch_bids.extend_from_slice(pack.plan_buckets(Screen::Settings));
        }
        if let Some(map_id) = default_map_id {
            prefetch_bids.extend_from_slice(pack.map_buckets(map_id));
        }
        for &hero in inputs.active_heroes {
            prefetch_bids.extend_from_slice(pack.hero_buckets(hero.0));
        }
    } else {
        blocking_bids.extend_from_slice(pack.plan_buckets(Screen::Menu));
        if inputs.settings_open {
            blocking_bids.extend_from_slice(pack.plan_buckets(Screen::Settings));
        }
        if let Some(hero) = inputs.showcase_hero {
            blocking_bids.extend_from_slice(pack.hero_buckets(hero.0));
            blocking_bids.extend_from_slice(pack.plan_buckets(Screen::HudIcons));
            blocking_bids
                .extend_from_slice(pack.scene_buckets(gemdota2_assets::HERO_LOADOUT_SCENE_BUCKET));
        }
        if inputs.menu_dashboard_mounted {
            // Prefetch Settings before HudIcons: the user can open Settings immediately from the
            // Main Menu, while HudIcons is only needed once entering Draft or Match.
            if !inputs.settings_open {
                prefetch_bids.extend_from_slice(pack.plan_buckets(Screen::Settings));
            }
            prefetch_bids.extend_from_slice(pack.plan_buckets(Screen::HudIcons));
            // Tiered idle background prefetch while idling on Main Menu (>= 10 steady frames for
            // MatchCore, >= 30 steady frames for Demo map); immediately preempted by Priority::Blocking
            // when the player launches any match, and never triggered during immediate Play clicks.
            if inputs.menu_idle_tier >= 1 {
                prefetch_bids.extend_from_slice(pack.plan_buckets(Screen::MatchCore));
            }
            if inputs.menu_idle_tier >= 2 {
                let demo_bids = pack.map_buckets(dotaoss_core::DEMO_ID.0);
                if !demo_bids.is_empty() {
                    prefetch_bids.extend_from_slice(demo_bids);
                } else if let Some(map_id) = default_map_id {
                    prefetch_bids.extend_from_slice(pack.map_buckets(map_id));
                }
            }
        }
    }

    if inputs.hydrated.fallback_fonts_requested {
        blocking_bids.extend_from_slice(pack.plan_buckets(Screen::FallbackFonts));
    }

    for scene_name in &inputs.hydrated.needed_scene_worlds {
        blocking_bids.extend_from_slice(pack.scene_buckets(scene_name));
    }
    for path in &inputs.hydrated.needed_ui_particles {
        if let Some(bid) = pack.ui_particle_bucket(path) {
            blocking_bids.push(bid);
        }
    }
    for scene_name in &inputs.hydrated.hud_scene_worlds {
        prefetch_bids.extend_from_slice(pack.scene_buckets(scene_name));
    }
    for path in &inputs.hydrated.hud_ui_particles {
        if let Some(bid) = pack.ui_particle_bucket(path) {
            prefetch_bids.push(bid);
        }
    }

    let mut blocking_map: BTreeMap<usize, Request> = pack
        .expand_bucket_requests(&blocking_bids, epoch)
        .into_iter()
        .map(|r| (r.ordinal(), r))
        .collect();

    for &link in &inputs.hydrated.pending_ui_textures {
        push_link(pack, epoch, link, &mut blocking_map);
    }

    let mut prefetch_map: BTreeMap<usize, Request> = if inputs.preparing_match && !in_match {
        // Never let background prefetch (e.g. UnitsNeutrals / Settings / optional HUD scenes)
        // compete with blocking transition workers or main-thread bundle admission before
        // Phase::Playing commits; prefetch resumes immediately on the first Playing frame.
        BTreeMap::new()
    } else {
        pack.expand_bucket_requests(&prefetch_bids, epoch)
            .into_iter()
            .map(|r| (r.ordinal(), r))
            .collect()
    };

    // Audio voice/event clips stream as Prefetch so a menu/selection voice line NEVER drags
    // an entire hero bucket (up to 96 MiB) into a blocking screen barrier.
    let mut awaited: BTreeMap<usize, Request> = BTreeMap::new();
    if !(inputs.preparing_match && !in_match) {
        for link in crate::audio::sound_links(inputs.audio_needed_clips) {
            push_link(pack, epoch, link, &mut awaited);
        }
        for &film in inputs.films {
            push_link(pack, epoch, film, &mut awaited);
        }
        for &link in inputs.item_effects {
            push_link(pack, epoch, link, &mut awaited);
        }
        prefetch_map.extend(&awaited);
        // The library names each bundle it wants. Rules alone must not bring all their lines.
        let bundle = |&id: &BucketId| pack.request_for_bucket(id, epoch);
        for request in inputs.sounds.keys().filter_map(bundle) {
            prefetch_map.insert(request.ordinal(), request);
        }
    }

    for ord in blocking_map.keys() {
        prefetch_map.remove(ord);
    }
    // Order blocking requests for maximum worker ↔ main-thread overlap:
    // 0: Boot, 1: HudIcons + MatchDescriptor, 2: MatchCore buckets depended on by 3D/map/unit/hero
    // buckets, 3: Map* (chunked world upload + flush_completed_world behind Hero decode),
    // 4: Hero (heavy SequenceGraph rig builds + actor uploads), 5: Units*, 6: leaf MatchCore
    // buckets (audio/particles with minimal main-thread work, decoded last while rigs/models land).
    let match_desc_ord = pack
        .match_descriptor_key()
        .and_then(|k| pack.request(k, epoch))
        .map(|r| r.ordinal());
    let mut required_before_3d: BTreeSet<usize> = BTreeSet::new();
    let mut required_before_map: BTreeSet<usize> = BTreeSet::new();
    for &ord in blocking_map.keys() {
        if let Some(bucket) = pack.buckets().get(ord) {
            if matches!(
                bucket.role,
                gemdota2_assets::BucketRole::MapCommon
                    | gemdota2_assets::BucketRole::MapDemo
                    | gemdota2_assets::BucketRole::MapDota
            ) {
                for &dep in &bucket.deps {
                    required_before_map.insert(dep.index());
                    required_before_3d.insert(dep.index());
                }
            } else if matches!(
                bucket.role,
                gemdota2_assets::BucketRole::UnitsCommon
                    | gemdota2_assets::BucketRole::UnitsLane
                    | gemdota2_assets::BucketRole::UnitsRoshan
                    | gemdota2_assets::BucketRole::Hero
            ) {
                for &dep in &bucket.deps {
                    required_before_3d.insert(dep.index());
                }
            }
        }
    }
    let bucket_stage = |ord: usize| -> u8 {
        if Some(ord) == match_desc_ord {
            return 1;
        }
        match pack.buckets().get(ord).map(|b| b.role) {
            Some(gemdota2_assets::BucketRole::Boot) => 0,
            Some(gemdota2_assets::BucketRole::HudIcons) => 1,
            Some(gemdota2_assets::BucketRole::Menu | gemdota2_assets::BucketRole::Settings) => 2,
            Some(gemdota2_assets::BucketRole::MatchCore) => {
                if required_before_3d.contains(&ord) {
                    2
                } else {
                    6
                }
            }
            Some(
                gemdota2_assets::BucketRole::UnitsCommon
                | gemdota2_assets::BucketRole::UnitsLane
                | gemdota2_assets::BucketRole::UnitsRoshan,
            ) => {
                if required_before_map.contains(&ord) {
                    2
                } else {
                    5
                }
            }
            Some(
                gemdota2_assets::BucketRole::MapCommon
                | gemdota2_assets::BucketRole::MapDemo
                | gemdota2_assets::BucketRole::MapDota,
            ) => 3,
            Some(gemdota2_assets::BucketRole::Hero | gemdota2_assets::BucketRole::HeroShared) => 4,
            _ => 6,
        }
    };
    let mut blocking: Vec<Request> = blocking_map.into_values().collect();
    blocking.sort_by_key(|r| (bucket_stage(r.ordinal()), r.ordinal()));
    // What a queued cue starts with comes before all that may be needed at some time.
    let mut prefetch: Vec<Request> = prefetch_map.into_values().collect();
    let turn = |r: &Request| {
        inputs
            .sounds
            .get(&r.bucket())
            .copied()
            .unwrap_or(Turn::Rest)
    };
    prefetch.sort_by_key(|r| {
        let awaited = awaited.contains_key(&r.ordinal());
        (!awaited, turn(r), r.ordinal())
    });
    CachedShardPlan { blocking, prefetch }
}

fn push_key<T: Asset>(
    pack: &Pack,
    epoch: AssetEpoch,
    key: AssetKey<T>,
    out: &mut BTreeMap<usize, Request>,
) {
    if let Ok(reqs) = pack.closure(key, epoch) {
        for req in reqs {
            out.entry(req.ordinal()).or_insert(req);
        }
    }
}

fn push_link<T: Asset>(
    pack: &Pack,
    epoch: AssetEpoch,
    link: Link<T>,
    out: &mut BTreeMap<usize, Request>,
) {
    if let Some(key) = pack.key(link) {
        push_key(pack, epoch, key, out);
    }
}
