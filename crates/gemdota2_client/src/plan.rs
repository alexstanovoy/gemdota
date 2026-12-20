//! Pack v13 bucket plan derivation and residency-independent plan caching.
//!
//! Partitioned Pack v13 stores carry cooked closed [`ScreenPlan`]s and direct lookup tables
//! (`maps`, `heroes`, `units`, `scenes`, `ui_particles`) in their manifest, eliminating
//! ad-hoc shard hunting, icon over-blocking, and second-wave shard requests.
//! Minimal synthetic test packs without cooked plans fall back cleanly to graph closures.
use crate::hydrate;
use dotaoss_proto::{AbilityId, HeroId, MapId, Team};
use gemdota2_assets::{
    Appearance, Asset, AssetKey, Assets, BootDescriptor, BucketId, Epoch as AssetEpoch, Link,
    MatchDescriptor, Pack, Request, Screen, SoundBank, SourceMap, SourcePanorama, SourceSound,
    TemplateId, World,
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
    pub requested_templates_rev: u64,
    pub lobby_heroes_digest: [u8; 32],
    pub hud_links_rev: u64,
    pub has_boot_descriptor: bool,
    pub has_match_descriptor: bool,
    pub compiled_audio_ready: bool,
    pub fallback_fonts_requested: bool,
    pub audio_needed_digest: [u8; 32],
    pub menu_dashboard_mounted: bool,
    pub settings_open: bool,
}

/// Cached full bucket plan split into critical-path (`blocking`) and background (`prefetch`)
/// requests, independent of `residency_version`.
#[derive(Clone, Default)]
pub(crate) struct CachedShardPlan {
    pub blocking: Vec<Request>,
    pub prefetch: Vec<Request>,
}

impl CachedShardPlan {
    pub(crate) fn pending_blocking(&self, pack: &Pack, assets: &Assets) -> Vec<Request> {
        if assets.census().pending == 0 {
            return Vec::new();
        }
        self.blocking
            .iter()
            .copied()
            .filter(|&req| assets.is_request_pending(pack, req))
            .collect()
    }

    pub(crate) fn pending_prefetch(&self, pack: &Pack, assets: &Assets) -> Vec<Request> {
        if assets.census().pending == 0 {
            return Vec::new();
        }
        self.prefetch
            .iter()
            .copied()
            .filter(|&req| assets.is_request_pending(pack, req))
            .collect()
    }

    pub(crate) fn blocking_progress(&self, pack: &Pack, assets: &Assets) -> (u32, u32) {
        let total = self.blocking.len() as u32;
        if assets.census().pending == 0 {
            return (total, total);
        }
        let pending = self
            .blocking
            .iter()
            .filter(|&&req| assets.is_request_pending(pack, req))
            .count() as u32;
        (total.saturating_sub(pending), total)
    }

    pub(crate) fn contains_blocking_ordinal(&self, ordinal: usize) -> bool {
        self.blocking
            .binary_search_by_key(&ordinal, |r| r.ordinal())
            .is_ok()
    }
}

