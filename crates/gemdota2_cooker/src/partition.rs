//! Deterministic Pack v13 logical bucket partitioning, sub-bundle splitting,
//! hero shared-asset deduplication, cooked `ScreenPlan` generation, and `G45` audit.
use std::collections::{BTreeMap, BTreeSet};

use dotaoss_proto::{MapId, Team};
use gemdota2_assets::{
    BootDescriptor, BucketId, BucketRole, EncodedStore, HeroBuckets, Id, Link, MapBuckets,
    MatchDescriptor, Pack, PartitionLayout, SceneBuckets, Screen, ScreenPlan, TemplateId,
    UiParticleBucket, UnitBucket, Writer,
};

use crate::{Error, Result};

/// Maximum raw size of a single sub-bundle before splitting into parallel chunks so
/// 4–8 native threads or 4 Web Workers can pipeline fetch/verify/decode cleanly.
pub const SUB_BUNDLE_RAW_TARGET: u64 = 36 << 20;

/// Maximum raw size of a sub-closure shared by 2–3 heroes that is duplicated via `extra`
/// into each hero bucket instead of promoted into `match_core`.
pub const HERO_DUP_MAX_BYTES: u64 = 1 << 20;

/// Per-hero root ownership input collected during `cook_pack`.
#[derive(Clone, Debug, Default)]
pub struct HeroPartitionInput {
    pub hero_id: u16,
    pub slug: String,
    pub template_name: String,
    pub summon_templates: BTreeSet<String>,
    pub roots: BTreeSet<Id>,
}

/// Per-scene world ownership input collected during `cook_pack`.
#[derive(Clone, Debug, Default)]
pub struct ScenePartitionInput {
    pub name: String,
    pub dashboard_reachable: bool,
    pub roots: BTreeSet<Id>,
}

/// Complete logical root ownership map fed into [`build_partition_layout`].
#[derive(Clone, Debug, Default)]
pub struct PartitionRoots {
    pub boot_descriptor: Option<Link<BootDescriptor>>,
    pub match_descriptor: Option<Link<MatchDescriptor>>,
    pub boot: BTreeSet<Id>,
    pub fonts_fallback: BTreeSet<Id>,
    pub menu: BTreeSet<Id>,
    pub settings: BTreeSet<Id>,
    pub hud_icons: BTreeSet<Id>,
    pub ui_extras: BTreeSet<Id>,
    pub match_core: BTreeSet<Id>,
    pub map_demo: BTreeSet<Id>,
    pub map_dota: BTreeSet<Id>,
    /// Map ID -> non-hero spawnable unit template keys derived from `dotaoss_core`.
    pub map_unit_templates: BTreeMap<u16, BTreeSet<String>>,
    /// Non-hero template key -> its appearance + combat projectile roots.
    pub units: BTreeMap<String, BTreeSet<Id>>,
    /// Data-driven unit group classification derived strictly from `dotaoss_core`.
    pub unit_groups: BTreeMap<String, BucketRole>,
    /// Hero ID -> hero ownership roots (appearance, ability particles, projectile, sounds, summons).
    pub heroes: BTreeMap<u16, HeroPartitionInput>,
    /// Scene map name -> scene ownership roots.
    pub scenes: BTreeMap<String, ScenePartitionInput>,
    /// UI particle compiled path -> `(dashboard_reachable, set_id)`.
    pub ui_particles: BTreeMap<String, (bool, Id)>,
}

/// Per-bucket byte and count accounting emitted for `inspect` and Gate `G45`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BucketStats {
    pub id: BucketId,
    pub name: String,
    pub role: BucketRole,
    pub stored_bytes: u64,
    pub raw_bytes: u64,
    pub primary_entries: usize,
    pub extra_entries: usize,
    pub dep_count: usize,
}

/// Cook-time partition quality and `G45` budget summary.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PartitionAudit {
    pub bucket_stats: Vec<BucketStats>,
    pub role_stored_bytes: BTreeMap<BucketRole, u64>,
    pub role_raw_bytes: BTreeMap<BucketRole, u64>,
    pub hero_stored_bytes: BTreeMap<String, u64>,
    pub hero_raw_bytes: BTreeMap<String, u64>,
    pub hero_p50_stored: u64,
    pub hero_max_stored: u64,
    pub hero_max_raw: u64,
    pub orphan_entries: usize,
    pub unreachable_buckets: usize,
    pub cross_hero_dep_edges: usize,
    pub cross_map_dep_edges: usize,
    pub menu_match_bleed_edges: usize,
    /// Numerator / denominator in thousandths (`1000` == exact `1.000x` fetch amplification).
    pub max_fetch_amplification_milli: u64,
}

