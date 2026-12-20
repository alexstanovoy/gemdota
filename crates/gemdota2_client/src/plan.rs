//! Closed, data-driven shard plan derivation and residency-independent plan caching.
//!
//! All spawnable map templates are derived strictly from `dotaoss_core::MapDef`,
//! `dotaoss_core::ROSTERS`, `dotaoss_core::flooded_creeps`, and objective `UnitDef`s
//! with zero hardcoded entity strings or fuzzy substring matching.
use crate::hydrate;
use dotaoss_proto::{AbilityId, HeroId, MapId, Team};
use gemdota2_assets::{
    Appearance, Asset, AssetKey, Assets, Descriptor, Epoch as AssetEpoch, Link, Pack, Request,
    SoundBank, SourceMap, SourcePanorama, SourceSound, Texture, World,
};
use gemdota2_engine::api::Phase;
use std::collections::{BTreeMap, BTreeSet};

/// Residency-independent cache key for the full closed shard plan.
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
    pub has_descriptor: bool,
    pub compiled_audio_ready: bool,
    pub fallback_fonts_requested: bool,
    pub audio_needed_digest: [u8; 32],
    pub menu_dashboard_mounted: bool,
}

/// Cached full shard plan split into critical-path (`blocking`) and background (`prefetch`)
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
    pub desc: Option<&'a Descriptor>,
    pub phase: Phase,
    pub target_map: Option<MapId>,
    pub preparing_match: bool,
    pub hydrated: &'a hydrate::Hydrated,
    pub active_heroes: &'a BTreeSet<HeroId>,
    pub active_abilities: &'a BTreeSet<AbilityId>,
    pub needed_templates: &'a BTreeSet<String>,
    pub audio_needed_clips: &'a [&'a str],
    pub menu_dashboard_mounted: bool,
}