/// Derive the closed set of spawnable unit/structure/neutral/objective template keys for `map_id`
/// and picked `heroes` strictly from `dotaoss_core` game data (zero string heuristics).
pub(crate) fn map_spawnable_templates(map_id: MapId, heroes: &[HeroId]) -> BTreeSet<String> {
    let mut names = BTreeSet::new();
    let map = dotaoss_core::map_of(map_id);
    for &(lane, tier, _) in map.radiant_towers {
        if let Some(key) = dotaoss_core::tower_key(Team::Radiant, lane, tier) {
            names.insert(key.to_owned());
        }
    }
    for &(lane, tier, _) in map.dire_towers {
        if let Some(key) = dotaoss_core::tower_key(Team::Dire, lane, tier) {
            names.insert(key.to_owned());
        }
    }
    for &(lane, ranged, _) in map.barracks[0] {
        if let Some(key) = dotaoss_core::barracks_key(Team::Radiant, lane, ranged) {
            names.insert(key.to_owned());
        }
    }
    for &(lane, ranged, _) in map.barracks[1] {
        if let Some(key) = dotaoss_core::barracks_key(Team::Dire, lane, ranged) {
            names.insert(key.to_owned());
        }
    }

    let insert_teams =
        |names: &mut BTreeSet<String>, def: &dotaoss_core::UnitDef, teams: &[Team]| {
            for &team in teams {
                if let Some(key) = dotaoss_core::template_key(def, team) {
                    names.insert(key.to_owned());
                }
            }
        };

    if map.ancients[0].is_some() {
        insert_teams(&mut names, &dotaoss_core::RADIANT_ANCIENT, &[Team::Radiant]);
    }
    if map.ancients[1].is_some() {
        insert_teams(&mut names, &dotaoss_core::DIRE_ANCIENT, &[Team::Dire]);
    }
    insert_teams(&mut names, &dotaoss_core::FOUNTAIN, &[Team::Radiant]);
    insert_teams(&mut names, &dotaoss_core::DIRE_FOUNTAIN, &[Team::Dire]);
    if !map.fillers[0].is_empty() {
        insert_teams(&mut names, &dotaoss_core::FILLER, &[Team::Radiant]);
    }
    if !map.fillers[1].is_empty() {
        insert_teams(&mut names, &dotaoss_core::FILLER, &[Team::Dire]);
    }

    let both_sides = [Team::Radiant, Team::Dire];
    if map.lanes > 0 {
        for def in [
            &dotaoss_core::MELEE_CREEP,
            &dotaoss_core::RANGED_CREEP,
            &dotaoss_core::SIEGE_CREEP,
            &dotaoss_core::FLAGBEARER_CREEP,
        ] {
            insert_teams(&mut names, def, &both_sides);
        }
        if !map.barracks[0].is_empty() || !map.barracks[1].is_empty() {
            for def in [
                &dotaoss_core::SUPER_MELEE_CREEP,
                &dotaoss_core::SUPER_RANGED_CREEP,
                &dotaoss_core::SUPER_SIEGE_CREEP,
                &dotaoss_core::SUPER_FLAGBEARER_CREEP,
                &dotaoss_core::MEGA_MELEE_CREEP,
                &dotaoss_core::MEGA_RANGED_CREEP,
                &dotaoss_core::MEGA_SIEGE_CREEP,
                &dotaoss_core::MEGA_FLAGBEARER_CREEP,
            ] {
                insert_teams(&mut names, def, &both_sides);
            }
        }
    }

    for camp in map.camps {
        if camp.flooded {
            let max_steps =
                u32::from(camp.evolutions).saturating_mul(dotaoss_core::FLOODED_CREEPS as u32);
            for step in 0..=max_steps {
                for kind in dotaoss_core::flooded_creeps(camp, step) {
                    names.insert(kind.neutral().unit.to_owned());
                }
            }
        } else {
            let mut idx_in_kind = 0u8;
            for roster in &dotaoss_core::ROSTERS {
                if roster.kind != camp.kind {
                    continue;
                }
                idx_in_kind = idx_in_kind.saturating_add(1);
                let in_range = camp.rosters == (0, 0)
                    || (idx_in_kind >= camp.rosters.0 && idx_in_kind <= camp.rosters.1);
                if in_range {
                    for &kind in roster.creeps {
                        names.insert(kind.neutral().unit.to_owned());
                    }
                }
            }
        }
    }

    for lair in map.lairs {
        names.insert(lair.neutral.neutral().unit.to_owned());
    }
    if map.tormentor_chasms.is_some() {
        insert_teams(&mut names, &dotaoss_core::TORMENTOR, &[Team::Neutral]);
    }
    if !map.outposts.is_empty() {
        insert_teams(
            &mut names,
            &dotaoss_core::OUTPOST,
            &[Team::Radiant, Team::Dire, Team::Neutral],
        );
    }
    if !map.watchers.is_empty() {
        insert_teams(
            &mut names,
            &dotaoss_core::WATCHER,
            &[Team::Radiant, Team::Dire, Team::Neutral],
        );
    }
    if !map.shrines.is_empty() {
        insert_teams(
            &mut names,
            &dotaoss_core::SHRINE,
            &[Team::Radiant, Team::Dire, Team::Neutral],
        );
    }
    if !map.lotus_pools.is_empty() {
        insert_teams(&mut names, &dotaoss_core::LOTUS_POOL, &[Team::Neutral]);
    }
    if !map.twin_gates.is_empty() {
        insert_teams(&mut names, &dotaoss_core::TWIN_GATE, &[Team::Neutral]);
    }

    for def in [
        &dotaoss_core::COURIER,
        &dotaoss_core::OBSERVER_WARD,
        &dotaoss_core::SENTRY_WARD,
    ] {
        insert_teams(&mut names, def, &both_sides);
    }
    if map_id == dotaoss_core::DEMO_ID {
        insert_teams(
            &mut names,
            &dotaoss_core::TARGET_DUMMY,
            &[Team::Dire, Team::Neutral],
        );
    }
    for &hero in heroes {
        if let Some(def) = dotaoss_core::hero_def(hero) {
            names.insert(def.key.to_owned());
        }
    }
    names
}

