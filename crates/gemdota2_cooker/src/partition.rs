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

/// Maximum raw size of a sub-closure shared by 2–5 heroes that is duplicated via `extra`
/// into each hero bucket instead of put into a `hero_shared` one. The same goes for scenes.
pub const HERO_DUP_MAX_BYTES: u64 = 1 << 16;

/// How many heroes share what every match loads. With ten heroes of all in a match, more likely than
/// not one of its heroes needs it.
const MATCH_CORE_HEROES: usize = 12;

/// Raw size of one on-demand audio bundle. A cue waits for the bundle its clip is in, so this
/// stays small. A longer clip has a bundle to itself.
pub const AUDIO_BUNDLE_RAW_TARGET: u64 = 1 << 20;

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
    /// Item -> the roots of its effects.
    pub items: BTreeMap<String, BTreeSet<Id>>,
    /// Scene map name -> scene ownership roots.
    pub scenes: BTreeMap<String, ScenePartitionInput>,
    /// UI particle compiled path -> `(dashboard_reachable, set_id)`.
    pub ui_particles: BTreeMap<String, (bool, Id)>,
    /// Theme -> its on-demand sounds. Themes never share a bundle, so the clip of one cue brings
    /// others like it and nothing else.
    pub audio: BTreeMap<String, BTreeSet<Id>>,
}