/// Build the full residency-independent `blocking` + `prefetch` shard plan for `inputs`.
pub(crate) fn build_shard_plan(inputs: &PlanInputs<'_>) -> CachedShardPlan {
    let mut blocking: BTreeMap<usize, Request> = BTreeMap::new();
    let mut prefetch: BTreeMap<usize, Request> = BTreeMap::new();
    let pack = inputs.pack;
    let epoch = inputs.epoch;

    push_core_ui_and_audio(inputs, &mut blocking);

    let in_match = matches!(
        inputs.phase,
        Phase::Starting | Phase::Playing | Phase::Ended(_)
    );
    let want_match_assets = in_match || inputs.preparing_match;

    if let Some(desc) = inputs.desc {
        if let Some(bank) = desc.sound_bank {
            push_link(pack, epoch, bank, &mut blocking);
        }
        push_hero_and_ability_icons(
            inputs,
            desc,
            want_match_assets,
            &mut blocking,
            &mut prefetch,
        );
        push_active_ui_scenes(inputs, desc, &mut blocking);

        if want_match_assets {
            push_match_closure(
                &MatchClosureArgs {
                    pack,
                    epoch,
                    desc,
                    target_map: inputs.target_map,
                    compiled_audio: inputs.hydrated.compiled_audio.as_deref(),
                    active_heroes: inputs.active_heroes,
                    active_abilities: inputs.active_abilities,
                    templates: inputs.needed_templates,
                },
                &mut blocking,
            );
        } else if inputs.phase == Phase::Selecting {
            // Prefetch primary map + lobby heroes off the critical path during Hero Pick (P0-2).
            let prefetch_map = inputs.target_map.unwrap_or(MapId(desc.primary_map_id));
            let picked: Vec<HeroId> = inputs.active_heroes.iter().copied().collect();
            let planned = map_spawnable_templates(prefetch_map, &picked);
            push_match_closure(
                &MatchClosureArgs {
                    pack,
                    epoch,
                    desc,
                    target_map: Some(prefetch_map),
                    compiled_audio: inputs.hydrated.compiled_audio.as_deref(),
                    active_heroes: inputs.active_heroes,
                    active_abilities: inputs.active_abilities,
                    templates: &planned,
                },
                &mut prefetch,
            );
        }

        for path in inputs.audio_needed_clips {
            if let Ok(link) =
                Link::<SourceSound>::sound(path).or_else(|_| Link::<SourceSound>::sound_file(path))
            {
                push_link(pack, epoch, link, &mut blocking);
            }
        }
        push_appearances(pack, epoch, desc, inputs.needed_templates, &mut blocking);
    } else {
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

    // Remove any shard already in `blocking` from `prefetch`.
    for ord in blocking.keys() {
        prefetch.remove(ord);
    }
    CachedShardPlan {
        blocking: blocking.into_values().collect(),
        prefetch: prefetch.into_values().collect(),
    }
}

fn push_core_ui_and_audio(inputs: &PlanInputs<'_>, out: &mut BTreeMap<usize, Request>) {
    let pack = inputs.pack;
    let epoch = inputs.epoch;
    let deferred_font_keys: BTreeSet<AssetKey<SourcePanorama>> = inputs
        .desc
        .filter(|d| {
            !inputs.hydrated.fallback_fonts_requested
                && d.fonts.iter().any(|p| !hydrate::is_fallback_font_path(p))
        })
        .map(|d| {
            d.fonts
                .iter()
                .filter(|p| hydrate::is_fallback_font_path(p))
                .filter_map(|p| {
                    Link::<SourcePanorama>::panorama_file(p)
                        .ok()
                        .and_then(|l| pack.key(l))
                })
                .collect()
        })
        .unwrap_or_default();
    for key in pack.keys::<SourcePanorama>() {
        if !deferred_font_keys.contains(&key) {
            push_key(pack, epoch, key, out);
        }
    }
    for key in pack.keys::<SoundBank>() {
        push_key(pack, epoch, key, out);
    }
    for &link in inputs
        .hydrated
        .hud_texture_links
        .iter()
        .chain(&inputs.hydrated.menu_texture_links)
        .chain(inputs.hydrated.hud_image_links.values())
        .chain(&inputs.hydrated.pending_ui_textures)
    {
        push_link(pack, epoch, link, out);
    }
}

fn push_hero_and_ability_icons(
    inputs: &PlanInputs<'_>,
    desc: &Descriptor,
    want_match_assets: bool,
    blocking: &mut BTreeMap<usize, Request>,
    prefetch: &mut BTreeMap<usize, Request>,
) {
    let pack = inputs.pack;
    let epoch = inputs.epoch;
    let prefetch_selection = !want_match_assets
        && inputs.menu_dashboard_mounted
        && matches!(
            inputs.phase,
            Phase::Offline | Phase::Connecting | Phase::Lobby
        );
    for h in &desc.hud_art.heroes {
        if want_match_assets {
            for tex in [h.portrait, h.selection_portrait, h.minimap_icon]
                .into_iter()
                .flatten()
            {
                push_link(pack, epoch, tex, blocking);
            }
        } else {
            if let Some(tex) = h.selection_portrait.or(h.portrait) {
                push_link(pack, epoch, tex, blocking);
            }
            if inputs.phase == Phase::Selecting {
                if let Some(tex) = h.minimap_icon {
                    push_link(pack, epoch, tex, blocking);
                }
            } else if prefetch_selection && let Some(tex) = h.minimap_icon {
                push_link(pack, epoch, tex, prefetch);
            }
        }
    }
    if inputs.phase == Phase::Selecting || want_match_assets {
        for icon in &desc.hud_art.abilities {
            push_link(pack, epoch, icon.texture, blocking);
        }
    } else if prefetch_selection {
        for icon in &desc.hud_art.abilities {
            push_link(pack, epoch, icon.texture, prefetch);
        }
    }
}

fn push_active_ui_scenes(
    inputs: &PlanInputs<'_>,
    desc: &Descriptor,
    out: &mut BTreeMap<usize, Request>,
) {
    let pack = inputs.pack;
    let epoch = inputs.epoch;
    if !inputs.hydrated.needed_scene_worlds.is_empty() {
        for sw in &desc.scene_worlds {
            if inputs
                .hydrated
                .needed_scene_worlds
                .iter()
                .any(|n| n.eq_ignore_ascii_case(&sw.name))
            {
                push_link(pack, epoch, sw.world, out);
                for em in &sw.particles {
                    push_link(pack, epoch, em.set, out);
                }
            }
        }
    }
    if !inputs.hydrated.needed_ui_particles.is_empty() {
        for p in &desc.ui_particles {
            if inputs
                .hydrated
                .needed_ui_particles
                .iter()
                .any(|n| n.eq_ignore_ascii_case(&p.path))
            {
                push_link(pack, epoch, p.set, out);
            }
        }
    }
}

struct MatchClosureArgs<'a> {
    pack: &'a Pack,
    epoch: AssetEpoch,
    desc: &'a Descriptor,
    target_map: Option<MapId>,
    compiled_audio: Option<&'a hydrate::CompiledAudio>,
    active_heroes: &'a BTreeSet<HeroId>,
    active_abilities: &'a BTreeSet<AbilityId>,
    templates: &'a BTreeSet<String>,
}