/// Classify all standard Dota unit templates into logical unit buckets purely from `dotaoss_core`
/// (zero hardcoded unit strings).
#[must_use]
pub fn classify_core_unit_templates() -> BTreeMap<String, BucketRole> {
    let mut groups = BTreeMap::new();
    let both_sides = [Team::Radiant, Team::Dire];
    let all_teams = [Team::Radiant, Team::Dire, Team::Neutral];

    let mark_def = |groups: &mut BTreeMap<String, BucketRole>,
                    def: &dotaoss_core::UnitDef,
                    teams: &[Team],
                    role: BucketRole| {
        for &team in teams {
            if let Some(key) = dotaoss_core::template_key(def, team) {
                groups.insert(key.to_owned(), role);
            }
        }
    };

    // Map-independent common utility & objective structures/units.
    for def in [
        &dotaoss_core::COURIER,
        &dotaoss_core::OBSERVER_WARD,
        &dotaoss_core::SENTRY_WARD,
    ] {
        mark_def(&mut groups, def, &both_sides, BucketRole::UnitsCommon);
    }
    for def in [
        &dotaoss_core::OUTPOST,
        &dotaoss_core::WATCHER,
        &dotaoss_core::SHRINE,
    ] {
        mark_def(&mut groups, def, &all_teams, BucketRole::UnitsCommon);
    }
    for def in [&dotaoss_core::LOTUS_POOL, &dotaoss_core::TWIN_GATE] {
        mark_def(&mut groups, def, &[Team::Neutral], BucketRole::UnitsCommon);
    }
    mark_def(
        &mut groups,
        &dotaoss_core::TARGET_DUMMY,
        &[Team::Dire, Team::Neutral],
        BucketRole::UnitsCommon,
    );

    // Lane creeps & base lane buildings.
    for def in [
        &dotaoss_core::MELEE_CREEP,
        &dotaoss_core::RANGED_CREEP,
        &dotaoss_core::SIEGE_CREEP,
        &dotaoss_core::FLAGBEARER_CREEP,
        &dotaoss_core::SUPER_MELEE_CREEP,
        &dotaoss_core::SUPER_RANGED_CREEP,
        &dotaoss_core::SUPER_SIEGE_CREEP,
        &dotaoss_core::SUPER_FLAGBEARER_CREEP,
        &dotaoss_core::MEGA_MELEE_CREEP,
        &dotaoss_core::MEGA_RANGED_CREEP,
        &dotaoss_core::MEGA_SIEGE_CREEP,
        &dotaoss_core::MEGA_FLAGBEARER_CREEP,
    ] {
        mark_def(&mut groups, def, &both_sides, BucketRole::UnitsLane);
    }
    mark_def(
        &mut groups,
        &dotaoss_core::RADIANT_ANCIENT,
        &[Team::Radiant],
        BucketRole::UnitsLane,
    );
    mark_def(
        &mut groups,
        &dotaoss_core::DIRE_ANCIENT,
        &[Team::Dire],
        BucketRole::UnitsLane,
    );
    mark_def(
        &mut groups,
        &dotaoss_core::FOUNTAIN,
        &[Team::Radiant],
        BucketRole::UnitsLane,
    );
    mark_def(
        &mut groups,
        &dotaoss_core::DIRE_FOUNTAIN,
        &[Team::Dire],
        BucketRole::UnitsLane,
    );
    mark_def(
        &mut groups,
        &dotaoss_core::FILLER,
        &both_sides,
        BucketRole::UnitsLane,
    );

    for map_id in [dotaoss_core::DOTA_ID, dotaoss_core::DEMO_ID] {
        let map = dotaoss_core::map_of(map_id);
        for &(lane, tier, _) in map.radiant_towers {
            if let Some(key) = dotaoss_core::tower_key(Team::Radiant, lane, tier) {
                groups.insert(key.to_owned(), BucketRole::UnitsLane);
            }
        }
        for &(lane, tier, _) in map.dire_towers {
            if let Some(key) = dotaoss_core::tower_key(Team::Dire, lane, tier) {
                groups.insert(key.to_owned(), BucketRole::UnitsLane);
            }
        }
        for &(lane, ranged, _) in map.barracks[0] {
            if let Some(key) = dotaoss_core::barracks_key(Team::Radiant, lane, ranged) {
                groups.insert(key.to_owned(), BucketRole::UnitsLane);
            }
        }
        for &(lane, ranged, _) in map.barracks[1] {
            if let Some(key) = dotaoss_core::barracks_key(Team::Dire, lane, ranged) {
                groups.insert(key.to_owned(), BucketRole::UnitsLane);
            }
        }
        for camp in map.camps {
            if camp.flooded {
                let max_steps =
                    u32::from(camp.evolutions).saturating_mul(dotaoss_core::FLOODED_CREEPS as u32);
                for step in 0..=max_steps {
                    for kind in dotaoss_core::flooded_creeps(camp, step) {
                        groups.insert(kind.neutral().unit.to_owned(), BucketRole::UnitsNeutrals);
                    }
                }
            }
        }
        for lair in map.lairs {
            groups.insert(
                lair.neutral.neutral().unit.to_owned(),
                BucketRole::UnitsRoshan,
            );
        }
    }
    for roster in &dotaoss_core::ROSTERS {
        for &kind in roster.creeps {
            groups.insert(kind.neutral().unit.to_owned(), BucketRole::UnitsNeutrals);
        }
    }
    mark_def(
        &mut groups,
        &dotaoss_core::TORMENTOR,
        &[Team::Neutral],
        BucketRole::UnitsNeutrals,
    );
    groups
}