pub(crate) struct PlanInputs<'a> {
    pub pack: &'a Pack,
    pub epoch: AssetEpoch,
    pub boot_desc: Option<&'a BootDescriptor>,
    pub match_desc: Option<&'a MatchDescriptor>,
    pub phase: Phase,
    pub target_map: Option<MapId>,
    pub preparing_match: bool,
    pub hydrated: &'a hydrate::Hydrated,
    pub active_heroes: &'a BTreeSet<HeroId>,
    pub active_abilities: &'a BTreeSet<AbilityId>,
    pub needed_templates: &'a BTreeSet<String>,
    pub audio_needed_clips: &'a [&'a str],
    pub menu_dashboard_mounted: bool,
    pub settings_open: bool,
}

/// Build the full residency-independent `blocking` + `prefetch` bucket plan for `inputs`.
pub(crate) fn build_shard_plan(inputs: &PlanInputs<'_>) -> CachedShardPlan {
    if !inputs.pack.plans().is_empty() {
        return build_cooked_bucket_plan(inputs);
    }
    build_synthetic_fallback_plan(inputs)
}

/// Fast Pack v13 path using cooked manifest `ScreenPlan`s and direct `maps`/`heroes`/`units`/`scenes`
/// bucket tables (O(buckets), zero icon over-blocking, zero second-wave shard hunts).
fn build_cooked_bucket_plan(inputs: &PlanInputs<'_>) -> CachedShardPlan {
    let pack = inputs.pack;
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

    if want_match_assets {
        blocking_bids.extend_from_slice(pack.plan_buckets(Screen::MatchCore));
        if let Some(map_id) = default_map_id {
            blocking_bids.extend_from_slice(pack.map_buckets(map_id));
        }
        for &hero in inputs.active_heroes {
            blocking_bids.extend_from_slice(pack.hero_buckets(hero.0));
        }
        for tpl in inputs.needed_templates {
            if let Some(bid) = pack.unit_bucket(TemplateId::named(tpl)) {
                blocking_bids.push(bid);
            }
        }
        if inputs.settings_open {
            blocking_bids.extend_from_slice(pack.plan_buckets(Screen::Settings));
        } else {
            prefetch_bids.extend_from_slice(pack.plan_buckets(Screen::Settings));
        }
    } else if inputs.phase == Phase::Selecting {
        blocking_bids.extend_from_slice(pack.plan_buckets(Screen::Selection));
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
        if inputs.menu_dashboard_mounted {
            prefetch_bids.extend_from_slice(pack.plan_buckets(Screen::HudIcons));
            if !inputs.settings_open {
                prefetch_bids.extend_from_slice(pack.plan_buckets(Screen::Settings));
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

    let mut blocking_map: BTreeMap<usize, Request> = pack
        .expand_bucket_requests(&blocking_bids, epoch)
        .into_iter()
        .map(|r| (r.ordinal(), r))
        .collect();

    // Safety net for any dynamically requested audio clip or UI texture outside active screen plans.
    for &link in &inputs.hydrated.pending_ui_textures {
        push_link(pack, epoch, link, &mut blocking_map);
    }
    for path in inputs.audio_needed_clips {
        if let Ok(link) =
            Link::<SourceSound>::sound(path).or_else(|_| Link::<SourceSound>::sound_file(path))
        {
            push_link(pack, epoch, link, &mut blocking_map);
        }
    }

    let mut prefetch_map: BTreeMap<usize, Request> = pack
        .expand_bucket_requests(&prefetch_bids, epoch)
        .into_iter()
        .map(|r| (r.ordinal(), r))
        .collect();
    for ord in blocking_map.keys() {
        prefetch_map.remove(ord);
    }
    CachedShardPlan {
        blocking: blocking_map.into_values().collect(),
        prefetch: prefetch_map.into_values().collect(),
    }
}

/// Fallback closure-based planner for minimal synthetic packs created via `Writer::finish()`
/// without cooked `ScreenPlan`s.
fn build_synthetic_fallback_plan(inputs: &PlanInputs<'_>) -> CachedShardPlan {
    let mut blocking: BTreeMap<usize, Request> = BTreeMap::new();
    let pack = inputs.pack;
    let epoch = inputs.epoch;

    if let Some(k) = pack.boot_descriptor_key() {
        push_key(pack, epoch, k, &mut blocking);
    }
    if let Some(k) = pack.match_descriptor_key() {
        push_key(pack, epoch, k, &mut blocking);
    }
    for key in pack.keys::<SourcePanorama>() {
        push_key(pack, epoch, key, &mut blocking);
    }
    for key in pack.keys::<SoundBank>() {
        push_key(pack, epoch, key, &mut blocking);
    }
    for &link in inputs
        .hydrated
        .hud_texture_links
        .iter()
        .chain(&inputs.hydrated.menu_texture_links)
        .chain(inputs.hydrated.hud_image_links.values())
        .chain(&inputs.hydrated.pending_ui_textures)
    {
        push_link(pack, epoch, link, &mut blocking);
    }
    let in_match = matches!(
        inputs.phase,
        Phase::Starting | Phase::Playing | Phase::Ended(_)
    );
    let want_match_assets = in_match || inputs.preparing_match;
    if want_match_assets || inputs.boot_desc.is_none() {
        for key in pack.keys::<SourceMap>() {
            push_key(pack, epoch, key, &mut blocking);
        }
        for key in pack.keys::<World>() {
            push_key(pack, epoch, key, &mut blocking);
        }
        for key in pack.keys::<Appearance>() {
            push_key(pack, epoch, key, &mut blocking);
        }
    }
    if let Some(md) = inputs.match_desc {
        for ab in &md.ability_particles {
            push_link(pack, epoch, ab.set, &mut blocking);
        }
        for sel in &md.selection_particles {
            push_link(pack, epoch, sel.set, &mut blocking);
        }
        for icon in &md.ability_icons {
            push_link(pack, epoch, icon.texture, &mut blocking);
        }
        for icon in &md.item_icons {
            push_link(pack, epoch, icon.texture, &mut blocking);
        }
    }
    for path in inputs.audio_needed_clips {
        if let Ok(link) =
            Link::<SourceSound>::sound(path).or_else(|_| Link::<SourceSound>::sound_file(path))
        {
            push_link(pack, epoch, link, &mut blocking);
        }
    }
    let _ = (inputs.active_abilities, inputs.needed_templates);
    CachedShardPlan {
        blocking: blocking.into_values().collect(),
        prefetch: Vec::new(),
    }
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