fn push_match_closure(args: &MatchClosureArgs<'_>, out: &mut BTreeMap<usize, Request>) {
    let MatchClosureArgs {
        pack,
        epoch,
        desc,
        target_map,
        compiled_audio,
        active_heroes,
        active_abilities,
        templates,
    } = *args;
    let active_assets = hydrate::active_map_assets(Some(desc), target_map);
    if let Some(minimap) = active_assets
        .as_ref()
        .and_then(|m| m.minimap)
        .or(desc.hud_art.minimap)
    {
        push_link(pack, epoch, minimap, out);
    }
    for tex in [
        desc.hud_art.minimap_art.tower,
        desc.hud_art.minimap_art.barracks,
        desc.hud_art.minimap_art.ancient,
        desc.hud_art.minimap_art.building,
        desc.hud_art.minimap_art.ward_obs,
        desc.hud_art.minimap_art.ward_sentry,
        desc.hud_art.minimap_art.courier,
        desc.hud_art.minimap_art.rune,
        desc.hud_art.minimap_art.ping,
    ]
    .into_iter()
    .flatten()
    {
        push_link(pack, epoch, tex, out);
    }
    for path in [
        gemdota2_assets::dota_7029_constants::CREEP_HEALTHBAR_BG_PATH,
        gemdota2_assets::dota_7029_constants::CREEP_HEALTHBAR_FG_PATH,
        gemdota2_assets::dota_7029_constants::WORLD_HEALTHBAR_SHEET_PATH,
        gemdota2_assets::dota_7029_constants::MAP_RULE_FOUNTAIN_ICON_PATH,
        gemdota2_assets::dota_7029_constants::MAP_RULE_TOWER_GUARD_ICON_PATH,
        gemdota2_assets::dota_7029_constants::MAP_RULE_BACKDOOR_ICON_PATH,
        gemdota2_assets::dota_7029_constants::MAP_RULE_FORTIFIED_ICON_PATH,
        gemdota2_assets::dota_7029_constants::MAP_RULE_OUTPOST_ICON_PATH,
        gemdota2_assets::dota_7029_constants::INNATE_ABILITY_ICON_PATH,
    ] {
        if let Ok(link) = Link::<Texture>::interface_texture(path) {
            push_link(pack, epoch, link, out);
        }
    }
    for icon in &desc.hud_art.items {
        push_link(pack, epoch, icon.texture, out);
    }
    if let Some(bg) = desc
        .default_portrait
        .as_ref()
        .and_then(|p| p.background.as_ref())
    {
        push_link(pack, epoch, bg.material, out);
    }
    // World closure brings strictly this map's `World` + `WorldChunk`s + `SourceMap` tiles (P2-7).
    if let Some(world) = active_assets.as_ref().map(|m| m.world) {
        push_link(pack, epoch, world, out);
    }
    if let Some(flow) = active_assets.as_ref().and_then(|m| m.water_flow) {
        push_link(pack, epoch, flow, out);
    }
    for sel in &desc.selection_particles {
        push_link(pack, epoch, sel.set, out);
    }
    if !active_abilities.is_empty() {
        let active_ability_keys: BTreeSet<&'static str> = active_abilities
            .iter()
            .filter_map(|&ab| dotaoss_core::ability_def(ab).map(|d| d.key))
            .collect();
        for ab in &desc.ability_particles {
            if active_ability_keys.contains(ab.ability.as_str()) {
                push_link(pack, epoch, ab.set, out);
            }
        }
    }
    for meta in &desc.unit_combat_meta {
        if templates.contains(meta.name.as_str())
            && let Some(set) = meta.projectile_set
        {
            push_link(pack, epoch, set, out);
        }
    }
    if let Some(compiled) = compiled_audio {
        push_planned_sounds(
            pack,
            epoch,
            compiled,
            active_heroes,
            active_abilities,
            templates,
            out,
        );
    }
    push_appearances(pack, epoch, desc, templates, out);
}

fn push_planned_sounds(
    pack: &Pack,
    epoch: AssetEpoch,
    compiled: &hydrate::CompiledAudio,
    active_heroes: &BTreeSet<HeroId>,
    active_abilities: &BTreeSet<AbilityId>,
    templates: &BTreeSet<String>,
    out: &mut BTreeMap<usize, Request>,
) {
    let mut clip_ids = BTreeSet::new();
    let mut add_subject = |subject: &str| {
        for ev_name in compiled.bindings.events_for_subject(subject) {
            if let Some(ev_id) = compiled.catalog.event(ev_name) {
                compiled.catalog.reachable_clips(ev_id, &mut clip_ids);
            }
        }
    };
    for &hero in active_heroes {
        if let Some(def) = dotaoss_core::hero_def(hero) {
            add_subject(def.key);
        }
    }
    for &ab in active_abilities {
        if let Some(def) = dotaoss_core::ability_def(ab) {
            add_subject(def.key);
        }
    }
    for tpl in templates {
        add_subject(tpl);
    }
    for clip_id in clip_ids {
        let path = compiled.catalog.path(clip_id);
        if let Ok(link) =
            Link::<SourceSound>::sound(path).or_else(|_| Link::<SourceSound>::sound_file(path))
        {
            push_link(pack, epoch, link, out);
        }
    }
}

fn push_appearances(
    pack: &Pack,
    epoch: AssetEpoch,
    desc: &Descriptor,
    templates: &BTreeSet<String>,
    out: &mut BTreeMap<usize, Request>,
) {
    for name in templates {
        if let Ok(idx) = desc
            .appearances
            .binary_search_by(|b| b.name.as_str().cmp(name.as_str()))
        {
            push_link(pack, epoch, desc.appearances[idx].appearance, out);
        }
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