/// Derive the exact closed set of non-hero spawnable unit template keys for `map_id`
/// strictly from `dotaoss_core::map_of`.
#[must_use]
pub fn map_spawnable_unit_templates(map_id: MapId) -> BTreeSet<String> {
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
    let insert_teams = |out: &mut BTreeSet<String>, def: &dotaoss_core::UnitDef, teams: &[Team]| {
        for &team in teams {
            if let Some(key) = dotaoss_core::template_key(def, team) {
                out.insert(key.to_owned());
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
    names
}

struct GraphView<'a> {
    refs: BTreeMap<Id, &'a [Id]>,
    raw_bytes: BTreeMap<Id, u64>,
}

impl<'a> GraphView<'a> {
    fn from_writer(writer: &'a Writer) -> Self {
        let mut refs = BTreeMap::new();
        let mut raw_bytes = BTreeMap::new();
        for (id, deps) in writer.entries_graph() {
            if let Some(deps) = deps {
                refs.insert(id, deps);
                raw_bytes.insert(id, writer.entry_raw_bytes(id).unwrap_or(0));
            }
        }
        Self { refs, raw_bytes }
    }

    fn closure_excluding(
        &self,
        seeds: impl IntoIterator<Item = Id>,
        excluded: &BTreeSet<Id>,
    ) -> BTreeSet<Id> {
        let mut visited = BTreeSet::new();
        let mut stack: Vec<Id> = Vec::new();
        for id in seeds {
            if self.refs.contains_key(&id) && !excluded.contains(&id) && visited.insert(id) {
                stack.push(id);
            }
        }
        while let Some(id) = stack.pop() {
            if let Some(&deps) = self.refs.get(&id) {
                for &dep in deps {
                    if self.refs.contains_key(&dep)
                        && !excluded.contains(&dep)
                        && visited.insert(dep)
                    {
                        stack.push(dep);
                    }
                }
            }
        }
        visited
    }

    fn sum_raw(&self, ids: &BTreeSet<Id>) -> u64 {
        ids.iter()
            .map(|id| self.raw_bytes.get(id).copied().unwrap_or(0))
            .sum()
    }
}

struct DraftBucket {
    role: BucketRole,
    name: String,
    primary: Vec<Id>,
    extra: Vec<Id>,
    deps: Vec<BucketId>,
}

/// Partition every present entry in `writer` deterministically into Pack v13 logical buckets,
/// cooked `ScreenPlan`s, and direct lookup tables, enforcing 0 orphans and 1.0x fetch amplification.
pub fn build_partition_layout(writer: &Writer, roots: &PartitionRoots) -> Result<PartitionLayout> {
    let graph = GraphView::from_writer(writer);
    let mut claimed: BTreeSet<Id> = BTreeSet::new();
    let mut drafts: Vec<DraftBucket> = Vec::new();

    let mut emit_group = |role: BucketRole,
                          base_name: &str,
                          primary_set: BTreeSet<Id>,
                          extra_set: BTreeSet<Id>,
                          split_target: Option<u64>|
     -> Vec<BucketId> {
        if primary_set.is_empty() && extra_set.is_empty() {
            return Vec::new();
        }
        let mut ordered: Vec<Id> = primary_set.into_iter().collect();
        ordered.sort_by_key(|id| (id.kind(), *id));
        let extra_vec: Vec<Id> = extra_set.into_iter().collect();

        let chunks: Vec<Vec<Id>> = match split_target {
            Some(limit) if !ordered.is_empty() => split_entries_by_raw(&ordered, &graph, limit),
            _ => vec![ordered],
        };
        let multi = chunks.len() > 1;
        let mut ids = Vec::with_capacity(chunks.len());
        for (idx, chunk) in chunks.into_iter().enumerate() {
            let bid = BucketId(drafts.len() as u16);
            let name = if multi {
                format!("{base_name}_{idx}")
            } else {
                base_name.to_owned()
            };
            let chunk_extra = if idx == 0 {
                extra_vec.clone()
            } else {
                Vec::new()
            };
            drafts.push(DraftBucket {
                role,
                name,
                primary: chunk,
                extra: chunk_extra,
                deps: Vec::new(),
            });
            ids.push(bid);
        }
        ids
    };

    // 1. `boot`
    let mut boot_seeds = roots.boot.clone();
    if let Some(bd) = roots.boot_descriptor {
        boot_seeds.insert(bd.id());
    }
    let boot_entries = graph.closure_excluding(boot_seeds, &claimed);
    let mut menu_safe_set: BTreeSet<Id> = boot_entries.clone();
    claimed.extend(boot_entries.iter().copied());
    let boot_bids = emit_group(
        BucketRole::Boot,
        "boot",
        boot_entries,
        BTreeSet::new(),
        None,
    );

    // 2. `fonts_fallback`
    let fb_entries = graph.closure_excluding(roots.fonts_fallback.iter().copied(), &claimed);
    claimed.extend(fb_entries.iter().copied());
    let fonts_fallback_bids = emit_group(
        BucketRole::FontsFallback,
        "fonts_fallback",
        fb_entries,
        BTreeSet::new(),
        None,
    );

    // 3. `menu` (Dashboard + Core images, hero portraits, Dashboard-only UI particles)
    let mut menu_seeds = roots.menu.clone();
    for &(dash, set_id) in roots.ui_particles.values() {
        if dash {
            menu_seeds.insert(set_id);
        }
    }
    let menu_entries = graph.closure_excluding(menu_seeds, &claimed);
    menu_safe_set.extend(menu_entries.iter().copied());
    claimed.extend(menu_entries.iter().copied());
    let menu_bids = emit_group(
        BucketRole::Menu,
        "menu",
        menu_entries,
        BTreeSet::new(),
        Some(SUB_BUNDLE_RAW_TARGET),
    );

    // 4. `hud_icons` (ability icons, item icons, minimap icons, world healthbar & buff icons)
    // Claimed BEFORE `settings` and `ui_extras` so shared hero/minimap preview icons in
    // `PopupSettingsReborn` never steal Match HUD/WorldBars icons out of `hud_icons`.
    let hud_icons_entries = graph.closure_excluding(roots.hud_icons.iter().copied(), &claimed);
    claimed.extend(hud_icons_entries.iter().copied());
    let hud_icons_bids = emit_group(
        BucketRole::HudIcons,
        "hud_icons",
        hud_icons_entries,
        BTreeSet::new(),
        None,
    );

    // 5. `settings` (Settings-exclusive images; any icon already owned by `hud_icons` is
    // duplicated into `extra` so opening Settings never pulls `hud_icons` if unprefetched).
    let settings_all = graph.closure_excluding(roots.settings.iter().copied(), &menu_safe_set);
    let mut settings_entries = BTreeSet::new();
    let mut settings_extra = BTreeSet::new();
    for id in settings_all {
        if claimed.contains(&id) {
            settings_extra.insert(id);
        } else {
            claimed.insert(id);
            settings_entries.insert(id);
        }
    }
    let settings_bids = emit_group(
        BucketRole::Settings,
        "settings",
        settings_entries,
        settings_extra,
        None,
    );

    // 5b. `ui_extras` (inactive seasonal event / battlepass / compendium / arcana UI art kept
    // 100% present in the store for on-demand lookup without bloating `menu`/`settings`/`match_core`).
    let ui_extras_entries = graph.closure_excluding(roots.ui_extras.iter().copied(), &claimed);
    claimed.extend(ui_extras_entries.iter().copied());
    let ui_extras_bids = emit_group(
        BucketRole::UiExtras,
        "ui_extras",
        ui_extras_entries,
        BTreeSet::new(),
        Some(SUB_BUNDLE_RAW_TARGET),
    );

    // 6. `match_core` (base HUD/match assets + shared multi-hero / hero-core-unit entries)
    let mut match_core_seeds = roots.match_core.clone();
    if let Some(md) = roots.match_descriptor {
        match_core_seeds.insert(md.id());
    }
    for &(dash, set_id) in roots.ui_particles.values() {
        if !dash {
            match_core_seeds.insert(set_id);
        }
    }
    let mut match_core_entries = graph.closure_excluding(match_core_seeds, &claimed);
    let mut pre_hero_claimed = claimed.clone();
    pre_hero_claimed.extend(match_core_entries.iter().copied());

    // Pre-scan hero closures & CORE unit closures (excluding `UnitsExtras`) to promote
    // broadly-shared entries into `match_core` so hero buckets stay strictly isolated.
    let summon_templates: BTreeSet<&str> = roots
        .heroes
        .values()
        .flat_map(|h| h.summon_templates.iter().map(String::as_str))
        .collect();

    let mut non_summon_unit_seeds: BTreeMap<BucketRole, BTreeSet<Id>> = BTreeMap::new();
    for (tpl, tpl_roots) in &roots.units {
        if summon_templates.contains(tpl.as_str()) {
            continue;
        }
        let role = roots
            .unit_groups
            .get(tpl)
            .copied()
            .unwrap_or(BucketRole::UnitsExtras);
        non_summon_unit_seeds
            .entry(role)
            .or_default()
            .extend(tpl_roots.iter().copied());
    }
    let core_unit_ids: BTreeSet<Id> = graph.closure_excluding(
        non_summon_unit_seeds
            .iter()
            .filter(|&(&role, _)| role != BucketRole::UnitsExtras)
            .flat_map(|(_, s)| s.iter().copied()),
        &pre_hero_claimed,
    );

    let mut hero_raw_closures: BTreeMap<u16, BTreeSet<Id>> = BTreeMap::new();
    let mut hero_ref_count: BTreeMap<Id, usize> = BTreeMap::new();
    for (&hero_id, hero) in &roots.heroes {
        let mut h_seeds = hero.roots.clone();
        for summon in &hero.summon_templates {
            if let Some(s_roots) = roots.units.get(summon) {
                h_seeds.extend(s_roots.iter().copied());
            }
        }
        let closure = graph.closure_excluding(h_seeds, &pre_hero_claimed);
        for &id in &closure {
            *hero_ref_count.entry(id).or_insert(0) += 1;
        }
        hero_raw_closures.insert(hero_id, closure);
    }

    let mut promote_to_match_core: BTreeSet<Id> = BTreeSet::new();
    for (&id, &count) in &hero_ref_count {
        if promote_to_match_core.contains(&id) {
            continue;
        }
        if core_unit_ids.contains(&id) {
            let sub = graph.closure_excluding([id], &pre_hero_claimed);
            promote_to_match_core.extend(sub);
            continue;
        }
        if count >= 6 {
            let sub = graph.closure_excluding([id], &pre_hero_claimed);
            promote_to_match_core.extend(sub);
        } else if count >= 2 {
            let sub = graph.closure_excluding([id], &pre_hero_claimed);
            if graph.sum_raw(&sub) >= HERO_DUP_MAX_BYTES {
                promote_to_match_core.extend(sub);
            }
        }
    }
    match_core_entries.extend(promote_to_match_core);
    claimed.extend(match_core_entries.iter().copied());
    let match_core_bids = emit_group(
        BucketRole::MatchCore,
        "match_core",
        match_core_entries,
        BTreeSet::new(),
        Some(SUB_BUNDLE_RAW_TARGET),
    );

    // 7. `map_common`, `map_demo`, `map_dota`
    let demo_closure = graph.closure_excluding(roots.map_demo.iter().copied(), &claimed);
    let dota_closure = graph.closure_excluding(roots.map_dota.iter().copied(), &claimed);
    let map_common_entries: BTreeSet<Id> =
        demo_closure.intersection(&dota_closure).copied().collect();
    claimed.extend(map_common_entries.iter().copied());
    let map_common_bids = emit_group(
        BucketRole::MapCommon,
        "map_common",
        map_common_entries,
        BTreeSet::new(),
        Some(SUB_BUNDLE_RAW_TARGET),
    );

    let map_demo_entries: BTreeSet<Id> = demo_closure
        .into_iter()
        .filter(|id| !claimed.contains(id))
        .collect();
    claimed.extend(map_demo_entries.iter().copied());
    let map_demo_bids = emit_group(
        BucketRole::MapDemo,
        "map_demo",
        map_demo_entries,
        BTreeSet::new(),
        Some(SUB_BUNDLE_RAW_TARGET),
    );

    let map_dota_entries: BTreeSet<Id> = dota_closure
        .into_iter()
        .filter(|id| !claimed.contains(id))
        .collect();
    claimed.extend(map_dota_entries.iter().copied());
    let map_dota_bids = emit_group(
        BucketRole::MapDota,
        "map_dota",
        map_dota_entries,
        BTreeSet::new(),
        Some(SUB_BUNDLE_RAW_TARGET),
    );

    // 8. Core gameplay non-hero unit buckets (`units_common`, `units_lane`, `units_neutrals`,
    // `units_roshan`). `units_extras` is emitted AFTER heroes so unused event variants never
    // drag core unit or hero models into `units_common` or `match_core`.
    let core_unit_roles = [
        (BucketRole::UnitsCommon, "units_common"),
        (BucketRole::UnitsLane, "units_lane"),
        (BucketRole::UnitsNeutrals, "units_neutrals"),
        (BucketRole::UnitsRoshan, "units_roshan"),
    ];
    let mut group_closures: BTreeMap<BucketRole, BTreeSet<Id>> = BTreeMap::new();
    let mut unit_entry_groups: BTreeMap<Id, usize> = BTreeMap::new();
    for &(role, _) in &core_unit_roles {
        let seeds = non_summon_unit_seeds
            .get(&role)
            .cloned()
            .unwrap_or_default();
        let closure = graph.closure_excluding(seeds, &claimed);
        for &id in &closure {
            *unit_entry_groups.entry(id).or_insert(0) += 1;
        }
        group_closures.insert(role, closure);
    }
    let mut units_common_entries = group_closures
        .remove(&BucketRole::UnitsCommon)
        .unwrap_or_default();
    for (&id, &cnt) in &unit_entry_groups {
        if cnt >= 2 {
            units_common_entries.insert(id);
        }
    }
    // Ensure `units_common` is closed under dependencies so no other unit bucket pulls it into a cycle.
    let units_common_entries = graph.closure_excluding(units_common_entries, &claimed);
    claimed.extend(units_common_entries.iter().copied());

    let mut unit_role_bids: BTreeMap<BucketRole, Vec<BucketId>> = BTreeMap::new();
    unit_role_bids.insert(
        BucketRole::UnitsCommon,
        emit_group(
            BucketRole::UnitsCommon,
            "units_common",
            units_common_entries,
            BTreeSet::new(),
            Some(SUB_BUNDLE_RAW_TARGET),
        ),
    );
    for &(role, name) in &core_unit_roles[1..] {
        let entries: BTreeSet<Id> = group_closures
            .remove(&role)
            .unwrap_or_default()
            .into_iter()
            .filter(|id| !claimed.contains(id))
            .collect();
        claimed.extend(entries.iter().copied());
        unit_role_bids.insert(
            role,
            emit_group(
                role,
                name,
                entries,
                BTreeSet::new(),
                Some(SUB_BUNDLE_RAW_TARGET),
            ),
        );
    }

    // 9. Per-hero buckets (`hero_<slug>`), duplicating small (`< 1 MiB`) 2–3 hero shared entries
    // via `extra` so loading one hero NEVER pulls another hero's bundle!
    let mut hero_claimed: BTreeSet<Id> = BTreeSet::new();
    let mut hero_buckets_out: Vec<HeroBuckets> = Vec::new();
    for (&hero_id, hero) in &roots.heroes {
        let full_unclaimed: BTreeSet<Id> = hero_raw_closures
            .remove(&hero_id)
            .unwrap_or_default()
            .into_iter()
            .filter(|id| !claimed.contains(id))
            .collect();
        let mut primary = BTreeSet::new();
        let mut extra = BTreeSet::new();
        for id in full_unclaimed {
            if hero_claimed.contains(&id) {
                extra.insert(id);
            } else {
                hero_claimed.insert(id);
                primary.insert(id);
            }
        }
        let bucket_name = format!("hero_{}", hero.slug);
        let bids = emit_group(
            BucketRole::Hero,
            &bucket_name,
            primary,
            extra,
            Some(SUB_BUNDLE_RAW_TARGET),
        );
        hero_buckets_out.push(HeroBuckets {
            hero_id,
            buckets: bids,
        });
    }
    let pre_extras_claimed = claimed.clone();
    claimed.extend(hero_claimed.iter().copied());

    // 9b. `units_extras` (non-core cosmetic/event unit templates), duplicating any hero-owned
    // shared entry via `extra` so `units_extras` never pulls a hero bucket and heroes never pull `units_extras`.
    let extras_seeds = non_summon_unit_seeds
        .get(&BucketRole::UnitsExtras)
        .cloned()
        .unwrap_or_default();
    let extras_closure = graph.closure_excluding(extras_seeds, &pre_extras_claimed);
    let mut extras_primary = BTreeSet::new();
    let mut extras_extra = BTreeSet::new();
    for id in extras_closure {
        if hero_claimed.contains(&id) {
            extras_extra.insert(id);
        } else if claimed.insert(id) {
            extras_primary.insert(id);
        }
    }
    unit_role_bids.insert(
        BucketRole::UnitsExtras,
        emit_group(
            BucketRole::UnitsExtras,
            "units_extras",
            extras_primary,
            extras_extra,
            Some(SUB_BUNDLE_RAW_TARGET),
        ),
    );

    // 10. Per-scene buckets (`scene_<name>`), self-contained against `boot`/`menu` via `extra`
    // so Menu scenes NEVER pull `match_core`, `map_*`, `units_*`, or `hero_*`!
    let mut scene_buckets_out: Vec<SceneBuckets> = Vec::new();
    let mut dashboard_scene_bids: Vec<BucketId> = Vec::new();
    for (name, scene) in &roots.scenes {
        let full_c = graph.closure_excluding(scene.roots.iter().copied(), &menu_safe_set);
        let mut primary = BTreeSet::new();
        let mut extra = BTreeSet::new();
        for id in full_c {
            if claimed.contains(&id) {
                extra.insert(id);
            } else {
                claimed.insert(id);
                primary.insert(id);
            }
        }
        let bucket_name = format!("scene_{}", sanitize_bucket_name(name));
        let bids = emit_group(
            BucketRole::Scene,
            &bucket_name,
            primary,
            extra,
            Some(SUB_BUNDLE_RAW_TARGET),
        );
        if scene.dashboard_reachable {
            dashboard_scene_bids.extend(bids.iter().copied());
        }
        scene_buckets_out.push(SceneBuckets {
            name: name.clone(),
            buckets: bids,
        });
    }

    // 11. Zero-orphan assertion: every present entry in `writer` MUST be claimed.
    let orphans: Vec<Id> = graph
        .refs
        .keys()
        .copied()
        .filter(|id| !claimed.contains(id))
        .collect();
    if !orphans.is_empty() {
        return Err(Error::Invalid("partition has orphan entries"));
    }

    // 12. Compute exact minimal bucket dependency edges from entry `refs`.
    let mut primary_owner: BTreeMap<Id, BucketId> = BTreeMap::new();
    let mut extra_owner_by_group: BTreeMap<(String, Id), BucketId> = BTreeMap::new();
    for (ord, draft) in drafts.iter().enumerate() {
        let bid = BucketId(ord as u16);
        for &id in &draft.primary {
            primary_owner.insert(id, bid);
        }
        let group = strip_numeric_suffix(&draft.name).to_owned();
        for &id in &draft.extra {
            extra_owner_by_group.insert((group.clone(), id), bid);
        }
    }
    for (ord, draft) in drafts.iter_mut().enumerate() {
        let self_bid = BucketId(ord as u16);
        let group = strip_numeric_suffix(&draft.name).to_owned();
        let local: BTreeSet<Id> = draft.primary.iter().chain(&draft.extra).copied().collect();
        let mut dep_set = BTreeSet::new();
        for &id in &local {
            if let Some(&refs) = graph.refs.get(&id) {
                for &r in refs {
                    if !local.contains(&r) {
                        let owner = extra_owner_by_group
                            .get(&(group.clone(), r))
                            .or_else(|| primary_owner.get(&r))
                            .copied();
                        if let Some(owner) = owner
                            && owner != self_bid
                        {
                            dep_set.insert(owner);
                        }
                    }
                }
            }
        }
        draft.deps = dep_set.into_iter().collect();
    }

    // Helper expanding `deps` transitively into a canonical sorted bucket list.
    let expand_closed = |seeds: &[BucketId]| -> Vec<BucketId> {
        let mut out = BTreeSet::new();
        let mut stack: Vec<BucketId> = seeds.to_vec();
        while let Some(bid) = stack.pop() {
            if out.insert(bid) {
                for &dep in &drafts[bid.index()].deps {
                    if !out.contains(&dep) {
                        stack.push(dep);
                    }
                }
            }
        }
        out.into_iter().collect()
    };

    // 13. Build unit lookup table (`template_name -> BucketId`) and UI particle lookup table.
    // Always resolve each template to the exact bucket owning its `Appearance` root (which
    // transitively depends on all earlier sub-buckets).
    let mut units_out: Vec<UnitBucket> = Vec::new();
    for (tpl, tpl_roots) in &roots.units {
        let bucket = tpl_roots
            .iter()
            .max_by_key(|id| id.kind())
            .and_then(|id| primary_owner.get(id).copied());
        if let Some(bucket) = bucket {
            units_out.push(UnitBucket {
                template: TemplateId::named(tpl),
                bucket,
            });
        }
    }
    // Also register hero templates in `units` lookup so `pack.unit_bucket(name)` works uniformly.
    for hero in roots.heroes.values() {
        let tpl_id = TemplateId::named(&hero.template_name);
        let bucket = hero
            .roots
            .iter()
            .filter(|id| id.kind() == gemdota2_assets::Kind::Appearance)
            .chain(hero.roots.iter())
            .find_map(|id| primary_owner.get(id).copied());
        if let Some(bucket) = bucket
            && !units_out.iter().any(|u| u.template == tpl_id)
        {
            units_out.push(UnitBucket {
                template: tpl_id,
                bucket,
            });
        }
    }
    units_out.sort_by_key(|u| u.template);
    units_out.dedup_by_key(|u| u.template);

    let mut ui_particles_out: Vec<UiParticleBucket> = Vec::new();
    for (path, &(_, set_id)) in &roots.ui_particles {
        if let Some(&bucket) = primary_owner.get(&set_id) {
            ui_particles_out.push(UiParticleBucket {
                path: path.clone(),
                bucket,
            });
        }
    }

    // 14. Build per-map bucket sets (`map_common + map_<choice> + required spawnable unit buckets`).
    let mut maps_out: Vec<MapBuckets> = Vec::new();
    for (&map_id, unit_tpls) in &roots.map_unit_templates {
        let mut seeds: Vec<BucketId> = Vec::new();
        let is_demo = map_id == dotaoss_core::DEMO_ID.0;
        let map_specific = if is_demo {
            &map_demo_bids
        } else {
            &map_dota_bids
        };
        if map_specific.is_empty() && map_common_bids.is_empty() {
            continue;
        }
        seeds.extend_from_slice(&map_common_bids);
        seeds.extend_from_slice(map_specific);
        for tpl in unit_tpls {
            let tpl_id = TemplateId::named(tpl);
            if let Ok(idx) = units_out.binary_search_by_key(&tpl_id, |u| u.template) {
                seeds.push(units_out[idx].bucket);
            }
        }
        // Keep map buckets focused on map + unit buckets (boot/menu/hud_icons/match_core come from Screen::MatchCore).
        let mut unique: BTreeSet<BucketId> = seeds.into_iter().collect();
        // Include any unit/map dep transitively (e.g. units_common when units_lane depends on it).
        let mut stack: Vec<BucketId> = unique.iter().copied().collect();
        while let Some(bid) = stack.pop() {
            for &dep in &drafts[bid.index()].deps {
                let role = drafts[dep.index()].role;
                if matches!(
                    role,
                    BucketRole::MapCommon
                        | BucketRole::MapDemo
                        | BucketRole::MapDota
                        | BucketRole::UnitsCommon
                        | BucketRole::UnitsLane
                        | BucketRole::UnitsNeutrals
                        | BucketRole::UnitsRoshan
                        | BucketRole::UnitsExtras
                ) && unique.insert(dep)
                {
                    stack.push(dep);
                }
            }
        }
        maps_out.push(MapBuckets {
            map_id,
            buckets: unique.into_iter().collect(),
        });
    }

    // 15. Build cooked closed `ScreenPlan`s.
    let mut plans_out: Vec<ScreenPlan> = Vec::new();
    let mut push_plan = |screen: Screen, seeds: &[BucketId]| {
        let buckets = expand_closed(seeds);
        if !buckets.is_empty() {
            plans_out.push(ScreenPlan { screen, buckets });
        }
    };
    push_plan(Screen::Boot, &boot_bids);
    let mut menu_plan_seeds = boot_bids.clone();
    menu_plan_seeds.extend_from_slice(&menu_bids);
    push_plan(Screen::Menu, &menu_plan_seeds);

    let mut settings_plan_seeds = menu_plan_seeds.clone();
    settings_plan_seeds.extend_from_slice(&settings_bids);
    push_plan(Screen::Settings, &settings_plan_seeds);

    push_plan(Screen::Heroes, &menu_plan_seeds);

    let mut hud_icons_seeds = boot_bids.clone();
    hud_icons_seeds.extend_from_slice(&hud_icons_bids);
    push_plan(Screen::HudIcons, &hud_icons_seeds);

    let mut selection_seeds = menu_plan_seeds.clone();
    selection_seeds.extend_from_slice(&hud_icons_bids);
    selection_seeds.extend_from_slice(&match_core_bids);
    push_plan(Screen::Selection, &selection_seeds);

    push_plan(Screen::MatchCore, &selection_seeds);

    if !fonts_fallback_bids.is_empty() {
        push_plan(Screen::FallbackFonts, &fonts_fallback_bids);
    }
    if !ui_extras_bids.is_empty() {
        push_plan(Screen::UiExtras, &ui_extras_bids);
    }

    // Suppress unused warning on `dashboard_scene_bids` (used by audit/logging).
    let _ = dashboard_scene_bids;

    let buckets = drafts
        .into_iter()
        .map(|d| gemdota2_assets::BucketSpec {
            role: d.role,
            name: d.name,
            deps: d.deps,
            primary: d.primary,
            extra: d.extra,
        })
        .collect();

    Ok(PartitionLayout {
        buckets,
        plans: plans_out,
        heroes: hero_buckets_out,
        units: units_out,
        scenes: scene_buckets_out,
        ui_particles: ui_particles_out,
        maps: maps_out,
        boot_descriptor: roots.boot_descriptor,
        match_descriptor: roots.match_descriptor,
    })
}

/// Audit an encoded Pack v13 store against every structural invariant (0 orphans, 0 cross-hero
/// deps, 0 cross-map deps, 0 menu->match bleed, 1.0x fetch amplification) and compute byte stats.
pub fn audit_partition(pack: &Pack, store: &EncodedStore) -> PartitionAudit {
    let mut audit = PartitionAudit::default();
    let mut hero_stored: BTreeMap<String, u64> = BTreeMap::new();
    let mut hero_raw: BTreeMap<String, u64> = BTreeMap::new();

    for (ord, bucket) in pack.buckets().iter().enumerate() {
        let bid = BucketId(ord as u16);
        let stored_len = store
            .bundles
            .get(ord)
            .map_or(u64::from(bucket.stored_len), |b| b.bytes.len() as u64);
        let raw_len = u64::from(bucket.raw_len);
        audit.bucket_stats.push(BucketStats {
            id: bid,
            name: bucket.name.clone(),
            role: bucket.role,
            stored_bytes: stored_len,
            raw_bytes: raw_len,
            primary_entries: bucket.slots().len(),
            extra_entries: bucket.extra_slots.len(),
            dep_count: bucket.deps.len(),
        });
        *audit.role_stored_bytes.entry(bucket.role).or_insert(0) += stored_len;
        *audit.role_raw_bytes.entry(bucket.role).or_insert(0) += raw_len;

        if bucket.role == BucketRole::Hero {
            // Group sub-bundles (`hero_foo_0`, `hero_foo_1`) back under logical hero key.
            let base = strip_numeric_suffix(&bucket.name).to_owned();
            *hero_stored.entry(base.clone()).or_insert(0) += stored_len;
            *hero_raw.entry(base).or_insert(0) += raw_len;
        }

        // Check forbidden dependency bleed edges.
        for &dep in &bucket.deps {
            let dep_bucket = &pack.buckets()[dep.index()];
            if bucket.role == BucketRole::Hero && dep_bucket.role == BucketRole::Hero {
                let a = strip_numeric_suffix(&bucket.name);
                let b = strip_numeric_suffix(&dep_bucket.name);
                if a != b {
                    audit.cross_hero_dep_edges += 1;
                }
            }
            if (bucket.role == BucketRole::MapDemo && dep_bucket.role == BucketRole::MapDota)
                || (bucket.role == BucketRole::MapDota && dep_bucket.role == BucketRole::MapDemo)
            {
                audit.cross_map_dep_edges += 1;
            }
            if matches!(
                bucket.role,
                BucketRole::Boot | BucketRole::Menu | BucketRole::Settings | BucketRole::Scene
            ) && matches!(
                dep_bucket.role,
                BucketRole::MatchCore
                    | BucketRole::MapCommon
                    | BucketRole::MapDemo
                    | BucketRole::MapDota
                    | BucketRole::UnitsLane
                    | BucketRole::UnitsNeutrals
                    | BucketRole::UnitsRoshan
                    | BucketRole::UnitsCommon
                    | BucketRole::UnitsExtras
                    | BucketRole::Hero
            ) {
                audit.menu_match_bleed_edges += 1;
            }
        }
    }

    // Hero p50 / max stored and raw sizes.
    if !hero_stored.is_empty() {
        let mut stored_vals: Vec<u64> = hero_stored.values().copied().collect();
        stored_vals.sort_unstable();
        audit.hero_p50_stored = stored_vals[stored_vals.len() / 2];
        audit.hero_max_stored = *stored_vals.last().unwrap_or(&0);
        audit.hero_max_raw = hero_raw.values().copied().max().unwrap_or(0);
    }
    audit.hero_stored_bytes = hero_stored;
    audit.hero_raw_bytes = hero_raw;

    // Check reachability of all buckets from cooked plans + lookup tables.
    let mut reachable: BTreeSet<BucketId> = BTreeSet::new();
    let mut mark_with_deps = |bids: &[BucketId]| {
        let mut stack: Vec<BucketId> = bids.to_vec();
        while let Some(bid) = stack.pop() {
            if reachable.insert(bid) {
                for &dep in &pack.buckets()[bid.index()].deps {
                    if !reachable.contains(&dep) {
                        stack.push(dep);
                    }
                }
            }
        }
    };
    for screen in [
        Screen::Boot,
        Screen::Menu,
        Screen::Settings,
        Screen::Heroes,
        Screen::HudIcons,
        Screen::Selection,
        Screen::MatchCore,
        Screen::FallbackFonts,
        Screen::UiExtras,
    ] {
        mark_with_deps(pack.plan_buckets(screen));
    }
    for m in pack.maps() {
        mark_with_deps(&m.buckets);
    }
    for h in pack.heroes() {
        mark_with_deps(&h.buckets);
    }
    for u in pack.units() {
        mark_with_deps(&[u.bucket]);
    }
    for s in pack.scenes() {
        mark_with_deps(&s.buckets);
    }
    for p in pack.ui_particles() {
        mark_with_deps(&[p.bucket]);
    }
    audit.unreachable_buckets = pack.bucket_count().saturating_sub(reachable.len());

    // Verify fetch amplification == 1.000x on every cooked screen plan:
    // expanded bucket bytes / declared plan bucket bytes == 1000 milli.
    let mut max_amp_milli = 1000_u64;
    for screen in [
        Screen::Boot,
        Screen::Menu,
        Screen::Settings,
        Screen::Heroes,
        Screen::HudIcons,
        Screen::Selection,
        Screen::MatchCore,
        Screen::FallbackFonts,
        Screen::UiExtras,
    ] {
        let plan_bids = pack.plan_buckets(screen);
        if plan_bids.is_empty() {
            continue;
        }
        let declared_bytes: u64 = plan_bids
            .iter()
            .map(|b| u64::from(pack.buckets()[b.index()].stored_len))
            .sum();
        let expanded = pack.expand_bucket_requests(plan_bids, gemdota2_assets::Epoch::new(1));
        let expanded_bytes: u64 = expanded
            .iter()
            .map(|r| u64::from(pack.buckets()[r.ordinal()].stored_len))
            .sum();
        if let Some(amp) = expanded_bytes
            .saturating_mul(1000)
            .checked_div(declared_bytes)
        {
            max_amp_milli = max_amp_milli.max(amp);
        }
    }
    audit.max_fetch_amplification_milli = max_amp_milli;
    audit
}

fn split_entries_by_raw(ordered: &[Id], graph: &GraphView<'_>, limit: u64) -> Vec<Vec<Id>> {
    let mut out = Vec::new();
    let mut cur = Vec::new();
    let mut cur_bytes = 0_u64;
    for &id in ordered {
        let sz = graph.raw_bytes.get(&id).copied().unwrap_or(0);
        if !cur.is_empty() && cur_bytes.saturating_add(sz) > limit {
            out.push(std::mem::take(&mut cur));
            cur_bytes = 0;
        }
        cur.push(id);
        cur_bytes = cur_bytes.saturating_add(sz);
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

fn sanitize_bucket_name(raw: &str) -> String {
    raw.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                c.to_ascii_lowercase()
            } else {
                '_'
            }
        })
        .collect()
}

fn strip_numeric_suffix(name: &str) -> &str {
    if let Some((prefix, tail)) = name.rsplit_once('_')
        && !tail.is_empty()
        && tail.bytes().all(|b| b.is_ascii_digit())
    {
        return prefix;
    }
    name
}