impl PartitionRoots {
    /// Have the hero, or else the unit template `name`, own `root`.
    pub fn own(&mut self, hero: Option<u16>, name: &str, root: Id) {
        if let Some(entry) = hero.and_then(|id| self.heroes.get_mut(&id)) {
            entry.roots.insert(root);
        } else {
            self.units.entry(name.to_owned()).or_default().insert(root);
        }
    }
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
    /// Non-on-demand buckets unreachable from cooked plans or lookup tables (must be `0`).
    pub unreachable_buckets: usize,
    /// Transitive dependency edges from one hero bucket into a different hero's bucket (`0`).
    pub cross_hero_dep_edges: usize,
    /// Transitive `MapDota` buckets reachable from `map_buckets(DEMO)` or `MapDemo` from `DOTA` (`0`).
    pub cross_map_bleed_buckets: usize,
    /// Transitive `Map*` buckets reachable from any `hero_buckets(h)` (`0`).
    pub hero_map_bleed_buckets: usize,
    /// Transitive bleed from Menu/Boot/Settings/Scene/Selection into forbidden Match/Map/Hero/UiExtras roles (`0`).
    pub menu_match_bleed_edges: usize,
    /// Cooked `ScreenPlan` buckets missing a declared dep or entry `ref` in their slot cover (`0`).
    pub unclosed_plan_buckets: usize,
    /// Present roots in hero/unit/scene/ui_particle/map/screen lookup tables missing from `expand(buckets)` (`0`).
    pub uncovered_lookup_roots: usize,
    /// Total duplicated `extra_slots` across all buckets (and raw bytes when known at cook time).
    pub total_extra_slots: usize,
    pub extra_duplicated_bytes: u64,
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

/// Whoever some of the shared entries are for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum User<'a> {
    Hero(u16),
    Item(&'a str),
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
    let _ui_extras_bids = emit_group(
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

    let mut user_closures: BTreeMap<User<'_>, BTreeSet<Id>> = BTreeMap::new();
    let mut users_of: BTreeMap<Id, Vec<User<'_>>> = BTreeMap::new();
    for (&hero_id, hero) in &roots.heroes {
        let mut h_seeds = hero.roots.clone();
        for summon in &hero.summon_templates {
            if let Some(s_roots) = roots.units.get(summon) {
                h_seeds.extend(s_roots.iter().copied());
            }
        }
        let closure = graph.closure_excluding(h_seeds, &pre_hero_claimed);
        user_closures.insert(User::Hero(hero_id), closure);
    }
    for (item, seeds) in &roots.items {
        let closure = graph.closure_excluding(seeds.iter().copied(), &pre_hero_claimed);
        user_closures.insert(User::Item(item), closure);
    }
    for (&user, closure) in &user_closures {
        for &id in closure {
            users_of.entry(id).or_default().push(user);
        }
    }

    // Pre-scan map closures BEFORE finalizing `match_core` so:
    // - any entry shared between heroes and either map (`demo`/`dota`) promotes into `match_core`
    //   (eliminating all hero->map* bleed edges), and
    // - any remaining entry shared between core units and either map promotes into `map_common`
    //   (eliminating all unit->map_demo/map_dota cross-map bleed without bloating `match_core`).
    let pre_demo_closure =
        graph.closure_excluding(roots.map_demo.iter().copied(), &pre_hero_claimed);
    let pre_dota_closure =
        graph.closure_excluding(roots.map_dota.iter().copied(), &pre_hero_claimed);
    let all_map_entries: BTreeSet<Id> =
        pre_demo_closure.union(&pre_dota_closure).copied().collect();

    let mut promote_to_match_core: BTreeSet<Id> = BTreeSet::new();
    let mut shared_by_few: BTreeSet<Id> = BTreeSet::new();
    for (&id, users) in &users_of {
        if promote_to_match_core.contains(&id) {
            continue;
        }
        if core_unit_ids.contains(&id) || all_map_entries.contains(&id) {
            let sub = graph.closure_excluding([id], &pre_hero_claimed);
            promote_to_match_core.extend(sub);
            continue;
        }
        if users.len() < 2 {
            continue;
        }
        let sub = graph.closure_excluding([id], &pre_hero_claimed);
        let is_large = graph.sum_raw(&sub) >= HERO_DUP_MAX_BYTES;
        let heroes = users.iter().filter(|user| matches!(user, User::Hero(_)));
        if heroes.count() >= MATCH_CORE_HEROES || !is_large && users.len() >= 6 {
            promote_to_match_core.extend(sub);
        } else if is_large {
            shared_by_few.extend(sub);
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

    // 7. `map_common` (demo ∩ dota), then core unit buckets BEFORE `map_demo`/`map_dota` so
    // NO unit bucket can EVER depend on `map_demo` or `map_dota` (structurally eliminating
    // transitive `Demo -> units_* -> MapDota` and `Dota -> units_* -> MapDemo` bleed while
    // keeping `map_common + map_demo` slim!).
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

    // 8. Core gameplay non-hero unit buckets (`units_common`, `units_lane`, `units_neutrals`,
    // `units_roshan`) claimed before map-specific buckets (`map_demo`, `map_dota`).
    // `units_extras` is emitted AFTER heroes so unused event variants never drag core unit or
    // hero models into `units_common` or `match_core`.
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
    // Promote any entry shared between a core unit group (notably `units_neutrals`) and either
    // map closure into `units_common` so `map_demo` / `map_dota` never acquire transitive
    // dependencies onto `units_neutrals` (~140 MiB raw).
    for closure in group_closures.values() {
        for &id in closure {
            if demo_closure.contains(&id) || dota_closure.contains(&id) {
                units_common_entries.insert(id);
            }
        }
    }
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

    // 8b. Map-specific buckets (`map_demo`, `map_dota`): strictly disjoint from each other
    // because `demo ∩ dota` is in `map_common` and shared unit assets are in `units_*`.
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

    // 8b. The large things that some heroes and items share, a bucket for each such set of them. A
    // match loads those of its own heroes and items.
    let mut shared_by: BTreeMap<&[User<'_>], BTreeSet<Id>> = BTreeMap::new();
    for id in shared_by_few {
        if claimed.insert(id) {
            shared_by.entry(&users_of[&id]).or_default().insert(id);
        }
    }
    for (number, (users, shared)) in shared_by.into_iter().enumerate() {
        let is_of_hero = users.iter().any(|user| matches!(user, User::Hero(_)));
        let (role, name) = if is_of_hero {
            (BucketRole::HeroShared, "hero_shared")
        } else {
            (BucketRole::Item, "item_shared")
        };
        emit_group(
            role,
            &format!("{name}_{number:03}"),
            shared,
            BTreeSet::new(),
            Some(SUB_BUNDLE_RAW_TARGET),
        );
    }

    // 9. Per-hero buckets (`hero_<slug>`), duplicating small (`< 64 KiB`) 2–5 hero shared entries
    // via `extra` so loading one hero NEVER pulls another hero's bundle!
    let mut hero_claimed: BTreeSet<Id> = BTreeSet::new();
    let mut hero_buckets_by_id: BTreeMap<u16, Vec<BucketId>> = BTreeMap::new();
    for (&hero_id, hero) in &roots.heroes {
        let full_unclaimed: BTreeSet<Id> = user_closures
            .remove(&User::Hero(hero_id))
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
        hero_buckets_by_id.insert(hero_id, bids);
    }
    let pre_extras_claimed = claimed.clone();

    // 9a. The effects of each item, with a copy of the small things that a hero or another item has.
    for (user, closure) in user_closures {
        let User::Item(item) = user else {
            continue;
        };
        let own = closure.into_iter().filter(|id| !claimed.contains(id));
        let (extra, primary) = own.partition(|id| hero_claimed.contains(id));
        hero_claimed.extend(&primary);
        emit_group(BucketRole::Item, item, primary, extra, None);
    }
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

    // 10. The large things that some scenes share, a bucket for each such set of them. What a
    // match has as well is not among them, for a scene must not pull a bucket of one.
    let mut scene_closures: BTreeMap<&str, BTreeSet<Id>> = BTreeMap::new();
    let mut scenes_of: BTreeMap<Id, Vec<&str>> = BTreeMap::new();
    for (name, scene) in &roots.scenes {
        let closure = graph.closure_excluding(scene.roots.iter().copied(), &menu_safe_set);
        for &id in &closure {
            scenes_of.entry(id).or_default().push(name);
        }
        scene_closures.insert(name, closure);
    }
    let mut shared_by: BTreeMap<&[&str], BTreeSet<Id>> = BTreeMap::new();
    for (&id, _) in scenes_of.iter().filter(|(_, scenes)| scenes.len() > 1) {
        let sub = graph.closure_excluding([id], &menu_safe_set);
        if sub.is_disjoint(&claimed) && graph.sum_raw(&sub) >= HERO_DUP_MAX_BYTES {
            for id in sub {
                shared_by.entry(&scenes_of[&id]).or_default().insert(id);
            }
        }
    }
    let mut scene_shared: BTreeSet<Id> = BTreeSet::new();
    for (number, shared) in shared_by.into_values().enumerate() {
        scene_shared.extend(&shared);
        emit_group(
            BucketRole::Scene,
            &format!("scene_shared_{number:03}"),
            shared,
            BTreeSet::new(),
            Some(SUB_BUNDLE_RAW_TARGET),
        );
    }

    // 10a. Per-scene buckets (`scene_<name>`), self-contained against `boot`/`menu` via `extra`
    // so Menu scenes NEVER pull `match_core`, `map_*`, `units_*`, or `hero_*`!
    let mut scene_buckets_by_name: BTreeMap<String, Vec<BucketId>> = BTreeMap::new();
    for name in roots.scenes.keys() {
        let full_c = scene_closures.remove(name.as_str()).unwrap_or_default();
        let mut primary = BTreeSet::new();
        let mut extra = BTreeSet::new();
        for id in full_c {
            if scene_shared.contains(&id) {
                continue;
            }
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
        scene_buckets_by_name.insert(name.clone(), bids);
    }
    claimed.extend(scene_shared);

    // 10b. On-demand audio by theme. No screen plan or lookup row names these buckets.
    for (theme, sounds) in &roots.audio {
        let entries = graph.closure_excluding(sounds.iter().copied(), &claimed);
        claimed.extend(entries.iter().copied());
        emit_group(
            BucketRole::Audio,
            &format!("audio_{}", sanitize_bucket_name(theme)),
            entries,
            BTreeSet::new(),
            Some(AUDIO_BUNDLE_RAW_TARGET),
        );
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

    // Helper collecting the full set of entry IDs covered by `expand_closed(seeds)`.
    let covered_ids = |seeds: &[BucketId]| -> BTreeSet<Id> {
        let mut ids = BTreeSet::new();
        for bid in expand_closed(seeds) {
            let d = &drafts[bid.index()];
            ids.extend(d.primary.iter().copied());
            ids.extend(d.extra.iter().copied());
        }
        ids
    };

    // 13a. Finalize `HeroBuckets`, ensuring every root of every hero (+ summons) is covered
    // by `expand(hero_buckets(h))` without ever pulling another Hero or Map* bucket.
    let mut hero_buckets_out: Vec<HeroBuckets> = Vec::new();
    for (&hero_id, hero) in &roots.heroes {
        let mut bids: BTreeSet<BucketId> = hero_buckets_by_id
            .remove(&hero_id)
            .unwrap_or_default()
            .into_iter()
            .collect();
        let seed_vec: Vec<BucketId> = bids.iter().copied().collect();
        let covered = covered_ids(&seed_vec);
        let all_hero_roots = hero.roots.iter().copied().chain(
            hero.summon_templates
                .iter()
                .filter_map(|s| roots.units.get(s))
                .flat_map(|s| s.iter().copied()),
        );
        for root_id in all_hero_roots {
            if !covered.contains(&root_id)
                && let Some(&owner) = primary_owner.get(&root_id)
            {
                bids.insert(owner);
            }
        }
        hero_buckets_out.push(HeroBuckets {
            hero_id,
            buckets: bids.into_iter().collect(),
        });
    }

    // 13b. Finalize `SceneBuckets`, ensuring every root of every scene is covered by
    // `expand(scene_buckets(name))` (only adding `Boot`/`Menu` owners when a scene root
    // lived in `menu_safe_set`, preserving zero match/map/hero bleed).
    let mut scene_buckets_out: Vec<SceneBuckets> = Vec::new();
    for (name, scene) in &roots.scenes {
        let mut bids: BTreeSet<BucketId> = scene_buckets_by_name
            .remove(name)
            .unwrap_or_default()
            .into_iter()
            .collect();
        let seed_vec: Vec<BucketId> = bids.iter().copied().collect();
        let covered = covered_ids(&seed_vec);
        for &root_id in &scene.roots {
            if !covered.contains(&root_id)
                && let Some(&owner) = primary_owner.get(&root_id)
            {
                bids.insert(owner);
            }
        }
        scene_buckets_out.push(SceneBuckets {
            name: name.clone(),
            buckets: bids.into_iter().collect(),
        });
    }

    // 13c. Build multi-bucket unit lookup table (`template_name -> Vec<BucketId>`) covering
    // EVERY root of each template (Appearance + projectile ParticleSet + any other root!).
    let mut units_out: Vec<UnitBucket> = Vec::new();
    for (tpl, tpl_roots) in &roots.units {
        let mut bids = BTreeSet::new();
        for &root_id in tpl_roots {
            if let Some(&owner) = primary_owner.get(&root_id) {
                bids.insert(owner);
            }
        }
        if !bids.is_empty() {
            units_out.push(UnitBucket {
                template: TemplateId::named(tpl),
                buckets: bids.into_iter().collect(),
            });
        }
    }
    // Also register hero templates in `units` lookup so `pack.unit_buckets(name)` works uniformly.
    let hero_map_lookup: BTreeMap<u16, &[BucketId]> = hero_buckets_out
        .iter()
        .map(|h| (h.hero_id, h.buckets.as_slice()))
        .collect();
    for (&hero_id, hero) in &roots.heroes {
        let tpl_id = TemplateId::named(&hero.template_name);
        if let Some(&bids) = hero_map_lookup.get(&hero_id)
            && !bids.is_empty()
            && !units_out.iter().any(|u| u.template == tpl_id)
        {
            units_out.push(UnitBucket {
                template: tpl_id,
                buckets: bids.to_vec(),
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

    // 14. Build per-map bucket sets (`map_common + map_<choice> + required spawnable unit buckets`),
    // strictly guaranteeing Demo never includes `MapDota` and Dota never includes `MapDemo`.
    let mut maps_out: Vec<MapBuckets> = Vec::new();
    for (&map_id, unit_tpls) in &roots.map_unit_templates {
        let is_demo = map_id == dotaoss_core::DEMO_ID.0;
        let map_specific = if is_demo {
            &map_demo_bids
        } else {
            &map_dota_bids
        };
        let map_roots = if is_demo {
            &roots.map_demo
        } else {
            &roots.map_dota
        };
        if map_specific.is_empty() && map_common_bids.is_empty() {
            continue;
        }
        let mut unique: BTreeSet<BucketId> = BTreeSet::new();
        unique.extend(map_common_bids.iter().copied());
        unique.extend(map_specific.iter().copied());
        for &root_id in map_roots {
            if let Some(&owner) = primary_owner.get(&root_id) {
                unique.insert(owner);
            }
        }
        for tpl in unit_tpls {
            let tpl_id = TemplateId::named(tpl);
            if let Ok(idx) = units_out.binary_search_by_key(&tpl_id, |u| u.template) {
                unique.extend(units_out[idx].buckets.iter().copied());
            }
        }
        // Close map + unit deps transitively (excluding unrelated cross-map roles; the audit
        // verifies no cross-map dep edge ever exists in the graph!).
        let forbidden_role = if is_demo {
            BucketRole::MapDota
        } else {
            BucketRole::MapDemo
        };
        let mut stack: Vec<BucketId> = unique.iter().copied().collect();
        while let Some(bid) = stack.pop() {
            for &dep in &drafts[bid.index()].deps {
                let role = drafts[dep.index()].role;
                if role != forbidden_role
                    && matches!(
                        role,
                        BucketRole::MapCommon
                            | BucketRole::MapDemo
                            | BucketRole::MapDota
                            | BucketRole::UnitsCommon
                            | BucketRole::UnitsLane
                            | BucketRole::UnitsNeutrals
                            | BucketRole::UnitsRoshan
                            | BucketRole::UnitsExtras
                    )
                    && unique.insert(dep)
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

    // 15. Build cooked closed `ScreenPlan`s:
    // - `Selection` = `boot + menu + hud_icons` (NO `match_core` blocking on hero pick!)
    // - `MatchCore` = `boot + hud_icons + match_core` (only pulls `menu_*` deps actually referenced!)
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
    for scene in &scene_buckets_out {
        if roots
            .scenes
            .get(&scene.name)
            .is_some_and(|s| s.dashboard_reachable)
        {
            menu_plan_seeds.extend_from_slice(&scene.buckets);
        }
    }
    push_plan(Screen::Menu, &menu_plan_seeds);

    let mut settings_plan_seeds = menu_plan_seeds.clone();
    settings_plan_seeds.extend_from_slice(&hud_icons_bids);
    settings_plan_seeds.extend_from_slice(&settings_bids);
    push_plan(Screen::Settings, &settings_plan_seeds);

    let mut hud_icons_seeds = boot_bids.clone();
    hud_icons_seeds.extend_from_slice(&hud_icons_bids);
    push_plan(Screen::HudIcons, &hud_icons_seeds);

    let mut selection_seeds = menu_plan_seeds;
    selection_seeds.extend_from_slice(&hud_icons_bids);
    push_plan(Screen::Selection, &selection_seeds);

    let mut match_core_plan_seeds = boot_bids;
    match_core_plan_seeds.extend_from_slice(&hud_icons_bids);
    match_core_plan_seeds.extend_from_slice(&match_core_bids);
    push_plan(Screen::MatchCore, &match_core_plan_seeds);

    if !fonts_fallback_bids.is_empty() {
        push_plan(Screen::FallbackFonts, &fonts_fallback_bids);
    }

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

/// Audit an encoded Pack v13 store against every structural invariant (0 unreachable buckets,
/// 0 cross-hero deps, 0 transitive cross-map/hero->map bleed, 0 menu/selection->match/ui_extras
/// bleed, pre-closed plans with full ref cover, and 100% lookup-row root coverage when `roots`
/// is provided).
pub fn audit_partition(
    pack: &Pack,
    store: &EncodedStore,
    roots: Option<&PartitionRoots>,
) -> PartitionAudit {
    let mut audit = PartitionAudit::default();
    let mut hero_stored: BTreeMap<String, u64> = BTreeMap::new();
    let mut hero_raw: BTreeMap<String, u64> = BTreeMap::new();

    let expand_bids = |seeds: &[BucketId]| -> BTreeSet<BucketId> {
        let mut out = BTreeSet::new();
        let mut stack: Vec<BucketId> = seeds.to_vec();
        while let Some(bid) = stack.pop() {
            if bid.index() < pack.bucket_count() && out.insert(bid) {
                for &dep in &pack.buckets()[bid.index()].deps {
                    if !out.contains(&dep) {
                        stack.push(dep);
                    }
                }
            }
        }
        out
    };

    let covered_slots = |bids: &BTreeSet<BucketId>| -> BTreeSet<usize> {
        let mut slots = BTreeSet::new();
        for &bid in bids {
            let b = &pack.buckets()[bid.index()];
            slots.extend(b.slots());
            slots.extend(b.extra_slots.iter().map(|&s| s as usize));
        }
        slots
    };

    for (ord, bucket) in pack.buckets().iter().enumerate() {
        let bid = BucketId(ord as u16);
        let stored_len = store
            .bundles
            .get(ord)
            .map_or(u64::from(bucket.stored_len), |b| b.bytes.len() as u64);
        let raw_len = u64::from(bucket.raw_len);
        audit.total_extra_slots += bucket.extra_slots.len();
        if bucket.slots().is_empty() && !bucket.extra_slots.is_empty() {
            audit.extra_duplicated_bytes += raw_len;
        }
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
            let base = strip_numeric_suffix(&bucket.name).to_owned();
            *hero_stored.entry(base.clone()).or_insert(0) += stored_len;
            *hero_raw.entry(base).or_insert(0) += raw_len;
        }
    }

    // Transitive hero isolation: no hero may pull another hero OR any Map* bucket.
    for h in pack.heroes() {
        let expanded = expand_bids(&h.buckets);
        let own_slugs: BTreeSet<&str> = h
            .buckets
            .iter()
            .filter_map(|b| {
                let bucket = &pack.buckets()[b.index()];
                (bucket.role == BucketRole::Hero).then(|| strip_numeric_suffix(&bucket.name))
            })
            .collect();
        for &bid in &expanded {
            let b = &pack.buckets()[bid.index()];
            if matches!(
                b.role,
                BucketRole::MapCommon | BucketRole::MapDemo | BucketRole::MapDota
            ) {
                audit.hero_map_bleed_buckets += 1;
            }
            if b.role == BucketRole::Hero && !own_slugs.contains(strip_numeric_suffix(&b.name)) {
                audit.cross_hero_dep_edges += 1;
            }
        }
    }

    // Transitive cross-map isolation: Demo must never pull MapDota, Dota must never pull MapDemo.
    for &bid in &expand_bids(pack.map_buckets(dotaoss_core::DEMO_ID.0)) {
        if pack.buckets()[bid.index()].role == BucketRole::MapDota {
            audit.cross_map_bleed_buckets += 1;
        }
    }
    for &bid in &expand_bids(pack.map_buckets(dotaoss_core::DOTA_ID.0)) {
        if pack.buckets()[bid.index()].role == BucketRole::MapDemo {
            audit.cross_map_bleed_buckets += 1;
        }
    }

    // Transitive Menu/Boot/Settings/Selection/Scene bleed checks + non-tautological plan closure check.
    let is_match_or_extra = |role: BucketRole| {
        matches!(
            role,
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
                | BucketRole::HeroShared
                | BucketRole::Item
                | BucketRole::UiExtras
                | BucketRole::Audio
        )
    };
    for plan in pack.plans() {
        let declared: BTreeSet<BucketId> = plan.buckets.iter().copied().collect();
        let expanded = expand_bids(&plan.buckets);
        audit.unclosed_plan_buckets += expanded.len().saturating_sub(declared.len());
        let cover = covered_slots(&declared);
        // Verify every entry in the plan's buckets has ALL of its dependency refs inside `cover`!
        for &slot in &cover {
            if let Some(refs) = pack.entry_refs(slot) {
                for &ref_id in refs {
                    if let Some(child_slot) = pack.lookup(ref_id)
                        && !cover.contains(&child_slot)
                    {
                        audit.unclosed_plan_buckets += 1;
                    }
                }
            }
        }
        match plan.screen {
            Screen::Boot | Screen::Menu | Screen::Settings | Screen::Selection => {
                for &bid in &expanded {
                    if is_match_or_extra(pack.buckets()[bid.index()].role) {
                        audit.menu_match_bleed_edges += 1;
                    }
                }
            }
            Screen::MatchCore => {
                for &bid in &expanded {
                    if matches!(
                        pack.buckets()[bid.index()].role,
                        BucketRole::UiExtras
                            | BucketRole::Audio
                            | BucketRole::Settings
                            | BucketRole::MapCommon
                            | BucketRole::MapDemo
                            | BucketRole::MapDota
                            | BucketRole::Hero
                            | BucketRole::HeroShared
                            | BucketRole::Item
                    ) {
                        audit.menu_match_bleed_edges += 1;
                    }
                }
            }
            Screen::HudIcons | Screen::FallbackFonts => {}
        }
    }
    for scene in pack.scenes() {
        for &bid in &expand_bids(&scene.buckets) {
            if is_match_or_extra(pack.buckets()[bid.index()].role) {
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

    // Reachability of all non-on-demand buckets from `pack.plans()` + lookup tables.
    let mut reachable: BTreeSet<BucketId> = BTreeSet::new();
    for plan in pack.plans() {
        reachable.extend(expand_bids(&plan.buckets));
    }
    for m in pack.maps() {
        reachable.extend(expand_bids(&m.buckets));
    }
    for h in pack.heroes() {
        reachable.extend(expand_bids(&h.buckets));
    }
    for u in pack.units() {
        reachable.extend(expand_bids(&u.buckets));
    }
    for s in pack.scenes() {
        reachable.extend(expand_bids(&s.buckets));
    }
    for p in pack.ui_particles() {
        reachable.extend(expand_bids(&[p.bucket]));
    }
    audit.unreachable_buckets = (0..pack.bucket_count())
        .filter(|&ord| {
            let bid = BucketId(ord as u16);
            let on_demand = matches!(
                pack.buckets()[ord].role,
                BucketRole::UiExtras | BucketRole::Audio | BucketRole::Item
            );
            !on_demand && !reachable.contains(&bid)
        })
        .count();

    // Lookup-row root coverage check (when `roots` is supplied at cook time): every present
    // root of every hero, unit, scene, ui_particle, map, and screen MUST lie inside
    // `expand(its buckets)` (primary + extra slots).
    if let Some(roots) = roots {
        let check_roots = |bids: &[BucketId], root_ids: &BTreeSet<Id>, uncovered: &mut usize| {
            let cover = covered_slots(&expand_bids(bids));
            for &id in root_ids {
                if let Some(slot) = pack.lookup(id)
                    && !cover.contains(&slot)
                {
                    *uncovered += 1;
                }
            }
        };
        for (&hero_id, hero) in &roots.heroes {
            let mut all_roots = hero.roots.clone();
            for summon in &hero.summon_templates {
                if let Some(s_roots) = roots.units.get(summon) {
                    all_roots.extend(s_roots.iter().copied());
                }
            }
            check_roots(
                pack.hero_buckets(hero_id),
                &all_roots,
                &mut audit.uncovered_lookup_roots,
            );
        }
        for (tpl, tpl_roots) in &roots.units {
            check_roots(
                pack.unit_buckets(TemplateId::named(tpl)),
                tpl_roots,
                &mut audit.uncovered_lookup_roots,
            );
        }
        for (name, scene) in &roots.scenes {
            check_roots(
                pack.scene_buckets(name),
                &scene.roots,
                &mut audit.uncovered_lookup_roots,
            );
        }
        for (path, &(_, set_id)) in &roots.ui_particles {
            let bids: Vec<BucketId> = pack.ui_particle_bucket(path).into_iter().collect();
            let set = BTreeSet::from([set_id]);
            check_roots(&bids, &set, &mut audit.uncovered_lookup_roots);
        }
        for (&map_id, unit_tpls) in &roots.map_unit_templates {
            let mut all_map_roots = if map_id == dotaoss_core::DEMO_ID.0 {
                roots.map_demo.clone()
            } else {
                roots.map_dota.clone()
            };
            for tpl in unit_tpls {
                if let Some(u_roots) = roots.units.get(tpl) {
                    all_map_roots.extend(u_roots.iter().copied());
                }
            }
            if !pack.map_buckets(map_id).is_empty() {
                check_roots(
                    pack.map_buckets(map_id),
                    &all_map_roots,
                    &mut audit.uncovered_lookup_roots,
                );
            }
        }
        let mut boot_roots = roots.boot.clone();
        if let Some(bd) = roots.boot_descriptor {
            boot_roots.insert(bd.id());
        }
        check_roots(
            pack.plan_buckets(Screen::Boot),
            &boot_roots,
            &mut audit.uncovered_lookup_roots,
        );
        check_roots(
            pack.plan_buckets(Screen::Menu),
            &roots.menu,
            &mut audit.uncovered_lookup_roots,
        );
        check_roots(
            pack.plan_buckets(Screen::Settings),
            &roots.settings,
            &mut audit.uncovered_lookup_roots,
        );
        check_roots(
            pack.plan_buckets(Screen::HudIcons),
            &roots.hud_icons,
            &mut audit.uncovered_lookup_roots,
        );
        let mut match_roots = roots.match_core.clone();
        if let Some(md) = roots.match_descriptor {
            match_roots.insert(md.id());
        }
        check_roots(
            pack.plan_buckets(Screen::MatchCore),
            &match_roots,
            &mut audit.uncovered_lookup_roots,
        );
    }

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
